//! The document, as a tab in `brocanth-admin`.
//!
//! PocketBase's dashboard has an API preview generated from the collections.
//! This is the same screen, generated from the route table, and it needs no
//! read this crate did not already have: the document is built and validated
//! in [`Plugin::configure`](brocanth::plugin_api::Plugin::configure), and
//! [`document_of`](crate::document_of) hands it over.
//!
//! # Two screens
//!
//! **The list.** Every operation, ordered by path and then by the order the
//! verbs are declared in, with its verb, its path, its summary and its tags.
//! Sorted by path rather than grouped by tag, because the question an
//! operator asks this screen is "what is at `/posts/{id}`", and a tag is a
//! documentation choice the application may not have made at all.
//!
//! **One operation.** Its parameters, its request body and its responses,
//! each with the schema named rather than printed. A schema is a tree and
//! this is a preview; the name is the thing a reader can then search the
//! JSON for, and the JSON is one route away.
//!
//! # No try-it console
//!
//! The crate documentation refuses one and the reason holds twice over here:
//! an "Execute" button inside a backoffice is a request-forwarding endpoint
//! with an operator's cookies on it. This tab renders what the document
//! says, and sends nothing.
//!
//! # Across the backoffice wire
//!
//! [`ApiData`] is the tab's data contract (docs/backoffice.md §8.4, S9):
//! the list of operations, and one operation, as the screens show them.
//! Serde is on these views only, not on the document's types. A document
//! implements it in the application; [`RemoteApi`] reads it through the
//! backoffice wire, and [`ApiServe`] answers there. Both calls need
//! `api.read`. The backoffice binary keeps the list for the process: the
//! document is built at start and does not change (§8.3, S6).
//!
//! # Read only
//!
//! A document is derived from the route table at startup. Nothing on this
//! screen could change it that would not be a lie by the next deploy, so
//! the panel ignores
//! [`PanelRequest::can_act`](brocanth_admin::panel::PanelRequest::can_act):
//! there is nothing to hide from a reader who may not act.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use brocanth::routing::Verb;
use brocanth_admin::admin::AdminError;
use brocanth_admin::late::Late;
use brocanth_admin::panel::remote::{PanelServe, PanelWire};
use brocanth_admin::panel::{Panel, PanelPage, PanelRequest};
use brocanth_admin::policy::{Level, Principal};
use brocanth_admin::view::render;
use serde::{Deserialize, Serialize};

use crate::document::{Document, Operation, Parameter, PathItem};
use crate::json::Json;
use crate::schema::Schema;

/// The tab's key when nothing says else: its RBAC resource, and its name
/// on the backoffice wire.
pub const TAB: &str = "api";

/// What the API tab reads (docs/backoffice.md §8.4, S9).
#[async_trait]
pub trait ApiData: Send + Sync + 'static {
    /// Every operation, ordered by path then by verb.
    ///
    /// # Errors
    ///
    /// The failure as text, with a `help:` line.
    async fn list(&self, who: &Principal<'_>) -> Result<ApiList, String>;

    /// The operation with this `operationId`, or `None`.
    ///
    /// # Errors
    ///
    /// The failure as text, with a `help:` line.
    async fn operation(
        &self,
        who: &Principal<'_>,
        id: &str,
    ) -> Result<Option<ApiOperation>, String>;
}

/// The list, as the screen shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiList {
    /// The document's title.
    pub title: String,
    /// Its version.
    pub version: String,
    /// "12 operations over 7 paths".
    pub counted: String,
    /// The declared servers, each as one line.
    pub servers: Vec<String>,
    /// Every operation.
    pub rows: Vec<ApiRow>,
}

/// One operation on the list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiRow {
    /// `GET`.
    pub verb: String,
    /// `/posts/{id}`.
    pub path: String,
    /// What it does, or empty.
    pub summary: String,
    /// The `operationId`.
    pub operation_id: String,
    /// Its tags, comma separated.
    pub tags: String,
    /// Whether the document marks it deprecated.
    pub deprecated: bool,
}

/// One operation, as its screen shows it: its parameters, its request body
/// and its responses, each schema named.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiOperation {
    /// `GET`.
    pub verb: String,
    /// `/posts/{id}`.
    pub path: String,
    /// The `operationId`.
    pub operation_id: String,
    /// What it does, or empty.
    pub summary: String,
    /// The long form, or empty.
    pub description: String,
    /// Its tags, comma separated, or empty.
    pub tags: String,
    /// Whether the document marks it deprecated.
    pub deprecated: bool,
    /// What the document says about authentication, in a sentence.
    pub security: String,
    /// Its parameters.
    pub parameters: Vec<ParamRow>,
    /// Its request body, one row per media type.
    pub request_body: Vec<BodyRow>,
    /// Its responses.
    pub responses: Vec<ResponseRow>,
}

#[async_trait]
impl ApiData for Document {
    async fn list(&self, _who: &Principal<'_>) -> Result<ApiList, String> {
        Ok(list_of(self))
    }

    async fn operation(
        &self,
        _who: &Principal<'_>,
        id: &str,
    ) -> Result<Option<ApiOperation>, String> {
        Ok(operation_of(self, id))
    }
}

/// One call of the API contract, as the wire carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiCall {
    /// [`ApiData::list`]. Needs `api.read`.
    List,
    /// [`ApiData::operation`]. Needs `api.read`.
    Operation {
        /// The `operationId`.
        id: String,
    },
}

/// What an [`ApiCall`] answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiAnswer {
    /// To `List`.
    List(ApiList),
    /// To `Operation`.
    Operation(Option<ApiOperation>),
}

/// The data side of the API tab on the backoffice wire.
pub struct ApiServe(Arc<dyn ApiData>);

impl ApiServe {
    /// Serves `data`.
    pub fn new(data: Arc<dyn ApiData>) -> ApiServe {
        ApiServe(data)
    }

    /// As the wire server takes it.
    pub fn shared(self) -> Arc<dyn PanelServe> {
        Arc::new(self)
    }
}

impl std::fmt::Debug for ApiServe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiServe")
    }
}

fn decode(call: &str) -> Result<ApiCall, String> {
    serde_json::from_str(call).map_err(|e| format!("an API call did not decode: {e}"))
}

#[async_trait]
impl PanelServe for ApiServe {
    fn level(&self, call: &str) -> Result<Level, String> {
        decode(call).map(|_| Level::Read)
    }

    async fn serve(&self, who: &Principal<'_>, call: &str) -> Result<String, String> {
        let answer = match decode(call)? {
            ApiCall::List => ApiAnswer::List(self.0.list(who).await?),
            ApiCall::Operation { id } => ApiAnswer::Operation(self.0.operation(who, &id).await?),
        };
        serde_json::to_string(&answer).map_err(|e| format!("an API answer did not encode: {e}"))
    }
}

/// The document in a cell, as the wire's data side reads it.
struct LateDocument(Late<Arc<Document>>);

impl LateDocument {
    fn document(&self) -> Result<Arc<Document>, String> {
        self.0.get().cloned().ok_or_else(|| {
            "the OpenAPI document is not built in this application yet
help: register the              openapi plugin, which puts the document on the request context"
                .to_string()
        })
    }
}

#[async_trait]
impl ApiData for LateDocument {
    async fn list(&self, who: &Principal<'_>) -> Result<ApiList, String> {
        self.document()?.list(who).await
    }

    async fn operation(
        &self,
        who: &Principal<'_>,
        id: &str,
    ) -> Result<Option<ApiOperation>, String> {
        self.document()?.operation(who, id).await
    }
}

/// The API tab's data in another process, through the backoffice wire. It
/// keeps the list for the process once it read it (S6).
pub struct RemoteApi {
    wire: Arc<dyn PanelWire>,
    tab: String,
    list: OnceLock<ApiList>,
}

impl RemoteApi {
    /// The document behind `wire`, at the tab `tab`.
    pub fn new(wire: Arc<dyn PanelWire>, tab: impl Into<String>) -> RemoteApi {
        RemoteApi {
            wire,
            tab: tab.into(),
            list: OnceLock::new(),
        }
    }

    async fn ask(&self, who: &Principal<'_>, call: &ApiCall) -> Result<ApiAnswer, String> {
        let text =
            serde_json::to_string(call).map_err(|e| format!("an API call did not encode: {e}"))?;
        let answer = self.wire.send(who, &self.tab, text).await?;
        serde_json::from_str(&answer).map_err(|e| format!("an API answer did not decode: {e}"))
    }
}

impl std::fmt::Debug for RemoteApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteApi")
    }
}

#[async_trait]
impl ApiData for RemoteApi {
    async fn list(&self, who: &Principal<'_>) -> Result<ApiList, String> {
        // Read once per process (S6): the document is built at start and
        // does not change. The first read is checked on the data side;
        // after it, the admin's policy (`api.read`) gates the screen.
        if let Some(list) = self.list.get() {
            return Ok(list.clone());
        }
        match self.ask(who, &ApiCall::List).await? {
            ApiAnswer::List(list) => Ok(self.list.get_or_init(|| list).clone()),
            ApiAnswer::Operation(_) => {
                Err("the data side answered a list with one operation".into())
            }
        }
    }

    async fn operation(
        &self,
        who: &Principal<'_>,
        id: &str,
    ) -> Result<Option<ApiOperation>, String> {
        let call = ApiCall::Operation { id: id.to_string() };
        match self.ask(who, &call).await? {
            ApiAnswer::Operation(op) => Ok(op),
            ApiAnswer::List(_) => Err("the data side answered an operation with the list".into()),
        }
    }
}

/// The panel's stylesheet, built from `style/panel.css`. Inlined by the
/// header, which both screens draw. See `style/README.md`.
pub(crate) const STYLE: &str = include_str!("admin.css");

/// The document as a tab.
///
/// ```ignore
/// AdminConfig::new().panel(ApiPanel::new(openapi.shared()))
/// ```
///
/// `openapi` is the [`OpenApiPlugin`](crate::OpenApiPlugin) the application
/// built, and [`shared`](crate::OpenApiPlugin::shared) is the handle that
/// outlives a borrow of it. A plugin that is handed
/// [`Services`](brocanth::plugin_api::Services) instead reaches the same
/// document through [`document_of`](crate::document_of).
pub struct ApiPanel {
    source: Source,
    key: String,
    label: String,
}

/// Where the tab reads the document.
enum Source {
    /// Set at build, or by the admin from the first request that carries
    /// it ([`ApiPanel::late`]).
    Document(Late<Arc<Document>>),
    /// Any data side: another process, through the wire.
    Data(Arc<dyn ApiData>),
}

impl ApiPanel {
    /// The panel, at `api`, labelled "API".
    pub fn new(document: Arc<Document>) -> Self {
        Self {
            source: Source::Document(Late::ready(document)),
            key: TAB.to_string(),
            label: "API".to_string(),
        }
    }

    /// The panel over a document that arrives later, in `cell`.
    ///
    /// For a generated admin, which builds its tabs before the plugin
    /// derives the document. The admin fills the cell from the first
    /// request that carries the document. Until then, the tab is the
    /// admin's 404.
    pub fn late(cell: Late<Arc<Document>>) -> Self {
        Self {
            source: Source::Document(cell),
            key: TAB.to_string(),
            label: "API".to_string(),
        }
    }

    /// The panel over any [`ApiData`]: [`RemoteApi`] in the backoffice
    /// binary, which reads the application's document through the wire.
    pub fn over(data: Arc<dyn ApiData>) -> Self {
        Self {
            source: Source::Data(data),
            key: TAB.to_string(),
            label: "API".to_string(),
        }
    }

    /// The data the screens read, or `None` while the document has not
    /// arrived.
    fn data(&self) -> Option<Arc<dyn ApiData>> {
        match &self.source {
            Source::Document(cell) => cell.get().cloned().map(|doc| doc as Arc<dyn ApiData>),
            Source::Data(data) => Some(Arc::clone(data)),
        }
    }

    /// A different key, for an application that already has an `api` model.
    #[must_use]
    pub fn at(mut self, key: impl Into<String>) -> Self {
        self.key = key.into();
        self
    }

    /// A different tab label.
    #[must_use]
    pub fn labelled(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    // ------------------------------------------------------------ screens

    fn operations(&self, list: ApiList, r: &PanelRequest<'_>) -> Result<PanelPage, AdminError> {
        let ctx = OperationsCtx {
            title: list.title,
            version: list.version,
            counted: list.counted,
            servers: list.servers,
            rows: list
                .rows
                .into_iter()
                .map(|row| OperationRow {
                    href: r.url(&format!("op/{}", row.operation_id)),
                    verb: row.verb,
                    path: row.path,
                    summary: row.summary,
                    operation_id: row.operation_id,
                    tags: row.tags,
                    deprecated: row.deprecated,
                })
                .collect(),
        };
        let html = render(
            &|ctx: &OperationsCtx, w: &mut rsx::Writer<'_>| {
                use rsx::Template as _;
                crate::admin_templates::operations::Operations { ctx }.render(w)
            },
            &ctx,
        )?;
        Ok(PanelPage::body("API", html))
    }

    fn operation(&self, op: ApiOperation, r: &PanelRequest<'_>) -> Result<PanelPage, AdminError> {
        let title = format!("{} {}", op.verb, op.path);
        let ctx = OperationCtx {
            back_href: r.url(""),
            verb: op.verb,
            path: op.path,
            operation_id: op.operation_id,
            summary: op.summary,
            description: op.description,
            tags: op.tags,
            deprecated: op.deprecated,
            security: op.security,
            parameters: op.parameters,
            request_body: op.request_body,
            responses: op.responses,
        };
        let html = render(
            &|ctx: &OperationCtx, w: &mut rsx::Writer<'_>| {
                use rsx::Template as _;
                crate::admin_templates::operation::OperationPage { ctx }.render(w)
            },
            &ctx,
        )?;
        Ok(PanelPage::body(title, html))
    }
}

/// The list of `doc`, as the screen shows it.
fn list_of(doc: &Document) -> ApiList {
    // Sorted before the rows are built, so the ordering key -- where the
    // verb comes in `Verb::ALL` -- never has to be carried into a view the
    // template would then have to ignore.
    let mut found: Vec<(&str, Verb, &Operation)> = doc
        .paths
        .iter()
        .flat_map(|(path, item)| {
            item.operations
                .iter()
                .map(move |(verb, op)| (path.as_str(), *verb, op))
        })
        .collect();
    found.sort_by_key(|(path, verb, _)| (*path, verb.index()));
    let rows: Vec<ApiRow> = found
        .iter()
        .map(|(path, verb, op)| row(path, *verb, op))
        .collect();
    ApiList {
        title: doc.info.title.clone(),
        version: doc.info.version.clone(),
        counted: counted(rows.len(), doc.paths.len()),
        servers: doc
            .servers
            .iter()
            .map(|s| match &s.description {
                Some(text) => format!("{} — {text}", s.url),
                None => s.url.clone(),
            })
            .collect(),
        rows,
    }
}

/// The operation `id` of `doc`, as its screen shows it.
fn operation_of(doc: &Document, id: &str) -> Option<ApiOperation> {
    let (path, item, verb, op) = find(doc, id)?;
    Some(ApiOperation {
        verb: verb.as_str().to_string(),
        path: path.to_string(),
        operation_id: op.operation_id.clone(),
        summary: op.summary.clone().unwrap_or_default(),
        description: op.description.clone().unwrap_or_default(),
        tags: op.tags.join(", "),
        deprecated: op.deprecated,
        security: security(op, doc),
        parameters: item
            .effective_parameters(op)
            .into_iter()
            .map(param_row)
            .collect(),
        request_body: op
            .request_body
            .iter()
            .flat_map(|body| {
                body.content.iter().map(move |(media_type, media)| BodyRow {
                    media_type: media_type.clone(),
                    schema: type_name(&media.schema),
                    required: yes_no(body.required),
                })
            })
            .collect(),
        responses: op
            .responses
            .iter()
            .map(|(status, response)| ResponseRow {
                status: status.clone(),
                description: response.description.clone(),
                content: match response.content.is_empty() {
                    true => "no body".to_string(),
                    false => response
                        .content
                        .iter()
                        .map(|(media_type, media)| {
                            format!("{media_type} · {}", type_name(&media.schema))
                        })
                        .collect::<Vec<_>>()
                        .join(", "),
                },
            })
            .collect(),
    })
}

/// The operation with this id, wherever it is in the document.
///
/// An `operationId` is unique across a valid document — the builder
/// refuses a duplicate — so this is a lookup and not a search with a
/// tie-break.
fn find<'a>(doc: &'a Document, id: &str) -> Option<(&'a str, &'a PathItem, Verb, &'a Operation)> {
    doc.paths.iter().find_map(|(path, item)| {
        item.operations
            .iter()
            .find(|(_, op)| op.operation_id == id)
            .map(|(verb, op)| (path.as_str(), item, *verb, op))
    })
}

#[async_trait]
impl Panel for ApiPanel {
    fn key(&self) -> &str {
        &self.key
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn serve(&self) -> Option<Arc<dyn PanelServe>> {
        match &self.source {
            Source::Document(cell) => {
                Some(ApiServe::new(Arc::new(LateDocument(cell.clone()))).shared())
            }
            Source::Data(_) => None,
        }
    }

    fn remote(&self, wire: Arc<dyn PanelWire>) -> Option<Arc<dyn Panel>> {
        Some(Arc::new(
            ApiPanel::over(Arc::new(RemoteApi::new(wire, self.key.clone())))
                .at(self.key.clone())
                .labelled(self.label.clone()),
        ))
    }

    async fn render(&self, r: PanelRequest<'_>) -> Result<Option<PanelPage>, AdminError> {
        // A document is read-only, so a POST is not a screen this panel
        // serves and the admin turns it into a 404.
        if r.post {
            return Ok(None);
        }
        let Some(data) = self.data() else {
            return Ok(None);
        };
        let who = r.principal;
        let failed = |e: String| {
            Ok(Some(PanelPage::body(
                "API",
                format!(
                    "<p role=\"alert\">The document could not be read: {}</p>",
                    escape(&e)
                ),
            )))
        };
        match r.path.split_once('/') {
            None if r.path.is_empty() => match data.list(&who).await {
                Ok(list) => self.operations(list, &r).map(Some),
                Err(e) => failed(e),
            },
            Some(("op", id)) => match data.operation(&who, id).await {
                Ok(Some(op)) => self.operation(op, &r).map(Some),
                Ok(None) => Ok(None),
                Err(e) => failed(e),
            },
            _ => Ok(None),
        }
    }
}

// ---------------------------------------------------------------------------
// Reading the document into what a screen prints
// ---------------------------------------------------------------------------

fn row(path: &str, verb: Verb, op: &Operation) -> ApiRow {
    ApiRow {
        verb: verb.as_str().to_string(),
        path: path.to_string(),
        summary: op.summary.clone().unwrap_or_default(),
        operation_id: op.operation_id.clone(),
        tags: op.tags.join(", "),
        deprecated: op.deprecated,
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn param_row(p: &Parameter) -> ParamRow {
    ParamRow {
        name: p.name.clone(),
        location: p.location.as_str().to_string(),
        required: yes_no(p.required),
        schema: type_name(&p.schema),
        description: p.description.clone().unwrap_or_default(),
    }
}

/// "12 operations over 7 paths", in whichever singular the numbers need.
fn counted(operations: usize, paths: usize) -> String {
    let ops = match operations {
        1 => "1 operation".to_string(),
        n => format!("{n} operations"),
    };
    let paths = match paths {
        1 => "1 path".to_string(),
        n => format!("{n} paths"),
    };
    format!("{ops} over {paths}")
}

/// What the document says about authentication for this operation.
///
/// An operation with no `security` of its own inherits the document's, and
/// an empty list is the OpenAPI spelling of "this one is public". Both of
/// those are invisible in the JSON unless you know the rule, which is
/// exactly why a preview should say them out loud.
fn security(op: &Operation, doc: &Document) -> String {
    let (requirements, inherited) = match &op.security {
        Some(own) => (own.as_slice(), false),
        None => (doc.security.as_slice(), true),
    };
    if requirements.is_empty() {
        return match inherited {
            true => "None. The document declares none either.".to_string(),
            false => "None. This operation is declared public.".to_string(),
        };
    }
    let named = requirements
        .iter()
        .map(|r| match r.scopes.is_empty() {
            true => r.scheme.clone(),
            false => format!("{} ({})", r.scheme, r.scopes.join(", ")),
        })
        .collect::<Vec<_>>()
        .join(" or ");
    match inherited {
        true => format!("{named} — inherited from the document"),
        false => named,
    }
}

fn yes_no(value: bool) -> String {
    match value {
        true => "required".to_string(),
        false => "optional".to_string(),
    }
}

/// A schema as one readable word.
///
/// Read off the rendered JSON rather than off the `Schema`, because
/// [`Schema`]'s fields are private and `to_json` is the shape this crate
/// has already committed to. A `$ref` answers with the component's name,
/// which is the string a reader can then search the document for.
fn type_name(schema: &Schema) -> String {
    name_of(&schema.to_json())
}

fn name_of(value: &Json) -> String {
    if let Some(reference) = value.get("$ref").and_then(Json::as_str) {
        return reference
            .rsplit('/')
            .next()
            .unwrap_or(reference)
            .to_string();
    }
    if let Some(items) = value.get("items") {
        return format!("{}[]", name_of(items));
    }
    for keyword in ["oneOf", "anyOf", "allOf"] {
        if let Some(Json::Array(parts)) = value.get(keyword) {
            let joined = parts.iter().map(name_of).collect::<Vec<_>>().join(" | ");
            return match keyword {
                "allOf" => format!("all of {joined}"),
                _ => joined,
            };
        }
    }
    let base = match value.get("type") {
        Some(Json::Str(name)) => name.clone(),
        // `["string", "null"]` is how 3.1 spells a nullable string.
        Some(Json::Array(parts)) => {
            let mut names: Vec<&str> = parts.iter().filter_map(Json::as_str).collect();
            let nullable = names.contains(&"null");
            names.retain(|n| *n != "null");
            let joined = match names.is_empty() {
                true => "null".to_string(),
                false => names.join(" | "),
            };
            match nullable && !names.is_empty() {
                true => format!("{joined} or null"),
                false => joined,
            }
        }
        _ => "any".to_string(),
    };
    match value.get("format").and_then(Json::as_str) {
        Some(format) => format!("{base} ({format})"),
        None => base,
    }
}

// ---------------------------------------------------------------------------
// What the templates are given
// ---------------------------------------------------------------------------
//
// Every field is already a string the screen prints. No formatting happens
// in a template, which is what lets somebody replace one without
// reimplementing the sentences above.

/// One operation, as a row on the list.
pub struct OperationRow {
    /// `GET`.
    pub verb: String,
    /// `/posts/{id}`.
    pub path: String,
    /// What it does, or empty when the application did not say.
    pub summary: String,
    /// The `operationId`.
    pub operation_id: String,
    /// Its tags, comma separated.
    pub tags: String,
    /// Whether the document marks it deprecated.
    pub deprecated: bool,
    /// The detail screen.
    pub href: String,
}

/// The list.
pub struct OperationsCtx {
    /// The document's title.
    pub title: String,
    /// Its version.
    pub version: String,
    /// "12 operations over 7 paths".
    pub counted: String,
    /// The declared servers, each as one line.
    pub servers: Vec<String>,
    /// Every operation, ordered by path then by verb.
    pub rows: Vec<OperationRow>,
}

/// One parameter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamRow {
    /// Its name.
    pub name: String,
    /// `path`, `query`, `header` or `cookie`.
    pub location: String,
    /// "required" or "optional".
    pub required: String,
    /// Its type, as one word.
    pub schema: String,
    /// What the document says about it.
    pub description: String,
}

/// One media type of a request body.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BodyRow {
    /// `application/json`.
    pub media_type: String,
    /// Its schema, as one word.
    pub schema: String,
    /// "required" or "optional".
    pub required: String,
}

/// One response.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseRow {
    /// `200`, or `default`.
    pub status: String,
    /// What it means.
    pub description: String,
    /// Its media types and their schemas, or "no body".
    pub content: String,
}

/// One operation's screen.
pub struct OperationCtx {
    /// Back to the list.
    pub back_href: String,
    /// `GET`.
    pub verb: String,
    /// `/posts/{id}`.
    pub path: String,
    /// The `operationId`.
    pub operation_id: String,
    /// What it does, or empty.
    pub summary: String,
    /// The long form, or empty.
    pub description: String,
    /// Its tags, comma separated, or empty.
    pub tags: String,
    /// Whether the document marks it deprecated.
    pub deprecated: bool,
    /// What the document says about authentication, in a sentence.
    pub security: String,
    /// Its parameters.
    pub parameters: Vec<ParamRow>,
    /// Its request body, one row per media type.
    pub request_body: Vec<BodyRow>,
    /// Its responses.
    pub responses: Vec<ResponseRow>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::SecurityRequirement;

    #[test]
    fn a_schema_is_named_rather_than_printed() {
        assert_eq!(type_name(&Schema::string()), "string");
        assert_eq!(type_name(&Schema::string().nullable()), "string or null");
        assert_eq!(
            type_name(&Schema::string().format("date-time")),
            "string (date-time)"
        );
        assert_eq!(type_name(&Schema::reference("Post")), "Post");
        assert_eq!(
            type_name(&Schema::array(Schema::reference("Post"))),
            "Post[]"
        );
        assert_eq!(type_name(&Schema::any()), "any");
    }

    #[test]
    fn an_inherited_requirement_says_that_it_was_inherited() {
        let mut doc = Document::new("Blog", "1.0.0");
        doc.security = vec![SecurityRequirement::new("bearer")];
        let op = Operation::new("get_posts");
        assert_eq!(security(&op, &doc), "bearer — inherited from the document");
    }

    #[test]
    fn an_empty_list_on_the_operation_means_public_and_says_so() {
        let mut doc = Document::new("Blog", "1.0.0");
        doc.security = vec![SecurityRequirement::new("bearer")];
        let mut op = Operation::new("get_posts");
        op.security = Some(Vec::new());
        assert_eq!(
            security(&op, &doc),
            "None. This operation is declared public."
        );
    }

    #[test]
    fn the_count_is_said_in_the_right_singular() {
        assert_eq!(counted(1, 1), "1 operation over 1 path");
        assert_eq!(counted(12, 7), "12 operations over 7 paths");
    }
}
