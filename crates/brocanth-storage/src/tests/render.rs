//! The render rows of `docs/image-variants.md` §10: the EXIF orientation
//! (D115), the metadata a variant keeps and drops (D116), the quality
//! (D114), the cache name (D117), the output cap (D119) and the AVIF sniff
//! (D128).
//!
//! Every fixture is made here, from code, so a reader sees what each one
//! is: an EXIF block is a TIFF header and one or two IFDs written by hand.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader, Rgb, RgbImage};

use crate::key::ObjectKey;
use crate::local::LocalDisk;
use crate::meta::{ContentType, ObjectInfo};
use crate::rt::block_on;
use crate::spec::{Quality, VariantFormat, VariantSpec, RENDER_REVISION};
use crate::storage::Storage;
use crate::variants::{derive_variant, render, render_capped};
use crate::{StorageError, MAX_SOURCE_PIXELS};

const RED: [u8; 3] = [230, 20, 20];
const GREEN: [u8; 3] = [20, 230, 20];
const BLUE: [u8; 3] = [20, 20, 230];
const WHITE: [u8; 3] = [240, 240, 240];

/// A `w` × `h` image in four solid quarters: red at the top left, green at
/// the top right, blue at the bottom left, white at the bottom right.
fn quarters(w: u32, h: u32) -> RgbImage {
    RgbImage::from_fn(w, h, |x, y| {
        Rgb(match (x < w / 2, y < h / 2) {
            (true, true) => RED,
            (false, true) => GREEN,
            (true, false) => BLUE,
            (false, false) => WHITE,
        })
    })
}

/// A big-endian TIFF block, as an EXIF payload carries it: IFD0 with the
/// orientation, and with `gps` a GPS IFD that holds a latitude reference.
fn exif(orientation: u16, gps: bool) -> Vec<u8> {
    let mut out = b"MM\0\x2a\0\0\0\x08".to_vec();
    let entries: u16 = if gps { 2 } else { 1 };
    out.extend_from_slice(&entries.to_be_bytes());
    // Orientation: tag 0x0112, SHORT, one value, left-justified.
    out.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1]);
    out.extend_from_slice(&orientation.to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    if gps {
        // GPSInfo: tag 0x8825, LONG, the offset of the GPS IFD.
        let gps_at = 8 + 2 + 2 * 12 + 4;
        out.extend_from_slice(&[0x88, 0x25, 0, 4, 0, 0, 0, 1]);
        out.extend_from_slice(&(gps_at as u32).to_be_bytes());
    }
    out.extend_from_slice(&[0, 0, 0, 0]);
    if gps {
        // GPSLatitudeRef: tag 0x0001, ASCII, "N\0".
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&[0x00, 0x01, 0, 2, 0, 0, 0, 2, b'N', 0, 0, 0]);
        out.extend_from_slice(&[0, 0, 0, 0]);
    }
    out
}

/// A colour profile the decoders hand over as they find it. Not a valid
/// ICC profile: nothing in the pipeline parses one, and a recognisable
/// blob shows that the bytes travel unchanged.
fn icc() -> Vec<u8> {
    let mut out = b"brocanth test ICC profile ".to_vec();
    out.resize(512, 0x5a);
    out
}

fn png_with(image: &RgbImage, exif: Option<Vec<u8>>, icc: Option<Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
    if let Some(exif) = exif {
        encoder.set_exif_metadata(exif).unwrap();
    }
    if let Some(icc) = icc {
        encoder.set_icc_profile(icc).unwrap();
    }
    DynamicImage::ImageRgb8(image.clone())
        .write_with_encoder(encoder)
        .unwrap();
    out
}

fn jpeg_with(image: &RgbImage, exif: Option<Vec<u8>>, icc: Option<Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95);
    if let Some(exif) = exif {
        encoder.set_exif_metadata(exif).unwrap();
    }
    if let Some(icc) = icc {
        encoder.set_icc_profile(icc).unwrap();
    }
    DynamicImage::ImageRgb8(image.clone())
        .write_with_encoder(encoder)
        .unwrap();
    out
}

fn webp_with(image: &RgbImage, exif: Option<Vec<u8>>, icc: Option<Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut out);
    if let Some(exif) = exif {
        encoder.set_exif_metadata(exif).unwrap();
    }
    if let Some(icc) = icc {
        encoder.set_icc_profile(icc).unwrap();
    }
    DynamicImage::ImageRgb8(image.clone())
        .write_with_encoder(encoder)
        .unwrap();
    out
}

/// A JPEG segment: marker, then a length that counts itself.
fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0xff, marker];
    out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// `jpeg` with an XMP packet and a comment put after its start marker.
fn with_xmp_and_comment(jpeg: &[u8]) -> Vec<u8> {
    let mut xmp = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    xmp.extend_from_slice(b"<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">camera serial 0451</x:xmpmeta>");
    let mut out = jpeg[..2].to_vec();
    out.extend(segment(0xe1, &xmp));
    out.extend(segment(0xfe, b"shot at home, camera serial 0451"));
    out.extend_from_slice(&jpeg[2..]);
    out
}

fn decoded(bytes: &[u8]) -> DynamicImage {
    image::load_from_memory(bytes).unwrap()
}

fn icc_of(bytes: &[u8]) -> Option<Vec<u8>> {
    ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .unwrap()
        .into_decoder()
        .unwrap()
        .icc_profile()
        .unwrap()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn near(got: [u8; 3], want: [u8; 3], what: &str) {
    for (g, w) in got.iter().zip(want) {
        assert!(
            g.abs_diff(w) <= 24,
            "{what}: got {got:?}, want about {want:?}"
        );
    }
}

fn spec(text: &str) -> VariantSpec {
    VariantSpec::parse(text).unwrap()
}

#[test]
fn each_exif_orientation_comes_out_upright() {
    // Stored 40 x 20. What the top-left corner of the upright image is,
    // per orientation: the corner of the stored image that the EXIF
    // transform moves there.
    let stored = quarters(40, 20);
    let cases: [(u16, [u8; 3], (u32, u32)); 8] = [
        (1, RED, (20, 10)),
        (2, GREEN, (20, 10)),
        (3, WHITE, (20, 10)),
        (4, BLUE, (20, 10)),
        (5, RED, (20, 40)),
        (6, BLUE, (20, 40)),
        (7, WHITE, (20, 40)),
        (8, GREEN, (20, 40)),
    ];
    for (orientation, corner, size) in cases {
        let source = png_with(&stored, Some(exif(orientation, false)), None);
        let png = spec("20x0").with_format(Some(VariantFormat::Png));
        let variant = render(&source, png).unwrap();
        let image = decoded(&variant.bytes).to_rgb8();
        assert_eq!(image.dimensions(), size, "orientation {orientation}");
        near(
            image.get_pixel(1, 1).0,
            corner,
            &format!("orientation {orientation}, top-left corner"),
        );
    }
}

#[test]
fn a_phone_portrait_comes_out_upright() {
    // A phone stores a portrait photo as a landscape frame and says
    // "turn me 90 degrees clockwise" in its EXIF (orientation 6), with the
    // place it was taken beside it.
    let stored = quarters(60, 40);
    let photo = jpeg_with(&stored, Some(exif(6, true)), None);
    for size in ["30x0", "30x30", "30x30t", "40x40f"] {
        let variant = render(&photo, spec(size)).unwrap();
        let image = decoded(&variant.bytes).to_rgb8();
        let (w, h) = image.dimensions();
        if size == "30x0" {
            assert_eq!((w, h), (30, 45), "{size} is a portrait");
        }
        if size == "40x40f" {
            assert!(h > w, "{size} is a portrait: {w}x{h}");
        }
        // Upright, the stored bottom-left (blue) is the top-left.
        near(image.get_pixel(1, 1).0, BLUE, &format!("{size}, top-left"));
    }
}

#[test]
fn a_variant_carries_no_exif_no_xmp_and_no_comment() {
    let stored = quarters(60, 40);
    let jpeg = with_xmp_and_comment(&jpeg_with(&stored, Some(exif(6, true)), None));
    let png = png_with(&stored, Some(exif(6, true)), None);
    let webp = webp_with(&stored, Some(exif(6, true)), None);
    // The fixtures do carry what the variants must not.
    assert!(contains(&jpeg, b"Exif\0\0MM"));
    assert!(contains(&jpeg, b"xmpmeta"));
    assert!(contains(&png, b"eXIf"));
    assert!(contains(&webp, b"EXIF"));
    for (name, source) in [("jpeg", &jpeg), ("png", &png), ("webp", &webp)] {
        for format in [
            None,
            Some(VariantFormat::Jpeg),
            Some(VariantFormat::Png),
            Some(VariantFormat::WebP),
        ] {
            let variant = render(source, spec("30x30").with_format(format)).unwrap();
            let bytes = &variant.bytes;
            let what = format!("{name} source, {format:?}");
            assert!(!contains(bytes, b"Exif"), "{what}: an Exif block");
            assert!(!contains(bytes, b"eXIf"), "{what}: an eXIf chunk");
            assert!(!contains(bytes, b"EXIF"), "{what}: an EXIF chunk");
            assert!(!contains(bytes, b"MM\0\x2a"), "{what}: a TIFF header");
            assert!(!contains(bytes, b"xmpmeta"), "{what}: XMP");
            assert!(!contains(bytes, b"ns.adobe.com"), "{what}: XMP");
            assert!(!contains(bytes, b"serial 0451"), "{what}: the serial");
        }
    }
}

#[test]
fn the_colour_profile_goes_with_the_pixels() {
    let stored = quarters(40, 40);
    let sources = [
        ("png", png_with(&stored, None, Some(icc()))),
        ("jpeg", jpeg_with(&stored, None, Some(icc()))),
        ("webp", webp_with(&stored, None, Some(icc()))),
    ];
    for (name, source) in &sources {
        assert_eq!(icc_of(source), Some(icc()), "the {name} fixture has one");
        for format in [VariantFormat::Jpeg, VariantFormat::Png, VariantFormat::WebP] {
            let variant = render(source, spec("20x20").with_format(Some(format))).unwrap();
            assert_eq!(
                icc_of(&variant.bytes),
                Some(icc()),
                "{name} source, {format} variant"
            );
        }
    }
    // A source with no profile gives a variant with none.
    let bare = render(&png_with(&stored, None, None), spec("20x20")).unwrap();
    assert_eq!(icc_of(&bare.bytes), None);
}

#[test]
fn a_lower_quality_is_fewer_bytes() {
    // A gradient with detail, so the quality has something to drop.
    let image = RgbImage::from_fn(200, 200, |x, y| {
        Rgb([
            (x * 7 % 256) as u8,
            (y * 13 % 256) as u8,
            ((x ^ y) % 256) as u8,
        ])
    });
    let source = png_with(&image, None, None);
    let jpeg = spec("200x200").with_format(Some(VariantFormat::Jpeg));
    let at = |q: u8| {
        render(&source, jpeg.with_quality(Some(Quality::new(q).unwrap())))
            .unwrap()
            .bytes
            .len()
    };
    let (low, high) = (at(40), at(90));
    assert!(
        low < high,
        "quality 40 is {low} bytes, quality 90 is {high}"
    );
    // No quality is the default, 82: between the two.
    let default = render(&source, jpeg).unwrap().bytes.len();
    assert!(
        low < default && default < high,
        "{low} < {default} < {high}"
    );
}

#[test]
fn the_cache_name_is_one_spelling_per_spec() {
    let r = RENDER_REVISION;
    let q70 = Some(Quality::new(70).unwrap());
    let cases = [
        (spec("150x150t"), format!("r{r}_150x150t")),
        (spec("300x0"), format!("r{r}_300x0")),
        (
            spec("600x400").with_format(Some(VariantFormat::Jpeg)),
            format!("r{r}_600x400.jpeg"),
        ),
        (
            spec("600x400")
                .with_format(Some(VariantFormat::Jpeg))
                .with_quality(q70),
            format!("r{r}_600x400_q70.jpeg"),
        ),
        (
            spec("600x600f").with_quality(q70),
            format!("r{r}_600x600f_q70"),
        ),
    ];
    let mut seen = std::collections::HashSet::new();
    for (spec, name) in cases {
        assert_eq!(spec.cache_name(), name);
        assert!(seen.insert(name.clone()), "{name} names two specs");
        // `Display` is the URL text, and it does not change.
        assert!(!spec.to_string().starts_with('r'));
        // A safe path component, in every store.
        assert!(crate::bucket::ObjectPath::parse(&format!("variants/{name}")).is_ok());
    }
    assert_eq!(RENDER_REVISION, 2);
}

#[test]
fn a_quality_is_one_spelling_from_1_to_100() {
    for good in ["1", "70", "100"] {
        assert_eq!(Quality::parse(good).unwrap().to_string(), good);
    }
    for bad in [
        "", "0", "070", "101", "255", "1000", "7O", " 70", "+70", "-1",
    ] {
        assert!(Quality::parse(bad).is_err(), "{bad:?}");
    }
    assert!(Quality::new(0).is_err());
    assert!(Quality::new(101).is_err());
}

#[test]
fn a_variant_past_the_output_cap_is_refused_and_not_cached() {
    let noise = RgbImage::from_fn(64, 64, |x, y| {
        let n = x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503);
        Rgb([n as u8, (n >> 8) as u8, (n >> 16) as u8])
    });
    let source = png_with(&noise, None, None);
    let png = spec("64x64").with_format(Some(VariantFormat::Png));
    let whole = render(&source, png).unwrap().bytes.len() as u64;
    assert!(matches!(
        render_capped(&source, png, MAX_SOURCE_PIXELS, whole - 1),
        Err(StorageError::VariantTooLarge { .. })
    ));
    assert!(render_capped(&source, png, MAX_SOURCE_PIXELS, whole).is_ok());

    // Through a store: nothing is cached, and the error says what to do.
    let dir = tempfile::tempdir().unwrap();
    let store = LocalDisk::open(dir.path()).unwrap();
    let key = store.put_blocking(&source, &ObjectInfo::new()).unwrap();
    let error = block_on(crate::variants::derive_capped(
        &store,
        &key,
        png,
        MAX_SOURCE_PIXELS,
        whole - 1,
    ))
    .unwrap_err();
    assert!(matches!(error, StorageError::VariantTooLarge { .. }));
    assert!(error.to_string().contains("help:"), "{error}");
    assert_eq!(block_on(store.get_variant(&key, png)).unwrap(), None);
}

#[test]
fn a_variant_is_cached_under_its_cache_name() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalDisk::open(dir.path()).unwrap();
    let source = png_with(&quarters(40, 40), None, None);
    let key = store.put_blocking(&source, &ObjectInfo::new()).unwrap();
    let thumb = spec("20x20")
        .with_format(Some(VariantFormat::Jpeg))
        .with_quality(Some(Quality::new(70).unwrap()));
    block_on(derive_variant(&store, &key, thumb)).unwrap();
    let hex = key.to_hex();
    let file = dir
        .path()
        .join("variants")
        .join(&hex[0..2])
        .join(&hex[2..4])
        .join(&hex)
        .join(format!("r{RENDER_REVISION}_20x20_q70.jpeg"));
    assert!(file.is_file(), "{file:?}");
    // The same spec at another quality is another file.
    let other = thumb.with_quality(Some(Quality::new(71).unwrap()));
    assert_eq!(block_on(store.get_variant(&key, other)).unwrap(), None);
    let _: &ObjectKey = &key;
}

#[test]
fn avif_sniffs_and_shows_inline_but_is_never_a_source() {
    // The start of an AVIF file: a box size, `ftyp`, the brand `avif`.
    let mut avif = vec![0, 0, 0, 0x1c];
    avif.extend_from_slice(b"ftypavif\0\0\0\0avifmif1miaf");
    let sniffed = ContentType::sniff(&avif).unwrap();
    assert_eq!(sniffed.as_str(), "image/avif");
    assert!(sniffed.is_safe_to_inline());
    assert!(!sniffed.is_image());
    // An image sequence is not taken, nor a near miss.
    let mut avis = avif.clone();
    avis[8..12].copy_from_slice(b"avis");
    assert_eq!(ContentType::sniff(&avis), None);
    assert_eq!(ContentType::sniff(b"\0\0\0\x1cftypavi"), None);
    // The render refuses it before a decoder sees it.
    assert!(matches!(
        render(&avif, spec("10x10")),
        Err(StorageError::NotAnImage)
    ));
    // Stored, it keeps its type and shows inline.
    assert_eq!(ContentType::resolve(&avif, None).as_str(), "image/avif");
}
