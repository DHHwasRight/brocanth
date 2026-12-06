#![doc = include_str!("../README.md")]
//!
//! # Shape
//!
//! [`spec`] parses a size, a format and a quality with no codec in the
//! tree. With the `codecs` feature, `render` turns source bytes into a
//! variant and `Renderer` bounds how many renders run at once, how long a
//! request waits for one, and renders each cold variant once for every
//! request that asks for it at the same time (`docs/image-variants.md`
//! D118).
//!
//! The crate knows no store (D108). `brocanth-storage` reads a stored
//! image and caches its variants through it, behind its `variants`
//! feature, and re-exports what it names at the paths it always had
//! (`brocanth_storage::VariantSpec`, `brocanth_storage::variants::*`).
//!
//! # Example
//!
//! ```
//! use brocanth_image::{VariantFormat, VariantSpec};
//!
//! let spec: VariantSpec = "300x200t".parse().unwrap();
//! let webp = spec.with_format(Some(VariantFormat::WebP));
//! assert_eq!(webp.to_string(), "300x200t.webp");
//! assert_eq!(webp.cache_name(), "r2_300x200t.webp");
//! assert!("0x0".parse::<VariantSpec>().is_err());
//! ```

#![forbid(unsafe_code)]

mod error;
pub mod preset;
pub mod spec;

#[cfg(feature = "codecs")]
pub mod render;
#[cfg(feature = "codecs")]
pub mod renderer;

pub use error::ImageError;
pub use preset::{Preset, Presets};
pub use spec::{
    CropAnchor, Quality, VariantFormat, VariantMode, VariantSpec, DEFAULT_THUMB_SIZES,
    MAX_VARIANT_DIM, RENDER_REVISION,
};

#[cfg(feature = "codecs")]
pub use render::{render, render_capped, render_tuned, render_with, Rendered};
#[cfg(feature = "codecs")]
pub use renderer::{RenderLimits, RenderPermit, Renderer};

/// The largest width or height a *source* image may declare before this
/// crate refuses to decode it.
///
/// Checked against the image header, not against the decoded result. Here
/// and not in `render`, so the number is documented, and enforceable by
/// a caller, in a build with no image codecs in it.
pub const MAX_SOURCE_DIM: u32 = 20_000;

/// The largest pixel count a *source* image may declare: fifty megapixels.
///
/// A fifty kilobyte PNG can declare 40 000 by 40 000, which decodes to 6.4
/// gigabytes. The declaration is refused from the header, before the decoder
/// is reached. Above fifty megapixels, serving a thumbnail is not the job the
/// application thought it was doing.
pub const MAX_SOURCE_PIXELS: u64 = 50_000_000;

/// The largest encoded variant: 8 MiB (`docs/image-variants.md` D119).
/// Past it a render fails with [`ImageError::VariantTooLarge`] and nothing
/// is cached, so a 4096 x 4096 PNG of noise cannot fill a store.
pub const MAX_VARIANT_BYTES: u64 = 8 * 1024 * 1024;

/// Whether this build encodes AVIF: the `avif` feature, which links
/// `ravif` and `rav1e` (pure Rust, no assembly, no thread pool). A preset
/// or a route that names `avif` without it fails at start (D141).
pub const AVIF_ENCODER: bool = cfg!(feature = "avif");

/// Whether `bytes` start as an image this crate decodes: PNG, JPEG, GIF or
/// WebP, by their magic bytes. Not AVIF: its decoder is C (`dav1d`), so an
/// AVIF file stays a file and is never a source (D128).
pub fn is_source(bytes: &[u8]) -> bool {
    let starts = |magic: &[u8]| bytes.len() >= magic.len() && &bytes[..magic.len()] == magic;
    starts(b"\x89PNG\r\n\x1a\n")
        || starts(b"\xff\xd8\xff")
        || starts(b"GIF87a")
        || starts(b"GIF89a")
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}
