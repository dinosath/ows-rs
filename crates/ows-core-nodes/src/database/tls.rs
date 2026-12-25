//! The TLS settings, named as n8n names them: `ssl`, `caCertificate`, `clientCertificate`,
//! `clientPrivateKey` and `allowUnauthorizedCerts`. Certificates and keys are PEM texts.

use super::flag;
use crate::util::*;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ssl {
    Disable,
    /// Encrypt when the server offers it.
    Allow,
    Require,
}

pub(super) fn mode(with: &Value) -> Result<Ssl, String> {
    match &with["ssl"] {
        // MySQL's credentials write it as a switch.
        Value::Bool(true) => Ok(Ssl::Require),
        Value::Bool(false) | Value::Null => Ok(Ssl::Disable),
        _ => match text(with, "ssl") {
            "" | "disable" => Ok(Ssl::Disable),
            "allow" | "prefer" => Ok(Ssl::Allow),
            "require" => Ok(Ssl::Require),
            other => Err(format!(
                "there is no `ssl` `{other}`; use disable, allow or require"
            )),
        },
    }
}

/// Whether the server's certificate is taken whatever it says.
pub(super) fn unchecked(with: &Value) -> bool {
    flag(with, "allowUnauthorizedCerts")
}

/// A PEM setting, which may have been kept with `\n` written out.
pub(super) fn pem(with: &Value, key: &str) -> Option<String> {
    Some(text(with, key).trim())
        .filter(|value| !value.is_empty())
        .map(|value| value.replace("\\n", "\n"))
}

fn certificates(pem: &str, key: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let certificates = CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("`{key}` is no certificate: {error}"))?;
    if certificates.is_empty() {
        return Err(format!("`{key}` holds no PEM certificate"));
    }
    Ok(certificates)
}

pub(super) fn config(with: &Value) -> Result<ClientConfig, String> {
    // `ring`, as the other nodes use: rustls prefers a provider that needs a C toolchain.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|error| error.to_string())?;
    let builder = if unchecked(with) {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Unchecked(provider)))
    } else {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        if let Some(authority) = pem(with, "caCertificate") {
            for certificate in certificates(&authority, "caCertificate")? {
                roots
                    .add(certificate)
                    .map_err(|error| format!("`caCertificate` cannot be used: {error}"))?;
            }
        }
        builder.with_root_certificates(roots)
    };
    match (
        pem(with, "clientCertificate"),
        pem(with, "clientPrivateKey"),
    ) {
        (None, None) => Ok(builder.with_no_client_auth()),
        (Some(certificate), Some(key)) => {
            // The parser's error could quote the key.
            let key = PrivateKeyDer::from_pem_slice(key.as_bytes())
                .map_err(|_| "`clientPrivateKey` is no PEM private key".to_owned())?;
            builder
                .with_client_auth_cert(certificates(&certificate, "clientCertificate")?, key)
                .map_err(|error| format!("the client certificate cannot be used: {error}"))
        }
        _ => Err("`clientCertificate` and `clientPrivateKey` go together".to_owned()),
    }
}

/// n8n's "Ignore SSL Issues": the connection is encrypted, but the server is not identified.
#[derive(Debug)]
struct Unchecked(Arc<CryptoProvider>);

impl ServerCertVerifier for Unchecked {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        verify_tls12_signature(message, certificate, signature, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        verify_tls13_signature(message, certificate, signature, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
