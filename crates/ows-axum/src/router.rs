//! The static router builder, custom route handlers and the generic runner.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Path, Request};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, MethodFilter, MethodRouter};
use axum::{RequestPartsExt, Router};
use http::{header, HeaderMap, HeaderValue, StatusCode};
use ows::dsl_models::WorkflowDefinition;
use ows::Runtime;
use serde_json::{json, Value};

use crate::binding::{BindingRules, DEFAULT_MAX_BODY_BYTES};
use crate::dynamic::DynamicWorkflowRouter;
use crate::executor::{ExecutionTrigger, RuntimeExecutor, WorkflowExecutor};
use crate::instances::{InMemoryInstanceStore, InstanceFilter, InstanceStatus, InstanceStore};
use crate::mapping::{self, HeaderPolicy, InboundRequest};
use crate::openapi::{generate_openapi, OpenApiInfo};
use crate::problem::{ErrorMapping, Problem};
use crate::registry::{self, RegisteredWorkflow, RouterError, Shared, WorkflowSet};

/// Builds an [`axum::Router`] serving workflows.
///
/// By default it mounts both the custom routes declared in
/// `document.metadata.http` and the generic runner API under `/flow`, plus
/// `GET /flow/health` and `GET /openapi.json`.
///
/// ```no_run
/// # use std::sync::Arc;
/// # fn defs() -> Vec<ows::dsl_models::WorkflowDefinition> { vec![] }
/// let runtime = Arc::new(ows::Runtime::new());
/// let app: axum::Router = ows_axum::WorkflowRouterBuilder::new(runtime)
///     .workflows(defs())
///     .runner_prefix("/q/flow")
///     .required_prefix("/api/")
///     .build()
///     .expect("valid workflow routes");
/// ```
pub struct WorkflowRouterBuilder {
    runtime: Runtime,
    workflows: Vec<WorkflowDefinition>,
    executor: Arc<dyn WorkflowExecutor>,
    instances: Arc<dyn InstanceStore>,
    settings: Settings,
    errors: ErrorMapping,
    header_policy: HeaderPolicy,
}

/// Router settings that survive dynamic reloads.
#[derive(Clone)]
pub(crate) struct Settings {
    pub custom_routes: bool,
    pub runner: bool,
    pub prefix: String,
    pub health: bool,
    pub openapi_path: Option<String>,
    pub openapi_info: OpenApiInfo,
    pub rules: BindingRules,
    pub default_wait: bool,
    pub runner_max_body_bytes: usize,
}

impl WorkflowRouterBuilder {
    /// Starts a builder for the given runtime.
    pub fn new(runtime: Arc<Runtime>) -> Self {
        Self::from_runtime((*runtime).clone())
    }

    /// Starts a builder from an owned runtime (runtimes are cheap to clone).
    pub fn from_runtime(runtime: Runtime) -> Self {
        Self {
            runtime,
            workflows: Vec::new(),
            executor: Arc::new(RuntimeExecutor),
            instances: Arc::new(InMemoryInstanceStore::default()),
            settings: Settings {
                custom_routes: true,
                runner: true,
                prefix: "/flow".into(),
                health: true,
                openapi_path: Some("/openapi.json".into()),
                openapi_info: OpenApiInfo::default(),
                rules: BindingRules::default(),
                default_wait: false,
                runner_max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            },
            errors: ErrorMapping::default(),
            header_policy: HeaderPolicy::default(),
        }
    }

    /// Adds a workflow definition.
    pub fn workflow(mut self, definition: WorkflowDefinition) -> Self {
        self.workflows.push(definition);
        self
    }

    /// Adds workflow definitions.
    pub fn workflows(mut self, definitions: impl IntoIterator<Item = WorkflowDefinition>) -> Self {
        self.workflows.extend(definitions);
        self
    }

    /// Replaces the executor (to intercept executions).
    pub fn executor(mut self, executor: impl WorkflowExecutor) -> Self {
        self.executor = Arc::new(executor);
        self
    }

    /// Replaces the store of execution records.
    pub fn instance_store(mut self, store: Arc<dyn InstanceStore>) -> Self {
        self.instances = store;
        self
    }

    /// Enables or disables custom routes from `document.metadata.http`.
    pub fn custom_routes(mut self, enabled: bool) -> Self {
        self.settings.custom_routes = enabled;
        self
    }

    /// Enables or disables the generic runner API.
    pub fn runner(mut self, enabled: bool) -> Self {
        self.settings.runner = enabled;
        self
    }

    /// Sets the runner prefix (default `/flow`).
    pub fn runner_prefix(mut self, prefix: impl Into<String>) -> Self {
        let p = prefix.into();
        let p = format!("/{}", p.trim_matches('/'));
        self.settings.prefix = p;
        self
    }

    /// Enables or disables `GET {prefix}/health`.
    pub fn health(mut self, enabled: bool) -> Self {
        self.settings.health = enabled;
        self
    }

    /// Serves the OpenAPI document at `path`, or disables it with `None`.
    pub fn openapi(mut self, path: Option<&str>) -> Self {
        self.settings.openapi_path = path.map(String::from);
        self
    }

    /// Sets the OpenAPI `info` object.
    pub fn openapi_info(mut self, info: OpenApiInfo) -> Self {
        self.settings.openapi_info = info;
        self
    }

    /// Requires every custom route to start with `prefix` (e.g. `/api/`).
    pub fn required_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.settings.rules.required_prefix = Some(prefix.into());
        self
    }

    /// Reserves paths (and everything below them) for the host app.
    pub fn reserved_paths(mut self, paths: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.settings
            .rules
            .reserved_paths
            .extend(paths.into_iter().map(Into::into));
        self
    }

    /// Whether `POST {prefix}/exec/...` waits for completion when `?wait` is
    /// absent (default `false`: `202 Accepted`).
    pub fn default_wait(mut self, wait: bool) -> Self {
        self.settings.default_wait = wait;
        self
    }

    /// The body limit for runner endpoints (default 2 MiB).
    pub fn runner_max_body_bytes(mut self, limit: usize) -> Self {
        self.settings.runner_max_body_bytes = limit;
        self
    }

    /// Sets the header forwarding policy for `include_request` workflows.
    pub fn header_policy(mut self, policy: HeaderPolicy) -> Self {
        self.header_policy = policy;
        self
    }

    /// Exposes internal (5xx) error details to clients (default `false`).
    pub fn expose_internal_errors(mut self, expose: bool) -> Self {
        self.errors.expose_internal_errors = expose;
        self
    }

    fn into_parts(self) -> (Arc<RouterFactory>, Vec<WorkflowDefinition>) {
        let shared = Arc::new(Shared {
            runtime: self.runtime,
            executor: self.executor,
            instances: self.instances,
            active: Default::default(),
            errors: self.errors,
            header_policy: self.header_policy,
        });
        (
            Arc::new(RouterFactory {
                shared,
                settings: self.settings,
            }),
            self.workflows,
        )
    }

    /// Builds a static router.
    pub fn build(self) -> Result<Router, RouterError> {
        let (factory, workflows) = self.into_parts();
        factory.build(&workflows).map(|(router, _)| router)
    }

    /// Builds a router whose workflows can be swapped at runtime.
    pub fn build_dynamic(self) -> Result<DynamicWorkflowRouter, RouterError> {
        let (factory, workflows) = self.into_parts();
        DynamicWorkflowRouter::new(factory, &workflows)
    }
}

/// Builds routers from a fixed configuration.
pub(crate) struct RouterFactory {
    pub shared: Arc<Shared>,
    pub settings: Settings,
}

/// Per-router state.
struct AppState {
    shared: Arc<Shared>,
    settings: Settings,
    set: WorkflowSet,
    openapi: Value,
}

impl RouterFactory {
    fn effective_rules(&self) -> BindingRules {
        let mut rules = self.settings.rules.clone();
        if self.settings.runner || self.settings.health {
            rules.reserved_paths.push(self.settings.prefix.clone());
        }
        if let Some(p) = &self.settings.openapi_path {
            rules.reserved_paths.push(p.clone());
        }
        rules
    }

    /// Compiles workflows into a router. Nothing is swapped or mounted if this
    /// fails.
    pub fn build(
        &self,
        workflows: &[WorkflowDefinition],
    ) -> Result<(Router, WorkflowSet), RouterError> {
        let set = WorkflowSet::build(&self.shared.runtime, workflows, &self.effective_rules())?;
        let openapi = generate_openapi(
            set.iter().map(|w| w.definition.as_ref()),
            &self.settings.openapi_info,
        );
        let state = Arc::new(AppState {
            shared: self.shared.clone(),
            settings: self.settings.clone(),
            set: set.clone(),
            openapi,
        });

        let mut router = Router::new();
        if self.settings.custom_routes {
            router = mount_custom_routes(router, &state);
        }
        let prefix = self.settings.prefix.as_str();
        if self.settings.runner {
            let s = state.clone();
            router = router.route(
                &format!("{prefix}/definitions"),
                get(move || list_definitions(s.clone())),
            );
            let s = state.clone();
            router = router.route(
                &format!("{prefix}/definitions/{{namespace}}/{{name}}"),
                get(
                    move |Path((ns, name)): Path<(String, String)>, headers: HeaderMap| {
                        get_definition(s.clone(), ns, name, None, headers)
                    },
                ),
            );
            let s = state.clone();
            router = router.route(
                &format!("{prefix}/definitions/{{namespace}}/{{name}}/{{version}}"),
                get(
                    move |Path((ns, name, v)): Path<(String, String, String)>,
                          headers: HeaderMap| {
                        get_definition(s.clone(), ns, name, Some(v), headers)
                    },
                ),
            );
            let s = state.clone();
            router = router.route(
                &format!("{prefix}/exec/{{*rest}}"),
                post(move |Path(rest): Path<String>, req: Request| exec(s.clone(), rest, req)),
            );
            let s = state.clone();
            router = router.route(
                &format!("{prefix}/instances"),
                get(move |req: Request| instances(s.clone(), String::new(), req)),
            );
            let s = state.clone();
            router = router.route(
                &format!("{prefix}/instances/{{*rest}}"),
                get(move |Path(rest): Path<String>, req: Request| instances(s.clone(), rest, req)),
            );
        }
        if self.settings.health {
            let s = state.clone();
            router = router.route(
                &format!("{prefix}/health"),
                get(move || async move {
                    mapping::json_response(
                        StatusCode::OK,
                        &json!({ "status": "UP", "workflows": s.set.len() }),
                    )
                }),
            );
        }
        if let Some(path) = &self.settings.openapi_path {
            let s = state.clone();
            router = router.route(
                path,
                get(move || async move { mapping::json_response(StatusCode::OK, &s.openapi) }),
            );
        }
        Ok((router, set))
    }
}

fn mount_custom_routes(mut router: Router, state: &Arc<AppState>) -> Router {
    // Group enabled bindings by path so each path gets one MethodRouter.
    let mut by_path: BTreeMap<String, Vec<RegisteredWorkflow>> = BTreeMap::new();
    for wf in state.set.iter().filter(|w| w.enabled) {
        if let Some(b) = &wf.binding {
            by_path.entry(b.path.clone()).or_default().push(wf.clone());
        }
    }
    for (path, workflows) in by_path {
        let mut method_router: MethodRouter = MethodRouter::new();
        for wf in workflows {
            let binding = wf.binding.clone().expect("grouped by binding");
            let filter = match MethodFilter::try_from(binding.method.clone()) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let s = state.clone();
            method_router = method_router.on(filter, move |req: Request| {
                custom_route(s.clone(), wf.clone(), req)
            });
        }
        router = router.route(&path, method_router);
    }
    router
}

async fn custom_route(state: Arc<AppState>, wf: RegisteredWorkflow, req: Request) -> Response {
    let binding = wf.binding.clone().expect("custom routes have bindings");
    let (mut parts, body) = req.into_parts();
    let path_params: Vec<(String, String)> = if binding.path_params.is_empty() {
        Vec::new()
    } else {
        match parts.extract::<Path<Vec<(String, String)>>>().await {
            Ok(Path(p)) => p,
            Err(rejection) => return rejection.into_response(),
        }
    };
    let bytes = match mapping::read_body(&parts.headers, body, binding.max_body_bytes).await {
        Ok(b) => b,
        Err(p) => return p.into_response(),
    };
    let inbound = InboundRequest {
        method: parts.method.clone(),
        path: parts.uri.path().to_string(),
        raw_query: parts.uri.query().map(String::from),
        headers: parts.headers.clone(),
        path_params,
        body: bytes,
    };
    let input = if binding.include_request {
        inbound.envelope_input(&state.shared.header_policy)
    } else {
        inbound.flat_input()
    };
    let input = match input {
        Ok(v) => v,
        Err(p) => return p.into_response(),
    };
    let trigger = ExecutionTrigger::CustomRoute {
        method: binding.method.to_string(),
        path: binding.path.clone(),
    };
    let (_, handle) = state.shared.start(&wf, input, trigger, parts.headers);
    match registry::join(handle).await {
        Ok(output) => mapping::output_to_response(output, &parts.method),
        Err(e) => state.shared.errors.problem(&e).into_response(),
    }
}

async fn list_definitions(state: Arc<AppState>) -> Response {
    let list: Vec<Value> = state
        .set
        .iter()
        .map(RegisteredWorkflow::summary_json)
        .collect();
    mapping::json_response(StatusCode::OK, &Value::Array(list))
}

/// Serializes a definition with metadata back under `document.metadata`.
pub(crate) fn definition_value(def: &WorkflowDefinition) -> Value {
    let mut value = serde_json::to_value(def).unwrap_or(Value::Null);
    if let Value::Object(root) = &mut value {
        if let Some(metadata) = root.remove("metadata") {
            if let Some(Value::Object(document)) = root.get_mut("document") {
                document.insert("metadata".into(), metadata);
            }
        }
    }
    value
}

fn wants_yaml(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .find(|v| v.contains("yaml") || v.contains("json"))
        .is_some_and(|v| v.contains("yaml"))
}

async fn get_definition(
    state: Arc<AppState>,
    namespace: String,
    name: String,
    version: Option<String>,
    headers: HeaderMap,
) -> Response {
    let Some(wf) = state.set.get(&namespace, &name, version.as_deref()) else {
        return Problem::not_found(format!(
            "workflow `{namespace}/{name}{}` is not registered",
            version.map(|v| format!("/{v}")).unwrap_or_default()
        ))
        .into_response();
    };
    let value = definition_value(&wf.definition);
    if wants_yaml(&headers) {
        match serde_yaml::to_string(&value) {
            Ok(yaml) => {
                let mut r = (StatusCode::OK, yaml).into_response();
                r.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/yaml"),
                );
                r
            }
            Err(e) => Problem::internal(e.to_string()).into_response(),
        }
    } else {
        mapping::json_response(StatusCode::OK, &value)
    }
}

fn query_pairs(req: &Request) -> Vec<(String, String)> {
    req.uri()
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

fn segments(rest: &str) -> Vec<String> {
    rest.split('/')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

async fn exec(state: Arc<AppState>, rest: String, req: Request) -> Response {
    let seg = segments(&rest);
    let s: Vec<&str> = seg.iter().map(String::as_str).collect();
    let control = |a: &str| matches!(a, "cancel" | "suspend" | "resume");
    match s.as_slice() {
        [ns, name] => run(state, ns, name, None, None, req).await,
        [ns, name, "sync"] => run(state, ns, name, None, Some(true), req).await,
        [ns, name, id, action] if control(action) => {
            instance_control(state, ns, name, None, id, action)
        }
        [ns, name, version, "sync"] => run(state, ns, name, Some(version), Some(true), req).await,
        [ns, name, version] => run(state, ns, name, Some(version), None, req).await,
        [ns, name, version, id, action] if control(action) => {
            instance_control(state, ns, name, Some(version), id, action)
        }
        _ => Problem::not_found(format!("no runner endpoint at `exec/{rest}`")).into_response(),
    }
}

async fn run(
    state: Arc<AppState>,
    namespace: &str,
    name: &str,
    version: Option<&str>,
    force_wait: Option<bool>,
    req: Request,
) -> Response {
    let Some(wf) = state.set.get_executable(namespace, name, version).cloned() else {
        return Problem::not_found(format!(
            "workflow `{namespace}/{name}{}` is not registered",
            version.map(|v| format!("/{v}")).unwrap_or_default()
        ))
        .into_response();
    };
    if !wf.enabled {
        return Problem::conflict(format!(
            "workflow `{}` is disabled (document.metadata.enabled: false)",
            wf.compiled.id.key()
        ))
        .into_response();
    }
    let wait = match force_wait {
        Some(w) => w,
        None => match query_pairs(&req).into_iter().find(|(k, _)| k == "wait") {
            Some((_, v)) => match v.to_ascii_lowercase().as_str() {
                "" | "true" | "1" | "yes" => true,
                "false" | "0" | "no" => false,
                _ => return Problem::bad_request("`wait` must be true or false").into_response(),
            },
            None => state.settings.default_wait,
        },
    };
    let (parts, body) = req.into_parts();
    let bytes = match mapping::read_body(&parts.headers, body, state.settings.runner_max_body_bytes)
        .await
    {
        Ok(b) => b,
        Err(p) => return p.into_response(),
    };
    let input = match mapping::parse_body(&parts.headers, &bytes) {
        Ok(v) => v.unwrap_or_else(|| json!({})),
        Err(p) => return p.into_response(),
    };
    let (instance_id, handle) =
        state
            .shared
            .start(&wf, input, ExecutionTrigger::Runner, parts.headers);
    if wait {
        match registry::join(handle).await {
            Ok(output) => mapping::json_response(StatusCode::OK, &output),
            Err(e) => state.shared.errors.problem(&e).into_response(),
        }
    } else {
        let mut r = mapping::json_response(
            StatusCode::ACCEPTED,
            &json!({
                "instanceId": instance_id,
                "namespace": wf.namespace(),
                "name": wf.name(),
                "version": wf.version(),
                "status": InstanceStatus::Running,
            }),
        );
        if let Ok(v) = HeaderValue::from_str(&format!(
            "{}/instances/{instance_id}",
            state.settings.prefix
        )) {
            r.headers_mut().insert(header::LOCATION, v);
        }
        r
    }
}

fn instance_control(
    state: Arc<AppState>,
    namespace: &str,
    name: &str,
    version: Option<&str>,
    instance_id: &str,
    action: &str,
) -> Response {
    let record = state
        .shared
        .instances
        .get(instance_id)
        .filter(|r| r.namespace == namespace && r.name == name)
        .filter(|r| version.is_none_or(|v| v == r.version));
    let Some(record) = record else {
        return Problem::not_found(format!(
            "no execution `{instance_id}` of workflow `{namespace}/{name}`"
        ))
        .into_response();
    };
    match action {
        "cancel" => {
            if record.status.is_terminal() {
                return Problem::conflict(format!(
                    "execution `{instance_id}` is already {}",
                    record.status.as_str()
                ))
                .into_response();
            }
            if !state.shared.cancel(instance_id) {
                return Problem::conflict(format!(
                    "execution `{instance_id}` is not running in this process"
                ))
                .into_response();
            }
            mapping::json_response(
                StatusCode::ACCEPTED,
                &json!({ "instanceId": instance_id, "status": "cancelling" }),
            )
        }
        other => Problem::not_implemented(format!(
            "`{other}` is not supported: the ows runtime has no suspend/resume of running executions yet"
        ))
        .into_response(),
    }
}

async fn instances(state: Arc<AppState>, rest: String, req: Request) -> Response {
    let mut filter = InstanceFilter::default();
    for (k, v) in query_pairs(&req) {
        match k.as_str() {
            "namespace" => filter.namespace = Some(v),
            "name" => filter.name = Some(v),
            "version" => filter.version = Some(v),
            "status" => match serde_json::from_value::<InstanceStatus>(json!(v)) {
                Ok(s) => filter.status = Some(s),
                Err(_) => {
                    return Problem::bad_request(format!("unknown status `{v}`")).into_response()
                }
            },
            _ => {}
        }
    }
    let seg = segments(&rest);
    match seg.as_slice() {
        [] => {}
        [id] => {
            return match state.shared.instances.get(id) {
                Some(r) => mapping::json_response(StatusCode::OK, &json!(r)),
                None => Problem::not_found(format!("no execution `{id}`")).into_response(),
            }
        }
        [ns, name] => {
            filter.namespace = Some(ns.clone());
            filter.name = Some(name.clone());
        }
        [ns, name, version] => {
            filter.namespace = Some(ns.clone());
            filter.name = Some(name.clone());
            filter.version = Some(version.clone());
        }
        _ => return Problem::not_found("unknown instances endpoint").into_response(),
    }
    let list = state.shared.instances.list(&filter);
    mapping::json_response(StatusCode::OK, &json!(list))
}
