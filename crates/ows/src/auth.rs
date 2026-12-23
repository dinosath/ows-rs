//! The authentication policies of outbound calls: `basic`, `bearer`, `digest`,
//! `oauth2` and `oidc`, written inline, named in `use.authentications`, or read
//! from a secret.

use std::collections::HashMap;
use std::sync::Arc;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use hmac::{Hmac, KeyInit, Mac};
use md5::Md5;
use ows_core::{ErrorKind, ExpressionContext, ProblemDetails, StandardErrorType, WorkflowError};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::runtime::RuntimeInner;

/// Where the arguments of a call may carry an authentication policy.
const PLACES: &[&[&str]] = &[
    &["authentication"],
    &["endpoint", "authentication"],
    &["document", "endpoint", "authentication"],
    &["proto", "endpoint", "authentication"],
    &["service", "authentication"],
    &["server", "authentication"],
    &["server", "endpoint", "authentication"],
    &["agentCard", "endpoint", "authentication"],
    &["transport", "http", "endpoint", "authentication"],
];

const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const JWT_ASSERTION: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

/// Replaces every `{use: name}` policy in a call's arguments with the policy
/// declared under `use.authentications`.
pub(crate) fn inline_references(
    args: &mut HashMap<String, Value>,
    policies: &Map<String, Value>,
) -> Result<(), WorkflowError> {
    for place in PLACES {
        let Some((first, rest)) = place.split_first() else {
            continue;
        };
        let mut target = args.get_mut(*first);
        for key in rest {
            target = target.and_then(|value| value.get_mut(*key));
        }
        let Some(target) = target else {
            continue;
        };
        let Some(name) = target.get("use").and_then(Value::as_str) else {
            continue;
        };
        *target = policies.get(name).cloned().ok_or_else(|| {
            crate::error::semantic_error(format!(
                "authentication `{name}` is not declared in use.authentications"
            ))
        })?;
    }
    Ok(())
}

/// Sends a request, signing in the way `policy` says. `what` names the request
/// in errors.
pub(crate) async fn send(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    request: reqwest::RequestBuilder,
    policy: Option<&Value>,
    ctx: &ExpressionContext,
    what: &str,
) -> Result<reqwest::Response, WorkflowError> {
    let failed = |error: reqwest::Error| {
        crate::error::communication_error(500, format!("{what} failed: {error}"))
    };
    let Some(policy) = policy.filter(|policy| !policy.is_null()) else {
        return request.send().await.map_err(failed);
    };
    let (scheme, properties) = scheme_of(policy)?;
    let properties = scheme_properties(inner, scheme, properties, ctx)?;
    let text = |key: &str| {
        properties
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };

    match scheme {
        "digest" => {
            let request = request.build().map_err(failed)?;
            let second = request.try_clone().ok_or_else(|| {
                crate::error::runtime_error("digest authentication cannot replay this request")
            })?;
            let response = client.execute(request).await.map_err(failed)?;
            if response.status().as_u16() != 401 {
                return Ok(response);
            }
            let Some(challenge) = response
                .headers()
                .get_all(reqwest::header::WWW_AUTHENTICATE)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .find_map(Challenge::parse)
            else {
                return Ok(response);
            };
            let url = second.url();
            let target = match url.query() {
                Some(query) => format!("{}?{query}", url.path()),
                None => url.path().to_string(),
            };
            let header = challenge.answer(
                second.method().as_str(),
                &target,
                &text("username"),
                &text("password"),
                &inner.uuid.new_v4().simple().to_string(),
            )?;
            crate::engine::note_authorization(&header);
            let mut second = second;
            second.headers_mut().insert(
                reqwest::header::AUTHORIZATION,
                header.parse().map_err(|_| {
                    authentication_error(401, "the digest answer is not a valid header")
                })?,
            );
            client.execute(second).await.map_err(failed)
        }
        _ => {
            let header = header_for(inner, client, scheme, &properties).await?;
            crate::engine::note_authorization(&header);
            request
                .header(reqwest::header::AUTHORIZATION, header)
                .send()
                .await
                .map_err(failed)
        }
    }
}

/// The `Authorization` value of a policy, for transports that are not built on
/// the HTTP client. Digest needs a challenge, so it has none.
pub(crate) async fn authorization(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    policy: &Value,
    ctx: &ExpressionContext,
) -> Result<String, WorkflowError> {
    let (scheme, properties) = scheme_of(policy)?;
    if scheme == "digest" {
        return Err(crate::error::semantic_error(
            "digest authentication needs an HTTP challenge and cannot be used here",
        ));
    }
    let properties = scheme_properties(inner, scheme, properties, ctx)?;
    let header = header_for(inner, client, scheme, &properties).await?;
    crate::engine::note_authorization(&header);
    Ok(header)
}

/// The header a policy gives a request that someone else sends.
pub(crate) async fn header_of(
    inner: &Arc<RuntimeInner>,
    policy: &Value,
    method: &str,
    url: &str,
    challenge: Option<&str>,
) -> Result<Option<String>, WorkflowError> {
    let ctx = ExpressionContext::default();
    let (scheme, properties) = scheme_of(policy)?;
    if scheme != "digest" {
        let client = reqwest::Client::new();
        return authorization(inner, &client, policy, &ctx).await.map(Some);
    }
    let Some(challenge) = challenge.and_then(Challenge::parse) else {
        return Ok(None);
    };
    let properties = scheme_properties(inner, scheme, properties, &ctx)?;
    let url = url::Url::parse(url)
        .map_err(|error| authentication_error(401, format!("`{url}` is not a URL: {error}")))?;
    let target = match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_string(),
    };
    let text = |key: &str| properties[key].as_str().unwrap_or_default().to_string();
    challenge
        .answer(
            method,
            &target,
            &text("username"),
            &text("password"),
            &inner.uuid.new_v4().simple().to_string(),
        )
        .map(Some)
}

/// Signs in before a call whose definition reads `$authorization`, and returns
/// the descriptor. A token fetched here replaces the policy that fetched it, so
/// the request uses the same one. Digest has nothing to show before the server
/// challenges it.
pub(crate) async fn sign_in_early(
    inner: &Arc<RuntimeInner>,
    args: &mut HashMap<String, Value>,
    ctx: &ExpressionContext,
) -> Result<Option<Value>, WorkflowError> {
    for place in PLACES {
        let Some((first, rest)) = place.split_first() else {
            continue;
        };
        let mut target = args.get_mut(*first);
        for key in rest {
            target = target.and_then(|value| value.get_mut(*key));
        }
        let Some(target) = target.filter(|target| !target.is_null()) else {
            continue;
        };
        let scheme = scheme_of(target)?.0.to_string();
        if scheme == "digest" {
            return Ok(None);
        }
        let client = reqwest::Client::new();
        let header = authorization(inner, &client, target, ctx).await?;
        let descriptor = crate::engine::authorization_descriptor(&header);
        if scheme == "oauth2" || scheme == "oidc" {
            *target = serde_json::json!({ "bearer": { "token": descriptor["parameter"] } });
        }
        return Ok(Some(descriptor));
    }
    Ok(None)
}

async fn header_for(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    scheme: &str,
    properties: &Value,
) -> Result<String, WorkflowError> {
    let text = |key: &str| {
        properties
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    Ok(match scheme {
        "basic" => format!(
            "Basic {}",
            STANDARD.encode(format!("{}:{}", text("username"), text("password")))
        ),
        "bearer" => format!("Bearer {}", text("token")),
        _ => format!(
            "Bearer {}",
            fetch_token(inner, client, scheme, properties).await?
        ),
    })
}

fn scheme_of(policy: &Value) -> Result<(&'static str, &Value), WorkflowError> {
    ["basic", "bearer", "digest", "oauth2", "oidc"]
        .iter()
        .find_map(|scheme| Some((*scheme, policy.get(scheme)?)))
        .ok_or_else(|| {
            crate::error::semantic_error(
                "authentication needs one of basic, bearer, digest, oauth2 or oidc",
            )
        })
}

/// The properties of a scheme, with expressions evaluated, or as the secret it
/// names holds them.
fn scheme_properties(
    inner: &Arc<RuntimeInner>,
    scheme: &str,
    written: &Value,
    ctx: &ExpressionContext,
) -> Result<Value, WorkflowError> {
    let Some(name) = written.get("use").and_then(Value::as_str) else {
        return evaluate(inner, written, ctx);
    };
    // What a secret holds is taken as it is, never evaluated.
    let secret = ctx.secrets.get(name).ok_or_else(|| {
        authentication_error(
            401,
            format!("secret `{name}` is not available; declare it in use.secrets"),
        )
    })?;
    match serde_json::from_str::<Value>(secret) {
        Ok(value @ Value::Object(_)) => Ok(value),
        _ if scheme == "bearer" => Ok(json!({ "token": secret })),
        _ => Err(authentication_error(
            401,
            format!("secret `{name}` must hold a JSON object with the {scheme} properties"),
        )),
    }
}

fn evaluate(
    inner: &Arc<RuntimeInner>,
    value: &Value,
    ctx: &ExpressionContext,
) -> Result<Value, WorkflowError> {
    Ok(match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| Ok((key.clone(), evaluate(inner, value, ctx)?)))
                .collect::<Result<_, WorkflowError>>()?,
        ),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| evaluate(inner, item, ctx))
                .collect::<Result<_, _>>()?,
        ),
        other => crate::engine::eval_interpolation(inner, other, ctx)?,
    })
}

fn authentication_error(status: u16, detail: impl Into<String>) -> WorkflowError {
    let mut problem =
        ProblemDetails::standard(StandardErrorType::Authentication).with_detail(detail.into());
    problem.status = status;
    WorkflowError::new(ErrorKind::Communication, problem)
}

// --- OAuth 2.0 and OpenID Connect ------------------------------------------

/// Requests an access token from the authority a policy names.
async fn fetch_token(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    scheme: &str,
    properties: &Value,
) -> Result<String, WorkflowError> {
    let endpoint = token_endpoint(inner, client, scheme, properties).await?;
    let now = chrono::Utc::now().timestamp();
    let (form, client_basic) =
        token_request(properties, &endpoint, now, &inner.uuid.new_v4().to_string())?;

    crate::service::enforce_network_policy(inner, &endpoint)?;
    let mut request = client
        .post(&endpoint)
        .header(reqwest::header::ACCEPT, "application/json");
    if let Some((id, secret)) = client_basic {
        request = request.basic_auth(id, Some(secret));
    }
    let as_json = properties
        .pointer("/request/encoding")
        .and_then(Value::as_str)
        == Some("application/json");
    request = if as_json {
        let body: Map<String, Value> = form
            .into_iter()
            .map(|(key, value)| (key, Value::String(value)))
            .collect();
        request.json(&body)
    } else {
        request.form(&form)
    };
    let response = request.send().await.map_err(|error| {
        authentication_error(
            500,
            format!("token request to `{endpoint}` failed: {error}"),
        )
    })?;
    let status = response.status().as_u16();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        // Only the error code: the rest of the answer may echo credentials.
        let code = body.get("error").and_then(Value::as_str).unwrap_or("error");
        return Err(authentication_error(
            status,
            format!("token request to `{endpoint}` returned status {status}: {code}"),
        ));
    }
    let token = body
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| authentication_error(500, "the token response has no `access_token`"))?;
    check_issuer(properties, token)?;
    Ok(token.to_string())
}

async fn token_endpoint(
    inner: &Arc<RuntimeInner>,
    client: &reqwest::Client,
    scheme: &str,
    properties: &Value,
) -> Result<String, WorkflowError> {
    let authority = properties
        .get("authority")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            crate::error::semantic_error(format!("{scheme} authentication needs an `authority`"))
        })?
        .trim_end_matches('/');
    if scheme == "oauth2" {
        let path = properties
            .pointer("/endpoints/token")
            .and_then(Value::as_str)
            .unwrap_or("/oauth2/token");
        return Ok(format!("{authority}/{}", path.trim_start_matches('/')));
    }

    // OpenID Connect publishes its endpoints in a discovery document.
    const DOCUMENT: &str = "/.well-known/openid-configuration";
    let discovery = if authority.ends_with(DOCUMENT) {
        authority.to_string()
    } else {
        format!("{authority}{DOCUMENT}")
    };
    crate::service::enforce_network_policy(inner, &discovery)?;
    let document: Value = client
        .get(&discovery)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| authentication_error(500, format!("OpenID discovery failed: {error}")))?
        .json()
        .await
        .map_err(|error| {
            authentication_error(500, format!("OpenID discovery is not JSON: {error}"))
        })?;
    document
        .get("token_endpoint")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| authentication_error(500, "OpenID discovery has no `token_endpoint`"))
}

type Form = Vec<(String, String)>;

/// The fields of a token request, and the client credentials when they travel
/// in the `Authorization` header instead.
fn token_request(
    properties: &Value,
    endpoint: &str,
    now: i64,
    id: &str,
) -> Result<(Form, Option<(String, String)>), WorkflowError> {
    let text = |pointer: &str| {
        properties
            .pointer(pointer)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let need = |pointer: &str| {
        text(pointer).map(str::to_string).ok_or_else(|| {
            crate::error::semantic_error(format!(
                "this grant needs `{}`",
                pointer.trim_start_matches('/').replace('/', ".")
            ))
        })
    };
    let mut form: Form = Vec::new();
    let mut add = |name: &str, value: String| form.push((name.to_string(), value));

    let grant = need("/grant")?;
    add("grant_type", grant.clone());
    match grant.as_str() {
        "client_credentials" => {}
        "password" => {
            add("username", need("/username")?);
            add("password", need("/password")?);
        }
        // The specification has no property of its own for the refresh token or
        // the authorization code, so both are read from `subject.token`.
        "refresh_token" => add("refresh_token", need("/subject/token")?),
        "authorization_code" => add("code", need("/subject/token")?),
        TOKEN_EXCHANGE => {
            add("subject_token", need("/subject/token")?);
            add("subject_token_type", need("/subject/type")?);
            if text("/actor/token").is_some() {
                add("actor_token", need("/actor/token")?);
                add("actor_token_type", need("/actor/type")?);
            }
        }
        other => {
            return Err(crate::error::semantic_error(format!(
                "unsupported grant type `{other}`"
            )))
        }
    }

    let list = |name: &str| {
        properties
            .get(name)
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    if !list("scopes").is_empty() {
        add("scope", list("scopes").join(" "));
    }
    for audience in list("audiences") {
        add("audience", audience.to_string());
    }

    let method = text("/client/authentication").unwrap_or("client_secret_post");
    let mut basic = None;
    match method {
        "client_secret_post" => {
            if let Some(client) = text("/client/id") {
                add("client_id", client.to_string());
            }
            if let Some(secret) = text("/client/secret") {
                add("client_secret", secret.to_string());
            }
        }
        "client_secret_basic" => {
            basic = Some((need("/client/id")?, need("/client/secret")?));
        }
        "client_secret_jwt" => {
            let client = need("/client/id")?;
            let assertion = signed_assertion(&client, &need("/client/secret")?, endpoint, now, id)?;
            add("client_id", client);
            add("client_assertion_type", JWT_ASSERTION.to_string());
            add("client_assertion", assertion);
        }
        "private_key_jwt" => {
            if let Some(client) = text("/client/id") {
                add("client_id", client.to_string());
            }
            add("client_assertion_type", JWT_ASSERTION.to_string());
            add("client_assertion", need("/client/assertion")?);
        }
        "none" => {
            if let Some(client) = text("/client/id") {
                add("client_id", client.to_string());
            }
        }
        other => {
            return Err(crate::error::semantic_error(format!(
                "unsupported client authentication `{other}`"
            )))
        }
    }
    Ok((form, basic))
}

/// The HS256 JSON Web Token of `client_secret_jwt`.
fn signed_assertion(
    client: &str,
    secret: &str,
    audience: &str,
    now: i64,
    id: &str,
) -> Result<String, WorkflowError> {
    let encode = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let content = format!(
        "{}.{}",
        encode(&json!({ "alg": "HS256", "typ": "JWT" })),
        encode(&json!({
            "iss": client, "sub": client, "aud": audience,
            "jti": id, "iat": now, "exp": now + 60,
        })),
    );
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|_| authentication_error(401, "the client secret cannot sign"))?;
    mac.update(content.as_bytes());
    Ok(format!(
        "{content}.{}",
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    ))
}

/// Refuses a token whose issuer is not one of `issuers`.
fn check_issuer(properties: &Value, token: &str) -> Result<(), WorkflowError> {
    let Some(issuers) = properties
        .get("issuers")
        .and_then(Value::as_array)
        .filter(|issuers| !issuers.is_empty())
    else {
        return Ok(());
    };
    let issuer = token
        .split('.')
        .nth(1)
        .and_then(|claims| URL_SAFE_NO_PAD.decode(claims.trim_end_matches('=')).ok())
        .and_then(|claims| serde_json::from_slice::<Value>(&claims).ok())
        .and_then(|claims| claims.get("iss").cloned());
    match issuer {
        Some(issuer) if issuers.contains(&issuer) => Ok(()),
        _ => Err(authentication_error(
            401,
            "the token's issuer is not one of the policy's `issuers`",
        )),
    }
}

// --- Digest (RFC 7616) -----------------------------------------------------

/// A server's `WWW-Authenticate: Digest` challenge.
#[derive(Debug, Default)]
struct Challenge {
    realm: String,
    nonce: String,
    opaque: Option<String>,
    algorithm: Option<String>,
    qop: Option<String>,
}

impl Challenge {
    fn parse(header: &str) -> Option<Self> {
        let (scheme, mut rest) = header.trim().split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("digest") {
            return None;
        }
        let mut challenge = Self::default();
        while let Some((name, after)) = rest.split_once('=') {
            let name = name.trim_matches([' ', ',']).to_ascii_lowercase();
            let after = after.trim_start();
            let (value, next) = match after.strip_prefix('"') {
                Some(quoted) => quoted.split_once('"')?,
                None => after.split_once(',').unwrap_or((after, "")),
            };
            let value = value.trim().to_string();
            match name.as_str() {
                "realm" => challenge.realm = value,
                "nonce" => challenge.nonce = value,
                "opaque" => challenge.opaque = Some(value),
                "algorithm" => challenge.algorithm = Some(value),
                "qop" => challenge.qop = Some(value),
                _ => {}
            }
            rest = next;
        }
        (!challenge.nonce.is_empty()).then_some(challenge)
    }

    /// The `Authorization` header that answers the challenge.
    fn answer(
        &self,
        method: &str,
        uri: &str,
        username: &str,
        password: &str,
        cnonce: &str,
    ) -> Result<String, WorkflowError> {
        let algorithm = self.algorithm.as_deref().unwrap_or("MD5");
        let upper = algorithm.to_ascii_uppercase();
        let hash: fn(String) -> String = match upper.trim_end_matches("-SESS") {
            "MD5" => |data| hex(&Md5::digest(data)),
            "SHA-256" => |data| hex(&Sha256::digest(data)),
            _ => {
                return Err(authentication_error(
                    401,
                    format!("unsupported digest algorithm `{algorithm}`"),
                ))
            }
        };
        let qop = match &self.qop {
            None => None,
            Some(offered) if offered.split(',').any(|qop| qop.trim() == "auth") => Some("auth"),
            Some(offered) => {
                return Err(authentication_error(
                    401,
                    format!("unsupported digest qop `{offered}`"),
                ))
            }
        };
        let mut secret = hash(format!("{username}:{}:{password}", self.realm));
        if upper.ends_with("-SESS") {
            secret = hash(format!("{secret}:{}:{cnonce}", self.nonce));
        }
        let request = hash(format!("{method}:{uri}"));
        let response = hash(match qop {
            Some(qop) => format!("{secret}:{}:00000001:{cnonce}:{qop}:{request}", self.nonce),
            None => format!("{secret}:{}:{request}", self.nonce),
        });

        let quote = |value: &str| value.replace('\\', "\\\\").replace('"', "\\\"");
        let mut header = format!(
            "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{uri}\", response=\"{response}\"",
            quote(username),
            quote(&self.realm),
            quote(&self.nonce),
        );
        if self.algorithm.is_some() {
            header.push_str(&format!(", algorithm={algorithm}"));
        }
        if let Some(qop) = qop {
            header.push_str(&format!(", qop={qop}, nc=00000001"));
        }
        if qop.is_some() || upper.ends_with("-SESS") {
            header.push_str(&format!(", cnonce=\"{cnonce}\""));
        }
        if let Some(opaque) = &self.opaque {
            header.push_str(&format!(", opaque=\"{}\"", quote(opaque)));
        }
        Ok(header)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn challenge(algorithm: &str, realm: &str, nonce: &str) -> Challenge {
        Challenge::parse(&format!(
            "Digest realm=\"{realm}\", qop=\"auth, auth-int\", algorithm={algorithm}, \
             nonce=\"{nonce}\", opaque=\"o, p\""
        ))
        .expect("a challenge")
    }

    #[test]
    fn digest_answers_match_the_rfc_examples() {
        let nonce = "7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v";
        let cnonce = "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ";
        for (algorithm, expected) in [
            ("MD5", "8ca523f5e9506fed4657c9700eebdbec"),
            (
                "SHA-256",
                "753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1",
            ),
        ] {
            let challenge = challenge(algorithm, "http-auth@example.org", nonce);
            assert_eq!(challenge.opaque.as_deref(), Some("o, p"));
            let header = challenge
                .answer("GET", "/dir/index.html", "Mufasa", "Circle of Life", cnonce)
                .unwrap();
            assert!(
                header.contains(&format!("response=\"{expected}\"")),
                "{header}"
            );
        }
        assert!(Challenge::parse("Basic realm=\"x\"").is_none());
    }

    #[test]
    fn a_named_policy_replaces_the_reference() {
        let policies = json!({"mine": {"bearer": {"token": "t"}}});
        let policies = policies.as_object().unwrap();
        let mut args = HashMap::from([(
            "endpoint".to_string(),
            json!({"uri": "http://x", "authentication": {"use": "mine"}}),
        )]);
        inline_references(&mut args, policies).unwrap();
        assert_eq!(args["endpoint"]["authentication"]["bearer"]["token"], "t");

        let mut args = HashMap::from([("authentication".to_string(), json!({"use": "other"}))]);
        assert!(inline_references(&mut args, policies).is_err());
    }

    #[test]
    fn token_requests_follow_the_grant_and_client_authentication() {
        let field = |form: &Form, name: &str| {
            form.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        let (form, basic) = token_request(
            &json!({"grant": "client_credentials", "client": {"id": "a", "secret": "b"},
                    "scopes": ["x", "y"], "audiences": ["one", "two"]}),
            "http://t",
            0,
            "j",
        )
        .unwrap();
        assert!(basic.is_none());
        assert_eq!(field(&form, "client_secret").as_deref(), Some("b"));
        assert_eq!(field(&form, "scope").as_deref(), Some("x y"));
        assert_eq!(form.iter().filter(|(key, _)| key == "audience").count(), 2);

        let (form, basic) = token_request(
            &json!({"grant": "password", "username": "u", "password": "p",
                    "client": {"id": "a", "secret": "b", "authentication": "client_secret_basic"}}),
            "http://t",
            0,
            "j",
        )
        .unwrap();
        assert_eq!(basic, Some(("a".to_string(), "b".to_string())));
        assert!(field(&form, "client_secret").is_none());
        assert_eq!(field(&form, "username").as_deref(), Some("u"));

        let (form, _) = token_request(
            &json!({"grant": TOKEN_EXCHANGE,
                    "subject": {"token": "s", "type": "st"},
                    "actor": {"token": "a", "type": "at"},
                    "client": {"id": "a", "secret": "key", "authentication": "client_secret_jwt"}}),
            "http://t",
            100,
            "j",
        )
        .unwrap();
        assert_eq!(field(&form, "actor_token_type").as_deref(), Some("at"));
        assert_eq!(
            field(&form, "client_assertion").unwrap().split('.').count(),
            3
        );

        assert!(token_request(&json!({"grant": "implicit"}), "http://t", 0, "j").is_err());
    }

    #[test]
    fn an_issuer_outside_the_list_is_refused() {
        let token = format!("h.{}.s", URL_SAFE_NO_PAD.encode(r#"{"iss":"good"}"#));
        assert!(check_issuer(&json!({}), "opaque").is_ok());
        assert!(check_issuer(&json!({"issuers": ["good"]}), &token).is_ok());
        assert!(check_issuer(&json!({"issuers": ["bad"]}), &token).is_err());
        assert!(check_issuer(&json!({"issuers": ["good"]}), "opaque").is_err());
    }
}
