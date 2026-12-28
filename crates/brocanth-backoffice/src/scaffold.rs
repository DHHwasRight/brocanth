//! `backoffice` -- what `brocanth create` writes when somebody asks for
//! the admin as a service of its own (docs/backoffice.md §7).
//!
//! Four things, and each is one line or one file:
//!
//! * `src/bin/backoffice.rs`, a second binary that runs the application
//!   itself and serves only the admin's mount. It compiles the
//!   application's own modules (`Scaffold::app_binary`), so it links the
//!   same models, policies and plugins: one code path, two binaries.
//! * `src/plugins/backoffice/mod.rs`: the `[backoffice]` settings (`addr`,
//!   `embedded`, and the wire's: `wire`, `data_url`, `service_secret`,
//!   `tx_timeout_secs`, `tx_max`), a plugin that checks them at start, the
//!   server wrap that keeps each binary to its own paths and serves the
//!   wire when `wire` is on, and `contract`, which puts the admin's data
//!   source on the tab data contract: in this process, or over the wire
//!   in the backoffice binary when `data_url` is set
//!   (docs/backoffice.md §7.5). The second binary builds its application
//!   with `Role::Backoffice` in the services (`app::serve_with`), and the
//!   plugin reads the role from there: no process-wide state says which
//!   binary this is.
//! * One line in `plugins::admin_panels`, a generated file:
//!   `config.data_through(crate::plugins::backoffice::contract)`. So an
//!   admin file written before this module needs no edit.
//! * A `mise` task, `backoffice`, and a section in `AGENTS.md`.
//!
//! Compiled only under the `scaffold` feature, which is off.

use brocanth_scaffold::snippet::{configurable, redact_secrets, settings_derive};
use brocanth_scaffold::{
    AgentsSection, Category, ConfigSource, Contribution, Dep, Manifest, Module, Project, Scaffold,
    Setting, Slot, Upgrade,
};

/// The backoffice as a second service, as a choice on the `brocanth
/// create` menu. Named for what it adds to the admin, because the admin's
/// own module is `brocanth_admin::scaffold::Backoffice`.
pub struct BackofficeService;

/// Where the second binary listens when nothing says else.
pub const DEFAULT_ADDR: &str = "127.0.0.1:3001";

/// Where a browser reaches the backoffice binary in development, with
/// `backoffice-standalone`: `[backoffice] office_url` in the application's
/// development file, the origin of [`DEFAULT_ADDR`].
pub const DEFAULT_OFFICE_URL: &str = "http://127.0.0.1:3001";

/// The secret both development files sign the wire with, with
/// `backoffice-standalone`. In git, so for development only: a deploy gives
/// both binaries a secret of its own.
pub const DEVELOPMENT_SECRET: &str = "development only: never the secret of a deployed wire";

/// The environment `mise run backoffice` runs the standalone binary in,
/// with `backoffice-standalone`: `config/backoffice.toml`. The development
/// file holds `[db] url`, a secret the binary refuses (docs/backoffice.md
/// §8.9.10, answer 3).
pub const DEVELOPMENT_ENV: &str = "backoffice";

impl Module for BackofficeService {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "backoffice",
            "the admin as a service of its own: a second binary that serves only the admin",
        )
        .contributes::<AgentsSection>(
            Contribution::new("backoffice", "how the second binary serves the admin"),
            true,
        )
        // 2: the plugin's test lists the admin with a query string, as
        // `Admin::list` takes one since the admin's list is a table
        // (docs/tanstack.md §21).
        .revision(2)
        .upgrade(Upgrade::to(
            2,
            "the plugin's test lists the admin with a query string: `Admin::list` takes one, and `ListQuery` is gone",
        ))
        // The server wrap and the admin's data line; the mise task.
        .category(Category::Middleware)
        .category(Category::External)
        .asked_in(
            "doors",
            "The admin as a service of its own: a second binary that serves only the admin",
        )
        .needs(
            "admin",
            "it serves the admin from a second binary, so there is nothing to serve without it",
        )
        // Inside the observer's wrap, so the probes still answer in the
        // backoffice binary and every refused request is still logged.
        .after("observability")
        .adapts_to(
            "superuser",
            "the claim each call carries holds the signed-in member of staff's grants",
        )
        .adapts_to(
            "admin-model",
            "the wire serves the admin's own source (`plugins::admin::source`), as the staff member's database identity with `rls` and `policy`",
        )
        .adapts_to(
            "backoffice-standalone",
            "the second binary runs no plugin of the application, and the admin keeps only the tabs that cross the wire",
        )
        .krate(
            Dep::brocanth("brocanth-backoffice").feature_with("backoffice-standalone", "standalone"),
        )
        .absent(
            "brocanth-backoffice",
            "no second binary; the admin is served by the application alone and reads its rows directly",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        s.file("src/plugins/backoffice/mod.rs", plugin_rs(project));
        // One binary, in one of two forms: the linked one runs the
        // application; the standalone one runs none of its plugins
        // (docs/backoffice.md §8.9).
        let standalone = project.has("backoffice-standalone");
        let bin = if standalone {
            STANDALONE_BIN_RS
        } else {
            BIN_RS
        };
        s.app_binary("backoffice", "src/bin/backoffice.rs", bin);
        s.at(Slot::PluginsMod).line("pub mod backoffice;");
        configurable(s, project, "backoffice", "Backoffice", settings(standalone));
        s.at(Slot::ServerWrap).line("backoffice::Door");
        let mut data_through = DATA_THROUGH.to_string();
        if standalone {
            data_through.push_str(REMOTE_TABS_ONLY);
        }
        s.at(Slot::AdminPanels).block(data_through);
        // The standalone binary's task is its module's: it runs in an
        // environment of its own.
        if !standalone {
            s.at(Slot::MiseTasks).block(MISE_TASK.to_string());
        }
        s.at(Slot::AgentsSections).block(AGENTS.to_string());
    }
}

/// The `[backoffice]` section. With `backoffice-standalone`, the
/// development file serves the wire with [`DEVELOPMENT_SECRET`], so `mise
/// run backoffice` works beside `mise run serve`; the plugin's defaults do
/// not change. Without it, `wire` is written commented out: a key the two
/// forms write with two values would stay as it was through `brocanth add`
/// and `remove`, which never overwrite a key.
fn settings(standalone: bool) -> Vec<Setting> {
    let wire = Setting::bool(
        "wire",
        standalone,
        "Serve the admin's rows to the backoffice binary over HTTP, at /_backoffice/wire. Needs service_secret.",
    )
    .note("Read by the application binary. The backoffice binary never serves it.");
    let secret = Setting::text(
        "service_secret",
        if standalone { DEVELOPMENT_SECRET } else { "" },
        "The secret both binaries sign the wire with: 32 bytes or more, such as `openssl rand -hex 32`.",
    )
    .optional()
    .secret();
    let office = Setting::text(
        "office_url",
        if standalone { DEFAULT_OFFICE_URL } else { "" },
        "Where a browser reaches the backoffice binary: an origin, such as http://127.0.0.1:3001. After a sign-in from its 403 page, the application sends the browser back there, and to no other origin.",
    )
    .optional()
    .note("Read by the application binary. Empty: the browser goes back to the page on the application's own host, which serves both behind one proxy.");
    let (wire, secret, office) = if standalone {
        (wire, secret.uncommented(), office.uncommented())
    } else {
        (wire.commented(), secret, office)
    };
    vec![
        Setting::text(
            "addr",
            DEFAULT_ADDR,
            "Where `src/bin/backoffice.rs` listens: an address and a port.",
        ),
        Setting::bool(
            "embedded",
            true,
            "Serve the admin from the application binary too. False when the backoffice runs as its own service.",
        ),
        wire,
        Setting::text(
            "data_url",
            "",
            "Where the backoffice binary reads the admin's rows: the application's URL, such as http://127.0.0.1:3000. Needs service_secret.",
        )
        .optional()
        .note("Read by src/bin/backoffice.rs only. Empty: it reads them itself, as the application does."),
        Setting::text(
            "app_url",
            "",
            "Where a browser reaches the application, for the backoffice's sign-in link: an origin, such as http://127.0.0.1:3000.",
        )
        .optional()
        .note("Read by src/bin/backoffice.rs only. Empty: the link stays on the backoffice's own host, which serves both behind one proxy."),
        office,
        secret,
        Setting::integer(
            "tx_timeout_secs",
            30,
            "Seconds the application keeps an idle transaction of the wire before it rolls it back.",
        ),
        Setting::integer(
            "tx_max",
            32,
            "The most transactions the application holds open for the wire at once.",
        ),
        Setting::text(
            "wire_addr",
            "",
            "Serve the wire on a listener of its own, such as 0.0.0.0:3002, and not on the public one.",
        )
        .optional()
        .note("Read by the application binary with wire on. Empty: the wire answers on the public listener."),
        Setting::integer(
            "staff_ttl_secs",
            5,
            "Seconds each binary keeps a member of staff the wire resolved. 0 asks the application each time.",
        ),
    ]
}

/// The line in `plugins::admin_panels`.
const DATA_THROUGH: &str =
    "    // The admin reads and writes its rows through the backoffice's tab data
    // contract, in this binary and in `src/bin/backoffice.rs`. Each call
    // carries the staff member's claim (docs/backoffice.md §7.1).
    config = config.data_through(crate::plugins::backoffice::contract);
    // In `src/bin/backoffice.rs` with `data_url` set, each tab that has a
    // data contract reads it over the wire too (docs/backoffice.md §7.6).
    if let Some(wire) = crate::plugins::backoffice::panel_wire() {
        config = config.panels_through(wire);
    }
    // There, the application records each write the admin makes, and
    // names its author (docs/backoffice.md §8, S10).
    if let Some(journal) = crate::plugins::backoffice::remote_journal() {
        config = config.journal_through(journal);
    }
";

/// The line in `plugins::admin_panels` with `backoffice-standalone`: the
/// standalone binary runs no plugin, so a tab with no data contract would
/// read state that is not there (docs/backoffice.md §8.9, S20).
const REMOTE_TABS_ONLY: &str =
    "    // `src/bin/backoffice.rs` builds the admin with its own client of the
    // wire: the rows, the tabs and the journal go through it
    // (`plugins::backoffice_standalone`). It runs no plugin, so it keeps only
    // the tabs that cross the wire, and logs a line for each one it leaves
    // out. Its \"Log out\" posts to the binary's door, which drops the card it
    // keeps and sends the browser on to the application's sign-out. The
    // application binary has no wire, and there both do nothing
    // (docs/backoffice.md §8.9, S20).
    if let Some(client) = brocanth_backoffice::standalone::building_client() {
        let rows = client.clone();
        config = config
            .data_through(move |_| {
                brocanth_backoffice::Contracted::over(rows.clone().shared()).shared()
            })
            .panels_through(client.panels())
            .journal_through(client.journal())
            .log_out(brocanth_backoffice::standalone::log_out_path(
                crate::modules::admin::MODULE.mount_at,
            ));
    }
    config = config.remote_tabs_only();
";

const MISE_TASK: &str = r#"[tasks.backoffice]
description = "the admin alone, as its own service, at [backoffice] addr"
run = "cargo run --bin backoffice"
"#;

const AGENTS: &str = "\n\
    ## The backoffice binary\n\
    \n\
    `src/bin/backoffice.rs` runs this application and serves only the admin,\n\
    at `[backoffice] addr` (`mise run backoffice`). The application binary\n\
    serves the admin too while `[backoffice] embedded` is true; set it false\n\
    when the backoffice runs as its own service. Both binaries take the same\n\
    flags and the same config file.\n\
    \n\
    Which binary an application serves as is a value, not a global: the\n\
    second binary builds it with `plugins::backoffice::given()`\n\
    (`app::serve_with`), and the `backoffice` plugin reads the `Role` from\n\
    the services in `register`. A test builds either with\n\
    `app::build_with`.\n\
    \n\
    The admin reads its rows through the tab data contract\n\
    (`brocanth_backoffice::TabData`), so a call carries the staff member's\n\
    `Claim`. An identity function of the admin's data source reads the\n\
    `Claim` (`principal.downcast::<brocanth_backoffice::Claim>()`), not the\n\
    session type. Do not reach application state from a tab by any other\n\
    path: a tab must be able to move to the backoffice service.\n\
    \n\
    Over the wire (`data_url` set), a call carries the session cookie and\n\
    no claim: the application resolves the member of staff, builds the\n\
    claim with `claim`, and refuses any row scope its own copy of the\n\
    admin's rules would not write (`plugins::admin::configured`). Deploy\n\
    both binaries from one build: the backoffice compares the admin's\n\
    fingerprint at start (docs/backoffice.md §8).\n";

/// `src/bin/backoffice.rs`. The generator writes the application's `mod`
/// lines on the [`brocanth_scaffold::APP_MODS`] line, each with its
/// `#[path]`.
const BIN_RS: &str = concat!(
    r#"//! The backoffice as a service of its own: this application, serving only
//! the admin at `mount_at` in `src/modules/admin.rs` (docs/backoffice.md
//! §7.2).
//!
//! ```text
//! cargo run --bin backoffice                                  # at [backoffice] addr
//! cargo run --bin backoffice -- --backoffice.addr=0.0.0.0:3001
//! ```
//!
//! It compiles the application's own modules, below, so it links the same
//! models, policies and plugins, and opens the same pool. Run the
//! application with `--backoffice.embedded=false` to serve the admin from
//! here alone.

// The application's modules, compiled a second time. Some of what they
// hold serves only the application binary.
#![allow(dead_code)]

"#,
    "// @app-mods@",
    r#"

use std::process::ExitCode;

fn main() -> ExitCode {
    let served = plugins::read_line().and_then(|helped| {
        if helped {
            Ok(())
        } else {
            plugins::backoffice::serve()
        }
    });
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            plugins::say!(error, "error: {message}");
            ExitCode::FAILURE
        }
    }
}
"#
);

/// `src/bin/backoffice.rs` with `backoffice-standalone`: the application's
/// modules compiled and none of its plugins run (docs/backoffice.md §8.9).
const STANDALONE_BIN_RS: &str = concat!(
    r#"//! The backoffice as a service of its own, standalone: the admin at
//! `mount_at` in `src/modules/admin.rs`, and no plugin of this application
//! (docs/backoffice.md §8.9).
//!
//! ```text
//! cargo run --bin backoffice -- --backoffice.data_url=http://127.0.0.1:3002 \
//!     --backoffice.service_secret_file=PATH
//! ```
//!
//! It compiles the application's own modules, below, and calls none of its
//! plugins: no pool, no session store, no secret of the application. Every
//! row, tab and member of staff comes over the signed wire, which the
//! application serves with `--backoffice.wire=true`. It reads only
//! `[admin]`, `[backoffice]`, `[csrf]` and `[server]`, and refuses a flag or
//! a variable of any other section. See `plugins::backoffice_standalone`.

// The application's modules, compiled a second time. Most of what they
// hold serves only the application binary.
#![allow(dead_code)]

"#,
    "// @app-mods@",
    r#"

use std::process::ExitCode;

fn main() -> ExitCode {
    let served = plugins::backoffice_standalone::read_line().and_then(|helped| {
        if helped {
            Ok(())
        } else {
            plugins::backoffice_standalone::serve()
        }
    });
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            plugins::say!(error, "error: {message}");
            ExitCode::FAILURE
        }
    }
}
"#
);

/// The standalone backoffice binary, as a choice inside `backoffice`
/// (docs/backoffice.md §8.9): the second binary compiles the application's
/// modules and runs none of its plugins. It holds no database URL, no
/// session store and no secret of the application; every row, every tab and
/// every member of staff crosses the signed wire.
///
/// It writes `src/plugins/backoffice_standalone/mod.rs` (the door, the
/// CSRF hook, the context filled by hand, the serve loop, and the generated
/// test). `backoffice` writes the standalone `src/bin/backoffice.rs` and the
/// `remote_tabs_only` line; `superuser` returns the member of staff the
/// application resolved first (S19).
pub struct BackofficeStandalone;

impl Module for BackofficeStandalone {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "backoffice-standalone",
            "the backoffice binary with no plugin of the application: no pool, no session store; rows and staff over the signed wire",
        )
        .contributes::<AgentsSection>(
            Contribution::new(
                "backoffice-standalone",
                "what the standalone backoffice binary holds, and how it starts",
            ),
            true,
        )
        .category(Category::Middleware)
        .category(Category::External)
        .asked_in(
            "doors",
            "The backoffice binary with no plugin of the application: no database URL, rows and staff over the wire",
        )
        .part_of_but_off("backoffice")
        .because("it is the other form of the backoffice's second binary")
        .needs(
            "superuser",
            "the binary asks the application who a session is; without staff every screen is 403 and there is nothing to serve",
        )
        .needs(
            "middleware-csrf",
            "the binary runs the CSRF hook itself, so a form the admin hands out is checked where it posts",
        )
        .uses::<ConfigSource>(
            "`mise run backoffice` runs the binary in an environment of its own, config/backoffice.toml, which holds none of the application's secrets",
        )
        .adapts_to(
            "admin-model",
            "the generated test serves the admin's own source (`plugins::admin::source`)",
        )
        .adapts_to(
            "db",
            "the generated test signs a member of staff in over a schema of its own when BROCANTH_TEST_DATABASE_URL is set",
        )
        .adapts_to(
            "roles",
            "the generated test reads the roles tab through the binary",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let file = project.provider::<ConfigSource>().is_some();
        s.file(
            "src/plugins/backoffice_standalone/mod.rs",
            standalone_rs(project, file),
        );
        // In development the binary reads a file of its own: the
        // application's holds `[db] url`, which it refuses.
        if file {
            let env = format!("{}_ENV", project.ident().to_uppercase());
            s.file(
                format!("config/{DEVELOPMENT_ENV}.toml"),
                DEVELOPMENT_TOML
                    .replace("@ENV@", &env)
                    .replace("@ADDR@", DEFAULT_ADDR)
                    .replace("@SECRET@", DEVELOPMENT_SECRET),
            );
            s.at(Slot::MiseTasks).block(
                STANDALONE_MISE_TASK
                    .replace("@ENV@", &env)
                    .replace("@NAME@", DEVELOPMENT_ENV),
            );
        } else {
            s.at(Slot::MiseTasks).block(MISE_TASK.to_string());
        }
        s.at(Slot::PluginsMod)
            .line("pub mod backoffice_standalone;");
        s.at(Slot::AgentsSections)
            .block(STANDALONE_AGENTS.to_string());
    }
}

/// `src/plugins/backoffice_standalone/mod.rs`.
fn standalone_rs(project: &Project, file: bool) -> String {
    let source = if project.has("admin-model") {
        "crate::plugins::admin::source(ctx.provided::<brocanth_model::Orm, _>())"
    } else {
        "Arc::new(brocanth_admin::Fixture::new())"
    };
    let database = if project.has("db") {
        let (roles, doc) = if project.has("roles") {
            (STANDALONE_ROLES, " and its roles tab")
        } else {
            ("", "")
        };
        STANDALONE_DATABASE_RS
            .replace("@ROLES@", roles)
            .replace("@ROLES_DOC@", doc)
    } else {
        String::new()
    };
    let development = if file { STANDALONE_DEVELOPMENT_RS } else { "" };
    STANDALONE_RS
        .replace("@SOURCE@", source)
        .replace("@DEVELOPMENT_TEST@", development)
        .replace("@DATABASE_TEST@", &database)
}

/// The plugin file of `backoffice-standalone`, with its generated test.
const STANDALONE_RS: &str = include_str!("../templates/standalone.rs");

/// The generated test of `mise run backoffice` in development, with a
/// config file.
const STANDALONE_DEVELOPMENT_RS: &str = include_str!("../templates/standalone_development.rs");

/// The standalone binary's mise task, with a config file: the environment
/// of its own.
const STANDALONE_MISE_TASK: &str = r#"[tasks.backoffice]
description = "the admin alone, as its own service, at [backoffice] addr, over the wire of `mise run serve`"
# config/@NAME@.toml, and not config/development.toml: that file holds
# `[db] url`, and this binary holds no secret of the application.
env = { @ENV@ = "@NAME@" }
run = "cargo run --bin backoffice"
"#;

/// `config/backoffice.toml`, the development file of the standalone binary.
const DEVELOPMENT_TOML: &str = r#"# The standalone backoffice binary in development.
# `mise run backoffice` sets $@ENV@ to `backoffice`, so
# `src/bin/backoffice.rs` reads this file and not config/development.toml.
#
# The binary reads only [admin], [backoffice], [csrf] and [server]. It
# refuses a secret of any other section, and config/development.toml holds
# `[db] url`. A section this file leaves out takes its defaults: copy one
# from config/development.toml to change it here.

[backoffice]
# Where this binary listens.
addr = "@ADDR@"
# The application of `mise run serve`, which serves the wire in development.
data_url = "http://127.0.0.1:3000"
# Where the 403 page sends a browser to sign in: the same application, on its
# own port. Open the backoffice at 127.0.0.1 too, so the session cookie that
# the application sets reaches it.
app_url = "http://127.0.0.1:3000"
# The secret config/development.toml serves the wire with. Development only:
# a deploy gives both binaries a secret of its own, with
# --backoffice.service_secret_file.
service_secret = "@SECRET@"
"#;

/// The generated test's database half, with `db`.
const STANDALONE_DATABASE_RS: &str = include_str!("../templates/standalone_database.rs");

/// The database half's read of the roles tab, with `roles`.
const STANDALONE_ROLES: &str =
    "        let roles = get(&office, &format!(\"{at}/roles\"), Some(&cookie)).await;
        assert_eq!(roles.status, 200, \"{}\", body(&roles));
";

const STANDALONE_AGENTS: &str = "\n\
    ## The standalone backoffice binary\n\
    \n\
    `src/bin/backoffice.rs` compiles this application's modules and runs\n\
    none of its plugins (`plugins::backoffice_standalone`). It holds no\n\
    database URL, no session store and no secret of the application: every\n\
    row, tab and member of staff crosses the signed wire, which the\n\
    application serves with `--backoffice.wire=true`. Run it with\n\
    `--backoffice.data_url` and `--backoffice.service_secret_file`.\n\
    \n\
    It reads only `[admin]`, `[backoffice]`, `[csrf]` and `[server]`. A flag\n\
    or a variable of any other section stops it, and so does a secret of\n\
    another section in its config file (a `[db] url`): give it an\n\
    environment whose file holds no such secret. `mise run backoffice` runs\n\
    it in `<APP>_ENV=backoffice`, which reads `config/backoffice.toml`, beside\n\
    `mise run serve`, whose development file serves the wire with the same\n\
    development secret. `--settings` shows what it reads.\n\
    \n\
    Staff sign in on the application; the backoffice's 403 page links there,\n\
    at `[backoffice] app_url` when the application is on another origin.\n\
    Its \"Log out\" drops the member of staff it keeps and posts on to the\n\
    application's sign-out.\n\
    A tab with no data contract is left out of its admin, with a `help:`\n\
    line. An admin line that reads application state (`ctx.db()`, a plugin's\n\
    item) builds and then fails there with a 500: read through the tab data\n\
    contract instead.\n";

/// `claim`, without `superuser`: the principal's claim, with no grant.
const CLAIM: &str = r#"/// Who a call is for, as the contract carries it. Anonymous, or somebody
/// with no grant: there is no staff type to read the grants from. With
/// `superuser`, this reads `brocanth_auth::Staff`.
fn claim(principal: &Principal<'_>) -> Claim {
    Claim::from_principal(principal)
}
"#;

/// `claim`, with `superuser`: the signed-in member of staff and their
/// grants.
const CLAIM_STAFF: &str = r#"/// Who a call is for, as the contract carries it: the signed-in member of
/// staff, whether they are a superuser, and their permission strings
/// (`post.edit`, `jobs.read`).
fn claim(principal: &Principal<'_>) -> Claim {
    match principal.downcast::<brocanth_auth::Staff>() {
        Some(staff) => Claim::staff(
            staff.account().id.to_string(),
            staff.is_superuser(),
            staff.permissions().iter().cloned(),
        ),
        None => Claim::from_principal(principal),
    }
}
"#;

/// `principals` and `sign_in`, without `superuser`: the wire knows nobody.
const PRINCIPALS: &str = r#"/// Who a session of the wire is: nobody. There is no staff type to read
/// (docs/backoffice.md §8, S4). With `superuser`, this reads the session
/// as `superuser::staff` does.
fn principals(_ctx: &Ctx) -> Arc<dyn brocanth_backoffice::wire::Principals> {
    Arc::new(brocanth_backoffice::wire::Nobody)
}

/// Where staff sign in: this application has no session cookie.
fn sign_in(_ctx: &Ctx) -> brocanth_backoffice::wire::SignIn {
    brocanth_backoffice::wire::SignIn::default()
}
"#;

/// `principals` and `sign_in`, with `superuser`: the member of staff behind
/// the session cookie of `auth`.
const PRINCIPALS_STAFF: &str = r#"/// Who a session of the wire is: the member of staff behind that session
/// cookie, by the rules `superuser::staff` reads one with (no session, a
/// dead one, a pre-login one, an impersonated one or an account that is not
/// staff is nobody), and the claim [`claim`] builds for them
/// (docs/backoffice.md §8, S4, S5).
fn principals(ctx: &Ctx) -> Arc<dyn brocanth_backoffice::wire::Principals> {
    let Some(auth) = ctx.provided::<crate::plugins::auth::Services, _>().cloned() else {
        return Arc::new(brocanth_backoffice::wire::Nobody);
    };
    brocanth_backoffice::wire::resolve_with(move |session| {
        let auth = auth.clone();
        Box::pin(async move {
            let header = format!("{}={session}", auth.sessions().config().cookie_name);
            let staff = brocanth_auth::Staff::from_cookie_header(&auth, &header)
                .await
                .map_err(|e| {
                    brocanth_backoffice::TabError::new(
                        brocanth_backoffice::ErrorKind::Backend,
                        format!("superuser: {e}"),
                        "check that the auth store answers",
                    )
                })?;
            Ok(staff.map(|staff| {
                let claim = claim(&Principal::new(&staff));
                brocanth_backoffice::wire::Resolved::new(card(&staff), claim, staff)
            }))
        })
    })
}

/// What the backoffice binary may see of a member of staff: no password
/// hash and no session record.
fn card(staff: &brocanth_auth::Staff) -> brocanth_backoffice::StaffCard {
    let account = staff.account();
    brocanth_backoffice::StaffCard {
        account: account.id.to_string(),
        email: account.email.as_ref().map(ToString::to_string),
        email_verified: account.email_verified,
        superuser: staff.is_superuser(),
        roles: staff.roles().to_vec(),
        permissions: staff.permissions().iter().cloned().collect(),
    }
}

/// Where staff sign in: the session cookie of `auth`, and the pages of
/// `auth-screens` (docs/backoffice.md §8, S11).
fn sign_in(ctx: &Ctx) -> brocanth_backoffice::wire::SignIn {
    let cookie = ctx
        .provided::<crate::plugins::auth::Services, _>()
        .map(|auth| auth.sessions().config().cookie_name.clone())
        .unwrap_or_default();
    brocanth_backoffice::wire::SignIn {
        cookie,
        ..brocanth_backoffice::wire::SignIn::default()
    }
}
"#;

/// The wire's data side without `admin-model`: the admin's in-memory
/// source.
const WIRE_SOURCE: &str = r#"/// The admin's data source, as the wire serves it (docs/backoffice.md
/// §7.5, W9). Keep it the same as the one `plugins::admin` builds.
fn wire_source(_ctx: &Ctx) -> SharedData {
    Arc::new(brocanth_admin::Fixture::new())
}
"#;

/// The wire's data side with `admin-model`: the admin's own source, from the
/// one function that makes it (docs/backoffice.md §8, S13).
const WIRE_SOURCE_ORM: &str = r#"/// The admin's data source, as the wire serves it: the one
/// `plugins::admin::source` makes, over the ORM this application opened
/// (docs/backoffice.md §8, S13).
fn wire_source(ctx: &Ctx) -> SharedData {
    crate::plugins::admin::source(ctx.provided::<brocanth_model::Orm, _>())
}
"#;

/// The wire's data side with `admin-model`, when the admin's file has no
/// `source`: the admin's models compiled a second time from the admin's
/// own file (docs/backoffice.md §7.5, W9). `brocanth add backoffice` keeps
/// it for an edited admin file (§8, S13).
const WIRE_SOURCE_COPY: &str = r#"/// The admin's models, compiled a second time from the admin's own file,
/// as `src/bin/backoffice.rs` compiles the application. The admin keeps its
/// own `mod models` private, so this is a second copy of one list, not a
/// second list (docs/backoffice.md §7.5, W9).
#[allow(clippy::duplicate_mod)]
#[path = "../admin/models.rs"]
mod models;

/// The admin's data source, as the wire serves it (docs/backoffice.md
/// §7.5, W9). Keep it the same as the one `plugins::admin` builds.
fn wire_source(ctx: &Ctx) -> SharedData {
    match ctx.provided::<brocanth_model::Orm, _>() {
        Some(orm) => {
            let models = models::Models::new(orm.connection().clone());
            Arc::new(models@AS_IDENTITY@)
        }
        None => Arc::new(brocanth_admin::Fixture::new()),
    }
}
"#;

/// `plugin`, the backoffice's plugin file as the generator writes it, with
/// the W9 copy of the admin's models in place of `plugins::admin::source`:
/// for an admin file somebody edited, which has no `source`
/// (docs/backoffice.md §8, S13). `identity`: the admin's source runs as the
/// staff member's database identity (`rls` and `policy`).
pub fn without_source_seam(plugin: &str, identity: bool) -> String {
    let copy = WIRE_SOURCE_COPY.replace(
        "@AS_IDENTITY@",
        if identity {
            ".as_identity(crate::plugins::rls::staff)"
        } else {
            ""
        },
    );
    plugin.replace(WIRE_SOURCE_ORM, &copy)
}

/// What `brocanth add` prints when it keeps that copy.
pub const SOURCE_SEAM_HELP: &str =
    "help: add `pub(crate) fn source(orm: Option<&brocanth_model::Orm>) -> SharedData` \
     to src/plugins/admin/mod.rs (copy it from a new project) and call it from `Later` and \
     `check_source`; then `wire_source` in src/plugins/backoffice/mod.rs can call it, and the \
     copy of models.rs there can go";

fn plugin_rs(project: &Project) -> String {
    let (derive, note) = settings_derive(project, "backoffice");
    let wire_source = if project.has("admin-model") {
        WIRE_SOURCE_ORM.to_string()
    } else {
        WIRE_SOURCE.to_string()
    };
    let file = PLUGIN_RS
        .replace("@WIRE_SOURCE@", &wire_source)
        .replace("@DERIVE@", &derive)
        .replace("@NOTE@", &note)
        .replace("@DEFAULT_ADDR@", DEFAULT_ADDR)
        .replace(
            "@CLAIM@",
            if project.has("superuser") {
                CLAIM_STAFF
            } else {
                CLAIM
            },
        )
        .replace(
            "@PRINCIPALS@",
            if project.has("superuser") {
                PRINCIPALS_STAFF
            } else {
                PRINCIPALS
            },
        );
    redact_secrets(&file, &settings(false))
}

const PLUGIN_RS: &str = r#"//! The backoffice as a service of its own (docs/backoffice.md §7).
//!
//! Written once by `brocanth create`. This file is yours.
//!
//! - [`contract`] puts the admin's data source on the tab data contract:
//!   `plugins::admin_panels` hands it to the admin. Each call carries the
//!   staff member's [`Claim`]. In `src/bin/backoffice.rs` with `data_url`
//!   set, the contract goes over HTTP to the application: each call carries
//!   the session cookie, and the application resolves the member of staff
//!   and checks the row scope itself (docs/backoffice.md §8).
//! - [`Backoffice`] checks `[backoffice]` at start, in both binaries.
//! - [`Door`] keeps each binary to its own paths: `src/bin/backoffice.rs`
//!   answers only the admin's mount, and this binary answers it only while
//!   `embedded` is true. With `wire` on, this binary also answers the
//!   backoffice binary's signed calls at `/_backoffice/wire`.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError, Services};
use brocanth::plugin_context::NoContext;
use brocanth_admin::panel::remote::PanelWire;
use brocanth_admin::policy::Principal;
use brocanth_admin::{AdminConfig, LateCells, SharedData};
use brocanth_backoffice::wire::{ServiceSecret, WireClient, WireListener, WireServer};
use brocanth_backoffice::{Claim, Contracted, Gate, InProcess, Role, SharedTabs};

use crate::pages::Ctx;
use crate::plugins::{Answer, Handler, ServerWrap};

/// Where the backoffice binary listens, and whether this binary serves the
/// admin too: `[backoffice]` in the config file, `$<APP>_BACKOFFICE__<KEY>`,
/// or `--backoffice.<key>`. Both binaries read it.
///
/// @NOTE@
@DERIVE@
pub struct Settings {
    /// Where `src/bin/backoffice.rs` listens: an address and a port.
    pub addr: String,
    /// Whether the application binary serves the admin at `mount_at` too.
    /// False when the backoffice runs as its own service.
    pub embedded: bool,
    /// Whether the application binary serves the admin's rows to the
    /// backoffice binary over HTTP, at `/_backoffice/wire`.
    pub wire: bool,
    /// Where the backoffice binary reads the admin's rows: the
    /// application's URL. `None`: it reads them itself.
    pub data_url: Option<String>,
    /// Where a browser reaches the application, for the backoffice's
    /// sign-in link: an origin. `None`: the backoffice's own host.
    pub app_url: Option<String>,
    /// Where a browser reaches the backoffice binary: an origin. After a
    /// sign-in from its 403 page, the application sends the browser back
    /// there, and to no other origin. `None`: this host.
    pub office_url: Option<String>,
    /// The secret both binaries sign the wire with. Only from a file, a
    /// variable or `--backoffice.service_secret_file`/`_env`.
    pub service_secret: Option<String>,
    /// Seconds the application keeps an idle transaction of the wire.
    pub tx_timeout_secs: u64,
    /// The most transactions the application holds open for the wire.
    pub tx_max: usize,
    /// Seconds each binary keeps a member of staff the wire resolved. 0
    /// asks the application each time.
    pub staff_ttl_secs: u64,
    /// Where the application serves the wire alone, on a listener of its
    /// own. `None`: on the public listener.
    pub wire_addr: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            addr: "@DEFAULT_ADDR@".to_string(),
            embedded: true,
            wire: false,
            data_url: None,
            app_url: None,
            office_url: None,
            service_secret: None,
            tx_timeout_secs: 30,
            tx_max: 32,
            staff_ttl_secs: 5,
            wire_addr: None,
        }
    }
}

/// What [`Door`] reads, from the checked settings.
struct Chosen {
    gate: Gate,
    /// The wire's secret and its limits, when this binary serves it.
    wire: Option<(ServiceSecret, Duration, usize)>,
    /// How long the wire keeps a member of staff it resolved.
    staff_ttl: Duration,
    /// Where the wire answers alone, when not on the public listener.
    wire_addr: Option<String>,
    /// The wire's own listener, once [`Door`] opened it: where it is
    /// bound, and what stops and drains it.
    wire_listener: Arc<OnceLock<WireListener>>,
    /// `[backoffice] office_url`, checked: where the application sends a
    /// browser back to the backoffice after a sign-in. Empty: this host.
    office_url: String,
}

/// Checks `[backoffice]` when the application is built, in both binaries,
/// so a bad address stops the start and not the first request.
pub struct Backoffice {
    settings: Settings,
}

impl Plugin for Backoffice {
    type Config = Settings;
    type Provides = NoContext;
    const NAME: &'static str = "backoffice";

    fn new(settings: Settings) -> Self {
        Self { settings }
    }

    fn register(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let settings = &self.settings;
        brocanth_backoffice::check_addr(&settings.addr).map_err(PluginError::new)?;
        // A missing or short secret, or a bad URL, stops the start in both
        // binaries (docs/backoffice.md §7.5, W3).
        let secret = brocanth_backoffice::wire::check_settings(
            settings.wire,
            settings.data_url.as_deref(),
            settings.service_secret.as_deref(),
            settings.tx_timeout_secs,
            settings.tx_max,
        )
        .map_err(PluginError::new)?;
        // The role the binary built this application with: see [`given`].
        // No role means the application binary.
        let role = lc.services().get::<Role>().copied().unwrap_or_default();
        let gate = Gate::new(
            role,
            crate::modules::admin::MODULE.mount_at,
            settings.embedded,
        );
        // Only the application serves the wire.
        let wire = match secret {
            Some(secret) if settings.wire && gate.role() == Role::App => Some((
                secret,
                Duration::from_secs(settings.tx_timeout_secs),
                settings.tx_max,
            )),
            _ => None,
        };
        let staff_ttl = Duration::from_secs(settings.staff_ttl_secs);
        // The wire's own listener (docs/backoffice.md §8, S17): an address
        // that is not one stops the start.
        let wire_addr = settings
            .wire_addr
            .clone()
            .filter(|addr| !addr.trim().is_empty());
        if let Some(addr) = &wire_addr {
            addr.parse::<std::net::SocketAddr>().map_err(|_| {
                PluginError::new(format!(
                    "`[backoffice] wire_addr` is {addr:?}, which is not an address and a port\n\
                     help: set it to where the wire listens alone, such as 0.0.0.0:3002, or \
                     leave it empty to serve the wire on the public listener"
                ))
            })?;
        }
        let office_url = brocanth_backoffice::check_origin(
            "office_url",
            settings.office_url.as_deref().unwrap_or_default(),
            "the backoffice",
            "http://127.0.0.1:3001",
        )
        .map_err(PluginError::new)?;
        lc.services_mut().insert(Chosen {
            gate,
            wire,
            staff_ttl,
            wire_addr,
            wire_listener: Arc::default(),
            office_url,
        });
        Ok(())
    }
}

/// The admin's data source, on the tab data contract: the admin's end
/// ([`Contracted`]) over the data side in this process ([`InProcess`]), or
/// over the application's wire in the backoffice binary with `data_url`
/// set (docs/backoffice.md §7.5, W8). `plugins::admin_panels` passes it to
/// `AdminConfig::data_through`.
pub fn contract(data: SharedData) -> SharedData {
    let tabs: SharedTabs = match wire_client() {
        Some(client) => client.shared(),
        None => Arc::new(InProcess::new(data)),
    };
    Contracted::over(tabs).claim(claim).shared()
}

/// The admin's tabs' end of the application's wire, in the backoffice
/// binary when `[backoffice] data_url` is set: each tab with a data
/// contract reads it over the wire, with the request's session on each
/// call (docs/backoffice.md §7.6, §8). `plugins::admin_panels` passes it to
/// `AdminConfig::panels_through`. `None` in the application binary.
pub fn panel_wire() -> Option<Arc<dyn PanelWire>> {
    wire_client().map(|client| client.panels())
}

/// The admin's journal in the backoffice binary when `[backoffice]
/// data_url` is set: the application records each write, and names its
/// author from the session (docs/backoffice.md §8, S10).
/// `plugins::admin_panels` passes it to `AdminConfig::journal_through`.
/// `None` in the application binary.
pub fn remote_journal() -> Option<Arc<dyn brocanth_admin::journal::Journal>> {
    wire_client().map(|client| client.journal() as Arc<dyn brocanth_admin::journal::Journal>)
}

/// The fingerprint of this build's admin: the package version, and the
/// model, resource and tab keys of the admin's configuration
/// (docs/backoffice.md §8, S7). The backoffice binary compares it with the
/// application's at start, so two builds never serve one admin.
pub fn fingerprint() -> String {
    let (config, _late) = crate::plugins::admin::configured(crate::modules::admin::MODULE.mount_at);
    brocanth_backoffice::wire::fingerprint(&config, env!("CARGO_PKG_VERSION"))
}

/// The client of the application's wire, in the backoffice binary when
/// `[backoffice] data_url` is set. Nothing is sent until the admin is
/// built, and a failure is the admin's start-time error.
///
/// The binary's name is compiled in: `contract` runs before any plugin
/// registers, so no service can say which binary this is. The
/// application binary ignores `data_url`, so one configuration serves both.
fn wire_client() -> Option<WireClient> {
    if option_env!("CARGO_BIN_NAME") != Some("backoffice") {
        return None;
    }
    let settings =
        crate::plugins::layers().and_then(|layers| crate::plugins::backoffice_settings(&layers));
    match settings {
        Ok(settings) => {
            let url = settings.data_url.filter(|url| !url.trim().is_empty())?;
            let client = WireClient::lazy(&url, settings.service_secret.as_deref())
                .expecting(fingerprint)
                .staff_ttl(Duration::from_secs(settings.staff_ttl_secs));
            Some(client)
        }
        Err(message) => Some(WireClient::failed(message)),
    }
}

@WIRE_SOURCE@
/// The context the wire's data side reads the plugins from: the plugins
/// `app` started.
fn wire_ctx(app: &crate::app::App) -> Ctx {
    Ctx::new(
        brocanth::routing::Verb::Post,
        brocanth_backoffice::wire::PATH,
        brocanth::routing::Params::empty(),
    )
    .with_plugins(app.core.context())
}

/// `server`, serving the data of every tab of the admin that has a data
/// contract (docs/backoffice.md §7.6). The tabs are built a second time
/// from `plugins::admin_panels`, the list the admin builds them from, and
/// read their handles from `ctx`.
fn serve_panels(server: WireServer, ctx: &Ctx) -> WireServer {
    let mut late = LateCells::new();
    let tabs = crate::plugins::admin_panels(AdminConfig::new(), &mut late);
    late.fill(ctx);
    tabs.panel_serves()
        .into_iter()
        .fold(server, |server, (tab, serve)| server.panel(tab, serve))
}

@CLAIM@
@PRINCIPALS@
/// Serves the admin alone, at `[backoffice] addr`. `src/bin/backoffice.rs`
/// calls it; the application binary does not.
#[allow(dead_code)]
pub fn serve() -> Result<(), String> {
    let settings = crate::plugins::backoffice_settings(&crate::plugins::layers()?)?;
    let addr = brocanth_backoffice::check_addr(&settings.addr)?;
    crate::app::serve_with(&addr.to_string(), given())
}

/// What [`serve`] builds the application with: [`Role::Backoffice`], which
/// [`Backoffice`] reads in `register`. A value on this application and not
/// process-wide state, so a test builds both roles in one process.
#[allow(dead_code)]
pub fn given() -> Services {
    let mut given = Services::new();
    given.insert(Role::Backoffice);
    given
}

/// A server wrap: a path this binary does not serve answers 404. With
/// `wire` on, the application answers the backoffice binary's signed calls
/// here, before the request hooks: a machine call needs no session.
pub struct Door;

/// What the plugin chose, from the application's services.
fn chosen(app: &crate::app::App) -> &Chosen {
    app.core
        .services()
        .get::<Chosen>()
        .expect("`backoffice` is registered in `register!`")
}

/// The wire this application serves, over its plugins' handles. `None`
/// when this binary does not serve it.
fn built_wire(app: &crate::app::App) -> Option<WireServer> {
    let chosen = chosen(app);
    let (secret, timeout, max) = chosen.wire.as_ref()?;
    let ctx = wire_ctx(app);
    // The admin's configuration, built a second time: its row rules check
    // each call's scope, and its label and journal record each write
    // (docs/backoffice.md §8, S8, S10).
    let (config, late) = crate::plugins::admin::configured(crate::modules::admin::MODULE.mount_at);
    late.fill(&ctx);
    let rows = WireServer::new(wire_source(&ctx), secret.clone())
        .holding(*timeout, *max)
        .principals(principals(&ctx))
        .rows(config.into_row_check())
        .fingerprint(fingerprint())
        .sign_in(sign_in(&ctx))
        .staff_ttl(chosen.staff_ttl);
    Some(serve_panels(rows, &ctx))
}

/// The answer at the return path: `303` to the backoffice's page, or `400`
/// when `to` is not a page of the backoffice.
fn returned(back: Option<String>) -> brocanth_server::Response {
    match back {
        Some(location) => brocanth_server::Response::text(303, "")
            .with_header("location", &location)
            .with_header("cache-control", "no-store"),
        None => brocanth_server::Response::text(
            400,
            "this address does not lead back to a page of the backoffice\n\
             help: open the backoffice and follow the sign-in link of its page",
        ),
    }
}

impl ServerWrap for Door {
    fn wrap(app: &Arc<crate::app::App>, next: Handler) -> Handler {
        let chosen = chosen(app);
        let gate = chosen.gate.clone();
        // With `wire_addr`, the wire answers on a listener of its own (see
        // `side_listeners`), and the public one does not serve it
        // (docs/backoffice.md §8, S17).
        let public_wire = chosen.wire_addr.is_none();
        // After a sign-in from the standalone binary's 403 page, back to
        // the backoffice's page at `office_url`, and nowhere else
        // (docs/backoffice.md §8.9.11, 17).
        let returning = (gate.role() == Role::App).then(|| gate.return_path());
        let office_url = chosen.office_url.clone();
        // Built by the first call, when the plugins have started and the
        // admin's source can be reached. This application's, not the
        // process's.
        let server: OnceLock<Option<WireServer>> = OnceLock::new();
        let wire_server = {
            let app = Arc::clone(app);
            move || server.get_or_init(|| built_wire(&app)).clone()
        };
        Arc::new(move |request: brocanth_server::Request| -> Answer {
            if public_wire && request.path == brocanth_backoffice::wire::PATH {
                if let Some(server) = wire_server() {
                    return Box::pin(async move { server.handle(request).await });
                }
            }
            if returning.as_deref() == Some(request.path.as_str()) {
                let back = gate.return_location(&office_url, &request.query);
                return Box::pin(async move { returned(back) });
            }
            if !gate.admits(&request.path) {
                return Box::pin(async { brocanth_server::Response::text(404, "Not Found") });
            }
            if gate.role() == Role::Backoffice {
                // Each wire call this request makes carries its session
                // cookie: the application decides who asks
                // (docs/backoffice.md §8, S5).
                let cookies = request.header("cookie").map(str::to_string);
                Box::pin(brocanth_backoffice::wire::with_cookies(
                    cookies,
                    next(request),
                ))
            } else {
                next(request)
            }
        })
    }

    /// The wire alone on `wire_addr` (docs/backoffice.md §8, S17), opened
    /// after the plugins started. Its handler holds the wire and not the
    /// application, so a stop finds the application free.
    fn side_listeners(
        app: &crate::app::App,
    ) -> impl std::future::Future<Output = Result<(), String>> {
        let chosen = chosen(app);
        let listener = Arc::clone(&chosen.wire_listener);
        let wire = chosen
            .wire_addr
            .clone()
            .and_then(|addr| built_wire(app).map(|server| (addr, server)));
        async move {
            let Some((addr, server)) = wire else {
                return Ok(());
            };
            let opened = server.listen(&addr).await?;
            let bound = opened.addr();
            crate::plugins::say!(info, "the backoffice wire listens on http://{bound}"; addr = %bound);
            let _ = listener.set(opened);
            Ok(())
        }
    }

    /// The wire's own listener closes before the public one, and the
    /// calls in flight on it answer before the stop goes on: each holds
    /// the plugins' handles, and the plugins stop after the public drain.
    /// The wait is bounded by `[server] shutdown_grace_secs`, the same
    /// budget as the rest of the stop (docs/backoffice.md §8, S17).
    fn before_stop(app: &crate::app::App) -> impl std::future::Future<Output = ()> {
        let listener = Arc::clone(&chosen(app).wire_listener);
        let budget = crate::plugins::shutdown_grace().unwrap_or(crate::app::SHUTDOWN_GRACE);
        async move {
            let Some(listener) = listener.get() else {
                return;
            };
            if let Err(why) = listener.drain(budget).await {
                crate::plugins::say!(warn, "{why}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use brocanth::routing::Verb;
    use brocanth_admin::policy::AllowAllUnsafeForDevelopment;
    use brocanth_admin::{Admin, AdminConfig, Fixture, LateCells, Principal};
    use brocanth_backoffice::{Gate, Role};

    /// The application binary serves the admin while it is embedded: the
    /// admin answers, locked, and so do the pages.
    #[tokio::test]
    async fn the_application_serves_the_admin_while_it_is_embedded() {
        let app = crate::app::build().expect("the application builds");
        let at = crate::modules::admin::MODULE.mount_at;
        let admin = crate::app::handle(&app, brocanth_server::Request::new(Verb::Get, at)).await;
        assert_eq!(admin.status, 403);
        // The gate lets a page through: whatever it answers, it is not
        // the gate's 404. A locale module may redirect it.
        let home = crate::app::handle(&app, brocanth_server::Request::new(Verb::Get, "/")).await;
        assert_ne!(home.status, 404);
    }

    /// Two applications in one process: one built as the backoffice binary
    /// builds it, one as the application binary does. Each keeps its own
    /// role, so no process-wide state decides it.
    #[tokio::test]
    async fn two_applications_in_one_process_serve_their_own_paths() {
        let backoffice = Arc::new(crate::app::build_with(super::given()).expect("it builds"));
        let app = Arc::new(crate::app::build().expect("the application builds"));
        let at = crate::modules::admin::MODULE.mount_at;

        assert_eq!(served(&backoffice, "/").await, 404);
        assert_eq!(served(&backoffice, at).await, 403);
        // Built second, and still the application: whatever the page
        // answers, it is not the gate's 404.
        assert_ne!(served(&app, "/").await, 404);
        assert_eq!(served(&app, at).await, 403);
    }

    /// The status `app` answers a GET of `path` with, through the server
    /// wraps, as `serve` answers it.
    async fn served(app: &Arc<crate::app::App>, path: &str) -> u16 {
        let handler = crate::plugins::wrap(app, {
            let app = Arc::clone(app);
            move |request| {
                let app = Arc::clone(&app);
                async move { crate::app::handle(&app, request).await }
            }
        });
        handler(brocanth_server::Request::new(Verb::Get, path))
            .await
            .status
    }

    /// The backoffice binary answers the admin's mount and nothing else;
    /// the application hands the mount over when it is not embedded.
    #[test]
    fn each_binary_answers_its_own_paths() {
        let at = crate::modules::admin::MODULE.mount_at;
        let backoffice = Gate::new(Role::Backoffice, at, true);
        assert!(backoffice.admits(at));
        assert!(!backoffice.admits("/"));
        let split = Gate::new(Role::App, at, false);
        assert!(!split.admits(at));
        assert!(split.admits("/"));
    }

    /// The admin reads its rows through the contract: the line in
    /// `plugins::admin_panels` maps its source.
    #[tokio::test]
    async fn the_admin_reads_its_rows_through_the_contract() {
        let mut late = LateCells::new();
        let config = crate::plugins::admin_panels(AdminConfig::new(), &mut late)
            .unscoped_rows_unsafe_for_development()
            .with_policy(AllowAllUnsafeForDevelopment);
        let admin = Admin::try_new(Arc::new(Fixture::blog()), config).expect("the admin builds");
        let page = admin
            .list(Principal::anonymous(), "post", "")
            .await
            .expect("a page");
        assert_eq!(page.status(), 200);
        assert!(page.html().is_some_and(|html| html.contains("Compilers")));
    }

    /// The default address passes the check the plugin runs at start.
    #[test]
    fn the_default_address_is_an_address() {
        let settings = super::Settings::default();
        assert!(brocanth_backoffice::check_addr(&settings.addr).is_ok());
    }

    /// The wire with no secret stops the start, with the flag to fix it.
    #[test]
    fn the_wire_without_a_secret_stops_the_start() {
        use brocanth::plugin_api::Plugin as _;
        let settings = super::Settings {
            wire: true,
            ..super::Settings::default()
        };
        let built = brocanth::plugin_app::AppBuilder::new()
            .plugin(super::Backoffice::new(settings))
            .build();
        let Err(error) = built else {
            panic!("the wire without a secret must not build");
        };
        let error = error.to_string();
        assert!(error.contains("service_secret_file"), "{error}");
    }

    /// A `wire_addr` that is not an address stops the start, with what to
    /// do (docs/backoffice.md §8, S17).
    #[test]
    fn a_wire_addr_that_is_not_an_address_stops_the_start() {
        use brocanth::plugin_api::Plugin as _;
        let settings = super::Settings {
            wire_addr: Some("not an address".to_string()),
            ..super::Settings::default()
        };
        let built = brocanth::plugin_app::AppBuilder::new()
            .plugin(super::Backoffice::new(settings))
            .build();
        let Err(error) = built else {
            panic!("a bad wire_addr must not build");
        };
        let error = error.to_string();
        assert!(error.contains("wire_addr"), "{error}");
        assert!(error.contains("help:"), "{error}");
    }

    /// Both binaries' halves in one test, with the wire on: the
    /// application serves the project's own source on a socket
    /// (`wire_source`), and the backoffice reads its registry, a list of
    /// each model and every tab that has a data contract through it
    /// (docs/backoffice.md §8, S14). A test application opens no database,
    /// so each list comes back as the source's error, with its `help:`
    /// line: the call path is real.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_admin_reads_its_rows_and_its_tabs_over_the_wire() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use brocanth_admin::{discover, Discovery, Submission};
        use brocanth_backoffice::wire::{Resolved, ServiceSecret, WireClient, WireServer};
        use brocanth_backoffice::{
            Call, Caller, Claim, Contracted, ErrorKind, Level, Op, Read, Scope, Search, StaffCard,
            TabData,
        };

        const SECRET: &str = "a-test-secret-of-thirty-two-bytes-or-more";
        let secret = || ServiceSecret::parse(SECRET).expect("long enough");
        // The application resolves every session to a superuser here, and
        // its admin scopes nothing.
        let superuser = |_: &str| {
            Some(Resolved::of_card(StaffCard {
                account: "1".into(),
                superuser: true,
                ..StaffCard::default()
            }))
        };

        // The application's half: the project's source on a socket,
        // counting calls.
        let app = crate::app::build().expect("the application builds");
        let ctx = super::wire_ctx(&app);
        let source = super::wire_source(&ctx);
        let rows = WireServer::new(Arc::clone(&source), secret())
            .principals(Arc::new(superuser))
            .rows(
                AdminConfig::new()
                    .unscoped_rows_unsafe_for_development()
                    .into_row_check(),
            );
        let server = super::serve_panels(rows, &ctx);
        let listening = brocanth_server::Server::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let base = format!("http://{}", listening.local_addr().expect("an address"));
        let stopper = listening.stopper();
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        tokio::spawn(listening.run(move |request| {
            counted.fetch_add(1, Ordering::SeqCst);
            let server = server.clone();
            async move { server.handle(request).await }
        }));

        // The backoffice's half, each call carrying one session. Its
        // registry is the project's source's.
        let client = WireClient::connect(&base, secret())
            .await
            .expect("it connects")
            .with_session("a-test-session");
        assert_eq!(client.registry(), source.registry());

        // A list of each of the project's models crosses, and comes back
        // as the source's error: no database is open.
        for model in discover(client.registry(), &Discovery::new()) {
            let call = Call {
                caller: Caller {
                    tab: model.key.clone(),
                    level: Level::Read,
                    claim: Claim::anonymous(),
                },
                op: Op::Read(Read::List {
                    model: model.key.clone(),
                    offset: 0,
                    limit: 10,
                    search: Search::default(),
                    sort: None,
                    filter: None,
                    scope: Scope::Unscoped,
                }),
            };
            let error = client.call(call).await.expect_err("no database");
            assert_eq!(error.kind, ErrorKind::Backend, "{error}");
            assert!(error.help.is_some(), "{error}");
        }

        // Each tab with a data contract: its page reads over the socket.
        // The plugins of a test application have not started, so a tab may
        // answer that its handle is not there yet: that answer crossed too.
        let tabs = client.clone();
        let mut late = LateCells::new();
        let config = crate::plugins::admin_panels(AdminConfig::new(), &mut late)
            .data_through(move |_| Contracted::over(tabs.clone().shared()).shared())
            .panels_through(client.panels())
            .unscoped_rows_unsafe_for_development()
            .with_policy(AllowAllUnsafeForDevelopment);
        let admin = Admin::try_new(Arc::new(Fixture::new()), config).expect("the admin builds");
        let served =
            crate::plugins::admin_panels(AdminConfig::new(), &mut LateCells::new()).panel_serves();
        for (tab, _) in served {
            let before = calls.load(Ordering::SeqCst);
            let path = format!("/admin/{tab}");
            let _ = admin
                .dispatch(
                    Principal::anonymous(),
                    "GET",
                    &path,
                    "",
                    &Submission::default(),
                )
                .await;
            assert!(
                calls.load(Ordering::SeqCst) > before,
                "{path} did not cross the wire"
            );
        }
        stopper.stop();
    }

    /// After a sign-in from the standalone binary's 403 page, the
    /// application sends the browser back to the backoffice's page at
    /// `office_url`, and refuses every other address with a `help:` line
    /// (docs/backoffice.md §8.9.11, 17).
    #[tokio::test]
    async fn the_return_after_a_sign_in_reaches_the_backoffice_and_nowhere_else() {
        let mut app = crate::app::build().expect("the application builds");
        let chosen = super::chosen(&app);
        let chosen = super::Chosen {
            gate: chosen.gate.clone(),
            wire: None,
            staff_ttl: chosen.staff_ttl,
            wire_addr: None,
            wire_listener: Arc::default(),
            office_url: "http://127.0.0.1:3001".to_string(),
        };
        let back = chosen.gate.return_path();
        app.core.services_mut().insert(chosen);
        let app = Arc::new(app);
        let handler = crate::plugins::wrap(&app, {
            let app = Arc::clone(&app);
            move |request| {
                let app = Arc::clone(&app);
                async move { crate::app::handle(&app, request).await }
            }
        });
        let ask = |query: String| {
            let mut request = brocanth_server::Request::new(Verb::Get, &back);
            request.query = query;
            handler(request)
        };
        let at = crate::modules::admin::MODULE.mount_at.trim_end_matches('/');

        let accepted = ask(format!("to={at}%2Fpost%3Fpage%3D2")).await;
        assert_eq!(accepted.status, 303);
        assert_eq!(
            accepted.header("location"),
            Some(format!("http://127.0.0.1:3001{at}/post?page=2").as_str())
        );
        for refused in [
            "to=https%3A%2F%2Fevil.example%2Fadmin".to_string(),
            "to=%2F%2Fevil.example".to_string(),
            format!("to=%2F%5Cevil.example{at}"),
            "next=%2Fadmin".to_string(),
        ] {
            let answer = ask(refused.clone()).await;
            assert_eq!(answer.status, 400, "{refused}");
            assert_eq!(answer.header("location"), None, "{refused}");
            let text =
                String::from_utf8_lossy(answer.body.bytes().expect("a whole body")).into_owned();
            assert!(text.contains("help: "), "{text}");
        }
    }

    /// With `wire_addr`, the wire stops with the public listener: the stop
    /// that closes one closes the other, and nothing of the wire still
    /// holds the application, so its plugins can stop and the process
    /// exits 0 (docs/backoffice.md §8, S17). The steps are `serve`'s.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_wire_listener_stops_with_the_public_one() {
        use brocanth_backoffice::wire::{ServiceSecret, WireClient};
        use std::time::{Duration, Instant};

        let secret = || {
            ServiceSecret::parse("a-test-secret-of-thirty-two-bytes-or-more").expect("long enough")
        };
        let mut app = crate::app::build().expect("the application builds");
        let chosen = super::chosen(&app);
        let chosen = super::Chosen {
            gate: chosen.gate.clone(),
            wire: Some((secret(), Duration::from_secs(30), 32)),
            staff_ttl: chosen.staff_ttl,
            wire_addr: Some("127.0.0.1:0".to_string()),
            wire_listener: Arc::default(),
            office_url: String::new(),
        };
        let listener = Arc::clone(&chosen.wire_listener);
        app.core.services_mut().insert(chosen);

        let listening = brocanth_server::Server::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let stopper = listening.stopper();
        crate::plugins::side_listeners(&app)
            .await
            .expect("the wire listens");
        let bound = listener.get().expect("the wire's listener is open").addr();
        let wire = format!("http://{bound}");
        let client = WireClient::connect(&wire, secret()).await;
        assert!(
            client.is_ok(),
            "the wire does not answer on its own listener"
        );
        drop(client);
        let app = Arc::new(app);
        let handler = crate::plugins::wrap(&app, {
            let app = Arc::clone(&app);
            move |request| {
                let app = Arc::clone(&app);
                async move { crate::app::handle(&app, request).await }
            }
        });
        let serving = tokio::spawn(listening.run(handler));

        crate::plugins::stop_accepting(&app, stopper).await;
        serving
            .await
            .expect("the listener task")
            .expect("it drained");
        // The wire's listener closed too. Its accept loop ends on its own
        // task, so this asks again for a while.
        let until = Instant::now() + Duration::from_secs(5);
        while std::net::TcpStream::connect(bound).is_ok() {
            assert!(
                Instant::now() < until,
                "the wire still listens after the stop"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // What `serve`'s `owned` waits for, with a budget of its own.
        let mut app = app;
        let owned = loop {
            match Arc::try_unwrap(app) {
                Ok(owned) => break Some(owned),
                Err(shared) if Instant::now() < until => {
                    app = shared;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(_) => break None,
            }
        };
        assert!(owned.is_some(), "the wire still holds the application");
    }

    /// The wire answers only while `[backoffice] wire` is on. Off, the
    /// default, its path is not served, and nothing signs an answer there.
    /// On, as the development file of `backoffice-standalone` has it, an
    /// unsigned call is refused.
    #[tokio::test]
    async fn the_wire_is_served_only_while_it_is_on() {
        let wire = crate::plugins::layers()
            .and_then(|layers| crate::plugins::backoffice_settings(&layers))
            .expect("[backoffice] parses")
            .wire;
        let app = Arc::new(crate::app::build().expect("the application builds"));
        let post = || brocanth_server::Request::new(Verb::Post, brocanth_backoffice::wire::PATH);
        let handler = crate::plugins::wrap(&app, {
            let app = Arc::clone(&app);
            move |request| {
                let app = Arc::clone(&app);
                async move { crate::app::handle(&app, request).await }
            }
        });
        let answer = handler(post()).await;
        if wire {
            assert_eq!(answer.status, 401);
            return;
        }
        // Off: whatever the pages answer, it is not the wire.
        assert_ne!(answer.status, 401);
        assert!(answer
            .header(brocanth_backoffice::wire::SIGNATURE_HEADER)
            .is_none());
    }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use brocanth_scaffold::APP_MODS;

    #[test]
    fn the_binary_holds_the_app_mods_line_once() {
        assert_eq!(
            BIN_RS
                .lines()
                .filter(|line| line.trim() == APP_MODS)
                .count(),
            1
        );
    }
}
