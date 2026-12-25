//! What the playground gives a running workflow: web pages, a way to ask the person using it,
//! and the session the nodes keep their state in.

use crate::runner::fetch_text;
use futures_channel::{mpsc, oneshot};
use ows_core_nodes::{Host, HostFuture, Question, Session};
use serde_json::{Map, Value};

/// A question for the window to show, and where its answer goes.
pub(crate) struct Ask {
    pub question: Question,
    pub reply: oneshot::Sender<Result<Map<String, Value>, String>>,
}

pub(crate) struct PlaygroundHost {
    asks: mpsc::UnboundedSender<Ask>,
}

impl PlaygroundHost {
    /// The host, and the questions the window has to answer.
    pub(crate) fn new() -> (Self, mpsc::UnboundedReceiver<Ask>) {
        let (asks, questions) = mpsc::unbounded();
        (Self { asks }, questions)
    }
}

impl Host for PlaygroundHost {
    fn http_get(&self, url: String) -> HostFuture<'_, Result<String, String>> {
        Box::pin(async move { fetch_text(&url).await })
    }

    fn ask(&self, question: Question) -> HostFuture<'_, Result<Map<String, Value>, String>> {
        let (reply, answer) = oneshot::channel();
        let sent = self.asks.unbounded_send(Ask { question, reply });
        Box::pin(async move {
            sent.map_err(|_| "the window that answers questions is closed".to_owned())?;
            answer
                .await
                .map_err(|_| "the question was cancelled".to_owned())?
        })
    }
}

fn network() -> ows_core::RuntimePolicy {
    ows_core::RuntimePolicy {
        allow_network: true,
        ..Default::default()
    }
}

/// The desktop keeps files in a folder of its own and runs programs only when told to; the web
/// keeps files in memory.
pub(crate) fn session() -> Session {
    #[cfg(target_family = "wasm")]
    {
        Session::default().with_network(network())
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let allow = std::env::var("OWS_PLAYGROUND_ALLOW_COMMANDS").is_ok_and(|value| value == "1");
        let session = Session::default()
            .allowing_commands(allow)
            .with_network(network());
        match files_folder() {
            Some(folder) => session.with_files_in(folder),
            None => session,
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fn files_folder() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let variable = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    variable("OWS_PLAYGROUND_FILES").or_else(|| {
        variable("XDG_DATA_HOME")
            .or_else(|| variable("LOCALAPPDATA"))
            .or_else(|| variable("HOME").map(|home| home.join(".local/share")))
            .map(|data| data.join("ows-playground/files"))
    })
}
