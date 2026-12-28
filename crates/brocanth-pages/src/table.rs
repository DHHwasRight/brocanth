//! `pages!`: the route table, read off the directory tree.
//!
//! A route is a file, so the set of routes is the set of files. This reads
//! `src/pages` while the crate compiles and emits both halves of what was
//! written by hand before: the `mod` lines, and one `routes.file(..)` row per
//! verb each page answers.

use std::path::{Path, PathBuf};

use brocanth::routing::{generate_helpers, RouteHelper, Verb};
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;

use crate::naming::{ident, to_module_name};

/// A page: one file, and the verbs it answers.
struct Page {
    /// The path relative to the pages root, as `routes.file` wants it:
    /// `users/[id].rs`.
    route_file: String,
    /// The absolute path, for reading and for `include_bytes!`.
    source: PathBuf,
    /// Module names from the pages root down, already made into identifiers.
    module: Vec<String>,
    /// What each handler takes and gives, in the order the file declares
    /// them.
    handlers: Vec<Found>,
    /// The route this file is, as a document writes it: `/users/{id}`.
    template: String,
    /// The page takes a locale segment: its helper is `path(locale, ..)`.
    /// Only with the `localized` word, and only when the file does not opt
    /// out.
    localized: bool,
    /// The file declares `pub const LOCALIZED`, which the expansion then
    /// names so a binary crate does not warn that it is never used.
    declares_localized: bool,
    /// The file declares `pub type SearchParams = ..;`: its helper gains
    /// `with(.., &SearchParams)` and `SEARCH_KEYS` (T16, T37).
    search_params: bool,
}

/// One handler, read off its signature.
///
/// The name says the verb, the second parameter says what it takes, and
/// the return type says what it gives. Three facts a page already states
/// and nothing read until now.
struct Found {
    /// The function's name.
    name: String,
    /// The `Verb` variant, as an identifier to emit.
    verb_ident: &'static str,
    /// The verb itself.
    verb: Verb,
    /// The second parameter's type, for a handler that takes a body.
    body: Option<syn::Type>,
    /// The `T` of a `Json<T>` return, for a handler that says what it
    /// gives.
    gives: Option<syn::Type>,
    /// `pub async fn`: the page returns a future, and the table awaits it.
    is_async: bool,
}

/// `handle` is GET and `handle_<verb>` is that verb.
///
/// Not a free-form convention: a name outside this list is an error naming
/// the list, because the alternative is a handler that compiles, is never
/// routed, and answers nothing.
const VERBS: [(&str, &str, Verb); 7] = [
    ("handle", "Get", Verb::Get),
    ("handle_head", "Head", Verb::Head),
    ("handle_post", "Post", Verb::Post),
    ("handle_put", "Put", Verb::Put),
    ("handle_patch", "Patch", Verb::Patch),
    ("handle_delete", "Delete", Verb::Delete),
    ("handle_options", "Options", Verb::Options),
];

/// The words after the path in `pages!("src/pages", describe, mounts)`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Words {
    /// Emit `described()`, what every route takes and gives.
    pub describe: bool,
    /// Call `crate::pages::mounted`, for routes a module contributed.
    pub mounts: bool,
    /// Send a page's failure to `crate::pages::caught`, with the nearest
    /// `not-found.rsx` and `error.rsx`, emit `not_found` for a path no
    /// route matched, and `panicked`, which sends a panic to
    /// `crate::pages::caught_panic`.
    pub errors: bool,
    /// Give each page's helper a locale argument, read each page's
    /// `LOCALIZED` const, and emit `LOCALIZED_TEMPLATES`.
    pub localized: bool,
}

pub fn expand(root: &Path, manifest: &Path, words: Words) -> TokenStream2 {
    let Words {
        describe,
        mounts,
        errors,
        localized,
    } = words;
    let absolute = manifest.join(root);
    let mut pages = Vec::new();
    if let Err(message) = collect(&absolute, &absolute, localized, &mut pages) {
        return error(&message);
    }
    if pages.is_empty() {
        return error(&format!(
            "no pages found under `{}`: a route is a file, so an empty \
             directory is a server that answers nothing\n\
             help: add `{}/index.rs` with `pub fn handle(ctx: &mut Ctx)`",
            root.display(),
            root.display()
        ));
    }
    // Sorted, so the generated table does not change order with the
    // filesystem and a diff of it means something.
    pages.sort_by(|a, b| a.route_file.cmp(&b.route_file));

    for page in &pages {
        if page.handlers.is_empty() {
            return error(&format!(
                "`{}` declares no handler, so nothing would route to it\n\
                 help: write `pub fn handle(ctx: &mut Ctx) -> Result<impl \
                 IntoResponse, Error>` (or `pub async fn handle` to await \
                 inside it), or delete the file",
                page.route_file
            ));
        }
    }

    // `users.rs` beside `users/` would be one module that is a file and a
    // directory at once: the file wins, and the pages inside the directory
    // are never declared.
    for page in &pages {
        if let Some(inner) = pages.iter().find(|other| {
            other.module.len() > page.module.len() && other.module.starts_with(&page.module)
        }) {
            let index = page.route_file.trim_end_matches(".rs");
            return error(&format!(
                "`{}` sits beside the directory that holds `{}`, so the pages \
                 in that directory would not be declared\n\
                 help: move `{}` to `{index}/index.rs`",
                page.route_file, inner.route_file, page.route_file
            ));
        }
    }

    // The error pages, read before the rows: each row names the ones
    // nearest its page.
    let caught = if errors {
        match crate::caught::read(root, manifest) {
            Ok(caught) => Some(caught),
            Err(message) => return error(&message),
        }
    } else {
        None
    };

    let mods = modules(&pages);
    let caught_ref = caught.as_ref();
    let rows = pages.iter().flat_map(|page| {
        let file = &page.route_file;
        let path = page.module.iter().map(|part| ident(part));
        let path: Vec<_> = path.collect();
        page.handlers.iter().map(move |found| {
            let handler = ident(&found.name);
            let verb = ident(found.verb_ident);
            let path = path.iter();
            // A handler that takes a body is registered through the
            // wrapper that reads one. Both produce the same `Handler`, so
            // the table does not know the difference and the page does
            // not have to say it twice.
            //
            // An `async fn` is wrapped in a closure that awaits it and
            // turns its answer into a `Response` inside the future. Inside,
            // because the `impl IntoResponse` an async page returns borrows
            // the context, and no generic outside the future can name it.
            let register = match (found.body.is_some(), found.is_async) {
                (false, false) => quote!(page(#(#path ::)* #handler)),
                (true, false) => quote!(page_with_body(#(#path ::)* #handler)),
                (false, true) => quote!(page_async(|ctx| {
                    ::std::boxed::Box::pin(async move {
                        #(#path ::)* #handler(ctx)
                            .await
                            .map(IntoResponse::into_response)
                    })
                })),
                (true, true) => quote!(page_with_body_async(|ctx, body| {
                    ::std::boxed::Box::pin(async move {
                        #(#path ::)* #handler(ctx, body)
                            .await
                            .map(IntoResponse::into_response)
                    })
                })),
            };
            // With `errors`, every handler goes through `catching`, which
            // hands a failure to the error pages nearest this page. Chosen
            // here, at compile time, because a page's directory is known.
            let register = match caught_ref {
                Some(caught) => {
                    let (not_found, failed) = caught.nearest_to_file(file);
                    quote!(catching(#register, #not_found, #failed))
                }
                None => register,
            };
            quote! {
                routes.file(#file, "", Verb::#verb, #register)?;
            }
        })
    });
    let caught_items = caught.as_ref().map(crate::caught::Caught::items);

    // A page that is added, removed or whose handlers change is a page whose
    // file changed, and this is what makes cargo notice. A brand-new file is
    // the case nothing can reference in advance; that is documented.
    let watched = pages.iter().map(|page| {
        let path = page.source.to_string_lossy().into_owned();
        quote!(
            const _: &[u8] = include_bytes!(#path);
        )
    });

    // `pub const LOCALIZED` is read by this macro, not by code, so in a
    // binary crate it would be "never used". One reference per page that
    // declares it keeps the warning away, with or without the word.
    let declared = pages
        .iter()
        .filter(|page| page.declares_localized)
        .map(|page| {
            let path = page.module.iter().map(|part| ident(part));
            quote!(
                const _: () = { let _ = #(#path ::)* LOCALIZED; };
            )
        });

    let helpers = match helpers(root, &pages) {
        Ok(helpers) => helpers,
        Err(message) => return error(&message),
    };

    let described = if describe {
        described(&pages)
    } else {
        TokenStream2::new()
    };

    // One table, three sources. The pages are the rows above; a module's
    // routes and a declarative routes file arrive through `mounted`, which
    // the generator writes from what the modules asked for.
    //
    // Behind a word rather than always, because `mounted` is a function
    // this macro does not write: a project that never mounts anything must
    // not be made to define an empty one, and every `pages!` call written
    // before this existed has to keep compiling.
    let mounted = if mounts {
        quote!(crate::pages::mounted(&mut routes)?;)
    } else {
        TokenStream2::new()
    };

    let handlers = handler_table(&pages);

    let localized_templates = if localized {
        localized_templates(&pages)
    } else {
        TokenStream2::new()
    };

    quote! {
        #mods

        #(#watched)*

        #(#declared)*

        #helpers

        #localized_templates

        #described

        #handlers

        #caught_items

        /// The table, read off `src/pages` while this crate was compiled.
        ///
        /// Each row names the file and the framework derives the route from
        /// it. There is no list to keep in step, because there is no list:
        /// adding a file adds a route, and renaming one renames it.
        ///
        /// Registering the same file and verb twice is an error rather than
        /// a silent overwrite -- which cannot happen from here, but can from
        /// a row added by hand beside this one.
        pub fn router() -> Result<Router<Handler>, BuildError> {
            let mut routes = Router::builder();
            #(#rows)*
            #mounted
            routes.build()
        }
    }
}

/// Every route, the verb that answers it, and the function behind it.
///
/// [`Router`] keeps a pattern and a verb set and drops the file on the way,
/// and the file cannot be worked back from the URL: `users.rs` and
/// `users/index.rs` are both `/users`. So "which function answers this" is
/// a fact that has to be carried rather than derived, and `brocanth routes`
/// is the reader that needs it -- a listing that cannot name the file to
/// open is a listing somebody has to grep around.
///
/// Emitted always, unlike [`described`]: it names nothing outside this
/// expansion, so it costs a project no dependency.
///
/// [`Router`]: brocanth::routing::Router
fn handler_table(pages: &[Page]) -> TokenStream2 {
    let rows = pages.iter().flat_map(|page| {
        let template = &page.template;
        let module = page.module.join("::");
        page.handlers.iter().map(move |found| {
            let verb = ident(found.verb_ident);
            let path = format!("{module}::{}", found.name);
            quote!((Verb::#verb, #template, #path))
        })
    });

    quote! {
        /// Every route, with the page function that answers it.
        ///
        /// One row per verb: the verb, the route as a document writes it,
        /// and the path of the handler from this module down, such as
        /// `users::_id_::handle_post`.
        ///
        /// Read off `src/pages` while this crate was compiled, like the
        /// router itself, so the two cannot disagree.
        #[allow(dead_code)]
        pub fn handlers() -> &'static [(Verb, &'static str, &'static str)] {
            &[#(#rows),*]
        }
    }
}

/// Every localized route, for the i18n plugin's start-up check (U7 in
/// `docs/i18n-urls.md`): a prefix of `[i18n] unprefixed` that covers one of
/// them would take its locale away.
fn localized_templates(pages: &[Page]) -> TokenStream2 {
    let templates = pages
        .iter()
        .filter(|page| page.localized)
        .map(|page| &page.template);
    // A file keeps no segment by the hook's own rule, so it needs no row.
    let kept = pages
        .iter()
        .filter(|page| !page.localized && !is_file(&page.template))
        .map(|page| &page.template);
    quote! {
        /// Every route of `src/pages` that takes a locale segment, read off
        /// the pages while this crate was compiled. Hand it to the i18n
        /// plugin, which refuses to start when `[i18n] unprefixed` covers
        /// one of them.
        #[allow(dead_code)]
        pub const LOCALIZED_TEMPLATES: &[&str] = &[#(#templates),*];

        /// Every page that opted out with `pub const LOCALIZED: bool =
        /// false;`. Hand it to the i18n plugin, so the hook gives each the
        /// one URL its helper writes, with no redirect.
        #[allow(dead_code)]
        pub const UNLOCALIZED_TEMPLATES: &[&str] = &[#(#kept),*];
    }
}

/// What every route takes and gives, for the one reader that needs it.
///
/// Emitted only for `pages!("src/pages", describe)`, because the rows name
/// `brocanth_input` and `zod` and a project that chose neither should not
/// be made to depend on them by a macro.
///
/// One table, two readers. An OpenAPI document is this plus the route
/// table; a command-line client is this plus a base URL. Deriving both
/// from the same rows is what stops a document, a client and a handler
/// from disagreeing -- which is the whole claim, and it is checked by the
/// compiler rather than by a review.
fn described(pages: &[Page]) -> TokenStream2 {
    let rows = pages.iter().flat_map(|page| {
        let template = &page.template;
        let module: Vec<_> = page.module.iter().map(|part| ident(part)).collect();
        page.handlers.iter().map(move |found| {
            let verb = ident(found.verb_ident);
            let named = |ty: &Option<syn::Type>| match ty {
                Some(ty) => {
                    let ty = qualified(ty, &module);
                    quote!(::core::option::Option::Some(
                        <#ty as ::zod::Entry>::describe()
                    ))
                }
                None => quote!(::core::option::Option::None),
            };
            let takes = named(&found.body);
            let gives = named(&found.gives);
            quote! {
                ::brocanth_input::Described {
                    path: #template,
                    verb: Verb::#verb,
                    takes: #takes,
                    gives: #gives,
                }
            }
        })
    });

    quote! {
        /// What every route takes and gives, read off the pages while this
        /// crate was compiled.
        ///
        /// A route is a file, a verb is a function, and the signature of
        /// that function says the rest: a second parameter is the body it
        /// takes, and a `Json<T>` return is what it gives. Nothing here is
        /// written by hand, so nothing here can be out of date.
        pub fn described() -> ::std::vec::Vec<::brocanth_input::Described> {
            ::std::vec![#(#rows),*]
        }
    }
}

/// A type as written in a page, said from `src/pages/mod.rs`.
///
/// A page writes `Signup`, and that name means something in the page's own
/// module. The table is emitted one level up, so the name has to carry the
/// module with it: `signup::Signup`.
///
/// A path that already starts somewhere absolute -- `crate`, `::`, `self`,
/// `super` -- is left alone, because it means the same thing from both
/// places. Everything else gets the page's module in front of it, which is
/// the rule the handler itself follows and the reason a body type has to
/// be `pub` in the page that names it.
fn qualified(ty: &syn::Type, module: &[proc_macro2::Ident]) -> TokenStream2 {
    let syn::Type::Path(path) = ty else {
        return quote!(#ty);
    };
    if path.qself.is_some() || path.path.leading_colon.is_some() {
        return quote!(#ty);
    }
    let rooted = path.path.segments.first().is_some_and(|first| {
        first.ident == "crate" || first.ident == "self" || first.ident == "super"
    });
    if rooted {
        return quote!(#ty);
    }
    quote!(#(#module ::)* #ty)
}

/// The `mod` lines, nested to match the directories.
///
/// `#[path]` on every one of them rather than only where it is needed: a file
/// called `[id].rs` needs it, and a rule with an exception is a rule someone
/// has to remember.
fn modules(pages: &[Page]) -> TokenStream2 {
    Node::of(pages).render(&[])
}

#[derive(Default)]
struct Node {
    children: std::collections::BTreeMap<String, Node>,
    /// The file name, for the `#[path]` on a leaf.
    file: Option<String>,
    /// The directory this module stands for, where that is not its own
    /// name. `[section]` is not an identifier, so the module is `_section_`
    /// and the directory has to be said out loud.
    dir: Option<String>,
}

impl Node {
    fn of(pages: &[Page]) -> Self {
        let mut root = Node::default();
        for page in pages {
            let mut node = &mut root;
            // The module names and the directory names run in step: the
            // last module is the file, and the ones before it are the
            // directories above it.
            let dirs: Vec<String> = Path::new(&page.route_file)
                .parent()
                .map(|p| {
                    p.components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            for (depth, part) in page.module.iter().enumerate() {
                node = node.children.entry(part.clone()).or_default();
                if let Some(dir) = dirs.get(depth) {
                    node.dir = Some(dir.clone());
                }
            }
            node.file = Some(
                Path::new(&page.route_file)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
        }
        root
    }

    fn render(&self, _at: &[String]) -> TokenStream2 {
        let items = self.children.iter().map(|(name, child)| {
            let module = ident(name);
            match &child.file {
                Some(file) => quote! {
                    #[path = #file]
                    pub mod #module;
                },
                None => {
                    let inner = child.render(&[]);
                    // `#[path]` on an inline module is what sets the
                    // directory its own children are looked for in, which
                    // is the only way a module called `_section_` can hold
                    // the files in `[section]/`.
                    let dir = child.dir.clone().unwrap_or_else(|| name.clone());
                    quote! {
                        #[path = #dir]
                        pub mod #module {
                            #inner
                        }
                    }
                }
            }
        });
        quote!(#(#items)*)
    }
}

fn collect(root: &Path, dir: &Path, localized: bool, out: &mut Vec<Page>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| {
        format!(
            "cannot read `{}`: {e}\n\
             help: check that the directory exists and that this user may read it",
            dir.display()
        )
    })?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    paths.sort();

    for path in paths {
        if path.is_dir() {
            collect(root, &path, localized, out)?;
            continue;
        }
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        // `mod.rs` is the table itself, which is the one file under here
        // that is not a page.
        if path.file_name().is_some_and(|n| n == "mod.rs") {
            continue;
        }
        out.push(page(root, &path, localized)?);
    }
    Ok(())
}

fn page(root: &Path, path: &Path, localized: bool) -> Result<Page, String> {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let route_file = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");

    let mut module: Vec<String> = relative
        .parent()
        .map(|p| {
            p.components()
                .map(|c| to_module_name(&c.as_os_str().to_string_lossy()))
                .collect()
        })
        .unwrap_or_default();
    module.push(to_module_name(
        &path.file_stem().unwrap_or_default().to_string_lossy(),
    ));

    // The route a document writes, derived by the core from the same file
    // name the table is. One reader, so the two cannot disagree.
    let template = brocanth::routing::route_for_file(&route_file, "")
        .map(|route| route.pattern().to_string())
        .map_err(|e| {
            format!(
                "`{route_file}` is not a route: {e}\n\
                 help: name the file after its path: `users/[id].rs` for `/users/{{id}}`"
            )
        })?;

    let file = parse(path, &route_file)?;
    let localized = localized && is_localized(&file, &route_file, &template)?;
    let declares_localized = file.items.iter().any(|item| {
        matches!(item, syn::Item::Const(c)
            if c.ident == "LOCALIZED" && matches!(c.vis, syn::Visibility::Public(_)))
    });
    let search_params = declares_search_params(&file, &route_file)?;
    Ok(Page {
        handlers: handlers(&file, &route_file)?,
        route_file,
        source: path.to_path_buf(),
        module,
        template,
        localized,
        declares_localized,
        search_params,
    })
}

/// Whether a page names the struct it reads its query string into, with
/// `pub type SearchParams = ..;` (`docs/tanstack.md`, T16 and T37).
///
/// Read as `LOCALIZED` is: by this macro, off the parsed file. Only the
/// name is checked here; the compiler checks that the type implements
/// `brocanth::routing::SearchParams` where the helper names it. A private
/// alias is an error, because the helper in `routes` cannot reach it.
fn declares_search_params(file: &syn::File, route_file: &str) -> Result<bool, String> {
    for item in &file.items {
        let syn::Item::Type(alias) = item else {
            continue;
        };
        if alias.ident != "SearchParams" {
            continue;
        }
        if !matches!(alias.vis, syn::Visibility::Public(_)) {
            return Err(format!(
                "`{route_file}` has a private `type SearchParams`, and the route helper \
                 that names it cannot reach it\n\
                 help: write `pub type SearchParams = YourParams;`"
            ));
        }
        if !alias.generics.params.is_empty() {
            return Err(format!(
                "`{route_file}`: `SearchParams` takes generic parameters, and the route \
                 helper names one type\n\
                 help: write `pub type SearchParams = YourParams<Concrete>;`"
            ));
        }
        return Ok(true);
    }
    Ok(false)
}

/// A page's source, parsed.
///
/// Parsed rather than scanned for `pub fn handle`: that text appears in a doc
/// comment in the file the scaffold writes, and a route table that depends on
/// where a comment is would be a route table nobody could trust.
fn parse(path: &Path, route_file: &str) -> Result<syn::File, String> {
    let source = std::fs::read_to_string(path).map_err(|e| {
        format!(
            "cannot read `{}`: {e}\n\
                 help: check that the file exists and that this user may read it",
            path.display()
        )
    })?;
    syn::parse_file(&source).map_err(|e| {
        format!("`{route_file}` is not valid Rust: {e}\nhelp: fix the syntax, then build again")
    })
}

/// Whether a page takes a locale segment, under the `localized` word.
///
/// Yes by default. The page says no in its own file, next to the handler
/// it changes: `pub const LOCALIZED: bool = false;` (U2 in
/// `docs/i18n-urls.md`). The value must be a `bool` literal, because this
/// macro reads it and cannot run code.
///
/// A route whose last segment has a `.` (`/robots.txt`) is a file, and the
/// i18n hook never gives a file a segment, so it says no without the const
/// (U20). A file that says yes is an error: its helper would build a URL
/// the hook does not treat as localized.
fn is_localized(file: &syn::File, route_file: &str, template: &str) -> Result<bool, String> {
    const FIX: &str = "help: write `pub const LOCALIZED: bool = false;` to keep this page \
                       out of the locale segment, or delete the const";
    let mut said = None;
    for item in &file.items {
        let syn::Item::Const(constant) = item else {
            continue;
        };
        if constant.ident != "LOCALIZED" {
            continue;
        }
        if !matches!(constant.vis, syn::Visibility::Public(_)) {
            return Err(format!(
                "`{route_file}` has a private `const LOCALIZED`, and `pages!` reads \
                 only a `pub` one\n{FIX}"
            ));
        }
        let is_bool = matches!(&*constant.ty, syn::Type::Path(ty)
            if ty.qself.is_none() && ty.path.is_ident("bool"));
        let value = match &*constant.expr {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Bool(value),
                ..
            }) if is_bool => value.value,
            _ => {
                return Err(format!(
                    "`{route_file}`: `LOCALIZED` must be a `bool` literal, because \
                     `pages!` reads it while the crate compiles and cannot run code\n{FIX}"
                ))
            }
        };
        said = Some(value);
    }
    match (is_file(template), said) {
        (true, Some(true)) => Err(format!(
            "`{route_file}` says `LOCALIZED = true`, but `{template}` is a file, \
             and the i18n hook never gives a file a locale segment\n\
             help: delete the const: the page keeps `path()` with no locale"
        )),
        (true, _) => Ok(false),
        (false, said) => Ok(said.unwrap_or(true)),
    }
}

/// Whether a route is a file: its last segment has a `.`, the i18n hook's
/// rule (U20 in `docs/i18n-urls.md`).
fn is_file(template: &str) -> bool {
    template
        .rsplit('/')
        .next()
        .is_some_and(|last| last.contains('.'))
}

/// The verbs a page answers, by parsing it.
fn handlers(file: &syn::File, route_file: &str) -> Result<Vec<Found>, String> {
    let mut found = Vec::new();
    for item in &file.items {
        let syn::Item::Fn(function) = item else {
            continue;
        };
        if !matches!(function.vis, syn::Visibility::Public(_)) {
            continue;
        }
        let name = function.sig.ident.to_string();
        if !name.starts_with("handle") {
            continue;
        }
        let Some((_, verb_ident, verb)) = VERBS.iter().find(|(candidate, _, _)| *candidate == name)
        else {
            let known = VERBS
                .iter()
                .map(|(name, _, _)| *name)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "`{route_file}` has `pub fn {name}`, which is not a verb: \
                 the framework reads the verb off the name, and the names \
                 it reads are {known}\n\
                 help: rename it, or make it private if it is not a handler"
            ));
        };
        found.push(Found {
            body: body_of(&function.sig, route_file, &name)?,
            gives: gives_of(&function.sig),
            is_async: function.sig.asyncness.is_some(),
            name,
            verb_ident,
            verb: *verb,
        });
    }
    Ok(found)
}

/// What the handler takes, past the context.
///
/// One parameter is the context and nothing else; two is the context and a
/// body, which the framework reads and checks before the handler runs. A
/// third has nowhere to come from, and saying so here is better than a
/// trait bound nobody can read.
fn body_of(
    sig: &syn::Signature,
    route_file: &str,
    name: &str,
) -> Result<Option<syn::Type>, String> {
    match sig.inputs.len() {
        0 | 1 => Ok(None),
        2 => match &sig.inputs[1] {
            syn::FnArg::Typed(arg) => Ok(Some((*arg.ty).clone())),
            syn::FnArg::Receiver(_) => Err(format!(
                "`{route_file}`: `{name}` takes `self`, and a page is a \
                 function rather than a method\n\
                 help: write `pub fn {name}(ctx: &mut Ctx)` as a free function"
            )),
        },
        many => Err(format!(
            "`{route_file}`: `{name}` takes {many} parameters, and a handler \
             takes at most two\n\
             help: take the context, and at most one more -- the body, which \
             the framework reads and checks before calling it"
        )),
    }
}

/// What the handler gives, for one that says.
///
/// `Result<Json<T>, Error>` names `T`; anything else names nothing. That
/// is the opt-in, and it is deliberate: `impl IntoResponse` is the
/// documented way to write a page and must keep working, so a page
/// contributes a response schema when it wraps one and not otherwise.
fn gives_of(sig: &syn::Signature) -> Option<syn::Type> {
    let syn::ReturnType::Type(_, returned) = &sig.output else {
        return None;
    };
    inside(returned, "Result").and_then(|ok| inside(ok, "Json").cloned())
}

/// The first type argument of `Name<..>`, as written.
fn inside<'t>(ty: &'t syn::Type, outer: &str) -> Option<&'t syn::Type> {
    let syn::Type::Path(path) = ty else {
        return None;
    };
    let last = path.path.segments.last()?;
    if last.ident != outer {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    args.args.iter().find_map(|arg| match arg {
        syn::GenericArgument::Type(inner) => Some(inner),
        _ => None,
    })
}

/// `routes::users::id::path(7)`, one function per route.
///
/// The core already knows how to write these -- `generate_helpers` emits a
/// signature taking exactly that route's parameters, so a wrong count is a
/// compile error rather than a 500. All this does is hand it what `pages!`
/// has already read, instead of making a `build.rs` read the tree a second
/// time.
///
/// The Crystal page_router generates `UserPage.path(123)` from the file
/// location for the same reason: a link is to a route, and a route is a
/// file, so a link should not be a string anybody can mistype.
fn helpers(root: &Path, pages: &[Page]) -> Result<TokenStream2, String> {
    let base = root.to_string_lossy();
    let mut routes = Vec::with_capacity(pages.len());
    for page in pages {
        let file = format!("{base}/{}", page.route_file);
        let helper = RouteHelper::for_file(&file, &base).map_err(|e| {
            format!(
                "`{}` is not a route: {e}\n\
                     help: name the file after its path: `users/[id].rs` for `/users/{{id}}`",
                page.route_file
            )
        })?;
        let verbs: Vec<Verb> = page.handlers.iter().map(|found| found.verb).collect();
        let mut helper = helper.with_verbs(verbs).localized(page.localized);
        if page.search_params {
            // From `routes`, the module the helpers are generated into, up
            // one to where `pages!` declared the page modules.
            helper =
                helper.search_params(format!("super::{}::SearchParams", page.module.join("::")));
        }
        routes.push(helper);
    }

    let source = generate_helpers(&routes).map_err(|e| {
        format!(
            "the route helpers cannot be generated: {e}\nhelp: rename the page the message names"
        )
    })?;
    let body: TokenStream2 = source.parse().map_err(|e| {
        format!(
            "the generated route helpers do not parse: {e}\n\
             help: this is a bug in brocanth-pages; report it with the pages tree"
        )
    })?;

    Ok(quote! {
        /// One function per route: `routes::users::id::path(7)`.
        ///
        /// Generated from the directory, so a link to a route that does not
        /// exist does not compile, and neither does one missing a parameter.
        pub mod routes {
            #body
        }
    })
}

fn error(message: &str) -> TokenStream2 {
    quote!(compile_error!(#message);)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pages tree on disk, because this macro's whole input is a directory
    /// and a fixture that is not one would be testing something else.
    fn tree(files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "brocanth-pages-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        for (path, body) in files {
            let full = root.join("src/pages").join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, body).unwrap();
        }
        root
    }

    fn table(files: &[(&str, &str)]) -> String {
        let root = tree(files);
        let out = expand(Path::new("src/pages"), &root, Words::default()).to_string();
        let _ = std::fs::remove_dir_all(&root);
        out
    }

    fn localized_table(files: &[(&str, &str)]) -> String {
        let root = tree(files);
        let words = Words {
            localized: true,
            ..Words::default()
        };
        let out = expand(Path::new("src/pages"), &root, words).to_string();
        let _ = std::fs::remove_dir_all(&root);
        out
    }

    #[test]
    fn without_the_word_a_helper_takes_no_locale_and_the_const_is_not_read() {
        // A project without per-language URLs must expand as before, even
        // with a file that carries the const.
        let out = table(&[
            ("about.rs", GET),
            (
                "healthz.rs",
                &format!("pub const LOCALIZED: i32 = 1;\n{GET}"),
            ),
        ]);
        assert!(!out.contains("compile_error !"), "{out}");
        assert!(!out.contains("LocaleSegment"), "{out}");
        assert!(!out.contains("LOCALIZED_TEMPLATES"), "{out}");
    }

    #[test]
    fn with_the_word_a_page_takes_the_locale_by_default() {
        let out = localized_table(&[("about.rs", GET), ("users/[id].rs", GET)]);
        assert!(
            out.contains(
                "pub fn path (locale : impl :: brocanth :: routing :: LocaleSegment , id : impl"
            ),
            "{out}"
        );
        assert!(out.contains("pub fn bare (id : impl"), "{out}");
        assert!(
            out.contains(
                r#"pub const LOCALIZED_TEMPLATES : & [& str] = & ["/about" , "/users/{id}"]"#
            ),
            "{out}"
        );
    }

    #[test]
    fn a_page_opts_out_in_its_own_file() {
        let out = localized_table(&[
            ("about.rs", GET),
            (
                "healthz.rs",
                &format!("pub const LOCALIZED: bool = false;\n{GET}"),
            ),
        ]);
        assert!(
            out.contains(r#"pub const LOCALIZED_TEMPLATES : & [& str] = & ["/about"]"#),
            "{out}"
        );
        // The hook learns the opt-out, so it does not redirect the page.
        assert!(
            out.contains(r#"pub const UNLOCALIZED_TEMPLATES : & [& str] = & ["/healthz"]"#),
            "{out}"
        );
        // Named once, so a binary crate does not call it never used.
        assert!(
            out.contains("const _ : () = { let _ = healthz :: LOCALIZED ; } ;"),
            "{out}"
        );
        let healthz = out.find("pub mod healthz {").expect("the helper module");
        let helper = &out[healthz..];
        assert!(helper.contains("pub fn path () ->"), "{helper}");
    }

    #[test]
    fn a_page_may_say_yes_out_loud() {
        let out = localized_table(&[(
            "about.rs",
            &format!("pub const LOCALIZED: bool = true;\n{GET}"),
        )]);
        assert!(out.contains(r#"& ["/about"]"#), "{out}");
    }

    #[test]
    fn a_const_that_is_not_a_bool_literal_is_an_error_with_help() {
        for body in [
            "pub const LOCALIZED: bool = !true;",
            "pub const LOCALIZED: i32 = 0;",
            "pub const LOCALIZED: bool = OTHER;",
        ] {
            let out = localized_table(&[("about.rs", &format!("{body}\n{GET}"))]);
            assert!(out.contains("compile_error !"), "{body}: {out}");
            assert!(out.contains("must be a `bool` literal"), "{body}: {out}");
            assert!(
                out.contains("\\nhelp: write `pub const LOCALIZED: bool = false;`"),
                "{out}"
            );
        }
    }

    #[test]
    fn a_private_const_is_an_error_rather_than_ignored() {
        let out = localized_table(&[(
            "about.rs",
            &format!("const LOCALIZED: bool = false;\n{GET}"),
        )]);
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("private `const LOCALIZED`"), "{out}");
    }

    #[test]
    fn a_file_route_keeps_no_segment() {
        let out = localized_table(&[("index.rs", GET), ("robots.txt.rs", GET)]);
        assert!(
            out.contains(r#"pub const LOCALIZED_TEMPLATES : & [& str] = & ["/"]"#),
            "{out}"
        );
        let out = localized_table(&[(
            "robots.txt.rs",
            &format!("pub const LOCALIZED: bool = true;\n{GET}"),
        )]);
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("is a file"), "{out}");
    }

    #[test]
    fn the_table_calls_mounted_only_when_it_was_asked_to() {
        // `mounted` is written by the generator, not by this macro, so a
        // project that mounts nothing must not be told to call a function
        // nobody wrote.
        let root = tree(&[("index.rs", "pub fn handle() {}")]);
        let plain = expand(Path::new("src/pages"), &root, Words::default()).to_string();
        assert!(!plain.contains("mounted"), "{plain}");

        let mounting = expand(
            Path::new("src/pages"),
            &root,
            Words {
                mounts: true,
                ..Words::default()
            },
        )
        .to_string();
        assert!(
            mounting.contains("crate :: pages :: mounted (& mut routes)"),
            "{mounting}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    const GET: &str = "pub fn handle(ctx: &mut Ctx) -> Result<(), Error> { Ok(()) }";

    #[test]
    fn a_file_is_a_route_and_nothing_else_has_to_say_so() {
        let out = table(&[("index.rs", GET), ("about.rs", GET)]);
        assert!(
            out.contains(r#"routes . file ("index.rs" , "" , Verb :: Get"#),
            "{out}"
        );
        assert!(
            out.contains(r#"routes . file ("about.rs" , "" , Verb :: Get"#),
            "{out}"
        );
        assert!(out.contains("pub mod index ;"), "{out}");
        assert!(out.contains("pub mod about ;"), "{out}");
    }

    #[test]
    fn the_verb_is_read_off_the_handlers_name() {
        let out = table(&[(
            "users/[id].rs",
            "pub fn handle(c: &mut Ctx) -> R { }\n\
             pub fn handle_post(c: &mut Ctx) -> R { }\n\
             pub fn handle_delete(c: &mut Ctx) -> R { }",
        )]);
        for verb in ["Verb :: Get", "Verb :: Post", "Verb :: Delete"] {
            assert!(out.contains(verb), "{verb} missing from {out}");
        }
        assert!(!out.contains("Verb :: Put"), "a verb nobody wrote: {out}");
    }

    #[test]
    fn a_file_name_that_is_not_an_identifier_still_reaches_its_module() {
        let out = table(&[("users/[id].rs", GET)]);
        // The route keeps the brackets; the module gets the name rsx would
        // have given the template beside it, so the two agree.
        assert!(out.contains(r#""users/[id].rs""#), "{out}");
        assert!(out.contains(r#"# [path = "[id].rs"]"#), "{out}");
        assert!(out.contains("pub mod users { # [path"), "{out}");
        assert!(out.contains("_id_ :: handle"), "{out}");
    }

    #[test]
    fn a_handler_whose_name_is_not_a_verb_names_the_ones_that_are() {
        // Silence here would be a handler that compiles, is never routed,
        // and answers nothing -- the failure this macro is most able to
        // cause and least able to let stand.
        let out = table(&[("index.rs", "pub fn handle_json(c: &mut Ctx) -> R { }")]);
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("is not a verb"), "{out}");
        assert!(out.contains("handle_post"), "the message lists them: {out}");
        assert!(out.contains("\\nhelp: rename it"), "{out}");
    }

    #[test]
    fn a_sync_page_is_registered_exactly_as_it_was() {
        // Every page written before async existed must expand to the same
        // row, or a project that changed nothing stops compiling.
        let out = table(&[("index.rs", GET)]);
        assert!(
            out.contains("Verb :: Get , page (index :: handle))"),
            "{out}"
        );
        assert!(!out.contains("page_async"), "{out}");
    }

    #[test]
    fn an_async_page_is_awaited_rather_than_called() {
        let out = table(&[(
            "users/[id].rs",
            "pub async fn handle(c: &mut Ctx) -> Result<impl IntoResponse, Error> { }\n\
             pub fn handle_delete(c: &mut Ctx) -> R { }",
        )]);
        assert!(out.contains("Verb :: Get , page_async (| ctx |"), "{out}");
        assert!(
            out.contains("users :: _id_ :: handle (ctx) . await"),
            "{out}"
        );
        // The two kinds share a page and a table; each keeps its own row.
        assert!(
            out.contains("Verb :: Delete , page (users :: _id_ :: handle_delete))"),
            "{out}"
        );
    }

    #[test]
    fn an_async_page_that_takes_a_body_reads_it_before_the_future_starts() {
        let out = table(&[(
            "signup.rs",
            "pub async fn handle_post(c: &mut Ctx, body: Signup) -> R { }",
        )]);
        assert!(
            out.contains("page_with_body_async (| ctx , body |"),
            "{out}"
        );
        assert!(
            out.contains("signup :: handle_post (ctx , body) . await"),
            "{out}"
        );
    }

    #[test]
    fn a_private_handler_is_not_a_route_and_is_not_an_error() {
        // `fn handle_thing` without `pub` is a helper, and plenty of pages
        // have one.
        let out = table(&[(
            "index.rs",
            "fn handle_nothing_special() {}\npub fn handle(c: &mut Ctx) -> R { }",
        )]);
        assert!(!out.contains("compile_error !"), "{out}");
        assert!(out.contains("Verb :: Get"), "{out}");
    }

    #[test]
    fn a_page_with_no_handler_at_all_is_an_error() {
        let out = table(&[("index.rs", GET), ("draft.rs", "// later")]);
        assert!(out.contains("declares no handler"), "{out}");
        assert!(out.contains("\\nhelp: "), "{out}");
    }

    #[test]
    fn a_file_beside_a_directory_of_the_same_name_is_refused() {
        // `users.rs` would be declared as `mod users` with a `#[path]`, and
        // the `users::_id_` its sibling rows call would not exist.
        let out = table(&[("users.rs", GET), ("users/[id].rs", GET)]);
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("move `users.rs` to `users/index.rs`"), "{out}");
    }

    #[test]
    fn mod_rs_is_the_table_rather_than_a_page() {
        let out = table(&[("index.rs", GET), ("mod.rs", "// the table itself")]);
        assert!(!out.contains(r#""mod.rs""#), "{out}");
        assert!(!out.contains("compile_error !"), "{out}");
    }

    #[test]
    fn a_template_beside_a_page_is_not_a_page() {
        let out = table(&[
            ("index.rs", GET),
            ("index.rsx", "pub fn Index() -> Element { <p>hi</p> }"),
        ]);
        assert!(!out.contains(".rsx"), "{out}");
    }

    #[test]
    fn an_empty_directory_is_a_server_that_answers_nothing() {
        let out = table(&[("layout.rsx", "pub fn Layout() -> Element { <p/> }")]);
        assert!(out.contains("no pages found"), "{out}");
    }

    #[test]
    fn a_link_is_a_function_rather_than_a_string() {
        // Crystal's page_router generates `UserPage.path(123)` from the file
        // location. Same promise: a route is a file, so a link is not a
        // string anybody can mistype.
        let out = table(&[("index.rs", GET), ("users/[id].rs", GET)]);
        assert!(out.contains("pub mod routes"), "{out}");
        // Taking exactly that route's parameters, which is what makes a
        // wrong count a compile error at the call site.
        assert!(out.contains("pub fn path (id : impl"), "{out}");
        assert!(out.contains(r#""/users/""#), "{out}");
    }

    #[test]
    fn the_helpers_know_the_verbs_the_page_answers() {
        let out = table(&[(
            "users/[id].rs",
            "pub fn handle(c: &mut Ctx) -> R { }\npub fn handle_post(c: &mut Ctx) -> R { }",
        )]);
        assert!(out.contains(r#""GET""#), "{out}");
        assert!(out.contains(r#""POST""#), "{out}");
        assert!(!out.contains(r#""DELETE""#), "{out}");
    }

    #[test]
    fn every_route_carries_the_function_that_answers_it() {
        // The pattern does not say which file it came from, so a listing
        // that printed only the URL would send a reader grepping.
        let out = table(&[(
            "users/[id].rs",
            "pub fn handle(c: &mut Ctx) -> R { }\npub fn handle_post(c: &mut Ctx) -> R { }",
        )]);
        assert!(
            out.contains(r#"(Verb :: Get , "/users/{id}" , "users::_id_::handle")"#),
            "{out}"
        );
        assert!(
            out.contains(r#"(Verb :: Post , "/users/{id}" , "users::_id_::handle_post")"#),
            "{out}"
        );
    }

    #[test]
    fn the_handler_table_is_there_without_describe() {
        // `described` names `brocanth_input` and `zod`, so it is the
        // opt-in. This one names nothing, so it costs nothing and is
        // always emitted.
        let out = table(&[("index.rs", GET)]);
        assert!(out.contains("pub fn handlers ()"), "{out}");
        assert!(!out.contains("pub fn described ()"), "{out}");
    }

    #[test]
    fn every_page_is_watched_so_an_edit_rebuilds_the_table() {
        let out = table(&[("index.rs", GET), ("about.rs", GET)]);
        assert_eq!(out.matches("include_bytes !").count(), 2, "{out}");
    }

    #[test]
    fn the_rows_are_ordered_by_path_rather_than_by_the_filesystem() {
        // Two runs over the same tree have to produce the same table, or a
        // diff of the expansion says nothing and a build is not reproducible.
        let files = [("users/[id].rs", GET), ("about.rs", GET), ("index.rs", GET)];
        assert_eq!(table(&files), table(&files));
        let out = table(&files);
        let about = out.find(r#""about.rs""#).unwrap();
        let index = out.find(r#""index.rs""#).unwrap();
        let users = out.find(r#""users/[id].rs""#).unwrap();
        assert!(about < index && index < users, "{out}");
    }

    #[test]
    fn a_page_that_names_its_search_params_gets_with_and_its_keys() {
        let out = table(&[
            ("about.rs", GET),
            (
                "posts/index.rs",
                &format!("pub type SearchParams = Params;\n{GET}"),
            ),
        ]);
        assert!(!out.contains("compile_error !"), "{out}");
        // From `routes::posts`, up to `routes`, then to the pages module.
        assert!(
            out.contains(
                "pub fn with (search : & super :: super :: posts :: index :: SearchParams)"
            ),
            "{out}"
        );
        assert!(out.contains("SEARCH_KEYS"), "{out}");
        // A page without the alias keeps `path` alone.
        assert_eq!(out.matches("pub fn with").count(), 1, "{out}");
    }

    #[test]
    fn a_private_search_params_alias_is_an_error_with_help() {
        let out = table(&[("posts.rs", &format!("type SearchParams = Params;\n{GET}"))]);
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("private `type SearchParams`"), "{out}");
        assert!(out.contains("help: write `pub type SearchParams"), "{out}");
    }
}
