pub struct Ctx;
pub struct Error;
pub type Handler = Box<dyn Fn(&mut Ctx) -> Result<String, Error> + Send + Sync>;

pub fn page<H>(handler: H) -> Handler
where
    H: Fn(&mut Ctx) -> Result<String, Error> + Send + Sync + 'static,
{
    Box::new(handler)
}

pub fn posts(_ctx: &mut Ctx) -> Result<String, Error> {
    Ok(String::new())
}

pub fn tags(_ctx: &mut Ctx) -> Result<String, Error> {
    Ok(String::new())
}

#[derive(Default)]
pub struct PostsParams {
    pub page: u64,
}

#[derive(Default)]
pub struct TagsParams {
    pub page: u64,
}

impl brocanth::routing::SearchParams for PostsParams {
    const KEYS: &'static [&'static str] = &["page"];
    fn write(&self, out: &mut String) {
        out.push_str(&format!("page={}", self.page));
    }
}

impl brocanth::routing::SearchParams for TagsParams {
    const KEYS: &'static [&'static str] = &["page"];
    fn write(&self, out: &mut String) {
        out.push_str(&format!("page={}", self.page));
    }
}

brocanth_routes::routes! {
    get "/posts" => posts, search: PostsParams;
    get "/tags" => tags, search: TagsParams;
}

fn main() {
    let ok = routes::posts::with(&PostsParams::default());
    let wrong = routes::posts::with(&TagsParams::default());
    let _ = (ok, wrong);
}
