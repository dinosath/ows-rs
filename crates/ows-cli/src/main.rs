//! The `ows` command line interface.
//!
//! This is a thin wrapper around the library. All logic lives in the
//! `ows` and `ows-dsl` crates (and the conformance module in
//! `ows_cli::conformance`).

use std::io::{self, Read, Write};
use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "ows", about = "Open Workflow Specification runtime", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Validates a workflow definition.
    Validate {
        /// The workflow definition file (YAML or JSON).
        file: PathBuf,
    },
    /// Compiles a workflow definition to executable IR.
    Compile {
        /// The workflow definition file (YAML or JSON).
        file: PathBuf,
    },
    /// Runs a workflow definition to completion. If it declares input and
    /// --input is omitted, JSON/YAML input is read interactively from stdin.
    Run {
        /// The workflow definition file (YAML or JSON).
        file: PathBuf,
        /// The workflow input as a YAML/JSON file; omit it to be prompted when
        /// the workflow declares input.
        #[arg(long)]
        input: Option<PathBuf>,
        /// Novel URL to pass as `novel_url` workflow input.
        #[arg(long = "url", visible_alias = "novel-url", conflicts_with = "input")]
        novel_url: Option<String>,
        /// First chapter to pass as `chapter_from` workflow input.
        #[arg(
            long = "from",
            visible_alias = "chapter-from",
            conflicts_with = "input"
        )]
        chapter_from: Option<u64>,
        /// Last chapter to pass as `chapter_to` workflow input.
        #[arg(long = "to", visible_alias = "chapter-to", conflicts_with = "input")]
        chapter_to: Option<u64>,
        /// Save the final workflow output to this file instead of stdout.
        #[arg(long)]
        output: Option<PathBuf>,
        #[command(flatten)]
        options: Options,
    },
    /// Runs a workflow each time PostgreSQL sends a notification, which is the workflow's
    /// input, until interrupted.
    Listen {
        /// The workflow definition file (YAML or JSON).
        file: PathBuf,
        /// The settings of n8n's Postgres Trigger as a YAML/JSON file. `credentialsSecret`
        /// names a secret holding the connection settings as JSON.
        #[arg(long, value_name = "FILE")]
        postgres: PathBuf,
        #[command(flatten)]
        options: Options,
    },
    /// Runs the OWS Conformance Test Kit against this runtime.
    Conformance {
        /// Path to the OWS specification repository (containing `ctk/features`).
        #[arg(long)]
        ctk: Option<PathBuf>,
        /// Output report file (JSON).
        #[arg(long)]
        output: Option<PathBuf>,
        /// Also run network-dependent scenarios (requires network access).
        #[arg(long)]
        include_network: bool,
    },
}

/// What the runtime of `run` and `listen` may do and is given.
#[derive(clap::Args)]
struct Options {
    /// Allow outbound network access (deny-by-default).
    #[arg(long)]
    allow_network: bool,
    /// Allow workflows to read local files through `file://` addresses
    /// (deny-by-default).
    #[arg(long)]
    allow_files: bool,
    /// Allow shell/script execution for `run` tasks (deny-by-default).
    #[arg(long)]
    allow_scripts: bool,
    /// Allow container execution for `run` tasks via Docker (deny-by-default).
    #[arg(long)]
    allow_containers: bool,
    /// Allow containers to mount host directories (deny-by-default).
    #[arg(long)]
    allow_volumes: bool,
    /// The folder the `core.*` nodes read and write files in, SQLite databases among
    /// them. Without it files are kept in memory.
    #[arg(long, value_name = "DIRECTORY")]
    files_dir: Option<PathBuf>,
    /// A secret as `NAME=VALUE` (repeatable), exposed as `$secrets`. A declared secret
    /// not given here is read from `OWS_SECRET_<NAME>`.
    #[arg(long = "secret", value_name = "NAME=VALUE")]
    secrets: Vec<String>,
    /// A catalog as `ENDPOINT=PATH` (repeatable); the file is parsed and
    /// served for the workflow's `use.catalogs` endpoint.
    #[arg(long = "catalog", value_name = "ENDPOINT=PATH")]
    catalogs: Vec<String>,
    /// Enable the filesystem catalog resolver (for `file://` endpoints).
    #[arg(long)]
    catalog_files: bool,
    /// Where `name:version@default` calls come from: a directory, or the
    /// URL of a catalog.
    #[arg(long, value_name = "DIRECTORY|URL")]
    default_catalog: Option<String>,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    match cli.command {
        Command::Validate { file } => {
            let def = ows_dsl::from_file(&file).unwrap_or_else(|e| {
                eprintln!("error: {e}");
                std::process::exit(1);
            });
            let report = ows_dsl::validate(&def);
            if report.is_valid() {
                println!("valid");
            } else {
                for issue in &report.issues {
                    println!("{:?}", issue);
                }
                std::process::exit(1);
            }
        }
        Command::Compile { file } => {
            let def = ows_dsl::from_file(&file).unwrap_or_else(|e| {
                eprintln!("error: {e}");
                std::process::exit(1);
            });
            let report = ows_dsl::validate(&def);
            if !report.is_valid() {
                for issue in &report.issues {
                    eprintln!("validation issue: {:?}", issue);
                }
                std::process::exit(1);
            }
            let runtime = ows_core_nodes::register(
                ows::Runtime::builder(),
                Default::default(),
                std::sync::Arc::new(ows_core_nodes::host::Headless::default()),
            )
            .build()
            .expect("runtime build");
            let compiled = runtime.compile(&def).unwrap_or_else(|e| {
                eprintln!("error: {e}");
                std::process::exit(1);
            });
            let summary = serde_json::json!({
                "workflow": {
                    "namespace": compiled.id.namespace,
                    "name": compiled.id.name,
                    "version": compiled.id.version,
                },
                "tasks": compiled.tasks.len(),
                "task_types": compiled.tasks.iter().map(|t| t.type_name()).collect::<Vec<_>>(),
                "timeout_ms": compiled.timeout.map(|d| d.as_millis()),
                "schedule": compiled.schedule.is_some(),
            });
            println!("{}", serde_json::to_string_pretty(&summary).unwrap());
        }
        Command::Run {
            file,
            input,
            novel_url,
            chapter_from,
            chapter_to,
            output: output_path,
            options,
        } => {
            init_run_logging();
            let def = ows_dsl::from_file(&file).unwrap_or_else(|e| {
                eprintln!("error: {e}");
                std::process::exit(1);
            });
            let report = ows_dsl::validate(&def);
            if !report.is_valid() {
                for issue in &report.issues {
                    eprintln!("validation issue: {:?}", issue);
                }
                std::process::exit(1);
            }

            let runtime = build_runtime(options).0;
            let wf = runtime
                .register_definition_resolved(&def)
                .await
                .expect("compile");
            if (chapter_from.is_some() || chapter_to.is_some()) && novel_url.is_none() {
                eprintln!("error: --from and --to require --url");
                std::process::exit(1);
            }
            let cli_input = novel_url.map(|url| {
                let mut value = serde_json::Map::new();
                value.insert("novel_url".to_string(), serde_json::Value::String(url));
                if let Some(chapter_from) = chapter_from {
                    value.insert("chapter_from".to_string(), serde_json::json!(chapter_from));
                }
                if let Some(chapter_to) = chapter_to {
                    value.insert("chapter_to".to_string(), serde_json::json!(chapter_to));
                }
                serde_json::Value::Object(value)
            });
            let input = match (input, cli_input) {
                (Some(_), Some(_)) => {
                    eprintln!("error: --input cannot be combined with --url, --from, or --to");
                    std::process::exit(1);
                }
                (Some(path), None) => {
                    let text = std::fs::read_to_string(&path).expect("read input");
                    serde_yaml::from_str(&text).expect("parse input as YAML")
                }
                (None, Some(value)) => value,
                (None, None) if def.input.is_some() => prompt_for_input(&def),
                (None, None) => serde_json::Value::Null,
            };
            match runtime.run(wf, input).await {
                Ok(result) => {
                    let rendered = serde_yaml::to_string(&result).unwrap_or_else(|error| {
                        eprintln!("error: serialize workflow output: {error}");
                        std::process::exit(1);
                    });
                    if let Some(path) = output_path {
                        std::fs::write(&path, rendered).unwrap_or_else(|error| {
                            eprintln!("error: write workflow output `{}`: {error}", path.display());
                            std::process::exit(1);
                        });
                        eprintln!("workflow output written to {}", path.display());
                    } else {
                        print!("{rendered}");
                    }
                }
                Err(err) => {
                    eprintln!(
                        "workflow faulted: {}",
                        serde_json::to_string_pretty(&err.problem).unwrap()
                    );
                    std::process::exit(1);
                }
            }
        }
        Command::Listen {
            file,
            postgres,
            options,
        } => {
            init_run_logging();
            listen(file, postgres, options).await;
        }
        Command::Conformance {
            ctk,
            output,
            include_network,
        } => {
            let ctk_dir = ctk.unwrap_or_else(|| {
                let repo =
                    std::env::var("OWS_SPEC_REPO").unwrap_or_else(|_| "specification".to_string());
                PathBuf::from(repo).join("ctk").join("features")
            });
            let report = ows_cli::conformance::run_ctk_with(&ctk_dir, include_network).await;
            if let Some(out) = output {
                let text = serde_json::to_string_pretty(&report).unwrap();
                std::fs::write(out, text).expect("write report");
            }
            print_human(&report);
            if report.has_failures() {
                std::process::exit(1);
            }
        }
    }
}

/// Stops with a message.
fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("error: {message}");
    std::process::exit(1);
}

/// The runtime the options describe, with the `core.*` nodes, and what they know of each other.
fn build_runtime(options: Options) -> (ows::Runtime, Given) {
    let Options {
        allow_network,
        allow_files,
        allow_scripts,
        allow_containers,
        allow_volumes,
        files_dir,
        secrets,
        catalogs,
        catalog_files,
        default_catalog,
    } = options;
    let policy = ows_core::RuntimePolicy {
        allow_network,
        allow_file_access: allow_files,
        ..Default::default()
    };
    // Programs the nodes run (SSH, Execute Command) are allowed with scripts.
    let mut session = ows_core_nodes::Session::default()
        .with_network(policy.clone())
        .allowing_commands(allow_scripts);
    if let Some(folder) = files_dir {
        session = session.with_files_in(folder);
    }
    let session = std::sync::Arc::new(session);
    let mut builder = ows_core_nodes::register(
        ows::Runtime::builder().with_policy(policy),
        session.clone(),
        std::sync::Arc::new(ows_core_nodes::host::Headless::interactive()),
    );

    if allow_scripts || allow_containers || allow_volumes {
        let mut runner = ows::TokioProcessRunner::new();
        if allow_scripts {
            runner = runner.allow_scripts();
        }
        if allow_containers {
            runner = runner.allow_containers();
        }
        if allow_volumes {
            runner = runner.allow_volumes();
        }
        builder = builder.with_process(std::sync::Arc::new(runner));
    }

    let mut secret_map = std::collections::HashMap::new();
    for spec in &secrets {
        match spec.split_once('=') {
            Some((name, value)) => {
                secret_map.insert(name.to_string(), value.to_string());
            }
            None => {
                eprintln!("error: --secret must be NAME=VALUE, got `{spec}`");
                std::process::exit(1);
            }
        }
    }
    let secrets = std::sync::Arc::new(Secrets {
        given: ows_core::MapSecretResolver::new(secret_map),
        environment: ows_core::EnvSecretResolver::new(),
    });
    builder = builder.with_secret_resolver(secrets.clone());

    if let Some(location) = default_catalog {
        let root = if location.contains("://") {
            location
        } else {
            let path = std::fs::canonicalize(&location).unwrap_or_else(|e| {
                eprintln!("error: --default-catalog `{location}`: {e}");
                std::process::exit(1);
            });
            format!("file://{}", path.display())
        };
        builder = builder.with_default_catalog(root);
    }

    if catalog_files && catalogs.is_empty() {
        builder =
            builder.with_catalog_resolver(std::sync::Arc::new(ows::catalog::FileCatalogResolver));
    } else if !catalogs.is_empty() {
        let mut resolver = ows::catalog::StaticCatalogResolver::new();
        for spec in &catalogs {
            let Some((endpoint, path)) = spec.split_once('=') else {
                eprintln!("error: --catalog must be ENDPOINT=PATH, got `{spec}`");
                std::process::exit(1);
            };
            let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("error: read catalog `{path}`: {e}");
                std::process::exit(1);
            });
            let collection = ows::catalog::parse_catalog_document(&text).unwrap_or_else(|e| {
                eprintln!("error: parse catalog `{path}`: {e}");
                std::process::exit(1);
            });
            resolver.insert(endpoint, collection);
        }
        builder = builder.with_catalog_resolver(std::sync::Arc::new(resolver));
    }

    let runtime = builder.build().expect("runtime build");
    (runtime, Given { session, secrets })
}

/// What `listen` needs besides the runtime.
struct Given {
    session: std::sync::Arc<ows_core_nodes::Session>,
    secrets: std::sync::Arc<Secrets>,
}

async fn listen(file: PathBuf, settings: PathBuf, options: Options) {
    let def = ows_dsl::from_file(&file).unwrap_or_else(|e| fail(e));
    let report = ows_dsl::validate(&def);
    if !report.is_valid() {
        for issue in &report.issues {
            eprintln!("validation issue: {:?}", issue);
        }
        std::process::exit(1);
    }
    let text = std::fs::read_to_string(&settings)
        .unwrap_or_else(|e| fail(format!("read `{}`: {e}", settings.display())));
    let mut settings: serde_json::Value = serde_yaml::from_str(&text)
        .unwrap_or_else(|e| fail(format!("parse the trigger settings: {e}")));
    let (runtime, given) = build_runtime(options);
    if let Some(name) = settings["credentialsSecret"].as_str() {
        let secret = ows_core::SecretResolver::resolve(given.secrets.as_ref(), name)
            .unwrap_or_else(|| fail(format!("there is no secret `{name}`")));
        settings["credentials"] = serde_json::Value::String(secret);
    }
    let wf = runtime
        .register_definition_resolved(&def)
        .await
        .unwrap_or_else(|e| fail(e));
    let mut trigger = ows_core_nodes::PostgresTrigger::start(&settings, &given.session)
        .unwrap_or_else(|e| fail(e));
    eprintln!("listening; press Ctrl-C to stop");
    loop {
        let notification = tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            notification = trigger.next() => notification,
        };
        match notification {
            Some(Ok(payload)) => match runtime.run(wf.clone(), payload).await {
                Ok(result) => match serde_yaml::to_string(&result) {
                    Ok(rendered) => print!("---\n{rendered}"),
                    Err(error) => eprintln!("error: serialize workflow output: {error}"),
                },
                // One failed run does not stop the trigger.
                Err(err) => eprintln!(
                    "workflow faulted: {}",
                    serde_json::to_string_pretty(&err.problem).unwrap_or_default()
                ),
            },
            Some(Err(error)) => fail(error),
            None => break,
        }
    }
}

/// The secrets of `--secret`, then those of the environment.
struct Secrets {
    given: ows_core::MapSecretResolver,
    environment: ows_core::EnvSecretResolver,
}

impl ows_core::SecretResolver for Secrets {
    fn resolve(&self, name: &str) -> Option<String> {
        self.given
            .resolve(name)
            .or_else(|| self.environment.resolve(name))
    }
}

fn init_run_logging() {
    let filter = tracing_subscriber::EnvFilter::from_default_env()
        .add_directive("ows=debug".parse().expect("valid log directive"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(true)
        .try_init();
}

/// Prompts for a workflow's declared input when `run` is used interactively.
///
/// JSON is valid YAML, so accepting YAML here also accepts structured JSON.
/// Reading until EOF keeps the prompt useful for nested objects and arrays;
/// finish interactive input with Ctrl-D.
fn prompt_for_input(def: &ows_dsl::models::workflow::WorkflowDefinition) -> serde_json::Value {
    eprintln!("This workflow declares input.");
    if let Some(schema) = def.input.as_ref().and_then(|input| input.schema.as_ref()) {
        if let Ok(schema) = serde_yaml::to_string(schema) {
            eprintln!("Input schema:\n{schema}");
        }
    }
    eprintln!("Enter workflow input as JSON or YAML, then press Ctrl-D:");
    io::stderr().flush().expect("flush input prompt");

    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .unwrap_or_else(|error| {
            eprintln!("error: read workflow input: {error}");
            std::process::exit(1);
        });
    if text.trim().is_empty() {
        eprintln!("error: workflow input cannot be empty");
        std::process::exit(1);
    }
    serde_yaml::from_str(&text).unwrap_or_else(|error| {
        eprintln!("error: parse workflow input as JSON/YAML: {error}");
        std::process::exit(1);
    })
}

fn print_human(report: &ows_cli::conformance::ConformanceReport) {
    println!("OWS Conformance Report");
    println!("======================");
    for scenario in &report.scenarios {
        let status = match scenario.status {
            ows_cli::conformance::ScenarioStatus::Pass => "PASS",
            ows_cli::conformance::ScenarioStatus::Fail => "FAIL",
            ows_cli::conformance::ScenarioStatus::Skip => "SKIP",
        };
        println!("{status:4}  {}.{}", scenario.feature, scenario.name);
    }
    println!("----------------------");
    println!(
        "Total: {}  Pass: {}  Fail: {}  Skip: {}",
        report.total(),
        report.passes,
        report.failures,
        report.skips
    );
}
