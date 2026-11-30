//! Who a session is, as the application decides it (S4, S5).

use std::any::Any;
use std::sync::Arc;

use async_trait::async_trait;
use brocanth_admin::policy::Principal;

use crate::contract::{Claim, StaffCard, TabError};

/// The application's answer to "who is this session": the rules of
/// `brocanth_auth::Staff::from_cookie_header`, one code path in both modes.
///
/// `None` for no session, a dead one, a pre-login one, an impersonated one,
/// or an account that is not staff. The generated `backoffice` plugin
/// implements it over the `auth` plugin with `superuser`; without it, the
/// wire knows nobody ([`Nobody`]).
#[async_trait]
pub trait Principals: Send + Sync + 'static {
    /// The member of staff behind `session`, the value of the session
    /// cookie. Never called with an empty value.
    ///
    /// # Errors
    ///
    /// When the store fails.
    async fn resolve(&self, session: &str) -> Result<Option<Resolved>, TabError>;
}

/// A session the application resolved: what the backoffice may see (the
/// card), what RBAC and the database identity read (the claim), and the
/// application's own principal value, which the row policies and the user
/// label read.
#[derive(Clone)]
pub struct Resolved {
    card: StaffCard,
    claim: Claim,
    subject: Arc<dyn Any + Send + Sync>,
}

impl std::fmt::Debug for Resolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolved")
            .field("card", &self.card)
            .field("claim", &self.claim)
            .finish_non_exhaustive()
    }
}

impl Resolved {
    /// A member of staff: their card, their claim, and the value the
    /// admin's policies see as the principal (`brocanth_auth::Staff`).
    pub fn new<T: Any + Send + Sync>(card: StaffCard, claim: Claim, subject: T) -> Resolved {
        Resolved {
            card,
            claim,
            subject: Arc::new(subject),
        }
    }

    /// A member of staff whose principal is their claim: for a data side
    /// with no staff type of its own, such as a test.
    pub fn of_card(card: StaffCard) -> Resolved {
        let claim = card.claim();
        Resolved::new(card, claim.clone(), claim)
    }

    /// What the backoffice may see.
    pub fn card(&self) -> &StaffCard {
        &self.card
    }

    /// What RBAC and the database identity read.
    pub fn claim(&self) -> &Claim {
        &self.claim
    }

    /// The application's principal: what the row policies compile for.
    pub fn principal(&self) -> Principal<'_> {
        Principal::new(&*self.subject)
    }
}

/// Knows nobody: every session is anonymous. The wire of a project with no
/// staff type, and the default of a [`super::WireServer`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Nobody;

#[async_trait]
impl Principals for Nobody {
    async fn resolve(&self, _session: &str) -> Result<Option<Resolved>, TabError> {
        Ok(None)
    }
}

/// What a resolver passed to [`resolve_with`] answers: a future that owns
/// what it reads.
pub type Resolving =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<Resolved>, TabError>> + Send>>;

/// [`Principals`] over an async function of the session: what a generated
/// project writes, with no `async-trait` of its own.
pub fn resolve_with<F>(resolve: F) -> Arc<dyn Principals>
where
    F: Fn(String) -> Resolving + Send + Sync + 'static,
{
    Arc::new(ResolveWith(resolve))
}

struct ResolveWith<F>(F);

#[async_trait]
impl<F> Principals for ResolveWith<F>
where
    F: Fn(String) -> Resolving + Send + Sync + 'static,
{
    async fn resolve(&self, session: &str) -> Result<Option<Resolved>, TabError> {
        (self.0)(session.to_string()).await
    }
}

#[async_trait]
impl<F> Principals for F
where
    F: Fn(&str) -> Option<Resolved> + Send + Sync + 'static,
{
    async fn resolve(&self, session: &str) -> Result<Option<Resolved>, TabError> {
        Ok(self(session))
    }
}
