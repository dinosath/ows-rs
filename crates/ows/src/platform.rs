//! What differs between running natively and in a browser.
//!
//! A browser has one thread, so tasks take turns there instead of running in
//! parallel, and the futures of its `fetch` cannot be sent between threads.

#[cfg(not(target_family = "wasm"))]
mod imp {
    pub(crate) use tokio::spawn;
    pub(crate) use tokio::task::{JoinHandle, JoinSet};
    pub(crate) use tokio::time::{timeout, Instant};

    /// A future that stays on the thread that made it, which only matters in a
    /// browser.
    pub(crate) fn local<F: std::future::Future>(future: F) -> F {
        future
    }
}

#[cfg(target_family = "wasm")]
mod imp {
    use std::future::Future;

    use futures_util::future::{AbortHandle, Abortable, Aborted, LocalBoxFuture};
    use futures_util::stream::{FuturesUnordered, StreamExt as _};
    use futures_util::FutureExt as _;
    use send_wrapper::SendWrapper;
    use tokio::sync::oneshot;
    pub(crate) use wasmtimer::std::Instant;
    pub(crate) use wasmtimer::tokio::timeout;

    pub(crate) fn local<F: Future>(future: F) -> SendWrapper<F> {
        SendWrapper::new(future)
    }

    /// The end of a spawned task.
    pub(crate) struct JoinHandle<T>(oneshot::Receiver<T>);

    impl<T> Future for JoinHandle<T> {
        type Output = Result<T, Aborted>;

        fn poll(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Self::Output> {
            self.0
                .poll_unpin(cx)
                .map(|result| result.map_err(|_| Aborted))
        }
    }

    /// Runs a future on the page's event loop.
    pub(crate) fn spawn<F>(future: F) -> JoinHandle<F::Output>
    where
        F: Future + 'static,
    {
        let (sender, receiver) = oneshot::channel();
        wasm_bindgen_futures::spawn_local(async move {
            let _ = sender.send(future.await);
        });
        JoinHandle(receiver)
    }

    /// Futures run side by side by whoever waits for them.
    pub(crate) struct JoinSet<T> {
        futures: SendWrapper<FuturesUnordered<Abortable<LocalBoxFuture<'static, T>>>>,
        handles: Vec<AbortHandle>,
    }

    impl<T> JoinSet<T> {
        pub(crate) fn new() -> Self {
            Self {
                futures: SendWrapper::new(FuturesUnordered::new()),
                handles: Vec::new(),
            }
        }

        pub(crate) fn spawn<F>(&mut self, future: F)
        where
            F: Future<Output = T> + 'static,
        {
            let (handle, registration) = AbortHandle::new_pair();
            self.handles.push(handle);
            self.futures
                .push(Abortable::new(future.boxed_local(), registration));
        }

        pub(crate) async fn join_next(&mut self) -> Option<Result<T, Aborted>> {
            SendWrapper::new(self.futures.next()).await
        }

        /// Drops whatever has not finished.
        pub(crate) async fn shutdown(&mut self) {
            for handle in self.handles.drain(..) {
                handle.abort();
            }
            SendWrapper::new(async { while self.futures.next().await.is_some() {} }).await;
        }
    }
}

pub(crate) use imp::*;
