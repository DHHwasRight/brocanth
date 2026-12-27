# brocanth-orgs

Organizations: an org with a slug, members with a role, invitations by
mail, and an org that always keeps an owner. Rows in the application's
Postgres.

```rust,ignore
let store: &OrgStore = ctx.provided().expect("dispatched");
let ada = store.create(&ada_account, "Acme Inc.").await?;        // ada is the owner
let issued = store.invite(&ada, "bob@example.com", "member").await?;
// mail `/account/invitations/{issued.token}` to bob, then, signed in as bob:
let bob = store.accept(&issued.token, &bob_account, "bob@example.com").await?;
// every page in the org starts here: the slug from the path, the account
// from the session; `None` for a stranger and for an unknown slug alike.
let member = store.membership("acme-inc", &bob_account).await?;
```

A `Member` is the answer of the extractor: the org, the account, the role
and its level (`Owner`, `Admin`, `Member`). Every change to an org's
members takes the acting `Member`, so it cannot name another org. A role
change or a removal that would leave an org with no owner is refused,
under a lock on the org's row.

Under row-level security, `store.as_identity(identity)` runs each call in
one transaction that assumes the identity first. The generated project
runs the store as the `orgs` role, the only one its policies let write.

A generated project gets it with `brocanth add orgs`
(`docs/modules/orgs.md`); the design is `docs/orgs.md`.
