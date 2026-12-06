//! The pixels: sniff, header check, decode, orient, resize, encode.
//!
//! Behind the `codecs` feature, and §8.2 is the reason rather than taste:
//! "a feature that is off must mean the code is absent". `image` brings
//! PNG, JPEG, GIF and WebP decoders, a large parsing surface pointed
//! straight at bytes a stranger uploaded, and an application that renders
//! no image must not link any of it. [`VariantSpec`] parses with the
//! feature off; only the pixels are gated.
//!
//! # Decompression bombs: the cap is before the decode
//!
//! A fifty kilobyte PNG can declare 40 000 by 40 000. Decoded that is 6.4
//! gigabytes of RGBA, allocated before a single resize instruction runs.
//! So:
//!
//! 1. The media type is sniffed from the magic bytes. A non-image never
//!    reaches a decoder.
//! 2. The *header* is read for the declared dimensions and they are checked
//!    against [`MAX_SOURCE_DIM`] and [`MAX_SOURCE_PIXELS`]. This is a header
//!    parse; nothing is decoded.
//! 3. Only then is the image decoded, and `image`'s own [`Limits`] are set
//!    as well, so a file that lies in its header is stopped by the decoder's
//!    allocator budget instead.
//!
//! The requested size is capped separately and much earlier, at
//! [`VariantSpec::parse`].
//!
//! # What the result is encoded as
//!
//! The format the spec names, when it names one
//! ([`VariantSpec::with_format`]). Otherwise JPEG at quality 82 when the
//! source has no alpha channel, PNG when it has. A photograph re-encoded as
//! PNG is often larger than the original it was meant to make cheaper, and
//! a logo re-encoded as JPEG loses the transparency it was uploaded for. An
//! animated GIF yields a still first frame. A spec's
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
//! * An encoded variant past [`MAX_VARIANT_BYTES`] is an error (D119).
//!
//! A change here that changes the bytes of a spec bumps
//! [`RENDER_REVISION`](crate::spec::RENDER_REVISION), which the stores and
//! the ETag carry in the cache name (D117).

use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader, Limits};
use std::io::Cursor;

use crate::spec::{CropAnchor, VariantFormat, VariantMode, VariantSpec};
use crate::{ImageError, MAX_SOURCE_DIM, MAX_SOURCE_PIXELS, MAX_VARIANT_BYTES};

/// How many bytes the decoder may allocate: 256 MiB.
pub const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;

/// The quality a derived JPEG is encoded at when the spec names none.
const JPEG_QUALITY: u8 = 82;

/// The quality a derived AVIF is encoded at when the spec names none
/// (`docs/image-variants.md` D114): 82 is too high for AVIF.
pub const AVIF_QUALITY: u8 = 60;

/// The AVIF encoder's speed by default: 8, of 1 (slow, small) to 10 (fast).
/// `[image] avif_speed` sets it ([`RenderLimits::avif_speed`]).
///
/// [`RenderLimits::avif_speed`]: crate::renderer::RenderLimits::avif_speed
pub const DEFAULT_AVIF_SPEED: u8 = 8;

/// The largest colour profile a variant carries. A real one is a few
/// kilobytes, a large LUT profile under one megabyte; a larger one is
/// dropped, so a source cannot make every variant of it heavy.
const MAX_ICC_BYTES: usize = 1024 * 1024;

/// An encoded variant and the format it is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rendered {
    /// The encoded image.
    pub bytes: Vec<u8>,
    /// What the bytes are: [`VariantFormat::media_type`] is the type to
    /// serve them as. Always safe to show inline.
    pub format: VariantFormat,
}

/// Renders a variant, with no permit and no cache: for tests, jobs and a
/// caller that bounds its own renders.
///
/// # Errors
/// [`ImageError::NotAnImage`] when the source is not PNG, JPEG, GIF or
/// WebP, [`ImageError::ImageTooLarge`] when it declares more pixels than
/// [`MAX_SOURCE_PIXELS`], [`ImageError::VariantTooLarge`] past
/// [`MAX_VARIANT_BYTES`], and [`ImageError::Codec`] when a codec refused
/// the work.
pub fn render(source: &[u8], spec: VariantSpec) -> Result<Rendered, ImageError> {
    render_with(source, spec, MAX_SOURCE_PIXELS)
}

/// [`render`], with a lower cap on the pixels the source may declare.
/// `max_pixels` above [`MAX_SOURCE_PIXELS`] is held to it: the decoder's
/// memory budget is sized for that cap.
///
/// # Errors
/// See [`render`].
pub fn render_with(
    source: &[u8],
    spec: VariantSpec,
    max_pixels: u64,
) -> Result<Rendered, ImageError> {
    render_capped(source, spec, max_pixels, MAX_VARIANT_BYTES)
}

/// [`render_with`], with the output cap as a parameter, so a test can
/// reach it with a small image.
///
/// # Errors
/// See [`render`].
pub fn render_capped(
    source: &[u8],
    spec: VariantSpec,
    max_pixels: u64,
    max_output: u64,
) -> Result<Rendered, ImageError> {
    render_tuned(source, spec, max_pixels, max_output, DEFAULT_AVIF_SPEED)
}

/// [`render_capped`], with the AVIF encoder's speed, 1 (slow, small) to 10
/// (fast). The renderer passes [`RenderLimits::avif_speed`]. A speed
/// changes the bytes, not the pixels a browser shows, so it is not in the
/// cache name.
///
/// [`RenderLimits::avif_speed`]: crate::renderer::RenderLimits::avif_speed
///
/// # Errors
/// See [`render`].
pub fn render_tuned(
    source: &[u8],
    spec: VariantSpec,
    max_pixels: u64,
    max_output: u64,
    avif_speed: u8,
) -> Result<Rendered, ImageError> {
    let max_pixels = max_pixels.min(MAX_SOURCE_PIXELS);
    if !crate::is_source(source) {
        return Err(ImageError::NotAnImage);
    }
    let failed = |e: image::ImageError| ImageError::Codec(e.to_string());

    // Step one: the header only. Making the decoder parses the header and
    // stops; it does not decode a pixel, so a bomb is refused for the price
    // of reading a few dozen bytes.
    let mut decoder = ImageReader::new(Cursor::new(source))
        .with_guessed_format()
        .map_err(|e| ImageError::Codec(e.to_string()))?
        .into_decoder()
        .map_err(failed)?;
    let (width, height) = decoder.dimensions();
    if width > MAX_SOURCE_DIM
        || height > MAX_SOURCE_DIM
        || u64::from(width) * u64::from(height) > max_pixels
    {
        return Err(ImageError::ImageTooLarge { width, height });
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
    encode(&resized, spec, icc, max_output, avif_speed)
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
/// default). AVIF takes the spec's quality (60 by default) and keeps the
/// alpha channel. PNG and WebP are lossless, so they take no quality; WebP
/// and AVIF are written from 8-bit RGB or RGBA.
///
/// The ICC profile of the source goes with the pixels of a JPEG, PNG or
/// WebP (D116). Nothing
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
    avif_speed: u8,
) -> Result<Rendered, ImageError> {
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
        VariantFormat::Avif => encode_avif(image, spec, &mut out, avif_speed),
    };
    if out.over {
        return Err(ImageError::VariantTooLarge { limit: max_output });
    }
    result.map_err(|e| ImageError::Codec(e.to_string()))?;
    Ok(Rendered {
        bytes: out.bytes,
        format,
    })
}

/// AVIF through `ravif`, from 8-bit RGB or RGBA. No colour profile: the
/// encoder has no setter for one (D116). Single-threaded: no `rayon`.
#[cfg(feature = "avif")]
fn encode_avif(
    image: &DynamicImage,
    spec: VariantSpec,
    out: &mut Capped,
    speed: u8,
) -> image::ImageResult<()> {
    let quality = spec.quality().map_or(AVIF_QUALITY, |q| q.get());
    let encoder =
        image::codecs::avif::AvifEncoder::new_with_speed_quality(out, speed.clamp(1, 10), quality);
    let layout = if image.color().has_alpha() {
        DynamicImage::ImageRgba8(image.to_rgba8())
    } else {
        DynamicImage::ImageRgb8(image.to_rgb8())
    };
    layout.write_with_encoder(encoder)
}

/// No AVIF encoder in this build: a route or a preset refuses `avif` at
/// start, so this answers only a caller that renders by hand.
#[cfg(not(feature = "avif"))]
fn encode_avif(
    _image: &DynamicImage,
    _spec: VariantSpec,
    _out: &mut Capped,
    _speed: u8,
) -> image::ImageResult<()> {
    Err(image::ImageError::Unsupported(
        image::error::UnsupportedError::from_format_and_kind(
            image::error::ImageFormatHint::Name("avif".to_string()),
            image::error::UnsupportedErrorKind::Format(image::error::ImageFormatHint::Name(
                "avif: this build has no AVIF encoder; help: add the image-avif module".to_string(),
            )),
        ),
    ))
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
