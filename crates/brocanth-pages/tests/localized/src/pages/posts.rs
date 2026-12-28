use super::{routes, Ctx, Error, Response};

/// What `/posts` reads from its query string.
#[derive(zod::Entry, brocanth_input::SearchParams, Clone, Debug, Default, PartialEq)]
pub struct PostsParams {
    #[text(max = 64)]
    pub tag: Option<String>,
    #[int(min = 1, max = 10_000)]
    pub page: Option<u64>,
}

/// `pages!` reads this alias, and the helper gains `with` and
/// `SEARCH_KEYS`.
pub type SearchParams = PostsParams;

/// Links to its own next page, in this request's locale, with the tag kept.
pub fn handle(ctx: &mut Ctx) -> Result<Response, Error> {
    let params = PostsParams {
        tag: Some("rust & go".into()),
        page: Some(2),
    };
    Ok(Response::text(routes::posts::with(ctx.locale, &params)))
}
