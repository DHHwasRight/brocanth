//! `db-embedded-replica` -- a standby of the embedded Postgres, fed from
//! the backup store (`docs/embedded-postgres-operations.md` §4.1, phase 7),
//! or streamed from the primary over TLS with the store as its fallback
//! (§4.2, phase 8).
//!
//! What a project gets:
//!
//! - `src/plugins/db_embedded_replica/mod.rs`: `[db_embedded_replica]`
//!   (`role`, `source`, and the streaming keys), the clone of a standby's
//!   first start, and a plugin that downloads each new WAL file of the
//!   chain while the cluster is a standby, keeps a streaming standby's
//!   slot, and answers `standby` on its readiness check.
//! - Lines in `register!` that ask `db_embedded` for streaming and clone an
//!   empty `dir` (from the primary, else the store) before `db_embedded`
//!   starts the server.
//! - `db-promote` in `src/commands/`.
//! - A section in `AGENTS.md`.
//!
//! Compiled only under the `scaffold` feature, which is off.

use brocanth_scaffold::snippet::{configurable, redact_secrets, settings_derive};
use brocanth_scaffold::{
    AgentsSection, Category, Contribution, Manifest, Module, Project, Scaffold, Setting, Slot,
    Upgrade,
};

/// A second instance that replays the primary's WAL from the store, and is
/// promoted by hand.
pub struct DbEmbeddedReplica;

impl Module for DbEmbeddedReplica {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "db-embedded-replica",
            "a standby of the embedded Postgres on a second instance, fed from the backup store or streamed from the primary over TLS, and promoted by hand with db-promote",
        )
        // 2: streaming replication (`source = "stream"`, `listen`, TLS, the
        // slot and its caps, `replication_password`).
        .revision(2)
        .upgrade(Upgrade::to(
            2,
            "streaming replication over TLS: `source = \"stream\"` on a standby, `listen` and `allow` on the primary, the TLS files, the slot caps and the `replication_password` secret",
        ))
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
        s.file(
            "src/plugins/db_embedded_replica/mod.rs",
            redact_secrets(&plugin_rs(project), &settings()),
        );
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

/// `[db_embedded_replica]` (§8.1), with `name` for the slot.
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
            "Where a standby reads the WAL: `store`, the backup store, or `stream`, from the primary over TLS, with the store as its fallback.",
        ),
        Setting::text(
            "name",
            "",
            "A streaming standby's name: its slot on the primary is `brocanth_<name>`. One per standby.",
        ),
        Setting::text(
            "primary",
            "",
            "A streaming standby: the primary's replication address, `host:port` (the `listen` address, or a name its certificate holds).",
        ),
        Setting::text(
            "tls_ca_file",
            "",
            "A streaming standby: the CA (PEM) that signed the primary's certificate (`sslmode=verify-full`).",
        ),
        Setting::text(
            "listen",
            "",
            "The primary: one IP address for the standbys, on the server's `port` (fixed). Empty: localhost only, no streaming.",
        ),
        Setting::list(
            "allow",
            &[],
            "The primary: the networks the standbys connect from, such as `10.0.0.0/24`: one `hostssl replication` line each.",
        ),
        Setting::text(
            "tls_cert_file",
            "",
            "The primary: its certificate (PEM), with the names the standbys check.",
        ),
        Setting::text(
            "tls_key_file",
            "",
            "The primary: its private key (PEM), mode 0600.",
        ),
        Setting::text(
            "max_slot_wal_keep_size",
            "2GB",
            "The primary: the most WAL a slot keeps for a standby that does not read it; past it, the standby reads the store.",
        ),
        Setting::text(
            "idle_replication_slot_timeout",
            "1d",
            "The primary: a slot unused this long is invalidated.",
        ),
        Setting::text(
            "replication_password",
            "",
            "The password of the role `brocanth_replicator`: the same on the primary and every streaming standby.",
        )
        .note("No flag: --db_embedded_replica.replication_password_file=PATH or _env=VAR.")
        .secret(),
    ]
}

/// The line in `register!` that clones a standby's first start. It runs
/// before any plugin configures: `db_embedded` starts the server in its
/// own `configure`, and a standby's server needs its cluster first.
const CLONE: &str = "        // Streaming, when it is set: `db_embedded` reads it in `configure`,
        // before it starts the server.
        let mut builder = builder;
        crate::plugins::db_embedded_replica::stream(builder.services_mut(), &layers)?;
        // A standby's first start: the cluster is cloned (from the primary,
        // else the store) before `db_embedded` starts the server on it.
        crate::plugins::db_embedded_replica::clone_on_first_start(&layers)?;
";

fn plugin_rs(project: &Project) -> String {
    let (derive, note) = settings_derive(project, "db_embedded_replica");
    PLUGIN_RS
        .replace("@NOTE@", &note)
        .replace("@DERIVE@", &derive)
}

const PLUGIN_RS: &str = r##"//! A standby of the embedded Postgres: a second instance replays the
//! primary's WAL, from the backup store or streamed over TLS, and serves
//! nothing until `db-promote` makes it the primary.
//!
//! Outside `development` and `test`, with `role = "standby"`:
//!
//! - `register!` calls [`stream`] and [`clone_on_first_start`]: on an
//!   empty `dir`, a base backup of the primary over TLS (`source =
//!   "stream"`), else the newest base backup and the WAL after it from the
//!   store, with `standby.signal`, before `db_embedded` starts the server;
//! - the server starts as a standby: it replays each WAL file from
//!   `<dir>/restore-wal/` and writes nothing;
//! - `start` runs the prefetch, which downloads each new WAL file of the
//!   chain into `<dir>/restore-wal/`; with `source = "stream"` the server
//!   streams from the primary first, and a task keeps its slot there;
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
//!
//! On the primary, `listen` opens one address for the standbys: the
//! `replication` database only, over TLS, for the role
//! `brocanth_replicator` only, from `allow` only.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError, Services};
use brocanth::plugin_context::NoContext;
use brocanth::plugin_shutdown::ShutdownCx;
use brocanth_db::embedded::replication::SlotKeeper;
use brocanth_db::embedded::{cluster_role, ClusterRole, StreamingPrimary, StreamingStandby};
use brocanth_db_backup::{
    clone_from_primary_standby, clone_standby, parse_identities, CloneConfig, Standby,
    StandbyConfig,
};
use brocanth_storage::Bucket;

/// What this plugin is built from: `[db_embedded_replica]`.
///
/// @NOTE@
@DERIVE@
pub struct Settings {
    /// `primary`, or `standby`: an empty `dir` is cloned from the store.
    pub role: String,
    /// Where a standby reads the WAL: `store`, or `stream`.
    pub source: String,
    /// A streaming standby's name, for its slot `brocanth_<name>`.
    pub name: String,
    /// A streaming standby: the primary's `host:port`.
    pub primary: String,
    /// A streaming standby: the CA of the primary's certificate.
    pub tls_ca_file: String,
    /// The primary: the address for the standbys. Empty: no streaming.
    pub listen: String,
    /// The primary: the networks of the standbys.
    pub allow: Vec<String>,
    /// The primary: its certificate.
    pub tls_cert_file: String,
    /// The primary: its private key.
    pub tls_key_file: String,
    /// The primary: the most WAL a slot keeps.
    pub max_slot_wal_keep_size: String,
    /// The primary: how long an unused slot lives.
    pub idle_replication_slot_timeout: String,
    /// The role `brocanth_replicator`'s password. No flag:
    /// `--db_embedded_replica.replication_password_file`.
    pub replication_password: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            role: "primary".to_string(),
            source: "store".to_string(),
            name: String::new(),
            primary: String::new(),
            tls_ca_file: String::new(),
            listen: String::new(),
            allow: Vec::new(),
            tls_cert_file: String::new(),
            tls_key_file: String::new(),
            max_slot_wal_keep_size: "2GB".to_string(),
            idle_replication_slot_timeout: "1d".to_string(),
            replication_password: String::new(),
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
            "store" | "stream" => Ok(role),
            other => Err(format!(
                "[db_embedded_replica] source = {other:?} is not a source\n\
                 help: set `source = \"store\"`, or `\"stream\"` to stream from the primary"
            )),
        }
    }

    /// The password, without the line break a secret file ends with.
    fn password(&self) -> String {
        self.replication_password
            .trim_end_matches(['\n', '\r'])
            .to_string()
    }

    /// The primary's side of streaming, when `listen` is set. The start
    /// checks it, with a `help:` line for each refusal.
    pub fn streaming_primary(&self) -> Option<StreamingPrimary> {
        if self.listen.trim().is_empty() {
            return None;
        }
        let mut primary = StreamingPrimary::new(
            self.listen.trim(),
            self.allow.clone(),
            self.tls_cert_file.trim(),
            self.tls_key_file.trim(),
            self.password(),
        );
        primary
            .max_slot_wal_keep_size
            .clone_from(&self.max_slot_wal_keep_size);
        primary
            .idle_replication_slot_timeout
            .clone_from(&self.idle_replication_slot_timeout);
        Some(primary)
    }

    /// The standby's side, with `source = "stream"`.
    pub fn streaming_standby(&self) -> Option<StreamingStandby> {
        (self.source == "stream").then(|| StreamingStandby {
            primary: self.primary.trim().to_string(),
            name: self.name.trim().to_string(),
            tls_ca_file: self.tls_ca_file.trim().into(),
            password: self.password(),
        })
    }
}

/// Asks `db_embedded` for streaming: `register!` calls it before any plugin
/// configures, and `db_embedded` reads it before it starts the server. A
/// bad setting stops the start there, with a `help:` line.
pub fn stream(services: &mut Services, layers: &crate::plugins::Layers) -> Result<(), String> {
    if !follows(&environment()) {
        return Ok(());
    }
    let settings = crate::plugins::db_embedded_replica_settings(layers)?;
    settings.role()?;
    if let Some(primary) = settings.streaming_primary() {
        services.insert(primary);
    }
    if let Some(standby) = settings.streaming_standby() {
        services.insert(standby);
    }
    Ok(())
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
    // A streaming standby clones the primary over TLS; when the primary does
    // not answer, the store is its second source.
    if let Some(stream) = settings.streaming_standby() {
        match clone_from_primary_standby(&config, &stream) {
            Ok(Some(cloned)) => {
                let text = cloned.render();
                crate::plugins::say!(info, "{text}");
                return Ok(());
            }
            Ok(None) => return Ok(()),
            Err(e) => crate::plugins::say!(
                error,
                "db_embedded_replica: {e}\nthe standby clones from the store instead"
            ),
        }
    }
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
    /// A streaming standby: its `dir` and its side, from `configure` to
    /// `start`.
    stream: Option<(std::path::PathBuf, StreamingStandby)>,
    /// Keeps a streaming standby's slot, from `start` to `begin_shutdown`.
    keeper: Option<SlotKeeper>,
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
            stream: None,
            keeper: None,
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
        self.stream = self
            .settings
            .streaming_standby()
            .map(|stream| (backups.embedded.dir.clone(), stream));
        self.prepared = Some((backups.bucket, following));
        // From `start` on: the start's gate runs before it, and passes.
        let (started, promoted) = (Arc::clone(&self.started), Arc::clone(&self.promoted));
        lc.ready_when(move || {
            let standby = started.load(Ordering::Acquire) && !promoted.load(Ordering::Acquire);
            async move {
                if standby {
                    return Err("standby: this instance replays the primary's WAL, and \
                                serves nothing\n\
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
        // The slot on the primary: made when the clone came from the store,
        // made again when a cap invalidated it.
        if let Some((dir, stream)) = self.stream.take() {
            let every = std::time::Duration::from_secs(30);
            self.keeper = Some(SlotKeeper::start(&dir, stream, every, Arc::new(log)));
        }
        Ok(())
    }

    fn begin_shutdown(&mut self, _sd: &mut ShutdownCx<'_>) -> Result<(), PluginError> {
        // Before `db_embedded` stops the server. A download in flight is
        // dropped; the next start downloads it again.
        if let Some(keeper) = self.keeper.take() {
            keeper.stop();
        }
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
                source: "carrier".to_string(),
                ..Settings::default()
            },
        ] {
            let refused = wrong.role().expect_err("refused");
            assert!(refused.contains("help:"), "{refused}");
        }
    }

    #[test]
    fn listen_makes_a_primary_stream_and_source_stream_a_standby() {
        assert!(Settings::default().streaming_primary().is_none());
        assert!(Settings::default().streaming_standby().is_none());
        let primary = Settings {
            listen: "10.0.0.5".to_string(),
            allow: vec!["10.0.0.0/24".to_string()],
            replication_password: "s3cret\n".to_string(),
            ..Settings::default()
        }
        .streaming_primary()
        .expect("streaming");
        assert_eq!(primary.listen, "10.0.0.5");
        assert_eq!(primary.password, "s3cret", "the file's line break goes");
        assert_eq!(primary.max_slot_wal_keep_size, "2GB");
        let standby = Settings {
            role: "standby".to_string(),
            source: "stream".to_string(),
            name: "eu_2".to_string(),
            primary: "10.0.0.5:5432".to_string(),
            ..Settings::default()
        };
        assert_eq!(standby.role(), Ok(Role::Standby));
        let stream = standby.streaming_standby().expect("streaming");
        assert_eq!(stream.primary, "10.0.0.5:5432");
        assert_eq!(stream.name, "eu_2");
    }
}
"##;

/// `src/commands/db_promote.rs`.
const DB_PROMOTE_RS: &str = r#"//! `db-promote` -- this standby becomes the primary.
//!
//! Run it on the standby's host while the standby runs. Stop the old
//! primary first: a streaming standby refuses while the primary answers on
//! `primary`, and the command watches the store for `archive_timeout` and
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
    /// Promote with no check of the primary and no watch of the store: the
    /// old primary's writes after the promotion are lost when its fence trips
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
        // A streaming standby knows its primary: a primary that answers
        // there refuses the promotion, unless --force.
        let layers = crate::plugins::layers().map_err(anyhow::Error::msg)?;
        let replica =
            crate::plugins::db_embedded_replica_settings(&layers).map_err(anyhow::Error::msg)?;
        let mut embedded = backups.embedded.clone();
        embedded.streaming_standby = replica.streaming_standby();
        let identity = backups.identity(file.as_deref())?;
        let identities = if identity.trim().is_empty() {
            Vec::new()
        } else {
            parse_identities(&identity)?
        };
        let mut config = PromoteConfig::new(
            embedded,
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

Streaming (lag under a second): on the primary, set `listen` (one IP
address), `allow` (the standbys' networks), `tls_cert_file` and
`tls_key_file`, a fixed `port` under [db_embedded], and the
`replication_password` secret. On each standby, set `source = "stream"`,
`name` (its slot is `brocanth_<name>`), `primary = "host:port"`,
`tls_ca_file`, and the same `replication_password`. The primary opens the
`replication` database only, over TLS, for `brocanth_replicator` only;
`check --deploy` refuses streaming without TLS (`deploy/replica-plain`).
The standby clones the primary over TLS, and falls back to the store when
the primary does not answer. A slot past `max_slot_wal_keep_size` (2GB) is
invalidated: the standby reads the store, makes its slot again and
streams. The `backups` tab shows each slot and its lag, and `/metrics`
carries `brocanth_db_replica_lag_bytes`.

See `docs/modules/db-embedded-replica.md` in brocanth.
"#;
