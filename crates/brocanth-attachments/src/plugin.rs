//! [`AttachmentsPlugin`]: the store on every request context, and the
//! table created at the first readiness check.

use std::sync::{Arc, OnceLock};

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};
use brocanth::plugin_context::{ContextBuilder, ContextItem, ProvidesContext};
use brocanth::plugin_hooks::{
    Flow, HookRegistrar, HookSource, OnRequest, Request, RequestHook, RequestState,
};
use brocanth::plugin_order::{Order, Phase};
use brocanth_middleware::CsrfConfig;
use brocanth_storage::index::FileIndex;

use crate::lift::CsrfLift;
use crate::store::Attachments;

impl ContextItem for Attachments {}

/// The settings: `[attachments]` in a config file.
#[derive(Clone, Debug)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(default, deny_unknown_fields)
)]
pub struct AttachmentsConfig {
    /// Create the table on the first readiness check.
    pub migrate: bool,
    /// The paths whose plain upload forms get the CSRF lift
    /// ([`CsrfLift`]): code, not a setting, because a path is a page the
    /// code wrote.
    #[cfg_attr(feature = "config", serde(skip))]
    pub lift: Vec<String>,
}

impl AttachmentsConfig {
    /// The CSRF lift on `paths` and below each: the pages that take a file
    /// from a plain form.
    #[must_use]
    pub fn lift_on(mut self, paths: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.lift = paths.into_iter().map(Into::into).collect();
        self
    }
}

impl Default for AttachmentsConfig {
    fn default() -> Self {
        Self {
            migrate: true,
            lift: Vec::new(),
        }
    }
}

/// Puts an [`Attachments`] on every request context.
///
/// It needs the `db` plugin's pool and the files index of
/// `storage-index`, both registered before it. The first readiness check
/// creates the table (with `migrate`) and reads it, so a missing table
/// stops the start with a `help:` line rather than the first request.
pub struct AttachmentsPlugin {
    config: AttachmentsConfig,
    store: Option<Attachments>,
    /// Filled at `after_config`, from the CSRF plugin's field and header.
    /// The hook is installed before that, whenever `lift` names a path.
    lift: Arc<OnceLock<CsrfLift>>,
}

impl AttachmentsPlugin {
    /// The settings this plugin was built with.
    pub fn config(&self) -> &AttachmentsConfig {
        &self.config
    }
}

impl Plugin for AttachmentsPlugin {
    type Config = AttachmentsConfig;
    type Provides = ProvidesContext<Attachments>;
    /// Also the configuration section.
    const NAME: &'static str = "attachments";
    const INSTALLS_HOOKS: bool = true;

    fn new(config: AttachmentsConfig) -> Self {
        Self {
            config,
            store: None,
            lift: Arc::default(),
        }
    }

    fn after_config(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        if self.config.lift.is_empty() {
            return Ok(());
        }
        // The field and the header are the CSRF plugin's, read here so
        // they cannot drift from the check.
        let Some(csrf) = lc.services().get::<CsrfConfig>() else {
            return Err(PluginError::new(
                "[attachments] no CSRF check is registered, so any site could post files to the \
                 upload pages\nhelp: register `brocanth_middleware::Csrf` with `plugin_hooking` \
                 in src/plugins/mod.rs",
            ));
        };
        let Some(header) = csrf.header.clone() else {
            return Err(PluginError::new(
                "[attachments] [csrf] header is unset, so an upload form's token has no way to \
                 the check\nhelp: set `header` under [csrf], such as \"x-csrf-token\"",
            ));
        };
        let _ = self.lift.set(CsrfLift::new(
            csrf.field.clone(),
            &header,
            self.config.lift.clone(),
        )?);
        Ok(())
    }

    fn before_start(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let db = lc.require_service::<brocanth_db::Db>()?.clone();
        let index = lc.services().get::<FileIndex>().cloned().ok_or_else(|| {
            PluginError::new(
                "attachments: no files index on the services\n\
                     help: register the `storage_index` plugin before the attachments plugin",
            )
        })?;
        let store = Attachments::new(db, index);
        self.store = Some(store.clone());
        let migrate = self.config.migrate;
        let migrated = Arc::new(tokio::sync::OnceCell::new());
        lc.ready_when(move || {
            let store = store.clone();
            let migrated = Arc::clone(&migrated);
            async move {
                if migrate {
                    migrated
                        .get_or_try_init(|| store.migrate())
                        .await
                        .map_err(|e| {
                            format!(
                                "[attachments] creating the table: {e}\n\
                                 help: check `[db] url`; with `migrate = false`, run \
                                 `brocanth_attachments::SCHEMA` in a migration"
                            )
                        })?;
                }
                store.probe().await.map_err(|e| {
                    format!(
                        "[attachments] reading the table: {e}\n\
                         help: with `migrate = false`, the `brocanth_attachments` table must \
                         exist: run `brocanth_attachments::SCHEMA` in a migration"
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

impl HookSource for AttachmentsPlugin {
    type Families = OnRequest;

    fn install_hooks(&self, registrar: &mut HookRegistrar<'_>) -> Result<(), PluginError> {
        if !self.config.lift.is_empty() {
            // `Guard`: the CSRF check refuses last in that phase, so the
            // token this hook copies out of the form is there when it reads.
            let late = Late(Arc::clone(&self.lift));
            registrar.request("lift", Phase::Guard, Order::new(), late);
        }
        Ok(())
    }
}

/// The lift, once `after_config` built it. Before that, and in a plugin
/// that was never configured, it lets every request through unchanged.
struct Late(Arc<OnceLock<CsrfLift>>);

impl RequestHook for Late {
    fn before_dispatch(
        &self,
        request: &mut Request,
        _state: &mut RequestState,
    ) -> Result<Flow, PluginError> {
        if let Some(lift) = self.0.get() {
            lift.lift(request);
        }
        Ok(Flow::Continue)
    }
}
