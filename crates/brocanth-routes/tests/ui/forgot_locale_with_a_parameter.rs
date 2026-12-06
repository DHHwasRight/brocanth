pub struct Ctx;
pub struct Error;
pub type Handler = Box<dyn Fn(&mut Ctx) -> Result<String, Error> + Send + Sync>;

pub fn page<H>(handler: H) -> Handler
where
    H: Fn(&mut Ctx) -> Result<String, Error> + Send + Sync + 'static,
{
    Box::new(handler)
}

pub fn show(_ctx: &mut Ctx) -> Result<String, Error> {
    Ok(String::new())
}

#[derive(Clone, Copy)]
pub struct Fr;

impl brocanth::routing::LocaleSegment for Fr {
    fn segment(&self) -> &str {
        "fr"
    }
}

brocanth_routes::routes! {
    localized;
    get "/users/{id}" => show;
}

fn main() {
    let ok = routes::users::id::path(Fr, 7);
    let forgot = routes::users::id::path(7);
    let _ = (ok, forgot);
}
