//! The tab data contract over HTTP (docs/backoffice.md §7.5, §8).
//!
//! The application serves it with a [`WireServer`]: `POST` [`PATH`], each
//! request signed with the service secret. Wire version 2 carries no claim:
//! every call carries the session cookie's value, and the application
//! resolves the member of staff itself ([`Principals`]), builds the claim,
//! checks the row scope against its own compile of the admin's rules, and
//! runs the call by `InProcess::enforcing_grants()` as that member's
//! database identity (§8, S4, S5, S8). The backoffice binary calls it with
//! a [`WireClient`], a [`TabData`] like any other, so `Contracted` puts the
//! admin on it unchanged.
//!
//! ```text
//! backoffice binary                          application
//! Contracted -> WireClient --POST /_backoffice/wire--> WireServer -> InProcess -> AdminData
//!                 signed: HMAC-SHA256(secret, time, nonce, path, body)
//!                 body:   the session and the operation; no claim
//! ```
//!
//! The body is an [`Ask`] in JSON; the answer is `Result<Reply, TabError>`
//! in JSON, signed over the request's nonce. The codec is the one
//! [`crate::Json`] proves in one process.
//!
//! The binary takes the session from the request it serves: its server
//! wrap runs each request inside [`with_cookies`], and the client reads the
//! cookie that [`Welcome::sign_in`] names.
//!
//! [`TabData`]: crate::TabData

mod cache;
mod client;
mod journal;
mod principals;
mod server;
mod session;
mod sign;

pub use client::{WireClient, WirePanels};
pub use journal::{Change, JournalEntry, RemoteJournal, Wrote, JOURNAL_QUEUE};
pub use principals::{resolve_with, Nobody, Principals, Resolved, Resolving};
pub use server::{WireListener, WireServer};
pub use session::{cookie_value, cookies, with_cookies};
pub use sign::{sign, ServiceSecret, Signed};

use std::time::Duration;

use brocanth_admin::discovery::RegistryEntry;
use serde::{Deserialize, Serialize};

use crate::contract::{Answer, Op, StaffCard, TabError, Write};

/// The path the application answers the wire at.
pub const PATH: &str = "/_backoffice/wire";

/// The protocol's version. `Hello` carries it; each end refuses another.
///
/// 2: every call carries the session, not a claim (docs/backoffice.md §8,
/// S5). 3: a search carries the list's filters (docs/tanstack.md T52); an
/// application on 2 would drop them and answer an unfiltered list. 4: a
/// filter's value may be an `Instant`, the bound of a date range
/// (docs/tanstack.md T120); an application on 3 cannot read one. 5: the
/// application takes the columns the caller's read mask hides out of each
/// row it answers, and refuses a call that searches, filters or sorts by
/// one (docs/tanstack.md T129); an application on 4 would send them. 6: a
/// filter's value may be a `Date`, the bound of a range on a SQL `date`
/// column (docs/tanstack.md T139); an application on 5 cannot read one.
pub const VERSION: u32 = 6;

/// The header that carries the time of signing, in Unix seconds.
pub const TIME_HEADER: &str = "x-backoffice-time";
/// The header that carries the request's nonce: 32 hex digits.
pub const NONCE_HEADER: &str = "x-backoffice-nonce";
/// The header that carries the signature: 64 hex digits.
pub const SIGNATURE_HEADER: &str = "x-backoffice-signature";

/// How far the time of a request may be from the server's clock. A nonce
/// is remembered for as long.
pub const WINDOW: Duration = Duration::from_secs(60);

/// How long the server keeps a transaction nobody uses, when nothing says
/// else: `[backoffice] tx_timeout_secs`.
pub const TX_TIMEOUT: Duration = Duration::from_secs(30);

/// How many transactions the server keeps open at most, when nothing says
/// else: `[backoffice] tx_max`.
pub const TX_MAX: usize = 32;

/// How long each end keeps a resolved member of staff, when nothing says
/// else: `[backoffice] staff_ttl_secs` (S6). Zero keeps none.
pub const STAFF_TTL: Duration = Duration::from_secs(5);

/// The most members of staff each end keeps; past it the oldest goes (S6).
pub const STAFF_CACHE: usize = 4_096;

/// How long the server remembers a write it served, so that a journal
/// entry for it can match (S10).
pub const JOURNAL_WINDOW: Duration = Duration::from_secs(60);

/// What the backoffice asks, as the body of one request.
///
/// `session` is the value of the session cookie that [`Welcome::sign_in`]
/// names, as the browser sent it to the backoffice. Empty is nobody.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Ask {
    /// The first request: the registry, the data side's check, the
    /// configuration's fingerprint and where staff sign in (W7, S7, S11).
    Hello {
        /// The client's [`VERSION`].
        version: u32,
    },
    /// Who a session is: a member of staff, or nobody (S4).
    Staff {
        /// The session.
        session: String,
    },
    /// One call outside a transaction. The tab is the operation's model,
    /// and the level is the operation's.
    Call {
        /// Who asks.
        session: String,
        /// What.
        op: Op,
    },
    /// Opens a transaction for the session's member of staff.
    Begin {
        /// Who asks.
        session: String,
    },
    /// One write inside a transaction the server holds.
    InTx {
        /// The id `Begin` answered.
        tx: String,
        /// Who asks. It must be the member of staff who opened it.
        session: String,
        /// The write.
        write: Write,
    },
    /// Keeps every write of a transaction, and ends it.
    Commit {
        /// The id `Begin` answered.
        tx: String,
    },
    /// Discards every write of a transaction, and ends it.
    Rollback {
        /// The id `Begin` answered.
        tx: String,
    },
    /// One call of a panel's own data contract (§7.6), as its JSON text.
    Panel {
        /// The panel's tab: its RBAC resource.
        tab: String,
        /// Who asks.
        session: String,
        /// The panel's call, as the panel's crate encodes it.
        call: String,
    },
    /// One write the backoffice made, for the application's journal (S10).
    Journal {
        /// Who made it. The application names the author from it.
        session: String,
        /// The write.
        entry: JournalEntry,
    },
}

/// Where staff sign in, as the application tells the backoffice (S4,
/// S11).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignIn {
    /// The session cookie's name. Empty: the application has no sessions.
    pub cookie: String,
    /// The application's sign-in page. The backoffice links to it with
    /// `?next=<the path asked for>`.
    pub login_path: String,
    /// Where the backoffice posts to sign out.
    pub logout_path: String,
}

impl Default for SignIn {
    fn default() -> Self {
        SignIn {
            cookie: String::new(),
            login_path: "/account/signin".to_string(),
            logout_path: "/account/signout".to_string(),
        }
    }
}

/// What the application answers `Hello` with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    /// The server's [`VERSION`].
    pub version: u32,
    /// Every model the data side holds.
    pub registry: Vec<RegistryEntry>,
    /// The data side's start-time check: `None` when it passed.
    pub check: Option<TabError>,
    /// The fingerprint of the admin's configuration in the application
    /// (S7). The backoffice compares it with its own.
    pub fingerprint: String,
    /// Where staff sign in.
    pub sign_in: SignIn,
}

/// What the application answers, when the answer is not an error.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Reply {
    /// To `Hello`.
    Hello(Welcome),
    /// To `Staff`: the member of staff, or `None`.
    Staff(Option<StaffCard>),
    /// To a call, a write in a transaction, a commit or a rollback.
    Answer(Answer),
    /// To `Begin`: the transaction's id.
    Opened {
        /// The id.
        tx: String,
    },
    /// To a panel's call: the panel's answer, as its JSON text.
    Panel(String),
    /// To `Journal`: the application took the entry.
    Recorded,
}

/// What a call through the wire answers the client with.
pub type Replied = Result<Reply, TabError>;

/// The fingerprint of an admin's configuration (S7): the package version,
/// and the model, resource and tab keys, on one line. Both binaries compute
/// it from the same code; a difference stops the backoffice's start.
pub fn fingerprint(config: &brocanth_admin::AdminConfig, version: &str) -> String {
    format!(
        "{version}; models: {}; resources: {}; tabs: {}",
        config.configured_keys().join(","),
        config.resource_keys().join(","),
        config.tab_keys().join(",")
    )
}

/// Checks the wire's settings at start, in both binaries (W3), and
/// returns the secret when either half is on.
///
/// `wire` is `[backoffice] wire`, `data_url` is `[backoffice] data_url`,
/// `secret` is `[backoffice] service_secret`.
///
/// # Errors
///
/// A missing or short secret, a `data_url` that is not an `http://` or
/// `https://` URL, a zero timeout or cap; each with a `help:` line.
pub fn check_settings(
    wire: bool,
    data_url: Option<&str>,
    secret: Option<&str>,
    tx_timeout_secs: u64,
    tx_max: usize,
) -> Result<Option<ServiceSecret>, String> {
    let data_url = data_url.filter(|url| !url.trim().is_empty());
    if let Some(url) = data_url {
        check_url(url)?;
    }
    if tx_timeout_secs == 0 {
        return Err(
            "`[backoffice] tx_timeout_secs` is 0, so a transaction would roll back \
                    before its first write\nhelp: set it to a whole number of seconds, such as 30"
                .to_string(),
        );
    }
    if tx_max == 0 {
        return Err(
            "`[backoffice] tx_max` is 0, so the wire could open no transaction\n\
                    help: set it to the number of transactions it may hold, such as 32"
                .to_string(),
        );
    }
    if !wire && data_url.is_none() {
        return Ok(None);
    }
    let needed_by = if wire {
        "`[backoffice] wire` is true"
    } else {
        "`[backoffice] data_url` is set"
    };
    match secret {
        None => Err(format!(
            "{needed_by}, and `[backoffice] service_secret` is not set\n\
             help: give both binaries the same secret of 32 bytes or more: \
             --backoffice.service_secret_file=PATH or --backoffice.service_secret_env=VAR \
             (make one with `openssl rand -hex 32`)"
        )),
        Some(secret) => ServiceSecret::parse(secret).map(Some),
    }
}

/// Checks `[backoffice] data_url`: an `http://` or `https://` URL with a
/// host.
///
/// # Errors
///
/// The problem, with a `help:` line.
pub fn check_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"));
    match rest {
        Some(host) if !host.is_empty() && !host.starts_with('/') => Ok(()),
        _ => Err(format!(
            "`[backoffice] data_url` is {url:?}, which is not an http:// or https:// URL\n\
             help: set it to where the application listens, such as http://127.0.0.1:3000"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{Read, Search};

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn no_half_on_needs_no_secret() {
        assert!(matches!(
            check_settings(false, None, None, 30, 32),
            Ok(None)
        ));
        assert!(matches!(
            check_settings(false, Some(""), None, 30, 32),
            Ok(None)
        ));
    }

    #[test]
    fn either_half_needs_the_secret() {
        let error = check_settings(true, None, None, 30, 32).expect_err("no secret");
        assert!(error.contains("`[backoffice] wire` is true"), "{error}");
        assert!(error.contains("service_secret_file"), "{error}");
        assert!(error.contains("help:"), "{error}");
        let error =
            check_settings(false, Some("http://app:3000"), None, 30, 32).expect_err("no secret");
        assert!(error.contains("data_url"), "{error}");
        assert!(check_settings(true, None, Some(SECRET), 30, 32)
            .expect("a secret")
            .is_some());
    }

    #[test]
    fn a_short_secret_and_a_bad_url_are_refused() {
        let error = check_settings(true, None, Some("short"), 30, 32).expect_err("short");
        assert!(error.contains("32 bytes"), "{error}");
        let error =
            check_settings(false, Some("app:3000"), Some(SECRET), 30, 32).expect_err("no scheme");
        assert!(error.contains("http://"), "{error}");
        assert!(check_url("https://admin.example.com").is_ok());
        assert!(check_url("http:///path").is_err());
    }

    #[test]
    fn a_zero_timeout_or_cap_is_refused() {
        assert!(check_settings(true, None, Some(SECRET), 0, 32).is_err());
        assert!(check_settings(true, None, Some(SECRET), 30, 0).is_err());
    }

    #[test]
    fn every_ask_and_reply_survives_json() {
        let asks = [
            Ask::Hello { version: VERSION },
            Ask::Staff {
                session: "s".into(),
            },
            Ask::Call {
                session: "s".into(),
                op: Op::Read(Read::Count {
                    model: "post".into(),
                    search: Search::default(),
                    scope: crate::contract::Scope::Unscoped,
                }),
            },
            Ask::Begin {
                session: "s".into(),
            },
            Ask::Commit { tx: "a".into() },
            Ask::Rollback { tx: "a".into() },
            Ask::Panel {
                tab: "flags".into(),
                session: String::new(),
                call: "\"Read\"".into(),
            },
            Ask::Journal {
                session: "s".into(),
                entry: JournalEntry {
                    who: Some("forged".into()),
                    model: "post".into(),
                    table: "posts".into(),
                    key: "1".into(),
                    label: "One".into(),
                    kind: Wrote::Updated,
                    fields: vec![Change {
                        name: "title".into(),
                        before: Some("a".into()),
                        after: None,
                    }],
                },
            },
        ];
        for ask in asks {
            assert_eq!(crate::json::trip(&ask).expect("trips"), ask);
        }
        let replies: [Replied; 4] = [
            Ok(Reply::Opened { tx: "id".into() }),
            Ok(Reply::Staff(Some(StaffCard {
                account: "7".into(),
                email: Some("ada@example.com".into()),
                email_verified: true,
                superuser: false,
                roles: vec!["editor".into()],
                permissions: vec!["post.edit".into()],
            }))),
            Ok(Reply::Recorded),
            Ok(Reply::Hello(Welcome {
                version: VERSION,
                registry: Vec::new(),
                check: None,
                fingerprint: "0.1.0; models: ; resources: ; tabs: ".into(),
                sign_in: SignIn::default(),
            })),
        ];
        for reply in replies {
            assert_eq!(crate::json::trip(&reply).expect("trips"), reply);
        }
    }
}
