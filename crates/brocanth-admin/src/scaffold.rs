//! `admin` and `admin-model` -- what `brocanth create` writes when somebody
//! asks for a backoffice.
//!
//! The module is here rather than in the CLI because what it writes is a
//! statement about this crate: that [`Admin::dispatch`](crate::Admin::dispatch)
//! takes a method, a path, a query and a [`Submission`](crate::Submission),
//! that the admin owns its own path grammar, that the default policy is
//! [`DenyAll`](crate::DenyAll), and that a model with no
//! [`AdminResource`](crate::AdminResource) answers 403. Those move when this
//! crate moves.
//!
//! # Why the routes are page-shaped and not the `RouteSource`
//!
//! `AdminPlugin` contributes the screens as a
//! `RouteSource`, and a generated project cannot mount one: its table holds
//! the project's own `Handler`, and `RouteCx` needs a context the
//! generated `Ctx` does not lend out. `brocanth-resource` measured the same
//! walls (`brocanth_resource::pages`). So the module writes a `mount` with the
//! shape `Slot::RouterMounts` expects, four routes into the one table, each
//! calling [`Admin::dispatch`](crate::Admin::dispatch). That is forty lines in
//! a file the developer owns, which is also where they say who is asking.
//!
//! # It ships locked
//!
//! The generated admin has no models, the [`DenyAll`](crate::DenyAll) policy
//! and an anonymous principal, so `/admin` answers 403. The generated test
//! asserts exactly that, which proves the routes are in the table and that
//! nothing was opened on the developer's behalf.
//!
//! # `admin-model`: the rows through the ORM
//!
//! `brocanth-admin-model` reads rows over a SeaORM `DatabaseConnection`. The
//! generated `model` plugin publishes one, `brocanth_model::Orm`, over the
//! pool the `db` plugin opens. That happens in `before_start`, after the
//! route table is built, so `mount` cannot build the admin over it. The
//! generated `Later` builds it on the first request that carries the ORM,
//! once. The entities are listed in `src/plugins/admin/models.rs`, which
//! starts empty.
//!
//! # The settings: on the context, not in a global
//!
//! The titles, the link and the theme are the `admin` plugin's settings.
//! The plugin puts them on each request's context, and `Later` builds the
//! admin from the first request's. An earlier version kept them in a
//! process-wide `static CHOSEN`, so a second application in one process
//! (a second test, say) showed the first one's titles. The same reason
//! removed the tabs' globals: see [`crate::late`].
//!
//! Compiled only under the `scaffold` feature, which is off.

use brocanth_scaffold::snippet::{configurable, module_ref, settings_derive};
use brocanth_scaffold::{
    AdminPanel, AgentsSection, Category, Contribution, Dep, Manifest, Module, MountRole, Opt,
    Project, Scaffold, Setting, Slot, Upgrade,
};

/// The backoffice, as a choice on the `brocanth create` menu.
///
/// Named `Backoffice` and not `Admin`, which is this crate's own type: a
/// second item under that name makes rustc print fully qualified paths in
/// every error that mentions either. `brocanth-resource` hit that with
/// `Resource`.
pub struct Backoffice;

impl Module for Backoffice {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "admin",
            "a Django-shaped backoffice at /admin, locked until you say who may in",
        )
        .contributes::<AgentsSection>(Contribution::new("admin", "how a model gets an admin screen"), true)
        // This crate's version, said here and not left to the CLI's, because
        // `brocanth admin eject` writes the same number into the header of
        // every screen it copies. `brocanth.toml` and the header then name
        // one version by construction, not by the workspace's agreement.
        .version(env!("CARGO_PKG_VERSION"))
        // 2: with `attachments`, a multipart form reaches a page with its
        // files (docs/attachments.md A11).
        .revision(2)
        .upgrade(Upgrade::to(
            2,
            "with `attachments`, the admin reads a multipart form with its files, for a file widget under a record",
        ))
        .category(Category::Routes)
        .category(Category::Enhancer)
        .adapts_to("middleware-csrf", "every form carries the CSRF token")
        .adapts_to(
            "superuser",
            "the principal is the signed-in member of staff, read from the session",
        )
        .adapts_to(
            "admin-model",
            "the rows are read through the ORM, from `src/plugins/admin/models.rs`",
        )
        .adapts_to(
            "rls",
            "with `admin-model` and `policy`, the ORM source runs each request as the staff member's database identity",
        )
        .adapts_to(
            "policy",
            "with `admin-model` and `rls`, the staff member's database identity is the policy's `Visitor`",
        )
        .adapts_to(
            "commands",
            "the binary gets `admin eject` and `admin diff`, which run `brocanth admin` in the project",
        )
        .adapts_to(
            "attachments",
            "a multipart form reaches a page with its files, for a file widget under a record",
        )
        .asked_in("doors", "A backoffice at /admin, locked until you open it")
        .recommends(
            "middleware-csrf",
            "the admin checks no CSRF token itself; without the hook only the session cookie's SameSite=Lax stands between another site and a POST that edits or deletes a row",
        )
        .option(
            Opt::mount(
                "mount_at",
                "/admin",
                "Where the backoffice answers. A page of yours under this path is a build error, not a race. Every environment serves the same routes, so this is a constant and not a setting.",
            )
            // Staff only: robots, analytics and i18n leave it alone by its
            // role, and it can move to a service of its own later.
            .role(MountRole::Backoffice),
        )
        .collects::<AdminPanel>(
            "each tab in the sidebar, behind its RBAC resource; `plugins::admin_panels` lists them",
        )
        .krate(
            Dep::brocanth("brocanth-admin")
                // The `RouteSource` is for a host that mounts one. A
                // generated project mounts the page-shaped routes it writes
                // itself, so the plugin half is not compiled.
                .no_default_features()
                .feature("runtime"),
        )
        .absent(
            "brocanth-admin",
            "no backoffice; a row is changed through a page somebody wrote, or SQL",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let title = format!("{} admin", project.title);
        let (derive, note) = settings_derive(project, "admin");
        // With `admin-model`, the rows come through the ORM, which exists
        // only once the application has started.
        let over_orm = project.has("admin-model");
        let pick = |with: &'static str, without: &'static str| {
            if over_orm {
                with
            } else {
                without
            }
        };
        // With `rls` and `policy`, the ORM source runs each request as the
        // staff member's database identity (docs/policy-rls-bridge.md,
        // decision 13). The start-time check builds the same source, so a
        // bad identity fails at start.
        let as_staff = over_orm && project.has("rls") && project.has("policy");
        // With `admin-model`, one function makes the source: `source`, which
        // the backoffice wire serves too (docs/backoffice.md §8, S13).
        let (source, check_source) = (
            pick(SOURCE_SEAM, SOURCE),
            pick(CHECK_SOURCE_SEAM, CHECK_SOURCE),
        );
        let source_fn = if as_staff {
            SOURCE_FN_RLS
        } else {
            pick(SOURCE_FN, "")
        };
        s.file(
            "src/plugins/admin/mod.rs",
            ADMIN_RS
                .replace("@MODELS_DOC@", pick(MODELS_DOC_ORM, MODELS_DOC))
                .replace("@MODELS_MOD@", pick("\nmod models;\n", ""))
                .replace("@PLUGIN@", PLUGIN_NOW)
                .replace("@MOUNT_START@", MOUNT_NOW)
                .replace("@TITLE_TEST@", TITLE_TEST)
                .replace("@CONFIGURED_HEAD@", CONFIGURED_HEAD)
                .replace("@CONFIGURED_TAIL@", CONFIGURED_TAIL)
                .replace("@CONFIGURED_CALL@", CONFIGURED_CALL)
                .replace("@HOLD@", HOLD)
                .replace("@LATER@", &format!("{LATER}{source_fn}"))
                .replace(USE_ADMIN, pick(USE_ADMIN_SEAM, USE_ADMIN))
                .replace("@SOURCE@", source)
                .replace("@CHECK_SOURCE@", check_source)
                .replace(
                    "@WHO_LABEL@",
                    if project.has("superuser") {
                        WHO_LABEL_STAFF
                    } else {
                        ""
                    },
                )
                .replace("@PANELS@", PANELS)

                .replace(
                    "@WHO@",
                    if project.has("superuser") {
                        WHO_STAFF
                    } else {
                        WHO
                    },
                )
                .replace(
                    "@PRINCIPAL@",
                    if project.has("superuser") {
                        PRINCIPAL_STAFF
                    } else {
                        PRINCIPAL
                    },
                )
                .replace("@TITLE@", &format!("{title:?}"))
                .replace("@DERIVE@", &derive)
                .replace("@NOTE@", &note)
                // With CSRF on, every form the admin posts carries the
                // token, or the hook refuses the admin's own forms.
                .replace(
                    "@PAGE@",
                    if project.has("middleware-csrf") {
                        "brocanth_admin::Response::Page { status, html } => {\n\
                         \x20                   Response::new(status, stamped(ctx, html))\n\
                         \x20               }"
                    } else {
                        "brocanth_admin::Response::Page { status, html } => Response::new(status, html),"
                    },
                )
                .replace(
                    "@STAMPED@",
                    if project.has("middleware-csrf") {
                        STAMPED_FN
                    } else {
                        ""
                    },
                )
                // With `attachments`, a page under a record takes a file
                // (`docs/attachments.md` A11), so a multipart body is read.
                .replace(
                    "@SUBMISSION@",
                    if project.has("attachments") {
                        SUBMISSION_FILES
                    } else {
                        SUBMISSION
                    },
                ),
        );
        s.at(Slot::PluginsMod).line("pub mod admin;");
        // The titles, the "View site" link and the theme are declared, so
        // each is a key in `[admin]`, a variable and a flag. A plugin holds
        // them and puts them on each request's context: `mount` takes no
        // argument that could carry them, and the first request builds the
        // admin.
        configurable(s, project, "admin", "AdminSettings", settings(&title));
        // The prefix is the application's decision, so it is written at the
        // call and not inside `mount`.
        s.at(Slot::RouterMounts).line(format!(
            "    crate::plugins::admin::mount(routes, {})?;",
            module_ref("admin", "mount_at")
        ));
        // Two patterns, and the table's own test lists every route. They
        // are expressions that read `mount_at`, so a moved admin needs no
        // edit in the test (docs/module-config.md §9).
        let at = module_ref("admin", "mount_at");
        s.at(Slot::PagesRoutes).line(format!("{at}.to_string()"));
        s.at(Slot::PagesRoutes)
            .line(format!("format!(\"{{}}/{{{{*rest}}}}\", {at})"));
        // `admin eject` belongs to the `brocanth` CLI, which writes source.
        // With a command line, the binary offers it too and hands it to the
        // CLI, so the app never links the code that writes code.
        if project.has("commands") {
            s.file("src/commands/admin.rs", ADMIN_COMMAND_RS.to_string());
            s.at(Slot::CommandsMod).line("pub mod admin;");
        }
        s.at(Slot::AgentsSections).block(AGENTS.to_string());
    }
}

/// `src/commands/admin.rs`: `admin eject`, handed to the `brocanth` CLI.
///
/// Root: `brocanth_command::Context::root`, the nearest
/// directory with `brocanth.toml` above the current one. That is the rule
/// the CLI applies to itself, so both agree on the project, and it holds
/// for a binary run from anywhere inside the tree. `CARGO_MANIFEST_DIR`
/// would name the directory the binary was compiled in, which is wrong for
/// a binary copied elsewhere and for a second checkout that shares a
/// target directory.
const ADMIN_COMMAND_RS: &str = r##"//! `admin eject` and `admin diff` -- shipped admin screens, copied into
//! this project and compared with the shipped ones.
//!
//! The work is the `brocanth` CLI's. This command runs
//! `brocanth admin eject <screen> [--model <key>]` or
//! `brocanth admin diff [<screen>] [--model <key>]` in the project root and
//! exits with its status, so `cargo run -- admin eject list` and
//! `brocanth admin eject list` do the same thing. The application does not
//! link the code that writes source.
//!
//! This file is yours. See `docs/admin-customization.md`, level 8.

use std::ffi::OsStr;
use std::path::Path;
use std::process;

use brocanth_command::{anyhow, clap, cmd, Command, Context};

/// Work on the admin: `eject` copies a shipped screen into this project,
/// `diff` compares the copies with the shipped screens.
#[cmd]
#[derive(clap::Args)]
pub struct Admin {
    #[command(subcommand)]
    pub action: Action,
}

#[derive(clap::Subcommand)]
pub enum Action {
    /// Copy a shipped screen into this project and install it over the
    /// default. `brocanth admin eject --help` lists the screens.
    Eject {
        /// The screen to copy, such as `list` or `layout`.
        screen: String,
        /// Install the copy for this model only. list, detail, form and
        /// delete take one.
        #[arg(long, value_name = "KEY")]
        model: Option<String>,
    },
    /// Compare ejected screens with the shipped ones of the installed
    /// brocanth-admin. Run it after an upgrade.
    Diff {
        /// The screen to compare. Without one, every ejected copy.
        screen: Option<String>,
        /// Compare the copy for this model only.
        #[arg(long, value_name = "KEY", requires = "screen")]
        model: Option<String>,
    },
}

impl Command for Admin {
    fn run(self, ctx: &mut Context) -> anyhow::Result<()> {
        let status = brocanth(OsStr::new("brocanth"), ctx.root(), &self.action.args())?;
        if !status.success() {
            // `brocanth` printed the error and its help line.
            process::exit(status.code().unwrap_or(1));
        }
        Ok(())
    }
}

impl Action {
    /// The `brocanth` arguments this action stands for.
    fn args(&self) -> Vec<String> {
        match self {
            Action::Eject { screen, model } => {
                let mut args = vec!["admin".to_string(), "eject".to_string(), screen.clone()];
                if let Some(model) = model {
                    args.extend(["--model".to_string(), model.clone()]);
                }
                args
            }
            Action::Diff { screen, model } => {
                let mut args = vec!["admin".to_string(), "diff".to_string()];
                args.extend(screen.clone());
                if let Some(model) = model {
                    args.extend(["--model".to_string(), model.clone()]);
                }
                args
            }
        }
    }
}

/// Runs `program` with `args` in `root`. A program that is not installed
/// is an error that says how to install it.
fn brocanth(program: &OsStr, root: &Path, args: &[String]) -> anyhow::Result<process::ExitStatus> {
    let name = program.to_string_lossy();
    process::Command::new(program)
        .args(args)
        .current_dir(root)
        .status()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => anyhow::anyhow!(
                "`{name}` is not installed or not on PATH\n\
                 help: install the brocanth CLI: `cargo install --git \
                 https://github.com/DHHwasRight/brocanth brocanth-cli`, or \
                 `cargo install --path crates/brocanth-cli` in a brocanth checkout"
            ),
            _ => anyhow::anyhow!("could not run `{name}`: {e}"),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eject_passes_the_screen_and_the_model_through() {
        let action = Action::Eject {
            screen: "list".to_string(),
            model: Some("post".to_string()),
        };
        assert_eq!(action.args(), ["admin", "eject", "list", "--model", "post"]);
        let action = Action::Eject {
            screen: "layout".to_string(),
            model: None,
        };
        assert_eq!(action.args(), ["admin", "eject", "layout"]);
    }

    #[test]
    fn diff_passes_the_screen_and_the_model_through() {
        let action = Action::Diff {
            screen: Some("list".to_string()),
            model: Some("post".to_string()),
        };
        assert_eq!(action.args(), ["admin", "diff", "list", "--model", "post"]);
        let action = Action::Diff {
            screen: None,
            model: None,
        };
        assert_eq!(action.args(), ["admin", "diff"]);
    }

    #[test]
    fn a_missing_cli_says_how_to_install_it() {
        let error = brocanth(
            OsStr::new("brocanth-that-is-not-installed"),
            Path::new("."),
            &[],
        )
        .expect_err("no such program");
        let message = error.to_string();
        assert!(
            message.contains("not installed or not on PATH"),
            "{message}"
        );
        assert!(
            message.contains("help: install the brocanth CLI"),
            "{message}"
        );
    }
}
"##;

/// The admin's level-1 and level-2 customisation, as declared settings. See
/// `docs/admin-customization.md`.
fn settings(title: &str) -> Vec<Setting> {
    vec![
        Setting::text(
            "title",
            title,
            "The end of every <title>, and the header and index heading unless set.",
        ),
        Setting::text(
            "header",
            "Acme backoffice",
            "What the top of the sidebar says.",
        )
        .optional(),
        Setting::text(
            "index_title",
            "Site administration",
            "The index page's heading.",
        )
        .optional(),
        Setting::text(
            "site_url",
            "/",
            "Where the sidebar's \"View site\" link points.",
        )
        .optional(),
        Setting::text(
            "stylesheet",
            "/admin-theme.css",
            "A stylesheet every screen links after the shipped one: the theme.",
        )
        .optional(),
    ]
}

/// Actions over selected rows: a checkbox per row, a menu, a confirmation
/// page. Django's admin actions.
///
/// The library has them for every admin (`crate::actions`). This choice
/// turns on "Delete selected" for every model that allows a delete, and
/// tells the agent how to add a typed action to one model.
pub struct BackofficeActions;

impl Module for BackofficeActions {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "admin-actions",
            "\"Delete selected\" on every admin list, with a confirmation page",
        )
        .contributes::<AgentsSection>(
            Contribution::new(
                "admin-actions",
                "how a bulk action is added to an admin list",
            ),
            true,
        )
        .category(Category::Enhancer)
        .asked_in("doors", "")
        .part_of_but_off("admin")
        .because("it adds actions to the admin's lists, so there is no list to act on without it")
    }

    fn contribute(&self, _project: &Project, s: &mut Scaffold) {
        s.at(Slot::AdminPanels).block(BULK_DELETE.to_string());
        s.at(Slot::AgentsSections).block(ACTIONS_AGENTS.to_string());
    }
}

/// The line in `plugins::admin_panels`. Not behind a module-file toggle:
/// `brocanth remove admin-actions` takes it out.
const BULK_DELETE: &str = "    // \"Delete selected\" on every model that allows a delete, after a
    // confirmation page. A model leaves it off with
    // `m.without_action(\"delete_selected\")` in src/plugins/admin/mod.rs.
    config = config.action(brocanth_admin::actions::BulkAction::delete_selected());
";

/// What the generated `AGENTS.md` says about admin actions.
const ACTIONS_AGENTS: &str = "\n\
    ## Admin actions\n\
    \n\
    An action over selected rows belongs to one model, in\n\
    `src/plugins/admin/mod.rs`:\n\
    `.model(\"post\", |m| m.action(BulkAction::set(\"publish\", \"Publish selected\", [(\"published\", true)])))`.\n\
    `BulkAction::set` writes fixed values; the admin refuses a column the\n\
    model lacks when it starts. `BulkAction::custom` runs your function and\n\
    writes through `cx.update` and `cx.delete`, which keep the row policy.\n\
    Never write to the database directly in an action: the policy and the\n\
    journal would not see the write.\n";

/// The admin over SeaORM: its rows through the `model` plugin's ORM.
pub struct BackofficeModels;

impl Module for BackofficeModels {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "admin-model",
            "the admin's rows over SeaORM, one line per entity",
        )
        .category(Category::Routes)
        .asked_in("doors", "")
        .part_of_but_off("admin")
        .because("it is the admin's data source, so there is nothing to read rows for without it")
        .needs(
            "model",
            "it reads rows through the ORM, and without `model` there is none",
        )
        .krate(Dep::brocanth("brocanth-admin-model"))
        .absent(
            "brocanth-admin-model",
            "the admin reads no table; its data source is an empty fixture",
        )
    }

    fn contribute(&self, _project: &Project, s: &mut Scaffold) {
        // The list of entities. `src/plugins/admin/mod.rs` builds the admin
        // over it, with the ORM the `model` plugin publishes.
        s.file("src/plugins/admin/models.rs", MODELS_RS.to_string());
    }
}

/// `src/plugins/admin/models.rs`: the entities the admin shows.
const MODELS_RS: &str = r#"//! The models the admin shows: one line per entity.
//!
//! This file is yours. A model is in the admin when it is listed here, and
//! not because it compiled: a screen with a delete button on it shows what
//! somebody chose. Each line is the module path SeaORM's registry reports,
//! and the entity:
//!
//! ```ignore
//! "my_app::models::post" => crate::models::post::Entity,
//! ```
//!
//! A listed model still answers 403 until it has a row policy:
//! `AdminConfig::resource(..)` in `mount`.

brocanth_admin_model::admin_source! {
    /// Every model this admin shows, over the ORM's connection.
    pub struct Models;
}
"#;

/// The doc paragraph without `admin-model`.
const MODELS_DOC: &str = "\
//! It has no models yet. A model needs a data source that reads its rows and
//! a row policy: `AdminConfig::resource(..)`, one per model. A model with no
//! resource answers 403 on every screen. `brocanth_admin::rows` has the
//! worked example, and `brocanth-admin-model` is the data source over
//! SeaORM.";

/// The doc paragraph with `admin-model`.
const MODELS_DOC_ORM: &str = "\
//! It reads rows through the ORM the `model` plugin publishes. A model is in
//! the admin when `models.rs` lists it, and it needs a row policy:
//! `AdminConfig::resource(..)`, one per model. A model with no resource
//! answers 403 on every screen. `brocanth_admin::rows` has the worked
//! example.";

/// The tabs other modules add. The generated `plugins::admin_panels` holds
/// them, each behind the module file of the module that adds it, so this
/// file names none of them.
///
/// Public for `brocanth add`, which recognises an admin file written
/// before this line existed.
pub const PANELS: &str =
    "    // The tabs other modules add, such as analytics. Each one is on or off in
    // the module file of the module that adds it: `integrate.admin`. A tab
    // reads what a plugin builds at start through `late`, which `screen`
    // fills from each request's context: no tab reads a global.
    let mut late = LateCells::new();
    config = crate::plugins::admin_panels(config, &mut late);
";

/// [`PANELS`] as the generator wrote it before the tabs took late cells.
pub const PANELS_BEFORE_LATE: &str =
    "    // The tabs other modules add, such as analytics. Each one is on or off in
    // the module file of the module that adds it: `integrate.admin`.
    config = crate::plugins::admin_panels(config);
";

/// `text`, the admin file as the generator writes it now, as the generator
/// wrote it before the tabs took late cells: what `brocanth add` compares
/// an old file with, to rewrite one nobody edited. The old forms keep
/// [`PANELS_BEFORE_LATE`], so [`LEGACY_ANALYTICS_PANEL`] replaces it.
pub fn before_late(text: &str) -> String {
    let mut out = before_chosen(text);
    for (now, before) in [
        (PANELS, PANELS_BEFORE_LATE),
        (LATE_ARC, ""),
        (ROUTE_LATE, ROUTE_BEFORE_LATE),
        (SCREEN_LATE, SCREEN_BEFORE_LATE),
        (CLONE_LATE, ""),
        (FILL, ""),
        (
            "use brocanth_admin::{Admin, AdminConfig, Fixture, LateCells, Submission};",
            "use brocanth_admin::{Admin, AdminConfig, Fixture, Submission};",
        ),
    ] {
        out = out.replace(now, before);
    }
    out
}

/// `text`, the admin file as the generator writes it now, as the generator
/// wrote it before the backoffice wire read the admin's configuration
/// (`configured` was private) and its data source (no `source`). What
/// `brocanth add` compares an old file with, to rewrite one nobody edited.
pub fn before_wire(text: &str) -> String {
    let mut out = text.replace(CONFIGURED_HEAD, CONFIGURED_HEAD_BEFORE_WIRE);
    for (seam, source, check) in [
        (SOURCE_FN_RLS, SOURCE_ORM_RLS, CHECK_SOURCE_ORM_RLS),
        (SOURCE_FN, SOURCE_ORM, CHECK_SOURCE_ORM),
    ] {
        if out.contains(seam) {
            out = out
                .replace(seam, "")
                .replace(USE_ADMIN_SEAM, USE_ADMIN)
                .replace(SOURCE_SEAM, source)
                .replace(CHECK_SOURCE_SEAM, check);
            break;
        }
    }
    out
}

/// `text`, the admin file as the generator writes it now, as the generator
/// wrote it while the settings were a process-wide `static CHOSEN` and the
/// admin without `admin-model` was built in `mount`.
fn before_chosen(text: &str) -> String {
    // A file in an older form already is left alone.
    if !text.contains(PLUGIN_NOW) {
        return text.to_string();
    }
    let text = &before_wire(text);
    // The staff identity came later than every older form: an older file
    // has the plain ORM source.
    let text = &text
        .replace(SOURCE_ORM_RLS, SOURCE_ORM)
        .replace(CHECK_SOURCE_ORM_RLS, CHECK_SOURCE_ORM);
    let orm = text.contains(SOURCE_ORM);
    let later_orm = LATER
        .replace("@SOURCE@", SOURCE_ORM)
        .replace("@CHECK_SOURCE@", CHECK_SOURCE_ORM);
    let later = LATER
        .replace("@SOURCE@", SOURCE)
        .replace("@CHECK_SOURCE@", CHECK_SOURCE);
    let mut out = text.to_string();
    // `configured`'s body goes back to the top of `mount`.
    if let Some(start) = out.find(CONFIGURED_HEAD_BEFORE_WIRE) {
        if let Some(len) = out[start..].find(CONFIGURED_TAIL) {
            let body = out[start + CONFIGURED_HEAD_BEFORE_WIRE.len()..start + len].to_string();
            out.replace_range(start..start + len + CONFIGURED_TAIL.len(), "");
            out = out.replacen(CONFIGURED_CALL, &body, 1);
        }
    }
    for (now, before) in [
        (
            "use brocanth::plugin_context::{ContextBuilder, ContextItem, ProvidesContext};",
            "use brocanth::plugin_context::NoContext;",
        ),
        (
            "use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};",
            "use brocanth::plugin_api::Plugin;",
        ),
        (
            "use brocanth_admin::{Admin, AdminConfig, Fixture, LateCells, SharedData, Submission};",
            "use brocanth_admin::{Admin, AdminConfig, Fixture, LateCells, Submission};",
        ),
        (PLUGIN_NOW, PLUGIN_BEFORE),
        (TITLE_TEST, ""),
        (MOUNT_NOW, MOUNT_BEFORE),
        (HOLD, if orm { HOLD_ORM_BEFORE } else { HOLD_BEFORE }),
        (later_orm.as_str(), if orm { OVER_ORM_BEFORE } else { "" }),
        (later.as_str(), ""),
        (
            "fn screen(admin: Arc<Later>,",
            if orm {
                "fn screen(admin: Arc<OverOrm>,"
            } else {
                "fn screen(admin: Arc<Admin>,"
            },
        ),
    ] {
        out = out.replace(now, before);
    }
    if !orm {
        out = out
            .replace(
                "use std::sync::{Arc, Mutex, OnceLock, PoisonError};",
                "use std::sync::{Arc, OnceLock};",
            )
            .replace("            let admin = admin.for_request(ctx)?;\n", "");
    }
    out
}

/// `mount` shares the cells with every route.
const LATE_ARC: &str = "    let late = Arc::new(late);\n    \
                        let handler = || screen(Arc::clone(&admin), Arc::clone(&late));\n";
/// One route, with the cells.
const ROUTE_LATE: &str = "handler()";
const ROUTE_BEFORE_LATE: &str = "screen(Arc::clone(&admin))";
/// `screen`'s signature, with the cells.
const SCREEN_LATE: &str = ">, late: Arc<LateCells<Ctx>>) -> Handler {";
const SCREEN_BEFORE_LATE: &str = ">) -> Handler {";
/// The handler's own handle on the cells.
const CLONE_LATE: &str = "        let late = Arc::clone(&late);\n";
/// The fill, before the admin reads a tab.
const FILL: &str = "            // Each tab's handle, from the context the plugins put on this\n\
                    \x20           // request, the first time it is there.\n\
                    \x20           late.fill(ctx);\n";

/// The analytics tab, as the generator wrote it into the admin's file with
/// `analytics`, before `plugins::admin_panels`. `brocanth add` compares an
/// old admin file with it, to rewrite an unedited one.
pub const LEGACY_ANALYTICS_PANEL: &str =
    "    // The page views the analytics plugin counts, as a tab.
    config = config.panel(brocanth_analytics::admin::AnalyticsPanel::installed());
";

/// What `mount` holds: the admin, built later.
const HOLD: &str = r#"    // Built by the first request: see `Later`.
    let admin = Arc::new(Later::new(config));
"#;

/// The admin, built on the first request. `@SOURCE@` makes its data source.
const LATER: &str = r#"
/// The admin, built once, by the first request.
///
/// `mount` runs when the route table is built, before the plugins start,
/// and takes no argument that could carry the settings. The first request
/// carries them on its context, and the admin is built from them then.
/// They are this application's and not the process's: two applications in
/// one process (two tests, say) each build their own admin.
///
/// A configuration the admin refuses -- a row policy for a model that is not
/// listed, say -- is kept with its `help:` line, and every request answers
/// with that error until the configuration is fixed.
///
/// One per route table. The table `src/app.rs` builds only ever sees a
/// request the application dispatched. A table a test builds sees a `Ctx`
/// built by hand, with nothing on it: that admin has the default settings.
struct Later {
    config: Mutex<Option<AdminConfig>>,
    built: OnceLock<Result<Arc<Admin>, String>>,
}

impl Later {
    fn new(config: AdminConfig) -> Self {
        Self {
            config: Mutex::new(Some(config)),
            built: OnceLock::new(),
        }
    }

    /// The admin, built by the first request that asks, or the error that
    /// build failed with.
    fn for_request(&self, ctx: &Ctx) -> Result<Arc<Admin>, brocanth_admin::AdminError> {
        let built = self.built.get_or_init(|| {
            let Some(config) = self
                .config
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            else {
                return Err("the admin's build stopped before it finished\n\
                            help: read the first error the server printed"
                    .to_string());
            };
            let defaults = Settings::default();
            let settings = ctx
                .provided::<Chosen, _>()
                .map_or(&defaults, |chosen| &*chosen.0);
            let config = branded(config, settings);
@SOURCE@            admin.map(Arc::new).map_err(|e| match e {
                brocanth_admin::AdminError::Config(message) => message,
                other => other.to_string(),
            })
        });
        built.clone().map_err(brocanth_admin::AdminError::Config)
    }
}

/// Builds the admin once over `data`, and drops it: an error is the one
/// `Admin::new` gives, with its `help:` line. `AdminSettings::configure`
/// runs it, so a configuration the admin refuses never serves.
fn check(data: SharedData, config: AdminConfig, settings: &Settings) -> Result<(), PluginError> {
    Admin::try_new(data, branded(config, settings))
        .map(drop)
        .map_err(|e| PluginError::new(e.to_string()))
}

/// The data source [`check`] builds the admin over.
fn check_source() -> SharedData {
@CHECK_SOURCE@}

/// `config` with the titles, the "View site" link and the theme.
fn branded(mut config: AdminConfig, settings: &Settings) -> AdminConfig {
    config = config.titled(&settings.title);
    if let Some(header) = &settings.header {
        config = config.headed(header);
    }
    if let Some(heading) = &settings.index_title {
        config = config.index_titled(heading);
    }
    if let Some(href) = &settings.site_url {
        config = config.site_url(href);
    }
    if let Some(href) = &settings.stylesheet {
        config = config.stylesheet(href);
    }
    config
}
"#;

/// The start-time check's source without `admin-model`.
const CHECK_SOURCE: &str = "    Arc::new(Fixture::new())\n";

/// The start-time check's source with `admin-model`. The admin reads the
/// models and their columns when it is built, and no row, so the source
/// needs no connection: the database is not open yet.
const CHECK_SOURCE_ORM: &str = "    Arc::new(models::Models::unconnected(
        brocanth_model::sea_orm::DbBackend::Postgres,
    ))\n";

/// `configured`, the admin's configuration that `mount`, the start-time
/// check and the backoffice wire share: its signature.
const CONFIGURED_HEAD: &str =
    "/// The admin's configuration under `prefix`, and the cells its tabs read.
/// `mount` builds it, and `AdminSettings::configure` builds it to check it.
/// The backoffice wire builds it too, to check each call's row scope
/// against these rules (docs/backoffice.md §8, S8).
pub(crate) fn configured(prefix: &str) -> (AdminConfig, LateCells<Ctx>) {
";

/// [`CONFIGURED_HEAD`] as the generator wrote it before the backoffice wire
/// read the admin's configuration.
const CONFIGURED_HEAD_BEFORE_WIRE: &str =
    "/// The admin's configuration under `prefix`, and the cells its tabs read.
/// `mount` builds it, and `AdminSettings::configure` builds it to check it.
fn configured(prefix: &str) -> (AdminConfig, LateCells<Ctx>) {
";

/// The end of `configured`.
const CONFIGURED_TAIL: &str = "    (config, late)\n}\n\n";

/// The call to `configured` at the top of `mount`.
const CONFIGURED_CALL: &str = "    let (config, late) = configured(prefix);\n";

/// [`CHECK_SOURCE_ORM`], as the staff member's database identity: with
/// `rls` and `policy`. `Admin::try_new` checks the identity.
const CHECK_SOURCE_ORM_RLS: &str = "    Arc::new(
        models::Models::unconnected(brocanth_model::sea_orm::DbBackend::Postgres)
            .as_identity(crate::plugins::rls::staff),
    )\n";

/// [`SOURCE_ORM`], as the staff member's database identity: each request
/// reads and writes as `crate::plugins::rls::staff`.
const SOURCE_ORM_RLS: &str = r#"            let admin = match ctx.provided::<brocanth_model::Orm, _>() {
                Some(orm) => Admin::try_new(
                    Arc::new(
                        models::Models::new(orm.connection().clone())
                            .as_identity(crate::plugins::rls::staff),
                    ),
                    config,
                ),
                None => Admin::try_new(Arc::new(Fixture::new()), config),
            };
"#;

/// The data source with `admin-model`: [`SOURCE_FN`] over the ORM on the
/// request's context.
const SOURCE_SEAM: &str = r#"            let orm = ctx.provided::<brocanth_model::Orm, _>();
            let admin = Admin::try_new(source(orm), config);
"#;

/// The start-time check's source with `admin-model`: [`SOURCE_FN`] with no
/// ORM, the models and their columns and no row.
const CHECK_SOURCE_SEAM: &str = "    source(None)\n";

/// The admin's names, as the file uses them.
const USE_ADMIN: &str =
    "use brocanth_admin::{Admin, AdminConfig, Fixture, LateCells, SharedData, Submission};";

/// [`USE_ADMIN`] with `admin-model`: `source` makes the source, so the file
/// names no fixture.
const USE_ADMIN_SEAM: &str =
    "use brocanth_admin::{Admin, AdminConfig, LateCells, SharedData, Submission};";

/// The one function that makes the admin's data source with `admin-model`
/// (docs/backoffice.md §8, S13): `Later`, the start-time check and the
/// backoffice wire call it.
const SOURCE_FN: &str = r#"
/// The admin's data source: over the ORM when the application opened one,
/// unconnected otherwise (the start-time check, a test): the models and
/// their columns, and no row. The backoffice wire serves the same source
/// (docs/backoffice.md §8, S13).
pub(crate) fn source(orm: Option<&brocanth_model::Orm>) -> SharedData {
    let models = match orm {
        Some(orm) => models::Models::new(orm.connection().clone()),
        None => models::Models::unconnected(brocanth_model::sea_orm::DbBackend::Postgres),
    };
    Arc::new(models)
}
"#;

/// [`SOURCE_FN`], as the staff member's database identity: with `rls` and
/// `policy`.
const SOURCE_FN_RLS: &str = r#"
/// The admin's data source: over the ORM when the application opened one,
/// unconnected otherwise (the start-time check, a test): the models and
/// their columns, and no row. Each request reads and writes as the staff
/// member's database identity. The backoffice wire serves the same source
/// (docs/backoffice.md §8, S13).
pub(crate) fn source(orm: Option<&brocanth_model::Orm>) -> SharedData {
    let models = match orm {
        Some(orm) => models::Models::new(orm.connection().clone()),
        None => models::Models::unconnected(brocanth_model::sea_orm::DbBackend::Postgres),
    };
    Arc::new(models.as_identity(crate::plugins::rls::staff))
}
"#;

/// The data source without `admin-model`.
const SOURCE: &str = r#"            // An empty in-memory source: no models, so no rows to read. Put
            // your own `AdminData` here, or `brocanth_admin_model::admin_source!`
            // over your database connection.
            let admin = Admin::try_new(Arc::new(Fixture::new()), config);
"#;

/// The data source with `admin-model`: the ORM on the request's context.
const SOURCE_ORM: &str = r#"            let admin = match ctx.provided::<brocanth_model::Orm, _>() {
                Some(orm) => Admin::try_new(
                    Arc::new(models::Models::new(orm.connection().clone())),
                    config,
                ),
                None => Admin::try_new(Arc::new(Fixture::new()), config),
            };
"#;

/// [`HOLD`] as it was without `admin-model`: the admin built in `mount`.
const HOLD_BEFORE: &str = r#"    let admin = Arc::new(Admin::new(
        // An empty in-memory source: no models, so no rows to read. Put
        // your own `AdminData` here, or `brocanth_admin_model::admin_source!`
        // over your database connection.
        Arc::new(Fixture::new()),
        config,
    ));
"#;

/// [`HOLD`] as it was with `admin-model`.
const HOLD_ORM_BEFORE: &str = r#"    // Built by the first request, over the ORM: see `OverOrm`.
    let admin = Arc::new(OverOrm::new(config));
"#;

/// [`LATER`] as it was with `admin-model`, before the settings were on the
/// context.
const OVER_ORM_BEFORE: &str = r#"
/// The admin over the ORM, built once, by the first request.
///
/// `mount` runs when the route table is built, and the plugins start after
/// that: the `db` plugin opens the pool in `before_start`, and the `model`
/// plugin wraps it. So the admin cannot be built in `mount`. The first
/// request after the start carries the ORM on its context, and the admin is
/// built from it then.
///
/// A configuration the admin refuses -- a row policy for a model that is not
/// listed, say -- is kept with its `help:` line, and every request answers
/// with that error until the configuration is fixed.
///
/// One per route table. The table `src/app.rs` builds only ever sees a
/// request the application dispatched. A table a test builds sees a `Ctx`
/// built by hand, which has no ORM: that admin is built over an empty
/// source, with the same configuration, and shows no rows.
struct OverOrm {
    config: Mutex<Option<AdminConfig>>,
    built: OnceLock<Result<Arc<Admin>, String>>,
}

impl OverOrm {
    fn new(config: AdminConfig) -> Self {
        Self {
            config: Mutex::new(Some(config)),
            built: OnceLock::new(),
        }
    }

    /// The admin, built by the first request that asks, or the error that
    /// build failed with.
    fn for_request(&self, ctx: &Ctx) -> Result<Arc<Admin>, brocanth_admin::AdminError> {
        let built = self.built.get_or_init(|| {
            let Some(config) = self
                .config
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            else {
                return Err("the admin's build stopped before it finished\n\
                            help: read the first error the server printed"
                    .to_string());
            };
            let admin = match ctx.provided::<brocanth_model::Orm, _>() {
                Some(orm) => Admin::try_new(
                    Arc::new(models::Models::new(orm.connection().clone())),
                    config,
                ),
                None => Admin::try_new(Arc::new(Fixture::new()), config),
            };
            admin.map(Arc::new).map_err(|e| match e {
                brocanth_admin::AdminError::Config(message) => message,
                other => other.to_string(),
            })
        });
        built.clone().map_err(brocanth_admin::AdminError::Config)
    }
}
"#;

/// The generated tests that the admin shows the application's own title,
/// and that a configuration it refuses fails at start.
const TITLE_TEST: &str = r#"
    /// The application's admin is built from the settings its plugin put on
    /// the request, and not from a process-wide global.
    #[tokio::test]
    async fn the_admin_shows_this_applications_title() {
        let app = crate::app::build().expect("the application builds");
        let at = crate::modules::admin::MODULE.mount_at;
        let response = crate::app::handle(&app, brocanth_server::Request::new(Verb::Get, at)).await;
        assert_eq!(response.status, 403);
        let body = response.body.bytes().expect("a whole body");
        let body = std::str::from_utf8(body).expect("utf-8");
        let title = super::Settings::default().title;
        assert!(body.contains(&title), "{body}");
    }

    /// A configuration the admin refuses stops the start, with its `help:`
    /// line: `AdminSettings::configure` runs this check.
    #[test]
    fn a_configuration_the_admin_refuses_fails_at_start() {
        let (config, _late) = super::configured(crate::modules::admin::MODULE.mount_at);
        let config = config.model("post", |m| {
            m.action(brocanth_admin::actions::BulkAction::set(
                "nope",
                "Nope",
                [("no_such_column", true)],
            ))
        });
        let data = std::sync::Arc::new(brocanth_admin::Fixture::blog());
        let error = super::check(data, config, &super::Settings::default())
            .expect_err("the admin refuses an action on a missing column");
        assert!(error.0.contains("no_such_column"), "{}", error.0);
        assert!(error.0.contains("help:"), "{}", error.0);
    }
"#;

/// [`PLUGIN_NOW`] as it was: the settings in a process-wide `static`.
const PLUGIN_BEFORE: &str = r#"/// The settings this run chose, kept for [`mount`].
///
/// `mount` runs when the route table is built, after the plugins are, and
/// takes no argument it could carry them in. A test that builds the table
/// without the application gets the defaults.
static CHOSEN: OnceLock<Settings> = OnceLock::new();

/// Holds the admin's settings. It puts nothing on the context.
pub struct AdminSettings;

impl Plugin for AdminSettings {
    type Config = Settings;
    type Provides = NoContext;
    const NAME: &'static str = "admin";

    fn new(config: Settings) -> Self {
        // The first application built in this process decides.
        let _ = CHOSEN.set(config);
        Self
    }
}
"#;

/// The plugin and its context item.
const PLUGIN_NOW: &str = r#"/// The settings this application chose, on each request's context, for
/// [`Later`]. They are this application's: a second application in this
/// process reads its own.
pub struct Chosen(Arc<Settings>);

impl ContextItem for Chosen {}

/// Holds the admin's settings and puts them on the context.
pub struct AdminSettings {
    settings: Arc<Settings>,
}

impl Plugin for AdminSettings {
    type Config = Settings;
    type Provides = ProvidesContext<Chosen>;
    const NAME: &'static str = "admin";

    fn new(config: Settings) -> Self {
        Self {
            settings: Arc::new(config),
        }
    }

    fn configure(&mut self, _lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        // A configuration the admin refuses stops the start: the first
        // request builds the admin, and a deploy must not wait for it.
        let (config, _late) = configured(crate::modules::admin::MODULE.mount_at);
        check(check_source(), config, &self.settings)
    }

    fn provide(&self, cx: &mut ContextBuilder) {
        cx.insert(Chosen(Arc::clone(&self.settings)));
    }
}
"#;

/// The start of `mount`: no settings yet.
const MOUNT_NOW: &str = r#"    // The titles, the link and the theme come with the first request: see
    // `Later`.
    let mut config = AdminConfig::new().at(prefix);
"#;

/// [`MOUNT_NOW`] as it was: the settings read from the `static`.
const MOUNT_BEFORE: &str = r#"    let defaults = Settings::default();
    let settings = CHOSEN.get().unwrap_or(&defaults);
    let mut config = AdminConfig::new().titled(&settings.title).at(prefix);
    if let Some(header) = &settings.header {
        config = config.headed(header);
    }
    if let Some(heading) = &settings.index_title {
        config = config.index_titled(heading);
    }
    if let Some(href) = &settings.site_url {
        config = config.site_url(href);
    }
    if let Some(href) = &settings.stylesheet {
        config = config.stylesheet(href);
    }
"#;

/// `src/plugins/admin/mod.rs`. `@TITLE@` is the quoted title.
const ADMIN_RS: &str = r##"//! The backoffice, at `mount_at` in `src/modules/admin.rs`.
//!
//! Written once by `brocanth create`. This file is yours.
//!
//! It ships locked, and two answers are yours to give:
//!
//! 1. **Who may open a screen.** The policy is `DenyAll` until
//!    `AdminConfig::with_policy` names another, so every screen answers 403.
//! 2. **Who is asking.** [`principal`] returns an anonymous principal until
//!    it reads your user off the request.
//!
@MODELS_DOC@
//!
//! The routes are in the one table `src/pages/mod.rs` builds:
//! `pages::mounted` calls [`mount`] with the prefix. A page at that prefix
//! is therefore a build error, not a race.
@MODELS_MOD@
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};
use brocanth::plugin_context::{ContextBuilder, ContextItem, ProvidesContext};
use brocanth::routing::{BuildError, RouterBuilder, Verb};
use brocanth_admin::policy::Principal;
use brocanth_admin::{Admin, AdminConfig, Fixture, LateCells, SharedData, Submission};

use crate::pages::{Ctx, Handler, Response};

/// The admin's titles, its "View site" link and its theme: `[admin]` in
/// the config file, `$<APP>_ADMIN__<KEY>`, or `--admin.<key>`.
///
/// @NOTE@
@DERIVE@
pub struct Settings {
    /// The end of every `<title>`, and the header and the index heading
    /// when those are not set.
    pub title: String,
    /// What the top of the sidebar says.
    pub header: Option<String>,
    /// The index page's heading.
    pub index_title: Option<String>,
    /// Where the sidebar's "View site" link points. No link when unset.
    pub site_url: Option<String>,
    /// A stylesheet every screen links after the shipped one. More than one
    /// is `AdminConfig::stylesheet` again, in [`mount`].
    pub stylesheet: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            title: @TITLE@.to_string(),
            header: None,
            index_title: None,
            site_url: None,
            stylesheet: None,
        }
    }
}

@PLUGIN@
@CONFIGURED_HEAD@@MOUNT_START@@WHO_LABEL@@PANELS@@CONFIGURED_TAIL@/// Every screen of the admin, under `prefix`.
///
/// Four routes: the index and everything under it, for GET and for POST.
/// The admin parses its own paths, so the table gives it the whole path and
/// does not split it into twelve routes.
pub fn mount(routes: &mut RouterBuilder<Handler>, prefix: &str) -> Result<(), BuildError> {
@CONFIGURED_CALL@@HOLD@    let late = Arc::new(late);
    let handler = || screen(Arc::clone(&admin), Arc::clone(&late));
    let rest = format!("{}/{{*rest}}", prefix.trim_end_matches('/'));
    for pattern in [prefix, rest.as_str()] {
        routes.route(pattern, Verb::Get, handler())?;
        routes.route(pattern, Verb::Post, handler())?;
    }
    Ok(())
}
@LATER@
/// One handler for every screen. The admin reads the path and decides.
///
/// The admin is async because a database is, and so is a handler in this
/// table: the answer is awaited and holds no thread while it waits.
fn screen(admin: Arc<Later>, late: Arc<LateCells<Ctx>>) -> Handler {
    Box::new(move |ctx: &mut Ctx| {
        let admin = Arc::clone(&admin);
        let late = Arc::clone(&late);
        Box::pin(async move {
            let ctx = &*ctx;
            // Each tab's handle, from the context the plugins put on this
            // request, the first time it is there.
            late.fill(ctx);
            let admin = admin.for_request(ctx)?;
            // HEAD reaches the GET handler, and the admin knows two verbs.
            let method = match ctx.verb {
                Verb::Post => "POST",
                _ => "GET",
            };
            let form = submission(ctx);
@WHO@            // `?` on the admin's own failure: a data source that failed, or
            // a template that did not render. A refusal is not one: it is a
            // page.
            let answer = admin
                .dispatch(who, method, &ctx.path, &ctx.query, &form)
                .await?;
            Ok(match answer {
                @PAGE@
                brocanth_admin::Response::Redirect { status, location } => {
                    Response::empty(status).with_header("location", location)
                }
            })
        })
    })
}

@STAMPED@@PRINCIPAL@@SUBMISSION@
#[cfg(test)]
mod tests {
    use brocanth::routing::{Dispatch, Verb};

    use crate::pages::Ctx;

    /// The admin is in the table, where src/modules/admin.rs mounts it, and
    /// it answers 403 until somebody opens it.
    #[tokio::test]
    async fn the_admin_is_mounted_and_ships_locked() {
        let at = crate::modules::admin::MODULE.mount_at;
        let router = crate::pages::router().expect("the table builds");
        let Dispatch::Found { handler, matched } = router.dispatch(Verb::Get, at) else {
            panic!("{at} is not in the table");
        };
        let mut ctx = Ctx::new(Verb::Get, at, matched.params());
        let answer = handler(&mut ctx).await.expect("the admin answers");
        assert_eq!(answer.status, 403);
    }
@TITLE_TEST@}
"##;

/// With `superuser`: who made a write, as the journal and the history name
/// them. Without it every audited write would read "nobody signed in".
const WHO_LABEL_STAFF: &str =
    "    // Who made a write, as the change history names them: the member of
    // staff's address, or their account id when they have none.
    config = config.user_label(|principal| {
        principal.downcast::<brocanth_auth::Staff>().map(|staff| {
            let account = staff.account();
            account
                .email
                .as_ref()
                .map_or_else(|| account.id.to_string(), |email| email.to_string())
        })
    });
";

/// How `screen` asks who is asking, without `superuser`.
const WHO: &str = "            let who = principal(ctx);\n";

/// With `superuser`: the signed-in member of staff, read from the session.
const WHO_STAFF: &str = "            let staff = crate::plugins::superuser::staff(ctx).await?;\n\
     \x20           let who = principal(staff.as_ref());\n";

/// `principal`, without `superuser`.
const PRINCIPAL: &str = r#"/// Who is asking, as the admin's policy sees it.
///
/// Anonymous until this reads your user off the request. When a plugin
/// publishes one, this is one line:
///
/// ```ignore
/// ctx.provided::<CurrentUser, _>()
///     .map_or_else(Principal::anonymous, |user| Principal::new(user))
/// ```
fn principal(_ctx: &Ctx) -> Principal<'_> {
    Principal::anonymous()
}
"#;

/// `principal`, with `superuser`.
const PRINCIPAL_STAFF: &str = r#"/// Who is asking, as the admin's policy sees it: the signed-in member of
/// staff, or anonymous.
///
/// `StaffPolicy` reads it, behind `integrate.admin` in
/// `src/modules/superuser.rs`. A policy of your own can read it too:
/// `principal.downcast::<brocanth_auth::Staff>()`.
fn principal(staff: Option<&brocanth_auth::Staff>) -> Principal<'_> {
    match staff {
        Some(staff) => Principal::new(staff),
        None => Principal::anonymous(),
    }
}
"#;

/// The `AGENTS.md` section.
const AGENTS: &str = "\n\
    ## The admin\n\
    \n\
    `src/plugins/admin/mod.rs` mounts the backoffice at `mount_at` in\n\
    `src/modules/admin.rs` (`/admin` by default). It ships\n\
    locked: the policy is `DenyAll` and `principal` returns an anonymous\n\
    principal, so every screen answers 403. Do not open it with\n\
    `AllowAllUnsafeForDevelopment` outside a test.\n\
    \n\
    A model reaches the admin through `AdminConfig::resource(..)`: a\n\
    `brocanth_admin::AdminResource` with a `brocanth_policy::Policy` over\n\
    the model's rows. A model with no resource answers 403. Never filter\n\
    rows after a read; the row policy goes into the query.\n";

/// The admin's page with the CSRF field in every form that posts.
/// Written only when `middleware-csrf` is on.
const STAMPED_FN: &str = r#"/// The page with the CSRF token in every form that posts.
///
/// The admin renders its own forms and does not know the token, so the
/// field goes in here. Without a token on the request -- a test that built
/// the context by hand -- the page goes out unchanged.
fn stamped(ctx: &Ctx, html: String) -> String {
    match ctx.hooked::<brocanth_middleware::CsrfToken>() {
        Some(token) => token.stamp_forms(&html),
        None => html,
    }
}

"#;

/// The form a POST sent, urlencoded only.
const SUBMISSION: &str = r#"
/// The form a POST sent. Anything that is not urlencoded is an empty form,
/// so the screen shows its errors and writes nothing.
fn submission(ctx: &Ctx) -> Submission {
    let urlencoded = ctx
        .content_type()
        .is_some_and(|t| t.starts_with("application/x-www-form-urlencoded"));
    match ctx.body_text() {
        Some(body) if urlencoded => Submission::from_urlencoded(body),
        _ => Submission::new(),
    }
}
"#;

/// With `attachments`: a multipart form too, with its files, for a file
/// widget under a record.
const SUBMISSION_FILES: &str = r#"
/// The form a POST sent: urlencoded, or multipart with its files for a
/// file widget (`brocanth_admin_model::attachments`). Anything else is an
/// empty form, so the screen shows its errors and writes nothing.
fn submission(ctx: &Ctx) -> Submission {
    let kind = ctx.content_type().unwrap_or_default();
    if kind.starts_with("application/x-www-form-urlencoded") {
        return ctx
            .body_text()
            .map(Submission::from_urlencoded)
            .unwrap_or_default();
    }
    let boundary = kind
        .strip_prefix("multipart/form-data")
        .and_then(|rest| {
            rest.split(';')
                .find_map(|p| p.trim().strip_prefix("boundary="))
        })
        .map(|b| b.trim_matches('"'));
    let Some(Ok(form)) = boundary.map(|b| brocanth_input::Multipart::parse(&ctx.body, b)) else {
        return Submission::new();
    };
    let mut submission = Submission::from_pairs(form.fields().iter().cloned());
    for file in form.files() {
        submission = submission.with_file(brocanth_admin::SubmittedFile {
            name: file.name().to_string(),
            filename: file.filename().unwrap_or_default().to_string(),
            declared_type: file.declared_type().unwrap_or_default().to_string(),
            bytes: file.bytes().to_vec(),
        });
    }
    submission
}
"#;
