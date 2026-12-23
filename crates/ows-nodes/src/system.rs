//! The nodes that open TCP connections or run programs. Desktop only.
//!
//! Each node gathers what it needs from the session first, does its blocking work on a thread of
//! its own so the window stays responsive, and then stores what it downloaded.

use crate::Session;
use crate::binary::{Binary, MAX_FILE_BYTES, file_in};
use crate::util::*;
use serde_json::{Map, Value, json};
use std::io::Read;
use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const PROGRAM_TIMEOUT: Duration = Duration::from_secs(120);

/// Runs blocking work on its own thread.
pub async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (sender, receiver) = futures_channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = sender.send(job());
    });
    receiver
        .await
        .map_err(|_| "the work stopped unexpectedly".to_owned())?
}

/// What a command printed and how it ended.
pub struct CommandOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a command for the Execute Command node. With arguments the program is started directly;
/// without, the whole line goes to the shell, as n8n does.
pub async fn run_command(
    command: &str,
    arguments: &[String],
    session: &Session,
) -> Result<CommandOutput, String> {
    allowed(session, "Execute Command")?;
    if command.trim().is_empty() {
        return Err("Execute Command needs a command".to_owned());
    }
    let mut process = if arguments.is_empty() {
        let (shell, flag) = if cfg!(windows) {
            ("cmd", "/C")
        } else {
            ("sh", "-c")
        };
        let mut process = Command::new(shell);
        process.arg(flag).arg(command);
        process
    } else {
        let mut process = Command::new(command);
        process.args(arguments);
        process
    };
    process.current_dir(session.disk_path("")?);
    blocking(move || run_program(process)).await
}

fn allowed(session: &Session, node: &str) -> Result<(), String> {
    if session.commands_allowed() {
        Ok(())
    } else {
        Err(format!(
            "{node} can run anything on this computer, so it is off by default. Start the desktop playground with OWS_PLAYGROUND_ALLOW_COMMANDS=1 to turn it on for workflows you trust"
        ))
    }
}

fn run_program(mut command: Command) -> Result<CommandOutput, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot run `{program}`: {error}"))?;
    // Both pipes are drained while waiting, so a talkative program cannot stall on a full one.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.by_ref().take(MAX_FILE_BYTES).read_to_end(&mut bytes);
                let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            }
            let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
        });
        receiver
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
    );
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break status;
        }
        if started.elapsed() > PROGRAM_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "`{program}` did not finish within {} seconds",
                PROGRAM_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // A background process may keep a pipe open; do not wait for it forever.
    let read = |receiver: std::sync::mpsc::Receiver<String>| {
        receiver
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_default()
    };
    Ok(CommandOutput {
        code: status.code().unwrap_or(-1),
        stdout: read(stdout),
        stderr: read(stderr),
    })
}

/// Runs a program and fails with its error output when it fails.
fn succeed(command: Command) -> Result<String, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let output = run_program(command)?;
    if output.code == 0 {
        Ok(output.stdout)
    } else {
        Err(format!(
            "`{program}` failed ({}): {}",
            output.code,
            output.stderr.trim()
        ))
    }
}

pub(crate) async fn run(
    name: &str,
    with: &Value,
    input: &Value,
    session: &Session,
) -> Result<Value, String> {
    match name {
        "core.ftp" => ftp(with, input, session).await,
        "core.git" => git(with, session).await,
        "core.ldap" => {
            let with = with.clone();
            blocking(move || ldap(&with)).await
        }
        "core.sendEmail" => send_email(with, input).await,
        "core.ssh" => ssh(with, session).await,
        other => Err(format!(
            "`{other}` is not a node function this runner implements"
        )),
    }
}

/// The content an upload sends: the file in the input item, or else one from the files folder.
fn upload_data(
    with: &Value,
    input: &Value,
    session: &Session,
    node: &str,
) -> Result<Vec<u8>, String> {
    let local = text(with, "localPath");
    if !local.is_empty() {
        return session.read_file(local);
    }
    let first = items(input).into_iter().next().unwrap_or(Value::Null);
    Ok(file_in(&first, text_or(with, "property", "file"), node)?.data)
}

/// Turns a download into the node's result, saving it too when `localPath` names a place.
fn downloaded(
    with: &Value,
    session: &Session,
    remote: &str,
    data: Vec<u8>,
) -> Result<Value, String> {
    let local = text(with, "localPath");
    if !local.is_empty() {
        session.write_file(local, data.clone())?;
    }
    let name = remote.rsplit('/').next().unwrap_or(remote).to_owned();
    Ok(json!([{ text_or(with, "property", "file"): Binary { name, data }.to_value() }]))
}

fn port(with: &Value, default: i64) -> Result<u16, String> {
    u16::try_from(number(with, "port", default)?)
        .map_err(|_| "`port` must be between 0 and 65535".to_owned())
}

async fn ftp(with: &Value, input: &Value, session: &Session) -> Result<Value, String> {
    let host = required(with, "host", "FTP")?.to_owned();
    let port = port(with, 21)?;
    let user = text_or(with, "user", "anonymous").to_owned();
    let password = text(with, "password").to_owned();
    let operation = text_or(with, "operation", "list").to_owned();
    let path = text(with, "path").to_owned();
    let upload = match operation.as_str() {
        "upload" => Some(upload_data(with, input, session, "FTP")?),
        _ => None,
    };
    if operation != "list" {
        required(with, "path", "FTP")?;
    }
    let new_path = match operation.as_str() {
        "rename" => required(with, "newPath", "FTP")?.to_owned(),
        _ => String::new(),
    };
    enum Done {
        Result(Value),
        Download(Vec<u8>),
    }
    let remote = path.clone();
    let done = blocking(move || {
        let failed = |error: suppaftp::FtpError| format!("FTP: {error}");
        let address = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|error| format!("FTP: cannot resolve `{host}`: {error}"))?
            .next()
            .ok_or_else(|| format!("FTP: cannot resolve `{host}`"))?;
        let mut ftp =
            suppaftp::FtpStream::connect_timeout(address, CONNECT_TIMEOUT).map_err(failed)?;
        ftp.login(user.as_str(), password.as_str())
            .map_err(failed)?;
        ftp.transfer_type(suppaftp::types::FileType::Binary)
            .map_err(failed)?;
        let done = match operation.as_str() {
            "list" => {
                let directory = Some(path.as_str()).filter(|path| !path.is_empty());
                let names = ftp.nlst(directory).map_err(failed)?;
                Done::Result(Value::Array(
                    names
                        .into_iter()
                        .map(|name| json!({ "name": name }))
                        .collect(),
                ))
            }
            "download" => {
                let size = ftp.size(&path).unwrap_or(0);
                if size as u64 > MAX_FILE_BYTES {
                    return Err("FTP: files are limited to 50 MB".to_owned());
                }
                Done::Download(ftp.retr_as_buffer(&path).map_err(failed)?.into_inner())
            }
            "upload" => {
                let data = upload.unwrap_or_default();
                let bytes = ftp.put_file(&path, &mut data.as_slice()).map_err(failed)?;
                Done::Result(json!([{ "path": path, "bytes": bytes }]))
            }
            "delete" => {
                ftp.rm(&path).map_err(failed)?;
                Done::Result(json!([{ "path": path, "deleted": true }]))
            }
            "rename" => {
                ftp.rename(&path, &new_path).map_err(failed)?;
                Done::Result(json!([{ "path": new_path }]))
            }
            other => {
                return Err(format!(
                    "FTP has no operation `{other}`; use list, download, upload, delete or rename"
                ));
            }
        };
        let _ = ftp.quit();
        Ok(done)
    })
    .await?;
    match done {
        Done::Result(value) => Ok(value),
        Done::Download(data) => downloaded(with, session, &remote, data),
    }
}

async fn ssh(with: &Value, session: &Session) -> Result<Value, String> {
    allowed(session, "SSH")?;
    let host = required(with, "host", "SSH")?;
    let user = text(with, "user");
    // A leading dash would be read by ssh as an option.
    if host.starts_with('-') || user.starts_with('-') {
        return Err("SSH: the host and user cannot start with `-`".to_owned());
    }
    let destination = if user.is_empty() {
        host.to_owned()
    } else {
        format!("{user}@{host}")
    };
    let port = port(with, 22)?.to_string();
    let mut options = vec![
        "-o".to_owned(),
        "BatchMode=yes".to_owned(),
        "-o".to_owned(),
        format!("ConnectTimeout={}", CONNECT_TIMEOUT.as_secs()),
    ];
    if !text(with, "identityFile").is_empty() {
        options.extend(["-i".to_owned(), text(with, "identityFile").to_owned()]);
    }
    if !text(with, "knownHostsFile").is_empty() {
        options.extend([
            "-o".to_owned(),
            format!("UserKnownHostsFile={}", text(with, "knownHostsFile")),
        ]);
    }
    match text_or(with, "operation", "execute") {
        "execute" => {
            let mut command = Command::new("ssh");
            command.args(&options).args([
                "-p",
                &port,
                "--",
                &destination,
                required(with, "command", "SSH")?,
            ]);
            let output = blocking(move || run_program(command)).await?;
            // 255 is ssh's own code for not getting a connection.
            if output.code == 255 {
                return Err(format!("SSH: {}", output.stderr.trim()));
            }
            Ok(
                json!([{ "code": output.code, "stdout": output.stdout.trim_end(), "stderr": output.stderr.trim_end() }]),
            )
        }
        operation @ ("upload" | "download") => {
            let remote = required(with, "path", "SSH")?;
            let local = required(with, "localPath", "SSH")?;
            let local_path: PathBuf = session.disk_path(local)?;
            let remote_spec = format!("{destination}:{remote}");
            let mut command = Command::new("scp");
            command.args(&options).args(["-P", &port, "--"]);
            if operation == "upload" {
                command.arg(&local_path).arg(&remote_spec);
            } else {
                if let Some(parent) = local_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| format!("SSH: {error}"))?;
                }
                command.arg(&remote_spec).arg(&local_path);
            }
            blocking(move || succeed(command)).await?;
            Ok(json!([{ "path": remote, "localPath": local }]))
        }
        other => Err(format!(
            "SSH has no operation `{other}`; use execute, upload or download"
        )),
    }
}

/// Git with everything that could make a repository run programs turned off.
fn git_command(folder: &Path, with: &Value) -> Command {
    let nothing = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut command = Command::new("git");
    command
        .current_dir(folder)
        .env_clear()
        .envs(std::env::vars_os().filter(|(key, _)| !key.to_string_lossy().starts_with("GIT_")))
        .env("GIT_CONFIG_GLOBAL", nothing)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    for setting in [
        format!("core.hooksPath={nothing}"),
        "core.fsmonitor=false".to_owned(),
        "core.symlinks=false".to_owned(),
        "safe.bareRepository=explicit".to_owned(),
        "protocol.ext.allow=never".to_owned(),
        "protocol.file.allow=never".to_owned(),
        "credential.helper=".to_owned(),
        format!(
            "user.name={}",
            text_or(with, "authorName", "OWS Playground")
        ),
        format!(
            "user.email={}",
            text_or(with, "authorEmail", "playground@localhost")
        ),
    ] {
        command.args(["-c", &setting]);
    }
    command
}

async fn git(with: &Value, session: &Session) -> Result<Value, String> {
    let repository = text_or(with, "repository", "repo").to_owned();
    let folder = session.disk_path(&repository)?;
    if folder == session.disk_path("")? {
        return Err("Git: `repository` must name a folder inside the files folder".to_owned());
    }
    let operation = text_or(with, "operation", "status").to_owned();
    let with = with.clone();
    blocking(move || {
        if operation == "clone" {
            let url = required(&with, "url", "Git")?;
            if !url.starts_with("https://") && !url.starts_with("http://") {
                return Err("Git: only http and https addresses can be cloned".to_owned());
            }
            let parent = folder.parent().ok_or("Git: invalid repository folder")?;
            std::fs::create_dir_all(parent).map_err(|error| format!("Git: {error}"))?;
            let mut command = git_command(parent, &with);
            command.args(["clone", "--quiet", "--", url]).arg(&folder);
            succeed(command)?;
            return Ok(json!([{ "repository": repository, "cloned": true }]));
        }
        std::fs::create_dir_all(&folder).map_err(|error| format!("Git: {error}"))?;
        // Naming the `.git` folder keeps git from treating other files as a repository.
        let git_dir = folder.join(".git");
        let git = || {
            let mut command = git_command(&folder, &with);
            command.arg("--git-dir").arg(&git_dir).arg("--work-tree").arg(&folder);
            command
        };
        if operation != "init" && !git_dir.is_dir() {
            return Err(format!("Git: `{repository}` is not a repository; use the init or clone operation first"));
        }
        let mut command = git();
        match operation.as_str() {
            "init" => {
                command.args(["init", "--quiet"]);
                succeed(command)?;
                Ok(json!([{ "repository": repository, "initialized": true }]))
            }
            "add" => {
                let files: Vec<&str> = with["files"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|f| !f.is_empty()).collect();
                command.args(["add", "--"]).args(if files.is_empty() { vec!["."] } else { files });
                succeed(command)?;
                Ok(json!([{ "added": true }]))
            }
            "commit" => {
                command.args(["commit", "--quiet", "--no-gpg-sign", "-m", required(&with, "message", "Git")?]);
                succeed(command)?;
                let mut head = git();
                head.args(["rev-parse", "HEAD"]);
                Ok(json!([{ "commit": succeed(head)?.trim() }]))
            }
            "status" => {
                command.args(["status", "--porcelain"]);
                let files: Vec<Value> = succeed(command)?
                    .lines()
                    .filter_map(|line| Some(json!({ "status": line.get(..2)?.trim(), "path": line.get(3..)? })))
                    .collect();
                Ok(Value::Array(files))
            }
            "log" => {
                let count = number(&with, "count", 10)?.clamp(1, 1000).to_string();
                command.args(["log", "-n", &count, "--date=iso-strict", "--pretty=format:%H%x1f%an%x1f%ad%x1f%s"]);
                let commits: Vec<Value> = succeed(command)?
                    .lines()
                    .filter_map(|line| {
                        let mut parts = line.split('\u{1f}');
                        Some(json!({ "commit": parts.next()?, "author": parts.next()?, "date": parts.next()?, "message": parts.next()? }))
                    })
                    .collect();
                Ok(Value::Array(commits))
            }
            operation @ ("push" | "pull") => {
                command.args([operation, "--quiet"]);
                if operation == "pull" {
                    command.arg("--ff-only");
                }
                succeed(command)?;
                Ok(json!([{ operation: true }]))
            }
            other => Err(format!("Git has no operation `{other}`; use init, clone, add, commit, status, log, push or pull")),
        }
    })
    .await
}

fn attributes(with: &Value) -> Vec<(String, std::collections::HashSet<String>)> {
    with["values"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| (key.clone(), items(value).iter().map(display).collect()))
        .collect()
}

fn ldap(with: &Value) -> Result<Value, String> {
    let url = required(with, "url", "LDAP")?;
    let failed = |error: ldap3::LdapError| format!("LDAP: {error}");
    let operation = text_or(with, "operation", "search");
    // Checked before connecting, so a half-filled node says so at once.
    match operation {
        "search" => required(with, "baseDn", "LDAP")?,
        "create" | "update" | "delete" => required(with, "dn", "LDAP")?,
        other => {
            return Err(format!(
                "LDAP has no operation `{other}`; use search, create, update or delete"
            ));
        }
    };
    let settings = ldap3::LdapConnSettings::new().set_conn_timeout(CONNECT_TIMEOUT);
    let mut connection = ldap3::LdapConn::with_settings(settings, url).map_err(failed)?;
    if !text(with, "bindDn").is_empty() {
        // An empty password would make this an anonymous bind that looks like a successful login.
        let password = required(with, "password", "LDAP")?;
        connection
            .with_timeout(CONNECT_TIMEOUT)
            .simple_bind(text(with, "bindDn"), password)
            .map_err(failed)?
            .success()
            .map_err(failed)?;
    }
    let result = match operation {
        "search" => {
            let scope = match text_or(with, "scope", "sub") {
                "base" => ldap3::Scope::Base,
                "one" => ldap3::Scope::OneLevel,
                _ => ldap3::Scope::Subtree,
            };
            let mut wanted: Vec<&str> = with["attributes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|a| !a.is_empty())
                .collect();
            if wanted.is_empty() {
                wanted.push("*");
            }
            let (entries, _) = connection
                .with_timeout(CONNECT_TIMEOUT)
                .search(
                    required(with, "baseDn", "LDAP")?,
                    scope,
                    text_or(with, "filter", "(objectClass=*)"),
                    wanted,
                )
                .map_err(failed)?
                .success()
                .map_err(failed)?;
            Value::Array(
                entries
                    .into_iter()
                    .map(|entry| {
                        let entry = ldap3::SearchEntry::construct(entry);
                        let mut fields = Map::new();
                        fields.insert("dn".to_owned(), json!(entry.dn));
                        for (name, mut values) in entry.attrs {
                            let value = if values.len() == 1 {
                                json!(values.remove(0))
                            } else {
                                json!(values)
                            };
                            fields.insert(name, value);
                        }
                        Value::Object(fields)
                    })
                    .collect(),
            )
        }
        _ => {
            let dn = required(with, "dn", "LDAP")?;
            let attributes = attributes(with);
            if operation != "delete" && attributes.is_empty() {
                return Err(format!(
                    "LDAP needs attributes in `values` to {operation} an entry"
                ));
            }
            connection.with_timeout(CONNECT_TIMEOUT);
            let outcome = match operation {
                "create" => connection.add(dn, attributes),
                "update" => connection.modify(
                    dn,
                    attributes
                        .into_iter()
                        .map(|(name, values)| ldap3::Mod::Replace(name, values))
                        .collect(),
                ),
                _ => connection.delete(dn),
            };
            outcome.map_err(failed)?.success().map_err(failed)?;
            json!([{ "dn": dn, "operation": operation }])
        }
    };
    let _ = connection.unbind();
    Ok(result)
}

async fn send_email(with: &Value, input: &Value) -> Result<Value, String> {
    use lettre::message::header::ContentType;
    use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::{Message, SmtpTransport, Transport};

    let host = required(with, "host", "Send Email")?.to_owned();
    let security = text_or(with, "security", "starttls").to_owned();
    let port = port(with, if security == "tls" { 465 } else { 587 })?;
    let failed = |error: &dyn std::fmt::Display| format!("Send Email: {error}");
    let addresses = |key: &str| -> Result<Vec<Mailbox>, String> {
        text(with, key)
            .split([',', ';'])
            .map(str::trim)
            .filter(|address| !address.is_empty())
            .map(|address| {
                address.parse().map_err(|error| {
                    format!("Send Email: `{address}` is not an email address: {error}")
                })
            })
            .collect()
    };
    let from = addresses("from")?
        .into_iter()
        .next()
        .ok_or("Send Email needs a sender in `from`")?;
    let to = addresses("to")?;
    if to.is_empty() {
        return Err("Send Email needs a recipient in `to`".to_owned());
    }
    let mut message = Message::builder().from(from).subject(text(with, "subject"));
    for address in to {
        message = message.to(address);
    }
    for address in addresses("cc")? {
        message = message.cc(address);
    }
    for address in addresses("bcc")? {
        message = message.bcc(address);
    }
    let plain = SinglePart::plain(text(with, "text").to_owned());
    let body = match text(with, "html") {
        "" => MultiPart::mixed().singlepart(plain),
        html => MultiPart::mixed().multipart(
            MultiPart::alternative()
                .singlepart(plain)
                .singlepart(SinglePart::html(html.to_owned())),
        ),
    };
    let first = items(input).into_iter().next().unwrap_or(Value::Null);
    let mut body = body;
    for property in with["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|p| !p.is_empty())
    {
        let file = file_in(&first, property, "Send Email")?;
        let kind = ContentType::parse(
            file.to_value()["mimeType"]
                .as_str()
                .unwrap_or("application/octet-stream"),
        )
        .map_err(|error| failed(&error))?;
        body = body.singlepart(Attachment::new(file.name).body(file.data, kind));
    }
    let message = message.multipart(body).map_err(|error| failed(&error))?;
    let user = text(with, "user").to_owned();
    let password = text(with, "password").to_owned();
    blocking(move || {
        let transport = match security.as_str() {
            "starttls" => SmtpTransport::starttls_relay(&host).map_err(|error| format!("Send Email: {error}"))?,
            "tls" => SmtpTransport::relay(&host).map_err(|error| format!("Send Email: {error}"))?,
            // Unencrypted, for a mail server on this machine or a trusted network.
            "none" => SmtpTransport::builder_dangerous(&host),
            other => return Err(format!("Send Email has no security `{other}`; use starttls, tls or none")),
        };
        let mut transport = transport.port(port).timeout(Some(CONNECT_TIMEOUT));
        if !user.is_empty() {
            transport = transport.credentials(Credentials::new(user, password));
        }
        let response = transport.build().send(&message).map_err(|error| format!("Send Email: {error}"))?;
        Ok(json!([{ "accepted": response.is_positive(), "response": response.message().collect::<Vec<_>>().join(" ") }]))
    })
    .await
}
