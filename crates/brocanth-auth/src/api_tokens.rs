//! Personal API tokens: a credential a program sends as
//! `Authorization: Bearer <token>`.
//!
//! The account holder makes one on a page, sees it once, and revokes it
//! when it leaks or is no longer needed. The store keeps a digest of it,
//! never the token. A token holds scopes, and a scope narrows what the
//! account may do; it never adds to it.
//!
//! # The token
//!
//! `<prefix>_pat_<id>_<secret>`, for example
//! `myblog_pat_3f9c0a7e51d2b846_<64 hex digits>`:
//!
//! * **prefix**: the application's own word, 2 to 24 lowercase letters,
//!   digits or `_`. Then `pat`, "personal access token". A secret scanner
//!   matches `<prefix>_pat_[0-9a-f]{16}_[0-9a-f]{64}` and finds a token
//!   pushed to a repository or pasted in a ticket.
//! * **id**: 8 random bytes in hex. The lookup key. It is not a secret:
//!   the list page shows it, a log line may carry it.
//! * **secret**: 32 bytes from the operating system's CSPRNG, in hex.
//!
//! Hex and `_` only, so a double click selects the whole token in a
//! terminal and no character needs escaping in a header or a shell.
//!
//! # Decisions
//!
//! * **The store keeps SHA-256 of the token, not argon2id.** A slow hash
//!   protects a secret a person chose, which has few bits, against a
//!   guesser who holds the database. This secret has 256 bits from the
//!   CSPRNG: nobody enumerates that space, fast hash or slow. A slow hash
//!   would cost every API request tens of milliseconds of CPU and give a
//!   stranger a lever to burn it. A database leak hands over digests, and
//!   no digest is a token a server accepts.
//! * **Look up by id, then compare the digest in constant time.** The id
//!   finds the row with the primary key; [`crate::random::ct_eq`] compares
//!   the digest, so the time of an answer says nothing about how much of
//!   a guess was right.
//! * **One answer for every refusal.** A malformed, unknown, wrong,
//!   expired or revoked token is [`AuthError::InvalidToken`]. A caller
//!   learns nothing from the reason, and the owner sees the state on the
//!   list page.
//! * **Making a token wants a fresh elevation.** [`ApiTokens::issue`] takes
//!   an [`AccountHolder`], which an impersonated session cannot build, and
//!   refuses one that did not type its password in the last
//!   [`DEFAULT_ELEVATION_TTL`] seconds. A token outlives any session, so a
//!   stolen cookie must not mint one.
//! * **A token never holds more than its account.** A [`Bearer`] is the
//!   account plus a set of scopes. A handler decides what the account may
//!   do, as it does for a session, then [`Bearer::allows`] (or
//!   [`Bearer::gate`], a `brocanth-policy` predicate ANDed to the rule)
//!   narrows it. A scope the application no longer lists grants nothing.
//!   A bearer request is never staff: staff come from a session.
//! * **The last use is written at most once in [`TOUCH_EVERY`] seconds.**
//!   A busy token would otherwise write its row on every request.
//! * **A revoked or expired token keeps its row.** The list shows it,
//!   marked, so its owner sees what happened to it.
//! * **A token survives a password change and "sign out everywhere".**
//!   As on GitHub: it is a credential of its own, for a program, and its
//!   owner revokes it on its own page.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use crate::clock::{Clock, UnixTime};
use crate::error::AuthError;
use crate::identity::AccountId;
use crate::impersonation::AccountHolder;
use crate::mfa::DEFAULT_ELEVATION_TTL;
use crate::random::{ct_eq, random_bytes, sha256};
use crate::storage::{ApiTokenRecord, ApiTokenStore};

/// The kind in every token: a personal access token.
pub const KIND: &str = "pat";

/// The bytes of the id: 64 bits, so two tokens never draw the same one.
pub const ID_BYTES: usize = 8;

/// The bytes of the secret: 256 bits.
pub const SECRET_BYTES: usize = 32;

/// The seconds between two writes of a token's last use.
pub const TOUCH_EVERY: i64 = 300;

/// The longest life a token may be given: five years, in seconds.
pub const MAX_LIFETIME: i64 = 5 * 366 * 86_400;

/// A token in the clear, as [`ApiTokens::issue`] hands it out once.
///
/// `Debug` prints `<redacted>`, so a log line that formats the value by
/// mistake does not carry the token.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiTokenSecret(String);

impl ApiTokenSecret {
    /// The token, to show its owner once.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiTokenSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiTokenSecret(<redacted>)")
    }
}

/// What the list page shows of a token: everything but its digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiTokenInfo {
    /// The short id inside the token.
    pub id: String,
    /// The name its owner gave it.
    pub name: String,
    /// What it may do.
    pub scopes: Vec<String>,
    /// When it was made.
    pub created_at: UnixTime,
    /// When it last authenticated a request.
    pub last_used_at: Option<UnixTime>,
    /// When it stops working, or `None` for never.
    pub expires_at: Option<UnixTime>,
    /// When it was revoked, or `None`.
    pub revoked_at: Option<UnixTime>,
}

impl ApiTokenInfo {
    /// Whether it still authenticates a request at `now`.
    pub fn is_active(&self, now: UnixTime) -> bool {
        self.revoked_at.is_none() && self.expires_at.is_none_or(|at| now < at)
    }
}

impl From<&ApiTokenRecord> for ApiTokenInfo {
    fn from(record: &ApiTokenRecord) -> Self {
        Self {
            id: record.id.clone(),
            name: record.name.clone(),
            scopes: record.scopes.clone(),
            created_at: record.created_at,
            last_used_at: record.last_used_at,
            expires_at: record.expires_at,
            revoked_at: record.revoked_at,
        }
    }
}

/// A new token, from [`ApiTokens::issue`]: the token to show once, and
/// what the list will show of it.
#[derive(Debug)]
pub struct IssuedApiToken {
    /// The token in the clear. Show it once; nothing can show it again.
    pub token: ApiTokenSecret,
    /// The token as the list shows it.
    pub info: ApiTokenInfo,
}

/// What to make a token from.
#[derive(Clone, Debug, Default)]
pub struct NewApiToken {
    /// A name to tell it apart: 1 to 100 characters, no control character.
    pub name: String,
    /// What it may do: one or more of the application's scopes.
    pub scopes: Vec<String>,
    /// Its life in seconds, up to [`MAX_LIFETIME`], or `None` for a token
    /// that works until it is revoked.
    pub expires_in: Option<i64>,
}

/// The account and the scopes a valid bearer token carries, for one
/// request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bearer {
    account: AccountId,
    token: String,
    scopes: BTreeSet<String>,
}

impl Bearer {
    /// Whose token it is. Decide what this account may do as for a session,
    /// then narrow it with [`Bearer::allows`].
    pub fn account(&self) -> &AccountId {
        &self.account
    }

    /// The token's id, for a log line or an audit entry.
    pub fn token_id(&self) -> &str {
        &self.token
    }

    /// The scopes it holds that the application still lists.
    pub fn scopes(&self) -> impl Iterator<Item = &str> {
        self.scopes.iter().map(String::as_str)
    }

    /// Whether the token holds `scope`.
    pub fn allows(&self, scope: &str) -> bool {
        self.scopes.contains(scope)
    }

    /// `scope` as a row predicate: every row when the token holds it, none
    /// when it does not.
    ///
    /// AND it to the account's own rule, so a token reaches at most the rows
    /// its account reaches, and only with the scope:
    ///
    /// ```ignore
    /// fn list(&self, who: &Bearer) -> EntityPred<Post> {
    ///     Pred::eq(PostColumn::AuthorId, who.account().as_str())
    ///         .and(who.gate("read"))
    /// }
    /// ```
    #[cfg(feature = "policy")]
    pub fn gate<C: brocanth_policy::Column>(&self, scope: &str) -> brocanth_policy::Pred<C> {
        if self.allows(scope) {
            brocanth_policy::Pred::Always
        } else {
            brocanth_policy::Pred::Never
        }
    }
}

/// The token in an `Authorization` header value: `Bearer <token>`, the
/// scheme in any case (RFC 7235). `None` for another scheme or no token.
pub fn bearer_token(header: &str) -> Option<&str> {
    let (scheme, rest) = header.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    (!token.is_empty()).then_some(token)
}

/// Personal API tokens over a store. Build it with
/// [`Auth::api_tokens`](crate::plugin::Auth::api_tokens).
pub struct ApiTokens<S: ApiTokenStore, C: Clock> {
    store: Arc<S>,
    clock: Arc<C>,
    /// `<prefix>_pat_`.
    head: String,
    scopes: BTreeSet<String>,
}

impl<S: ApiTokenStore, C: Clock> ApiTokens<S, C> {
    /// Tokens that start with `prefix` and may hold the `scopes`.
    ///
    /// # Errors
    /// [`AuthError::Misconfigured`] when the prefix is not 2 to 24
    /// lowercase letters, digits or `_`, a scope is not 1 to 64 lowercase
    /// letters, digits, `:`, `.`, `_` or `-`, or there is no scope.
    pub fn new<'a>(
        store: Arc<S>,
        clock: Arc<C>,
        prefix: &str,
        scopes: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, AuthError> {
        let prefix_ok = (2..=24).contains(&prefix.len())
            && prefix
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && !prefix.starts_with('_')
            && !prefix.ends_with('_');
        if !prefix_ok {
            return Err(AuthError::misconfigured(format!(
                "the API token prefix {prefix:?} is not 2 to 24 lowercase letters, digits \
                 or `_`, with a letter or digit at each end\n\
                 help: set `PREFIX` in src/plugins/api_tokens/mod.rs to a short name of \
                 this application, such as `myblog`"
            )));
        }
        let mut catalog = BTreeSet::new();
        for scope in scopes {
            if !scope_ok(scope) {
                return Err(AuthError::misconfigured(format!(
                    "the API token scope {scope:?} is not 1 to 64 lowercase letters, digits, \
                     `:`, `.`, `_` or `-`\n\
                     help: rename it in `SCOPES` in src/plugins/api_tokens/mod.rs"
                )));
            }
            catalog.insert(scope.to_string());
        }
        if catalog.is_empty() {
            return Err(AuthError::misconfigured(
                "no API token scope: a token would allow nothing\n\
                 help: list at least one scope in `SCOPES` in src/plugins/api_tokens/mod.rs",
            ));
        }
        Ok(Self {
            store,
            clock,
            head: format!("{prefix}_{KIND}_"),
            scopes: catalog,
        })
    }

    /// The scopes a token may hold, sorted.
    pub fn scopes(&self) -> impl Iterator<Item = &str> {
        self.scopes.iter().map(String::as_str)
    }

    /// What every token starts with: `<prefix>_pat_`.
    pub fn head(&self) -> &str {
        &self.head
    }

    /// A new token for the holder's account.
    ///
    /// # Errors
    /// * [`AuthError::ElevationRequired`] when the holder did not type its
    ///   password in the last [`DEFAULT_ELEVATION_TTL`] seconds.
    /// * [`AuthError::Misconfigured`] for a name, a scope or a life this
    ///   page should have refused: the message says which.
    /// * [`AuthError::Crypto`] when the OS has no randomness.
    pub async fn issue(
        &self,
        holder: &AccountHolder,
        new: NewApiToken,
    ) -> Result<IssuedApiToken, AuthError> {
        let now = self.clock.now();
        if !holder.elevation_is_fresh(now, DEFAULT_ELEVATION_TTL) {
            return Err(AuthError::ElevationRequired);
        }
        let name = new.name.trim();
        if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
            return Err(AuthError::misconfigured(
                "a token name is 1 to 100 characters, with no control character\n\
                 help: check the name on the form before calling issue",
            ));
        }
        let mut scopes = BTreeSet::new();
        for scope in &new.scopes {
            if !self.scopes.contains(scope) {
                return Err(AuthError::misconfigured(format!(
                    "{scope:?} is not one of this application's API token scopes\n\
                     help: offer only the scopes `ApiTokens::scopes` lists"
                )));
            }
            scopes.insert(scope.clone());
        }
        if scopes.is_empty() {
            return Err(AuthError::misconfigured(
                "a token needs at least one scope\nhelp: tick a scope on the form",
            ));
        }
        let expires_at = match new.expires_in {
            None => None,
            Some(life) if (1..=MAX_LIFETIME).contains(&life) => Some(now + life),
            Some(life) => {
                return Err(AuthError::misconfigured(format!(
                    "a token lives 1 to {MAX_LIFETIME} seconds, not {life}\n\
                     help: offer lives up to five years, or none"
                )))
            }
        };
        let id = hex(&random_bytes(ID_BYTES)?);
        let secret = hex(&random_bytes(SECRET_BYTES)?);
        let token = format!("{}{id}_{secret}", self.head);
        let record = ApiTokenRecord {
            id,
            account: holder.account().clone(),
            name: name.to_string(),
            scopes: scopes.into_iter().collect(),
            digest: sha256(token.as_bytes()),
            created_at: now,
            last_used_at: None,
            expires_at,
            revoked_at: None,
        };
        self.store.create_api_token(record.clone()).await?;
        Ok(IssuedApiToken {
            token: ApiTokenSecret(token),
            info: ApiTokenInfo::from(&record),
        })
    }

    /// Every token of the account, newest first, revoked and expired ones
    /// too.
    ///
    /// # Errors
    /// [`AuthError::Store`] when the store fails.
    pub async fn list(&self, account: &AccountId) -> Result<Vec<ApiTokenInfo>, AuthError> {
        Ok(self
            .store
            .api_tokens_of(account)
            .await?
            .iter()
            .map(ApiTokenInfo::from)
            .collect())
    }

    /// Revokes the account's token `id`. `false` when the account has no
    /// such token or it was revoked already.
    ///
    /// # Errors
    /// [`AuthError::Store`] when the store fails.
    pub async fn revoke(&self, account: &AccountId, id: &str) -> Result<bool, AuthError> {
        Ok(self
            .store
            .revoke_api_token(account, id, self.clock.now())
            .await?)
    }

    /// The account and scopes of a token, and its last use noted.
    ///
    /// # Errors
    /// [`AuthError::InvalidToken`] for a token that is malformed, unknown,
    /// wrong, expired or revoked: one answer for all five.
    /// [`AuthError::Store`] when the store fails.
    pub async fn authenticate(&self, token: &str) -> Result<Bearer, AuthError> {
        // Malformed tokens cost no query.
        let id = self.id_of(token).ok_or(AuthError::InvalidToken)?;
        let record = self.store.api_token(id).await?;
        let presented = sha256(token.as_bytes());
        // A missing row is compared against zeros, so an unknown id takes
        // the same steps as a wrong secret.
        let stored = record.as_ref().map_or([0u8; 32], |r| r.digest);
        let matches = ct_eq(&presented, &stored);
        let Some(record) = record.filter(|_| matches) else {
            return Err(AuthError::InvalidToken);
        };
        let now = self.clock.now();
        if !ApiTokenInfo::from(&record).is_active(now) {
            return Err(AuthError::InvalidToken);
        }
        if record.last_used_at.is_none_or(|at| now - at >= TOUCH_EVERY) {
            self.store.touch_api_token(&record.id, now).await?;
        }
        let scopes = record
            .scopes
            .into_iter()
            .filter(|scope| self.scopes.contains(scope))
            .collect();
        Ok(Bearer {
            account: record.account,
            token: record.id,
            scopes,
        })
    }

    /// The id inside a well-formed token of this application.
    fn id_of<'t>(&self, token: &'t str) -> Option<&'t str> {
        let rest = token.strip_prefix(self.head.as_str())?;
        let (id, secret) = rest.split_once('_')?;
        let hex_of = |text: &str, bytes: usize| {
            text.len() == bytes * 2
                && text
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        (hex_of(id, ID_BYTES) && hex_of(secret, SECRET_BYTES)).then_some(id)
    }
}

/// Whether `scope` is a name a token may hold.
fn scope_ok(scope: &str) -> bool {
    (1..=64).contains(&scope.len())
        && scope.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b':' | b'.' | b'_' | b'-')
        })
}

/// Lowercase hex.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::TestClock;
    use crate::memory::MemoryStore;
    use crate::storage::{AuthStore as _, NewAccount};

    const T0: UnixTime = 1_700_000_000;

    struct Setup {
        tokens: ApiTokens<MemoryStore, TestClock>,
        store: Arc<MemoryStore>,
        clock: Arc<TestClock>,
        account: AccountId,
    }

    async fn setup() -> Setup {
        let store = Arc::new(MemoryStore::new());
        let clock = Arc::new(TestClock::at(T0));
        let account = store
            .create_account(NewAccount {
                email: None,
                password_hash: None,
                email_verified: false,
            })
            .await
            .expect("an account")
            .id;
        let tokens = ApiTokens::new(store.clone(), clock.clone(), "myblog", ["read", "write"])
            .expect("tokens");
        Setup {
            tokens,
            store,
            clock,
            account,
        }
    }

    fn elevated(account: &AccountId) -> AccountHolder {
        AccountHolder::without_a_session(account.clone())
    }

    fn new(scopes: &[&str], expires_in: Option<i64>) -> NewApiToken {
        NewApiToken {
            name: "deploy script".to_string(),
            scopes: scopes.iter().map(|s| (*s).to_string()).collect(),
            expires_in,
        }
    }

    #[tokio::test]
    async fn a_token_has_the_prefix_the_kind_an_id_and_a_256_bit_secret() {
        let s = setup().await;
        let issued = s
            .tokens
            .issue(&elevated(&s.account), new(&["read"], None))
            .await
            .expect("issued");
        let token = issued.token.as_str();
        let rest = token.strip_prefix("myblog_pat_").expect("the prefix");
        let (id, secret) = rest.split_once('_').expect("id and secret");
        assert_eq!(id.len(), 16);
        assert_eq!(secret.len(), 64);
        assert_eq!(id, issued.info.id);
        assert!(!format!("{:?}", issued.token).contains(secret));
    }

    #[tokio::test]
    async fn the_store_keeps_the_digest_and_never_the_token() {
        let s = setup().await;
        let issued = s
            .tokens
            .issue(&elevated(&s.account), new(&["read"], None))
            .await
            .expect("issued");
        let record = s
            .store
            .api_token(&issued.info.id)
            .await
            .expect("the store")
            .expect("the row");
        assert_eq!(record.digest, sha256(issued.token.as_str().as_bytes()));
        let secret = issued.token.as_str().rsplit('_').next().expect("a secret");
        assert!(!format!("{record:?}").contains(secret));
    }

    #[tokio::test]
    async fn a_token_authenticates_as_its_account_with_its_scopes() {
        let s = setup().await;
        let issued = s
            .tokens
            .issue(&elevated(&s.account), new(&["read"], None))
            .await
            .expect("issued");
        let bearer = s
            .tokens
            .authenticate(issued.token.as_str())
            .await
            .expect("valid");
        assert_eq!(bearer.account(), &s.account);
        assert!(bearer.allows("read"));
        assert!(
            !bearer.allows("write"),
            "a token holds only what it was given"
        );
        assert_eq!(bearer.token_id(), issued.info.id);
    }

    #[tokio::test]
    async fn every_refusal_is_the_same_invalid_token() {
        let s = setup().await;
        let issued = s
            .tokens
            .issue(&elevated(&s.account), new(&["read"], Some(60)))
            .await
            .expect("issued");
        let token = issued.token.as_str().to_string();
        let mut wrong = token.clone();
        let last = wrong.pop().expect("a digit");
        wrong.push(if last == '0' { '1' } else { '0' });
        let unknown = format!("myblog_pat_{}_{}", "0".repeat(16), "0".repeat(64));
        for bad in [
            "",
            "nonsense",
            "other_pat_0000000000000000_00",
            unknown.as_str(),
            wrong.as_str(),
            &token.to_uppercase(),
        ] {
            assert!(
                matches!(
                    s.tokens.authenticate(bad).await,
                    Err(AuthError::InvalidToken)
                ),
                "{bad}"
            );
        }

        s.clock.advance(60);
        assert!(
            matches!(
                s.tokens.authenticate(&token).await,
                Err(AuthError::InvalidToken)
            ),
            "expired"
        );
    }

    #[tokio::test]
    async fn a_revoked_token_stops_and_stays_in_the_list() {
        let s = setup().await;
        let issued = s
            .tokens
            .issue(&elevated(&s.account), new(&["read"], None))
            .await
            .expect("issued");
        let other = AccountId::new("somebody-else");
        assert!(!s
            .tokens
            .revoke(&other, &issued.info.id)
            .await
            .expect("the store"));
        assert!(s
            .tokens
            .revoke(&s.account, &issued.info.id)
            .await
            .expect("the store"));
        assert!(!s
            .tokens
            .revoke(&s.account, &issued.info.id)
            .await
            .expect("the store"));
        assert!(matches!(
            s.tokens.authenticate(issued.token.as_str()).await,
            Err(AuthError::InvalidToken)
        ));
        let listed = s.tokens.list(&s.account).await.expect("the list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].revoked_at, Some(T0));
        assert!(!listed[0].is_active(T0));
    }

    #[tokio::test]
    async fn making_a_token_wants_a_fresh_elevation_and_a_known_scope() {
        let s = setup().await;
        let session = crate::storage::SessionRecord {
            id: crate::session::SessionId::generate().expect("an id"),
            account: s.account.clone(),
            created_at: T0,
            last_seen_at: T0,
            absolute_expires_at: T0 + 3600,
            privilege: crate::session::Privilege::Authenticated,
            factors: crate::mfa::FactorSet::default(),
            impersonation: None,
        };
        let holder = AccountHolder::of(&session).expect("a holder");
        assert!(matches!(
            s.tokens.issue(&holder, new(&["read"], None)).await,
            Err(AuthError::ElevationRequired)
        ));
        let elevated = elevated(&s.account);
        for bad in [
            new(&["admin"], None),
            new(&[], None),
            new(&["read"], Some(0)),
            new(&["read"], Some(MAX_LIFETIME + 1)),
            NewApiToken {
                name: "  ".to_string(),
                ..new(&["read"], None)
            },
        ] {
            assert!(
                matches!(
                    s.tokens.issue(&elevated, bad.clone()).await,
                    Err(AuthError::Misconfigured(_))
                ),
                "{bad:?}"
            );
        }
    }

    #[tokio::test]
    async fn the_last_use_is_written_at_most_once_in_five_minutes() {
        let s = setup().await;
        let issued = s
            .tokens
            .issue(&elevated(&s.account), new(&["read"], None))
            .await
            .expect("issued");
        let used = || async {
            s.store
                .api_token(&issued.info.id)
                .await
                .expect("the store")
                .expect("the row")
                .last_used_at
        };
        assert_eq!(used().await, None);
        s.tokens
            .authenticate(issued.token.as_str())
            .await
            .expect("valid");
        assert_eq!(used().await, Some(T0));
        s.clock.advance(TOUCH_EVERY - 1);
        s.tokens
            .authenticate(issued.token.as_str())
            .await
            .expect("valid");
        assert_eq!(used().await, Some(T0), "not written again yet");
        s.clock.advance(1);
        s.tokens
            .authenticate(issued.token.as_str())
            .await
            .expect("valid");
        assert_eq!(used().await, Some(T0 + TOUCH_EVERY));
    }

    #[tokio::test]
    async fn a_scope_the_application_dropped_grants_nothing() {
        let s = setup().await;
        let issued = s
            .tokens
            .issue(&elevated(&s.account), new(&["read", "write"], None))
            .await
            .expect("issued");
        let narrower =
            ApiTokens::new(s.store.clone(), s.clock.clone(), "myblog", ["read"]).expect("tokens");
        let bearer = narrower
            .authenticate(issued.token.as_str())
            .await
            .expect("valid");
        assert!(bearer.allows("read"));
        assert!(!bearer.allows("write"));
    }

    #[cfg(feature = "policy")]
    #[tokio::test]
    async fn a_scope_as_a_predicate_narrows_the_accounts_rule_and_never_widens_it() {
        use brocanth_policy::{Column, Pred};

        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        enum Col {
            Owner,
        }
        impl Column for Col {
            const ALL: &'static [Self] = &[Self::Owner];
            fn name(&self) -> &'static str {
                "owner"
            }
        }

        let s = setup().await;
        let issued = s
            .tokens
            .issue(&elevated(&s.account), new(&["read"], None))
            .await
            .expect("issued");
        let bearer = s
            .tokens
            .authenticate(issued.token.as_str())
            .await
            .expect("valid");
        assert_eq!(bearer.gate::<Col>("read"), Pred::Always);
        assert_eq!(bearer.gate::<Col>("write"), Pred::Never);
        let own = || Pred::<Col>::eq(Col::Owner, bearer.account().as_str());
        assert_eq!(own().and(bearer.gate("read")), own(), "the account's rule");
        assert_eq!(own().and(bearer.gate("write")), Pred::Never, "nothing");
    }

    #[test]
    fn a_bad_prefix_or_scope_is_refused_with_help() {
        let store = Arc::new(MemoryStore::new());
        let clock = Arc::new(TestClock::at(T0));
        for (prefix, scopes) in [
            ("x", vec!["read"]),
            ("My-Blog", vec!["read"]),
            ("_blog", vec!["read"]),
            ("myblog", vec!["Read"]),
            ("myblog", vec![]),
        ] {
            match ApiTokens::new(store.clone(), clock.clone(), prefix, scopes) {
                Err(AuthError::Misconfigured(why)) => assert!(why.contains("help:"), "{why}"),
                _ => panic!("{prefix} was accepted"),
            }
        }
    }

    #[test]
    fn the_bearer_scheme_is_read_in_any_case() {
        assert_eq!(bearer_token("Bearer abc"), Some("abc"));
        assert_eq!(bearer_token("bearer  abc "), Some("abc"));
        assert_eq!(bearer_token("Basic abc"), None);
        assert_eq!(bearer_token("Bearer "), None);
        assert_eq!(bearer_token("Bearer"), None);
    }
}
