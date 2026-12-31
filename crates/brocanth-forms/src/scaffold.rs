//! `forms` -- what `brocanth create` writes when somebody asks for forms
//! drawn from the struct they read (`docs/form-builder.md`, phase 2).
//!
//! What a project gets:
//!
//! - `ctx.form::<T>()`: the body read through the `input` entrance's form
//!   path (dotted names as paths), the chrome (`_method`, the CSRF field,
//!   any `_` name) removed, the struct parsed by zod, and the value, the
//!   form to draw again, or the form with a row added or removed
//!   (`Submitted::Good`, `Refused`, `Changed`). An unreadable body is a
//!   400, 413 or 415 through `?`.
//! - `ctx.form_input()` and `ctx.refused_after::<T>(errors)`: the raw input
//!   and the form again after a write refused (FB22).
//! - `ctx.form_locked::<T>(&lock)`: the same read under a `Lock` (FB32).
//! - `impl brocanth_forms::Chrome for Ctx`: `T::blank_in(ctx)` and
//!   `T::edit_in(ctx, &value)` carry the request's CSRF field when the
//!   project has `middleware-csrf`.
//! - `/forms/signup`, `/forms/profile` and `/forms/order`, example pages
//!   with their own tests: a form, a form with locked fields, and a form
//!   with a nested struct and rows;
//! - with `model`, the `model` feature of `brocanth-forms`:
//!   `#[form(model = Entity)]`;
//! - with `i18n`, `form_text` and `form_number` on the `Chrome` impl: a
//!   form's words from the `[forms]` keys the `i18n` module writes into
//!   the catalogs, in the request's locale (FB71);
//! - the rules an agent must follow, in `AGENTS.md`.
//!
//! No plugin and no setting: a form needs nothing started at boot. It
//! needs `input` (the entrance reads the body) and `rsx` (the components
//! and the page are rsx).
//!
//! The model form has no generated example page (FB50): the `model`
//! module writes no table, and a generated project's page tests run with
//! no database. `crates/brocanth-forms/tests/model.rs` is the worked
//! example, over a real table under a policy.
//!
//! Compiled only under the `scaffold` feature, which is off.

use brocanth_scaffold::{
    AgentsSection, Category, Contribution, Dep, Manifest, Module, Project, Scaffold, Slot, Upgrade,
};

/// Typed forms, as a choice on the `brocanth create` menu.
pub struct Forms;

impl Module for Forms {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "forms",
            "forms drawn from the struct they read: the markup, the 422 re-render with what was typed, the test",
        )
        // 2: `ctx.form_locked`, the `/forms/profile` example, and the
        // `model` feature with `model`.
        // 3: nested structs and rows: `ctx.form` reads dotted names,
        // `Submitted::Changed`, the `/forms/order` example.
        // 4: `ctx.refused_after` takes a model rule's message too
        // (`model::messages`); with `i18n`, the `Chrome` impl answers
        // `form_text` and `form_number` from the catalogs, and the examples
        // test a French page (docs/form-builder.md §16).
        .revision(4)
        .upgrade(Upgrade::to(
            2,
            "`ctx.form_locked::<T>(&lock)` reads a form whose locked fields come from the row; `/forms/profile` is its example; with `model`, `#[form(model = Entity)]`",
        ))
        .upgrade(Upgrade::to(
            3,
            "nested structs (`#[nested]`) and rows (`#[form(rows)]`): `ctx.form` reads dotted names (`lines.0.qty`), and `Submitted` is `brocanth_forms::Submitted` with a third arm: add `Submitted::Changed(form) => page(ctx, &form, 200)` to each `match ctx.form::<T>()?` and `ctx.form_locked`; `/forms/order` is the example",
        ))
        .upgrade(Upgrade::to(
            4,
            "a form's labels and messages follow the request's locale with `i18n`; `ctx.refused_after` takes a model rule's message, which `brocanth_forms::model::messages` gives",
        )
        .manual(
            "in `src/pages/mod.rs`, change the `errors` parameter of `Ctx::refused_after` to `impl IntoIterator<Item = (&'a str, impl Into<brocanth_forms::message::Said<'a>>)>`, as a new project writes it",
            "a model's own messages come back translated through `brocanth_forms::model::messages`; `pairs` still works, in English",
        )
        .manual(
            "copy `form_text` and `form_number` of `impl brocanth_forms::Chrome for Ctx` in a new project's `src/pages/mod.rs` into yours",
            "they read the `[forms]` keys the `i18n` module writes into the catalogs; without them every form stays English",
        )
        .only_with("i18n"))
        .contributes::<AgentsSection>(
            Contribution::new("forms", "how a page draws and reads a form"),
            true,
        )
        .category(Category::Renderer)
        .category(Category::Enhancer)
        // `/forms/signup`, `/forms/profile` and `/forms/order`, the
        // example pages.
        .category(Category::Routes)
        .needs(
            "input",
            "`ctx.form` reads the body through the entrance `input` writes",
        )
        .needs(
            "rsx",
            "the shipped components and the example page are rsx templates",
        )
        .adapts_to(
            "middleware-csrf",
            "every form the request draws carries the CSRF field, and the example's tests check the 403 without it",
        )
        .adapts_to(
            "meta",
            "a refused page's title starts with `Error: `",
        )
        .adapts_to(
            "i18n-routing",
            "the examples' tests open their pages under the locale segment",
        )
        .adapts_to(
            "model",
            "`brocanth-forms` gets its `model` feature: `#[form(model = Entity)]` writes `from_model` and `apply`, and AGENTS.md says how to use them",
        )
        .adapts_to(
            "i18n",
            "a form's labels, messages, summary, row buttons and `Error: ` title come from the `[forms]` keys of the catalogs in the request's locale, and the examples' tests check French pages",
        )
        .asked_in(
            "doors",
            "Forms drawn from the struct they read, with the 422 re-render",
        )
        .krate(
            Dep::brocanth("brocanth-forms")
                .feature_with("model", "model")
                .note("one struct gives the parse, the markup, the 422 re-render and the test"),
        )
        .krate(
            Dep::brocanth("brocanth-test")
                .for_dev()
                .note("the page tests read the HTML by element"),
        )
        .absent(
            "brocanth-forms",
            "no form builder; a page writes each `<label>`, `<input>` and error by hand",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let csrf = if project.has("middleware-csrf") {
            CSRF_FROM_HOOK
        } else {
            CSRF_NONE
        };
        let words = if project.has("i18n") { WORDS } else { "" };
        s.at(Slot::PagesItems)
            .block(ITEMS.replace("@CSRF@", csrf).replace("@WORDS@\n", words));
        s.file("src/pages/forms/signup.rs", page(project));
        s.file("src/pages/forms/signup.rsx", SIGNUP_RSX);
        s.at(Slot::PagesRoutes).line("/forms/signup");
        s.file("src/pages/forms/profile.rs", profile(project));
        s.file("src/pages/forms/profile.rsx", PROFILE_RSX);
        s.at(Slot::PagesRoutes).line("/forms/profile");
        s.file("src/pages/forms/order.rs", order(project));
        s.file("src/pages/forms/order.rsx", ORDER_RSX);
        s.at(Slot::PagesRoutes).line("/forms/order");
        let mut agents = AGENTS.to_string();
        if project.has("model") {
            agents.push_str(AGENTS_MODEL);
        }
        if project.has("i18n") {
            agents.push_str(AGENTS_I18N);
        }
        s.at(Slot::AgentsSections).block(agents);
    }
}

/// What `forms` adds to `src/pages/mod.rs`.
const ITEMS: &str = r##"
// -- forms -----------------------------------------------------------------
//
// Written because this project chose `forms`. A form is a struct that
// derives `zod::Entry` and `brocanth_forms::Form`: one struct gives the
// parse, the rules, the markup and the re-render. `src/pages/forms/signup.rs`
// is the example.

/// What `ctx.form::<T>()` found in the body: `Good(value)`, write and
/// answer 303; `Refused(form)`, draw it again with 422; `Changed(form)`,
/// an add or remove button of a rows field, draw it again with 200.
pub use brocanth_forms::Submitted;

/// The chrome a form takes from the request, so `T::blank_in(ctx)`,
/// `T::edit_in(ctx, &value)` and `ctx.form::<T>()` draw the CSRF field
/// and a page never types it.
impl brocanth_forms::Chrome for Ctx {
    fn form_csrf(&self) -> Option<(String, String)> {
@CSRF@
    }
@WORDS@
}

#[allow(dead_code)]
impl Ctx {
    /// Read the body into the form struct `T`: the value, or the form to
    /// draw again.
    ///
    /// A name that starts with `_` is the form's chrome (`_method`, the
    /// CSRF field) and never reaches zod. Any other name `T` does not
    /// declare is dropped, or refused in the summary when `T` is
    /// `#[entry(strict)]`. A dotted name (`address.city`, `lines.0.qty`)
    /// is a nested field or a row. A body nobody can read is a 400, 413 or
    /// 415 through `?`.
    ///
    /// ```ignore
    /// match ctx.form::<Signup>()? {
    ///     Submitted::Good(signup) => { /* write */ Ok(Response::empty(303).with_header("location", "/")) }
    ///     Submitted::Refused(form) => page(ctx, &form, 422),
    ///     Submitted::Changed(form) => page(ctx, &form, 200),
    /// }
    /// ```
    pub fn form<T: brocanth_forms::Form>(&self) -> Result<Submitted<T>, Error> {
        Ok(brocanth_forms::submitted_in::<T>(self, self.form_input()?))
    }

    /// [`Ctx::form`] under a lock (FB32): the fields the lock locks have no
    /// control, so they are read from the lock's current value and never
    /// from the body. A body that names one is refused: the form comes back
    /// with what was typed, and the field says it can no longer be changed.
    /// `src/pages/forms/profile.rs` is the example.
    ///
    /// The lock hides a control. The write still checks the policy's mask
    /// against the columns it changes.
    pub fn form_locked<T: brocanth_forms::Form>(
        &self,
        lock: &brocanth_forms::Lock<T>,
    ) -> Result<Submitted<T>, Error> {
        Ok(brocanth_forms::submitted_locked_in::<T>(
            self,
            self.form_input()?,
            lock,
        ))
    }

    /// The body as it arrived, before any rule: the raw text a refused
    /// form draws again, with its dotted names read as paths
    /// (`address.city`, `lines.0.qty`). A name no form draws is a 400; a
    /// body over the entrance's caps (1000 fields, an index of 1000, 8
    /// steps) is a 413.
    pub fn form_input(&self) -> Result<zod::Input, Error> {
        self.entrance()
            .form_input()
            .map_err(|why| Error::new(why.status(), why.to_string()))
    }

    /// The form again after the write refused a value every rule passed:
    /// a handle already taken, a row that vanished. `errors` is
    /// `(field, message)`, the message as words or a model rule's
    /// (`brocanth_forms::model::messages`); a name the form does not draw
    /// goes to the summary. It draws the raw input, not the parsed value:
    /// a parse reads ` 013` as `13`, and the person typed ` 013`.
    pub fn refused_after<'a, T: brocanth_forms::Form>(
        &self,
        errors: impl IntoIterator<Item = (&'a str, impl Into<brocanth_forms::message::Said<'a>>)>,
    ) -> Result<brocanth_forms::FormView<T>, Error> {
        let input = self.form_input()?;
        Ok(brocanth_forms::refused_after_in(self, &input, errors))
    }
}
"##;

/// With `middleware-csrf`: the token the hook put on the request.
const CSRF_FROM_HOOK: &str = "        self.hooked::<brocanth_middleware::CsrfToken>()
            .map(|token| (token.field.clone(), token.masked()))";

/// Without it: no token to carry.
const CSRF_NONE: &str = "        // No `middleware-csrf` in this project: no token to carry.
        None";

/// With `i18n`: a form's words from the catalogs, in the request's
/// locale. The `[forms]` keys are the `i18n` module's to write (one
/// writer per catalog file); `brocanth_forms::message` lists them.
const WORDS: &str = r#"
    /// A word with no number, by its key: a label, the summary's heading,
    /// a message. A key the catalogs lack keeps the English text, or the
    /// struct's own literal.
    fn form_text(&self, key: &str) -> Option<String> {
        use brocanth_i18n::Locales as _;
        crate::plugins::i18n::locale(self).message(key)
    }

    /// A message that takes the rule's limit: never the value, never what
    /// was found. Each key is a function the compiler checks against
    /// `locales/en.toml`.
    fn form_number(&self, key: &str, number: i64) -> Option<String> {
        use crate::plugins::i18n::t::forms::error as e;
        let locale = crate::plugins::i18n::locale(self);
        // A plural counts characters or choices: never below zero.
        let count = u64::try_from(number).ok();
        Some(match key {
            "forms.error.too_small.text" => e::too_small::text(locale, count?),
            "forms.error.too_small.list" => e::too_small::list(locale, count?),
            "forms.error.too_small.number" => e::too_small::number(locale, number),
            "forms.error.too_big.text" => e::too_big::text(locale, count?),
            "forms.error.too_big.list" => e::too_big::list(locale, count?),
            "forms.error.too_big.number" => e::too_big::number(locale, number),
            "forms.error.not_multiple" => e::not_multiple(locale, number),
            "forms.error.too_short" => e::too_short(locale, count?),
            "forms.error.too_long" => e::too_long(locale, count?),
            "forms.error.wrong_length" => e::wrong_length(locale, count?),
            _ => return None,
        })
    }
"#;

fn page(project: &Project) -> String {
    let title = if project.has("meta") {
        // The title is the first thing a screen reader reads on a page that
        // loads whole (GOV.UK).
        "    ctx.meta().title(form.view().title(\"Sign up\"));\n"
    } else {
        ""
    };
    let (path, home) = paths(project, "/forms/signup");
    let mut tests = String::new();
    if project.has("middleware-csrf") {
        tests.push_str(CSRF_TEST);
    }
    if project.has("meta") {
        tests.push_str(META_TEST);
    }
    if project.has("i18n") {
        tests.push_str(FRENCH_TEST);
        if project.has("meta") {
            tests.push_str(FRENCH_META_TEST);
        }
    }
    tests.push_str("}\n");
    let (french, query) = french(project, "/forms/signup");
    format!("{PAGE}{tests}")
        .replace("@TITLE@\n", title)
        .replace("@PATH@", &path)
        .replace("@HOME@", home)
        .replace("@FRENCH@", &french)
        .replace("@QUERY@", query)
}

/// Where an example's tests open its French page: under the `fr` segment
/// with `i18n-routing`, else the same path with `?locale=fr`, which the
/// i18n hook keeps in a cookie for the post.
fn french(project: &Project, page: &str) -> (String, &'static str) {
    if project.has("i18n-routing") {
        (format!("/fr{page}"), "")
    } else {
        (page.to_string(), "locale=fr")
    }
}

/// The path an example's tests open, and where its good form lands.
///
/// With `i18n-routing` the tests open the page under the default locale's
/// segment, and the i18n plugin rewrites the page's bare `location: /` to
/// that locale's root (`/en`): the browser lands there without the extra
/// locale redirect. The page itself writes `/` either way.
fn paths(project: &Project, page: &str) -> (String, &'static str) {
    if project.has("i18n-routing") {
        (format!("/en{page}"), "/en")
    } else {
        (page.to_string(), "/")
    }
}

/// `src/pages/forms/profile.rs`: the lock's example.
fn profile(project: &Project) -> String {
    let title = if project.has("meta") {
        "    ctx.meta().title(form.view().title(\"Your profile\"));\n"
    } else {
        ""
    };
    let (path, home) = paths(project, "/forms/profile");
    let (french, query) = french(project, "/forms/profile");
    let tests = if project.has("i18n") {
        PROFILE_FRENCH_TEST
    } else {
        ""
    };
    PROFILE
        .replace("@TITLE@\n", title)
        .replace("@FRENCH_TEST@\n", tests)
        .replace("@PATH@", &path)
        .replace("@HOME@", home)
        .replace("@FRENCH@", &french)
        .replace("@QUERY@", query)
}

const PROFILE: &str = r##"//! `/forms/profile` -- the example of a form with locked fields (FB32).
//! Written by the `forms` module: copy it for the next edit page, and
//! delete it when the project has its own. It writes nothing: a good form
//! redirects to `/`.
//!
//! A locked field is drawn as an `<output>` with its value and no name, so
//! it posts nothing. `ctx.form_locked` reads it from the lock's current
//! value, never from the body, and refuses a body that names it.
//!
//! Here the lock is a function and the row is a constant. In a project
//! with `policy` and `model`, the lock is the policy's write mask and the
//! row is the stored one, through a model form:
//!
//! ```ignore
//! let current = ProfileForm::from_model(&row);          // #[form(model = profile::Entity)]
//! let lock = Lock::new(&policy.writable(&who), &current)
//!     .readable(&policy.readable(&who));                // unreadable: not drawn at all
//! ```
//!
//! The lock is not the enforcement. It hides a control; the write still
//! checks the mask against the columns it changes.

use brocanth_forms::{Form as _, FormView, Lock};

use crate::pages::{html, views, Ctx, Error, IntoResponse, Response, Submitted};

/// The form. The handle and the badge are locked below.
#[derive(zod::Entry, brocanth_forms::Form, Debug)]
#[form(submit = "Save the profile")]
pub struct Profile {
    #[text(min = 3, max = 16, slug)]
    #[label("Handle")]
    pub handle: String,
    #[text(min = 1, max = 80)]
    #[label("Display name")]
    #[form(autocomplete = "name")]
    pub display_name: String,
    #[label("Verified")]
    pub verified: bool,
}

/// The profile as stored. A real page reads the row.
fn stored() -> Profile {
    Profile {
        handle: "ada-lovelace".into(),
        display_name: "Ada".into(),
        verified: true,
    }
}

/// What the person may change: the display name. The handle is fixed
/// after signup, and only staff verify a profile. The function gets each
/// field's name in the struct (a model form's column).
fn lock(current: &Profile) -> Lock<Profile> {
    Lock::from_fn(|column| column == "display_name", current)
}

/// GET: the stored profile, the locked fields drawn as values.
pub fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let current = stored();
    let form = Profile::edit_in(ctx, &current).lock(&lock(&current));
    page(ctx, &form, 200)
}

/// POST: write the open fields and redirect, or the same page with 422.
pub fn handle_post(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let lock = lock(&stored());
    match ctx.form_locked::<Profile>(&lock)? {
        Submitted::Good(_profile) => {
            // `_profile.handle` and `_profile.verified` hold the stored
            // values, never the body's. A model form writes with
            // `_profile.apply(&mut active, &lock)`, which skips them.
            Ok(Response::empty(303).with_header("location", "/"))
        }
        Submitted::Refused(form) => page(ctx, &form, 422),
        // A form with rows: an add or remove button. This one has none.
        Submitted::Changed(form) => page(ctx, &form, 200),
    }
}

/// The page, for the first render and the re-render alike.
fn page(ctx: &mut Ctx, form: &FormView<Profile>, status: u16) -> Result<Response, Error> {
@TITLE@
    let mut response = html!(ctx, views::forms::profile::ProfilePage { form })?;
    response.status = status;
    Ok(response)
}

/// The page, through the application, with its own form.
#[cfg(test)]
mod tests {
    use brocanth::routing::Verb;
    use brocanth_server::{Body, Request, Response};
    use brocanth_test::{Form, Html, TestRequest};

    const PATH: &str = "@PATH@";
    /// Where a good form lands: the page writes `/`, the root of the
    /// request's locale when the project routes by locale.
    const HOME: &str = "@HOME@";
    const SUBMIT: &str = "Save the profile";

    /// One application and its cookies, as in `signup.rs`.
    struct Browser {
        app: crate::app::App,
        jar: Vec<(String, String)>,
    }

    impl Browser {
        fn new() -> Self {
            Self {
                app: crate::app::build().expect("the application builds"),
                jar: Vec::new(),
            }
        }

        async fn send(&mut self, mut request: Request) -> (Response, Html) {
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
                if let Some((key, value)) = pair.split_once('=') {
                    self.jar.retain(|(k, _)| k != key);
                    self.jar.push((key.to_string(), value.to_string()));
                }
            }
            let page = match &response.body {
                Body::Bytes(bytes) => Html::new(String::from_utf8_lossy(bytes).into_owned()),
                Body::Stream(_) => panic!("a page, not a stream"),
            };
            (response, page)
        }

        /// The page, as the GET draws it.
        async fn open(&mut self) -> Html {
            let (answer, page) = self.send(Request::new(Verb::Get, PATH)).await;
            assert_eq!(answer.status, 200);
            page
        }

        /// The page's form with these pairs added, sent as a browser would.
        async fn post(&mut self, page: &Html, add: &[(&str, &str)]) -> (Response, Html) {
            let mut pairs = Form::from_page(page, PATH, SUBMIT).values();
            for (name, value) in add {
                pairs.retain(|(n, _)| n != name);
                pairs.push((name.to_string(), value.to_string()));
            }
            let pairs: Vec<(&str, &str)> = pairs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let sent = TestRequest::post(PATH).form(&pairs);
            let mut request = Request::new(sent.verb(), sent.target());
            for (name, value) in sent.headers() {
                request = request.with_header(name, value);
            }
            request.body = sent.body_bytes().to_vec().into();
            self.send(request).await
        }
    }

    /// What each `<output>` shows: the locked fields.
    fn outputs(page: &Html) -> Vec<String> {
        page.tags("output").iter().map(|o| o.text()).collect()
    }

    #[tokio::test]
    async fn a_locked_field_shows_its_value_and_posts_nothing() {
        let mut browser = Browser::new();
        let page = browser.open().await;
        assert_eq!(outputs(&page), ["ada-lovelace", "Yes"]);
        assert!(page.field("handle").is_none(), "no control");
        let names: Vec<String> = Form::from_page(&page, PATH, SUBMIT)
            .values()
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| !name.starts_with('_'))
            .collect();
        assert_eq!(names, ["display_name"]);
    }

    #[tokio::test]
    async fn a_good_form_redirects() {
        let mut browser = Browser::new();
        let page = browser.open().await;
        let (answer, _) = browser
            .post(&page, &[("display_name", "Ada Lovelace")])
            .await;
        assert_eq!(answer.status, 303);
        assert_eq!(answer.header("location"), Some(HOME));
    }

    #[tokio::test]
    async fn a_locked_name_in_the_body_is_a_422_that_keeps_the_input() {
        let mut browser = Browser::new();
        let page = browser.open().await;
        // The mask changed after the GET, or the body is forged.
        let (answer, again) = browser
            .post(&page, &[("display_name", "Ada L."), ("handle", "grace")])
            .await;
        assert_eq!(answer.status, 422, "not a 403: {}", again.source());
        let form = Form::from_page(&again, PATH, SUBMIT);
        assert_eq!(form.value("display_name").as_deref(), Some("Ada L."));
        assert_eq!(outputs(&again)[0], "ada-lovelace", "the stored handle");
        // The posted handle is drawn nowhere in the form: not as a value,
        // not in an output. (Other text on the page may say "grace".)
        assert!(form.values().iter().all(|(_, value)| value != "grace"));
        assert!(outputs(&again).iter().all(|text| text != "grace"));
        assert!(
            again.source().contains("Handle: Can no longer be changed"),
            "{}",
            again.source()
        );
    }
@FRENCH_TEST@
}
"##;

/// With `i18n`: the lock's words in French.
const PROFILE_FRENCH_TEST: &str = r##"
    /// The French page: the locked box says `Oui`, and a locked name in
    /// the body is refused in French.
    #[tokio::test]
    async fn a_french_page_says_the_lock_in_french() {
        const FRENCH: &str = "@FRENCH@";
        let mut browser = Browser::new();
        let mut request = Request::new(Verb::Get, FRENCH);
        request.query = "@QUERY@".to_string();
        let (answer, page) = browser.send(request).await;
        assert_eq!(answer.status, 200);
        assert_eq!(outputs(&page), ["ada-lovelace", "Oui"]);
        let pairs = [("display_name", "Ada L."), ("handle", "grace")];
        let mut values = Form::from_page(&page, FRENCH, "Enregistrer le profil").values();
        for (name, value) in pairs {
            values.retain(|(n, _)| n != name);
            values.push((name.to_string(), value.to_string()));
        }
        let values: Vec<(&str, &str)> = values
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let sent = TestRequest::post(FRENCH).form(&values);
        let mut request = Request::new(sent.verb(), sent.target());
        for (name, value) in sent.headers() {
            request = request.with_header(name, value);
        }
        request.body = sent.body_bytes().to_vec().into();
        let (answer, again) = browser.send(request).await;
        assert_eq!(answer.status, 422);
        let source = again.source();
        assert!(
            source.contains("Pseudo : Ne peut plus être modifié"),
            "{source}"
        );
    }
"##;

/// `src/pages/forms/order.rs`: the example of a nested struct and rows.
fn order(project: &Project) -> String {
    let title = if project.has("meta") {
        "    ctx.meta().title(form.view().title(\"Your order\"));\n"
    } else {
        ""
    };
    let (path, home) = paths(project, "/forms/order");
    let (french, query) = french(project, "/forms/order");
    let tests = if project.has("i18n") {
        ORDER_FRENCH_TEST
    } else {
        ""
    };
    ORDER
        .replace("@TITLE@\n", title)
        .replace("@FRENCH_TEST@\n", tests)
        .replace("@PATH@", &path)
        .replace("@HOME@", home)
        .replace("@FRENCH@", &french)
        .replace("@QUERY@", query)
}

const ORDER: &str = r##"//! `/forms/order` -- the example of a nested struct and repeated rows
//! (phase 3). Written by the `forms` module: copy it for the next form
//! with rows, and delete it when the project has its own. It writes
//! nothing: a good order redirects to `/`.
//!
//! A nested field is named by its path (`address.city`) and a row by its
//! index (`lines.0.qty`). "Add line" and "Remove line 2" are submit
//! buttons: the server adds or removes the row and draws the page again
//! with 200 (`Submitted::Changed`); no script is needed. A row nobody
//! filled is dropped before the rules run, and the later rows move up
//! with their text and their messages.

use brocanth_forms::{Form as _, FormView};

use crate::pages::{html, views, Ctx, Error, IntoResponse, Response, Submitted};

/// Where the order goes: drawn as a `<fieldset>` of its fields.
#[derive(zod::Entry, brocanth_forms::Form, Debug)]
pub struct Address {
    #[text(min = 1, max = 80)]
    #[label("Street")]
    #[form(autocomplete = "street-address")]
    pub street: String,
    #[text(min = 1, max = 40)]
    #[label("City")]
    #[form(autocomplete = "address-level2")]
    pub city: String,
}

/// One line of the order: one row.
#[derive(zod::Entry, brocanth_forms::Form, Debug)]
pub struct Line {
    #[text(min = 1, max = 40)]
    #[label("Product")]
    pub product: String,
    #[int(min = 1, max = 99)]
    #[label("Quantity")]
    pub qty: i64,
}

/// The form: a name, a nested address, and one to five lines.
#[derive(zod::Entry, brocanth_forms::Form, Debug)]
#[form(submit = "Place the order")]
pub struct Order {
    #[text(min = 1, max = 80)]
    #[label("Name")]
    #[form(autocomplete = "name")]
    pub name: String,
    /// `#[nested]`: both derives read it.
    #[nested]
    #[label("Delivery address")]
    pub address: Address,
    /// The count is zod's rule: past 5 is a 422, and "Add line" is not
    /// drawn at 5. One blank row is drawn after the rows (`extra`).
    #[list(min = 1, max = 5)]
    #[label("Lines")]
    #[form(rows, extra = 1, row = "Line")]
    pub lines: Vec<Line>,
}

/// GET: the blank order, with one blank line.
pub fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let form = Order::blank_in(ctx);
    page(ctx, &form, 200)
}

/// POST: write and redirect; the same page with 422 when a rule failed;
/// the same page with 200 when a line was added or removed.
pub fn handle_post(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    match ctx.form::<Order>()? {
        Submitted::Good(_order) => {
            // Write `_order` here: `_order.lines` holds the filled rows
            // only, in the order they were drawn.
            Ok(Response::empty(303).with_header("location", "/"))
        }
        Submitted::Refused(form) => page(ctx, &form, 422),
        Submitted::Changed(form) => page(ctx, &form, 200),
    }
}

/// The page, for the first render and every render after.
fn page(ctx: &mut Ctx, form: &FormView<Order>, status: u16) -> Result<Response, Error> {
@TITLE@
    let mut response = html!(ctx, views::forms::order::OrderPage { form })?;
    response.status = status;
    Ok(response)
}

/// The page, through the application, with its own form and its own
/// buttons: the add and remove buttons are pressed as a person presses
/// them (`submit_with`).
#[cfg(test)]
mod tests {
    use brocanth::routing::Verb;
    use brocanth_server::{Body, Request, Response};
    use brocanth_test::{Form, Html, TestRequest};

    const PATH: &str = "@PATH@";
    /// Where a good form lands: the page writes `/`, the root of the
    /// request's locale when the project routes by locale.
    const HOME: &str = "@HOME@";
    const SUBMIT: &str = "Place the order";

    /// One application and its cookies, as in `signup.rs`.
    struct Browser {
        app: crate::app::App,
        jar: Vec<(String, String)>,
    }

    impl Browser {
        fn new() -> Self {
            Self {
                app: crate::app::build().expect("the application builds"),
                jar: Vec::new(),
            }
        }

        async fn send(&mut self, mut request: Request) -> (Response, Html) {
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
                if let Some((key, value)) = pair.split_once('=') {
                    self.jar.retain(|(k, _)| k != key);
                    self.jar.push((key.to_string(), value.to_string()));
                }
            }
            let page = match &response.body {
                Body::Bytes(bytes) => Html::new(String::from_utf8_lossy(bytes).into_owned()),
                Body::Stream(_) => panic!("a page, not a stream"),
            };
            (response, page)
        }

        /// The form on the page, as the GET draws it.
        async fn open(&mut self) -> Form {
            let (answer, page) = self.send(Request::new(Verb::Get, PATH)).await;
            assert_eq!(answer.status, 200);
            Form::from_page(&page, PATH, SUBMIT)
        }

        /// A request a `Form` built, sent with this browser's cookies.
        async fn submit(&mut self, sent: TestRequest) -> (Response, Html) {
            let mut request = Request::new(sent.verb(), sent.target());
            for (name, value) in sent.headers() {
                request = request.with_header(name, value);
            }
            request.body = sent.body_bytes().to_vec().into();
            self.send(request).await
        }

        /// Press `button` and read the form the answer draws.
        async fn press(&mut self, form: Form, button: &str) -> Form {
            let (answer, page) = self.submit(form.submit_with(button)).await;
            assert_eq!(answer.status, 200, "{button}: {}", page.source());
            Form::from_page(&page, PATH, SUBMIT)
        }
    }

    fn addressed(form: Form) -> Form {
        form.fill("name", "Ada")
            .fill("address.street", "12 Analytical Row")
            .fill("address.city", "London")
    }

    #[tokio::test]
    async fn a_good_order_redirects_and_its_blank_line_is_dropped() {
        let mut browser = Browser::new();
        let form = addressed(browser.open().await)
            .fill("lines.0.product", "Pen")
            .fill("lines.0.qty", "2");
        let form = browser.press(form, "Add line").await;
        // `lines.1` stays blank: nobody filled it, so it is no line.
        let (answer, page) = browser.submit(form.submit_with(SUBMIT)).await;
        assert_eq!(answer.status, 303, "{}", page.source());
        assert_eq!(answer.header("location"), Some(HOME));
    }

    #[tokio::test]
    async fn add_and_remove_redraw_the_rows_with_what_was_typed() {
        let mut browser = Browser::new();
        let form = addressed(browser.open().await).fill("lines.0.product", "Pen");
        let form = browser.press(form, "Add line").await;
        assert_eq!(form.value("lines.0.product").as_deref(), Some("Pen"));
        let form = form.fill("lines.1.product", "Ink");
        let form = browser.press(form, "Remove line 1").await;
        assert_eq!(
            form.value("lines.0.product").as_deref(),
            Some("Ink"),
            "the later line moves up"
        );
        assert_eq!(form.value("lines.1.product"), None);
        assert_eq!(form.value("name").as_deref(), Some("Ada"), "kept as typed");
    }

    #[tokio::test]
    async fn an_error_stays_on_its_line_after_a_blank_line_is_dropped() {
        let mut browser = Browser::new();
        let form = addressed(browser.open().await)
            .fill("lines.0.product", "Pen")
            .fill("lines.0.qty", "2");
        let form = browser.press(form, "Add line").await;
        let form = browser.press(form, "Add line").await;
        // Line 2 stays blank; line 3 has a quantity that is no number.
        let form = form
            .fill("lines.2.product", "Ink")
            .fill("lines.2.qty", "12a");
        let (answer, page) = browser.submit(form.submit_with(SUBMIT)).await;
        assert_eq!(answer.status, 422, "{}", page.source());
        let again = Form::from_page(&page, PATH, SUBMIT);
        assert_eq!(again.value("lines.1.product").as_deref(), Some("Ink"));
        assert_eq!(
            again.value("lines.1.qty").as_deref(),
            Some("12a"),
            "as typed"
        );
        assert_eq!(page.field_errors("lines.1.qty"), ["Enter a whole number"]);
        assert!(page.field_errors("lines.0.qty").is_empty());
        let summary = page.error_summary();
        assert_eq!(summary.len(), 1, "{summary:?}");
        assert_eq!(summary[0].0, "Line 2, Quantity: Enter a whole number");
        let id = page
            .field("lines.1.qty")
            .and_then(|f| f.attr("id").map(str::to_string));
        assert_eq!(
            id.as_deref(),
            Some(summary[0].1.as_str()),
            "the link reaches it"
        );
    }

    #[tokio::test]
    async fn a_missing_city_is_refused_inside_its_fieldset() {
        let mut browser = Browser::new();
        let form = addressed(browser.open().await)
            .fill("address.city", "")
            .fill("lines.0.product", "Pen")
            .fill("lines.0.qty", "1");
        let (answer, page) = browser.submit(form.submit_with(SUBMIT)).await;
        assert_eq!(answer.status, 422);
        assert_eq!(page.field_errors("address.city"), ["Enter a value"]);
        assert!(page.field_errors("address.street").is_empty());
    }

    #[tokio::test]
    async fn no_line_at_all_is_refused_on_the_lines() {
        let mut browser = Browser::new();
        let form = addressed(browser.open().await);
        let (answer, page) = browser.submit(form.submit_with(SUBMIT)).await;
        assert_eq!(answer.status, 422);
        assert_eq!(page.field_errors("lines"), ["Choose at least 1"]);
    }

    #[tokio::test]
    async fn add_is_not_drawn_at_five_lines() {
        let mut browser = Browser::new();
        let mut form = browser.open().await;
        for _ in 0..3 {
            form = browser.press(form, "Add line").await;
        }
        let (answer, page) = browser.submit(form.submit_with("Add line")).await;
        assert_eq!(answer.status, 200);
        let form = Form::from_page(&page, PATH, SUBMIT);
        assert_eq!(form.value("lines.4.product").as_deref(), Some(""));
        assert!(page.button("Add line").is_none(), "five lines is the cap");
    }

    #[tokio::test]
    async fn a_name_no_form_draws_is_a_400_and_a_huge_index_a_413() {
        let mut browser = Browser::new();
        let form = browser.open().await;
        for (name, status) in [("lines.01.qty", 400), ("lines.1000.qty", 413)] {
            let mut pairs = form.values();
            pairs.push((name.to_string(), "1".to_string()));
            let pairs: Vec<(&str, &str)> = pairs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let (answer, _) = browser.submit(TestRequest::post(PATH).form(&pairs)).await;
            assert_eq!(answer.status, status, "{name}");
        }
    }
@FRENCH_TEST@
}
"##;

/// With `i18n`: the rows' words in French: the buttons, the legends and
/// the summary's group prefix.
const ORDER_FRENCH_TEST: &str = r##"
    #[tokio::test]
    async fn a_french_order_names_its_rows_in_french() {
        const FRENCH: &str = "@FRENCH@";
        const SEND: &str = "Passer la commande";
        let mut browser = Browser::new();
        let mut request = Request::new(Verb::Get, FRENCH);
        request.query = "@QUERY@".to_string();
        let (answer, page) = browser.send(request).await;
        assert_eq!(answer.status, 200);
        assert!(page.button("Ajouter ligne").is_some(), "{}", page.source());
        let form = Form::from_page(&page, FRENCH, SEND)
            .fill("name", "Ada")
            .fill("address.street", "12 Analytical Row")
            .fill("address.city", "London")
            .fill("lines.0.product", "Pen")
            .fill("lines.0.qty", "12a");
        let (answer, page) = browser.submit(form.submit_with("Ajouter ligne")).await;
        assert_eq!(answer.status, 200, "{}", page.source());
        assert!(
            page.button("Retirer ligne 2").is_some(),
            "{}",
            page.source()
        );
        let form = Form::from_page(&page, FRENCH, SEND);
        let (answer, page) = browser.submit(form.submit_with(SEND)).await;
        assert_eq!(answer.status, 422, "{}", page.source());
        let summary = page.error_summary();
        assert_eq!(
            summary[0].0,
            "Ligne 1, Quantité : Saisissez un nombre entier"
        );
    }
"##;

const ORDER_RSX: &str = r#"// The order form. `<Field>` draws the nested address whole: a
// `<fieldset>` with its legend and its fields. The lines are laid out by
// hand, to show the parts: `<Fieldset>` for the rows' legend and
// messages, `<Row>` for each row (its legend, its marker, its remove
// button), `<AddRow>` for the add button. `line.qty()` is an accessor the
// `Form` derive writes on `Line`: a misspelt field does not compile.

use brocanth_forms::views::{AddRow, ErrorSummary, Field, Fieldset, Form, Row, Submit};
use brocanth_forms::FormView;

use crate::pages::forms::order::Order;

pub fn OrderPage(form: &FormView<Order>) -> Element {
    <h1>Your order</h1>
    <Form form={form}>
        <ErrorSummary form={form} />
        <Field field={form.name()} />
        <Field field={form.address().view()} />
        <Fieldset field={form.lines().view()}>
            for line in form.lines().rows() {
                <Row field={line.view()}>
                    <Field field={line.product()} />
                    <Field field={line.qty()} />
                </Row>
            }
            <AddRow field={form.lines().view()} />
        </Fieldset>
        <Submit form={form} />
    </Form>
}
"#;

const PROFILE_RSX: &str = r#"// The profile form. A locked field is drawn by `<Field>` as an
// `<output>` with its value and no name; nothing changes in the template.

use brocanth_forms::views::{ErrorSummary, Field, Form, Submit};
use brocanth_forms::FormView;

use crate::pages::forms::profile::Profile;

pub fn ProfilePage(form: &FormView<Profile>) -> Element {
    <h1>Your profile</h1>
    <Form form={form}>
        <ErrorSummary form={form} />
        <Field field={form.handle()} />
        <Field field={form.display_name()} />
        <Field field={form.verified()} />
        <Submit form={form} />
    </Form>
}
"#;

const PAGE: &str = r##"//! `/forms/signup` -- the example of a typed form. Written by the `forms`
//! module: copy it for the next page with a form, and delete it when the
//! project has its own. It creates no account: a good form redirects to
//! `/`.
//!
//! One struct gives the parse, the rules, the markup, the 422 re-render
//! and the test. The rules are zod's; `#[form(..)]` is presentation only.
//! The markup is `signup.rsx`, beside this file.

use brocanth_forms::{Form as _, FormView};

use crate::pages::{html, views, Ctx, Error, IntoResponse, Response, Submitted};

/// A plan, drawn as a `<select>`. On the wire, the variant in
/// `snake_case`; on the screen, its `#[label]` or its name in words.
#[derive(zod::Choice, Clone, Copy, PartialEq, Debug)]
pub enum Plan {
    Free,
    #[label("Pro, billed monthly")]
    ProMonthly,
}

/// The form. Each field is one control, drawn in this order.
#[derive(zod::Entry, brocanth_forms::Form, Debug)]
#[form(submit = "Create the account")]
pub struct Signup {
    #[text(min = 3, max = 16, slug)]
    #[label("Handle")]
    #[form(help = "Shown on your profile", autocomplete = "username")]
    pub handle: String,
    #[text(email, max = 254)]
    #[label("Email")]
    #[form(autocomplete = "email")]
    pub email: String,
    /// A secret: never drawn again, in an edit form or a refused one.
    #[text(min = 8, max = 128)]
    #[label("Password")]
    #[form(secret, autocomplete = "new-password")]
    pub password: String,
    /// A number is a text input with `inputmode`, so `12a` comes back as
    /// typed.
    #[int(min = 13, max = 130)]
    #[label("Age")]
    pub age: i64,
    #[label("Plan")]
    pub plan: Plan,
    /// A checkbox: unticked sends nothing, which reads as `false`.
    #[label("Send me the newsletter")]
    pub newsletter: bool,
}

/// GET: the blank form, with this request's chrome.
pub fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let form = Signup::blank_in(ctx);
    page(ctx, &form, 200)
}

/// POST: write and redirect, or the same page again with 422.
pub fn handle_post(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    match ctx.form::<Signup>()? {
        Submitted::Good(_signup) => {
            // Write `_signup` here: every rule passed. A rule only the
            // write can check comes back beside its field:
            // `let form = ctx.refused_after::<Signup>([("handle", "is taken")])?;`
            // then `page(ctx, &form, 422)`.
            Ok(Response::empty(303).with_header("location", "/"))
        }
        Submitted::Refused(form) => page(ctx, &form, 422),
        // A form with rows: an add or remove button. This one has none;
        // `src/pages/forms/order.rs` has.
        Submitted::Changed(form) => page(ctx, &form, 200),
    }
}

/// The page, for the first render and the re-render alike.
fn page(ctx: &mut Ctx, form: &FormView<Signup>, status: u16) -> Result<Response, Error> {
@TITLE@
    let mut response = html!(ctx, views::forms::signup::SignupPage { form })?;
    response.status = status;
    Ok(response)
}

/// The page, walked through the application as a browser would: each
/// request is the page's own form (`brocanth_test::Form`), sent with the
/// cookies the last answer set.
#[cfg(test)]
mod tests {
    use brocanth::routing::Verb;
    use brocanth_server::{Body, Request, Response};
    use brocanth_test::{Element, Form, Html, TestRequest};

    use super::Signup;

    const PATH: &str = "@PATH@";
    /// Where a good form lands: the page writes `/`, the root of the
    /// request's locale when the project routes by locale.
    const HOME: &str = "@HOME@";
    const SUBMIT: &str = "Create the account";

    /// One application and its cookies: what a browser keeps between
    /// requests.
    struct Browser {
        app: crate::app::App,
        jar: Vec<(String, String)>,
    }

    impl Browser {
        fn new() -> Self {
            Self {
                app: crate::app::build().expect("the application builds"),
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
                if let Some((key, value)) = pair.split_once('=') {
                    self.jar.retain(|(k, _)| k != key);
                    self.jar.push((key.to_string(), value.to_string()));
                }
            }
            response
        }

        /// The form on the page, as the GET draws it.
        async fn open(&mut self) -> Form {
            let page = self.send(Request::new(Verb::Get, PATH)).await;
            assert_eq!(page.status, 200);
            Form::from_page(&Html::new(text(&page)), PATH, SUBMIT)
        }

        /// A request a `Form` built, sent with this browser's cookies.
        async fn submit(&mut self, sent: TestRequest) -> (Response, Html) {
            let mut request = Request::new(sent.verb(), sent.target());
            for (name, value) in sent.headers() {
                request = request.with_header(name, value);
            }
            request.body = sent.body_bytes().to_vec().into();
            let response = self.send(request).await;
            let page = Html::new(text(&response));
            (response, page)
        }
    }

    fn text(response: &Response) -> String {
        match &response.body {
            Body::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            Body::Stream(_) => panic!("a page, not a stream"),
        }
    }

    fn good(form: Form) -> Form {
        form.fill("handle", "ada-lovelace")
            .fill("email", "ada@example.com")
            .fill("password", "correct horse battery")
            .fill("age", "36")
            .select("plan", "pro_monthly")
            .check("newsletter")
    }

    /// The error summary, the one element with `data-error-summary`.
    fn summary(page: &Html) -> Option<Element> {
        page.tags("div")
            .into_iter()
            .find(|div| div.has_attr("data-error-summary"))
    }

    #[tokio::test]
    async fn a_good_form_redirects() {
        let mut browser = Browser::new();
        let form = good(browser.open().await);
        let (answer, _) = browser.submit(form.submit_with(SUBMIT)).await;
        assert_eq!(answer.status, 303);
        assert_eq!(answer.header("location"), Some(HOME));
    }

    #[tokio::test]
    async fn a_refused_form_is_a_422_that_keeps_what_was_typed() {
        let mut browser = Browser::new();
        let form = good(browser.open().await)
            .fill("handle", "ab")
            .fill("age", "12a");
        let (answer, page) = browser.submit(form.submit_with(SUBMIT)).await;
        assert_eq!(answer.status, 422, "{}", page.source());

        let again = Form::from_page(&page, PATH, SUBMIT);
        assert_eq!(again.value("handle").as_deref(), Some("ab"));
        assert_eq!(again.value("age").as_deref(), Some("12a"), "as typed");
        assert_eq!(again.value("email").as_deref(), Some("ada@example.com"));
        assert_eq!(again.value("plan").as_deref(), Some("pro_monthly"));
        // Each message is found through the control's aria-describedby.
        assert!(!page.field_errors("handle").is_empty());
        assert_eq!(page.field_errors("age"), ["Enter a whole number"]);
        assert!(
            page.field_errors("email").is_empty(),
            "a good field has no message"
        );

        // One alert, and one link per message, each to a real control.
        assert_eq!(page.source().matches("role=\"alert\"").count(), 1);
        let summary = summary(&page).expect("an error summary");
        assert!(summary.has_attr("autofocus"), "the focus lands on it");
        let links = page.error_summary();
        assert_eq!(links.len(), 2, "{}", page.source());
        for (text, id) in links {
            assert!(
                page.fields()
                    .iter()
                    .any(|f| f.attr("id") == Some(id.as_str())),
                "{text}: {id} is a control"
            );
        }
    }

    #[tokio::test]
    async fn a_secret_is_never_echoed() {
        let mut browser = Browser::new();
        let form = good(browser.open().await)
            .fill("handle", "A")
            .fill("password", "hunter2");
        let (answer, page) = browser.submit(form.submit_with(SUBMIT)).await;
        assert_eq!(answer.status, 422);
        assert!(!page.source().contains("hunter2"));
        let again = Form::from_page(&page, PATH, SUBMIT);
        assert_eq!(again.value("password").as_deref(), Some(""));
        assert!(!page.field_errors("password").is_empty(), "too short");
    }

    #[tokio::test]
    async fn an_unknown_key_and_the_chrome_never_reach_the_struct() {
        let mut browser = Browser::new();
        let mut pairs = good(browser.open().await).values();
        pairs.push(("is_admin".into(), "1".into()));
        pairs.push(("_form".into(), "add".into()));
        let pairs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let (answer, page) = browser.submit(TestRequest::post(PATH).form(&pairs)).await;
        assert_eq!(answer.status, 303, "{}", page.source());
    }

    /// A strict struct refuses a key it does not declare, in the summary,
    /// and still reads the chrome: what `ctx.form` does with the body.
    #[test]
    fn a_strict_form_refuses_an_unknown_key_but_not_the_chrome() {
        #[derive(zod::Entry, brocanth_forms::Form, Debug)]
        #[entry(strict)]
        struct Rename {
            #[text(min = 1, max = 40)]
            title: String,
        }

        let chrome = "title=Hello&_method=patch&_csrf_token=abc";
        let read = brocanth_forms::read::<Rename>(zod::Input::form(chrome));
        assert_eq!(read.expect("the chrome is not a field").title, "Hello");
        let refused =
            brocanth_forms::read::<Rename>(zod::Input::form(&format!("{chrome}&is_admin=1")))
                .expect_err("strict");
        assert_eq!(refused.view().errors.len(), 1);
        assert!(refused.view().errors[0].starts_with("Is admin: "));
        assert_eq!(refused.title().value(), "Hello", "the input is kept");
    }

    /// The struct survives its own form: every field drawn comes back.
    #[test]
    fn the_form_draws_every_field_it_reads() {
        let blank = <Signup as brocanth_forms::Form>::blank();
        let names: Vec<&str> = blank
            .view()
            .fields
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["handle", "email", "password", "age", "plan", "newsletter"]
        );
    }
"##;

/// With `middleware-csrf`: a post that did not come from the page.
const CSRF_TEST: &str = r##"
    #[tokio::test]
    async fn a_body_without_the_token_is_a_403() {
        let mut browser = Browser::new();
        let pairs: Vec<(String, String)> = good(browser.open().await)
            .values()
            .into_iter()
            .filter(|(name, _)| !name.starts_with('_'))
            .collect();
        let pairs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let (answer, _) = browser.submit(TestRequest::post(PATH).form(&pairs)).await;
        assert_eq!(answer.status, 403);
    }
"##;

/// With `meta`: the title says so first.
const META_TEST: &str = r##"
    #[tokio::test]
    async fn a_refused_page_title_starts_with_error() {
        let mut browser = Browser::new();
        let form = browser.open().await;
        let (answer, page) = browser.submit(form.submit_with(SUBMIT)).await;
        assert_eq!(answer.status, 422);
        let title = page
            .tags("title")
            .first()
            .map(|t| t.text())
            .unwrap_or_default();
        assert!(title.starts_with("Error: Sign up"), "{title}");
    }
"##;

/// With `i18n`: the same form on a French page. The labels, the messages
/// and the summary come from `locales/fr.toml`; no message says the value
/// or the secret's length (FB40).
const FRENCH_TEST: &str = r##"
    /// The French page and what it posts: what a French browser sees.
    async fn french(browser: &mut Browser) -> (Response, Html) {
        const FRENCH: &str = "@FRENCH@";
        let mut request = Request::new(Verb::Get, FRENCH);
        request.query = "@QUERY@".to_string();
        let page = browser.send(request).await;
        assert_eq!(page.status, 200);
        let form = Form::from_page(&Html::new(text(&page)), FRENCH, "Créer le compte");
        let form = good(form)
            .fill("handle", "ab")
            .fill("age", "12a")
            .fill("password", "hunter2");
        browser.submit(form.submit_with("Créer le compte")).await
    }

    #[tokio::test]
    async fn a_french_request_gets_french_labels_and_messages() {
        let mut browser = Browser::new();
        let (answer, page) = french(&mut browser).await;
        assert_eq!(answer.status, 422, "{}", page.source());
        assert_eq!(
            page.field_errors("handle")[0],
            "Saisissez au moins 3 caractères"
        );
        assert_eq!(page.field_errors("age"), ["Saisissez un nombre entier"]);
        let heading = summary(&page).expect("an error summary").text();
        assert!(heading.contains("Il y a un problème"), "{heading}");
        let lines = page.error_summary();
        assert_eq!(lines[0].0, "Pseudo : Saisissez au moins 3 caractères");
        assert!(
            page.source().contains("Affiché sur votre profil"),
            "the help"
        );
        assert!(page.source().contains("Gratuite"), "a choice's label");
    }

    #[tokio::test]
    async fn a_french_message_never_says_the_secret() {
        let mut browser = Browser::new();
        let (answer, page) = french(&mut browser).await;
        assert_eq!(answer.status, 422);
        assert!(!page.source().contains("hunter2"));
        let said = page.field_errors("password").join(" ");
        assert!(said.contains("Saisissez au moins 8 caractères"), "{said}");
        assert!(
            !said.contains('7'),
            "the length found is never said: {said}"
        );
    }
"##;

/// With `i18n` and `meta`: the French title says so first.
const FRENCH_META_TEST: &str = r##"
    #[tokio::test]
    async fn a_refused_french_page_title_starts_with_erreur() {
        let mut browser = Browser::new();
        let (answer, page) = french(&mut browser).await;
        assert_eq!(answer.status, 422);
        let title = page
            .tags("title")
            .first()
            .map(|t| t.text())
            .unwrap_or_default();
        assert!(title.starts_with("Erreur : Sign up"), "{title}");
    }
"##;

const SIGNUP_RSX: &str = r#"// The signup form. `form.handle()` and the others are the accessors the
// `Form` derive writes: a misspelt field does not compile. `<Form>` writes
// the method, the CSRF field and `novalidate`; `<ErrorSummary>` the list
// at the top, linked to each field; `<Field>` the label, the help, the
// error and the control. Plain markup with `data-` hooks: style
// `[data-field]`, `[data-field-error]`, `[data-error-summary]`.

use brocanth_forms::views::{ErrorSummary, Field, Form, Submit};
use brocanth_forms::FormView;

use crate::pages::forms::signup::Signup;

pub fn SignupPage(form: &FormView<Signup>) -> Element {
    <h1>Sign up</h1>
    <Form form={form}>
        <ErrorSummary form={form} />
        <Field field={form.handle()} />
        <Field field={form.email()} />
        <Field field={form.password()} />
        <Field field={form.age()} />
        <Field field={form.plan()} />
        <Field field={form.newsletter()} />
        <Submit form={form} />
    </Form>
}
"#;

/// What the generated `AGENTS.md` says (docs/llm-authoring.md, "Forms").
const AGENTS: &str = "\n\
    ## Forms\n\
    \n\
    A form is a struct. Derive `zod::Entry` and `brocanth_forms::Form`, put\n\
    the rules on the fields (`#[text(..)]`, `#[int(..)]`, `#[label(..)]`),\n\
    and the presentation in `#[form(..)]` (`help`, `widget`, `secret`,\n\
    `autocomplete`). `src/pages/forms/signup.rs` is the example.\n\
    \n\
    - Read the body with `ctx.form::<T>()?`. It answers\n\
    \x20 `Submitted::Good(value)`, `Submitted::Refused(form)` (draw it with\n\
    \x20 422) or `Submitted::Changed(form)` (an add or remove button: draw it\n\
    \x20 with 200). Match all three. Do not parse the body by hand, and do\n\
    \x20 not write `?` on a `zod::Faults` (500).\n\
    - Draw the GET with `T::blank_in(ctx)` or `T::edit_in(ctx, &value)`,\n\
    \x20 never `T::blank()`: the `_in` forms carry the CSRF field.\n\
    - A refused form re-renders from the view it came with, with status\n\
    \x20 422, through the same render function as the GET. Never rebuild it\n\
    \x20 from the row or from a parsed value: it holds what was typed. After\n\
    \x20 a write refuses (a handle already taken), use\n\
    \x20 `ctx.refused_after::<T>([(\"field\", \"message\")])?`.\n\
    - A good form answers 303 with a `location`.\n\
    - Do not write an `<input>` for a field the struct has. Use\n\
    \x20 `<Field field={form.handle()} />`, or spread\n\
    \x20 `form.handle().attrs()` into your own markup. The accessor is a\n\
    \x20 method, so a misspelt field does not compile.\n\
    - Never type the CSRF field, `_method`, `enctype` or `novalidate`:\n\
    \x20 `<Form>` writes them. Never name a field with a leading `_`: such a\n\
    \x20 name is the form's chrome and the read removes it.\n\
    - Put `<ErrorSummary form={form} />` first inside `<Form>`. It is the\n\
    \x20 only `role=\"alert\"`; do not add a role to a field's error.\n\
    - A key the struct does not declare is dropped. `#[entry(strict)]`\n\
    \x20 refuses it instead.\n\
    - A field the person may not change is locked, not hidden. Build a\n\
    \x20 `brocanth_forms::Lock` (from the policy's write mask,\n\
    \x20 `Lock::new(&policy.writable(&who), &current)`, and\n\
    \x20 `.readable(&policy.readable(&who))`), draw the GET with\n\
    \x20 `T::edit_in(ctx, &current).lock(&lock)`, and read the POST with\n\
    \x20 `ctx.form_locked::<T>(&lock)?`. `src/pages/forms/profile.rs` is the\n\
    \x20 example. A locked field is an `<output>` with no name; a body that\n\
    \x20 names it is a 422 that keeps the input, not a 403.\n\
    - A `hidden`, `readonly` or locked field is not a security check: the\n\
    \x20 person controls the body. The write checks the mask against the\n\
    \x20 columns it changes, with the `Verified` witness.\n\
    - A page test submits the page's own form (`brocanth_test::Form`) and\n\
    \x20 checks that a refused form keeps the typed values and that a secret\n\
    \x20 is not drawn again. Assert on names, ids and text, not on markup.\n\
    - A nested struct is a field with `#[nested]` whose type derives\n\
    \x20 `Entry` and `Form`; repeated rows are a `Vec` of such a struct with\n\
    \x20 `#[form(rows, extra = 1, row = \"Line\")]` and zod's\n\
    \x20 `#[list(max = ..)]`. `src/pages/forms/order.rs` is the example. Draw\n\
    \x20 them with `<Field field={form.address().view()} />`, or lay them out\n\
    \x20 with `<Fieldset>`, `<Row>` (once per `form.lines().rows()`) and\n\
    \x20 `<AddRow>`. Their names are paths (`address.city`, `lines.0.qty`);\n\
    \x20 never write a name or a row index by hand.\n\
    - Add and remove are the rows' own submit buttons; never add a row with\n\
    \x20 script. A row nobody filled is dropped before the rules run. A row of\n\
    \x20 an edit form is kept: clearing it does not delete it, its remove\n\
    \x20 button does.\n\
    - In a test, read a field's messages with `page.field_errors(\"lines.1.qty\")`\n\
    \x20 and the summary with `page.error_summary()`.\n";

/// With `model`: the model form (docs/llm-authoring.md, "Forms").
const AGENTS_MODEL: &str = "\
    - A form that edits a model is a model form:\n\
    \x20 `#[form(model = crate::models::post::Entity)]` on the struct. Name\n\
    \x20 only the columns the screen edits; a field that is not a column does\n\
    \x20 not compile. Draw it with `T::edit_in(ctx, &T::from_model(&row))`,\n\
    \x20 and write with `form.apply(&mut active, &lock)`: it sets the form's\n\
    \x20 columns and no other, never a locked one. Never copy the body onto\n\
    \x20 the model by hand.\n\
    - The model's `#[validates]` rules still run on the save. When the save\n\
    \x20 refuses (`e.is_invalid()`), draw the form again with\n\
    \x20 `ctx.refused_after::<T>(brocanth_forms::model::messages(e.errors().unwrap()))?.lock(&lock)`\n\
    \x20 and 422: each message lands beside its column's field.\n";

/// With `i18n`: where a form's words live.
const AGENTS_I18N: &str = "\
    - A form's words come from the `[forms]` tables of `locales/<tag>.toml`\n\
    \x20 in the request's locale: `forms.<struct>.<path>.label` (`help`,\n\
    \x20 `placeholder`, `says`, `choices.<value>`, and `row` on rows) and\n\
    \x20 `forms.<struct>.submit`, the struct's name in `snake_case` and the\n\
    \x20 field's path with no row index (`order.lines.qty`). Add the keys of\n\
    \x20 a new form to `en.toml` and each translation; a key left out keeps\n\
    \x20 the struct's literal. The messages (`forms.error.*`) are built from\n\
    \x20 the rule's code and limit: never add the value to one.\n";
