//! The playground's workflow runner: validation, and a small interpreter that runs a definition
//! in the process (desktop) or in the page (web). Calls to HTTP endpoints go through the
//! platform's own client.

use crate::examples::WORKFLOW_EXAMPLES;
use crate::protocols::{call_a2a, call_mcp};
use futures_util::future::LocalBoxFuture;
use http::Method;
use ows_gpui_editor::{ValidationState, WorkflowExecutionStep};
use ows_nodes::{Host, Session};
use serde_json::{Map, Value, json};

pub(crate) fn validate_ows(source: &str) -> ValidationState {
    match ows_dsl::Workflow::from_json(source) {
        Ok(workflow) => {
            let errors = workflow
                .validate()
                .issues
                .into_iter()
                .map(|issue| match issue.instance {
                    Some(path) => format!("{path}: {}", issue.message),
                    None => issue.message,
                })
                .collect::<Vec<_>>();
            ValidationState {
                checking: false,
                valid: errors.is_empty(),
                errors,
            }
        }
        Err(error) => ValidationState {
            checking: false,
            valid: false,
            errors: vec![error.to_string()],
        },
    }
}

pub(crate) fn normalize_import(source: &str) -> Result<(String, ValidationState), String> {
    let workflow = ows_dsl::from_bytes(source.as_bytes()).map_err(|error| error.to_string())?;
    let definition = serde_json::to_string_pretty(&workflow)
        .map_err(|error| format!("Could not normalize workflow: {error}"))?;
    let validation = validate_ows(&definition);
    Ok((definition, validation))
}

pub(crate) fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs_f64() * 1000.0)
            .unwrap_or_default()
    }
}

pub(crate) fn elapsed_ms(started_at: f64) -> i64 {
    (now_ms() - started_at).max(0.0).min(i64::MAX as f64) as i64
}

/// What a run can reach besides its own data.
#[derive(Clone, Copy)]
pub(crate) struct Services<'a> {
    /// Files, data tables and other state that outlasts a run.
    pub session: &'a Session,
    pub host: &'a dyn Host,
    /// How many sub-workflows deep the run is.
    pub depth: u8,
}

pub(crate) async fn run_client_workflow(
    source: &str,
    input: Value,
    services: Services<'_>,
) -> Result<(Value, Vec<WorkflowExecutionStep>), String> {
    let workflow: Value = serde_json::from_str(source).map_err(|error| error.to_string())?;
    let tasks = workflow["do"]
        .as_array()
        .ok_or_else(|| "Workflow must contain a top-level `do` array".to_string())?;
    let mut current = input;
    let mut variables = Map::new();
    let mut events = Vec::new();
    let mut steps = Vec::new();
    execute_tasks(
        services,
        tasks,
        &mut current,
        &mut variables,
        &mut events,
        &mut steps,
    )
    .await?;
    Ok((current, steps))
}

fn execute_tasks<'a>(
    services: Services<'a>,
    tasks: &'a [Value],
    current: &'a mut Value,
    variables: &'a mut Map<String, Value>,
    events: &'a mut Vec<Value>,
    steps: &'a mut Vec<WorkflowExecutionStep>,
) -> LocalBoxFuture<'a, Result<(), String>> {
    Box::pin(async move {
        let mut index = 0;
        let mut task_count = 0;
        while index < tasks.len() {
            task_count += 1;
            if task_count > 10_000 {
                return Err("Workflow exceeded the 10,000 task safety limit".to_string());
            }
            let task = &tasks[index];
            let (name, kind, body) = task_parts(task)?;
            let step_index = steps.len();
            let started = now_ms();
            let input = current.clone();
            let input_json = serde_json::to_string_pretty(&input).ok();
            let mut task_variables = variables.clone();
            task_variables.insert("input".into(), input.clone());
            let mut switch_target = None;
            let mut output = match kind.as_str() {
                "set" => resolve_value(&body["set"], &input, &task_variables)?,
                "do" => {
                    let nested = body["do"]
                        .as_array()
                        .ok_or_else(|| format!("{name}: `do` must be an array"))?;
                    let mut nested_output = input.clone();
                    execute_tasks(
                        services,
                        nested,
                        &mut nested_output,
                        variables,
                        events,
                        steps,
                    )
                    .await?;
                    nested_output
                }
                "for" => {
                    let config = &body["for"];
                    let expression = config["in"]
                        .as_str()
                        .ok_or_else(|| format!("{name}: `for.in` must be an expression"))?;
                    let collection = evaluate_expression(expression, &input, &task_variables)?;
                    let items = collection
                        .as_array()
                        .cloned()
                        .ok_or_else(|| format!("{name}: `for.in` must evaluate to an array"))?;
                    let each = config["each"].as_str().unwrap_or("item").to_string();
                    let at = config["at"].as_str().unwrap_or("index").to_string();
                    let nested = body["do"]
                        .as_array()
                        .ok_or_else(|| format!("{name}: `for.do` must be an array"))?;
                    let mut loop_output = input.clone();
                    for (iteration, item) in items.into_iter().enumerate() {
                        variables.insert(each.clone(), item);
                        variables.insert(at.clone(), json!(iteration));
                        execute_tasks(services, nested, &mut loop_output, variables, events, steps)
                            .await?;
                    }
                    variables.remove(&each);
                    variables.remove(&at);
                    loop_output
                }
                "fork" => {
                    let branches = body["fork"]["branches"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    let mut results = Vec::new();
                    for branch in branches {
                        let mut branch_output = input.clone();
                        let mut branch_vars = task_variables.clone();
                        execute_tasks(
                            services,
                            std::slice::from_ref(&branch),
                            &mut branch_output,
                            &mut branch_vars,
                            events,
                            steps,
                        )
                        .await?;
                        results.push(branch_output);
                    }
                    Value::Array(results)
                }
                "switch" => {
                    let cases = body["switch"]
                        .as_array()
                        .ok_or_else(|| format!("{name}: `switch` must be an array"))?;
                    let mut target = None;
                    for case in cases {
                        let Some((_, config)) =
                            case.as_object().and_then(|object| object.iter().next())
                        else {
                            continue;
                        };
                        let matches = match config.get("when").and_then(Value::as_str) {
                            Some(expression) => {
                                truthy(&evaluate_expression(expression, &input, &task_variables)?)
                            }
                            None => true,
                        };
                        if matches {
                            target = config
                                .get("then")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            break;
                        }
                    }
                    // `continue` falls through to the next task, as it does for a flow directive.
                    match target.as_deref() {
                        Some("continue") | None => {}
                        Some("end") => switch_target = Some("end".to_string()),
                        Some(_) => switch_target = target,
                    }
                    input.clone()
                }
                "call" => {
                    let target = body["call"].as_str().unwrap_or_default();
                    let result = match target {
                        "http" => call_http(&body["with"], &input, &task_variables).await,
                        "mcp" => match resolve_value(&body["with"], &input, &task_variables) {
                            Ok(with) => call_mcp(&with).await,
                            Err(error) => Err(error),
                        },
                        "a2a" => match resolve_value(&body["with"], &input, &task_variables) {
                            Ok(with) => call_a2a(&with).await,
                            Err(error) => Err(error),
                        },
                        function if function.starts_with("core.") => {
                            match resolve_parameters(&body["with"], &input, &task_variables) {
                                Ok(with) => {
                                    ows_nodes::run(
                                        function,
                                        &with,
                                        &input,
                                        services.session,
                                        services.host,
                                    )
                                    .await
                                }
                                Err(error) => Err(error),
                            }
                        }
                        other => Err(format!(
                            "`{other}` is an n8n node that needs the n8n backend; the playground runs the core nodes, HTTP, MCP and agent calls, and the OWS tasks"
                        )),
                    };
                    result.map_err(|error| format!("{name}: {error}"))?
                }
                "emit" => {
                    let event = resolve_value(&body["emit"]["event"], &input, &task_variables)?;
                    let event = event.get("with").cloned().unwrap_or(event);
                    events.push(event.clone());
                    event
                }
                "listen" => {
                    if let Some(event) = events.pop() {
                        event
                            .get(body["listen"]["read"].as_str().unwrap_or("data"))
                            .cloned()
                            .unwrap_or(event)
                    } else {
                        Value::Null
                    }
                }
                "raise" => {
                    let error = &body["raise"]["error"];
                    return Err(format!(
                        "{name}: {}",
                        error["title"]
                            .as_str()
                            .or_else(|| error["detail"].as_str())
                            .unwrap_or("workflow raised an error")
                    ));
                }
                "run" => {
                    let run = &body["run"];
                    let result = if run.get("script").is_some() {
                        run_script(&run["script"], &input, &task_variables).await
                    } else if run.get("workflow").is_some() {
                        run_sub_workflow(services, &run["workflow"], &input, &task_variables, steps)
                            .await
                    } else if run.get("shell").is_some() {
                        run_shell(services, run, &input, &task_variables).await
                    } else {
                        Err(
                            "the playground runs `script`, `shell` and `workflow` processes"
                                .to_owned(),
                        )
                    };
                    result.map_err(|error| format!("{name}: {error}"))?
                }
                "wait" => {
                    let wait = &body["wait"];
                    // `wait` takes an ISO 8601 string, `{ "duration": "PT1S" }`, or duration parts.
                    let text = match wait {
                        Value::String(text) => Some(text.as_str()),
                        _ => wait["duration"].as_str(),
                    };
                    let duration = match text {
                        Some(text) => parse_duration(text).ok_or_else(|| {
                            format!("{name}: `{text}` is not an ISO 8601 duration")
                        })?,
                        None => duration_from_parts(wait)
                            .ok_or_else(|| format!("{name}: wait needs a duration"))?,
                    };
                    futures_timer::Delay::new(duration).await;
                    input.clone()
                }
                "try" => {
                    let config = &body["try"];
                    let nested = config
                        .as_array()
                        .or_else(|| config["do"].as_array())
                        .ok_or_else(|| format!("{name}: `try` must contain a task array"))?;
                    let mut try_output = input.clone();
                    match execute_tasks(services, nested, &mut try_output, variables, events, steps)
                        .await
                    {
                        Ok(()) => try_output,
                        Err(error) if body.get("catch").is_some() => {
                            let _ = error;
                            input.clone()
                        }
                        Err(error) => return Err(error),
                    }
                }
                other => return Err(format!("{name}: unsupported task type `{other}`")),
            };

            if let Some(expression) = body["output"]["as"].as_str() {
                task_variables.insert("input".into(), input.clone());
                task_variables.insert("output".into(), output.clone());
                output = evaluate_expression(expression, &input, &task_variables)?;
            }
            *current = output.clone();
            let step = make_step(
                name.clone(),
                "succeeded",
                started,
                input_json,
                Some(&output),
            );
            if kind == "do" {
                // A `do` scope starts before its child tasks. Insert its completed
                // snapshot ahead of the child logs so the log list follows the
                // workflow's execution hierarchy and source order.
                steps.insert(step_index, step);
            } else {
                steps.push(step);
            }

            if switch_target.as_deref() == Some("end") {
                break;
            }
            if let Some(target) = switch_target {
                index = task_index(tasks, &target)
                    .ok_or_else(|| format!("{name}: switch target `{target}` was not found"))?;
                continue;
            }

            if let Some(target) = body.get("then").and_then(Value::as_str) {
                if target == "end" {
                    break;
                }
                if target != "continue" {
                    index = task_index(tasks, target)
                        .ok_or_else(|| format!("{name}: flow target `{target}` was not found"))?;
                    continue;
                }
            }
            index += 1;
        }
        Ok(())
    })
}

async fn run_script(
    script: &Value,
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<Value, String> {
    let language = script["language"]
        .as_str()
        .unwrap_or("js")
        .to_ascii_lowercase();
    if !matches!(language.as_str(), "js" | "javascript") {
        return Err(format!("the playground runs JavaScript, not `{language}`"));
    }
    let code = script["code"]
        .as_str()
        .ok_or("the script needs its `code` in the workflow")?;
    let arguments = resolve_value(&script["arguments"], input, variables)?;
    let environment = resolve_value(&script["environment"], input, variables)?;
    ows_nodes::run_code(code, input, &arguments, &environment).await
}

/// Runs another workflow. The playground knows the workflows of its Examples menu.
async fn run_sub_workflow(
    services: Services<'_>,
    reference: &Value,
    input: &Value,
    variables: &Map<String, Value>,
    steps: &mut Vec<WorkflowExecutionStep>,
) -> Result<Value, String> {
    if services.depth >= 8 {
        return Err("sub-workflows are nested too deeply".to_owned());
    }
    let wanted = |key: &str| reference[key].as_str().unwrap_or_default();
    let (namespace, name, version) = (wanted("namespace"), wanted("name"), wanted("version"));
    let mut available = Vec::new();
    let mut found = None;
    for (_, _, source) in WORKFLOW_EXAMPLES {
        let (definition, _) = normalize_import(source)?;
        let workflow: Value =
            serde_json::from_str(&definition).map_err(|error| error.to_string())?;
        let document = &workflow["document"];
        let is = |key: &str, value: &str| document[key].as_str() == Some(value);
        if is("namespace", namespace)
            && is("name", name)
            && (is("version", version) || version == "latest")
        {
            found = Some(workflow);
            break;
        }
        available.push(format!(
            "{}/{}:{}",
            document["namespace"].as_str().unwrap_or_default(),
            document["name"].as_str().unwrap_or_default(),
            document["version"].as_str().unwrap_or_default()
        ));
    }
    let workflow = found.ok_or_else(|| {
        format!(
            "there is no workflow `{namespace}/{name}:{version}`; the playground has {}",
            available.join(", ")
        )
    })?;
    let mut current = match reference.get("input") {
        Some(written) => resolve_value(written, input, variables)?,
        None => input.clone(),
    };
    let tasks = workflow["do"]
        .as_array()
        .ok_or("the sub-workflow has no `do` list")?;
    let nested = Services {
        depth: services.depth + 1,
        ..services
    };
    execute_tasks(
        nested,
        tasks,
        &mut current,
        &mut Map::new(),
        &mut Vec::new(),
        steps,
    )
    .await?;
    Ok(current)
}

/// Runs a shell process. `echo` always works; other commands run on the desktop once allowed.
async fn run_shell(
    services: Services<'_>,
    run: &Value,
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<Value, String> {
    let shell = resolve_value(&run["shell"], input, variables)?;
    let command = shell["command"].as_str().unwrap_or_default();
    let text = |value: &Value| {
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned)
    };
    let arguments: Vec<String> = match &shell["arguments"] {
        Value::Array(values) => values.iter().map(text).collect(),
        Value::Object(fields) => fields
            .iter()
            .flat_map(|(key, value)| [key.clone(), text(value)])
            .collect(),
        _ => Vec::new(),
    };
    let mode = run["return"].as_str().unwrap_or("stdout");
    let (code, stdout, stderr) = if command == "echo" {
        (0, arguments.join(" "), String::new())
    } else {
        run_program(services, command, &arguments).await?
    };
    match mode {
        "none" => Ok(Value::Null),
        "code" => Ok(json!(code)),
        "all" => Ok(json!({ "code": code, "stdout": stdout, "stderr": stderr })),
        _ if code != 0 => Err(format!(
            "`{command}` ended with code {code}: {}",
            stderr.trim()
        )),
        "stderr" => Ok(Value::String(stderr)),
        _ => Ok(Value::String(stdout)),
    }
}

#[cfg(not(target_family = "wasm"))]
async fn run_program(
    services: Services<'_>,
    command: &str,
    arguments: &[String],
) -> Result<(i32, String, String), String> {
    let output = ows_nodes::run_command(command, arguments, services.session).await?;
    Ok((output.code, output.stdout, output.stderr))
}

#[cfg(target_family = "wasm")]
async fn run_program(
    _services: Services<'_>,
    command: &str,
    _arguments: &[String],
) -> Result<(i32, String, String), String> {
    Err(format!(
        "a web page can only `echo`; run `{command}` in the desktop playground"
    ))
}

/// The parameters of a node function, with expressions evaluated except where the parameter is
/// code or a condition of the node's own.
fn resolve_parameters(
    with: &Value,
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<Value, String> {
    let Value::Object(fields) = with else {
        return resolve_value(with, input, variables);
    };
    let mut resolved = Map::new();
    for (key, value) in fields {
        let value = if ows_nodes::is_raw_parameter(key) {
            value.clone()
        } else {
            resolve_value(value, input, variables)?
        };
        resolved.insert(key.clone(), value);
    }
    Ok(Value::Object(resolved))
}

fn make_step(
    name: String,
    status: &str,
    started: f64,
    input: Option<String>,
    output: Option<&Value>,
) -> WorkflowExecutionStep {
    WorkflowExecutionStep {
        name,
        status: status.to_string(),
        duration_ms: Some(elapsed_ms(started)),
        input_json: input,
        output_json: output.and_then(|value| serde_json::to_string_pretty(value).ok()),
    }
}

fn task_index(tasks: &[Value], target: &str) -> Option<usize> {
    tasks.iter().position(|task| {
        task_parts(task)
            .ok()
            .is_some_and(|(name, _, _)| name == target)
    })
}

/// A duration written as parts: `{ "days": 1, "hours": 2, "minutes": 3, "seconds": 4,
/// "milliseconds": 5 }`. Returns `None` when no known part is present.
fn duration_from_parts(parts: &Value) -> Option<std::time::Duration> {
    let units = [
        ("days", 86_400.0),
        ("hours", 3_600.0),
        ("minutes", 60.0),
        ("seconds", 1.0),
        ("milliseconds", 0.001),
    ];
    let mut seconds = 0.0;
    let mut found = false;
    for (unit, size) in units {
        if let Some(value) = parts.get(unit).and_then(Value::as_f64) {
            seconds += value * size;
            found = true;
        }
    }
    found.then(|| std::time::Duration::from_secs_f64(seconds.max(0.0)))
}

/// Parses an ISO 8601 duration such as `PT1S`, `PT0.5S`, `PT2M3S` or `P1DT1H`.
fn parse_duration(text: &str) -> Option<std::time::Duration> {
    let rest = text.strip_prefix('P')?;
    let (date, time) = match rest.split_once('T') {
        Some((date, time)) => (date, time),
        None => (rest, ""),
    };
    let mut seconds = 0.0;
    {
        let (part, unit_seconds) = (date, 86_400.0);
        if let Some(days) = part.strip_suffix('D') {
            seconds += days.parse::<f64>().ok()? * unit_seconds;
        } else if !part.is_empty() {
            return None;
        }
    }
    let mut number = String::new();
    for character in time.chars() {
        if character.is_ascii_digit() || character == '.' {
            number.push(character);
            continue;
        }
        let value: f64 = number.parse().ok()?;
        number.clear();
        seconds += match character {
            'H' => value * 3600.0,
            'M' => value * 60.0,
            'S' => value,
            _ => return None,
        };
    }
    if !number.is_empty() {
        return None;
    }
    Some(std::time::Duration::from_secs_f64(seconds))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        _ => true,
    }
}

async fn call_http(
    args: &Value,
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<Value, String> {
    let args = resolve_value(args, input, variables)?;
    let method = args["method"]
        .as_str()
        .unwrap_or("get")
        .to_ascii_uppercase();
    let method = Method::from_bytes(method.as_bytes())
        .map_err(|error| format!("invalid HTTP method: {error}"))?;
    let endpoint = args["endpoint"]
        .as_str()
        .or_else(|| args["endpoint"]["uri"].as_str())
        .filter(|endpoint| !endpoint.trim().is_empty())
        .ok_or("missing HTTP endpoint")?;
    let mut headers = Vec::new();
    if let Some(map) = args["headers"].as_object() {
        for (key, value) in map {
            // Browsers forbid setting User-Agent and ignore it for fetch requests.
            if key.eq_ignore_ascii_case("user-agent") {
                continue;
            }
            let value = value
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| value.to_string());
            headers.push((key.clone(), value));
        }
    }
    let body = args.get("body").map(|body| {
        body.as_str()
            .map(str::to_string)
            .unwrap_or_else(|| body.to_string())
    });
    let HttpResponse {
        status,
        content_type,
        text,
        ..
    } = send_request(method, endpoint, headers, body).await?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP request returned status {status}: {text}"));
    }
    let content = if content_type.contains("json") {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    } else {
        Value::String(text)
    };
    if args["output"].as_str() == Some("response") {
        Ok(json!({ "statusCode": status, "content": content }))
    } else {
        Ok(content)
    }
}

fn task_parts(task: &Value) -> Result<(String, String, &Value), String> {
    let object = task
        .as_object()
        .ok_or_else(|| "task must be an object".to_string())?;
    if let Some(name) = object.get("name").and_then(Value::as_str) {
        let (kind, _) = find_task_kind(object)
            .ok_or_else(|| format!("{name}: could not determine task type"))?;
        return Ok((name.to_string(), kind.clone(), task));
    }
    let (name, body) = object
        .iter()
        .next()
        .ok_or_else(|| "task object is empty".to_string())?;
    let (kind, _) = body
        .as_object()
        .and_then(find_task_kind)
        .ok_or_else(|| format!("{name}: could not determine task type"))?;
    Ok((name.clone(), kind.clone(), body))
}

fn is_task_kind(key: &str) -> bool {
    matches!(
        key,
        "call"
            | "do"
            | "emit"
            | "for"
            | "fork"
            | "listen"
            | "raise"
            | "run"
            | "set"
            | "switch"
            | "try"
            | "wait"
    )
}

fn find_task_kind(fields: &Map<String, Value>) -> Option<(&String, &Value)> {
    fields
        .iter()
        .find(|(key, _)| key.as_str() != "do" && is_task_kind(key))
        .or_else(|| fields.get_key_value("do"))
}

fn resolve_value(
    value: &Value,
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<Value, String> {
    match value {
        Value::String(source)
            if source.trim_start().starts_with("${") && source.trim_end().ends_with('}') =>
        {
            evaluate_expression(source, input, variables)
        }
        Value::Array(values) => values
            .iter()
            .map(|value| resolve_value(value, input, variables))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| {
                resolve_value(value, input, variables).map(|value| (key.clone(), value))
            })
            .collect::<Result<Map<String, Value>, _>>()
            .map(Value::Object),
        _ => Ok(value.clone()),
    }
}

fn evaluate_expression(
    source: &str,
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<Value, String> {
    let source = source.trim();
    let expression_source = source
        .strip_prefix("${")
        .and_then(|source| source.strip_suffix('}'))
        .unwrap_or(source)
        .trim();
    let expression = ows_expressions::parse(expression_source)
        .map_err(|error| format!("invalid expression `{expression_source}`: {error}"))?;
    let mut variables = variables.clone();
    variables.insert("input".to_string(), input.clone());
    ows_expressions::eval_single(&expression, input, &ows_expressions::Env::new(variables))
        .map_err(|error| error.to_string())
}

/// What a server answered.
pub(crate) struct HttpResponse {
    pub status: u16,
    pub content_type: String,
    /// The session an MCP server started.
    pub session: Option<String>,
    pub text: String,
}

/// Sends one HTTP request from the page.
#[cfg(target_family = "wasm")]
pub(crate) async fn send_request(
    method: Method,
    endpoint: &str,
    headers: Vec<(String, String)>,
    body: Option<String>,
) -> Result<HttpResponse, String> {
    let mut request = gloo_net::http::RequestBuilder::new(endpoint).method(method);
    for (key, value) in &headers {
        request = request.header(key, value);
    }
    let response = match body {
        Some(body) => {
            request
                .body(body)
                .map_err(|error| error.to_string())?
                .send()
                .await
        }
        None => request.send().await,
    }
    .map_err(|error| {
        format!("HTTP request failed; check the URL and the server's CORS policy: {error}")
    })?;
    let status = response.status();
    let content_type = response.headers().get("content-type").unwrap_or_default();
    let session = response.headers().get("mcp-session-id");
    let text = response
        .text()
        .await
        .map_err(|error| format!("could not read HTTP response: {error}"))?;
    Ok(HttpResponse {
        status,
        content_type,
        session,
        text,
    })
}

/// Sends one HTTP request on a thread of its own, so the window stays responsive.
#[cfg(not(target_family = "wasm"))]
pub(crate) async fn send_request(
    method: Method,
    endpoint: &str,
    headers: Vec<(String, String)>,
    body: Option<String>,
) -> Result<HttpResponse, String> {
    let endpoint = endpoint.to_owned();
    ows_nodes::blocking(move || {
        let mut request =
            ureq::request(method.as_str(), &endpoint).timeout(std::time::Duration::from_secs(60));
        for (key, value) in &headers {
            request = request.set(key, value);
        }
        let result = match body {
            Some(body) => request.send_string(&body),
            None => request.call(),
        };
        let response = match result {
            Ok(response) => response,
            Err(ureq::Error::Status(_, response)) => response,
            Err(error) => {
                return Err(format!(
                    "HTTP request failed; check the URL and the server's CORS policy: {error}"
                ));
            }
        };
        let status = response.status();
        let content_type = response.content_type().to_owned();
        let session = response.header("mcp-session-id").map(str::to_owned);
        let text = response
            .into_string()
            .map_err(|error| format!("could not read HTTP response: {error}"))?;
        Ok(HttpResponse {
            status,
            content_type,
            session,
            text,
        })
    })
    .await
}

/// Downloads a workflow for the URL import. Browsers need the host to allow CORS.
#[cfg(target_family = "wasm")]
pub async fn fetch_text(url: &str) -> Result<String, String> {
    let response = gloo_net::http::Request::get(url)
        .send()
        .await
        .map_err(|error| {
            format!("Could not fetch URL: {error}. Check the URL and the host's CORS settings.")
        })?;
    if !response.ok() {
        return Err(format!("The URL returned HTTP {}", response.status()));
    }
    response
        .text()
        .await
        .map_err(|error| format!("Could not read response: {error}"))
}

#[cfg(not(target_family = "wasm"))]
pub async fn fetch_text(url: &str) -> Result<String, String> {
    let response = ureq::get(url)
        .call()
        .map_err(|error| format!("Could not fetch URL: {error}"))?;
    response
        .into_string()
        .map_err(|error| format!("Could not read response: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::examples::STARTER_WORKFLOW;
    use ows_nodes::Question;

    /// Answers every question with the field's default, or a stand-in when it has none.
    struct TestHost;

    impl Host for TestHost {
        fn http_get(&self, url: String) -> LocalBoxFuture<'_, Result<String, String>> {
            Box::pin(async move { Err(format!("no network in tests: {url}")) })
        }

        fn ask(
            &self,
            question: Question,
        ) -> LocalBoxFuture<'_, Result<Map<String, Value>, String>> {
            Box::pin(async move {
                Ok(question
                    .fields
                    .into_iter()
                    .map(|field| {
                        let value = if field.default.is_empty() {
                            "Ada".to_owned()
                        } else {
                            field.default
                        };
                        (field.name, Value::String(value))
                    })
                    .collect())
            })
        }
    }

    fn run_in(session: &Session, source: &str, input: Value) -> Result<Value, String> {
        let services = Services {
            session,
            host: &TestHost,
            depth: 0,
        };
        futures_executor::block_on(run_client_workflow(source, input, services))
            .map(|(output, _)| output)
    }

    fn run(source: &str, input: Value) -> Result<Value, String> {
        run_in(&Session::default(), source, input)
    }

    /// What a core node's workflow must do, with its default settings and the sample input.
    enum Expect {
        Output(Value),
        /// It succeeds with a result of its own, which the node tests check.
        Succeeds,
        Error(&'static str),
    }

    fn expectation(label: &str, input: &Value) -> Expect {
        match label {
            "Code"
            | "Debug Helper"
            | "Evaluation"
            | "Execution Data"
            | "Filter"
            | "If"
            | "Limit"
            | "Loop Over Items (Split in Batches)"
            | "Merge"
            | "No Operation, do nothing"
            | "Respond to Webhook"
            | "Switch"
            | "Track Time Saved"
            | "Wait" => Expect::Output(input.clone()),
            "Remove Duplicates" => Expect::Output(json!([input[0], input[1]])),
            "Edit Fields (Set)" => Expect::Output(json!({"value": ""})),
            "n8n Form" => Expect::Output(json!([{"name": "Ada"}])),
            "Chat" => Expect::Output(json!([{"chatInput": "Ada"}])),
            "Convert to File"
            | "Crypto"
            | "Data Table"
            | "Date & Time"
            | "Edit Image"
            | "HTML"
            | "Execute Sub-workflow"
            | "Markdown"
            | "Read/Write Files from Disk"
            | "XML" => Expect::Succeeds,
            // These say which setting is still empty, or what has to be switched on.
            "AI Transform" => Expect::Error("needs the script"),
            "Aggregate" | "Split Out" | "Summarize" => Expect::Error("needs a value in `field`"),
            "Compare Datasets" => Expect::Error("needs two inputs"),
            "Compression" | "Extract From File" => Expect::Error("needs a file"),
            "Execute Command" | "SSH" => Expect::Error("off by default"),
            "FTP" | "Send Email" => Expect::Error("needs a value in `host`"),
            "Git" => Expect::Error("not a repository"),
            "GraphQL" | "HTTP Request" => Expect::Error("missing HTTP endpoint"),
            "Guardrails" => Expect::Error("needs text in `text`"),
            "JWT" | "TOTP" => Expect::Error("needs a value in `secret`"),
            "LDAP" => Expect::Error("needs a value in `baseDn`"),
            "MCP Client" | "Message an Agent" => Expect::Error("missing `endpoint`"),
            "Rename Keys" => Expect::Error("needs a value in `from`"),
            "RSS Read" => Expect::Error("needs a value in `url`"),
            "Sort" => Expect::Error("needs a value in `key`"),
            "Stop And Error" => Expect::Error("Workflow error"),
            // Asks a local n8n for its workflows, which needs its API key.
            "n8n" => Expect::Error("HTTP request"),
            _ => Expect::Error("an expectation is missing for this node"),
        }
    }

    #[test]
    fn every_core_node_runs_as_described_or_says_why_it_cannot() {
        let input = json!([
            {"name": "a", "n": 3, "tags": ["x", "y"]},
            {"name": "b", "n": 1, "tags": ["z"]},
            {"name": "a", "n": 3, "tags": ["x", "y"]}
        ]);
        let workflows = ows_gpui_editor::core_node_workflows();
        assert_eq!(workflows.len(), 53, "every n8n core node is in the catalog");
        let folder = std::env::temp_dir().join(format!("ows-core-nodes-{}", std::process::id()));
        let mut failures = Vec::new();
        for (label, source) in workflows {
            assert!(
                validate_ows(&source).valid,
                "{label} is not valid OWS: {source}"
            );
            let session = Session::default().with_files_in(folder.clone());
            let result = run_in(&session, &source, input.clone());
            let problem = match (expectation(label, &input), result) {
                (Expect::Output(expected), Ok(output)) if output == expected => None,
                (Expect::Output(expected), Ok(output)) => {
                    Some(format!("{label}: expected {expected}, got {output}"))
                }
                (Expect::Succeeds, Ok(_)) => None,
                (Expect::Output(_) | Expect::Succeeds, Err(error)) => {
                    Some(format!("{label}: failed: {error}"))
                }
                (Expect::Error(needle), Err(error)) if error.contains(needle) => None,
                (Expect::Error(needle), Err(error)) => Some(format!(
                    "{label}: expected an error containing `{needle}`, got `{error}`"
                )),
                (Expect::Error(needle), Ok(output)) => Some(format!(
                    "{label}: expected an error containing `{needle}`, got output {output}"
                )),
            };
            failures.extend(problem);
        }
        let _ = std::fs::remove_dir_all(folder);
        assert!(
            failures.is_empty(),
            "core nodes that do not behave:\n{}",
            failures.join("\n")
        );
    }

    /// The way the nodes are meant to be chained: a fork feeding Merge, then expressions and code.
    #[test]
    fn nodes_work_together_in_one_workflow() {
        let source = json!({
            "document": {"dsl": "1.0.3", "namespace": "test", "name": "chain", "version": "0.1.0"},
            "do": [
                {"both": {"fork": {"branches": [
                    {"left": {"set": {"name": "a", "n": 5}}},
                    {"right": {"set": {"name": "b", "n": 12}}}
                ]}}},
                {"merge": {"call": "core.merge", "with": {"mode": "append"}}},
                {"large": {"call": "core.filter", "with": {"condition": "${ .n > 10 }"}}},
                {"double": {"run": {"script": {"language": "js", "code": "return $input.all().map((item) => ({ json: { ...item.json, n: item.json.n * 2 } }));"}}}},
                {"file": {"call": "core.convertToFile", "with": {"operation": "csv"}}},
                {"zip": {"call": "core.compression", "with": {"operation": "compress", "format": "gzip"}}},
                {"unzip": {"call": "core.compression", "with": {"operation": "decompress"}}},
                {"rows": {"call": "core.extractFromFile", "with": {"operation": "csv"}}}
            ]
        })
        .to_string();
        assert!(validate_ows(&source).valid);
        assert_eq!(
            run(&source, json!({})),
            Ok(json!([{"n": "24", "name": "b"}]))
        );
    }

    #[test]
    fn tables_and_files_outlast_a_run() {
        let session = Session::default();
        let workflow = |task: Value| {
            json!({"document": {"dsl": "1.0.3", "namespace": "test", "name": "state", "version": "0.1.0"}, "do": [task]})
                .to_string()
        };
        let insert = workflow(
            json!({"add": {"call": "core.dataTable", "with": {"operation": "insert", "values": {"city": "Oslo"}}}}),
        );
        run_in(&session, &insert, Value::Null).unwrap();
        let get = workflow(
            json!({"get": {"call": "core.dataTable", "with": {"operation": "get", "filter": {"id": "1"}}}}),
        );
        assert_eq!(
            run_in(&session, &get, Value::Null).unwrap()[0]["city"],
            "Oslo"
        );

        let write = workflow(
            json!({"write": {"call": "core.readWriteFile", "with": {"operation": "write", "path": "a/b.json"}}}),
        );
        run_in(&session, &write, json!({"ok": true})).unwrap();
        let read = workflow(
            json!({"read": {"call": "core.readWriteFile", "with": {"operation": "read", "path": "a/b.json"}}}),
        );
        let extract = json!({"document": {"dsl": "1.0.3", "namespace": "test", "name": "read", "version": "0.1.0"}, "do": [
            {"read": {"call": "core.readWriteFile", "with": {"operation": "read", "path": "a/b.json"}}},
            {"json": {"call": "core.extractFromFile", "with": {"operation": "json"}}}
        ]})
        .to_string();
        assert!(run_in(&session, &read, Value::Null).is_ok());
        assert_eq!(
            run_in(&session, &extract, Value::Null),
            Ok(json!([{"ok": true}]))
        );
    }

    #[test]
    fn wait_duration_parses_iso_8601() {
        assert_eq!(
            parse_duration("PT1S"),
            Some(std::time::Duration::from_secs(1))
        );
        assert_eq!(
            parse_duration("PT0.5S"),
            Some(std::time::Duration::from_millis(500))
        );
        assert_eq!(
            parse_duration("PT2M3S"),
            Some(std::time::Duration::from_secs(123))
        );
        assert_eq!(
            parse_duration("P1DT1H"),
            Some(std::time::Duration::from_secs(90_000))
        );
        assert_eq!(parse_duration("1 second"), None);
        assert_eq!(
            duration_from_parts(&json!({"milliseconds": 1})),
            Some(std::time::Duration::from_millis(1))
        );
    }

    #[test]
    fn every_example_loads_as_an_ows_definition() {
        for (id, _, source) in WORKFLOW_EXAMPLES {
            let (definition, validation) = normalize_import(source)
                .unwrap_or_else(|error| panic!("example `{id}` failed to load: {error}"));
            assert!(
                validation.valid,
                "example `{id}` failed OWS validation: {:?}",
                validation.errors
            );
            let json: Value = serde_json::from_str(&definition).expect("normalized example JSON");
            assert!(
                json["document"].is_object(),
                "example `{id}` has no document metadata"
            );
            assert!(json["do"].is_array(), "example `{id}` has no task list");
        }
    }

    #[test]
    fn every_example_expression_parses() {
        fn check(value: &Value, location: &str) {
            match value {
                Value::String(source)
                    if source.trim_start().starts_with("${")
                        && source.trim_end().ends_with('}') =>
                {
                    let expression = source
                        .trim()
                        .strip_prefix("${")
                        .unwrap()
                        .strip_suffix('}')
                        .unwrap()
                        .trim();
                    ows_expressions::parse(expression).unwrap_or_else(|error| {
                        panic!("expression at {location} did not parse: {error}")
                    });
                }
                Value::Array(items) => {
                    for (index, item) in items.iter().enumerate() {
                        check(item, &format!("{location}/{index}"));
                    }
                }
                Value::Object(fields) => {
                    for (key, item) in fields {
                        check(item, &format!("{location}/{key}"));
                    }
                }
                _ => {}
            }
        }
        for (id, _, source) in WORKFLOW_EXAMPLES {
            let value: Value = serde_json::from_str(&normalize_import(source).unwrap().0).unwrap();
            check(&value, id);
        }
    }

    #[test]
    fn http_workflow_interpolations_use_input_and_response_values() {
        let input = json!({ "novelSlug": "sample-novel" });
        let endpoint = evaluate_expression(
            r#"${ "https://brightnovels.com/series/" + .novelSlug + "/chapters" }"#,
            &input,
            &Map::new(),
        )
        .unwrap();
        assert_eq!(
            endpoint,
            "https://brightnovels.com/series/sample-novel/chapters"
        );

        let input = json!({ "novel_url": "https://brightnovels.com/series/sample-novel" });
        let response = Value::String("series html".to_string());
        let mut variables = Map::new();
        variables.insert("output".to_string(), response.clone());
        let transformed =
            evaluate_expression("$input + { seriesHtml: $output }", &input, &variables).unwrap();
        assert_eq!(transformed["seriesHtml"], response);
        assert_eq!(transformed["novel_url"], input["novel_url"]);
    }

    #[test]
    fn local_examples_execute_in_the_browser_runner_model() {
        assert!(
            validate_ows(STARTER_WORKFLOW).valid,
            "the starter Hello workflow must pass validation so Run is enabled"
        );
        for (id, _, source) in WORKFLOW_EXAMPLES {
            if matches!(*id, "call" | "raise") {
                continue;
            }
            let (definition, _) = normalize_import(source).expect("example should load");
            let result = run(&definition, json!({}));
            assert!(
                result.is_ok(),
                "example `{id}` failed to execute: {result:?}"
            );
        }
        let (_, _, source) = WORKFLOW_EXAMPLES
            .iter()
            .find(|(id, _, _)| *id == "raise")
            .unwrap();
        let (definition, _) = normalize_import(source).expect("raise example should load");
        assert!(run(&definition, json!({})).is_err());
    }
}
