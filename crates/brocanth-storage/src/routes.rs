//! The HTTP edge of the store: an upload route, a download route, and
//! thumbnails, as request hooks. Behind the `routes` feature, which is off.
//!
//! # What answers where
//!
//! | Request | Answer |
//! |---|---|
//! | `POST {path}`, `multipart/form-data` | the guard, then the `file` part stored; `303` to `return_to`, or `201` with the address |
//! | `GET {path}/{address}?token=…` | the object, when the token opens that address; with `downloads = redirect`, a `307` to a signed URL of the bucket |
//! | `GET {path}/{address}?token=…` with `Range: bytes=a-b` | `206` with that range, streamed; `416` past the end |
//! | `HEAD {path}/{address}?token=…` | the headers and the length, from the metadata; no byte is read |
//! | `GET {path}/{address}?token=…&thumb=300x200t` | a thumbnail of it, from the cache or rendered |
//! | `GET {path}/{address}?token=…&thumb=300x200t&fmt=webp` | the thumbnail in a format [`RoutesConfig::formats`] lists |
//! | `GET {path}/{address}` | `403`, unless the routes are `public` |
//! | another verb on `{path}/{address}` | `405` |
//!
//! Anything else passes to the router untouched.
//!
//! # Why hooks and not pages
//!
//! A page answers with a `String` body, and a file is bytes. A hook answers
//! with a whole response, so an image goes out as it is stored, with its
//! entity tag and a `304` for a cached copy.
//!
//! # The decisions, each with its reason
//!
//! * **Nobody may upload until the application says who.** The
//!   [`UploadGuard`] is the application's: whether this request may store a
//!   file is a policy question, and a default "yes" is a free disk for every
//!   stranger. The generated guard answers no and says where to change it,
//!   the way the admin starts locked.
//! * **A download needs a token, unless the routes are `public`.** The token
//!   is minted by the application after its own policy said yes
//!   ([`FileTokens::issue`]); the route checks only that the token opens
//!   this address. A forged, expired and wrong token are one `403`.
//! * **The upload passes the CSRF check, and a form needs no script for it.**
//!   `middleware-csrf` reads its token from a urlencoded body or a header,
//!   never from a multipart body. The [`CsrfLift`] hook runs before the
//!   check, reads the form's fields up to the first file part, and puts the
//!   token field in the header the check reads. The check itself is
//!   unchanged. So the token field comes before the file input: a token
//!   after the file is not read, and the check answers `403` with a
//!   `help:` line that says so. The body is read once, so the lift leaves
//!   what it read for the upload (`docs/object-storage.md` D83).
//! * **An upload streams to the store.** The server collects no body for
//!   `POST {path}`: [`FileRoutes::plan_uploads`] registers a body plan of
//!   `max_bytes` and 64 KiB for the fields, with
//!   [`RoutesConfig::upload_timeout`] as its total time. The file part goes
//!   to [`Storage::put_stream`] (or `put_stream_at`) as it arrives, so an
//!   upload of any size holds a bounded amount of memory, and
//!   `[server] max_body_bytes` does not cap it. At most
//!   [`MAX_STREAM_BYTES`](crate::MAX_STREAM_BYTES), 5 GiB (D82, D87). The
//!   guard runs before the first byte of the file is read. The text fields
//!   before and after the file are kept (64 KiB in all); another file part
//!   is read and dropped.
//! * **A few uploads at a time.** An upload takes one of
//!   [`RoutesConfig::uploads`] (8 by default) before it reads its file, and
//!   waits for one when all are taken: a waiting upload reads nothing. One
//!   that waits past [`UploadSlots::wait`] is a `503` with `Retry-After`
//!   (D80).
//! * **What is served inline is what the bytes are.** The type comes from
//!   the store, which sniffed it. Anything that is not a recognised image
//!   is an attachment of type `application/octet-stream`, with `nosniff`
//!   and a sandbox policy beside it. The type the client declared is not
//!   repeated: it is the client's claim, and `text/html` is a page.
//! * **A thumbnail is rendered at most once per size, and only in a size
//!   the application lists.** [`RoutesConfig::thumb_sizes`] is the list;
//!   any other `?thumb=` is a `400` before anything is read or decoded, so a
//!   token holder cannot fill the disk with one rendering per size. The
//!   first request renders and caches it; the next ones read the cache.
//!   Without the `variants` feature a thumbnail is served from the cache
//!   only.
//! * **A format is converted only on request, and only to a listed one.**
//!   `&fmt=` names it, beside `&thumb=`; [`RoutesConfig::formats`] lists
//!   the ones allowed, and it is empty unless the `image` module is chosen.
//!   The URL names the format rather than the `Accept` header, so one URL
//!   is one image and a cache in front needs no `Vary`. A source that
//!   declares more than [`RoutesConfig::max_pixels`] is a `413` before it is
//!   decoded.
//! * **Every upload gets an address of its own, unless the config dedupes.**
//!   With [`RoutesConfig::dedupe`] off (the default), an upload is stored at
//!   a random address, so one holder's `delete` never removes the file of
//!   another holder who uploaded the same bytes. Turn it on only when the
//!   application counts references before it deletes.
//! * **A file streams, and a range of it too.** The proxy reads one chunk
//!   at a time through [`Storage::open`], with the size as its
//!   `Content-Length`. One `bytes=` range answers `206`; several, or an
//!   `If-Range` that is not this object's ETag, answer the whole file.
//!   Every answer says `Accept-Ranges: bytes`, so a player seeks and a cut
//!   download resumes (`docs/object-storage.md` D84). A thumbnail stays
//!   buffered, and its source must be at most
//!   [`MAX_SOURCE_BYTES`](crate::MAX_SOURCE_BYTES) (D85).
//! * **A name outside ASCII survives.** `Content-Disposition` carries an
//!   ASCII `filename=` and the real name in `filename*=` (RFC 6266).
//! * **A download may redirect to the bucket, when the project opts in.**
//!   With [`Downloads::Redirect`], a `GET` with a valid token answers
//!   `307` to a URL the store signs, and the bucket sends the bytes. The
//!   URL carries the same rule the proxy follows, inside its signature: a
//!   sniffed image inline as its type, anything else as an attachment of
//!   type `application/octet-stream` ([`SignedGet::for_object`]). `HEAD`,
//!   `?thumb=` and `&fmt=` keep proxying. The redirect holds
//!   `Cache-Control: private` for at most half the URL's life, and
//!   `Referrer-Policy: no-referrer`, so neither a cache nor a referrer
//!   keeps the bearer URL. A store that cannot sign (a disk, Postgres)
//!   refuses `Redirect` when the routes are built
//!   (`docs/object-storage.md` §9.3, D28 to D34).
//!
//! [`SignedGet::for_object`]: crate::SignedGet::for_object

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use brocanth::plugin_api::PluginError;
use brocanth::plugin_body::{
    Body, BodyPlan, BodyPlans, BodyStream, Chunk, RequestBody, StreamError, BODY_TOTAL,
};
use brocanth::plugin_hooks::{AsyncRequestHook, Flow, Request, RequestState, Response};
use brocanth::routing::Verb;
use brocanth_input::multipart::{self, FileHead, Limits};

use crate::bucket::{ByteRange, ByteStream};
use crate::error::StorageError;
use crate::key::ObjectKey;
use crate::meta::{attachment, ContentType, Filename, ObjectInfo};
use crate::spec::{Quality, VariantFormat, VariantSpec};
use crate::storage::{Storage, MAX_STREAM_BYTES};
use crate::sweep::ServedVariants;
use crate::token::{now, FileToken, FileTokens, UnixTime};

mod upload;

use self::upload::{Back, FileBody, Handback, Incoming, Lifted, Outcome, Part, Stop, FIELD_BYTES};
pub use self::upload::{UploadSlots, DEFAULT_MAX_CONCURRENT_UPLOADS, DEFAULT_SLOT_WAIT};

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How the routes answer.
#[derive(Clone, Debug)]
pub struct RoutesConfig {
    /// Where the routes answer: uploads at `{path}`, files at
    /// `{path}/{address}`.
    pub path: String,
    /// The largest file accepted, in bytes. At most
    /// [`MAX_STREAM_BYTES`](crate::MAX_STREAM_BYTES), 5 GiB. The upload
    /// streams, so `[server] max_body_bytes` does not cap it.
    pub max_bytes: usize,
    /// Not read. The upload streams under its own body plan
    /// ([`FileRoutes::plan_uploads`]), so the server's cap no longer bounds
    /// it.
    #[deprecated(
        note = "the upload streams under its own body plan: remove this field, and add \
                `.with_body_plans(app.core.body_plans().clone())` to the server in src/main.rs"
    )]
    pub server_max_body: Option<usize>,
    /// How long one upload's body may take in all: the total timeout of
    /// its body plan. One hour by default; 5 GiB in an hour needs about
    /// 12 Mbit/s. A body that sends nothing for 30 seconds stops before.
    pub upload_timeout: Duration,
    /// The uploads in flight at once. A clone shares them.
    pub uploads: UploadSlots,
    /// The multipart field that holds the file.
    pub field: String,
    /// Serve a file to a request with no token.
    pub public: bool,
    /// Answer `?thumb=WxH`.
    pub thumbnails: bool,
    /// The only sizes `?thumb=` may ask for. Any other is a `400`.
    pub thumb_sizes: Vec<VariantSpec>,
    /// The formats `&fmt=` may convert a thumbnail to. Empty, the default,
    /// refuses every `&fmt=` with a `400`.
    pub formats: Vec<VariantFormat>,
    /// More variants the routes serve, each a whole spec: size, format and
    /// quality (`&thumb=`, `&fmt=`, `&q=`). A request is served when its
    /// spec is in this list, or when it names no quality, its size is in
    /// [`thumb_sizes`](Self::thumb_sizes) and its format in
    /// [`formats`](Self::formats). Empty by default. A quality goes with
    /// `jpeg` only: PNG and WebP are lossless here, and [`FileRoutes::new`]
    /// refuses a quality on them (`docs/image-variants.md` D110, D114).
    pub variants: Vec<VariantSpec>,
    /// The renders of the process: their permits, wait, deadline, flights
    /// and negative cache (`docs/image-variants.md` D118).
    /// [`Renderer::shared`](crate::variants::Renderer::shared) by default,
    /// so every set of routes of a process shares one.
    #[cfg(feature = "variants")]
    pub renderer: crate::variants::Renderer,
    /// The most pixels a source may declare before a thumbnail of it is
    /// rendered: a `413` past it. At most
    /// [`MAX_SOURCE_PIXELS`](crate::MAX_SOURCE_PIXELS), the default.
    pub max_pixels: u64,
    /// Store identical uploads once, at their content address. Off, each
    /// upload is stored at a random address of its own. See the module
    /// header for why off is the default.
    pub dedupe: bool,
    /// The form field that carries the CSRF token: `[csrf] field`.
    pub csrf_field: String,
    /// The header the CSRF check reads: `[csrf] header`.
    pub csrf_header: String,
    /// How a download is answered: the bytes from this process (the
    /// default), or a redirect to a signed URL of the bucket.
    pub downloads: Downloads,
    /// How long a signed URL of a redirect lives. From one second to seven
    /// days; [`DEFAULT_SIGNED_TTL`] by default. It is a bearer credential
    /// nobody can revoke, so this is the leak window.
    pub signed_ttl: Duration,
    /// The `Content-Security-Policy` the application enforces, if any.
    /// With [`Downloads::Redirect`], the start check refuses a policy whose
    /// `img-src` does not allow the bucket's origin
    /// ([`FileRoutes::check_signing`]).
    pub csp: Option<String>,
}

/// How the download route answers a read (`docs/object-storage.md` D28).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Downloads {
    /// Read the object and send it, with `nosniff` and, for a non-image,
    /// `Content-Disposition: attachment` and `Content-Security-Policy:
    /// sandbox`. Needs nothing from the store. The default.
    #[default]
    Proxy,
    /// Answer `307` to a URL the store signs. The bytes do not pass through
    /// this process, and the bucket answers a `Range`. Needs a store that
    /// signs (S3, GCS, Azure), a private bucket, and an `img-src` that
    /// allows the bucket's origin.
    Redirect,
}

impl Downloads {
    /// `proxy` or `redirect`.
    ///
    /// # Errors
    /// Any other word, with a `help:` line.
    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim() {
            "proxy" => Ok(Self::Proxy),
            "redirect" => Ok(Self::Redirect),
            other => Err(format!(
                "[storage_routes] downloads is {other:?}, and it takes \"proxy\" or \"redirect\"\n\
                 help: set `downloads` under [storage_routes] to \"proxy\" (the bytes pass through \
                 the application) or \"redirect\" (a 307 to a signed URL of the bucket)"
            )),
        }
    }

    /// The setting's word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proxy => "proxy",
            Self::Redirect => "redirect",
        }
    }
}

/// How long a signed URL of a redirect lives by default: five minutes.
pub const DEFAULT_SIGNED_TTL: Duration = Duration::from_secs(300);

/// The longest a signed URL may live: seven days, the limit of S3 and GCS.
pub const MAX_SIGNED_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

/// The most signed URLs one set of routes keeps. Past it, the expired ones
/// go; when none has expired, all go. A URL is about a kilobyte.
const SIGNED_CACHE_ENTRIES: usize = 4096;

/// The largest file by default: 2 MiB.
pub const DEFAULT_MAX_BYTES: usize = 2 * 1024 * 1024;

/// How long one upload may take by default: one hour
/// ([`BODY_TOTAL`](brocanth::plugin_body::BODY_TOTAL)).
pub const DEFAULT_UPLOAD_TIMEOUT: Duration = BODY_TOTAL;

pub use crate::spec::DEFAULT_THUMB_SIZES;

impl RoutesConfig {
    /// Every variant these routes serve, as `image-sweep` keeps them
    /// (`docs/image-variants.md` D147): each spec of
    /// [`variants`](Self::variants), and each size of
    /// [`thumb_sizes`](Self::thumb_sizes) with no format and in each of
    /// [`formats`](Self::formats). None when thumbnails are off.
    pub fn served(&self) -> ServedVariants {
        if !self.thumbnails {
            return ServedVariants::default();
        }
        let sizes = self.thumb_sizes.iter().flat_map(|size| {
            std::iter::once(*size).chain(
                self.formats
                    .iter()
                    .map(move |format| size.with_format(Some(*format))),
            )
        });
        ServedVariants::new(sizes.chain(self.variants.iter().copied()))
    }
}

impl Default for RoutesConfig {
    fn default() -> Self {
        Self {
            path: "/files".to_string(),
            max_bytes: DEFAULT_MAX_BYTES,
            #[allow(deprecated)]
            server_max_body: None,
            upload_timeout: DEFAULT_UPLOAD_TIMEOUT,
            uploads: UploadSlots::default(),
            field: "file".to_string(),
            public: false,
            thumbnails: true,
            thumb_sizes: DEFAULT_THUMB_SIZES
                .iter()
                .map(|text| VariantSpec::parse(text).expect("a valid default size"))
                .collect(),
            formats: Vec::new(),
            variants: Vec::new(),
            #[cfg(feature = "variants")]
            renderer: crate::variants::Renderer::shared(),
            max_pixels: crate::MAX_SOURCE_PIXELS,
            dedupe: false,
            csrf_field: "_csrf_token".to_string(),
            csrf_header: "x-csrf-token".to_string(),
            downloads: Downloads::Proxy,
            signed_ttl: DEFAULT_SIGNED_TTL,
            csp: None,
        }
    }
}

/// Whether a request may store a file. The application writes it.
///
/// Async, so it can ask a policy that loads a row (`brocanth-policy`). A
/// closure that answers at once is one too:
///
/// ```
/// use brocanth_storage::routes::UploadGuard;
///
/// /// What the application's session plugin puts in the state.
/// struct SignedIn;
///
/// let signed_in = |_: &http::Request<Vec<u8>>, state: &brocanth::plugin_hooks::RequestState| {
///     state.get::<SignedIn>().is_some()
/// };
/// fn takes(_: impl UploadGuard) {}
/// takes(signed_in);
/// ```
///
/// A guard that awaits implements the trait:
///
/// ```
/// use brocanth::plugin_hooks::{Request, RequestState};
/// use brocanth_storage::routes::{GuardFuture, UploadGuard};
///
/// struct Policy;
///
/// impl UploadGuard for Policy {
///     fn may_upload<'a>(&'a self, request: &'a Request, state: &'a RequestState) -> GuardFuture<'a> {
///         Box::pin(async move {
///             // Load the account from `state`, then ask the policy.
///             let _ = (request, state);
///             false
///         })
///     }
/// }
/// ```
///
/// Never treat any cookie as a sign-in: a stranger's browser sends cookies
/// too. Read what the session plugin put in `state`.
pub trait UploadGuard: Send + Sync + 'static {
    /// `true` lets the upload through. The request has passed every hook
    /// ordered before the routes, the session and the CSRF check among them.
    fn may_upload<'a>(&'a self, request: &'a Request, state: &'a RequestState) -> GuardFuture<'a>;

    /// Who uploads: the account key, as text, which the upload passes to
    /// [`ObjectInfo::with_owner`]. The files index records it as the row's
    /// owner (`docs/object-storage.md` D40). `None` by default, so a guard
    /// written before it changes nothing, and the index records no owner.
    ///
    /// Asked only after [`UploadGuard::may_upload`] said yes. Read the
    /// account from the session, as the guard does.
    fn uploader<'a>(&'a self, request: &'a Request, state: &'a RequestState) -> UploaderFuture<'a> {
        let _ = (request, state);
        Box::pin(std::future::ready(None))
    }
}

/// What [`UploadGuard::may_upload`] answers.
pub type GuardFuture<'a> = BoxFuture<'a, bool>;

/// What [`UploadGuard::uploader`] answers.
pub type UploaderFuture<'a> = BoxFuture<'a, Option<String>>;

impl<F> UploadGuard for F
where
    F: Fn(&Request, &RequestState) -> bool + Send + Sync + 'static,
{
    fn may_upload<'a>(&'a self, request: &'a Request, state: &'a RequestState) -> GuardFuture<'a> {
        Box::pin(std::future::ready(self(request, state)))
    }
}

struct Inner {
    store: Arc<dyn Storage>,
    tokens: FileTokens,
    config: RoutesConfig,
    guard: Box<dyn UploadGuard>,
    /// Signed URLs by address, with when each was signed. One address has
    /// one disposition, because the first upload owns the metadata, so the
    /// address is the whole key. A hit gives the browser the same URL, so
    /// its cache works across page views, and saves the GCS `signBlob`
    /// call of a store with no key.
    signed: Mutex<HashMap<ObjectKey, (String, Instant)>>,
    /// The start check passed once. `/readyz` runs a check on each probe,
    /// and a GCS store with no key would make a `signBlob` call each time.
    signing_checked: AtomicBool,
}

/// The upload and download routes, as one request hook. Cheap to clone.
#[derive(Clone)]
pub struct FileRoutes {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for FileRoutes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileRoutes")
            .field("config", &self.inner.config)
            .finish_non_exhaustive()
    }
}

impl FileRoutes {
    /// The routes over `store`, checking tokens with `tokens`, letting an
    /// upload through when `guard` says so.
    ///
    /// # Errors
    /// The path does not start with `/`, a limit is zero, or `max_bytes` is
    /// above [`MAX_STREAM_BYTES`](crate::MAX_STREAM_BYTES).
    pub fn new(
        store: Arc<dyn Storage>,
        tokens: FileTokens,
        mut config: RoutesConfig,
        guard: impl UploadGuard,
    ) -> Result<Self, PluginError> {
        config.path = config.path.trim_end_matches('/').to_string();
        if !config.path.starts_with('/') || config.path.len() < 2 {
            return Err(PluginError::new(format!(
                "[storage_routes] path `{}` must start with `/` and name something\n\
                 help: use `/files`",
                config.path
            )));
        }
        if config.max_bytes == 0 {
            return Err(PluginError::new(
                "[storage_routes] max_bytes is 0, so no upload is ever accepted\n\
                 help: set it to the largest file you take, in bytes",
            ));
        }
        if config.max_bytes as u64 > MAX_STREAM_BYTES {
            return Err(PluginError::new(format!(
                "[storage_routes] max_bytes is {}, above the ceiling of {MAX_STREAM_BYTES} bytes (5 GiB): S3 copies at most that much to publish a streamed upload\n\
                 help: set `max_bytes` under [storage_routes] to at most {MAX_STREAM_BYTES}",
                config.max_bytes
            )));
        }
        if config.uploads.size() == 0 {
            return Err(PluginError::new(
                "[storage_routes] max_concurrent_uploads is 0, so no upload ever starts\n\
                 help: set `max_concurrent_uploads` under [storage_routes] to the uploads you take at once, such as 8",
            ));
        }
        if config.upload_timeout < Duration::from_secs(1) {
            return Err(PluginError::new(
                "[storage_routes] upload_timeout is under one second, so every upload times out\n\
                 help: set `upload_timeout` under [storage_routes] to a number of seconds, such as 3600",
            ));
        }
        if config.thumbnails && config.thumb_sizes.is_empty() {
            return Err(PluginError::new(
                "[storage_routes] thumbnails are on and thumb_sizes is empty, so every thumbnail is refused\n\
                 help: list the sizes the pages use, such as [\"150x150t\", \"300x200\"], or turn thumbnails off",
            ));
        }
        if config.max_pixels == 0 || config.max_pixels > crate::MAX_SOURCE_PIXELS {
            return Err(PluginError::new(format!(
                "[storage_routes] max_pixels is {}, outside 1 to {}, the most the decoder is sized for\n\
                 help: set `max_pixels` under [storage_routes] to at most {}",
                config.max_pixels,
                crate::MAX_SOURCE_PIXELS,
                crate::MAX_SOURCE_PIXELS
            )));
        }
        if !config.variants.is_empty() && !config.thumbnails {
            return Err(PluginError::new(
                "[storage_routes] variants lists a variant and thumbnails are off, so nothing serves it\n\
                 help: empty `variants`, or turn thumbnails on",
            ));
        }
        if let Some(lossless) = config
            .variants
            .iter()
            .find(|spec| spec.quality().is_some() && !spec.format().is_some_and(|f| f.is_lossy()))
        {
            return Err(PluginError::new(format!(
                "[storage_routes] the variant {lossless:?} has a quality, and only jpeg and avif read one: png and webp are lossless here\n\
                 help: name `jpeg` (or `avif`) as its format, or drop its quality"
            )));
        }
        let avif = Some(VariantFormat::Avif);
        if !crate::AVIF_ENCODER
            && (config.formats.contains(&VariantFormat::Avif)
                || config.variants.iter().any(|spec| spec.format() == avif))
        {
            return Err(PluginError::new(
                "[storage_routes] a format or a variant is `avif`, and this build has no AVIF encoder\n\
                 help: add the module with `brocanth add image-avif`, or drop `avif` from `formats` and the presets",
            ));
        }
        if !config.formats.is_empty() && !config.thumbnails {
            return Err(PluginError::new(
                "[storage_routes] formats lists a format and thumbnails are off, so `&fmt=` has no thumbnail to convert\n\
                 help: empty `formats`, or turn thumbnails on",
            ));
        }
        if config.signed_ttl < Duration::from_secs(1) || config.signed_ttl > MAX_SIGNED_TTL {
            return Err(PluginError::new(format!(
                "[storage_routes] signed_ttl is {} seconds, outside 1 to {}, the life S3 and GCS allow a signed URL\n\
                 help: set `signed_ttl` under [storage_routes] to a number of seconds in that window, such as 300",
                config.signed_ttl.as_secs(),
                MAX_SIGNED_TTL.as_secs()
            )));
        }
        if config.downloads == Downloads::Redirect && !store.can_sign() {
            return Err(PluginError::new(
                "[storage_routes] downloads is \"redirect\", and the file store cannot sign a URL: a disk or Postgres store has no URL to redirect to\n\
                 help: set `downloads = \"proxy\"` under [storage_routes], or move the files to a bucket with `brocanth add storage-s3` (or `storage-gcs`, `storage-azure`)",
            ));
        }
        Ok(Self {
            inner: Arc::new(Inner {
                store,
                tokens,
                config,
                guard: Box::new(guard),
                signed: Mutex::new(HashMap::new()),
                signing_checked: AtomicBool::new(false),
            }),
        })
    }

    /// Whether a download redirects to a signed URL.
    pub fn redirects(&self) -> bool {
        self.inner.config.downloads == Downloads::Redirect
    }

    /// The start check of a redirecting route (`docs/object-storage.md`
    /// D34): the store signs one URL, and an enforced
    /// Content-Security-Policy allows the bucket's origin in `img-src`.
    /// Register it with `Lifecycle::ready_when`, so the start fails before
    /// the first image fails in a browser. With [`Downloads::Proxy`] it
    /// answers `Ok` and sends nothing. Once it passed, it answers `Ok` and
    /// signs nothing more.
    ///
    /// # Errors
    /// What failed, with a `help:` line. A missing `img-src` source names
    /// the value to add.
    pub async fn check_signing(&self) -> Result<(), String> {
        if !self.redirects() || self.inner.signing_checked.load(Ordering::Acquire) {
            return Ok(());
        }
        let origin = match self.inner.store.signing_origin().await {
            Ok(Some(origin)) => origin,
            Ok(None) => {
                return Err(
                    "downloads is \"redirect\", and the file store signs no URL\n\
                     help: set `downloads = \"proxy\"` under [storage_routes]"
                        .to_string(),
                )
            }
            Err(e) => {
                return Err(format!(
                    "downloads is \"redirect\", and the file store cannot sign a URL: {e}"
                ))
            }
        };
        if let Some(csp) = &self.inner.config.csp {
            if !img_src_allows(csp, &origin) {
                return Err(format!(
                    "downloads is \"redirect\", so images come from {origin}, and the Content-Security-Policy `img-src` does not allow it: every redirected image would fail in the browser\n\
                     help: add {origin:?} to `img-src`: under [security_headers.csp.allow], set img-src = [{origin:?}]"
                ));
            }
        }
        self.inner.signing_checked.store(true, Ordering::Release);
        Ok(())
    }

    /// The hook that lets a plain form's CSRF field reach the CSRF check.
    /// Order it before `csrf.check`.
    pub fn csrf_lift(&self) -> CsrfLift {
        CsrfLift {
            routes: self.clone(),
        }
    }

    /// The path the routes answer under, without a trailing slash.
    pub fn path(&self) -> &str {
        &self.inner.config.path
    }

    /// The URL a template puts in `src` or `href` for this address: the
    /// download route with a fresh token.
    pub fn url(&self, key: &ObjectKey) -> String {
        format!(
            "{}/{}?token={}",
            self.inner.config.path,
            key.to_hex(),
            self.inner.tokens.issue(key).as_str()
        )
    }

    /// The link to a thumbnail of `key`: [`thumb_url`] with this
    /// application's path and a new token.
    pub fn thumb_url(&self, key: &ObjectKey, size: VariantSpec) -> String {
        let token = self.inner.tokens.issue(key);
        thumb_url(&self.inner.config.path, key, &token, size)
    }

    fn address_of<'r>(&self, path: &'r str) -> Option<&'r str> {
        let rest = path.strip_prefix(self.inner.config.path.as_str())?;
        let name = rest.strip_prefix('/')?;
        (!name.is_empty() && !name.contains('/')).then_some(name)
    }

    fn limits(&self) -> Limits {
        let max = self.inner.config.max_bytes;
        Limits {
            file_bytes: max,
            // The file, plus room for the text fields and the boundaries.
            total_bytes: max.saturating_add(FIELD_BYTES),
            parts: 16,
            ..Limits::DEFAULT
        }
    }

    /// The body plan of the upload: `POST {path}`, at most `max_bytes` and
    /// 64 KiB for the fields and the boundaries, in at most
    /// [`RoutesConfig::upload_timeout`] (D79, D80).
    pub fn body_plan(&self) -> BodyPlan {
        BodyPlan::new(
            Verb::Post,
            self.inner.config.path.clone(),
            self.limits().total_bytes as u64,
        )
        .total(self.inner.config.upload_timeout)
    }

    /// Adds [`FileRoutes::body_plan`] to `plans`, so the server streams the
    /// upload's body to the route and does not collect it. Call it from the
    /// plugin, with `Lifecycle::body_plans`. Without it the upload still
    /// works, under the server's `max_body`.
    pub fn plan_uploads(&self, plans: &BodyPlans) {
        plans.add(self.body_plan());
    }

    /// Answers one upload. The request is a `POST` to the upload path.
    ///
    /// The guard first, then an upload slot: neither reads a byte. Then
    /// the body as it arrives, from where the CSRF lift stopped. The first
    /// file part in the field goes to the store as a stream; the text
    /// fields before and after it are kept; any other file is dropped.
    pub async fn upload(&self, request: &Request, state: &RequestState) -> Response {
        let config = &self.inner.config;
        if !self.inner.guard.may_upload(request, state).await {
            return plain(
                403,
                "this application takes no upload from this request\n\
                 help: the application decides who may upload in its UploadGuard",
            );
        }
        let boundary = match boundary_of(request) {
            Ok(boundary) => boundary,
            Err(answer) => return *answer,
        };
        let owner = self.inner.guard.uploader(request, state).await;
        let Some(_slot) = config.uploads.take().await else {
            return busy(&config.uploads);
        };
        let mut incoming = match Lifted::take(request) {
            Some(lifted) => lifted,
            None => match Incoming::of(request, &boundary, self.limits()) {
                Ok(incoming) => incoming,
                Err(fault) => return plain(fault.status(), &fault.to_string()),
            },
        };
        let mut stored: Option<ObjectKey> = None;
        loop {
            match incoming.next().await {
                Ok(Part::File(head)) if stored.is_none() && head.name() == config.field => {
                    match self.store_file(head, incoming, owner.clone()).await {
                        Ok((back, key)) => {
                            incoming = back;
                            stored = Some(key);
                        }
                        Err(answer) => return *answer,
                    }
                }
                Ok(Part::End) => break,
                // A field is kept; the bytes of any other file are dropped.
                Ok(_) => {}
                Err(stop) => {
                    self.forget(stored).await;
                    return stopped(&stop);
                }
            }
        }
        let Some(key) = stored else {
            return plain(
                400,
                &format!("the form has no file in the `{}` field", config.field),
            );
        };
        let token = self.inner.tokens.issue(&key);
        let hex = key.to_hex();
        let location = format!("{}/{hex}?token={}", config.path, token.as_str());
        match incoming.field("return_to").filter(|to| is_local(to)) {
            Some(to) => {
                // The query goes before a fragment: after it, the browser
                // keeps it on the client and the page never reads it.
                let (to, fragment) = to.split_at(to.find('#').unwrap_or(to.len()));
                let joint = if to.contains('?') { '&' } else { '?' };
                let back = format!("{to}{joint}file={hex}&token={}{fragment}", token.as_str());
                let mut answer = plain(303, "");
                set(&mut answer, http::header::LOCATION, &back);
                answer
            }
            None => {
                let mut answer = plain(201, &hex);
                set(&mut answer, http::header::LOCATION, &location);
                answer
            }
        }
    }

    /// Streams one file part to the store, and gives the body back at its
    /// end with the address. An empty file stores nothing. A body that
    /// stops inside the file leaves nothing (the store aborts, D78).
    async fn store_file(
        &self,
        head: FileHead,
        mut incoming: Incoming,
        owner: Option<String>,
    ) -> Result<(Incoming, ObjectKey), Refusal> {
        let config = &self.inner.config;
        let first = match incoming.next().await {
            Ok(Part::Bytes(bytes)) => bytes,
            Ok(_) => return Err(refuse(400, "the file is empty")),
            Err(stop) => return Err(Box::new(stopped(&stop))),
        };
        let mut about = ObjectInfo::new();
        if let Some(name) = head.filename() {
            about = about.with_filename(name);
        }
        if let Some(declared) = head.declared_type() {
            about = about.with_declared_type(declared);
        }
        if let Some(owner) = owner {
            about = about.with_owner(owner);
        }
        let back: Back = Arc::default();
        let body: ByteStream = Box::pin(FileBody::new(incoming, first, Arc::clone(&back)));
        let limit = config.max_bytes as u64;
        let store = &self.inner.store;
        let stored = if config.dedupe {
            store.put_stream(body, &about, limit).await
        } else {
            // An address of its own: see the module header.
            match ObjectKey::random() {
                Ok(key) => store
                    .put_stream_at(&key, body, &about, limit)
                    .await
                    .map(|()| key),
                Err(e) => Err(e),
            }
        };
        let handback = back
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let Some(Handback { incoming, outcome }) = handback else {
            // The store still holds the body, so it cannot be read on.
            self.forget(stored.ok()).await;
            return Err(refuse(500, "the file store failed; try again"));
        };
        match (stored, outcome) {
            (Ok(key), Outcome::Ended) => Ok((incoming, key)),
            (stored, Outcome::Stopped(stop)) => {
                self.forget(stored.ok()).await;
                Err(Box::new(stopped(&stop)))
            }
            (Err(e), _) => Err(Box::new(failed(&e))),
            // Stored before the file ended: the store read less than the
            // client sent, so the object is not the file.
            (Ok(key), Outcome::Dropped) => {
                self.forget(Some(key)).await;
                Err(refuse(500, "the file store failed; try again"))
            }
        }
    }

    /// Deletes an object this upload stored at an address of its own, when
    /// the upload fails after the store. A deduped address may be another
    /// upload's too, so it stays.
    async fn forget(&self, key: Option<ObjectKey>) {
        if let (Some(key), false) = (key, self.inner.config.dedupe) {
            let _ = self.inner.store.delete(&key).await;
        }
    }

    /// Answers one download of `address`, with the query of the request.
    pub async fn download(&self, request: &Request, address: &str) -> Response {
        let config = &self.inner.config;
        let Ok(key) = ObjectKey::parse(address) else {
            return plain(404, "no file is stored at that address");
        };
        let query = request.uri().query().unwrap_or("");
        let token = param(query, "token");
        let token_expires = match token {
            Some(token) => match self.inner.tokens.verify_until(token) {
                Ok((opens, expires)) if opens == key => Some(expires),
                _ => {
                    return plain(
                        403,
                        "the link expired or is not valid; ask the page for a new one",
                    )
                }
            },
            None if config.public => None,
            None => return plain(403, "this file needs a link from the page that shows it"),
        };
        let thumb = match self.listed_variant(query) {
            Ok(thumb) => thumb,
            Err(answer) => return *answer,
        };
        // A redirect for a whole object read with GET. HEAD, a thumbnail
        // and a conversion keep proxying (D30): a URL signed for GET
        // refuses HEAD, and a thumbnail is small and this process's own.
        if thumb.is_none() && self.redirects() && request.method() == http::Method::GET {
            return self.redirect(&key, token_expires).await;
        }
        // A variant's tag holds its cache name, and so the render revision:
        // a render that changes the pixels changes the tag
        // (`docs/image-variants.md` D117, D122).
        let etag = match thumb {
            Some(spec) => format!("\"{}-{}\"", key.to_hex(), spec.cache_name()),
            None => key.etag(),
        };
        let cache = match token_expires {
            // No longer than the token has left: a browser that kept the
            // answer longer would keep a link that already fails (D122).
            Some(expires) => format!("private, max-age={}", self.time_left(expires)),
            // The address is the content: it never changes.
            None => "public, max-age=31536000, immutable".to_string(),
        };
        if request
            .headers()
            .get(http::header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|sent| sent.split(',').any(|t| t.trim() == etag))
        {
            let mut answer = plain(304, "");
            answer.headers_mut().remove(http::header::CONTENT_TYPE);
            set(&mut answer, http::header::ETAG, &etag);
            set(&mut answer, http::header::CACHE_CONTROL, &cache);
            return answer;
        }
        let head = request.method() == http::Method::HEAD;
        let (mut answer, content_type, filename) = match thumb {
            // A thumbnail stays buffered (D85): it is small, and this
            // process's own.
            Some(spec) => {
                let (bytes, content_type, filename) = match self.variant(&key, spec).await {
                    Ok(found) => found,
                    Err(answer) => return *answer,
                };
                let length = bytes.len() as u64;
                let mut answer = http::Response::new(if head {
                    Body::stream(Nothing)
                } else {
                    Body::from(bytes)
                });
                set(
                    &mut answer,
                    http::header::CONTENT_LENGTH,
                    &length.to_string(),
                );
                // A variant is small and buffered, so a range buys nothing:
                // a `Range` gets the whole variant (D122).
                set(&mut answer, http::header::ACCEPT_RANGES, "none");
                (answer, content_type, filename)
            }
            // HEAD reads the metadata and no byte (D84).
            None if head => {
                let meta = match self.inner.store.meta(&key).await {
                    Ok(meta) => meta,
                    Err(e) => return failed(&e),
                };
                let mut answer = http::Response::new(Body::stream(Nothing));
                set(
                    &mut answer,
                    http::header::CONTENT_LENGTH,
                    &meta.size.to_string(),
                );
                set(&mut answer, http::header::ACCEPT_RANGES, "bytes");
                (answer, meta.content_type, meta.filename)
            }
            None => match self.open(request, &key, &etag).await {
                Ok(opened) => opened,
                Err(answer) => return *answer,
            },
        };
        // A type that is not a sniffed image is the client's claim, so it is
        // not what the answer says: `text/html` from an upload form would
        // be a page on this origin wherever the attachment header is lost.
        let content_type = if content_type.is_safe_to_inline() {
            content_type
        } else {
            ContentType::octet_stream()
        };
        set(
            &mut answer,
            http::header::CONTENT_TYPE,
            content_type.as_str(),
        );
        set(&mut answer, http::header::ETAG, &etag);
        set(&mut answer, http::header::CACHE_CONTROL, &cache);
        set(&mut answer, http::header::X_CONTENT_TYPE_OPTIONS, "nosniff");
        if !content_type.is_safe_to_inline() {
            set(
                &mut answer,
                http::header::CONTENT_DISPOSITION,
                &attachment(filename.as_ref()),
            );
            // Opened directly, it still runs nothing.
            set(
                &mut answer,
                http::header::CONTENT_SECURITY_POLICY,
                "sandbox",
            );
        }
        answer
    }

    /// The seconds a token that expires at `expires` has left, at most the
    /// TTL: the `max-age` of an answer to a link with a token.
    fn time_left(&self, expires: UnixTime) -> u64 {
        u64::try_from(expires.saturating_sub(now()))
            .unwrap_or(0)
            .min(u64::try_from(self.inner.tokens.ttl()).unwrap_or(0))
    }

    /// The variant a download asks for with `&thumb=`, `&fmt=` and `&q=`,
    /// when the routes list it, or `None` for the file itself. Nobody reads
    /// `&r=`: it only makes a new URL after a render change (D110). Each
    /// refusal comes before a byte is read.
    fn listed_variant(&self, query: &str) -> Result<Option<VariantSpec>, Refusal> {
        let config = &self.inner.config;
        let (format, quality) = (param(query, "fmt"), param(query, "q"));
        let Some(size) = param(query, "thumb") else {
            if format.is_none() && quality.is_none() {
                return Ok(None);
            }
            return Err(refuse(
                400,
                "`fmt` and `q` shape a thumbnail, and this request names none\n\
                 help: add `&thumb=` with a size the application lists",
            ));
        };
        if !config.thumbnails {
            return Err(refuse(404, "this application serves no thumbnail"));
        }
        let bad = |e: brocanth_image::ImageError| refuse(400, &e.to_string());
        let size = VariantSpec::parse(size).map_err(bad)?;
        let format = format.map(VariantFormat::parse).transpose().map_err(bad)?;
        let quality = quality.map(Quality::parse).transpose().map_err(bad)?;
        let spec = size.with_format(format).with_quality(quality);
        if config.variants.contains(&spec) {
            return Ok(Some(spec));
        }
        if quality.is_some() && config.variants.is_empty() {
            return Err(refuse(
                400,
                "this application serves no thumbnail at a chosen quality\n\
                 help: drop `&q=`",
            ));
        }
        if quality.is_some() {
            return Err(refuse(
                400,
                &format!(
                    "this application serves no thumbnail in that size, format and quality\n\
                     help: ask for one of {}",
                    listed(&config.variants)
                ),
            ));
        }
        if !config.thumb_sizes.contains(&size) {
            return Err(refuse(
                400,
                &format!(
                    "this application serves no thumbnail of that size\n\
                     help: ask for one of {}",
                    sizes(&config.thumb_sizes)
                ),
            ));
        }
        match format {
            None => Ok(Some(spec)),
            Some(format) if config.formats.contains(&format) => Ok(Some(spec)),
            Some(_) if config.formats.is_empty() => Err(refuse(
                400,
                "this application converts no thumbnail to another format",
            )),
            Some(_) => {
                let listed: Vec<&str> = config.formats.iter().map(|f| f.as_str()).collect();
                Err(refuse(
                    400,
                    &format!(
                        "this application converts no thumbnail to that format\n\
                         help: ask for one of {}",
                        listed.join(", ")
                    ),
                ))
            }
        }
    }

    /// The object as a stream: whole (`200`), or the one range the request
    /// asks for (`206`), or `416` for a range past the end (D84). The
    /// answer carries its length, `Accept-Ranges`, and for a `206` its
    /// `Content-Range`; the caller adds the rest.
    async fn open(
        &self,
        request: &Request,
        key: &ObjectKey,
        etag: &str,
    ) -> Result<(Response, ContentType, Option<Filename>), Refusal> {
        let store = &self.inner.store;
        let size_of = async || match store.meta(key).await {
            Ok(meta) => Ok(meta.size),
            Err(e) => Err(Box::new(failed(&e))),
        };
        let range = match wanted(request, etag) {
            Wanted::Whole => None,
            Wanted::Span(start, last) => Some(ByteRange {
                start,
                end: last.map(|last| last.saturating_add(1)),
            }),
            // The last `n` bytes: the start needs the size.
            Wanted::Suffix(n) => match size_of().await? {
                0 => return Err(unsatisfiable(0)),
                size => Some(ByteRange::from(size.saturating_sub(n))),
            },
            Wanted::Nothing => return Err(unsatisfiable(size_of().await?)),
        };
        let opened = match store.open(key, range).await {
            Ok(opened) => opened,
            Err(StorageError::InvalidRange) => return Err(unsatisfiable(size_of().await?)),
            Err(e) => return Err(Box::new(failed(&e))),
        };
        let (start, end, size) = (opened.range.start, opened.range.end, opened.meta.size);
        let mut answer = http::Response::new(Body::stream(StorageBody(opened.body)));
        set(
            &mut answer,
            http::header::CONTENT_LENGTH,
            &(end - start).to_string(),
        );
        set(&mut answer, http::header::ACCEPT_RANGES, "bytes");
        if range.is_some() {
            *answer.status_mut() = http::StatusCode::PARTIAL_CONTENT;
            set(
                &mut answer,
                http::header::CONTENT_RANGE,
                &format!("bytes {start}-{}/{size}", end - 1),
            );
        }
        Ok((answer, opened.meta.content_type, opened.meta.filename))
    }

    /// `307` to a signed URL of the object (D29, D32).
    async fn redirect(&self, key: &ObjectKey, token_expires: Option<UnixTime>) -> Response {
        let ttl = self.inner.config.signed_ttl;
        // A cached URL is at most half its life old, so a browser that
        // keeps the redirect for the other half never follows a dead URL.
        let half = ttl / 2;
        let url = match self.cached(key, half) {
            Some(url) => url,
            None => match self.inner.store.signed_url(key, ttl).await {
                Ok(Some(url)) => {
                    self.remember(key, &url);
                    url
                }
                // `new` refused a store that cannot sign.
                Ok(None) => return plain(500, "the file store signs no URL"),
                Err(e) => return failed(&e),
            },
        };
        let mut max_age = half.as_secs();
        if let Some(expires) = token_expires {
            max_age = max_age.min(u64::try_from(expires.saturating_sub(now())).unwrap_or(0));
        }
        let mut answer = plain(307, "");
        answer.headers_mut().remove(http::header::CONTENT_TYPE);
        set(&mut answer, http::header::LOCATION, &url);
        set(
            &mut answer,
            http::header::CACHE_CONTROL,
            &format!("private, max-age={max_age}"),
        );
        // The URL is a bearer credential: no page the bucket's answer
        // opens may learn it from a `Referer`.
        set(&mut answer, http::header::REFERRER_POLICY, "no-referrer");
        answer
    }

    fn cached(&self, key: &ObjectKey, fresh_for: Duration) -> Option<String> {
        let signed = self.inner.signed.lock().ok()?;
        let (url, at) = signed.get(key)?;
        (at.elapsed() < fresh_for).then(|| url.clone())
    }

    fn remember(&self, key: &ObjectKey, url: &str) {
        let Ok(mut signed) = self.inner.signed.lock() else {
            return;
        };
        if signed.len() >= SIGNED_CACHE_ENTRIES {
            let fresh_for = self.inner.config.signed_ttl / 2;
            signed.retain(|_, (_, at)| at.elapsed() < fresh_for);
            if signed.len() >= SIGNED_CACHE_ENTRIES {
                signed.clear();
            }
        }
        signed.insert(*key, (url.to_string(), Instant::now()));
    }

    async fn variant(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
    ) -> Result<(Vec<u8>, ContentType, Option<Filename>), Refusal> {
        #[cfg(feature = "variants")]
        {
            match crate::variants::derive_variant_on(
                &self.inner.config.renderer,
                Arc::clone(&self.inner.store),
                key,
                spec,
                self.inner.config.max_pixels,
            )
            .await
            {
                Ok(variant) => Ok((variant.bytes, variant.content_type, None)),
                Err(StorageError::NotAnImage) => Err(refuse(
                    415,
                    "the file is not an image, so it has no thumbnail",
                )),
                Err(StorageError::ImageTooLarge { .. } | StorageError::TooLarge { .. }) => {
                    Err(refuse(413, "the image is too large to make a thumbnail of"))
                }
                // The bytes say image and the decoder cannot read them.
                Err(StorageError::Image(_)) => Err(refuse(
                    422,
                    "the image cannot be read, so it has no thumbnail\n\
                     help: upload the image again, saved as PNG or JPEG",
                )),
                Err(e @ StorageError::VariantTooLarge { .. }) => Err(refuse(422, &e.to_string())),
                // Every permit taken for the render wait, or past the
                // deadline: come back later (D118).
                Err(e @ StorageError::Busy { retry_after }) => {
                    let mut answer = plain(503, &e.to_string());
                    let wait = retry_after.as_secs().max(1);
                    set(&mut answer, http::header::RETRY_AFTER, &wait.to_string());
                    Err(Box::new(answer))
                }
                Err(e) => Err(Box::new(failed(&e))),
            }
        }
        #[cfg(not(feature = "variants"))]
        {
            match self.inner.store.get_variant(key, spec).await {
                Ok(Some(bytes)) => {
                    let content_type =
                        ContentType::sniff(&bytes).unwrap_or_else(ContentType::octet_stream);
                    Ok((bytes, content_type, None))
                }
                Ok(None) => Err(refuse(
                    404,
                    "no thumbnail of that size is cached, and this build renders none\n\
                     help: turn on the `variants` feature of brocanth-storage",
                )),
                Err(e) => Err(Box::new(failed(&e))),
            }
        }
    }
}

impl AsyncRequestHook for FileRoutes {
    fn before_dispatch<'a>(
        &'a self,
        request: &'a mut Request,
        state: &'a mut RequestState,
    ) -> BoxFuture<'a, Result<Flow, PluginError>> {
        Box::pin(async move {
            let path = request.uri().path();
            if path.trim_end_matches('/') == self.inner.config.path {
                if request.method() == http::Method::POST {
                    collected_as_stream(request);
                    return Ok(Flow::respond(self.upload(request, state).await));
                }
                // `GET {path}` is the application's: a page may list files.
                return Ok(Flow::Continue);
            }
            let Some(address) = self.address_of(path) else {
                return Ok(Flow::Continue);
            };
            let address = address.to_string();
            if request.method() != http::Method::GET && request.method() != http::Method::HEAD {
                let mut answer = plain(405, "a file is read with GET");
                set(&mut answer, http::header::ALLOW, "GET, HEAD");
                return Ok(Flow::respond(answer));
            }
            Ok(Flow::respond(self.download(request, &address).await))
        })
    }
}

/// Copies the CSRF field of an upload form into the header the CSRF check
/// reads. See the module header for why.
#[derive(Clone)]
pub struct CsrfLift {
    routes: FileRoutes,
}

impl CsrfLift {
    /// Does the copy on one request. Changes nothing when the request is not
    /// a multipart `POST` to the upload path, when the header is already
    /// there, or when no token field comes before the first file part.
    ///
    /// It reads the body up to the first file part: the fields, 64 KiB at
    /// most. It leaves what it read in the request, and the upload goes on
    /// from there. A fault in that part waits for the upload, which answers
    /// it after the guard.
    pub async fn lift(&self, request: &mut Request) {
        let config = &self.routes.inner.config;
        if request.method() != http::Method::POST
            || request.uri().path().trim_end_matches('/') != config.path
            || request.headers().contains_key(config.csrf_header.as_str())
            || request.extensions().get::<Lifted>().is_some()
        {
            return;
        }
        let Ok(boundary) = boundary_of(request) else {
            return;
        };
        collected_as_stream(request);
        let Ok(mut incoming) = Incoming::of(request, &boundary, self.routes.limits()) else {
            return;
        };
        loop {
            match incoming.next().await {
                Ok(Part::File(head)) => {
                    incoming.hold(head);
                    break;
                }
                Ok(Part::Field) => {}
                Ok(_) | Err(_) => break,
            }
        }
        if let Some(token) = incoming.field(&config.csrf_field) {
            if let (Ok(name), Ok(value)) = (
                http::HeaderName::from_bytes(config.csrf_header.as_bytes()),
                http::HeaderValue::from_str(token),
            ) {
                request.headers_mut().insert(name, value);
            }
        }
        request.extensions_mut().insert(Lifted::new(incoming));
    }
}

impl AsyncRequestHook for CsrfLift {
    fn before_dispatch<'a>(
        &'a self,
        request: &'a mut Request,
        _state: &'a mut RequestState,
    ) -> BoxFuture<'a, Result<Flow, PluginError>> {
        Box::pin(async move {
            self.lift(request).await;
            Ok(Flow::Continue)
        })
    }
}

/// Moves a collected body into the stream it would have been, with no
/// copy, so one reader serves a planned request and one that is not. A
/// request that already has a stream, or a body the lift read, keeps it.
fn collected_as_stream(request: &mut Request) {
    if request.extensions().get::<RequestBody>().is_some()
        || request.extensions().get::<Lifted>().is_some()
    {
        return;
    }
    let body = std::mem::take(request.body_mut());
    request
        .extensions_mut()
        .insert(RequestBody::from_boxed(RequestBody::once(body)));
}

fn boundary_of(request: &Request) -> Result<String, Refusal> {
    let content_type = request
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let essence = content_type.split(';').next().unwrap_or("").trim();
    if !essence.eq_ignore_ascii_case("multipart/form-data") {
        return Err(refuse(
            415,
            "an upload is a multipart/form-data body\nhelp: add enctype=\"multipart/form-data\" to the form",
        ));
    }
    multipart::boundary(content_type)
        .map(str::to_string)
        .ok_or_else(|| refuse(400, "the content type names no boundary"))
}

/// The answer to a body that stopped. The rest of the body is unread, so
/// the connection closes.
fn stopped(stop: &Stop) -> Response {
    let (status, said) = stop.said();
    let mut answer = plain(status, &said);
    set(&mut answer, http::header::CONNECTION, "close");
    answer
}

/// `503` when no upload slot came free in time (D80, D100).
fn busy(slots: &UploadSlots) -> Response {
    let wait = slots.wait_time().as_secs().max(1);
    let mut answer = plain(
        503,
        &format!(
            "all {} upload slots are taken, and none came free in {wait} s\n\
             help: try again in a moment, or raise `max_concurrent_uploads` under [storage_routes]",
            slots.size()
        ),
    );
    set(&mut answer, http::header::RETRY_AFTER, &wait.to_string());
    answer
}

/// A refusal, boxed: a `Response` is large, and most results are `Ok`.
type Refusal = Box<Response>;

fn refuse(status: u16, message: &str) -> Refusal {
    Box::new(plain(status, message))
}

/// A path on this site: one leading `/`, not `//`, no backslash. Anything
/// else is an open redirect.
fn is_local(to: &str) -> bool {
    to.starts_with('/')
        && !to.starts_with("//")
        && !to.contains('\\')
        && !to.chars().any(char::is_control)
}

/// One query parameter, undecoded: a token and a size are URL-safe.
fn param<'q>(query: &'q str, name: &str) -> Option<&'q str> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == name && !v.is_empty()).then_some(v)
    })
}

/// What a `Range` header asks of an object, read as RFC 9110 §14 says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wanted {
    /// No range, one this server ignores (several, another unit, bad
    /// syntax), or an `If-Range` that does not match: the whole object.
    Whole,
    /// `bytes=a-b` (`b` the last byte, inclusive) or `bytes=a-`.
    Span(u64, Option<u64>),
    /// `bytes=-n`: the last `n` bytes.
    Suffix(u64),
    /// `bytes=-0`: a range nothing satisfies.
    Nothing,
}

/// Reads the `Range` of a request. A range is honoured only when an
/// `If-Range` beside it names this object's strong ETag; any other
/// `If-Range` (another tag, a weak one, a date) gets the whole object.
/// Several ranges get the whole object too: RFC 9110 lets a server ignore
/// them (D84).
fn wanted(request: &Request, etag: &str) -> Wanted {
    let header = |name| {
        request
            .headers()
            .get(name)
            .and_then(|v: &http::HeaderValue| v.to_str().ok())
    };
    let Some(range) = header(http::header::RANGE) else {
        return Wanted::Whole;
    };
    if header(http::header::IF_RANGE).is_some_and(|tag| tag.trim() != etag) {
        return Wanted::Whole;
    }
    let range = range.trim();
    let Some(spec) = range
        .get(..6)
        .filter(|unit| unit.eq_ignore_ascii_case("bytes="))
        .map(|_| &range[6..])
    else {
        return Wanted::Whole;
    };
    if spec.contains(',') {
        return Wanted::Whole;
    }
    let number = |text: &str| {
        let text = text.trim();
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<u64>().ok())
            .flatten()
    };
    let Some((first, last)) = spec.split_once('-') else {
        return Wanted::Whole;
    };
    match (first.trim().is_empty(), last.trim().is_empty()) {
        (true, false) => match number(last) {
            Some(0) => Wanted::Nothing,
            Some(n) => Wanted::Suffix(n),
            None => Wanted::Whole,
        },
        (false, true) => number(first).map_or(Wanted::Whole, |a| Wanted::Span(a, None)),
        (false, false) => match (number(first), number(last)) {
            (Some(a), Some(b)) if a <= b => Wanted::Span(a, Some(b)),
            _ => Wanted::Whole,
        },
        (true, true) => Wanted::Whole,
    }
}

/// `416` with the size, as RFC 9110 §15.5.17 asks.
fn unsatisfiable(size: u64) -> Refusal {
    let mut answer = plain(
        416,
        "the range is not inside the file\n\
         help: ask for a range that starts before the file's size, or for no range",
    );
    set(
        &mut answer,
        http::header::CONTENT_RANGE,
        &format!("bytes */{size}"),
    );
    set(&mut answer, http::header::ACCEPT_RANGES, "bytes");
    Box::new(answer)
}

/// A store's stream as a response body, one chunk at a time. A chunk that
/// fails ends the body with an error: the headers are sent, so the
/// transport closes the connection and the client sees a body shorter
/// than its `Content-Length`, and resumes with `Range` (§13.5, D89).
struct StorageBody(ByteStream);

impl BodyStream for StorageBody {
    fn poll_chunk(&mut self, cx: &mut std::task::Context<'_>) -> Chunk {
        match self.0.as_mut().poll_next(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => Poll::Ready(None),
            // No copy when the store holds the only reference.
            Poll::Ready(Some(Ok(bytes))) => Poll::Ready(Some(Ok(Vec::from(bytes)))),
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(StreamError::new(format!(
                "the file store failed during a download: {e}"
            ))))),
        }
    }
}

/// The body of a `HEAD`: none. A stream, so the transport keeps the
/// `Content-Length` the route set, the size of the body a `GET` would get.
struct Nothing;

impl BodyStream for Nothing {
    fn poll_chunk(&mut self, _cx: &mut std::task::Context<'_>) -> Chunk {
        Poll::Ready(None)
    }
}

fn failed(error: &StorageError) -> Response {
    match error {
        StorageError::NotFound | StorageError::InvalidKey => {
            plain(404, "no file is stored at that address")
        }
        StorageError::TooLarge { .. } => plain(413, &error.to_string()),
        _ => plain(500, "the file store failed; try again"),
    }
}

/// The link to a thumbnail: `{path}/{address}?token=…&thumb=300x200t`,
/// `&fmt=webp` when `size` names a format ([`VariantSpec::with_format`]),
/// and `&q=70` when it names a quality ([`VariantSpec::with_quality`]).
///
/// The size must be one the routes list, and the format one
/// [`RoutesConfig::formats`] lists, or the link answers `400`. A spec with
/// a quality must be in [`RoutesConfig::variants`].
pub fn thumb_url(path: &str, key: &ObjectKey, token: &FileToken, size: VariantSpec) -> String {
    let bare = size.with_format(None);
    let mut url = format!(
        "{path}/{}?token={}&thumb={bare}",
        key.to_hex(),
        token.as_str()
    );
    if let Some(format) = size.format() {
        url.push_str("&fmt=");
        url.push_str(format.as_str());
    }
    if let Some(quality) = size.quality() {
        url.push_str(&format!("&q={quality}"));
    }
    url
}

/// A `srcset` value: one [`thumb_url`] per size, each with its width, as
/// `<img srcset>` reads it: `/files/a?…&thumb=150x150t 150w, …`.
///
/// A size with no fixed width (`0xH`) has no width descriptor to give, so
/// it is left out.
pub fn srcset(path: &str, key: &ObjectKey, token: &FileToken, sizes: &[VariantSpec]) -> String {
    sizes
        .iter()
        .filter(|size| size.width() > 0)
        .map(|size| format!("{} {}w", thumb_url(path, key, token, *size), size.width()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The link to a variant of a preset: [`thumb_url`], then `&r=` with the
/// render revision (`docs/image-variants.md` D110, D131).
///
/// The route ignores the value of `r`; it only makes a new URL after a
/// render change, so a browser that kept the old pixels asks again. Give
/// it a token from [`FileTokens::issue_windowed`], so two page views in one
/// window write the same URL and the browser's cache hits (D123).
pub fn preset_url(path: &str, key: &ObjectKey, token: &FileToken, spec: VariantSpec) -> String {
    format!(
        "{}&r={}",
        thumb_url(path, key, token, spec),
        crate::spec::RENDER_REVISION
    )
}

/// What a `<picture>` needs: one `<source>` per format but the last, and
/// the `<img>` in the last (`docs/image-variants.md` §3.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    /// The `<source>` elements, best format first.
    pub sources: Vec<Source>,
    /// The `<img>`, in the preset's last format: the fallback every
    /// browser reads.
    pub img: Img,
}

/// One `<source type=… srcset=…>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// `image/avif`, `image/webp`, …: the browser skips a type it cannot
    /// read, so the URL never needs `Vary: Accept` (D112).
    pub media_type: &'static str,
    /// One link per width, each with its `w` descriptor.
    pub srcset: String,
}

/// The `<img>` of a [`Picture`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Img {
    /// The widest rung that is at most twice the first: what a browser
    /// with no `srcset` shows.
    pub src: String,
    /// One link per width, each with its `w` descriptor.
    pub srcset: String,
    /// The laid-out width, for a crop preset only: a fit or a scale does
    /// not know the source's aspect.
    pub width: Option<u32>,
    /// The laid-out height, for a crop preset only.
    pub height: Option<u32>,
}

impl Img {
    /// `width` and `height` as attribute pairs, none for a fit or a
    /// scale: a template spreads them onto the `<img>`.
    pub fn dimensions(&self) -> Vec<(&'static str, u32)> {
        match (self.width, self.height) {
            (Some(width), Some(height)) => vec![("width", width), ("height", height)],
            _ => Vec::new(),
        }
    }
}

/// The `<picture>` of `key` in `preset`: a `<source>` per format but the
/// last, each with a `srcset` of every width, and an `<img>` in the last
/// format. Every link is a [`preset_url`] with `token`.
///
/// The routes serve these links when [`RoutesConfig::variants`] holds the
/// preset's specs ([`Presets::specs`](crate::Presets::specs)).
pub fn picture(path: &str, key: &ObjectKey, token: &FileToken, preset: &crate::Preset) -> Picture {
    let set = |format: VariantFormat| {
        preset
            .widths()
            .iter()
            .map(|w| {
                let url = preset_url(path, key, token, preset.spec(*w, format));
                format!("{url} {w}w")
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (last, best) = preset
        .formats()
        .split_last()
        .expect("a preset has a format");
    let first = preset.widths()[0];
    let src_width = preset
        .widths()
        .iter()
        .copied()
        .filter(|w| *w <= first.saturating_mul(2))
        .max()
        .unwrap_or(first);
    let base = preset.base();
    let laid_out = matches!(base.mode(), crate::spec::VariantMode::Crop(_));
    Picture {
        sources: best
            .iter()
            .map(|format| Source {
                media_type: format.media_type(),
                srcset: set(*format),
            })
            .collect(),
        img: Img {
            src: preset_url(path, key, token, preset.spec(src_width, *last)),
            srcset: set(*last),
            width: laid_out.then(|| base.width()),
            height: laid_out.then(|| base.height()),
        },
    }
}

/// The listed variants, as a request names them:
/// `thumb=300x200&fmt=jpeg&q=70, …`.
fn listed(specs: &[VariantSpec]) -> String {
    specs
        .iter()
        .map(|spec| {
            let mut text = format!("thumb={}", spec.with_format(None));
            if let Some(format) = spec.format() {
                text.push_str(&format!("&fmt={format}"));
            }
            if let Some(quality) = spec.quality() {
                text.push_str(&format!("&q={quality}"));
            }
            text
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The sizes, as a reader writes them: `150x150t, 300x200`.
fn sizes(specs: &[VariantSpec]) -> String {
    specs
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether a Content-Security-Policy lets an `<img>` load from `origin`
/// (`scheme://host[:port]`): its `img-src`, or `default-src` without one,
/// or no such directive at all. After a redirect a source's path is not
/// compared (CSP 3), so only the scheme, the host and the port count.
fn img_src_allows(policy: &str, origin: &str) -> bool {
    let mut img = None;
    let mut default = None;
    for directive in policy.split(';') {
        let mut words = directive.split_whitespace();
        let Some(name) = words.next() else { continue };
        let sources: Vec<&str> = words.collect();
        if name.eq_ignore_ascii_case("img-src") && img.is_none() {
            img = Some(sources);
        } else if name.eq_ignore_ascii_case("default-src") && default.is_none() {
            default = Some(sources);
        }
    }
    let Some(sources) = img.or(default) else {
        return true;
    };
    sources.iter().any(|source| source_allows(source, origin))
}

/// One CSP source against an origin. `'self'` never matches: the bucket is
/// another origin.
fn source_allows(source: &str, origin: &str) -> bool {
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    let web = scheme == "http" || scheme == "https";
    let source = source.to_ascii_lowercase();
    if source == "*" {
        return web;
    }
    if source.starts_with('\'') {
        return false;
    }
    // A scheme matches itself, and `http` lets `https` through.
    let scheme_ok = |s: &str| s == scheme || (s == "http" && scheme == "https");
    if let Some(s) = source.strip_suffix(':') {
        if !s.contains(['/', '.']) {
            return scheme_ok(s);
        }
    }
    let (source_scheme, rest) = match source.split_once("://") {
        Some((s, rest)) => (Some(s), rest),
        None => (None, source.as_str()),
    };
    match source_scheme {
        Some(s) if !scheme_ok(s) => return false,
        None if !web => return false,
        _ => {}
    }
    let host_port = rest.split('/').next().unwrap_or("");
    let (source_host, source_port) = split_port(host_port);
    let (host, port) = split_port(authority);
    let host_ok = match source_host.strip_prefix("*.") {
        Some(parent) => host.len() > parent.len() + 1 && host.ends_with(&format!(".{parent}")),
        None => source_host == host,
    };
    let default_port = if scheme == "https" { "443" } else { "80" };
    let port = port.unwrap_or(default_port);
    let port_ok = match source_port {
        Some("*") => true,
        Some(p) => p == port,
        None => port == default_port,
    };
    host_ok && port_ok
}

/// `host:port` as its parts, when what follows the last `:` is a port.
fn split_port(text: &str) -> (&str, Option<&str>) {
    match text.rsplit_once(':') {
        Some((host, port))
            if port == "*" || (!port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())) =>
        {
            (host, Some(port))
        }
        _ => (text, None),
    }
}

fn set(answer: &mut Response, name: http::HeaderName, value: &str) {
    if let Ok(value) = http::HeaderValue::from_str(value) {
        answer.headers_mut().insert(name, value);
    }
}

fn plain(status: u16, message: &str) -> Response {
    let mut answer = http::Response::new(Body::from(message.to_string()));
    *answer.status_mut() =
        http::StatusCode::from_u16(status).unwrap_or(http::StatusCode::INTERNAL_SERVER_ERROR);
    set(
        &mut answer,
        http::header::CONTENT_TYPE,
        "text/plain; charset=utf-8",
    );
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_path_on_this_site_is_a_return_address() {
        assert!(is_local("/posts/new"));
        assert!(is_local("/posts?draft=1"));
        assert!(!is_local("//evil.example"));
        assert!(!is_local("https://evil.example"));
        assert!(!is_local("/\\evil.example"));
        assert!(!is_local("/a\r\nset-cookie: x"));
    }

    #[test]
    fn a_name_outside_ascii_goes_out_twice() {
        assert_eq!(
            attachment(Filename::sanitise("report.pdf").as_ref()),
            "attachment; filename=\"report.pdf\""
        );
        let header = attachment(Filename::sanitise("résumé 2.pdf").as_ref());
        assert_eq!(
            header,
            "attachment; filename=\"r_sum_ 2.pdf\"; filename*=UTF-8''r%C3%A9sum%C3%A9%202.pdf"
        );
        assert!(http::HeaderValue::from_str(&header).is_ok());
        assert_eq!(attachment(None), "attachment; filename=\"download\"");
    }

    #[test]
    fn img_src_is_read_as_a_browser_reads_it() {
        let bucket = "https://b.s3.eu-west-1.amazonaws.com";
        // The default policy of `middleware-security-headers`.
        let base = "default-src 'self'; img-src 'self' data:; object-src 'none'";
        assert!(!img_src_allows(base, bucket));
        assert!(img_src_allows(
            &format!("default-src 'self'; img-src 'self' data: {bucket}"),
            bucket
        ));
        // No img-src: default-src decides; neither: anything loads.
        assert!(!img_src_allows("default-src 'self'", bucket));
        assert!(img_src_allows("default-src https:", bucket));
        assert!(img_src_allows("object-src 'none'", bucket));
        // Wildcards, schemes, ports and paths.
        assert!(img_src_allows("img-src *", bucket));
        assert!(img_src_allows("img-src https://*.amazonaws.com", bucket));
        assert!(!img_src_allows(
            "img-src https://*.b.s3.eu-west-1.amazonaws.com",
            bucket
        ));
        assert!(img_src_allows(
            "img-src b.s3.eu-west-1.amazonaws.com",
            bucket
        ));
        assert!(img_src_allows(
            "img-src https://b.s3.eu-west-1.amazonaws.com/objects/",
            bucket
        ));
        assert!(img_src_allows(
            "img-src https://b.s3.eu-west-1.amazonaws.com:443",
            bucket
        ));
        assert!(!img_src_allows(
            "img-src https://b.s3.eu-west-1.amazonaws.com:8443",
            bucket
        ));
        assert!(!img_src_allows("img-src http://other.example", bucket));
        let minio = "http://localhost:9000";
        assert!(img_src_allows("img-src http://localhost:9000", minio));
        assert!(!img_src_allows("img-src http://localhost", minio));
        assert!(img_src_allows("img-src http://localhost:*", minio));
        assert!(!img_src_allows("img-src https://localhost:9000", minio));
        assert!(!img_src_allows("img-src 'none'", minio));
    }

    #[test]
    fn a_parameter_is_read_by_its_whole_name() {
        assert_eq!(param("token=a.b&thumb=10x10", "thumb"), Some("10x10"));
        assert_eq!(param("xtoken=a&token=b", "token"), Some("b"));
        assert_eq!(param("token=", "token"), None);
        assert_eq!(param("", "token"), None);
    }
}
