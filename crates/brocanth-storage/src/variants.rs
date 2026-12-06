//! Deriving an image variant of a stored object: read from the cache, or
//! rendered by `brocanth-image` and cached in the object's store.
//!
//! The pixels and the renderer live in `brocanth-image`, which knows no
//! store (`docs/image-variants.md` D108); this module reads the source,
//! caches the result, and re-exports what callers name at the paths they
//! always had.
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
//!    against [`MAX_SOURCE_DIM`](crate::MAX_SOURCE_DIM) and
//!    [`MAX_SOURCE_PIXELS`]. This is a header
//!    parse; nothing is decoded.
//! 3. Only then is the image decoded, and `image`'s own `Limits` are set as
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
//! milliseconds of CPU and up to [`MAX_DECODE_ALLOC`](brocanth_image::render::MAX_DECODE_ALLOC) bytes. The renderer
//! runs the render on Tokio's blocking pool, so a request thread never waits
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

use std::sync::Arc;

use crate::error::StorageError;
use crate::key::ObjectKey;
use crate::meta::ContentType;
use crate::spec::VariantSpec;
use crate::storage::Storage;
use crate::{MAX_SOURCE_BYTES, MAX_SOURCE_PIXELS};

pub use brocanth_image::render::{AVIF_QUALITY, DEFAULT_AVIF_SPEED};
pub use brocanth_image::renderer::{
    RenderLimits, DEFAULT_AVIF_WEIGHT, DEFAULT_RENDER_DEADLINE, DEFAULT_RENDER_WAIT,
    MAX_CONCURRENT_RENDERS, RETRY_AFTER,
};
pub use brocanth_image::MAX_VARIANT_BYTES;

/// A derived image and what to serve it as.
#[derive(Clone, Debug)]
pub struct Variant {
    /// The encoded image.
    pub bytes: Vec<u8>,
    /// `image/jpeg`, `image/png`, `image/webp` or `image/avif`. Always
    /// inline-safe.
    pub content_type: ContentType,
}

impl From<brocanth_image::Rendered> for Variant {
    fn from(rendered: brocanth_image::Rendered) -> Self {
        Self {
            content_type: ContentType::parse(rendered.format.media_type())
                .expect("a literal media type"),
            bytes: rendered.bytes,
        }
    }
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
    Ok(brocanth_image::render_capped(source, spec, max_pixels, max_output)?.into())
}

/// The renders of a process, with what a store adds: read the source,
/// cache the variant (`docs/image-variants.md` D118, D137).
///
/// A handle on a [`brocanth_image::Renderer`]: every clone, and the image
/// renderer it came from ([`Renderer::image`], `From`), holds the same
/// permits (D139). [`Renderer::shared`] is the process-wide one with the
/// default limits; the file routes take it unless
/// [`RoutesConfig::renderer`] names another. Give every set of routes of
/// one process the same renderer, or each brings its own permits.
///
/// [`RoutesConfig::renderer`]: crate::routes::RoutesConfig::renderer
///
/// Inside a Tokio runtime, a render runs on a task of its own, so a
/// request that stops waiting (its deadline, or a client that left) does
/// not stop it: it ends, caches its variant, and wakes every request that
/// waits for the same variant. Outside a runtime there is no task and no
/// clock: a render runs in place, under the permits, with no deadline.
#[derive(Clone, Default)]
pub struct Renderer(brocanth_image::Renderer);

impl Renderer {
    /// A renderer with its own permits.
    pub fn new(limits: RenderLimits) -> Self {
        Self(brocanth_image::Renderer::new(limits))
    }

    /// The process-wide renderer, with the default limits. Every call
    /// answers a clone of the same one: the same as
    /// [`brocanth_image::Renderer::shared`].
    pub fn shared() -> Self {
        Self(brocanth_image::Renderer::shared())
    }

    /// The limits this renderer holds to.
    pub fn limits(&self) -> RenderLimits {
        self.0.limits()
    }

    /// How many renders this renderer started. A render that waited for
    /// another's outcome is not one.
    pub fn renders_started(&self) -> u64 {
        self.0.renders_started()
    }

    /// The image renderer under this handle, with the same permits: for a
    /// render with no store, such as an asset image.
    pub fn image(&self) -> &brocanth_image::Renderer {
        &self.0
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
        self.0.failed_before(key.as_bytes())?;
        let this = self.clone();
        self.0
            .flight(*key.as_bytes(), spec, async move {
                this.render_and_cache(store.as_ref(), key, spec, max_pixels, max_output)
                    .await
            })
            .await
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
        self.0.failed_before(key.as_bytes())?;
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
        let permit = self.0.permit(spec).await?;
        let source = store.get(&key).await?;
        let variant: Variant = self
            .0
            .render_under(
                permit,
                *key.as_bytes(),
                source,
                spec,
                max_pixels,
                max_output,
            )
            .await?
            .into();
        // A variant that the store failed to keep is still the variant:
        // serve it, and the next request renders again (D118, §6).
        let _ = store.put_variant(&key, spec, &variant.bytes).await;
        Ok(variant)
    }

    /// Whether `other` is this renderer: the same permits.
    #[cfg(test)]
    pub(crate) fn is(&self, other: &Renderer) -> bool {
        self.0.same(&other.0)
    }

    /// Runs `work` on the blocking pool under `weight` permits, as a render
    /// does. For the tests of the permits.
    #[cfg(test)]
    pub(crate) async fn run_weighted<T: Send + 'static>(
        &self,
        weight: u32,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, StorageError> {
        Ok(self.0.run_weighted(weight, work).await?)
    }
}

impl From<brocanth_image::Renderer> for Renderer {
    /// A handle with the same permits.
    fn from(renderer: brocanth_image::Renderer) -> Self {
        Self(renderer)
    }
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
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
