//! Deriving an image variant, which is the only part of this crate that needs
//! a codec.
//!
//! Behind the `variants` feature, and §8.2 is the reason rather than taste:
//! "a feature that is off must mean the code is absent". `image` brings PNG,
//! JPEG, GIF and WebP decoders — a large parsing surface pointed straight at
//! bytes a stranger uploaded — and an application that stores invoices must
//! not link any of it. [`VariantSpec`] parses with the feature off,
//! [`Storage::get_variant`] serves a cached variant with the feature off, and
//! only the pixels are gated.
//!
//! # Decompression bombs: the cap is before the decode
//!
//! A fifty kilobyte PNG can declare 40 000 by 40 000. Decoded that is 6.4
//! gigabytes of RGBA, allocated before a single resize instruction runs, and
//! the request that did it cost the attacker one HTTP POST. So:
//!
//! 1. The media type is sniffed from the magic bytes. A non-image never
//!    reaches a decoder.
//! 2. The *header* is read for the declared dimensions and they are checked
//!    against [`MAX_SOURCE_DIM`] and
//!    [`MAX_SOURCE_PIXELS`]. This is a header
//!    parse; nothing is decoded.
//! 3. Only then is the image decoded, and `image`'s own [`Limits`] are set as
//!    well, so a file that lies in its header is stopped by the decoder's
//!    allocator budget instead.
//!
//! The requested size is capped separately and much earlier, at
//! [`VariantSpec::parse`](crate::spec::VariantSpec::parse).
//!
//! # Computed once
//!
//! [`derive_variant`] asks the store for the cached variant first and writes it back
//! after rendering. In one process, the [`Renderer`] renders a cold variant
//! once for every request that asks for it at the same time
//! ([`derive_variant_on`]: one flight per object and spec). Two instances
//! may both render it — there is no lock across them, because that lock is
//! a coordination service — but both produce the same bytes and the
//! backend's write is atomic, so a reader sees one or the other and never a
//! fragment.
//!
//! # Off the reactor, a few at a time, for a bounded time
//!
//! A decode of a large source and its resize take tens or hundreds of
//! milliseconds of CPU and up to [`MAX_DECODE_ALLOC`] bytes. The renderer
//! runs [`render`] on Tokio's blocking pool, so a request thread never waits
//! on it, under weighted permits ([`RenderLimits::max_renders`], 4): a
//! burst of cold thumbnails waits its turn instead of taking every blocking
//! thread and gigabytes of memory. A turn that does not come within
//! [`RenderLimits::render_wait`] (10 s) is [`StorageError::Busy`], a 503
//! with `Retry-After` on the routes, and so is a variant not ready by
//! [`RenderLimits::deadline`] (20 s); that render goes on and caches. A
//! source that failed to decode is not tried again for ten minutes.
//!
//! # What the result is encoded as
//!
//! The format the spec names, when it names one ([`VariantSpec::with_format`],
//! `&fmt=` on the routes). Otherwise JPEG at quality 82 when the source has no alpha channel, PNG when it has.
//! A variant is derived data and its format is ours to choose: a photograph
//! re-encoded as PNG is often larger than the original it was meant to make
//! cheaper, and a logo re-encoded as JPEG loses the transparency it was
//! uploaded for. An animated GIF yields a still first frame. A spec's
//! [quality](VariantSpec::with_quality) sets the JPEG quality.
//!
//! # Upright, with its colours, and nothing else (`docs/image-variants.md`)
//!
//! * The EXIF orientation is read before the decode and applied after it,
//!   so a portrait from a phone is a portrait thumbnail (D115).
//! * The ICC profile of the source goes into a JPEG, PNG or WebP variant,
//!   so a Display P3 photo keeps its colours (D116).
//! * No EXIF, XMP or comment reaches a variant: EXIF holds the GPS
//!   position and the camera serial (D116).
//! * An encoded variant past [`MAX_VARIANT_BYTES`] is an error and is not
//!   cached (D119).
//!
//! A change here that changes the bytes of a spec bumps
//! [`RENDER_REVISION`](crate::spec::RENDER_REVISION), which the stores
//! and the ETag carry in the cache name (D117).

use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader, Limits};
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

use crate::error::StorageError;
use crate::key::ObjectKey;
use crate::meta::ContentType;
use crate::spec::{CropAnchor, VariantFormat, VariantMode, VariantSpec};
use crate::storage::Storage;
use crate::{MAX_SOURCE_BYTES, MAX_SOURCE_DIM, MAX_SOURCE_PIXELS};

/// How many bytes the decoder may allocate: 256 MiB.
const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;

/// How many renders run at once, in this process, by default: the
/// permits of [`RenderLimits::default`]. Each may hold up to
/// [`MAX_DECODE_ALLOC`] bytes, so this also bounds the memory renders take.
pub const MAX_CONCURRENT_RENDERS: usize = 4;

/// The quality a derived JPEG is encoded at when the spec names none.
const JPEG_QUALITY: u8 = 82;

/// The largest encoded variant: 8 MiB (`docs/image-variants.md` D119).
/// Past it the render fails with [`StorageError::VariantTooLarge`] and
/// nothing is cached, so a 4096 x 4096 PNG of noise cannot fill a store.
pub const MAX_VARIANT_BYTES: u64 = 8 * 1024 * 1024;

/// The largest colour profile a variant carries. A real one is a few
/// kilobytes, a large LUT profile under one megabyte; a larger one is
/// dropped, so a source cannot make every variant of it heavy.
const MAX_ICC_BYTES: usize = 1024 * 1024;

/// A derived image and what to serve it as.
#[derive(Clone, Debug)]
pub struct Variant {
    /// The encoded image.
    pub bytes: Vec<u8>,
    /// `image/jpeg`, `image/png` or `image/webp`. Always inline-safe.
    pub content_type: ContentType,
}

/// Reads a variant from the cache, or renders it and caches it.
///
/// Takes `&dyn Storage` rather than a generic, which is both the proof that
/// the trait is object-safe and what lets an application hold one backend
/// behind an `Arc`.
///
/// # Errors
/// [`StorageError::NotFound`] when the object is not stored,
/// [`StorageError::NotAnImage`] when it is not one,
/// [`StorageError::ImageTooLarge`] when it declares more pixels than
/// [`MAX_SOURCE_PIXELS`], [`StorageError::TooLarge`] when the source is
/// larger than [`MAX_SOURCE_BYTES`] (read from its metadata, before a byte
/// of it), and [`StorageError::Image`] when a codec refused the work.
pub async fn derive_variant(
    store: &dyn Storage,
    key: &ObjectKey,
    spec: VariantSpec,
) -> Result<Variant, StorageError> {
    derive_variant_with(store, key, spec, MAX_SOURCE_PIXELS).await
}

/// [`derive_variant`], with a lower cap on the pixels a source may declare.
///
/// `max_pixels` above [`MAX_SOURCE_PIXELS`] is held to it: the decoder's
/// memory budget is sized for that cap. A variant already in the cache is
/// served whatever its source declared, because it was checked when it was
/// rendered.
///
/// # Errors
/// See [`derive_variant`].
pub async fn derive_variant_with(
    store: &dyn Storage,
    key: &ObjectKey,
    spec: VariantSpec,
    max_pixels: u64,
) -> Result<Variant, StorageError> {
    derive_capped(store, key, spec, max_pixels, MAX_VARIANT_BYTES).await
}

/// [`derive_variant_with`], with the output cap as a parameter.
pub(crate) async fn derive_capped(
    store: &dyn Storage,
    key: &ObjectKey,
    spec: VariantSpec,
    max_pixels: u64,
    max_output: u64,
) -> Result<Variant, StorageError> {
    Renderer::shared()
        .derive_borrowed(store, *key, spec, max_pixels, max_output)
        .await
}

/// [`derive_variant_with`] through `renderer`, with every guard of D118:
/// one render per variant in flight in the process, the permits within
/// the render wait, the negative cache, and the deadline. The store is
/// owned, so a render that outlives its request still caches.
///
/// # Errors
/// See [`derive_variant`], and [`StorageError::Busy`] when no permit came
/// free within the render wait, or the variant was not ready by the
/// deadline.
pub async fn derive_variant_on(
    renderer: &Renderer,
    store: Arc<dyn Storage>,
    key: &ObjectKey,
    spec: VariantSpec,
    max_pixels: u64,
) -> Result<Variant, StorageError> {
    renderer
        .derive(store, *key, spec, max_pixels, MAX_VARIANT_BYTES)
        .await
}

/// Renders a variant, with no store and no cache.
///
/// # Errors
/// See [`derive_variant`].
pub fn render(source: &[u8], spec: VariantSpec) -> Result<Variant, StorageError> {
    render_with(source, spec, MAX_SOURCE_PIXELS)
}

/// [`render`], with a lower cap on the pixels the source may declare. See
/// [`derive_variant_with`].
///
/// # Errors
/// See [`derive_variant`].
pub fn render_with(
    source: &[u8],
    spec: VariantSpec,
    max_pixels: u64,
) -> Result<Variant, StorageError> {
    render_capped(source, spec, max_pixels, MAX_VARIANT_BYTES)
}

/// [`render_with`], with the output cap as a parameter, so a test can
/// reach it with a small image.
pub(crate) fn render_capped(
    source: &[u8],
    spec: VariantSpec,
    max_pixels: u64,
    max_output: u64,
) -> Result<Variant, StorageError> {
    let max_pixels = max_pixels.min(MAX_SOURCE_PIXELS);
    let declared = ContentType::sniff(source).ok_or(StorageError::NotAnImage)?;
    if !declared.is_image() {
        return Err(StorageError::NotAnImage);
    }
    let failed = |e: image::ImageError| StorageError::Image(e.to_string());

    // Step one: the header only. Making the decoder parses the header and
    // stops; it does not decode a pixel, so a bomb is refused for the price
    // of reading a few dozen bytes.
    let mut decoder = ImageReader::new(Cursor::new(source))
        .with_guessed_format()
        .map_err(|e| StorageError::Image(e.to_string()))?
        .into_decoder()
        .map_err(failed)?;
    let (width, height) = decoder.dimensions();
    if width > MAX_SOURCE_DIM
        || height > MAX_SOURCE_DIM
        || u64::from(width) * u64::from(height) > max_pixels
    {
        return Err(StorageError::ImageTooLarge { width, height });
    }

    // Step two: the decoder's own budget, because a header can lie and a
    // truncated stream can claim to be small. `ImageReader::decode` checks
    // the buffer against the budget the same way.
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_DIM);
    limits.max_image_height = Some(MAX_SOURCE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    decoder.set_limits(limits.clone()).map_err(failed)?;
    limits.reserve(decoder.total_bytes()).map_err(failed)?;

    // The orientation and the colour profile, from the metadata, before the
    // pixels. A broken EXIF block is no orientation, and a broken profile
    // is no profile: neither is a reason to refuse the image.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let icc = decoder
        .icc_profile()
        .ok()
        .flatten()
        .filter(|icc| !icc.is_empty() && icc.len() <= MAX_ICC_BYTES);

    // Step three: decode (the first frame of an animation), then turn the
    // pixels upright, which may swap the width and the height (D115).
    let mut image = DynamicImage::from_decoder(decoder).map_err(failed)?;
    image.apply_orientation(orientation);

    let resized = resize(&image, spec);
    encode(&resized, spec, icc, max_output)
}

fn resize(image: &DynamicImage, spec: VariantSpec) -> DynamicImage {
    // Lanczos3 because a thumbnail is computed once and looked at many times,
    // so the extra milliseconds buy quality on every later request.
    const FILTER: FilterType = FilterType::Lanczos3;
    let (sw, sh) = (image.width().max(1), image.height().max(1));
    match spec.mode() {
        VariantMode::Fit => image.resize(spec.width(), spec.height(), FILTER),
        VariantMode::Scale => {
            let (w, h) = if spec.width() == 0 {
                let w = scale_dim(sw, spec.height(), sh);
                (w, spec.height())
            } else {
                let h = scale_dim(sh, spec.width(), sw);
                (spec.width(), h)
            };
            image.resize_exact(w, h, FILTER)
        }
        VariantMode::Crop(anchor) => {
            let (tw, th) = (spec.width(), spec.height());
            // Cover the target box on both axes, then take the window the
            // anchor asks for. `resize_to_fill` is exactly this with a centred
            // window, so the centre case defers to it.
            if anchor == CropAnchor::Centre {
                return image.resize_to_fill(tw, th, FILTER);
            }
            let scale = f64::from(tw) / f64::from(sw);
            let scale = scale.max(f64::from(th) / f64::from(sh));
            let cw = ((f64::from(sw) * scale).ceil() as u32).max(tw);
            let ch = ((f64::from(sh) * scale).ceil() as u32).max(th);
            let covered = image.resize_exact(cw, ch, FILTER);
            let x = (cw.saturating_sub(tw)) / 2;
            let y = match anchor {
                CropAnchor::Top => 0,
                CropAnchor::Bottom => ch.saturating_sub(th),
                CropAnchor::Centre => (ch.saturating_sub(th)) / 2,
            };
            covered.crop_imm(x, y, tw, th)
        }
    }
}

/// `source * target / other`, rounded, and never zero: a one pixel wide image
/// is still an image, a zero pixel wide one is a decoder error.
fn scale_dim(source: u32, target: u32, other: u32) -> u32 {
    let other = u64::from(other.max(1));
    let value = (u64::from(source) * u64::from(target) + other / 2) / other;
    (value.max(1).min(u64::from(MAX_SOURCE_DIM))) as u32
}

/// Encodes in the format the spec names, or JPEG for an opaque image and
/// PNG for one with alpha when it names none.
///
/// JPEG drops the alpha channel and takes the spec's quality (82 by
/// default). PNG and WebP are lossless, so they take no quality; WebP is
/// written from 8-bit RGB or RGBA, the two layouts its encoder takes.
///
/// The ICC profile of the source goes with the pixels (D116). Nothing
/// else does: no EXIF (it holds the GPS position and the camera serial),
/// no XMP, no comment. The encoders write none of it unless asked, and
/// this asks for none.
///
/// The bytes go to a writer that stops at `max_output`, so a variant past
/// the cap costs no more memory than the cap.
fn encode(
    image: &DynamicImage,
    spec: VariantSpec,
    icc: Option<Vec<u8>>,
    max_output: u64,
) -> Result<Variant, StorageError> {
    let format = spec.format().unwrap_or(if image.color().has_alpha() {
        VariantFormat::Png
    } else {
        VariantFormat::Jpeg
    });
    let mut out = Capped::new(max_output);
    let result = match format {
        VariantFormat::Jpeg => {
            let quality = spec.quality().map_or(JPEG_QUALITY, |q| q.get());
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
            with_icc(&mut encoder, icc);
            DynamicImage::ImageRgb8(image.to_rgb8()).write_with_encoder(encoder)
        }
        VariantFormat::Png => {
            let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
            with_icc(&mut encoder, icc);
            image.write_with_encoder(encoder)
        }
        VariantFormat::WebP => {
            let layout = if image.color().has_alpha() {
                DynamicImage::ImageRgba8(image.to_rgba8())
            } else {
                DynamicImage::ImageRgb8(image.to_rgb8())
            };
            let mut encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut out);
            with_icc(&mut encoder, icc);
            layout.write_with_encoder(encoder)
        }
    };
    if out.over {
        return Err(StorageError::VariantTooLarge { limit: max_output });
    }
    result.map_err(|e| StorageError::Image(e.to_string()))?;
    Ok(Variant {
        bytes: out.bytes,
        content_type: ContentType::parse(format.media_type()).expect("a literal media type"),
    })
}

/// Gives the encoder the source's colour profile. Each of the three takes
/// one, so the `Err` arm is for a later encoder that does not.
fn with_icc(encoder: &mut impl ImageEncoder, icc: Option<Vec<u8>>) {
    if let Some(icc) = icc {
        let _ = encoder.set_icc_profile(icc);
    }
}

/// A `Vec` that refuses to grow past a cap: the write that would cross it
/// fails, and `over` says why.
struct Capped {
    bytes: Vec<u8>,
    cap: u64,
    over: bool,
}

impl Capped {
    fn new(cap: u64) -> Self {
        Self {
            bytes: Vec::new(),
            cap,
            over: false,
        }
    }
}

impl std::io::Write for Capped {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.bytes.len() as u64 + buf.len() as u64 > self.cap {
            self.over = true;
            return Err(std::io::Error::other("the variant is past the output cap"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The renderer (`docs/image-variants.md` D118)
// ---------------------------------------------------------------------------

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
}

impl Default for RenderLimits {
    fn default() -> Self {
        Self {
            max_renders: MAX_CONCURRENT_RENDERS as u32,
            render_wait: DEFAULT_RENDER_WAIT,
            deadline: DEFAULT_RENDER_DEADLINE,
        }
    }
}

/// The renders of a process: weighted permits, a bounded wait, one render
/// per variant in flight, a short memory of sources that failed to
/// decode, and a deadline (`docs/image-variants.md` D118).
///
/// Shared by clone: every clone holds the same permits.
/// [`Renderer::shared`] is the process-wide one with the default limits;
/// the file routes take it unless [`RoutesConfig::renderer`] names
/// another. Give every set of routes of one process the same renderer, or
/// each brings its own permits.
///
/// [`RoutesConfig::renderer`]: crate::routes::RoutesConfig::renderer
///
/// Inside a Tokio runtime, a render runs on a task of its own, so a
/// request that stops waiting (its deadline, or a client that left) does
/// not stop it: it ends, caches its variant, and wakes every request that
/// waits for the same variant. Outside a runtime there is no task and no
/// clock: a render runs in place, under the permits, with no deadline.
#[derive(Clone)]
pub struct Renderer {
    inner: Arc<Shared>,
}

struct Shared {
    limits: RenderLimits,
    permits: Arc<Semaphore>,
    /// The renders in flight, by object and spec. A request for one of
    /// them waits for its outcome instead of rendering again.
    flights: Mutex<HashMap<(ObjectKey, VariantSpec), Flight>>,
    /// The sources that failed to decode, with when and why.
    failed: Mutex<HashMap<ObjectKey, (Instant, String)>>,
    /// How many renders started, for the tests.
    started: AtomicU64,
}

type Outcome = Result<Variant, StorageError>;

/// A render in flight: its outcome, once it is there.
type Flight = watch::Receiver<Option<Outcome>>;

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

    /// How many renders this renderer started. A render that waited for
    /// another's outcome is not one.
    pub fn renders_started(&self) -> u64 {
        self.inner.started.load(Ordering::Relaxed)
    }

    /// The permits a render of `spec` takes. Every format today takes one;
    /// the weight is there for an encoder that costs more (AVIF, phase 4).
    fn weight(&self, _spec: VariantSpec) -> u32 {
        1
    }

    /// The variant from the cache, or rendered once for every request that
    /// asks for it at the same time, and cached.
    pub(crate) async fn derive(
        &self,
        store: Arc<dyn Storage>,
        key: ObjectKey,
        spec: VariantSpec,
        max_pixels: u64,
        max_output: u64,
    ) -> Result<Variant, StorageError> {
        if let Some(variant) = cached(store.as_ref(), &key, spec).await? {
            return Ok(variant);
        }
        self.failed_before(&key)?;
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return self
                .render_and_cache(store.as_ref(), key, spec, max_pixels, max_output)
                .await;
        };
        let outcome = {
            let mut flights = lock(&self.inner.flights);
            match flights.get(&(key, spec)) {
                Some(waiting) => waiting.clone(),
                None => {
                    let (done, outcome) = watch::channel(None);
                    flights.insert((key, spec), outcome.clone());
                    let this = self.clone();
                    runtime.spawn(async move {
                        let result = this
                            .render_and_cache(store.as_ref(), key, spec, max_pixels, max_output)
                            .await;
                        // The outcome first, then the entry out of the
                        // map: a request that comes between the two finds
                        // the outcome ready.
                        let _ = done.send(Some(result));
                        lock(&this.inner.flights).remove(&(key, spec));
                    });
                    outcome
                }
            }
        };
        match tokio::time::timeout(self.inner.limits.deadline, settled(outcome)).await {
            Ok(result) => result,
            Err(_) => Err(StorageError::Busy {
                retry_after: RETRY_AFTER,
            }),
        }
    }

    /// [`Renderer::derive`] over a borrowed store: the permits, their wait
    /// and the negative cache, with no flight and no deadline, because a
    /// task cannot hold a borrowed store.
    pub(crate) async fn derive_borrowed(
        &self,
        store: &dyn Storage,
        key: ObjectKey,
        spec: VariantSpec,
        max_pixels: u64,
        max_output: u64,
    ) -> Result<Variant, StorageError> {
        if let Some(variant) = cached(store, &key, spec).await? {
            return Ok(variant);
        }
        self.failed_before(&key)?;
        self.render_and_cache(store, key, spec, max_pixels, max_output)
            .await
    }

    /// Reads the source, renders it under the permits, caches the result.
    async fn render_and_cache(
        &self,
        store: &dyn Storage,
        key: ObjectKey,
        spec: VariantSpec,
        max_pixels: u64,
        max_output: u64,
    ) -> Result<Variant, StorageError> {
        // A source is read whole to be decoded. With streamed uploads it
        // can be gigabytes, so its size is checked before a byte is read
        // (D85).
        let size = store.meta(&key).await?.size;
        if size > MAX_SOURCE_BYTES {
            return Err(StorageError::TooLarge {
                size,
                limit: MAX_SOURCE_BYTES,
            });
        }
        // The permits before the read: a burst of requests that wait holds
        // no source bytes.
        let permit = self.permit(self.weight(spec)).await?;
        let source = store.get(&key).await?;
        self.inner.started.fetch_add(1, Ordering::Relaxed);
        let rendered = crate::local::offload(move || {
            let _permit = permit;
            render_capped(&source, spec, max_pixels, max_output)
        })
        .await;
        let variant = match rendered {
            Ok(variant) => variant,
            Err(StorageError::Image(reason)) => {
                self.remember_failure(key, &reason);
                return Err(StorageError::Image(reason));
            }
            Err(e) => return Err(e),
        };
        // A variant that the store failed to keep is still the variant:
        // serve it, and the next request renders again (D118, §6).
        let _ = store.put_variant(&key, spec, &variant.bytes).await;
        Ok(variant)
    }

    /// `weight` permits, within the render wait. Outside a runtime there
    /// is no clock, so it waits for as long as it takes.
    async fn permit(&self, weight: u32) -> Result<OwnedSemaphorePermit, StorageError> {
        let weight = weight.min(self.inner.limits.max_renders);
        let permits = Arc::clone(&self.inner.permits);
        let closed = |_| StorageError::backend("the render permits are closed");
        if let Ok(permit) = Arc::clone(&permits).try_acquire_many_owned(weight) {
            return Ok(permit);
        }
        let turn = permits.acquire_many_owned(weight);
        if tokio::runtime::Handle::try_current().is_ok() {
            match tokio::time::timeout(self.inner.limits.render_wait, turn).await {
                Ok(permit) => permit.map_err(closed),
                Err(_) => Err(StorageError::Busy {
                    retry_after: RETRY_AFTER,
                }),
            }
        } else {
            turn.await.map_err(closed)
        }
    }

    /// Whether `other` is this renderer: the same permits.
    #[cfg(test)]
    pub(crate) fn is(&self, other: &Renderer) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Runs `work` on the blocking pool under `weight` permits, as a render
    /// does. For the tests of the permits.
    #[cfg(test)]
    pub(crate) async fn run_weighted<T: Send + 'static>(
        &self,
        weight: u32,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, StorageError> {
        let permit = self.permit(weight).await?;
        crate::local::offload(move || {
            let _permit = permit;
            Ok(work())
        })
        .await
    }

    /// The error of a source that failed to decode within the negative
    /// TTL: the same answer, and no read and no decode.
    fn failed_before(&self, key: &ObjectKey) -> Result<(), StorageError> {
        let failed = lock(&self.inner.failed);
        match failed.get(key) {
            Some((at, reason)) if at.elapsed() < NEGATIVE_TTL => {
                Err(StorageError::Image(reason.clone()))
            }
            _ => Ok(()),
        }
    }

    fn remember_failure(&self, key: ObjectKey, reason: &str) {
        let mut failed = lock(&self.inner.failed);
        if failed.len() >= NEGATIVE_ENTRIES {
            failed.retain(|_, (at, _)| at.elapsed() < NEGATIVE_TTL);
            if failed.len() >= NEGATIVE_ENTRIES {
                failed.clear();
            }
        }
        failed.insert(key, (Instant::now(), reason.to_string()));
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

/// The outcome of a flight, once it is there.
async fn settled(mut outcome: Flight) -> Outcome {
    match outcome.wait_for(Option::is_some).await {
        Ok(done) => done.clone().expect("waited for an outcome"),
        // The task ended without an outcome: a panic in the render.
        Err(_) => Err(StorageError::backend(
            "a render stopped before its end\n\
             help: this is a panic in the image code or a runtime shutting down; see the log above",
        )),
    }
}

/// The cached variant, typed by its own bytes.
async fn cached(
    store: &dyn Storage,
    key: &ObjectKey,
    spec: VariantSpec,
) -> Result<Option<Variant>, StorageError> {
    // The cached bytes are ours, so sniffing them is reading back what we
    // wrote rather than trusting a stranger.
    Ok(store.get_variant(key, spec).await?.map(|bytes| {
        let content_type = ContentType::sniff(&bytes).unwrap_or_else(ContentType::octet_stream);
        Variant {
            bytes,
            content_type,
        }
    }))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
