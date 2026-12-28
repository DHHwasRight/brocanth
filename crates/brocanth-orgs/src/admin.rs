//! The orgs, as a tab of the backoffice (docs/orgs.md §11, O22).
//!
//! - `read` (`orgs.read`): every org, newest first, with its member count;
//!   one org with its members and its pending invitations.
//! - `edit` (`orgs.edit`): change a member's role, revoke an invitation.
//!   The org keeps an owner (O10).
//! - `owner` (`orgs.owner`): delete an org, with its slug typed as the
//!   confirmation and the application's hook in the same transaction
//!   (O19).
//!
//! Staff are not members. The tab reads and writes as the store's identity
//! (the `orgs` role under row-level security), through the `*_by_staff`
//! methods, which skip the members' level check: the tab's RBAC is the
//! check. Each change is told to the store's journal under the member of
//! staff's name.
//!
//! The tab reads and acts through [`OrgsData`] (docs/backoffice.md §7.6),
//! in this process or over the backoffice wire. [`OrgsServe`] names the
//! level each call needs, so the wire server refuses a delete to a claim
//! without `orgs.owner`. In this process the admin's policy gates the tab
//! and its buttons (`edit`); the delete asks [`StaffFn`] for `owner`, on
//! the data side, so a hand-made POST is refused too.

use std::sync::Arc;

use async_trait::async_trait;
use brocanth_admin::admin::AdminError;
use brocanth_admin::late::Late;
use brocanth_admin::panel::remote::{Grants, PanelServe, PanelWire};
use brocanth_admin::panel::{Panel, PanelPage, PanelRequest};
use brocanth_admin::parts::{self, escape};
use brocanth_admin::policy::{Level, Principal};
use serde::{Deserialize, Serialize};

use crate::{Invitation, MemberRow, Org, OrgError, OrgStore, OrgSummary};

/// The tab's key: its RBAC resource, and its name on the backoffice wire.
pub const TAB: &str = "orgs";

/// Orgs per page.
pub const PER_PAGE: u32 = 50;

/// The most orgs one call reads, whatever it asks for (§7.6, P7).
const MAX_PAGE: u32 = 200;

/// Who acts in the tab, as the application knows its staff.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Staffer {
    /// The name the change history keeps: the account id.
    pub name: String,
    /// What the member of staff holds.
    pub grants: Grants,
}

/// Reads a principal as a member of staff: the application's own type in
/// this process, the backoffice's claim on the wire. `None` for nobody.
pub type StaffFn = Arc<dyn for<'p> Fn(&Principal<'p>) -> Option<Staffer> + Send + Sync>;

/// One page of orgs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgsPage {
    /// How many orgs there are.
    pub total: u64,
    /// This page's.
    pub rows: Vec<OrgSummary>,
}

/// One org, as its tab page shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgView {
    /// The org.
    pub org: Org,
    /// Its members, owners first.
    pub members: Vec<MemberRow>,
    /// Its pending invitations, newest first. No token: the store keeps a
    /// digest, and the view carries none.
    pub invitations: Vec<Invitation>,
    /// The application's role names, for the role forms.
    pub roles: Vec<String>,
}

/// What the orgs tab reads and does (docs/backoffice.md §7.6, P1).
///
/// A refusal of the store (the last owner, a wrong confirmation, the
/// application's hook) is an `Err` whose first line the tab shows.
#[async_trait]
pub trait OrgsData: Send + Sync + 'static {
    /// `limit` orgs from `offset`, newest first. Needs `read`.
    ///
    /// # Errors
    /// The failure as text, with a `help:` line.
    async fn page(&self, who: &Principal<'_>, limit: u32, offset: u32) -> Result<OrgsPage, String>;

    /// One org, or `None`. Needs `read`.
    ///
    /// # Errors
    /// The failure as text.
    async fn org(&self, who: &Principal<'_>, id: i64) -> Result<Option<OrgView>, String>;

    /// Gives `account` the role `role` in `org`. Needs `edit`.
    ///
    /// # Errors
    /// The refusal or the failure as text.
    async fn change_role(
        &self,
        who: &Principal<'_>,
        org: i64,
        account: &str,
        role: &str,
    ) -> Result<(), String>;

    /// Revokes a pending invitation of `org`; `false` when none was
    /// pending. Needs `edit`.
    ///
    /// # Errors
    /// The failure as text.
    async fn revoke(&self, who: &Principal<'_>, org: i64, invitation: i64) -> Result<bool, String>;

    /// Deletes `org`, when `confirm` is its slug. Needs `owner`.
    ///
    /// # Errors
    /// The refusal or the failure as text.
    async fn delete(&self, who: &Principal<'_>, org: i64, confirm: &str) -> Result<(), String>;
}

/// One call of [`OrgsData`], as the wire carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrgsCall {
    /// [`OrgsData::page`]. Needs `read`.
    Page {
        /// The most rows.
        limit: u32,
        /// Where the page starts.
        offset: u32,
    },
    /// [`OrgsData::org`]. Needs `read`.
    Org {
        /// The org's id.
        id: i64,
    },
    /// [`OrgsData::change_role`]. Needs `edit`.
    ChangeRole {
        /// The org's id.
        org: i64,
        /// The member's account.
        account: String,
        /// The new role.
        role: String,
    },
    /// [`OrgsData::revoke`]. Needs `edit`.
    Revoke {
        /// The org's id.
        org: i64,
        /// The invitation's id.
        invitation: i64,
    },
    /// [`OrgsData::delete`]. Needs `owner`.
    Delete {
        /// The org's id.
        org: i64,
        /// The slug, as typed.
        confirm: String,
    },
}

/// What an [`OrgsCall`] answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrgsAnswer {
    /// To `Page`.
    Page(OrgsPage),
    /// To `Org`.
    Org(Option<OrgView>),
    /// To `Revoke`.
    Revoked(bool),
    /// To `ChangeRole` and `Delete`.
    Done,
}

impl OrgsCall {
    /// The level the call needs on the tab.
    pub fn level(&self) -> Level {
        match self {
            OrgsCall::Page { .. } | OrgsCall::Org { .. } => Level::Read,
            OrgsCall::ChangeRole { .. } | OrgsCall::Revoke { .. } => Level::Edit,
            OrgsCall::Delete { .. } => Level::Owner,
        }
    }
}

/// The store in this process: empty until the first request that carries
/// it.
struct Local {
    store: Late<OrgStore>,
    staff: StaffFn,
}

impl Local {
    fn store(&self) -> Result<&OrgStore, String> {
        self.store.get().ok_or_else(|| {
            "the orgs plugin is not registered in this application\nhelp: register it, \
             which puts the org store on the request context"
                .to_string()
        })
    }

    /// The member of staff's name, for the history. A principal the
    /// application does not read as staff acts as `staff`.
    fn name(&self, who: &Principal<'_>) -> String {
        (self.staff)(who).map_or_else(|| "staff".to_string(), |s| s.name)
    }
}

fn text(e: OrgError) -> String {
    e.to_string()
}

#[async_trait]
impl OrgsData for Local {
    async fn page(
        &self,
        _who: &Principal<'_>,
        limit: u32,
        offset: u32,
    ) -> Result<OrgsPage, String> {
        let (total, rows) = self
            .store()?
            .all(limit.clamp(1, MAX_PAGE), offset)
            .await
            .map_err(text)?;
        Ok(OrgsPage { total, rows })
    }

    async fn org(&self, _who: &Principal<'_>, id: i64) -> Result<Option<OrgView>, String> {
        let store = self.store()?;
        let Some(org) = store.org(id).await.map_err(text)? else {
            return Ok(None);
        };
        Ok(Some(OrgView {
            members: store.members_of(org.id).await.map_err(text)?,
            invitations: store.invitations_of(org.id).await.map_err(text)?,
            roles: store
                .roles()
                .iter()
                .map(|(r, _)| (*r).to_string())
                .collect(),
            org,
        }))
    }

    async fn change_role(
        &self,
        who: &Principal<'_>,
        org: i64,
        account: &str,
        role: &str,
    ) -> Result<(), String> {
        self.store()?
            .change_role_by_staff(&self.name(who), org, account, role)
            .await
            .map_err(text)
    }

    async fn revoke(&self, who: &Principal<'_>, org: i64, invitation: i64) -> Result<bool, String> {
        self.store()?
            .revoke_by_staff(&self.name(who), org, invitation)
            .await
            .map_err(text)
    }

    async fn delete(&self, who: &Principal<'_>, org: i64, confirm: &str) -> Result<(), String> {
        // The admin's policy asks for `edit` before a button runs; a delete
        // needs `owner`, which only the staff's grants say.
        let staff = (self.staff)(who);
        if !staff
            .as_ref()
            .is_some_and(|s| s.grants.holds(TAB, Level::Owner))
        {
            return Err(format!(
                "deleting an organization needs `{}`\nhelp: ask a superuser for the owner \
                 level on the orgs tab",
                Level::Owner.on(TAB)
            ));
        }
        self.store()?
            .delete_by_staff(&self.name(who), org, confirm)
            .await
            .map_err(text)
    }
}

/// The data side of the orgs tab on the backoffice wire.
pub struct OrgsServe(Arc<dyn OrgsData>);

impl OrgsServe {
    /// Serves `data`.
    pub fn new(data: Arc<dyn OrgsData>) -> OrgsServe {
        OrgsServe(data)
    }

    /// As the wire server takes it.
    pub fn shared(self) -> Arc<dyn PanelServe> {
        Arc::new(self)
    }
}

impl std::fmt::Debug for OrgsServe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OrgsServe")
    }
}

fn decode(call: &str) -> Result<OrgsCall, String> {
    serde_json::from_str(call).map_err(|e| format!("an orgs call did not decode: {e}"))
}

#[async_trait]
impl PanelServe for OrgsServe {
    fn level(&self, call: &str) -> Result<Level, String> {
        decode(call).map(|call| call.level())
    }

    async fn serve(&self, who: &Principal<'_>, call: &str) -> Result<String, String> {
        let answer = match decode(call)? {
            OrgsCall::Page { limit, offset } => {
                OrgsAnswer::Page(self.0.page(who, limit, offset).await?)
            }
            OrgsCall::Org { id } => OrgsAnswer::Org(self.0.org(who, id).await?),
            OrgsCall::ChangeRole { org, account, role } => {
                self.0.change_role(who, org, &account, &role).await?;
                OrgsAnswer::Done
            }
            OrgsCall::Revoke { org, invitation } => {
                OrgsAnswer::Revoked(self.0.revoke(who, org, invitation).await?)
            }
            OrgsCall::Delete { org, confirm } => {
                self.0.delete(who, org, &confirm).await?;
                OrgsAnswer::Done
            }
        };
        serde_json::to_string(&answer).map_err(|e| format!("an orgs answer did not encode: {e}"))
    }
}

/// The orgs tab's data in another process, through the backoffice wire.
pub struct RemoteOrgs(Arc<dyn PanelWire>);

impl RemoteOrgs {
    /// The orgs behind `wire`.
    pub fn new(wire: Arc<dyn PanelWire>) -> RemoteOrgs {
        RemoteOrgs(wire)
    }

    async fn ask(&self, who: &Principal<'_>, call: &OrgsCall) -> Result<OrgsAnswer, String> {
        let text =
            serde_json::to_string(call).map_err(|e| format!("an orgs call did not encode: {e}"))?;
        let answer = self.0.send(who, TAB, text).await?;
        serde_json::from_str(&answer).map_err(|e| format!("an orgs answer did not decode: {e}"))
    }
}

impl std::fmt::Debug for RemoteOrgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteOrgs")
    }
}

fn mismatch(answer: &OrgsAnswer) -> String {
    format!("the data side answered the orgs tab with {answer:?}\nhelp: build both binaries from one version of the application")
}

#[async_trait]
impl OrgsData for RemoteOrgs {
    async fn page(&self, who: &Principal<'_>, limit: u32, offset: u32) -> Result<OrgsPage, String> {
        match self.ask(who, &OrgsCall::Page { limit, offset }).await? {
            OrgsAnswer::Page(page) => Ok(page),
            other => Err(mismatch(&other)),
        }
    }

    async fn org(&self, who: &Principal<'_>, id: i64) -> Result<Option<OrgView>, String> {
        match self.ask(who, &OrgsCall::Org { id }).await? {
            OrgsAnswer::Org(view) => Ok(view),
            other => Err(mismatch(&other)),
        }
    }

    async fn change_role(
        &self,
        who: &Principal<'_>,
        org: i64,
        account: &str,
        role: &str,
    ) -> Result<(), String> {
        let call = OrgsCall::ChangeRole {
            org,
            account: account.to_string(),
            role: role.to_string(),
        };
        match self.ask(who, &call).await? {
            OrgsAnswer::Done => Ok(()),
            other => Err(mismatch(&other)),
        }
    }

    async fn revoke(&self, who: &Principal<'_>, org: i64, invitation: i64) -> Result<bool, String> {
        match self.ask(who, &OrgsCall::Revoke { org, invitation }).await? {
            OrgsAnswer::Revoked(done) => Ok(done),
            other => Err(mismatch(&other)),
        }
    }

    async fn delete(&self, who: &Principal<'_>, org: i64, confirm: &str) -> Result<(), String> {
        let call = OrgsCall::Delete {
            org,
            confirm: confirm.to_string(),
        };
        match self.ask(who, &call).await? {
            OrgsAnswer::Done => Ok(()),
            other => Err(mismatch(&other)),
        }
    }
}

/// Where the tab reads.
enum Source {
    /// The store, which arrives with the first request.
    Local(Late<OrgStore>),
    /// Any data side: another process, through the wire.
    Data(Arc<dyn OrgsData>),
}

/// The orgs tab.
pub struct OrgsPanel {
    source: Source,
    staff: StaffFn,
}

impl OrgsPanel {
    /// A panel over this store, for a test or an application that builds
    /// its own.
    pub fn new(store: OrgStore) -> Self {
        Self::late(Late::ready(store))
    }

    /// A panel over a store that arrives later, in `cell`. A generated
    /// admin mounts its routes before any plugin starts, and fills the cell
    /// from the first request that carries the store.
    pub fn late(cell: Late<OrgStore>) -> Self {
        Self {
            source: Source::Local(cell),
            staff: Arc::new(|_: &Principal<'_>| None),
        }
    }

    /// A panel over any [`OrgsData`]: [`RemoteOrgs`] in the backoffice
    /// binary (§7.6).
    pub fn over(data: Arc<dyn OrgsData>) -> Self {
        Self {
            source: Source::Data(data),
            staff: Arc::new(|_: &Principal<'_>| None),
        }
    }

    /// How the tab reads a principal as staff: its name for the change
    /// history, and its grants for the delete. Without it, a change is
    /// made by `staff`, and nobody deletes.
    #[must_use]
    pub fn staff(
        mut self,
        read: impl for<'p> Fn(&Principal<'p>) -> Option<Staffer> + Send + Sync + 'static,
    ) -> Self {
        self.staff = Arc::new(read);
        self
    }

    fn data(&self) -> Option<Arc<dyn OrgsData>> {
        match &self.source {
            Source::Local(cell) => cell.get().is_some().then(|| {
                Arc::new(Local {
                    store: cell.clone(),
                    staff: Arc::clone(&self.staff),
                }) as Arc<dyn OrgsData>
            }),
            Source::Data(data) => Some(Arc::clone(data)),
        }
    }

    fn owns(&self, who: &Principal<'_>) -> bool {
        (self.staff)(who).is_some_and(|s| s.grants.holds(TAB, Level::Owner))
    }
}

fn failed(e: String) -> AdminError {
    AdminError::Data(brocanth_admin::DataError::Backend(e))
}

/// The first line of an error: what the page shows.
fn first(e: &str) -> &str {
    e.lines().next().unwrap_or_default()
}

#[async_trait]
impl Panel for OrgsPanel {
    fn key(&self) -> &str {
        TAB
    }

    fn label(&self) -> String {
        "Organizations".to_string()
    }

    fn serve(&self) -> Option<Arc<dyn PanelServe>> {
        match &self.source {
            Source::Local(cell) => Some(
                OrgsServe::new(Arc::new(Local {
                    store: cell.clone(),
                    staff: Arc::clone(&self.staff),
                }))
                .shared(),
            ),
            Source::Data(_) => None,
        }
    }

    fn remote(&self, wire: Arc<dyn PanelWire>) -> Option<Arc<dyn Panel>> {
        Some(Arc::new(OrgsPanel {
            source: Source::Data(Arc::new(RemoteOrgs::new(wire))),
            staff: Arc::clone(&self.staff),
        }))
    }

    async fn render(&self, r: PanelRequest<'_>) -> Result<Option<PanelPage>, AdminError> {
        let Some(data) = self.data() else {
            return Ok(Some(PanelPage::body(
                "Organizations",
                format!(
                    "<p class=\"{}\">The orgs plugin is not registered in this application.</p>",
                    parts::muted()
                ),
            )));
        };
        if r.path.is_empty() {
            return if r.post {
                Ok(None)
            } else {
                list(&r, data.as_ref(), self).await.map(Some)
            };
        }
        let (id, action) = r.path.split_once('/').unwrap_or((r.path, ""));
        let Ok(id) = id.parse::<i64>() else {
            return Ok(None);
        };
        if !r.post {
            if !action.is_empty() {
                return Ok(None);
            }
            return one(&r, data.as_ref(), self, id, "").await;
        }
        // The admin refused a POST from a reader before this runs; a
        // reader's page draws no button either.
        if !r.can_act {
            return Ok(Some(PanelPage::redirect(r.url(&id.to_string()))));
        }
        let field = |name: &str| r.submission.get(name).map(str::to_string);
        let done = match action {
            "role" => match (field("account"), field("role")) {
                (Some(account), Some(role)) => {
                    data.change_role(&r.principal, id, &account, &role).await
                }
                _ => Err("send account and role".to_string()),
            },
            "revoke" => match field("invitation").and_then(|i| i.parse::<i64>().ok()) {
                Some(invitation) => data.revoke(&r.principal, id, invitation).await.map(drop),
                None => Err("send invitation".to_string()),
            },
            "delete" => {
                let confirm = field("confirm").unwrap_or_default();
                match data.delete(&r.principal, id, &confirm).await {
                    Ok(()) => return Ok(Some(PanelPage::redirect(r.url("")))),
                    Err(e) => Err(e),
                }
            }
            _ => return Ok(None),
        };
        match done {
            Ok(()) => Ok(Some(PanelPage::redirect(r.url(&id.to_string())))),
            Err(e) => one(&r, data.as_ref(), self, id, first(&e)).await,
        }
    }
}

async fn list(
    r: &PanelRequest<'_>,
    data: &dyn OrgsData,
    _panel: &OrgsPanel,
) -> Result<PanelPage, AdminError> {
    let page = r
        .param("page")
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(1)
        .max(1);
    let found = data
        .page(&r.principal, PER_PAGE, (page - 1).saturating_mul(PER_PAGE))
        .await
        .map_err(failed)?;
    if found.rows.is_empty() && page == 1 {
        return Ok(PanelPage::body(
            "Organizations",
            format!("<p class=\"{}\">No organization yet.</p>", parts::empty()),
        ));
    }
    let (th, td) = (parts::th(), parts::td());
    let mut html = format!(
        "<table class=\"{}\"><thead><tr><th class=\"{th}\">Name</th><th class=\"{th}\">Slug</th>\
         <th class=\"{th}\">Members</th><th class=\"{th}\">Made</th></tr></thead><tbody>",
        parts::table()
    );
    for org in &found.rows {
        html.push_str(&format!(
            "<tr><td class=\"{td}\"><a href=\"{}\">{}</a></td><td class=\"{td}\">{}</td>\
             <td class=\"{td}\">{}</td><td class=\"{td}\">{}</td></tr>",
            escape(&r.url(&org.id.to_string())),
            escape(&org.name),
            escape(&org.slug),
            org.members,
            date(org.created_at),
        ));
    }
    html.push_str("</tbody></table>");
    let last = found.total.div_ceil(u64::from(PER_PAGE)).max(1);
    let mut links = Vec::new();
    if page > 1 {
        links.push(format!(
            "<a href=\"{}?page={}\">Newer</a>",
            escape(&r.url("")),
            page - 1
        ));
    }
    if u64::from(page) < last {
        links.push(format!(
            "<a href=\"{}?page={}\">Older</a>",
            escape(&r.url("")),
            page + 1
        ));
    }
    if !links.is_empty() {
        html.push_str(&format!(
            "<p class=\"{}\">{}</p>",
            parts::bar(),
            links.join(" ")
        ));
    }
    Ok(PanelPage::body("Organizations", html))
}

async fn one(
    r: &PanelRequest<'_>,
    data: &dyn OrgsData,
    panel: &OrgsPanel,
    id: i64,
    problem: &str,
) -> Result<Option<PanelPage>, AdminError> {
    let Some(view) = data.org(&r.principal, id).await.map_err(failed)? else {
        return Ok(None);
    };
    let here = r.url(&id.to_string());
    let (th, td) = (parts::th(), parts::td());
    let mut html = String::new();
    if !problem.is_empty() {
        html.push_str(&format!("<p role=\"alert\">{}</p>", escape(problem)));
    }
    html.push_str(&format!(
        "<p class=\"{}\">Slug <code>{}</code> &middot; <a href=\"{}\">All organizations</a></p>",
        parts::muted(),
        escape(&view.org.slug),
        escape(&r.url(""))
    ));
    html.push_str(&format!(
        "<h2>Members</h2><table class=\"{}\"><thead><tr><th class=\"{th}\">Account</th>\
         <th class=\"{th}\">Role</th><th class=\"{th}\">Joined</th></tr></thead><tbody>",
        parts::table()
    ));
    for m in &view.members {
        let role = if r.can_act {
            let options: String = view
                .roles
                .iter()
                .map(|name| {
                    format!(
                        "<option value=\"{v}\"{s}>{v}</option>",
                        v = escape(name),
                        s = if *name == m.role { " selected" } else { "" }
                    )
                })
                .collect();
            format!(
                "<form method=\"post\" action=\"{}\"><input type=\"hidden\" name=\"account\" \
                 value=\"{}\"><select name=\"role\">{options}</select> \
                 <button type=\"submit\">Change the role</button></form>",
                escape(&format!("{here}/role")),
                escape(&m.account)
            )
        } else {
            escape(&m.role)
        };
        html.push_str(&format!(
            "<tr><td class=\"{td}\">{}</td><td class=\"{td}\">{role}</td><td class=\"{td}\">{}</td></tr>",
            escape(&m.account),
            date(m.joined_at)
        ));
    }
    html.push_str("</tbody></table><h2>Pending invitations</h2>");
    if view.invitations.is_empty() {
        html.push_str(&format!(
            "<p class=\"{}\">No invitation is waiting.</p>",
            parts::empty()
        ));
    } else {
        html.push_str(&format!(
            "<table class=\"{}\"><thead><tr><th class=\"{th}\">Address</th><th class=\"{th}\">Role</th>\
             <th class=\"{th}\">Sent by</th><th class=\"{th}\">Ends</th><th class=\"{th}\"></th></tr></thead><tbody>",
            parts::table()
        ));
        for i in &view.invitations {
            let button = if r.can_act {
                format!(
                    "<form method=\"post\" action=\"{}\"><input type=\"hidden\" name=\"invitation\" \
                     value=\"{}\"><button type=\"submit\">Revoke</button></form>",
                    escape(&format!("{here}/revoke")),
                    i.id
                )
            } else {
                String::new()
            };
            html.push_str(&format!(
                "<tr><td class=\"{td}\">{}</td><td class=\"{td}\">{}</td><td class=\"{td}\">{}</td>\
                 <td class=\"{td}\">{}</td><td class=\"{td}\">{button}</td></tr>",
                escape(&i.email),
                escape(&i.role),
                escape(&i.invited_by),
                date(i.expires_at)
            ));
        }
        html.push_str("</tbody></table>");
    }
    if r.can_act && panel.owns(&r.principal) {
        html.push_str(&format!(
            "<h2>Delete the organization</h2><p>This deletes its members, its invitations and \
             the application's rows of it. Type <code>{slug}</code> to confirm.</p>\
             <form method=\"post\" action=\"{}\"><input name=\"confirm\" autocomplete=\"off\" \
             required> <button type=\"submit\">Delete {name}</button></form>",
            escape(&format!("{here}/delete")),
            slug = escape(&view.org.slug),
            name = escape(&view.org.name),
        ));
    }
    Ok(Some(PanelPage::body(view.org.name.clone(), html)))
}

/// A Unix time as a UTC date, `2026-12-27`.
fn date(at: i64) -> String {
    // Howard Hinnant's `civil_from_days`.
    let z = at.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_call_needs_its_level_and_survives_json() {
        let calls = [
            (
                OrgsCall::Page {
                    limit: 5,
                    offset: 0,
                },
                Level::Read,
            ),
            (OrgsCall::Org { id: 1 }, Level::Read),
            (
                OrgsCall::ChangeRole {
                    org: 1,
                    account: "bob".into(),
                    role: "admin".into(),
                },
                Level::Edit,
            ),
            (
                OrgsCall::Revoke {
                    org: 1,
                    invitation: 2,
                },
                Level::Edit,
            ),
            (
                OrgsCall::Delete {
                    org: 1,
                    confirm: "acme".into(),
                },
                Level::Owner,
            ),
        ];
        for (call, level) in calls {
            let text = serde_json::to_string(&call).expect("encodes");
            assert_eq!(decode(&text).expect("decodes"), call);
            assert_eq!(call.level(), level, "{call:?}");
        }
        assert_eq!(date(0), "1970-01-01");
    }
}
