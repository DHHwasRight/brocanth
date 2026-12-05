//! The upload's body, read as it arrives (`docs/object-storage.md` D81 to
//! D83).
//!
//! [`Incoming`] is the request stream and a [`Reader`] over it. The CSRF
//! lift reads it up to the first file part and leaves it in the request
//! for the upload hook ([`Lifted`]). The upload hook moves it into a
//! [`FileBody`], the stream a store puts, and takes it back when the file
//! ends, to read the fields after the file.

use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use brocanth::plugin_body::{BodyError, RequestBody, RequestStream};
use brocanth::plugin_hooks::Request;
use brocanth_input::multipart::{Event, Fault, FileHead, Limits, Reader};
use bytes::Bytes;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::error::StorageError;

/// The text fields of one upload form, all of them: 64 KiB. A form sends a
/// token, a `return_to` and a few more; a file goes in a file input.
pub(super) const FIELD_BYTES: usize = 64 * 1024;

/// Why an upload's body stopped before its end.
#[derive(Clone, Debug)]
pub(super) enum Stop {
    /// The transport: past the plan, idle, too slow, or broken off.
    Body(BodyError),
    /// The multipart grammar or one of its limits.
    Form(Fault),
    /// The text fields passed [`FIELD_BYTES`].
    Fields,
}

impl Stop {
    /// The status and the message, with a `help:` line.
    pub(super) fn said(&self) -> (u16, String) {
        match self {
            Self::Body(e) => (e.status(), e.to_string()),
            Self::Form(Fault::FileTooLarge { limit, .. }) => (
                413,
                format!(
                    "the file is over the limit of {limit} bytes\n\
                     help: send a smaller file, or raise `max_bytes` under [storage_routes]"
                ),
            ),
            Self::Form(Fault::BodyTooLarge { limit, .. }) => (
                413,
                format!(
                    "the form is over {limit} bytes: the file's limit and 64 KiB for the fields\n\
                     help: send a smaller file, or raise `max_bytes` under [storage_routes]"
                ),
            ),
            Self::Form(fault) => (fault.status(), fault.to_string()),
            Self::Fields => (
                413,
                "the form's text fields are over 64 KiB in all\n\
                 help: send shorter fields; a file goes in a file input"
                    .to_string(),
            ),
        }
    }
}

/// One thing the body held, owned.
pub(super) enum Part {
    /// A text field, kept in [`Incoming::field`].
    Field,
    /// A file part starts.
    File(FileHead),
    /// Bytes of the current file.
    Bytes(Bytes),
    /// The current file ended.
    FileEnd,
    /// The closing boundary.
    End,
}

/// The body of one upload: the stream and the reader over it, the text
/// fields read so far, and a file part the lift stopped at.
pub(super) struct Incoming {
    stream: Box<dyn RequestStream>,
    reader: Reader,
    fields: Vec<(String, String)>,
    field_bytes: usize,
    /// The file part the lift stopped at: the next part.
    pending: Option<FileHead>,
    /// The first stop: every later read answers it again.
    stopped: Option<Stop>,
    /// The stream ended and the reader knows it.
    closed: bool,
    /// The closing boundary came.
    done: bool,
}

impl Incoming {
    /// The body of `request` under `boundary` and `limits`: its stream,
    /// or its collected body as one chunk.
    ///
    /// The reader comes first, so a bad boundary takes nothing from the
    /// request.
    pub(super) fn of(request: &Request, boundary: &str, limits: Limits) -> Result<Self, Fault> {
        let reader = Reader::new(boundary, limits)?;
        let stream =
            RequestBody::take(request).unwrap_or_else(|| RequestBody::once(request.body().clone()));
        Ok(Self {
            stream,
            reader,
            fields: Vec::new(),
            field_bytes: 0,
            pending: None,
            stopped: None,
            closed: false,
            done: false,
        })
    }

    /// The first text field called `name`.
    pub(super) fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Puts back the file part the lift read, so the upload reads it next.
    pub(super) fn hold(&mut self, head: FileHead) {
        self.pending = Some(head);
    }

    /// The next part.
    pub(super) async fn next(&mut self) -> Result<Part, Stop> {
        std::future::poll_fn(|cx| self.poll_part(cx)).await
    }

    fn stop(&mut self, stop: Stop) -> Poll<Result<Part, Stop>> {
        self.stopped = Some(stop.clone());
        Poll::Ready(Err(stop))
    }

    fn poll_part(&mut self, cx: &mut Context<'_>) -> Poll<Result<Part, Stop>> {
        if let Some(stop) = &self.stopped {
            return Poll::Ready(Err(stop.clone()));
        }
        if self.done {
            return Poll::Ready(Ok(Part::End));
        }
        if let Some(head) = self.pending.take() {
            return Poll::Ready(Ok(Part::File(head)));
        }
        loop {
            let event = match self.reader.next() {
                Ok(Some(event)) => event,
                // Closed and still nothing: the reader answers a fault
                // for a body that stops early, so this is past the end.
                Ok(None) if self.closed => {
                    self.done = true;
                    return Poll::Ready(Ok(Part::End));
                }
                Ok(None) => {
                    match self.stream.poll_chunk(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Some(Ok(chunk))) => self.reader.push(&chunk),
                        Poll::Ready(None) => {
                            self.reader.close();
                            self.closed = true;
                        }
                        Poll::Ready(Some(Err(e))) => return self.stop(Stop::Body(e)),
                    }
                    continue;
                }
                Err(fault) => return self.stop(Stop::Form(fault)),
            };
            let part = match event {
                Event::Field { name, value } => {
                    self.field_bytes += name.len() + value.len();
                    if self.field_bytes > FIELD_BYTES {
                        return self.stop(Stop::Fields);
                    }
                    self.fields.push((name, value));
                    Part::Field
                }
                Event::File(head) => Part::File(head),
                // One copy: the reader lends its own buffer until the next
                // call, and the store keeps the chunk past it.
                Event::Bytes(bytes) => Part::Bytes(Bytes::copy_from_slice(bytes)),
                Event::FileEnd => Part::FileEnd,
                Event::End => {
                    self.done = true;
                    Part::End
                }
            };
            return Poll::Ready(Ok(part));
        }
    }
}

/// The body the lift read up to the first file part, left in the request
/// for the upload hook (D83). The request is read once, so the upload
/// goes on from where the lift stopped.
#[derive(Clone)]
pub(super) struct Lifted(Arc<Mutex<Option<Incoming>>>);

impl Lifted {
    pub(super) fn new(incoming: Incoming) -> Self {
        Self(Arc::new(Mutex::new(Some(incoming))))
    }

    /// The body the lift left, once.
    pub(super) fn take(request: &Request) -> Option<Incoming> {
        request
            .extensions()
            .get::<Lifted>()?
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// How the file's stream ended, for the upload hook.
pub(super) enum Outcome {
    /// The file part ended: every byte went to the store.
    Ended,
    /// The body stopped inside the file.
    Stopped(Stop),
    /// The store dropped the stream before the file ended: its own limit,
    /// or its own error.
    Dropped,
}

/// The body, given back when the file's stream ends or drops.
pub(super) struct Handback {
    pub(super) incoming: Incoming,
    pub(super) outcome: Outcome,
}

/// Where a [`FileBody`] leaves the body for the upload hook.
pub(super) type Back = Arc<Mutex<Option<Handback>>>;

/// The bytes of one file part, as the stream a store puts. It ends at the
/// file's end and gives the body back, so the fields after the file are
/// still read (`return_to` may come last).
pub(super) struct FileBody {
    incoming: Option<Incoming>,
    first: Option<Bytes>,
    back: Back,
}

impl FileBody {
    /// The file part after `first`, its first bytes.
    pub(super) fn new(incoming: Incoming, first: Bytes, back: Back) -> Self {
        Self {
            incoming: Some(incoming),
            first: Some(first),
            back,
        }
    }

    fn hand_back(&mut self, outcome: Outcome) {
        if let Some(incoming) = self.incoming.take() {
            *self.back.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(Handback { incoming, outcome });
        }
    }
}

impl futures_core::Stream for FileBody {
    type Item = Result<Bytes, StorageError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if let Some(first) = this.first.take() {
            return Poll::Ready(Some(Ok(first)));
        }
        let Some(incoming) = this.incoming.as_mut() else {
            return Poll::Ready(None);
        };
        match incoming.poll_part(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(Part::Bytes(bytes))) => Poll::Ready(Some(Ok(bytes))),
            // Inside a file only bytes and its end come.
            Poll::Ready(Ok(_)) => {
                this.hand_back(Outcome::Ended);
                Poll::Ready(None)
            }
            Poll::Ready(Err(stop)) => {
                let (_, said) = stop.said();
                this.hand_back(Outcome::Stopped(stop));
                Poll::Ready(Some(Err(StorageError::backend(format!(
                    "the upload's body stopped: {said}"
                )))))
            }
        }
    }
}

impl Drop for FileBody {
    fn drop(&mut self) {
        self.hand_back(Outcome::Dropped);
    }
}

/// The default of [`UploadSlots`]: eight uploads in flight
/// (`docs/object-storage.md` §13.10). Eight cloud puts hold about
/// 8 × 15 MiB of parts.
pub const DEFAULT_MAX_CONCURRENT_UPLOADS: usize = 8;

/// How long an upload waits for a slot by default before it is a `503`:
/// 30 seconds, the idle timeout of its body.
pub const DEFAULT_SLOT_WAIT: Duration = Duration::from_secs(30);

/// The uploads in flight at once, shared by every route that holds a clone
/// (D80). An upload takes a slot before it reads its first byte, so a
/// waiting upload reads nothing and TCP holds its client back.
///
/// A clone is the same slots: the routes of every named store share the
/// default store's, so the bound is the process's.
#[derive(Clone)]
pub struct UploadSlots {
    turns: Arc<Semaphore>,
    size: usize,
    wait: Duration,
}

impl UploadSlots {
    /// `size` slots, with [`DEFAULT_SLOT_WAIT`].
    pub fn new(size: usize) -> Self {
        Self {
            turns: Arc::new(Semaphore::new(size)),
            size,
            wait: DEFAULT_SLOT_WAIT,
        }
    }

    /// How long an upload waits for a slot before it is a `503`.
    #[must_use]
    pub fn wait(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
    }

    /// How many uploads may be in flight.
    pub fn size(&self) -> usize {
        self.size
    }

    /// How many slots are free now.
    pub fn free(&self) -> usize {
        self.turns.available_permits()
    }

    /// See [`UploadSlots::wait`].
    pub fn wait_time(&self) -> Duration {
        self.wait
    }

    /// A slot, held until the permit drops; `None` when none came free in
    /// time. Outside a Tokio runtime there is no timer, so it waits for
    /// as long as it takes.
    pub(super) async fn take(&self) -> Option<OwnedSemaphorePermit> {
        if let Ok(permit) = Arc::clone(&self.turns).try_acquire_owned() {
            return Some(permit);
        }
        let turn = Arc::clone(&self.turns).acquire_owned();
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::time::timeout(self.wait, turn).await.ok()?.ok()
        } else {
            turn.await.ok()
        }
    }
}

impl Default for UploadSlots {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CONCURRENT_UPLOADS)
    }
}

impl std::fmt::Debug for UploadSlots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploadSlots")
            .field("size", &self.size)
            .field("free", &self.free())
            .field("wait", &self.wait)
            .finish()
    }
}
