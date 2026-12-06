//! Named presets: the only variants a client may ask for
//! (`docs/image-variants.md` D109).
//!
//! A preset is a base size, a ladder of widths, a list of formats and a
//! quality. It stands for one spec per (width, format), and the specs of
//! every preset are the allowed set the routes check before they read a
//! byte. A page names a preset, never a width, so nobody can make the
//! server render a size no page uses.
//!
//! ```
//! use brocanth_image::preset::{Preset, Presets};
//!
//! let card = Preset::parse("card", "300x200", &[300, 600], &["jpeg"], Some(70)).unwrap();
//! let names: Vec<String> = card.specs().map(|s| format!("{s:?}")).collect();
//! assert_eq!(names, ["VariantSpec(300x200.jpeg q70)", "VariantSpec(600x400.jpeg q70)"]);
//!
//! let presets = Presets::new(vec![card]).unwrap();
//! assert_eq!(presets.per_object(), 2);
//! assert!(presets.allows("600x400".parse::<brocanth_image::VariantSpec>().unwrap()
//!     .with_format(Some(brocanth_image::VariantFormat::Jpeg))
//!     .with_quality(Some(brocanth_image::Quality::new(70).unwrap()))));
//! ```

use std::collections::{BTreeMap, HashSet};

use crate::spec::{Quality, VariantFormat, VariantMode, VariantSpec, MAX_VARIANT_DIM};

/// The longest preset name: 24 characters.
pub const MAX_PRESET_NAME: usize = 24;

/// A named set of specs: one base size, a ladder of widths, formats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preset {
    name: String,
    base: VariantSpec,
    widths: Vec<u32>,
    formats: Vec<VariantFormat>,
    quality: Option<Quality>,
}

impl Preset {
    /// A preset from its parts, checked: the name is `[a-z][a-z0-9_]{0,23}`;
    /// the base fixes its width (a crop, a fit, or `Wx0`); the widths go up
    /// and each spec they make stays within [`MAX_VARIANT_DIM`]; there is a
    /// format, each once, and AVIF only in a build with its encoder
    /// ([`AVIF_ENCODER`](crate::AVIF_ENCODER)); a quality needs a lossy
    /// format (JPEG or AVIF) beside it (D114). No widths means the base
    /// width alone.
    ///
    /// # Errors
    /// The first rule broken, as a sentence and a `help:` line that name
    /// the preset as `[image.presets.<name>]` spells it.
    pub fn new(
        name: &str,
        base: VariantSpec,
        widths: Vec<u32>,
        formats: Vec<VariantFormat>,
        quality: Option<Quality>,
    ) -> Result<Self, String> {
        check_name(name)?;
        let at = format!("[image.presets.{name}]");
        if base.width() == 0 {
            return Err(format!(
                "{at} size `{base}` fixes the height only, so a width ladder has nothing to scale\n\
                 help: write the size as `WIDTHx0` to scale to a width, or `WxH` to crop"
            ));
        }
        let base = base.with_format(None).with_quality(None);
        let widths = if widths.is_empty() {
            vec![base.width()]
        } else {
            widths
        };
        if let Some(pair) = widths.windows(2).find(|pair| pair[0] >= pair[1]) {
            return Err(format!(
                "{at} widths go {} then {}, and they must go up, each once\n\
                 help: list the widths from the smallest, such as [300, 600]",
                pair[0], pair[1]
            ));
        }
        if formats.is_empty() {
            return Err(format!(
                "{at} lists no format, so it makes no variant\n\
                 help: set `formats`, best first, such as [\"webp\", \"jpeg\"]; the last is the <img> fallback"
            ));
        }
        for (i, format) in formats.iter().enumerate() {
            if formats[..i].contains(format) {
                return Err(format!(
                    "{at} lists `{format}` twice\nhelp: list each format once"
                ));
            }
            if *format == VariantFormat::Avif && !crate::AVIF_ENCODER {
                return Err(format!(
                    "{at} lists `avif`, and this build has no AVIF encoder\n\
                     help: add the module with `brocanth add image-avif`, or drop `avif` from `formats`"
                ));
            }
        }
        if quality.is_some() && !formats.iter().any(|f| f.is_lossy()) {
            return Err(format!(
                "{at} has a quality, and none of its formats reads one: png and webp are lossless here\n\
                 help: drop `quality`, or add `jpeg` (or `avif` with image-avif) to `formats`"
            ));
        }
        let preset = Self {
            name: name.to_string(),
            base,
            widths,
            formats,
            quality,
        };
        for width in &preset.widths {
            preset.sized(*width).map_err(|reason| {
                format!(
                    "{at} width {width} makes a size past {MAX_VARIANT_DIM} or of no pixels: {reason}\n\
                     help: keep each width, and the height the base gives it, from 1 to {MAX_VARIANT_DIM}"
                )
            })?;
        }
        Ok(preset)
    }

    /// [`Preset::new`] from the words of a config file: `size = "300x200"`,
    /// `widths = [300, 600]`, `formats = ["avif", "jpeg"]`, `quality = 70`.
    ///
    /// # Errors
    /// See [`Preset::new`], and a size, format or quality that does not
    /// parse.
    pub fn parse(
        name: &str,
        size: &str,
        widths: &[u32],
        formats: &[&str],
        quality: Option<u8>,
    ) -> Result<Self, String> {
        check_name(name)?;
        let at = format!("[image.presets.{name}]");
        let base = VariantSpec::parse(size).map_err(|e| format!("{at} size `{size}`: {e}"))?;
        let formats = formats
            .iter()
            .map(|f| {
                VariantFormat::parse(f).map_err(|e| {
                    format!("{at} formats `{f}`: {e}\nhelp: list avif, webp, jpeg or png")
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let quality = quality
            .map(|q| {
                Quality::new(q).map_err(|_| {
                    format!("{at} quality is {q}, outside 1 to 100\nhelp: set `quality` from 1 to 100, such as 70")
                })
            })
            .transpose()?;
        Self::new(name, base, widths.to_vec(), formats, quality)
    }

    /// The name a page asks for.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The base size, with no format and no quality: the mode, the aspect,
    /// and the size an `<img>` of a crop preset is laid out at.
    pub fn base(&self) -> VariantSpec {
        self.base
    }

    /// The widths, smallest first.
    pub fn widths(&self) -> &[u32] {
        &self.widths
    }

    /// The formats, best first; the last is the `<img>` fallback.
    pub fn formats(&self) -> &[VariantFormat] {
        &self.formats
    }

    /// The quality of the lossy formats, or `None` for each encoder's
    /// default (JPEG 82, AVIF 60).
    pub fn quality(&self) -> Option<Quality> {
        self.quality
    }

    /// The spec of one rung in one format. The height follows the base
    /// aspect for a crop or a fit, and stays 0 for a scale. A lossless
    /// format takes no quality.
    pub fn spec(&self, width: u32, format: VariantFormat) -> VariantSpec {
        let quality = if format.is_lossy() {
            self.quality
        } else {
            None
        };
        self.sized(width)
            .expect("each width was checked when the preset was made")
            .with_format(Some(format))
            .with_quality(quality)
    }

    /// One spec per (width, format), widths first within each format.
    pub fn specs(&self) -> impl Iterator<Item = VariantSpec> + '_ {
        self.formats
            .iter()
            .flat_map(move |format| self.widths.iter().map(move |w| self.spec(*w, *format)))
    }

    fn sized(&self, width: u32) -> Result<VariantSpec, crate::ImageError> {
        let base = self.base;
        let height = match base.mode() {
            VariantMode::Scale => 0,
            VariantMode::Crop(_) | VariantMode::Fit => {
                let h = (u64::from(width) * u64::from(base.height()) + u64::from(base.width()) / 2)
                    / u64::from(base.width());
                u32::try_from(h.max(1)).unwrap_or(u32::MAX)
            }
        };
        VariantSpec::new(width, height, base.mode())
    }
}

fn check_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    let rest_ok = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if first_ok && rest_ok && name.len() <= MAX_PRESET_NAME {
        Ok(())
    } else {
        Err(format!(
            "the preset name {name:?} is not a name\n\
             help: start with a lower-case letter, then up to {} lower-case letters, digits or `_`",
            MAX_PRESET_NAME - 1
        ))
    }
}

/// The presets of an application, and the set of specs they allow. Built
/// once at start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Presets {
    by_name: BTreeMap<String, Preset>,
    allowed: HashSet<VariantSpec>,
}

impl Presets {
    /// The presets, by name.
    ///
    /// # Errors
    /// Two presets with one name.
    pub fn new(presets: Vec<Preset>) -> Result<Self, String> {
        let mut out = Self::default();
        for preset in presets {
            out.allowed.extend(preset.specs());
            if let Some(twice) = out.by_name.insert(preset.name.clone(), preset) {
                return Err(format!(
                    "two presets are named `{}`\nhelp: rename one of them",
                    twice.name
                ));
            }
        }
        Ok(out)
    }

    /// The preset named `name`.
    pub fn get(&self, name: &str) -> Option<&Preset> {
        self.by_name.get(name)
    }

    /// Whether some preset makes `spec`: size, format and quality.
    pub fn allows(&self, spec: VariantSpec) -> bool {
        self.allowed.contains(&spec)
    }

    /// Every preset, by name.
    pub fn iter(&self) -> impl Iterator<Item = &Preset> {
        self.by_name.values()
    }

    /// Every spec the presets allow, once each, in name and rung order:
    /// what fills `RoutesConfig::variants` (D130).
    pub fn specs(&self) -> Vec<VariantSpec> {
        let mut seen = HashSet::new();
        self.iter()
            .flat_map(Preset::specs)
            .filter(|spec| seen.insert(*spec))
            .collect()
    }

    /// How many variants one object can have through the presets: the
    /// renders and the stored files per object that `explain` prints.
    pub fn per_object(&self) -> usize {
        self.allowed.len()
    }

    /// The preset names, for a `help:` line.
    pub fn names(&self) -> Vec<&str> {
        self.by_name.keys().map(String::as_str).collect()
    }
}
