use super::{Ctx, Error, Response};

pub fn handle(_ctx: &mut Ctx) -> Result<Response, Error> {
    Ok(Response::text("about"))
}
