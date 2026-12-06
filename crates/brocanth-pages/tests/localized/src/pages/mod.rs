//! A page tree with per-language URLs: `pages!(.., localized)`.
//!
//! A generated project with `i18n-routing` writes the same call. This file
//! defines only what `pages!` names, and a `Locale` that stands in for the
//! one `brocanth-i18n`'s build script writes.

brocanth_pages::pages!("tests/localized/src/pages", localized);

use brocanth::routing::{BuildError, Router, Verb};

/// The project's locale. The `i18n-routing` module writes this impl.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locale {
    En,
    Fr,
}

impl brocanth::routing::LocaleSegment for Locale {
    fn segment(&self) -> &str {
        match self {
            Locale::En => "en",
            Locale::Fr => "fr",
        }
    }
}

/// What a handler is given.
pub struct Ctx {
    pub params: Vec<(String, String)>,
    /// The locale the path named. The i18n hook sets it in a project.
    pub locale: Locale,
}

impl Ctx {
    pub fn require(&self, name: &str) -> Result<&str, Error> {
        self.params
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .ok_or(Error)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub location: Option<String>,
    pub body: String,
}

impl Response {
    pub fn text(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            location: None,
            body: body.into(),
        }
    }
}

#[derive(Debug)]
pub struct Error;

pub trait IntoResponse {
    fn into_response(self) -> Response;
}

impl IntoResponse for Response {
    fn into_response(self) -> Response {
        self
    }
}

pub type Handler = Box<dyn Fn(&mut Ctx) -> Result<Response, Error> + Send + Sync>;

pub fn page<H, T>(handler: H) -> Handler
where
    H: Fn(&mut Ctx) -> Result<T, Error> + Send + Sync + 'static,
    T: IntoResponse,
{
    Box::new(move |ctx| handler(ctx).map(IntoResponse::into_response))
}
