//! What a spec, a render or the renderer can fail with.

/// Everything this crate can fail with.
///
/// Each message is the one `brocanth_storage::StorageError` printed for the
/// same case before the split (`docs/image-variants.md` D139), and
/// `StorageError` converts from this one variant for variant, so a route
/// answers the same status for the same failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ImageError {
    /// The text is not a size specification, a format or a quality. The
    /// reason is a fixed string, so nothing a client sent reaches a log
    /// through here.
    #[error(
        "that is not a size specification: {0}\n\
         help: write it as `300x200`, with `t`, `b` or `f` after it for a crop or a fit, \
         or `300x0` to scale"
    )]
    InvalidSpec(&'static str),

    /// The bytes are not an image this crate decodes: PNG, JPEG, GIF or
    /// WebP.
    #[error("the object is not an image")]
    NotAnImage,

    /// The image declares more pixels than this crate will decode. Raised
    /// from the header, before any decoding.
    #[error(
        "the image declares {width}x{height}, which is past the decode limit\n\
         help: upload a smaller image; the limit is `MAX_SOURCE_DIM` per side and \
         `MAX_SOURCE_PIXELS` in all"
    )]
    ImageTooLarge {
        /// Declared width, from the header.
        width: u32,
        /// Declared height, from the header.
        height: u32,
    },

    /// The image could not be decoded, resized or re-encoded.
    #[error("the image could not be processed: {0}")]
    Codec(String),

    /// No render permit came free within the render wait, or the variant
    /// was not ready by the deadline (`docs/image-variants.md` D118).
    #[error(
        "every image render is taken, so this one did not start or end in time\n\
         help: try again in {} seconds",
        retry_after.as_secs()
    )]
    Busy {
        /// How long to wait before the same request: `Retry-After`.
        retry_after: std::time::Duration,
    },

    /// The encoded variant is past the output cap, so it is not cached
    /// (`docs/image-variants.md` D119).
    #[error(
        "the variant encodes to more than {limit} bytes, past the output cap\n\
         help: ask for a smaller size, or a lossy format (jpeg) for a photograph"
    )]
    VariantTooLarge {
        /// The cap, in bytes.
        limit: u64,
    },

    /// A render ended with no outcome: its task panicked, or the runtime
    /// is shutting down. A failure of this process, not of the image.
    #[error(
        "a render stopped before its end\n\
         help: this is a panic in the image code or a runtime shutting down; see the log above"
    )]
    Stopped,
}
