//! `forms` -- what `brocanth create` writes when somebody asks for forms
//! drawn from the struct they read (`docs/form-builder.md`, phase 2).
//!
//! What a project gets:
//!
//! - `ctx.form::<T>()`: the body read through the `input` entrance, the
//!   chrome (`_method`, the CSRF field, any `_` name) removed, the struct
//!   parsed by zod, and either the value or the form to draw again
//!   (`Submitted::Good`, `Submitted::Refused`). An unreadable body is a
//!   400, 413 or 415 through `?`.
//! - `ctx.form_input()` and `ctx.refused_after::<T>(errors)`: the raw input
//!   and the form again after a write refused (FB22).
//! - `ctx.form_locked::<T>(&lock)`: the same read under a `Lock` (FB32).
//! - `impl brocanth_forms::Chrome for Ctx`: `T::blank_in(ctx)` and
//!   `T::edit_in(ctx, &value)` carry the request's CSRF field when the
//!   project has `middleware-csrf`.
//! - `/forms/signup` and `/forms/profile`, example pages with their own
//!   tests: a form, and a form with locked fields;
//! - with `model`, the `model` feature of `brocanth-forms`:
//!   `#[form(model = Entity)]`;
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
        .revision(2)
        .upgrade(Upgrade::to(
            2,
            "`ctx.form_locked::<T>(&lock)` reads a form whose locked fields come from the row; `/forms/profile` is its example; with `model`, `#[form(model = Entity)]`",
        ))
        .contributes::<AgentsSection>(
            Contribution::new("forms", "how a page draws and reads a form"),
            true,
        )
        .category(Category::Renderer)
        .category(Category::Enhancer)
        // `/forms/signup` and `/forms/profile`, the example pages.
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
        s.at(Slot::PagesItems).block(ITEMS.replace("@CSRF@", csrf));
        s.file("src/pages/forms/signup.rs", page(project));
        s.file("src/pages/forms/signup.rsx", SIGNUP_RSX);
        s.at(Slot::PagesRoutes).line("/forms/signup");
        s.file("src/pages/forms/profile.rs", profile(project));
        s.file("src/pages/forms/profile.rsx", PROFILE_RSX);
        s.at(Slot::PagesRoutes).line("/forms/profile");
        let mut agents = AGENTS.to_string();
        if project.has("model") {
            agents.push_str(AGENTS_MODEL);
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

/// What `ctx.form::<T>()` found in the body.
///
/// `allow(dead_code)`: written for the first page with a form.
#[allow(dead_code)]
pub enum Submitted<T: brocanth_forms::Form> {
    /// Every rule passed. Write, then answer 303.
    Good(T),
    /// A rule failed. Draw the page again from this view, with 422: it
    /// holds the text as it was typed, each field's messages and the error
    /// summary. Never rebuild it from the row or from a parse.
    Refused(brocanth_forms::FormView<T>),
}

/// The chrome a form takes from the request, so `T::blank_in(ctx)`,
/// `T::edit_in(ctx, &value)` and `ctx.form::<T>()` draw the CSRF field
/// and a page never types it.
impl brocanth_forms::Chrome for Ctx {
    fn form_csrf(&self) -> Option<(String, String)> {
@CSRF@
    }
}

#[allow(dead_code)]
impl Ctx {
    /// Read the body into the form struct `T`: the value, or the form to
    /// draw again.
    ///
    /// A name that starts with `_` is the form's chrome (`_method`, the
    /// CSRF field) and never reaches zod. Any other name `T` does not
    /// declare is dropped, or refused in the summary when `T` is
    /// `#[entry(strict)]`. A body nobody can read is a 400, 413 or 415
    /// through `?`.
    ///
    /// ```ignore
    /// match ctx.form::<Signup>()? {
    ///     Submitted::Good(signup) => { /* write */ Ok(Response::empty(303).with_header("location", "/")) }
    ///     Submitted::Refused(form) => page(ctx, &form, 422),
    /// }
    /// ```
    pub fn form<T: brocanth_forms::Form>(&self) -> Result<Submitted<T>, Error> {
        let read = brocanth_forms::read_in::<T>(self, self.form_input()?);
        Ok(match read {
            Ok(value) => Submitted::Good(value),
            Err(refused) => Submitted::Refused(refused),
        })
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
        let read = brocanth_forms::read_locked_in::<T>(self, self.form_input()?, lock);
        Ok(match read {
            Ok(value) => Submitted::Good(value),
            Err(refused) => Submitted::Refused(refused),
        })
    }

    /// The body as it arrived, before any rule: the raw text a refused
    /// form draws again.
    pub fn form_input(&self) -> Result<zod::Input, Error> {
        self.entrance()
            .input()
            .map_err(|why| Error::new(why.status(), why.to_string()))
    }

    /// The form again after the write refused a value every rule passed:
    /// a handle already taken, a row that vanished. `errors` is
    /// `(field, message)`; a name the form does not draw goes to the
    /// summary. It draws the raw input, not the parsed value: a parse
    /// reads ` 013` as `13`, and the person typed ` 013`.
    pub fn refused_after<'a, T: brocanth_forms::Form>(
        &self,
        errors: impl IntoIterator<Item = (&'a str, &'a str)>,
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
    tests.push_str("}\n");
    format!("{PAGE}{tests}")
        .replace("@TITLE@\n", title)
        .replace("@PATH@", &path)
        .replace("@HOME@", home)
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
    PROFILE
        .replace("@TITLE@\n", title)
        .replace("@PATH@", &path)
        .replace("@HOME@", home)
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
}
"##;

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

    /// The messages a person hears for the control named `name`: the
    /// element its `aria-describedby` names last, read as text.
    fn errors_of(page: &Html, name: &str) -> String {
        let control = page
            .field(name)
            .unwrap_or_else(|| panic!("a control named {name}"));
        let ids = control.attr("aria-describedby").unwrap_or_default();
        let Some(id) = ids.split_whitespace().find(|id| id.ends_with("-error")) else {
            return String::new();
        };
        page.tags("div")
            .into_iter()
            .find(|div| div.attr("id") == Some(id))
            .map(|div| div.text())
            .unwrap_or_default()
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
        assert!(!errors_of(&page, "handle").is_empty());
        assert!(!errors_of(&page, "age").is_empty());
        assert!(
            errors_of(&page, "email").is_empty(),
            "a good field has no message"
        );

        // One alert, and one link per message, each to a real control.
        assert_eq!(page.source().matches("role=\"alert\"").count(), 1);
        let summary = summary(&page).expect("an error summary");
        assert!(summary.has_attr("autofocus"), "the focus lands on it");
        let links = summary.html().links();
        assert_eq!(links.len(), 2, "{}", page.source());
        for link in links {
            let id = link.href().and_then(|h| h.strip_prefix('#')).expect("#id");
            assert!(
                page.fields().iter().any(|f| f.attr("id") == Some(id)),
                "{id} is a control"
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
        assert!(!errors_of(&page, "password").is_empty(), "too short");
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
    \x20 `Submitted::Good(value)` or `Submitted::Refused(form)`. Do not parse\n\
    \x20 the body by hand, and do not write `?` on a `zod::Faults` (500).\n\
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
    - Nested structs and repeated rows are not built yet: the derive\n\
    \x20 refuses them with a `help:` line.\n";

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
    \x20 `ctx.refused_after::<T>(brocanth_forms::model::pairs(e.errors().unwrap()))?.lock(&lock)`\n\
    \x20 and 422: each message lands beside its column's field.\n";
