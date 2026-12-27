//! `orgs` -- what `brocanth create` writes when somebody asks for
//! organizations. Compiled only under the `scaffold` feature.
//!
//! A project gets:
//!
//! - `src/plugins/orgs/mod.rs`: the plugin (the library's, with the
//!   project's role list and the mail preview sample), `ROLES`, `store`,
//!   `current` (the extractor), the invitation mail, and the helpers the
//!   pages share. With `policy`, the subject of a member and the three
//!   `#[db]` policies of the orgs tables; with `rls` too, their database
//!   policies, the `orgs` role the store runs as, and a member's identity.
//!   Its tests walk the screens against `[db] url`, and skip without it.
//! - `src/pages/account/orgs/`: the list and a new org, the org page
//!   (members, roles, invitations), and the posts that invite, change a
//!   role, remove and revoke.
//! - `src/pages/account/invitations/[token].rs`: an invitation's link.
//! - `[orgs]` in the config file, or flags without one.
//!
//! The design is `docs/orgs.md`.

use brocanth_scaffold::snippet::configurable;
use brocanth_scaffold::{
    AgentsSection, Category, ConfigCheck, Contribution, Dep, Manifest, Module, PgPool, Project,
    Scaffold, Setting, Slot,
};

/// Organizations, as a choice on the menu.
pub struct Orgs;

impl Module for Orgs {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "orgs",
            "organizations: members with a role, invitations by mail, an org page under /account/orgs",
        )
        .tables(&[
            "brocanth_orgs",
            "brocanth_org_members",
            "brocanth_org_invitations",
        ])
        .category(Category::Routes)
        .category(Category::Enhancer)
        .requires::<PgPool>("the orgs are rows in the database the `db` module opens")
        .needs(
            "auth-screens",
            "a member is a signed-in account, and the org pages share the account screens' helpers and sign-in",
        )
        .needs("mail", "an invitation leaves by mail, inside the mail layout")
        .adapts_to(
            "policy",
            "a member's `Visitor` carries its account and its org, the members page ANDs `MembershipPolicy` into its `WHERE`, and the orgs tables get `#[db]` policies",
        )
        .adapts_to(
            "rls",
            "with `policy`, the database policies of the orgs tables, the `orgs` role the store runs as, and `identity(&member)` for an org page's own queries",
        )
        .adapts_to(
            "i18n-routing",
            "each page says `pub const LOCALIZED: bool = false;`: one URL for every locale, as the account screens",
        )
        .exports(
            "db_policies",
            &[
                "crate::plugins::orgs::organization_policies",
                "crate::plugins::orgs::membership_policies",
                "crate::plugins::orgs::invitation_policies",
            ],
            "with `policy` and `rls`, the paths of three `fn(&Role) -> RulePolicies`: the database policies of the orgs tables, for `schema()`",
        )
        .after("policy")
        .contributes::<ConfigCheck>(
            Contribution::new("orgs", "`deploy/migrate` for `[orgs]`"),
            true,
        )
        .contributes::<AgentsSection>(
            Contribution::new(
                "orgs",
                "how a page enters an org, and how an org-owned table scopes by it",
            ),
            true,
        )
        .asked_in(
            "doors",
            "Organizations: members, roles and invitations by mail",
        )
        .krate(
            Dep::brocanth("brocanth-orgs")
                .feature_with("config", "config")
                .note("the orgs tables, members, roles and invitations"),
        )
        .krate(
            Dep::brocanth("brocanth-test")
                .for_dev()
                .note("the org tests submit the pages' own forms"),
        )
        .absent(
            "brocanth-orgs",
            "no organizations; every row belongs to one account, and nobody shares one",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let policy = project.has("policy");
        let db = policy && project.has("rls");
        s.file("src/plugins/orgs/mod.rs", plugin_rs(policy, db));
        s.at(Slot::PluginsMod).line("pub mod orgs;");
        configurable(s, project, "orgs", "Orgs", settings());
        s.settings_type("orgs", "brocanth_orgs::OrgsConfig");
        for (path, text) in PAGES {
            let text = match *path {
                "src/pages/account/orgs/[slug]/index.rs" => org_page_rs(policy),
                "src/plugins/orgs/tests.rs" => {
                    let ready = if db { ROLE_READY } else { "    database()?;\n" };
                    PLUGIN_TESTS_RS.replace("@ROLE_READY@", ready)
                }
                _ => (*text).to_string(),
            };
            s.file(*path, one_url(project, path, &text));
        }
        for route in ROUTES {
            s.at(Slot::PagesRoutes).line(*route);
        }
        s.at(Slot::ConfigChecks)
            .line(r#"Entry::migrates("orgs", "`brocanth_orgs::SCHEMA`"),"#);
        let mut agents = AGENTS.to_string();
        if policy {
            agents.push_str(AGENTS_POLICY);
        }
        if db {
            agents.push_str(AGENTS_DB);
        }
        s.at(Slot::AgentsSections).block(agents);
    }
}

fn settings() -> Vec<Setting> {
    vec![
        Setting::bool(
            "migrate",
            true,
            "Create the brocanth_orgs tables on the first readiness check.",
        )
        .note("Off, for a project that keeps brocanth_orgs::SCHEMA in a migration."),
        Setting::integer(
            "invitation_days",
            7,
            "How many days an invitation works, 1 to 90.",
        ),
    ]
}

/// With `i18n-routing`, a page keeps one URL: the const after its `//!`
/// lines (docs/i18n-urls.md, U25).
fn one_url(project: &Project, path: &str, page: &str) -> String {
    if !project.has("i18n-routing") || !path.starts_with("src/pages/") || !path.ends_with(".rs") {
        return page.to_string();
    }
    let doc_end = page
        .split_inclusive('\n')
        .take_while(|line| line.starts_with("//!"))
        .map(str::len)
        .sum::<usize>();
    let (doc, rest) = page.split_at(doc_end);
    format!("{doc}{ONE_URL}{rest}")
}

const ONE_URL: &str = "
/// One URL for every locale: no locale segment, no redirect. The cookies
/// of the account screens are scoped to `Path=/account`.
pub const LOCALIZED: bool = false;
";

const ROUTES: &[&str] = &[
    "/account/orgs",
    "/account/orgs/{slug}",
    "/account/orgs/{slug}/invite",
    "/account/orgs/{slug}/role",
    "/account/orgs/{slug}/remove",
    "/account/orgs/{slug}/revoke",
    "/account/invitations/{token}",
];

fn plugin_rs(policy: bool, db: bool) -> String {
    let uses = match (policy, db) {
        (false, _) => "",
        (true, false) => POLICY_USES,
        (true, true) => DB_USES,
    };
    let store = if db { STORE_DB } else { STORE_PLAIN };
    let mut out = PLUGIN_RS
        .replace("@USES@", uses)
        .replace("@STORE@", store)
        .replace("@POLICY@", if policy { POLICY_RS } else { "" })
        .replace("@DB@", if db { DB_RS } else { "" })
        .replace("@AGREEMENT@", if db { AGREEMENT } else { "" });
    out.push_str(TESTS_RS);
    out
}

/// What a page calls for the store, with no row-level security.
const STORE_PLAIN: &str = "    Ok(store.with_roles(ROLES))\n";

/// With `rls`: the store runs as the `orgs` role.
const STORE_DB: &str = "    // As the `orgs` role: the only one the database lets write the orgs
    // tables (docs/orgs.md, O5).
    Ok(store
        .with_roles(ROLES)
        .as_identity(DbIdentity::new().role(orgs().name())))
";

const POLICY_USES: &str = "use crate::plugins::policy::Visitor;\n";

const DB_USES: &str = "use brocanth_rls::{Command, DbIdentity, Policy, Role, RulePolicies};

use crate::plugins::policy::Visitor;
use crate::plugins::rls::app_user;
";

/// With `policy`: the subject of a member, and the rules of the orgs
/// tables. `@AGREEMENT@` is the `db { … }` clause with `rls`.
const POLICY_RS: &str = r#"
// ---------------------------------------------------------------------------
// The policy subject, and the rules of the orgs tables
// ---------------------------------------------------------------------------

/// The policy subject of `member`: its account and its org. A rule of an
/// org-owned table reads both (docs/orgs.md, O3):
///
/// ```ignore
/// list: org_id == who.org else deny
///     && exists Membership(org_id == org_id, account == who.account else deny),
/// ```
pub fn visitor(member: &Member) -> Visitor {
    Visitor {
        account: Some(member.account.clone()),
        org: Some(member.org.id),
        ..Visitor::anonymous()
    }
}

brocanth_policy::policy! {
    /// `brocanth_orgs`, the columns the rules read.
    pub entity Organization in "brocanth_orgs" {
        #[key] id: i64,
        slug: String,
        name: String,
    }

    /// `brocanth_org_members`: one account in one org, with a role. The
    /// link an org-owned table's rule reads with `exists Membership(…)`.
    pub entity Membership in "brocanth_org_members" {
        #[key] id: i64,
        org_id: i64,
        /// The account, as text.
        account: String,
        role: String,
    }

    /// `brocanth_org_invitations`, the columns the rules read.
    pub entity Invitation in "brocanth_org_invitations" {
        #[key] id: i64,
        org_id: i64,
        email: String,
        role: String,
    }

    /// A request sees the orgs it is a member of. Only the store writes
    /// an org (`create: never`).
    #[db]
    pub policy OrganizationPolicy(who: &Visitor) for Organization {
        list: exists Membership(org_id == id, account == who.account else deny),
        create: never,@AGREEMENT@
    }

    /// A request sees its own memberships, and the members of the org of
    /// its path. No `exists Membership` here: a policy that reads its own
    /// table recurses in Postgres (docs/orgs.md, O6).
    #[db]
    pub policy MembershipPolicy(who: &Visitor) for Membership {
        list: account == who.account else deny || org_id == who.org else deny,
        create: never,@AGREEMENT@
    }

    /// A member sees the pending and past invitations of the org of its
    /// path.
    #[db]
    pub policy InvitationPolicy(who: &Visitor) for Invitation {
        list: org_id == who.org else deny
            && exists Membership(org_id == org_id, account == who.account else deny),
        create: never,@AGREEMENT@
    }
}
"#;

/// The `db { … }` clause of each orgs policy, with `rls`.
const AGREEMENT: &str = r#"
        // The agreement test, run by `cargo test`: on a real Postgres, the
        // database policies admit the rows `condition()` admits. It reads
        // `[db] url`; with no database there, it prints `!! SKIPPED`.
        db {
            subjects: [
                Visitor::anonymous(),
                Visitor { account: Some("1".to_string()), org: Some(1), ..Visitor::anonymous() },
                Visitor { account: Some("1".to_string()), org: Some(2), ..Visitor::anonymous() },
            ],
            url: crate::plugins::rls::agreement_url(),
        }"#;

/// With `policy` and `rls`: the database policies, the `orgs` role, and a
/// member's identity.
const DB_RS: &str = r#"
// ---------------------------------------------------------------------------
// Row-level security
// ---------------------------------------------------------------------------

/// Every command, for the `orgs` role.
const ALL: [Command; 4] = [
    Command::Select,
    Command::Insert,
    Command::Update,
    Command::Delete,
];

/// The database policies of `brocanth_orgs` for `role`, and the [`orgs`]
/// role's: `schema()` in `src/plugins/rls/mod.rs` calls it. Run `brocanth
/// rls make <name>` after a change to the rules.
pub fn organization_policies(role: &Role) -> RulePolicies {
    Policy::from_rules::<OrganizationPolicy>(role)
        .writer(orgs(), ALL)
        .sequence("brocanth_orgs_id_seq")
}

/// The database policies of `brocanth_org_members`, as above.
pub fn membership_policies(role: &Role) -> RulePolicies {
    Policy::from_rules::<MembershipPolicy>(role)
        .writer(orgs(), ALL)
        .sequence("brocanth_org_members_id_seq")
}

/// The database policies of `brocanth_org_invitations`, as above.
pub fn invitation_policies(role: &Role) -> RulePolicies {
    Policy::from_rules::<InvitationPolicy>(role)
        .writer(orgs(), ALL)
        .sequence("brocanth_org_invitations_id_seq")
}

/// The role the store runs as: the only one that writes the orgs tables.
/// A request runs as [`app_user`], so a bug or an injected statement in a
/// request cannot join an org or change a role.
///
/// The login the application connects with must be a member, or `SET
/// ROLE` fails: add `.member("<your login role>")` here, as on
/// [`app_user`], when the application does not connect as a superuser.
pub fn orgs() -> Role {
    Role::new("orgs")
}

/// Who `member` is in the database, for an org page's own queries:
/// [`app_user`], with its account and its org set. Pass it to
/// `transact_as`.
#[allow(dead_code)]
pub fn identity(member: &Member) -> DbIdentity {
    brocanth_rls::identity(&app_user(), &visitor(member))
}
"#;

const PLUGIN_RS: &str = r#"//! Organizations: the plugin, the roles, and what every org page starts
//! with.
//!
//! Written once by `brocanth create`. This file is yours. The design is
//! `docs/orgs.md` in brocanth.
//!
//! An org page starts with the signed-in account, then [`current`] with
//! the slug of its path. It answers the [`Member`]: the org, the account,
//! the role and its level. An org that does not exist and an org the
//! account is not in answer the same 404.
//!
//! ```ignore
//! let auth = crate::plugins::auth_screens::services(ctx)?;
//! let Some(session) = crate::plugins::auth_screens::signed_in(ctx, &auth).await else {
//!     return Ok(crate::plugins::orgs::sign_in_first(ctx, &ctx.path.clone()));
//! };
//! let slug = ctx.require("slug")?.to_string();
//! let member = crate::plugins::orgs::current(ctx, session.account.as_str(), &slug).await?;
//! ```

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};
use brocanth::plugin_context::{ContextBuilder, ProvidesContext};
use brocanth_mail::preview::Samples;
use brocanth_mail::Letter;
use brocanth_middleware::Level as Flash;
pub use brocanth_orgs::{Level, Member};
use brocanth_orgs::{OrgError, OrgStore, OrgsConfig, OrgsPlugin};

use crate::pages::{Ctx, Error, Response};
use crate::plugins::auth_screens::{self as screens, see_other};
@USES@
/// The roles of this application, in the order the pages offer them. A
/// role is a name with a level: the module decides by the level, a page of
/// yours by the name. The creator of an org gets the first owner-level
/// role. Add a role here; a role you remove reads as a member's.
pub const ROLES: &[(&str, Level)] = &[
    ("owner", Level::Owner),
    ("admin", Level::Admin),
    ("member", Level::Member),
];

/// The plugin: the library's, which opens the store and creates the
/// tables, with this application's role list checked at start and the
/// invitation mail in the mail preview.
pub struct Orgs {
    inner: OrgsPlugin,
}

impl Plugin for Orgs {
    type Config = OrgsConfig;
    type Provides = ProvidesContext<OrgStore>;
    const NAME: &'static str = "orgs";

    fn new(config: OrgsConfig) -> Self {
        Self {
            inner: OrgsPlugin::new(config),
        }
    }

    fn configure(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        brocanth_orgs::check_roles(ROLES).map_err(|e| PluginError::new(format!("[orgs] {e}")))?;
        self.inner.configure(lc)
    }

    fn before_start(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        self.inner.before_start(lc)?;
        // The mail plugin publishes the list in development only.
        if let Some(samples) = lc.services().get::<Samples>() {
            samples.add(
                "orgs",
                "org-invitation",
                "An invitation to an organization",
                || {
                    invitation_letter(
                        "Acme",
                        "member",
                        "https://example.com/account/invitations/sample-token",
                    )
                },
            );
        }
        Ok(())
    }

    fn provide(&self, cx: &mut ContextBuilder) {
        self.inner.provide(cx);
    }
}

/// The store, with this application's roles.
pub fn store(ctx: &Ctx) -> Result<OrgStore, Error> {
    let store = ctx.provided::<OrgStore, _>().ok_or_else(|| {
        Error::new(
            500,
            "no org store on this context\nhelp: register the orgs plugin",
        )
    })?;
@STORE@}

/// `account` in the org at `slug`, or a 404: the same one for an unknown
/// slug and for an org the account is not a member of.
pub async fn current(ctx: &Ctx, account: &str, slug: &str) -> Result<Member, Error> {
    store(ctx)?
        .membership(slug, account)
        .await
        .map_err(refused)?
        .ok_or_else(|| {
            Error::new(
                404,
                "no such organization\nhelp: open one of yours at /account/orgs",
            )
        })
}

/// The path of an org's page.
pub fn path(slug: &str) -> String {
    format!("/account/orgs/{slug}")
}

/// To the sign-in page, which comes back to `then` after the sign-in.
pub fn sign_in_first(ctx: &mut Ctx, then: &str) -> Response {
    screens::flash(ctx, Flash::Info, "Sign in first.");
    see_other(&format!("/account/signin?next={then}"))
}

/// The 403 of a write from an impersonated session (docs/orgs.md, O16).
pub fn impersonated() -> Error {
    Error::new(
        403,
        "an impersonated session cannot change an organization\n\
         help: stop acting as this account first",
    )
}

/// A store error as a page answers it: 404 for no such member, 403 for a
/// level that does not allow the change, 422 for a refused value, and 500
/// for the database. Each keeps its `help:` line.
pub fn refused(e: OrgError) -> Error {
    match e {
        OrgError::Database(_) | OrgError::Transaction(_) | OrgError::Misconfigured(_) => {
            Error::internal(e.to_string())
        }
        OrgError::NotFound => Error::new(404, e.to_string()),
        OrgError::Forbidden(_) => Error::new(403, e.to_string()),
        other => Error::new(422, other.to_string()),
    }
}

/// After a post on an org page: a refusal is a flash message on the page
/// the browser goes back to; the database's error is a 500.
pub fn back(ctx: &mut Ctx, slug: &str, done: Result<&str, OrgError>) -> Result<Response, Error> {
    match done {
        Ok(said) => screens::flash(ctx, Flash::Success, said),
        Err(e @ (OrgError::Database(_) | OrgError::Transaction(_))) => return Err(refused(e)),
        Err(e) => screens::flash(ctx, Flash::Error, &first_line(&e)),
    }
    Ok(see_other(&path(slug)))
}

/// The sentence of an error, without its `help:` line.
pub fn first_line(e: &OrgError) -> String {
    let text = e.to_string();
    text.lines().next().unwrap_or_default().to_string()
}

/// The invitation mail: who invites, to what, and the link that accepts.
pub fn invitation_letter(org: &str, role: &str, link: &str) -> Letter {
    Letter::new(
        format!("Join {org}"),
        format!(
            "You are invited to join {org} as {role}.\n\n\
             Accept with this link:\n\n{link}\n\n\
             It works once, for this address. If you did not expect it, ignore this mail.\n"
        ),
    )
}

/// One org on the list page.
#[derive(Clone, Debug)]
pub struct OrgLine {
    pub href: String,
    pub name: String,
    pub role: String,
}

/// The lines of the list page.
pub fn lines(members: &[Member]) -> Vec<OrgLine> {
    members
        .iter()
        .map(|member| OrgLine {
            href: path(&member.org.slug),
            name: member.org.name.clone(),
            role: member.role.clone(),
        })
        .collect()
}

/// The paths the org page's forms post to.
#[derive(Clone, Debug)]
pub struct OrgActions {
    pub invite: String,
    pub role: String,
    pub remove: String,
    pub revoke: String,
    /// The signed-in account: what the leave form sends.
    pub me: String,
}

/// One member, as the page shows it.
#[derive(Clone, Debug)]
pub struct MemberLine {
    pub account: String,
    /// The address, or the account when it has none.
    pub label: String,
    pub role: String,
    pub joined: String,
    /// Whether the reader may change this member's role.
    pub changes: bool,
    /// Whether the reader may remove this member.
    pub removes: bool,
    pub role_form: String,
    pub remove_form: String,
}

/// One pending invitation.
#[derive(Clone, Debug)]
pub struct InvitationLine {
    pub id: String,
    pub email: String,
    pub role: String,
    pub ends: String,
    pub form: String,
}
@POLICY@@DB@"#;

const TESTS_RS: &str = r##"
#[cfg(test)]
mod tests;
"##;

const PAGES: &[(&str, &str)] = &[
    ("src/pages/account/orgs/index.rs", INDEX_RS),
    ("src/pages/account/orgs/screens.rsx", SCREENS_RSX),
    ("src/pages/account/orgs/[slug]/index.rs", ""),
    ("src/pages/account/orgs/[slug]/invite.rs", INVITE_RS),
    ("src/pages/account/orgs/[slug]/role.rs", ROLE_RS),
    ("src/pages/account/orgs/[slug]/remove.rs", REMOVE_RS),
    ("src/pages/account/orgs/[slug]/revoke.rs", REVOKE_RS),
    ("src/pages/account/invitations/[token].rs", INVITATION_RS),
    ("src/plugins/orgs/tests.rs", PLUGIN_TESTS_RS),
];

const SCREENS_RSX: &str = r#"// The markup of the org screens. `csrf` is the hidden input the CSRF hook
// minted for this request, already HTML, so it goes in with `{! }`.

use crate::plugins::orgs::{InvitationLine, MemberLine, OrgActions, OrgLine};

fn Problem(text: &str) -> Element {
    if !text.is_empty() {
        <p role="alert">{text}</p>
    }
}

pub fn Orgs(csrf: &str, error: &str, name: &str, orgs: &[OrgLine]) -> Element {
    <section>
        <h1>Organizations</h1>
        <Problem text={error} />
        if orgs.is_empty() {
            <p>You are in no organization yet.</p>
        } else {
            <ul>
                for org in orgs {
                    <li><a href={&org.href}>{&org.name}</a> ({&org.role})</li>
                }
            </ul>
        }
        <h2>A new organization</h2>
        <form method="post" action="/account/orgs">
            {! csrf}
            <label>Name <input name="name" value={name} maxlength="100" required></label>
            <button>Create the organization</button>
        </form>
    </section>
}

pub fn Org(csrf: &str, name: &str, you: &str, actions: &OrgActions, members: &[MemberLine], roles: &[&str], invitations: &[InvitationLine], manages: bool) -> Element {
    <section>
        <h1>{name}</h1>
        <p>You are {you} here. <a href="/account/orgs">All your organizations</a></p>
        <h2>Members</h2>
        <table>
            <thead>
                <tr><th>Member</th><th>Role</th><th>Joined</th><th></th></tr>
            </thead>
            <tbody>
                for member in members {
                    <tr>
                        <td>{&member.label}</td>
                        <td>
                            if member.changes {
                                <form id={&member.role_form} method="post" action={&actions.role}>
                                    {! csrf}
                                    <input type="hidden" name="account" value={&member.account}>
                                    <select name="role">
                                        for role in roles {
                                            if *role == member.role {
                                                <option value={role} selected>{role}</option>
                                            } else {
                                                <option value={role}>{role}</option>
                                            }
                                        }
                                    </select>
                                    <button>Change the role</button>
                                </form>
                            } else {
                                {&member.role}
                            }
                        </td>
                        <td>{&member.joined}</td>
                        <td>
                            if member.removes {
                                <form id={&member.remove_form} method="post" action={&actions.remove}>
                                    {! csrf}
                                    <input type="hidden" name="account" value={&member.account}>
                                    <button>Remove</button>
                                </form>
                            }
                        </td>
                    </tr>
                }
            </tbody>
        </table>
        if manages {
            <h2>Invitations</h2>
            if invitations.is_empty() {
                <p>No invitation is waiting.</p>
            } else {
                <ul>
                    for invitation in invitations {
                        <li>
                            {&invitation.email} as {&invitation.role}, until {&invitation.ends}
                            <form id={&invitation.form} method="post" action={&actions.revoke}>
                                {! csrf}
                                <input type="hidden" name="id" value={&invitation.id}>
                                <button>Revoke</button>
                            </form>
                        </li>
                    }
                </ul>
            }
            <form id="invite" method="post" action={&actions.invite}>
                {! csrf}
                <label>Address <input type="email" name="email" maxlength="254" required></label>
                <label>Role
                    <select name="role">
                        for role in roles {
                            <option value={role}>{role}</option>
                        }
                    </select>
                </label>
                <button>Send the invitation</button>
            </form>
        }
        <form id="leave" method="post" action={&actions.remove}>
            {! csrf}
            <input type="hidden" name="account" value={&actions.me}>
            <button>Leave the organization</button>
        </form>
    </section>
}

pub fn Invitation(csrf: &str, action: &str, org: &str, role: &str, email: &str, signed_in: bool, sign_in: &str) -> Element {
    <section>
        if org.is_empty() {
            <h1>This invitation is not valid any more</h1>
            <p>It was used, revoked, or it is too old. Ask the organization for a new one.</p>
        } else {
            <h1>Join {org}</h1>
            <p>{email} is invited to join {org} as {role}.</p>
            if signed_in {
                <form method="post" action={action}>
                    {! csrf}
                    <button>Accept the invitation</button>
                </form>
            } else {
                <p><a href={sign_in}>Sign in</a> with that address to accept, or <a href="/account/signup">create an account</a> with it first.</p>
            }
        }
    </section>
}
"#;

const INDEX_RS: &str = r#"//! `/account/orgs` -- the signed-in account's organizations, and a form
//! for a new one.

use brocanth_auth::AccountHolder;
use brocanth_middleware::Level;
use brocanth_orgs::OrgError;

use crate::pages::{html, views, Ctx, Error, Response};
use crate::plugins::auth_screens::{self as screens, csrf_field, see_other};
use crate::plugins::orgs;

#[derive(zod::Entry)]
pub struct NewOrg {
    #[check(zod::Text::new().min(1).max(100))]
    name: String,
}

pub async fn handle(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let Some(session) = screens::signed_in(ctx, &auth).await else {
        return Ok(orgs::sign_in_first(ctx, "/account/orgs"));
    };
    page(ctx, session.account.as_str(), "", "", 200).await
}

pub async fn handle_post(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let Some(session) = screens::signed_in(ctx, &auth).await else {
        return Ok(orgs::sign_in_first(ctx, "/account/orgs"));
    };
    if AccountHolder::of(&session).is_err() {
        return Err(orgs::impersonated());
    }
    let account = session.account.as_str();
    let Some(form) = screens::form::<NewOrg>(ctx)? else {
        return page(ctx, account, "", "Give the organization a name.", 422).await;
    };
    match orgs::store(ctx)?.create(account, &form.name).await {
        Ok(member) => {
            screens::flash(
                ctx,
                Level::Success,
                "The organization is made. You are its owner.",
            );
            Ok(see_other(&orgs::path(&member.org.slug)))
        }
        Err(e @ OrgError::BadName(_)) => {
            page(ctx, account, &form.name, &orgs::first_line(&e), 422).await
        }
        Err(e) => Err(orgs::refused(e)),
    }
}

async fn page(
    ctx: &mut Ctx,
    account: &str,
    name: &str,
    error: &str,
    status: u16,
) -> Result<Response, Error> {
    let mine = orgs::store(ctx)?
        .orgs_of(account)
        .await
        .map_err(orgs::refused)?;
    let lines = orgs::lines(&mine);
    let csrf = csrf_field(ctx);
    let mut page = html!(
        ctx,
        views::account::orgs::screens::Orgs {
            csrf: &csrf,
            error,
            name,
            orgs: &lines
        }
    )?;
    page.status = status;
    Ok(page)
}
"#;

/// The org page. With `policy`, the member list ANDs the members rule.
fn org_page_rs(policy: bool) -> String {
    let (uses, rule, members) = if policy {
        (
            "use brocanth_orgs::policy::{Dialect, Policy as _};\n",
            "    // The rule, ANDed into the same `WHERE` as the org (docs/orgs.md, O4).
    let rule = orgs::MembershipPolicy
        .list(&orgs::visitor(&member))
        .condition::<orgs::Membership>(Dialect::Postgres)?;
",
            "    let rows = store
        .members(&member, Some(&rule))
        .await
        .map_err(orgs::refused)?;
",
        )
    } else {
        (
            "",
            "",
            "    let rows = store.members(&member, None).await.map_err(orgs::refused)?;
",
        )
    };
    ORG_RS
        .replace("@USES@", uses)
        .replace("@RULE@", rule)
        .replace("@MEMBERS@", members)
}

const ORG_RS: &str = r#"//! `/account/orgs/{slug}` -- one org: its members, and for an owner or an
//! admin the forms that invite, change a role, remove and revoke.

use brocanth_auth::AuthStore as _;
@USES@use brocanth_orgs::Level;

use crate::pages::{html, views, Ctx, Error, Response};
use crate::plugins::auth_screens::{self as screens, csrf_field};
use crate::plugins::orgs::{self, InvitationLine, MemberLine, OrgActions};

pub async fn handle(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let slug = ctx.require("slug")?.to_string();
    let Some(session) = screens::signed_in(ctx, &auth).await else {
        return Ok(orgs::sign_in_first(ctx, &orgs::path(&slug)));
    };
    let member = orgs::current(ctx, session.account.as_str(), &slug).await?;
    let store = orgs::store(ctx)?;
@RULE@@MEMBERS@    let mut members = Vec::with_capacity(rows.len());
    for row in rows {
        let me = row.account == member.account;
        // Who may change whom: docs/orgs.md, O9.
        let under = member.manages() && row.level <= member.level && !me;
        let label = auth
            .store()
            .account(&brocanth_auth::AccountId::new(row.account.clone()))
            .await?
            .and_then(|account| account.email)
            .map_or_else(|| row.account.clone(), |email| email.as_str().to_string());
        members.push(MemberLine {
            role_form: format!("role-{}", row.account),
            remove_form: format!("remove-{}", row.account),
            label,
            role: row.role,
            joined: date(row.joined_at),
            changes: under,
            removes: under,
            account: row.account,
        });
    }
    let roles: Vec<&str> = store
        .roles()
        .iter()
        .filter(|(_, level)| *level <= member.level)
        .map(|(name, _)| *name)
        .collect();
    let invitations = if member.level >= Level::Admin {
        store
            .invitations(&member)
            .await
            .map_err(orgs::refused)?
            .into_iter()
            .map(|invitation| InvitationLine {
                form: format!("revoke-{}", invitation.id),
                id: invitation.id.to_string(),
                email: invitation.email,
                role: invitation.role,
                ends: date(invitation.expires_at),
            })
            .collect()
    } else {
        Vec::new()
    };
    let base = orgs::path(&slug);
    let actions = OrgActions {
        invite: format!("{base}/invite"),
        role: format!("{base}/role"),
        remove: format!("{base}/remove"),
        revoke: format!("{base}/revoke"),
        me: member.account.clone(),
    };
    let csrf = csrf_field(ctx);
    html!(
        ctx,
        views::account::orgs::screens::Org {
            csrf: &csrf,
            name: &member.org.name,
            you: &member.role,
            actions: &actions,
            members: &members,
            roles: &roles,
            invitations: &invitations,
            manages: member.manages()
        }
    )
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
"#;

const INVITE_RS: &str = r#"//! `/account/orgs/{slug}/invite` -- an owner or an admin invites an
//! address, and the invitation leaves by mail.

use brocanth_auth::AccountHolder;

use crate::pages::{Ctx, Error, Response};
use crate::plugins::auth_screens::{self as screens};
use crate::plugins::orgs;

#[derive(zod::Entry)]
pub struct Invite {
    #[check(zod::Text::new().min(3).max(254))]
    email: String,
    #[check(zod::Text::new().min(1).max(32))]
    role: String,
}

pub async fn handle_post(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let slug = ctx.require("slug")?.to_string();
    let Some(session) = screens::signed_in(ctx, &auth).await else {
        return Ok(orgs::sign_in_first(ctx, &orgs::path(&slug)));
    };
    if AccountHolder::of(&session).is_err() {
        return Err(orgs::impersonated());
    }
    let member = orgs::current(ctx, session.account.as_str(), &slug).await?;
    let Some(form) = screens::form::<Invite>(ctx)? else {
        let unfit = Err(brocanth_orgs::OrgError::BadAddress(String::new()));
        return orgs::back(ctx, &slug, unfit);
    };
    let issued = match orgs::store(ctx)?
        .invite(&member, &form.email, &form.role)
        .await
    {
        Ok(issued) => issued,
        Err(e) => return orgs::back(ctx, &slug, Err(e)),
    };
    // The link from the configured base address, never from the request.
    let link = screens::screens(ctx)?.link(&format!("/account/invitations/{}", issued.token));
    let letter = orgs::invitation_letter(&member.org.name, &form.role, &link);
    screens::mail(ctx, &issued.email, letter).await?;
    orgs::back(ctx, &slug, Ok("The invitation is sent."))
}
"#;

const ROLE_RS: &str = r#"//! `/account/orgs/{slug}/role` -- an owner or an admin changes a member's
//! role. The org keeps an owner.

use brocanth_auth::AccountHolder;

use crate::pages::{Ctx, Error, Response};
use crate::plugins::auth_screens::{self as screens};
use crate::plugins::orgs;

#[derive(zod::Entry)]
pub struct ChangeRole {
    #[check(zod::Text::new().min(1).max(200))]
    account: String,
    #[check(zod::Text::new().min(1).max(32))]
    role: String,
}

pub async fn handle_post(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let slug = ctx.require("slug")?.to_string();
    let Some(session) = screens::signed_in(ctx, &auth).await else {
        return Ok(orgs::sign_in_first(ctx, &orgs::path(&slug)));
    };
    if AccountHolder::of(&session).is_err() {
        return Err(orgs::impersonated());
    }
    let member = orgs::current(ctx, session.account.as_str(), &slug).await?;
    let Some(form) = screens::form::<ChangeRole>(ctx)? else {
        return Err(Error::new(400, "send account and role"));
    };
    let done = orgs::store(ctx)?
        .change_role(&member, &form.account, &form.role)
        .await
        .map(|()| "The role is changed.");
    orgs::back(ctx, &slug, done)
}
"#;

const REMOVE_RS: &str = r#"//! `/account/orgs/{slug}/remove` -- an owner or an admin removes a member,
//! or a member leaves. The org keeps an owner.

use brocanth_auth::AccountHolder;
use brocanth_middleware::Level;

use crate::pages::{Ctx, Error, Response};
use crate::plugins::auth_screens::{self as screens, see_other};
use crate::plugins::orgs;

#[derive(zod::Entry)]
pub struct Remove {
    #[check(zod::Text::new().min(1).max(200))]
    account: String,
}

pub async fn handle_post(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let slug = ctx.require("slug")?.to_string();
    let Some(session) = screens::signed_in(ctx, &auth).await else {
        return Ok(orgs::sign_in_first(ctx, &orgs::path(&slug)));
    };
    if AccountHolder::of(&session).is_err() {
        return Err(orgs::impersonated());
    }
    let member = orgs::current(ctx, session.account.as_str(), &slug).await?;
    let Some(form) = screens::form::<Remove>(ctx)? else {
        return Err(Error::new(400, "send account"));
    };
    let leaves = form.account == member.account;
    match orgs::store(ctx)?.remove(&member, &form.account).await {
        // Out of the org: its page is a 404 now, so back to the list.
        Ok(()) if leaves => {
            screens::flash(ctx, Level::Success, "You left the organization.");
            Ok(see_other("/account/orgs"))
        }
        done => orgs::back(ctx, &slug, done.map(|()| "The member is removed.")),
    }
}
"#;

const REVOKE_RS: &str = r#"//! `/account/orgs/{slug}/revoke` -- an owner or an admin ends a pending
//! invitation.

use brocanth_auth::AccountHolder;

use crate::pages::{Ctx, Error, Response};
use crate::plugins::auth_screens::{self as screens};
use crate::plugins::orgs;

#[derive(zod::Entry)]
pub struct Revoke {
    id: i64,
}

pub async fn handle_post(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let slug = ctx.require("slug")?.to_string();
    let Some(session) = screens::signed_in(ctx, &auth).await else {
        return Ok(orgs::sign_in_first(ctx, &orgs::path(&slug)));
    };
    if AccountHolder::of(&session).is_err() {
        return Err(orgs::impersonated());
    }
    let member = orgs::current(ctx, session.account.as_str(), &slug).await?;
    let Some(form) = screens::form::<Revoke>(ctx)? else {
        return Err(Error::new(400, "send id"));
    };
    let done = orgs::store(ctx)?
        .revoke(&member, form.id)
        .await
        .map(|revoked| match revoked {
            true => "The invitation is revoked.",
            false => "That invitation was not waiting any more.",
        });
    orgs::back(ctx, &slug, done)
}
"#;

const INVITATION_RS: &str = r#"//! `/account/invitations/{token}` -- the link in an invitation mail.
//!
//! GET shows the org and the role, with or without a session. POST, signed
//! in with the invited address, joins the org. An unknown, spent, revoked
//! or expired link is one page (docs/orgs.md, O14).

use brocanth_auth::AccountHolder;
use brocanth_middleware::Level;
use brocanth_orgs::OrgError;

use crate::pages::{html, views, Ctx, Error, Response};
use crate::plugins::auth_screens::{self as screens, csrf_field, see_other};
use crate::plugins::orgs;

pub async fn handle(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let token = ctx.require("token")?.to_string();
    let signed_in = screens::signed_in(ctx, &auth).await.is_some();
    let view = orgs::store(ctx)?
        .invitation(&token)
        .await
        .map_err(orgs::refused)?;
    let (org, role, email, status) = match &view {
        Some(view) => (
            view.org.name.as_str(),
            view.role.as_str(),
            view.email.as_str(),
            200,
        ),
        None => ("", "", "", 404),
    };
    let action = format!("/account/invitations/{token}");
    let sign_in = format!("/account/signin?next={action}");
    let csrf = csrf_field(ctx);
    let mut page = html!(
        ctx,
        views::account::orgs::screens::Invitation {
            csrf: &csrf,
            action: &action,
            org,
            role,
            email,
            signed_in,
            sign_in: &sign_in
        }
    )?;
    page.status = status;
    // The token is in the path: no cache keeps the page.
    Ok(page.set_header("cache-control", "no-store"))
}

pub async fn handle_post(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let token = ctx.require("token")?.to_string();
    let here = format!("/account/invitations/{token}");
    let Some(session) = screens::signed_in(ctx, &auth).await else {
        return Ok(orgs::sign_in_first(ctx, &here));
    };
    if AccountHolder::of(&session).is_err() {
        return Err(orgs::impersonated());
    }
    let email = screens::email_of(&auth, &session).await?;
    match orgs::store(ctx)?
        .accept(&token, session.account.as_str(), &email)
        .await
    {
        Ok(member) => {
            let said = format!("You joined {}.", member.org.name);
            screens::flash(ctx, Level::Success, &said);
            Ok(see_other(&orgs::path(&member.org.slug)))
        }
        Err(e @ (OrgError::Database(_) | OrgError::Transaction(_))) => Err(orgs::refused(e)),
        Err(e) => {
            screens::flash(ctx, Level::Error, &orgs::first_line(&e));
            Ok(see_other(&here))
        }
    }
}
"#;

/// With `rls`: the store runs as the `orgs` role, which only the migration
/// `rls make` writes creates. Without it, the screen tests skip.
const ROLE_READY: &str = r#"    let url = database()?;
    // The store runs as the `orgs` role, which `migrate up` creates from
    // the migration `rls make` writes.
    let db = brocanth_db::Db::connect(&brocanth_db::DbConfig::new(&url))
        .await
        .expect("connect to [db] url");
    let role = crate::plugins::orgs::orgs();
    let exists: bool =
        brocanth_db::sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_roles WHERE rolname = $1)")
            .bind(role.name())
            .fetch_one(db.pool())
            .await
            .expect("read pg_roles");
    db.close().await;
    if !exists {
        skipped("no `orgs` role at [db] url: run `brocanth rls make <name>`, then `migrate up`");
        return None;
    }
"#;

/// The generated project's own tests: the screens, against `[db] url`.
const PLUGIN_TESTS_RS: &str = r##"//! The org screens, walked through the application against the database
//! of `[db] url`, as a browser would: each form is the page's own
//! (`brocanth_test::Form`).
//!
//! The tables are shared with whatever else uses that database, so each
//! test isolates its rows by name: its own addresses and org names, from
//! the process id, the clock and a counter. It truncates nothing. With
//! nothing answering at `[db] url`, each test prints `!! SKIPPED` and
//! passes.

use std::sync::atomic::{AtomicU32, Ordering};

use brocanth::routing::Verb;
use brocanth_server::{Body, Request, Response};
use brocanth_test::{Form, Html, TestRequest};

const PASSWORD: &str = "correct horse battery";

/// `[db] url`, when something answers there. `None` prints `!! SKIPPED`.
fn database() -> Option<String> {
    use std::net::{TcpStream, ToSocketAddrs as _};
    use std::str::FromStr as _;

    let layers = crate::plugins::layers().unwrap_or_else(|e| panic!("{e}"));
    let url = crate::plugins::db_settings(&layers)
        .unwrap_or_else(|e| panic!("{e}"))
        .url;
    let answers = !url.trim().is_empty()
        && brocanth_db::sqlx::postgres::PgConnectOptions::from_str(&url).is_ok_and(|options| {
            let (host, port) = (options.get_host().to_string(), options.get_port());
            host.starts_with('/')
                || (host.as_str(), port)
                    .to_socket_addrs()
                    .into_iter()
                    .flatten()
                    .any(|addr| {
                        TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(1)).is_ok()
                    })
        });
    if !answers {
        skipped("nothing answers at [db] url");
        return None;
    }
    Some(url)
}

fn skipped(why: &str) {
    let name = std::thread::current().name().unwrap_or("a test").to_owned();
    eprintln!("!! SKIPPED {name}: {why}");
}

/// A name no other test and no other run uses.
fn unique(word: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!(
        "{word}{}x{nanos}x{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

/// One application and one cookie jar.
struct Browser {
    app: std::sync::Arc<crate::app::App>,
    jar: Vec<(String, String)>,
}

impl Browser {
    /// A browser with no cookie, on `app`.
    fn on(app: &std::sync::Arc<crate::app::App>) -> Self {
        Self {
            app: std::sync::Arc::clone(app),
            jar: Vec::new(),
        }
    }

    async fn send(&mut self, mut request: Request) -> Response {
        if !self.jar.is_empty() {
            let line: Vec<String> = self.jar.iter().map(|(k, v)| format!("{k}={v}")).collect();
            request = request.with_header("cookie", &line.join("; "));
        }
        let response = crate::app::handle(&self.app, request).await;
        for (name, line) in response.headers() {
            if !name.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            let pair = line.split(';').next().unwrap_or_default();
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            self.jar.retain(|(k, _)| k != key);
            if !value.is_empty() && !line.contains("Max-Age=0") {
                self.jar.push((key.to_string(), value.to_string()));
            }
        }
        response
    }

    async fn get(&mut self, path: &str) -> Response {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let mut request = Request::new(Verb::Get, path);
        request.query = query.to_string();
        self.send(request).await
    }

    /// Opens `path`, fills the form `which` names (its id or a button's
    /// text) with `fill`, and sends it.
    async fn submit(
        &mut self,
        path: &str,
        which: &str,
        fill: impl FnOnce(Form) -> Form,
    ) -> Response {
        let page = self.get(path).await;
        assert_eq!(page.status, 200, "{path}: {}", text(&page));
        let form = fill(Form::from_page(&Html::new(text(&page)), path, which));
        self.send_form(form.submit()).await
    }

    /// What `form` sends, posted to `path` instead of its own action: a
    /// forged post with this browser's valid CSRF token.
    async fn post_to(&mut self, path: &str, form: &Form) -> Response {
        let body: Vec<String> = form
            .values()
            .iter()
            .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
            .collect();
        let mut request = Request::new(Verb::Post, path)
            .with_header("content-type", "application/x-www-form-urlencoded");
        request.body = body.join("&").into_bytes().into();
        self.send(request).await
    }

    async fn send_form(&mut self, sent: TestRequest) -> Response {
        let (path, query) = sent.target().split_once('?').unwrap_or((sent.target(), ""));
        let mut request = Request::new(sent.verb(), path);
        request.query = query.to_string();
        for (name, value) in sent.headers() {
            request = request.with_header(name, value);
        }
        request.body = sent.body_bytes().to_vec().into();
        self.send(request).await
    }

    /// Where a redirect points, as the browser asks for it next.
    async fn follow(&mut self, response: &Response) -> String {
        assert_eq!(response.status, 303, "a redirect: {}", text(response));
        let location = response.header("location").expect("a location").to_string();
        text(&self.get(&location).await)
    }

    async fn sign_up(&mut self, email: &str) {
        let made = self
            .submit("/account/signup", "Create the account", |form| {
                form.fill("email", email).fill("password", PASSWORD)
            })
            .await;
        assert_eq!(made.status, 303, "{}", text(&made));
    }

    async fn sign_in(&mut self, email: &str) -> Response {
        let signed_in = self
            .submit("/account/signin", "Sign in", |form| {
                form.fill("email", email).fill("password", PASSWORD)
            })
            .await;
        assert_eq!(signed_in.status, 303, "{}", text(&signed_in));
        signed_in
    }

    /// A new account, signed in.
    async fn person(app: &std::sync::Arc<crate::app::App>, email: &str) -> Browser {
        let mut browser = Browser::on(app);
        browser.sign_up(email).await;
        browser.sign_in(email).await;
        browser
    }

    /// A new org, made on the list page: its path.
    async fn new_org(&mut self, name: &str) -> String {
        let made = self
            .submit("/account/orgs", "Create the organization", |form| {
                form.fill("name", name)
            })
            .await;
        assert_eq!(made.status, 303, "{}", text(&made));
        made.header("location").expect("the org's page").to_string()
    }
}

/// A form value, percent-encoded.
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn text(response: &Response) -> String {
    match &response.body {
        Body::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        Body::Stream(_) => panic!("a page, not a stream"),
    }
}

/// The application, with its tables made, or `None` without a database.
async fn app() -> Option<std::sync::Arc<crate::app::App>> {
@ROLE_READY@    let app = crate::app::build().expect("the application builds");
    if let Err(e) = app.core.readiness().check_all().await {
        panic!("the application is not ready on [db] url: {e}");
    }
    Some(std::sync::Arc::new(app))
}

/// The token of the last invitation mailed to `email`, from the mail
/// preview's capture.
fn mailed_token(app: &crate::app::App, email: &str) -> String {
    let outbox = app
        .core
        .context()
        .get::<crate::plugins::mail::Outbox, _>()
        .clone();
    let preview = outbox.preview().expect("the capture, in development");
    let sent = preview.sent.sent();
    let message = sent
        .iter()
        .rev()
        .map(|captured| &captured.message)
        .find(|message| message.to().iter().any(|to| to.to_string().contains(email)))
        .unwrap_or_else(|| panic!("no mail to {email}"));
    let text = message.text();
    let start = text.find("/account/invitations/").expect("the link") + 21;
    text[start..]
        .chars()
        .take_while(char::is_ascii_hexdigit)
        .collect()
}

#[tokio::test]
async fn a_person_makes_an_org_and_lands_on_its_page_as_owner() {
    let Some(app) = app().await else {
        return;
    };
    let mut ada = Browser::person(&app, &format!("{}@example.com", unique("ada"))).await;
    let name = unique("Acme ");
    let path = ada.new_org(&name).await;
    let page = ada.get(&path).await;
    assert_eq!(page.status, 200);
    let page = Html::new(text(&page));
    page.assert_text(&name).assert_text("You are owner here.");
    let list = Html::new(text(&ada.get("/account/orgs").await));
    list.assert_link_to(&path);
}

#[tokio::test]
async fn an_invitation_is_mailed_and_accepted_after_a_sign_up() {
    let Some(app) = app().await else {
        return;
    };
    let mut ada = Browser::person(&app, &format!("{}@example.com", unique("ada"))).await;
    let path = ada.new_org(&unique("Acme ")).await;
    let bob = format!("{}@example.com", unique("bob"));
    let sent = ada
        .submit(&path, "invite", |form| {
            form.fill("email", &bob).select("role", "admin")
        })
        .await;
    assert!(ada.follow(&sent).await.contains("The invitation is sent."));
    let pending = Html::new(text(&ada.get(&path).await));
    pending.assert_text(&bob);
    let token = mailed_token(&app, &bob);
    assert_eq!(token.len(), 64);
    let link = format!("/account/invitations/{token}");

    // Bob has no account: the link's page sends him to sign in, and the
    // sign-in comes back to it once he made one.
    let mut visitor = Browser::on(&app);
    let shown = Html::new(text(&visitor.get(&link).await));
    shown.assert_text("as admin");
    shown.assert_link_to(&format!("/account/signin?next={link}"));
    visitor.get(&format!("/account/signin?next={link}")).await;
    visitor.sign_up(&bob).await;
    let back = visitor.sign_in(&bob).await;
    assert_eq!(back.header("location"), Some(link.as_str()));
    let joined = visitor
        .submit(&link, "Accept the invitation", |form| form)
        .await;
    assert_eq!(joined.header("location"), Some(path.as_str()));
    let page = Html::new(visitor.follow(&joined).await);
    page.assert_text("You are admin here.");

    // Spent: the link is one page for every bad token.
    let again = visitor.get(&link).await;
    assert_eq!(again.status, 404);
    Html::new(text(&again)).assert_text("This invitation is not valid any more");
}

#[tokio::test]
async fn an_invitation_for_another_address_is_refused() {
    let Some(app) = app().await else {
        return;
    };
    let mut ada = Browser::person(&app, &format!("{}@example.com", unique("ada"))).await;
    let path = ada.new_org(&unique("Acme ")).await;
    let bob = format!("{}@example.com", unique("bob"));
    ada.submit(&path, "invite", |form| {
        form.fill("email", &bob).select("role", "member")
    })
    .await;
    let link = format!("/account/invitations/{}", mailed_token(&app, &bob));
    let mut eve = Browser::person(&app, &format!("{}@example.com", unique("eve"))).await;
    let refused = eve
        .submit(&link, "Accept the invitation", |form| form)
        .await;
    assert!(eve
        .follow(&refused)
        .await
        .contains("this invitation is for another address"));
    assert_eq!(eve.get(&path).await.status, 404, "Eve did not join");
}

#[tokio::test]
async fn a_member_of_one_org_reaches_nothing_of_another() {
    let Some(app) = app().await else {
        return;
    };
    let mut ada = Browser::person(&app, &format!("{}@example.com", unique("ada"))).await;
    let acme = ada.new_org(&unique("Acme ")).await;
    let mut eve = Browser::person(&app, &format!("{}@example.com", unique("eve"))).await;
    let evil = eve.new_org(&unique("Evil ")).await;

    // Eve's org page and its posts, as Ada: the same 404 as no org at all.
    assert_eq!(ada.get(&evil).await.status, 404);
    assert_eq!(ada.get("/account/orgs/no-such-org").await.status, 404);
    // Ada's own form, aimed at Eve's org: refused before any change.
    let page = Html::new(text(&ada.get(&acme).await));
    let invite = Form::from_page(&page, &acme, "invite")
        .fill("email", "mal@example.com")
        .select("role", "owner");
    let leave = Form::from_page(&page, &acme, "leave");
    for (form, action) in [(&invite, "invite"), (&leave, "remove")] {
        let sent = ada.post_to(&format!("{evil}/{action}"), form).await;
        assert_eq!(sent.status, 404, "{action} into another org");
    }
    let still = Html::new(text(&eve.get(&evil).await));
    still.assert_text("You are owner here.");
    still.assert_no_text("@example.com as");
}

#[tokio::test]
async fn the_last_owner_cannot_leave() {
    let Some(app) = app().await else {
        return;
    };
    let mut ada = Browser::person(&app, &format!("{}@example.com", unique("ada"))).await;
    let path = ada.new_org(&unique("Acme ")).await;
    let left = ada.submit(&path, "leave", |form| form).await;
    assert!(ada
        .follow(&left)
        .await
        .contains("the organization would have no owner"));
    assert_eq!(ada.get(&path).await.status, 200, "still a member");
}

#[tokio::test]
async fn a_post_without_the_csrf_token_is_refused() {
    let Some(app) = app().await else {
        return;
    };
    let mut ada = Browser::person(&app, &format!("{}@example.com", unique("ada"))).await;
    let mut request = Request::new(Verb::Post, "/account/orgs")
        .with_header("content-type", "application/x-www-form-urlencoded");
    request.body = b"name=Acme".to_vec().into();
    assert_eq!(ada.send(request).await.status, 403);
}

#[test]
fn the_roles_have_an_owner_and_each_name_once() {
    if let Err(e) = brocanth_orgs::check_roles(super::ROLES) {
        panic!("{e}");
    }
}
"##;

const AGENTS: &str = "\n\
    ## Organizations\n\
    \n\
    An org page lives under `/orgs/{slug}/…` (the module's own under\n\
    `/account/orgs/{slug}`). It starts with the signed-in account, then\n\
    `crate::plugins::orgs::current(ctx, account, slug)`, which answers the\n\
    `Member` (the org, the account, the role, its level) or a 404, the same\n\
    for an org that does not exist and one the account is not in.\n\
    \n\
    - Never take an org id from a form or the query string. The org comes\n\
    \x20 from `current`, and a change to the members takes that `Member`.\n\
    - A table of yours that belongs to an org has an `org_id bigint` column,\n\
    \x20 and every read and write of it names `member.org.id`.\n\
    - A role is a name with a level, in `ROLES`. The module decides by the\n\
    \x20 level (owner, admin, member). Check a role of your own by its name:\n\
    \x20 `member.role == \"billing\"`.\n\
    - An org keeps an owner: the store refuses the change that would leave\n\
    \x20 none. Do not delete members with SQL of your own.\n\
    - An impersonated session reads and does not write: check\n\
    \x20 `AccountHolder::of(&session)` before a change, as the org pages do.\n";

/// With `policy`.
const AGENTS_POLICY: &str = "\
    - The policy subject of a member is `crate::plugins::orgs::visitor(&member)`:\n\
    \x20 `Visitor` with `account` and `org`. The rule of an org-owned table\n\
    \x20 checks both, in a `policy!` block that declares `Membership` too:\n\
    \x20 `org_id == who.org else deny && exists Membership(org_id == org_id,\n\
    \x20 account == who.account else deny)`. A list ANDs `condition()` into its\n\
    \x20 `WHERE`; never filter a page after it is read.\n";

/// With `policy` and `rls`.
const AGENTS_DB: &str = "\
    - The database enforces the orgs tables too: their policies are `#[db]`,\n\
    \x20 and only the `orgs` role writes them; `store(ctx)` runs as it. An org\n\
    \x20 page's own queries run as `crate::plugins::orgs::identity(&member)`\n\
    \x20 in `transact_as`, so the database checks the org and the membership.\n";
