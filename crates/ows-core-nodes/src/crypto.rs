//! The Crypto, JWT and TOTP nodes.

use crate::util::*;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Map, Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};

pub(crate) fn random_bytes(length: usize) -> Result<Vec<u8>, String> {
    let mut bytes = vec![0; length];
    getrandom::getrandom(&mut bytes)
        .map_err(|error| format!("no random numbers available: {error}"))?;
    Ok(bytes)
}

pub(crate) fn crypto(with: &Value, input: &Value) -> Result<Value, String> {
    let action = text_or(with, "action", "generate");
    let property = text_or(with, "property", "data");
    let results = items_or_empty(input)
        .into_iter()
        .map(|item| {
            let result = match action {
                "generate" => generate(with)?,
                "hash" | "hmac" => {
                    let value = source(with, "value", &item, "data", "Crypto")?;
                    let algorithm = text_or(with, "type", "SHA256");
                    let digest = if action == "hash" {
                        hash(algorithm, value.as_bytes())?
                    } else {
                        sign(
                            algorithm,
                            required(with, "secret", "Crypto")?.as_bytes(),
                            value.as_bytes(),
                        )?
                    };
                    encode(&digest, text_or(with, "encoding", "hex"))?
                }
                other => {
                    return Err(format!(
                        "Crypto has no action `{other}`; use generate, hash or hmac"
                    ));
                }
            };
            let mut fields = object(item);
            fields.insert(property.to_owned(), json!(result));
            Ok(Value::Object(fields))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Value::Array(results))
}

fn generate(with: &Value) -> Result<String, String> {
    let length = usize::try_from(number(with, "length", 32)?.clamp(1, 4096)).unwrap_or(32);
    Ok(match text_or(with, "type", "uuid") {
        "uuid" => {
            let bytes: [u8; 16] = random_bytes(16)?
                .try_into()
                .map_err(|_| "no random numbers available".to_owned())?;
            uuid::Builder::from_random_bytes(bytes)
                .into_uuid()
                .to_string()
        }
        "hex" => hex(&random_bytes(length)?)[..length].to_owned(),
        "base64" => STANDARD.encode(random_bytes(length)?)[..length].to_owned(),
        "ascii" => {
            const LETTERS: &[u8] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
            // Bytes past the last whole multiple of the alphabet are dropped, so no letter is favoured.
            let limit = 256 - 256 % LETTERS.len();
            let mut text = String::new();
            while text.len() < length {
                let next = random_bytes(length)?
                    .into_iter()
                    .filter(|byte| usize::from(*byte) < limit);
                text.extend(
                    next.take(length - text.len())
                        .map(|byte| char::from(LETTERS[usize::from(byte) % LETTERS.len()])),
                );
            }
            text
        }
        other => {
            return Err(format!(
                "Crypto cannot generate `{other}`; use uuid, hex, base64 or ascii"
            ));
        }
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn encode(bytes: &[u8], encoding: &str) -> Result<String, String> {
    match encoding {
        "hex" => Ok(hex(bytes)),
        "base64" => Ok(STANDARD.encode(bytes)),
        other => Err(format!(
            "Crypto has no encoding `{other}`; use hex or base64"
        )),
    }
}

fn hash(algorithm: &str, value: &[u8]) -> Result<Vec<u8>, String> {
    Ok(match algorithm.to_ascii_uppercase().as_str() {
        "MD5" => md5::Md5::digest(value).to_vec(),
        "SHA1" => Sha1::digest(value).to_vec(),
        "SHA256" => Sha256::digest(value).to_vec(),
        "SHA384" => Sha384::digest(value).to_vec(),
        "SHA512" => Sha512::digest(value).to_vec(),
        other => return Err(format!("Crypto does not support the hash `{other}`")),
    })
}

macro_rules! mac {
    ($digest:ty, $key:expr, $value:expr) => {{
        let mut mac = Hmac::<$digest>::new_from_slice($key).map_err(|error| error.to_string())?;
        mac.update($value);
        mac.finalize().into_bytes().to_vec()
    }};
}

fn sign(algorithm: &str, key: &[u8], value: &[u8]) -> Result<Vec<u8>, String> {
    Ok(match algorithm.to_ascii_uppercase().as_str() {
        "MD5" => mac!(md5::Md5, key, value),
        "SHA1" => mac!(Sha1, key, value),
        "SHA256" => mac!(Sha256, key, value),
        "SHA384" => mac!(Sha384, key, value),
        "SHA512" => mac!(Sha512, key, value),
        other => return Err(format!("Crypto does not support the hash `{other}`")),
    })
}

/// Signs, decodes and verifies JSON Web Tokens signed with a shared secret.
pub(crate) fn jwt(with: &Value) -> Result<Value, String> {
    let algorithm = text_or(with, "algorithm", "HS256");
    let digest = match algorithm {
        "HS256" => "SHA256",
        "HS384" => "SHA384",
        "HS512" => "SHA512",
        other => {
            return Err(format!(
                "JWT supports HS256, HS384 and HS512, not `{other}`"
            ));
        }
    };
    let encode_part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
    match text_or(with, "operation", "sign") {
        "sign" => {
            let secret = required(with, "secret", "JWT")?;
            let mut claims = match &with["claims"] {
                Value::Object(claims) => claims.clone(),
                Value::String(text) if !text.is_empty() => {
                    serde_json::from_str::<Map<String, Value>>(text)
                        .map_err(|error| format!("JWT `claims` must be a JSON object: {error}"))?
                }
                _ => Map::new(),
            };
            claims
                .entry("iat")
                .or_insert_with(|| json!(Utc::now().timestamp()));
            let body = format!(
                "{}.{}",
                encode_part(&json!({"alg": algorithm, "typ": "JWT"})),
                encode_part(&Value::Object(claims))
            );
            let signature =
                URL_SAFE_NO_PAD.encode(sign(digest, secret.as_bytes(), body.as_bytes())?);
            Ok(json!([{ "token": format!("{body}.{signature}") }]))
        }
        operation @ ("decode" | "verify") => {
            let token = required(with, "token", "JWT")?.trim();
            let parts: Vec<&str> = token.split('.').collect();
            let [header, payload, signature] = parts.as_slice() else {
                return Err("JWT: a token has three parts separated by dots".to_owned());
            };
            let decode_part = |part: &str| -> Result<Value, String> {
                let bytes = URL_SAFE_NO_PAD
                    .decode(part)
                    .map_err(|_| "JWT: the token is not valid base64url".to_owned())?;
                serde_json::from_slice(&bytes)
                    .map_err(|_| "JWT: the token does not hold JSON".to_owned())
            };
            let (header_value, payload_value) = (decode_part(header)?, decode_part(payload)?);
            if operation == "verify" {
                let secret = required(with, "secret", "JWT")?;
                // The algorithm comes from the node's settings, never from the token itself.
                if header_value["alg"].as_str() != Some(algorithm) {
                    return Err(format!("JWT: the token is not signed with {algorithm}"));
                }
                let given = URL_SAFE_NO_PAD
                    .decode(signature)
                    .map_err(|_| "JWT: invalid signature".to_owned())?;
                let expected = sign(
                    digest,
                    secret.as_bytes(),
                    format!("{header}.{payload}").as_bytes(),
                )?;
                let mismatch = given
                    .iter()
                    .zip(&expected)
                    .fold(given.len() ^ expected.len(), |sum, (a, b)| {
                        sum | usize::from(a ^ b)
                    });
                if mismatch != 0 {
                    return Err("JWT: invalid signature".to_owned());
                }
                let now = Utc::now().timestamp() as f64;
                if payload_value["exp"]
                    .as_f64()
                    .is_some_and(|expires| now >= expires)
                {
                    return Err("JWT: the token has expired".to_owned());
                }
                if payload_value["nbf"]
                    .as_f64()
                    .is_some_and(|starts| now < starts)
                {
                    return Err("JWT: the token is not valid yet".to_owned());
                }
            }
            Ok(json!([{ "header": header_value, "payload": payload_value }]))
        }
        other => Err(format!(
            "JWT has no operation `{other}`; use sign, decode or verify"
        )),
    }
}

/// The time-based one-time password of RFC 6238.
pub(crate) fn totp(with: &Value) -> Result<Value, String> {
    let secret = base32(required(with, "secret", "TOTP")?)?;
    let digits = u32::try_from(number(with, "digits", 6)?.clamp(6, 8)).unwrap_or(6);
    let period = number(with, "period", 30)?.max(1);
    let time = match &with["time"] {
        Value::Null => Utc::now().timestamp(),
        _ => number(with, "time", 0)?,
    };
    let algorithm = text_or(with, "algorithm", "SHA1");
    let digest = sign(algorithm, &secret, &(time / period).to_be_bytes())?;
    let offset = usize::from(digest[digest.len() - 1] & 0x0f);
    let bytes: [u8; 4] = digest[offset..offset + 4]
        .try_into()
        .map_err(|_| "TOTP: hash is too short".to_owned())?;
    let code = (u32::from_be_bytes(bytes) & 0x7fff_ffff) % 10u32.pow(digits);
    Ok(
        json!([{ "token": format!("{code:0width$}", width = digits as usize), "secondsRemaining": period - time.rem_euclid(period) }]),
    )
}

fn base32(text: &str) -> Result<Vec<u8>, String> {
    let (mut buffer, mut bits, mut bytes) = (0u32, 0u32, Vec::new());
    for character in text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '=' && *c != '-')
    {
        let value = match character.to_ascii_uppercase() {
            letter @ 'A'..='Z' => u32::from(letter) - u32::from('A'),
            digit @ '2'..='7' => u32::from(digit) - u32::from('2') + 26,
            _ => {
                return Err(
                    "TOTP: the secret must be base32 (letters A-Z and digits 2-7)".to_owned(),
                );
            }
        };
        buffer = (buffer << 5 | value) & 0xffff;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
        }
    }
    if bytes.is_empty() {
        return Err("TOTP: the secret is too short".to_owned());
    }
    Ok(bytes)
}
