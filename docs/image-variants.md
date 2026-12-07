# Image variants: resized and re-encoded images, for uploads and `assets/`

Status: accepted (2026-12-06): the owner took every recommendation in §12.
Phases 1 to 4 are built (2026-12-06), phase 5 on 2026-12-07; §13 has the state of each phase. It extends
`docs/object-storage.md`, so the decisions number on from D106 (D107 to
D129, and D130 on for what the build changed). The shape follows §13 of that page: what exists, goals,
decisions, API, failure modes, tests, options, questions, phases.

Read first: `crates/brocanth-image/src/spec.rs`, `render.rs`,
`renderer.rs`; `crates/brocanth-storage/src/variants.rs`, `routes.rs` (the
`?thumb=` branch), `token.rs`; `crates/brocanth-assets`;
`docs/modules/image.md`, `docs/modules/storage-thumbnails.md`;
`docs/object-storage.md` D2, D27, D30, D49, D85.

Two words, used with one meaning each on this page:

- **A stored image** is an object in a store: the default store or a
  named one (D19), for example a public `storage-s3@public` bucket for
  shared images.
- **An asset image** is a file in the project's `assets/` directory.
  `brocanth_assets::assets!` embeds it in the binary and publishes it at
  a fingerprinted path (`/img/hero.a1b2c3d4.png`).

## 0. Decisions, one line each

| # | Decision | Reason |
|---|---|---|
| D107 | One render pipeline for two sources: stored images (the `?thumb=` route of today, extended) and asset images (a new route). | The caps, the encoders and the permits must be the same for both. Two pipelines drift, and the weaker one is the one an attacker finds. |
| D108 | A new crate, `brocanth-image`, holds the spec, the presets, the render and the renderer (permits, single flight). Feature `codecs` links `image`; feature `avif` adds the AVIF encoder. `brocanth-storage` feature `variants` depends on it and re-exports `VariantSpec`, `VariantFormat` and `variants::*` at their current paths. | An asset image needs pixels and no store. Today the render is inside `brocanth-storage`, so asset variants would pull a store into a project that has none. The re-exports keep every current `use` line and every golden. |
| D109 | The client asks only for a variant that the application lists. The unit of the list is a **named preset**: a base size, a ladder of widths, a list of formats and a quality. The allowed set is the specs of every preset, plus `thumb_sizes` × `formats` as today. No signed parameters. | The file token already authorizes the object (`token.rs:50`: "a token names an object, not a variant"). A list bounds the renders and the stored files per object to a number `explain` can print. A signature over free parameters proves only that the server minted the URL, and server code that mints a width from user input still makes the set unbounded. |
| D110 | The URL of a stored variant stays `?thumb=<size>&fmt=<format>`, and gains `&q=<quality>` and `&r=<revision>`. The route checks the triple (size, format, quality) against the allowed set before it reads a byte. It ignores the value of `r`. | Every current link stays valid. `r` only busts a browser cache after a render change (D117); a request with an old `r` gets the current render. |
| D111 | The URL of an asset variant is a path: `{prefix}/r{REV}/{published path}/{spec}.{format}`, for example `/_img/r2/img/hero.a1b2c3d4.png/600x0_q70.avif`. The prefix is `/_img` by default. A format is required. | A path, not a query, so a static export can write it as a file (D129), and the last extension names the bytes, so a static host sends the right type. The fingerprint and the revision are in the path, so the answer is immutable. |
| D112 | The URL names the format. No `Accept` negotiation, no `Vary`. The helper writes `<picture>` with one `<source type=…>` per format, best first. | One URL is one image, so a CDN caches it with no `Vary: Accept` and no cache split by `Accept` strings. The browser picks the format from `type`, which it knows better than the server. This keeps the decision in `docs/modules/image.md`. |
| D113 | The library stays `image` 0.25 (pure Rust, already linked). AVIF encode comes from its `avif` feature (`ravif` over `rav1e`, pure Rust), with no assembly and no `rayon`, behind `brocanth-image/avif` and the opt-in module `image-avif`. No lossy WebP, no libvips, no ImageMagick. | The decoders face bytes a stranger uploaded. A pure-Rust decoder turns a malformed file into an error, where a C decoder can turn it into a memory fault. Lossy WebP exists only in C (`libwebp`). AVIF covers "small lossy image for a modern browser". §8 has the table. |
| D114 | Quality is part of a preset: 1 to 100. Defaults: JPEG 82 (as today), AVIF 60. WebP stays lossless, so a WebP preset with a quality fails at `configure`. | A photograph and a logo need different qualities, and a fixed 82 is too high for AVIF. A quality that does nothing must fail loud, not be ignored. |
| D115 | The render applies the EXIF orientation before the resize. | Today a portrait photo from a phone comes out on its side (`variants.rs:176`: no orientation read). `image` 0.25.10 reads it (`ImageDecoder::orientation`) and applies it (`DynamicImage::apply_orientation`). |
| D116 | A variant carries no EXIF, no XMP and no comment. It keeps the ICC profile on JPEG, PNG and WebP when the source has one. AVIF drops it. The original keeps its bytes (non-goal, question 7). | EXIF holds the GPS position, the time and the camera serial. The encoders write none of it unless asked. The ICC profile holds colour only; without it a Display P3 photo looks dull. `image`'s AVIF encoder has no ICC setter. |
| D117 | A **render revision** (`REV`, a constant, 2 after D115) is in the cache name and the ETag. The stores name a variant by `VariantSpec::cache_name()` (`r2_600x400_q70.avif`), not by `Display`. | D115 changes the pixels of the same spec. Without a revision the store serves the old, wrong rotation for ever. `Display` stays the URL text, so links do not change. |
| D118 | The renderer: weighted permits (`max_renders` = 4; a JPEG, PNG or WebP takes 1, an AVIF takes 2); a wait of at most `render_wait` (10 s), then 503 with `Retry-After`; one render per (source, spec) in flight in a process (single flight); a short negative cache for a source that failed to decode; a deadline (20 s) after which the request gets 503 and the render ends in the background and caches. The work stays on the blocking pool. | Today the bound is a fixed 4 (`variants.rs:78`) with no wait limit and no single flight, so 50 cold requests for one image take 50 turns. A CPU task on the blocking pool cannot be stopped, so the deadline frees the request, not the CPU. The permits bound the CPU. |
| D119 | The guards of today stay: source bytes from `meta` before a read (64 MiB), declared pixels from the header (`max_pixels`, 24 M; hard cap 50 M), dimensions (20 000), decoder budget (256 MiB), requested dimensions (4096). New: an output cap of 8 MiB; the first frame only of an animated GIF, PNG or WebP; preset widths checked at `configure`; `check --deploy` warns past 48 variants per object. | Each guard stops a different bomb (§5). The output cap stops a 4096 × 4096 PNG from filling the store. The count warning makes the cost of a long preset list visible before production. |
| D120 | Where variants live: a stored image's variants stay in its store, under `variants/` (D27, unchanged). An asset image's variants live in an in-process cache with a byte bound (`assets_cache_bytes`, 32 MiB). | A stored variant must reach every instance, so it lives with the object. An asset is in the binary, so each instance can make its own variants, and a CDN in front keeps them. A store for asset variants would need a store in a project that has none (D108). |
| D121 | Invalidation: none for a source change, because an address never changes its bytes and a delete takes the variants (D2). A revision bump and a removed preset leave orphans, which `image-sweep` reports and `--apply` deletes. `Storage` gains `variants(key)` and `drop_variants(key, keep)`, with defaults that answer a new `StorageError::Unsupported`, forwarded by every wrapper. | The address is the content or a random key with first-owner metadata (the first-owner rule in `storage.rs`), so a variant cannot go stale. Orphans cost disk only, so a report first, as for the reconcile (D42). |
| D122 | HTTP: ETag `"<hex>-<cache name>"`; `Cache-Control: private, max-age=<token time left>` with a token, `public, max-age=31536000, immutable` without one (a public store, an asset); `Accept-Ranges: none`, and a `Range` header gets the whole variant (200); `nosniff`; no `Vary`. | A variant is small and buffered (D85), so a range buys nothing. Today the private max-age is the whole TTL even when the token has less time left, so a browser can keep a URL that already fails. |
| D123 | Stable links: `FileTokens::issue_windowed(key, window)` floors the expiry to a multiple of the window (`ttl / 2`). Every token for one object in one window is the same string. Its life is between `ttl / 2` and `ttl`. The token format does not change. The image helpers use it. | Today a token holds `now + ttl`, so each page view writes new URLs and the browser downloads each image again. The HMAC is deterministic, so a floored expiry gives the same token. A token never lives longer than today. |
| D124 | A redirecting store keeps proxying variants. | D30 holds: a variant is small and this process's own, and a signed URL refuses `HEAD`. |
| D125 | Modules: `image` (exists) gains the presets and the `picture` helper. `image-avif` (new, part of `image`, off) turns on the AVIF feature. `image-assets` (new, off) adds the asset route; it needs no store. `storage-thumbnails` keeps its surface. | Nothing ships unless asked (PLAN §8). AVIF adds a large encoder to the build, so only a project that asks for it links it. |
| D126 | Config: a new `[image]` section, CLI first: `--image.max_renders=2`, `--image.presets.card.widths=[300,600]`. `[storage_routes] thumb_sizes`, `formats` and `max_pixels` stay where they are. | One section for what the stores and the assets share. Old keys stay, so no project changes on an upgrade. |
| D127 | Backoffice: the Files tab detail lists the cached variants of a file (name, size) and offers "Drop variants" (`files.edit`). The preview uses the first preset, else the first thumbnail size (as §10.9 today). | Staff can free the space of one file, or force a new render after a complaint, without a shell. The wire carries names and sizes, never bytes (D86). |
| D128 | `ContentType::sniff` recognises AVIF (`ftypavif`), and AVIF is safe to inline. `is_image` (what the render decodes) stays PNG, JPEG, GIF and WebP. | The route sniffs a cached variant to set its type (`variants.rs:137`). AVIF decode needs `dav1d`, a C library, so an AVIF upload stays a file, not a source. |
| D129 | Later phase: with `static`, `image-assets` writes every asset image × preset spec into `dist/` at its D111 path, and lifts the `static` conflict for `image-assets` only. | Asset images are known at build time, so a static site can have variants too. Stored images still need a server. |
| D130 | Phase 1 serves a quality through `RoutesConfig::variants`: a list of whole specs (size, format, quality) the route allows beside `thumb_sizes` × `formats`. Phase 4 fills it from the presets. `FileRoutes::new` refuses a quality on PNG, WebP or no format, with a `help:` line. (Phase 1, 2026-12-06.) | D110 needs an allowed set with qualities before the presets exist. One list keeps one membership test, and phase 4 changes what fills it, not the route. |
| D131 | `thumb_url` gains `&q=` and not yet `&r=`. `&r=` comes with the stable links of phase 4 (`preset_url`, `picture`, D123). The route reads no `r` today either. (Phase 1.) | A link holds a fresh token at each call, so `r` busts no cache yet. The generated helper tests assert the link text, so `r` now would change generated output for no gain. |
| D132 | A source that is not an image stays a 415, not the 404 of §6. A decode failure is a 422 with a `help:` line; an output past the cap is a 422 that names a smaller size or a lossy format. (Phase 1.) | 415 is what the routes answered before this page, and the route tests assert it. "Unsupported media type" is the right word for a PDF asked for a thumbnail. |
| D133 | The `max-age` from the token's time left (D122) applies to the file itself too, not to variants only. (Phase 1.) | The fault is the same for the original: a browser kept a link that already failed. One line, one rule. |
| D134 | A truncated JPEG decodes, its missing rows grey: the JPEG decoder is lenient, as browsers are. The truncated-file row of §10 holds for PNG and WebP. A colour profile past 1 MiB is dropped, not copied. (Phase 1.) | Leniency is `image`'s choice for JPEG and matches what a browser shows for the original. A real profile is a few kilobytes; a huge one would make every variant of the source heavy. |
| D135 | Phase 2 sets `max_renders`, `render_wait` and the deadline in code: `RenderLimits` on a `Renderer`, which `RoutesConfig::renderer` carries (`Renderer::shared()` by default, one per process). The generated settings come with the `[image]` section in phase 4 (D126). (Phase 2, 2026-12-06.) | A key under `[storage_routes]` now would move to `[image]` in phase 4 and break each project that set it. The defaults are the owner's answer to question 11, so no project needs to change them before phase 4. |
| D136 | `RenderLimits` holds `max_renders`, `render_wait` and `deadline`. `max_pixels` stays per route (`RoutesConfig::max_pixels`) and the output cap is a constant. Every format weighs 1 today; `avif_weight` joins with the AVIF encoder in phase 4. The permits are taken before the source is read. (Phase 2.) | Each route has its own pixel cap already (D119). A weight with no format to give it to is dead code; the weighted path itself is built and tested at weight 2. Requests that wait hold no source bytes, so a burst costs no memory. |
| D137 | A flight runs on a task of its own and caches into the store of the request that started it. A request that joins it from another store gets the bytes and caches nothing. `derive_variant` and `derive_variant_with`, which borrow a store, get the permits, the wait and the negative cache, but no flight and no deadline; the routes use `derive_variant_on`, which owns the store. Outside a Tokio runtime a render runs in place with no clock. (Phase 2.) | A task cannot hold a borrowed store, and the deadline only frees a request if the render can go on without it. Two stores holding one address hold the same bytes (content address) or a random key no other store has, so the miss costs one render. |
| D138 | A store that fails `put_variant` still serves the variant, and the error is dropped: this crate links no logger. The next request renders again. A decode failure (`StorageError::Image`) goes into the negative cache for 10 minutes, 1024 sources; an output past the cap does not, as it depends on the spec. (Phase 2.) | §6 says "served". A log line needs a logging dependency the storage crate does not have; the cost of the silent miss is one render. |
| D139 | `brocanth-image` has its own error, `ImageError`. `VariantSpec::parse`, `VariantFormat::parse` and `Quality::new` now answer it, not `StorageError`; `StorageError` converts from it variant for variant, with the same messages (`Codec` is `Image`; `Stopped`, a render with no outcome, is `Backend`). `derive_variant`, `render` and the routes still answer `StorageError`. (Phase 3, 2026-12-06.) | The image crate cannot name a storage error: it knows no store (D108). `?` converts at every caller that returns `StorageError`, and no test, golden or generated file matched the variant of a parse error, so the one change a caller sees is the type name of a parse error. |
| D140 | `brocanth_storage::Renderer` is a handle on `brocanth_image::Renderer`, not a re-export: every clone, `Renderer::shared()` and the image renderer under it (`Renderer::image()`, `From`) hold the same permits. The image renderer's flight takes its work as a future, keyed by the outcome's type, 32 bytes that name the source and the spec, so the store's flight still reads the source and caches inside the task (D137). (Phase 3.) | The work of a stored variant's flight (read, render, cache) needs a store, and the image crate has none. A handle keeps that method beside the store and keeps every path and test of phases 1 and 2 as they were; one set of permits per process still holds (D107). |
| D141 | `VariantFormat::Avif` is always a value; `brocanth_image::AVIF_ENCODER` says whether the build encodes it. `Preset::new` and `FileRoutes::new` refuse `avif` without the encoder, with a `help:` line that names `brocanth add image-avif`. The cache name and `Display` are unchanged for the three old formats. (Phase 4, 2026-12-06.) | §3.1 put the variant behind `#[cfg(feature = "avif")]`. Feature unification turns it on for a whole build, so every exhaustive `match` downstream would compile or not by a feature another crate chose, and the CLI (no codecs) could not parse a config that names `avif` to check it. A value that always parses and fails at start says what to do. |
| D142 | The `avif` feature links `rayon` (through `rav1e` 0.8, whose `av-scenechange` dependency takes it with no feature to turn off). No pool starts: the measured process holds one thread after 60 AVIF encodes, because a still image encodes on the render's own thread (`ravif` has no `threading` feature on, `rav1e` no `threading`). The §13 gate "`cargo tree -e features -i rayon` empty" is replaced by "no thread starts in an AVIF encode". No `cc`, `nasm` or `-sys` crate is added. (Phase 4.) | `image` 0.25.10 needs `ravif` 0.13, which needs `rav1e` 0.8; no version of the chain avoids `av-scenechange`. What D113 guards against is a thread pool a library starts in an application, not a crate in the lock; the measurement checks that. A future `rav1e` that runs scene detection on a still image would start the pool, so the bench in §13 is the check to repeat on an upgrade. |
| D143 | Presets are records: `[image.presets.<name>]` in the config file and the plugin's `Default` hold them, with no flag and no environment variable. The scalar keys of `[image]` (`max_renders`, `render_wait`, `deadline`, `avif_speed`) are declared settings with flags (`--image.max_renders=2`). The file's presets replace the default set. (Phase 4.) | A declared setting is a path through the settings struct (the generated `defaults()` reads `image.presets.card.size` as a field), and a preset's name is the project's, not the module's. "A list of records has no declaration and no flag" is the scaffold's rule already. D126's `--image.presets.card.quality=60` is the one example this drops. |
| D144 | The `image` module writes a plugin, `Images`, over `[image]`. At `configure` it checks the presets, builds a `Renderer` from the limits, and puts both on the services; `storage-routes` reads them at `after_config` and fills `RoutesConfig::variants` from `Presets::specs()` and `RoutesConfig::renderer` (D130, D135). Named stores take both through `..base.clone()`. `picture(ctx, &key, "card")` and `picture_in` mint a windowed token with window `ttl / 2`. (Phase 4.) | One renderer per process, as D140 asks, and the presets are the allowed set, as D109 asks, with no second copy in `[storage_routes]`. Services decouple the order of the two plugins. |
| D145 | Phase 4 writes the `image` scaffold changes that §13 put in phase 6: the sample presets, `picture`, and `src/components/picture.rsx` with `rsx`, compiled by `pub mod components { rsx::load_dir!("src/components"); }` in `src/pages/mod.rs`. `Img::dimensions()` gives `width` and `height` as a spread, because a template cannot leave an attribute out on `None`. Every golden changes by one line (the absent `image-avif`) and the `AGENTS.md` digest; the `image` shapes, `storage-named` and `everything` change in substance. (Phase 4.) | The manual check of phase 4 is a page that renders a `<picture>`, which needs the helper, the component and a preset in the project. Phase 6 keeps `image-assets`, the `explain` count and the `check --deploy` warning. |
| D146 | `RenderLimits` gains `avif_weight` (2) and `avif_speed` (8). The speed is not in the cache name: it changes the bytes, not what a browser shows. AVIF encodes at quality 60 when a spec names none, keeps alpha and drops the ICC profile (D116). No `avif_max_width`: the measured 1600 px encode (p95 1.4 s at speed 8) is far inside the 20 s deadline (question 11). (Phase 4.) | A speed is a CPU bound, as the permits are; the render reads it, so the renderer carries it. |
| D147 | `Storage` gains a third method, `variant_inventory()`: the `VariantInventory` of the store (a bucket, a disk through an `FsBucket`, or the Postgres pool), `None` by default, forwarded by `Arc`, `Deferred` and `Indexed`. `RoutesConfig::served()` gives the cache names the routes serve (each preset spec, and each `thumb_sizes` size with no format and in each of `formats`) as `ServedVariants`; with `image`, the generated `storage_routes` plugin puts it on the services, and `image-sweep` reads it there. `keep` is `&(dyn for<'n> Fn(&'n str) -> bool + Sync)`. (Phase 5, 2026-12-07.) | §3.2 left open how the command finds each store's inventory. A store knows its own backend, so the generated command needs no backend code and no index: one loop over the default store and each named one. A sweep that keeps exactly what the routes serve cannot drift from them, and `[storage_routes]` is not read twice. `async-trait` names the elided lifetime of `Fn(&str)`, so the bound is written out. |
| D148 | The sweep judges each cached variant in this order: its object is gone (orphaned), its name lacks `r{REV}_` (old revision), no route serves it (not served); else it stays. One shard at a time, as the reconcile (D42). A bucket lists `objects/<shard>/` only when the shard holds a variant; Postgres has no orphan (the foreign key), so it lists no object. `--apply` drops through `Storage::drop_variants`, which lists the object again, and asks `exists` once more before it drops an orphan's variants. (Phase 5.) | Orphans exist on a disk and a bucket after a delete that stopped half-way; one listing per shard finds them without a `head` per object. A second look before a drop keeps the variants of an object uploaded since the listing. |
| D149 | Files tab: `FilesData::variants` is checked under the policy's `view` and `files.read`, `FilesData::drop_variants` under `delete` and `files.edit`; "Drop variants" drops every variant of the file, with no confirmation. Both methods have defaults that answer an error, and the detail shows a line in place of the list when the call fails. The preview stays the first thumbnail size: the preset preview of D127 is not built. (Phase 5.) | The rule of `file` and `delete` (D47), as §9 says. A drop costs a new render and nothing else, so it asks no confirmation. A data side written before this phase keeps compiling, and an older application behind the wire still shows its file. The preview needs the presets in the index plugin, which phase 5 does not touch. |
| D150 | The command is `image-sweep` (`#[cmd(name = "image-sweep")]`): `#[cmd]` names it from the struct, `image_sweep`. `image` gains the category `Enhancer`, because `src/commands/mod.rs` is open to enhancers. Revisions: `image` 2 (the command, the AGENTS line), `storage-routes` 2 (the `served` line with `image`). `LocalDisk::variants` skips the `.meta` sidecar an `FsBucket` writes beside a variant, and a drop takes the sidecar too. `StorageError::Unsupported` is the default's answer (D121). (Phase 5.) | The page and the AGENTS text say `image-sweep`. A shared root is read by both stores (§2.3 of `docs/object-storage.md`), so the disk must not list a sidecar as a variant. |

## 1. What exists

Most of a resize endpoint already exists, under the name "thumbnails".

| Piece | Where | What it does |
|---|---|---|
| Spec | `brocanth-storage/src/spec.rs` | `WxH`, `WxHt`, `WxHb`, `WxHf`, `Wx0`, `0xH` (PocketBase syntax). One spelling per spec. Dimensions at most 4096 (`MAX_VARIANT_DIM`, `:49`). A format (`jpeg`, `png`, `webp`) rides beside it. `Display` is the URL text and the cache name. |
| Render | `variants.rs` | Sniff, header check (pixels, dimensions), decode with `Limits` (256 MiB), resize with Lanczos3, encode. JPEG at 82 (opaque) or PNG (alpha) by default; WebP lossless. First frame of a GIF. |
| Cache | `Storage::get_variant`, `put_variant` | In the object's store: `variants/ab/cd/<hex>/<spec>` on a disk or a bucket, `brocanth_object_variants` (foreign key with cascade) in Postgres. A delete takes the variants (D2). |
| Turns | `variants.rs:78` | At most 4 renders at once, on the blocking pool. No wait limit. Two requests for one cold variant both render. |
| Route | `routes.rs` | `?thumb=` must be in `thumb_sizes`; `&fmt=` must be in `formats`; else 400 before a read. 413 past `max_pixels`. ETag `"<hex>-<spec>"`. `private, max-age=<ttl>` with a token; `immutable` without. A redirecting store proxies variants (D30). |
| Helpers | `routes::thumb_url`, `routes::srcset`; the generated `src/plugins/image/mod.rs` | `src(ctx, &key, size, format)`, `srcset(ctx, &key, sizes, format)`, `src_in` for a named store. One new token per call. |
| Modules | `docs/modules/storage-thumbnails.md`, `docs/modules/image.md` | `storage-thumbnails` links the decoders (feature `variants`). `image` adds `formats`, `max_pixels` and the helpers. Both conflict with `static`. |
| Files tab | `admin.rs` | The detail previews a safe image at `150x150t` (D49). |
| Assets | `brocanth-assets` | `assets/` is embedded and fingerprinted, served with `immutable` by the generated `StaticFiles` wrap (`brocanth-cli/src/modules/rsx.rs:305`). No variant of any kind. |

What is wrong or missing today:

1. **Rotation.** The render ignores EXIF orientation. A phone portrait
   is a landscape thumbnail.
2. **No stable URL.** A token holds `now + ttl` (`token.rs:224`). Each
   page view writes new image URLs, so the browser cache never hits
   across page views. The `max-age` is the whole TTL, not the time left.
3. **No quality, no modern lossy format.** WebP is lossless only. A
   photograph is JPEG 82 or nothing smaller.
4. **No render revision.** Fix item 1 and the stores keep serving the
   old rotation, because the cache name is the spec alone.
5. **No eviction.** A size removed from `thumb_sizes` keeps its files
   for ever. Nothing lists or drops the variants of one file.
6. **A thundering herd.** No single flight and no wait limit. A cold
   gallery of 40 images behind 4 turns waits with no bound.
7. **Colour.** The encoders drop the ICC profile, so a P3 photo shifts.
8. **Asset images.** No variant at all. A hero image in `assets/` is
   served at its full size to a phone.

## 2. Goals and non-goals

Goals:

1. A page shows a stored image or an asset image at the right size, in
   the best format the browser takes, with one helper call.
2. A client can make the server render only what the application lists.
   The count of renders and stored files per object has a bound that
   `explain` prints.
3. No source can make a render take unbounded memory, CPU or disk. A
   burst of cold requests waits for a bounded time, then gets a 503.
4. A variant never shows the wrong rotation, and never carries the
   source's GPS position or camera serial.
5. A variant URL is stable for a while, so the browser and a CDN cache
   it.
6. Nothing ships unless asked. A project with no images links no codec.

Non-goals:

- **Free sizes** (`?w=317`). D109.
- **Remote sources** (`next/image` `remotePatterns`). A fetch of a URL
  is an SSRF surface and a second cache policy.
- **AVIF, HEIC or JPEG XL input.** Their decoders are C (`dav1d`,
  `libheif`) or immature. They stay files, not sources.
- **Lossy WebP.** D113.
- **Animated output.** An animated source gives its first frame, as
  today.
- **Focal points and crop boxes.** The three anchors stay. A focal point
  stored per object is a later item.
- **Blur placeholders (LQIP) and dominant colours.** A later item on the
  same pipeline.
- **Width and height attributes for fit and scale presets.** They need
  the source size, which the store does not keep. A crop preset knows
  both; the others give none. A later item: a column in the files index.
- **Strip metadata from originals.** Question 7.
- **Video, PDF or document previews** (Rails `preview`).
- **A separate image service** (imgproxy, Thumbor) or a CDN integration.

## 3. The API

### 3.1 `brocanth-image`

```rust
// The spec gains a quality. `Display` stays the URL text; `cache_name`
// is what a store writes.
impl VariantSpec {
    pub fn with_quality(self, quality: Option<Quality>) -> Self;
    pub fn quality(self) -> Option<Quality>;
    /// `r2_600x400_q70.avif`: the revision, the size, the quality, the format.
    pub fn cache_name(self) -> String;
}
pub struct Quality(u8); // 1..=100, checked at construction

pub enum VariantFormat { Jpeg, Png, WebP, #[cfg(feature = "avif")] Avif }

/// A named set of specs: one base size, a ladder of widths, formats.
pub struct Preset {
    pub name: PresetName,            // [a-z][a-z0-9_]{0,23}
    pub base: VariantSpec,           // its width is the first rung
    pub widths: Vec<u32>,            // ascending, each <= MAX_VARIANT_DIM
    pub formats: Vec<VariantFormat>, // best first; the last is the <img> fallback
    pub quality: Option<Quality>,
}
impl Preset {
    /// One spec per (width, format). The height follows the base aspect
    /// (crop and fit) or stays 0 (scale).
    pub fn specs(&self) -> impl Iterator<Item = VariantSpec> + '_;
}

/// The allowed set. Built once at `configure`.
pub struct Presets { /* by name, and a HashSet<VariantSpec> */ }
impl Presets {
    pub fn get(&self, name: &str) -> Option<&Preset>;
    pub fn allows(&self, spec: VariantSpec) -> bool;
    pub fn per_object(&self) -> usize; // for explain and check --deploy
}

/// The permits, the single flight, the negative cache. One per process,
/// shared by clone.
#[derive(Clone)]
pub struct Renderer { /* Arc<…> */ }
impl Renderer {
    pub fn new(limits: RenderLimits) -> Self;
    /// Renders `source` on the blocking pool under a permit. `id` names
    /// the source for the single flight and the negative cache.
    pub async fn render(&self, id: &[u8; 32], source: Bytes, spec: VariantSpec)
        -> Result<Variant, RenderError>;
}
pub struct RenderLimits {
    pub max_renders: u32,        // 4
    pub avif_weight: u32,        // 2
    pub render_wait: Duration,   // 10 s
    pub deadline: Duration,      // 20 s
    pub max_pixels: u64,         // 24_000_000, held to MAX_SOURCE_PIXELS
    pub max_output_bytes: u64,   // 8 MiB
}
pub enum RenderError { NotAnImage, TooLarge, Busy { retry_after: Duration }, Codec(String) }
```

`brocanth-storage` keeps `derive_variant(store, key, spec)` and
`derive_variant_with`, now over a `Renderer` it takes from `FileRoutes`.
`variants::render` stays as a function with no permits, for tests and
jobs.

### 3.2 `Storage`

```rust
#[async_trait]
pub trait Storage: Send + Sync + 'static {
    // … every current method, unchanged; get_variant and put_variant
    // now name the file by spec.cache_name() …

    /// The cached variants of one object: cache name and size. Derived
    /// data only: it never lists objects.
    async fn variants(&self, key: &ObjectKey) -> Result<Vec<CachedVariant>, StorageError> {
        // A new variant: an error a caller can tell from a failure.
        Err(StorageError::Unsupported("this store cannot list variants"))
    }

    /// Drops the variants of one object whose cache name `keep` refuses.
    /// Answers how many it dropped.
    async fn drop_variants(&self, key: &ObjectKey, keep: &(dyn Fn(&str) -> bool + Sync))
        -> Result<u64, StorageError> {
        Err(StorageError::Unsupported("this store cannot drop variants"))
    }
}
```

`LocalDisk`, `ObjectStorage` and `PgStorage` implement both. `Arc<T>`,
`Deferred` and `Indexed` forward both; the probe test of D72 grows two
rows. The store-wide sweep cannot use `Storage` (it cannot list
objects), so it takes a `VariantInventory`: a disk root, a `Bucket`
(`list("variants/")`) or a Postgres pool (`brocanth_object_variants`).
That is the shape of the files index's `Inventory` (§10.9), without the
`index` feature.

### 3.3 Links

```rust
impl FileTokens {
    /// The same token for every call in one window. Life in (window, 2 × window].
    pub fn issue_windowed(&self, key: &ObjectKey, window: i64) -> FileToken;
}

// brocanth-storage::routes
pub fn preset_url(path: &str, key: &ObjectKey, token: &FileToken, spec: VariantSpec) -> String;

/// What a `<picture>` needs.
pub struct Picture {
    pub sources: Vec<Source>, // one per format but the last
    pub img: Img,             // the last format
}
pub struct Source { pub media_type: &'static str, pub srcset: String }
pub struct Img {
    pub src: String,          // the widest rung that is at most 2 × the first
    pub srcset: String,
    pub width: Option<u32>,   // crop presets only
    pub height: Option<u32>,
}
pub fn picture(path: &str, key: &ObjectKey, token: &FileToken, preset: &Preset) -> Picture;
```

The generated `src/plugins/image/mod.rs` gains:

```rust
/// A <picture> of a stored image in a preset. Mint after your policy
/// allowed the read: each link carries a file token.
pub fn picture(ctx: &Ctx, key: &ObjectKey, preset: &str) -> Result<Picture, String>;
pub fn picture_in(ctx: &Ctx, store: &str, key: &ObjectKey, preset: &str) -> Result<Picture, String>;
```

and `image-assets` writes `src/plugins/image_assets/mod.rs`:

```rust
/// A <picture> of an asset image in a preset. No token: assets are public.
/// Panics at the first call for a name `assets/` does not hold or for a
/// file that is not an image, as `assets::url` does.
pub fn asset_picture(logical: &str, preset: &str) -> Picture;
```

### 3.4 A template

`src/components/picture.rsx`, written by `image`:

```rsx
use brocanth_storage::routes::Picture;

pub fn Pic(pic: &Picture, alt: &str, sizes: &str) -> Element {
    <picture>
        for source in &pic.sources {
            <source type={source.media_type} srcset={&source.srcset} sizes={sizes}>
        }
        <img src={&pic.img.src} srcset={&pic.img.srcset} sizes={sizes}
             width={pic.img.width} height={pic.img.height}
             alt={alt} loading="lazy" decoding="async">
    </picture>
}
```

A page:

```rsx
// after the policy allowed the read of `post`
let cover = image::picture(ctx, &post.cover, "card")?;
let hero = image_assets::asset_picture("img/hero.png", "hero");

<Pic pic={&hero} alt="" sizes="100vw" />
<Pic pic={&cover} alt={&post.title} sizes="(max-width: 600px) 100vw, 300px" />
```

The output for `card` (`300x200`, widths 300 and 600, formats avif,
jpeg, quality 70):

```html
<picture>
  <source type="image/avif" sizes="…"
    srcset="/files/ab…?token=T&thumb=300x200&fmt=avif&q=70&r=2 300w,
            /files/ab…?token=T&thumb=600x400&fmt=avif&q=70&r=2 600w">
  <img src="/files/ab…?token=T&thumb=600x400&fmt=jpeg&q=70&r=2"
       srcset="…&thumb=300x200&fmt=jpeg&q=70&r=2 300w, …&thumb=600x400&fmt=jpeg&q=70&r=2 600w"
       width="300" height="200" sizes="…" alt="…" loading="lazy" decoding="async">
</picture>
```

### 3.5 Config

```toml
[image]
max_renders = 4            # --image.max_renders
render_wait = 10           # seconds; then 503 with Retry-After
avif_speed = 8             # 1 (slow, small) to 10 (fast); image-avif only
assets_cache_bytes = 33554432  # image-assets only
assets_path = "/_img"      # image-assets only

[image.presets.card]
size = "300x200"           # the base: crop to the middle
widths = [300, 600]
formats = ["avif", "jpeg"] # best first; the last is the <img> fallback
quality = 70

[image.presets.avatar]
size = "96x96t"
widths = [96, 192]
formats = ["webp", "jpeg"] # webp is lossless: no quality on a preset with only webp

[image.presets.hero]
size = "1600x0"            # scale to the width
widths = [640, 1024, 1600]
formats = ["avif", "jpeg"]
quality = 60

[storage_routes]           # unchanged keys, still honoured
thumb_sizes = ["150x150t", "300x200", "600x600f"]
formats = ["webp", "jpeg"]
max_pixels = 24000000
```

A flag sets any key, as D23 allows: `--image.presets.card.quality=60`.
`configure` fails with a `help:` line on: an unknown format, `avif`
without `image-avif`, a quality on a lossless-only preset, a width past
4096, widths out of order, an empty `formats`, and a preset name outside
the name rule. `explain` prints each preset and the count per object
(`card` 4, `avatar` 4, `hero` 6: 14 per object).

## 4. The render

```text
source bytes (≤ 64 MiB, from meta first)
  sniff (12 bytes)           -> not PNG/JPEG/GIF/WebP: NotAnImage (404 on the route)
  header (dimensions only)   -> past max_pixels or 20 000: TooLarge (413), nothing decoded
  orientation (EXIF)         -> read from the decoder, before decode
  decode, Limits 256 MiB     -> first frame only
  apply_orientation          -> may swap width and height
  resize (Lanczos3)          -> crop / fit / scale, as today
  encode (format, quality)   -> ICC copied (JPEG, PNG, WebP); no EXIF, no XMP
  output ≤ 8 MiB             -> else Codec error, nothing cached
```

Default format when a spec names none: as today (JPEG 82 opaque, PNG
with alpha). Presets always name one.

## 5. DoS guards

| Threat | Guard | Where | New? |
|---|---|---|---|
| A size nobody uses, to fill the disk | the allowed set; 400 before a read | route | presets new; the check exists |
| A huge source file | `meta.size` ≤ 64 MiB before `get` | `derive_variant_with` | exists (D85) |
| A small file that declares 40 000 × 40 000 | the header check, then `Limits` | `render_with` | exists |
| A header that lies, a zlib bomb in PNG | `Limits::max_alloc` 256 MiB | the decoder | exists |
| Thousands of GIF frames | first frame only | the decoder | exists; test new |
| A 4096 × 4096 PNG output | output cap 8 MiB | encode | new |
| A burst of cold requests | weighted permits; wait ≤ 10 s, then 503 | `Renderer` | new |
| Many requests for one cold variant | single flight per (source, spec) | `Renderer` | new |
| A source that fails late in decode, asked again and again | negative cache: 10 min, 1024 entries | `Renderer` | new |
| AVIF encode cost | weight 2; `avif_speed`; AVIF only on opt-in | `Renderer`, module | new |
| A render stuck in CPU | deadline 20 s frees the request; the permit stays until the task ends | `Renderer` | new |
| The async runtime blocked | render on the blocking pool | `offload` | exists |
| Memory across renders | at most 4 permits × 256 MiB decode budget | `Renderer` | exists as a constant |
| A long preset list | `check --deploy` warns past 48 per object | CLI | new |
| An asset image too large | the same caps; the asset route is no exception | asset route | new |

Worst case memory for renders: 4 × 256 MiB plus the output buffers. A
project on a small machine lowers `max_renders` and `max_pixels`.

## 6. Failure modes

| Event | Answer | What stays |
|---|---|---|
| Size, format or quality not listed | 400 with `help:` naming the presets | nothing read |
| Source not an image | 404 "the file is not an image, so it has no variant" | nothing |
| Source too large (bytes or pixels) | 413 | nothing decoded |
| All permits taken for 10 s | 503, `Retry-After: 5` | nothing |
| Deadline passed | 503, `Retry-After: 5`; the render goes on | the variant, when the render ends |
| Decode fails | 422 "the image cannot be read"; negative cache | nothing; the same request costs nothing for 10 min |
| Output past 8 MiB | 422 with `help:` (a lossy format, a smaller size) | nothing |
| The store fails on `put_variant` | the variant is served; the error is logged | nothing cached; the next request renders again |
| Two instances render one cold variant | both render; the writes are atomic (as today) | one copy |
| Upgrade to `REV` 2 | every variant renders again on first view, under the permits | rev 1 files, until `image-sweep --apply` |
| A preset removed | its URLs answer 400 | its files, until `image-sweep --apply` |
| Original deleted | 404, as today | nothing: the delete took the variants (D2) |

## 7. HTTP

| Answer | Stored variant, with token | Stored variant, public store | Asset variant |
|---|---|---|---|
| `Cache-Control` | `private, max-age=<token time left>` | `public, max-age=31536000, immutable` | `public, max-age=31536000, immutable` |
| `ETag` | `"<hex>-<cache name>"` | same | `"<asset sha>-<cache name>"` |
| `If-None-Match` | 304 before any read | same | same |
| `Content-Type` | the encoded format | same | same |
| `Vary` | none | none | none |
| `Range` | ignored: 200 whole; `Accept-Ranges: none` | same | same |
| `HEAD` | the cached length, or a render | same | same |
| `X-Content-Type-Options` | `nosniff` | same | same |

The public store and the asset route can be immutable because the URL
holds the content (address or fingerprint), the spec and the revision.
With a token, a CDN sees a new URL per window (D123): a CDN is for
public stores and assets.

## 8. Library choice

Read in the versions in `Cargo.lock` (`image` 0.25.10, `image-webp`
0.2.4, `zune-jpeg` 0.5.15, `png` 0.18.1, `moxcms` 0.8.1) and in
`image`'s `Cargo.toml` (`avif = ["dep:ravif", "dep:rgb"]`, `ravif` 0.13
with no default features; `avif-native` = `dav1d` for decode; `nasm` =
`ravif?/asm`). Licences to confirm with `cargo deny` at the phase 4
gate.

| Option | Language | Decode | Encode | Licence | Build and supply chain | Verdict |
|---|---|---|---|---|---|---|
| **`image` 0.25 (today)** | Rust | PNG, JPEG (`zune-jpeg`), GIF, WebP | JPEG (quality), PNG, WebP lossless | MIT or Apache-2.0 | in the lock; image-rs organisation; no C; no `rayon` | **keep** |
| **`image` + `avif` (`ravif` → `rav1e`)** | Rust | (none) | AVIF, quality and speed | `ravif` BSD-3-Clause, `rav1e` BSD-2-Clause | pure Rust without `nasm`; a large crate: compile time and binary size to measure; no `rayon` unless asked | **add, opt-in** |
| `image` + `avif-native` (`dav1d`) | C | AVIF | (none) | BSD-2-Clause | a C library in the builder and the runtime image | no: AVIF input is a non-goal |
| `fast_image_resize` | Rust, SIMD | (none) | (none) | MIT or Apache-2.0 | small, pure Rust | later, if phase 1 measures resize as the main cost |
| `webp` → `libwebp-sys` | C | WebP | WebP lossy | BSD-3-Clause (libwebp) | a C build (`cc`) in every build; well fuzzed | no: one C codec for a format AVIF and JPEG cover |
| `mozjpeg` | C | JPEG | JPEG, smaller | IJG and BSD-3-Clause | C build, `nasm` for speed | no: a few per cent for a C build |
| libvips (`libvips` crate) | C | all, streaming | all, incl. lossy WebP, AVIF via libheif | LGPL-2.1-or-later | system library in the builder and the Debian runtime image, with many transitive libraries from apt; static builds hard | no: fastest, but hostile input parsed in C, and a native dependency in every build (the reason `docs/modules/image.md` gives) |
| ImageMagick (`magick_rust`) | C | almost all | almost all | ImageMagick licence | very large; a long history of CVEs on crafted files | no |
| `zune-image` | Rust | strong | young encoders | MIT, Apache-2.0 or Zlib | pure Rust | watch; not now |

**Recommendation: keep `image` 0.25, add its `avif` feature behind
`image-avif`.** Reasons, in order:

1. **Memory safety on hostile input.** Every decoder stays Rust. The
   decoders are the attack surface; the encoders only see our pixels.
2. **No new C.** The workspace does link C and assembly already (`ring`
   through `sqlx/tls-rustls-ring`), and has no WASM target, so "no C" is
   not a rule. But a codec is the worst place for C: it parses
   attacker bytes. The generated Dockerfile (`debian:bookworm-slim`) stays
   free of image libraries.
3. **AVIF covers the lossy gap.** In browsers that take WebP, AVIF is
   nearly always taken too; JPEG is the fallback. Lossy WebP adds a C
   codec for the middle case.
4. **Cost is opt-in.** `rav1e` is a large build and a slow encoder. Only
   `image-avif` links it, its renders weigh 2, and `avif_speed` trades
   size for time.

Encode cost: AVIF encode through `rav1e` is far slower than JPEG; the
gap is commonly an order of magnitude or more and grows with the
area. Phase 4 measures it here (§12 gate). If the measurement is bad for
large widths, the preset check refuses AVIF above a width
(`avif_max_width`, question 11).

## 9. Modules and generated files

| Module | State | Writes | Features |
|---|---|---|---|
| `storage-thumbnails` | exists, unchanged surface | nothing new | `brocanth-storage/variants` (now through `brocanth-image/codecs`) |
| `image` | exists, extended | `[image]` with three sample presets; `picture`, `picture_in` in `src/plugins/image/mod.rs`; `src/components/picture.rsx` (with `rsx`); `image-sweep` under `src/commands/` (with `commands`); AGENTS `## Images` updated | none new |
| `image-avif` | new; part of `image`, off until ticked | `avif_speed`; `avif` added to the sample presets | `brocanth-image/avif` |
| `image-assets` | new, off; needs `rsx` (the asset wrap) | `src/plugins/image_assets/mod.rs` (route wrap and `asset_picture`); `assets_path`, `assets_cache_bytes`; AGENTS `## Asset images` | `brocanth-image/codecs` |

- `image-assets` needs no store, so it needs neither `storage` nor
  `storage-thumbnails`. It uses the presets from `[image]`; with
  `image-assets` alone, the `[image]` section comes from
  `image-assets`.
- The asset wrap sits before `StaticFiles` in `src/plugins/mod.rs`, so
  `/_img/…` never reaches the asset lookup or the router.
- Goldens: every current golden stays the same except the `image`
  shapes (new section, helper, component) and the `AGENTS.md` digest.
  New shapes: `image-avif`, `image-assets` (no storage), and
  `image-everything` (`image`, `image-avif`, `image-assets`, a named
  store, `backoffice`, `commands`).
- The backoffice Files tab: `FilesData` gains `variants(id)` and
  `drop_variants(id)` on the wire (`FilesCall::Variants`,
  `FilesCall::DropVariants`), checked with `files.read` and
  `files.edit`, scoped by the files policy as `file` and `delete` are
  (D47).

## 10. Tests

| Suite | What it proves | Runs |
|---|---|---|
| render, unit (`brocanth-image`) | each EXIF orientation 1 to 8 gives the right size and a known corner colour; the output has no `Exif`/XMP bytes and no GPS tag; an ICC profile in gives one out (JPEG, PNG, WebP); quality 40 gives fewer bytes than 90; an AVIF output sniffs as AVIF; `cache_name` is one spelling per spec | always; AVIF rows with `avif` |
| bomb (`brocanth-image`, own binary with a counting allocator, as `stream_memory.rs`) | a 50 KB PNG that declares 40 000 × 40 000 is `TooLarge` with a peak under 1 MiB; a PNG with a zlib bomb inside the pixel cap fails under the 256 MiB budget; a GIF of 10 000 frames gives one frame in under 1 s; a JPEG and a WebP that declare past 20 000 are refused from the header; a truncated file is a `Codec` error; an output past 8 MiB caches nothing | always |
| renderer | 20 concurrent requests for one cold (source, spec) render once; with `max_renders = 4`, at most two AVIF renders run at once; a wait past `render_wait` is `Busy`; a deadline frees the caller and the variant is cached after; a failed decode is not tried again within the negative TTL | always |
| `Storage` conformance | `put_variant` and `get_variant` by `cache_name`; `variants(key)` lists them with sizes; `drop_variants` keeps what `keep` accepts; a delete still takes all; the D72 probe forwards the two new methods | disk, `ObjectStorage<FsBucket>`; Postgres, MinIO, fake-gcs-server and Azurite with their variables |
| sweep | the report deletes nothing; `--apply` drops rev 1 names and removed presets, keeps listed ones, on each inventory source | as above |
| token | `issue_windowed` gives one string in a window and a new one in the next; life in (ttl/2, ttl]; `verify` is unchanged; old tokens still verify | always |
| routes (`brocanth-test`) | a preset spec renders; size, format or quality off the set is 400 before a read (a counting store); `r` is ignored; ETag holds the revision; 304; `max-age` ≤ token time left; public store immutable; `Accept-Ranges: none`; a `Range` gets 200; no `Vary`; 503 with `Retry-After` when busy; a redirecting store proxies a variant | always |
| asset route (generated, `brocanth-test`) | an embedded PNG gives its variant; an unknown path, a non-image asset and an off-set spec are 404, 404, 400; immutable; the LRU stays under its byte bound; single flight | in the `image-assets` golden's generated run |
| panel | the variants of a file and their sizes cross the wire; drop needs `files.edit`; the scope is checked before the call; the screens match in process and over `Loopback` | with a database |
| CLI | current goldens unchanged except the `image` shapes; new shapes; `configure` refuses each bad preset with `help:`; `check --deploy` warns past 48; `explain` prints the count | always; generated runs per the scoped rule |

The bomb fixtures are generated by the test from code (a PNG header with
a forged IHDR, a deflate stream of zeros), not committed as binary files,
so a reader sees what each one is.

## 11. Options considered

**How a client is held to the sizes the application uses.**

| Option | For | Against |
|---|---|---|
| **Named presets compiled to an allowed set (recommended, D109)** | bounded renders and files per object; one name in templates; the old `thumb_sizes` folds in | a new size is a config change and a deploy |
| HMAC over free parameters (imgproxy, Thumbor) | any size a page wants, with no list | a second key; the set is as large as the code that mints it; a size from user input fills the disk; the file token already authorizes the object |
| Free parameters with rounding (`w` rounded up to 100) | few lines | still about 40 widths × formats × qualities per object; the URL is not the image |

**Where asset variants live.**

| Option | For | Against |
|---|---|---|
| **In-process cache with a byte bound (recommended, D120)** | no store needed; immutable URLs, so a CDN holds them; assets are few | each instance renders once after a start |
| In the default store | renders once for all instances | needs `storage`; `put_variant` needs a stored parent object (`objects.rs:471`, the Postgres foreign key) |
| At compile time, in `assets!` | zero run-time cost | the codecs in a proc macro, run at each build: the compile-time budget of PLAN §6 |
| Pre-rendered files committed to `assets/` | works with any host | binary files in git; they drift from the presets |

**Format choice.**

| Option | For | Against |
|---|---|---|
| **Explicit in the URL, `<picture>` (recommended, D112)** | one URL is one image; CDN-friendly; no `Vary` | more HTML per image |
| `Accept` negotiation, `Vary: Accept` | short HTML | caches split by `Accept` strings; some CDNs do not key on it; a bug serves AVIF to a browser that cannot read it |

**Where the pixels code lives.**

| Option | For | Against |
|---|---|---|
| **A new crate, `brocanth-image` (recommended, D108)** | asset variants with no store; one pipeline | a move of `spec.rs` and `variants.rs`; re-exports to keep |
| Keep it in `brocanth-storage` | no move | `image-assets` would need `storage`, a store and its config in a project that stores nothing |

## 12. Questions for the owner

Each question has the recommended answer first.

1. **Presets, not signed parameters.** Recommended: yes (D109).
   Trade-off: a new size needs a config change and a deploy.
2. **AVIF through `rav1e`, opt-in.** Recommended: yes, as `image-avif`
   (D113, D125). Trade-off: a large crate in the build of a project that
   ticks it, and AVIF renders cost far more CPU than JPEG.
3. **No lossy WebP.** Recommended: no lossy WebP (D113). Trade-off: a
   browser that takes WebP and not AVIF gets JPEG; adding it means
   `libwebp` (C) in every build that wants it.
4. **No `Accept` negotiation.** Recommended: keep the format in the URL
   (D112). Trade-off: each image is a `<picture>` with one `<source>`
   per format.
5. **Windowed tokens for stable links.** Recommended: window = `ttl / 2`,
   life between `ttl / 2` and `ttl` (D123). Trade-off: a token can live
   half as long as today. The other answer, a longer TTL for image links
   only (for example 10 minutes), caches better and widens the leak
   window of a forwarded URL.
6. **Copy the ICC profile.** Recommended: yes for JPEG, PNG and WebP
   (D116). Trade-off: a few kilobytes per variant, and a profile can name
   the device maker. AVIF drops it until the encoder can write one.
7. **Originals keep their EXIF.** Recommended: not in this design; a later
   opt-in `strip_metadata` on the upload route, which removes EXIF
   segments without a re-encode. Trade-off: until then, a download of the
   original still gives the GPS position. The helpers link variants only,
   and the AGENTS text says to link a variant for a user photo.
8. **Asset variants in memory.** Recommended: yes, 32 MiB (D120).
   Trade-off: each instance renders each asset variant once after a
   start.
9. **A new crate `brocanth-image`.** Recommended: yes (D108). Trade-off:
   one more crate (55), and a move that touches every `use` of
   `brocanth_storage::variants` inside the workspace (the public paths
   stay through re-exports).
10. **Static export of asset variants.** Recommended: yes, as phase 7
    (D129). Trade-off: an export renders every asset × preset, which can
    take minutes with AVIF.
11. **Renderer defaults.** Recommended: `max_renders` 4, AVIF weight 2,
    `render_wait` 10 s, deadline 20 s, output cap 8 MiB, no
    `avif_max_width` unless phase 4 measures a need. Trade-off: on a
    two-core machine 4 permits can take both cores; the generated config
    comment says to lower it.
12. **Sweep by command.** Recommended: `image-sweep`, a report first and
    `--apply` to delete (D121). Trade-off: rev 1 files stay until someone
    runs it. An automatic sweep at start is a store-wide listing on each
    deploy.

## 13. Phases

| Phase | Work | Gate | Hours |
|---|---|---|---|
| 1 | **Built (2026-12-06).** Correctness in place, in `brocanth-storage` (moved to `brocanth-image` in phase 3): EXIF orientation, ICC copy, `REV` and `cache_name` in the three stores, ETag with the revision, quality in the spec and `&q=`, `max-age` from the token's time left, output cap, AVIF sniff (D128). D130 to D134 record what the build changed. Tests: `src/tests/render.rs`, `tests/variant_bombs.rs`, the conformance variant rows, four route tests in `tests/routes.rs`. | render unit rows; bomb binary; conformance variants rows on every backend; every golden unchanged; a phone portrait fixture renders upright | 10-12 |
| 2 | **Built (2026-12-06).** The renderer: weighted permits, `render_wait` and 503, single flight, negative cache, deadline; `max_renders` and `render_wait` settings (in code: `RenderLimits`, D135). D135 to D138 record what the build changed. Tests: `src/tests/renderer.rs` (the renderer rows and the 40-image gallery), a deadline 503 through the route in `tests/routes.rs`. | renderer rows; a 40-image cold gallery test answers each request or a 503 within 10 s | 6-8 |
| 3 | **Built (2026-12-06).** The crate split: `brocanth-image` (`codecs`), the move, the re-exports; `brocanth-storage` `variants` over it. D139 and D140 record what the build changed. Tests: every storage test as it was; `brocanth-image/tests/renderer.rs` (a source in memory: one render for 20 requests, the negative cache, the wait, a render outside a runtime, the source sniff). | `cargo tree -p brocanth-storage` without `variants` has no `image`; `brocanth-cli/tests/lean.rs` passes; no public path changes (doc tests) | 5-7 |
| 4 | **Built (2026-12-06).** Presets and AVIF: `Preset`, `Presets`, `[image]`, `configure` checks; `picture` and `preset_url`; `issue_windowed`; feature `avif`, `avif_speed`, weight 2; module `image-avif`; the `image` scaffold of D145. D141 to D146 record what the build changed. Tests: `brocanth-image/tests/presets.rs`, the AVIF rows of `tests/renderer.rs`, the windowed token row in `brocanth-storage/src/tests.rs`, three route tests in `tests/routes.rs`, and the generated `picture` test. Measurements below the table. | route and token rows; `cargo tree -e features -i rayon` empty with `avif`; no `cc`, `nasm` or `-sys` crate added; `cargo deny check licenses` passes; measured and recorded here: AVIF encode p50 and p95 at 300, 600 and 1600 px, compile time and binary size with and without `avif` | 10-12 |
| 5 | **Built (2026-12-07).** Variant inventory and sweep: `Storage::variants`, `drop_variants` and `variant_inventory` in the three stores and the wrappers; `VariantInventory`, `ServedVariants`, `sweep_variants` (`src/sweep.rs`); `image-sweep` under `src/commands/` (with `commands`); Files tab variants list and drop. D147 to D150 record what the build changed. Tests: the variant rows of `storage()` and the new `sweep()` in `src/conformance.rs` (disk, `ObjectStorage` on a disk, Postgres in a schema of its own, MinIO, fake-gcs-server, Azurite), the forwarding and default rows in `src/tests/streams.rs`, the shared-root row in `src/tests.rs`, the panel rows in `tests/files_index.rs`, and the `image-sweep` golden shape. | conformance and sweep rows on every backend; panel rows | 10-12 |
| 6 | `image-assets`: the route wrap, the LRU, `asset_picture`, the generated files; the `image` scaffold changes (`picture`, component, sample presets); `explain` count; `check --deploy` warning; goldens and new shapes. | asset route rows; CLI rows; generated runs of `image-assets` and `image-everything` only | 10-12 |
| 7 | Static export of asset variants (D129); the `static` conflict lifted for `image-assets`. | an export of a shape with `static` and `image-assets` writes each asset variant at its D111 path with the right extension; a static file server answers it with the right type | 5-6 |
| 8 | Docs: §0 rows into `docs/object-storage.md`, ADR 18 in `PLAN.md`, module pages (`image`, `image-avif`, `image-assets`, `storage-thumbnails`), `docs/framework-gaps.md` rows N35 and A23, the crate README. | `docs_check`, `readme` | 3 |
| | Total | | 59-72 |

Phase 4 measurements (2026-12-06, Apple silicon, release build, one
thread, speed 8; each render decodes a 2400 x 1600 JPEG first, about 25
ms, and scales to the width; 15 runs per cell; the source is synthetic,
so the AVIF bytes are smaller than a photograph's):

| Width | JPEG q70 p50 / p95 | WebP (lossless) p50 / p95 | AVIF q60 p50 / p95 | AVIF / JPEG |
|---|---|---|---|---|
| 300 | 28 / 29 ms | 28 / 29 ms | 90 / 94 ms | 3.2x |
| 600 | 34 / 46 ms | 34 / 38 ms | 217 / 236 ms | 6.4x |
| 1200 | 42 / 44 ms | 43 / 53 ms | 669 / 832 ms | 16x |
| 1600 | 54 / 56 ms | 53 / 53 ms | 1231 / 1419 ms | 23x |

Build cost, a binary that renders through `brocanth-image`, clean release
build with 6 jobs: `codecs` 9 s and 1.82 MB, `avif` 15 s and 4.89 MB (+6 s,
+3.07 MB). `avif` adds 46 crates to the normal and build graph, each MIT,
Apache-2.0, BSD-2-Clause, BSD-3-Clause, CC0-1.0 or Unlicense (licence
fields from `cargo metadata`; the workspace has no `cargo deny` config);
`rav1e` also grants the Alliance for Open Media Patent License 1.0. None is
`cc`, `nasm` or a `-sys` crate. `rayon` is among them (D142); the process
holds one thread after every encode. In a debug build an AVIF render of
600 x 400 took about 10 s, so a generated project's development server
answers 503 on a cold AVIF past `deadline` until the variant is cached.

Phases 1 and 2 ship on their own: they fix the rotation, the cache and
the herd for every current project, with no new module. Phase 3 comes
before 4 and 6. Phase 5 needs only phase 1. Phase 7 needs 6.
