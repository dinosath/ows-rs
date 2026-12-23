//! Which runtime expression language the running workflow uses.
//!
//! It follows the execution rather than the runtime, since one runtime runs
//! workflows of both kinds.

use std::future::Future;

tokio::task_local! {
    static JAVASCRIPT: bool;
}

/// Whether a workflow's `evaluate.language` asks for JavaScript.
pub(crate) fn is_javascript_name(language: &str) -> bool {
    matches!(language, "js" | "javascript")
}

/// Whether what is running now writes its expressions in JavaScript.
pub(crate) fn javascript() -> bool {
    JAVASCRIPT
        .try_with(|javascript| *javascript)
        .unwrap_or(false)
}

/// Runs a workflow's execution under its expression language.
pub(crate) fn scoped<F: Future>(javascript: bool, future: F) -> impl Future<Output = F::Output> {
    JAVASCRIPT.scope(javascript, future)
}

/// Keeps the current language for a future that runs as a task of its own.
pub(crate) fn carry<F: Future>(future: F) -> impl Future<Output = F::Output> {
    scoped(javascript(), future)
}

/// Runs synchronous work, such as checking a definition, under a language.
pub(crate) fn within<T>(use_javascript: bool, work: impl FnOnce() -> T) -> T {
    JAVASCRIPT.sync_scope(use_javascript, work)
}
