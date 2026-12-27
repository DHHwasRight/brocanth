//! `db-embedded-backup` -- backups of the embedded Postgres to a named
//! object store (`docs/embedded-postgres-operations.md` §8, phase 4).
//!
//! What a project gets:
//!
//! - `src/plugins/db_embedded_backup/mod.rs`: the `[db_embedded_backup]`
//!   settings, and a plugin that runs the archiver and the base backup
//!   scheduler of this crate outside `development` and `test`.
//! - A line in `register!` that asks `db_embedded` for WAL archiving before
//!   any plugin configures, so the server archives from its first start.
//! - `db-backups`, `db-recover` and `db-backup-verify` in
//!   `src/commands/`, which read the store and the server's config with the
//!   application stopped, as `db-backup` and `db-restore` do.
//! - A section in `AGENTS.md`.
//!
//! The store is a named binding of `ObjectStore` (E7). Without one, the
//! plugin and the commands stop with a `help:` line that names
//! `brocanth add storage-s3@backups`.
//!
//! Compiled only under the `scaffold` feature, which is off.

mod replica;

pub use replica::DbEmbeddedReplica;

use brocanth_scaffold::snippet::{configurable, integration, redact_secrets, settings_derive};
use brocanth_scaffold::{
    AdminPanel, AgentsSection, Category, Contribution, Dep, Manifest, Module, ObjectStore, Project,
    Scaffold, Setting, Slot, Tab, Upgrade,
};

/// WAL and base backups of the embedded server, to a named store.
pub struct DbEmbeddedBackup;

impl Module for DbEmbeddedBackup {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "db-embedded-backup",
            "WAL and base backups of the embedded Postgres to a named store, encrypted with age: a restore to any second of the last week",
        )
        .contributes::<AgentsSection>(
            Contribution::new("db-embedded-backup", "where the backups go, who holds the key, and how a restore runs"),
            true,
        )
        .category(Category::Enhancer)
        .part_of_but_off("db")
        .because("it backs up the server of `db-embedded-prod`, the database the `db` pool opens")
        .asked_in("data", "Backups of the embedded Postgres, with a restore to a point in time")
        .needs(
            "db-embedded-prod",
            "it archives the WAL of the server that module starts; an external Postgres is backed up by its operator",
        )
        .needs(
            "storage",
            "the backups go to a named store, such as `storage-s3@backups`, which the storage plugin opens",
        )
        .needs(
            "commands",
            "a restore is the command `db-recover`, run with the application stopped: a backup with no way back is no backup",
        )
        .contributes::<AdminPanel>(
            Tab::new(
                "backups",
                "a `backups` tab in the admin: the recovery window, the archiver, the base backups, and Back up now",
            ),
            true,
        )
        .krate(
            Dep::brocanth("brocanth-db-backup")
                .feature_with("admin", "admin")
                .feature_with("observability-metrics", "metrics")
                .note("the WAL archiver, the base backups and the restore: zstd, age, pg_basebackup"),
        )
        .absent(
            "brocanth-db-backup",
            "no backups of the embedded database; a lost volume loses everything since the last dump",
        )
        .adapts_to(
            "observability-metrics",
            "the backup series on /metrics: the archive lag, the spool, the failures, the missing segments, the newest base backup's age and the fence",
        )
        .revision(2)
        .upgrade(Upgrade::to(
            2,
            "a `backups` tab in the admin and the backup series on /metrics: the plugin puts a `BackupsHandle` on the request context",
        ))
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let names: Vec<&str> = project
            .named::<ObjectStore>()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        s.file(
            "src/plugins/db_embedded_backup/mod.rs",
            redact_secrets(&plugin_rs(project, &names), &settings()),
        );
        s.at(Slot::PluginsMod).line("pub mod db_embedded_backup;");
        configurable(
            s,
            project,
            "db_embedded_backup",
            "DbEmbeddedBackup",
            settings(),
        );
        s.at(Slot::AppPlugins).block(ARCHIVE_WAL.to_string());
        for (path, module, text) in [
            ("src/commands/db_backups.rs", "db_backups", DB_BACKUPS_RS),
            ("src/commands/db_recover.rs", "db_recover", DB_RECOVER_RS),
            (
                "src/commands/db_backup_verify.rs",
                "db_backup_verify",
                DB_BACKUP_VERIFY_RS,
            ),
        ] {
            s.file(path, text);
            s.at(Slot::CommandsMod).line(format!("pub mod {module};"));
        }
        s.at(Slot::AgentsSections).block(AGENTS.to_string());
        if project.collector::<AdminPanel>().is_some() {
            integration(
                s,
                "db-embedded-backup",
                "admin",
                Slot::AdminPanels,
                ADMIN_TAB,
            );
        }
    }
}

/// The backups tab, when the admin collects tabs. The admin mounts before
/// the plugin starts the backups, so the tab holds a cell the admin fills
/// from the request context.
const ADMIN_TAB: &str = "// The backups, as a tab: the recovery window, the archiver, the base
// backups, and Back up now for `backups.edit`. A restore stays a command.
use brocanth_db_backup::{admin::BackupsPanel, BackupsHandle};
let backups = late.cell(|ctx| ctx.provided::<BackupsHandle, _>().cloned());
config = config.panel(BackupsPanel::late(backups).binary(crate::app::APP));";

/// `[db_embedded_backup]`, as §8.1 of the design lists it.
fn settings() -> Vec<Setting> {
    vec![
        Setting::text(
            "store",
            "backups",
            "The named store the backups go to: `brocanth add storage-s3@backups`.",
        )
        .note("Not a store in Postgres: a backup inside the database it backs up is no backup."),
        Setting::text("prefix", "", "A folder inside the store. Empty: its root."),
        Setting::text(
            "archive_timeout",
            "60s",
            "The longest a quiet server keeps a WAL file before it archives it.",
        )
        .note("It bounds what a lost volume loses. At least 1s."),
        Setting::text(
            "base_backup_every",
            "24h",
            "How often a base backup runs. The first runs at the first start.",
        ),
        Setting::integer(
            "retain_days",
            7,
            "Keep every base backup younger than this many days, and its WAL.",
        )
        .note("The recovery window: `db-recover --to` reaches any second inside it."),
        Setting::integer(
            "retain_min",
            2,
            "Keep at least this many base backups, whatever their age.",
        ),
        Setting::text(
            "encryption",
            "age",
            "`age`: encrypt to `recipients`. `none` must be typed, and `check --deploy` warns.",
        ),
        Setting::list(
            "recipients",
            &[],
            "The `age1…` public keys the backups are encrypted to. Not secrets.",
        )
        .note("Give two: a lost identity makes every backup unreadable. `age-keygen` makes one."),
        Setting::text(
            "max_archive_lag",
            "15m",
            "Past this lag, the log gets an error each minute. `/readyz` stays green.",
        ),
        Setting::text(
            "spool_warn",
            "2GB",
            "Past this size of waiting WAL, the log gets an error each minute.",
        ),
        Setting::text(
            "identity",
            "",
            "The `age` identity (private key) that `db-recover` and `db-backup-verify` read.",
        )
        .note(
            "Keep it off the serving host: the server never needs it. No flag:\n\
             --db_embedded_backup.identity_file=PATH or _env=VAR, or --identity-file on the command.",
        )
        .secret(),
    ]
}

/// The line in `register!` that asks for WAL archiving. A service put in at
/// registration is there when `db_embedded` configures, before any plugin
/// runs: `configure` would be too late, since `db_embedded` starts the
/// server in its own `configure`, and it registers first.
const ARCHIVE_WAL: &str =
    "        // The server archives its WAL from its first start: `db_embedded` reads
        // this in `configure`, before it starts the server.
        let mut builder = builder;
        crate::plugins::db_embedded_backup::archive_wal(builder.services_mut(), &layers)?;
";

/// The store's bucket in the plugin and in the commands: from the named
/// stores, or a refusal that says how to add one.
fn store_code(names: &[&str]) -> String {
    if names.is_empty() {
        return r#"
/// The bucket of the named store `name`. This application has no named
/// store: `brocanth add storage-s3@backups` gives it one, and rewrites
/// this file.
fn bucket(_lc: &Lifecycle<'_>, name: &str) -> Result<Arc<dyn Bucket>, PluginError> {
    Err(PluginError::new(no_store(name)))
}

/// The bucket of the named store `name`, for a command.
fn store_bucket(_layers: &crate::plugins::Layers, name: &str) -> anyhow::Result<Arc<dyn Bucket>> {
    Err(anyhow::Error::msg(no_store(name)))
}

fn no_store(name: &str) -> String {
    format!(
        "[db_embedded_backup] this application has no named store, and the backups go to \
         one: `{name}`\n\
         help: run `brocanth add storage-s3@{name}` (or storage-gcs, storage-azure, storage-fs)"
    )
}
"#
        .to_string();
    }
    format!(
        r#"
/// The bucket under the named store `name`, which the storage plugin
/// opened in its own `configure`.
fn bucket(lc: &Lifecycle<'_>, name: &str) -> Result<Arc<dyn Bucket>, PluginError> {{
    let stores = lc
        .services()
        .get::<crate::plugins::storage::NamedStores>()
        .ok_or_else(|| {{
            PluginError::new(
                "[db_embedded_backup] the storage plugin published no named stores\n\
                 help: register storage before db_embedded_backup in src/plugins/mod.rs",
            )
        }})?;
    let store = stores.get(name).ok_or_else(|| {{
        PluginError::new(format!(
            "[db_embedded_backup] no named store is called `{{name}}`\n\
             help: set `store` under [db_embedded_backup] to one of: {names}"
        ))
    }})?;
    store.bucket.clone().ok_or_else(|| {{
        PluginError::new(format!(
            "[db_embedded_backup] the store `{{name}}` has no bucket: a store in Postgres \
             cannot hold the backups of that database, and a cloud store needs its bucket\n\
             help: set the bucket under [storage.{{name}}], or put `{{name}}` on storage-s3, \
             storage-gcs, storage-azure or storage-fs"
        ))
    }})
}}

/// The bucket of the named store `name`, from the storage settings, for a
/// command that runs with the server stopped.
fn store_bucket(layers: &crate::plugins::Layers, name: &str) -> anyhow::Result<Arc<dyn Bucket>> {{
    let storage = crate::plugins::storage_settings(layers).map_err(anyhow::Error::msg)?;
    crate::plugins::storage::stores::bucket(&storage, name)
        .map_err(|e| anyhow::anyhow!("[db_embedded_backup] {{e}}"))
}}
"#,
        names = names.join(", ")
    )
}

fn plugin_rs(project: &Project, names: &[&str]) -> String {
    let (derive, note) = settings_derive(project, "db_embedded_backup");
    PLUGIN_RS
        .replace("@NOTE@", &note)
        .replace("@DERIVE@", &derive)
        .replace("@STORE@", &store_code(names))
        .replace("@METRICS@", metrics_code(project))
}

/// With `observability-metrics`: the backup series on `/metrics`, on the
/// observer the observability plugin published in `register`.
fn metrics_code(project: &Project) -> &'static str {
    if !project.has("observability-metrics") {
        return "";
    }
    "
    fn after_config(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        // The backup series on `/metrics`, read from the handle at each
        // scrape: the lag, the spool, the failures, the missing segments,
        // the newest base backup's age and the fence. Here and not in
        // `configure`: the observability plugin publishes its `Observer`
        // in `register`, which runs after it. Only where the backups run.
        if self.prepared.is_none() {
            return Ok(());
        }
        if let Some(observer) = lc.services().get::<brocanth_observe::Observer>() {
            brocanth_db_backup::metrics::register(observer.metrics(), self.handle.clone());
        }
        Ok(())
    }
"
}

const PLUGIN_RS: &str = r##"//! Backups of the embedded Postgres to a named object store: its WAL, and
//! a base backup each `base_backup_every`, compressed with zstd and
//! encrypted with `age`.
//!
//! Outside `development` and `test`:
//!
//! - `register!` calls [`archive_wal`], so the `db_embedded` plugin starts
//!   its server with WAL archiving into `<dir>/wal-spool`;
//! - `configure` checks `[db_embedded_backup]` and finds the store's bucket
//!   and the superuser client `db_embedded` published;
//! - `start` runs the archiver (each finished WAL file to the store, oldest
//!   first) and the base backup scheduler (with retention), each on a
//!   thread of its own;
//! - `begin_shutdown` stops both, before `db_embedded` stops the server.
//!
//! A store outage never fails `/readyz`: it shows in the log, with an error
//! each minute past `max_archive_lag`. A higher timeline in the store
//! (another server took this chain over) stops both and fails `/readyz`
//! with `fenced`.
//!
//! In `development` and `test` it archives nothing: the development server
//! is shared by every process on its directory, the tests included.
//!
//! Each request context carries a [`BackupsHandle`]: the admin's `backups`
//! tab reads the status through it, and asks for a base backup.
//!
//! The commands `db-backups`, `db-recover` and `db-backup-verify` read the
//! same settings through [`for_commands`].

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError, Services};
use brocanth::plugin_context::{ContextBuilder, ProvidesContext};
use brocanth::plugin_shutdown::ShutdownCx;
use brocanth_command::anyhow;
use brocanth_db::embedded::{EmbeddedConfig, SuperuserClient};
use brocanth_db_backup::{
    ArchiverConfig, BackupError, BackupSettings, Backups, BackupsHandle, BaseBackupConfig,
    SettingsText,
};
use brocanth_storage::Bucket;

/// What this plugin is built from: `[db_embedded_backup]`.
///
/// @NOTE@
@DERIVE@
pub struct Settings {
    /// The named store the backups go to.
    pub store: String,
    /// A folder inside the store. Empty: its root.
    pub prefix: String,
    /// The longest a quiet server keeps a WAL file before it archives it.
    pub archive_timeout: String,
    /// How often a base backup runs.
    pub base_backup_every: String,
    /// Keep every base backup younger than this many days, and its WAL.
    pub retain_days: u32,
    /// Keep at least this many base backups.
    pub retain_min: u32,
    /// `age`, or `none`.
    pub encryption: String,
    /// The `age1…` public keys the backups are encrypted to.
    pub recipients: Vec<String>,
    /// Past this lag, an error in the log each minute.
    pub max_archive_lag: String,
    /// Past this size of waiting WAL, an error in the log each minute.
    pub spool_warn: String,
    /// The `age` identity, for the commands only. No flag:
    /// `--db_embedded_backup.identity_file`.
    pub identity: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            store: "backups".to_string(),
            prefix: String::new(),
            archive_timeout: "60s".to_string(),
            base_backup_every: "24h".to_string(),
            retain_days: 7,
            retain_min: 2,
            encryption: "age".to_string(),
            recipients: Vec::new(),
            max_archive_lag: "15m".to_string(),
            spool_warn: "2GB".to_string(),
            identity: String::new(),
        }
    }
}

impl Settings {
    /// The settings, checked: each refusal names its key, with a `help:`
    /// line.
    pub fn parse(&self) -> Result<BackupSettings, BackupError> {
        BackupSettings::parse(&SettingsText {
            store: &self.store,
            prefix: &self.prefix,
            archive_timeout: &self.archive_timeout,
            encryption: &self.encryption,
            recipients: &self.recipients,
            max_archive_lag: &self.max_archive_lag,
            spool_warn: &self.spool_warn,
            base_backup_every: &self.base_backup_every,
            retain_days: &self.retain_days.to_string(),
            retain_min: &self.retain_min.to_string(),
        })
    }
}

/// `$<APP>_ENV`, the variable the config plugin reads too.
fn environment() -> String {
    let var = format!("{}_ENV", crate::app::APP.to_uppercase().replace('-', "_"));
    std::env::var(var).unwrap_or_else(|_| "development".to_string())
}

/// Backups run outside `development` and `test`, where `db_embedded` runs
/// in production mode and owns its server.
fn backs_up(environment: &str) -> bool {
    !matches!(environment, "development" | "test")
}

/// Asks `db_embedded` for WAL archiving: `register!` calls it before any
/// plugin configures, and `db_embedded` reads it before it starts the
/// server. A bad setting stops the start here, with a `help:` line.
pub fn archive_wal(services: &mut Services, layers: &crate::plugins::Layers) -> Result<(), String> {
    if !backs_up(&environment()) {
        return Ok(());
    }
    let settings = crate::plugins::db_embedded_backup_settings(layers)?
        .parse()
        .map_err(|e| format!("[db_embedded_backup] {e}"))?;
    services.insert(settings.wal_archiving());
    Ok(())
}

/// Each line of the archiver and the scheduler: an error when it carries a
/// `help:` line.
fn log(line: &str) {
    if line.contains("\nhelp:") {
        crate::plugins::say!(error, "{line}");
    } else {
        crate::plugins::say!(info, "{line}");
    }
}

pub struct DbEmbeddedBackup {
    settings: Settings,
    /// From `configure` to `start`: what the two tasks need.
    prepared: Option<(Arc<dyn Bucket>, ArchiverConfig, BaseBackupConfig)>,
    /// Running from `start` to `begin_shutdown`.
    backups: Option<Backups>,
    /// Set by the fence; the readiness check reads it.
    fenced: Arc<AtomicBool>,
    /// On every request context: where the backups stand, for the admin's
    /// `backups` tab and the metrics.
    handle: BackupsHandle,
}

impl Plugin for DbEmbeddedBackup {
    type Config = Settings;
    type Provides = ProvidesContext<BackupsHandle>;
    const NAME: &'static str = "db_embedded_backup";

    fn new(settings: Settings) -> Self {
        Self {
            settings,
            prepared: None,
            backups: None,
            fenced: Arc::new(AtomicBool::new(false)),
            handle: BackupsHandle::new(),
        }
    }

    fn configure(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let environment = environment();
        if !backs_up(&environment) {
            crate::plugins::say!(
                info,
                "db_embedded_backup: off in {environment}: the development server is shared"
            );
            self.handle.set_off(format!(
                "db_embedded_backup is off in {environment}: the development server is shared \
                 by every process on its directory, the tests included\n\
                 help: the backups run outside development and test, where db_embedded runs \
                 in production mode"
            ));
            return Ok(());
        }
        let refused = |e: BackupError| PluginError::new(format!("[db_embedded_backup] {e}"));
        let settings = self.settings.parse().map_err(refused)?;
        let client = lc
            .services()
            .get::<SuperuserClient>()
            .cloned()
            .ok_or_else(|| {
                PluginError::new(
                    "[db_embedded_backup] the embedded server published no superuser client, \
                     so it does not archive its WAL\n\
                     help: register db_embedded before db_embedded_backup in \
                     src/plugins/mod.rs, and keep the `archive_wal` line in `register!`",
                )
            })?;
        let bucket = bucket(lc, &settings.store)?;
        let (mut archiver, base) =
            Backups::configs(&settings, client, Arc::new(log)).map_err(refused)?;
        let fenced = Arc::clone(&self.fenced);
        archiver.on_fence = Some(Arc::new(move |_| fenced.store(true, Ordering::Release)));
        self.prepared = Some((bucket, archiver, base));
        // A store outage never fails `/readyz` (E18); the fence does (E23).
        let fenced = Arc::clone(&self.fenced);
        lc.ready_when(move || {
            let fenced = fenced.load(Ordering::Acquire);
            async move {
                if fenced {
                    return Err("fenced: another server took this backup chain over\n\
                                help: stop this instance, and rebuild it from the store with \
                                `db-recover --latest` on a new volume"
                        .to_string());
                }
                Ok(())
            }
        });
        Ok(())
    }
@METRICS@
    fn start(&mut self, _lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let Some((bucket, archiver, base)) = self.prepared.take() else {
            return Ok(());
        };
        let chain = archiver.chain.root().to_string();
        let backups = Backups::start(bucket, archiver, base)
            .map_err(|e| PluginError::new(format!("[db_embedded_backup] {e}")))?;
        crate::plugins::say!(info, "db_embedded_backup: archiving to {chain}");
        self.handle.set_running(backups.monitor());
        self.backups = Some(backups);
        Ok(())
    }

    fn begin_shutdown(&mut self, _sd: &mut ShutdownCx<'_>) -> Result<(), PluginError> {
        // Before `db_embedded` stops the server, in `shutdown`. A put in
        // flight is dropped; its spool file waits for the next start.
        if let Some(backups) = self.backups.take() {
            self.handle.set_stopped();
            backups.stop();
        }
        Ok(())
    }

    fn provide(&self, cx: &mut ContextBuilder) {
        cx.insert(self.handle.clone());
    }
}
@STORE@
/// What the backup commands read, with the application stopped: the
/// settings, the store's bucket and the embedded server's config.
pub struct ForCommands {
    /// `[db_embedded_backup]`, checked.
    pub settings: BackupSettings,
    /// The bucket under `store`.
    pub bucket: Arc<dyn Bucket>,
    /// `[db_embedded]`, as the server reads it.
    pub embedded: EmbeddedConfig,
    /// The `identity` secret; empty when none is set.
    identity: String,
}

/// [`ForCommands`] from every settings layer.
pub fn for_commands() -> anyhow::Result<ForCommands> {
    let layers = crate::plugins::layers().map_err(anyhow::Error::msg)?;
    let raw = crate::plugins::db_embedded_backup_settings(&layers).map_err(anyhow::Error::msg)?;
    let settings = raw.parse()?;
    let bucket = store_bucket(&layers, &settings.store)?;
    let embedded = crate::plugins::db_embedded::config_from_layers()?;
    Ok(ForCommands {
        settings,
        bucket,
        embedded,
        identity: raw.identity,
    })
}

impl ForCommands {
    /// The text of the `age` identity: the file `--identity-file` names,
    /// else the `identity` secret. Empty for a chain stored with
    /// `encryption = "none"`.
    pub fn identity(&self, file: Option<&Path>) -> anyhow::Result<String> {
        let Some(file) = file else {
            return Ok(self.identity.clone());
        };
        std::fs::read_to_string(file).map_err(|e| {
            anyhow::anyhow!(
                "cannot read the identity file {}: {e}\n\
                 help: give the file `age-keygen` wrote, readable by this user",
                file.display()
            )
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn backups_run_outside_development_and_test() {
        assert!(!super::backs_up("development"));
        assert!(!super::backs_up("test"));
        assert!(super::backs_up("production"));
        assert!(super::backs_up("staging"));
    }

    #[test]
    fn encryption_needs_a_recipient_or_none_typed() {
        let refused = super::Settings::default()
            .parse()
            .expect_err("no recipient");
        assert!(refused.to_string().contains("help:"), "{refused}");
        let plain = super::Settings {
            encryption: "none".to_string(),
            ..super::Settings::default()
        };
        let settings = plain.parse().expect("none is typed");
        assert_eq!(settings.store, "backups");
        assert_eq!(settings.retain_min, 2);
    }
}
"##;

/// `src/commands/db_backups.rs`.
const DB_BACKUPS_RS: &str = r#"//! `db-backups` -- the backup chains in the store, with their recovery
//! window. It needs no identity, and the application may run.
//!
//! Ordinary project code: rename it or delete it, and delete its line in
//! `src/commands/mod.rs`.

use brocanth_command::{anyhow, clap, cmd, Command, Context};

/// List the backups in the store and the window a restore can reach
#[cmd]
#[derive(clap::Args)]
pub struct DbBackups {}

impl Command for DbBackups {
    fn run(self, ctx: &mut Context) -> anyhow::Result<()> {
        // The config files resolve from the project root.
        std::env::set_current_dir(ctx.root())?;
        let backups = crate::plugins::db_embedded_backup::for_commands()?;
        let text = brocanth_db_backup::db_backups(backups.bucket, &backups.settings.prefix)?;
        print!("{text}");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    /// A store on a disk with no chain yet: what a project shows before
    /// its first start in production.
    #[test]
    fn an_empty_disk_store_holds_no_chain() {
        let root = std::env::temp_dir().join(format!("db-backups-{}", std::process::id()));
        let bucket = brocanth_storage::FsBucket::open(&root).expect("a disk store");
        let text = brocanth_db_backup::db_backups(Arc::new(bucket), "");
        std::fs::remove_dir_all(&root).expect("the store is deleted");
        let text = text.expect("a listing");
        assert!(text.contains("no backup chain"), "{text}");
        assert!(text.contains("help:"), "{text}");
    }
}
"#;

/// `src/commands/db_recover.rs`.
const DB_RECOVER_RS: &str = r#"//! `db-recover` -- the embedded cluster restored from the store to a time,
//! an LSN or the end of the archive.
//!
//! Stop the application first: the command refuses a running server. It
//! restores into `data.restore/`, replays the WAL, and swaps it in; the old
//! cluster stays as `data.before-<time>/`. A failure leaves `data/` as it
//! was.
//!
//! ```text
//! cargo run -- db-recover --to 2026-12-06T10:15:00Z --identity-file /secure/backup.key
//! cargo run -- db-recover --latest --identity-file /secure/backup.key
//! cargo run -- db-recover --resume
//! ```
//!
//! Ordinary project code: rename it or delete it, and delete its line in
//! `src/commands/mod.rs`.

use std::path::PathBuf;

use brocanth_command::{anyhow, clap, cmd, Command, Context};
use brocanth_db_backup::{parse_identities, RecoverConfig, RecoveryTarget};

/// Restore the embedded database from the store to a point in time
#[cmd]
#[derive(clap::Args)]
pub struct DbRecover {
    /// Replay to this time: RFC 3339 with a zone, such as 2026-12-06T10:15:00Z
    #[arg(long, value_name = "TIME")]
    to: Option<String>,
    /// Replay to this WAL position, such as 0/4A000060
    #[arg(long, value_name = "LSN")]
    lsn: Option<String>,
    /// Replay to the end of the archive: after the loss of a volume
    #[arg(long)]
    latest: bool,
    /// The age identity file; without it, the `identity` secret
    #[arg(long, value_name = "FILE")]
    identity_file: Option<PathBuf>,
    /// Start from this base backup, as `db-backups` names it
    #[arg(long, value_name = "ID")]
    backup: Option<String>,
    /// The cluster to restore, when the store holds several
    #[arg(long, value_name = "ID")]
    system_identifier: Option<u64>,
    /// Finish a swap a crash cut short, and nothing else
    #[arg(long)]
    resume: bool,
}

impl Command for DbRecover {
    fn run(self, ctx: &mut Context) -> anyhow::Result<()> {
        let file = self.identity_file.map(std::path::absolute).transpose()?;
        // The config files resolve from the project root.
        std::env::set_current_dir(ctx.root())?;
        let backups = crate::plugins::db_embedded_backup::for_commands()?;
        if self.resume {
            print!("{}", brocanth_db_backup::recover_resume(&backups.embedded)?);
            return Ok(());
        }
        let target = RecoveryTarget::parse(self.to.as_deref(), self.lsn.as_deref(), self.latest)?;
        let identity = backups.identity(file.as_deref())?;
        let identities = if identity.trim().is_empty() {
            Vec::new()
        } else {
            parse_identities(&identity)?
        };
        let mut config = RecoverConfig::new(
            backups.embedded,
            backups.settings.prefix,
            target,
            identities,
        );
        config.backup = self.backup;
        config.system_identifier = self.system_identifier;
        let recovered = brocanth_db_backup::recover(backups.bucket, &config)?;
        print!("{}", recovered.render());
        Ok(())
    }
}
"#;

/// `src/commands/db_backup_verify.rs`.
const DB_BACKUP_VERIFY_RS: &str = r#"//! `db-backup-verify` -- a backup proved by a restore into a temporary
//! directory: `pg_verifybackup`, a replay, and checks on the started server.
//!
//! It changes no cluster under `[db_embedded] dir`; it runs the binaries
//! there, installed from the archive when missing. Run it where the
//! identity is, on a schedule: a CI job or a cron on another host.
//!
//! Ordinary project code: rename it or delete it, and delete its line in
//! `src/commands/mod.rs`.

use std::path::PathBuf;

use brocanth_command::{anyhow, clap, cmd, Command, Context};
use brocanth_db_backup::{parse_identities, VerifyConfig};

/// Prove a backup in the store by restoring it into a temporary directory
#[cmd]
#[derive(clap::Args)]
pub struct DbBackupVerify {
    /// The age identity file; without it, the `identity` secret
    #[arg(long, value_name = "FILE")]
    identity_file: Option<PathBuf>,
    /// Check this base backup to its consistent point; without it, the
    /// newest, to the end of the archive
    #[arg(long, value_name = "ID")]
    backup: Option<String>,
    /// The cluster to check, when the store holds several
    #[arg(long, value_name = "ID")]
    system_identifier: Option<u64>,
    /// Where the temporary restore goes; without it, the system's
    /// temporary directory
    #[arg(long, value_name = "DIR")]
    work_dir: Option<PathBuf>,
}

impl Command for DbBackupVerify {
    fn run(self, ctx: &mut Context) -> anyhow::Result<()> {
        let file = self.identity_file.map(std::path::absolute).transpose()?;
        let work_dir = self.work_dir.map(std::path::absolute).transpose()?;
        // The config files resolve from the project root.
        std::env::set_current_dir(ctx.root())?;
        let backups = crate::plugins::db_embedded_backup::for_commands()?;
        let identity = backups.identity(file.as_deref())?;
        let identities = if identity.trim().is_empty() {
            Vec::new()
        } else {
            parse_identities(&identity)?
        };
        let mut config = VerifyConfig::new(backups.embedded, backups.settings.prefix, identities);
        config.backup = self.backup;
        config.system_identifier = self.system_identifier;
        if let Some(work_dir) = work_dir {
            config.work_dir = work_dir;
        }
        let verified = brocanth_db_backup::verify_backup(backups.bucket, &config)?;
        print!("{}", verified.render());
        Ok(())
    }
}
"#;

const AGENTS: &str = r#"
## Backups of the embedded database

`src/plugins/db_embedded_backup/mod.rs` backs up the embedded server to
the named store `[db_embedded_backup] store` (`backups`), outside
`development` and `test`: each finished WAL file within `archive_timeout`
(60 s), and a base backup each `base_backup_every` (24 h). Retention keeps
`retain_days` (7) of them, and at least `retain_min` (2). Every object is
compressed with zstd and encrypted with `age` to `recipients`.

- The recipients are public keys and may sit in the config file. The
  identity (the private key) decrypts every backup: keep it off the
  serving host, in a secret store, and give two recipients so a lost key
  is not a lost history. `encryption = "none"` must be typed.
- The store must not be the database it backs up, nor share its volume:
  use `storage-s3`, `storage-gcs` or `storage-azure`, keep the bucket's own
  encryption on, set its lifecycle rule to abort incomplete multipart
  uploads after one day, and keep any object lock shorter than
  `retain_days`.
- A store outage never fails `/readyz`. Watch the log: an error each
  minute past `max_archive_lag` (15 min). A `fenced` readiness failure
  means another server took this backup chain over: stop this instance.
- `db-backups` lists the chains and the recovery window; it needs no
  identity. `db-recover --to <time> --identity-file <file>` restores, with
  the application stopped; the old cluster stays as `data.before-<time>/`.
- Schedule `db-backup-verify --identity-file <file>` where the identity
  is (a CI job, a cron on another host): only a restore proves a backup.
- With the admin, the `backups` tab shows the window, the gaps, the
  archiver and the fence; `backups.edit` may press "Back up now". With
  `observability-metrics`, alert on `brocanth_db_archive_lag_seconds` past
  900 and on `brocanth_db_base_backup_age_seconds` past twice
  `base_backup_every`.

An operator who wants pgBackRest or WAL-G removes this module and sets
`archive_command` through `[db_embedded] server_settings`. See
`docs/modules/db-embedded-backup.md` in brocanth.
"#;
