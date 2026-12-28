//! Typed route helpers: Rust source a `build.rs` writes.
//!
//! The Crystal prototype generated `Users::Show.path("42")` once per arity
//! from 0 to 3, then fell back to `**params`, because its macros cannot emit
//! a variadic signature. Past three parameters the compiler stopped
//! checking. Here there is no arity ladder: one function per route, taking
//! exactly that route's parameters, so a wrong count or a forgotten
//! parameter is a compile error.
//!
//! ```text
//! error[E0061]: this function takes 2 arguments but 1 argument was supplied
//!   --> src/main.rs:4:13
//!    |
//!  4 |     let p = routes::users::posts::path("42");
//!    |             ^^^^^^^^^^^^^^^^^^^^^^^^^^ ----  argument #2 is missing
//! ```
//!
//! Rails answers the same mistake at runtime, from inside `users_path`.
//!
//! # Using it from `build.rs`
//!
//! ```no_run
//! use brocanth::routing::{generate_helpers, RouteHelper, Verb};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let routes = vec![
//!     RouteHelper::for_file("src/pages/index.rs", "src/pages")?.with_verbs([Verb::Get]),
//!     RouteHelper::for_file("src/pages/users/[id].rs", "src/pages")?
//!         .with_verbs([Verb::Get, Verb::Post]),
//! ];
//! let source = generate_helpers(&routes)?;
//! std::fs::write(
//!     std::path::Path::new(&std::env::var("OUT_DIR")?).join("routes.rs"),
//!     source,
//! )?;
//! # Ok(())
//! # }
//! ```
//!
//! Then `include!(concat!(env!("OUT_DIR"), "/routes.rs"));` inside a module
//! of your choice. The generated file is self-contained: it needs no
//! dependency, brocanth included, so the crate that builds it cannot create
//! a cycle.
//!
//! # A route with a locale
//!
//! [`RouteHelper::localized`] emits the form a project with per-language
//! URLs uses (`docs/i18n-urls.md`, U3). The helper takes the locale first,
//! so a link that forgets it does not compile:
//!
//! ```text
//! routes::about::path(locale)   // "/fr/about"
//! routes::about::bare()         // "/about": the x-default, which redirects
//! routes::about::path()         // error[E0061]: argument #1 of type
//!                               //   `impl LocaleSegment` is missing
//! ```
//!
//! That form names [`LocaleSegment`], so it needs `brocanth` as a
//! dependency. A file with no localized route still needs none.
//!
//! # A route with search params
//!
//! [`RouteHelper::search_params`] names the struct a page reads its query
//! string into (`docs/tanstack.md`, T16 and T43). The helper then also
//! emits `with(.., search: &T)`, the path and the canonical query of a
//! value of `T`, and `SEARCH_KEYS`, every key `T` reads, for the route
//! cache's key:
//!
//! ```text
//! routes::posts::with(locale, &PostsParams { tag: Some("rust".into()), ..Default::default() })
//!                                    // "/fr/posts?tag=rust"
//! routes::posts::with(locale, &Other::default())
//!                                    // error[E0308]: mismatched types
//! routes::posts::SEARCH_KEYS         // &["tag", "page"]
//! ```
//!
//! That form names [`SearchParams`], so it needs `brocanth` too.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::routing_path::{
    is_rust_keyword, sanitize_ident, ParamKind, ParamSpec, PathError, RouteTemplate,
};
use crate::routing_verb::Verb;

/// Names the generated code owns inside a module. A route whose directory
/// is called one of these would collide with its own helper.
const RESERVED: &[&str] = &["path", "url", "TEMPLATE", "VERBS"];

/// The names a localized route adds to [`RESERVED`]. Reserved only there,
/// so a project without localized routes keeps every name it had.
const RESERVED_LOCALIZED: &[&str] = &["bare", "LOCALIZED"];

/// The path segment a locale contributes to a URL: `fr`, `pt-BR`.
///
/// A localized route helper takes `impl LocaleSegment` as its first
/// argument, so a link that forgets the locale is a compile error at the
/// call (`docs/i18n-urls.md`, U3 and U5).
///
/// The core names no locale type: it depends on no capability crate. A
/// project implements this for its own `Locale` (the `i18n-routing` module
/// writes the impl). There is no impl for `&str`: a typo in a tag would
/// compile.
///
/// ```
/// use brocanth::routing::LocaleSegment;
///
/// #[derive(Clone, Copy)]
/// enum Locale { En, Fr }
///
/// impl LocaleSegment for Locale {
///     fn segment(&self) -> &str {
///         match self { Locale::En => "en", Locale::Fr => "fr" }
///     }
/// }
///
/// assert_eq!(Locale::Fr.segment(), "fr");
/// assert_eq!((&Locale::En).segment(), "en");
/// ```
///
/// A call that forgets the locale on a route with parameters puts the
/// first parameter where the locale goes. The compiler then reports this
/// trait as missing for that parameter's type; the message below says why,
/// instead of only "argument #2 is missing".
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a locale: a localized route helper takes the locale first",
    label = "the locale goes here, before the route's parameters",
    note = "pass the request's locale as the first argument (`i18n::locale(ctx)` in a \
            generated project), then the route's parameters: `path(locale, id)`"
)]
pub trait LocaleSegment {
    /// The segment, as the URL carries it: the locale's tag.
    fn segment(&self) -> &str;
}

impl<T: LocaleSegment + ?Sized> LocaleSegment for &T {
    fn segment(&self) -> &str {
        (**self).segment()
    }
}

/// The names a route with search params adds to [`RESERVED`]. Reserved
/// only there, as [`RESERVED_LOCALIZED`] is.
const RESERVED_SEARCH: &[&str] = &["with", "SEARCH_KEYS"];

/// A struct a page reads its query string into, and writes back as a link
/// (`docs/tanstack.md`, T16 and T43).
///
/// `#[derive(brocanth_input::SearchParams)]` writes the impl for a struct
/// that derives `zod::Entry`: the reading is zod's, with its rules, and
/// this trait is the writing. The core names no capability crate, so the
/// generated route helpers can name this trait and nothing else.
///
/// The query [`SearchParams::write`] gives is canonical: the keys in the
/// order of [`SearchParams::KEYS`], a field equal to its default left out,
/// each key and value percent-encoded. Two equal values give one URL, so a
/// cache keyed on the URL holds one entry for them.
///
/// ```
/// use brocanth::routing::SearchParams;
///
/// #[derive(Default)]
/// struct Page {
///     page: u64,
/// }
///
/// impl SearchParams for Page {
///     const KEYS: &'static [&'static str] = &["page"];
///     fn write(&self, out: &mut String) {
///         if self.page != 0 {
///             out.push_str(&format!("page={}", self.page));
///         }
///     }
/// }
///
/// assert_eq!(Page { page: 2 }.query(), "page=2");
/// assert_eq!(Page::default().query(), "");
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not write a query string",
    label = "this type is not a search params struct",
    note = "derive it: `#[derive(zod::Entry, brocanth_input::SearchParams, Default)]`, \
            and name it in the page with `pub type SearchParams = ..;`"
)]
pub trait SearchParams {
    /// Every key this struct reads, in the order [`SearchParams::write`]
    /// writes them. A route cache keys a page on these keys only.
    const KEYS: &'static [&'static str];

    /// Append the canonical query, with no `?` in front: `tag=rust&page=2`.
    /// A value equal to the default writes nothing.
    fn write(&self, out: &mut String);

    /// [`SearchParams::write`] into a new string.
    fn query(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }
}

impl<T: SearchParams + ?Sized> SearchParams for &T {
    const KEYS: &'static [&'static str] = T::KEYS;

    fn write(&self, out: &mut String) {
        (**self).write(out);
    }
}

/// The module the encoder helpers go in. A top-level route directory of
/// this name would collide with it.
const SUPPORT_MODULE: &str = "__brocanth_url";

/// One route, and where its helper should live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteHelper {
    module_path: Vec<String>,
    template: RouteTemplate,
    verbs: Vec<Verb>,
    localized: bool,
    search: Option<String>,
}

impl RouteHelper {
    /// Place `template` at `module_path`.
    ///
    /// An empty module path puts the helper in a module called `root`.
    #[must_use]
    pub fn new(module_path: Vec<String>, template: RouteTemplate) -> Self {
        Self {
            module_path,
            template,
            verbs: Vec::new(),
            localized: false,
            search: None,
        }
    }

    /// Derive both the module path and the template from a page file.
    ///
    /// # Errors
    ///
    /// Returns [`PathError`] when the file does not name a route.
    pub fn for_file(file: &str, base: &str) -> Result<Self, PathError> {
        Ok(Self::new(
            crate::routing_path::module_path_for_file(file, base)?,
            crate::routing_path::route_for_file(file, base)?,
        ))
    }

    /// Record which verbs the page answers. Emitted as a `VERBS` constant.
    #[must_use]
    pub fn with_verbs(mut self, verbs: impl IntoIterator<Item = Verb>) -> Self {
        self.verbs = verbs.into_iter().collect();
        self.verbs.sort_unstable_by_key(|v| v.index());
        self.verbs.dedup();
        self
    }

    /// Emit the localized form: `path(locale, ..)`, `bare(..)`,
    /// `url(base, locale, ..)`, and `LOCALIZED = true`.
    ///
    /// `path` puts the locale's [`LocaleSegment`] in front of the route:
    /// `/fr/about`, and `/fr` for `/`. `bare` is the route with no segment,
    /// the `x-default`. Off by default: the helper keeps `path(..)` with
    /// the route's parameters only.
    #[must_use]
    pub const fn localized(mut self, on: bool) -> Self {
        self.localized = on;
        self
    }

    /// Emit `with(.., search: &T)` and `SEARCH_KEYS` for the struct `ty`,
    /// which implements [`SearchParams`].
    ///
    /// `ty` is a Rust path from the module that holds the generated file
    /// (the module of the `include!`): `super::pages::posts::Params`, or
    /// `crate::PostsParams`. A path that starts with `super::` or a plain
    /// name is reached from each helper's module through the right number
    /// of `super::`.
    ///
    /// `with` takes the arguments of `path`, then the struct. It writes the
    /// path, then `?` and the canonical query, and no `?` when every field
    /// has its default.
    #[must_use]
    pub fn search_params(mut self, ty: impl Into<String>) -> Self {
        self.search = Some(ty.into());
        self
    }

    /// The struct [`RouteHelper::search_params`] named.
    #[must_use]
    pub fn search_type(&self) -> Option<&str> {
        self.search.as_deref()
    }

    /// Whether [`RouteHelper::localized`] turned the localized form on.
    #[must_use]
    pub const fn is_localized(&self) -> bool {
        self.localized
    }

    /// Where the helper lives, as module names.
    #[must_use]
    pub fn module_path(&self) -> &[String] {
        &self.module_path
    }

    /// The route this helper builds.
    #[must_use]
    pub const fn template(&self) -> &RouteTemplate {
        &self.template
    }

    /// The verbs recorded by [`RouteHelper::with_verbs`].
    #[must_use]
    pub fn verbs(&self) -> &[Verb] {
        &self.verbs
    }
}

/// The generated source could not be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CodegenError {
    /// Two routes want the same module path.
    #[error("two routes both map to the module `{module}`: `{first}` and `{second}`")]
    DuplicateModule {
        /// The module path, joined with `::`.
        module: String,
        /// The template that claimed it first.
        first: String,
        /// The template that collided with it.
        second: String,
    },

    /// A directory name collides with something the generator emits.
    #[error("the module `{module}` collides with the generated item `{item}`")]
    ReservedName {
        /// The module path, joined with `::`.
        module: String,
        /// The generated name it collides with.
        item: String,
    },
}

#[derive(Default)]
struct Node<'a> {
    children: BTreeMap<String, Node<'a>>,
    leaf: Option<&'a RouteHelper>,
}

/// Build the Rust source for a set of route helpers.
///
/// The output is deterministic: modules are ordered by name, so a rerun with
/// the same input produces a byte-identical file and `build.rs` does not
/// churn the build cache.
///
/// # Errors
///
/// Returns [`CodegenError`] when two routes claim the same module, or when a
/// module name collides with a generated item.
pub fn generate_helpers(routes: &[RouteHelper]) -> Result<String, CodegenError> {
    let mut root = Node::default();

    for route in routes {
        let path: Vec<String> = if route.module_path.is_empty() {
            vec!["root".to_owned()]
        } else {
            route.module_path.clone()
        };

        let mut node = &mut root;
        for segment in &path {
            node = node.children.entry(segment.clone()).or_default();
        }
        if let Some(existing) = node.leaf {
            return Err(CodegenError::DuplicateModule {
                module: path.join("::"),
                first: existing.template.pattern().to_owned(),
                second: route.template.pattern().to_owned(),
            });
        }
        node.leaf = Some(route);
    }

    check_collisions(&root, &mut Vec::new())?;

    let mut out = String::with_capacity(1024);
    out.push_str(HEADER);
    out.push_str(SUPPORT);
    for (name, child) in &root.children {
        emit_module(&mut out, name, child, 0, &mut String::new());
    }
    Ok(out)
}

fn check_collisions(node: &Node<'_>, stack: &mut Vec<String>) -> Result<(), CodegenError> {
    if stack.is_empty() && node.children.contains_key(SUPPORT_MODULE) {
        return Err(CodegenError::ReservedName {
            module: SUPPORT_MODULE.to_owned(),
            item: SUPPORT_MODULE.to_owned(),
        });
    }
    if let Some(leaf) = node.leaf {
        let localized = if leaf.localized {
            RESERVED_LOCALIZED
        } else {
            &[]
        };
        let search = if leaf.search.is_some() {
            RESERVED_SEARCH
        } else {
            &[]
        };
        for reserved in RESERVED.iter().chain(localized).chain(search) {
            if node.children.contains_key(*reserved) {
                return Err(CodegenError::ReservedName {
                    module: stack.join("::"),
                    item: (*reserved).to_owned(),
                });
            }
        }
    }
    for (name, child) in &node.children {
        stack.push(name.clone());
        check_collisions(child, stack)?;
        stack.pop();
    }
    Ok(())
}

fn emit_module(out: &mut String, name: &str, node: &Node<'_>, depth: usize, pad: &mut String) {
    let indent = pad.clone();
    let _ = writeln!(out, "{indent}pub mod {name} {{");
    pad.push_str("    ");

    if let Some(route) = node.leaf {
        emit_leaf(out, route, depth + 1, pad);
    }
    for (child_name, child) in &node.children {
        emit_module(out, child_name, child, depth + 1, pad);
    }

    pad.truncate(pad.len() - 4);
    let _ = writeln!(out, "{indent}}}");
}

fn emit_leaf(out: &mut String, route: &RouteHelper, depth: usize, pad: &str) {
    let template = route.template.pattern();
    let params = route.template.params();
    // `depth` modules up from here is the file root, where the support
    // module sits.
    let support: String = "super::".repeat(depth) + SUPPORT_MODULE;

    let _ = writeln!(out, "{pad}/// Route template: `{template}`.");
    let _ = writeln!(
        out,
        "{pad}pub const TEMPLATE: &str = \"{}\";",
        escape(template)
    );
    if !route.verbs.is_empty() {
        let verbs: Vec<String> = route
            .verbs
            .iter()
            .map(|v| format!("\"{}\"", v.as_str()))
            .collect();
        let _ = writeln!(out, "{pad}/// Verbs this page answers.");
        let _ = writeln!(
            out,
            "{pad}pub const VERBS: &[&str] = &[{}];",
            verbs.join(", ")
        );
    }

    let args = signature(params);
    let forward: Vec<String> = params.iter().map(|p| arg_ident(p.name())).collect();
    let forward = forward.join(", ");

    // The localized form keeps the plain body under the name `bare`, and
    // `path` puts the segment in front of it.
    let bare_name = if route.localized { "bare" } else { "path" };
    if route.localized {
        let _ = writeln!(
            out,
            "{pad}/// This route takes a locale segment: `/{{locale}}{template}`."
        );
        let _ = writeln!(out, "{pad}pub const LOCALIZED: bool = true;");
        let _ = writeln!(
            out,
            "{pad}/// Build the path for `{template}` with no locale segment: the \
             `x-default`, which redirects to the visitor's locale."
        );
    } else {
        let _ = writeln!(out, "{pad}/// Build the path for `{template}`.");
    }
    let _ = writeln!(out, "{pad}#[must_use]");
    let _ = writeln!(
        out,
        "{pad}pub fn {bare_name}({args}) -> ::std::string::String {{"
    );
    if params.is_empty() {
        let _ = writeln!(
            out,
            "{pad}    ::std::string::String::from(\"{}\")",
            escape(template)
        );
    } else {
        let _ = writeln!(out, "{pad}    let mut out = ::std::string::String::new();");
        for piece in pieces(template, params) {
            match piece {
                Piece::Literal(text) => {
                    let _ = writeln!(out, "{pad}    out.push_str(\"{}\");", escape(text));
                }
                Piece::Param(spec) => {
                    let func = match spec.kind() {
                        ParamKind::Dynamic => "segment",
                        ParamKind::CatchAll => "catch_all",
                    };
                    let ident = arg_ident(spec.name());
                    let _ = writeln!(
                        out,
                        "{pad}    out.push_str(&{support}::{func}(&{ident}.to_string()));"
                    );
                }
            }
        }
        let _ = writeln!(out, "{pad}    out");
    }
    let _ = writeln!(out, "{pad}}}");

    // The locale goes first, so `path(locale, id)` reads like the URL
    // `/fr/users/7`. A route parameter called `locale` keeps its name; the
    // locale argument then takes another one.
    let locale = if params.iter().any(|p| arg_ident(p.name()) == "locale") {
        "in_locale"
    } else {
        "locale"
    };
    let locale_arg = format!("{locale}: impl ::brocanth::routing::LocaleSegment");
    if route.localized {
        let path_args = if params.is_empty() {
            locale_arg.clone()
        } else {
            format!("{locale_arg}, {args}")
        };
        let _ = writeln!(
            out,
            "{pad}/// Build the path for `{template}` under the segment of `{locale}`: \
             `/fr{template}`."
        );
        let _ = writeln!(out, "{pad}#[must_use]");
        let _ = writeln!(
            out,
            "{pad}pub fn path({path_args}) -> ::std::string::String {{"
        );
        let _ = writeln!(out, "{pad}    let tail = bare({forward});");
        let _ = writeln!(
            out,
            "{pad}    let segment = ::brocanth::routing::LocaleSegment::segment(&{locale});"
        );
        let _ = writeln!(
            out,
            "{pad}    let mut out = ::std::string::String::with_capacity(1 + segment.len() + tail.len());"
        );
        let _ = writeln!(out, "{pad}    out.push('/');");
        let _ = writeln!(out, "{pad}    out.push_str(segment);");
        let _ = writeln!(out, "{pad}    if tail != \"/\" {{ out.push_str(&tail); }}");
        let _ = writeln!(out, "{pad}    out");
        let _ = writeln!(out, "{pad}}}");
    }

    let mut url_args = vec!["base: impl ::core::fmt::Display".to_owned()];
    let mut path_call = Vec::new();
    if route.localized {
        url_args.push(locale_arg);
        path_call.push(locale.to_owned());
    }
    if !params.is_empty() {
        url_args.push(args);
        path_call.push(forward);
    }
    let _ = writeln!(
        out,
        "{pad}/// Build an absolute URL for `{template}` under `base`."
    );
    let _ = writeln!(out, "{pad}#[must_use]");
    let _ = writeln!(
        out,
        "{pad}pub fn url({}) -> ::std::string::String {{",
        url_args.join(", ")
    );
    let _ = writeln!(out, "{pad}    let mut out = base.to_string();");
    let _ = writeln!(out, "{pad}    while out.ends_with('/') {{ out.pop(); }}");
    let _ = writeln!(
        out,
        "{pad}    out.push_str(&path({}));",
        path_call.join(", ")
    );
    let _ = writeln!(out, "{pad}    out");
    let _ = writeln!(out, "{pad}}}");

    if let Some(ty) = &route.search {
        let ty = if ty.starts_with("crate::") || ty.starts_with("::") {
            ty.clone()
        } else {
            "super::".repeat(depth) + ty
        };
        // The struct goes last, after the route's parameters. A route
        // parameter called `search` keeps its name.
        let search = if params.iter().any(|p| arg_ident(p.name()) == "search") {
            "search_params"
        } else {
            "search"
        };
        let mut with_args = url_args[1..].to_vec();
        with_args.push(format!("{search}: &{ty}"));
        let _ = writeln!(
            out,
            "{pad}/// Every key the page's search params struct reads, in the order \
             `with` writes them. Name them in the route cache's rule \
             (`RouteRule::search_keys`), so a key the page does not read cannot \
             make a new entry."
        );
        let _ = writeln!(
            out,
            "{pad}pub const SEARCH_KEYS: &[&str] = <{ty} as ::brocanth::routing::SearchParams>::KEYS;"
        );
        let _ = writeln!(
            out,
            "{pad}/// Build the path for `{template}` with `{search}` as its query: \
             the keys in declaration order, a default left out."
        );
        let _ = writeln!(out, "{pad}#[must_use]");
        let _ = writeln!(
            out,
            "{pad}pub fn with({}) -> ::std::string::String {{",
            with_args.join(", ")
        );
        let _ = writeln!(
            out,
            "{pad}    let mut out = path({});",
            path_call.join(", ")
        );
        let _ = writeln!(out, "{pad}    let bare = out.len();");
        let _ = writeln!(out, "{pad}    out.push('?');");
        let _ = writeln!(
            out,
            "{pad}    ::brocanth::routing::SearchParams::write({search}, &mut out);"
        );
        let _ = writeln!(
            out,
            "{pad}    if out.len() == bare + 1 {{ out.truncate(bare); }}"
        );
        let _ = writeln!(out, "{pad}    out");
        let _ = writeln!(out, "{pad}}}");
    }
}

fn signature(params: &[ParamSpec]) -> String {
    params
        .iter()
        .map(|p| format!("{}: impl ::core::fmt::Display", arg_ident(p.name())))
        .collect::<Vec<_>>()
        .join(", ")
}

fn arg_ident(name: &str) -> String {
    let cleaned = sanitize_ident(name);
    if is_rust_keyword(&cleaned) {
        format!("r#{cleaned}")
    } else {
        cleaned
    }
}

enum Piece<'a> {
    Literal(&'a str),
    Param(&'a ParamSpec),
}

/// Split a validated template into literal runs and parameters.
fn pieces<'a>(template: &'a str, params: &'a [ParamSpec]) -> Vec<Piece<'a>> {
    let mut out = Vec::new();
    let mut rest = template;
    let mut next = 0;
    while let Some(open) = rest.find('{') {
        if open > 0 {
            out.push(Piece::Literal(&rest[..open]));
        }
        let after = &rest[open + 1..];
        let close = after
            .find('}')
            .expect("the template was validated, so every brace closes");
        out.push(Piece::Param(params.get(next).expect(
            "the template was validated, so parameters are in order",
        )));
        next += 1;
        rest = &after[close + 1..];
    }
    if !rest.is_empty() {
        out.push(Piece::Literal(rest));
    }
    out
}

fn escape(raw: &str) -> String {
    raw.chars()
        .flat_map(|c| match c {
            '"' => vec!['\\', '"'],
            '\\' => vec!['\\', '\\'],
            other => vec![other],
        })
        .collect()
}

const HEADER: &str = "\
// @generated by brocanth::routing::generate_helpers. Do not edit.
//
// One function per route, taking exactly that route's parameters. A wrong
// argument count is a compile error here, not a 500 at request time.
#![allow(dead_code, unused_imports)]
";

const SUPPORT: &str = r##"
#[doc(hidden)]
pub mod __brocanth_url {
    //! Percent-encoding, inlined so the generated file needs no dependency.

    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    fn encode(raw: &str, keep_slash: bool) -> ::std::string::String {
        let mut out = ::std::string::String::with_capacity(raw.len());
        for byte in raw.bytes() {
            let unreserved =
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
            if unreserved || (keep_slash && byte == b'/') {
                out.push(byte as char);
            } else {
                out.push('%');
                out.push(HEX[usize::from(byte >> 4)] as char);
                out.push(HEX[usize::from(byte & 0x0f)] as char);
            }
        }
        out
    }

    /// Encode one path segment. `/` is encoded, so the value cannot escape
    /// the segment the route gave it.
    #[must_use]
    pub fn segment(raw: &str) -> ::std::string::String {
        encode(raw, false)
    }

    /// Encode a catch-all value, keeping `/` as a separator.
    #[must_use]
    pub fn catch_all(raw: &str) -> ::std::string::String {
        encode(raw, true)
    }
}
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn helper(file: &str) -> RouteHelper {
        RouteHelper::for_file(file, "src/pages").expect("a route")
    }

    fn source(routes: &[RouteHelper]) -> String {
        generate_helpers(routes).expect("the helpers generate")
    }

    #[test]
    fn a_route_without_a_locale_keeps_its_signature_and_names_no_crate() {
        let out = source(&[helper("src/pages/users/[id].rs")]);
        assert!(
            out.contains("pub fn path(id: impl ::core::fmt::Display)"),
            "{out}"
        );
        assert!(
            out.contains(
                "pub fn url(base: impl ::core::fmt::Display, id: impl ::core::fmt::Display)"
            ),
            "{out}"
        );
        // The promise to a `build.rs` user: no dependency, brocanth included.
        assert!(!out.contains("::brocanth"), "{out}");
        assert!(!out.contains("LOCALIZED"), "{out}");
        assert!(!out.contains("fn bare"), "{out}");
    }

    #[test]
    fn a_localized_route_takes_the_locale_first() {
        let out = source(&[helper("src/pages/users/[id].rs").localized(true)]);
        assert!(out.contains("pub const LOCALIZED: bool = true;"), "{out}");
        assert!(
            out.contains(
                "pub fn path(locale: impl ::brocanth::routing::LocaleSegment, \
                 id: impl ::core::fmt::Display)"
            ),
            "{out}"
        );
        assert!(
            out.contains("pub fn bare(id: impl ::core::fmt::Display)"),
            "{out}"
        );
        assert!(
            out.contains(
                "pub fn url(base: impl ::core::fmt::Display, \
                 locale: impl ::brocanth::routing::LocaleSegment, \
                 id: impl ::core::fmt::Display)"
            ),
            "{out}"
        );
        assert!(out.contains("out.push_str(&path(locale, id));"), "{out}");
    }

    #[test]
    fn a_localized_route_with_no_parameter_takes_only_the_locale() {
        let out = source(&[helper("src/pages/index.rs").localized(true)]);
        assert!(
            out.contains("pub fn path(locale: impl ::brocanth::routing::LocaleSegment)"),
            "{out}"
        );
        assert!(out.contains("pub fn bare()"), "{out}");
        // The root in a locale is `/fr`, as `PathLocale::href("/")` gives.
        assert!(
            out.contains(r#"if tail != "/" { out.push_str(&tail); }"#),
            "{out}"
        );
    }

    #[test]
    fn a_parameter_called_locale_keeps_its_name() {
        let out = source(&[helper("src/pages/flags/[locale].rs").localized(true)]);
        assert!(
            out.contains(
                "pub fn path(in_locale: impl ::brocanth::routing::LocaleSegment, \
                 locale: impl ::core::fmt::Display)"
            ),
            "{out}"
        );
        assert!(out.contains("let tail = bare(locale);"), "{out}");
    }

    #[test]
    fn a_localized_route_reserves_bare_and_a_plain_one_does_not() {
        let routes = [
            helper("src/pages/about.rs"),
            helper("src/pages/about/bare.rs"),
        ];
        assert!(generate_helpers(&routes).is_ok());

        let routes = [
            helper("src/pages/about.rs").localized(true),
            helper("src/pages/about/bare.rs"),
        ];
        assert_eq!(
            generate_helpers(&routes),
            Err(CodegenError::ReservedName {
                module: "about".to_owned(),
                item: "bare".to_owned(),
            })
        );
    }

    #[test]
    fn a_route_with_search_params_gets_with_and_its_keys() {
        let out = source(&[helper("src/pages/users/[id].rs").search_params("super::Params")]);
        // Two modules down (`users::id`), so two `super::` more.
        assert!(
            out.contains(
                "pub const SEARCH_KEYS: &[&str] = <super::super::super::Params as \
                 ::brocanth::routing::SearchParams>::KEYS;"
            ),
            "{out}"
        );
        assert!(
            out.contains(
                "pub fn with(id: impl ::core::fmt::Display, \
                 search: &super::super::super::Params) -> ::std::string::String"
            ),
            "{out}"
        );
        assert!(out.contains("let mut out = path(id);"), "{out}");
        // `path` keeps its signature.
        assert!(
            out.contains("pub fn path(id: impl ::core::fmt::Display)"),
            "{out}"
        );
    }

    #[test]
    fn a_localized_route_with_search_params_takes_the_locale_first() {
        let out = source(&[helper("src/pages/posts/index.rs")
            .localized(true)
            .search_params("crate::PostsParams")]);
        assert!(
            out.contains(
                "pub fn with(locale: impl ::brocanth::routing::LocaleSegment, \
                 search: &crate::PostsParams) -> ::std::string::String"
            ),
            "{out}"
        );
        assert!(out.contains("let mut out = path(locale);"), "{out}");
    }

    #[test]
    fn a_parameter_called_search_keeps_its_name() {
        let out = source(&[helper("src/pages/find/[search].rs").search_params("crate::P")]);
        assert!(
            out.contains(
                "pub fn with(search: impl ::core::fmt::Display, \
                 search_params: &crate::P)"
            ),
            "{out}"
        );
    }

    #[test]
    fn search_params_reserve_with_and_a_route_without_them_does_not() {
        let routes = [
            helper("src/pages/posts.rs"),
            helper("src/pages/posts/with.rs"),
        ];
        assert!(generate_helpers(&routes).is_ok());

        let routes = [
            helper("src/pages/posts.rs").search_params("crate::P"),
            helper("src/pages/posts/with.rs"),
        ];
        assert_eq!(
            generate_helpers(&routes),
            Err(CodegenError::ReservedName {
                module: "posts".to_owned(),
                item: "with".to_owned(),
            })
        );
    }

    #[test]
    fn a_catch_all_route_takes_the_locale_then_the_rest() {
        let out = source(&[helper("src/pages/docs/[...rest].rs").localized(true)]);
        assert!(
            out.contains(
                "pub fn path(locale: impl ::brocanth::routing::LocaleSegment, \
                 rest: impl ::core::fmt::Display)"
            ),
            "{out}"
        );
        assert!(out.contains("catch_all(&rest.to_string())"), "{out}");
    }
}
