//! The outbox relay: what moves a job that [`Enqueue::in_tx`] wrote from
//! `queue_outbox` to the queue, after the caller's transaction commits.
//!
//! # Every process that holds a queue runs one
//!
//! A web process that runs no worker still enqueues in transactions. If only
//! a worker relayed, a deploy with its workers stopped or scaled to zero
//! would leave those jobs in the outbox, and nothing would say so. So the
//! jobs plugin starts a relay in every process that serves, with a worker or
//! without one (`DECISIONS.md` Part 8), and every [`Worker`](crate::Worker)
//! holds one too, for a worker process with no plugin.
//!
//! One relay runs per [`Queue`] per process. [`Queue::relay`] starts it, or
//! hands out a share of the one that runs. It stops when the last share
//! stops, and then drains what is left, so it outlives the jobs and the
//! requests that may still enqueue on their way out.
//!
//! # Many processes, no leader
//!
//! Each relay takes rows with `FOR UPDATE SKIP LOCKED` and holds them under
//! a lease (`available_at`). Two relays never hold one row inside the lease,
//! and neither waits for the other. A relay that dies holding rows gives
//! them back when the lease ends, with an attempt spent: the job is pushed
//! again, which at-least-once allows. There is no advisory lock and no
//! leader election: a leader would pin a session connection, fail under a
//! transaction-mode pooler, and put one loop in front of the busiest lane.
//!
//! # How often it looks
//!
//! The relay looks at once when it starts, then every five seconds while
//! the outbox stays empty. An `in_tx` in the same process wakes it, and it
//! looks again every 200 ms, doubling, until the row is found and the
//! outbox is empty again. A job enqueued in another process waits at most
//! five seconds for some relay to look. See [`brocanth_queue::RelayConfig`].
//!
//! [`Enqueue::in_tx`]: crate::Enqueue::in_tx

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::error::{Error, Result};
#[cfg(feature = "postgres")]
use crate::queue::Queue;

/// The relay that runs for one queue in this process, while any share of it
/// is held.
pub(crate) struct Running {
    stop: watch::Sender<bool>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Running {
    /// The last share went away without [`RelayHandle::stop`]: the relay
    /// stops and drains on its own.
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

/// A share in this process's outbox relay for one queue.
///
/// The relay runs while any share is held. [`RelayHandle::stop`] gives the
/// share back, and the last one to go stops the relay and waits while it
/// drains. Dropping a share does the same without the wait.
#[must_use = "the relay stops when the last handle is dropped"]
pub struct RelayHandle {
    share: Option<Arc<Running>>,
}

impl RelayHandle {
    /// A share in nothing: the queue has no outbox (the memory backend).
    #[cfg_attr(not(feature = "memory"), allow(dead_code))]
    pub(crate) fn none() -> Self {
        RelayHandle { share: None }
    }

    /// Whether a relay runs behind this handle. `false` on a queue with no
    /// outbox.
    pub fn is_running(&self) -> bool {
        self.share.is_some()
    }

    /// Gives the share back. The last share stops the relay and waits while
    /// it drains: at most `RelayConfig::drain`, five seconds by default.
    pub async fn stop(self) {
        let Some(share) = self.share else {
            return;
        };
        // Exactly one of the holders that call this gets the relay back.
        if let Some(running) = Arc::into_inner(share) {
            let _ = running.stop.send(true);
            let join = running
                .join
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(join) = join {
                let _ = join.await;
            }
        }
    }

    /// [`RelayHandle::stop`], from a synchronous shutdown hook, for at most
    /// `within` (`None`: as long as it takes).
    ///
    /// On a current-thread runtime, or outside a runtime, it cannot wait:
    /// it signals the stop and returns, and the relay drains on its own.
    ///
    /// # Errors
    ///
    /// The relay was still draining when `within` ran out. The rows it did
    /// not move stay in the outbox, and the next relay moves them.
    pub fn stop_blocking(self, within: Option<Duration>) -> Result<()> {
        match crate::worker::block_within(self.stop(), within)? {
            crate::worker::Waited::Done(()) | crate::worker::Waited::Skipped => Ok(()),
            crate::worker::Waited::Deadline => Err(Error::Backend(
                "the outbox relay was still draining at the deadline\n\
                 help: the rows it did not move stay in the outbox, and the next \
                 process's relay moves them; give the shutdown a longer grace period"
                    .to_string(),
            )),
        }
    }
}

impl std::fmt::Debug for RelayHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayHandle")
            .field("running", &self.is_running())
            .finish()
    }
}

/// Starts the relay for `queue` on its pool, or shares the one that runs.
#[cfg(feature = "postgres")]
pub(crate) fn start(
    queue: &Queue,
    pool: &sqlx::PgPool,
    slot: &Mutex<std::sync::Weak<Running>>,
    wake: &Arc<tokio::sync::Notify>,
    config: brocanth_queue::RelayConfig,
) -> Result<RelayHandle> {
    let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(running) = slot.upgrade() {
        return Ok(RelayHandle {
            share: Some(running),
        });
    }
    let budget = brocanth_queue::Budget {
        control_pool: pool.options().get_max_connections(),
        ..brocanth_queue::Budget::for_relay()
    };
    budget
        .check()
        .map_err(|e| Error::Backend(format!("the queue's pool is too small: {e}")))?;
    let runtime = tokio::runtime::Handle::try_current().map_err(|e| {
        Error::NoRuntime(format!(
            "{e}; the outbox relay is a task, so start it inside the runtime that serves"
        ))
    })?;
    let mut relay = brocanth_queue::Relay::new(
        Arc::new(brocanth_queue_postgres::PgOutbox::new(pool.clone())),
        Arc::clone(queue.engine()),
        config,
    )
    .wake_on(Arc::clone(wake));
    let (stop, rx) = watch::channel(false);
    let join = runtime.spawn(async move { relay.run(rx).await });
    let running = Arc::new(Running {
        stop,
        join: Mutex::new(Some(join)),
    });
    *slot = Arc::downgrade(&running);
    Ok(RelayHandle {
        share: Some(running),
    })
}
