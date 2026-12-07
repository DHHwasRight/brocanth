//! The Files tab, one per store, as a tab in `brocanth-admin`
//! (`docs/object-storage.md` §10.4). Behind the `admin` feature.
//!
//! Three screens over the files index: a page of a store's files, newest
//! first, with filters and a total; the detail of one file with a preview
//! through the download route; and two changes, one file at a time: a
//! delete with a confirmation, and a change of owner (D50, D69). No
//! rename, no replace.
//!
//! The tab reads and deletes through [`FilesData`] (`docs/backoffice.md`
//! §7.6), in this process or over the backoffice wire. The data side holds
//! the rule: it builds the row scope from the call's claim with the
//! project's policy, ANDs it into the page query before `LIMIT`, and runs
//! each statement as the staff member's database identity (D47). It takes
//! no scope from the caller.
//!
//! The key of the default store's tab is `files`, a named store's
//! `files_<name>` ([`tab_key`]), so a role grants each store on its own
//! (D46). `files.read` reads; `files.edit` deletes and changes an owner.
//!
//! The detail also lists the cached variants of a file, by name and size,
//! and `files.edit` drops them ("Drop variants",
//! `docs/image-variants.md` D127). The wire carries the names and sizes,
//! never the bytes.

use std::sync::Arc;

use async_trait::async_trait;
use brocanth_admin::admin::AdminError;
use brocanth_admin::late::Late;
use brocanth_admin::panel::remote::{PanelServe, PanelWire};
use brocanth_admin::panel::{Panel, PanelPage, PanelRequest};
use brocanth_admin::parts::{self, encode, escape};
use brocanth_admin::policy::{Level, Principal};
use brocanth_db::DbIdentity;
use brocanth_policy::Condition;
use serde::{Deserialize, Serialize};

use crate::index::{FileIndex, FileRow, FilesPage, FilesQuery, TypeFilter, DEFAULT_STORE};
use crate::storage::{CachedVariant, Storage};
use crate::token::FileTokens;
use crate::StorageError;

/// The key of the default store's tab.
pub const TAB: &str = "files";

/// Rows per page, unless [`FilesPanel::per_page`] says otherwise.
pub const PER_PAGE: u32 = 50;

/// The tab key of `store`: `files` for the default store, `files_<name>`
/// for a named one. The RBAC resource, and the tab's name on the wire.
pub fn tab_key(store: &str) -> String {
    if store == DEFAULT_STORE {
        TAB.to_string()
    } else {
        format!("{TAB}_{store}")
    }
}

/// The rule of the project's file policy a call needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileRule {
    /// A page: the policy's `list`.
    List,
    /// One file: the policy's `view`.
    View,
    /// A delete: the policy's `delete`.
    Delete,
    /// A change of owner: the policy's `update`.
    Update,
}

/// The row scope of a call: the project's policy, compiled for the call's
/// principal. `Ok(None)` admits every row: a project with no `policy`,
/// where the tab grant is the whole rule (§10.4).
pub type ScopeFn = Arc<
    dyn for<'p> Fn(&Principal<'p>, FileRule) -> Result<Option<Condition>, String> + Send + Sync,
>;

/// The database identity a call runs as: the staff member's, under
/// row-level security (`docs/policy-rls-bridge.md`, decision 13).
pub type IdentityFn = Arc<dyn for<'p> Fn(&Principal<'p>) -> DbIdentity + Send + Sync>;

/// What a file shows in its detail (D49).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Preview {
    /// A thumbnail URL, through the download route: a safe image, on a
    /// store with thumbnails.
    Thumbnail(String),
    /// A download URL, never shown inline.
    Download(String),
    /// Nothing: the store has no routes, or the object is gone.
    None,
}

/// One file, as the detail shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileView {
    /// The row.
    pub row: FileRow,
    /// The object is gone: the row is drift (§10.3).
    pub missing: bool,
    /// What the detail shows.
    pub preview: Preview,
    /// The store dedupes, so a delete removes bytes other records may hold.
    pub shared: bool,
}

/// What the Files tab of one store reads and does (`docs/backoffice.md`
/// §7.6, P1).
#[async_trait]
pub trait FilesData: Send + Sync + 'static {
    /// One page of the store's files, under the policy's `list`.
    ///
    /// # Errors
    /// The failure as text, with a `help:` line.
    async fn page(&self, who: &Principal<'_>, query: FilesQuery) -> Result<FilesPage, String>;

    /// One file, under the policy's `view`. A row the rule refuses is
    /// `None`, the same as a missing row.
    ///
    /// # Errors
    /// The failure as text.
    async fn file(&self, who: &Principal<'_>, id: i64) -> Result<Option<FileView>, String>;

    /// Deletes one file, under the policy's `delete`: the object, its
    /// variants and its row.
    ///
    /// # Errors
    /// The failure as text; a row the rule refuses is an error.
    async fn delete(&self, who: &Principal<'_>, id: i64) -> Result<(), String>;

    /// Gives one file to `owner` (an account key), or to nobody, under the
    /// policy's `update` (D69).
    ///
    /// # Errors
    /// The failure as text; a row the rule refuses is an error.
    async fn set_owner(
        &self,
        who: &Principal<'_>,
        id: i64,
        owner: Option<String>,
    ) -> Result<(), String>;

    /// The cached variants of one file, under the policy's `view`: each
    /// one's cache name and size. A row the rule refuses is `None`, the
    /// same as a missing row.
    ///
    /// The default says the data side cannot list them: a data side
    /// written before variants keeps compiling, and the detail shows no
    /// list.
    ///
    /// # Errors
    /// The failure as text.
    async fn variants(
        &self,
        who: &Principal<'_>,
        id: i64,
    ) -> Result<Option<Vec<CachedVariant>>, String> {
        let _ = (who, id);
        Err(NO_VARIANTS.to_string())
    }

    /// Drops the cached variants of one file, under the policy's
    /// `delete`, and answers how many it dropped. The file stays; a
    /// variant asked for again renders again.
    ///
    /// # Errors
    /// The failure as text; a row the rule refuses is an error.
    async fn drop_variants(&self, who: &Principal<'_>, id: i64) -> Result<u64, String> {
        let _ = (who, id);
        Err(NO_VARIANTS.to_string())
    }
}

/// What a data side with no variant support answers.
const NO_VARIANTS: &str = "this data side cannot list or drop variants\n\
     help: upgrade the application to a brocanth that lists variants";

/// One call of [`FilesData`], as the wire carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilesCall {
    /// [`FilesData::page`]. Needs `read`.
    Page(FilesQuery),
    /// [`FilesData::file`]. Needs `read`.
    File {
        /// The row.
        id: i64,
    },
    /// [`FilesData::delete`]. Needs `edit`.
    Delete {
        /// The row.
        id: i64,
    },
    /// [`FilesData::set_owner`]. Needs `edit`.
    Owner {
        /// The row.
        id: i64,
        /// The new owner, or `None` for nobody.
        owner: Option<String>,
    },
    /// [`FilesData::variants`]. Needs `read`.
    Variants {
        /// The row.
        id: i64,
    },
    /// [`FilesData::drop_variants`]. Needs `edit`.
    DropVariants {
        /// The row.
        id: i64,
    },
}

/// What a [`FilesCall`] answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilesAnswer {
    /// To `Page`.
    Page(FilesPage),
    /// To `File`.
    File(Option<FileView>),
    /// To `Delete` and `Owner`.
    Done,
    /// To `Variants`.
    Variants(Option<Vec<CachedVariant>>),
    /// To `DropVariants`: how many it dropped.
    Dropped(u64),
}

/// The data side of one store's tab in this process: the store (its
/// [`Indexed`](crate::index::Indexed) wrap, so a delete takes the row
/// too), the index, its tokens, its routes path and the policy (§10.4).
#[derive(Clone)]
pub struct FilesSource {
    store_name: String,
    store: Arc<dyn Storage>,
    index: FileIndex,
    tokens: FileTokens,
    path: Option<String>,
    thumb: Option<String>,
    dedupe: bool,
    scope: Option<ScopeFn>,
    identity: Option<IdentityFn>,
}

impl std::fmt::Debug for FilesSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FilesSource")
            .field("store", &self.store_name)
            .field("path", &self.path)
            .field("thumb", &self.thumb)
            .field("dedupe", &self.dedupe)
            .field("policy", &self.scope.is_some())
            .field("identity", &self.identity.is_some())
            .finish()
    }
}

impl FilesSource {
    /// The tab of the store `store_name`: `store` is the store the
    /// application holds, wrapped by [`Indexed`](crate::index::Indexed);
    /// `tokens` mints its preview tokens. No routes, no policy: add them.
    pub fn new(
        store_name: impl Into<String>,
        store: Arc<dyn Storage>,
        index: FileIndex,
        tokens: FileTokens,
    ) -> FilesSource {
        FilesSource {
            store_name: store_name.into(),
            store,
            index,
            tokens,
            path: None,
            thumb: None,
            dedupe: false,
            scope: None,
            identity: None,
        }
    }

    /// Where the store's download route answers: a preview links there.
    /// Without it, no preview.
    #[must_use]
    pub fn routes(mut self, path: impl Into<String>) -> FilesSource {
        self.path = Some(path.into().trim_end_matches('/').to_string());
        self
    }

    /// A thumbnail size the routes list (`150x150t`): a safe image
    /// previews as that thumbnail. Without it, an image is a link too.
    #[must_use]
    pub fn thumbnails(mut self, size: impl Into<String>) -> FilesSource {
        self.thumb = Some(size.into());
        self
    }

    /// The store dedupes (`[storage_routes] dedupe`): the confirmation of
    /// a delete says the bytes are shared.
    #[must_use]
    pub fn dedupe(mut self, dedupe: bool) -> FilesSource {
        self.dedupe = dedupe;
        self
    }

    /// The project's file policy, compiled per call (D44, D47).
    #[must_use]
    pub fn policy(
        mut self,
        scope: impl for<'p> Fn(&Principal<'p>, FileRule) -> Result<Option<Condition>, String>
            + Send
            + Sync
            + 'static,
    ) -> FilesSource {
        self.scope = Some(Arc::new(scope));
        self
    }

    /// The database identity each call runs as (decision 13).
    #[must_use]
    pub fn identity(
        mut self,
        identity: impl for<'p> Fn(&Principal<'p>) -> DbIdentity + Send + Sync + 'static,
    ) -> FilesSource {
        self.identity = Some(Arc::new(identity));
        self
    }

    /// The store's name.
    pub fn store_name(&self) -> &str {
        &self.store_name
    }

    fn scope(&self, who: &Principal<'_>, rule: FileRule) -> Result<Option<Condition>, String> {
        match &self.scope {
            Some(scope) => scope(who, rule),
            None => Ok(None),
        }
    }

    fn who(&self, who: &Principal<'_>) -> Option<DbIdentity> {
        self.identity.as_ref().map(|identity| identity(who))
    }

    async fn row(
        &self,
        who: &Principal<'_>,
        id: i64,
        rule: FileRule,
    ) -> Result<Option<FileRow>, String> {
        let scope = self.scope(who, rule)?;
        let identity = self.who(who);
        self.index
            .get(&self.store_name, id, scope.as_ref(), identity.as_ref())
            .await
            .map_err(|e| e.to_string())
    }

    fn preview(&self, row: &FileRow) -> Preview {
        let (Some(path), Some(key)) = (&self.path, row.key()) else {
            return Preview::None;
        };
        // A short token for one address in this store (D26).
        let token = self.tokens.issue(&key);
        let url = format!("{path}/{}?token={}", key.to_hex(), token.as_str());
        match &self.thumb {
            Some(size) if row.is_image() => Preview::Thumbnail(format!("{url}&thumb={size}")),
            _ => Preview::Download(url),
        }
    }
}

#[async_trait]
impl FilesData for FilesSource {
    async fn page(&self, who: &Principal<'_>, query: FilesQuery) -> Result<FilesPage, String> {
        let scope = self.scope(who, FileRule::List)?;
        let identity = self.who(who);
        self.index
            .page(&self.store_name, &query, scope.as_ref(), identity.as_ref())
            .await
            .map_err(|e| e.to_string())
    }

    async fn file(&self, who: &Principal<'_>, id: i64) -> Result<Option<FileView>, String> {
        let Some(row) = self.row(who, id, FileRule::View).await? else {
            return Ok(None);
        };
        let missing = match row.key() {
            Some(key) => !self.store.exists(&key).await.map_err(|e| e.to_string())?,
            None => true,
        };
        let preview = if missing {
            Preview::None
        } else {
            self.preview(&row)
        };
        Ok(Some(FileView {
            row,
            missing,
            preview,
            shared: self.dedupe,
        }))
    }

    async fn delete(&self, who: &Principal<'_>, id: i64) -> Result<(), String> {
        // The admission test of the policy's `delete`: the row, under the
        // rule, as the staff member. Refused and missing read the same.
        let Some(row) = self.row(who, id, FileRule::Delete).await? else {
            return Err(format!(
                "no file {id} that you may delete in the store `{}`\nhelp: reload the list; the \
                 file may be gone, or your role does not cover it",
                self.store_name
            ));
        };
        let key = row.key().ok_or_else(|| {
            format!("the row {id} holds no address\nhelp: run `storage-reconcile --prune`")
        })?;
        // The object and its variants, then the row (D39). A row whose
        // object is already gone is removed all the same.
        match self.store.delete(&key).await {
            Ok(()) => Ok(()),
            Err(StorageError::NotFound) => self
                .index
                .forget(&self.store_name, &key)
                .await
                .map(drop)
                .map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        }
    }

    async fn set_owner(
        &self,
        who: &Principal<'_>,
        id: i64,
        owner: Option<String>,
    ) -> Result<(), String> {
        // The admission test of the policy's `update`, as for a delete.
        if self.row(who, id, FileRule::Update).await?.is_none() {
            return Err(format!(
                "no file {id} whose owner you may change in the store `{}`\nhelp: reload the \
                 list; the file may be gone, or your role does not cover it",
                self.store_name
            ));
        }
        let owner = owner
            .map(|o| o.trim().to_string())
            .filter(|o| !o.is_empty());
        self.index
            .set_owner(&self.store_name, id, owner.as_deref())
            .await
            .map(drop)
            .map_err(|e| e.to_string())
    }

    async fn variants(
        &self,
        who: &Principal<'_>,
        id: i64,
    ) -> Result<Option<Vec<CachedVariant>>, String> {
        let Some(row) = self.row(who, id, FileRule::View).await? else {
            return Ok(None);
        };
        let Some(key) = row.key() else {
            return Ok(Some(Vec::new()));
        };
        self.store
            .variants(&key)
            .await
            .map(Some)
            .map_err(|e| e.to_string())
    }

    async fn drop_variants(&self, who: &Principal<'_>, id: i64) -> Result<u64, String> {
        // The admission test of the policy's `delete`, as for a delete:
        // the variants are the file's, in another size.
        let Some(row) = self.row(who, id, FileRule::Delete).await? else {
            return Err(format!(
                "no file {id} whose variants you may drop in the store `{}`\nhelp: reload the \
                 list; the file may be gone, or your role does not cover it",
                self.store_name
            ));
        };
        let Some(key) = row.key() else {
            return Ok(0);
        };
        self.store
            .drop_variants(&key, &|_| false)
            .await
            .map_err(|e| e.to_string())
    }
}

/// The data side of a Files tab on the backoffice wire.
pub struct FilesServe(Arc<dyn FilesData>);

impl FilesServe {
    /// Serves `data`.
    pub fn new(data: Arc<dyn FilesData>) -> FilesServe {
        FilesServe(data)
    }

    /// As the wire server takes it.
    pub fn shared(self) -> Arc<dyn PanelServe> {
        Arc::new(self)
    }
}

impl std::fmt::Debug for FilesServe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FilesServe")
    }
}

fn decode(call: &str) -> Result<FilesCall, String> {
    serde_json::from_str(call).map_err(|e| format!("a files call did not decode: {e}"))
}

#[async_trait]
impl PanelServe for FilesServe {
    fn level(&self, call: &str) -> Result<Level, String> {
        decode(call).map(|call| match call {
            FilesCall::Page(_) | FilesCall::File { .. } | FilesCall::Variants { .. } => Level::Read,
            FilesCall::Delete { .. } | FilesCall::Owner { .. } | FilesCall::DropVariants { .. } => {
                Level::Edit
            }
        })
    }

    async fn serve(&self, who: &Principal<'_>, call: &str) -> Result<String, String> {
        let answer = match decode(call)? {
            FilesCall::Page(query) => FilesAnswer::Page(self.0.page(who, query).await?),
            FilesCall::File { id } => FilesAnswer::File(self.0.file(who, id).await?),
            FilesCall::Delete { id } => {
                self.0.delete(who, id).await?;
                FilesAnswer::Done
            }
            FilesCall::Owner { id, owner } => {
                self.0.set_owner(who, id, owner).await?;
                FilesAnswer::Done
            }
            FilesCall::Variants { id } => FilesAnswer::Variants(self.0.variants(who, id).await?),
            FilesCall::DropVariants { id } => {
                FilesAnswer::Dropped(self.0.drop_variants(who, id).await?)
            }
        };
        serde_json::to_string(&answer).map_err(|e| format!("a files answer did not encode: {e}"))
    }
}

/// A Files tab's data in another process, through the backoffice wire.
pub struct RemoteFiles {
    wire: Arc<dyn PanelWire>,
    tab: String,
}

impl RemoteFiles {
    /// The files of the tab `tab` ([`tab_key`]) behind `wire`.
    pub fn new(wire: Arc<dyn PanelWire>, tab: impl Into<String>) -> RemoteFiles {
        RemoteFiles {
            wire,
            tab: tab.into(),
        }
    }

    async fn ask(&self, who: &Principal<'_>, call: &FilesCall) -> Result<FilesAnswer, String> {
        let text =
            serde_json::to_string(call).map_err(|e| format!("a files call did not encode: {e}"))?;
        let answer = self.wire.send(who, &self.tab, text).await?;
        serde_json::from_str(&answer).map_err(|e| format!("a files answer did not decode: {e}"))
    }
}

impl std::fmt::Debug for RemoteFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RemoteFiles({})", self.tab)
    }
}

const WRONG: &str = "the data side answered another call";

#[async_trait]
impl FilesData for RemoteFiles {
    async fn page(&self, who: &Principal<'_>, query: FilesQuery) -> Result<FilesPage, String> {
        match self.ask(who, &FilesCall::Page(query)).await? {
            FilesAnswer::Page(page) => Ok(page),
            _ => Err(WRONG.into()),
        }
    }

    async fn file(&self, who: &Principal<'_>, id: i64) -> Result<Option<FileView>, String> {
        match self.ask(who, &FilesCall::File { id }).await? {
            FilesAnswer::File(view) => Ok(view),
            _ => Err(WRONG.into()),
        }
    }

    async fn delete(&self, who: &Principal<'_>, id: i64) -> Result<(), String> {
        match self.ask(who, &FilesCall::Delete { id }).await? {
            FilesAnswer::Done => Ok(()),
            _ => Err(WRONG.into()),
        }
    }

    async fn set_owner(
        &self,
        who: &Principal<'_>,
        id: i64,
        owner: Option<String>,
    ) -> Result<(), String> {
        match self.ask(who, &FilesCall::Owner { id, owner }).await? {
            FilesAnswer::Done => Ok(()),
            _ => Err(WRONG.into()),
        }
    }

    async fn variants(
        &self,
        who: &Principal<'_>,
        id: i64,
    ) -> Result<Option<Vec<CachedVariant>>, String> {
        match self.ask(who, &FilesCall::Variants { id }).await? {
            FilesAnswer::Variants(list) => Ok(list),
            _ => Err(WRONG.into()),
        }
    }

    async fn drop_variants(&self, who: &Principal<'_>, id: i64) -> Result<u64, String> {
        match self.ask(who, &FilesCall::DropVariants { id }).await? {
            FilesAnswer::Dropped(n) => Ok(n),
            _ => Err(WRONG.into()),
        }
    }
}

/// Where the tab reads.
enum Source {
    /// The store, the index and the policy, which arrive with the first
    /// request.
    Local(Late<FilesSource>),
    /// Any data side: another process, through the wire.
    Data(Arc<dyn FilesData>),
}

/// The Files tab of one store.
pub struct FilesPanel {
    store: String,
    key: String,
    source: Source,
    per_page: u32,
}

impl FilesPanel {
    /// The tab over `source`, for a test or an application that builds its
    /// own.
    pub fn new(source: FilesSource) -> FilesPanel {
        let store = source.store_name.clone();
        FilesPanel::late(store, Late::ready(source))
    }

    /// The tab of the store `store`, over a source that arrives later, in
    /// `cell`. A generated admin mounts its routes before any plugin
    /// starts, and fills the cell from the first request's context.
    pub fn late(store: impl Into<String>, cell: Late<FilesSource>) -> FilesPanel {
        let store = store.into();
        FilesPanel {
            key: tab_key(&store),
            store,
            source: Source::Local(cell),
            per_page: PER_PAGE,
        }
    }

    /// The tab of the store `store` over any [`FilesData`]:
    /// [`RemoteFiles`] in the backoffice binary.
    pub fn over(store: impl Into<String>, data: Arc<dyn FilesData>) -> FilesPanel {
        let store = store.into();
        FilesPanel {
            key: tab_key(&store),
            store,
            source: Source::Data(data),
            per_page: PER_PAGE,
        }
    }

    /// How many files a page shows: at least one, at most a hundred.
    #[must_use]
    pub fn per_page(mut self, per_page: u32) -> FilesPanel {
        self.per_page = per_page.clamp(1, crate::index::MAX_PAGE);
        self
    }

    fn data(&self) -> Option<Arc<dyn FilesData>> {
        match &self.source {
            Source::Local(cell) => cell
                .get()
                .map(|source| Arc::new(source.clone()) as Arc<dyn FilesData>),
            Source::Data(data) => Some(Arc::clone(data)),
        }
    }

    fn heading(&self) -> String {
        self.label()
    }
}

fn failed(e: String) -> AdminError {
    AdminError::Data(brocanth_admin::DataError::Backend(e))
}

#[async_trait]
impl Panel for FilesPanel {
    fn key(&self) -> &str {
        &self.key
    }

    fn label(&self) -> String {
        if self.store == DEFAULT_STORE {
            "Files".to_string()
        } else {
            format!("Files ({})", self.store)
        }
    }

    fn serve(&self) -> Option<Arc<dyn PanelServe>> {
        match &self.source {
            Source::Local(cell) => {
                Some(FilesServe::new(Arc::new(LateSource(cell.clone()))).shared())
            }
            Source::Data(_) => None,
        }
    }

    fn remote(&self, wire: Arc<dyn PanelWire>) -> Option<Arc<dyn Panel>> {
        let data = Arc::new(RemoteFiles::new(wire, self.key.clone()));
        Some(Arc::new(
            FilesPanel::over(self.store.clone(), data).per_page(self.per_page),
        ))
    }

    async fn render(&self, r: PanelRequest<'_>) -> Result<Option<PanelPage>, AdminError> {
        let Some(data) = self.data() else {
            return Ok(Some(PanelPage::body(
                self.heading(),
                format!(
                    "<p class=\"{}\">The files index is not registered in this application.</p>",
                    parts::muted()
                ),
            )));
        };
        if r.post {
            if let Some(id) = r
                .path
                .strip_suffix("/variants/drop")
                .and_then(|id| id.parse::<i64>().ok())
            {
                if r.can_act {
                    data.drop_variants(&r.principal, id).await.map_err(failed)?;
                }
                return Ok(Some(PanelPage::redirect(r.url(&id.to_string()))));
            }
            if let Some(id) = r
                .path
                .strip_suffix("/owner")
                .and_then(|id| id.parse::<i64>().ok())
            {
                if r.can_act {
                    let owner = r.submission.get("owner").map(str::to_string);
                    data.set_owner(&r.principal, id, owner)
                        .await
                        .map_err(failed)?;
                }
                return Ok(Some(PanelPage::redirect(r.url(&id.to_string()))));
            }
            let Some(id) = r
                .path
                .strip_suffix("/delete")
                .and_then(|id| id.parse::<i64>().ok())
            else {
                return Ok(None);
            };
            // The confirmation is part of the form: a post without it goes
            // back to the detail.
            if !r.can_act || r.submission.get("confirm") != Some("yes") {
                return Ok(Some(PanelPage::redirect(r.url(&id.to_string()))));
            }
            data.delete(&r.principal, id).await.map_err(failed)?;
            return Ok(Some(PanelPage::redirect(r.url(""))));
        }
        if r.path.is_empty() {
            let query = query_of(&r, self.per_page);
            let page = data
                .page(&r.principal, query.clone())
                .await
                .map_err(failed)?;
            return Ok(Some(PanelPage::body(
                self.heading(),
                list(&r, &query, &page),
            )));
        }
        let Ok(id) = r.path.parse::<i64>() else {
            return Ok(None);
        };
        let Some(view) = data.file(&r.principal, id).await.map_err(failed)? else {
            return Ok(None);
        };
        // A data side that cannot list them (an older application behind
        // the wire, a store with no listing) shows the detail without the
        // list, and says why.
        let variants = if view.missing {
            Ok(Some(Vec::new()))
        } else {
            data.variants(&r.principal, id).await
        };
        let mut html = detail(&r, &view);
        html.push_str(&variants_html(&r, &view, variants));
        Ok(Some(PanelPage::body(
            format!("{} · {}", self.heading(), name_of(&view.row)),
            html,
        )))
    }
}

/// The source in a late cell, for the wire server: the cell fills with the
/// first request, after the server registered the tab.
struct LateSource(Late<FilesSource>);

impl LateSource {
    fn source(&self) -> Result<&FilesSource, String> {
        self.0.get().ok_or_else(|| {
            "the files index is not ready in this application\nhelp: register the storage and \
             storage_index plugins; the tab reads them from the first request"
                .to_string()
        })
    }
}

#[async_trait]
impl FilesData for LateSource {
    async fn page(&self, who: &Principal<'_>, query: FilesQuery) -> Result<FilesPage, String> {
        self.source()?.page(who, query).await
    }

    async fn file(&self, who: &Principal<'_>, id: i64) -> Result<Option<FileView>, String> {
        self.source()?.file(who, id).await
    }

    async fn delete(&self, who: &Principal<'_>, id: i64) -> Result<(), String> {
        self.source()?.delete(who, id).await
    }

    async fn set_owner(
        &self,
        who: &Principal<'_>,
        id: i64,
        owner: Option<String>,
    ) -> Result<(), String> {
        self.source()?.set_owner(who, id, owner).await
    }

    async fn variants(
        &self,
        who: &Principal<'_>,
        id: i64,
    ) -> Result<Option<Vec<CachedVariant>>, String> {
        self.source()?.variants(who, id).await
    }

    async fn drop_variants(&self, who: &Principal<'_>, id: i64) -> Result<u64, String> {
        self.source()?.drop_variants(who, id).await
    }
}

/// The filters of the list screen, from the query string (D48).
fn query_of(r: &PanelRequest<'_>, per_page: u32) -> FilesQuery {
    let text = |name: &str| r.param(name).filter(|v| !v.trim().is_empty());
    FilesQuery {
        owner: text("owner"),
        kind: text("type").and_then(|t| TypeFilter::parse(&t)),
        name: text("name"),
        after: text("after").and_then(|d| day(&d)),
        before: text("before").and_then(|d| day(&d)),
        backfilled: match text("backfilled").as_deref() {
            Some("yes") => Some(true),
            Some("no") => Some(false),
            _ => None,
        },
        cursor: text("cursor").and_then(|c| c.parse().ok()),
        limit: per_page,
    }
}

fn name_of(row: &FileRow) -> String {
    row.filename
        .clone()
        .unwrap_or_else(|| row.address[..12].to_string())
}

fn list(r: &PanelRequest<'_>, query: &FilesQuery, page: &FilesPage) -> String {
    let value = |v: Option<&str>| escape(v.unwrap_or(""));
    let day_value = |at: Option<i64>| at.map(|at| date(at)[..10].to_string());
    let mut html = format!(
        "<form method=\"get\" action=\"{action}\" class=\"{bar}\">\
         <input class=\"{c}\" name=\"owner\" placeholder=\"owner\" value=\"{owner}\">\
         <input class=\"{c}\" name=\"type\" placeholder=\"image, other or a type\" value=\"{kind}\">\
         <input class=\"{c}\" name=\"name\" placeholder=\"filename starts with\" value=\"{name}\">\
         <input class=\"{c}\" type=\"date\" name=\"after\" value=\"{after}\">\
         <input class=\"{c}\" type=\"date\" name=\"before\" value=\"{before}\">\
         <select class=\"{c}\" name=\"backfilled\"><option value=\"\">all rows</option>\
         <option value=\"yes\"{yes}>backfilled</option><option value=\"no\"{no}>recorded</option></select>\
         <button class=\"{button}\" type=\"submit\">Filter</button></form>",
        action = escape(&r.url("")),
        bar = parts::bar(),
        c = parts::control(),
        button = parts::button(),
        owner = value(query.owner.as_deref()),
        kind = value(query.kind.as_ref().map(TypeFilter::as_str)),
        name = value(query.name.as_deref()),
        after = value(day_value(query.after).as_deref()),
        before = value(day_value(query.before).as_deref()),
        yes = if query.backfilled == Some(true) { " selected" } else { "" },
        no = if query.backfilled == Some(false) { " selected" } else { "" },
    );
    if page.rows.is_empty() {
        html.push_str(&format!(
            "<p class=\"{}\">No file matches.</p>",
            parts::empty()
        ));
        return html;
    }
    // The total of every page, counted up to a cap (D70).
    let total = if page.more {
        format!("More than {} files match.", crate::index::COUNT_CAP)
    } else if page.total == 1 {
        "1 file matches.".to_string()
    } else {
        format!("{} files match.", page.total)
    };
    html.push_str(&format!("<p class=\"{}\">{total}</p>", parts::muted()));
    html.push_str(&format!(
        "<table class=\"{}\"><thead><tr><th class=\"{th}\">File</th><th class=\"{th}\">Type</th>\
         <th class=\"{th}\">Size</th><th class=\"{th}\">Owner</th><th class=\"{th}\">Stored</th></tr></thead><tbody>",
        parts::table(),
        th = parts::th()
    ));
    for row in &page.rows {
        html.push_str(&format!(
            "<tr><td class=\"{td}\"><a href=\"{href}\">{name}</a></td><td class=\"{td}\">{ty}</td>\
             <td class=\"{td}\">{size}</td><td class=\"{td}\">{owner}</td><td class=\"{td}\">{at}</td></tr>",
            td = parts::td(),
            href = escape(&r.url(&row.id.to_string())),
            name = escape(&name_of(row)),
            ty = escape(&row.content_type),
            size = row.size,
            owner = escape(row.owner.as_deref().unwrap_or("unknown")),
            at = stored(row),
        ));
    }
    html.push_str("</tbody></table>");
    if let Some(next) = page.next {
        let mut link = format!("{}?cursor={next}", r.url(""));
        for (name, v) in [
            ("owner", query.owner.clone()),
            ("type", query.kind.as_ref().map(|k| k.as_str().to_string())),
            ("name", query.name.clone()),
            ("after", day_value(query.after)),
            ("before", day_value(query.before)),
            (
                "backfilled",
                query
                    .backfilled
                    .map(|b| if b { "yes" } else { "no" }.to_string()),
            ),
        ] {
            if let Some(v) = v {
                link.push_str(&format!("&{name}={}", encode(&v)));
            }
        }
        html.push_str(&format!(
            "<p class=\"{}\"><a href=\"{}\">Older</a></p>",
            parts::bar(),
            escape(&link)
        ));
    }
    html
}

fn stored(row: &FileRow) -> String {
    if row.backfilled {
        format!(
            "{} (backfilled: time and owner unknown)",
            date(row.created_at)
        )
    } else {
        date(row.created_at)
    }
}

fn detail(r: &PanelRequest<'_>, view: &FileView) -> String {
    let row = &view.row;
    let mut html = format!(
        "<table class=\"{}\"><tbody>\
         <tr><th class=\"{th}\">Name</th><td class=\"{td}\">{name}</td></tr>\
         <tr><th class=\"{th}\">Type</th><td class=\"{td}\">{ty}</td></tr>\
         <tr><th class=\"{th}\">Size</th><td class=\"{td}\">{size} bytes</td></tr>\
         <tr><th class=\"{th}\">Owner</th><td class=\"{td}\">{owner}</td></tr>\
         <tr><th class=\"{th}\">Stored</th><td class=\"{td}\">{at}</td></tr>\
         <tr><th class=\"{th}\">Address</th><td class=\"{td} {mono}\">{address}</td></tr>\
         </tbody></table>",
        parts::table(),
        th = parts::th(),
        td = parts::td(),
        mono = parts::mono(),
        name = escape(row.filename.as_deref().unwrap_or("(no name)")),
        ty = escape(&row.content_type),
        size = row.size,
        owner = escape(row.owner.as_deref().unwrap_or("unknown")),
        at = stored(row),
        address = escape(&row.address),
    );
    if view.missing {
        html.push_str(&format!(
            "<p class=\"{}\">Missing: the store holds no object at this address. Delete the row, \
             or run <code>storage-reconcile --prune</code>.</p>",
            parts::muted()
        ));
    }
    match &view.preview {
        // An image the store sniffed, as a thumbnail through the download
        // route, which sends `nosniff` and the sandbox policy (D49).
        Preview::Thumbnail(url) => {
            html.push_str(&format!("<p><img src=\"{}\" alt=\"\"></p>", escape(url)))
        }
        // Anything else is a link, never inline.
        Preview::Download(url) => html.push_str(&format!(
            "<p><a href=\"{}\" rel=\"noreferrer\" download>Download</a></p>",
            escape(url)
        )),
        Preview::None => {}
    }
    if r.can_act {
        // Staff give a file to another account, or to nobody (D69).
        html.push_str(&format!(
            "<form method=\"post\" action=\"{action}\" class=\"{bar}\">\
             <input class=\"{c}\" name=\"owner\" placeholder=\"account, or empty for nobody\" value=\"{owner}\"> \
             <button class=\"{button}\" type=\"submit\">Change owner</button></form>",
            action = escape(&r.url(&format!("{}/owner", row.id))),
            bar = parts::bar(),
            c = parts::control(),
            button = parts::button(),
            owner = escape(row.owner.as_deref().unwrap_or("")),
        ));
        let warning = if view.shared {
            "This store dedupes: identical uploads share these bytes, and the delete removes \
             them for every record that holds the address."
        } else {
            "The delete removes the file and its thumbnails. It cannot be undone."
        };
        html.push_str(&format!(
            "<form method=\"post\" action=\"{action}\"><p>{warning}</p>\
             <label><input type=\"checkbox\" name=\"confirm\" value=\"yes\" required> I understand</label> \
             <button class=\"{danger}\" type=\"submit\">Delete</button></form>",
            action = escape(&r.url(&format!("{}/delete", row.id))),
            danger = parts::button_danger(),
        ));
    }
    html
}

/// The cached variants of a file in its detail: a table of names and
/// sizes, and with `edit` a "Drop variants" button.
fn variants_html(
    r: &PanelRequest<'_>,
    view: &FileView,
    variants: Result<Option<Vec<CachedVariant>>, String>,
) -> String {
    let mut html = format!("<h2 class=\"{}\">Variants</h2>", parts::muted());
    let list = match variants {
        Ok(Some(list)) => list,
        Ok(None) => return String::new(),
        Err(e) => {
            html.push_str(&format!(
                "<p class=\"{}\">The variants cannot be listed: {}</p>",
                parts::muted(),
                escape(e.lines().next().unwrap_or(""))
            ));
            return html;
        }
    };
    if list.is_empty() {
        html.push_str(&format!(
            "<p class=\"{}\">No cached variant. A size a page asks for renders on its first \
             request.</p>",
            parts::empty()
        ));
        return html;
    }
    let total: u64 = list.iter().map(|v| v.size).sum();
    html.push_str(&format!(
        "<p class=\"{}\">{} cached, {total} bytes.</p>",
        parts::muted(),
        list.len()
    ));
    html.push_str(&format!(
        "<table class=\"{}\"><thead><tr><th class=\"{th}\">Variant</th>\
         <th class=\"{th}\">Size</th></tr></thead><tbody>",
        parts::table(),
        th = parts::th()
    ));
    for variant in &list {
        html.push_str(&format!(
            "<tr><td class=\"{td} {mono}\">{name}</td><td class=\"{td}\">{size} bytes</td></tr>",
            td = parts::td(),
            mono = parts::mono(),
            name = escape(&variant.name),
            size = variant.size,
        ));
    }
    html.push_str("</tbody></table>");
    if r.can_act {
        html.push_str(&format!(
            "<form method=\"post\" action=\"{action}\" class=\"{bar}\">\
             <p>Drop the cached variants to free their space or to force a new render. \
             The file stays; each size renders again on its next request.</p>\
             <button class=\"{button}\" type=\"submit\">Drop variants</button></form>",
            action = escape(&r.url(&format!("{}/variants/drop", view.row.id))),
            bar = parts::bar(),
            button = parts::button(),
        ));
    }
    html
}

/// `YYYY-MM-DD` as seconds since 1970-01-01 UTC, at midnight.
fn day(text: &str) -> Option<i64> {
    let mut parts = text.trim().splitn(3, '-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from civil (H. Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) * 86_400)
}

/// Seconds since 1970-01-01 UTC as `YYYY-MM-DD HH:MM UTC`.
fn date(at: i64) -> String {
    let days = at.div_euclid(86_400);
    let secs = at.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        secs / 3600,
        secs % 3600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::{date, day, tab_key};

    #[test]
    fn a_day_and_a_date_read_each_other() {
        assert_eq!(day("1970-01-01"), Some(0));
        assert_eq!(day("2026-11-29"), Some(1_795_910_400));
        assert_eq!(date(1_795_910_400 + 3_660), "2026-11-29 01:01 UTC");
        assert_eq!(date(day("2000-02-29").unwrap()), "2000-02-29 00:00 UTC");
        assert_eq!(day("2026-13-01"), None);
        assert_eq!(day("soon"), None);
    }

    #[test]
    fn each_store_has_a_tab_of_its_own() {
        assert_eq!(tab_key("default"), "files");
        assert_eq!(tab_key("public"), "files_public");
    }
}
