//! `input` -- what `brocanth create` writes when somebody asks for a body
//! that arrives as a struct.
//!
//! The module is here rather than in the CLI because everything it writes
//! is a statement about this crate and about `zod`: that an `Entrance` is
//! built from three parts of a request, that a refused body is 422 and an
//! unreadable one is 400 or 415, and that `Faults` is every fault rather
//! than the first. A copy of that in the CLI rots the first time a name
//! here changes, and it rots in silence.
//!
//! Compiled only under the `scaffold` feature, which is off.
//!
//! # Why this is not `validation`
//!
//! `brocanth-schema` answers "is this value, which I hold, valid?" and
//! mints a `Valid<T>` that proves it. It never touches the request, and
//! before this module there was nothing in a generated project that could
//! make the `T` it wants: `Ctx` carried a verb, a path and the route
//! parameters, and the body went nowhere.
//!
//! This module is the other half. Both may be chosen; neither needs the
//! other.

use brocanth_scaffold::{
    AgentsSection, Category, Contribution, Dep, Manifest, Module, Project, Scaffold, Slot, Upgrade,
};

/// The entrance, as a choice on the `brocanth create` menu.
pub struct Entry;

impl Module for Entry {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "input",
            "a form or a JSON body, read into a struct, with every fault at once",
        )
        .contributes::<AgentsSection>(
            Contribution::new("input", "how a page reads a request body"),
            true,
        )
        // 2: typed search params, `ctx.search_params::<T>()`, and the
        // `/greeting` example page (docs/tanstack.md, T37 on).
        .revision(2)
        .upgrade(Upgrade::to(
            2,
            "`ctx.search_params::<T>()` reads the query string into a struct that derives `zod::Entry` and `brocanth_input::SearchParams`, a refused value is a 400 with a `help:` line, and with rsx the `/greeting` page shows it with `routes::greeting::with`",
        ))
        .category(Category::Enhancer)
        .category(Category::Renderer)
        // With rsx it writes `/greeting`, the example page.
        .category(Category::Routes)
        .adapts_to(
            "rsx",
            "a refused form answers HTML, not JSON, and `/greeting` shows typed search params",
        )
        .adapts_to(
            "i18n-routing",
            "a refused search param's `help:` link and `/greeting`'s links keep the locale segment",
        )
        .asked_in("doors", "What arrives: a form or a JSON body, as a struct")
        .krate(Dep::brocanth("brocanth-input"))
        .krate(
            Dep::git("zod", "https://github.com/DHHwasRight/zod.git", "main")
                .note("the rules a field carries, and `#[derive(Entry)]`"),
        )
        .absent(
            "brocanth-input",
            "no entrance; `handle_post` reads `ctx.body` and parses it by hand",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        // Into the pages and nowhere else. There is no plugin and no
        // context item: reading a body needs nothing started at boot, and
        // a plugin that only held a function would be a registration a
        // reader has to follow for no gain.
        s.at(Slot::PagesItems).block(items(project));
        if project.has("rsx") {
            // The example of typed search params. A page and its markup,
            // so rsx only: a project without a renderer reads the query
            // the same way and has no page to show.
            s.file("src/pages/greeting.rs", greeting_rs(project));
            s.file("src/pages/greeting.rsx", GREETING_RSX);
            s.at(Slot::PagesRoutes).line("/greeting");
        }
        s.at(Slot::AgentsSections).block(AGENTS.to_string());
    }
}

/// The `impl Ctx` the handlers share.
fn items(project: &Project) -> String {
    let path = if project.has("i18n-routing") {
        "&self.href(&self.path)"
    } else {
        "&self.path"
    };
    format!(
        "{HEAD}{}{}",
        SEARCH_PARAMS.replace("@PATH@", path),
        if project.has("rsx") {
            FORM_REFUSAL
        } else {
            API_REFUSAL
        }
    )
}

/// `ctx.search_params::<T>()`, the query string as a typed struct.
const SEARCH_PARAMS: &str = r##"
#[allow(dead_code)]
impl Ctx {
    /// Read the query string into `T`, a struct that derives `zod::Entry`
    /// and `brocanth_input::SearchParams` and implements `Default`.
    ///
    /// A key `T` does not declare is ignored (`utm_source`, `fbclid`). A
    /// missing key takes the default. A value that breaks its rule is a
    /// 400 with one line per key and a `help:` line that links to the same
    /// page without them. Do not catch it and use the default: a link with
    /// a bad value is a broken link, and the status says so.
    ///
    /// The page names `T` with `pub type SearchParams = T;`, and its route
    /// helper gains `with(.., &params)`, which writes the same struct back
    /// as a URL: `routes::greeting::with(&params)`.
    pub fn search_params<T>(&self) -> Result<T, Error>
    where
        T: zod::Entry + zod::Give + Default,
    {
        brocanth_input::search::read::<T>(&self.query).map_err(|faults| {
            let page = @PATH@;
            let refused = brocanth_input::search::Refused::new(&faults, page, &self.query);
            Error::new(refused.status(), refused.message())
        })
    }
}
"##;

fn greeting_rs(project: &Project) -> String {
    let routing = project.has("i18n-routing");
    GREETING_RS
        .replace(
            "@WITH@",
            if routing {
                "routes::greeting::with(ctx.locale(), &again)"
            } else {
                "routes::greeting::with(&again)"
            },
        )
        .replace("@PATH@", if routing { "/en/greeting" } else { "/greeting" })
}

const GREETING_RS: &str = r##"//! `/greeting` -- a page that reads its query string into a struct. Written
//! by the `input` module as the example of typed search params: copy it for
//! the next page with a query string.
//!
//! `?name=Ada&times=3`. The rules are on the struct, as for a body. A key
//! the struct does not declare is ignored, a missing key takes the default,
//! and a value that breaks its rule is a 400 with a `help:` line. The links
//! the page writes come from `routes::greeting::with`, never from a string
//! built by hand. The markup is `greeting.rsx`, beside this file.

use crate::pages::{html, routes, views, Ctx, Error, IntoResponse};

/// What `/greeting` reads from its query string, in the order its links
/// write it. A field equal to its default is left out of a link.
#[derive(zod::Entry, brocanth_input::SearchParams, Clone, Debug, PartialEq)]
pub struct Greeting {
    /// Who to greet. No `name` greets "you".
    #[text(min = 1, max = 40)]
    pub name: Option<String>,
    /// How many times, 1 to 5.
    #[int(min = 1, max = 5)]
    pub times: u8,
}

impl Default for Greeting {
    fn default() -> Self {
        Self {
            name: None,
            times: 1,
        }
    }
}

/// `pages!` reads this line: the route helper gains
/// `routes::greeting::with(.., &Greeting)` and `routes::greeting::SEARCH_KEYS`.
pub type SearchParams = Greeting;

/// GET.
pub fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let asked: Greeting = ctx.search_params()?;
    // The same params, one more time: every other field is kept.
    let again = Greeting {
        times: (asked.times + 1).min(5),
        ..asked.clone()
    };
    let again = @WITH@;
    let name = asked.name.as_deref().unwrap_or("you");
    html!(
        ctx,
        views::greeting::Greeting {
            name,
            times: asked.times,
            again: &again,
        }
    )
}

#[cfg(test)]
mod tests {
    use brocanth::routing::Verb;
    use brocanth_server::Request;

    const PATH: &str = "@PATH@";

    /// The status and the text of a GET with `query`, through the whole
    /// application.
    async fn get(query: &str) -> (u16, String) {
        let app = crate::app::build().expect("the application builds");
        let mut request = Request::new(Verb::Get, PATH);
        request.query = query.to_string();
        let response = crate::app::handle(&app, request).await;
        let body = response.body.bytes().expect("a whole body");
        (response.status, String::from_utf8_lossy(body).into_owned())
    }

    #[tokio::test]
    async fn good_params_greet_and_link_once_more() {
        let (status, page) = get("times=2&name=Ada%20L&utm_source=x").await;
        assert_eq!(status, 200, "{page}");
        assert!(page.contains("Hello, Ada L"), "{page}");
        // The keys in the struct's order, the unknown key gone.
        assert!(
            page.contains(&format!("href=\"{PATH}?name=Ada%20L&amp;times=3\"")),
            "{page}"
        );
    }

    #[tokio::test]
    async fn no_params_take_the_defaults() {
        let (status, page) = get("").await;
        assert_eq!(status, 200, "{page}");
        assert!(page.contains("Hello, you"), "{page}");
        assert!(page.contains(&format!("href=\"{PATH}?times=2\"")), "{page}");
    }

    #[tokio::test]
    async fn a_bad_value_is_a_400_with_help() {
        for query in ["times=9", "times=two", "name="] {
            let (status, body) = get(query).await;
            if query == "name=" {
                // An empty field is no value: the default, not a fault.
                assert_eq!(status, 200, "{query}: {body}");
                continue;
            }
            assert_eq!(status, 400, "{query}: {body}");
            assert!(body.contains("`times`"), "{body}");
            assert!(body.contains(&format!("help: open {PATH},")), "{body}");
        }
    }
}
"##;

const GREETING_RSX: &str = r#"// The greeting. `again` is the link the handler built with
// `routes::greeting::with`: the same params, one more time.

pub fn Greeting(name: &str, times: u8, again: &str) -> Element {
    <h1>Hello, {name}</h1>
    <p>Said {times} of 5 times. The count and the name are in the URL, so a link shares them.</p>
    <p><a href={again}>Once more</a></p>
}
"#;

const HEAD: &str = r##"
// -- the entrance ----------------------------------------------------------
//
// Written because this project chose `input`. A body arrives as bytes and
// leaves as a struct, or as every reason it could not.

/// A body the framework reads and checks before the handler runs.
///
/// `pages!` registers a handler through this one when its signature takes
/// a second parameter, so the page cannot forget to check and cannot
/// check twice.
///
/// `allow(dead_code)`: nothing references it until a page declares a body
/// or a `Json<T>` answer, and a brand-new project has neither. It is here
/// for the first one that does, like the request readers on `Ctx`.
#[allow(dead_code)]
pub fn page_with_body<H, B, T>(handler: H) -> Handler
where
    H: Fn(&mut Ctx, B) -> Result<T, Error> + Send + Sync + 'static,
    B: zod::Entry,
    T: IntoResponse,
{
    Box::new(move |ctx| {
        let answered = ctx
            .body_as::<B>()
            .and_then(|body| handler(ctx, body).map(IntoResponse::into_response));
        Box::pin(std::future::ready(answered))
    })
}

/// [`page_with_body`] for a `pub async fn handle_post(ctx, body)`.
///
/// The body is read and checked before the page's future exists, so a
/// refused body never reaches the page. `pages!` writes the call.
///
/// `allow(dead_code)`: nothing calls it until a page that takes a body is
/// `async`.
#[allow(dead_code)]
pub fn page_with_body_async<B>(
    handler: for<'a> fn(&'a mut Ctx, B) -> BoxFuture<'a, Result<Response, Error>>,
) -> Handler
where
    B: zod::Entry + 'static,
{
    Box::new(move |ctx| match ctx.body_as::<B>() {
        Ok(body) => handler(ctx, body),
        Err(refused) => Box::pin(std::future::ready(Err(refused))),
    })
}

/// An answer sent as JSON, and described in the document.
///
/// Wrapping the return type is the opt-in: a page that writes
/// `-> Result<impl IntoResponse, Error>` keeps working and says nothing
/// about its answer, and one that writes `-> Result<Json<Created>, Error>`
/// publishes `Created` as its response schema. The wrapper is the only
/// place that difference is spelled.
///
/// `allow(dead_code)`: nothing references it until a page declares a body
/// or a `Json<T>` answer, and a brand-new project has neither. It is here
/// for the first one that does, like the request readers on `Ctx`.
#[allow(dead_code)]
pub struct Json<T>(pub T);

impl<T: zod::Give> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        Response::new(200, zod::write(&self.0.give()))
            .with_header("content-type", "application/json")
    }
}

/// What came of reading a body.
///
/// Three answers and not two, because they are three different statuses. A
/// body that broke a rule is 422 and the client can fix it. A body nobody
/// could read is 400 or 415, and no amount of fixing the fields will help.
///
/// `allow(dead_code)` on this and on what follows: they are written for
/// the first handler that reads a body, and a brand-new project has none.
/// A scaffold that hands a developer three warnings on their first
/// `cargo clippy` is a scaffold that got it wrong.
#[allow(dead_code)]
pub enum Sent<T> {
    /// It read, and every rule passed.
    Good(T),
    /// It read, and these rules did not. Draw the form again, with
    /// `faults.by_name()` beside the inputs that caused them.
    Faulty(zod::Faults),
    /// Nobody could read it at all.
    Unreadable(brocanth_input::Unreadable),
}

#[allow(dead_code)]
impl Ctx {
    /// The three parts of the request a schema reads: the content type,
    /// the query string and the body.
    pub fn entrance(&self) -> brocanth_input::Entrance<'_> {
        brocanth_input::Entrance::new(self.content_type(), &self.query, &self.body)
    }

    /// Read the body into `T`, keeping every answer apart.
    ///
    /// `T` derives `zod::Entry`, which puts the rules on the struct:
    ///
    /// ```ignore
    /// #[derive(zod::Entry)]
    /// struct Signup {
    ///     #[check(zod::Text::new().min(3).max(16).slug())]
    ///     #[label("Handle")]
    ///     #[says("Pick 3 to 16 lowercase letters, digits or hyphens")]
    ///     handle: String,
    ///
    ///     #[check(zod::Int::new().from(13).to(130))]
    ///     age: i64,
    /// }
    /// ```
    ///
    /// A form and a JSON body both work, and the content type decides how
    /// text is read: a form has no types to lose, so `age=36` is a number
    /// there and is text in JSON.
    pub fn read<T: zod::Entry>(&self) -> Sent<T> {
        match self.entrance().input() {
            Err(why) => Sent::Unreadable(why),
            Ok(input) => match T::parse(input) {
                Ok(value) => Sent::Good(value),
                Err(faults) => Sent::Faulty(faults),
            },
        }
    }

    /// The same, as one `Result` a handler can use `?` on.
    ///
    /// ```ignore
    /// pub fn handle_post(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    ///     let signup: Signup = ctx.body_as()?;
    ///     Ok(Response::empty(303).with_header("location", "/"))
    /// }
    /// ```
    pub fn body_as<T: zod::Entry>(&self) -> Result<T, Error> {
        match self.read() {
            Sent::Good(value) => Ok(value),
            Sent::Faulty(faults) => Err(refused(&faults)),
            Sent::Unreadable(why) => Err(Error::new(why.status(), why.to_string())),
        }
    }

    /// Read the query string into `T`. The same rules, from `?page=2`.
    pub fn query_as<T: zod::Entry>(&self) -> Result<T, Error> {
        T::parse(self.entrance().asked()).map_err(|faults| refused(&faults))
    }
}
"##;

/// For an application that serves HTML. The handler usually draws the form
/// again, so this is the answer for one that has not yet.
const FORM_REFUSAL: &str = r##"
/// Every fault, as the answer this application sends.
///
/// One line per field. An HTML application usually wants the form back with
/// the messages beside the inputs, which only the handler can draw: match
/// on [`Sent::Faulty`] there and render `faults.by_name()`. This is what a
/// handler that has not done that yet sends.
///
/// Not a `From<zod::Faults> for Error`. `Faults` is a `std::error::Error`,
/// so the blanket `From` above already covers it -- and that one answers
/// 500, which is why a handler calls `body_as` rather than `?` on a
/// `Faults`.
#[allow(dead_code)]
pub fn refused(faults: &zod::Faults) -> Error {
    let lines: Vec<String> = faults
        .by_name()
        .into_iter()
        .map(|(name, says)| format!("{name}: {}", says.join("; ")))
        .collect();
    Error::new(422, lines.join("\n"))
}
"##;

/// For an application that answers machines.
const API_REFUSAL: &str = r##"
/// Every fault, as the answer this application sends.
///
/// `application/problem+json` by RFC 9457: a status, a title, and one entry
/// per fault with its path, its code and the numbers it compared. A client
/// can show the message beside the right input without parsing prose.
///
/// Not a `From<zod::Faults> for Error`. `Faults` is a `std::error::Error`,
/// so the blanket `From` above already covers it -- and that one answers
/// 500, which is why a handler calls `body_as` rather than `?` on a
/// `Faults`.
#[allow(dead_code)]
pub fn refused(faults: &zod::Faults) -> Error {
    let problem = zod::Refusal::refuse(&zod::Problem, faults);
    Error::new(problem.status, problem.body).with_header("content-type", problem.content_type)
}
"##;

/// What the generated `AGENTS.md` says.
const AGENTS: &str = "\n\
    ## Reading a body\n\
    \n\
    A handler never parses `ctx.body` itself. It declares a struct with\n\
    `#[derive(zod::Entry)]`, puts the rules on the fields, and calls\n\
    `ctx.body_as()` or `ctx.read()`. The rules are values: a `const`\n\
    shared by two structs is one rule, and `zod::accepts!` makes the\n\
    compiler check a literal against it.\n\
    \n\
    Report every fault, never the first. `Faults` already holds them all\n\
    and `by_name()` groups them per field; a handler that returns after\n\
    the first one makes a person submit the form three times.\n\
    \n\
    Do not write `?` on a `zod::Faults`. The blanket `From` on `Error`\n\
    turns any `std::error::Error` into a 500, and a bad body is a 422.\n\
    `body_as` is the call that gets the status right.\n\
    \n\
    ## Reading a query string\n\
    \n\
    A page that reads its query string declares a struct with\n\
    `#[derive(zod::Entry, brocanth_input::SearchParams)]` and a `Default`,\n\
    names it in the page with `pub type SearchParams = TheStruct;`, and\n\
    reads it with `ctx.search_params()?`. A missing key takes the default;\n\
    a key the struct does not declare is ignored. Give every field a bound\n\
    (`#[text(max = ..)]`, `#[int(min = .., max = ..)]`).\n\
    \n\
    Build every link to the page with `routes::<page>::with(.., &params)`,\n\
    which writes the keys in the struct's order and leaves a default out.\n\
    Never format a query string by hand. To change one value, copy the rest:\n\
    `Params { page: 2, ..params.clone() }`.\n\
    \n\
    A value that breaks its rule is a 400 with a `help:` line. Do not catch\n\
    it and use the default instead. Do not use `#[entry(strict)]` on a\n\
    search params struct: campaign keys arrive on any URL. A route cache\n\
    rule for the page names `routes::<page>::SEARCH_KEYS` with\n\
    `.search_keys(..)`. `src/pages/greeting.rs` is the example, when the\n\
    project has `rsx`.\n";
