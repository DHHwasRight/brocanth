//! The cache's half of dp-query: a write drops the stored pages, then tells
//! the browser which regions to refetch.
//!
//! A region of a page names its keys with `dp-key` (`posts posts:42`), the
//! same names as the cache's [`Tag`]s. A write answers with
//! `DP-Invalidate`, and the browser refetches each region that holds one
//! of the keys (`docs/tanstack.md` §5, T10–T12).
//!
//! [`invalidate`] does both halves in one call, in order. The order is the
//! point: [`TagInvalidator`](crate::TagInvalidator) spawns its work, so an
//! entry can outlive the write by a moment, and a browser that refetches at
//! once could read the old stored page. `invalidate` awaits the tag
//! invalidation and only then returns the directive.
//!
//! ```no_run
//! # use brocanth_cache::{Cache, Tag};
//! # async fn handle(cache: &dyn Cache) -> Result<(), brocanth_cache::CacheError> {
//! let directive = brocanth_cache::dp::invalidate(cache, [Tag::row("messages", 7)?]).await?;
//! // Write `directive.headers()` on the response.
//! # let _ = directive;
//! # Ok(())
//! # }
//! ```

use brocanth_middleware::dp::{Directive, Key};

use crate::cache::Cache;
use crate::error::{CacheError, Result};
use crate::tag::Tag;

/// A tag as a dp-query key.
///
/// # Errors
///
/// [`CacheError::InvalidTag`] for a tag with whitespace or a comma: a tag
/// allows them, and a key does not, because a region lists its keys with
/// spaces and `DP-Invalidate` with commas. [`Tag::table`] and [`Tag::row`]
/// over a table name and an id never hold one.
impl TryFrom<Tag> for Key {
    type Error = CacheError;

    fn try_from(tag: Tag) -> Result<Key> {
        Key::new(tag.as_str()).map_err(|_| CacheError::InvalidTag {
            tag: tag.as_str().to_string(),
            reason: "it holds whitespace or a comma, which a dp-query key cannot",
        })
    }
}

/// Drops every stored entry under `tags`, then returns the directive that
/// names them to the browser: `DP-Invalidate`.
///
/// Every tag is checked as a key before anything is dropped, so a refused
/// tag leaves the cache as it was.
///
/// # Errors
///
/// A tag that cannot be a key, or the cache's own error. On an error the
/// browser is told nothing, and its regions keep what they show.
pub async fn invalidate(
    cache: &dyn Cache,
    tags: impl IntoIterator<Item = Tag>,
) -> Result<Directive> {
    let tags: Vec<Tag> = tags.into_iter().collect();
    let keys = tags
        .iter()
        .cloned()
        .map(Key::try_from)
        .collect::<Result<Vec<Key>>>()?;
    cache.invalidate_tags(&tags).await?;
    Ok(keys
        .into_iter()
        .fold(Directive::swap(), Directive::invalidate))
}
