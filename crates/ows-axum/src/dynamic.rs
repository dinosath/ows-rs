//! Hot-reloadable routers.

use std::convert::Infallible;
use std::sync::{Arc, RwLock};

use axum::extract::Request;
use axum::Router;
use ows::dsl_models::WorkflowDefinition;
use tower::ServiceExt;

use crate::registry::{RouterError, WorkflowSet};
use crate::router::RouterFactory;

struct Current {
    router: Router,
    set: WorkflowSet,
}

/// A router whose workflows can be replaced at runtime.
///
/// [`DynamicWorkflowRouter::router`] returns an [`axum::Router`] that forwards
/// every request to the currently active compiled router. [`sync`] compiles a
/// new router and swaps it in atomically: in-flight requests finish on the
/// router they started on, and a failed sync (invalid binding, route conflict,
/// compile error) leaves the previous router active.
///
/// [`sync`]: DynamicWorkflowRouter::sync
#[derive(Clone)]
pub struct DynamicWorkflowRouter {
    factory: Arc<RouterFactory>,
    current: Arc<RwLock<Arc<Current>>>,
}

/// The outcome of a successful [`DynamicWorkflowRouter::sync`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReport {
    /// The number of workflows now served.
    pub workflows: usize,
    /// The number of enabled custom routes now served.
    pub routes: usize,
}

impl DynamicWorkflowRouter {
    pub(crate) fn new(
        factory: Arc<RouterFactory>,
        workflows: &[WorkflowDefinition],
    ) -> Result<Self, RouterError> {
        let (router, set) = factory.build(workflows)?;
        Ok(Self {
            factory,
            current: Arc::new(RwLock::new(Arc::new(Current { router, set }))),
        })
    }

    /// Returns a router that always dispatches to the active workflows.
    ///
    /// Merge it into a host app (`app.merge(dynamic.router())`) or serve it
    /// directly. The returned router uses a fallback service, so do not merge
    /// it into a router that sets its own fallback.
    pub fn router(&self) -> Router {
        let current = self.current.clone();
        Router::new().fallback_service(tower::service_fn(move |req: Request| {
            let active = current.read().unwrap().clone();
            async move {
                let result: Result<_, Infallible> = active.router.clone().oneshot(req).await;
                result
            }
        }))
    }

    /// Replaces the served workflows. On error nothing changes.
    pub fn sync(
        &self,
        workflows: impl IntoIterator<Item = WorkflowDefinition>,
    ) -> Result<SyncReport, RouterError> {
        let workflows: Vec<_> = workflows.into_iter().collect();
        let (router, set) = self.factory.build(&workflows)?;
        let report = SyncReport {
            workflows: set.len(),
            routes: set
                .iter()
                .filter(|w| w.enabled && w.binding.is_some())
                .count(),
        };
        *self.current.write().unwrap() = Arc::new(Current { router, set });
        tracing::info!(
            workflows = report.workflows,
            routes = report.routes,
            "workflow router reloaded"
        );
        Ok(report)
    }

    /// A snapshot of the workflows currently served.
    pub fn workflows(&self) -> WorkflowSet {
        self.current.read().unwrap().set.clone()
    }
}
