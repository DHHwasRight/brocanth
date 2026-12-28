//! `pages!(.., localized)`, compiled and run.
//!
//! The tree is under `tests/localized/src/pages`. Its pages build their
//! links with the helpers, so this file compiling is half the test: each
//! localized helper takes the locale, and the opted-out ones do not. A call
//! that forgets the locale is the compile-fail case in `brocanth-routes`
//! (`tests/ui/forgot_locale.rs`): the same core generator writes both.

#[path = "localized/src/pages/mod.rs"]
mod pages;

use brocanth::routing::{Dispatch, Router, Verb};
use pages::{routes, Ctx, Handler, Locale, Response};

fn call(router: &Router<Handler>, verb: Verb, path: &str, locale: Locale) -> Response {
    match router.dispatch(verb, path) {
        Dispatch::Found { handler, matched } => {
            let params = matched
                .params()
                .iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect();
            let mut ctx = Ctx { params, locale };
            handler(&mut ctx).expect("the handler answers")
        }
        _ => panic!("{verb} {path} is not routed"),
    }
}

#[test]
fn a_localized_helper_puts_the_locale_in_front() {
    assert_eq!(routes::about::path(Locale::Fr), "/fr/about");
    assert_eq!(routes::users::id::path(Locale::En, 7), "/en/users/7");
    assert_eq!(routes::root::path(Locale::Fr), "/fr");
    assert_eq!(
        routes::about::url("https://example.com/", Locale::Fr),
        "https://example.com/fr/about"
    );
    // The locale is borrowed as well as owned.
    let locale = &Locale::En;
    assert_eq!(routes::about::path(locale), "/en/about");
}

#[test]
fn bare_is_the_path_with_no_segment() {
    assert_eq!(routes::about::bare(), "/about");
    assert_eq!(routes::users::id::bare("a b"), "/users/a%20b");
    assert_eq!(routes::root::bare(), "/");
    const { assert!(routes::about::LOCALIZED) };
}

#[test]
fn an_opted_out_page_and_a_file_keep_their_one_path() {
    assert_eq!(routes::healthz::path(), "/healthz");
    assert_eq!(routes::robots_txt::path(), "/robots.txt");
    const { assert!(!pages::healthz::LOCALIZED) };
}

#[test]
fn the_localized_templates_name_every_page_that_takes_a_segment() {
    assert_eq!(
        pages::LOCALIZED_TEMPLATES,
        ["/about", "/", "/posts", "/users/{id}"]
    );
    // The file route needs no row: the hook keeps files out on its own.
    assert_eq!(pages::UNLOCALIZED_TEMPLATES, ["/healthz"]);
}

#[test]
fn the_table_still_answers_at_the_bare_routes() {
    // The i18n hook takes the segment off before dispatch, so the table
    // holds bare routes; only the links carry the segment.
    let router = pages::router().expect("the pages produce a table");
    let home = call(&router, Verb::Get, "/", Locale::Fr);
    assert_eq!(home.body, "/fr/about /fr/users/7 /healthz");

    let posted = call(&router, Verb::Post, "/users/7", Locale::Fr);
    assert_eq!(posted.status, 303);
    assert_eq!(posted.location.as_deref(), Some("/fr/users/7"));
}

#[test]
fn a_page_with_search_params_gets_a_typed_with_under_the_locale() {
    use pages::posts::PostsParams;

    // Every field at its default: the path alone, no `?`.
    assert_eq!(
        routes::posts::with(Locale::Fr, &PostsParams::default()),
        "/fr/posts"
    );
    // The keys in declaration order, whatever order the struct is built in;
    // `&` and the space encoded.
    let params = PostsParams {
        page: Some(3),
        tag: Some("rust & go".into()),
    };
    assert_eq!(
        routes::posts::with(Locale::En, &params),
        "/en/posts?tag=rust%20%26%20go&page=3"
    );
    // A default left out.
    let first = PostsParams {
        page: None,
        ..params.clone()
    };
    assert_eq!(
        routes::posts::with(Locale::En, &first),
        "/en/posts?tag=rust%20%26%20go"
    );
    // `path` keeps its signature.
    assert_eq!(routes::posts::path(Locale::Fr), "/fr/posts");
    assert_eq!(routes::posts::SEARCH_KEYS, ["tag", "page"]);
}

#[test]
fn what_with_writes_reads_back_as_the_same_value() {
    use pages::posts::PostsParams;

    let params = PostsParams {
        tag: Some("été=1&x#".into()),
        page: Some(10_000),
    };
    let url = routes::posts::with(Locale::Fr, &params);
    let query = url.split_once('?').map_or("", |(_, q)| q);
    let read: PostsParams = brocanth_input::search::read(query).expect("it reads back");
    assert_eq!(read, params);
}

#[test]
fn the_page_links_to_itself_through_with() {
    let router = pages::router().expect("the pages produce a table");
    let page = call(&router, Verb::Get, "/posts", Locale::Fr);
    assert_eq!(page.body, "/fr/posts?tag=rust%20%26%20go&page=2");
}
