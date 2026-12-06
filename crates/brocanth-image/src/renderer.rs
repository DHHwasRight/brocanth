//! The renders of a process (`docs/image-variants.md` D118): weighted
//! permits, a bounded wait, one render per (source, spec) in flight, a
//! short memory of sources that failed to decode, and a deadline.
//!
//! It knows no store. A source is named by 32 bytes (an object address, an
//! asset's hash), and the work of a flight is a future the caller gives, so
//! a store can read its source and cache its variant inside the flight, and
//! a request that stops waiting does not stop either (D137).

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

use crate::render::{render_tuned, Rendered, DEFAULT_AVIF_SPEED};
use crate::spec::VariantSpec;
use crate::{ImageError, MAX_VARIANT_BYTES};

/// How many renders run at once, in this process, by default: the
/// permits of [`RenderLimits::default`]. Each may hold up to
/// [`MAX_DECODE_ALLOC`](crate::render::MAX_DECODE_ALLOC) bytes, so this
/// also bounds the memory renders take.
pub const MAX_CONCURRENT_RENDERS: usize = 4;

/// How long a request waits for a render permit by default: 10 seconds.
pub const DEFAULT_RENDER_WAIT: Duration = Duration::from_secs(10);

/// How long a request waits for its variant in all by default: 20 seconds.
pub const DEFAULT_RENDER_DEADLINE: Duration = Duration::from_secs(20);

/// What a busy answer tells the client to wait: `Retry-After: 5`.
pub const RETRY_AFTER: Duration = Duration::from_secs(5);

/// How long a source that failed to decode is not tried again: 10 minutes.
const NEGATIVE_TTL: Duration = Duration::from_secs(600);

/// The most sources the negative cache holds. Past it, the expired ones
/// go; when none has expired, all go.
const NEGATIVE_ENTRIES: usize = 1024;

/// What bounds the renders of one process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderLimits {
    /// The permits: a JPEG, PNG or WebP render takes one. Each render may
    /// hold up to 256 MiB of decode budget, so this bounds the memory too.
    /// [`MAX_CONCURRENT_RENDERS`] (4) by default; 0 is taken as 1.
    pub max_renders: u32,
    /// How long a render waits for its permits before the request gets a
    /// busy answer (a 503 with `Retry-After` on the routes). 10 seconds.
    pub render_wait: Duration,
    /// How long a request waits for its variant in all. Past it, the
    /// request gets a busy answer and the render goes on in the
    /// background, then caches. A CPU task on the blocking pool cannot be
    /// stopped, so this frees the request, not the CPU; the permits bound
    /// the CPU. 20 seconds.
    pub deadline: Duration,
    /// The permits an AVIF render takes: 2 (`docs/image-variants.md`
    /// D118). An AVIF encode costs several times a JPEG one, so with 4
    /// permits at most two run at once. Held to `max_renders`.
    pub avif_weight: u32,
    /// The AVIF encoder's speed, 1 (slow, small) to 10 (fast): 8.
    /// `[image] avif_speed`.
    pub avif_speed: u8,
}

/// The permits an AVIF render takes by default.
pub const DEFAULT_AVIF_WEIGHT: u32 = 2;

impl Default for RenderLimits {
    fn default() -> Self {
        Self {
            max_renders: MAX_CONCURRENT_RENDERS as u32,
            render_wait: DEFAULT_RENDER_WAIT,
            deadline: DEFAULT_RENDER_DEADLINE,
            avif_weight: DEFAULT_AVIF_WEIGHT,
            avif_speed: DEFAULT_AVIF_SPEED,
        }
    }
}

/// The permits a render holds until it ends. From [`Renderer::permit`].
#[derive(Debug)]
pub struct RenderPermit(#[allow(dead_code)] OwnedSemaphorePermit);

/// The renders of a process: weighted permits, a bounded wait, one render
/// per variant in flight, a short memory of sources that failed to
/// decode, and a deadline (`docs/image-variants.md` D118).
///
/// Shared by clone: every clone holds the same permits.
/// [`Renderer::shared`] is the process-wide one with the default limits.
/// Give every route of one process the same renderer, or each brings its
/// own permits.
///
/// Inside a Tokio runtime, a flight runs on a task of its own, so a
/// request that stops waiting (its deadline, or a client that left) does
/// not stop it: it ends, and wakes every request that waits for the same
/// variant. Outside a runtime there is no task and no clock: a render runs
/// in place, under the permits, with no deadline.
#[derive(Clone)]
pub struct Renderer {
    inner: Arc<Shared>,
}

struct Shared {
    limits: RenderLimits,
    permits: Arc<Semaphore>,
    /// The flights, by the type of their outcome, the source and the
    /// spec. Each value is a `watch::Receiver<Option<Result<T, E>>>` for
    /// the `T` and `E` its `TypeId` names. A request for one of them waits
    /// for its outcome instead of rendering again.
    flights: Mutex<HashMap<FlightKey, Box<dyn Any + Send + Sync>>>,
    /// The sources that failed to decode, with when and why.
    failed: Mutex<HashMap<[u8; 32], (Instant, String)>>,
    /// How many renders started, for the tests.
    started: AtomicU64,
}

impl Renderer {
    /// A renderer with its own permits.
    pub fn new(limits: RenderLimits) -> Self {
        let limits = RenderLimits {
            max_renders: limits.max_renders.max(1),
            ..limits
        };
        Self {
            inner: Arc::new(Shared {
                limits,
                permits: Arc::new(Semaphore::new(limits.max_renders as usize)),
                flights: Mutex::default(),
                failed: Mutex::default(),
                started: AtomicU64::new(0),
            }),
        }
    }

    /// The process-wide renderer, with the default limits. Every call
    /// answers a clone of the same one.
    pub fn shared() -> Self {
        static SHARED: OnceLock<Renderer> = OnceLock::new();
        SHARED
            .get_or_init(|| Renderer::new(RenderLimits::default()))
            .clone()
    }

    /// The limits this renderer holds to.
    pub fn limits(&self) -> RenderLimits {
        self.inner.limits
    }

    /// How many renders this renderer started. A request that waited for
    /// another's outcome started none.
    pub fn renders_started(&self) -> u64 {
        self.inner.started.load(Ordering::Relaxed)
    }

    /// Whether `other` is this renderer: the same permits.
    pub fn same(&self, other: &Renderer) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// The permits a render of `spec` takes: [`RenderLimits::avif_weight`]
    /// for AVIF, one for any other format.
    pub fn weight(&self, spec: VariantSpec) -> u32 {
        match spec.format() {
            Some(crate::VariantFormat::Avif) => self.inner.limits.avif_weight.max(1),
            _ => 1,
        }
    }

    /// The error of a source that failed to decode within the negative
    /// TTL: the same answer, and no read and no decode.
    ///
    /// # Errors
    /// [`ImageError::Codec`] with the first failure's reason.
    pub fn failed_before(&self, source: &[u8; 32]) -> Result<(), ImageError> {
        let failed = lock(&self.inner.failed);
        match failed.get(source) {
            Some((at, reason)) if at.elapsed() < NEGATIVE_TTL => {
                Err(ImageError::Codec(reason.clone()))
            }
            _ => Ok(()),
        }
    }

    fn remember_failure(&self, source: [u8; 32], reason: &str) {
        let mut failed = lock(&self.inner.failed);
        if failed.len() >= NEGATIVE_ENTRIES {
            failed.retain(|_, (at, _)| at.elapsed() < NEGATIVE_TTL);
            if failed.len() >= NEGATIVE_ENTRIES {
                failed.clear();
            }
        }
        failed.insert(source, (Instant::now(), reason.to_string()));
    }

    /// The permits a render of `spec` takes, within the render wait.
    /// Outside a runtime there is no clock, so it waits for as long as it
    /// takes. Take them before the source is read: a burst of requests
    /// that wait then holds no source bytes (D136).
    ///
    /// # Errors
    /// [`ImageError::Busy`] when they did not come free within
    /// [`RenderLimits::render_wait`].
    pub async fn permit(&self, spec: VariantSpec) -> Result<RenderPermit, ImageError> {
        self.permit_weighted(self.weight(spec)).await
    }

    async fn permit_weighted(&self, weight: u32) -> Result<RenderPermit, ImageError> {
        let weight = weight.min(self.inner.limits.max_renders);
        let permits = Arc::clone(&self.inner.permits);
        // The semaphore is never closed, so this is only a defence.
        let closed = |_| ImageError::Stopped;
        if let Ok(permit) = Arc::clone(&permits).try_acquire_many_owned(weight) {
            return Ok(RenderPermit(permit));
        }
        let turn = permits.acquire_many_owned(weight);
        if tokio::runtime::Handle::try_current().is_ok() {
            match tokio::time::timeout(self.inner.limits.render_wait, turn).await {
                Ok(permit) => permit.map(RenderPermit).map_err(closed),
                Err(_) => Err(ImageError::Busy {
                    retry_after: RETRY_AFTER,
                }),
            }
        } else {
            turn.await.map(RenderPermit).map_err(closed)
        }
    }

    /// Renders `source` on the blocking pool while `permit` is held, and
    /// counts the render. A source that fails to decode
    /// ([`ImageError::Codec`]) is remembered under `id` for ten minutes:
    /// [`Renderer::failed_before`] answers for it.
    ///
    /// # Errors
    /// See [`render`](crate::render::render).
    pub async fn render_under<S>(
        &self,
        permit: RenderPermit,
        id: [u8; 32],
        source: S,
        spec: VariantSpec,
        max_pixels: u64,
        max_output: u64,
    ) -> Result<Rendered, ImageError>
    where
        S: AsRef<[u8]> + Send + 'static,
    {
        self.inner.started.fetch_add(1, Ordering::Relaxed);
        let speed = self.inner.limits.avif_speed;
        let rendered = offload(move || {
            let _permit = permit;
            render_tuned(source.as_ref(), spec, max_pixels, max_output, speed)
        })
        .await;
        if let Err(ImageError::Codec(reason)) = &rendered {
            self.remember_failure(id, reason);
        }
        rendered
    }

    /// Runs `work` once for every caller that asks for the same `id` and
    /// `spec` while it runs, and answers its outcome to each, within
    /// [`RenderLimits::deadline`].
    ///
    /// Inside a Tokio runtime `work` runs on a task of its own, so a caller
    /// that stops waiting does not stop it. Outside one it runs in place,
    /// with no deadline. Flights of different outcome types never join.
    ///
    /// # Errors
    /// The error of `work`, or [`ImageError::Busy`] (through `E::from`)
    /// past the deadline, or [`ImageError::Stopped`] when `work` panicked.
    pub async fn flight<T, E, F>(&self, id: [u8; 32], spec: VariantSpec, work: F) -> Result<T, E>
    where
        T: Clone + Send + Sync + 'static,
        E: Clone + From<ImageError> + Send + Sync + 'static,
        F: Future<Output = Result<T, E>> + Send + 'static,
    {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return work.await;
        };
        let key = (TypeId::of::<Result<T, E>>(), id, spec);
        let outcome = {
            let mut flights = lock(&self.inner.flights);
            let waiting = flights
                .get(&key)
                .and_then(|flight| flight.downcast_ref::<Flight<T, E>>())
                .cloned();
            match waiting {
                Some(waiting) => waiting,
                None => {
                    let (done, outcome) = watch::channel(None);
                    flights.insert(key, Box::new(outcome.clone()));
                    let this = self.clone();
                    runtime.spawn(async move {
                        let result = work.await;
                        // The outcome first, then the entry out of the
                        // map: a request that comes between the two finds
                        // the outcome ready.
                        let _ = done.send(Some(result));
                        lock(&this.inner.flights).remove(&key);
                    });
                    outcome
                }
            }
        };
        match tokio::time::timeout(self.inner.limits.deadline, settled(outcome)).await {
            Ok(result) => result,
            Err(_) => Err(E::from(ImageError::Busy {
                retry_after: RETRY_AFTER,
            })),
        }
    }

    /// Every guard of D118 for a source in memory, such as an asset in the
    /// binary: the negative cache, one flight per (`id`, `spec`), the
    /// permits within the render wait, the deadline.
    ///
    /// # Errors
    /// See [`render`](crate::render::render) and [`Renderer::flight`].
    pub async fn render<S>(
        &self,
        id: [u8; 32],
        source: S,
        spec: VariantSpec,
        max_pixels: u64,
    ) -> Result<Rendered, ImageError>
    where
        S: AsRef<[u8]> + Send + 'static,
    {
        self.failed_before(&id)?;
        let this = self.clone();
        self.flight(id, spec, async move {
            let permit = this.permit(spec).await?;
            this.render_under(permit, id, source, spec, max_pixels, MAX_VARIANT_BYTES)
                .await
        })
        .await
    }

    /// Runs `work` on the blocking pool under `weight` permits, as a render
    /// does. For the tests of the permits.
    #[doc(hidden)]
    pub async fn run_weighted<T: Send + 'static>(
        &self,
        weight: u32,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, ImageError> {
        let permit = self.permit_weighted(weight).await?;
        offload(move || {
            let _permit = permit;
            Ok(work())
        })
        .await
    }
}

impl Default for Renderer {
    /// [`Renderer::shared`].
    fn default() -> Self {
        Self::shared()
    }
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer")
            .field("limits", &self.inner.limits)
            .finish_non_exhaustive()
    }
}

/// A flight's name: the type of its outcome, the source, the spec.
type FlightKey = (TypeId, [u8; 32], VariantSpec);

/// A flight in progress: its outcome, once it is there.
type Flight<T, E> = watch::Receiver<Option<Result<T, E>>>;

/// The outcome of a flight, once it is there.
async fn settled<T: Clone, E: Clone + From<ImageError>>(mut outcome: Flight<T, E>) -> Result<T, E> {
    match outcome.wait_for(Option::is_some).await {
        Ok(done) => done.clone().expect("waited for an outcome"),
        // The task ended without an outcome: a panic in the work.
        Err(_) => Err(E::from(ImageError::Stopped)),
    }
}

/// Runs blocking work on Tokio's blocking pool inside a runtime, and in
/// place outside one: a decode never holds a reactor thread.
async fn offload<T, F>(work: F) -> Result<T, ImageError>
where
    F: FnOnce() -> Result<T, ImageError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => runtime
            .spawn_blocking(work)
            .await
            .map_err(|_| ImageError::Stopped)?,
        Err(_) => work(),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
