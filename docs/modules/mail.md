# `mail`

send mail through SMTP, or to the log or a folder in development

The wizard calls it: *Send mail*.

| | |
|---|---|
| Categories | **Enhancer**, Routes |
| Wizard question | Behaviour |
| Default | off |
| Presets | none |
| Part of | nothing |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-mail` (features `smtp`, `serde`) |
| Without it | no mail; a password reset or a verification link cannot leave the server |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/mail.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | none |
| Provides | none |
| Requires | none |
| Uses | `JobQueue` (a job queue): `deliver_later` puts the message on the `mail` queue and a worker sends it; `PgPool` (a Postgres pool): a queued message waits in a Postgres table; the test that starts the application is left out |
| Adapts to | none |
| Contributes | `AgentsSection` `mail`: how a page sends mail, and never through `Smtp` itself |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | `preview_at` = `"/_dev/mail"`, mount, Machine: Where the mail preview answers, in development only. |
| Settings (run time) | `[mail]`: `transport`, `from`, `from_name`, `footer`, `folder`, `smtp_host`, `smtp_port`, `smtp_security`, `smtp_username`, `smtp_password` (secret) |
<!-- end generated: capabilities -->

## What it writes

Files:

- `src/plugins/mail/mod.rs`: the plugin, and the `Outbox` a page sends
  through. With `jobs`, also the `DeliverMail` job (its payload is the
  id of a pending message) and a worker for the `mail` queue. Its tests
  start the plugin with the default settings and with each transport and
  security, so a default that cannot start fails
  `cargo test`, not a deploy. Without `jobs`, a test also builds the whole
  application.
- `src/plugins/mail/layout.rs`: the layout around every mail. Yours to
  change: return your own `brocanth_mail::Layout` from `layout` and every
  mail changes with it.
- `src/plugins/mail/preview.rs`: the mail preview, in development only
  (below). Its test checks that no route is mounted outside development.

Slots:

- src/plugins/mod.rs (the builder chain)
- src/plugins/mod.rs: `pub mod mail;`
- src/plugins/mod.rs (the provider list): `mail crate::plugins::mail::MailPlugin`
- src/pages/mod.rs (the mounted routes): `crate::plugins::mail::preview::mount(routes, <preview_at>)`
- src/pages/mod.rs (the route table test): the three preview routes
- src/modules/mail.rs: `preview_at`, where the preview answers (`/_dev/mail`)
- config/<env>.toml: `[mail]`
- .gitignore: `/tmp/mail`
- AGENTS.md: `## Mail`

A page sends like this:

```rust
let outbox = ctx.provided::<crate::plugins::mail::Outbox, _>().expect("dispatched");
let message = outbox
    // `From` is `[mail] from`; the text goes inside the layout, and the
    // HTML part is made from it.
    .letter(&brocanth_mail::Letter::new("Welcome", "Hello"))
    .to(brocanth_mail::Address::parse("person@example.test")?)
    .build()?;
outbox.deliver_later(message).await?;
```

`outbox.message()` still builds a message with no layout.

## Preview

In development, `GET /_dev/mail` lists:

- each mail the application can send. A module that sends mail adds a
  sample to `brocanth_mail::Samples` in its `before_start`, with the
  function its page calls and made-up data. The account screens add
  theirs: confirm the address, an address already taken, reset, and with
  their modules the locked account, the sign-in code and the new network.
- each mail sent since the server started, the newest first, up to 50.

`/_dev/mail/sample/<key>` and `/_dev/mail/sent/<id>` show one mail: the
subject, the addresses, the text and the HTML parts side by side, and the
header block.

`deliver_later` with `jobs` keeps the message in a pending store, puts
its id on the `mail` queue and returns. Without `jobs` it sends at once.
The page is the same in both shapes.

## Settings

Section `[mail]`. Environment variable: `$<APP>_MAIL__<KEY>`. Flag: `--mail.<key>`. Rename or hide a flag in `src/modules/mail.rs`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `transport` | text | `"log"` | `--mail.transport` | Where mail goes: `smtp`, `log` or `folder`. |
| `from` | text | `"no-reply@example.com"` | `--mail.from` | The address every message comes from. |
| `from_name` | text | the project title | `--mail.from_name` | The name shown beside that address. |
| `footer` | text | `"Sent by <title>."` | `--mail.footer` | The line under every mail, in both parts. Empty for none. |
| `folder` | text | `"tmp/mail"` | `--mail.folder` | Where `folder` writes its .eml files. |
| `smtp_host` | text | `"localhost"` | `--mail.smtp_host` | The SMTP relay. |
| `smtp_port` | integer | `587` | `--mail.smtp_port` | The relay's port. |
| `smtp_security` | text | `"starttls"` | `--mail.smtp_security` | `tls`, `starttls`, or `plain` for a local catcher only. |
| `smtp_username` | text | `""` | `--mail.smtp_username` | The relay's user name. Empty for none. |
| `smtp_password` | text, secret | `""` | none | The relay's password. Empty for none. |
| `worker` | bool | `true` (only with `jobs`) | `--mail.worker` | Run the worker that sends queued mail in this process. |

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done mail@<revision>`. This module writes revision 2; revision 1 covers a project from before revisions.

- **Revision 2**: every mail gets the project layout and a /_dev/mail preview.
<!-- end generated: upgrading -->

## Decisions

- **The default transport is `log`, and only `smtp` delivers.** A
  development file copied to production then sends nothing to real
  people, and the start warns. A mail that reached a customer from a
  laptop cannot be called back.
- **The SMTP password is a secret.** It has no flag, because every user on
  the host can read a process's arguments.
- **With `jobs`, mail has a queue and a worker of its own.** The jobs
  module owns its job registry in its own file, and a module cannot write
  into another module's file. So the jobs plugin publishes its `Queue` in
  the services, and the mail plugin starts a second worker on the `mail`
  queue. A slow relay then holds up no other job.
- **A queued job carries an id, not the message.** A message can hold a
  secret: the password reset link carries its token. A job payload waits
  in the jobs table while the job waits and retries, the jobs tab shows
  it, and a backup keeps it. So `deliver_later` writes the message to a
  `Pending` store (`brocanth_mail::pending`) and enqueues its random id.
  Each attempt reads the row again, so a retry still sends. The worker
  deletes the row after the send and after the last attempt, and every
  row expires after one hour (`DEFAULT_TTL`), so a lost job leaves no
  link behind for longer. The five attempts of the default backoff take
  less than three minutes. With a database the store is the
  `brocanth_mail_pending` table (`PgPending`, created on first use), so a
  queued message survives a restart as its job does. With a queue in
  memory the store is in memory too (`MemoryPending`).
  Rejected: rendering from a template name in the worker. The message is
  free text that a page builds, and the reset token exists only as a hash
  after the request; the worker cannot build the link again. Also
  rejected: keeping the message in the payload and deleting it after the
  last attempt. The link would still wait in the jobs table for every
  retry, with no bound.
- **The preview is part of the `mail` module, not a module of its own.**
  It needs the outbox's transport to capture what is sent, and the
  outbox is the mail plugin's. A separate module would have to reach into
  that file. So it is three routes in `src/plugins/mail/preview.rs`.
- **The preview is development only, twice over.** A sent mail holds a
  reset link or a sign-in code. `mount` adds no route unless
  `$<APP>_ENV` is `development`, and the plugin builds the capture and the
  sample list only then, so a route mounted by mistake answers 404. The
  standalone backoffice binary runs none of the application's plugins and
  answers 404 outside the admin's mount, and the preview is no admin tab,
  so the backoffice cannot reach it.
- **The preview answers at `/_dev/mail`.** No other development route
  existed to follow. The `_` keeps it apart from a page's path, and
  `preview_at` in `src/modules/mail.rs` moves it. Its role is `Machine`:
  it is not a page for visitors and not the backoffice. `i18n` puts no
  language in front of it. `Backoffice` was rejected: the preview is not
  staff-only, and a reader of that role may treat it as the admin.
- **The sent list is in memory, for this process.** `Capture` wraps the
  transport and keeps the last 50 messages that the transport took. A
  restart forgets them; the `folder` transport keeps each one on disk.
  With `jobs`, the worker sends through the same capture, so a queued
  mail shows once it is sent.
- **Samples are added at run time, through the services.** The mail
  plugin publishes `Samples` in `before_start`, and a module that sends
  mail (it runs after `mail`) adds to it. Rejected: a new build-time slot.
  It would need a change to the CLI for each new kind of contribution,
  and the sample must call the same function as the page, which lives in
  the module's own file anyway.
- **The HTML part is in a sandboxed `<iframe srcdoc>`.** The mail's markup
  runs no script and reads no cookie of the application. The page sends
  its own `Content-Security-Policy`, which loads nothing from outside.
- **One layout per project, in a file the developer owns.**
  `brocanth_mail::Standard` writes the sender's name above and `[mail]
  footer` below, in both parts. `layout.rs` returns it; a project that
  wants its own markup implements `brocanth_mail::Layout` there.
- **The HTML part is made from the text, with inline styles in tables.**
  Many mail clients drop a `<style>` block and every linked stylesheet,
  and some keep only tables. So the layout writes a `style` attribute on
  each element and no class, no external CSS, no image and no script. The
  text is escaped, a blank line starts a paragraph, and each URL becomes
  a link. A page that wants its own markup gives it with `Letter::html`;
  the layout still wraps it.
- **The unsubscribe link is a slot, empty by default.** A reset link or a
  sign-in code must reach the person whatever they chose, so the auth
  mails give none. A newsletter gives one with `Letter::unsubscribe`, and
  the layout shows it in both parts. There is no `List-Unsubscribe`
  header yet: `Message` takes no custom header.
- **`deliver_later` exists without `jobs`, and sends at once.** Adding
  `jobs` later moves the send off the request with no change to a page.

## Read more

- [brocanth-mail](../../crates/brocanth-mail/README.md)
- Source: [`crates/brocanth-mail/src/scaffold.rs`](../../crates/brocanth-mail/src/scaffold.rs)
