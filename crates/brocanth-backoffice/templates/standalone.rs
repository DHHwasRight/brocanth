//! The standalone backoffice: what `src/bin/backoffice.rs` serves
//! (docs/backoffice.md §8.9).
//!
//! Written once by `brocanth create`. This file is yours.
//!
//! The binary compiles this application's modules and runs none of its
//! plugins: `plugins::register!` is never called, so no pool opens, no
//! session store is read and no secret of the application is held. Every
//! row, every tab, every journal entry and every member of staff crosses
//! the signed wire to the application.
//!
//! Each request:
//!
//! 1. [`Door`] answers `/up` and `/readyz`, and 503 on the admin's mount
//!    until the application answered `Hello`.
//! 2. It asks the application who the session cookie is. Nobody: its own
//!    403 page, with a link to the application's sign-in page.
//! 3. The CSRF hook runs, in an application of that one plugin.
//! 4. The context is filled by hand: the admin's settings, through the
//!    admin's own plugin, and the member of staff the application resolved
//!    (`brocanth_auth::ResolvedStaff`), which `superuser::staff` reads.
//! 5. The route table that `plugins::admin::mount` filled answers.
//!
//! An admin line that reads application state (`ctx.db()`, a plugin's
//! item) compiles here and fails when it runs: a 500 with its `help:` line.

// Served by `src/bin/backoffice.rs`: the application binary compiles it and
// calls it only in its tests.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use brocanth::plugin_api::Plugin as _;
use brocanth::plugin_app::AppBuilder;
use brocanth::plugin_context::ContextBuilder;
use brocanth::plugin_hooks::{Begin, RequestState};
use brocanth::routing::{Dispatch, Router, Verb};
use brocanth_backoffice::standalone::{self, Door, HELLO_EVERY};
use brocanth_backoffice::wire::WireClient;
use brocanth_backoffice::StaffCard;

use crate::pages::{Ctx, Handler, IntoResponse, Response};

/// The CSRF hook alone, as an application of one plugin.
type Csrf = brocanth::plugin_app::App<
    brocanth::plugin_context::After<brocanth_middleware::Csrf, brocanth::plugin_context::Base>,
    brocanth::plugin_hooks::Both<
        <brocanth_middleware::Csrf as brocanth::plugin_hooks::HookSource>::Families,
        brocanth::plugin_hooks::NoHooks,
    >,
>;

/// What the binary serves with, built once at start.
pub struct Office {
    door: Door,
    router: Router<Handler>,
    admin: crate::plugins::admin::AdminSettings,
    csrf: Csrf,
}

impl Office {
    /// Built from every settings layer, of which it reads only its own
    /// sections. A setting it must not hold stops the start.
    ///
    /// # Errors
    ///
    /// A setting refused, a section that does not parse, no `data_url`, or a
    /// route table that does not build; each with a `help:` line.
    pub fn new(layers: &crate::plugins::Layers) -> Result<Office, String> {
        standalone::refuse_foreign(
            layers,
            crate::plugins::SETTINGS
                .iter()
                .map(|setting| (setting.path, !setting.flag)),
        )?;
        let settings = crate::plugins::backoffice_settings(layers)?;
        let Some(url) = settings.data_url.filter(|url| !url.trim().is_empty()) else {
            return Err(
                "`[backoffice] data_url` is not set, and this backoffice reads every \
                        row from the application\n\
                        help: --backoffice.data_url=http://<the application's wire_addr>"
                    .to_string(),
            );
        };
        brocanth_backoffice::wire::check_settings(
            false,
            Some(&url),
            settings.service_secret.as_deref(),
            settings.tx_timeout_secs,
            settings.tx_max,
        )?;
        let client = WireClient::lazy(&url, settings.service_secret.as_deref())
            .expecting(crate::plugins::backoffice::fingerprint)
            .staff_ttl(Duration::from_secs(settings.staff_ttl_secs));
        Office::over(client, layers)
    }

    /// Built over `client`, the application's wire, with the admin's, the
    /// CSRF hook's and the sign-in link's settings from `layers`.
    /// [`Office::new`] calls it; a test passes a client of its own.
    ///
    /// The admin's route table is built with `client` in scope, so
    /// `plugins::admin_panels` puts the admin's rows, tabs and journal on
    /// it: the door and the admin share one client.
    ///
    /// # Errors
    ///
    /// A section that does not parse, an `app_url` that is not an origin, or
    /// a route table that does not build.
    pub fn over(client: WireClient, layers: &crate::plugins::Layers) -> Result<Office, String> {
        let at = crate::modules::admin::MODULE.mount_at;
        let mut routes = Router::builder();
        standalone::building(client.clone(), || {
            crate::plugins::admin::mount(&mut routes, at)
        })
        .map_err(|e| e.to_string())?;
        let router = routes.build().map_err(|e| e.to_string())?;
        let admin =
            crate::plugins::admin::AdminSettings::new(crate::plugins::admin_settings(layers)?);
        let app_url = crate::plugins::backoffice_settings(layers)?.app_url;
        let door = Door::new(client, at).app_url(app_url.as_deref().unwrap_or_default())?;
        let csrf = AppBuilder::new()
            .plugin_hooking(brocanth_middleware::Csrf::new(
                crate::plugins::csrf_settings(layers)?,
            ))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Office {
            door,
            router,
            admin,
            csrf,
        })
    }

    /// The door: the probes, the `Hello` loop and the member of staff.
    pub fn door(&self) -> &Door {
        &self.door
    }
}

/// One request, through the door, the CSRF hook and the admin's table.
pub async fn handle(
    office: &Office,
    request: brocanth_server::Request,
) -> brocanth_server::Response {
    office
        .door
        .answer(request, |request, card| hooked(office, request, card))
        .await
}

/// The CSRF hook around the admin's table, as `app::handle` runs the
/// request hooks around the pages. A panic is a 500.
async fn hooked(
    office: &Office,
    request: brocanth_server::Request,
    card: StaffCard,
) -> brocanth_server::Response {
    let Ok(mut request) = brocanth_server::bridge::to_core(request) else {
        return brocanth_server::Response::text(400, "Bad Request");
    };
    let mut state = RequestState::new();
    let caught = brocanth_server::bridge::catch_unwind(std::panic::AssertUnwindSafe(async {
        match office.csrf.begin_async(&mut request, &mut state).await {
            Begin::Dispatch => Ok(sent(dispatch(office, &request, &mut state, card).await)),
            Begin::Answered(outcome) => outcome,
        }
    }))
    .await;
    let outcome = match caught {
        Ok(outcome) => outcome,
        Err(payload) => {
            let message = brocanth_server::bridge::panic_message(&*payload);
            crate::plugins::say!(error, "a request panicked: {message}"; %message);
            Ok(sent(Response::new(500, "Internal Server Error")))
        }
    };
    let response = office.csrf.finish(&mut request, &mut state, outcome);
    brocanth_server::bridge::from_core(response)
}

/// The admin's table, with the context filled by hand.
async fn dispatch(
    office: &Office,
    request: &brocanth::plugin_hooks::Request,
    state: &mut RequestState,
    card: StaffCard,
) -> Response {
    let Some(verb) = Verb::from_http(request.method()) else {
        return Response::new(501, "Not Implemented");
    };
    let path = request.uri().path();
    match office.router.dispatch(verb, path) {
        Dispatch::Found { handler, matched } => {
            let mut plugins = ContextBuilder::new();
            office.admin.provide(&mut plugins);
            plugins.insert(brocanth_auth::ResolvedStaff(staff(card)));
            let mut ctx = Ctx::new(verb, path, matched.params())
                .with_plugins(plugins.build::<crate::plugins::Installed>())
                .with_state(std::mem::take(state))
                .sent(
                    request.uri().query().unwrap_or(""),
                    request.body().clone(),
                    headers(request),
                );
            let answer = handler(&mut ctx).await;
            *state = ctx.take_state();
            answer.unwrap_or_else(IntoResponse::into_response)
        }
        Dispatch::MethodNotAllowed { allow, .. } => Response {
            status: 405,
            headers: vec![("allow".to_string(), allow.to_string())],
            ..Default::default()
        },
        Dispatch::NotFound => Response::new(404, "Not Found"),
    }
}

/// The member of staff the application resolved, as the admin's policy
/// reads one. The card carries no date and no password hash.
fn staff(card: StaffCard) -> brocanth_auth::Staff {
    let account = brocanth_auth::Account {
        id: brocanth_auth::AccountId::new(card.account),
        email: card
            .email
            .as_deref()
            .and_then(|email| brocanth_auth::EmailAddress::parse(email).ok()),
        email_verified: card.email_verified,
        password_hash: None,
        created_at: 0,
    };
    brocanth_auth::Staff::from_parts(account, card.superuser, card.roles, card.permissions)
}

/// A page's answer as the hooks see it, as `app::sent` makes it.
fn sent(answered: Response) -> brocanth::plugin_hooks::Response {
    match answered.stream {
        Some(stream) => {
            brocanth_server::bridge::streaming(answered.status, answered.headers, stream)
        }
        None => brocanth_server::bridge::buffered(
            answered.status,
            answered.headers,
            answered.body.into_bytes(),
        ),
    }
}

/// The request headers as text, as `app::headers` reads them.
fn headers(request: &brocanth::plugin_hooks::Request) -> Vec<(String, String)> {
    request
        .headers()
        .iter()
        .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_string())))
        .collect()
}

/// Refuses anything on the command line that is not a flag of this
/// binary's sections, and answers `--help` and `--settings`. `true` when it
/// printed one of those.
///
/// # Errors
///
/// A flag of another section, or an argument that is not a flag.
pub fn read_line() -> Result<bool, String> {
    crate::plugins::refuse_off_flags()?;
    let names = crate::plugins::flag_names()?;
    let mut rest = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned());
    while let Some(arg) = rest.next() {
        if arg == "--help" || arg == "-h" {
            println!("Flags:");
            for name in names
                .iter()
                .filter(|name| standalone::reads(name.setting.path))
            {
                let (help, value) = name.help();
                println!("  --{} <{value}>  {help}", name.name);
            }
            println!("  --settings  every settings layer of this binary, then the merged values");
            return Ok(true);
        }
        if arg == "--settings" {
            print!("{}", settings_report()?);
            return Ok(true);
        }
        let written = arg.strip_prefix("--").unwrap_or_default();
        let name = written.split_once('=').map_or(written, |(name, _)| name);
        match names
            .iter()
            .find(|known| !name.is_empty() && known.name == name)
        {
            Some(known) if standalone::reads(known.setting.path) => {}
            Some(known) => return Err(standalone::foreign_flag(name, known.setting.path)),
            None => {
                return Err(format!(
                    "unknown argument `{arg}`\nhelp: `--help` lists the flags"
                ))
            }
        }
        // `--name VALUE`: the next argument is the value, not a flag.
        if !written.contains('=') {
            rest.next();
        }
    }
    Ok(false)
}

/// Every settings layer of this binary's sections, then the merged values.
fn settings_report() -> Result<String, String> {
    let config = crate::plugins::layers()?;
    let mut layers = config
        .layers()
        .only(standalone::OWN_SECTIONS.iter().copied());
    for setting in crate::plugins::SETTINGS
        .iter()
        .filter(|setting| !setting.flag)
    {
        layers = layers.secret(setting.path);
    }
    Ok(layers.to_string())
}

/// Serves the admin alone at `[backoffice] addr` until SIGTERM or SIGINT,
/// then lets the open requests finish within `[server] shutdown_grace_secs`.
///
/// # Errors
///
/// A setting refused, an address taken, or open requests that outlived the
/// grace period.
pub fn serve() -> Result<(), String> {
    let layers = crate::plugins::layers()?;
    let office = Office::new(&layers)?;
    let settings = crate::plugins::backoffice_settings(&layers)?;
    let addr = brocanth_backoffice::check_addr(&settings.addr)?.to_string();
    let grace = crate::plugins::shutdown_grace()?;
    let max_body = crate::plugins::max_body()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let served = runtime.block_on(async move {
        let server = brocanth_server::Server::bind(&addr)
            .await
            .map_err(|e| e.to_string())?
            .max_body(max_body);
        let bound = server.local_addr().map_err(|e| e.to_string())?;
        let stopper = server.stopper();
        let watching = office.door().watch(HELLO_EVERY, |answered| match answered {
            Ok(()) => crate::plugins::say!(info, "backoffice: the application answers"),
            Err(error) => crate::plugins::say!(
                warn,
                "backoffice: the application does not answer, so /readyz is 503: {error}"
            ),
        });
        let office = Arc::new(office);
        let mut serving = tokio::spawn(server.run(move |request| {
            let office = Arc::clone(&office);
            async move { handle(&office, request).await }
        }));
        crate::plugins::say!(info, "listening on http://{bound}"; addr = %bound);
        tokio::select! {
            signal = stopped() => {
                crate::plugins::say!(info, "{signal}: stopping; open requests have {grace:?} to finish");
            }
            served = &mut serving => {
                watching.abort();
                return match served {
                    Ok(Ok(())) => Err("the listener stopped with no signal".to_string()),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(e) => Err(e.to_string()),
                };
            }
        }
        watching.abort();
        stopper.stop();
        match tokio::time::timeout(grace, serving).await {
            Ok(_) => Ok(()),
            Err(_) => Err(format!(
                "open requests did not finish in {grace:?} and were cut off"
            )),
        }
    });
    runtime.shutdown_background();
    served
}

/// The first SIGTERM or SIGINT, by name.
#[cfg(unix)]
async fn stopped() -> &'static str {
    use tokio::signal::unix::{signal, SignalKind};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = term.recv() => "SIGTERM",
        _ = int.recv() => "SIGINT",
    }
}

/// Ctrl-C alone, where there is no SIGTERM.
#[cfg(not(unix))]
async fn stopped() -> &'static str {
    let _ = tokio::signal::ctrl_c().await;
    "Ctrl-C"
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use brocanth::routing::Verb;
    use brocanth_admin::{AdminConfig, LateCells};
    use brocanth_backoffice::wire::{
        Principals, Resolved, ServiceSecret, SignIn, WireClient, WireServer,
    };
    use brocanth_backoffice::StaffCard;

    use crate::pages::Ctx;

    const SECRET: &str = "a-test-secret-of-thirty-two-bytes-or-more";

    fn secret() -> ServiceSecret {
        ServiceSecret::parse(SECRET).expect("long enough")
    }

    /// The application's half of the wire on a socket, as `plugins::backoffice::Door`
    /// builds it: this project's source, the admin's own row rules and
    /// fingerprint, and every tab with a data contract, read from `ctx`.
    /// Who a session is: `principals`. Answers the URL, what stops it, and
    /// how many calls crossed.
    async fn application(
        ctx: &Ctx,
        principals: Arc<dyn Principals>,
        sign_in: SignIn,
    ) -> (String, brocanth_server::Stopper, Arc<AtomicUsize>) {
        let at = crate::modules::admin::MODULE.mount_at;
        let (config, late) = crate::plugins::admin::configured(at);
        late.fill(ctx);
        // The source `plugins::backoffice` serves.
        let source = @SOURCE@;
        let mut server = WireServer::new(source, secret())
            .principals(principals)
            .rows(config.into_row_check())
            .fingerprint(crate::plugins::backoffice::fingerprint())
            .sign_in(sign_in);
        let mut tabs = LateCells::new();
        let served = crate::plugins::admin_panels(AdminConfig::new(), &mut tabs);
        tabs.fill(ctx);
        for (tab, serve) in served.panel_serves() {
            server = server.panel(tab, serve);
        }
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
        (base, stopper, calls)
    }

    /// The backoffice over the application at `base`, built as
    /// `src/bin/backoffice.rs` builds it, connected.
    async fn office(base: &str) -> super::Office {
        let client =
            WireClient::lazy(base, Some(SECRET)).expecting(crate::plugins::backoffice::fingerprint);
        let layers = crate::plugins::layers().expect("the settings load");
        let office = super::Office::over(client, &layers).expect("the backoffice builds");
        office
            .door()
            .hello()
            .await
            .expect("the application answers");
        office
    }

    async fn get(
        office: &super::Office,
        path: &str,
        cookie: Option<&str>,
    ) -> brocanth_server::Response {
        let mut request = brocanth_server::Request::new(Verb::Get, path);
        if let Some(cookie) = cookie {
            request = request.with_header("cookie", cookie);
        }
        super::handle(office, request).await
    }

    fn body(response: &brocanth_server::Response) -> String {
        String::from_utf8_lossy(response.body.bytes().expect("a whole body")).into_owned()
    }

    /// Both binaries in one process, with no database: the application
    /// serves the wire on a socket, and the backoffice's handler runs
    /// beside it. Nobody gets the 403 page and its sign-in link; a member
    /// of staff gets the admin, and each tab with a data contract reads
    /// over the wire; "Log out" posts to the door, which sends the browser on
    /// to the application's sign-out; a POST without its CSRF token is
    /// refused; and the application's own context never holds a member of
    /// staff that the wire resolved (docs/backoffice.md §8.9).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_standalone_backoffice_reads_everything_over_the_wire() {
        let app = crate::app::build().expect("the application builds");
        assert!(
            app.core
                .context()
                .try_get::<brocanth_auth::ResolvedStaff>()
                .is_none(),
            "only the backoffice binary writes ResolvedStaff"
        );
        // No plugin's handle on the context: with no database, each tab
        // answers at once that its handle is not there, and that answer
        // crosses the wire too.
        let ctx = Ctx::new(
            Verb::Post,
            brocanth_backoffice::wire::PATH,
            brocanth::routing::Params::empty(),
        );
        let superuser = |session: &str| {
            (session == "staff").then(|| {
                Resolved::of_card(StaffCard {
                    account: "1".into(),
                    superuser: true,
                    ..StaffCard::default()
                })
            })
        };
        let sign_in = SignIn {
            cookie: "session".to_string(),
            ..SignIn::default()
        };
        let (base, stopper, calls) = application(&ctx, Arc::new(superuser), sign_in.clone()).await;
        let office = office(&base).await;
        let at = crate::modules::admin::MODULE.mount_at;

        let nobody = get(&office, at, None).await;
        assert_eq!(nobody.status, 403);
        let link = brocanth_backoffice::standalone::sign_in_link(&sign_in.login_path, at, "");
        assert!(
            body(&nobody).contains(&format!("href=\"{link}\"")),
            "{}",
            body(&nobody)
        );

        let index = get(&office, at, Some("session=staff")).await;
        assert_eq!(index.status, 200, "{}", body(&index));
        let log_out = brocanth_backoffice::standalone::log_out_path(at);
        assert!(
            body(&index).contains(&format!("action=\"{log_out}\"")),
            "{}",
            body(&index)
        );
        let out = brocanth_server::Request::new(Verb::Post, &log_out)
            .with_header("cookie", "session=staff");
        let out = super::handle(&office, out).await;
        assert_eq!(out.status, 307);
        assert_eq!(out.header("location"), Some(sign_in.logout_path.as_str()));

        let served =
            crate::plugins::admin_panels(AdminConfig::new(), &mut LateCells::new()).panel_serves();
        for (tab, _) in served {
            let before = calls.load(Ordering::SeqCst);
            let path = format!("{at}/{tab}");
            let _ = get(&office, &path, Some("session=staff")).await;
            assert!(
                calls.load(Ordering::SeqCst) > before,
                "{path} did not cross the wire"
            );
        }

        let post =
            brocanth_server::Request::new(Verb::Post, at).with_header("cookie", "session=staff");
        let refused = super::handle(&office, post).await;
        assert_eq!(refused.status, 403);
        assert!(body(&refused).contains("_csrf_token"), "{}", body(&refused));
        stopper.stop();
    }
@DEVELOPMENT_TEST@@DATABASE_TEST@}
