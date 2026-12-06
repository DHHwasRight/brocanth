use crate::pages::{routes, Ctx, Error, Response};

pub fn handle(ctx: &mut Ctx) -> Result<Response, Error> {
    Ok(Response::text(format!("user {}", ctx.require("id")?)))
}

/// A redirect after a form keeps the locale with no extra hop.
pub fn handle_post(ctx: &mut Ctx) -> Result<Response, Error> {
    let target = routes::users::id::path(ctx.locale, ctx.require("id")?);
    Ok(Response {
        status: 303,
        location: Some(target),
        body: String::new(),
    })
}
