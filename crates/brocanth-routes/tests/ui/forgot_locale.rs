pub struct Ctx;
pub struct Error;
pub type Handler = Box<dyn Fn(&mut Ctx) -> Result<String, Error> + Send + Sync>;

pub fn page<H>(handler: H) -> Handler
where
    H: Fn(&mut Ctx) -> Result<String, Error> + Send + Sync + 'static,
{
    Box::new(handler)
}

pub fn about(_ctx: &mut Ctx) -> Result<String, Error> {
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
    get "/about" => about;
}

fn main() {
    let ok = routes::about::path(Fr);
    let forgot = routes::about::path();
    let _ = (ok, forgot);
}
