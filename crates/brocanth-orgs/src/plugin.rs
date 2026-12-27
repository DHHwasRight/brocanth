//! [`OrgsPlugin`]: the store on every request context, and the tables
//! created at the first readiness check.

use std::sync::Arc;

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};
use brocanth::plugin_context::{ContextBuilder, ContextItem, ProvidesContext};

use crate::store::OrgStore;

impl ContextItem for OrgStore {}

/// The settings: `[orgs]` in a config file.
#[derive(Clone, Debug)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(default, deny_unknown_fields)
)]
pub struct OrgsConfig {
    /// Create the tables on the first readiness check.
    pub migrate: bool,
    /// How many days an invitation works, 1 to 90.
    pub invitation_days: i64,
}

impl Default for OrgsConfig {
    fn default() -> Self {
        Self {
            migrate: true,
            invitation_days: 7,
        }
    }
}

/// Puts an [`OrgStore`] on every request context.
///
/// It needs the `db` plugin's pool, registered before it. The first
/// readiness check creates the tables (with `migrate`) and reads one, so a
/// missing table stops the start with a `help:` line rather than the first
/// request.
pub struct OrgsPlugin {
    config: OrgsConfig,
    store: Option<OrgStore>,
}

impl OrgsPlugin {
    /// The settings this plugin was built with.
    pub fn config(&self) -> &OrgsConfig {
        &self.config
    }
}

impl Plugin for OrgsPlugin {
    type Config = OrgsConfig;
    type Provides = ProvidesContext<OrgStore>;
    /// Also the configuration section.
    const NAME: &'static str = "orgs";

    fn new(config: OrgsConfig) -> Self {
        Self {
            config,
            store: None,
        }
    }

    fn configure(&mut self, _lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        if !(1..=90).contains(&self.config.invitation_days) {
            return Err(PluginError::new(format!(
                "[orgs] invitation_days is {}, out of range\n\
                 help: set invitation_days to 1 to 90 under [orgs]",
                self.config.invitation_days
            )));
        }
        Ok(())
    }

    fn before_start(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let db = lc.require_service::<brocanth_db::Db>()?.clone();
        let store = OrgStore::configured(db.clone(), self.config.clone());
        self.store = Some(store.clone());
        let migrate = self.config.migrate;
        let migrated = Arc::new(tokio::sync::OnceCell::new());
        lc.ready_when(move || {
            let store = store.clone();
            let db = db.clone();
            let migrated = Arc::clone(&migrated);
            async move {
                if migrate {
                    migrated
                        .get_or_try_init(|| store.migrate())
                        .await
                        .map_err(|e| {
                            format!(
                                "[orgs] creating the tables: {e}\n\
                                 help: check `[db] url`; with `migrate = false`, run \
                                 `brocanth_orgs::SCHEMA` in a migration"
                            )
                        })?;
                }
                brocanth_db::sqlx::query("SELECT 1 FROM brocanth_org_invitations LIMIT 1")
                    .execute(db.pool())
                    .await
                    .map(drop)
                    .map_err(|e| {
                        format!(
                            "[orgs] reading the tables: {e}\n\
                             help: with `migrate = false`, the `brocanth_orgs` tables must \
                             exist: run `brocanth_orgs::SCHEMA` in a migration"
                        )
                    })
            }
        });
        Ok(())
    }

    fn provide(&self, cx: &mut ContextBuilder) {
        // Nothing before `before_start`, so a page on a hand-built context
        // gets `None`, not a store over no pool.
        if let Some(store) = &self.store {
            cx.insert(store.clone());
        }
    }
}
