//! A real [`ProcessRunner`] backed by `tokio::process`.
//!
//! The runtime is deny-by-default for process execution: the default runner is
//! a no-op that rejects every process. [`TokioProcessRunner`] is an opt-in
//! runner that actually executes shell commands, scripts and containers, with
//! explicit switches for each capability.

#[cfg(not(target_family = "wasm"))]
use std::collections::HashMap;
#[cfg(not(target_family = "wasm"))]
use std::process::Stdio;

use ows_core::WorkflowError;
#[cfg(not(target_family = "wasm"))]
use ows_core::{ContainerSpec, ProcessResult, ProcessRunner};
use serde_json::Value;
#[cfg(not(target_family = "wasm"))]
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
#[cfg(not(target_family = "wasm"))]
use tokio::process::Command;

#[cfg(not(target_family = "wasm"))]
/// Executes processes with `tokio::process`.
///
/// By default scripts and containers are both disabled; enable them explicitly
/// with [`TokioProcessRunner::allow_scripts`] and
/// [`TokioProcessRunner::allow_containers`].
#[derive(Debug, Clone)]
pub struct TokioProcessRunner {
    allow_scripts: bool,
    allow_containers: bool,
    allow_volumes: bool,
    docker: String,
}

#[cfg(not(target_family = "wasm"))]
impl Default for TokioProcessRunner {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(target_family = "wasm"))]
impl TokioProcessRunner {
    /// Creates a runner with process execution disabled.
    pub fn new() -> Self {
        Self {
            allow_scripts: false,
            allow_containers: false,
            allow_volumes: false,
            docker: "docker".to_string(),
        }
    }

    /// Enables shell and script execution.
    pub fn allow_scripts(mut self) -> Self {
        self.allow_scripts = true;
        self
    }

    /// Enables container execution (via the Docker CLI).
    pub fn allow_containers(mut self) -> Self {
        self.allow_containers = true;
        self
    }

    /// Lets containers mount host paths, which gives a workflow that host's
    /// files. Needs [`TokioProcessRunner::allow_containers`] as well.
    pub fn allow_volumes(mut self) -> Self {
        self.allow_volumes = true;
        self
    }

    /// Sets the container runtime executable (default `docker`).
    pub fn with_docker(mut self, docker: impl Into<String>) -> Self {
        self.docker = docker.into();
        self
    }

    async fn run(
        &self,
        program: &str,
        args: &[String],
        env: &HashMap<String, String>,
        stdin: Option<String>,
        directory: Option<&str>,
    ) -> Result<ProcessResult, WorkflowError> {
        let mut command = Command::new(program);
        if let Some(directory) = directory {
            command.current_dir(directory);
        }
        command
            .args(args)
            .envs(env)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = command.spawn().map_err(|e| {
            crate::error::communication_error(500, format!("failed to spawn `{program}`: {e}"))
        })?;

        if let Some(input) = stdin {
            if let Some(mut handle) = child.stdin.take() {
                let _ = handle.write_all(input.as_bytes()).await;
                let _ = handle.shutdown().await;
            }
        }

        let output = child.wait_with_output().await.map_err(|e| {
            crate::error::communication_error(500, format!("failed to await `{program}`: {e}"))
        })?;

        Ok(ProcessResult {
            code: output.status.code(),
            stdout: Some(String::from_utf8_lossy(&output.stdout).into_owned()),
            stderr: Some(String::from_utf8_lossy(&output.stderr).into_owned()),
        })
    }
}

#[cfg(not(target_family = "wasm"))]
#[async_trait::async_trait]
impl ProcessRunner for TokioProcessRunner {
    async fn run_shell(
        &self,
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
        stdin: Option<String>,
    ) -> Result<ProcessResult, WorkflowError> {
        self.run_shell_in(None, command, args, env, stdin).await
    }

    async fn run_shell_in(
        &self,
        directory: Option<&str>,
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
        stdin: Option<String>,
    ) -> Result<ProcessResult, WorkflowError> {
        if !self.allow_scripts {
            return Err(crate::error::policy_error(
                "shell execution is disabled; configure TokioProcessRunner::allow_scripts",
            ));
        }
        // A command line, such as `python3 app.py`, needs a shell to read it.
        #[cfg(unix)]
        if command.contains(|c: char| c.is_whitespace() || "|&;<>()$`".contains(c)) {
            // A command that names `$1` or `$@` places the arguments itself;
            // otherwise they are added to its end.
            let places = (1..=9).any(|n| command.contains(&format!("${n}")))
                || ["$@", "$*", "$#", "${"].iter().any(|p| command.contains(p));
            let line = if places {
                command.to_string()
            } else {
                format!("{command} \"$@\"")
            };
            let mut shell = vec!["-c".to_string(), line, "sh".to_string()];
            shell.extend(args.iter().cloned());
            return self.run("sh", &shell, env, stdin, directory).await;
        }
        self.run(command, args, env, stdin, directory).await
    }

    async fn run_script(
        &self,
        language: &str,
        code: &str,
        args: &[String],
        env: &HashMap<String, String>,
        stdin: Option<String>,
    ) -> Result<ProcessResult, WorkflowError> {
        if !self.allow_scripts {
            return Err(crate::error::policy_error(
                "script execution is disabled; configure TokioProcessRunner::allow_scripts",
            ));
        }
        let (program, mut program_args) = script_interpreter(language).ok_or_else(|| {
            crate::error::semantic_error(format!("unsupported script language `{language}`"))
        })?;
        program_args.push(code.to_string());
        program_args.extend(args.iter().cloned());
        self.run(program, &program_args, env, stdin, None).await
    }

    async fn run_container(
        &self,
        image: &str,
        args: &[String],
        env: &HashMap<String, String>,
        stdin: Option<String>,
    ) -> Result<ProcessResult, WorkflowError> {
        self.run_container_spec(&ContainerSpec {
            image: image.to_string(),
            arguments: args.to_vec(),
            environment: env.clone(),
            stdin,
            ..ContainerSpec::default()
        })
        .await
    }

    async fn run_container_spec(
        &self,
        spec: &ContainerSpec,
    ) -> Result<ProcessResult, WorkflowError> {
        if !self.allow_containers {
            return Err(crate::error::policy_error(
                "container execution is disabled; configure TokioProcessRunner::allow_containers",
            ));
        }
        if !spec.volumes.is_empty() && !self.allow_volumes {
            return Err(crate::error::policy_error(
                "mounting host paths is disabled; configure TokioProcessRunner::allow_volumes",
            ));
        }
        let mut spec = spec.clone();
        let cleanup = spec.lifetime.as_ref().map(|(cleanup, _)| cleanup.clone());
        let delay = spec.lifetime.as_ref().and_then(|(_, after)| *after);
        // Deleting it later needs a name to delete it by.
        if cleanup.as_deref() == Some("eventually") && spec.name.is_none() {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            spec.name = Some(format!("ows-{}-{next}", std::process::id()));
        }
        let result = self
            .run(
                &self.docker,
                &docker_arguments(&spec),
                &HashMap::new(),
                spec.stdin.clone(),
                None,
            )
            .await;
        if cleanup.as_deref() == Some("eventually") {
            if let (Some(name), Some(delay)) = (spec.name.clone(), delay) {
                let docker = self.docker.clone();
                // Only as long as this process lives.
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    let removed = Command::new(docker)
                        .args(["rm", "-f", &name])
                        .output()
                        .await;
                    if let Err(error) = removed {
                        tracing::warn!(%error, %name, "could not delete the container");
                    }
                });
            }
        }
        result
    }

    async fn converse(
        &self,
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
        messages: &[Value],
    ) -> Result<Vec<Value>, WorkflowError> {
        if !self.allow_scripts {
            return Err(crate::error::policy_error(
                "running a program is disabled; configure TokioProcessRunner::allow_scripts",
            ));
        }
        let failed = |what: &str, error: std::io::Error| {
            crate::error::communication_error(500, format!("failed to {what} `{command}`: {error}"))
        };
        // The child is killed when dropped, so a timeout or an error ends it.
        let mut child = Command::new(command)
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| failed("spawn", error))?;
        let (Some(mut input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(crate::error::runtime_error("the program has no pipes"));
        };
        let mut lines = BufReader::new(output).lines();
        let mut answers = Vec::new();
        for message in messages {
            input
                .write_all(format!("{message}\n").as_bytes())
                .await
                .map_err(|error| failed("write to", error))?;
            let Some(id) = message.get("id") else {
                continue;
            };
            loop {
                let line = lines
                    .next_line()
                    .await
                    .map_err(|error| failed("read from", error))?
                    .ok_or_else(|| {
                        crate::error::communication_error(
                            500,
                            format!("`{command}` ended without answering"),
                        )
                    })?;
                // Anything that is not the answer is a log line or a notification.
                let Ok(reply) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if reply.get("id") == Some(id) && reply.get("method").is_none() {
                    answers.push(reply);
                    break;
                }
            }
        }
        Ok(answers)
    }
}

/// Makes a script's named arguments variables of the script.
pub(crate) fn with_variables(
    language: &str,
    code: &str,
    variables: &serde_json::Map<String, Value>,
) -> Result<String, WorkflowError> {
    let mut script = String::new();
    for (name, value) in variables {
        let identifier = name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !identifier {
            return Err(crate::error::semantic_error(format!(
                "the script argument `{name}` is not a variable name"
            )));
        }
        // A JSON string literal is also a literal in JavaScript and Python.
        let literal = Value::String(value.to_string()).to_string();
        script.push_str(&match language {
            "js" | "javascript" | "node" => {
                format!("const {name} = JSON.parse({literal});\n")
            }
            "python" | "python3" => {
                format!("{name} = __import__(\"json\").loads({literal})\n")
            }
            "sh" | "shell" | "bash" => {
                let text = match value {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                format!("{name}='{}'\n", text.replace('\'', "'\\''"))
            }
            other => {
                return Err(crate::error::semantic_error(format!(
                    "named script arguments are not supported for `{other}`"
                )))
            }
        });
    }
    script.push_str(code);
    Ok(script)
}

#[cfg(not(target_family = "wasm"))]
/// The arguments of `docker run` for a container.
fn docker_arguments(spec: &ContainerSpec) -> Vec<String> {
    let mut args = vec!["run".to_string(), "-i".to_string()];
    // `never` and `eventually` keep the container after it has run.
    let keep = spec
        .lifetime
        .as_ref()
        .is_some_and(|(cleanup, _)| cleanup != "always");
    if !keep {
        args.push("--rm".to_string());
    }
    if let Some(policy) = &spec.pull_policy {
        let policy = match policy.as_str() {
            "ifNotPresent" => "missing",
            other => other,
        };
        args.extend(["--pull".to_string(), policy.to_string()]);
    }
    let mut option = |flag: &str, value: String| args.extend([flag.to_string(), value]);
    if let Some(name) = &spec.name {
        option("--name", name.clone());
    }
    for (host, container) in &spec.ports {
        option("-p", format!("{host}:{container}"));
    }
    for (host, container) in &spec.volumes {
        option("-v", format!("{host}:{container}"));
    }
    for (key, value) in &spec.environment {
        option("-e", format!("{key}={value}"));
    }
    // An image or name starting with `-` must not be read as an option.
    args.extend(["--".to_string(), spec.image.clone()]);
    match &spec.command {
        Some(command) => {
            args.extend(["sh", "-c", command.as_str(), "sh"].map(String::from));
            args.extend(spec.arguments.iter().cloned());
        }
        None => args.extend(spec.arguments.iter().cloned()),
    }
    args
}

#[cfg(not(target_family = "wasm"))]
/// Returns the interpreter program and the flag used to pass inline code.
fn script_interpreter(language: &str) -> Option<(&'static str, Vec<String>)> {
    let (program, flag) = match language {
        "python" | "python3" => ("python3", "-c"),
        "node" | "javascript" | "js" => ("node", "-e"),
        "bash" => ("bash", "-c"),
        "sh" | "shell" => ("sh", "-c"),
        "ruby" => ("ruby", "-e"),
        "php" => ("php", "-r"),
        "perl" => ("perl", "-e"),
        _ => return None,
    };
    Some((program, vec![flag.to_string()]))
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    #[test]
    fn interpreter_mapping() {
        assert_eq!(script_interpreter("python3").unwrap().0, "python3");
        assert_eq!(script_interpreter("bash").unwrap().0, "bash");
        assert!(script_interpreter("unknown").is_none());
    }

    #[test]
    fn a_container_lifetime_and_pull_policy_reach_docker() {
        let spec = |cleanup: &str| ContainerSpec {
            image: "alpine".into(),
            lifetime: Some((cleanup.into(), None)),
            pull_policy: Some("ifNotPresent".into()),
            ..Default::default()
        };
        assert_eq!(
            docker_arguments(&spec("never")).join(" "),
            "run -i --pull missing -- alpine"
        );
        assert_eq!(
            docker_arguments(&spec("always")).join(" "),
            "run -i --rm --pull missing -- alpine"
        );
    }

    #[test]
    fn a_container_carries_all_of_its_settings() {
        let spec = ContainerSpec {
            image: "alpine".into(),
            name: Some("job".into()),
            command: Some("echo $1".into()),
            ports: vec![(8080, 80)],
            volumes: vec![("/data".into(), "/in".into())],
            arguments: vec!["hi".into()],
            ..ContainerSpec::default()
        };
        assert_eq!(
            docker_arguments(&spec).join(" "),
            "run -i --rm --name job -p 8080:80 -v /data:/in -- alpine sh -c echo $1 sh hi"
        );
    }

    #[tokio::test]
    async fn volumes_need_their_own_permission() {
        let runner = TokioProcessRunner::new().allow_containers();
        let spec = ContainerSpec {
            image: "alpine".into(),
            volumes: vec![("/".into(), "/host".into())],
            ..ContainerSpec::default()
        };
        let err = runner.run_container_spec(&spec).await.unwrap_err();
        assert_eq!(err.kind, ows_core::ErrorKind::Policy);
    }

    #[tokio::test]
    async fn denies_by_default() {
        let runner = TokioProcessRunner::new();
        let err = runner
            .run_shell("echo", &[], &HashMap::new(), None)
            .await
            .unwrap_err();
        assert_eq!(err.kind, ows_core::ErrorKind::Policy);
        let err = runner
            .run_container("hello-world", &[], &HashMap::new(), None)
            .await
            .unwrap_err();
        assert_eq!(err.kind, ows_core::ErrorKind::Policy);
    }

    #[tokio::test]
    async fn runs_a_shell_command_when_allowed() {
        let runner = TokioProcessRunner::new().allow_scripts();
        let result = runner
            .run_shell("echo", &["hello".to_string()], &HashMap::new(), None)
            .await
            .unwrap();
        assert_eq!(result.code, Some(0));
        assert!(result.stdout.unwrap().contains("hello"));
    }

    #[tokio::test]
    async fn runs_a_script_and_feeds_stdin() {
        let runner = TokioProcessRunner::new().allow_scripts();
        let result = runner
            .run_script(
                "bash",
                "cat",
                &[],
                &HashMap::new(),
                Some("from-stdin".to_string()),
            )
            .await
            .unwrap();
        assert!(result.stdout.unwrap().contains("from-stdin"));
    }

    #[tokio::test]
    async fn unsupported_language_errors() {
        let runner = TokioProcessRunner::new().allow_scripts();
        let err = runner
            .run_script("cobol", "DISPLAY 'x'.", &[], &HashMap::new(), None)
            .await
            .unwrap_err();
        assert_eq!(err.kind, ows_core::ErrorKind::Semantic);
    }
}
