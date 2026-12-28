# brocanth-input-macros

The `SearchParams` derive. Do not depend on this crate directly:
`brocanth-input` re-exports it, and the code it writes names
`::brocanth` and `::brocanth_input`.

The derive writes `brocanth::routing::SearchParams` for a struct that
also derives `zod::Entry` and implements `Default`: `KEYS`, the fields'
names in declaration order (a zod `#[name("..")]` included), and
`write`, the canonical query string with each default left out. Reading
stays zod's. `docs/tanstack.md` (T16, T43 on) has the design.

```rust
#[derive(zod::Entry, brocanth_input::SearchParams, Default)]
pub struct PostsParams {
    #[text(max = 64)]
    pub tag: Option<String>,
    #[int(min = 1, max = 10_000)]
    pub page: Option<u64>,
}
```
