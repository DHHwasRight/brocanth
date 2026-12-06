//! The size specification of a derived image, parsed with no image library in
//! the tree.
//!
//! PocketBase's thumb syntax, because it is terse, it is in URLs people have
//! already learned, and there is nothing to improve about it:
//!
//! | Spec     | Meaning                                              |
//! |----------|------------------------------------------------------|
//! | `WxH`    | crop to exactly W by H, anchored at the centre        |
//! | `WxHt`   | crop to exactly W by H, anchored at the top           |
//! | `WxHb`   | crop to exactly W by H, anchored at the bottom        |
//! | `WxHf`   | fit inside W by H, aspect preserved, nothing cropped  |
//! | `0xH`    | scale to height H, width follows the aspect ratio     |
//! | `Wx0`    | scale to width W, height follows the aspect ratio     |
//!
//! # Why this parses with the `codecs` feature off
//!
//! §8.2: a feature that is off means the code is absent. The pixels need
//! `image` (feature `codecs`); a URL segment does not. Keeping the parser
//! out of `codecs` means a router can
//! route `/files/{key}/{spec}`, a cache can key on a spec, and a build with no
//! codecs in it can still answer "that is not a size" with a 400 rather than
//! with a panic or a 500.
//!
//! A spec may also carry a [`VariantFormat`], set by
//! [`VariantSpec::with_format`] and never parsed from the size text: it is
//! `&fmt=` on the routes. `Display` writes it as a suffix, `300x200t.webp`.
//! A spec may carry a [`Quality`] too ([`VariantSpec::with_quality`],
//! `&q=` on the routes).
//!
//! # The cache name
//!
//! A store names a cached variant by [`VariantSpec::cache_name`], not by
//! `Display`: `r2_300x200t_q70.jpeg` holds the [`RENDER_REVISION`], the
//! size, the quality and the format. A change to the render that changes
//! the pixels of one spec (the EXIF orientation, `docs/image-variants.md`
//! D115) bumps the revision, so a store never serves the old pixels under
//! the new name (D117). `Display` stays the URL text, so links keep their
//! spelling.
//!
//! # Two limits that are security rather than taste
//!
//! * **Dimensions are capped at parse time** ([`MAX_VARIANT_DIM`]). A request
//!   for `60000x60000` is refused before anything allocates fourteen gigabytes
//!   to satisfy it. The cap is on the *request*; the cap on what the source
//!   image may declare is separate and lives in
//!   [`MAX_SOURCE_PIXELS`](crate::MAX_SOURCE_PIXELS).
//! * **One spelling per variant.** `007x100` and `7x100` would name the same
//!   image, and a cache keyed on the text would store it twice — or ten
//!   thousand times, which is a cheap way to fill a disk with an image that
//!   was computed once. So leading zeros, `+`, whitespace and uppercase
//!   suffixes are refused, and [`VariantSpec`]'s `Display` is the canonical
//!   spelling the cache path uses.

use crate::ImageError;

/// The largest width or height a derived variant may ask for.
///
/// Four thousand ninety-six covers a retina hero image and refuses a request
/// whose only purpose is to make the server allocate.
pub const MAX_VARIANT_DIM: u32 = 4096;

/// The thumbnail sizes the file routes allow by default: a square crop, a
/// card and a fit. Here and not in `routes`, so the scaffold, which is
/// built without `routes`, writes the same list into a project.
pub const DEFAULT_THUMB_SIZES: &[&str] = &["150x150t", "300x200", "600x600f"];

/// The render revision: a number in every cache name and every variant
/// ETag (`docs/image-variants.md` D117).
///
/// Bump it when a change to the render changes the pixels or the bytes of
/// a spec that already has a cache name. Revision 2 applies the EXIF
/// orientation (D115) and keeps the ICC profile (D116); revision 1 was the
/// name with no prefix. A file of an older revision is an orphan: nothing
/// reads it again.
pub const RENDER_REVISION: u32 = 2;

/// The quality of a lossy encoding, 1 to 100: `&q=` on the routes.
///
/// JPEG and AVIF read it; PNG and WebP are lossless here, and a route refuses
/// a listed variant that pairs a quality with them
/// (`brocanth_storage::routes::FileRoutes::new`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Quality(u8);

impl Quality {
    /// A quality from 1 to 100.
    ///
    /// # Errors
    /// [`ImageError::InvalidSpec`] for 0 or anything past 100.
    pub fn new(value: u8) -> Result<Self, ImageError> {
        if (1..=100).contains(&value) {
            Ok(Self(value))
        } else {
            Err(ImageError::InvalidSpec("a quality is 1 to 100"))
        }
    }

    /// Parses `1` to `100`, digits only, with no leading zero: one spelling
    /// per quality keeps one cache entry per quality.
    ///
    /// # Errors
    /// [`ImageError::InvalidSpec`] for anything else.
    pub fn parse(text: &str) -> Result<Self, ImageError> {
        let refused = ImageError::InvalidSpec("a quality is 1 to 100, digits only");
        if text.is_empty()
            || text.len() > 3
            || !text.bytes().all(|b| b.is_ascii_digit())
            || text.starts_with('0')
        {
            return Err(refused);
        }
        text.parse::<u8>().map_err(|_| refused).and_then(Self::new)
    }

    /// The number, 1 to 100.
    pub fn get(self) -> u8 {
        self.0
    }
}

impl std::fmt::Display for Quality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Where a crop keeps the pixels it keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CropAnchor {
    /// The middle of the image. A face in a portrait usually survives.
    Centre,
    /// The top edge. What a headshot wants.
    Top,
    /// The bottom edge.
    Bottom,
}

/// How the derived image relates to the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VariantMode {
    /// `WxH`, `WxHt`, `WxHb` — the result is exactly W by H and some of the
    /// source is discarded.
    Crop(CropAnchor),
    /// `WxHf` — the result fits inside W by H and may be smaller on one axis.
    Fit,
    /// `Wx0` or `0xH` — one axis is fixed, the other follows the aspect ratio.
    Scale,
}

/// A parsed size specification.
///
/// The fields are private and every constructor checks the same invariants, so
/// a `VariantSpec` that exists is one this crate will render: both dimensions
/// are within [`MAX_VARIANT_DIM`], exactly one of them is zero when the mode is
/// [`VariantMode::Scale`] and neither is zero otherwise.
///
/// It is also a path component, through `Display`, which is safe for the same
/// reason a storage `ObjectKey` is: the text is rendered
/// from two integers and a letter from a fixed set, never echoed from input.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VariantSpec {
    width: u32,
    height: u32,
    mode: VariantMode,
    /// The encoding asked for, or `None` for the crate's choice: JPEG for
    /// an opaque image, PNG for one with alpha.
    format: Option<VariantFormat>,
    /// The quality asked for, or `None` for the encoder's default (JPEG 82).
    quality: Option<Quality>,
}

/// An encoding a variant may be converted to: `&fmt=` on the file routes.
///
/// JPEG, PNG and WebP come with the four decoders `codecs` links: no codec
/// is added for them. WebP is lossless in `image`, so it suits a logo or a
/// screenshot; a photograph is smaller as JPEG, and smaller again as AVIF.
///
/// AVIF is always a value, so a config that names it parses in every
/// build; only a build with the `avif` feature encodes it
/// ([`AVIF_ENCODER`](crate::AVIF_ENCODER)). A preset or a route that lists
/// it in a build without the encoder fails at start, with a `help:` line
/// (`docs/image-variants.md` D141).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VariantFormat {
    /// `jpeg`, at quality 82 unless the spec names one. Transparency is
    /// lost.
    Jpeg,
    /// `png`, lossless.
    Png,
    /// `webp`, lossless.
    WebP,
    /// `avif`, lossy, at quality 60 unless the spec names one. Encoded by
    /// `rav1e` (pure Rust) behind the `avif` feature. Keeps transparency;
    /// drops the colour profile (D116).
    Avif,
}

impl VariantFormat {
    /// Every format, in the order a reader lists them.
    pub const ALL: [VariantFormat; 4] = [
        VariantFormat::Avif,
        VariantFormat::WebP,
        VariantFormat::Jpeg,
        VariantFormat::Png,
    ];

    /// `jpeg`, `png`, `webp` or `avif`: the `fmt` value and the cache
    /// suffix.
    pub fn as_str(self) -> &'static str {
        match self {
            VariantFormat::Jpeg => "jpeg",
            VariantFormat::Png => "png",
            VariantFormat::WebP => "webp",
            VariantFormat::Avif => "avif",
        }
    }

    /// The media type an answer in this format carries.
    pub fn media_type(self) -> &'static str {
        match self {
            VariantFormat::Jpeg => "image/jpeg",
            VariantFormat::Png => "image/png",
            VariantFormat::WebP => "image/webp",
            VariantFormat::Avif => "image/avif",
        }
    }

    /// Whether the encoder reads a quality: JPEG and AVIF. PNG and WebP
    /// are lossless here, so a quality on them is refused (D114).
    pub fn is_lossy(self) -> bool {
        matches!(self, VariantFormat::Jpeg | VariantFormat::Avif)
    }

    /// Parses `jpeg`, `png`, `webp` or `avif`, in lower case. `jpg` is
    /// refused: one spelling per format keeps one cache entry per format.
    ///
    /// # Errors
    /// [`ImageError::InvalidSpec`] for anything else.
    pub fn parse(text: &str) -> Result<Self, ImageError> {
        Self::ALL
            .into_iter()
            .find(|f| f.as_str() == text)
            .ok_or(ImageError::InvalidSpec(
                "a format is avif, jpeg, png or webp",
            ))
    }
}

impl std::fmt::Display for VariantFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for VariantFormat {
    type Err = ImageError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl VariantSpec {
    /// Builds a specification, checking the same invariants
    /// [`VariantSpec::parse`] does.
    ///
    /// # Errors
    /// Returns [`ImageError::InvalidSpec`] when a dimension is zero in the
    /// wrong place, both are zero, or either is over [`MAX_VARIANT_DIM`].
    pub fn new(width: u32, height: u32, mode: VariantMode) -> Result<Self, ImageError> {
        if width > MAX_VARIANT_DIM || height > MAX_VARIANT_DIM {
            return Err(ImageError::InvalidSpec("a dimension is past the limit"));
        }
        match mode {
            VariantMode::Scale => {
                if (width == 0) == (height == 0) {
                    return Err(ImageError::InvalidSpec(
                        "a scale fixes exactly one dimension",
                    ));
                }
            }
            VariantMode::Crop(_) | VariantMode::Fit => {
                if width == 0 || height == 0 {
                    return Err(ImageError::InvalidSpec(
                        "a crop or a fit needs both dimensions",
                    ));
                }
            }
        }
        Ok(Self {
            width,
            height,
            mode,
            format: None,
            quality: None,
        })
    }

    /// Parses `WxH`, `WxHt`, `WxHb`, `WxHf`, `0xH` or `Wx0`.
    ///
    /// # Errors
    /// Returns [`ImageError::InvalidSpec`] for anything else, including a
    /// non-canonical spelling of something valid. The reason is a fixed string
    /// and never repeats the input.
    pub fn parse(text: &str) -> Result<Self, ImageError> {
        if text.len() > 12 {
            return Err(ImageError::InvalidSpec("too long to be a size"));
        }
        let (body, mode_letter) = match text.as_bytes().last() {
            Some(b't') => (&text[..text.len() - 1], Some(b't')),
            Some(b'b') => (&text[..text.len() - 1], Some(b'b')),
            Some(b'f') => (&text[..text.len() - 1], Some(b'f')),
            _ => (text, None),
        };
        let (w, h) = body
            .split_once('x')
            .ok_or(ImageError::InvalidSpec("expected WIDTHxHEIGHT"))?;
        let width = parse_dim(w)?;
        let height = parse_dim(h)?;
        let scaling = width == 0 || height == 0;
        let mode = match (mode_letter, scaling) {
            (None, true) => VariantMode::Scale,
            (None, false) => VariantMode::Crop(CropAnchor::Centre),
            (Some(b't'), false) => VariantMode::Crop(CropAnchor::Top),
            (Some(b'b'), false) => VariantMode::Crop(CropAnchor::Bottom),
            (Some(b'f'), false) => VariantMode::Fit,
            // `0x100f` and `100x0t` are refused rather than quietly treated as
            // `0x100`. There is no crop and no fit to perform when one axis is
            // free, so the suffix means the caller expected something this
            // cannot do, and a silent reinterpretation is a surprise cached
            // under the caller's own URL.
            (Some(_), true) => {
                return Err(ImageError::InvalidSpec(
                    "a free dimension takes no crop or fit suffix",
                ))
            }
            (Some(_), false) => unreachable!("the suffix set is closed above"),
        };
        Self::new(width, height, mode)
    }

    /// The requested width. Zero means "follow the aspect ratio".
    pub fn width(self) -> u32 {
        self.width
    }

    /// The requested height. Zero means "follow the aspect ratio".
    pub fn height(self) -> u32 {
        self.height
    }

    /// How the result relates to the source.
    pub fn mode(self) -> VariantMode {
        self.mode
    }

    /// The encoding asked for. `None` lets the crate choose.
    pub fn format(self) -> Option<VariantFormat> {
        self.format
    }

    /// The same size in another encoding. A spec with a format is cached
    /// apart from the same size without one.
    pub fn with_format(self, format: Option<VariantFormat>) -> Self {
        Self { format, ..self }
    }

    /// The quality asked for. `None` takes the encoder's default.
    pub fn quality(self) -> Option<Quality> {
        self.quality
    }

    /// The same size and format at another quality. A spec with a quality
    /// is cached apart from the same spec without one.
    pub fn with_quality(self, quality: Option<Quality>) -> Self {
        Self { quality, ..self }
    }

    /// The name a store gives this variant: the render revision, the size,
    /// the quality and the format, as `r2_600x400_q70.jpeg` or
    /// `r2_150x150t`. One spelling per spec, and a safe path component:
    /// digits, `r`, `x`, `t`, `b`, `f`, `q`, `_`, `.` and a format name.
    pub fn cache_name(self) -> String {
        let mut name = format!("r{RENDER_REVISION}_{}", self.with_format(None));
        if let Some(quality) = self.quality {
            name.push_str(&format!("_q{quality}"));
        }
        if let Some(format) = self.format {
            name.push('.');
            name.push_str(format.as_str());
        }
        name
    }
}

fn parse_dim(text: &str) -> Result<u32, ImageError> {
    if text.is_empty() || text.len() > 4 {
        return Err(ImageError::InvalidSpec("a dimension is one to four digits"));
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ImageError::InvalidSpec("a dimension is digits only"));
    }
    // `0` is a dimension; `00` and `0100` are not, because they spell a number
    // that already has a spelling.
    if text.len() > 1 && text.starts_with('0') {
        return Err(ImageError::InvalidSpec("a dimension has no leading zero"));
    }
    text.parse()
        .map_err(|_| ImageError::InvalidSpec("a dimension is past the limit"))
}

impl std::fmt::Display for VariantSpec {
    /// The canonical spelling: the size, and `.format` when the spec names
    /// one. The URL text of `&thumb=`; a quality is `&q=` beside it, so it
    /// is not here. A store names a variant by [`VariantSpec::cache_name`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let suffix = match self.mode {
            VariantMode::Crop(CropAnchor::Centre) | VariantMode::Scale => "",
            VariantMode::Crop(CropAnchor::Top) => "t",
            VariantMode::Crop(CropAnchor::Bottom) => "b",
            VariantMode::Fit => "f",
        };
        write!(f, "{}x{}{}", self.width, self.height, suffix)?;
        // `.webp`: a dot cannot occur in a size, so the two spellings never
        // collide, and the text is still a safe path component.
        match self.format {
            Some(format) => write!(f, ".{format}"),
            None => Ok(()),
        }
    }
}

impl std::fmt::Debug for VariantSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.quality {
            Some(quality) => write!(f, "VariantSpec({self} q{quality})"),
            None => write!(f, "VariantSpec({self})"),
        }
    }
}

impl std::str::FromStr for VariantSpec {
    type Err = ImageError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}
