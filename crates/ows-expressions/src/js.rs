//! JavaScript as the runtime expression language, for workflows that set
//! `evaluate.language: js`.
//!
//! Expressions run in QuickJS with no modules, files or network, under a memory
//! and a time limit. `$` is the value the expression is evaluated on (what `.`
//! is in `jq`), and the runtime arguments keep their names: `$context`,
//! `$input`, `$task` and so on.

use std::time::{Duration, Instant};

use ows_core::{CompiledExpression, ExpressionError, ExpressionValue};
use rquickjs::{CatchResultExt, Context, Ctx, Runtime, Value as JsValue};
use serde_json::{Map, Value};

/// Stops an expression that never finishes.
const TIME_LIMIT: Duration = Duration::from_secs(5);
const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
const STACK_LIMIT: usize = 512 * 1024;

/// A compiled piece of a string with `${ }` blocks.
#[derive(Debug, Clone, PartialEq)]
enum Piece {
    Lit(String),
    Expr(String),
}

#[derive(Debug, Clone)]
enum Prepared {
    /// A whole `${ }` block.
    Expr(String),
    /// A string with no blocks.
    Plain(String),
    /// Text with blocks in it.
    Interp(Vec<Piece>),
}

/// The JavaScript expression engine.
#[derive(Debug, Clone, Default)]
pub struct JsEngine;

impl JsEngine {
    /// Creates a new JavaScript engine.
    pub fn new() -> Self {
        Self
    }
}

fn failure(source: &str, message: impl std::fmt::Display) -> ExpressionError {
    ExpressionError {
        message: message.to_string(),
        expression: Some(source.to_string()),
    }
}

/// The index of the `}` that closes a block whose text starts at `start`,
/// looking past braces in strings and comments.
fn block_end(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 1;
    let mut i = start;
    while i < chars.len() {
        match (chars[i], chars.get(i + 1)) {
            (quote @ ('"' | '\'' | '`'), _) => {
                i += 1;
                while i < chars.len() && chars[i] != quote {
                    i += if chars[i] == '\\' { 2 } else { 1 };
                }
            }
            ('/', Some('/')) => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            ('/', Some('*')) => {
                i += 2;
                while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                    i += 1;
                }
                i += 1;
            }
            ('{', _) => depth += 1,
            ('}', _) => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn prepare(source: &str) -> Result<Prepared, ExpressionError> {
    let trimmed = source.trim();
    if !trimmed.contains("${") {
        return Ok(Prepared::Plain(source.to_string()));
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut pieces = Vec::new();
    let mut literal = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' && chars.get(i + 1) == Some(&'{') {
            let end = block_end(&chars, i + 2)
                .ok_or_else(|| failure(source, "unterminated `${` block"))?;
            if !literal.is_empty() {
                pieces.push(Piece::Lit(std::mem::take(&mut literal)));
            }
            pieces.push(Piece::Expr(chars[i + 2..end].iter().collect()));
            i = end + 1;
        } else {
            literal.push(chars[i]);
            i += 1;
        }
    }
    if !literal.is_empty() {
        pieces.push(Piece::Lit(literal));
    }
    Ok(match pieces.as_slice() {
        [Piece::Expr(expression)] => Prepared::Expr(expression.clone()),
        _ => Prepared::Interp(pieces),
    })
}

/// Runs `work` in a fresh interpreter, so nothing carries over between
/// expressions.
fn with_interpreter<T>(
    source: &str,
    work: impl FnOnce(&Ctx<'_>) -> rquickjs::Result<T>,
) -> Result<T, ExpressionError> {
    let runtime = Runtime::new().map_err(|error| failure(source, error))?;
    runtime.set_memory_limit(MEMORY_LIMIT);
    runtime.set_max_stack_size(STACK_LIMIT);
    let started = Instant::now();
    runtime.set_interrupt_handler(Some(Box::new(move || started.elapsed() > TIME_LIMIT)));
    let context = Context::full(&runtime).map_err(|error| failure(source, error))?;
    context.with(|ctx| {
        work(&ctx).catch(&ctx).map_err(|error| {
            if started.elapsed() > TIME_LIMIT {
                failure(source, "the expression took longer than 5 seconds")
            } else {
                failure(source, error)
            }
        })
    })
}

/// Parses an expression without running it.
fn check(source: &str, expression: &str) -> Result<(), ExpressionError> {
    with_interpreter(source, |ctx| {
        ctx.eval::<JsValue<'_>, _>(format!("(function () {{ return (\n{expression}\n); }})"))
            .map(drop)
    })
}

fn run(
    source: &str,
    expression: &str,
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<Value, ExpressionError> {
    // Values go in as JSON text, so a key such as `__proto__` stays ordinary.
    let text = |value: &Value| serde_json::to_string(value).map_err(|e| failure(source, e));
    let mut globals = vec![("$".to_string(), text(input)?)];
    for (name, value) in variables {
        globals.push((format!("${name}"), text(value)?));
    }
    let output = with_interpreter(source, |ctx| {
        for (name, json) in globals {
            let value = ctx.json_parse(json)?;
            ctx.globals().set(name, value)?;
        }
        let value: JsValue<'_> = ctx.eval(format!("(\n{expression}\n)"))?;
        // `undefined` and functions have no JSON form.
        ctx.json_stringify(value)?
            .map(|text| text.to_string())
            .transpose()
    })?;
    match output {
        Some(json) => serde_json::from_str(&json).map_err(|error| failure(source, error)),
        None => Ok(Value::Null),
    }
}

fn interpolate(
    source: &str,
    pieces: &[Piece],
    input: &Value,
    variables: &Map<String, Value>,
) -> Result<Value, ExpressionError> {
    let mut out = String::new();
    for piece in pieces {
        match piece {
            Piece::Lit(text) => out.push_str(text),
            Piece::Expr(expression) => {
                let value = run(source, expression, input, variables)?;
                out.push_str(&crate::eval::to_string(&value));
            }
        }
    }
    Ok(Value::String(out))
}

fn prepared(compiled: &CompiledExpression) -> Result<&Prepared, ExpressionError> {
    compiled
        .data
        .downcast_ref::<Prepared>()
        .ok_or_else(|| failure(&compiled.source, "compiled expression has invalid data"))
}

impl ows_core::ExpressionEngine for JsEngine {
    fn compile(&self, source: &str) -> Result<CompiledExpression, ExpressionError> {
        let prepared = prepare(source)?;
        match &prepared {
            Prepared::Expr(expression) | Prepared::Plain(expression) => check(source, expression)?,
            Prepared::Interp(pieces) => {
                for piece in pieces {
                    if let Piece::Expr(expression) = piece {
                        check(source, expression)?;
                    }
                }
            }
        }
        Ok(CompiledExpression::new(source, prepared))
    }

    fn evaluate(
        &self,
        compiled: &CompiledExpression,
        input: &ExpressionValue,
        variables: &Map<String, Value>,
    ) -> Result<ExpressionValue, ExpressionError> {
        let source = &compiled.source;
        match prepared(compiled)? {
            // Where only an expression can stand, a bare string is one.
            Prepared::Expr(expression) | Prepared::Plain(expression) => {
                run(source, expression, input, variables)
            }
            Prepared::Interp(pieces) => interpolate(source, pieces, input, variables),
        }
    }

    fn is_expression(&self, value: &str) -> bool {
        value.trim_start().starts_with("${")
    }

    fn evaluate_interpolation(
        &self,
        source: &str,
        input: &ExpressionValue,
        variables: &Map<String, Value>,
    ) -> Result<ExpressionValue, ExpressionError> {
        // A plain string is only text here, so it is not checked as code.
        match prepare(source)? {
            Prepared::Expr(expression) => run(source, &expression, input, variables),
            Prepared::Plain(text) => Ok(Value::String(text)),
            Prepared::Interp(pieces) => interpolate(source, &pieces, input, variables),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ows_core::ExpressionEngine as _;
    use serde_json::json;

    fn evaluate(source: &str, input: Value) -> Result<Value, ExpressionError> {
        let engine = JsEngine::new();
        let variables = json!({"context": {"name": "Ada"}});
        let compiled = engine.compile(source)?;
        engine.evaluate(&compiled, &input, variables.as_object().unwrap())
    }

    #[test]
    fn reads_the_value_and_the_arguments() {
        assert_eq!(evaluate("${ $.a + 1 }", json!({"a": 2})).unwrap(), json!(3));
        assert_eq!(evaluate("$.a > 1", json!({"a": 2})).unwrap(), json!(true));
        assert_eq!(
            evaluate(
                "${ { who: $context.name, list: $.map(x => x * 2) } }",
                json!([1, 2])
            )
            .unwrap(),
            json!({"who": "Ada", "list": [2, 4]})
        );
        assert_eq!(evaluate("${ $.missing }", json!({})).unwrap(), Value::Null);
    }

    #[test]
    fn fills_text_and_looks_past_braces_in_strings() {
        assert_eq!(
            evaluate(
                "hi ${ $context.name }, ${ '}' + `{` + \"}\" /* } */ }",
                json!(null)
            )
            .unwrap(),
            json!("hi Ada, }{}")
        );
        let engine = JsEngine::new();
        assert_eq!(
            engine
                .evaluate_interpolation("just text", &Value::Null, &Map::new())
                .unwrap(),
            json!("just text")
        );
        assert!(engine.is_expression(" ${ 1 }"));
    }

    #[test]
    fn keeps_to_its_sandbox_and_limits() {
        assert_eq!(
            evaluate(
                "${ [typeof process, typeof require, typeof fetch] }",
                json!(null)
            )
            .unwrap(),
            json!(["undefined", "undefined", "undefined"])
        );
        assert!(evaluate("${ (() => { while (true) {} })() }", json!(null))
            .unwrap_err()
            .message
            .contains("5 seconds"));
        assert!(evaluate("${ 'x'.repeat(1e9) }", json!(null)).is_err());
        assert!(evaluate("${ nope.nope }", json!(null)).is_err());
        assert!(JsEngine::new().compile("${ 1 + }").is_err());
        assert!(JsEngine::new().compile("${ 1 ").is_err());
    }
}
