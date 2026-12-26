//! Authentication as a brocanth plugin.
//!
//! The arrow points this way and only this way: this crate depends on
//! `brocanth`, and `brocanth` has never heard of it. An application that
//! stores no accounts does not name [`AuthPlugin`] in its `main`, and then
//! argon2, `jsonwebtoken`, reqwest and everything below them are absent from
//! its dependency tree, absent from its binary and absent from its
//! configuration surface.
//!
//! # What it contributes, through the seams and not around them
//!
//! * **A context provider.** [`Auth`] goes into the per-request context, so a
//!   handler writes `let auth: &Auth<_, _, _> = cx.extract();` and a handler in
//!   an application that never registered the plugin does not compile.
//! * **Two middleware offers.** `auth.session` loads and refreshes the session
//!   cookie; `auth.require_authenticated` rejects a request without one. Both
//!   are *offered*. This plugin does not mount them, because mounting takes a
//!   pattern and the pattern is the application's decision — the rule the
//!   Crystal original's author set and the core enforces by giving
//!   `configure_router` a catalogue with no `mount`.
//!
//! Request hooks are what the middleware bodies need, and they land with the
//! core's HTTP layer. Until then the offers are names with descriptions, which
//! is honest: the plugin is waiting on the core rather than working around it.
//!
//! # What is deliberately *not* on [`Auth`]
//!
//! Second factors, one-time codes and login alerts are not reachable from the
//! context item, and that is §8 rather than an oversight. [`Mfa`] needs a store
//! that implements [`MfaStore`], [`Otp`] needs [`OtpStore`], [`LoginAlerts`]
//! needs [`SignInLocationStore`] — and putting any of them on [`Auth`] would
//! put those bounds on `AuthConfig`, so every application would have to
//! implement a TOTP table to get a password form.
//!
//! An application that wants them builds them next to the plugin, from the same
//! `Arc<S>`, and contributes them to the context itself. One line each, in its
//! own `main`, where the decision is visible — which is what §8 asks for
//! everywhere else too.
//!
//! Four of them are methods instead of fields: [`Auth::mfa`],
//! [`Auth::lockout`], [`Auth::otp`] and [`Auth::login_alerts`] exist only
//! when `S` implements the trait, so they add no bound to `AuthConfig`. Each
//! is cheap to build, so a page builds one per request. `otp` and
//! `login_alerts` are methods for a second reason: they need the hasher and
//! the signing key, which `AuthConfig` took by value and nothing else hands
//! out.
//!
//! [`Mfa`]: crate::mfa::Mfa
//! [`Otp`]: crate::otp::Otp
//! [`LoginAlerts`]: crate::alerts::LoginAlerts
//! [`MfaStore`]: crate::storage::MfaStore
//! [`OtpStore`]: crate::storage::OtpStore
//! [`SignInLocationStore`]: crate::storage::SignInLocationStore
//!
//! # Nothing is constructed behind your back
//!
//! [`AuthConfig`] takes the store, the HTTP client, the clock, the signing key
//! and the hasher as values you built. There is no default store — §8 forbids
//! assuming one — and no default signing key, because a key this crate
//! invented at startup would silently invalidate every session on restart and
//! differ between instances of a fleet.

use std::sync::Arc;

use brocanth::plugin_api::{Lifecycle, MiddlewareCatalog, Plugin, PluginError};
use brocanth::plugin_context::{ContextBuilder, ContextItem, ProvidesContext};

use crate::accounts::Accounts;
use crate::alerts::LoginAlerts;
use crate::api_tokens::ApiTokens;
use crate::clock::Clock;
use crate::error::AuthError;
use crate::http_client::HttpClient;
use crate::linking::Linking;
use crate::lockout::{Lockout, LockoutPolicy};
use crate::mfa::Mfa;
use crate::oauth::{ClientConfig, OauthClient};
use crate::otp::Otp;
use crate::password::Passwords;
use crate::providers::Provider;
use crate::secret_key::SecretKey;
use crate::session::{SessionConfig, Sessions, SigningKey};
use crate::storage::AuthStore;
use crate::storage::{ApiTokenStore, LockoutStore, MfaStore, OtpStore, SignInLocationStore};

/// One provider, configured for this application.
#[derive(Clone, Debug)]
pub struct ConfiguredProvider {
    /// The provider, from [`crate::providers::catalog`] or built by hand.
    pub provider: Provider,
    /// This application's registration at it.
    pub client: ClientConfig,
}

/// What [`AuthPlugin`] is built from.
///
/// Every field is a value the application constructed. That is the core's
/// rule — a plugin arrives already configured — and here it also means the
/// fallible parts (reading a signing key, choosing a password cost, opening a
/// pool) fail at startup, in the application's own code, with the
/// application's own error handling.
pub struct AuthConfig<S: AuthStore, H: HttpClient, C: Clock> {
    /// Where identities, sessions and tokens live.
    pub store: Arc<S>,
    /// How to reach a provider.
    pub http: Arc<H>,
    /// The clock.
    pub clock: Arc<C>,
    /// The key that signs session cookies and sealed flow states.
    pub signing_key: SigningKey,
    /// How sessions behave.
    pub session: SessionConfig,
    /// The hasher. argon2id, at a cost the application chose.
    pub passwords: Arc<Passwords>,
    /// The providers this application offers.
    pub providers: Vec<ConfiguredProvider>,
}

struct Inner<S: AuthStore, H: HttpClient, C: Clock> {
    store: Arc<S>,
    clock: Arc<C>,
    accounts: Accounts<S, C>,
    sessions: Sessions<S, C>,
    linking: Linking<S, C>,
    oauth: OauthClient<H, C>,
    providers: Vec<ConfiguredProvider>,
    /// Seals TOTP secrets at rest, when set. See [`Auth::with_totp_key`].
    totp_key: Option<SecretKey>,
    /// The hasher, for [`Auth::otp`]: a code is hashed as a password is.
    passwords: Arc<Passwords>,
    /// The signing key, for [`Auth::login_alerts`]: it keys the network
    /// digest a login alert stores.
    signing_key: SigningKey,
}

/// The context item: everything a handler needs, behind one `Arc`.
///
/// Cloning is cheap and the clone shares the JWKS cache, which is the point —
/// a per-request copy of that cache would refetch a provider's keys on every
/// sign-in.
pub struct Auth<S: AuthStore, H: HttpClient, C: Clock>(Arc<Inner<S, H, C>>);

impl<S: AuthStore, H: HttpClient, C: Clock> Clone for Auth<S, H, C> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<S: MfaStore, H: HttpClient, C: Clock> Auth<S, H, C> {
    /// Second factors over the same store and clock as the rest.
    ///
    /// Not a field: [`Auth`] asks only for an [`AuthStore`], and an
    /// application with no TOTP table must still build one. A store that
    /// has the table gets this method. Each call draws the dummy secret a
    /// missing factor is checked against, so build one per request.
    ///
    /// # Errors
    /// Fails when the OS has no randomness.
    pub fn mfa(&self) -> Result<Mfa<S, C>, AuthError> {
        let mfa = Mfa::new(self.0.store.clone(), self.0.clock.clone())?;
        Ok(match &self.0.totp_key {
            Some(key) => mfa.sealing_secrets_with(key.clone()),
            None => mfa,
        })
    }
}

impl<S: LockoutStore, H: HttpClient, C: Clock> Auth<S, H, C> {
    /// Password sign-in that counts failures, over the same store and
    /// clock. Call [`Lockout::login`] with [`Auth::accounts`].
    ///
    /// Not a field, for the reason [`Auth::mfa`] is not one. It holds no
    /// state of its own, so build one per request.
    pub fn lockout(&self, policy: LockoutPolicy) -> Lockout<S, C> {
        Lockout::new(self.0.store.clone(), self.0.clock.clone(), policy)
    }
}

impl<S: ApiTokenStore, H: HttpClient, C: Clock> Auth<S, H, C> {
    /// Personal API tokens over the same store and clock: tokens that start
    /// with `<prefix>_pat_` and may hold the `scopes`.
    ///
    /// Not a field, for the reason [`Auth::mfa`] is not one. It holds no
    /// state of its own, so build one per request.
    ///
    /// # Errors
    /// [`AuthError::Misconfigured`] for a prefix or a scope
    /// [`ApiTokens::new`] refuses.
    pub fn api_tokens<'a>(
        &self,
        prefix: &str,
        scopes: impl IntoIterator<Item = &'a str>,
    ) -> Result<ApiTokens<S, C>, AuthError> {
        ApiTokens::new(self.0.store.clone(), self.0.clock.clone(), prefix, scopes)
    }
}

impl<S: OtpStore + MfaStore, H: HttpClient, C: Clock> Auth<S, H, C> {
    /// One-time codes over the same store, clock and hasher as the rest,
    /// at the defaults `otp` computes: eight digits, five attempts, ten
    /// minutes. Change them with [`Otp::with_digits`] and its siblings.
    ///
    /// Not a field, for the reason [`Auth::mfa`] is not one. Each call
    /// draws the sentinel account an unknown address is charged to, so
    /// build one per request.
    ///
    /// # Errors
    /// Fails when the OS has no randomness.
    pub fn otp(&self) -> Result<Otp<S, C>, AuthError> {
        Otp::new(
            self.0.store.clone(),
            self.0.clock.clone(),
            self.0.passwords.clone(),
        )
    }
}

impl<S: SignInLocationStore, H: HttpClient, C: Clock> Auth<S, H, C> {
    /// Login alerts over the same store and clock, keyed with the session
    /// signing key, with a ninety-day memory.
    ///
    /// Not a field, for the reason [`Auth::mfa`] is not one. It holds no
    /// state of its own, so build one per request.
    pub fn login_alerts(&self) -> LoginAlerts<S, C> {
        LoginAlerts::new(
            self.0.store.clone(),
            self.0.clock.clone(),
            self.0.signing_key.clone(),
        )
    }
}

impl<S: AuthStore, H: HttpClient, C: Clock> std::fmt::Debug for Auth<S, H, C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Auth")
            .field("providers", &self.provider_ids())
            .finish()
    }
}

impl<S: AuthStore, H: HttpClient, C: Clock> Auth<S, H, C> {
    /// Builds the services from a configuration, outside any application.
    ///
    /// Useful in a test, and it is what [`AuthPlugin`] does in its `configure`
    /// hook.
    ///
    /// # Errors
    /// Fails when the OS has no randomness for the enumeration sentinel.
    pub fn build(config: AuthConfig<S, H, C>) -> Result<Self, AuthError> {
        let accounts = Accounts::new(
            config.store.clone(),
            config.clock.clone(),
            config.passwords.clone(),
        )?;
        let sessions = Sessions::new(
            config.store.clone(),
            config.clock.clone(),
            config.signing_key.clone(),
            config.session.clone(),
        );
        let linking = Linking::new(config.store.clone(), config.clock.clone());
        let oauth = OauthClient::new(config.http.clone(), config.clock.clone());
        Ok(Self(Arc::new(Inner {
            store: config.store,
            clock: config.clock,
            accounts,
            sessions,
            linking,
            oauth,
            providers: config.providers,
            totp_key: None,
            passwords: config.passwords,
            signing_key: config.signing_key,
        })))
    }

    /// Seals TOTP secrets at rest with `key`: [`Auth::mfa`] then writes
    /// them sealed and opens sealed ones. Call it right after
    /// [`Auth::build`], before the services are cloned.
    ///
    /// Not the signing key: that one is rotated to sign everybody out, and
    /// rotating it must not turn off every authenticator. See
    /// [`crate::secret_key`].
    ///
    /// # Errors
    /// [`AuthError::Misconfigured`] when the services were already cloned.
    pub fn with_totp_key(mut self, key: SecretKey) -> Result<Self, AuthError> {
        let inner = Arc::get_mut(&mut self.0).ok_or_else(|| {
            AuthError::misconfigured(
                "the TOTP key is set after the auth services were shared\n\
                 help: call with_totp_key right after Auth::build",
            )
        })?;
        inner.totp_key = Some(key);
        Ok(self)
    }

    /// Registration, login, reset and verification.
    pub fn accounts(&self) -> &Accounts<S, C> {
        &self.0.accounts
    }

    /// Sessions.
    pub fn sessions(&self) -> &Sessions<S, C> {
        &self.0.sessions
    }

    /// Identity linking.
    pub fn linking(&self) -> &Linking<S, C> {
        &self.0.linking
    }

    /// The OAuth and OIDC flow.
    pub fn oauth(&self) -> &OauthClient<H, C> {
        &self.0.oauth
    }

    /// A configured provider by id.
    pub fn provider(&self, id: &str) -> Option<&ConfiguredProvider> {
        self.0.providers.iter().find(|p| p.provider.id == id)
    }

    /// Every configured provider, for rendering the sign-in buttons.
    pub fn providers(&self) -> &[ConfiguredProvider] {
        &self.0.providers
    }

    /// The store the services share.
    ///
    /// For a read the services do not wrap (the account a session belongs
    /// to, say), and for the stores that are not on `Auth`: build `Mfa`,
    /// `Otp` or read a [`StaffStore`](crate::storage::StaffStore) over the
    /// same rows.
    pub fn store(&self) -> &Arc<S> {
        &self.0.store
    }

    /// The clock the services share.
    pub fn clock(&self) -> &Arc<C> {
        &self.0.clock
    }

    fn provider_ids(&self) -> Vec<&str> {
        self.0
            .providers
            .iter()
            .map(|p| p.provider.id.as_ref())
            .collect()
    }
}

impl<S: AuthStore, H: HttpClient, C: Clock> ContextItem for Auth<S, H, C> {}

/// The plugin.
///
/// ```no_run
/// use std::sync::Arc;
/// use brocanth::plugin_api::Plugin;
/// use brocanth::plugin_app::AppBuilder;
/// use brocanth_auth::{AuthPlugin, MemoryStore, Passwords, SystemClock};
/// use brocanth_auth::plugin::{AuthConfig, ConfiguredProvider};
/// use brocanth_auth::oauth::ClientConfig;
/// use brocanth_auth::providers::catalog::GOOGLE;
/// use brocanth_auth::session::{SessionConfig, SigningKey};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let http = Arc::new(brocanth_auth::http_client::StubHttp::new());
/// let app = AppBuilder::new()
///     .plugin(AuthPlugin::new(AuthConfig {
///         store: Arc::new(MemoryStore::new()),
///         http,
///         clock: Arc::new(SystemClock),
///         signing_key: SigningKey::parse(&std::env::var("SESSION_KEY")?)?,
///         session: SessionConfig::default(),
///         passwords: Arc::new(Passwords::recommended()?),
///         providers: vec![ConfiguredProvider {
///             provider: GOOGLE,
///             client: ClientConfig::new(
///                 std::env::var("GOOGLE_CLIENT_ID")?,
///                 std::env::var("GOOGLE_CLIENT_SECRET")?,
///                 "https://example.test/auth/google/callback",
///             ),
///         }],
///     }))
///     .setup(|app| {
///         // The application mounts, at a pattern it chose. The plugin cannot.
///         app.router().mount("/*", "auth.session");
///         app.router().mount("/admin/*", "auth.require_authenticated");
///         Ok(())
///     })
///     .build()?;
/// # let _ = app;
/// # Ok(())
/// # }
/// ```
pub struct AuthPlugin<S: AuthStore, H: HttpClient, C: Clock> {
    config: Option<AuthConfig<S, H, C>>,
    auth: Option<Auth<S, H, C>>,
}

impl<S: AuthStore, H: HttpClient, C: Clock> AuthPlugin<S, H, C> {
    /// The built services, available from `after_config` onwards.
    pub fn auth(&self) -> Option<&Auth<S, H, C>> {
        self.auth.as_ref()
    }
}

impl<S: AuthStore, H: HttpClient, C: Clock> Plugin for AuthPlugin<S, H, C> {
    type Config = AuthConfig<S, H, C>;
    type Provides = ProvidesContext<Auth<S, H, C>>;
    const NAME: &'static str = "auth";

    fn new(config: Self::Config) -> Self {
        Self {
            config: Some(config),
            auth: None,
        }
    }

    fn configure(&mut self, _lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let config = self.config.take().ok_or_else(|| {
            PluginError::new(
                "the auth plugin was configured twice\n\
                 help: build a new plugin for each application; one plugin configures once",
            )
        })?;

        // Catch a misconfiguration at startup rather than at the first
        // sign-in: a provider whose client id is empty, or an Apple key that
        // does not parse, is a deployment mistake and belongs in the boot log.
        for configured in &config.providers {
            if configured.client.client_id.is_empty() {
                return Err(PluginError::new(format!(
                    "provider `{}` has an empty client id\n\
                     help: set the client id that the provider's console gives for this application",
                    configured.provider.id
                )));
            }
            if let crate::oauth::ClientSecret::Apple(key) = &configured.client.secret {
                key.client_secret(config.clock.as_ref())
                    .map_err(|e| PluginError::new(e.to_string()))?;
            }
        }

        self.auth = Some(Auth::build(config).map_err(|e| PluginError::new(e.to_string()))?);
        Ok(())
    }

    fn configure_router(&mut self, catalog: &mut MiddlewareCatalog<'_>) -> Result<(), PluginError> {
        catalog.offer(
            "auth.session",
            "reads the signed session cookie, refreshes its idle timer, and puts the \
             current account on the context",
        );
        catalog.offer(
            "auth.require_authenticated",
            "answers 401 when the request has no live session; mount it at the patterns \
             that need one",
        );
        Ok(())
    }

    fn provide(&self, cx: &mut ContextBuilder) {
        if let Some(auth) = &self.auth {
            cx.insert(auth.clone());
        }
    }
}
