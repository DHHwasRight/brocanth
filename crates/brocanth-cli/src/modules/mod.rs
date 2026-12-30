//! Every module this CLI was compiled with.
//!
//! A module is a capability `brocanth create` can offer. The contract is
//! [`brocanth_scaffold::Module`], and what matters here is that [`ALL`] is a
//! written list: one line per module, and a line a reader can delete.
//!
//! # Adding somebody else's module
//!
//! Two lines, and then rebuild the CLI:
//!
//! ```toml
//! # crates/brocanth-cli/Cargo.toml
//! brocanth-module-stripe = { git = "https://github.com/you/brocanth-module-stripe" }
//! ```
//!
//! ```ignore
//! // here, in ALL
//! &brocanth_module_stripe::Stripe,
//! ```
//!
//! ```text
//! cargo install --path crates/brocanth-cli
//! ```
//!
//! # A module that is listed and not available
//!
//! `Manifest::blocked` puts a module on the menu with the reason it cannot
//! be chosen on its own row, and the cursor steps over it. That is not the
//! same as leaving it out. The generated manifest already says what a
//! project does not contain and why; a chooser that silently omits the two
//! transports realtime has no core support for answers "where is SSE" with
//! nothing, and somebody asks again next month.
//!
//! There is no distributed slice and no plugin directory scanned at run time.
//! `brocanth_scaffold`'s own documentation gives the argument; the short form
//! is that linking follows the transitive graph, so a module that registered
//! itself could arrive through a dependency nobody read, and this menu is the
//! receipt for what a generated binary contains.
//!
//! # Where a module lives
//!
//! Beside the crate it scaffolds, behind a `scaffold` feature that is off by
//! default, so an application that depends on `brocanth-cache` never links
//! the code that writes `brocanth-cache` into a project. The modules kept
//! here are exceptions, each for a reason:
//!
//! - No crate of their own: `logging` (the scaffold writes the logger out
//!   in full), `sessions` (a placeholder), `docker` and `ci` (they write
//!   files that are not Rust), and the renderers `rsx` and `jt`, whose
//!   compilers live in their own repositories.
//! - Woven into the files every project has: `commands` and `config`
//!   choose between two whole shapes of `src/main.rs`, and `config` also
//!   decides how every other module's settings are read. `create.rs` reads
//!   them as switches, so they stay beside it.
//! - Not moved yet: `model` (to `brocanth-model`) and `static`
//!   (to `brocanth-static`). Each is a candidate for a `scaffold` feature
//!   of its crate.

use std::collections::HashMap;

use brocanth_scaffold::Module;

pub mod ci;
pub mod commands;
pub mod config;
pub mod docker;
#[cfg(test)]
mod docs_check;
pub mod jt;
pub mod logging;
pub mod rsx;
pub mod sessions;

/// The modules, in the order the chooser lists them and the receipt prints
/// them.
///
/// Order here is presentation only. Which module *contributes* first is
/// decided by the `after` lists in the manifests, so two modules writing into
/// one slot never depend on this array.
pub const ALL: &[&dyn Module] = &[
    &logging::Logging,
    // Observability, from the crate that serves it: a parent and four
    // children, each a cargo feature or a pair of paths. Its logs child
    // replaces `logging`: `create` refuses the two together.
    &brocanth_observe::scaffold::Observe,
    &brocanth_observe::scaffold::Logs,
    &brocanth_observe::scaffold::Health,
    &brocanth_observe::scaffold::Metrics,
    &brocanth_observe::scaffold::Tracing,
    // Page views, counted by a hook on the server and kept in the `db`
    // module's database. No script, no cookie, no third party.
    &brocanth_analytics::scaffold::PageViews,
    // Its static side: a snippet in exported pages that reports to a
    // server with `analytics`. Outside the runtime, so a static site can
    // take it.
    &brocanth_analytics::scaffold::StaticBeacon,
    &config::Config,
    &sessions::Sessions,
    // The pool, from the crate that is the pool. Before `model`, which is
    // the ORM over the same connections.
    &brocanth_db::scaffold::Database,
    // Its development server: Postgres from the binary, refused by
    // `check --deploy`. Off until asked for.
    &brocanth_db::scaffold::DbEmbedded,
    // The same server for production too: the explicit opt-in, not
    // development-only, with backup and restore (ADR 12).
    &brocanth_db::scaffold::DbEmbeddedProd,
    // Its backups to a named store: WAL and base backups, and the restore
    // commands (docs/embedded-postgres-operations.md phase 4).
    &brocanth_db_backup::scaffold::DbEmbeddedBackup,
    // A standby fed from that store, promoted by hand with `db-promote`
    // (docs/embedded-postgres-operations.md phase 7).
    &brocanth_db_backup::scaffold::DbEmbeddedReplica,
    // The ORM, from the crate that is the ORM.
    &brocanth_model::scaffold::Model,
    // From `brocanth-cache` itself, which is the point: a module can live in
    // the crate it scaffolds, and joining the menu is still one line here.
    &brocanth_cache::scaffold::Cache,
    // Its backends other than Postgres, each a child that writes the plugin
    // file instead, because a backend changes `Cargo.toml`.
    &brocanth_cache::scaffold::CacheMemory,
    &brocanth_cache_redis::scaffold::CacheRedis,
    // The queue, from the crate that is the queue.
    &brocanth_jobs::scaffold::Jobs,
    &brocanth_jobs::scaffold::JobsMemory,
    // Feature flags: rules in a table of the `db` database, read from a
    // copy in memory, so a page never waits on a flag.
    &brocanth_flags::scaffold::FeatureFlags,
    // The change history: the model layer's changes and the admin's
    // writes, in a table of the `db` database.
    &brocanth_audit::scaffold::Audit,
    // Mail, from the crate that is the mail. After the queue, because
    // `deliver_later` rides on it when it is there.
    &brocanth_mail::scaffold::Mail,
    // Accounts, from the crate that is the accounts. The local path; the
    // providers are a child, which turns on the HTTP client feature of the
    // same crate (dependencies merge by name).
    &brocanth_auth::scaffold::Auth,
    &brocanth_auth::scaffold::AuthOauth,
    // The pages over those services, from the same crate. Off with its
    // parent: it needs five other modules, and it writes eight pages.
    &brocanth_auth::scaffold::AuthScreens,
    // Wrong passwords counted per account, from the same crate. Off with
    // its parent: a lock costs the owner minutes.
    &brocanth_auth::scaffold::AuthLockout,
    // Sign-in by a code mailed to the address, and second factors as a
    // policy, from the same crate. Off with their parent: each needs the
    // screens, and each changes how somebody signs in.
    &brocanth_auth::scaffold::AuthOtp,
    &brocanth_auth::scaffold::AuthMfa,
    // The people who operate the application: superusers, who pass every
    // admin check, and roles that grant permissions.
    &brocanth_auth::scaffold::Superuser,
    &brocanth_auth::scaffold::Roles,
    // Staff act as a customer: a banner, the operator on the session, an
    // audit entry. Needs the staff and the screens.
    &brocanth_auth::scaffold::Impersonate,
    // Personal API tokens: made on a page under /account, sent as
    // `Authorization: Bearer`, read by a hook. Off with its parent: it
    // needs the screens.
    &brocanth_auth::scaffold::ApiTokens,
    // The rule algebra. `after("model")` and not `needs`: a condition
    // inverts into a broadcast key as well as a `WHERE`, so requiring an
    // ORM would refuse a project that broadcasts and stores nothing.
    &brocanth_policy::scaffold::Authorisation,
    // The same rules one floor down: Postgres row-level security, declared
    // in Rust and written into the `db` module's migrations.
    &brocanth_rls::scaffold::Rls,
    // Uploads, addressed by content hash, in the project's object store.
    &brocanth_storage::scaffold::FileStorage,
    // The object store below it, one of five (`docs/object-storage.md`):
    // a directory, the default the resolver adds; Postgres; S3; GCS; Azure.
    &brocanth_storage::scaffold::StorageFs,
    &brocanth_storage::scaffold::StorageDb,
    &brocanth_storage::scaffold::StorageS3,
    &brocanth_storage::scaffold::StorageGcs,
    &brocanth_storage::scaffold::StorageAzure,
    // Its HTTP edge, off until asked for: an upload route behind the
    // project's guard, a download route behind a file token, thumbnails.
    &brocanth_storage::scaffold::StorageRoutes,
    &brocanth_storage::scaffold::StorageThumbnails,
    // Presets, a <picture> helper, the render limits, thumbnails in another
    // format and a lower pixel cap. No dependency of its own: the encoders
    // come with the decoders.
    &brocanth_storage::scaffold::Image,
    // AVIF variants, off until asked for: links the `rav1e` encoder.
    &brocanth_storage::scaffold::ImageAvif,
    // A row per stored file in Postgres, off until asked for: the Files tab
    // of each store and the reconcile command (`docs/object-storage.md`
    // §10).
    &brocanth_storage::scaffold::StorageIndex,
    // The five edge hooks. The first crate in the workspace whose whole
    // job is to implement `HookSource`: the pipeline was there, tested,
    // and every implementation of it was a test fixture.
    &brocanth_input::scaffold::Entry,
    &brocanth_client::scaffold::Client,
    &brocanth_middleware::scaffold::Middleware,
    // The sixth hook in that crate. With the security headers below, one
    // of the two children that arrive ticked: the other five hooks are a
    // fact about somebody's network, and this one is a fact about browsers.
    &brocanth_middleware::scaffold::Csrf,
    // Policy headers ride with the middleware; rate limiting waits to be
    // asked for, because its rules are a fact about one application.
    &brocanth_middleware::scaffold::SecurityHeaders,
    &brocanth_middleware::scaffold::RateLimit,
    // The bytes on the wire: a weak ETag and 304, then gzip or brotli.
    // Both wait to be asked for: a CDN in front often does both.
    &brocanth_middleware::scaffold::ConditionalGet,
    &brocanth_middleware::scaffold::Compression,
    // Messages across a redirect. A hook pair in the same crate, and a
    // choice of its own: it is about forms, not about the network.
    &brocanth_middleware::scaffold::Flash,
    // Google Analytics behind a consent banner. A response hook, so it
    // reaches every HTML page whatever renders it, and the static export.
    &brocanth_gtag::scaffold::Gtag,
    // The document, served at `/openapi.json` as a page, because a route
    // here is a file.
    &brocanth_openapi::scaffold::OpenApi,
    // The schema vocabulary. Keyed `validation`, because what a project
    // gets is a `Valid<T>` rather than a schema library.
    &brocanth_schema::scaffold::Validation,
    // Typed CRUD routes. It writes the page triple and an empty list of
    // resources mounted at `/api`, and no entity: a resource is one table,
    // and a new project has none to name.
    &brocanth_resource::scaffold::Records,
    // The backoffice, mounted at `/admin` through `Slot::RouterMounts` and
    // locked until the application says who may in. Its SeaORM source
    // reads rows through the ORM the model plugin builds on the `db` pool.
    &brocanth_admin::scaffold::Backoffice,
    &brocanth_admin::scaffold::BackofficeModels,
    &brocanth_admin::scaffold::BackofficeActions,
    // The admin as a second service: a binary of its own that serves only
    // the admin, and the tab data contract its rows go through.
    &brocanth_backoffice::scaffold::BackofficeService,
    // Its standalone form, off: the second binary runs no plugin of the
    // application, and reads everything over the signed wire.
    &brocanth_backoffice::scaffold::BackofficeStandalone,
    // Webhooks in both directions, from one crate: the incoming half is a
    // hook ahead of the CSRF check, the outgoing half a job per delivery.
    // After the admin, whose deliveries tab is an integration of the
    // outgoing half.
    &brocanth_webhooks::scaffold::Webhooks,
    &brocanth_webhooks::scaffold::WebhooksIn,
    &brocanth_webhooks::scaffold::WebhooksOut,
    // An OAuth 2.0 client for third-party APIs, not a sign-in: connect
    // pages, sealed tokens, one refresh per key. After the admin, whose
    // connections tab is an integration of `oauth-client`.
    &brocanth_oauth_client::scaffold::Oauth,
    &brocanth_oauth_client::scaffold::OauthClient,
    &brocanth_oauth_client::scaffold::OauthClientMemory,
    // The broker, and no transport: see its own module documentation for
    // what the core must change before there is one.
    &brocanth_realtime::scaffold::Realtime,
    // Listed and not available, both of them. The reason is on the row:
    // the core's response body is finished before a hook sees it, so a
    // transport that streams is a change to the hook contract.
    &brocanth_realtime::scaffold::Sse,
    &brocanth_realtime::scaffold::WebSocket,
    // An inbox per account, after mail and realtime, which it adapts to.
    &brocanth_notifications::scaffold::Notifications,
    // A file column on a model: rows over the files index, after the
    // storage modules, auth and the admin, which it adapts to.
    &brocanth_attachments::scaffold::Attachments,
    // Organizations: members, roles and invitations, after the account
    // screens and mail it needs.
    &brocanth_orgs::scaffold::Orgs,
    &commands::Commands,
    &rsx::Rsx,
    // The second renderer, and the reason there is a seam for one. It
    // attaches with a manifest, a dependency and one block: nothing in
    // `brocanth-pages`, `create.rs` or the route table knows it exists.
    &jt::Jt,
    &rsx::Tailwind,
    &rsx::Htmx,
    // After the template engines, so their rows lead the pages question.
    // HTML a user wrote, cleaned by an allow-list into a `SafeHtml` the
    // templates write as markup. Its own crate: it links an HTML parser.
    &brocanth_sanitize::scaffold::Sanitize,
    // Markdown to HTML, cleaned by the same allow-list, with TOML front
    // matter. Its own crate: it links a Markdown parser and the sanitizer.
    &brocanth_markdown::scaffold::MarkdownModule,
    // The pages as files, for a static host. It refuses every module that
    // needs a running server.
    &brocanth_static::scaffold::StaticSite,
    // A robots.txt from settings. `outside_runtime`, so the static preset
    // takes it: the export writes `/robots.txt` as a file.
    &brocanth_robots::scaffold::Robots,
    // A sitemap.xml of the page table, from the same crate. `robots`
    // names it on its `Sitemap:` line when both are chosen.
    &brocanth_robots::scaffold::Sitemap,
    // Posts as Markdown files with typed front matter, checked by the
    // build and rendered once at start, and an Atom feed of them. No
    // database: the binary embeds the files.
    &brocanth_content::scaffold::Content,
    &brocanth_content::scaffold::Feed,
    // Lists: one paginator, offset and keyset, with links that keep
    // the query.
    &brocanth_pagination::scaffold::Pagination,
    // Typed filters ANDed with the policy's rule, and site search in
    // Postgres. Both build on the paginator above.
    &brocanth_filters::scaffold::Filters,
    &brocanth_search::scaffold::Search,
    // A list as a table: columns over a policy entity, its state in the
    // URL, its rows loaded under the rule. Builds on the two above.
    &brocanth_table::scaffold::Tables,
    // A form drawn from the struct it reads: the markup, the 422 re-render
    // with what was typed, and `ctx.form`. Builds on `input` and `rsx`.
    &brocanth_forms::scaffold::Forms,
    // Translations checked at build time and a locale per request. Last
    // in the pages question: a language is a choice made after the shape.
    &brocanth_i18n::scaffold::I18n,
    // One URL per locale, from the same crate: the `i18n` hook reads the
    // path's first segment. Off with its parent: a site may want one URL.
    &brocanth_i18n::scaffold::I18nRouting,
    // Readable times, sizes and counts, in the locale `i18n` chose when
    // it is there. After it, so the pages question asks for both together.
    &brocanth_humanize::scaffold::Humanize,
    // A title, a description and share tags for each page. The root
    // layout writes them, so `rsx` adapts to it.
    &brocanth_meta::scaffold::PageMeta,
    // HTML 404 and 500 pages inside the layouts, the cause in a debug
    // build, and the reporter hook.
    &brocanth_errors::scaffold::ErrorPages,
    // Every 5xx and panic to Sentry or GlitchTip: a reporter on the list
    // `errors` publishes. Off with its parent: it needs a DSN.
    &brocanth_errors::scaffold::Tracking,
    // Development tools, refused by `check --deploy`: a parent, and the
    // panel on each page with its timing, SQL, hooks and settings, and
    // the live reload.
    &brocanth_debug::scaffold::Debug,
    &brocanth_debug::scaffold::DebugToolbar,
    &brocanth_debug::scaffold::DebugReload,
    // Shipping: the image, a deployment of it, and the checks on every
    // push, each a choice because each is one way among several.
    &docker::Docker,
    &docker::Kubernetes,
    &ci::Ci,
    &ci::GitHub,
    // The dependency checks, a second child of `ci`: off with it.
    &ci::Security,
];

thread_local! {
    /// Modules a test adds to [`ALL`], for `brocanth_cli::testing`. Empty in
    /// the binary: nothing joins the menu at run time.
    ///
    /// Per thread, because the test harness runs tests on several threads
    /// and each test generates with its own module.
    static EXTRA: std::cell::RefCell<Vec<&'static dyn Module>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Runs `f` with `extra` beside [`ALL`]. A module in `extra` replaces the
/// module in `ALL` with its key, so a module crate tests the module it
/// compiles and not the copy this CLI was built with.
// The binary never calls it; the library target does.
#[allow(dead_code)]
pub fn with_extra<T>(extra: &[&'static dyn Module], f: impl FnOnce() -> T) -> T {
    let before = EXTRA.with(|e| std::mem::replace(&mut *e.borrow_mut(), extra.to_vec()));
    let out = f();
    EXTRA.with(|e| *e.borrow_mut() = before);
    out
}

/// The modules a test added, in its order.
fn extra() -> Vec<&'static dyn Module> {
    EXTRA.with(|e| e.borrow().clone())
}

/// The module with this key, if this CLI has one.
///
/// `ALL` is looked up through a map built once: `manifest()` builds a
/// whole `Manifest` on each call, and a scan of `ALL` per lookup made
/// generating the largest project take most of a minute.
pub fn find(key: &str) -> Option<&'static dyn Module> {
    static BY_KEY: std::sync::LazyLock<HashMap<&'static str, &'static dyn Module>> =
        std::sync::LazyLock::new(|| {
            let mut by_key = HashMap::new();
            for m in ALL {
                // The first module with a key wins, as in a scan.
                by_key.entry(m.manifest().key).or_insert(*m);
            }
            by_key
        });
    extra()
        .into_iter()
        .find(|m| m.manifest().key == key)
        .or_else(|| BY_KEY.get(key).copied())
}

/// Every key, in listing order. A key a test added and `ALL` lacks comes
/// last.
pub fn keys() -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = ALL.iter().map(|m| m.manifest().key).collect();
    for m in extra() {
        let key = m.manifest().key;
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_is_spelled_once() {
        let mut keys = keys();
        let count = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), count, "two modules share a key");
    }

    #[test]
    fn a_parent_and_an_after_name_a_module_that_exists() {
        // The one way a module can be wrong that the compiler cannot see: a
        // key is a string, so a renamed module leaves a dangling reference
        // in somebody else's manifest.
        for module in ALL {
            let m = module.manifest();
            if let Some(parent) = m.parent {
                assert!(
                    find(parent).is_some(),
                    "`{}` is part of `{parent}`, which no module declares",
                    m.key
                );
            }
            for need in &m.after {
                assert!(
                    find(need).is_some(),
                    "`{}` waits for `{need}`, which no module declares",
                    m.key
                );
            }
        }
    }

    #[test]
    fn a_child_is_named_after_the_choice_it_is_part_of() {
        // The command line is flat, so the name carries what the chooser
        // carries with an indent.
        for module in ALL {
            let m = module.manifest();
            match m.parent {
                Some(parent) => {
                    assert!(
                        m.key.starts_with(&format!("{parent}-")),
                        "`{}` is part of `{parent}` and should say so",
                        m.key
                    );
                    assert!(!m.because.is_empty(), "`{}` must say why", m.key);
                }
                None => assert!(!m.key.contains('-'), "`{}` is part of nothing", m.key),
            }
        }
    }

    #[test]
    fn a_requirement_names_a_module_that_exists_and_says_what_breaks() {
        for module in ALL {
            let m = module.manifest();
            for (need, why) in &m.needs {
                assert!(
                    find(need).is_some(),
                    "`{}` needs `{need}`, which no module declares",
                    m.key
                );
                assert_ne!(*need, m.key, "`{}` needs itself", m.key);
                // It is printed to whoever named this choice alone, so it
                // has to say what breaks rather than restate the arrow.
                assert!(
                    !why.is_empty(),
                    "`{}` needs `{need}` and does not say why",
                    m.key
                );
            }
        }
    }

    #[test]
    fn a_module_nobody_can_choose_says_why_on_its_own_row() {
        for module in ALL {
            let m = module.manifest();
            let Some(why) = m.blocked else { continue };
            assert!(
                !why.is_empty(),
                "`{}` is blocked and does not say why",
                m.key
            );
            // It is read in a row beside a label, not in a paragraph.
            assert!(
                why.len() <= 80 && !why.contains('\n'),
                "`{}`'s reason has to fit on its row: {why:?}",
                m.key
            );
            assert!(
                !m.on_with_parent,
                "`{}` cannot be ticked, so it must not start ticked",
                m.key
            );
            assert!(
                m.absent.is_none(),
                "`{}` is not absent from a project, it is unavailable: the manifest \
                 must not list it as a thing that was not asked for",
                m.key
            );
        }
    }

    #[test]
    fn every_module_keeps_the_manifest_rules() {
        // The same check a module crate runs on itself, so the rules have
        // one home: brocanth_scaffold::testing::check_module. It holds every
        // module to a category, to the slots its categories open, and to
        // `adapts_to` in both directions: no undeclared `has`, and no
        // declaration nothing asks.
        let known: Vec<&str> = ALL
            .iter()
            .map(|module| module.manifest())
            .filter(|m| m.blocked.is_none())
            .map(|m| m.key)
            .collect();
        let wrong: Vec<String> = ALL
            .iter()
            .flat_map(|module| brocanth_scaffold::testing::check_module(*module, &known))
            .collect();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn a_conflict_names_a_module_that_exists_and_says_why() {
        for module in ALL {
            let m = module.manifest();
            for (other, why) in &m.conflicts {
                assert!(
                    find(other).is_some(),
                    "`{}` conflicts with `{other}`, which no module declares",
                    m.key
                );
                assert!(
                    !why.is_empty(),
                    "`{}` conflicts with `{other}` and does not say why",
                    m.key
                );
            }
            for (other, what) in &m.adapts_to {
                assert!(
                    find(other).is_some(),
                    "`{}` adapts to `{other}`, which no module declares",
                    m.key
                );
                assert!(
                    !what.is_empty(),
                    "`{}` adapts to `{other}` and does not say how",
                    m.key
                );
            }
        }
    }

    #[test]
    fn logging_and_the_observer_logs_refuse_each_other_from_the_manifest() {
        let a = find("logging").unwrap().manifest();
        let b = find("observability-logs").unwrap().manifest();
        let clash = brocanth_scaffold::clash(&b, &a).expect("they clash");
        assert_eq!(
            clash.about, "logging",
            "the side that declared it gives way"
        );
        assert!(crate::commands::create::exclusive(&["logging", "observability-logs"]).is_err());
        assert!(crate::commands::create::exclusive(&["logging", "config"]).is_ok());
    }

    #[test]
    fn every_module_says_what_it_costs() {
        for module in ALL {
            let m = module.manifest();
            assert!(!m.gist.is_empty(), "`{}` has no gist", m.key);
            // It is set beside seven others in a column, so it is a phrase
            // and not a sentence. A full stop there reads as a typo.
            assert!(
                !m.gist.ends_with('.'),
                "`{}`'s gist is a column entry, not a sentence: {:?}",
                m.key,
                m.gist
            );
        }
    }
}
