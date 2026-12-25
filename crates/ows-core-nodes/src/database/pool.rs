//! Connections kept open between tasks.

use super::{Connection, mongo, redis};
use std::collections::HashMap;
use std::sync::Mutex;

/// Something that can wait for the next task.
pub(super) trait Kept: Send {
    /// Whether it still answers after being idle.
    fn alive(&mut self) -> bool;

    /// Clears what a task left on it. It is only kept when this succeeds.
    fn reset(&mut self) -> bool;
}

impl Kept for Box<dyn Connection + Send> {
    fn alive(&mut self) -> bool {
        Connection::alive(self.as_mut())
    }

    fn reset(&mut self) -> bool {
        Connection::reset(self.as_mut())
    }
}

/// Idle connections of one kind, by their settings.
pub(super) struct Shelf<T>(Mutex<HashMap<String, Vec<T>>>);

impl<T> Default for Shelf<T> {
    fn default() -> Self {
        Self(Mutex::new(HashMap::new()))
    }
}

impl<T: Kept> Shelf<T> {
    /// An idle connection with these settings that still answers.
    pub(super) fn take(&self, key: &str) -> Option<T> {
        loop {
            // The lock is not held while the connection is tried.
            let mut kept = crate::state::lock(&self.0).get_mut(key)?.pop()?;
            if kept.alive() {
                return Some(kept);
            }
        }
    }

    /// Keeps a connection for the next task, unless there are `most` already.
    pub(super) fn give(&self, key: String, mut connection: T, most: usize) {
        if most == 0 || !connection.reset() {
            return;
        }
        let mut idle = crate::state::lock(&self.0);
        let kept = idle.entry(key).or_default();
        if kept.len() < most {
            kept.push(connection);
        }
    }

    fn empty(&self) -> HashMap<String, Vec<T>> {
        std::mem::take(&mut *crate::state::lock(&self.0))
    }
}

/// The idle connections of a session.
#[derive(Default)]
pub(crate) struct Pool {
    pub(super) sql: Shelf<Box<dyn Connection + Send>>,
    pub(super) redis: Shelf<redis::Server>,
    /// A MongoDB client keeps its own connections, so there is one for each kind of settings.
    pub(super) mongo: Mutex<HashMap<String, mongo::Open>>,
}

impl Drop for Pool {
    fn drop(&mut self) {
        let idle = (
            self.sql.empty(),
            self.redis.empty(),
            std::mem::take(&mut *crate::state::lock(&self.mongo)),
        );
        if idle.0.is_empty() && idle.1.is_empty() && idle.2.is_empty() {
            return;
        }
        // Some drivers block while closing, which they refuse to do inside Tokio.
        let _ = std::thread::spawn(move || drop(idle)).join();
    }
}
