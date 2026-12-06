//! The bomb rows of `docs/image-variants.md` §10: each guard of §5 stops
//! the file it is for, and the memory it takes on the way has a bound.
//!
//! A test binary of its own, because it installs a global allocator that
//! counts live bytes and their peak (as `stream_memory.rs` does). nextest
//! runs each test in a process of its own; under `cargo test` a lock runs
//! them one at a time.
//!
//! Every fixture is built here from code, not committed as a binary file:
//! a PNG with a forged IHDR, a deflate stream of zeros written bit by bit,
//! a JPEG frame header that declares 30 000 x 30 000.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use brocanth_storage::variants::{derive_variant, render};
use brocanth_storage::{LocalDisk, ObjectInfo, Storage, StorageError, VariantFormat, VariantSpec};

// ---------------------------------------------------------------------------
// The counting allocator
// ---------------------------------------------------------------------------

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to `System` unchanged; the counters are atomics
// and allocate nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            if new_size >= layout.size() {
                let grown = new_size - layout.size();
                let live = LIVE.fetch_add(grown, Ordering::Relaxed) + grown;
                PEAK.fetch_max(live, Ordering::Relaxed);
            } else {
                LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        new
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const MIB: u64 = 1024 * 1024;

/// One measure at a time under `cargo test`, where the tests share a
/// process. Under nextest each has its own.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Runs `work` and answers its result and the peak of live bytes above
/// what was live when it started.
fn measured<T>(work: impl FnOnce() -> T) -> (T, u64) {
    let base = LIVE.load(Ordering::SeqCst);
    PEAK.store(base, Ordering::SeqCst);
    let out = work();
    let peak = PEAK.load(Ordering::SeqCst).saturating_sub(base) as u64;
    (out, peak)
}

fn spec(text: &str) -> VariantSpec {
    VariantSpec::parse(text).unwrap()
}

// ---------------------------------------------------------------------------
// The fixtures
// ---------------------------------------------------------------------------

/// A PNG chunk: length, type, body, CRC.
fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    let mut framed = kind.to_vec();
    framed.extend_from_slice(body);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&framed);
    out.extend_from_slice(&crc32(&framed).to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A PNG that declares `width` x `height` at `depth` bits and colour type
/// `colour`, whose pixel data is `idat`, padded with a text chunk to
/// `pad` bytes in all.
fn png(width: u32, height: u32, depth: u8, colour: u8, idat: &[u8], pad: usize) -> Vec<u8> {
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[depth, colour, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    let filler = pad.saturating_sub(out.len() + idat.len() + 12 * 3);
    if filler > 0 {
        let mut text = b"Comment\0".to_vec();
        text.resize(filler, b'z');
        chunk(&mut out, b"tEXt", &text);
    }
    chunk(&mut out, b"IDAT", idat);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Writes bits least significant first, as deflate packs them.
struct Bits {
    out: Vec<u8>,
    acc: u32,
    used: u32,
}

impl Bits {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            acc: 0,
            used: 0,
        }
    }

    /// `count` bits of `value`, low bit first.
    fn put(&mut self, value: u32, count: u32) {
        self.acc |= value << self.used;
        self.used += count;
        while self.used >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.used -= 8;
        }
    }

    /// A Huffman code: its bits go most significant first.
    fn code(&mut self, code: u32, len: u32) {
        let reversed = code.reverse_bits() >> (32 - len);
        self.put(reversed, len);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.used > 0 {
            self.out.push(self.acc as u8);
        }
        self.out
    }
}

/// A zlib stream that inflates to `n` zero bytes: one fixed-Huffman block
/// of a literal zero, then matches of 258 at distance 1. About 1 byte of
/// stream per 258 of output: the zlib bomb.
fn zlib_zeros(n: u64) -> Vec<u8> {
    let mut bits = Bits::new();
    bits.put(1, 1); // the last block
    bits.put(1, 2); // fixed Huffman codes
    bits.code(0b0011_0000, 8); // literal 0
    let mut left = n - 1;
    while left >= 258 + 3 || left == 258 {
        bits.code(0b1100_0101, 8); // length 258 (code 285)
        bits.code(0, 5); // distance 1
        left -= 258;
    }
    for _ in 0..left {
        bits.code(0b0011_0000, 8);
    }
    bits.code(0, 7); // end of block
    let mut out = vec![0x78, 0x01];
    out.extend(bits.finish());
    // Adler-32 of n zeros: s1 stays 1, s2 adds 1 per byte.
    let adler = ((n % 65_521) << 16) as u32 | 1;
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

/// A JPEG that declares `width` x `height` in its frame header and holds
/// no scan.
fn jpeg_header(width: u16, height: u16) -> Vec<u8> {
    let mut out = vec![0xff, 0xd8];
    let mut sof = vec![8];
    sof.extend_from_slice(&height.to_be_bytes());
    sof.extend_from_slice(&width.to_be_bytes());
    sof.extend_from_slice(&[3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
    out.extend_from_slice(&[0xff, 0xc0]);
    out.extend_from_slice(&((sof.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&sof);
    let sos = [3, 1, 0, 2, 0x11, 3, 0x11, 0, 63, 0];
    out.extend_from_slice(&[0xff, 0xda]);
    out.extend_from_slice(&((sos.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&sos);
    out.extend_from_slice(&[0xff, 0xd9]);
    out
}

/// A WebP whose extended header (`VP8X`) declares a canvas of `width` x
/// `height`, followed by a one-pixel lossless image.
fn webp_header(width: u32, height: u32) -> Vec<u8> {
    let mut vp8x = vec![0, 0, 0, 0];
    vp8x.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
    vp8x.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
    // A VP8L bitstream of 1 x 1: signature, 14 bits of width-1, 14 of
    // height-1, alpha, version, then a few bytes the decoder never reaches.
    let vp8l = [0x2f, 0, 0, 0, 0, 0, 0, 0];
    let mut body = b"WEBP".to_vec();
    body.extend_from_slice(b"VP8X");
    body.extend_from_slice(&(vp8x.len() as u32).to_le_bytes());
    body.extend_from_slice(&vp8x);
    body.extend_from_slice(b"VP8L");
    body.extend_from_slice(&(vp8l.len() as u32).to_le_bytes());
    body.extend_from_slice(&vp8l);
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

// ---------------------------------------------------------------------------
// The rows
// ---------------------------------------------------------------------------

#[test]
fn a_small_png_that_declares_40000_square_is_refused_in_under_a_mebibyte() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let bomb = png(40_000, 40_000, 8, 6, &zlib_zeros(1 << 20), 50_000);
    assert!(
        bomb.len() >= 50_000 && bomb.len() < 60_000,
        "{}",
        bomb.len()
    );
    let (result, peak) = measured(|| render(&bomb, spec("150x150")));
    assert!(
        matches!(
            result,
            Err(StorageError::ImageTooLarge {
                width: 40_000,
                height: 40_000
            })
        ),
        "{result:?}"
    );
    assert!(peak < MIB, "the refusal took {peak} bytes");
}

#[test]
fn a_zlib_bomb_inside_the_pixel_cap_fails_under_the_decode_budget() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // 7000 x 7000 is 49 megapixels: inside the hard cap of 50. At 16-bit
    // RGBA that is 392 MB decoded, past the 256 MiB budget. The pixel data
    // is a deflate stream of zeros that inflates to all of it.
    let (w, h) = (7_000u32, 7_000u32);
    let raw = (1 + u64::from(w) * 8) * u64::from(h);
    let bomb = png(w, h, 16, 6, &zlib_zeros(raw), 0);
    assert!(bomb.len() < 4 * MIB as usize, "{}", bomb.len());
    let (result, peak) = measured(|| render(&bomb, spec("150x150")));
    assert!(matches!(result, Err(StorageError::Image(_))), "{result:?}");
    assert!(peak < 8 * MIB, "the refusal took {peak} bytes");

    // A smaller one, 2000 x 2000 at 8-bit RGB (12 MB decoded), is inside
    // the budget: it decodes, to black, and the peak stays under the budget.
    let (w, h) = (2_000u32, 2_000u32);
    let inside = png(
        w,
        h,
        8,
        2,
        &zlib_zeros((1 + u64::from(w) * 3) * u64::from(h)),
        0,
    );
    let (result, peak) = measured(|| render(&inside, spec("150x150")));
    let variant = result.expect("a black image inside the budget");
    assert_eq!(variant.content_type.as_str(), "image/jpeg");
    assert!(peak < 256 * MIB, "the render took {} MiB", peak / MIB);
}

#[test]
fn a_gif_of_ten_thousand_frames_gives_its_first_in_under_a_second() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut gif = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new_with_speed(&mut gif, 30);
        let frames = (0..10_000u32).map(|i| {
            let shade = (i % 2) as u8 * 255;
            image::Frame::new(image::RgbaImage::from_pixel(
                2,
                2,
                image::Rgba([shade, 0, 0, 255]),
            ))
        });
        encoder.encode_frames(frames).unwrap();
    }
    let started = Instant::now();
    let (result, peak) =
        measured(|| render(&gif, spec("2x2").with_format(Some(VariantFormat::Png))));
    let took = started.elapsed();
    let variant = result.unwrap();
    let first = image::load_from_memory(&variant.bytes).unwrap().to_rgba8();
    // The first frame is black-red 0: one frame, not a blend of many.
    assert_eq!(first.get_pixel(0, 0).0, [0, 0, 0, 255]);
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert!(peak < 4 * MIB, "{peak} bytes");
}

#[test]
fn a_jpeg_and_a_webp_past_20000_are_refused_from_the_header() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let jpeg = jpeg_header(30_000, 30_000);
    let (result, peak) = measured(|| render(&jpeg, spec("150x150")));
    assert!(
        matches!(
            result,
            Err(StorageError::ImageTooLarge {
                width: 30_000,
                height: 30_000
            })
        ),
        "{result:?}"
    );
    assert!(peak < MIB, "{peak} bytes");

    let webp = webp_header(30_000, 30_000);
    let (result, peak) = measured(|| render(&webp, spec("150x150")));
    assert!(
        matches!(
            result,
            Err(StorageError::ImageTooLarge {
                width: 30_000,
                height: 30_000
            })
        ),
        "{result:?}"
    );
    assert!(peak < MIB, "{peak} bytes");
}

#[test]
fn a_truncated_file_is_a_codec_error() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let picture = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(64, 64, |x, y| {
        image::Rgb([x as u8 * 4, y as u8 * 4, 99])
    }));
    // PNG and WebP. A JPEG cut short decodes, its missing rows grey, as a
    // browser shows it: the JPEG decoder is lenient on purpose.
    for format in [image::ImageFormat::Png, image::ImageFormat::WebP] {
        let mut whole = Vec::new();
        picture
            .write_to(&mut std::io::Cursor::new(&mut whole), format)
            .unwrap();
        for cut in [whole.len() / 2, whole.len() - 8, 40] {
            let result = render(&whole[..cut], spec("32x32"));
            assert!(
                matches!(result, Err(StorageError::Image(_))),
                "{format:?} cut at {cut}: {result:?}"
            );
        }
    }
}

#[test]
fn an_output_past_8_mib_caches_nothing() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // 2048 x 2048 of RGBA noise: 16 MiB raw, and noise does not compress.
    let mut seed = 0x2545_f491_u32;
    let noise = image::RgbaImage::from_fn(2048, 2048, |_, _| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        image::Rgba(seed.to_le_bytes())
    });
    let mut source = Vec::new();
    image::codecs::png::PngEncoder::new_with_quality(
        &mut source,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::NoFilter,
    )
    .write_image(noise.as_raw(), 2048, 2048, image::ExtendedColorType::Rgba8)
    .unwrap();
    drop(noise);

    let dir = tempfile::tempdir().unwrap();
    let store = LocalDisk::open(dir.path()).unwrap();
    let key = store.put_blocking(&source, &ObjectInfo::new()).unwrap();
    let png = spec("2048x2048").with_format(Some(VariantFormat::Png));
    let (result, peak) = measured(|| block_on(derive_variant(&store, &key, png)));
    let error = result.unwrap_err();
    assert!(
        matches!(error, StorageError::VariantTooLarge { limit } if limit == 8 * MIB),
        "{error}"
    );
    assert_eq!(block_on(store.get_variant(&key, png)).unwrap(), None);
    // The source, its pixels and the capped output, and no more.
    assert!(peak < 160 * MIB, "{} MiB", peak / MIB);
}

use image::ImageEncoder;

/// Polls a future to its end on this thread. The disk store runs in place
/// outside a runtime, so nothing here needs one.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
}
