use super::{Ctx, Error, Response};

/// A probe keeps one URL, with no locale segment.
pub const LOCALIZED: bool = false;

pub fn handle(_ctx: &mut Ctx) -> Result<Response, Error> {
    Ok(Response::text("ok"))
}
