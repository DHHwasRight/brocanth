# brocanth-attachments

A file column on a model: one file (`One`) or an ordered list (`Many`) per
record, as rows in `brocanth_attachments` that reference the files index.
Every read and write asks the owning record's policy. A detached file is
released, and `storage-sweep --apply` purges it after `sweep_after`.

```rust,ignore
use brocanth_attachments::{Attachments, Many, One, Source};

pub const AVATAR: One<Account> = One::new("avatar").variants(&["thumb"]);
pub const PHOTOS: Many<Post> = Many::new("photos").max(10);

let attachments: &Attachments = ctx.provided().expect("dispatched");
// A write consumes the record's update witness.
let file = attachments
    .attach(&AVATAR, verified, Source::upload(bytes, "me.png", "image/png"))
    .await?;
// A read takes the record's read rule.
let photos = attachments.list(&PHOTOS, post_id, &read_rule).await?;
```

A file that an attachment takes belongs to the attachments: do not also
claim it with `FileIndex::claim` for a record of your own, because the last
detach releases it.

The `attachments` module of `brocanth create` lives here
(`src/scaffold.rs`, feature `scaffold`). See `docs/modules/attachments.md`
and the design, `docs/attachments.md`.
