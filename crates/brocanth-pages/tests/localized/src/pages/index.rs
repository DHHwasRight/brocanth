use super::{routes, Ctx, Error, Response};

/// Links to the other pages through their helpers, in this request's
/// locale.
pub fn handle(ctx: &mut Ctx) -> Result<Response, Error> {
    Ok(Response::text(format!(
        "{} {} {}",
        routes::about::path(ctx.locale),
        routes::users::id::path(ctx.locale, 7),
        routes::healthz::path(),
    )))
}
