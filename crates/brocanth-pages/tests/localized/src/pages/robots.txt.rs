use super::{Ctx, Error, Response};

/// A file: the i18n hook never gives it a segment, so neither does its
/// helper.
pub fn handle(_ctx: &mut Ctx) -> Result<Response, Error> {
    Ok(Response::text("User-agent: *"))
}
