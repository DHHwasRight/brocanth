//! The configuration, as a tab in `brocanth-admin`.
//!
//! One screen, read only, and that is the useful half of PocketBase's
//! settings page (`docs/backoffice.md` P7). The values came from files on
//! disk, so showing them answers the question an operator actually has at
//! three in the morning: *which configuration is this process running*. Not
//! "which configuration is in git", and not "which configuration the deploy
//! was supposed to write" — this one, in this process, with the file and the
//! line that decided each value.
//!
//! # Why it is read only
//!
//! There is no hot reload, on purpose: `lib.rs` sets out why. A plugin is
//! *built* from its configuration, so a value changed under a running process
//! turns every `&Config` into a lock and every `Plugin::new(config)` into a
//! lie. A form here would either not take effect, which is worse than no
//! form, or demand the lock. Restarting is the supported way to change a
//! configuration, and this tab is how you check what the restart gave you.
//!
//! # Secrets
//!
//! Every value goes through [`Redaction`] before it reaches the page, and so
//! does every `was ...` layer under it, because a password that was
//! overridden is still a password. A tab that printed a database URL with a
//! password in it would be a disclosure bug wearing a feature's clothes. The
//! rule, and the two alternatives it beat, are in [`crate::redact`].
//!
//! # Across the backoffice wire
//!
//! [`SettingsData`] is the tab's data contract (docs/backoffice.md §8.4,
//! S9): the merged tree with the provenance of each node, already redacted.
//! A standalone backoffice binary does not hold the application's
//! configuration, so the application sends it. It redacts before it sends:
//! no secret crosses (P7). [`SettingsSource`] answers in the process that
//! holds the configuration, [`RemoteSettings`] reads through the wire, and
//! [`SettingsServe`] answers there. The one call needs `settings.read`.
//!
//! # What is not here
//!
//! **Plugin defaults.** The panel is constructed before `AppBuilder::build()`,
//! and a plugin's defaults only become part of the document inside
//! [`ConfigPlugin::configure`](crate::ConfigPlugin), which runs after. So this
//! screen shows the configuration **as found** — the files and the
//! environment — and says so. `Effective::dump()` is the one with the
//! defaults under it, and an application that wants them on a screen can
//! print that.
//!
//! **Any button.** Nothing here changes anything, so
//! [`PanelRequest::can_act`] is not read: a reader and an operator see the
//! same page.

use std::sync::Arc;

use async_trait::async_trait;
use brocanth_admin::admin::AdminError;
use brocanth_admin::panel::remote::{PanelServe, PanelWire};
use brocanth_admin::panel::{Panel, PanelPage, PanelRequest};
use brocanth_admin::policy::{Level, Principal};
use brocanth_admin::view::render;
use serde::{Deserialize, Serialize};

use crate::config::{Config, Source};
use crate::redact::Redaction;
use crate::value::{Provenance, Value};

/// The panel's stylesheet, built from `style/panel.css`. Inlined by the
/// screen, because the admin mounts no asset route and a panel is in no
/// position to add one. See `style/README.md`.
pub(crate) const STYLE: &str = include_str!("admin.css");

/// The tab's key when nothing says else: its RBAC resource, and its name
/// on the backoffice wire.
pub const TAB: &str = "settings";

/// What the settings tab reads (docs/backoffice.md §8.4, S9).
#[async_trait]
pub trait SettingsData: Send + Sync + 'static {
    /// The configuration as the screen shows it, every value redacted.
    ///
    /// # Errors
    ///
    /// The failure as text, with a `help:` line.
    async fn read(&self, who: &Principal<'_>) -> Result<SettingsCtx, String>;
}

/// One call of the settings contract. There is one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingsCall {
    /// [`SettingsData::read`]. Needs `settings.read`.
    Read,
}

/// The configuration of this process and the rule that redacts it: the
/// settings tab's data side.
#[derive(Clone)]
pub struct SettingsSource {
    config: Config,
    redaction: Redaction,
}

impl std::fmt::Debug for SettingsSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SettingsSource")
    }
}

impl SettingsSource {
    /// `config`, redacted by `redaction`.
    pub fn new(config: Config, redaction: Redaction) -> SettingsSource {
        SettingsSource { config, redaction }
    }
}

#[async_trait]
impl SettingsData for SettingsSource {
    async fn read(&self, _who: &Principal<'_>) -> Result<SettingsCtx, String> {
        Ok(self.settings())
    }
}

/// The data side of the settings tab on the backoffice wire.
pub struct SettingsServe(Arc<dyn SettingsData>);

impl SettingsServe {
    /// Serves `data`.
    pub fn new(data: Arc<dyn SettingsData>) -> SettingsServe {
        SettingsServe(data)
    }

    /// As the wire server takes it.
    pub fn shared(self) -> Arc<dyn PanelServe> {
        Arc::new(self)
    }
}

impl std::fmt::Debug for SettingsServe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SettingsServe")
    }
}

fn decode(call: &str) -> Result<SettingsCall, String> {
    serde_json::from_str(call).map_err(|e| format!("a settings call did not decode: {e}"))
}

#[async_trait]
impl PanelServe for SettingsServe {
    fn level(&self, call: &str) -> Result<Level, String> {
        decode(call).map(|_| Level::Read)
    }

    async fn serve(&self, who: &Principal<'_>, call: &str) -> Result<String, String> {
        let SettingsCall::Read = decode(call)?;
        let view = self.0.read(who).await?;
        serde_json::to_string(&view).map_err(|e| format!("a settings answer did not encode: {e}"))
    }
}

/// The settings tab's data in another process, through the backoffice wire.
pub struct RemoteSettings {
    wire: Arc<dyn PanelWire>,
    tab: String,
}

impl RemoteSettings {
    /// The configuration behind `wire`, at the tab `tab`.
    pub fn new(wire: Arc<dyn PanelWire>, tab: impl Into<String>) -> RemoteSettings {
        RemoteSettings {
            wire,
            tab: tab.into(),
        }
    }
}

impl std::fmt::Debug for RemoteSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteSettings")
    }
}

#[async_trait]
impl SettingsData for RemoteSettings {
    async fn read(&self, who: &Principal<'_>) -> Result<SettingsCtx, String> {
        let call = serde_json::to_string(&SettingsCall::Read)
            .map_err(|e| format!("a settings call did not encode: {e}"))?;
        let answer = self.wire.send(who, &self.tab, call).await?;
        serde_json::from_str(&answer).map_err(|e| format!("a settings answer did not decode: {e}"))
    }
}

/// Where the tab reads the configuration.
enum Origin {
    /// This process's.
    Here(Box<SettingsSource>),
    /// Any data side: another process, through the wire.
    Data(Arc<dyn SettingsData>),
}

/// The configuration as a tab.
///
/// ```ignore
/// let config = Loader::new("my_app").load()?;
/// AdminConfig::new().panel(SettingsPanel::new(config.clone()))
/// ```
///
/// It is the same document the application installed with
/// [`with_config`](crate::AppBuilderConfigExt::with_config), so the tab shows
/// what the plugins were built from and not a second reading of the files.
pub struct SettingsPanel {
    origin: Origin,
    key: String,
    label: String,
}

impl SettingsPanel {
    /// The panel, at `settings`, labelled "Settings".
    pub fn new(config: Config) -> Self {
        Self {
            origin: Origin::Here(Box::new(SettingsSource::new(config, Redaction::standard()))),
            key: TAB.to_string(),
            label: "Settings".to_string(),
        }
    }

    /// A tab over any [`SettingsData`]: [`RemoteSettings`] in the
    /// backoffice binary, which reads the application's configuration
    /// through the wire.
    pub fn over(data: Arc<dyn SettingsData>) -> Self {
        Self {
            origin: Origin::Data(data),
            key: TAB.to_string(),
            label: "Settings".to_string(),
        }
    }

    /// A different key, for an application that already has a `settings`
    /// model.
    #[must_use]
    pub fn at(mut self, key: impl Into<String>) -> Self {
        self.key = key.into();
        self
    }

    /// A different tab label. "Configuration" is the other usual one.
    #[must_use]
    pub fn labelled(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// A different redaction rule, for an application whose own vocabulary
    /// the standard one does not know: `.redacting(Redaction::standard().
    /// also("sas"))`.
    ///
    /// [`Redaction::none`] is accepted and is a decision somebody took on
    /// purpose. It puts secrets on a web page.
    #[must_use]
    pub fn redacting(mut self, redaction: Redaction) -> Self {
        if let Origin::Here(source) = &mut self.origin {
            source.redaction = redaction;
        }
        self
    }
}

#[async_trait]
impl Panel for SettingsPanel {
    fn key(&self) -> &str {
        &self.key
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn serve(&self) -> Option<Arc<dyn PanelServe>> {
        match &self.origin {
            Origin::Here(source) => Some(SettingsServe::new(Arc::new((**source).clone())).shared()),
            Origin::Data(_) => None,
        }
    }

    fn remote(&self, wire: Arc<dyn PanelWire>) -> Option<Arc<dyn Panel>> {
        Some(Arc::new(
            SettingsPanel::over(Arc::new(RemoteSettings::new(wire, self.key.clone())))
                .at(self.key.clone())
                .labelled(self.label.clone()),
        ))
    }

    async fn render(&self, r: PanelRequest<'_>) -> Result<Option<PanelPage>, AdminError> {
        // Nothing here changes anything, so a POST is not a button this panel
        // forgot to handle: it is a request this panel does not serve.
        if r.post || !r.path.is_empty() {
            return Ok(None);
        }
        let read = match &self.origin {
            Origin::Here(source) => source.read(&r.principal).await,
            Origin::Data(data) => data.read(&r.principal).await,
        };
        let ctx = match read {
            Ok(ctx) => ctx,
            Err(e) => {
                return Ok(Some(PanelPage::body(
                    "Settings",
                    format!(
                        "<p role=\"alert\">The configuration could not be read: {}</p>",
                        escape(&e)
                    ),
                )))
            }
        };
        let html = render(
            &|ctx: &SettingsCtx, w: &mut rsx::Writer<'_>| {
                use rsx::Template as _;
                crate::admin_templates::settings::Settings { ctx }.render(w)
            },
            &ctx,
        )?;
        Ok(Some(PanelPage::body("Settings", html)))
    }
}

impl SettingsSource {
    fn settings(&self) -> SettingsCtx {
        let config = &self.config;
        let mut keys = 0usize;
        let mut hidden = 0usize;

        let sections = config
            .root()
            .as_table()
            .map(|table| {
                table
                    .iter()
                    .map(|(name, section)| {
                        let rows: Vec<KeyRow> = section
                            .leaves()
                            .into_iter()
                            .map(|(leaf, value)| {
                                let path = match leaf.is_empty() {
                                    true => name.clone(),
                                    false => format!("{name}.{leaf}"),
                                };
                                let row = self.key_row(path, value);
                                keys += 1;
                                if row.redacted {
                                    hidden += 1;
                                }
                                row
                            })
                            .collect();
                        SectionCard {
                            name: name.clone(),
                            rows,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        SettingsCtx {
            app: config.app().as_str().to_string(),
            env: config.env().to_string(),
            sources: self.source_rows(),
            sections,
            summary: format!(
                "{keys} {}",
                match keys {
                    1 => "key",
                    _ => "keys",
                }
            ),
            hidden: match hidden {
                0 => None,
                1 => Some("1 value is hidden.".to_string()),
                n => Some(format!("{n} values are hidden.")),
            },
        }
    }

    fn key_row(&self, path: String, value: &Value) -> KeyRow {
        let shown = self.redaction.show(&path, value);
        KeyRow {
            redacted: shown.is_redacted(),
            reason: shown.reason.map(|r| r.as_str().to_string()),
            value: shown.text,
            origin: self.origin(value.provenance()),
            // The `was` lines are the layering, which is the point of the
            // screen: "it is 8080, it was 3100 in the YAML" is one glance.
            // They are redacted too, because an overridden password is still
            // a password.
            history: value
                .shadowed()
                .iter()
                .map(|earlier| Layer {
                    value: self.redaction.show(&path, earlier).text,
                    origin: self.origin(earlier.provenance()),
                })
                .collect(),
            path,
        }
    }

    fn source_rows(&self) -> Vec<SourceRow> {
        let mut rows = Vec::new();
        let vars = self.config.env_vars();
        if !vars.is_empty() {
            rows.push(SourceRow {
                rank: (rows.len() + 1).to_string(),
                origin: "environment".to_string(),
                what: format!("{}_*", self.config.app().as_str().to_ascii_uppercase()),
                detail: plural(vars.len(), "variable", "variables"),
                variables: vars.to_vec(),
            });
        }
        for source in self.config.sources() {
            rows.push(SourceRow {
                rank: (rows.len() + 1).to_string(),
                origin: source.origin.to_string(),
                what: source.path.display().to_string(),
                detail: source.format.to_string(),
                variables: Vec::new(),
            });
        }
        rows
    }

    /// A file origin as `[2] production.yaml:5`; everything else as itself.
    ///
    /// The same shape as [`Dump`](crate::Dump)'s, and for the same reason: an
    /// absolute deployment path is often eighty characters, and the number
    /// carries it, printed once, in the sources table at the top.
    fn origin(&self, from: &Provenance) -> String {
        match from {
            Provenance::File { file, line, .. } => {
                let name = file.path.file_name().map_or_else(
                    || file.path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                match self.source_number(file) {
                    Some(n) => format!("[{n}] {name}:{line}"),
                    None => format!("{name}:{line}"),
                }
            }
            other => other.to_string(),
        }
    }

    fn source_number(&self, file: &Source) -> Option<usize> {
        let offset = usize::from(!self.config.env_vars().is_empty());
        self.config
            .sources()
            .iter()
            .position(|s| s.path == file.path)
            .map(|i| i + 1 + offset)
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn plural(n: usize, one: &str, many: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        _ => format!("{n} {many}"),
    }
}

// ---------------------------------------------------------------------------
// What the template is given
// ---------------------------------------------------------------------------
//
// Every field is already a string the screen prints. No formatting happens in
// the template, and no redaction happens there either: a value reaches a
// template only after `Redaction` has seen it, so a replaced template cannot
// reintroduce the disclosure.

/// One of the layered sources, highest precedence first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRow {
    /// Its number, which the origin column cites.
    pub rank: String,
    /// "environment", "env var", "system dir", "working dir", "config dir".
    pub origin: String,
    /// The path, or the environment prefix.
    pub what: String,
    /// The parser that read it, or how many variables it contributed.
    pub detail: String,
    /// The names of the variables, for the environment row. Names only: a
    /// variable's *value* is a key in the table below and is redacted there.
    pub variables: Vec<String>,
}

/// One layer a value beat.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layer {
    /// What it was.
    pub value: String,
    /// Which file, line or variable set it.
    pub origin: String,
}

/// One key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRow {
    /// The dotted path, in full, so a line can be grepped and pasted.
    pub path: String,
    /// The value, already redacted if it needed to be.
    pub value: String,
    /// Whether something was taken out.
    pub redacted: bool,
    /// Which rule took it out.
    pub reason: Option<String>,
    /// Where the winning value came from.
    pub origin: String,
    /// Every layer it beat, nearest first.
    pub history: Vec<Layer>,
}

/// One section.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionCard {
    /// The section name, as `[name]`.
    pub name: String,
    /// Its keys, in name order.
    pub rows: Vec<KeyRow>,
}

/// The screen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsCtx {
    /// The application's canonical name.
    pub app: String,
    /// The environment it was loaded for.
    pub env: String,
    /// The layered sources, highest precedence first.
    pub sources: Vec<SourceRow>,
    /// One card per section.
    pub sections: Vec<SectionCard>,
    /// "27 keys".
    pub summary: String,
    /// How many values were hidden, when any were.
    pub hidden: Option<String>,
}
