//! Hosts for programs without a window of their own.

#[cfg(not(target_family = "wasm"))]
use crate::{FieldKind, Host, HostFuture, Question};
#[cfg(not(target_family = "wasm"))]
use serde_json::{Map, Value, json};
#[cfg(not(target_family = "wasm"))]
use std::io::{BufRead, IsTerminal, Write};

/// A host for servers and command lines. It downloads pages, and asks its questions in the
/// terminal only when [`Headless::interactive`] and there is someone at it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Headless {
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    ask_in_terminal: bool,
}

impl Headless {
    /// A host that puts the Form and Chat nodes' questions to the terminal.
    #[must_use]
    pub fn interactive() -> Self {
        Self {
            ask_in_terminal: true,
        }
    }
}

#[cfg(not(target_family = "wasm"))]
impl Host for Headless {
    fn http_get(&self, url: String) -> HostFuture<'_, Result<String, String>> {
        Box::pin(async move {
            let failed = |error: reqwest::Error| format!("Could not fetch {url}: {error}");
            // No redirects: the network policy was checked for this address only.
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(failed)?;
            let response = client.get(&url).send().await.map_err(failed)?;
            if !response.status().is_success() {
                return Err(format!("{url} returned HTTP {}", response.status()));
            }
            response.text().await.map_err(failed)
        })
    }

    fn ask(&self, question: Question) -> HostFuture<'_, Result<Map<String, Value>, String>> {
        let possible = self.ask_in_terminal && std::io::stdin().is_terminal();
        Box::pin(async move {
            if !possible {
                return Err("there is no one to answer a form or chat question here".to_owned());
            }
            crate::blocking(move || in_terminal(&question)).await
        })
    }
}

#[cfg(not(target_family = "wasm"))]
fn in_terminal(question: &Question) -> Result<Map<String, Value>, String> {
    eprintln!("\n{}\n{}", question.title, question.description);
    let mut answers = Map::new();
    let mut lines = std::io::stdin().lock().lines();
    for field in &question.fields {
        eprint!("{} [{}]: ", field.label, field.default);
        std::io::stderr()
            .flush()
            .map_err(|error| error.to_string())?;
        let line = lines
            .next()
            .ok_or("the question was not answered")?
            .map_err(|error| error.to_string())?;
        let answer = match line.trim() {
            "" => field.default.clone(),
            answer => answer.to_owned(),
        };
        if field.required && answer.is_empty() {
            return Err(format!("`{}` needs an answer", field.label));
        }
        let value = match field.kind {
            FieldKind::Text => json!(answer),
            FieldKind::Number => answer
                .parse::<f64>()
                .map_or_else(|_| json!(answer), |number| json!(number)),
            FieldKind::Boolean => json!(matches!(answer.as_str(), "true" | "yes" | "y")),
        };
        answers.insert(field.name.clone(), value);
    }
    Ok(answers)
}
