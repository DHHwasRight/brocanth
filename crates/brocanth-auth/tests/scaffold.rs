//! The modules this crate writes into a project beside `auth`, through the
//! CLI's own generator.
//!
//! Each shape is generated, checked with rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build each
//! project and run its tests too with `BROCANTH_BUILD=1`.

use brocanth_auth::scaffold::{
    ApiTokens, Auth, AuthLockout, AuthMfa, AuthOauth, AuthOtp, AuthScreens, Impersonate, Roles,
    Superuser,
};
use brocanth_scaffold::testing;
use brocanth_scaffold::Module;

const MODULES: &[&'static dyn Module] = &[
    &Auth,
    &AuthOauth,
    &Superuser,
    &Roles,
    &AuthScreens,
    &AuthLockout,
    &AuthOtp,
    &AuthMfa,
    &Impersonate,
    &ApiTokens,
];

/// What `auth-screens` needs, and the config file.
const SCREENS: &[&str] = &[
    "config",
    "auth",
    "auth-screens",
    "rsx",
    "input",
    "middleware",
    "middleware-csrf",
    "mail",
    "flash",
];

/// Generates `picks`, checks that rustfmt leaves it alone, and compares it
/// with `tests/golden/<name>.txt`.
fn shape(name: &str, picks: &[&'static str]) -> Vec<(String, String)> {
    let files = brocanth_cli::testing::generate("my-blog", picks, MODULES)
        .unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    testing::golden(
        format!("{}/tests/golden/{name}.txt", env!("CARGO_MANIFEST_DIR")),
        &testing::snapshot(&files),
    );
    if testing::building() {
        // Named after the shape: two builds in one process with one name
        // would share a directory.
        let built = brocanth_cli::testing::generate_for_build(name, picks, MODULES)
            .unwrap_or_else(|e| panic!("{e}"));
        testing::build(&built).unwrap_or_else(|e| panic!("{e}"));
    }
    files
}

fn file<'a>(files: &'a [(String, String)], path: &str) -> &'a str {
    files
        .iter()
        .find(|(p, _)| p == path)
        .map(|(_, text)| text.as_str())
        .unwrap_or_else(|| panic!("no {path}"))
}

/// Accounts in memory: the pages, and a test that walks sign-up and
/// sign-in through the application.
#[test]
fn the_screens_are_pages_with_a_csrf_field_in_every_form() {
    let files = shape("auth-screens", SCREENS);
    let markup = file(&files, "src/pages/account/screens.rsx");
    let forms = markup.matches("<form method=\"post\"").count();
    assert_eq!(forms, 9, "every screen posts");
    assert_eq!(markup.matches("{! csrf}").count(), forms, "{markup}");
    let plugin = file(&files, "src/plugins/auth_screens/mod.rs");
    assert!(plugin.contains("mod tests"));
    assert!(plugin.contains("fn every_form_without_the_csrf_token_is_refused"));
    assert!(
        !plugin.contains("a_locked_account"),
        "no lockout test without the lockout"
    );
}

/// Accounts in Postgres: the same pages, and no test that needs a database.
#[test]
fn with_postgres_the_generated_test_is_left_out() {
    let mut picks = SCREENS.to_vec();
    picks.push("db");
    let files = brocanth_cli::testing::generate("my-blog", &picks, MODULES)
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(!file(&files, "src/plugins/auth_screens/mod.rs").contains("mod tests"));
}

/// With the project's pool, accounts and sessions are rows on it: no
/// `[auth] url` and no pool of auth's own. The dependency line turns
/// `postgres` on through `feature_with`.
#[test]
fn with_db_accounts_live_in_postgres() {
    let files = brocanth_cli::testing::generate("my-blog", &["config", "db", "auth"], MODULES)
        .unwrap_or_else(|e| panic!("{e}"));
    let plugin = file(&files, "src/plugins/auth/mod.rs");
    assert!(plugin.contains("pub type Store = PgStore;"));
    assert!(
        plugin.contains("lc.require_service::<brocanth_db::Db>()"),
        "{plugin}"
    );
    assert!(!plugin.contains("connect_lazy"), "{plugin}");
    assert!(!plugin.contains("pub url: String"), "{plugin}");
    assert!(!file(&files, "config/development.toml").contains("[auth]\nurl"));
    let manifest = file(&files, "Cargo.toml");
    let line = manifest
        .lines()
        .find(|l| l.starts_with("brocanth-auth = "))
        .expect("an auth line");
    assert!(line.contains("\"postgres\""), "{line}");
}

/// A queue in memory brings no pool, so accounts stay in memory.
#[test]
fn with_a_memory_queue_accounts_stay_in_memory() {
    let files = brocanth_cli::testing::generate(
        "my-blog",
        &["config", "jobs", "jobs-memory", "auth"],
        MODULES,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(file(&files, "src/plugins/auth/mod.rs").contains("pub type Store = MemoryStore;"));
}

/// A screen without the CSRF check is refused, not written.
#[test]
fn the_screens_refuse_a_project_without_the_csrf_check() {
    let picks: Vec<&str> = SCREENS
        .iter()
        .copied()
        .filter(|k| *k != "middleware-csrf")
        .collect();
    let refused = brocanth_cli::testing::generate("my-blog", &picks, MODULES);
    assert!(refused.is_err(), "auth-screens was written without CSRF");
}

/// The screens with the lockout: sign-in counts wrong passwords, and a
/// reset lifts the lock.
#[test]
fn with_the_lockout_sign_in_goes_through_it() {
    let mut picks = SCREENS.to_vec();
    picks.push("auth-lockout");
    let files = shape("auth-lockout", &picks);
    let signin = file(&files, "src/pages/account/signin.rs");
    assert!(signin.contains("auth_lockout::lockout(&auth)"), "{signin}");
    assert!(!signin.contains("auth.accounts().login("), "{signin}");
    assert!(file(&files, "src/pages/account/reset/[token].rs").contains(".clear(&account)"));
    assert!(file(&files, "src/plugins/auth_lockout.rs")
        .contains("fn the_policy_in_the_module_file_is_valid"));
    assert!(file(&files, "src/plugins/auth_screens/mod.rs")
        .contains("fn a_locked_account_answers_like_a_wrong_password_until_a_reset"));
}

/// The lockout alone: the function, and no page.
#[test]
fn the_lockout_alone_writes_no_page() {
    let files = brocanth_cli::testing::generate("my-blog", &["auth", "auth-lockout"], MODULES)
        .unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    assert!(files
        .iter()
        .all(|(path, _)| !path.starts_with("src/pages/account/")));
    file(&files, "src/plugins/auth_lockout.rs");
}

/// Provider sign-in with a config file and the CSRF hook: the settings are
/// a section, and the button forms carry the token.
#[test]
fn provider_sign_in_mounts_the_flow_and_reads_its_section() {
    let files = shape(
        "auth-oauth",
        &[
            "config",
            "middleware",
            "middleware-csrf",
            "auth",
            "auth-oauth",
        ],
    );
    // A printed `Settings` shows no client secret.
    let plugin = file(&files, "src/plugins/auth_oauth/mod.rs");
    assert!(!plugin.contains("derive(Debug"), "{plugin}");
    // The flow reads the settings on the request: nothing is process-wide.
    assert!(
        !plugin.lines().any(|line| line.starts_with("static ")),
        "{plugin}"
    );
    for provider in ["github", "google", "microsoft", "gitlab"] {
        assert!(
            plugin.contains(&format!(
                "&self.{provider}_client_secret.as_ref().map(|_| \"<redacted>\")"
            )),
            "{provider}: {plugin}"
        );
    }
    assert!(plugin.contains("fn a_printed_settings_never_shows_a_secret()"));
    // The callback is a cross-site navigation that reads the session.
    let auth = file(&files, "src/plugins/auth/mod.rs");
    assert!(auth.contains("same_site: SameSite::Lax,"), "{auth}");
    assert!(!auth.contains("SameSite::Strict"), "{auth}");
}

/// Superusers and roles with the admin, accounts in Postgres and a command
/// line: the admin's policy is `StaffPolicy`, its principal the member of
/// staff, the roles tab is in, and the binary has `createsuperuser`.
#[test]
fn staff_open_the_admin_and_get_a_command() {
    shape(
        "staff",
        &[
            "config",
            "commands",
            "db",
            "cache",
            "admin",
            "auth",
            "superuser",
            "roles",
        ],
    );
}

/// A superuser in memory, with no config file and no admin: no command,
/// because an account a command makes in memory is gone when it exits.
#[test]
fn a_superuser_in_memory_is_made_at_start_only() {
    shape("superuser-memory", &["auth", "superuser"]);
}

/// `roles` without `superuser` is refused, with the reason.
#[test]
fn roles_need_a_superuser() {
    let refused = brocanth_cli::testing::generate("my-blog", &["auth", "roles"], MODULES)
        .expect_err("roles without superuser is refused");
    assert!(refused.contains("superuser"), "{refused}");
}

/// Sign-in by mailed code: two pages, the setting section, and the policy
/// line in the screens' sign-in.
#[test]
fn a_mailed_code_signs_in_through_the_screens() {
    let mut picks = SCREENS.to_vec();
    picks.push("auth-otp");
    let files = shape("auth-otp", &picks);
    let admit = file(&files, "src/plugins/auth_screens/mod.rs");
    assert!(admit.contains(".accepting_mailbox_as_primary()"), "{admit}");
    assert!(file(&files, "src/pages/account/screens.rsx").contains("href=\"/account/otp\""));
    let markup = file(&files, "src/pages/account/otp/screens.rsx");
    assert_eq!(
        markup.matches("<form method=\"post\"").count(),
        markup.matches("{! csrf}").count()
    );
    assert!(file(&files, "config/development.toml").contains("[auth_otp]"));
    assert!(file(&files, "src/plugins/auth_otp/mod.rs").contains("mod tests"));
}

/// With the rate limit, a rule covers every POST a stranger can send that
/// hashes a password, checks a code or sends a mail: the screens' and the
/// mailed code's. One left out is a door for mail bombing. With a config
/// file the sign-in paths are its example rule and the others a rule in
/// the registration, which an upgrade rewrites; without one, all are in
/// the `login` rule in code.
#[test]
fn the_rate_limit_covers_every_post_that_hashes_or_mails() {
    const ALL: [&str; 7] = [
        "/account/signin",
        "/account/code",
        "/account/elevate",
        "/account/signup",
        "/account/forgot",
        "/account/otp",
        "/account/otp/code",
    ];
    // Each line that lists a rule's paths, in the file and in the code.
    let rule_paths = |picks: &[&'static str]| {
        let files = brocanth_cli::testing::generate("my-blog", picks, MODULES)
            .unwrap_or_else(|e| panic!("{e}"));
        testing::assert_formatted(&files);
        let mut lines = String::new();
        for path in ["config/development.toml", "src/plugins/mod.rs"] {
            let text = files
                .iter()
                .find(|(p, _)| p == path)
                .map_or("", |(_, t)| t.as_str());
            for line in text.lines() {
                let line = line.trim_start();
                // One path per line once rustfmt breaks the array.
                if line.starts_with("paths = [")
                    || line.starts_with(".paths([")
                    || line.starts_with("\"/")
                {
                    lines.push_str(line);
                    lines.push('\n');
                }
            }
        }
        lines
    };

    let mut picks = SCREENS.to_vec();
    picks.extend(["auth-otp", "middleware-rate-limit"]);
    for picks in [
        picks.clone(),
        picks.into_iter().filter(|p| *p != "config").collect(),
    ] {
        let lines = rule_paths(&picks);
        for path in ALL {
            assert!(lines.contains(&format!("{path:?}")), "{path} in {lines}");
        }
    }

    // Without the mailed code, its paths are in no rule.
    let mut picks = SCREENS.to_vec();
    picks.push("middleware-rate-limit");
    let lines = rule_paths(&picks);
    assert!(lines.contains("\"/account/forgot\""), "{lines}");
    assert!(!lines.contains("/account/otp"), "{lines}");
}

/// Second factors as a policy: the hook, the pages, the QR code on the
/// TOTP page, and the policy in the screens' sign-in.
#[test]
fn second_factors_follow_the_policy_setting() {
    let mut picks = SCREENS.to_vec();
    picks.push("auth-mfa");
    let files = shape("auth-mfa", &picks);
    let admit = file(&files, "src/plugins/auth_screens/mod.rs");
    assert!(admit.contains("auth_mfa::policy(ctx, auth"), "{admit}");
    assert!(admit.contains("/account/mfa/setup"), "{admit}");
    assert!(admit.contains("auth_mfa::alert("), "{admit}");
    assert!(file(&files, "src/pages/account/totp.rs").contains("auth_mfa::qr_svg"));
    assert!(file(&files, "Cargo.toml").contains("qrcode"));
    let markup = file(&files, "src/pages/account/mfa/screens.rsx");
    assert_eq!(
        markup.matches("<form method=\"post\"").count(),
        markup.matches("{! csrf}").count()
    );
    assert!(file(&files, "config/development.toml").contains("[auth_mfa]"));
}

/// Without the two modules the screens keep the plain policy.
#[test]
fn without_them_the_screens_keep_the_plain_policy() {
    let files = brocanth_cli::testing::generate("my-blog", SCREENS, MODULES)
        .unwrap_or_else(|e| panic!("{e}"));
    let admit = file(&files, "src/plugins/auth_screens/mod.rs");
    assert!(admit.contains("FactorPolicy::recommended()"));
    assert!(!admit.contains("auth_mfa") && !admit.contains("mailbox"));
}

/// Impersonation: the hooking plugin, two pages, the admin tab behind its
/// integration, and the audit entry with `audit`.
#[test]
fn staff_act_as_a_customer_with_a_banner() {
    let mut picks = SCREENS.to_vec();
    picks.extend(["superuser", "roles", "admin", "impersonate"]);
    let files = shape("impersonate", &picks);
    let plugins = file(&files, "src/plugins/mod.rs");
    assert!(
        plugins.contains("ImpersonatePanel::late(store)"),
        "the admin tab"
    );
    assert!(plugins.contains("crate::plugins::impersonate::Impersonate"));
    let plugin = file(&files, "src/plugins/impersonate/mod.rs");
    assert!(plugin.contains("mod tests"));
    assert!(
        !plugin.contains("brocanth_audit"),
        "no audit without `audit`"
    );
    let markup = file(&files, "src/pages/impersonate/screens.rsx");
    assert_eq!(
        markup.matches("<form method=\"post\"").count(),
        markup.matches("{! csrf}").count()
    );
}

/// Personal API tokens: the page under /account/tokens, the bearer hook,
/// the example route, and a test that walks them in memory.
#[test]
fn programs_send_a_bearer_token_made_on_a_page() {
    let mut picks = SCREENS.to_vec();
    picks.push("auth-api-tokens");
    let files = shape("auth-api-tokens", &picks);
    let plugins = file(&files, "src/plugins/mod.rs");
    assert!(plugins.contains("crate::plugins::api_tokens::BearerTokens"));
    let plugin = file(&files, "src/plugins/api_tokens/mod.rs");
    assert!(plugin.contains("pub const PREFIX: &str = \"my_blog\";"));
    assert!(plugin.contains("mod tests"));
    assert!(plugin.contains("fn a_bearer_request_needs_no_csrf_token_and_carries_no_session"));
    let markup = file(&files, "src/pages/account/tokens/screens.rsx");
    assert_eq!(
        markup.matches("<form method=\"post\"").count(),
        markup.matches("{! csrf}").count()
    );
    assert!(file(&files, "config/development.toml").contains("[api_tokens]"));

    // With the project's pool the tokens are rows, and the walk-through,
    // which wants the memory store, is left out.
    let mut pooled = picks.clone();
    pooled.push("db");
    let files = brocanth_cli::testing::generate("my-blog", &pooled, MODULES)
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(!file(&files, "src/plugins/api_tokens/mod.rs").contains("mod tests"));

    // Without the screens there is no page to make a token on.
    let refused =
        brocanth_cli::testing::generate("my-blog", &["config", "auth", "auth-api-tokens"], MODULES);
    assert!(
        refused.is_err(),
        "auth-api-tokens was written without auth-screens"
    );
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-auth --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[
            &brocanth_auth::scaffold::Auth,
            &brocanth_auth::scaffold::AuthOauth,
            &brocanth_auth::scaffold::AuthScreens,
            &brocanth_auth::scaffold::AuthLockout,
            &brocanth_auth::scaffold::AuthOtp,
            &brocanth_auth::scaffold::AuthMfa,
            &brocanth_auth::scaffold::Superuser,
            &brocanth_auth::scaffold::Roles,
            &brocanth_auth::scaffold::Impersonate,
            &brocanth_auth::scaffold::ApiTokens,
        ]),
    );
}
