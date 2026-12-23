//! The playground's workflow runner. Workflows are run by the ows-rs runtime, in the process on
//! the desktop and in the page on the web, with the n8n core nodes, JavaScript and `echo` added.

use crate::examples::WORKFLOW_EXAMPLES;
use http::Method;
use ows::Runtime;
use ows::catalog::HttpCatalogResolver;
use ows::observer::{TaskObserver, TaskStart};
use ows::service::{FunctionInvoker, FunctionRequest};
use ows_core::{
    EventConsumer, EventMessage, EventPublisher, EventSubscription, ProcessResult, ProcessRunner,
    RuntimePolicy, WorkflowError,
};
use ows_gpui_editor::{ValidationState, WorkflowExecutionStep};
use ows_nodes::{Host, Session};
use send_wrapper::SendWrapper;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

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
#[derive(Clone)]
pub(crate) struct Services {
    /// Files, data tables and other state that outlasts a run.
    pub session: Rc<Session>,
    pub host: Rc<dyn Host>,
}

/// How a run ended, and what each of its tasks did.
pub(crate) struct Outcome {
    pub result: Result<Value, String>,
    pub steps: Vec<WorkflowExecutionStep>,
}

/// Collects the steps of a run in the order their tasks started.
#[derive(Default)]
struct Trace {
    steps: Mutex<Vec<(u64, f64, WorkflowExecutionStep)>>,
    /// The first task to fail, which is the one the others failed with.
    failed: Mutex<Option<String>>,
}

impl TaskObserver for Trace {
    fn task_started(&self, task: TaskStart<'_>) {
        let step = WorkflowExecutionStep {
            name: task.name.to_owned(),
            status: "running".to_owned(),
            duration_ms: None,
            input_json: serde_json::to_string_pretty(task.input).ok(),
            output_json: None,
        };
        self.steps.lock().unwrap().push((task.id, now_ms(), step));
    }

    fn task_finished(&self, id: u64, output: Result<&Value, &WorkflowError>) {
        let mut steps = self.steps.lock().unwrap();
        let Some((_, started, step)) = steps.iter_mut().find(|(step, ..)| *step == id) else {
            return;
        };
        step.duration_ms = Some(elapsed_ms(*started));
        match output {
            Ok(output) => {
                step.status = "succeeded".to_owned();
                step.output_json = serde_json::to_string_pretty(output).ok();
            }
            Err(_) => {
                step.status = "failed".to_owned();
                self.failed
                    .lock()
                    .unwrap()
                    .get_or_insert_with(|| step.name.clone());
            }
        }
    }
}

impl Trace {
    fn take(&self) -> Vec<WorkflowExecutionStep> {
        std::mem::take(&mut *self.steps.lock().unwrap())
            .into_iter()
            .map(|(_, started, mut step)| {
                // A task cancelled with the run never said how it ended.
                if step.status == "running" {
                    step.status = "failed".to_owned();
                    step.duration_ms = Some(elapsed_ms(started));
                }
                step
            })
            .collect()
    }
}

/// The events of one run. Nothing outside the page sends any, so `listen` hears what the
/// workflow has emitted so far and then stops.
#[derive(Default)]
struct PageEvents(Mutex<Vec<EventMessage>>);

#[async_trait::async_trait]
impl EventPublisher for PageEvents {
    async fn publish(&self, event: &EventMessage) -> Result<(), WorkflowError> {
        // The runtime's own progress reports are not the workflow's events.
        if !event.type_.starts_with("io.serverlessworkflow.") {
            self.0.lock().unwrap().push(event.clone());
        }
        Ok(())
    }
}

struct Heard(Mutex<VecDeque<EventMessage>>);

#[async_trait::async_trait]
impl EventSubscription for Heard {
    async fn recv(&self) -> Option<EventMessage> {
        self.0.lock().unwrap().pop_front()
    }
}

#[async_trait::async_trait]
impl EventConsumer for PageEvents {
    async fn subscribe(
        &self,
        filter: Box<dyn for<'a> Fn(&'a EventMessage) -> bool + Send + Sync>,
    ) -> Result<Arc<dyn EventSubscription>, WorkflowError> {
        let heard = self.0.lock().unwrap();
        let matching = heard
            .iter()
            .filter(|event| filter(event))
            .cloned()
            .collect();
        Ok(Arc::new(Heard(Mutex::new(matching))))
    }
}

/// One `core.<name>` function.
struct CoreNode {
    name: String,
    // The runtime runs on the thread the services were made on.
    services: SendWrapper<Services>,
}

#[async_trait::async_trait]
impl FunctionInvoker for CoreNode {
    fn evaluates_own_arguments(&self) -> bool {
        true
    }

    async fn invoke(&self, request: FunctionRequest<'_>) -> Result<Value, WorkflowError> {
        SendWrapper::new(async move {
            let input = &request.context.input;
            let variables = request.context.as_variable_map();
            let with = Value::Object(request.args.into_iter().collect());
            let with = resolve_parameters(&with, input, &variables)?;
            ows_nodes::run(
                &self.name,
                &with,
                input,
                &self.services.session,
                self.services.host.as_ref(),
            )
            .await
        })
        .await
        .map_err(ows::error::runtime_error)
    }
}

/// What `run` tasks can do here: JavaScript, `echo`, and on the desktop other programs once the
/// person running the playground has allowed them.
struct PageProcesses(SendWrapper<Rc<Session>>);

#[async_trait::async_trait]
impl ProcessRunner for PageProcesses {
    async fn evaluate_script(
        &self,
        language: &str,
        code: &str,
        arguments: &[String],
        environment: &HashMap<String, String>,
        input: &Value,
    ) -> Result<Option<Value>, WorkflowError> {
        if !matches!(language.to_ascii_lowercase().as_str(), "js" | "javascript") {
            return Err(ows::error::runtime_error(format!(
                "the playground runs JavaScript, not `{language}`"
            )));
        }
        let arguments = json!(arguments);
        let environment = json!(environment);
        SendWrapper::new(ows_nodes::run_code(code, input, &arguments, &environment))
            .await
            .map(Some)
            .map_err(ows::error::runtime_error)
    }

    async fn run_script(
        &self,
        language: &str,
        _code: &str,
        _args: &[String],
        _env: &HashMap<String, String>,
        _stdin: Option<String>,
    ) -> Result<ProcessResult, WorkflowError> {
        Err(ows::error::runtime_error(format!(
            "the playground runs JavaScript, not `{language}`"
        )))
    }

    async fn run_shell(
        &self,
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
        stdin: Option<String>,
    ) -> Result<ProcessResult, WorkflowError> {
        if command == "echo" {
            return Ok(ProcessResult {
                code: Some(0),
                stdout: Some(format!("{}\n", args.join(" "))),
                stderr: Some(String::new()),
            });
        }
        if !env.is_empty() || stdin.is_some() {
            return Err(ows::error::runtime_error(
                "the playground cannot give a program input or environment variables",
            ));
        }
        SendWrapper::new(run_program(&self.0, command, args))
            .await
            .map_err(ows::error::runtime_error)
    }

    async fn run_container(
        &self,
        _image: &str,
        _args: &[String],
        _env: &HashMap<String, String>,
        _stdin: Option<String>,
    ) -> Result<ProcessResult, WorkflowError> {
        Err(ows::error::runtime_error(
            "the playground does not run containers",
        ))
    }
}

#[cfg(not(target_family = "wasm"))]
async fn run_program(
    session: &Session,
    command: &str,
    arguments: &[String],
) -> Result<ProcessResult, String> {
    let output = ows_nodes::run_command(command, arguments, session).await?;
    Ok(ProcessResult {
        code: Some(output.code),
        stdout: Some(output.stdout),
        stderr: Some(output.stderr),
    })
}

#[cfg(target_family = "wasm")]
async fn run_program(
    _session: &Session,
    command: &str,
    _arguments: &[String],
) -> Result<ProcessResult, String> {
    Err(format!(
        "a web page can only `echo`; run `{command}` in the desktop playground"
    ))
}

fn policy() -> RuntimePolicy {
    RuntimePolicy {
        allow_network: true,
        allow_scripts: true,
        // An imported workflow must not read the files of the person trying it.
        allow_file_access: false,
        ..RuntimePolicy::default()
    }
}

/// The `core.<name>` functions a definition calls.
fn core_calls(value: &Value, names: &mut BTreeSet<String>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                match value.as_str() {
                    Some(name) if key == "call" && name.starts_with("core.") => {
                        names.insert(name.to_owned());
                    }
                    _ => core_calls(value, names),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| core_calls(item, names)),
        _ => {}
    }
}

/// Says what went wrong, naming the task.
fn describe(error: &WorkflowError, task: Option<String>) -> String {
    let problem = &error.problem;
    let mut message = problem
        .detail
        .clone()
        .filter(|detail| !detail.is_empty())
        .unwrap_or_else(|| problem.title.clone());
    let node = message
        .strip_prefix("unknown function `")
        .and_then(|rest| rest.strip_suffix('`'))
        .filter(|name| name.contains("n8n"));
    if let Some(node) = node {
        message = format!(
            "`{node}` is an n8n node that needs the n8n backend; the playground runs the core \
             nodes and the OWS tasks and calls"
        );
    }
    match task {
        Some(task) => format!("{task}: {message}"),
        None => message,
    }
}

async fn run_workflow(
    source: &str,
    input: Value,
    services: &Services,
    trace: Arc<Trace>,
) -> Result<Value, String> {
    let definition = ows_dsl::from_bytes(source.as_bytes()).map_err(|error| error.to_string())?;
    // The workflows of the Examples menu are there to be run by `run.workflow`.
    let others: Vec<_> = WORKFLOW_EXAMPLES
        .iter()
        .filter_map(|(_, _, source)| ows_dsl::from_bytes(source.as_bytes()).ok())
        .collect();

    let mut calls = BTreeSet::new();
    for workflow in others.iter().chain([&definition]) {
        core_calls(
            &serde_json::to_value(workflow).unwrap_or_default(),
            &mut calls,
        );
    }
    let events = Arc::new(PageEvents::default());
    let mut builder = Runtime::builder()
        .with_policy(policy())
        .with_local_events(events.clone(), events)
        .with_process(Arc::new(PageProcesses(SendWrapper::new(
            services.session.clone(),
        ))))
        .with_catalog_resolver(Arc::new(HttpCatalogResolver::new()))
        .with_task_observer(trace.clone());
    for name in calls {
        let node = CoreNode {
            name: name.clone(),
            services: SendWrapper::new(services.clone()),
        };
        builder = builder.register_function(&name, Arc::new(node));
    }
    let runtime = builder.build().map_err(|error| describe(&error, None))?;

    for other in &others {
        // One that does not compile is only missed by a workflow that runs it.
        let _ = runtime.register_definition(other);
    }
    let workflow = runtime
        .register_definition_resolved(&definition)
        .await
        .map_err(|error| describe(&error, None))?;
    runtime.run(workflow, input).await.map_err(|error| {
        let task = trace.failed.lock().unwrap().clone();
        describe(&error, task)
    })
}

/// Runs a workflow on the current thread, which must be able to wait for timers and requests.
pub(crate) async fn run_client_workflow(source: &str, input: Value, services: Services) -> Outcome {
    let trace = Arc::new(Trace::default());
    let result = run_workflow(source, input, &services, trace.clone()).await;
    Outcome {
        result,
        steps: trace.take(),
    }
}

struct PreparedRequest {
    method: Method,
    url: String,
    headers: Vec<(String, String)>,
    /// The endpoint's authentication policy, not yet applied.
    authentication: Value,
    body: Option<String>,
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

/// Fills the expressions of a value as the ows-rs runtime does for an HTTP call: a string may
/// be one expression or have expressions inside it.
fn interpolate(
    value: &Value,
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<Value, String> {
    use ows_core::ExpressionEngine as _;
    match value {
        Value::String(source) => ows_expressions::JqEngine::new()
            .evaluate_interpolation(source, input, variables)
            .map_err(|error| error.to_string()),
        Value::Array(values) => values
            .iter()
            .map(|value| interpolate(value, input, variables))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| {
                interpolate(value, input, variables).map(|value| (key.clone(), value))
            })
            .collect::<Result<Map<String, Value>, _>>()
            .map(Value::Object),
        _ => Ok(value.clone()),
    }
}

/// Builds the request an HTTP call's `with` describes.
fn prepare_http(
    args: &Value,
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<PreparedRequest, String> {
    let args = interpolate(args, input, variables)?;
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
    let text = |value: &Value| {
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned)
    };
    let authentication = args["endpoint"]["authentication"].clone();
    let mut headers = Vec::new();
    if let Some(map) = args["headers"].as_object() {
        for (key, value) in map {
            // Browsers forbid setting User-Agent and ignore it for fetch requests.
            if key.eq_ignore_ascii_case("user-agent")
                || (!authentication.is_null() && key.eq_ignore_ascii_case("authorization"))
            {
                continue;
            }
            headers.push((key.clone(), text(value)));
        }
    }
    let query = args["query"].as_object().filter(|query| !query.is_empty());
    let url = match query {
        Some(query) => {
            let mut encoded = form_urlencoded::Serializer::new(String::new());
            for (name, value) in query {
                encoded.append_pair(name, &text(value));
            }
            let (address, fragment) = endpoint
                .split_once('#')
                .map_or((endpoint, None), |(address, rest)| (address, Some(rest)));
            let joint = if address.contains('?') { '&' } else { '?' };
            let mut url = format!("{address}{joint}{}", encoded.finish());
            if let Some(fragment) = fragment {
                url.push('#');
                url.push_str(fragment);
            }
            url
        }
        None => endpoint.to_owned(),
    };
    let body = args.get("body").map(text);
    Ok(PreparedRequest {
        method,
        url,
        headers,
        authentication,
        body,
    })
}

/// Sends a request, signing in the way its authentication policy says.
async fn send_signed(mut request: PreparedRequest) -> Result<HttpResponse, String> {
    let policy = std::mem::take(&mut request.authentication);
    let runtime = Runtime::builder()
        .with_policy(self::policy())
        .build()
        .map_err(|error| describe(&error, None))?;
    let sign = |challenge: Option<String>| {
        let (runtime, policy) = (&runtime, &policy);
        let (method, url) = (request.method.to_string(), request.url.clone());
        async move {
            if policy.is_null() {
                return Ok(None);
            }
            runtime
                .authorization_header(policy, &method, &url, challenge.as_deref())
                .await
                .map_err(|error| describe(&error, None))
        }
    };
    let mut headers = request.headers.clone();
    if let Some(header) = sign(None).await? {
        headers.push(("Authorization".to_owned(), header));
    }
    let response = send_request(
        request.method.clone(),
        &request.url,
        headers,
        request.body.clone(),
    )
    .await?;
    // Digest signs what the server challenges it with.
    let challenge = response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("www-authenticate"))
        .map(|(_, value)| value.clone());
    if response.status != 401 || challenge.is_none() {
        return Ok(response);
    }
    let Some(header) = sign(challenge).await? else {
        return Ok(response);
    };
    let mut headers = request.headers.clone();
    headers.push(("Authorization".to_owned(), header));
    send_request(
        request.method.clone(),
        &request.url,
        headers,
        request.body.clone(),
    )
    .await
}

/// Sends the request of a node's settings once, whatever the status of the answer.
pub(crate) async fn send_once(args: &Value, input: &Value) -> ows_gpui_editor::HttpExchange {
    let mut variables = Map::new();
    variables.insert("input".to_owned(), input.clone());
    let mut exchange = ows_gpui_editor::HttpExchange::default();
    let request = match prepare_http(args, input, &variables) {
        Ok(request) => request,
        Err(error) => {
            exchange.error = Some(error);
            return exchange;
        }
    };
    exchange.url = format!("{} {}", request.method, request.url);
    let started = now_ms();
    let sent = send_signed(request).await;
    exchange.duration_ms = elapsed_ms(started);
    match sent {
        Ok(response) => {
            exchange.status = Some(response.status);
            exchange.headers = response.headers;
            exchange.body = response.text;
        }
        Err(error) => exchange.error = Some(error),
    }
    exchange
}

/// Where workflows run. The desktop gives them a thread of their own, with the timers and
/// sockets the runtime needs; a page runs them on its event loop.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct Engine {
    jobs: tokio::sync::mpsc::UnboundedSender<Job>,
}

#[cfg(not(target_family = "wasm"))]
enum Job {
    Run(String, Value, futures_channel::oneshot::Sender<Outcome>),
    Send(
        Value,
        Value,
        futures_channel::oneshot::Sender<ows_gpui_editor::HttpExchange>,
    ),
}

#[cfg(not(target_family = "wasm"))]
impl Engine {
    pub(crate) fn new(host: crate::host::PlaygroundHost) -> Self {
        let (jobs, mut queue) = tokio::sync::mpsc::unbounded_channel::<Job>();
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            tokio::task::LocalSet::new().block_on(&runtime, async move {
                let services = Services {
                    session: Rc::new(crate::host::session()),
                    host: Rc::new(host),
                };
                while let Some(job) = queue.recv().await {
                    let services = services.clone();
                    tokio::task::spawn_local(async move {
                        match job {
                            Job::Run(source, input, reply) => {
                                let _ =
                                    reply.send(run_client_workflow(&source, input, services).await);
                            }
                            Job::Send(args, input, reply) => {
                                let _ = reply.send(send_once(&args, &input).await);
                            }
                        }
                    });
                }
            });
        });
        Self { jobs }
    }

    pub(crate) fn run(
        &self,
        source: String,
        input: Value,
    ) -> impl Future<Output = Outcome> + use<> {
        let (reply, answer) = futures_channel::oneshot::channel();
        let _ = self.jobs.send(Job::Run(source, input, reply));
        async move {
            answer.await.unwrap_or_else(|_| Outcome {
                result: Err("the workflow runner stopped".to_owned()),
                steps: Vec::new(),
            })
        }
    }

    pub(crate) fn send(
        &self,
        args: Value,
        input: Value,
    ) -> impl Future<Output = ows_gpui_editor::HttpExchange> + use<> {
        let (reply, answer) = futures_channel::oneshot::channel();
        let _ = self.jobs.send(Job::Send(args, input, reply));
        async move {
            answer
                .await
                .unwrap_or_else(|_| ows_gpui_editor::HttpExchange {
                    error: Some("the workflow runner stopped".to_owned()),
                    ..Default::default()
                })
        }
    }
}

#[cfg(target_family = "wasm")]
pub(crate) struct Engine {
    services: Services,
}

#[cfg(target_family = "wasm")]
impl Engine {
    pub(crate) fn new(host: crate::host::PlaygroundHost) -> Self {
        Self {
            services: Services {
                session: Rc::new(crate::host::session()),
                host: Rc::new(host),
            },
        }
    }

    pub(crate) fn run(
        &self,
        source: String,
        input: Value,
    ) -> impl Future<Output = Outcome> + use<> {
        let services = self.services.clone();
        async move { run_client_workflow(&source, input, services).await }
    }

    pub(crate) fn send(
        &self,
        args: Value,
        input: Value,
    ) -> impl Future<Output = ows_gpui_editor::HttpExchange> + use<> {
        async move { send_once(&args, &input).await }
    }
}

/// What a server answered.
pub(crate) struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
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
    // gloo adds a stray `&` to an address that already has a query, so it gets the two apart.
    let (address, query) = endpoint.split_once('?').unwrap_or((endpoint, ""));
    let query: Vec<(String, String)> = form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let mut request = gloo_net::http::RequestBuilder::new(address)
        .method(method)
        .query(
            query
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str())),
        );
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
    let headers = response.headers().entries().collect();
    let text = response
        .text()
        .await
        .map_err(|error| format!("could not read HTTP response: {error}"))?;
    Ok(HttpResponse {
        status,
        headers,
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
                return Err(format!("HTTP request failed; check the URL: {error}"));
            }
        };
        let status = response.status();
        let headers = response
            .headers_names()
            .into_iter()
            .filter_map(|name| {
                let value = response.header(&name)?.to_owned();
                Some((name, value))
            })
            .collect();
        let text = response
            .into_string()
            .map_err(|error| format!("could not read HTTP response: {error}"))?;
        Ok(HttpResponse {
            status,
            headers,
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
    use futures_util::future::LocalBoxFuture;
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

    /// Runs a future the way the desktop's workflow thread does.
    fn block_on<F: Future>(future: F) -> F::Output {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, future)
    }

    fn outcome(session: &Rc<Session>, source: &str, input: Value) -> Outcome {
        let services = Services {
            session: session.clone(),
            host: Rc::new(TestHost),
        };
        block_on(run_client_workflow(source, input, services))
    }

    fn run_in(session: &Rc<Session>, source: &str, input: Value) -> Result<Value, String> {
        outcome(session, source, input).result
    }

    fn run(source: &str, input: Value) -> Result<Value, String> {
        run_in(&Rc::default(), source, input)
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
            "GraphQL" | "HTTP Request" => Expect::Error("missing `endpoint`"),
            "Guardrails" => Expect::Error("needs text in `text`"),
            "JWT" | "TOTP" => Expect::Error("needs a value in `secret`"),
            "LDAP" => Expect::Error("needs a value in `baseDn`"),
            "MCP Client" | "Message an Agent" => Expect::Error("missing `endpoint`"),
            "Rename Keys" => Expect::Error("needs a value in `from`"),
            "RSS Read" => Expect::Error("needs a value in `url`"),
            "Sort" => Expect::Error("needs a value in `key`"),
            "Stop And Error" => Expect::Error("Workflow error"),
            // Asks a local n8n for its workflows, which needs its API key.
            "n8n" => Expect::Error("http request"),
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
            let session = Rc::new(Session::default().with_files_in(folder.clone()));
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
        let session = Rc::new(Session::default());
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
    fn an_http_request_is_built_from_its_parameters_and_authentication() {
        let args = json!({
            "method": "post",
            "endpoint": {
                "uri": "https://example.com/items/${ .id }#top",
                "authentication": {"basic": {"username": "ada", "password": "${ .secret }"}}
            },
            "query": {"q": "a b&c", "id": "${ .id }"},
            "headers": {"authorization": "replaced", "X-Name": "item ${ .id }"},
            "body": {"n": "${ .id }"}
        });
        let input = json!({"id": 7, "secret": "pw"});
        let request = super::prepare_http(&args, &input, &Default::default()).unwrap();
        assert_eq!(request.method.as_str(), "POST");
        assert_eq!(
            request.url,
            "https://example.com/items/7?q=a+b%26c&id=7#top"
        );
        assert_eq!(
            request.headers,
            [("X-Name".to_owned(), "item 7".to_owned())]
        );
        // Signing in is the runtime's job, done as the request is sent.
        let header = block_on(Runtime::builder().build().unwrap().authorization_header(
            &request.authentication,
            "POST",
            &request.url,
            None,
        ));
        assert_eq!(header.unwrap().as_deref(), Some("Basic YWRhOnB3"));
        assert_eq!(request.body.as_deref(), Some(r#"{"n":7}"#));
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

    #[test]
    fn a_run_reports_every_task_it_started() {
        let source = json!({
            "document": {"dsl": "1.0.3", "namespace": "test", "name": "trace", "version": "0.1.0"},
            "do": [
                {"group": {"do": [{"first": {"set": {"n": 1}}}]}},
                {"fail": {"raise": {"error": {"type": "https://example.com/e", "status": 400, "title": "No"}}}}
            ]
        })
        .to_string();
        let outcome = outcome(&Rc::default(), &source, json!({}));
        assert_eq!(outcome.result, Err("fail: No".to_owned()));
        let steps: Vec<_> = outcome
            .steps
            .iter()
            .map(|step| (step.name.as_str(), step.status.as_str()))
            .collect();
        assert_eq!(
            steps,
            [
                ("group", "succeeded"),
                ("first", "succeeded"),
                ("fail", "failed")
            ]
        );
    }

    #[test]
    fn a_workflow_cannot_read_local_files() {
        let source = json!({
            "document": {"dsl": "1.0.3", "namespace": "test", "name": "files", "version": "0.1.0"},
            "do": [{"peek": {"call": "file:///etc/hostname"}}]
        })
        .to_string();
        let error = run(&source, json!({})).unwrap_err();
        assert!(error.contains("not allowed"), "{error}");
    }

    /// The desktop's workflow thread takes work and answers.
    #[test]
    fn the_engine_runs_a_workflow_on_its_own_thread() {
        let (host, _questions) = crate::host::PlaygroundHost::new();
        let engine = Engine::new(host);
        let outcome =
            futures_executor::block_on(engine.run(STARTER_WORKFLOW.to_owned(), json!({})));
        assert_eq!(
            outcome.result,
            Ok(json!({"greeting": "Hello, Open Workflow Specification!"}))
        );
    }
}
