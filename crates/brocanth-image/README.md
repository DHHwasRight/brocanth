# brocanth-image

Image variants for brocanth. A variant is a stored or asset image resized,
cropped and re-encoded in a size, a format and a quality that the
application lists. This crate holds the parts that need no store: the size
specification (`300x200t`, `600x0`), the render (sniff, header check,
decode, orientation, resize, encode) and the renderer, which bounds how
many renders run at once and renders each cold variant once.

Use it through `brocanth-storage` (feature `variants`) for stored images.
It depends on no store, so a variant of a file in `assets/` needs no
store either.

## Getting started

```toml
[dependencies]
brocanth-image = { git = "https://github.com/DHHwasRight/brocanth", branch = "main", features = ["codecs"] }
```

| Feature | Default | Adds |
|---|---|---|
| `codecs` | off | `render` and `Renderer`, with the png, jpeg, gif and webp codecs (`image`) and Tokio's blocking pool |
| `avif` | off | the AVIF encoder (`ravif` over `rav1e`, pure Rust): 46 more crates, about 3 MB of binary; an AVIF render takes two permits |

With no feature, the crate parses a spec and links no codec and no async
runtime.

```rust
use brocanth_image::{Quality, VariantFormat, VariantSpec};

let card: VariantSpec = "600x400".parse().unwrap();
let jpeg = card
    .with_format(Some(VariantFormat::Jpeg))
    .with_quality(Some(Quality::new(70).unwrap()));
assert_eq!(jpeg.cache_name(), "r2_600x400_q70.jpeg");
```

Presets are the only variants a client may ask for: a base size, a ladder
of widths, the formats and a quality, checked at start.

```rust
use brocanth_image::{Preset, Presets};

let card = Preset::parse("card", "300x200", &[300, 600], &["webp", "jpeg"], Some(70)).unwrap();
let presets = Presets::new(vec![card]).unwrap();
assert_eq!(presets.per_object(), 4);
```

## Decisions

- **A crate of its own.** An asset image needs pixels and no store, so the
  render cannot live in `brocanth-storage` (`docs/image-variants.md` D108).
- **Pure-Rust codecs.** The decoders read bytes a stranger uploaded. A
  Rust decoder turns a malformed file into an error, where a C decoder can
  turn it into a memory fault (D113).
- **Caps before the decode.** The source's declared pixels are checked from
  its header, and the decoder has a 256 MiB budget (D119).
- **Bounded renders.** Four permits, a wait of at most 10 seconds, then a
  busy answer; one render per source and spec in flight; a deadline of 20
  seconds that frees the request (D118).

See `docs/image-variants.md` for the whole design.
