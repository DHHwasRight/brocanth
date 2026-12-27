//! The file widget: a page under each record that shows a file field, with
//! a preview, a remove box per file and an upload. Feature `attachments`.
//!
//! ```ignore
//! use brocanth_admin_model::attachments::{file_page, Links};
//!
//! let photos = late.cell(|ctx: &Ctx| ctx.provided::<Attachments, _>().cloned());
//! let config = AdminConfig::new().model("post", |m| {
//!     m.record_page_async("photos", "Photos", file_page(PHOTOS, photos, links))
//! });
//! ```
//!
//! # Why a page, not a field of the edit form
//!
//! A browser cannot fill a file input again. On the edit form, a 422 for
//! another field would drop the upload, and the admin's first rule is that
//! a refused form keeps what was typed (`docs/attachments.md` A11). On a
//! page of its own the file is the only thing posted.
//!
//! # The rules
//!
//! - **The record's rules.** The admin asks them before the page runs:
//!   reading it is `ViewDetail` and the view rule, a POST is `Update` and
//!   the update rule. A person who may not update sees no form.
//! - **The inline names.** Each file posts `{field}-{n}-pk` and, ticked,
//!   `{field}-{n}-delete`; a new file posts `{field}-new`. Each key is
//!   checked against the record's files before the first write, so a
//!   forged key changes nothing.
//! - **No script.** A plain multipart form. Its CSRF field comes first, so
//!   the check reads it before the file part.

use std::sync::Arc;

use brocanth_admin::late::Late;
use brocanth_admin::panel::{PageCx, PageFuture, PanelPage};
use brocanth_admin::AdminError;
use brocanth_attachments::policy::{Entity, Value};
use brocanth_attachments::{escape, AttachError, Attachment, Attachments, Field, Kind, Source};

/// The links a file shows on the page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Links {
    /// The download route with a token.
    pub download: String,
    /// A thumbnail to show, for an image; `None` shows a link only.
    pub preview: Option<String>,
}

/// Makes the links of one file: the application's, because the routes and
/// the token service are the application's.
pub type LinkFn = Arc<dyn Fn(&Attachment) -> Links + Send + Sync>;

/// A page under each record that edits the file field `field`: give it to
/// `ModelAdmin::record_page_async`. `attachments` is filled from the first
/// request (`LateCells::cell`); `links` writes each file's URLs.
pub fn file_page<E, F>(
    field: F,
    attachments: Late<Attachments>,
    links: LinkFn,
) -> impl for<'a> Fn(PageCx<'a>) -> PageFuture<'a> + Send + Sync + 'static
where
    E: Entity + 'static,
    F: Field<E> + Send + Sync + 'static,
{
    let field = Arc::new(field);
    move |cx: PageCx<'_>| {
        let field = Arc::clone(&field);
        let attachments = attachments.clone();
        let links = Arc::clone(&links);
        Box::pin(async move {
            let store = attachments.require("attachments")?;
            render::<E, F>(&cx, field.as_ref(), store, links.as_ref()).await
        })
    }
}

async fn render<E: Entity, F: Field<E>>(
    cx: &PageCx<'_>,
    field: &F,
    store: &Attachments,
    links: &(dyn Fn(&Attachment) -> Links + Send + Sync),
) -> Result<Option<PanelPage>, AdminError> {
    let Some(key) = cx.key() else {
        return Ok(None);
    };
    let request = cx.request();
    if !request.path.is_empty() {
        return Ok(None);
    }
    let record = Value::Text(key.to_text());
    let trusted = store.trusted();
    let files = trusted
        .list::<E, F>(field, record.clone())
        .await
        .map_err(failed)?;
    let name = field.name();
    let mut errors = Vec::new();

    if request.post {
        // Every row first: a key of another record, or of none, is a
        // forged form, and nothing is written.
        let mut remove = Vec::new();
        for (posted, pk) in request.submission.pairs() {
            let Some(n) = posted
                .strip_prefix(&format!("{name}-"))
                .and_then(|rest| rest.strip_suffix("-pk"))
            else {
                continue;
            };
            match files.iter().find(|f| f.id.to_string() == *pk) {
                Some(file) if request.submission.has(&format!("{name}-{n}-delete")) => {
                    remove.push(file.id);
                }
                Some(_) => {}
                None => errors.push(
                    "This form names a file the record does not hold: reload the page.".to_string(),
                ),
            }
        }
        if !errors.is_empty() {
            remove.clear();
        }
        for id in remove {
            trusted
                .detach::<E, F>(field, record.clone(), id)
                .await
                .map_err(failed)?;
        }
        let new = request
            .submission
            .file(&format!("{name}-new"))
            .filter(|_| errors.is_empty());
        if let Some(file) = new {
            let source = Source::upload(file.bytes.clone(), &file.filename, &file.declared_type);
            match trusted.attach::<E, F>(field, record.clone(), source).await {
                Ok(_) => {}
                Err(e @ (AttachError::Full { .. } | AttachError::Gone)) => {
                    errors.push(e.to_string());
                }
                Err(e) => return Err(failed(e)),
            }
        }
        if errors.is_empty() {
            return Ok(Some(PanelPage::redirect(request.url(""))));
        }
    }

    let files = trusted.list::<E, F>(field, record).await.map_err(failed)?;
    let mut html = String::new();
    for error in &errors {
        html.push_str(&format!(
            "<p class=\"errorlist\" role=\"alert\">{}</p>",
            escape(error.lines().next().unwrap_or(error))
        ));
    }
    let can_act = request.can_act;
    if can_act {
        html.push_str(&format!(
            "<form method=\"post\" action=\"{}\" enctype=\"multipart/form-data\">",
            escape(&request.url(""))
        ));
    }
    if files.is_empty() {
        html.push_str("<p>No file.</p>");
    }
    html.push_str("<ul class=\"files\">");
    for (n, file) in files.iter().enumerate() {
        let link = links(file);
        let label = escape(&file.label());
        html.push_str("<li>");
        match &link.preview {
            Some(src) if file.is_image() => html.push_str(&format!(
                "<a href=\"{}\"><img src=\"{}\" alt=\"{label}\"></a> ",
                escape(&link.download),
                escape(src)
            )),
            _ => html.push_str(&format!(
                "<a href=\"{}\">{label}</a> ",
                escape(&link.download)
            )),
        }
        if can_act {
            html.push_str(&format!(
                "<input type=\"hidden\" name=\"{name}-{n}-pk\" value=\"{}\">\
                 <label><input type=\"checkbox\" name=\"{name}-{n}-delete\"> Remove</label>",
                file.id
            ));
        }
        html.push_str("</li>");
    }
    html.push_str("</ul>");
    if can_act {
        let room = match field.kind() {
            Kind::One => true,
            Kind::Many(max) => files.len() < max as usize,
        };
        if room {
            let verb = match (field.kind(), files.is_empty()) {
                (Kind::One, false) => "Replace with",
                _ => "Add",
            };
            html.push_str(&format!(
                "<p><label>{verb} <input type=\"file\" name=\"{name}-new\"></label></p>"
            ));
        }
        html.push_str("<button type=\"submit\">Save</button></form>");
    }
    Ok(Some(PanelPage::body(name.to_string(), html)))
}

fn failed(e: AttachError) -> AdminError {
    AdminError::Config(e.to_string())
}
