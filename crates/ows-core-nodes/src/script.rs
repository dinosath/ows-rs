//! JavaScript for the Code and AI Transform nodes. The script sees the workflow data and nothing
//! else: on the desktop it runs in a QuickJS interpreter with no files or network, and in a
//! browser in a worker of its own origin, apart from the page and its storage.

use crate::util::*;
use serde_json::Value;

/// Stops a script that never finishes.
const TIME_LIMIT_MS: u32 = 10_000;

/// Runs a script the way n8n's Code node runs one: `$input.all()`, `items` and `$json` hold the
/// data, and the value it returns is the result.
pub async fn run_code(
    code: &str,
    input: &Value,
    arguments: &Value,
    environment: &Value,
) -> Result<Value, String> {
    if code.trim().is_empty() {
        return Err("Code needs a script in `code`".to_owned());
    }
    let text = evaluate(program(code, input, arguments, environment)?).await?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("Code returned something that is not JSON: {error}"))?;
    Ok(unwrap(value))
}

/// A script that defines `run()`, which resolves to the result as JSON text.
fn program(
    code: &str,
    input: &Value,
    arguments: &Value,
    environment: &Value,
) -> Result<String, String> {
    // Values go in as JSON text, so a key such as `__proto__` stays an ordinary key.
    let parse = |value: &Value| -> Result<String, String> {
        let text = serde_json::to_string(value).map_err(|error| error.to_string())?;
        let literal = serde_json::to_string(&text).map_err(|error| error.to_string())?;
        Ok(format!("JSON.parse({literal})"))
    };
    let data = Value::Array(items(input));
    Ok(format!(
        "const run = async () => {{\n\
         const items = {data}.map((json) => ({{ json }}));\n\
         const $input = {{ all: () => items, first: () => items[0], last: () => items[items.length - 1], item: items[0] }};\n\
         const $json = items.length ? items[0].json : {{}};\n\
         const $args = {arguments};\n\
         const $env = {environment};\n\
         const console = {{ log() {{}}, info() {{}}, warn() {{}}, error() {{}}, debug() {{}} }};\n\
         const main = async function () {{\n{code}\n}};\n\
         return JSON.stringify(await main());\n\
         }};\n",
        data = parse(&data)?,
        arguments = parse(arguments)?,
        environment = parse(environment)?,
    ))
}

const NOTHING_RETURNED: &str = "Code must return the items, e.g. `return $input.all();`";

#[cfg(not(target_family = "wasm"))]
async fn evaluate(program: String) -> Result<String, String> {
    // A thread of its own, so a slow script does not freeze the window.
    crate::system::blocking(move || {
        use rquickjs::{CatchResultExt, Context, Promise, Runtime, context::EvalOptions};
        let failed = |error: &dyn std::fmt::Display| format!("Code failed: {error}");
        let runtime = Runtime::new().map_err(|error| failed(&error))?;
        runtime.set_memory_limit(64 * 1024 * 1024);
        runtime.set_max_stack_size(512 * 1024);
        let started = std::time::Instant::now();
        let limit = std::time::Duration::from_millis(u64::from(TIME_LIMIT_MS));
        runtime.set_interrupt_handler(Some(Box::new(move || started.elapsed() > limit)));
        let context = Context::full(&runtime).map_err(|error| failed(&error))?;
        context.with(|ctx| {
            let mut options = EvalOptions::default();
            options.strict = false;
            let result = ctx
                .eval_with_options::<Promise<'_>, _>(format!("{program}run();"), options)
                .and_then(|promise| promise.finish::<Option<String>>())
                .catch(&ctx);
            match result {
                Ok(Some(text)) => Ok(text),
                Ok(None) => Err(NOTHING_RETURNED.to_owned()),
                Err(_) if started.elapsed() > limit => {
                    Err("Code took longer than 10 seconds".to_owned())
                }
                Err(error) => Err(failed(&error)),
            }
        })
    })
    .await
}

#[cfg(target_family = "wasm")]
#[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
export function run_isolated(program, limit) {
  return new Promise((resolve, reject) => {
    const source = program + "run().then((ok) => postMessage({ ok }), (error) => postMessage({ error: String(error) }));";
    const worker = new Worker("data:text/javascript;charset=utf-8," + encodeURIComponent(source));
    const finish = (settle, value) => { clearTimeout(timer); worker.terminate(); settle(value); };
    const timer = setTimeout(() => finish(reject, "took longer than " + limit / 1000 + " seconds"), limit);
    worker.onmessage = ({ data }) => data.error === undefined ? finish(resolve, data.ok) : finish(reject, data.error);
    worker.onerror = (event) => finish(reject, event.message || "the script could not be read");
  });
}
"#)]
extern "C" {
    fn run_isolated(program: &str, limit: u32) -> js_sys::Promise;
}

#[cfg(target_family = "wasm")]
async fn evaluate(program: String) -> Result<String, String> {
    let result = wasm_bindgen_futures::JsFuture::from(run_isolated(&program, TIME_LIMIT_MS))
        .await
        .map_err(|error| format!("Code failed: {}", error.as_string().unwrap_or_default()))?;
    result
        .as_string()
        .ok_or_else(|| NOTHING_RETURNED.to_owned())
}

/// Takes n8n's `{ json: ... }` wrapper off the returned items.
fn unwrap(value: Value) -> Value {
    let item = |value: Value| match value {
        Value::Object(mut fields)
            if fields.contains_key("json")
                && fields
                    .keys()
                    .all(|key| key == "json" || key == "binary" || key == "pairedItem") =>
        {
            fields.remove("json").unwrap_or(Value::Null)
        }
        other => other,
    };
    match value {
        Value::Array(values) => Value::Array(values.into_iter().map(item).collect()),
        other => item(other),
    }
}

/// n8n's AI Transform writes a script from instructions and runs that script. Only the script
/// runs here; no language model is called.
pub(crate) async fn ai_transform(with: &Value, input: &Value) -> Result<Value, String> {
    let code = text(with, "code");
    if code.trim().is_empty() {
        return Err("AI Transform needs the script in `code`: this runner runs it, but does not call a language model to write it from the instructions".to_owned());
    }
    run_code(code, input, &Value::Null, &Value::Null).await
}
