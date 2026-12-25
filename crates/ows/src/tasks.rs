//! Built-in OWS task implementations.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::platform::{self, JoinSet};
use ows_core::{
    ErrorKind, EventMessage, ExpressionContext, ProblemDetails, StandardErrorType, WorkflowError,
};
use serde_json::{json, Map, Value};

use crate::dsl_models;
use crate::engine::{
    eval_expr, eval_interpolation, exec_scope, exec_task, is_truthy, parse_directive, ExecContext,
    FlowDirective,
};
use crate::ir::*;
use crate::runtime::RuntimeInner;
use crate::service::FunctionRequest;

/// The result of dispatching a task.
pub(crate) struct Dispatched {
    /// The raw task output.
    pub output: Value,
    /// An optional directive decided by the task itself.
    pub directive: Option<FlowDirective>,
}

/// Dispatches a task to its concrete implementation and returns its raw output.
pub(crate) async fn dispatch(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    task: &CompiledTask,
    task_input: &Value,
    expr_ctx: &mut ExpressionContext,
    exec_ctx: &mut ExecContext,
) -> Result<Dispatched, WorkflowError> {
    let output = match &task.kind {
        CompiledTaskKind::Set(d) => task_set(inner, d, expr_ctx)?,
        CompiledTaskKind::Do(body) => {
            exec_scope(inner, workflow, body, exec_ctx, task_input, None).await?
        }
        CompiledTaskKind::For(d) => {
            task_for(inner, workflow, d, task_input, expr_ctx, exec_ctx).await?
        }
        CompiledTaskKind::Fork(d) => {
            task_fork(inner, workflow, d, task_input, expr_ctx, exec_ctx).await?
        }
        CompiledTaskKind::Switch(cases) => {
            let (out, directive) = task_switch(inner, cases, task_input, expr_ctx)?;
            return Ok(Dispatched {
                output: out,
                directive,
            });
        }
        CompiledTaskKind::Try(d) => {
            let (output, directive) =
                task_try(inner, workflow, d, task_input, expr_ctx, exec_ctx).await?;
            return Ok(Dispatched { output, directive });
        }
        CompiledTaskKind::Emit(d) => task_emit(inner, workflow, d, expr_ctx).await?,
        CompiledTaskKind::Listen(d) => task_listen(inner, workflow, d, expr_ctx, exec_ctx).await?,
        CompiledTaskKind::Raise(d) => {
            return Err(task_raise(inner, workflow, task, d, expr_ctx, exec_ctx)?);
        }
        CompiledTaskKind::Call(d) => {
            Box::pin(task_call(inner, workflow, d, expr_ctx, exec_ctx)).await?
        }
        CompiledTaskKind::Run(d) => task_run(inner, d, task_input, expr_ctx, exec_ctx).await?,
        CompiledTaskKind::Wait(d) => task_wait(inner, d, task_input, expr_ctx, exec_ctx).await?,
    };
    Ok(Dispatched {
        output,
        directive: None,
    })
}

/// The `set` task.
fn task_set(
    inner: &Arc<RuntimeInner>,
    def: &SetDef,
    expr_ctx: &ExpressionContext,
) -> Result<Value, WorkflowError> {
    match &def.values {
        SetValues::Expression(src) => {
            eval_interpolation(inner, &Value::String(src.clone()), expr_ctx)
        }
        SetValues::Map(entries) => {
            let mut out = Map::new();
            for (k, v) in entries {
                let resolved = deep_interpolate(inner, v, expr_ctx)?;
                out.insert(k.clone(), resolved);
            }
            Ok(Value::Object(out))
        }
    }
}

/// The `for` task.
async fn task_for(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    def: &ForDef,
    task_input: &Value,
    expr_ctx: &ExpressionContext,
    exec_ctx: &mut ExecContext,
) -> Result<Value, WorkflowError> {
    let vars = expr_ctx.as_variable_map();
    let collection = eval_expr(inner, &def.in_, task_input, &vars, None)?;
    let items = match collection {
        Value::Array(items) => items,
        Value::Null => Vec::new(),
        other => {
            return Err(WorkflowError::new(
                ErrorKind::Expression,
                ProblemDetails::standard(StandardErrorType::Expression)
                    .with_detail(format!("for `in` must evaluate to an array, got `{other}`")),
            ))
        }
    };

    let max_iterations = inner.policy.max_loop_iterations;
    if items.len() > max_iterations {
        return Err(crate::error::policy_error(format!(
            "for loop exceeds the maximum of {max_iterations} iterations"
        )));
    }

    let mut body_input = task_input.clone();
    let mut output = Value::Null;

    // Per the spec, `each` defaults to `item` and `at` defaults to `index`.
    let each_name = def.each.as_str();
    let at_name = def.at.as_deref().unwrap_or("index");

    for (index, item) in items.into_iter().enumerate() {
        if exec_ctx.cancel.is_cancelled() {
            return Err(WorkflowError::cancelled().with_execution(exec_ctx.execution_id.clone()));
        }

        exec_ctx.loop_vars.insert(each_name.to_string(), item);
        exec_ctx.loop_vars.insert(at_name.to_string(), json!(index));

        if let Some(while_expr) = &def.while_ {
            let vars = exec_ctx.variables(&body_input, &Value::Null, None);
            let cond = eval_expr(inner, while_expr, &body_input, &vars, None)?;
            if !is_truthy(&cond) {
                break;
            }
        }

        let body_output =
            exec_scope(inner, workflow, &def.body, exec_ctx, &body_input, None).await?;
        output = body_output.clone();
        body_input = body_output;

        if exec_ctx.ended.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
    }

    exec_ctx.loop_vars.remove(each_name);
    exec_ctx.loop_vars.remove(at_name);

    Ok(output)
}

/// The `fork` task.
async fn task_fork(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    def: &ForkDef,
    task_input: &Value,
    expr_ctx: &ExpressionContext,
    exec_ctx: &ExecContext,
) -> Result<Value, WorkflowError> {
    let _ = expr_ctx;
    if def.branches.is_empty() {
        return Ok(Value::Array(Vec::new()));
    }

    if def.compete {
        let mut set = JoinSet::new();
        for (i, branch) in def.branches.iter().enumerate() {
            set.spawn(crate::language::carry(run_branch(
                inner.clone(),
                workflow.clone(),
                branch.clone(),
                task_input.clone(),
                exec_ctx.clone(),
                i,
            )));
        }
        let winner = match set.join_next().await {
            Some(Ok((_i, Ok(value)))) => value,
            Some(Ok((_i, Err(err)))) => {
                set.shutdown().await;
                return Err(err);
            }
            Some(Err(err)) => {
                set.shutdown().await;
                return Err(crate::error::runtime_error(format!(
                    "fork branch failed: {err}"
                )));
            }
            None => Value::Null,
        };
        set.shutdown().await;
        Ok(winner)
    } else {
        let mut set = JoinSet::new();
        for (i, branch) in def.branches.iter().enumerate() {
            set.spawn(crate::language::carry(run_branch(
                inner.clone(),
                workflow.clone(),
                branch.clone(),
                task_input.clone(),
                exec_ctx.clone(),
                i,
            )));
        }

        let mut results: Vec<Option<Result<Value, WorkflowError>>> = vec![None; def.branches.len()];
        let mut first_error: Option<WorkflowError> = None;
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((i, Ok(value))) => results[i] = Some(Ok(value)),
                Ok((i, Err(err))) => {
                    if first_error.is_none() {
                        first_error = Some(err.clone());
                    }
                    results[i] = Some(Err(err));
                }
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(crate::error::runtime_error(format!(
                            "fork branch panicked: {err}"
                        )));
                    }
                }
            }
        }

        if let Some(err) = first_error {
            return Err(err);
        }

        let outputs = results
            .into_iter()
            .map(|r| r.unwrap().unwrap_or(Value::Null))
            .collect();
        Ok(Value::Array(outputs))
    }
}

/// Runs a single fork branch and returns `(branch_index, output)`.
async fn run_branch(
    inner: Arc<RuntimeInner>,
    workflow: Arc<CompiledWorkflow>,
    task: CompiledTask,
    input: Value,
    mut ctx: ExecContext,
    index: usize,
) -> (usize, Result<Value, WorkflowError>) {
    let mut input = input;
    let result = exec_task(&inner, &workflow, &task, &mut input, &mut ctx).await;
    (index, result.map(|r| r.output))
}

/// The `switch` task. Returns the matched case's directive, if any.
fn task_switch(
    inner: &Arc<RuntimeInner>,
    cases: &[SwitchCase],
    task_input: &Value,
    expr_ctx: &ExpressionContext,
) -> Result<(Value, Option<FlowDirective>), WorkflowError> {
    let vars = expr_ctx.as_variable_map();
    for case in cases {
        let matched = match &case.when {
            Some(cond) => is_truthy(&eval_expr(inner, cond, task_input, &vars, None)?),
            None => true, // default case
        };
        if matched {
            let directive = case
                .then
                .as_deref()
                .map(parse_directive)
                .unwrap_or(FlowDirective::Continue);
            return Ok((task_input.clone(), Some(directive)));
        }
    }
    Ok((task_input.clone(), None))
}

/// The `try` task.
async fn task_try(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    def: &TryDef,
    task_input: &Value,
    expr_ctx: &ExpressionContext,
    exec_ctx: &mut ExecContext,
) -> Result<(Value, Option<FlowDirective>), WorkflowError> {
    let catch = &def.catch;
    let mut attempt: usize = 0;
    // When the first attempt failed, which `limit.duration` counts from.
    let mut failing_since: Option<platform::Instant> = None;
    // `limit.attempt.duration`, which bounds each retry.
    let mut attempt_limit: Option<Duration> = None;

    loop {
        if exec_ctx.cancel.is_cancelled() {
            return Err(WorkflowError::cancelled().with_execution(exec_ctx.execution_id.clone()));
        }

        let body = exec_scope(inner, workflow, &def.body, exec_ctx, task_input, None);
        let result = match attempt_limit {
            Some(limit) => platform::timeout(limit, body)
                .await
                .unwrap_or_else(|_| Err(WorkflowError::timeout(None))),
            None => body.await,
        };
        match result {
            Ok(output) => return Ok((output, None)),
            Err(err) => {
                set_error_var(exec_ctx, catch, &err);

                if !catch_matches(inner, catch, &err, expr_ctx, exec_ctx)? {
                    return Err(err);
                }

                if let Some(retry) = &catch.retry {
                    let attempts_left = retry.attempt_count.is_none_or(|limit| attempt < limit);
                    if attempts_left && retryable(inner, retry, &err, expr_ctx, exec_ctx)? {
                        let retry = evaluated_retry(inner, retry, expr_ctx, exec_ctx)?;
                        let delay = compute_delay(inner, &retry, attempt + 1);
                        let since = *failing_since.get_or_insert_with(platform::Instant::now);
                        let in_time = retry
                            .retry_duration
                            .is_none_or(|limit| since.elapsed().saturating_add(delay) < limit);
                        if in_time {
                            attempt += 1;
                            attempt_limit = retry.attempt_duration;
                            wait_with_cancel(exec_ctx, delay).await?;
                            // A policy without a delay or a limit must not
                            // keep the thread to itself.
                            tokio::task::yield_now().await;
                            continue;
                        }
                    }
                }

                // `catch.then` sends the flow on from here, once handled.
                let directive = catch.then.as_deref().map(parse_directive);
                if let Some(do_tasks) = &catch.do_ {
                    let handler_output =
                        exec_scope(inner, workflow, do_tasks, exec_ctx, task_input, None).await?;
                    return Ok((handler_output, directive));
                }

                return Ok((task_input.clone(), directive));
            }
        }
    }
}

/// A retry policy with its durations worked out, for the error just caught.
fn evaluated_retry(
    inner: &Arc<RuntimeInner>,
    retry: &RetryPolicyDef,
    expr_ctx: &ExpressionContext,
    exec_ctx: &ExecContext,
) -> Result<RetryPolicyDef, WorkflowError> {
    let mut policy = retry.clone();
    let expressions = &retry.expressions;
    if *expressions == Default::default() {
        return Ok(policy);
    }
    let mut ctx = expr_ctx.clone();
    ctx.extra_vars.extend(exec_ctx.loop_vars.clone());
    let value = |expression: &Option<String>| {
        expression
            .as_ref()
            .map(|expression| evaluate_duration(inner, expression, &ctx))
            .transpose()
    };
    policy.delay = value(&expressions.delay)?.or(policy.delay);
    if let Some((from, to)) = policy.jitter.as_mut() {
        *from = value(&expressions.jitter_from)?.unwrap_or(*from);
        *to = value(&expressions.jitter_to)?.unwrap_or(*to);
    }
    policy.attempt_duration = value(&expressions.attempt_duration)?.or(policy.attempt_duration);
    policy.retry_duration = value(&expressions.retry_duration)?.or(policy.retry_duration);
    Ok(policy)
}

fn set_error_var(exec_ctx: &mut ExecContext, catch: &CatchDef, err: &WorkflowError) {
    let name = catch.as_.clone().unwrap_or_else(|| "error".to_string());
    exec_ctx.loop_vars.insert(name, err.to_problem_json());
}

fn catch_matches(
    inner: &Arc<RuntimeInner>,
    catch: &CatchDef,
    err: &WorkflowError,
    expr_ctx: &ExpressionContext,
    exec_ctx: &ExecContext,
) -> Result<bool, WorkflowError> {
    if let Some(filter) = &catch.filter {
        for (key, expected) in filter {
            let actual = match key.as_str() {
                "type" => Value::String(err.problem.type_.clone()),
                "status" => json!(err.problem.status),
                "title" => Value::String(err.problem.title.clone()),
                "detail" => Value::String(err.problem.detail.clone().unwrap_or_default()),
                "instance" => Value::String(err.problem.instance.clone().unwrap_or_default()),
                other => err
                    .problem
                    .extensions
                    .as_ref()
                    .and_then(|e| e.get(other))
                    .cloned()
                    .unwrap_or(Value::Null),
            };
            if !values_equal(&actual, expected) {
                return Ok(false);
            }
        }
    }

    let mut vars = expr_ctx.as_variable_map();
    for (k, v) in &exec_ctx.loop_vars {
        vars.insert(k.clone(), v.clone());
    }

    if let Some(when) = &catch.when {
        if !is_truthy(&eval_expr(inner, when, &Value::Null, &vars, None)?) {
            return Ok(false);
        }
    }
    if let Some(except) = &catch.except_when {
        if is_truthy(&eval_expr(inner, except, &Value::Null, &vars, None)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn retryable(
    inner: &Arc<RuntimeInner>,
    retry: &RetryPolicyDef,
    _err: &WorkflowError,
    expr_ctx: &ExpressionContext,
    exec_ctx: &ExecContext,
) -> Result<bool, WorkflowError> {
    let mut vars = expr_ctx.as_variable_map();
    for (k, v) in &exec_ctx.loop_vars {
        vars.insert(k.clone(), v.clone());
    }
    if let Some(when) = &retry.when {
        if !is_truthy(&eval_expr(inner, when, &Value::Null, &vars, None)?) {
            return Ok(false);
        }
    }
    if let Some(except) = &retry.except_when {
        if is_truthy(&eval_expr(inner, except, &Value::Null, &vars, None)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn compute_delay(inner: &Arc<RuntimeInner>, retry: &RetryPolicyDef, attempt: usize) -> Duration {
    let base = retry.delay.unwrap_or_default();
    let mut delay = match retry.backoff {
        Backoff::Constant => base,
        Backoff::Linear => base.saturating_mul(attempt as u32),
        Backoff::Exponential => {
            let factor = 2u32.saturating_pow((attempt as u32).saturating_sub(1));
            base.saturating_mul(factor)
        }
    };
    if let Some((from, to)) = retry.jitter {
        let f = inner.random.next_f64();
        let jitter_range = to.saturating_sub(from);
        let jitter = from.saturating_add(Duration::from_millis(
            (jitter_range.as_millis() as f64 * f) as u64,
        ));
        delay = delay.saturating_add(jitter);
    }
    delay
}

async fn wait_with_cancel(exec_ctx: &ExecContext, duration: Duration) -> Result<(), WorkflowError> {
    if exec_ctx.cancel.is_cancelled() {
        return Err(WorkflowError::cancelled().with_execution(exec_ctx.execution_id.clone()));
    }
    let sleep = exec_ctx.inner.clock.sleep(duration);
    tokio::pin!(sleep);
    tokio::select! {
        _ = &mut sleep => Ok(()),
        _ = exec_ctx.cancel.notified() => {
            Err(WorkflowError::cancelled().with_execution(exec_ctx.execution_id.clone()))
        }
    }
}

/// The `emit` task.
async fn task_emit(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    def: &EmitDef,
    expr_ctx: &ExpressionContext,
) -> Result<Value, WorkflowError> {
    let mut event = ows_events::CloudEvent::new(
        "",
        format!(
            "/{}/{}/{}",
            workflow.id.namespace, workflow.id.name, workflow.id.version
        ),
        "",
    );

    for (key, value) in &def.event {
        let resolved = deep_interpolate(inner, value, expr_ctx)?;
        match key.as_str() {
            "id" => event.id = resolved.as_str().unwrap_or_default().to_string(),
            "source" => event.source = resolved.as_str().unwrap_or_default().to_string(),
            "type" => event.type_ = resolved.as_str().unwrap_or_default().to_string(),
            "time" => event.time = resolved.as_str().map(|s| s.to_string()),
            "subject" => event.subject = resolved.as_str().map(|s| s.to_string()),
            "datacontenttype" => event.data_content_type = resolved.as_str().map(|s| s.to_string()),
            "dataschema" => event.data_schema = resolved.as_str().map(|s| s.to_string()),
            "data" => event.data = Some(resolved),
            other => {
                event.extensions.insert(other.to_string(), resolved);
            }
        }
    }

    if event.id.is_empty() {
        event.id = inner.uuid.new_v4().to_string();
    }
    if event.type_.is_empty() {
        return Err(crate::error::semantic_error(
            "emit task requires an event `type`",
        ));
    }
    if event.time.is_none() {
        event.time = Some(crate::engine::iso_time(inner.clock.epoch_seconds()));
    }

    inner.publisher.publish(&event.to_message()).await?;

    Ok(serde_json::to_value(&event).unwrap_or(Value::Null))
}

/// The `listen` task.
async fn task_listen(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    def: &ListenDef,
    expr_ctx: &ExpressionContext,
    exec_ctx: &mut ExecContext,
) -> Result<Value, WorkflowError> {
    let read = def.read.as_deref().unwrap_or("data");

    // Determine the filters and how many events the strategy requires.
    let (filters, need) = match &def.to {
        ListenTo::One(filter) => (
            vec![build_filter(inner, filter, expr_ctx)?],
            ListenNeed::One,
        ),
        ListenTo::Any(filters) => {
            let m = build_filters(inner, filters, expr_ctx)?;
            (m, ListenNeed::One)
        }
        ListenTo::All(filters) => {
            let m = build_filters(inner, filters, expr_ctx)?;
            let n = m.len();
            (m, ListenNeed::All(n))
        }
    };

    // The optional `until` stop condition.
    let (until_expression, until_filters) = match &def.until {
        None => (None, Vec::new()),
        Some(ListenUntil::Expression(src)) => (Some(src.clone()), Vec::new()),
        Some(ListenUntil::Strategy(fs)) => (None, build_filters(inner, fs, expr_ctx)?),
    };

    // Correlation `expect` expressions are evaluated against the workflow
    // context, so the variable map is fixed at listen start.
    let vars = expr_ctx.as_variable_map();

    // Subscribe to the consumer and filter/consume in the gather loop below.
    // An accept-all filter keeps a single code path for `one`, `any` and `all`
    // (and the in-memory broker broadcasts matching events regardless).
    let subscription = inner
        .consumer
        .subscribe(Box::new(|_e: &EventMessage| true))
        .await?;

    // Consume the events required by the strategy, running `foreach` for each
    // as it arrives.
    let (consumed, outputs) = gather_listen_events(
        inner,
        workflow,
        def.foreach.as_ref(),
        &filters,
        vars,
        need,
        until_expression.as_deref(),
        &until_filters,
        read,
        subscription,
        exec_ctx,
    )
    .await?;

    if def.foreach.is_some() {
        return Ok(Value::Array(outputs));
    }
    Ok(Value::Array(
        consumed
            .iter()
            .map(|event| read_event(event, read))
            .collect(),
    ))
}

/// How many events a listen strategy consumes before it may proceed.
enum ListenNeed {
    /// Consume exactly one matching event.
    One,
    /// Consume events until every one of the `usize` filters has matched.
    All(usize),
}

/// Consumes events from a subscription according to the strategy.
///
/// Correlation keys are grouped across events: with `all`, once a first value
/// is observed for a key it becomes the expected value for that key (unless the
/// filter declares an explicit `expect`), so all filters must agree on the
/// correlation key values. This is the "cross-event grouping" the spec
/// describes.
///
/// When an `until` stop condition is present, the listen also keeps consuming
/// until that condition holds. An `until` expression is evaluated against the
/// events consumed so far; an `until` strategy stops once its filters match.
#[allow(clippy::too_many_arguments)]
async fn gather_listen_events(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    foreach: Option<&ListenForeachDef>,
    filters: &[CompiledListenFilter],
    mut vars: Map<String, Value>,
    need: ListenNeed,
    until_expression: Option<&str>,
    until_filters: &[CompiledListenFilter],
    read: &str,
    subscription: Arc<dyn ows_core::EventSubscription>,
    exec_ctx: &mut ExecContext,
) -> Result<(Vec<EventMessage>, Vec<Value>), WorkflowError> {
    let mut outputs = Vec::new();
    let has_until = until_expression.is_some() || !until_filters.is_empty();
    let mut consumed: Vec<EventMessage> = Vec::new();
    // Tracks which filter (by index) has already been satisfied for `all`.
    let mut satisfied: Vec<bool> = vec![false; filters.len()];
    // Tracks which `until` filter has matched.
    let mut until_state: Vec<bool> = vec![false; until_filters.len()];
    let mut until_satisfied = false;
    // The first-seen correlation values for keys without an explicit `expect`.
    let mut group: Map<String, Value> = Map::new();

    loop {
        let base_satisfied = match need {
            ListenNeed::One => {
                if has_until {
                    // With an `until` condition an accept-all strategy places no
                    // requirement of its own; the `until` loop governs stopping.
                    filters.is_empty() || !consumed.is_empty()
                } else {
                    !consumed.is_empty()
                }
            }
            ListenNeed::All(n) => n == 0 || satisfied.iter().all(|s| *s),
        };
        let until_done = !has_until || until_satisfied;
        if base_satisfied && until_done {
            break;
        }

        let recv = subscription.recv();
        tokio::pin!(recv);
        let event = tokio::select! {
            ev = recv => ev,
            _ = exec_ctx.cancel.notified() => {
                return Err(WorkflowError::cancelled().with_execution(exec_ctx.execution_id.clone()));
            }
        };

        let Some(event) = event else {
            break; // subscription closed
        };

        let taken = consumed.len();
        let mut accepted = false;
        match need {
            ListenNeed::One => {
                // With no filters every event is accepted; otherwise the event
                // must satisfy at least one filter.
                let matched = filters.is_empty() || {
                    let mut trial = group.clone();
                    filters
                        .iter()
                        .any(|f| filter_matches(exec_ctx, f, &event, &vars, &mut trial))
                };
                if matched {
                    consumed.push(event.clone());
                    accepted = true;
                }
            }
            ListenNeed::All(_) => {
                let mut advanced = false;
                for (i, f) in filters.iter().enumerate() {
                    if !satisfied[i] && filter_matches(exec_ctx, f, &event, &vars, &mut group) {
                        satisfied[i] = true;
                        advanced = true;
                    }
                }
                if advanced {
                    consumed.push(event.clone());
                    accepted = true;
                }
            }
        }

        // `until` as a consumption strategy.
        if !until_filters.is_empty() {
            let mut advanced = false;
            for (i, f) in until_filters.iter().enumerate() {
                if !until_state[i] && filter_matches(exec_ctx, f, &event, &vars, &mut group) {
                    until_state[i] = true;
                    advanced = true;
                }
            }
            if advanced {
                if !accepted {
                    consumed.push(event.clone());
                }
                until_satisfied = until_state.iter().all(|s| *s);
            }
        }

        if let Some(fe) = foreach.filter(|_| consumed.len() > taken) {
            let item = read_event(&event, read);
            let index = outputs.len();
            outputs.push(foreach_item(inner, workflow, fe, item, index, exec_ctx).await?);
            // `until` may look at what was exported for this event.
            vars.insert("context".to_string(), exec_ctx.context_value().await);
            if exec_ctx.ended.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
        }

        // `until` as an expression evaluated against the consumed events.
        if let Some(expr) = until_expression {
            let values = Value::Array(consumed.iter().map(|e| read_event(e, read)).collect());
            if is_truthy(&eval_expr(&exec_ctx.inner, expr, &values, &vars, None)?) {
                until_satisfied = true;
            }
        }
    }

    Ok((consumed, outputs))
}

/// A compiled `listen` filter: `with` attribute constraints plus correlation.
struct CompiledListenFilter {
    /// The `with` attribute matcher.
    matcher: ows_events::EventMatcher,
    /// The correlation keys: `(from, expect)` expressions.
    correlate: Vec<(String, Option<String>)>,
}

/// Returns whether an event satisfies a filter's `with` constraints and
/// correlation keys. On success, any first-seen correlation values are committed
/// to `group`.
fn filter_matches(
    exec_ctx: &ExecContext,
    filter: &CompiledListenFilter,
    event: &EventMessage,
    vars: &Map<String, Value>,
    group: &mut Map<String, Value>,
) -> bool {
    let ce = ows_events::CloudEvent::from_message(event);
    if !filter.matcher.matches(&ce) {
        return false;
    }
    let mut trial = group.clone();
    for (from, expect) in &filter.correlate {
        let input = event.data.clone().unwrap_or(Value::Null);
        let got = match crate::engine::eval_expr(&exec_ctx.inner, from, &input, vars, None) {
            Ok(v) => v,
            Err(_) => return false,
        };
        match expect {
            Some(expect) => {
                let context = vars.get("context").cloned().unwrap_or(Value::Null);
                let want =
                    match crate::engine::eval_expr(&exec_ctx.inner, expect, &context, vars, None) {
                        Ok(v) => v,
                        Err(_) => return false,
                    };
                if !values_equal(&got, &want) {
                    return false;
                }
            }
            None => match trial.get(from) {
                Some(existing) => {
                    if !values_equal(&got, existing) {
                        return false;
                    }
                }
                None => {
                    trial.insert(from.clone(), got);
                }
            },
        }
    }
    *group = trial;
    true
}

/// Runs a listen `foreach` iterator body for each consumed event.
async fn foreach_items(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    fe: &ListenForeachDef,
    items: Vec<Value>,
    exec_ctx: &mut ExecContext,
) -> Result<Value, WorkflowError> {
    let mut outputs = Vec::new();
    for (index, item) in items.into_iter().enumerate() {
        outputs.push(foreach_item(inner, workflow, fe, item, index, exec_ctx).await?);
        if exec_ctx.ended.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
    }
    Ok(Value::Array(outputs))
}

/// Runs a `foreach` iterator body for one event or message.
async fn foreach_item(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    fe: &ListenForeachDef,
    item: Value,
    index: usize,
    exec_ctx: &mut ExecContext,
) -> Result<Value, WorkflowError> {
    if exec_ctx.cancel.is_cancelled() {
        return Err(WorkflowError::cancelled().with_execution(exec_ctx.execution_id.clone()));
    }
    let at_name = fe.at.clone().unwrap_or_else(|| "index".to_string());
    exec_ctx.loop_vars.insert(fe.item.clone(), item.clone());
    exec_ctx.loop_vars.insert(at_name.clone(), json!(index));

    let mut output = exec_scope(inner, workflow, &fe.body, exec_ctx, &item, None).await?;
    if let Some(source) = &fe.output.transform {
        let vars = exec_ctx.variables(&item, &output, None);
        output = crate::engine::eval_transform(inner, source, &output, &vars, None)?;
    }
    if let Some(source) = &fe.export.transform {
        let vars = exec_ctx.variables(&item, &output, None);
        let context = crate::engine::eval_transform(inner, source, &output, &vars, None)?;
        exec_ctx.set_context(context).await;
    }

    exec_ctx.loop_vars.remove(&fe.item);
    exec_ctx.loop_vars.remove(&at_name);
    Ok(output)
}

/// An AsyncAPI subscription with `foreach`: each message is dealt with before
/// the next is taken, so `until` sees what was exported for it.
#[cfg(feature = "http")]
async fn for_each_message(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    fe: &ListenForeachDef,
    args: &HashMap<String, Value>,
    expr_ctx: &ExpressionContext,
    exec_ctx: &mut ExecContext,
) -> Result<Value, WorkflowError> {
    let client = reqwest::Client::new();
    let mut subscription =
        platform::local(crate::calls::asyncapi::open(inner, &client, args, expr_ctx)).await?;
    let mut ctx = expr_ctx.clone();
    let mut outputs = Vec::new();
    loop {
        let message = tokio::select! {
            message = platform::local(subscription.next(inner, &ctx)) => message?,
            _ = exec_ctx.cancel.notified() => {
                return Err(WorkflowError::cancelled().with_execution(exec_ctx.execution_id.clone()));
            }
        };
        let Some(message) = message else {
            break;
        };
        let index = outputs.len();
        outputs.push(foreach_item(inner, workflow, fe, message.clone(), index, exec_ctx).await?);
        ctx.context = exec_ctx.context_value().await;
        subscription.settle(inner, &ctx, &message)?;
        if exec_ctx.ended.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
    }
    Ok(Value::Array(outputs))
}

/// The `raise` task.
fn task_raise(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    task: &CompiledTask,
    def: &RaiseDef,
    expr_ctx: &ExpressionContext,
    exec_ctx: &ExecContext,
) -> Result<WorkflowError, WorkflowError> {
    let _ = expr_ctx;
    let error = match &def.error {
        ErrorRef::Inline(e) => e.clone(),
        ErrorRef::Reference(name) => resolve_error_ref(inner, workflow, name)
            .ok_or_else(|| crate::error::semantic_error(format!("undefined error `{name}`")))?,
    };

    let mut problem = ProblemDetails::new(
        &error.type_,
        &error.title,
        error.status.as_u64().unwrap_or(500) as u16,
    );
    if let Some(detail) = &error.detail {
        problem.detail = Some(detail.clone());
    }
    problem.instance = Some(
        error
            .instance
            .clone()
            .unwrap_or_else(|| task.reference.clone()),
    );

    Err(WorkflowError::new(ErrorKind::Fault, problem).with_execution(exec_ctx.execution_id.clone()))
}

/// The `call` task.
async fn task_call(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    def: &CallDef,
    expr_ctx: &mut ExpressionContext,
    exec_ctx: &mut ExecContext,
) -> Result<Value, WorkflowError> {
    #[cfg_attr(not(feature = "http"), allow(unused_mut))]
    let mut with = def.with.clone().unwrap_or_default();
    // `$authorization` in the call itself needs signing in before it is read.
    #[cfg(feature = "http")]
    if serde_json::to_string(&with).is_ok_and(|text| text.contains("$authorization")) {
        inline_authentications(workflow, &mut with)?;
        let signed =
            platform::local(crate::auth::sign_in_early(inner, &mut with, expr_ctx)).await?;
        if let Some(descriptor) = signed {
            expr_ctx.authorization = Some(descriptor);
        }
    }
    let direct = inner.functions.read().unwrap().get(&def.call).cloned();
    let mut args = match &direct {
        Some(invoker) if invoker.evaluates_own_arguments() => with,
        _ => interpolate_map(inner, &Some(with), expr_ctx)?,
    };
    if let Some(invoker) = direct {
        inline_authentications(workflow, &mut args)?;
        // `subscription.foreach` runs tasks, which only the engine can do.
        let foreach = match def.call.as_str() {
            "asyncapi" => take_foreach(&mut args)?,
            _ => None,
        };
        #[cfg(feature = "http")]
        if let Some(foreach) = &foreach {
            if invoker.streams_subscriptions() && crate::calls::asyncapi::is_spec_shape(&args) {
                return for_each_message(inner, workflow, foreach, &args, expr_ctx, exec_ctx).await;
            }
        }
        let req = FunctionRequest {
            name: def.call.clone(),
            args,
            context: expr_ctx,
        };
        let output = invoker.invoke(req).await?;
        return match (foreach, output) {
            (Some(foreach), Value::Array(messages)) => {
                foreach_items(inner, workflow, &foreach, messages, exec_ctx).await
            }
            (_, output) => Ok(output),
        };
    }

    if let Some(task) = declared_function(workflow, &def.call) {
        // A function that calls a protocol takes the caller's `with` over its own.
        if let dsl_models::TaskDefinition::Call(func) = &task {
            let invoker = inner.functions.read().unwrap().get(&func.call).cloned();
            if let Some(invoker) = invoker {
                let mut merged = func.with.clone().unwrap_or_default();
                for (k, v) in &args {
                    merged.insert(k.clone(), v.clone());
                }
                inline_authentications(workflow, &mut merged)?;
                let req = FunctionRequest {
                    name: func.call.clone(),
                    args: merged,
                    context: expr_ctx,
                };
                return invoker.invoke(req).await;
            }
            if declared_function(workflow, &func.call).is_none() && !is_resource(&func.call) {
                return Err(crate::error::semantic_error(format!(
                    "reusable function `{}` references unknown function `{}`",
                    def.call, func.call
                )));
            }
        }
        return Box::pin(run_function(
            inner, workflow, &def.call, &task, args, exec_ctx, false,
        ))
        .await;
    }

    if let Some((endpoint, configured)) = function_endpoint(inner, workflow, &def.call)? {
        let mut resource = HashMap::from([("endpoint".to_string(), endpoint)]);
        inline_authentications(workflow, &mut resource)?;
        let resource = serde_json::json!(resource);
        let text = match resource["endpoint"]
            .as_str()
            .and_then(|uri| uri.strip_prefix("file://"))
        {
            // The runtime's own catalog is the embedder's choice, so reading
            // it needs no leave that reading a workflow's choice would.
            Some(path) if configured => std::fs::read_to_string(path).map_err(|error| {
                crate::error::communication_error(500, format!("cannot read `{path}`: {error}"))
            })?,
            _ => platform::local(read_resource(inner, &resource, expr_ctx)).await?,
        };
        let task: dsl_models::TaskDefinition = serde_yaml::from_str(&text).map_err(|error| {
            crate::error::semantic_error(format!("`{}` is not a function: {error}", def.call))
        })?;
        return Box::pin(run_function(
            inner, workflow, &def.call, &task, args, exec_ctx, true,
        ))
        .await;
    }

    Err(crate::error::semantic_error(format!(
        "unknown function `{}`",
        def.call
    )))
}

/// Removes `subscription.foreach` from a call's arguments.
fn take_foreach(
    args: &mut HashMap<String, Value>,
) -> Result<Option<ListenForeachDef>, WorkflowError> {
    let Some(foreach) = args
        .get_mut("subscription")
        .and_then(Value::as_object_mut)
        .and_then(|subscription| subscription.remove("foreach"))
    else {
        return Ok(None);
    };
    let foreach: dsl_models::SubscriptionIteratorDefinition = serde_json::from_value(foreach)
        .map_err(|error| {
            crate::error::semantic_error(format!("invalid `subscription.foreach`: {error}"))
        })?;
    crate::compile::compile_foreach(&foreach, "/subscription/foreach", None).map(Some)
}

/// The function `use.functions` declares under `name`.
fn declared_function(
    workflow: &CompiledWorkflow,
    name: &str,
) -> Option<dsl_models::TaskDefinition> {
    workflow
        .components
        .as_ref()?
        .functions
        .as_ref()?
        .get(name)
        .cloned()
}

/// Whether a function name is the address of its definition.
fn is_resource(call: &str) -> bool {
    ["http://", "https://", "file://"]
        .iter()
        .any(|scheme| call.starts_with(scheme))
        || call.contains('@')
}

/// Where the definition of a function is: at its URL, or in a catalog for
/// `name:version@catalog`. The flag says the address is in the runtime's own
/// default catalog rather than one the workflow named.
fn function_endpoint(
    inner: &RuntimeInner,
    workflow: &CompiledWorkflow,
    call: &str,
) -> Result<Option<(Value, bool)>, WorkflowError> {
    if !is_resource(call) {
        return Ok(None);
    }
    if call.contains("://") {
        return Ok(Some((Value::String(raw_url(call)), false)));
    }
    let parts = call
        .rsplit_once('@')
        .and_then(|(function, catalog)| Some((function.split_once(':')?, catalog)));
    let Some(((name, version), catalog)) = parts else {
        return Ok(None);
    };
    let plain = |part: &str| !part.is_empty() && !part.contains(['/', '\\']) && part != "..";
    if !plain(name) || !plain(version) {
        return Err(crate::error::semantic_error(format!(
            "`{call}` is not `name:version@catalog`"
        )));
    }
    let declared = workflow
        .components
        .as_ref()
        .and_then(|components| components.catalogs.as_ref())
        .and_then(|catalogs| catalogs.get(catalog));
    // A workflow's own `default` catalog takes the place of the runtime's.
    let (mut endpoint, configured) = match (declared, &inner.default_catalog) {
        (Some(entry), _) => (
            serde_json::to_value(&entry.endpoint).unwrap_or_default(),
            false,
        ),
        (None, Some(root)) if catalog == "default" => (Value::String(root.clone()), true),
        _ => {
            return Err(crate::error::semantic_error(format!(
                "catalog `{catalog}` is not declared"
            )))
        }
    };
    let root = endpoint
        .as_str()
        .or_else(|| endpoint["uri"].as_str())
        .unwrap_or_default();
    let uri = format!(
        "{}/functions/{name}/{version}/function.yaml",
        raw_url(root.trim_end_matches('/'))
    );
    match endpoint.as_object_mut() {
        Some(object) => {
            object.insert("uri".to_string(), Value::String(uri));
        }
        None => endpoint = Value::String(uri),
    }
    Ok(Some((endpoint, configured)))
}

/// The machine readable form of a GitHub or GitLab address.
fn raw_url(url: &str) -> String {
    let parts = |prefix: &str| {
        let mut parts = url.strip_prefix(prefix)?.splitn(4, '/');
        let (owner, repository) = (parts.next()?, parts.next()?);
        Some((owner, repository, parts.next(), parts.next()))
    };
    if let Some((owner, repository, view, rest)) = parts("https://github.com/") {
        let base = format!("https://raw.githubusercontent.com/{owner}/{repository}");
        return match (view, rest) {
            (None | Some(""), _) => format!("{base}/HEAD"),
            (Some("tree" | "blob"), Some(rest)) => format!("{base}/{rest}"),
            _ => url.to_string(),
        };
    }
    if url.starts_with("https://gitlab.com/") {
        if url.contains("/-/") {
            return url
                .replace("/-/tree/", "/-/raw/")
                .replace("/-/blob/", "/-/raw/");
        }
        if url.matches('/').count() == 4 {
            return format!("{url}/-/raw/HEAD");
        }
    }
    url.to_string()
}

/// How many functions may call one another.
const FUNCTION_DEPTH: usize = 8;

/// Runs a function's definition as a task whose input is the call's `with`.
///
/// A function read from somewhere else is not trusted with the workflow's
/// secrets, context or reusable components.
async fn run_function(
    inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    name: &str,
    task: &dsl_models::TaskDefinition,
    args: HashMap<String, Value>,
    exec_ctx: &mut ExecContext,
    external: bool,
) -> Result<Value, WorkflowError> {
    if exec_ctx.function_depth >= FUNCTION_DEPTH {
        return Err(crate::error::policy_error(format!(
            "functions call each other more than {FUNCTION_DEPTH} deep at `{name}`"
        )));
    }
    let workflow = if external {
        let mut isolated = (**workflow).clone();
        isolated.components = None;
        Arc::new(isolated)
    } else {
        workflow.clone()
    };
    let compiled = crate::compile::compile_task(
        name,
        &format!("/use/functions/{name}"),
        task,
        workflow.components.as_ref(),
    )?;
    let mut ctx = ExecContext {
        inner: inner.clone(),
        execution_id: exec_ctx.execution_id.clone(),
        context: if external {
            Arc::new(tokio::sync::Mutex::new(Value::Object(Map::new())))
        } else {
            exec_ctx.context.clone()
        },
        secrets: if external {
            HashMap::new()
        } else {
            exec_ctx.secrets.clone()
        },
        workflow_descriptor: if external {
            Value::Object(Map::new())
        } else {
            exec_ctx.workflow_descriptor.clone()
        },
        runtime_descriptor: exec_ctx.runtime_descriptor.clone(),
        // `then: end` in a function ends the function, not the workflow.
        ended: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        timeout: exec_ctx.timeout,
        cancel: exec_ctx.cancel.clone(),
        loop_vars: Map::new(),
        apply_extensions: exec_ctx.apply_extensions,
        scope_exited: false,
        function_depth: exec_ctx.function_depth + 1,
    };
    let input = Value::Object(args.into_iter().collect());
    exec_scope(
        inner,
        &workflow,
        std::slice::from_ref(&compiled),
        &mut ctx,
        &input,
        None,
    )
    .await
}

/// Writes out the `use.authentications` policies that a call refers to by name.
fn inline_authentications(
    workflow: &CompiledWorkflow,
    args: &mut HashMap<String, Value>,
) -> Result<(), WorkflowError> {
    #[cfg(feature = "http")]
    {
        let declared = workflow
            .components
            .as_ref()
            .and_then(|components| components.authentications.as_ref());
        let declared = serde_json::to_value(declared).unwrap_or_default();
        let declared = declared.as_object().cloned().unwrap_or_default();
        crate::auth::inline_references(args, &declared)?;
    }
    #[cfg(not(feature = "http"))]
    let _ = (workflow, args);
    Ok(())
}

/// Gives a JavaScript script the `readLine()` that the specification's examples
/// read standard input with, and Node does not have.
fn with_read_line(language: &str, code: String) -> String {
    if !matches!(language, "js" | "javascript" | "node") || !code.contains("readLine(") {
        return code;
    }
    // A property rather than a declaration, so the script may declare its own.
    format!(
        "globalThis.readLine = (() => {{ let lines; return () => {{ \
         lines ??= require('fs').readFileSync(0, 'utf8').split('\\n'); \
         return lines.shift(); }}; }})();\n{code}"
    )
}

/// A `run` process with its expressions evaluated.
enum Job {
    Shell {
        command: String,
        arguments: Vec<String>,
        environment: HashMap<String, String>,
        stdin: Option<String>,
        directory: Option<String>,
    },
    Script {
        language: String,
        code: String,
        arguments: Vec<String>,
        environment: HashMap<String, String>,
        stdin: Option<String>,
        input: Value,
    },
    Container(ows_core::ContainerSpec),
    Workflow(Arc<CompiledWorkflow>, Value),
}

/// The `run` task.
async fn task_run(
    inner: &Arc<RuntimeInner>,
    def: &RunDef,
    task_input: &Value,
    expr_ctx: &ExpressionContext,
    exec_ctx: &mut ExecContext,
) -> Result<Value, WorkflowError> {
    let job = match &def.process {
        RunProcess::Shell(shell) => Job::Shell {
            command: interpolate_string(inner, &shell.command, expr_ctx)?,
            arguments: interpolate_strings(inner, &shell.arguments, expr_ctx)?,
            environment: interpolate_env(inner, &shell.environment, expr_ctx)?,
            stdin: stdin_text(inner, shell.stdin.as_ref(), expr_ctx)?,
            directory: interpolate_opt_string(inner, shell.directory.as_ref(), expr_ctx)?,
        },
        RunProcess::Script(script) => {
            let code = match &script.source {
                Some(source) if script.code.is_empty() => {
                    platform::local(read_resource(inner, source, expr_ctx)).await?
                }
                _ => interpolate_string(inner, &script.code, expr_ctx)?,
            };
            let code = with_read_line(&script.language, code);
            let code = if script.variables.is_empty() {
                code
            } else {
                let variables = script
                    .variables
                    .iter()
                    .map(|(name, value)| {
                        Ok((name.clone(), deep_interpolate(inner, value, expr_ctx)?))
                    })
                    .collect::<Result<_, WorkflowError>>()?;
                crate::process::with_variables(&script.language, &code, &variables)?
            };
            Job::Script {
                language: script.language.clone(),
                code,
                arguments: interpolate_strings(inner, &script.arguments, expr_ctx)?,
                environment: interpolate_env(inner, &script.environment, expr_ctx)?,
                stdin: stdin_text(inner, script.stdin.as_ref(), expr_ctx)?,
                input: task_input.clone(),
            }
        }
        RunProcess::Container(container) => {
            let volumes = container
                .volumes
                .iter()
                .map(|(host, target)| {
                    Ok((
                        interpolate_string(inner, host, expr_ctx)?,
                        interpolate_string(inner, target, expr_ctx)?,
                    ))
                })
                .collect::<Result<_, WorkflowError>>()?;
            Job::Container(ows_core::ContainerSpec {
                image: container.image.clone(),
                name: interpolate_opt_string(inner, container.name.as_ref(), expr_ctx)?,
                command: interpolate_opt_string(inner, container.command.as_ref(), expr_ctx)?,
                ports: container.ports.clone(),
                volumes,
                environment: interpolate_env(inner, &container.environment, expr_ctx)?,
                arguments: interpolate_strings(inner, &container.arguments, expr_ctx)?,
                stdin: stdin_text(inner, container.stdin.as_ref(), expr_ctx)?,
                lifetime: match (&container.lifetime, &container.after_expression) {
                    (Some((cleanup, _)), Some(expression)) => Some((
                        cleanup.clone(),
                        Some(evaluate_duration(inner, expression, expr_ctx)?),
                    )),
                    (lifetime, _) => lifetime.clone(),
                },
                pull_policy: container.pull_policy.clone(),
            })
        }
        RunProcess::Workflow(wf) => {
            let input = interpolate_value(inner, wf.input.as_ref(), expr_ctx)?;
            let key = format!("{}/{}/{}", wf.namespace, wf.name, wf.version);
            let sub = inner.workflow(&key).ok_or_else(|| {
                crate::error::runtime_error(format!("sub-workflow `{key}` is not registered"))
            })?;
            Job::Workflow(sub, input.unwrap_or(Value::Null))
        }
    };

    let running = start_job(inner.clone(), job, def.return_, exec_ctx.cancel.clone());
    if def.await_ {
        return running.await;
    }
    // Not awaited: the process carries on, and the task passes its input along.
    platform::spawn(async move {
        if let Err(error) = running.await {
            tracing::warn!(%error, "a process that was not awaited failed");
        }
    });
    Ok(task_input.clone())
}

fn start_job(
    inner: Arc<RuntimeInner>,
    job: Job,
    return_: RunReturn,
    cancel: Arc<crate::runtime::Cancellation>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, WorkflowError>> + Send>> {
    Box::pin(async move {
        let result = match job {
            Job::Shell {
                command,
                arguments,
                environment,
                stdin,
                directory,
            } => {
                inner
                    .process
                    .run_shell_in(
                        directory.as_deref(),
                        &command,
                        &arguments,
                        &environment,
                        stdin,
                    )
                    .await?
            }
            Job::Script {
                language,
                code,
                arguments,
                environment,
                stdin,
                input,
            } => {
                let value = inner
                    .process
                    .evaluate_script(&language, &code, &arguments, &environment, &input)
                    .await?;
                if let Some(value) = value {
                    return Ok(value);
                }
                inner
                    .process
                    .run_script(&language, &code, &arguments, &environment, stdin)
                    .await?
            }
            Job::Container(spec) => inner.process.run_container_spec(&spec).await?,
            Job::Workflow(sub, input) => {
                return crate::engine::execute(inner.clone(), sub, input, cancel).await;
            }
        };
        Ok(process_output(&result, return_))
    })
}

/// What a process reads from standard input. An expression may yield any value;
/// anything but text is written as JSON.
fn stdin_text(
    inner: &Arc<RuntimeInner>,
    source: Option<&String>,
    expr_ctx: &ExpressionContext,
) -> Result<Option<String>, WorkflowError> {
    let Some(source) = source else {
        return Ok(None);
    };
    Ok(Some(
        match eval_interpolation(inner, &Value::String(source.clone()), expr_ctx)? {
            Value::String(text) => text,
            other => other.to_string(),
        },
    ))
}

/// The text of an external resource, such as a script's `source`.
async fn read_resource(
    inner: &Arc<RuntimeInner>,
    resource: &Value,
    expr_ctx: &ExpressionContext,
) -> Result<String, WorkflowError> {
    let endpoint = &resource["endpoint"];
    let uri = endpoint
        .as_str()
        .or_else(|| endpoint["uri"].as_str())
        .ok_or_else(|| crate::error::semantic_error("a resource requires an `endpoint`"))?;
    let uri = interpolate_string(inner, uri, expr_ctx)?;
    if let Some(path) = uri.strip_prefix("file://") {
        if !inner.policy.allow_file_access {
            return Err(crate::error::policy_error(format!(
                "reading `{uri}` is not allowed; set RuntimePolicy::allow_file_access"
            )));
        }
        return std::fs::read_to_string(path).map_err(|error| {
            crate::error::communication_error(500, format!("cannot read `{uri}`: {error}"))
        });
    }
    #[cfg(feature = "http")]
    {
        crate::service::enforce_network_policy(inner, &uri)?;
        let client = reqwest::Client::new();
        let response = crate::auth::send(
            inner,
            &client,
            client.get(&uri),
            endpoint.get("authentication"),
            expr_ctx,
            "fetching a resource",
        )
        .await?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(crate::error::communication_error(
                status,
                format!("fetching `{uri}` returned status {status}"),
            ));
        }
        response.text().await.map_err(|error| {
            crate::error::communication_error(status, format!("cannot read `{uri}`: {error}"))
        })
    }
    #[cfg(not(feature = "http"))]
    Err(crate::error::semantic_error(format!(
        "reading `{uri}` needs the `http` feature"
    )))
}

fn process_output(result: &ows_core::ProcessResult, return_: RunReturn) -> Value {
    match return_ {
        RunReturn::Stdout => result
            .stdout
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
        RunReturn::Stderr => result
            .stderr
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
        RunReturn::Code => result.code.map(|c| json!(c)).unwrap_or(Value::Null),
        RunReturn::All => serde_json::to_value(result).unwrap_or(Value::Null),
        RunReturn::None => Value::Null,
    }
}

/// The `wait` task.
async fn task_wait(
    inner: &Arc<RuntimeInner>,
    def: &WaitDef,
    task_input: &Value,
    expr_ctx: &ExpressionContext,
    exec_ctx: &ExecContext,
) -> Result<Value, WorkflowError> {
    let duration = match &def.expression {
        Some(expression) => evaluate_duration(inner, expression, expr_ctx)?,
        None => def.duration,
    };
    if exec_ctx.cancel.is_cancelled() {
        return Err(WorkflowError::cancelled().with_execution(exec_ctx.execution_id.clone()));
    }
    let sleep = exec_ctx.inner.clock.sleep(duration);
    tokio::pin!(sleep);
    tokio::select! {
        // Waiting changes nothing: the input passes through.
        _ = &mut sleep => Ok(task_input.clone()),
        _ = exec_ctx.cancel.notified() => {
            Err(WorkflowError::cancelled().with_execution(exec_ctx.execution_id.clone()))
        }
    }
}

// ---- helpers ----

/// Evaluates a runtime expression that yields a duration.
pub(crate) fn evaluate_duration(
    inner: &Arc<RuntimeInner>,
    expression: &str,
    expr_ctx: &ExpressionContext,
) -> Result<Duration, WorkflowError> {
    let value = eval_interpolation(inner, &Value::String(expression.to_string()), expr_ctx)?;
    serde_json::from_value(value.clone())
        .ok()
        .and_then(|duration| crate::ir::resolve_duration(&duration).ok().flatten())
        .ok_or_else(|| {
            crate::error::expression_error(format!("`{expression}` yields no duration: {value}"))
        })
}

fn resolve_error_ref(
    _inner: &Arc<RuntimeInner>,
    workflow: &Arc<CompiledWorkflow>,
    name: &str,
) -> Option<crate::dsl_models::ErrorDefinition> {
    workflow
        .components
        .as_ref()
        .and_then(|c| c.errors.as_ref())
        .and_then(|m| m.get(name))
        .cloned()
}

fn interpolate_map(
    inner: &Arc<RuntimeInner>,
    map: &Option<HashMap<String, Value>>,
    expr_ctx: &ExpressionContext,
) -> Result<HashMap<String, Value>, WorkflowError> {
    let mut out = HashMap::new();
    if let Some(map) = map {
        for (k, v) in map {
            let resolved = eval_interpolation(inner, v, expr_ctx)?;
            out.insert(k.clone(), resolved);
        }
    }
    Ok(out)
}

fn interpolate_value(
    inner: &Arc<RuntimeInner>,
    value: Option<&Value>,
    expr_ctx: &ExpressionContext,
) -> Result<Option<Value>, WorkflowError> {
    match value {
        None => Ok(None),
        Some(v) => Ok(Some(eval_interpolation(inner, v, expr_ctx)?)),
    }
}

/// Recursively interpolates expressions within a JSON value.
fn deep_interpolate(
    inner: &Arc<RuntimeInner>,
    value: &Value,
    expr_ctx: &ExpressionContext,
) -> Result<Value, WorkflowError> {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                out.insert(k.clone(), deep_interpolate(inner, v, expr_ctx)?);
            }
            Ok(Value::Object(out))
        }
        Value::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                out.push(deep_interpolate(inner, item, expr_ctx)?);
            }
            Ok(Value::Array(out))
        }
        Value::String(_) => eval_interpolation(inner, value, expr_ctx),
        other => Ok(other.clone()),
    }
}

fn interpolate_string(
    inner: &Arc<RuntimeInner>,
    s: &str,
    expr_ctx: &ExpressionContext,
) -> Result<String, WorkflowError> {
    let v = eval_interpolation(inner, &Value::String(s.to_string()), expr_ctx)?;
    Ok(v.as_str()
        .map(|s| s.to_string())
        .unwrap_or_else(|| v.to_string()))
}

fn interpolate_opt_string(
    inner: &Arc<RuntimeInner>,
    s: Option<&String>,
    expr_ctx: &ExpressionContext,
) -> Result<Option<String>, WorkflowError> {
    match s {
        Some(s) => Ok(Some(interpolate_string(inner, s, expr_ctx)?)),
        None => Ok(None),
    }
}

fn interpolate_strings(
    inner: &Arc<RuntimeInner>,
    list: &[String],
    expr_ctx: &ExpressionContext,
) -> Result<Vec<String>, WorkflowError> {
    let mut out = Vec::new();
    for s in list {
        out.push(interpolate_string(inner, s, expr_ctx)?);
    }
    Ok(out)
}

fn interpolate_env(
    inner: &Arc<RuntimeInner>,
    env: &HashMap<String, String>,
    expr_ctx: &ExpressionContext,
) -> Result<HashMap<String, String>, WorkflowError> {
    let mut out = HashMap::new();
    for (k, v) in env {
        out.insert(k.clone(), interpolate_string(inner, v, expr_ctx)?);
    }
    Ok(out)
}

fn values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64().unwrap() == y.as_f64().unwrap(),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).map(|bv| values_equal(v, bv)).unwrap_or(false))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(xv, yv)| values_equal(xv, yv))
        }
        _ => a == b,
    }
}

/// Builds an event matcher from a filter's `with` constraints.
fn build_matcher(
    inner: &Arc<RuntimeInner>,
    filter: &EventFilterDef,
    expr_ctx: &ExpressionContext,
) -> Result<ows_events::EventMatcher, WorkflowError> {
    use ows_events::{EventMatcher, FieldConstraint};
    let mut matcher = EventMatcher::new();
    let vars = expr_ctx.as_variable_map();
    for (key, expected) in &filter.with {
        let expression = expected
            .as_str()
            .filter(|text| text.trim_start().starts_with("${"));
        match (key.as_str(), expression) {
            (_, Some(source)) => matcher.attributes.push((
                key.clone(),
                expression_constraint(inner, key, source, &vars),
            )),
            ("type", None) => matcher.type_ = expected.as_str().map(str::to_string),
            ("source", None) => matcher.source = expected.as_str().map(str::to_string),
            ("subject", None) => matcher.subject = expected.as_str().map(str::to_string),
            (_, None) => matcher
                .attributes
                .push((key.clone(), FieldConstraint::Equals(expected.clone()))),
        }
    }
    Ok(matcher)
}

/// A filter attribute written as an expression, which is asked about that
/// attribute of each event: `true` or `false` decides, and any other result is
/// the value the attribute has to have. One that fails does not match, since the
/// event may simply not be shaped for it.
fn expression_constraint(
    inner: &Arc<RuntimeInner>,
    key: &str,
    source: &str,
    vars: &Map<String, Value>,
) -> ows_events::FieldConstraint {
    let (inner, key, source, vars) = (
        inner.clone(),
        key.to_string(),
        source.to_string(),
        vars.clone(),
    );
    ows_events::FieldConstraint::Expression(Box::new(move |event| {
        let envelope = serde_json::to_value(event).unwrap_or(Value::Null);
        let attribute = envelope.get(&key).cloned().unwrap_or(Value::Null);
        match inner
            .engine()
            .evaluate_interpolation(&source, &attribute, &vars)
        {
            Ok(Value::Bool(matched)) => matched,
            Ok(wanted) => ows_events::values_equal(&attribute, &wanted),
            Err(_) => false,
        }
    }))
}

/// Builds a compiled listen filter from an event filter definition.
fn build_filter(
    inner: &Arc<RuntimeInner>,
    filter: &EventFilterDef,
    expr_ctx: &ExpressionContext,
) -> Result<CompiledListenFilter, WorkflowError> {
    let matcher = build_matcher(inner, filter, expr_ctx)?;
    let correlate = filter
        .correlate
        .iter()
        .map(|c| (c.from.clone(), c.expect.clone()))
        .collect();
    Ok(CompiledListenFilter { matcher, correlate })
}

/// Builds compiled listen filters from a list of event filter definitions.
fn build_filters(
    inner: &Arc<RuntimeInner>,
    filters: &[EventFilterDef],
    expr_ctx: &ExpressionContext,
) -> Result<Vec<CompiledListenFilter>, WorkflowError> {
    filters
        .iter()
        .map(|f| build_filter(inner, f, expr_ctx))
        .collect()
}

fn read_event(event: &EventMessage, read: &str) -> Value {
    match read {
        "envelope" => {
            serde_json::to_value(ows_events::CloudEvent::from_message(event)).unwrap_or(Value::Null)
        }
        _ => event.data.clone().unwrap_or(Value::Null),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ows_core::ExpressionContext;
    use serde_json::json;

    fn inner() -> Arc<RuntimeInner> {
        crate::Runtime::builder().build().unwrap().inner
    }

    fn retry_policy(
        when: Option<&str>,
        except: Option<&str>,
        delay: Option<Duration>,
        backoff: Backoff,
    ) -> RetryPolicyDef {
        RetryPolicyDef {
            when: when.map(String::from),
            except_when: except.map(String::from),
            delay,
            backoff,
            jitter: None,
            attempt_count: None,
            attempt_duration: None,
            retry_duration: None,
            expressions: Default::default(),
        }
    }

    #[test]
    fn process_output_selection() {
        let r = ows_core::ProcessResult {
            code: Some(3),
            stdout: Some("out".into()),
            stderr: Some("err".into()),
        };
        assert_eq!(process_output(&r, RunReturn::Stdout), json!("out"));
        assert_eq!(process_output(&r, RunReturn::Stderr), json!("err"));
        assert_eq!(process_output(&r, RunReturn::Code), json!(3));
        assert_eq!(process_output(&r, RunReturn::None), Value::Null);
        let all = process_output(&r, RunReturn::All);
        assert_eq!(all["code"], json!(3));
    }

    #[test]
    fn repository_pages_become_raw_files() {
        for (page, raw) in [
            (
                "https://github.com/o/r/blob/main/functions/f/1.0.0/function.yaml",
                "https://raw.githubusercontent.com/o/r/main/functions/f/1.0.0/function.yaml",
            ),
            (
                "https://github.com/o/r/tree/main",
                "https://raw.githubusercontent.com/o/r/main",
            ),
            (
                "https://github.com/o/r",
                "https://raw.githubusercontent.com/o/r/HEAD",
            ),
            (
                "https://gitlab.com/o/r",
                "https://gitlab.com/o/r/-/raw/HEAD",
            ),
            (
                "https://gitlab.com/o/r/-/tree/main",
                "https://gitlab.com/o/r/-/raw/main",
            ),
            ("https://example.com/catalog", "https://example.com/catalog"),
        ] {
            assert_eq!(raw_url(page), raw, "{page}");
        }
    }

    #[test]
    fn read_event_modes() {
        let mut msg = ows_core::EventMessage::new("1", "src", "t");
        msg.data = Some(json!({"a":1}));
        assert_eq!(read_event(&msg, "data"), json!({"a":1}));
        assert_eq!(read_event(&msg, "raw"), json!({"a":1}));
        let env = read_event(&msg, "envelope");
        assert_eq!(env["type"], "t");
    }

    #[test]
    fn values_equal_semantics() {
        assert!(values_equal(&json!(1), &json!(1.0)));
        assert!(!values_equal(&json!([1]), &json!([2])));
        assert!(!values_equal(&json!({"a":1}), &json!({"b":1})));
    }

    #[test]
    fn compute_delay_backoff() {
        let inner = inner();
        let base = retry_policy(None, None, Some(Duration::from_secs(1)), Backoff::Constant);
        assert_eq!(compute_delay(&inner, &base, 1), Duration::from_secs(1));
        let lin = retry_policy(None, None, Some(Duration::from_secs(1)), Backoff::Linear);
        assert_eq!(compute_delay(&inner, &lin, 3), Duration::from_secs(3));
        let exp = retry_policy(
            None,
            None,
            Some(Duration::from_secs(1)),
            Backoff::Exponential,
        );
        assert_eq!(compute_delay(&inner, &exp, 3), Duration::from_secs(4));
    }

    #[test]
    fn deep_interpolate_nested() {
        let inner = inner();
        let ctx = ExpressionContext {
            input: json!({"name":"Bob"}),
            ..Default::default()
        };
        let v = json!({"greeting": "${ .name }", "list": ["${ .name }", 3]});
        let out = deep_interpolate(&inner, &v, &ctx).unwrap();
        assert_eq!(out, json!({"greeting":"Bob","list":["Bob",3]}));
    }

    #[test]
    fn build_matcher_type_and_data() {
        let filter = EventFilterDef {
            with: [
                ("type".to_string(), json!("t")),
                ("data".to_string(), json!({"a":1})),
            ]
            .into_iter()
            .collect(),
            correlate: vec![],
        };
        let m = build_matcher_filter(&filter);
        assert_eq!(m.type_.as_deref(), Some("t"));
        assert!(!m.attributes.is_empty());
    }

    fn build_matcher_filter(f: &EventFilterDef) -> ows_events::EventMatcher {
        // build_matcher needs inner + ctx; use a runtime.
        let rt = crate::Runtime::builder().build().unwrap();
        let ctx = ExpressionContext::default();
        build_matcher(&rt.inner, f, &ctx).unwrap()
    }

    #[test]
    fn retryable_when_and_except() {
        let inner = inner();
        let err = WorkflowError::new(
            ows_core::ErrorKind::Runtime,
            ows_core::ProblemDetails::standard(ows_core::StandardErrorType::Runtime),
        );
        let ctx = ExpressionContext::default();
        let ec = crate::engine::ExecContext {
            inner: inner.clone(),
            execution_id: "e".into(),
            context: Arc::new(tokio::sync::Mutex::new(Value::Null)),
            secrets: Default::default(),
            workflow_descriptor: Value::Null,
            runtime_descriptor: Value::Null,
            ended: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            timeout: None,
            cancel: Arc::new(crate::runtime::Cancellation::new()),
            loop_vars: Default::default(),
            apply_extensions: true,
            scope_exited: false,
            function_depth: 0,
        };
        let retry = retry_policy(Some("true"), None, None, Backoff::Constant);
        assert!(retryable(&inner, &retry, &err, &ctx, &ec).unwrap());
        let retry = retry_policy(None, Some("true"), None, Backoff::Constant);
        assert!(!retryable(&inner, &retry, &err, &ctx, &ec).unwrap());
    }

    #[test]
    fn catch_matches_filters() {
        let inner = inner();
        let err = WorkflowError::new(
            ows_core::ErrorKind::Runtime,
            ows_core::ProblemDetails::standard(ows_core::StandardErrorType::Communication)
                .with_detail("d"),
        );
        let ctx = ExpressionContext::default();
        let ec = crate::engine::ExecContext {
            inner: inner.clone(),
            execution_id: "e".into(),
            context: Arc::new(tokio::sync::Mutex::new(Value::Null)),
            secrets: Default::default(),
            workflow_descriptor: Value::Null,
            runtime_descriptor: Value::Null,
            ended: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            timeout: None,
            cancel: Arc::new(crate::runtime::Cancellation::new()),
            loop_vars: Default::default(),
            apply_extensions: true,
            scope_exited: false,
            function_depth: 0,
        };
        let catch = CatchDef {
            filter: Some([("status".to_string(), json!(500))].into_iter().collect()),
            as_: None,
            when: None,
            except_when: None,
            retry: None,
            do_: None,
            then: None,
        };
        assert!(catch_matches(&inner, &catch, &err, &ctx, &ec).unwrap());
        let catch2 = CatchDef {
            filter: Some([("status".to_string(), json!(404))].into_iter().collect()),
            as_: None,
            when: None,
            except_when: None,
            retry: None,
            do_: None,
            then: None,
        };
        assert!(!catch_matches(&inner, &catch2, &err, &ctx, &ec).unwrap());
    }

    #[test]
    fn set_error_var_and_interpolate() {
        let mut ec = crate::engine::ExecContext {
            inner: inner(),
            execution_id: "e".into(),
            context: Arc::new(tokio::sync::Mutex::new(Value::Null)),
            secrets: Default::default(),
            workflow_descriptor: Value::Null,
            runtime_descriptor: Value::Null,
            ended: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            timeout: None,
            cancel: Arc::new(crate::runtime::Cancellation::new()),
            loop_vars: Default::default(),
            apply_extensions: true,
            scope_exited: false,
            function_depth: 0,
        };
        let catch = CatchDef {
            filter: None,
            as_: Some("err".into()),
            when: None,
            except_when: None,
            retry: None,
            do_: None,
            then: None,
        };
        let err = WorkflowError::new(
            ows_core::ErrorKind::Fault,
            ows_core::ProblemDetails::standard(ows_core::StandardErrorType::Runtime),
        );
        set_error_var(&mut ec, &catch, &err);
        assert!(ec.loop_vars.contains_key("err"));
    }

    #[test]
    fn interpolate_helpers() {
        let inner = inner();
        let ctx = ExpressionContext {
            input: json!({"x":"val"}),
            ..Default::default()
        };
        assert_eq!(interpolate_string(&inner, "${ .x }", &ctx).unwrap(), "val");
        let list = interpolate_strings(&inner, &["a".into(), "${ .x }".into()], &ctx).unwrap();
        assert_eq!(list, vec!["a", "val"]);
        let env = interpolate_env(
            &inner,
            &[("K".to_string(), "${ .x }".to_string())]
                .into_iter()
                .collect(),
            &ctx,
        )
        .unwrap();
        assert_eq!(env["K"], "val");
    }

    #[test]
    fn compute_delay_with_jitter() {
        let inner = inner();
        let p = RetryPolicyDef {
            delay: Some(Duration::from_secs(1)),
            backoff: Backoff::Constant,
            jitter: Some((Duration::ZERO, Duration::from_millis(10))),
            ..retry_policy(None, None, None, Backoff::Constant)
        };
        let d = compute_delay(&inner, &p, 1);
        assert!(
            d >= Duration::from_secs(1) && d <= Duration::from_secs(1) + Duration::from_millis(10)
        );
    }

    #[test]
    fn resolve_references() {
        let wf = Arc::new(crate::ir::CompiledWorkflow {
            id: crate::workflow_id(
                &ows_dsl::from_yaml(
                    "document: { dsl: '1.0.3', namespace: n, name: w, version: '1' }
do:
  - a: { set: { x: 1 } }
",
                )
                .unwrap(),
            ),
            definition: ows_dsl::from_yaml(
                "document: { dsl: '1.0.3', namespace: n, name: w, version: '1' }
do:
  - a: { set: { x: 1 } }
",
            )
            .unwrap(),
            tasks: vec![],
            task_index: Default::default(),
            input: Default::default(),
            output: Default::default(),
            timeout: None,
            timeout_expression: None,
            evaluate: crate::ir::EvalConfig::default(),
            secrets: vec![],
            components: Some(
                serverless_workflow_core::models::workflow::ComponentDefinitionCollection {
                    errors: Some(
                        [(
                            "myErr".into(),
                            crate::dsl_models::ErrorDefinition::new(
                                "https://x/e",
                                "E",
                                json!(400),
                                None,
                                None,
                            ),
                        )]
                        .into_iter()
                        .collect(),
                    ),
                    functions: Some(
                        [(
                            "fn".into(),
                            crate::dsl_models::TaskDefinition::Call(
                                crate::dsl_models::CallTaskDefinition::new("http", None, None),
                            ),
                        )]
                        .into_iter()
                        .collect(),
                    ),
                    ..Default::default()
                },
            ),
            extensions: vec![],
            schedule: None,
        });
        let inner = inner();
        assert!(resolve_error_ref(&inner, &wf, "myErr").is_some());
        assert!(resolve_error_ref(&inner, &wf, "nope").is_none());
        assert!(declared_function(&wf, "fn").is_some());
        assert!(declared_function(&wf, "nope").is_none());
    }
}
