//! Compilation of OWS definitions into executable IR.
//!
//! The compiler walks the validated [`serverless_workflow_core`] definition and
//! produces a [`CompiledWorkflow`]. Reference resolution (errors, retries,
//! timeouts) happens here against the workflow's reusable components.

use std::collections::HashMap;
use std::time::Duration;

use ows_core::WorkflowError;
use serverless_workflow_core::models::task::TaskDefinition;
use serverless_workflow_core::models::workflow::WorkflowDefinition;

use crate::dsl_models;
use crate::ir::*;

/// Compiles a validated workflow definition into executable IR.
pub fn compile(def: &WorkflowDefinition) -> Result<CompiledWorkflow, WorkflowError> {
    let report = ows_dsl::validate(def);
    if !report.is_valid() {
        let detail = report
            .issues
            .iter()
            .map(|issue| match &issue.instance {
                Some(instance) => format!("{} at {}: {}", issue.code, instance, issue.message),
                None => format!("{}: {}", issue.code, issue.message),
            })
            .collect::<Vec<_>>()
            .join("; ");
        let mut error = crate::error::validation_error(detail);
        error.problem.instance = report
            .issues
            .first()
            .and_then(|issue| issue.instance.clone());
        return Err(error);
    }
    let components = def.use_.clone();
    let task_index = HashMap::new();

    let eval = match &def.evaluate {
        Some(e) => EvalConfig {
            language: e.language.clone(),
            mode: match e.mode.as_deref() {
                Some("loose") => EvalMode::Loose,
                _ => EvalMode::Strict,
            },
        },
        None => EvalConfig::default(),
    };

    let timeout_expression = timeout_expression(def.timeout.as_ref(), components.as_ref());
    let timeout = match timeout_expression {
        Some(_) => None,
        None => resolve_timeout(def.timeout.as_ref(), components.as_ref())?,
    };

    let tasks = compile_scope(&def.do_, "/do", components.as_ref())?;

    let schedule = def
        .schedule
        .as_ref()
        .map(|s| {
            if s.read.is_some() && s.on.is_none() {
                return Err(runtime_err("semantic", "schedule `read` needs `on`".into()));
            }
            Ok(CompiledSchedule {
                expression: s
                    .every
                    .as_ref()
                    .or(s.after.as_ref())
                    .and_then(duration_expression),
                trigger: build_schedule_trigger(s)?,
                read: s.read.clone().unwrap_or_else(|| "data".to_string()),
            })
        })
        .transpose()?;

    let extensions = compile_extensions(components.as_ref())?;

    let secrets = components
        .as_ref()
        .and_then(|c| c.secrets.clone())
        .unwrap_or_default();
    enforce_declared_secrets(def, &secrets)?;

    Ok(CompiledWorkflow {
        id: crate::workflow_id(def),
        definition: def.clone(),
        tasks,
        task_index,
        input: compile_data(def.input.as_ref()),
        output: compile_output(def.output.as_ref()),
        timeout,
        timeout_expression,
        evaluate: eval,
        secrets,
        components,
        extensions,
        schedule,
    })
}

/// Rejects references to secrets that are not declared in `use.secrets`.
fn enforce_declared_secrets(
    def: &WorkflowDefinition,
    declared: &[String],
) -> Result<(), WorkflowError> {
    let value = serde_json::to_value(def).unwrap_or(serde_json::Value::Null);
    let mut referenced = std::collections::BTreeSet::new();
    collect_secret_refs(&value, &mut referenced);
    for name in referenced {
        if !declared.iter().any(|d| d == &name) {
            return Err(runtime_err(
                "semantic",
                format!("reference to undeclared secret `{name}`"),
            ));
        }
    }
    Ok(())
}

/// Recursively scans a definition for `$secrets.<name>` references.
fn collect_secret_refs(value: &serde_json::Value, out: &mut std::collections::BTreeSet<String>) {
    use regex::Regex;
    use std::sync::OnceLock;
    static DOT: OnceLock<Regex> = OnceLock::new();
    static BRACKET: OnceLock<Regex> = OnceLock::new();

    match value {
        serde_json::Value::String(s) => {
            // `$secrets.name`
            let dot = DOT.get_or_init(|| {
                Regex::new(r#"\$secrets\.([A-Za-z0-9_\-]+)"#).expect("valid secret regex")
            });
            for cap in dot.captures_iter(s) {
                out.insert(cap[1].to_string());
            }
            // `$secrets["name"]` / `$secrets['name']`
            let bracket = BRACKET.get_or_init(|| {
                Regex::new(r#"\$secrets\[\s*['"]([^'"]+)['"]\s*\]"#)
                    .expect("valid secret bracket regex")
            });
            for cap in bracket.captures_iter(s) {
                out.insert(cap[1].to_string());
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_secret_refs(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                collect_secret_refs(item, out);
            }
        }
        _ => {}
    }
}

/// Compiles the workflow's reusable extensions (`use.extensions`).
///
/// Each extension is a name → definition mapping. The `before`/`after` task
/// lists are compiled as normal scopes so they can use the full task pipeline.
fn compile_extensions(
    components: Option<&dsl_models::ComponentDefinitionCollection>,
) -> Result<Vec<CompiledExtension>, WorkflowError> {
    let Some(list) = components.and_then(|c| c.extensions.as_ref()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (index, entry) in list.iter().enumerate() {
        for (name, ext) in entry {
            let before = match &ext.before {
                Some(tasks) => {
                    let map = task_list_to_map(tasks);
                    compile_scope(
                        &map,
                        &format!("/use/extensions/{index}/{name}/before"),
                        components,
                    )?
                }
                None => Vec::new(),
            };
            let after = match &ext.after {
                Some(tasks) => {
                    let map = task_list_to_map(tasks);
                    compile_scope(
                        &map,
                        &format!("/use/extensions/{index}/{name}/after"),
                        components,
                    )?
                }
                None => Vec::new(),
            };
            out.push(CompiledExtension {
                extend: ext.extend.clone(),
                when: ext.when.clone(),
                before,
                after,
            });
        }
    }
    Ok(out)
}

/// Converts a `before`/`after` task list into the ordered `Map` used by scopes.
fn task_list_to_map(
    tasks: &[HashMap<String, TaskDefinition>],
) -> dsl_models::Map<String, TaskDefinition> {
    let mut map = dsl_models::Map::new();
    for entry in tasks {
        for (name, task) in entry {
            map.add(name.clone(), task.clone());
        }
    }
    map
}

/// Compiles the iterator of a `listen` task or an AsyncAPI subscription.
pub(crate) fn compile_foreach(
    foreach: &dsl_models::SubscriptionIteratorDefinition,
    reference: &str,
    components: Option<&dsl_models::ComponentDefinitionCollection>,
) -> Result<ListenForeachDef, WorkflowError> {
    Ok(ListenForeachDef {
        item: foreach.item.clone().unwrap_or_else(|| "item".to_string()),
        at: foreach.at.clone(),
        body: match &foreach.do_ {
            Some(scope) => compile_scope(scope, &format!("{reference}/do"), components)?,
            None => Vec::new(),
        },
        output: compile_output(foreach.output.as_ref()),
        export: compile_export(foreach.export.as_ref()),
    })
}

/// Compiles an ordered scope of tasks.
pub fn compile_scope(
    map: &dsl_models::Map<String, TaskDefinition>,
    base_reference: &str,
    components: Option<&dsl_models::ComponentDefinitionCollection>,
) -> Result<Vec<CompiledTask>, WorkflowError> {
    let entries = scope_entries(map);
    let mut out = Vec::new();
    for (index, (name, task)) in entries.into_iter().enumerate() {
        let reference = format!("{base_reference}/{index}/{name}");
        let compiled = compile_task(&name, &reference, &task, components)?;
        out.push(compiled);
    }
    Ok(out)
}

pub(crate) fn compile_task(
    name: &str,
    reference: &str,
    task: &TaskDefinition,
    components: Option<&dsl_models::ComponentDefinitionCollection>,
) -> Result<CompiledTask, WorkflowError> {
    let fields = common_fields(task);
    let kind = compile_kind(task, reference, components)?;

    let descriptor = task_to_value(task);

    Ok(CompiledTask {
        name: name.to_string(),
        reference: reference.to_string(),
        if_: fields.if_.clone(),
        input: compile_data(fields.input.as_ref()),
        output: compile_output(fields.output.as_ref()),
        export: compile_export(fields.export.as_ref()),
        timeout: match timeout_expression(fields.timeout.as_ref(), components) {
            Some(_) => None,
            None => resolve_timeout(fields.timeout.as_ref(), components)?,
        },
        timeout_expression: timeout_expression(fields.timeout.as_ref(), components),
        then: fields.then.clone(),
        metadata: fields.metadata.clone(),
        descriptor,
        kind,
    })
}

fn compile_kind(
    task: &TaskDefinition,
    reference: &str,
    components: Option<&dsl_models::ComponentDefinitionCollection>,
) -> Result<CompiledTaskKind, WorkflowError> {
    match task {
        TaskDefinition::Set(t) => Ok(CompiledTaskKind::Set(SetDef {
            values: match &t.set {
                dsl_models::SetValue::Map(m) => {
                    SetValues::Map(m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                }
                dsl_models::SetValue::Expression(e) => SetValues::Expression(e.clone()),
            },
        })),
        TaskDefinition::Do(t) => Ok(CompiledTaskKind::Do(compile_scope(
            &t.do_,
            &format!("{reference}/do"),
            components,
        )?)),
        TaskDefinition::For(t) => Ok(CompiledTaskKind::For(ForDef {
            each: t.for_.each.clone(),
            in_: t.for_.in_.clone(),
            at: t.for_.at.clone(),
            while_: t.while_.clone(),
            body: compile_scope(&t.do_, &format!("{reference}/do"), components)?,
        })),
        TaskDefinition::Fork(t) => Ok(CompiledTaskKind::Fork(ForkDef {
            branches: compile_scope(
                &t.fork.branches,
                &format!("{reference}/fork/branches"),
                components,
            )?,
            compete: t.fork.compete,
        })),
        TaskDefinition::Switch(t) => {
            let mut cases = Vec::new();
            for e in &t.switch.entries {
                if let Some((case_name, case)) = e.iter().next() {
                    cases.push(SwitchCase {
                        name: case_name.clone(),
                        when: case.when.clone(),
                        then: case.then.clone(),
                    });
                }
            }
            Ok(CompiledTaskKind::Switch(cases))
        }
        TaskDefinition::Try(t) => {
            let catch = t.catch.clone();
            Ok(CompiledTaskKind::Try(TryDef {
                body: compile_scope(&t.try_, &format!("{reference}/try"), components)?,
                catch: CatchDef {
                    filter: catch.errors.as_ref().and_then(|e| e.with.clone()),
                    as_: catch.as_.clone(),
                    when: catch.when.clone(),
                    except_when: catch.except_when.clone(),
                    retry: resolve_retry(catch.retry.as_ref(), components)?,
                    do_: match &catch.do_ {
                        Some(d) => Some(compile_scope(
                            d,
                            &format!("{reference}/catch/do"),
                            components,
                        )?),
                        None => None,
                    },
                    then: catch.then.clone(),
                },
            }))
        }
        TaskDefinition::Emit(t) => Ok(CompiledTaskKind::Emit(EmitDef {
            event: t.emit.event.with.clone(),
        })),
        TaskDefinition::Listen(t) => {
            let foreach = t
                .foreach
                .as_ref()
                .map(|f| compile_foreach(f, &format!("{reference}/foreach"), components))
                .transpose()?;
            Ok(CompiledTaskKind::Listen(ListenDef {
                to: compile_listen_to(&t.listen.to),
                read: t.listen.read.clone(),
                until: compile_listen_until(t.listen.to.until.as_deref()),
                foreach,
            }))
        }
        TaskDefinition::Raise(t) => Ok(CompiledTaskKind::Raise(RaiseDef {
            error: match &t.raise.error {
                dsl_models::OneOfErrorDefinitionOrReference::Error(e) => {
                    ErrorRef::Inline(e.clone())
                }
                dsl_models::OneOfErrorDefinitionOrReference::Reference(r) => {
                    ErrorRef::Reference(r.clone())
                }
            },
        })),
        TaskDefinition::Call(t) => Ok(CompiledTaskKind::Call(CallDef {
            call: t.call.clone(),
            with: t.with.clone(),
        })),
        TaskDefinition::Run(t) => compile_run(&t.run),
        TaskDefinition::Wait(t) => {
            if let Some(expression) = duration_expression(&t.wait) {
                return Ok(CompiledTaskKind::Wait(WaitDef {
                    duration: Duration::ZERO,
                    expression: Some(expression),
                }));
            }
            let dur = resolve_duration(&t.wait)
                .map_err(|msg| runtime_err("semantic", format!("wait: {msg}")))?;
            Ok(CompiledTaskKind::Wait(WaitDef {
                duration: dur.unwrap_or_default(),
                expression: None,
            }))
        }
    }
}

/// Compiles a `listen.until` stop condition.
fn compile_listen_until(
    until: Option<&dsl_models::OneOfEventConsumptionStrategyDefinitionOrExpression>,
) -> Option<ListenUntil> {
    let until = until?;
    match until {
        dsl_models::OneOfEventConsumptionStrategyDefinitionOrExpression::Expression(e) => {
            Some(ListenUntil::Expression(e.clone()))
        }
        dsl_models::OneOfEventConsumptionStrategyDefinitionOrExpression::Strategy(strategy) => {
            let filters = match compile_listen_to(strategy) {
                ListenTo::One(f) => vec![f],
                ListenTo::Any(v) | ListenTo::All(v) => v,
            };
            Some(ListenUntil::Strategy(filters))
        }
    }
}

fn compile_listen_to(s: &dsl_models::EventConsumptionStrategyDefinition) -> ListenTo {
    let filter = |f: &dsl_models::EventFilterDefinition| EventFilterDef {
        with: f.with.clone().unwrap_or_default(),
        correlate: f
            .correlate
            .as_ref()
            .map(|c| {
                c.values()
                    .map(|corr| CorrelationDef {
                        from: corr.from.clone(),
                        expect: corr.expect.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    };
    if let Some(one) = &s.one {
        ListenTo::One(filter(one))
    } else if let Some(all) = &s.all {
        ListenTo::All(all.iter().map(filter).collect())
    } else if let Some(any) = &s.any {
        ListenTo::Any(any.iter().map(filter).collect())
    } else {
        // Default: any (all events).
        ListenTo::Any(Vec::new())
    }
}

/// A map's entries in a stable order.
fn sorted<K: Ord, V>(map: Option<std::collections::HashMap<K, V>>) -> Vec<(K, V)> {
    let mut entries: Vec<_> = map.into_iter().flatten().collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

fn compile_run(run: &dsl_models::ProcessTypeDefinition) -> Result<CompiledTaskKind, WorkflowError> {
    let await_ = run.await_.unwrap_or(true);
    let return_ = match run.return_.as_deref() {
        None | Some("stdout") => RunReturn::Stdout,
        Some("stderr") => RunReturn::Stderr,
        Some("code") => RunReturn::Code,
        Some("all") => RunReturn::All,
        Some("none") => RunReturn::None,
        Some(other) => {
            return Err(runtime_err(
                "semantic",
                format!("run `return` cannot be `{other}`"),
            ))
        }
    };
    let process = if let Some(c) = &run.container {
        RunProcess::Container(RunContainer {
            image: c.image.clone(),
            command: c.command.clone(),
            arguments: c.arguments.clone().unwrap_or_default(),
            environment: c.environment.clone().unwrap_or_default(),
            stdin: c.stdin.clone(),
            lifetime: c
                .lifetime
                .as_ref()
                .map(|lifetime| {
                    let after = later(lifetime.after.as_ref(), &mut None)?;
                    Ok::<_, WorkflowError>((lifetime.cleanup.clone(), after))
                })
                .transpose()?,
            after_expression: c
                .lifetime
                .as_ref()
                .and_then(|lifetime| lifetime.after.as_ref())
                .and_then(duration_expression),
            pull_policy: c.pull_policy.clone(),
            name: c.name.clone(),
            ports: sorted(c.ports.clone()),
            volumes: sorted(c.volumes.clone()),
        })
    } else if let Some(s) = &run.script {
        RunProcess::Script(RunScript {
            language: s.language.clone(),
            code: s.code.clone().unwrap_or_default(),
            source: s
                .source
                .as_ref()
                .and_then(|source| serde_json::to_value(source).ok()),
            arguments: match &s.arguments {
                Some(dsl_models::OneOfArgumentsOrVariables::Arguments(list)) => list.clone(),
                _ => Vec::new(),
            },
            variables: match &s.arguments {
                Some(dsl_models::OneOfArgumentsOrVariables::Variables(map)) => map.clone(),
                _ => Default::default(),
            },
            environment: s.environment.clone().unwrap_or_default(),
            stdin: s.stdin.clone(),
        })
    } else if let Some(s) = &run.shell {
        RunProcess::Shell(RunShell {
            command: s.command.clone(),
            arguments: s.arguments.clone().unwrap_or_default(),
            environment: s.environment.clone().unwrap_or_default(),
            stdin: s.stdin.clone(),
            directory: s.directory.clone(),
        })
    } else if let Some(w) = &run.workflow {
        RunProcess::Workflow(RunWorkflow {
            namespace: w.namespace.clone(),
            name: w.name.clone(),
            version: w.version.clone(),
            input: w.input.clone(),
        })
    } else {
        return Err(runtime_err(
            "semantic",
            "run task must define a process".to_string(),
        ));
    };
    Ok(CompiledTaskKind::Run(RunDef {
        process,
        await_,
        return_,
    }))
}

fn compile_data(input: Option<&dsl_models::InputDataModelDefinition>) -> DataDef {
    input
        .map(|i| DataDef {
            schema: i.schema.as_ref().map(compile_schema),
            transform: i.from.as_ref().and_then(value_to_string),
        })
        .unwrap_or_default()
}

fn compile_output(output: Option<&dsl_models::OutputDataModelDefinition>) -> DataDef {
    output
        .map(|o| DataDef {
            schema: o.schema.as_ref().map(compile_schema),
            transform: o.as_.as_ref().and_then(value_to_string),
        })
        .unwrap_or_default()
}

fn compile_export(output: Option<&dsl_models::OutputDataModelDefinition>) -> DataDef {
    compile_output(output)
}

fn compile_schema(s: &dsl_models::SchemaDefinition) -> SchemaDef {
    SchemaDef {
        format: s.format.clone(),
        document: s.document.clone(),
        resource: s.resource.as_ref().map(|r| match &r.endpoint {
            dsl_models::OneOfEndpointDefinitionOrUri::Uri(u) => u.clone(),
            dsl_models::OneOfEndpointDefinitionOrUri::Endpoint(e) => e.uri.clone(),
        }),
    }
}

fn value_to_string(v: &serde_json::Value) -> Option<String> {
    v.as_str().map(|s| s.to_string())
}

fn common_fields(task: &TaskDefinition) -> &dsl_models::TaskDefinitionFields {
    match task {
        TaskDefinition::Call(t) => &t.common,
        TaskDefinition::Do(t) => &t.common,
        TaskDefinition::Emit(t) => &t.common,
        TaskDefinition::For(t) => &t.common,
        TaskDefinition::Fork(t) => &t.common,
        TaskDefinition::Listen(t) => &t.common,
        TaskDefinition::Raise(t) => &t.common,
        TaskDefinition::Run(t) => &t.common,
        TaskDefinition::Set(t) => &t.common,
        TaskDefinition::Switch(t) => &t.common,
        TaskDefinition::Try(t) => &t.common,
        TaskDefinition::Wait(t) => &t.common,
    }
}

fn resolve_timeout(
    timeout: Option<&dsl_models::OneOfTimeoutDefinitionOrReference>,
    components: Option<&dsl_models::ComponentDefinitionCollection>,
) -> Result<Option<Duration>, WorkflowError> {
    match timeout {
        Some(dsl_models::OneOfTimeoutDefinitionOrReference::Timeout(t)) => {
            resolve_duration(&t.after).map_err(|m| runtime_err("semantic", m))
        }
        Some(dsl_models::OneOfTimeoutDefinitionOrReference::Reference(name)) => {
            let comp = components
                .and_then(|c| c.timeouts.as_ref())
                .and_then(|m| m.get(name))
                .ok_or_else(|| runtime_err("semantic", format!("undefined timeout `{name}`")))?;
            resolve_duration(&comp.after).map_err(|m| runtime_err("semantic", m))
        }
        None => Ok(None),
    }
}

fn resolve_retry(
    retry: Option<&dsl_models::OneOfRetryPolicyDefinitionOrReference>,
    components: Option<&dsl_models::ComponentDefinitionCollection>,
) -> Result<Option<RetryPolicyDef>, WorkflowError> {
    let Some(retry) = retry else {
        return Ok(None);
    };
    let policy = match retry {
        dsl_models::OneOfRetryPolicyDefinitionOrReference::Retry(p) => p.clone(),
        dsl_models::OneOfRetryPolicyDefinitionOrReference::Reference(name) => components
            .and_then(|c| c.retries.as_ref())
            .and_then(|m| m.get(name))
            .cloned()
            .ok_or_else(|| runtime_err("semantic", format!("undefined retry policy `{name}`")))?,
    };

    let backoff = match &policy.backoff {
        Some(b) if b.exponential.is_some() => Backoff::Exponential,
        Some(b) if b.linear.is_some() => Backoff::Linear,
        _ => Backoff::Constant,
    };

    let mut expressions = RetryExpressions::default();
    let delay = later(policy.delay.as_ref(), &mut expressions.delay)?;
    let jitter = match &policy.jitter {
        Some(jitter) => Some((
            later(Some(&jitter.from), &mut expressions.jitter_from)?.unwrap_or_default(),
            later(Some(&jitter.to), &mut expressions.jitter_to)?.unwrap_or_default(),
        )),
        None => None,
    };
    let limit = policy.limit.as_ref();
    let attempt = limit.and_then(|limit| limit.attempt.as_ref());

    Ok(Some(RetryPolicyDef {
        when: policy.when.clone(),
        except_when: policy.except_when.clone(),
        delay,
        backoff,
        jitter,
        attempt_count: attempt.and_then(|attempt| attempt.count.map(|count| count as usize)),
        attempt_duration: later(
            attempt.and_then(|attempt| attempt.duration.as_ref()),
            &mut expressions.attempt_duration,
        )?,
        retry_duration: later(
            limit.and_then(|limit| limit.duration.as_ref()),
            &mut expressions.retry_duration,
        )?,
        expressions,
    }))
}

/// A duration that is either known now or kept as an expression for later.
fn later(
    duration: Option<&dsl_models::OneOfDurationOrIso8601Expression>,
    expression: &mut Option<String>,
) -> Result<Option<Duration>, WorkflowError> {
    let Some(duration) = duration else {
        return Ok(None);
    };
    *expression = duration_expression(duration);
    if expression.is_some() {
        return Ok(None);
    }
    fixed_duration(duration).map(Some)
}

/// The text of a duration that is a runtime expression.
fn duration_expression(duration: &dsl_models::OneOfDurationOrIso8601Expression) -> Option<String> {
    match duration {
        dsl_models::OneOfDurationOrIso8601Expression::Iso8601Expression(text)
            if text.trim_start().starts_with("${") =>
        {
            Some(text.clone())
        }
        _ => None,
    }
}

fn timeout_expression(
    timeout: Option<&dsl_models::OneOfTimeoutDefinitionOrReference>,
    components: Option<&dsl_models::ComponentDefinitionCollection>,
) -> Option<String> {
    let after = match timeout? {
        dsl_models::OneOfTimeoutDefinitionOrReference::Timeout(t) => &t.after,
        dsl_models::OneOfTimeoutDefinitionOrReference::Reference(name) => {
            &components?.timeouts.as_ref()?.get(name)?.after
        }
    };
    duration_expression(after)
}

/// A duration written out in the definition.
fn fixed_duration(
    duration: &dsl_models::OneOfDurationOrIso8601Expression,
) -> Result<Duration, WorkflowError> {
    resolve_duration(duration)
        .map(Option::unwrap_or_default)
        .map_err(|message| runtime_err("semantic", message))
}

fn build_schedule_trigger(
    s: &dsl_models::WorkflowScheduleDefinition,
) -> Result<ows_core::ScheduleTrigger, WorkflowError> {
    use ows_core::ScheduleTrigger;
    Ok(if let Some(every) = &s.every {
        ScheduleTrigger::Every(later(Some(every), &mut None)?.unwrap_or_default())
    } else if let Some(after) = &s.after {
        ScheduleTrigger::After(later(Some(after), &mut None)?.unwrap_or_default())
    } else if let Some(cron) = &s.cron {
        ScheduleTrigger::Cron(cron.clone())
    } else {
        // Event-driven schedule.
        let events =
            s.on.as_ref()
                .map(|on| {
                    let mut out = Vec::new();
                    if let Some(one) = &on.one {
                        if let Some(with) = &one.with {
                            out.push(ows_core::EventMessageLike {
                                type_: with
                                    .get("type")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("*")
                                    .to_string(),
                                source: with
                                    .get("source")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string()),
                            });
                        }
                    }
                    if let Some(any) = &on.any {
                        for f in any {
                            if let Some(with) = &f.with {
                                out.push(ows_core::EventMessageLike {
                                    type_: with
                                        .get("type")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("*")
                                        .to_string(),
                                    source: with
                                        .get("source")
                                        .and_then(|v| v.as_str())
                                        .map(|s| s.to_string()),
                                });
                            }
                        }
                    }
                    out
                })
                .unwrap_or_default();
        ScheduleTrigger::OnEvents(events)
    })
}

fn task_to_value(task: &TaskDefinition) -> serde_json::Value {
    serde_json::to_value(task).unwrap_or(serde_json::Value::Null)
}

fn runtime_err(category: &str, msg: String) -> WorkflowError {
    let kind = match category {
        "semantic" => ows_core::ErrorKind::Semantic,
        _ => ows_core::ErrorKind::Runtime,
    };
    WorkflowError::new(
        kind,
        ows_core::ProblemDetails::standard(ows_core::StandardErrorType::Runtime).with_detail(msg),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile_yaml(yaml: &str) -> CompiledWorkflow {
        let def = ows_dsl::from_yaml(yaml).unwrap();
        let report = ows_dsl::validate(&def);
        assert!(report.is_valid(), "{:?}", report.issues);
        compile(&def).unwrap()
    }

    #[test]
    fn compiles_all_task_kinds() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
do:
  - set1: { set: { a: 1 } }
  - do1:
      do:
        - inner: { set: { b: 2 } }
  - for1:
      for: { each: i, in: '[1,2]' }
      do:
        - inner2: { set: { c: $i } }
  - fork1:
      fork:
        compete: false
        branches:
          - b1: { set: { x: 1 } }
  - switch1:
      switch:
        - c1: { when: '.a == 1', then: set1 }
  - try1:
      try:
        - inner3: { set: { d: 3 } }
      catch:
        errors: { with: { status: 500 } }
  - raise1:
      raise:
        error: { type: https://x/e, status: 400, title: E }
  - emit1:
      emit: { event: { with: { type: t } } }
  - wait1: { wait: { seconds: 1 } }
  - call1:
      call: http
      with: { method: get, endpoint: https://x }
  - run1:
      run:
        workflow: { namespace: a, name: b, version: '1', input: {} }
"#,
        );
        assert_eq!(wf.tasks.len(), 11);
        assert!(matches!(wf.tasks[0].kind, CompiledTaskKind::Set(_)));
        assert!(matches!(wf.tasks[1].kind, CompiledTaskKind::Do(_)));
        assert!(matches!(wf.tasks[2].kind, CompiledTaskKind::For(_)));
        assert!(matches!(wf.tasks[3].kind, CompiledTaskKind::Fork(_)));
        assert!(matches!(wf.tasks[4].kind, CompiledTaskKind::Switch(_)));
        assert!(matches!(wf.tasks[5].kind, CompiledTaskKind::Try(_)));
        assert!(matches!(wf.tasks[6].kind, CompiledTaskKind::Raise(_)));
        assert!(matches!(wf.tasks[7].kind, CompiledTaskKind::Emit(_)));
        assert!(matches!(wf.tasks[8].kind, CompiledTaskKind::Wait(_)));
        assert!(matches!(wf.tasks[9].kind, CompiledTaskKind::Call(_)));
        assert!(matches!(wf.tasks[10].kind, CompiledTaskKind::Run(_)));
        assert_eq!(wf.tasks[0].type_name(), "set");
    }

    #[test]
    fn resolves_timeout_reference() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
use:
  timeouts:
    slow:
      after: { seconds: 5 }
do:
  - w1:
      wait: { seconds: 1 }
      timeout: slow
"#,
        );
        assert_eq!(wf.tasks[0].timeout, Some(Duration::from_secs(5)));
    }

    #[test]
    fn resolves_eval_mode() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
evaluate:
  mode: loose
do:
  - s1: { set: { a: 1 } }
"#,
        );
        assert!(matches!(wf.evaluate.mode, EvalMode::Loose));
    }

    #[test]
    fn workflow_identity_and_schedule() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: ns, name: wf, version: '0.1.0' }
schedule:
  every: { seconds: 10 }
do:
  - s1: { set: { a: 1 } }
"#,
        );
        assert_eq!(wf.id.namespace, "ns");
        assert!(wf.schedule.is_some());
        assert!(matches!(
            wf.schedule.unwrap().trigger,
            ows_core::ScheduleTrigger::Every(_)
        ));
    }

    #[test]
    fn invalid_run_fails() {
        let def = ows_dsl::from_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
do:
  - bad:
      run: {}
"#,
        )
        .unwrap();
        assert!(compile(&def).is_err());
    }

    #[test]
    fn compiles_data_flow_transforms() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
input:
  from: .user
output:
  as: .result
do:
  - t1:
      set: { x: 1 }
      input:
        from: .a
        schema: { format: json, document: { type: object } }
      output:
        as: .x
      export:
        as: '$context + { extra: true }'
"#,
        );
        assert!(wf.input.transform.is_some());
        assert!(wf.output.transform.is_some());
        let t = &wf.tasks[0];
        assert!(t.input.transform.is_some());
        assert!(t.output.transform.is_some());
        assert!(t.export.transform.is_some());
        assert!(t.input.schema.is_some());
    }

    #[test]
    fn compiles_retry_policy_reference() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
use:
  retries:
    myRetry:
      delay: { seconds: 2 }
      backoff:
        exponential: {}
      limit:
        attempt:
          count: 5
do:
  - t1:
      try:
        - inner: { set: { x: 1 } }
      catch:
        retry: myRetry
"#,
        );
        if let CompiledTaskKind::Try(t) = &wf.tasks[0].kind {
            let r = t.catch.retry.as_ref().unwrap();
            assert_eq!(r.attempt_count, Some(5));
            assert_eq!(r.delay, Some(Duration::from_secs(2)));
            assert!(matches!(r.backoff, Backoff::Exponential));
        } else {
            panic!("expected try task");
        }
    }

    #[test]
    fn compiles_schedule_kinds() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
schedule:
  cron: '0 0 * * *'
do:
  - s: { set: { a: 1 } }
"#,
        );
        assert!(matches!(
            wf.schedule.unwrap().trigger,
            ows_core::ScheduleTrigger::Cron(_)
        ));
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
schedule:
  after: { seconds: 5 }
do:
  - s: { set: { a: 1 } }
"#,
        );
        assert!(matches!(
            wf.schedule.unwrap().trigger,
            ows_core::ScheduleTrigger::After(_)
        ));
    }

    #[test]
    fn compiles_listen_until_forms() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
do:
  - l:
      listen:
        to:
          any: []
          until: '. | length >= 3'
"#,
        );
        if let CompiledTaskKind::Listen(l) = &wf.tasks[0].kind {
            assert!(matches!(l.until, Some(ListenUntil::Expression(_))));
        } else {
            panic!("expected listen");
        }

        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
do:
  - l:
      listen:
        to:
          any: []
          until:
            one:
              with: { type: com.example.stop }
"#,
        );
        if let CompiledTaskKind::Listen(l) = &wf.tasks[0].kind {
            match &l.until {
                Some(ListenUntil::Strategy(filters)) => assert_eq!(filters.len(), 1),
                other => panic!("expected until strategy, got {other:?}"),
            }
        } else {
            panic!("expected listen");
        }
    }

    #[test]
    fn compiles_listen_config() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
do:
  - l:
      listen:
        to:
          any:
            - with: { type: a }
            - with: { type: b }
        read: envelope
"#,
        );
        if let CompiledTaskKind::Listen(l) = &wf.tasks[0].kind {
            assert!(matches!(l.to, ListenTo::Any(_)));
            assert_eq!(l.read.as_deref(), Some("envelope"));
        } else {
            panic!("expected listen");
        }
    }

    #[test]
    fn compiles_call_and_raise_reference() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
use:
  errors:
    myErr:
      type: https://x/e
      title: E
      status: 400
do:
  - c:
      call: http
      with: { method: get }
  - r:
      raise:
        error: myErr
"#,
        );
        assert!(matches!(wf.tasks[0].kind, CompiledTaskKind::Call(_)));
        if let CompiledTaskKind::Raise(r) = &wf.tasks[1].kind {
            assert!(matches!(r.error, ErrorRef::Reference(_)));
        }
    }

    #[test]
    fn compiles_schedule_on_events() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
schedule:
  on:
    one:
      with: { type: com.example.thing }
do:
  - s: { set: { a: 1 } }
"#,
        );
        let trigger = wf.schedule.unwrap().trigger;
        if let ows_core::ScheduleTrigger::OnEvents(evts) = trigger {
            assert_eq!(evts[0].type_, "com.example.thing");
        } else {
            panic!("expected on events");
        }
    }

    #[test]
    fn compiles_set_expression_and_listen_one() {
        let wf = compile_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
do:
  - s:
      set: '${ .x }'
  - l:
      listen:
        to:
          one:
            with: { type: t }
"#,
        );
        if let CompiledTaskKind::Set(s) = &wf.tasks[0].kind {
            assert!(matches!(s.values, SetValues::Expression(_)));
        } else {
            panic!("expected set");
        }
        if let CompiledTaskKind::Listen(l) = &wf.tasks[1].kind {
            assert!(matches!(l.to, ListenTo::One(_)));
        } else {
            panic!("expected listen");
        }
    }

    #[test]
    fn missing_timeout_reference_errors() {
        let def = ows_dsl::from_yaml(
            r#"
document: { dsl: '1.0.3', namespace: t, name: w, version: '0.1.0' }
do:
  - w1:
      wait: { seconds: 1 }
      timeout: nope
"#,
        )
        .unwrap();
        assert!(compile(&def).is_err());
    }
}
