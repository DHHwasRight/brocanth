//! Account enumeration, in both channels: the response and the clock.
//!
//! The timing tests assert that both paths do the *same work*: one argon2
//! hash, the same store calls. They read the CPU time of the test's thread
//! and compare the median ratio of paired samples (`common::timing` says
//! why), so a loaded machine does not move the ratio, while a path that
//! skips the hash still moves it by a factor of a hundred.

mod common;

use brocanth_auth::accounts::{Accounts, RegistrationNotice, ResetOutcome};
use brocanth_auth::error::AuthError;
use brocanth_auth::mfa::{FactorKind, FactorSet};
use brocanth_auth::password::{PasswordCost, Passwords};
use common::timing::{cpu, cpu_async, median_ratio, medians};
use common::Fixture;

// ---------------------------------------------------------------------------
// The response channel
// ---------------------------------------------------------------------------

#[tokio::test]
async fn login_gives_one_answer_for_four_different_reasons() {
    let f = Fixture::new();
    let accounts = Accounts::new(f.store.clone(), f.clock.clone(), f.passwords.clone()).unwrap();
    accounts
        .register("ada@example.com", "the right password")
        .await
        .unwrap();

    // An account that only signs in through a provider: no password at all.
    let linking = brocanth_auth::linking::Linking::new(f.store.clone(), f.clock.clone());
    linking
        .sign_in(brocanth_auth::identity::ProviderIdentity {
            provider: "google".into(),
            subject: "g-1".into(),
            email: Some(brocanth_auth::identity::EmailAddress::parse("grace@example.com").unwrap()),
            email_verified: true,
            name: None,
            avatar_url: None,
            raw: serde_json::Value::Null,
        })
        .await
        .unwrap();

    let cases = [
        ("ada@example.com", "the wrong password"),
        ("nobody@example.com", "any password"),
        ("not an address at all", "any password"),
        ("grace@example.com", "any password"),
    ];
    for (email, password) in cases {
        let err = accounts.login(email, password).await.unwrap_err();
        assert!(
            matches!(err, AuthError::InvalidCredentials),
            "`{email}` answered {err:?}"
        );
        assert_eq!(err.to_string(), "invalid credentials");
    }

    // And the right password still works, and answers a proof as well as an
    // account.
    let ada = accounts
        .login("ada@example.com", "the right password")
        .await
        .expect("the real credentials");
    assert_eq!(
        ada.account().email.as_ref().unwrap().as_str(),
        "ada@example.com"
    );
    assert_eq!(ada.proof().kinds(), FactorSet::of([FactorKind::Password]));
}

#[tokio::test]
async fn registration_succeeds_whether_or_not_the_address_is_taken() {
    let f = Fixture::new();
    let accounts = Accounts::new(f.store.clone(), f.clock.clone(), f.passwords.clone()).unwrap();

    let first = accounts
        .register("ada@example.com", "a long enough password")
        .await
        .expect("a free address");
    assert!(matches!(first.notice, RegistrationNotice::Created { .. }));

    // The attacker tries the same address. Same `Ok`, same type, same shape.
    let second = accounts
        .register("ada@example.com", "a different password")
        .await
        .expect("a taken address must not fail");
    assert!(matches!(
        second.notice,
        RegistrationNotice::AlreadyRegistered { .. }
    ));

    // The second attempt created nothing and did not change the password.
    assert_eq!(f.store.account_count(), 1);
    let still = accounts
        .login("ada@example.com", "a long enough password")
        .await
        .expect("the original password still works");
    assert!(still.account().email.is_some());
}

#[tokio::test]
async fn a_reset_request_succeeds_for_an_address_nobody_has() {
    let f = Fixture::new();
    let accounts = Accounts::new(f.store.clone(), f.clock.clone(), f.passwords.clone()).unwrap();
    accounts
        .register("ada@example.com", "a long enough password")
        .await
        .unwrap();

    let known = accounts
        .request_password_reset("ada@example.com")
        .await
        .expect("known");
    let unknown = accounts
        .request_password_reset("nobody@example.com")
        .await
        .expect("unknown must also succeed");

    assert!(matches!(known.outcome, ResetOutcome::Issue { .. }));
    assert!(matches!(unknown.outcome, ResetOutcome::Nothing));
}

// ---------------------------------------------------------------------------
// The timing channel
// ---------------------------------------------------------------------------

#[tokio::test]
async fn login_takes_comparable_time_for_a_known_and_an_unknown_address() {
    let f = Fixture::with_measurable_cost();
    let accounts = Accounts::new(f.store.clone(), f.clock.clone(), f.passwords.clone()).unwrap();
    accounts
        .register("ada@example.com", "the right password")
        .await
        .unwrap();

    let mut pairs = Vec::new();
    for _ in 0..15 {
        let known = cpu_async(accounts.login("ada@example.com", "the wrong password")).await;
        let unknown = cpu_async(accounts.login("nobody@example.com", "the wrong password")).await;
        pairs.push((known, unknown));
    }

    let r = median_ratio(&pairs);
    let (k, u) = medians(&pairs);
    // Without the dummy hash this ratio is in the hundreds: the unknown path
    // would return as soon as the lookup missed.
    assert!(
        (0.5..=2.0).contains(&r),
        "a known address took {k:?} and an unknown one {u:?} of CPU (ratio {r:.2}); \
         the lookup miss is leaking through the clock"
    );
}

#[tokio::test]
async fn a_reset_request_takes_comparable_time_either_way() {
    let f = Fixture::new();
    let accounts = Accounts::new(f.store.clone(), f.clock.clone(), f.passwords.clone()).unwrap();
    accounts
        .register("ada@example.com", "a long enough password")
        .await
        .unwrap();

    let mut pairs = Vec::new();
    for _ in 0..41 {
        let known = cpu_async(accounts.request_password_reset("ada@example.com")).await;
        let unknown = cpu_async(accounts.request_password_reset("nobody@example.com")).await;
        pairs.push((known, unknown));
    }

    let r = median_ratio(&pairs);
    let (k, u) = medians(&pairs);
    // Both paths mint and store a token — the unknown one against the
    // sentinel — so they issue the same queries and cost the same.
    assert!(
        (0.25..=4.0).contains(&r),
        "a known address took {k:?} and an unknown one {u:?} of CPU (ratio {r:.2})"
    );
}

#[tokio::test]
async fn registration_takes_comparable_time_for_a_free_and_a_taken_address() {
    let f = Fixture::with_measurable_cost();
    let accounts = Accounts::new(f.store.clone(), f.clock.clone(), f.passwords.clone()).unwrap();
    accounts.register("taken@example.com", "pw").await.unwrap();

    let mut pairs = Vec::new();
    for i in 0..15 {
        let address = format!("free{i}@example.com");
        let free = cpu_async(accounts.register(&address, "pw")).await;
        let taken = cpu_async(accounts.register("taken@example.com", "pw")).await;
        pairs.push((free, taken));
    }

    let r = median_ratio(&pairs);
    let (fr, tk) = medians(&pairs);
    assert!(
        (0.5..=2.0).contains(&r),
        "a free address took {fr:?} and a taken one {tk:?} of CPU (ratio {r:.2}); \
         hashing after the lookup instead of before would show up here"
    );
}

// ---------------------------------------------------------------------------
// The hasher itself
// ---------------------------------------------------------------------------

#[test]
fn password_verification_does_not_depend_on_where_the_password_goes_wrong() {
    // argon2 computes the whole digest before comparing, and `password-hash`
    // compares the two digests with `subtle::ConstantTimeEq`. So a password
    // that is wrong in its first byte must cost the same as one that is wrong
    // in its last, and both the same as the correct one.
    let passwords = Passwords::new(PasswordCost::custom(32 * 1024, 1, 1).unwrap()).unwrap();
    let correct = "correct horse battery staple";
    let hash = passwords.hash(correct).unwrap();

    let mut wrong_first = Vec::new();
    let mut wrong_last = Vec::new();
    for _ in 0..15 {
        let right = cpu(|| assert!(passwords.verify(&hash, correct)));
        let first = cpu(|| assert!(!passwords.verify(&hash, "xorrect horse battery staple")));
        let last = cpu(|| assert!(!passwords.verify(&hash, "correct horse battery staplx")));
        wrong_first.push((first, right));
        wrong_last.push((last, right));
    }

    for (name, pairs) in [
        ("wrong in the first byte", wrong_first),
        ("wrong in the last byte", wrong_last),
    ] {
        let ratio = median_ratio(&pairs);
        let (d, r) = medians(&pairs);
        assert!(
            (0.5..=2.0).contains(&ratio),
            "a correct password took {r:?} and one {name} took {d:?} of CPU (ratio {ratio:.2})"
        );
    }
}

#[test]
fn verifying_against_no_hash_costs_the_same_as_verifying_against_one() {
    let passwords = Passwords::new(PasswordCost::custom(32 * 1024, 1, 1).unwrap()).unwrap();
    let hash = passwords.hash("a password").unwrap();

    let mut pairs = Vec::new();
    for _ in 0..15 {
        let with = cpu(|| assert!(!passwords.verify_or_dummy(Some(&hash), "the wrong one")));
        let without = cpu(|| assert!(!passwords.verify_or_dummy(None, "the wrong one")));
        pairs.push((with, without));
    }

    let r = median_ratio(&pairs);
    let (w, wo) = medians(&pairs);
    assert!(
        (0.5..=2.0).contains(&r),
        "an existing hash took {w:?} and a missing one {wo:?} of CPU (ratio {r:.2})"
    );
}
