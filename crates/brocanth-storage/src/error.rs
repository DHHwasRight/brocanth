//! One error type, and a deliberate shortage of variants where a variant would
//! answer a question the caller is not allowed to ask.

/// Everything this crate can fail with.
///
/// Note what is *not* here. There is no `Expired`, no `Forged` and no
/// `Malformed` for a file token: all three are [`StorageError::InvalidToken`],
/// because the holder of a bad token is entitled to none of those three facts
/// and the difference between them is exactly what an attacker probes for.
/// [`brocanth-auth`'s `AuthError`](https://docs.rs/brocanth-auth) makes the
/// same cut for the same reason.
#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StorageError {
    /// Nothing is stored at that address.
    #[error("no object is stored at that address")]
    NotFound,

    /// The text is not an object address.
    ///
    /// One variant and no detail. The text came from a URL, and an error that
    /// repeats it puts attacker-chosen bytes in a log line.
    #[error("that is not an object address")]
    InvalidKey,

    /// The text is not a size specification. The reason is a fixed string, so
    /// nothing a client sent reaches a log through here.
    #[error(
        "that is not a size specification: {0}\n\
         help: write it as `300x200`, with `t`, `b` or `f` after it for a crop or a fit, \
         or `300x0` to scale"
    )]
    InvalidSpec(&'static str),

    /// A file token was forged, malformed, or past its expiry.
    #[error("the file token is not valid")]
    InvalidToken,

    /// The stored bytes are not an image this crate can derive a variant from.
    #[error("the object is not an image")]
    NotAnImage,

    /// The image declares more pixels than this crate will decode.
    ///
    /// Raised from the header, before any decoding. See
    /// [`MAX_SOURCE_PIXELS`](crate::MAX_SOURCE_PIXELS).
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
    Image(String),

    /// No render permit came free within the render wait, or the variant
    /// was not ready by the deadline (`docs/image-variants.md` D118). A
    /// render past the deadline goes on and caches, so the same request
    /// later is served.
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
    /// (`docs/image-variants.md` D119). Both numbers are this crate's own.
    #[error(
        "the variant encodes to more than {limit} bytes, past the output cap\n\
         help: ask for a smaller size, or a lossy format (jpeg) for a photograph"
    )]
    VariantTooLarge {
        /// The cap, in bytes.
        limit: u64,
    },

    /// The object is bigger than the backend will store.
    ///
    /// Distinct from [`StorageError::Backend`] because it is the one backend
    /// refusal a caller can act on: it is a 413, it is the client's fault, and
    /// retrying it is pointless. Both numbers are the backend's own, so
    /// nothing a client sent reaches a log through here.
    #[error(
        "the object is {size} bytes, past this backend's limit of {limit}\n\
         help: store a smaller file, or raise the limit (`with_max_object_bytes` on the store, \
         `max_object_bytes` under [storage], `max_bytes` for the upload route)"
    )]
    TooLarge {
        /// How many bytes the caller tried to store.
        size: u64,
        /// The most this backend stores in one object.
        limit: u64,
    },

    /// Something is already stored at that path, and the put asked to
    /// create only ([`PutOptions::create_only`]).
    ///
    /// [`PutOptions::create_only`]: crate::bucket::PutOptions::create_only
    #[error("an object is already stored at that path")]
    Exists,

    /// The text is not an object path. The reason is a fixed string, so the
    /// path itself never reaches a log through here.
    #[error(
        "that is not an object path: {0}\n\
         help: write segments of `A-Z a-z 0-9 . _ -` joined by `/`, with no `.` or `..` segment"
    )]
    InvalidPath(&'static str),

    /// The range starts at or after the end of the object, or is empty.
    #[error(
        "the range is not inside the object\n\
         help: ask for a range that starts before the object's size, with `start < end`"
    )]
    InvalidRange,

    /// This store does not do what was asked: a method with a default that
    /// the store does not override, such as [`Storage::variants`]
    /// (`docs/image-variants.md` D121). A caller can tell it from a
    /// failure. The text is a fixed string of this crate's.
    ///
    /// [`Storage::variants`]: crate::Storage::variants
    #[error(
        "{0}\n\
         help: use LocalDisk, ObjectStorage or PgStorage, or a wrapper that forwards this method"
    )]
    Unsupported(&'static str),

    /// Anything the backend failed at.
    ///
    /// A string because this crate cannot usefully tell a full disk from a
    /// revoked credential, and pretending otherwise would put a `match` in
    /// callers that can only log either way.
    #[error("{0}")]
    Backend(String),
}

impl StorageError {
    /// Builds a [`StorageError::Backend`].
    pub fn backend(what: impl Into<String>) -> Self {
        Self::Backend(what.into())
    }

    /// Turns an I/O error into either [`StorageError::NotFound`] or a
    /// [`StorageError::Backend`] carrying `context`.
    ///
    /// The context names the operation, never the path: a path contains the
    /// object address, and an address that reaches an error page is an address
    /// that reaches a log aggregator.
    pub(crate) fn io(context: &'static str, e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::NotFound {
            Self::NotFound
        } else {
            Self::Backend(format!("{context}: {e}"))
        }
    }
}

/// A spec, a render or the renderer failed: the same variant, and the same
/// message, as before the render moved to `brocanth-image` (D139). A
/// render that stopped with no outcome is a failure of this process, so it
/// is a [`StorageError::Backend`].
impl From<brocanth_image::ImageError> for StorageError {
    fn from(e: brocanth_image::ImageError) -> Self {
        use brocanth_image::ImageError as E;
        match e {
            E::InvalidSpec(reason) => Self::InvalidSpec(reason),
            E::NotAnImage => Self::NotAnImage,
            E::ImageTooLarge { width, height } => Self::ImageTooLarge { width, height },
            E::Codec(reason) => Self::Image(reason),
            E::Busy { retry_after } => Self::Busy { retry_after },
            E::VariantTooLarge { limit } => Self::VariantTooLarge { limit },
            other => Self::Backend(other.to_string()),
        }
    }
}
