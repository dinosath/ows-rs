//! Loading workflows from a directory, with optional polling watcher.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ows::dsl_models::WorkflowDefinition;

use crate::dynamic::{DynamicWorkflowRouter, SyncReport};

/// A workflow loaded from a file.
#[derive(Debug, Clone)]
pub struct LoadedWorkflow {
    /// The source file.
    pub path: PathBuf,
    /// The parsed definition.
    pub definition: WorkflowDefinition,
}

/// The result of a directory scan.
#[derive(Debug, Clone, Default)]
pub struct LoadReport {
    /// Successfully parsed workflows, ordered by path.
    pub workflows: Vec<LoadedWorkflow>,
    /// Files that could not be read or parsed, with the reason.
    pub errors: Vec<(PathBuf, String)>,
}

impl LoadReport {
    /// The parsed definitions.
    pub fn definitions(&self) -> Vec<WorkflowDefinition> {
        self.workflows
            .iter()
            .map(|w| w.definition.clone())
            .collect()
    }
}

/// Recursively loads `.yaml`, `.yml` and `.json` workflow files.
///
/// Symbolic links are skipped by default. Kubernetes ConfigMap volumes expose
/// each key both as a symlink and through `..data`/timestamped directories,
/// so skipping links avoids loading every workflow twice; hidden entries
/// (starting with `.`) are always skipped. Enable [`follow_symlinks`] when the
/// directory is made of links you want followed.
///
/// [`follow_symlinks`]: WorkflowDirectoryLoader::follow_symlinks
#[derive(Debug, Clone)]
pub struct WorkflowDirectoryLoader {
    root: PathBuf,
    follow_symlinks: bool,
    watch_interval: Duration,
}

impl WorkflowDirectoryLoader {
    /// Creates a loader for `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            follow_symlinks: false,
            watch_interval: Duration::from_secs(5),
        }
    }

    /// Follow symbolic links (default `false`).
    pub fn follow_symlinks(mut self, follow: bool) -> Self {
        self.follow_symlinks = follow;
        self
    }

    /// The polling interval used by [`WorkflowDirectoryLoader::watch`]
    /// (default 5 seconds).
    pub fn watch_interval(mut self, interval: Duration) -> Self {
        self.watch_interval = interval;
        self
    }

    /// Scans the directory. Malformed files are reported, not fatal.
    pub fn load(&self) -> LoadReport {
        let mut report = LoadReport::default();
        let mut files = Vec::new();
        self.collect(&self.root, &mut files, &mut report, 0);
        files.sort();
        for path in files {
            match ows_dsl::from_file(&path) {
                Ok(definition) => report.workflows.push(LoadedWorkflow { path, definition }),
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "skipping malformed workflow file");
                    report.errors.push((path, e.to_string()));
                }
            }
        }
        report
    }

    fn collect(&self, dir: &Path, files: &mut Vec<PathBuf>, report: &mut LoadReport, depth: usize) {
        if depth > 32 {
            return;
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) => {
                report.errors.push((dir.to_path_buf(), e.to_string()));
                return;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let (is_dir, is_file) = if file_type.is_symlink() {
                if !self.follow_symlinks {
                    continue;
                }
                match std::fs::metadata(&path) {
                    Ok(m) => (m.is_dir(), m.is_file()),
                    Err(_) => continue,
                }
            } else {
                (file_type.is_dir(), file_type.is_file())
            };
            if is_dir {
                self.collect(&path, files, report, depth + 1);
            } else if is_file && is_workflow_file(&path) {
                files.push(path);
            }
        }
    }

    /// A fingerprint of the workflow files (path → modification time, size).
    fn fingerprint(&self) -> BTreeMap<PathBuf, (Option<SystemTime>, u64)> {
        let mut files = Vec::new();
        self.collect(&self.root, &mut files, &mut LoadReport::default(), 0);
        files
            .into_iter()
            .map(|p| {
                let meta = std::fs::metadata(&p).ok();
                let key = (
                    meta.as_ref().and_then(|m| m.modified().ok()),
                    meta.map(|m| m.len()).unwrap_or(0),
                );
                (p, key)
            })
            .collect()
    }

    /// Loads the directory and syncs the router. Malformed files are skipped
    /// (and logged); a sync error leaves the previous routes active.
    pub fn sync_into(
        &self,
        router: &DynamicWorkflowRouter,
    ) -> (LoadReport, Result<SyncReport, crate::RouterError>) {
        let report = self.load();
        let result = router.sync(report.definitions());
        if let Err(e) = &result {
            tracing::error!(error = %e, "workflow directory sync rejected; keeping previous routes");
        }
        (report, result)
    }

    /// Spawns a polling watcher that re-syncs `router` whenever files are
    /// added, changed or removed. Drop or abort the returned handle to stop.
    pub fn watch(self, router: DynamicWorkflowRouter) -> WatchHandle {
        let task = tokio::spawn(async move {
            let mut last = self.fingerprint();
            let mut ticker = tokio::time::interval(self.watch_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let current = self.fingerprint();
                if current == last {
                    continue;
                }
                tracing::info!(root = %self.root.display(), "workflow files changed; reloading");
                // Malformed or partially written files are skipped; they are
                // picked up on a later tick once their contents change.
                let _ = self.sync_into(&router);
                last = current;
            }
        });
        WatchHandle { task }
    }
}

/// Stops the watcher when dropped.
#[derive(Debug)]
pub struct WatchHandle {
    task: tokio::task::JoinHandle<()>,
}

impl WatchHandle {
    /// Stops the watcher.
    pub fn stop(self) {}
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn is_workflow_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("yaml" | "yml" | "json")
    )
}
