//! From the grammar to the two things a route source owes a project: a
//! `mount` function that fills the one table, and a `path()` per route.
//!
//! # Why the walk carries a prefix and a helper path
//!
//! A `scope` or a `resources` block changes two things about everything
//! inside it: where it answers, and what its helper is called. Both are
//! accumulated here, at expansion time, so the emitted table is a flat list
//! of `routes.route(..)` calls with no nesting left in it. Nothing at run
//! time has to walk a tree, and the expansion reads like the table it is.

use std::collections::{BTreeMap, HashSet};

use brocanth::routing::{generate_helpers, RouteHelper, RouteTemplate, Verb};
use proc_macro2::{Ident, Span, TokenStream as TokenStream2};
use quote::{quote, quote_spanned};
use syn::spanned::Spanned;

use crate::parse::{Action, BlockKind, Group, Item, Resource, Route, Routes, Unlocalized};

/// One registration: one path, one verb, one handler.
struct Emit {
    /// The path in brocanth syntax, without the mount prefix.
    template: String,
    verb: Verb,
    /// The expression that produces a `Handler`.
    handler: TokenStream2,
    /// Where this route's `path()` helper goes.
    helper: Vec<String>,
    /// The line that asked for it, for every message about it.
    span: Span,
    /// The helper takes a locale: `path(locale, ..)`.
    localized: bool,
    /// `search: T`: the struct, as a path from the `routes` module, and
    /// where it was written. The helper gains `with` and `SEARCH_KEYS`.
    search: Option<(String, Span)>,
}

/// What the rows of one helper share: one URL, its verbs, and at most one
/// search params struct.
struct Shared {
    template: String,
    verbs: Vec<Verb>,
    localized: bool,
    search: Option<String>,
}

/// Where the walk currently is.
#[derive(Clone, Default)]
struct Walk {
    /// The URL prefix accumulated so far, `""` at the top.
    prefix: String,
    /// The helper module path accumulated so far.
    helper: Vec<String>,
    /// Set by `shallow: true` on an ancestor: where a nested resource hangs
    /// its member routes instead of under the parent.
    shallow: Option<Anchor>,
    /// The routes here take a locale segment: the table said `localized;`
    /// and no `unlocalized { .. }` encloses them.
    localized: bool,
    /// The table said `localized;`, so `unlocalized { .. }` means something.
    table_localized: bool,
}

/// The position a shallow nesting falls back to.
#[derive(Clone)]
struct Anchor {
    prefix: String,
    helper: Vec<String>,
}

/// The whole expansion, and every complaint it has.
#[derive(Default)]
struct State {
    rows: Vec<Emit>,
    errors: Option<syn::Error>,
}

impl State {
    fn complain(&mut self, span: Span, message: impl std::fmt::Display) {
        let error = syn::Error::new(span, message);
        match &mut self.errors {
            Some(existing) => existing.combine(error),
            None => self.errors = Some(error),
        }
    }

    fn items(&mut self, items: &[Item], walk: &Walk) {
        for item in items {
            match item {
                Item::Route(route) => self.route(route, walk),
                Item::Group(group) => self.group(group, walk),
                Item::Resource(resource) => self.resource(resource, walk),
                Item::Unlocalized(block) => self.unlocalized(block, walk),
                Item::Block(block) => self.complain(
                    block.span,
                    format!(
                        "`{}` only means something inside a `resources` or `resource` block",
                        match block.kind {
                            BlockKind::Member => "member",
                            BlockKind::Collection => "collection",
                        }
                    ),
                ),
            }
        }
    }

    fn route(&mut self, route: &Route, walk: &Walk) {
        let Some(template) = self.join(&walk.prefix, &route.path, route.path_span) else {
            return;
        };
        let helper = local_helper(&walk.helper, route.name.as_ref(), &route.path);
        let handler = &route.handler;
        // A bare path is a function, and a function is not a `Handler` until
        // `page` wraps it -- that wrapping is where the compiler checks the
        // signature and the return type. Anything else is taken as already
        // being a `Handler`, which is the escape hatch for a wrapper a project
        // writes itself, such as one that reads a body.
        let handler = if matches!(handler, syn::Expr::Path(_)) {
            quote_spanned!(handler.span()=> page(#handler))
        } else {
            quote!(#handler)
        };
        self.rows.push(Emit {
            localized: walk.localized && !is_file(&template),
            template,
            verb: route.verb,
            handler,
            helper,
            span: route.path_span,
            search: route
                .search
                .as_ref()
                .map(|search| (search.relative_to_helpers(), search.span)),
        });
    }

    /// `unlocalized { .. }`: the same position, with no locale segment.
    fn unlocalized(&mut self, block: &Unlocalized, walk: &Walk) {
        if !walk.table_localized {
            self.complain(
                block.span,
                "`unlocalized` only means something in a table that starts with \
                 `localized;`, where every other route takes a locale segment",
            );
            return;
        }
        self.items(
            &block.items,
            &Walk {
                localized: false,
                ..walk.clone()
            },
        );
    }

    fn group(&mut self, group: &Group, walk: &Walk) {
        let Some(prefix) = self.join(&walk.prefix, &group.path, group.path_span) else {
            return;
        };
        // A group nests the URL and the helper modules together, so a helper
        // path always reads like the URL it builds -- the same promise the
        // file side keeps, where `admin/users.rs` is `/admin/users`. Neither
        // group touches the handler path: a handler is an item the author
        // wrote and an editor can follow, and a macro that silently prepended
        // `admin::` to it would name a module that appears in no file.
        let helper = match &group.name {
            Some(name) => push(&walk.helper, &sanitize(&name.to_string())),
            None => extend(&walk.helper, &segments_of(&group.path)),
        };
        self.items(
            &group.items,
            &Walk {
                prefix,
                helper,
                ..walk.clone()
            },
        );
    }

    fn resource(&mut self, resource: &Resource, walk: &Walk) {
        let actions = self.actions(resource);
        let Some(base) = self.join(&walk.prefix, &resource.path, resource.path_span) else {
            return;
        };
        let base_helper = local_helper(&walk.helper, resource.name.as_ref(), &resource.path);

        // Rails calls the member parameter `:id`, and the same parameter
        // `:post_id` once something is nested under it, because a template
        // cannot name `{id}` twice. brocanth's `RouteTemplate` says the same
        // thing with an error, so the two names are not a style choice.
        let member_param = resource
            .param
            .as_ref()
            .map_or_else(|| "id".to_owned(), ToString::to_string);
        let nested_param = resource.param.as_ref().map_or_else(
            || format!("{}_id", singularize(&last_literal(&resource.path))),
            ToString::to_string,
        );

        // A shallow nesting moves only the member routes, and only up to
        // where the shallow ancestor sits.
        let (member_root, member_root_helper) = match (&walk.shallow, resource.singular) {
            (Some(anchor), false) => {
                let Some(root) = self.join(&anchor.prefix, &resource.path, resource.path_span)
                else {
                    return;
                };
                (
                    root,
                    local_helper(&anchor.helper, resource.name.as_ref(), &resource.path),
                )
            }
            _ => (base.clone(), base_helper.clone()),
        };
        let (member, member_helper) = if resource.singular {
            (member_root.clone(), member_root_helper.clone())
        } else {
            (
                child(&member_root, &format!("{{{member_param}}}")),
                push(&member_root_helper, &sanitize(&member_param)),
            )
        };

        for action in actions {
            let function = Ident::new(action.function(), resource.controller_span);
            let controller = &resource.controller;
            let handler = quote_spanned!(resource.controller_span=> page(#controller::#function));
            let (template, helper) = match action {
                Action::Index | Action::Create => (base.clone(), base_helper.clone()),
                Action::New => (child(&base, "new"), push(&base_helper, "new")),
                Action::Show | Action::Update | Action::Destroy => {
                    (member.clone(), member_helper.clone())
                }
                Action::Edit => (child(&member, "edit"), push(&member_helper, "edit")),
            };
            for &verb in verbs_of(action) {
                self.rows.push(Emit {
                    template: template.clone(),
                    verb,
                    // One box per verb: `Handler` is a boxed closure, so
                    // PATCH and PUT cannot share one.
                    handler: handler.clone(),
                    helper: helper.clone(),
                    span: resource.span,
                    localized: walk.localized && !is_file(&template),
                    search: None,
                });
            }
        }

        if resource.items.is_empty() {
            return;
        }
        // Anything written in the block is nested under one member, because
        // `/posts/{post_id}/comments` is what a nested resource means. The
        // `member` and `collection` blocks are the two exceptions, and they
        // say so by name.
        let (nested_prefix, nested_helper) = if resource.singular {
            (member_root.clone(), member_root_helper.clone())
        } else {
            (
                child(&member_root, &format!("{{{nested_param}}}")),
                push(&member_root_helper, &sanitize(&nested_param)),
            )
        };
        let anchor = if resource.shallow {
            walk.shallow.clone().or_else(|| {
                Some(Anchor {
                    prefix: walk.prefix.clone(),
                    helper: walk.helper.clone(),
                })
            })
        } else {
            walk.shallow.clone()
        };
        for item in &resource.items {
            match item {
                Item::Block(block) => {
                    let walk = match block.kind {
                        BlockKind::Member => Walk {
                            prefix: member.clone(),
                            helper: member_helper.clone(),
                            shallow: None,
                            ..walk.clone()
                        },
                        BlockKind::Collection => Walk {
                            prefix: base.clone(),
                            helper: base_helper.clone(),
                            shallow: None,
                            ..walk.clone()
                        },
                    };
                    self.items(&block.items, &walk);
                }
                other => self.items(
                    std::slice::from_ref(other),
                    &Walk {
                        prefix: nested_prefix.clone(),
                        helper: nested_helper.clone(),
                        shallow: anchor.clone(),
                        ..walk.clone()
                    },
                ),
            }
        }
    }

    /// Which of the seven a resource keeps.
    fn actions(&mut self, resource: &Resource) -> Vec<Action> {
        // A singular resource is one of a thing, so there is nothing to list.
        let available: Vec<Action> = Action::ALL
            .into_iter()
            .filter(|action| !(resource.singular && *action == Action::Index))
            .collect();

        if let (Some((_, only)), Some(_)) = (&resource.only, &resource.except) {
            self.complain(
                *only,
                "`only:` and `except:` are two answers to the same question; write one",
            );
            return available;
        }

        if let Some((wanted, span)) = &resource.only {
            for action in wanted {
                if !available.contains(action) {
                    self.complain(
                        *span,
                        format!(
                            "a singular `resource` has no `{}`; it is one of a thing",
                            action.function()
                        ),
                    );
                }
            }
            return available
                .into_iter()
                .filter(|action| wanted.contains(action))
                .collect();
        }

        if let Some((unwanted, _)) = &resource.except {
            return available
                .into_iter()
                .filter(|action| !unwanted.contains(action))
                .collect();
        }
        available
    }

    /// Append `path` to `prefix`, complaining if `path` is not a path.
    fn join(&mut self, prefix: &str, path: &str, span: Span) -> Option<String> {
        if !path.starts_with('/') {
            self.complain(span, format!("a path starts with `/`; `{path}` does not"));
            return None;
        }
        Some(join(prefix, path))
    }
}

/// The verbs one action answers.
///
/// `update` answers both PATCH and PUT, as Rails does: PATCH is the correct
/// verb for a partial update and PUT is what older clients and plain HTML
/// tooling send.
fn verbs_of(action: Action) -> &'static [Verb] {
    match action {
        Action::Index | Action::New | Action::Show | Action::Edit => &[Verb::Get],
        Action::Create => &[Verb::Post],
        Action::Update => &[Verb::Patch, Verb::Put],
        Action::Destroy => &[Verb::Delete],
    }
}

/// The entry point: tokens in, a module out.
pub fn expand(input: TokenStream2) -> TokenStream2 {
    let routes = match syn::parse2::<Routes>(input) {
        Ok(routes) => routes,
        Err(error) => return error.to_compile_error(),
    };

    let mut state = State::default();
    state.items(
        &routes.items,
        &Walk {
            localized: routes.localized,
            table_localized: routes.localized,
            ..Walk::default()
        },
    );
    if let Some(error) = state.errors {
        return error.to_compile_error();
    }

    let helpers = match check(&state.rows) {
        Ok(helpers) => helpers,
        Err(error) => return error.to_compile_error(),
    };

    let localized_templates = if routes.localized {
        let templates: std::collections::BTreeSet<&str> = state
            .rows
            .iter()
            .filter(|row| row.localized)
            .map(|row| row.template.as_str())
            .collect();
        let templates = templates.into_iter();
        // A file keeps no segment by the hook's own rule, so it needs no row.
        let kept: std::collections::BTreeSet<&str> = state
            .rows
            .iter()
            .filter(|row| !row.localized && !is_file(&row.template))
            .map(|row| row.template.as_str())
            .collect();
        let kept = kept.into_iter();
        quote! {
            /// Every route of this table that takes a locale segment,
            /// relative to the prefix `mount` is given. Hand it to the i18n
            /// plugin, which refuses to start when `[i18n] unprefixed`
            /// covers one of them.
            #[allow(dead_code)]
            pub const LOCALIZED_TEMPLATES: &[&str] = &[#(#templates),*];

            /// Every route inside `unlocalized { .. }`, relative to the
            /// same prefix. Hand it to the i18n plugin, so the hook gives
            /// each the one URL its helper writes, with no redirect.
            #[allow(dead_code)]
            pub const UNLOCALIZED_TEMPLATES: &[&str] = &[#(#kept),*];
        }
    } else {
        TokenStream2::new()
    };

    let rows = state.rows.iter().map(|row| {
        let template = &row.template;
        let verb = Ident::new(verb_ident(row.verb), row.span);
        let handler = &row.handler;
        quote_spanned! {row.span=>
            routes.route(&at(prefix, #template), ::brocanth::routing::Verb::#verb, #handler)?;
        }
    });
    let rows: Vec<TokenStream2> = rows.collect();

    let body = if rows.is_empty() {
        // An empty table is legal -- a project may declare its routes later
        // -- but both arguments have to be used, or the project that mounts
        // it gets a warning it did not write.
        quote! {
            let _ = (routes, prefix);
        }
    } else {
        quote! {
            /// The mount prefix is a run-time value, so the table is joined
            /// here rather than in the macro.
            fn at(prefix: &str, path: &str) -> ::std::string::String {
                let mut out = ::std::string::String::with_capacity(prefix.len() + path.len() + 1);
                out.push_str(prefix.trim_end_matches('/'));
                if path != "/" {
                    out.push_str(path);
                }
                if out.is_empty() {
                    out.push('/');
                }
                out
            }
            #(#rows)*
        }
    };

    quote! {
        #helpers

        #localized_templates

        /// Add every declared route to `routes`, under `prefix`.
        ///
        /// Generated by `brocanth_routes::routes!`. `Handler` and `page` come
        /// from the project's `pages` module and have to be in scope here.
        ///
        /// # Errors
        ///
        /// Returns [`brocanth::routing::BuildError`] when a path does not
        /// parse under `prefix`, or when another source already claimed one
        /// of these paths for the same verb. One table means the second
        /// claim is reported rather than applied.
        pub fn mount(
            routes: &mut ::brocanth::routing::RouterBuilder<Handler>,
            prefix: &str,
        ) -> ::core::result::Result<(), ::brocanth::routing::BuildError> {
            #body
            ::core::result::Result::Ok(())
        }
    }
}

/// Validate the collected table, then build the helper module for it.
fn check(rows: &[Emit]) -> Result<TokenStream2, syn::Error> {
    let mut errors: Option<syn::Error> = None;
    let mut seen: HashSet<(String, Verb)> = HashSet::new();
    let mut parsed: BTreeMap<String, RouteTemplate> = BTreeMap::new();
    // Routes that share a path share one helper, because a helper answers
    // "what is this URL" and the verb does not change the answer.
    // A helper with `search:` on any of its rows gains `with`: one helper,
    // one URL, so at most one struct.
    let mut grouped: BTreeMap<Vec<String>, Shared> = BTreeMap::new();
    // One path has one answer to "does it take a locale": the i18n hook
    // decides by the path, whatever the verb.
    let mut localized_by_path: BTreeMap<&str, bool> = BTreeMap::new();

    // The complaints are collected in one scope, so every one of them is
    // reported rather than only the first.
    {
        let mut complain = |span: Span, message: String| {
            let error = syn::Error::new(span, message);
            match &mut errors {
                Some(existing) => existing.combine(error),
                None => errors = Some(error),
            }
        };

        for row in rows {
            if let std::collections::btree_map::Entry::Vacant(slot) =
                parsed.entry(row.template.clone())
            {
                match RouteTemplate::parse(&row.template) {
                    Ok(template) => {
                        slot.insert(template);
                    }
                    Err(error) => {
                        complain(
                            row.span,
                            format!("`{}` is not a route: {error}", row.template),
                        );
                        continue;
                    }
                }
            }
            // Two declarations of one path and verb: the second would replace
            // the first, so which handler answers would depend on the order of
            // the file. That is the failure this macro exists to stop.
            if !seen.insert((row.template.clone(), row.verb)) {
                complain(
                    row.span,
                    format!(
                        "`{} {}` is declared twice in this table",
                        verb_name(row.verb),
                        row.template
                    ),
                );
            }
        }

        for row in rows {
            let said = *localized_by_path
                .entry(row.template.as_str())
                .or_insert(row.localized);
            if said != row.localized {
                complain(
                    row.span,
                    format!(
                        "`{}` takes a locale segment for one verb and not for \
                         another; a path has one URL per locale or one URL\n\
                         help: put every verb of `{}` inside `unlocalized {{ .. }}`, \
                         or none",
                        row.template, row.template
                    ),
                );
            }
            let entry = grouped.entry(row.helper.clone()).or_insert_with(|| Shared {
                template: row.template.clone(),
                verbs: Vec::new(),
                localized: row.localized,
                search: None,
            });
            if let Some((search, span)) = &row.search {
                match &entry.search {
                    Some(first) if first != search => complain(
                        *span,
                        format!(
                            "`{}` names two search params structs, `{first}` and \
                             `{search}`; a URL has one query\n\
                             help: write `search:` on one line of `{}` only",
                            row.template, row.template
                        ),
                    ),
                    _ => entry.search = Some(search.clone()),
                }
            }
            if entry.template != row.template {
                let module = if row.helper.is_empty() {
                    "root".to_owned()
                } else {
                    row.helper.join("::")
                };
                let message = format!(
                    "`{}` and `{}` both want the helper `routes::{module}`; \
                     give one of them `as: <name>`",
                    entry.template, row.template
                );
                complain(row.span, message);
            }
            if !entry.verbs.contains(&row.verb) {
                entry.verbs.push(row.verb);
            }
        }
    }

    if let Some(error) = errors {
        return Err(error);
    }

    let mut helpers = Vec::with_capacity(grouped.len());
    for (
        module,
        Shared {
            template,
            verbs,
            localized,
            search,
        },
    ) in grouped
    {
        let Some(template) = parsed.get(&template) else {
            continue;
        };
        let mut helper = RouteHelper::new(module, template.clone())
            .with_verbs(verbs)
            .localized(localized);
        // The same generator `pages!` uses for `pub type SearchParams`, so
        // `with` and `SEARCH_KEYS` cannot differ between the two tables.
        if let Some(search) = search {
            helper = helper.search_params(search);
        }
        helpers.push(helper);
    }

    let source = generate_helpers(&helpers)
        .map_err(|error| syn::Error::new(Span::call_site(), error.to_string()))?;
    let body: TokenStream2 = source.parse().map_err(|error| {
        syn::Error::new(
            Span::call_site(),
            format!("the generated route helpers do not parse: {error}"),
        )
    })?;

    Ok(quote! {
        /// One function per route: `routes::posts::id::path(7)`.
        ///
        /// Generated from the table below it, so a link to a route that is
        /// not declared does not compile, and neither does one missing a
        /// parameter. The paths are relative to the prefix `mount` was given.
        pub mod routes {
            #body
        }
    })
}

fn verb_ident(verb: Verb) -> &'static str {
    match verb {
        Verb::Get => "Get",
        Verb::Head => "Head",
        Verb::Post => "Post",
        Verb::Put => "Put",
        Verb::Patch => "Patch",
        Verb::Delete => "Delete",
        Verb::Options => "Options",
    }
}

fn verb_name(verb: Verb) -> &'static str {
    match verb {
        Verb::Get => "GET",
        Verb::Head => "HEAD",
        Verb::Post => "POST",
        Verb::Put => "PUT",
        Verb::Patch => "PATCH",
        Verb::Delete => "DELETE",
        Verb::Options => "OPTIONS",
    }
}

/// Where a route's helper goes: the enclosing modules, then either the name
/// it was given or the segments of its own path.
fn local_helper(base: &[String], name: Option<&Ident>, path: &str) -> Vec<String> {
    match name {
        Some(name) => push(base, &sanitize(&name.to_string())),
        None => extend(base, &segments_of(path)),
    }
}

fn push(base: &[String], segment: &str) -> Vec<String> {
    let mut out = base.to_vec();
    out.push(segment.to_owned());
    out
}

fn extend(base: &[String], segments: &[String]) -> Vec<String> {
    let mut out = base.to_vec();
    out.extend_from_slice(segments);
    out
}

/// The module names a path contributes. `/users/{id}` gives `users`, `id`,
/// which is what the file convention gives for `users/[id].rs`: one URL, one
/// helper, whichever half of the router declared it.
fn segments_of(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            let inner = segment
                .strip_prefix('{')
                .and_then(|rest| rest.strip_suffix('}'))
                .map_or(segment, |name| name.strip_prefix('*').unwrap_or(name));
            sanitize(inner)
        })
        .collect()
}

/// The last segment of a path that is not a parameter, for singularising.
fn last_literal(path: &str) -> String {
    path.split('/')
        .rfind(|segment| !segment.is_empty() && !segment.starts_with('{'))
        .unwrap_or("record")
        .to_owned()
}

/// Turn a plural into a singular, well enough for a parameter name.
///
/// Four rules, not an inflector: the name it produces appears in the URL, so
/// a wrong guess is visible in the first test rather than hidden in a table.
/// `param: <name>` is the override, and the only thing an irregular plural
/// costs.
fn singularize(word: &str) -> String {
    if let Some(stem) = word.strip_suffix("ies") {
        if !stem.is_empty() {
            return format!("{stem}y");
        }
    }
    for suffix in ["sses", "shes", "ches", "xes", "zes"] {
        if let Some(stem) = word.strip_suffix("es") {
            if word.ends_with(suffix) {
                return stem.to_owned();
            }
        }
    }
    if let Some(stem) = word.strip_suffix('s') {
        if !stem.is_empty() && !stem.ends_with('s') {
            return stem.to_owned();
        }
    }
    word.to_owned()
}

/// The core's rule for turning a path segment into a module name, repeated
/// here because it is `pub(crate)` there. Same rule, so a declared `/users/
/// {id}` and a `users/[id].rs` land in the same module.
fn sanitize(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    for (index, ch) in raw.chars().enumerate() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            if index == 0 && ch.is_ascii_digit() {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push('_');
    }
    // `crate`, `super`, `self`, `Self` and `_` cannot be raw identifiers,
    // so they are mangled rather than escaped.
    if matches!(out.as_str(), "crate" | "super" | "self" | "Self" | "_") {
        out.push('_');
    } else if is_rust_keyword(&out) {
        out.insert_str(0, "r#");
    }
    out
}

fn is_rust_keyword(word: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "as", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false",
        "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
        "ref", "return", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
        "where", "while", "async", "await", "abstract", "become", "box", "do", "final", "macro",
        "override", "priv", "try", "typeof", "unsized", "virtual", "yield",
    ];
    KEYWORDS.contains(&word)
}

/// Put `path` under `prefix`. `/` means "the prefix itself".
fn join(prefix: &str, path: &str) -> String {
    let mut out = prefix.trim_end_matches('/').to_owned();
    if path != "/" {
        out.push_str(path.trim_end_matches('/'));
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

/// Whether a route is a file (`/robots.txt`): its last segment has a `.`.
/// The i18n hook never gives a file a locale segment, so its helper takes
/// no locale (U20 in `docs/i18n-urls.md`), the rule `pages!` follows.
fn is_file(template: &str) -> bool {
    template
        .rsplit('/')
        .next()
        .is_some_and(|last| last.contains('.'))
}

/// Add one segment below `base`.
fn child(base: &str, segment: &str) -> String {
    if base == "/" {
        format!("/{segment}")
    } else {
        format!("{base}/{segment}")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_keyword_that_cannot_be_raw_is_mangled_like_the_core_does() {
        assert_eq!(super::sanitize("crate"), "crate_");
        assert_eq!(super::sanitize("super"), "super_");
        assert_eq!(super::sanitize("self"), "self_");
        assert_eq!(super::sanitize("_"), "__");
        assert_eq!(super::sanitize("type"), "r#type");
    }

    use super::*;

    /// The expansion as text, which is how a macro's output is read.
    fn table(source: &str) -> String {
        expand(source.parse().expect("the test source is tokens")).to_string()
    }

    /// Just the `mount` body, so a `path()` helper cannot match by accident.
    fn mount(source: &str) -> String {
        let out = table(source);
        let at = out.find("pub fn mount").expect("mount is always emitted");
        out[at..].to_owned()
    }

    #[test]
    fn a_route_is_a_verb_a_path_and_a_handler() {
        let out = mount("get \"/about\" => pages::about::handle;");
        assert!(out.contains(r#"at (prefix , "/about")"#), "{out}");
        assert!(out.contains("Verb :: Get"), "{out}");
        assert!(out.contains("page (pages :: about :: handle)"), "{out}");
    }

    #[test]
    fn root_is_the_slash() {
        let out = mount("root => pages::index::handle;");
        assert!(out.contains(r#"at (prefix , "/")"#), "{out}");
    }

    #[test]
    fn a_handler_that_is_already_a_handler_is_not_wrapped_twice() {
        // The escape hatch for a project's own wrapper, such as one that
        // reads a body before calling the function.
        let out = mount("post \"/signup\" => page_with_body(pages::signup::handle_post);");
        assert!(
            out.contains("page_with_body (pages :: signup :: handle_post)"),
            "{out}"
        );
        assert!(!out.contains("page (page_with_body"), "{out}");
    }

    #[test]
    fn a_resource_is_seven_routes_on_four_paths() {
        let out = mount("resources \"/posts\" => ctrl;");
        for expected in [
            r#"at (prefix , "/posts") , :: brocanth :: routing :: Verb :: Get , page (ctrl :: index)"#,
            r#"at (prefix , "/posts") , :: brocanth :: routing :: Verb :: Post , page (ctrl :: create)"#,
            r#"at (prefix , "/posts/new") , :: brocanth :: routing :: Verb :: Get , page (ctrl :: new)"#,
            r#"at (prefix , "/posts/{id}") , :: brocanth :: routing :: Verb :: Get , page (ctrl :: show)"#,
            r#"at (prefix , "/posts/{id}/edit") , :: brocanth :: routing :: Verb :: Get , page (ctrl :: edit)"#,
            r#"at (prefix , "/posts/{id}") , :: brocanth :: routing :: Verb :: Patch , page (ctrl :: update)"#,
            r#"at (prefix , "/posts/{id}") , :: brocanth :: routing :: Verb :: Put , page (ctrl :: update)"#,
            r#"at (prefix , "/posts/{id}") , :: brocanth :: routing :: Verb :: Delete , page (ctrl :: destroy)"#,
        ] {
            assert!(out.contains(expected), "missing `{expected}` in {out}");
        }
    }

    #[test]
    fn only_keeps_the_actions_it_names() {
        let out = mount("resources \"/tags\" => ctrl, only: [index, show];");
        assert!(out.contains("ctrl :: index"), "{out}");
        assert!(out.contains("ctrl :: show"), "{out}");
        assert!(!out.contains("ctrl :: destroy"), "{out}");
        assert!(!out.contains("ctrl :: new"), "{out}");
    }

    #[test]
    fn except_drops_the_actions_it_names() {
        let out = mount("resources \"/tags\" => ctrl, except: [destroy, update];");
        assert!(out.contains("ctrl :: index"), "{out}");
        assert!(!out.contains("ctrl :: destroy"), "{out}");
        assert!(!out.contains("ctrl :: update"), "{out}");
    }

    #[test]
    fn only_and_except_together_are_a_question_with_two_answers() {
        let out = table("resources \"/tags\" => ctrl, only: [index], except: [show];");
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("two answers"), "{out}");
    }

    #[test]
    fn a_singular_resource_has_no_index() {
        let out = mount("resource \"/profile\" => ctrl;");
        assert!(!out.contains("ctrl :: index"), "{out}");
        assert!(
            out.contains(r#"at (prefix , "/profile") , :: brocanth :: routing :: Verb :: Get , page (ctrl :: show)"#),
            "{out}"
        );
        assert!(out.contains(r#"at (prefix , "/profile/edit")"#), "{out}");
        assert!(!out.contains("{id}"), "{out}");
    }

    #[test]
    fn a_scope_moves_the_url_and_the_helpers_with_it() {
        let out = table("scope \"/admin\" { get \"/\" => dash; }");
        assert!(out.contains(r#"at (prefix , "/admin")"#), "{out}");
        // The helper reads like the URL, which is what the file side also
        // promises. Without it, `/admin` would want the module `root`.
        assert!(out.contains("pub mod admin"), "{out}");
    }

    #[test]
    fn a_namespace_is_a_scope_written_as_one_word() {
        let scoped = table("scope \"/admin\" { get \"/users\" => h; }");
        let named = table("namespace admin { get \"/users\" => h; }");
        assert_eq!(scoped, named);
    }

    #[test]
    fn a_group_does_not_move_the_handler() {
        // The handler is exactly what was written. A macro that prepended
        // `admin::` would name a module that appears in no file.
        let out = mount("namespace admin { get \"/users\" => handlers::users; }");
        assert!(out.contains(r#"at (prefix , "/admin/users")"#), "{out}");
        assert!(out.contains("page (handlers :: users)"), "{out}");
    }

    #[test]
    fn member_and_collection_hang_off_the_right_path() {
        let out = mount(
            "resources \"/posts\" => ctrl {
                 member { get \"/preview\" => ctrl::preview; }
                 collection { get \"/search\" => ctrl::search; }
             }",
        );
        assert!(
            out.contains(r#"at (prefix , "/posts/{id}/preview")"#),
            "{out}"
        );
        assert!(out.contains(r#"at (prefix , "/posts/search")"#), "{out}");
    }

    #[test]
    fn a_block_outside_a_resource_says_so() {
        let out = table("member { get \"/x\" => h; }");
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("only means something inside"), "{out}");
    }

    #[test]
    fn a_nested_resource_renames_the_parent_parameter() {
        // `{id}` twice in one template is an error in the core, so the
        // parent's parameter has to change name once something is under it.
        let out = mount("resources \"/posts\" => p { resources \"/comments\" => c; }");
        assert!(
            out.contains(r#"at (prefix , "/posts/{post_id}/comments")"#),
            "{out}"
        );
        assert!(
            out.contains(r#"at (prefix , "/posts/{post_id}/comments/{id}")"#),
            "{out}"
        );
    }

    #[test]
    fn param_renames_both_the_member_and_the_nesting() {
        let out = mount("resources \"/posts\" => p, param: slug { resources \"/comments\" => c; }");
        assert!(out.contains(r#"at (prefix , "/posts/{slug}")"#), "{out}");
        assert!(
            out.contains(r#"at (prefix , "/posts/{slug}/comments")"#),
            "{out}"
        );
    }

    #[test]
    fn shallow_moves_only_the_nested_member_routes() {
        let out =
            mount("resources \"/posts\" => p, shallow: true { resources \"/comments\" => c; }");
        assert!(
            out.contains(r#"at (prefix , "/posts/{post_id}/comments")"#),
            "{out}"
        );
        assert!(out.contains(r#"at (prefix , "/comments/{id}")"#), "{out}");
        assert!(
            out.contains(r#"at (prefix , "/comments/{id}/edit")"#),
            "{out}"
        );
        assert!(
            !out.contains(r#""/posts/{post_id}/comments/{id}""#),
            "{out}"
        );
    }

    #[test]
    fn the_same_path_and_verb_twice_is_an_error_rather_than_a_winner() {
        let out = table("get \"/about\" => a; get \"/about\" => b;");
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("declared twice"), "{out}");
    }

    #[test]
    fn the_same_path_with_two_verbs_is_one_route() {
        let out = table("get \"/signup\" => a; post \"/signup\" => b;");
        assert!(!out.contains("compile_error !"), "{out}");
        assert!(out.contains(r#""GET" , "POST""#), "{out}");
    }

    #[test]
    fn a_path_without_a_leading_slash_is_not_a_path() {
        let out = table("get \"about\" => a;");
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("starts with `/`"), "{out}");
    }

    #[test]
    fn a_template_the_core_rejects_is_rejected_here() {
        let out = table("get \"/users/{id}/{id}\" => a;");
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("is not a route"), "{out}");
    }

    #[test]
    fn two_routes_that_want_one_helper_ask_for_a_name() {
        // Deriving the helper from the path cannot collide; two `as:` naming
        // the same module can, and silently losing one would break a link
        // the compiler is supposed to check.
        let out = table("get \"/a\" => x, as: thing; get \"/b\" => y, as: thing;");
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("as: <name>"), "{out}");
    }

    #[test]
    fn as_names_the_helper() {
        let out = table("get \"/a/b/c\" => h, as: deep;");
        assert!(out.contains("pub mod deep"), "{out}");
        assert!(!out.contains("pub mod a"), "{out}");
    }

    #[test]
    fn a_route_gets_a_path_function_taking_its_parameters() {
        let out = table("resources \"/posts\" => ctrl;");
        assert!(out.contains("pub mod posts"), "{out}");
        assert!(out.contains("pub mod id"), "{out}");
        assert!(out.contains("pub fn path (id : impl"), "{out}");
    }

    #[test]
    fn search_gives_the_helper_with_and_its_keys() {
        let out = table("get \"/posts\" => p, search: PostsParams; get \"/about\" => a;");
        // The helpers are sorted: `about`, then `posts`.
        let at = out.find("pub mod posts").expect("a helper");
        let (about, posts) = out.split_at(at);
        // A route without `search:` keeps `path` alone.
        assert!(!about.contains("fn with"), "{out}");
        assert!(
            posts.contains(
                "pub const SEARCH_KEYS : & [& str] = < super :: super :: PostsParams as \
                 :: brocanth :: routing :: SearchParams >"
            ),
            "{out}"
        );
        assert!(
            posts.contains("pub fn with (search : & super :: super :: PostsParams)"),
            "{out}"
        );
    }

    #[test]
    fn a_localized_search_route_takes_the_locale_then_the_struct() {
        let out = table("localized; get \"/posts/{tag}\" => p, search: crate::P;");
        assert!(
            out.contains(
                "pub fn with (locale : impl :: brocanth :: routing :: LocaleSegment , \
                 tag : impl :: core :: fmt :: Display , search : & crate :: P)"
            ),
            "{out}"
        );
    }

    #[test]
    fn one_path_with_two_search_structs_is_an_error() {
        let out = table("get \"/p\" => a, search: A; head \"/p\" => b, search: B;");
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("two search params structs"), "{out}");
        // The same struct on two verbs of one path is one helper.
        let out = table("get \"/p\" => a, search: A; post \"/p\" => b, search: A;");
        assert!(!out.contains("compile_error !"), "{out}");
    }

    #[test]
    fn an_empty_table_still_mounts() {
        // A project may declare its routes later. Both arguments stay used,
        // so mounting an empty table warns about nothing.
        let out = mount("");
        assert!(out.contains("let _ = (routes , prefix)"), "{out}");
    }

    #[test]
    fn the_expansion_does_not_change_between_runs() {
        let source = "resources \"/posts\" => p; get \"/about\" => a; root => r;";
        assert_eq!(table(source), table(source));
    }

    #[test]
    fn a_table_without_localized_emits_what_it_did() {
        let out = table("get \"/about\" => a;");
        assert!(!out.contains("LocaleSegment"), "{out}");
        assert!(!out.contains("LOCALIZED_TEMPLATES"), "{out}");
        assert!(out.contains("pub fn path () ->"), "{out}");
    }

    #[test]
    fn localized_gives_every_helper_a_locale() {
        let out = table("localized; get \"/about\" => a; resources \"/posts\" => p, only: [show];");
        assert!(
            out.contains("pub fn path (locale : impl :: brocanth :: routing :: LocaleSegment) ->"),
            "{out}"
        );
        assert!(
            out.contains(
                "pub fn path (locale : impl :: brocanth :: routing :: LocaleSegment , id : impl"
            ),
            "{out}"
        );
        assert!(
            out.contains(
                r#"pub const LOCALIZED_TEMPLATES : & [& str] = & ["/about" , "/posts/{id}"]"#
            ),
            "{out}"
        );
    }

    #[test]
    fn unlocalized_keeps_its_routes_out_of_the_segment() {
        let out = table(
            "localized;
             get \"/about\" => a;
             unlocalized { get \"/healthz\" => h; scope \"/hooks\" { post \"/stripe\" => s; } }
             get \"/robots.txt\" => r;",
        );
        assert!(
            out.contains(r#"pub const LOCALIZED_TEMPLATES : & [& str] = & ["/about"]"#),
            "{out}"
        );
        let healthz = out.find("pub mod healthz").expect("a helper");
        assert!(out[healthz..].contains("pub fn path () ->"), "{out}");
    }

    #[test]
    fn unlocalized_without_localized_is_an_error() {
        let out = table("unlocalized { get \"/healthz\" => h; }");
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("starts with `localized;`"), "{out}");
    }

    #[test]
    fn localized_after_the_first_line_is_an_error() {
        let out = table("get \"/about\" => a; localized;");
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("goes first"), "{out}");
    }

    #[test]
    fn a_path_cannot_be_localized_for_one_verb_only() {
        let out = table("localized; get \"/x\" => a; unlocalized { post \"/x\" => b; }");
        assert!(out.contains("compile_error !"), "{out}");
        assert!(out.contains("one URL per locale or one URL"), "{out}");
    }

    #[test]
    fn singular_enough_for_a_parameter_name() {
        assert_eq!(singularize("posts"), "post");
        assert_eq!(singularize("categories"), "category");
        assert_eq!(singularize("boxes"), "box");
        assert_eq!(singularize("addresses"), "address");
        assert_eq!(singularize("media"), "media");
    }

    #[test]
    fn a_path_joins_without_doubling_a_slash() {
        assert_eq!(join("", "/"), "/");
        assert_eq!(join("", "/about"), "/about");
        assert_eq!(join("/admin", "/"), "/admin");
        assert_eq!(join("/admin/", "/posts"), "/admin/posts");
    }
}
