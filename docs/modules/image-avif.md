# `image-avif`

AVIF variants for the presets and &fmt=avif; links the rav1e encoder (pure Rust, large, slow).

The wizard shows it under `image`, in the Data question.

| | |
|---|---|
| Categories | **Renderer** |
| Wizard question | Data |
| Default | off |
| Presets | none |
| Part of | [`image`](image.md), off until you tick it |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-storage` (feature `avif`, which turns on `brocanth-image/avif`) |
| Without it | a preset lists webp, jpeg or png; the AVIF encoder is not linked |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/image_avif.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | [`image`](image.md): the presets and `formats` of `image` are what name `avif`; without them nothing asks for it |
| After | [`image`](image.md) |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | none |
| Contributes | none |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | none |
<!-- end generated: capabilities -->

## What it does

The module writes no file. It turns on the `avif` feature of
`brocanth-storage`, which links the `image` crate's AVIF encoder (`ravif`
over `rav1e`). Then [`image`](image.md), which adapts to it:

- puts `avif` first in the `card` and `hero` sample presets;
- adds `avif_speed` to `[image]`.

A page that shows a preset with `avif` gets a `<source type="image/avif">`
before the other formats; a browser that cannot read AVIF skips it.

## Decisions

- **Pure Rust, opt-in.** `rav1e` encodes in Rust, with no assembly
  (`nasm` is off) and no C. AVIF decode needs `dav1d`, a C library, so an
  AVIF upload stays a file and is never a source.
- **Large and slow.** `rav1e` adds 46 crates to the build (3 MB to a
  release binary) and is 3 to 23 times slower than JPEG to encode (`docs/image-variants.md` §13 has the
  measurements). An AVIF render takes 2 of the `max_renders` permits.
- **`rayon` is linked, not started.** `rav1e` 0.8 depends on
  `av-scenechange`, which depends on `rayon`. A still image encodes on the
  render's own thread; the measurement in `docs/image-variants.md` D142
  shows no thread pool starts.
- **Quality.** AVIF reads a preset's `quality`; with none it encodes at
  60. It keeps transparency and drops the colour profile: the encoder has
  no setter for one.

## Settings

It adds one key to `[image]`:

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `avif_speed` | integer | `8` | `--image.avif_speed` | AVIF encoder speed, from 1 (slow, small) to 10 (fast, larger). |

## Read more

- [`image`](image.md), [`storage-thumbnails`](storage-thumbnails.md)
- [brocanth-image](../../crates/brocanth-image/README.md)
- Source: [`crates/brocanth-storage/src/scaffold.rs`](../../crates/brocanth-storage/src/scaffold.rs), [`crates/brocanth-image/src/render.rs`](../../crates/brocanth-image/src/render.rs)
