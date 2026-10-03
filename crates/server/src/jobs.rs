//! Background jobs: the derive job (SPEC §7, ADR-117), which works through the queue of pages
//! whose per-viewer derived rows need refreshing or widening. Narrowing never waits for it: that
//! happens in the write transaction that causes it (ADR-019).
//!
//! The queue lives in the database (`derive_queue`), so a page queued by a write is never lost to
//! a restart, and pages queued by another process (the CLI) are picked up too: the worker wakes
//! when told and also looks every [`POLL`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::{Mutex, Notify};

use crate::app::AppState;
use crate::clock::Clock;
use crate::db::Db;
use crate::http::ApiError;
use crate::repo::derived;
use crate::services::derive;

/// How often the worker looks at the queue without being told.
const POLL: Duration = Duration::from_secs(2);

/// The derive job's handle: wake it, pause it (tests), or run the queue to the end now.
#[derive(Debug, Clone, Default)]
pub struct DeriveJobs {
    inner: Arc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    wake: Notify,
    paused: AtomicBool,
    /// One step at a time, whoever runs it (the worker, a test, the demo seed).
    step: Mutex<()>,
}

impl DeriveJobs {
    /// Tells the worker there may be work (after committing a transaction that queued pages).
    pub fn wake(&self) {
        self.inner.wake.notify_one();
    }

    /// Stops the worker after its current step (tests: narrowing must hold without the job).
    pub fn pause(&self) {
        self.inner.paused.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.inner.paused.store(false, Ordering::SeqCst);
        self.wake();
    }

    fn paused(&self) -> bool {
        self.inner.paused.load(Ordering::SeqCst)
    }

    async fn step(&self, db: &Db, clock: &Clock) -> Result<usize, ApiError> {
        let _step = self.inner.step.lock().await;
        derive::run_chunk(db, clock.now_ms()).await
    }

    /// Works through the whole queue now, one step at a time, even while paused (tests and the
    /// demo seed). Returns how many pages it refreshed.
    pub async fn drain(&self, db: &Db, clock: &Clock) -> Result<usize, ApiError> {
        let mut total = 0;
        loop {
            let done = self.step(db, clock).await?;
            if done == 0 {
                return Ok(total);
            }
            total += done;
            tokio::task::yield_now().await;
        }
    }

    /// Starts the worker; it stops with the server.
    pub fn start(state: &AppState) {
        let state = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = state.shutdown.cancelled() => break,
                    () = state.derive.inner.wake.notified() => {}
                    () = tokio::time::sleep(POLL) => {}
                }
                while !state.derive.paused() && !state.shutdown.is_cancelled() {
                    match derived::queue_is_empty(&state.db.reader).await {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(err) => {
                            tracing::warn!(error = %err, "could not look at the derive queue");
                            break;
                        }
                    }
                    match state.derive.step(&state.db, &state.clock).await {
                        Ok(0) => break,
                        Ok(_) => tokio::task::yield_now().await,
                        Err(err) if err.code() == "busy" => {
                            // Requests are using the writer: the next round tries again.
                            tracing::debug!("the derive job waits for a busy writer");
                            break;
                        }
                        Err(err) => {
                            tracing::warn!(code = err.code(), "a derive step failed");
                            break;
                        }
                    }
                }
            }
        });
    }
}
