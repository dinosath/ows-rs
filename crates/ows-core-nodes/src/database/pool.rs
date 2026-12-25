//! Connections kept open between tasks.

use super::Connection;
use std::collections::HashMap;
use std::sync::Mutex;

/// The idle connections of a session, by their settings.
#[derive(Default)]
pub(crate) struct Pool(Mutex<HashMap<String, Vec<Box<dyn Connection + Send>>>>);

impl Pool {
    /// An idle connection with these settings that still answers.
    pub(super) fn take(&self, key: &str) -> Option<Box<dyn Connection + Send>> {
        loop {
            // The lock is not held while the connection is tried.
            let mut connection = crate::state::lock(&self.0).get_mut(key)?.pop()?;
            if connection.alive() {
                return Some(connection);
            }
        }
    }

    /// Keeps a connection for the next task, if it can be cleared of what this one left on it.
    pub(super) fn give(
        &self,
        key: String,
        mut connection: Box<dyn Connection + Send>,
        most: usize,
    ) {
        if most == 0 || !connection.reset() {
            return;
        }
        let mut idle = crate::state::lock(&self.0);
        let kept = idle.entry(key).or_default();
        if kept.len() < most {
            kept.push(connection);
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let idle = std::mem::take(&mut *crate::state::lock(&self.0));
        if idle.is_empty() {
            return;
        }
        // The PostgreSQL driver blocks while closing, which it refuses to do inside Tokio.
        let _ = std::thread::spawn(move || drop(idle)).join();
    }
}
