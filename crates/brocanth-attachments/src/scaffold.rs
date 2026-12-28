//! `attachments` -- what `brocanth create` writes when somebody asks for a
//! file column on a model. Compiled only under the `scaffold` feature.
//!
//! A project gets:
//!
//! - `src/plugins/attachments/mod.rs`: the plugin, the account as a record
//!   files belong to, the `AVATAR` field, the rules that guard it, and the
//!   link of a file;
//! - `src/pages/account/avatar.rs`: `GET /account/avatar`, the signed-in
//!   account's picture and an upload form, and `POST`, which attaches the
//!   uploaded file or detaches the picture;
//! - `[attachments]` in the config file, or flags without one;
//! - with `policy` and `rls`: `db_policies`, which gives
//!   `brocanth_attachments` to the files index's `storage_index` role
//!   alone (`docs/attachments.md` A17).

use brocanth_scaffold::snippet::{configurable_hooking, Hooking};
use brocanth_scaffold::{
    AgentsSection, Category, ConfigCheck, Contribution, Dep, Hook, Manifest, Module, PgPool,
    Project, Scaffold, Setting, Slot, Upgrade,
};

/// A file column on a model, as a choice on the menu.
pub struct Attachments;

/// The page the module writes.
const PAGE: &str = "/account/avatar";

impl Module for Attachments {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "attachments",
            "a file column on a model: attach, replace, detach, purge by the sweep, variants by name",
        )
        .tables(&["brocanth_attachments"])
        // 2: with `policy` and `rls`, `db_policies` gives the table to the
        // `storage_index` role, and the avatar test waits for that role;
        // with `i18n-routing`, the avatar page keeps one URL.
        .revision(2)
        .upgrade(
            Upgrade::to(
                2,
                "with `policy` and `rls`: brocanth_attachments is forced, and only the `storage_index` role reads or writes it; with `i18n-routing`: the avatar page keeps one URL",
            )
            .run(
                "brocanth rls make <name>",
                "the policies of brocanth_attachments are in no migration yet; until they are, an attach fails with the database's permission error",
            )
            .only_with("rls")
            .run("migrate up", "`rls make` writes the new policies and applies nothing")
            .only_with("rls"),
        )
        .category(Category::Enhancer)
        .category(Category::Routes)
        .category(Category::Middleware)
        .requires::<PgPool>("the attachments are rows in the database the `db` module opens")
        .needs(
            "storage-index",
            "an attachment references the file's row in the files index, claims it, and releases it for the sweep",
        )
        .needs(
            "storage-routes",
            "a file is linked and downloaded through the file routes, with a token",
        )
        .needs(
            "auth",
            "the avatar page attaches a file to the signed-in account",
        )
        .needs(
            "middleware-csrf",
            "the avatar page takes a file with a form post: without the CSRF check any site posts files for a visitor",
        )
        .adapts_to(
            "rls",
            "with `policy`, brocanth_attachments is forced and only the `storage_index` role reads or writes it; the store checks the record as the request, then writes as that role (docs/attachments.md A16, A17)",
        )
        .adapts_to(
            "policy",
            "with `rls`, `db_policies` gives brocanth_attachments to the files index's writer alone",
        )
        .exports(
            "db_policies",
            &["crate::plugins::attachments::db_policies"],
            "with `policy` and `rls`, the path of a `fn(&Role) -> RulePolicies`: brocanth_attachments for the files index's writer alone, for `schema()`",
        )
        .adapts_to(
            "i18n-routing",
            "the avatar page says `pub const LOCALIZED: bool = false;`: one URL for every locale, as the account screens",
        )
        .adapts_to(
            "image",
            "the avatar field shows its file in the `avatar` preset, and `picture` writes its <picture>",
        )
        .adapts_to(
            "admin",
            "the CSRF lift covers the admin's pages too, so a file widget (`brocanth_admin_model::attachments::file_page`) takes a plain upload form",
        )
        .after("storage-index")
        .after("storage-routes")
        .after("auth")
        .after("image")
        .hook(
            "lift",
            "copy a plain upload form's CSRF field into the header the CSRF check reads, on the avatar page and the admin",
            Hook::on().phase(brocanth_scaffold::Phase::Guard),
        )
        .contributes::<ConfigCheck>(
            Contribution::new("attachments", "`deploy/migrate` for `[attachments]`"),
            true,
        )
        .contributes::<AgentsSection>(
            Contribution::new("attachments", "how a record takes a file, and who may read it"),
            true,
        )
        .asked_in("data", "Files on records: attach, replace, detach, purge")
        .krate(
            Dep::brocanth("brocanth-attachments")
                .feature_with("config", "config")
                .note("the attachments table, a file column on a model"),
        )
        .krate(Dep::brocanth("brocanth-input").note("the avatar page reads its multipart form"))
        .krate(
            Dep::brocanth("brocanth-test")
                .for_dev()
                .note("the avatar test submits the page's own form"),
        )
        .absent(
            "brocanth-attachments",
            "no file column; a record keeps a file address in a column of its own and claims it by hand",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let image = project.has("image");
        let admin = project.has("admin");
        let db = project.has("policy") && project.has("rls");
        s.file("src/plugins/attachments/mod.rs", plugin_rs(image, db));
        s.at(Slot::PluginsMod).line("pub mod attachments;");
        let mut paths = format!("\"{PAGE}\"");
        if admin {
            paths.push_str(", crate::modules::admin::MODULE.mount_at");
        }
        configurable_hooking(
            s,
            project,
            Hooking {
                key: "attachments",
                section: "attachments",
                ty: "crate::plugins::attachments::Attachments",
                config_ty: "brocanth_attachments::AttachmentsConfig",
                prelude: PRELUDE.to_string(),
                adjust: Some(format!(".lift_on([{paths}])")),
            },
            settings(),
        );
        let one_url = project.has("i18n-routing");
        s.file("src/pages/account/avatar.rs", page_rs(image, one_url));
        s.at(Slot::PagesRoutes).line(PAGE);
        s.at(Slot::ConfigChecks)
            .line(r#"Entry::migrates("attachments", "`brocanth_attachments::SCHEMA`"),"#);
        let mut agents = AGENTS.to_string();
        if admin {
            agents.push_str(AGENTS_ADMIN);
        }
        if db {
            agents.push_str(AGENTS_RLS);
        }
        s.at(Slot::AgentsSections).block(agents);
    }
}

fn settings() -> Vec<Setting> {
    vec![Setting::bool(
        "migrate",
        true,
        "Create the brocanth_attachments table on the first readiness check.",
    )
    .note("Off, for a project that keeps brocanth_attachments::SCHEMA in a migration.")]
}

const PRELUDE: &str = r#"
        // -- brocanth-attachments ------------------------------------------
        //
        // A file column on a model: rows over the files index, the record's
        // policy, and the sweep purges a detached file. The `lift` hook lets
        // the plain upload forms of the pages below reach the CSRF check.
"#;

fn plugin_rs(image: bool, db: bool) -> String {
    PLUGIN_RS
        .replace(
            "@RLS_USE@",
            if db {
                "use brocanth_rls::{Command, Policy, Role, RulePolicies};\n"
            } else {
                ""
            },
        )
        .replace("@DB_POLICIES@", if db { DB_POLICIES } else { "" })
        .replace("@WRITER_READY@", if db { WRITER_READY } else { "" })
        .replace("@WRITER_READY_FN@", if db { WRITER_READY_FN } else { "" })
        .replace(
            "@VARIANTS@",
            if image {
                ".variants(&[\"avatar\"])"
            } else {
                ""
            },
        )
        .replace("@PICTURE@", if image { PICTURE } else { "" })
        .replace("@ESCAPE@", if image { "escape, " } else { "" })
        .replace("@FIELD@", if image { "Field, " } else { "" })
}

const DB_POLICIES: &str = r#"
/// The database policies of `brocanth_attachments`: `role`, the request's,
/// gets no grant and no policy, because a request reads and writes the
/// table only through the store, which checks the record's rule first.
/// The files index's writer runs every statement of the store, in the
/// transaction of the check (`docs/attachments.md` A16, A17).
/// `schema()` in `src/plugins/rls/mod.rs` calls it.
pub fn db_policies(role: &Role) -> RulePolicies {
    Policy::writers_only("brocanth_attachments", role)
        .writer(
            crate::plugins::storage_index::writer(),
            [
                Command::Select,
                Command::Insert,
                Command::Update,
                Command::Delete,
            ],
        )
        // `id` is a `bigserial`: the writer draws it.
        .sequence("brocanth_attachments_id_seq")
}
"#;

/// With `rls`: the avatar test needs the `storage_index` role, which only
/// the migration `rls make` writes creates.
const WRITER_READY: &str = "        if !writer_ready().await {\n            return;\n        }\n";

const WRITER_READY_FN: &str = r#"
    /// Whether the files index's writer role is at `[db] url`. The index
    /// and the attachments write as it, and `migrate up` creates it from
    /// the migration `rls make` writes. Without it, `!! SKIPPED`.
    async fn writer_ready() -> bool {
        let layers = crate::plugins::layers().unwrap_or_else(|e| panic!("{e}"));
        let url = crate::plugins::db_settings(&layers)
            .unwrap_or_else(|e| panic!("{e}"))
            .url;
        let db = brocanth_db::Db::connect(&brocanth_db::DbConfig::new(&url))
            .await
            .expect("connect to [db] url");
        let role = crate::plugins::storage_index::writer();
        let exists: bool = brocanth_db::sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pg_roles WHERE rolname = $1)",
        )
        .bind(role.name())
        .fetch_one(db.pool())
        .await
        .expect("read pg_roles");
        db.close().await;
        if !exists {
            eprintln!(
                "!! SKIPPED: no `{}` role at [db] url: run `brocanth rls make <name>`, then `migrate up`",
                role.name()
            );
        }
        exists
    }
"#;

const PICTURE: &str = r#"
/// The `<picture>` of an image file in one of its field's presets, or
/// `None` for a file that is not an image or a preset the field does not
/// list. Call it after the read check, as [`link`].
pub fn picture(ctx: &Ctx, file: &Attachment, preset: &str) -> Result<Option<String>, Error> {
    if !file.is_image() || !AVATAR.has_variant(preset) {
        return Ok(None);
    }
    let picture = crate::plugins::image::picture(ctx, &file.key, preset)
        .map_err(|e| Error::internal(e.to_string()))?;
    let mut html = String::from("<picture>");
    for source in &picture.sources {
        html.push_str(&format!(
            "<source type=\"{}\" srcset=\"{}\">",
            source.media_type,
            escape(&source.srcset)
        ));
    }
    html.push_str(&format!(
        "<img src=\"{}\" srcset=\"{}\" alt=\"{}\"",
        escape(&picture.img.src),
        escape(&picture.img.srcset),
        escape(&file.label())
    ));
    for (name, value) in picture.img.dimensions() {
        html.push_str(&format!(" {name}=\"{value}\""));
    }
    html.push_str("></picture>");
    Ok(Some(html))
}
"#;

const PLUGIN_RS: &str = r#"//! Files on records: the plugin, the account's picture, its rules, and
//! the link of a file.
//!
//! Written once by `brocanth create`. This file is yours.
//!
//! A field is a constant beside the record it belongs to, as `AVATAR` is
//! below. Write one for a model of yours the same way:
//!
//! ```ignore
//! pub const PHOTOS: Many<Post> = Many::new("photos").max(10);
//!
//! let verified = store(ctx)?.admit::<Post>(&rule, post_id).await?;
//! store(ctx)?.attach(&PHOTOS, verified, Source::upload(bytes, name, kind)).await?;
//! ```
//!
//! A write consumes the record's witness and checks its rule again inside
//! the write. A read takes the record's read rule. A detached file is
//! released, and `storage-sweep --apply` deletes it once `[storage_index]
//! sweep_after` has passed.

use brocanth_attachments::policy::{Column, Condition, Dialect, Entity, Ident, Pred};
use brocanth_attachments::{@ESCAPE@Attachment, Attachments as Store, @FIELD@One};
use brocanth_auth::session::Privilege;
@RLS_USE@
use crate::pages::{Ctx, Error};
use crate::plugins::auth::Services;
use crate::plugins::storage::FileStore;

/// The plugin, from the library. `[attachments]` configures it.
pub use brocanth_attachments::AttachmentsPlugin as Attachments;

/// Where the file routes answer.
const PATH: &str = crate::modules::storage_routes::MODULE.path;

/// The columns of `brocanth_auth_accounts` a rule reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AccountColumn {
    Id,
}

impl Column for AccountColumn {
    const ALL: &'static [Self] = &[AccountColumn::Id];

    fn name(&self) -> &'static str {
        "id"
    }
}

/// An account, as a record files belong to.
pub struct Account;

impl Entity for Account {
    type Column = AccountColumn;
    const TABLE: Ident = Ident::must("brocanth_auth_accounts");
    const PRIMARY_KEY: AccountColumn = AccountColumn::Id;
}

/// The account's picture: one file, replaced by the next upload.
pub const AVATAR: One<Account> = One::new("avatar")@VARIANTS@;

/// The signed-in account, or `None` for a visitor with no live session.
pub async fn account(ctx: &Ctx) -> Option<String> {
    // No cookie, no session: no read of the session store.
    let cookie = ctx.header("cookie")?;
    let auth = ctx.provided::<Services, _>()?;
    match auth.sessions().from_cookie_header(cookie).await {
        Ok(session) if session.privilege != Privilege::Anonymous => {
            Some(session.account.to_string())
        }
        _ => None,
    }
}

/// The attachments, on every dispatched request.
pub fn store(ctx: &Ctx) -> Result<&Store, Error> {
    ctx.provided::<Store, _>().ok_or_else(|| {
        Error::new(
            500,
            "no attachments on this context\nhelp: register the attachments plugin",
        )
    })
}

/// Who may change the files of `account`: the account itself.
pub fn may_change(who: &str) -> Pred<AccountColumn> {
    Pred::eq(AccountColumn::Id, who.to_string())
}

/// Who may read the files of an account: here, the same rule. Widen it
/// for a picture that other people see.
pub fn may_read(who: &str) -> Result<Condition, Error> {
    may_change(who)
        .condition::<Account>(Dialect::Postgres)
        .map_err(|e| Error::internal(e.to_string()))
}

/// The download link of a file, with a token minted now. Call it only
/// after the read check: the token is the read grant.
pub fn link(ctx: &Ctx, file: &Attachment) -> Result<String, Error> {
    let files = ctx.provided::<FileStore, _>().ok_or_else(|| {
        Error::new(
            500,
            "no file store on this context\nhelp: register the storage plugin",
        )
    })?;
    let token = files.tokens.issue(&file.key);
    Ok(format!(
        "{PATH}/{}?token={}",
        file.key.to_hex(),
        token.as_str()
    ))
}
@PICTURE@@DB_POLICIES@
#[cfg(test)]
mod tests {
    use std::str::FromStr as _;

    use brocanth::routing::Verb;
    use brocanth_auth::{Admission, FactorPolicy};
    use brocanth_server::{Body, Request, Response};
    use brocanth_test::{Form, Html};

    use crate::plugins::auth::Services;

    /// A 1×1 PNG.
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2,
        0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 0,
        3, 1, 1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];

    /// Whether something answers at `[db] url`. A test that needs the
    /// database says `!! SKIPPED` and passes without one.
    fn database() -> bool {
        use std::net::{TcpStream, ToSocketAddrs as _};
        let layers = crate::plugins::layers().unwrap_or_else(|e| panic!("{e}"));
        let url = crate::plugins::db_settings(&layers)
            .unwrap_or_else(|e| panic!("{e}"))
            .url;
        let Ok(options) = brocanth_db::sqlx::postgres::PgConnectOptions::from_str(&url) else {
            return false;
        };
        let (host, port) = (options.get_host().to_string(), options.get_port());
        let answers = (host.as_str(), port)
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
@WRITER_READY_FN@
    /// One application and its cookies, as a browser keeps them.
    struct Browser {
        app: crate::app::App,
        jar: Vec<(String, String)>,
    }

    impl Browser {
        async fn send(&mut self, mut request: Request) -> Response {
            if !self.jar.is_empty() {
                let line: Vec<String> = self.jar.iter().map(|(k, v)| format!("{k}={v}")).collect();
                request = request.with_header("cookie", &line.join("; "));
            }
            let response = crate::app::handle(&self.app, request).await;
            for (name, line) in response.headers() {
                if !name.eq_ignore_ascii_case("set-cookie") {
                    continue;
                }
                let pair = line.split(';').next().unwrap_or_default();
                if let Some((key, value)) = pair.split_once('=') {
                    self.jar.retain(|(k, _)| k != key);
                    self.jar.push((key.to_string(), value.to_string()));
                }
            }
            response
        }

        async fn get(&mut self, path: &str) -> Response {
            let (path, query) = path.split_once('?').unwrap_or((path, ""));
            let mut request = Request::new(Verb::Get, path);
            request.query = query.to_string();
            self.send(request).await
        }
    }

    async fn bytes(response: Response) -> Vec<u8> {
        match response.body {
            Body::Bytes(bytes) => bytes.to_vec(),
            Body::Stream(mut stream) => {
                let mut out = Vec::new();
                while let Some(chunk) = std::future::poll_fn(|cx| stream.poll_chunk(cx)).await {
                    out.extend(chunk.expect("a chunk"));
                }
                out
            }
        }
    }

    #[tokio::test]
    async fn a_visitor_with_no_session_has_no_picture_page() {
        let app = crate::app::build().expect("the application builds");
        let response = crate::app::handle(&app, Request::new(Verb::Get, "/account/avatar")).await;
        assert_eq!(response.status, 401);
    }

    #[tokio::test]
    async fn a_picture_uploaded_through_the_form_downloads_as_sent() {
        if !database() {
            return;
        }
@WRITER_READY@        let app = crate::app::build().expect("the application builds");
        app.core
            .readiness()
            .check_all()
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        // An account, signed in as the sign-in page would.
        let auth = app.core.context().get::<Services, _>().clone();
        let email = format!(
            "avatar-{}@example.com",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let password = "correct horse battery";
        auth.accounts().register(&email, password).await.unwrap();
        let proof = auth
            .accounts()
            .login(&email, password)
            .await
            .unwrap()
            .into_proof();
        let enrolled = auth.mfa().unwrap().second_factors(&proof).await.unwrap();
        let Admission::Admit(admitted) = FactorPolicy::recommended().admit(&enrolled, proof) else {
            panic!("the policy admits a password sign-in");
        };
        let started = auth
            .sessions()
            .begin_with_factors(admitted, None)
            .await
            .unwrap();
        let session = started.cookie.to_string();
        let (name, value) = session
            .split(';')
            .next()
            .and_then(|pair| pair.split_once('='))
            .expect("a cookie");
        let mut browser = Browser {
            app,
            jar: vec![(name.to_string(), value.to_string())],
        };

        let page = browser.get("/account/avatar").await;
        assert_eq!(page.status, 200);
        let html = Html::new(String::from_utf8(bytes(page).await).unwrap());
        assert!(html.text().contains("No picture yet."), "{}", html.source());
        let sent = Form::from_page(&html, "/account/avatar", "Upload")
            .attach("file", "dot.png", PNG, "image/png")
            .submit_with("Upload");
        let mut request = Request::new(sent.verb(), sent.target());
        for (name, value) in sent.headers() {
            request = request.with_header(name, value);
        }
        request.body = sent.body_bytes().to_vec().into();
        let saved = browser.send(request).await;
        let status = saved.status;
        let body = String::from_utf8(bytes(saved).await);
        assert_eq!(status, 303, "{body:?}");

        let page = browser.get("/account/avatar").await;
        let html = Html::new(String::from_utf8(bytes(page).await).unwrap());
        let link = html
            .links()
            .into_iter()
            .find_map(|a| {
                a.href()
                    .filter(|h| h.contains("?token="))
                    .map(str::to_string)
            })
            .unwrap_or_else(|| panic!("a download link: {}", html.source()));
        let download = browser.get(&link).await;
        assert_eq!(download.status, 200);
        assert_eq!(bytes(download).await, PNG);
    }
}
"#;

fn page_rs(image: bool, one_url: bool) -> String {
    PAGE_RS
        .replace("@ONE_URL@", if one_url { ONE_URL } else { "" })
        .replace(
            "@SHOWN@",
            if image {
                "            let picture = picture(ctx, &file, \"avatar\")?.unwrap_or_default();\n"
            } else {
                "            let picture = String::new();\n"
            },
        )
        .replace(
            "@USES@",
            if image {
                "use crate::plugins::attachments::{\n    account, link, may_change, may_read, picture, store, Account, AVATAR,\n};"
            } else {
                "use crate::plugins::attachments::{account, link, may_change, may_read, store, Account, AVATAR};"
            },
        )
}

/// With `i18n-routing`: the avatar page is an account screen, with one URL
/// for every locale (`docs/i18n-urls.md` U25).
const ONE_URL: &str = "
/// One URL for every locale: no locale segment, no redirect. The cookies
/// of the account screens are scoped to `Path=/account`.
pub const LOCALIZED: bool = false;
";

const PAGE_RS: &str = r#"//! `/account/avatar` -- the signed-in account's picture.
//!
//! `GET` shows it and an upload form. `POST` with a file attaches it in
//! place of the old one; `POST` with `remove=<id>` detaches it. The old
//! file is released, and the sweep deletes it later. A visitor with no
//! session gets a 401.
//!
//! The form posts `multipart/form-data` with no script: the CSRF field
//! comes first, and the attachments' `lift` hook copies it to the header
//! the CSRF check reads. The whole body is read, under `[server]
//! max_body_bytes`; for large files, upload through `POST /files` and
//! attach with `Source::stored`.
@ONE_URL@
use brocanth_attachments::{escape, AttachError, Source};

use crate::pages::{Ctx, Error, Response};
@USES@

/// GET: the picture, and the form.
pub async fn handle(ctx: &mut Ctx) -> Result<Response, Error> {
    let Some(me) = account(ctx).await else {
        return Err(Error::new(401, "sign in to change your picture"));
    };
    let current = store(ctx)?
        .one(&AVATAR, me.clone(), &may_read(&me)?)
        .await
        .map_err(refused)?;
    let csrf = ctx
        .hooked::<brocanth_middleware::CsrfToken>()
        .map(|token| token.hidden_field())
        .unwrap_or_default();
    let mut body = String::from("<!doctype html><title>Your picture</title><h1>Your picture</h1>");
    match current {
        Some(file) => {
@SHOWN@            let href = link(ctx, &file)?;
            body.push_str(&format!(
                "{picture}<p><a href=\"{}\">{}</a></p>\
                 <form method=\"post\" action=\"/account/avatar\">{csrf}\
                 <input type=\"hidden\" name=\"remove\" value=\"{}\">\
                 <button>Remove</button></form>",
                escape(&href),
                escape(&file.label()),
                file.id
            ));
        }
        None => body.push_str("<p>No picture yet.</p>"),
    }
    // The CSRF field before the file: the lift reads up to the first file.
    body.push_str(&format!(
        "<form method=\"post\" action=\"/account/avatar\" enctype=\"multipart/form-data\">\
         {csrf}<input type=\"file\" name=\"file\" accept=\"image/*\">\
         <button>Upload</button></form>"
    ));
    Ok(Response::ok(body))
}

/// POST: attach the uploaded file, or detach the picture, then back to
/// the page.
pub async fn handle_post(ctx: &mut Ctx) -> Result<Response, Error> {
    let Some(me) = account(ctx).await else {
        return Err(Error::new(401, "sign in to change your picture"));
    };
    let store = store(ctx)?;
    // The account's own rule, asked now and again inside the write.
    let verified = store
        .admit::<Account>(&may_change(&me), me.clone())
        .await
        .map_err(refused)?;
    match boundary(ctx.content_type().unwrap_or_default()) {
        Some(boundary) => {
            let form = brocanth_input::Multipart::parse(&ctx.body, &boundary)
                .map_err(|e| Error::new(400, format!("{e}\nhelp: send the page's own form")))?;
            let Some(file) = form.file("file").filter(|f| !f.is_empty()) else {
                let _ = verified.release();
                return Err(Error::new(
                    422,
                    "choose a file\nhelp: pick a picture, then upload",
                ));
            };
            let source = Source::upload(
                file.bytes().to_vec(),
                file.filename().unwrap_or_default(),
                file.declared_type().unwrap_or_default(),
            )
            .owned_by(me);
            store
                .attach(&AVATAR, verified, source)
                .await
                .map_err(refused)?;
        }
        None => {
            let id = std::str::from_utf8(&ctx.body)
                .unwrap_or_default()
                .split('&')
                .find_map(|pair| pair.strip_prefix("remove="))
                .and_then(|v| v.parse::<i64>().ok());
            let Some(id) = id else {
                let _ = verified.release();
                return Err(Error::new(
                    400,
                    "send remove=<id>\nhelp: send the page's own form",
                ));
            };
            store.detach(&AVATAR, verified, id).await.map_err(refused)?;
        }
    }
    Ok(Response::empty(303).with_header("location", "/account/avatar"))
}

/// The boundary of a `multipart/form-data` body, or `None` for another.
fn boundary(content_type: &str) -> Option<String> {
    let mut parts = content_type.split(';');
    let kind = parts.next()?.trim();
    if !kind.eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    parts.find_map(|p| {
        let (key, value) = p.trim().split_once('=')?;
        (key.trim() == "boundary").then(|| value.trim().trim_matches('"').to_string())
    })
}

/// A refusal as the answer it is: 404 for a record the rule refuses (the
/// same answer as a missing one), 422 for a file that is gone or a full
/// field, 500 for the rest.
fn refused(e: AttachError) -> Error {
    match e {
        AttachError::Denied => Error::new(404, "no such record"),
        AttachError::Gone | AttachError::Full { .. } => Error::new(422, e.to_string()),
        e => Error::internal(e.to_string()),
    }
}
"#;

const AGENTS: &str = "\n\
    ## Attachments\n\
    \n\
    A file on a record is a field constant beside the record's policy\n\
    entity: `One::new(\"avatar\")` or `Many::new(\"photos\").max(10)`, as\n\
    `AVATAR` in `src/plugins/attachments/mod.rs`. `/account/avatar` is the\n\
    example page.\n\
    \n\
    - Write through `store(ctx)?.attach`, `replace` or `detach`, with the\n\
    \x20 record's `Verified` (from `admit` or your own admission). Never\n\
    \x20 insert into `brocanth_attachments` or set `claimed_at` by hand.\n\
    - Read through `list` or `one` with the record's read rule, then link\n\
    \x20 each file with `link(ctx, &file)`. A link is a read grant: mint it\n\
    \x20 only after the rule admitted the record.\n\
    - Before you delete a record, call `detach_all` with its witness.\n\
    - A detached file stays until `storage-sweep --apply` runs with\n\
    \x20 `[storage_index] sweep_after` set. Never delete its object in the\n\
    \x20 request: another record may hold the same file.\n\
    - A plain upload form puts the CSRF field before the file input, and\n\
    \x20 its path is in `.lift_on([...])` in `src/plugins/mod.rs`.\n";

const AGENTS_RLS: &str = "\
    - Under row-level security the store checks the record as the login\n\
    \x20 role, then writes as the files index's `storage_index` role, in one\n\
    \x20 transaction. For a record whose table is in `schema()`, check it as\n\
    \x20 the request: `store(ctx)?.as_request(identity.clone())`, with\n\
    \x20 `crate::plugins::rls::identity(ctx)`. No request reads\n\
    \x20 `brocanth_attachments` in SQL of its own.\n";

const AGENTS_ADMIN: &str = "\
    - The admin edits a file field on a page under the record:\n\
    \x20 `m.record_page_async(\"photos\", \"Photos\",\n\
    \x20 brocanth_admin_model::attachments::file_page(PHOTOS, cell, links))`.\n\
    \x20 Not on the edit form: a browser cannot refill a file input.\n";
