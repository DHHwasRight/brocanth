//! `storage-index` -- what `brocanth create` writes when a project asks for
//! the files index (`docs/object-storage.md` §10): a row per stored file in
//! `brocanth_files`, the Files tab of each store, and a reconcile command.
//!
//! A project gets:
//!
//! - `src/plugins/storage_index/mod.rs`: the plugin, which hands the `db`
//!   pool to the index and creates the table (`[storage_index] migrate`);
//!   with `policy`, the `FilePolicy` over `brocanth_files`, `#[db]` with
//!   `rls` (D44); with the admin, the source of each store's tab;
//! - the `Indexed` wrap of each store, default and named, in
//!   `src/plugins/storage/mod.rs` and `stores.rs` (D39);
//! - with `auth` and `storage-routes`, the uploader in the upload guard
//!   (D40);
//! - with `commands`, `src/commands/storage_reconcile.rs` (D42);
//! - one Files tab per store in `plugins::admin_panels` (D46).
//!
//! The wrap, the guard and the stores are lines in files the `storage` and
//! `storage-routes` modules write: those modules read this one's choice at
//! the place they use it (`docs/module-config.md` §9, decision 1). The
//! functions below are what they call.

use brocanth_scaffold::snippet::{configurable, integration, settings_derive};
use brocanth_scaffold::{
    AdminPanel, AgentsSection, Category, ConfigCheck, Contribution, Dep, Manifest, Module, PgPool,
    Project, Scaffold, Setting, Slot, Tab, Upgrade,
};

use super::named::{self, Named};
use super::Backend;

/// The files index, as a choice on the menu.
pub struct StorageIndex;

impl Module for StorageIndex {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "storage-index",
            "a row per stored file in Postgres: a Files tab per store, and a reconcile command",
        )
        .tables(&["brocanth_files"])
        .category(Category::Enhancer)
        .part_of_but_off("storage")
        .because("it records the files the parent stores")
        .requires::<PgPool>("the rows live in the `db` database, on its pool")
        .after("storage")
        .after("storage-routes")
        .adapts_to(
            "policy",
            "a `FilePolicy` over `brocanth_files`: an account sees its own files, staff every file; the tab ANDs it into each page",
        )
        .adapts_to(
            "rls",
            "with `policy`, the policy is `#[db]`: the database checks it too, and only the `storage_index` role writes a row",
        )
        .adapts_to(
            "commands",
            "`cargo run -- storage-reconcile`: report, `--apply`, `--prune`",
        )
        .adapts_to(
            "storage-routes",
            "a file's detail previews it through the download route",
        )
        .adapts_to(
            "storage-thumbnails",
            "an image previews as a thumbnail",
        )
        .adapts_to(
            "auth",
            "with `storage-routes`, the upload guards name the signed-in account as the uploader the index records",
        )
        .exports(
            "db_policies",
            &["crate::plugins::storage_index::db_policies"],
            "with `policy` and `rls`, the path of a `fn(&Role) -> RulePolicies`: the database policies of `brocanth_files` and its writer role, for `schema()`",
        )
        .contributes::<AdminPanel>(
            Tab::new(
                "files",
                "a Files tab per store: list, filter, preview and delete one file",
            ),
            true,
        )
        .contributes::<ConfigCheck>(
            Contribution::new("storage-index", "`deploy/migrate` for `[storage_index]`"),
            true,
        )
        .contributes::<AgentsSection>(
            Contribution::new("storage-index", "what the files index records, and who reads it"),
            true,
        )
        .asked_in("data", "A row per file in Postgres, for a Files tab")
        .krate(
            Dep::brocanth("brocanth-storage")
                .feature("index")
                .feature_with("admin", "admin")
                .note("the files index, and the Files tab with the admin"),
        )
        .added(
            "help: files stored before the index have no row; run `cargo run -- storage-reconcile` \
             to see them, then `--apply` to add their rows (owner unknown)",
        )
        // Claims, the change of owner and the sweep (D66 to D69) came
        // before revisions: a project at revision 0 may hold the old
        // policies, which `brocanth upgrade` never rewrites (MV14).
        .upgrade(
            Upgrade::to(1, "claims, the change of owner and the unclaimed-upload sweep")
                .run(
                    "brocanth rls make <name>",
                    "the claim, the change of owner and the sweep write as the `storage_index` role, \
                     which now needs UPDATE on brocanth_files (D68, D69): run it before you set \
                     `[storage_index] sweep_after`; until then they fail with the database's permission \
                     error, and so does a second put of the same bytes once `sweep_after` is set",
                )
                .only_with("rls")
                .run("migrate up", "`rls make` writes the new policies and applies nothing")
                .only_with("rls"),
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let policy = project.has("policy");
        let db = policy && project.has("rls");
        let routes = project.has("storage-routes");
        let thumbnails = project.has("storage-thumbnails");
        let admin = project.collector::<AdminPanel>().is_some();
        // The uploader reads the session only with routes to upload to.
        let auth = routes && project.has("auth");
        let stores = named::stores(project, None);
        let shape = Shape {
            policy,
            db,
            routes,
            thumbnails,
            admin,
            auth,
        };
        s.file(
            "src/plugins/storage_index/mod.rs",
            plugin_rs(project, &shape, &stores),
        );
        s.at(Slot::PluginsMod).line("pub mod storage_index;");
        configurable(s, project, "storage_index", "StorageIndex", settings());
        s.at(Slot::ConfigChecks)
            .line(r#"Entry::migrates("storage_index", "`brocanth_storage::index::SCHEMA`"),"#);
        if admin {
            let mut names = vec!["default".to_string()];
            names.extend(stores.iter().map(|s| s.name.clone()));
            for name in names {
                let key = if name == "default" {
                    "files".to_string()
                } else {
                    format!("files_{name}")
                };
                integration(
                    s,
                    "storage-index",
                    "admin",
                    Slot::AdminPanels,
                    &format!(
                        "// The files of the store `{name}`, as a tab: `{key}` in the roles.\n\
                         let store = \"{name}\";\n\
                         let files = late.cell(move |ctx| crate::plugins::storage_index::tab(ctx, store));\n\
                         config = config.panel(brocanth_storage::admin::FilesPanel::late(store, files));"
                    ),
                );
            }
        }
        if project.has("commands") {
            s.file("src/commands/storage_reconcile.rs", COMMAND_RS.to_string());
            s.at(Slot::CommandsMod).line("pub mod storage_reconcile;");
            s.file("src/commands/storage_sweep.rs", SWEEP_RS.to_string());
            s.at(Slot::CommandsMod).line("pub mod storage_sweep;");
        }
        let mut agents = AGENTS.to_string();
        if db {
            agents.push_str(AGENTS_DB);
        }
        s.at(Slot::AgentsSections).block(agents);
    }
}

fn settings() -> Vec<Setting> {
    vec![
        Setting::bool(
            "migrate",
            true,
            "Create the brocanth_files table on the first readiness check.",
        )
        .note("Off, for a project that keeps brocanth_storage::index::SCHEMA in a migration."),
        Setting::integer(
            "sweep_after",
            0,
            "Seconds an upload waits for a record to claim it before a sweep may delete it.",
        )
        .note(
            "0: no sweep. Set it (3600 or more) only once every record that takes a file\n\
             calls `FileIndex::claim`: a sweep deletes each file no record claimed.",
        ),
    ]
}

/// The lines `storage` adds to `src/plugins/storage/mod.rs`: each store
/// wrapped by the index, with where its objects are listed from.
pub(super) fn storage_plugin(mut text: String, backend: Backend, stores: &[Named]) -> String {
    let inventory = match backend {
        Backend::Fs => "Inventory::disk(&self.settings.root).ok()",
        Backend::Db => "None",
        Backend::S3 | Backend::Gcs | Backend::Azure => "inventory",
    };
    if backend != Backend::Db {
        sorted_use(&mut text, "use brocanth_storage::index::Inventory;\n");
    }
    if matches!(backend, Backend::S3 | Backend::Gcs | Backend::Azure) {
        swap(
            &mut text,
            "        let store: Arc<dyn Storage> = Arc::new(objects);\n",
            "        // Where the reconcile lists the objects (`storage-index`).\n\
             \x20       let inventory = Some(Inventory::bucket(Arc::clone(objects.bucket())));\n\
             \x20       let store: Arc<dyn Storage> = Arc::new(objects);\n",
        );
    }
    before(
        &mut text,
        "        let tokens = FileTokens::new(FileTokenKey::from_secret(",
        &format!(
            "        // The files index (`storage-index`): each put and delete of this store\n\
             \x20       // writes its row in `brocanth_files` too, as the store `default`.\n\
             \x20       let index = crate::plugins::storage_index::index(lc);\n\
             \x20       let store = index.wrap(\"default\", store, {inventory});\n"
        ),
    );
    if !stores.is_empty() {
        let at = text
            .find("        let named = stores::open(")
            .expect("the named stores open");
        let end = at + text[at..].find(";\n").expect("its end") + 2;
        text.insert_str(end, "        let named = named.indexed(&index);\n");
    }
    text
}

/// The lines `storage` adds to `src/plugins/storage/stores.rs`: where each
/// named store's objects are listed from, and the wrap.
pub(super) fn stores_file(mut text: String, stores: &[Named]) -> String {
    sorted_use(
        &mut text,
        "use brocanth_storage::index::{FileIndex, Inventory};\n",
    );
    swap(
        &mut text,
        "    pub path: Arc<OnceLock<String>>,\n}\n",
        "    pub path: Arc<OnceLock<String>>,\n\
         \x20   /// Where the reconcile lists the store's objects (`storage-index`).\n\
         \x20   /// `None` for a store whose objects are in the `db` database.\n\
         \x20   pub inventory: Option<Inventory>,\n}\n",
    );
    let mut wraps = String::new();
    for store in stores {
        wraps.push_str(&format!(
            "        self.{0}.index_in(\"{0}\", index);\n",
            store.name
        ));
    }
    after(
        &mut text,
        "    pub inventory: Option<Inventory>,\n}\n",
        &format!(
            "\nimpl NamedStore {{\n\
             \x20   /// This store, with its rows in the files index under `name`.\n\
             \x20   fn index_in(&mut self, name: &str, index: &FileIndex) {{\n\
             \x20       self.store = index.wrap(name, Arc::clone(&self.store), self.inventory.take());\n\
             \x20   }}\n\
             }}\n\
             \nimpl NamedStores {{\n\
             \x20   /// Each store, with its rows in the files index (`storage-index`).\n\
             \x20   pub(super) fn indexed(mut self, index: &FileIndex) -> Self {{\n\
             {wraps}\x20       self\n\
             \x20   }}\n\
             }}\n"
        ),
    );
    text = text
        .replace(
            "\n        path: Arc::default(),\n",
            "\n        path: Arc::default(),\n        inventory: None,\n",
        )
        .replace(
            "\n            path: Arc::default(),\n",
            "\n            path: Arc::default(),\n            inventory: None,\n",
        );
    text = text.replace(
        "        store: Arc::new(disk),\n        tokens: tokens(name, settings),\n        path: Arc::default(),\n        inventory: None,\n",
        "        store: Arc::new(disk),\n        tokens: tokens(name, settings),\n        path: Arc::default(),\n        inventory: Inventory::disk(&store.root).ok(),\n",
    );
    text.replace(
        "        store: Arc::new(objects),\n        tokens: tokens(name, settings),\n        path: Arc::default(),\n        inventory: None,\n",
        "        inventory: Some(Inventory::bucket(Arc::clone(objects.bucket()))),\n        store: Arc::new(objects),\n        tokens: tokens(name, settings),\n        path: Arc::default(),\n",
    )
}

/// The lines `storage-routes` adds to `src/plugins/storage_routes/mod.rs`:
/// whether the store dedupes, for the tab's warning; each guard, with the
/// uploader the index records (D40, `storage_index::Uploader`); with named
/// stores, the field the tests' stores now have.
pub(super) fn routes_plugin(mut text: String, stores: &[Named]) -> String {
    before(
        &mut text,
        "        let store = lc.services().get::<Arc<dyn Storage>>().cloned();\n",
        "        // The Files tab says when a delete removes shared bytes, and each\n\
         \x20       // guard names the uploader the files index records.\n\
         \x20       lc.services_mut()\n\
         \x20           .insert(crate::plugins::storage_index::Dedupe(self.settings.dedupe));\n\
         \x20       let uploader = crate::plugins::storage_index::uploader(lc);\n\
         \x20       let guard = uploader.guard(Guard);\n",
    );
    text = text.replace(
        "\n            path: Arc::default(),\n        };",
        "\n            path: Arc::default(),\n            inventory: None,\n        };",
    );
    text = text.replace("config, Guard)?", "config, guard)?");
    for store in stores {
        let camel = store.camel();
        text = text.replace(
            &format!("            Guard{camel},\n"),
            &format!("            uploader.guard(Guard{camel}),\n"),
        );
    }
    text
}

const UPLOADER_AUTH: &str = r#"
// ---------------------------------------------------------------------------
// Who uploads
// ---------------------------------------------------------------------------

/// Who uploads, as the files index records it (D40): the guards of
/// `src/plugins/storage_routes/mod.rs` ask it after they said yes. The
/// signed-in account, or `None` for an upload with no live session.
#[derive(Clone, Default)]
pub struct Uploader(Arc<OnceLock<Services>>);

impl Uploader {
    /// The account the request's session opens, unless it is anonymous.
    async fn of(&self, request: &Request) -> Option<String> {
        let cookie = request.headers().get("cookie")?.to_str().ok()?;
        let session = self.0.get()?.sessions().from_cookie_header(cookie).await;
        let session = session.ok()?;
        (session.privilege != Privilege::Anonymous).then(|| session.account.to_string())
    }
}
"#;

const UPLOADER_NONE: &str = r#"
// ---------------------------------------------------------------------------
// Who uploads
// ---------------------------------------------------------------------------

/// Who uploads, as the files index records it (D40): the guards of
/// `src/plugins/storage_routes/mod.rs` ask it after they said yes. This
/// project has no `auth`, so no upload has an owner: write one here.
#[derive(Clone, Default)]
pub struct Uploader;

impl Uploader {
    /// No account: the row's owner is NULL, and only staff see it.
    async fn of(&self, _request: &Request) -> Option<String> {
        None
    }
}
"#;

const SIGNED: &str = r#"
impl Uploader {
    /// `guard`, with this uploader.
    pub fn guard<G>(&self, guard: G) -> Signed<G> {
        Signed(guard, self.clone())
    }
}

/// The one uploader of this application. Whichever plugin asks first
/// makes it.
pub fn uploader(lc: &mut Lifecycle<'_>) -> Uploader {
    if let Some(uploader) = lc.services().get::<Uploader>() {
        return uploader.clone();
    }
    let uploader = Uploader::default();
    lc.services_mut().insert(uploader.clone());
    uploader
}

/// A guard of the upload routes, with the uploader the index records.
pub struct Signed<G>(G, Uploader);

impl<G: UploadGuard> UploadGuard for Signed<G> {
    fn may_upload<'a>(&'a self, request: &'a Request, state: &'a RequestState) -> GuardFuture<'a> {
        self.0.may_upload(request, state)
    }

    fn uploader<'a>(&'a self, request: &'a Request, _: &'a RequestState) -> UploaderFuture<'a> {
        Box::pin(self.1.of(request))
    }
}
"#;

/// Each test of `tests` in `text` that is there skips without a database.
///
/// The index wraps each store, so a test that stores a file writes a row in
/// `brocanth_files` too. With nothing at `[db] url`, that write waits out
/// `acquire_timeout` and fails. Such a test prints `!! SKIPPED` and passes,
/// as the other generated tests that need the database do.
pub(super) fn tests_need_database(mut text: String, tests: &[&str]) -> String {
    let present: Vec<&str> = tests
        .iter()
        .copied()
        .filter(|name| text.contains(&format!("    async fn {name}() {{\n")))
        .collect();
    let Some(first) = present.first() else {
        return text;
    };
    before(
        &mut text,
        &format!("    #[tokio::test]\n    async fn {first}() {{\n"),
        TEST_DATABASE,
    );
    for name in present {
        after(
            &mut text,
            &format!("    async fn {name}() {{\n"),
            "        if !database() {\n            return;\n        }\n",
        );
    }
    text
}

/// The probe of [`tests_need_database`].
const TEST_DATABASE: &str = r#"    /// Whether something answers at `[db] url`. The files index records each
    /// stored file in Postgres, so a test that stores one says `!! SKIPPED`
    /// and passes without a database.
    fn database() -> bool {
        use std::net::{TcpStream, ToSocketAddrs as _};
        use std::str::FromStr as _;

        let layers = crate::plugins::layers().unwrap_or_else(|e| panic!("{e}"));
        let url = crate::plugins::db_settings(&layers)
            .unwrap_or_else(|e| panic!("{e}"))
            .url;
        let Ok(options) = brocanth_db::sqlx::postgres::PgConnectOptions::from_str(&url) else {
            eprintln!("!! SKIPPED: [db] url is not a Postgres URL");
            return false;
        };
        let (host, port) = (options.get_host().to_string(), options.get_port());
        let answers = host.starts_with('/')
            || (host.as_str(), port)
                .to_socket_addrs()
                .into_iter()
                .flatten()
                .any(|addr| {
                    TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(1)).is_ok()
                });
        if !answers {
            eprintln!("!! SKIPPED: nothing answers at {host}:{port}, the host of [db] url");
        }
        answers
    }

"#;

fn before(text: &mut String, anchor: &str, add: &str) {
    let at = text
        .find(anchor)
        .unwrap_or_else(|| panic!("the anchor {anchor:?} is in the file"));
    text.insert_str(at, add);
}

/// Inserts the import `line` among the `use brocanth_storage::` lines, in
/// the order rustfmt keeps them.
fn sorted_use(text: &mut String, line: &str) {
    let mut at = None;
    let mut offset = 0;
    for existing in text.split_inclusive('\n') {
        if existing.starts_with("use brocanth_storage::") {
            if existing > line {
                at = Some(offset);
                break;
            }
            // After this import, which may run over several lines.
            let end = offset + text[offset..].find(";\n").expect("its end") + 2;
            at = Some(end);
        }
        offset += existing.len();
    }
    let at = at.expect("the file imports brocanth_storage");
    text.insert_str(at, line);
}

fn after(text: &mut String, anchor: &str, add: &str) {
    let at = text
        .find(anchor)
        .unwrap_or_else(|| panic!("the anchor {anchor:?} is in the file"));
    text.insert_str(at + anchor.len(), add);
}

fn swap(text: &mut String, from: &str, to: &str) {
    assert!(text.contains(from), "{from:?} is in the file");
    *text = text.replacen(from, to, 1);
}

/// What `plugin_rs` writes, chosen once.
struct Shape {
    policy: bool,
    db: bool,
    routes: bool,
    thumbnails: bool,
    admin: bool,
    auth: bool,
}

/// The imports of `src/plugins/storage_index/mod.rs`, in rustfmt's order.
fn uses(shape: &Shape) -> String {
    let auth = shape.routes && shape.auth;
    let mut out = String::from("use std::sync::atomic::{AtomicBool, Ordering};\n");
    out.push_str(if auth {
        "use std::sync::{Arc, OnceLock};\n"
    } else {
        "use std::sync::Arc;\n"
    });
    out.push_str(
        "\nuse brocanth::plugin_api::{Lifecycle, Plugin, PluginError};\n\
         use brocanth::plugin_context::{ContextBuilder, ContextItem, ProvidesContext};\n",
    );
    if shape.routes {
        out.push_str("use brocanth::plugin_hooks::{Request, RequestState};\n");
    }
    if auth {
        out.push_str("use brocanth_auth::session::Privilege;\n");
    }
    if shape.db {
        out.push_str(
            "use brocanth_rls::{Command, DbIdentity, Policy, Role, RulePolicies, SqlExpr};\n",
        );
    }
    if shape.admin {
        out.push_str("use brocanth_storage::admin::FilesSource;\n");
    }
    out.push_str("use brocanth_storage::index::FileIndex;\n");
    if shape.routes {
        out.push_str("use brocanth_storage::routes::{GuardFuture, UploadGuard, UploaderFuture};\n");
    }
    if auth {
        out.push_str("\nuse crate::plugins::auth::Services;\n");
    }
    out
}

fn plugin_rs(project: &Project, shape: &Shape, stores: &[Named]) -> String {
    let Shape {
        policy,
        db,
        routes,
        thumbnails,
        admin,
        auth,
    } = *shape;
    let (derive, note) = settings_derive(project, "storage_index");
    let mut out = PLUGIN_RS
        .replace("@USES@", &uses(shape))
        .replace("@DERIVE@", &derive)
        .replace("@NOTE@", &note)
        .replace(
            "@WRITER@",
            if db {
                "\n        // As the `storage_index` role: the one role that writes a row.\n        .as_writer(DbIdentity::new().role(writer().name()))"
            } else {
                ""
            },
        )
        .replace(
            "@DEDUPE@",
            match (routes, auth) {
                (true, true) => "        self.dedupe = lc.services().get::<Dedupe>().is_some_and(|d| d.0);\n        // The uploader reads the session with the auth services, which the\n        // auth plugin published at its own `before_start`.\n        let auth = lc.services().get::<Services>().cloned();\n        if let Some(auth) = auth {\n            let _ = uploader(lc).0.set(auth);\n        }\n",
                (true, false) => "        self.dedupe = lc.services().get::<Dedupe>().is_some_and(|d| d.0);\n",
                (false, _) => "",
            },
        );
    if routes {
        out.push_str(DEDUPE_RS);
        out.push_str(if auth { UPLOADER_AUTH } else { UPLOADER_NONE });
        out.push_str(SIGNED);
    }
    if policy {
        out.push_str(
            &POLICY_RS
                .replace("@DB@", if db { "    #[db]\n" } else { "" })
                .replace(
                    "@APP_ONLY@",
                    if db {
                        "        #[app_only(\"only the storage_index role deletes a row, after the tab checked this rule\")]\n"
                    } else {
                        ""
                    },
                )
                .replace(
                    "@APP_ONLY_UPDATE@",
                    if db {
                        "        #[app_only(\"only the storage_index role changes a row, after the tab checked this rule\")]\n"
                    } else {
                        ""
                    },
                )
                .replace(
                    "@OWNER@",
                    // An app-only rule is Rust: it reads the subject's field
                    // through a reference.
                    if db { "who.account.clone()" } else { "who.account" },
                )
                .replace("@DB_CLAUSE@", if db { DB_CLAUSE } else { "" }),
        );
        if admin {
            out.push_str(SCOPE_RS);
        }
        if db {
            out.push_str(DB_RS);
        }
    }
    if admin {
        out.push_str(&tab_rs(policy, db, routes, thumbnails, stores));
    }
    out.push_str(TESTS_RS);
    out
}

/// `tab`: the Files tab of one store, from a request's context.
fn tab_rs(policy: bool, db: bool, routes: bool, thumbnails: bool, stores: &[Named]) -> String {
    let mut out = String::from(
        "\n// ---------------------------------------------------------------------------\n\
         // The Files tab\n\
         // ---------------------------------------------------------------------------\n\n\
         /// The Files tab of the store `store`, from a request's context: the\n\
         /// store as the index wraps it, its tokens, its routes and the policy.\n\
         /// `plugins::admin_panels` calls it once per store.\n\
         pub fn tab(ctx: &crate::pages::Ctx, store: &str) -> Option<FilesSource> {\n\
         \x20   let index = ctx.provided::<Index, _>()?;\n",
    );
    // The tokens of the store, and with the routes the path they answer at.
    let (default, named) = if routes {
        (
            "(\n                files.tokens.clone(),\n                Some(crate::modules::storage_routes::MODULE.path.to_string()),\n            )",
            "(named.tokens.clone(), named.path.get().cloned())",
        )
    } else {
        ("files.tokens.clone()", "named.tokens.clone()")
    };
    let bound = if routes { "(tokens, path)" } else { "tokens" };
    out.push_str(&format!(
        "    let {bound} = match store {{\n\
         \x20       \"default\" => {{\n\
         \x20           let files = ctx.provided::<crate::plugins::storage::FileStore, _>()?;\n\
         \x20           {default}\n\
         \x20       }}\n"
    ));
    if stores.is_empty() {
        out.push_str("        _ => return None,\n");
    } else {
        out.push_str(&format!(
            "        name => {{\n\
             \x20           let named = ctx\n\
             \x20               .provided::<crate::plugins::storage::NamedStores, _>()?\n\
             \x20               .get(name)?;\n\
             \x20           {named}\n\
             \x20       }}\n"
        ));
    }
    out.push_str(
        "    };\n\
         \x20   let wrapped = index.index.store(store)?;\n\
         \x20   let source = FilesSource::new(store, wrapped, index.index.clone(), tokens).dedupe(index.dedupe);\n",
    );
    if routes {
        let thumb = if thumbnails {
            "source\n            .routes(path)\n            .thumbnails(brocanth_storage::spec::DEFAULT_THUMB_SIZES[0])"
        } else {
            "source.routes(path)"
        };
        out.push_str(&format!(
            "    // A preview links to the download route. The first default size:\n\
             \x20   // keep it in `[storage_routes] thumb_sizes`.\n\
             \x20   let source = match path {{\n\
             \x20       Some(path) => {thumb},\n\
             \x20       None => source,\n\
             \x20   }};\n"
        ));
    }
    match (policy, db) {
        (true, true) => out.push_str(
            "    // The policy in each page's `WHERE`, and the member of staff's\n\
             \x20   // identity one floor down.\n\
             \x20   let source = source\n\
             \x20       .policy(scope)\n\
             \x20       .identity(|principal: &brocanth_admin::Principal<'_>| {\n\
             \x20           brocanth_rls::identity(&crate::plugins::rls::app_user(), &staff(principal))\n\
             \x20       });\n",
        ),
        (true, false) => out.push_str(
            "    // The policy in each page's `WHERE`.\n\
             \x20   let source = source.policy(scope);\n",
        ),
        (false, _) => {}
    }
    out.push_str("    Some(source)\n}\n");
    out
}

const PLUGIN_RS: &str = r#"//! The files index: a row per stored file in `brocanth_files`, written
//! beside each put and delete of every store (`docs/object-storage.md`
//! §10).
//!
//! Written once by `brocanth create`. This file is yours.
//!
//! `src/plugins/storage/mod.rs` wraps each store with the index, so the
//! routes, the tokens and your handlers keep `Arc<dyn Storage>` and every
//! write passes one place. The index is the record of what this
//! application stored: the download route never reads it. A failed row
//! write fails the upload, and the object stays; `storage-reconcile
//! --apply` adds its row once the database answers.
//!
//! A write records an owner when it carries one:
//!
//! ```ignore
//! let about = ObjectInfo::new().with_filename(name).with_owner(account);
//! let key = files.store.put(&bytes, &about).await?;
//! ```
//!
//! A record that takes a file claims it, so `storage-sweep` never deletes
//! it once `sweep_after` is set. `false`: the file is gone, upload again.
//!
//! ```ignore
//! let index: &Index = ctx.extract();
//! if !index.index.claim("default", &key).await? { /* ask for the file again */ }
//! ```

@USES@
/// What this plugin is built from.
///
/// @NOTE@
@DERIVE@
pub struct Settings {
    /// Create the brocanth_files table on the first readiness check.
    pub migrate: bool,
    /// Seconds an upload waits for a record to claim it before
    /// `storage-sweep` may delete it. 0: no sweep.
    pub sweep_after: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            migrate: true,
            sweep_after: 0,
        }
    }
}

/// The index every store writes, on the context.
///
/// A wrapper and not the index loose, because `ContextItem` is brocanth's
/// trait and `FileIndex` is `brocanth-storage`'s type.
#[derive(Clone)]
pub struct Index {
    /// The index, and each store it wraps (`FileIndex::registered`).
    pub index: FileIndex,
    /// `[storage_routes] dedupe`: a delete removes bytes other records hold.
    pub dedupe: bool,
}

impl ContextItem for Index {}

/// The one index of this application: the storage plugin wraps its stores
/// with it at `configure`, and this plugin hands it the pool at
/// `before_start`. Whichever plugin asks first makes it.
pub fn index(lc: &mut Lifecycle<'_>) -> FileIndex {
    if let Some(index) = lc.services().get::<FileIndex>() {
        return index.clone();
    }
    let index = FileIndex::late()@WRITER@;
    lc.services_mut().insert(index.clone());
    index
}

pub struct StorageIndex {
    settings: Settings,
    index: Option<FileIndex>,
    dedupe: bool,
}

impl Plugin for StorageIndex {
    type Config = Settings;
    type Provides = ProvidesContext<Index>;
    const NAME: &'static str = "storage_index";

    fn new(config: Settings) -> Self {
        Self {
            settings: config,
            index: None,
            dedupe: false,
        }
    }

    fn configure(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let index = index(lc);
        index.set_sweep_after(std::time::Duration::from_secs(self.settings.sweep_after));
        self.index = Some(index);
        Ok(())
    }

    fn before_start(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        // The pool the `db` plugin opened in its own `before_start`, which
        // runs first because that plugin is registered first.
        let Some(db) = lc.services().get::<brocanth_db::Db>().cloned() else {
            return Err(PluginError::new(
                "[storage_index] found no database pool\n\
                 help: register the `db` plugin before storage_index in src/plugins/mod.rs",
            ));
        };
        let index = index(lc);
        index.set(db);
@DEDUPE@        // Ready when one read of the table answers. With `migrate`, the
        // first check creates it; a project with reviewers turns it off and
        // keeps `brocanth_storage::index::SCHEMA` in a migration.
        let migrated = Arc::new(AtomicBool::new(!self.settings.migrate));
        let check = index.clone();
        lc.ready_when(move || {
            let index = check.clone();
            let migrated = Arc::clone(&migrated);
            async move {
                if !migrated.load(Ordering::Acquire) {
                    index.migrate().await.map_err(|e| e.to_string())?;
                    migrated.store(true, Ordering::Release);
                }
                index.probe().await.map_err(|e| e.to_string())
            }
        });
        self.index = Some(index);
        Ok(())
    }

    fn provide(&self, cx: &mut ContextBuilder) {
        if let Some(index) = &self.index {
            cx.insert(Index {
                index: index.clone(),
                dedupe: self.dedupe,
            });
        }
    }
}
"#;

const DEDUPE_RS: &str = r#"
/// `[storage_routes] dedupe`, which the routes plugin publishes for the
/// Files tab's warning.
pub struct Dedupe(pub bool);
"#;

const POLICY_RS: &str = r#"
// ---------------------------------------------------------------------------
// Who sees a file
// ---------------------------------------------------------------------------

use crate::plugins::policy::Visitor;

brocanth_policy::policy! {
    /// `brocanth_files`, the columns the rules read. The table has more
    /// (`address`, `size`, `filename`, `created_at`); a rule names none.
    pub entity FileRecord in "brocanth_files" {
        #[key] id: i64,
        /// `default`, or a named store's name.
        store: String,
        /// The account that stored it, as text. NULL for a system write or
        /// a backfilled row: staff only.
        owner: String,
        content_type: String,
        backfilled: bool,
    }

    /// Who sees and deletes a file of the index (D44), and who changes its
    /// owner (D69).
    ///
    /// Staff see and delete every file, and change its owner; an account
    /// sees and deletes its own. A NULL owner fails closed. No request
    /// writes a row (`create: never`): the index writes as its own role. A
    /// `public` store is the same: public means "download without a
    /// token", not "listable".
@DB@    pub policy FilePolicy(who: &Visitor) for FileRecord {
        list {
            who.admin => always,
            owner == who.account else deny,
        }
        create: never,
        // Checked by the Files tab before it deletes.
@APP_ONLY@        delete {
            who.admin => always,
            owner == @OWNER@ else deny,
        }
        // Checked by the Files tab before it gives a file to another
        // account: staff only.
@APP_ONLY_UPDATE@        update {
            who.admin => always,
        }@DB_CLAUSE@
    }
}
"#;

const SCOPE_RS: &str = r#"
/// The row scope of a call of the Files tab: the policy, for the member
/// of staff the backoffice says is calling (D47).
pub fn scope(
    principal: &brocanth_admin::Principal<'_>,
    rule: brocanth_storage::admin::FileRule,
) -> Result<Option<brocanth_policy::Condition>, String> {
    use brocanth_policy::Policy as _;
    use brocanth_storage::admin::FileRule;
    let who = staff(principal);
    let pred = match rule {
        FileRule::List => FilePolicy.list(&who),
        FileRule::View => FilePolicy.view(&who),
        FileRule::Delete => FilePolicy.delete(&who),
        FileRule::Update => FilePolicy.update(&who),
    };
    pred.condition::<FileRecord>(brocanth_policy::Dialect::Postgres)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// The member of staff, as the policy's subject: staff are `admin`, as in
/// `src/plugins/rls/mod.rs`.
pub fn staff(principal: &brocanth_admin::Principal<'_>) -> Visitor {
    Visitor {
        admin: !principal.is_anonymous(),
        ..Visitor::anonymous()
    }
}
"#;

/// The agreement test of the files policy, with `rls`.
const DB_CLAUSE: &str = r#"
        // The agreement test, run by `cargo test`: on a real Postgres, the
        // database policies admit the rows `condition()` admits. It reads
        // `[db] url`; with no database there, it prints `!! SKIPPED`.
        db {
            subjects: [
                Visitor::anonymous(),
                Visitor { account: Some("1".to_string()), ..Visitor::anonymous() },
                Visitor { admin: true, ..Visitor::anonymous() },
            ],
            url: crate::plugins::rls::agreement_url(),
        }"#;

const DB_RS: &str = r#"
/// The database policies of `brocanth_files` for `role`, and the
/// [`writer`]'s: `schema()` in `src/plugins/rls/mod.rs` calls it, and adds
/// the writer role with them. Run `brocanth rls make <name>` after a
/// change to the rules.
pub fn db_policies(role: &Role) -> RulePolicies {
    Policy::from_rules::<FilePolicy>(role)
        // A request deletes and changes no row: the index does, as its own
        // role.
        .manual(Command::Delete, SqlExpr::never())
        .manual(Command::Update, SqlExpr::never())
        // Reads, inserts, changes and deletes any row: the index records
        // and forgets a file for any account, claims it, sweeps it, gives
        // it to another owner, and the reconcile reads every row.
        .writer(
            writer(),
            [
                Command::Select,
                Command::Insert,
                Command::Update,
                Command::Delete,
            ],
        )
        // `id` is a `bigserial`: the writer draws it.
        .sequence("brocanth_files_id_seq")
}

/// The role the index writes as: the only one that inserts, changes or
/// deletes a row. A request runs as `app_user`, so a request cannot forge
/// a file's owner.
///
/// The login the application connects with must be a member, or `SET
/// ROLE` fails: add `.member("<your login role>")` here, as on `app_user`,
/// when the application does not connect as a superuser.
pub fn writer() -> Role {
    Role::new("storage_index")
}
"#;

const TESTS_RS: &str = r#"
#[cfg(test)]
mod tests {
    use super::Index;

    // Async: with `db`, the application builds inside a runtime.
    #[tokio::test]
    async fn every_store_is_wrapped_by_the_index() {
        let app = crate::app::build().expect("the application builds");
        let cx = app.core.context();
        let index: &Index = cx.extract();
        let registered = index.index.registered();
        assert_eq!(registered[0].name, "default", "{registered:?}");
    }
}
"#;

const COMMAND_RS: &str = r#"//! `storage-reconcile` -- the files index against the stores
//! (`docs/object-storage.md` D42).
//!
//! The bucket is not transactional, so the rows and the objects can drift:
//! a crash between the two writes, a write by code that does not wrap the
//! store, a restore. Without a flag the command reports and writes
//! nothing; a first run makes one listing per shard and no `head`.
//!
//! ```text
//! cargo run -- storage-reconcile                    report every store
//! cargo run -- storage-reconcile --store public     one store
//! cargo run -- storage-reconcile --apply            add a row per object with none,
//!                                                   delete staging uploads a day old
//! cargo run -- storage-reconcile --prune            delete each row with no object
//! ```
//!
//! It builds the application, as `serve` does, so it opens each store with
//! the same settings. Ordinary project code: rename it or delete it, and
//! delete its line in `src/commands/mod.rs`.

use brocanth_command::{anyhow, clap, cmd, Command, Context};
use brocanth_storage::index::{delete_store_statement, reconcile, Mode};

/// Compare the files index with the stores, and repair it on request
#[cmd]
#[derive(clap::Args)]
pub struct StorageReconcile {
    /// Only this store: `default`, or a named store's name
    #[arg(long, value_name = "NAME")]
    store: Option<String>,
    /// Add a row for each object with no row (its owner is unknown), and
    /// delete the staging uploads older than a day
    #[arg(long)]
    apply: bool,
    /// Delete each row whose object is gone
    #[arg(long)]
    prune: bool,
}

impl Command for StorageReconcile {
    fn run(self, ctx: &mut Context) -> anyhow::Result<()> {
        std::env::set_current_dir(ctx.root())?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        // The runtime first: a pool spawns its upkeep task on it.
        let app = {
            let _guard = runtime.enter();
            crate::app::build().map_err(anyhow::Error::msg)?
        };
        runtime.block_on(async {
            // The readiness checks open each store and create the table.
            app.core
                .readiness()
                .check_all()
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let cx = app.core.context();
            let index: &crate::plugins::storage_index::Index = cx.extract();
            let index = &index.index;
            let stores = index.registered();
            if let Some(name) = &self.store {
                if !stores.iter().any(|s| &s.name == name) {
                    let names: Vec<&str> = stores.iter().map(|s| s.name.as_str()).collect();
                    anyhow::bail!(
                        "no store is named `{name}`\nhelp: name one of: {}",
                        names.join(", ")
                    );
                }
            }
            let mode = Mode {
                apply: self.apply,
                prune: self.prune,
            };
            for store in &stores {
                if self.store.as_ref().is_some_and(|name| name != &store.name) {
                    continue;
                }
                let inventory = match &store.inventory {
                    Some(inventory) => inventory.clone(),
                    None => index.postgres_inventory()?,
                };
                let report =
                    reconcile(index, &store.name, &inventory, store.store.as_ref(), mode).await?;
                println!("{report}");
            }
            // Rows of a store the project no longer has (§10.3): said, with
            // the statement, and never run.
            for name in index.stores().await? {
                if !stores.iter().any(|s| s.name == name) {
                    println!(
                        "{name}: rows of a store this project does not have\n\
                         help: when the store is gone for good, run: {};",
                        delete_store_statement(&name)
                    );
                }
            }
            if !self.apply && !self.prune {
                println!(
                    "help: --apply adds the missing rows and deletes old staging uploads, --prune deletes the rows with no object"
                );
            }
            anyhow::Ok(())
        })
    }
}
"#;

const SWEEP_RS: &str = r#"//! `storage-sweep` -- delete the uploads no record claimed
//! (`docs/object-storage.md` D66 to D68).
//!
//! An upload that no record takes (a form that was not sent) stays in the
//! store. A record claims the file it takes with `FileIndex::claim`; this
//! command finds the rows no record claimed within `[storage_index]
//! sweep_after` of their last put, and the reconcile did not backfill.
//! Without a flag it reports and deletes nothing.
//!
//! ```text
//! cargo run -- storage-sweep                    report every store
//! cargo run -- storage-sweep --store public     one store
//! cargo run -- storage-sweep --apply            delete them
//! ```
//!
//! Run it from a scheduler once a day. Ordinary project code: rename it or
//! delete it, and delete its line in `src/commands/mod.rs`.

use brocanth_command::{anyhow, clap, cmd, Command, Context};

/// Delete the uploads no record claimed, on request
#[cmd]
#[derive(clap::Args)]
pub struct StorageSweep {
    /// Only this store: `default`, or a named store's name
    #[arg(long, value_name = "NAME")]
    store: Option<String>,
    /// Delete each unclaimed upload, its thumbnails and its row
    #[arg(long)]
    apply: bool,
}

impl Command for StorageSweep {
    fn run(self, ctx: &mut Context) -> anyhow::Result<()> {
        std::env::set_current_dir(ctx.root())?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        // The runtime first: a pool spawns its upkeep task on it.
        let app = {
            let _guard = runtime.enter();
            crate::app::build().map_err(anyhow::Error::msg)?
        };
        runtime.block_on(async {
            // The readiness checks open each store and create the table.
            app.core
                .readiness()
                .check_all()
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let cx = app.core.context();
            let index: &crate::plugins::storage_index::Index = cx.extract();
            let index = &index.index;
            let stores = index.registered();
            if let Some(name) = &self.store {
                if !stores.iter().any(|s| &s.name == name) {
                    let names: Vec<&str> = stores.iter().map(|s| s.name.as_str()).collect();
                    anyhow::bail!(
                        "no store is named `{name}`\nhelp: name one of: {}",
                        names.join(", ")
                    );
                }
            }
            for store in &stores {
                if self.store.as_ref().is_some_and(|name| name != &store.name) {
                    continue;
                }
                println!("{}", index.sweep(&store.name, self.apply).await?);
            }
            if !self.apply {
                println!("help: --apply deletes the unclaimed uploads");
            }
            anyhow::Ok(())
        })
    }
}
"#;

const AGENTS: &str = "\n\
    ## Files index\n\
    \n\
    Each store is wrapped by the files index (`brocanth_files`): a put records\n\
    a row, a delete removes it. Pass the account to `ObjectInfo::with_owner`\n\
    when a write has one, so staff and the owner find the file in the Files\n\
    tab. Never read the index to serve a file: the download route does not.\n\
    A put fails when its row cannot be written, and the object stays;\n\
    `cargo run -- storage-reconcile --apply` adds the row later.\n\
    When a record takes a file, call `FileIndex::claim` in the same request\n\
    and refuse the record when it answers `false`. With `[storage_index]\n\
    sweep_after` set, `storage-sweep --apply` deletes each upload no record\n\
    claimed.\n";

const AGENTS_DB: &str = "\n\
    The database enforces `FilePolicy` too: a request reads only the rows the\n\
    rule admits, and only the `storage_index` role writes. Run `brocanth rls\n\
    make <name>` after a change to the rule.\n";
