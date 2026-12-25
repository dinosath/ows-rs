//! SSH tunnels, set up as n8n's credentials describe them: `sshTunnel`, `sshHost`, `sshPort`,
//! `sshUser`, `sshAuthenticateWith` (`password` or `privateKey`), `sshPassword`, `privateKey`
//! and `passphrase`.
//!
//! `sshHostFingerprint` (`SHA256:...`, as `ssh-keygen -lf` prints it) pins the server's key.
//! Without it any key is taken, as n8n does.

use super::{flag, port, timeout};
use crate::util::*;
use russh::client::{self, AuthResult, Handle};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, decode_secret_key};
use serde_json::Value;
use std::sync::Arc;
use std::thread::JoinHandle;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// A local port that leads through the SSH server to the database. Closed when dropped.
pub(super) struct Tunnel {
    pub port: u16,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) fn wanted(with: &Value) -> bool {
    flag(with, "sshTunnel")
}

struct Server {
    fingerprint: String,
}

impl client::Handler for Server {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        if self.fingerprint.is_empty() {
            return Ok(true);
        }
        Ok(match key {
            russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } => {
                key.fingerprint(HashAlg::Sha256).to_string() == self.fingerprint
            }
            _ => false,
        })
    }
}

async fn sign_in(with: &Value) -> Result<Handle<Server>, String> {
    let host = required(with, "sshHost", "SSH tunnel")?;
    let user = text_or(with, "sshUser", "root");
    let server = Server {
        fingerprint: text(with, "sshHostFingerprint").trim().to_owned(),
    };
    let ssh_port = port(with, "sshPort", 22)?;
    let failed = |error: russh::Error| format!("SSH tunnel: {error}");
    let mut session = client::connect(
        Arc::new(client::Config::default()),
        (host, ssh_port),
        server,
    )
    .await
    .map_err(failed)?;
    let signed_in = if text(with, "sshAuthenticateWith") == "privateKey" {
        let key = super::tls::pem(with, "privateKey")
            .ok_or("SSH tunnel: `privateKey` is missing".to_owned())?;
        let passphrase = Some(text(with, "passphrase")).filter(|value| !value.is_empty());
        let key = decode_secret_key(&key, passphrase)
            .map_err(|_| "SSH tunnel: `privateKey` cannot be read".to_owned())?;
        let hash = session
            .best_supported_rsa_hash()
            .await
            .map_err(failed)?
            .flatten();
        session
            .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
            .await
    } else {
        session
            .authenticate_password(user, text(with, "sshPassword"))
            .await
    }
    .map_err(failed)?;
    match signed_in {
        AuthResult::Success => Ok(session),
        _ => Err(format!("SSH tunnel: the server refused `{user}`")),
    }
}

/// Opens a tunnel to `host` and `target` as the SSH server sees them.
pub(super) fn open(with: &Value, host: String, target: u16) -> Result<Tunnel, String> {
    let with = with.clone();
    let wait = timeout(&with)?;
    let (ready, port) = std::sync::mpsc::channel::<Result<u16, String>>();
    let (stop, mut stopped) = oneshot::channel::<()>();
    let thread = std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                let _ = ready.send(Err(format!("SSH tunnel: {error}")));
                return;
            }
        };
        runtime.block_on(async move {
            let opened = tokio::time::timeout(wait, async {
                let session = sign_in(&with).await?;
                let failed = |error: std::io::Error| format!("SSH tunnel: {error}");
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(failed)?;
                let port = listener.local_addr().map_err(failed)?.port();
                Ok::<_, String>((session, listener, port))
            })
            .await
            .unwrap_or_else(|_| Err("SSH tunnel: timed out".to_owned()));
            let (session, listener, port) = match opened {
                Ok(opened) => opened,
                Err(error) => {
                    let _ = ready.send(Err(error));
                    return;
                }
            };
            let _ = ready.send(Ok(port));
            let session = Arc::new(session);
            loop {
                let accepted = tokio::select! {
                    _ = &mut stopped => break,
                    accepted = listener.accept() => accepted,
                };
                let Ok((mut local, from)) = accepted else {
                    break;
                };
                let (session, host) = (session.clone(), host.clone());
                tokio::spawn(async move {
                    let channel = session
                        .channel_open_direct_tcpip(
                            host,
                            target.into(),
                            from.ip().to_string(),
                            from.port().into(),
                        )
                        .await;
                    // A refusal closes the local connection, which the database driver reports.
                    if let Ok(channel) = channel {
                        let mut remote = channel.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                    }
                });
            }
        });
    });
    let port = port
        .recv()
        .map_err(|_| "SSH tunnel: it stopped while being set up".to_owned())??;
    Ok(Tunnel {
        port,
        stop: Some(stop),
        thread: Some(thread),
    })
}
