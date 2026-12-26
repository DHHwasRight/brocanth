#![cfg_attr(feature = "runtime", doc = include_str!("../README.md"))]
//!
//! # Decisions
//!
//! - **Inert in a release build, by the compiler.** [`ACTIVE`] is
//!   `cfg!(debug_assertions)`. False, the plugin installs no hook, so no
//!   response is ever rewritten, whatever the settings say. A release build
//!   that keeps the module by mistake shows nothing; `check --deploy`
//!   catches the mistake before that.
//! - **A response hook, not a page.** The panel goes into every HTML answer
//!   (a 404 too) before `</body>`, by the rule the analytics beacon and the
//!   consent banner follow. A fragment (`dp-partial`) gets nothing.
//! - **SQL from the ORM's probe.** SeaORM reports each statement to a
//!   callback, and [`brocanth_model::Probe`] groups them by shape. The probe
//!   sees the whole process: two requests at once each count the other's
//!   statements. That is fine for one developer and wrong for a load test,
//!   which is one more reason the module never ships.
//! - **The hooks are the chain, not a trace.** The panel lists the hooks of
//!   each chain in run order. A request hook that answers stops the ones
//!   after it; the panel says which chain ran, not which hook answered.
//!
//! ## Live reload ([`LiveReload`])
//!
//! - **The environment decides, not the build.** The plugin installs its
//!   hooks only when code names `development` ([`ReloadConfig::environment`]),
//!   the rule the mail preview at `/_dev/mail` follows: `$<APP>_ENV`,
//!   `development` when unset. A file cannot set it. A release build run in
//!   development still reloads, because nothing it shows is secret.
//! - **A boot id over SSE.** `/_dev/reload` sends the process's boot id
//!   once and stays open. The server stops, the stream ends, the browser
//!   reconnects to the new process and reads a new id. The page carries
//!   the id of the server that drew it, so a page drawn by the old server
//!   reloads even when its first connection reaches the new one. SSE and
//!   not a WebSocket: one direction is all it needs, and the browser
//!   reconnects by itself.
//! - **A full reload, never a stylesheet swap.** Assets and templates are
//!   compiled into the binary (`brocanth-assets`), so a changed stylesheet
//!   is a new process too, and there is no signal for a CSS change alone.
//! - **A same-origin script file, not inline code.** The default policy is
//!   `script-src 'self'` and `connect-src 'self'`: a file at
//!   `/_dev/reload.js` runs under it with no nonce and no hash, and no
//!   security-headers setting changes for it.
//! - **A request hook, not a route.** First in `Identify`, before the
//!   locale redirect, the guards and the route cache. The generated
//!   project writes no route for it, and the route table stays the
//!   application's.

#[cfg(feature = "scaffold")]
pub mod scaffold;

#[cfg(feature = "runtime")]
mod reload;
#[cfg(feature = "runtime")]
mod toolbar;

#[cfg(feature = "runtime")]
pub use reload::{LiveReload, ReloadConfig, EVENTS_PATH, SCRIPT, SCRIPT_PATH};
#[cfg(feature = "runtime")]
pub use toolbar::{DebugToolbar, ToolbarConfig, ACTIVE};
