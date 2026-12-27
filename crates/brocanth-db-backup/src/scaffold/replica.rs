//! `db-embedded-replica` -- an archive-fed standby of the embedded
//! Postgres (`docs/embedded-postgres-operations.md` §4.1, phase 7).
//!
//! What a project gets:
//!
//! - `src/plugins/db_embedded_replica/mod.rs`: `[db_embedded_replica]`
//!   (`role`, `source`), the clone of a standby's first start, and a plugin
//!   that downloads each new WAL file of the chain while the cluster is a
//!   standby, with a readiness check that answers `standby`.
//! - A line in `register!` that clones an empty `dir` from the store
//!   before `db_embedded` starts the server.
//! - `db-promote` in `src/commands/`.
//! - A section in `AGENTS.md`.
//!
//! Compiled only under the `scaffold` feature, which is off.

use brocanth_scaffold::snippet::{configurable, settings_derive};
use brocanth_scaffold::{
    AgentsSection, Category, Contribution, Manifest, Module, Project, Scaffold, Setting, Slot,
};

/// A second instance that replays the primary's WAL from the store, and is
/// promoted by hand.
pub struct DbEmbeddedReplica;

impl Module for DbEmbeddedReplica {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "db-embedded-replica",
            "a standby of the embedded Postgres on a second instance, fed from the backup store and promoted by hand with db-promote",
        )
        .contributes::<AgentsSection>(
            Contribution::new("db-embedded-replica", "how a standby follows the store, and how a failover runs"),
            true,
        )
        .category(Category::Enhancer)
        .part_of_but_off("db")
        .because("it replays the WAL of the server of `db-embedded-prod`, the database the `db` pool opens")
        .asked_in("data", "A standby of the embedded Postgres, promoted by hand")
        .needs(
            "db-embedded-backup",
            "the standby replays the WAL that module archives to the store, and clones from its base backups",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        s.file("src/plugins/db_embedded_replica/mod.rs", plugin_rs(project));
        s.at(Slot::PluginsMod).line("pub mod db_embedded_replica;");
        configurable(
            s,
            project,
            "db_embedded_replica",
            "DbEmbeddedReplica",
            settings(),
        );
        s.at(Slot::AppPlugins).block(CLONE.to_string());
        s.file("src/commands/db_promote.rs", DB_PROMOTE_RS);
        s.at(Slot::CommandsMod).line("pub mod db_promote;");
        s.at(Slot::AgentsSections).block(AGENTS.to_string());
    }
}

/// `[db_embedded_replica]`, the store source of §8.1. The streaming keys
/// come with phase 8.
fn settings() -> Vec<Setting> {
    vec![
        Setting::text(
            "role",
            "primary",
            "`primary`, or `standby`: an empty `dir` is cloned from the store, and follows it.",
        )
        .note("The disk decides after the first start: a promoted standby takes writes,\nwhatever this says. Set it back to `primary` after db-promote."),
        Setting::text(
            "source",
            "store",
            "Where a standby reads the WAL: `store`, the backup store. Streaming is not built yet.",
        ),
    ]
}

/// The line in `register!` that clones a standby's first start. It runs
/// before any plugin configures: `db_embedded` starts the server in its
/// own `configure`, and a standby's server needs its cluster first.
const CLONE: &str =
    "        // A standby's first start: the cluster is cloned from the store before
        // `db_embedded` starts the server on it.
        crate::plugins::db_embedded_replica::clone_on_first_start(&layers)?;
";

fn plugin_rs(project: &Project) -> String {
    let (derive, note) = settings_derive(project, "db_embedded_replica");
    PLUGIN_RS
        .replace("@NOTE@", &note)
        .replace("@DERIVE@", &derive)
}

const PLUGIN_RS: &str = r##"//! A standby of the embedded Postgres, fed from the backup store: a second
//! instance replays the primary's WAL and serves nothing until
//! `db-promote` makes it the primary.
//!
//! Outside `development` and `test`, with `role = "standby"`:
//!
//! - `register!` calls [`clone_on_first_start`]: on an empty `dir`, the
//!   newest base backup and the WAL after it come from the store, with
//!   `standby.signal`, before `db_embedded` starts the server;
//! - the server starts as a standby: it replays each WAL file from
//!   `<dir>/restore-wal/` and writes nothing;
//! - `start` runs the prefetch, which downloads each new WAL file of the
//!   chain into `<dir>/restore-wal/`;
//! - from `start` on, `/readyz` answers 503 with `standby`, so a load
//!   balancer sends no traffic. The start's own readiness gate passes.
//!
//! `db-promote` makes it the primary: the prefetch stops, `/readyz` turns
//! green, and the backup plugin starts archiving and a base backup of the
//! new timeline. The old primary fences itself when it reads that
//! timeline in the store.
//!
//! The disk decides what the cluster is: `standby.signal` in its data
//! directory. `role` decides only what an empty `dir` becomes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};
use brocanth::plugin_context::NoContext;
use brocanth::plugin_shutdown::ShutdownCx;
use brocanth_db::embedded::{cluster_role, ClusterRole};
use brocanth_db_backup::{clone_standby, parse_identities, CloneConfig, Standby, StandbyConfig};
use brocanth_storage::Bucket;

/// What this plugin is built from: `[db_embedded_replica]`.
///
/// @NOTE@
@DERIVE@
pub struct Settings {
    /// `primary`, or `standby`: an empty `dir` is cloned from the store.
    pub role: String,
    /// Where a standby reads the WAL: `store`.
    pub source: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            role: "primary".to_string(),
            source: "store".to_string(),
        }
    }
}

/// What this instance is asked to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// It takes writes.
    Primary,
    /// It follows the store.
    Standby,
}

impl Settings {
    /// The role, checked with `source`: each refusal has a `help:` line.
    pub fn role(&self) -> Result<Role, String> {
        let role = match self.role.as_str() {
            "primary" => Role::Primary,
            "standby" => Role::Standby,
            other => {
                return Err(format!(
                    "[db_embedded_replica] role = {other:?} is not a role\n\
                     help: set `role` to \"primary\" or \"standby\""
                ))
            }
        };
        match self.source.as_str() {
            "store" => Ok(role),
            "stream" => Err(
                "[db_embedded_replica] source = \"stream\" is not built yet\n\
                 help: set `source = \"store\"`: the standby replays the WAL of the backup store"
                    .to_string(),
            ),
            other => Err(format!(
                "[db_embedded_replica] source = {other:?} is not a source\n\
                 help: set `source = \"store\"`"
            )),
        }
    }
}

/// `$<APP>_ENV`, the variable the config plugin reads too.
fn environment() -> String {
    let var = format!("{}_ENV", crate::app::APP.to_uppercase().replace('-', "_"));
    std::env::var(var).unwrap_or_else(|_| "development".to_string())
}

/// A standby runs outside `development` and `test`, where `db_embedded`
/// runs in production mode and owns its server.
fn follows(environment: &str) -> bool {
    !matches!(environment, "development" | "test")
}

/// Each line of the clone and the prefetch: an error when it carries a
/// `help:` line.
fn log(line: &str) {
    if line.contains("\nhelp:") {
        crate::plugins::say!(error, "{line}");
    } else {
        crate::plugins::say!(info, "{line}");
    }
}

/// The first start of a standby: `register!` calls it before any plugin
/// configures. With `role = "standby"` and no cluster under `dir`, it
/// clones one from the store; otherwise it does nothing.
pub fn clone_on_first_start(layers: &crate::plugins::Layers) -> Result<(), String> {
    if !follows(&environment()) {
        return Ok(());
    }
    let settings = crate::plugins::db_embedded_replica_settings(layers)?;
    if settings.role()? != Role::Standby {
        return Ok(());
    }
    let backups = crate::plugins::db_embedded_backup::for_commands()
        .map_err(|e| format!("[db_embedded_replica] {e}"))?;
    if cluster_role(&backups.embedded.dir) != ClusterRole::Empty {
        return Ok(());
    }
    // A standby decrypts each file it replays: the `identity` secret.
    let text = backups
        .identity(None)
        .map_err(|e| format!("[db_embedded_replica] {e}"))?;
    let identities = if text.trim().is_empty() {
        Vec::new()
    } else {
        parse_identities(&text).map_err(|e| format!("[db_embedded_replica] {e}"))?
    };
    let mut config = CloneConfig::new(
        backups.embedded.clone(),
        backups.settings.prefix.clone(),
        identities,
    );
    config.log = Arc::new(log);
    if let Some(cloned) =
        clone_standby(backups.bucket, &config).map_err(|e| format!("[db_embedded_replica] {e}"))?
    {
        let text = cloned.render();
        crate::plugins::say!(info, "{text}");
    }
    Ok(())
}

pub struct DbEmbeddedReplica {
    settings: Settings,
    /// From `configure` to `start`, on a standby.
    prepared: Option<(Arc<dyn Bucket>, StandbyConfig)>,
    /// Running from `start` to `begin_shutdown`.
    standby: Option<Standby>,
    /// Set by `start`: the readiness gate before it passes.
    started: Arc<AtomicBool>,
    /// Set when the server is promoted.
    promoted: Arc<AtomicBool>,
}

impl Plugin for DbEmbeddedReplica {
    type Config = Settings;
    type Provides = NoContext;
    const NAME: &'static str = "db_embedded_replica";

    fn new(settings: Settings) -> Self {
        Self {
            settings,
            prepared: None,
            standby: None,
            started: Arc::new(AtomicBool::new(false)),
            promoted: Arc::new(AtomicBool::new(false)),
        }
    }

    fn configure(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let environment = environment();
        if !follows(&environment) {
            crate::plugins::say!(
                info,
                "db_embedded_replica: off in {environment}: the development server is shared"
            );
            return Ok(());
        }
        let role = self.settings.role().map_err(PluginError::new)?;
        let refused = |e: String| PluginError::new(format!("[db_embedded_replica] {e}"));
        let backups = crate::plugins::db_embedded_backup::for_commands()
            .map_err(|e| refused(e.to_string()))?;
        match (cluster_role(&backups.embedded.dir), role) {
            (ClusterRole::Standby, _) => {}
            (_, Role::Standby) => {
                crate::plugins::say!(
                    info,
                    "db_embedded_replica: this cluster takes writes (a promoted standby): set \
                     `role = \"primary\"` under [db_embedded_replica]"
                );
                return Ok(());
            }
            (_, Role::Primary) => return Ok(()),
        }
        if role == Role::Primary {
            crate::plugins::say!(
                info,
                "db_embedded_replica: the cluster is a standby (standby.signal), so it follows \
                 the store until db-promote, whatever `role` says"
            );
        }
        let text = backups.identity(None).map_err(|e| refused(e.to_string()))?;
        let identities = if text.trim().is_empty() {
            Vec::new()
        } else {
            parse_identities(&text).map_err(|e| refused(e.to_string()))?
        };
        let mut following =
            StandbyConfig::new(&backups.embedded.dir, &backups.settings.prefix, identities)
                .map_err(|e| refused(e.to_string()))?;
        following.log = Arc::new(log);
        let promoted = Arc::clone(&self.promoted);
        following.on_promote = Some(Arc::new(move || promoted.store(true, Ordering::Release)));
        self.prepared = Some((backups.bucket, following));
        // From `start` on: the start's gate runs before it, and passes.
        let (started, promoted) = (Arc::clone(&self.started), Arc::clone(&self.promoted));
        lc.ready_when(move || {
            let standby = started.load(Ordering::Acquire) && !promoted.load(Ordering::Acquire);
            async move {
                if standby {
                    return Err("standby: this instance replays the primary's WAL from the \
                                store, and serves nothing\n\
                                help: `db-promote` makes it the primary, by hand"
                        .to_string());
                }
                Ok(())
            }
        });
        Ok(())
    }

    fn start(&mut self, _lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let Some((bucket, following)) = self.prepared.take() else {
            return Ok(());
        };
        let standby = Standby::start(bucket, following)
            .map_err(|e| PluginError::new(format!("[db_embedded_replica] {e}")))?;
        self.started.store(true, Ordering::Release);
        self.standby = Some(standby);
        Ok(())
    }

    fn begin_shutdown(&mut self, _sd: &mut ShutdownCx<'_>) -> Result<(), PluginError> {
        // Before `db_embedded` stops the server. A download in flight is
        // dropped; the next start downloads it again.
        if let Some(standby) = self.standby.take() {
            standby.stop();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Role, Settings};

    #[test]
    fn a_standby_follows_outside_development_and_test() {
        assert!(!super::follows("development"));
        assert!(!super::follows("test"));
        assert!(super::follows("production"));
    }

    #[test]
    fn the_role_is_primary_or_standby_from_the_store() {
        assert_eq!(Settings::default().role(), Ok(Role::Primary));
        let standby = Settings {
            role: "standby".to_string(),
            ..Settings::default()
        };
        assert_eq!(standby.role(), Ok(Role::Standby));
        for wrong in [
            Settings {
                role: "replica".to_string(),
                ..Settings::default()
            },
            Settings {
                source: "stream".to_string(),
                ..Settings::default()
            },
        ] {
            let refused = wrong.role().expect_err("refused");
            assert!(refused.contains("help:"), "{refused}");
        }
    }
}
"##;

/// `src/commands/db_promote.rs`.
const DB_PROMOTE_RS: &str = r#"//! `db-promote` -- this standby becomes the primary.
//!
//! Run it on the standby's host while the standby runs. Stop the old
//! primary first: the command watches the store for `archive_timeout` and
//! 10 s more, and refuses when a new WAL file arrives. Then it downloads
//! what the store holds past the standby, waits until the server replayed
//! it, and promotes.
//!
//! ```text
//! ./my-app db-promote --db_embedded.dir=/var/lib/my-app
//! ./my-app db-promote --force   # the old primary is unreachable, but may still run
//! ```
//!
//! Ordinary project code: rename it or delete it, and delete its line in
//! `src/commands/mod.rs`.

use std::path::PathBuf;

use brocanth_command::{anyhow, clap, cmd, Command, Context};
use brocanth_db_backup::{parse_identities, PromoteConfig};

/// Promote this standby to the primary, by hand
#[cmd]
#[derive(clap::Args)]
pub struct DbPromote {
    /// Promote with no watch of the store: the old primary's writes after
    /// the promotion are lost when its fence trips
    #[arg(long)]
    force: bool,
    /// The age identity file; without it, the `identity` secret
    #[arg(long, value_name = "FILE")]
    identity_file: Option<PathBuf>,
}

impl Command for DbPromote {
    fn run(self, ctx: &mut Context) -> anyhow::Result<()> {
        let file = self.identity_file.map(std::path::absolute).transpose()?;
        // The config files resolve from the project root.
        std::env::set_current_dir(ctx.root())?;
        let backups = crate::plugins::db_embedded_backup::for_commands()?;
        let identity = backups.identity(file.as_deref())?;
        let identities = if identity.trim().is_empty() {
            Vec::new()
        } else {
            parse_identities(&identity)?
        };
        let mut config = PromoteConfig::new(
            backups.embedded,
            backups.settings.prefix,
            identities,
            backups.settings.archive_timeout,
        );
        config.force = self.force;
        let promoted = brocanth_db_backup::promote(backups.bucket, &config)?;
        print!("{}", promoted.render());
        Ok(())
    }
}
"#;

const AGENTS: &str = r#"
## A standby of the embedded database

`src/plugins/db_embedded_replica/mod.rs` runs a standby on a second
instance, fed from the backup store: no port opens on the primary. Start
the second instance with `--db_embedded_replica.role=standby` on an empty
`--db_embedded.dir`. Its first start clones the newest base backup from the
store; then it downloads each new WAL file and replays it. The lag is the
primary's archive lag and 5 s: about a minute with the defaults.

- The standby holds a copy of the primary's cluster, with its passwords:
  give it the primary's `superuser_password` and `app_password` (as
  secrets), or copy the primary's `<dir>/password` and `<dir>/app_password`
  into its `dir` before the first start. It needs the backup `identity` to
  decrypt: it is as trusted as the primary.
- A standby serves nothing: `/readyz` answers 503 with `standby`. Read
  routing is not built. A job worker or another plugin that writes at
  start fails there: keep the standby's environment to `serve`.
- Failover is by hand: stop the old primary, run `db-promote` on the
  standby (it watches the store for `archive_timeout` and 10 s, and
  refuses while the old primary archives; `--force` skips the watch), point
  DNS or the load balancer at it, and set `role = "primary"`.
- The old primary fences itself when it reads the new timeline in the
  store: it stops archiving, stops its database, and `/readyz` fails with
  `fenced`. Rebuild it as a standby on an empty `dir`.
- A major upgrade (`db-upgrade`) on the primary starts a new chain: rebuild
  each standby after it.

See `docs/modules/db-embedded-replica.md` in brocanth.
"#;
