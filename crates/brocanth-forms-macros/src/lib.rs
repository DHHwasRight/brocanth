//! `#[derive(Form)]`: a struct that derives `zod::Entry` drawn as a form
//! (`docs/form-builder.md`, FB3).
//!
//! Do not depend on this crate: `brocanth-forms` re-exports the derive, and
//! the code it writes names `::brocanth_forms`.
//!
//! The derive writes two things:
//!
//! - `brocanth_forms::Form` for the struct: the presentation hints of each
//!   field (`#[form(..)]`) and the submit text. The rules, the labels and
//!   the messages stay zod's: the view reads them from `T::describe()`.
//! - `{Struct}Fields`, a struct with one accessor method per field.
//!   `FormView<T>` dereferences to it, so `form.handle()` is a method, and
//!   `form.handel()` does not compile.
//! - `{Struct}Part<'a>`, the same accessors over a nested struct's or a
//!   row's view, so `form.address().city()` and `line.qty()` are methods
//!   too.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::ext::IdentExt as _;
use syn::spanned::Spanned as _;
use syn::{Data, DeriveInput, Fields, LitStr};

/// The widgets a `#[form(widget = "..")]` may name, and the variant of
/// `brocanth_forms::Widget` each one is.
const WIDGETS: &[(&str, &str)] = &[
    ("text", "Text"),
    ("email", "Email"),
    ("search", "Search"),
    ("tel", "Tel"),
    ("url", "Url"),
    ("password", "Password"),
    ("number", "Number"),
    ("decimal", "Decimal"),
    ("date", "Date"),
    ("textarea", "Textarea"),
    ("checkbox", "Checkbox"),
    ("select", "Select"),
    ("radios", "Radios"),
    ("checkboxes", "Checkboxes"),
    ("hidden", "Hidden"),
    ("file", "File"),
];

/// The builder methods of `FormView`. An accessor of the same name would be
/// hidden behind them, so the derive refuses a field with one of these
/// names.
const TAKEN: &[&str] = &["at", "verb", "csrf", "enhance", "lock", "view", "into_view"];

/// Write `brocanth_forms::Form` and the accessors for a struct with named
/// fields that also derives `zod::Entry`.
///
/// # On the struct
///
/// - `#[form(submit = "Create the account")]`: the submit button's text.
///   Without it, `Save`.
/// - `#[form(model = post::Entity)]`: a model form (FB11), with the
///   `model` feature of `brocanth-forms`. Each field must be a column of
///   the entity's model, of a type that converts to the column's type and
///   back (`Into`); the build fails otherwise. It writes
///   `from_model(&Model) -> Self` and `apply(self, &mut ActiveModel,
///   &Lock<Self>)`, which sets this struct's columns and no other, and
///   never a locked one.
///
/// # On a field
///
/// `#[form(..)]` takes presentation only; none of it changes what the
/// server accepts:
///
/// - `widget = ".."`: one of `text` `email` `search` `tel` `url` `password`
///   `number` `decimal` `date` `textarea` `checkbox` `select` `radios`
///   `checkboxes` `hidden` `file`. Without it, the field's zod node picks.
/// - `help = ".."`, `placeholder = ".."`, `autocomplete = ".."`,
///   `accept = ".."`.
/// - `hidden`: `widget = "hidden"`. A hidden field is still input the
///   person controls.
/// - `secret`: `widget = "password"`. The value is never drawn again.
/// - `readonly`: the control is drawn `readonly`. Still input the person
///   controls: the server must not trust it.
/// - `rows`, on a `Vec` of a struct that derives `Entry` and `Form`: one
///   row per item, named `lines.0.qty`, with add and remove buttons
///   (phase 3). `extra = n` blank rows after them (1 by default), `row =
///   "Line"` the name of one row (`Row` by default). The accessor returns
///   `brocanth_forms::Rows`. The row count's rule is zod's
///   `#[list(max = ..)]`.
///
/// `#[nested]` on a field whose type derives `Entry` and `Form` draws it
/// as a `<fieldset>` of its fields, named `address.city`; zod reads the
/// same attribute. The accessor returns the type's own accessors:
/// `form.address().city()`.
///
/// ```ignore
/// #[derive(zod::Entry, brocanth_forms::Form)]
/// #[form(submit = "Create the account")]
/// pub struct Signup {
///     #[text(min = 3, max = 16, slug)]
///     #[form(help = "Shown on your profile", autocomplete = "username")]
///     pub handle: String,
/// }
/// ```
#[proc_macro_derive(Form, attributes(form, name, nested))]
pub fn derive_form(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as DeriveInput);
    match expand(&input) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

struct Hint {
    ident: syn::Ident,
    wire: String,
    widget: Option<syn::Ident>,
    help: Option<LitStr>,
    placeholder: Option<LitStr>,
    autocomplete: Option<LitStr>,
    accept: Option<LitStr>,
    readonly: bool,
    group: Option<Grouping>,
}

/// A field that holds other fields.
enum Grouping {
    /// `#[nested]`: the field's type.
    Nested(syn::Type),
    /// `#[form(rows)]`: the item type of the `Vec`, the extra rows and the
    /// name of one row.
    Rows {
        item: syn::Type,
        extra: usize,
        row: String,
    },
}

fn expand(input: &DeriveInput) -> syn::Result<Tokens> {
    let name = &input.ident;
    let vis = &input.vis;
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new(
            input.generics.span(),
            "`Form` is for a struct with no generic parameters\n\
             help: a form is one concrete struct the handler receives",
        ));
    }
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new(
            input.span(),
            "`Form` is for a struct with named fields: each field is one control\n\
             help: an enum of unit variants is a field's choices: derive `zod::Choice` on it",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new(
            data.fields.span(),
            "`Form` needs named fields: a field's name is its control's name\n\
             help: write `struct Signup { handle: String }`",
        ));
    };

    let mut submit: Option<LitStr> = None;
    let mut model: Option<syn::Path> = None;
    for attr in &input.attrs {
        if !attr.path().is_ident("form") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("submit") {
                submit = Some(meta.value()?.parse()?);
                return Ok(());
            }
            if meta.path.is_ident("model") {
                model = Some(meta.value()?.parse()?);
                return Ok(());
            }
            Err(meta.error(
                "expected `submit = \"..\"` or `model = path::Entity`\n\
                 help: a field's hints go on the field",
            ))
        })?;
    }

    let mut hints = Vec::new();
    for field in &fields.named {
        hints.push(hint(field)?);
    }

    if let Some(entity) = &model {
        if let Some(h) = hints.iter().find(|h| h.group.is_some()) {
            return Err(syn::Error::new(
                h.ident.span(),
                format!(
                    "`{}` is a nested struct or rows, and a model form's fields are \
                     columns of `{}`\nhelp: draw the nested struct or the rows in a form \
                     with no `model`, and write them with code of your own",
                    h.ident,
                    quote!(#entity)
                ),
            ));
        }
    }

    let fields_name = format_ident!("{}Fields", name);
    let part_name = format_ident!("{}Part", name);
    let count = hints.len();
    let accessors = hints
        .iter()
        .enumerate()
        .map(|(i, h)| accessor(vis, h, quote!(&self.view.fields[#i]), quote!('_)));
    let part_accessors = hints
        .iter()
        .enumerate()
        .map(|(i, h)| accessor(vis, h, quote!(&self.field.fields[#i]), quote!('a)));
    let table = hints.iter().map(|h| {
        let wire = &h.wire;
        let column = h.ident.unraw().to_string();
        let widget = match &h.widget {
            Some(w) => quote!(::core::option::Option::Some(::brocanth_forms::Widget::#w)),
            None => quote!(::core::option::Option::None),
        };
        let opt = |lit: &Option<LitStr>| match lit {
            Some(l) => quote!(::core::option::Option::Some(#l)),
            None => quote!(::core::option::Option::None),
        };
        let help = opt(&h.help);
        let placeholder = opt(&h.placeholder);
        let autocomplete = opt(&h.autocomplete);
        let accept = opt(&h.accept);
        let readonly = h.readonly;
        let group = match &h.group {
            None => quote!(::core::option::Option::None),
            Some(Grouping::Nested(ty)) => quote! {
                ::core::option::Option::Some(::brocanth_forms::Group {
                    rows: false,
                    hints: <#ty as ::brocanth_forms::Form>::HINTS,
                    extra: 0,
                    row: "",
                })
            },
            Some(Grouping::Rows { item, extra, row }) => quote! {
                ::core::option::Option::Some(::brocanth_forms::Group {
                    rows: true,
                    hints: <#item as ::brocanth_forms::Form>::HINTS,
                    extra: #extra,
                    row: #row,
                })
            },
        };
        quote! {
            ::brocanth_forms::Hint {
                field: #wire,
                column: #column,
                widget: #widget,
                help: #help,
                placeholder: #placeholder,
                autocomplete: #autocomplete,
                accept: #accept,
                readonly: #readonly,
                group: #group,
            }
        }
    });
    let submit = match submit {
        Some(lit) => quote!(#lit),
        None => quote!("Save"),
    };
    let fields_doc = format!(
        "The fields of [`{name}`]'s form, one accessor per field. \
         `FormView<{name}>` dereferences to it."
    );
    let part_doc = format!(
        "[`{name}`]'s accessors over a nested struct's or a row's view: \
         `form.address().city()`, `line.qty()`."
    );
    let model = model
        .map(|entity| model_methods(name, vis, &entity, &hints))
        .unwrap_or_default();

    Ok(quote! {
        #model

        #[doc = #fields_doc]
        #[derive(Clone, Debug)]
        #vis struct #fields_name {
            view: ::brocanth_forms::View,
        }

        impl #fields_name {
            #(#accessors)*
        }

        #[doc = #part_doc]
        #[derive(Clone, Copy, Debug)]
        #vis struct #part_name<'a> {
            field: &'a ::brocanth_forms::FieldView,
        }

        // A struct drawn only as a whole form never calls these.
        #[allow(dead_code)]
        impl<'a> #part_name<'a> {
            /// The nested struct or the row itself: its name, legend and
            /// messages. `<Field field={..} />` draws it whole.
            #vis fn view(&self) -> &'a ::brocanth_forms::FieldView {
                self.field
            }

            #(#part_accessors)*
        }

        impl ::brocanth_forms::FieldSet for #fields_name {
            fn from_view(view: ::brocanth_forms::View) -> Self {
                ::core::assert_eq!(
                    view.fields.len(),
                    #count,
                    "the view of a form has one field per struct field"
                );
                #fields_name { view }
            }

            fn view(&self) -> &::brocanth_forms::View {
                &self.view
            }

            fn view_mut(&mut self) -> &mut ::brocanth_forms::View {
                &mut self.view
            }

            fn into_view(self) -> ::brocanth_forms::View {
                self.view
            }
        }

        impl ::core::ops::Deref for #fields_name {
            type Target = ::brocanth_forms::View;

            fn deref(&self) -> &::brocanth_forms::View {
                &self.view
            }
        }

        impl ::brocanth_forms::Form for #name {
            type Fields = #fields_name;
            type Part<'a> = #part_name<'a>;

            const SUBMIT: &'static str = #submit;

            const HINTS: &'static [::brocanth_forms::Hint] = &[#(#table),*];

            fn part(field: &::brocanth_forms::FieldView) -> #part_name<'_> {
                #part_name { field }
            }
        }
    })
}

/// One accessor: a field's view, a nested struct's accessors, or rows.
/// `at` is where the field's view is; `life` the lifetime it returns.
fn accessor(vis: &syn::Visibility, h: &Hint, at: Tokens, life: Tokens) -> Tokens {
    let ident = &h.ident;
    match &h.group {
        None => {
            let doc = format!(
                "The `{}` field: its name, value, errors and attributes.",
                h.wire
            );
            quote! {
                #[doc = #doc]
                #vis fn #ident(&self) -> &#life ::brocanth_forms::FieldView {
                    #at
                }
            }
        }
        Some(Grouping::Nested(ty)) => {
            let doc = format!(
                "The nested `{}` struct: its fields' accessors, and `.view()`.",
                h.wire
            );
            quote! {
                #[doc = #doc]
                #vis fn #ident(&self) -> <#ty as ::brocanth_forms::Form>::Part<#life> {
                    <#ty as ::brocanth_forms::Form>::part(#at)
                }
            }
        }
        Some(Grouping::Rows { item, .. }) => {
            let doc = format!(
                "The `{}` rows: `.rows()` with each row's accessors, and `.view()`.",
                h.wire
            );
            quote! {
                #[doc = #doc]
                #vis fn #ident(&self) -> ::brocanth_forms::Rows<#life, #item> {
                    ::brocanth_forms::Rows::new(#at)
                }
            }
        }
    }
}

/// The item type of `Vec<T>`.
fn vec_item(ty: &syn::Type) -> Option<syn::Type> {
    let syn::Type::Path(path) = ty else {
        return None;
    };
    let last = path.path.segments.last()?;
    if last.ident != "Vec" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    match args.args.first()? {
        syn::GenericArgument::Type(item) if args.args.len() == 1 => Some(item.clone()),
        _ => None,
    }
}

/// `from_model` and `apply` for `#[form(model = Entity)]` (FB11).
///
/// The column check is the field access itself: `model.title` and
/// `active.title`, spanned on the form's field, so a field that names no
/// column fails the build where it is written, and rustc lists the model's
/// fields. `Into` both ways is the type check.
fn model_methods(
    name: &syn::Ident,
    vis: &syn::Visibility,
    entity: &syn::Path,
    hints: &[Hint],
) -> Tokens {
    let orm = quote!(::brocanth_forms::model::sea_orm);
    let model_ty = quote!(<#entity as #orm::EntityTrait>::Model);
    let active_ty = quote!(<#entity as #orm::EntityTrait>::ActiveModel);
    let reads = hints.iter().map(|h| {
        let ident = &h.ident;
        quote::quote_spanned! {ident.span()=>
            #ident: ::core::convert::Into::into(::core::clone::Clone::clone(&model.#ident))
        }
    });
    let writes = hints.iter().map(|h| {
        let ident = &h.ident;
        let wire = &h.wire;
        quote::quote_spanned! {ident.span()=>
            if !lock.locks(#wire) {
                active.#ident = #orm::ActiveValue::Set(::core::convert::Into::into(self.#ident));
            }
        }
    });
    let from_doc = format!(
        "The form of a stored row: each field of [`{name}`] from its column. \
         For an edit form: `{name}::edit_in(ctx, &{name}::from_model(&row))`."
    );
    let apply_doc = format!(
        "Set the columns of [`{name}`]'s fields on `active`, and no other: a \
         key the body adds has no field, so it never reaches a column. A field \
         the lock locks is not set (FB32). The write still checks the mask \
         against the columns it changes."
    );
    quote! {
        impl #name {
            #[doc = #from_doc]
            #vis fn from_model(model: &#model_ty) -> Self {
                #name { #(#reads),* }
            }

            #[doc = #apply_doc]
            #vis fn apply(self, active: &mut #active_ty, lock: &::brocanth_forms::Lock<Self>) {
                #(#writes)*
            }
        }
    }
}

fn hint(field: &syn::Field) -> syn::Result<Hint> {
    let ident = field.ident.clone().expect("named fields");
    let mut wire = ident.to_string();
    let mut out = Hint {
        ident: ident.clone(),
        wire: String::new(),
        widget: None,
        help: None,
        placeholder: None,
        autocomplete: None,
        accept: None,
        readonly: false,
        group: None,
    };
    let mut nested = false;
    let mut rows = false;
    let mut extra: Option<usize> = None;
    let mut row: Option<LitStr> = None;
    for attr in &field.attrs {
        let path = attr.path();
        if path.is_ident("name") {
            wire = attr.parse_args::<LitStr>()?.value();
        } else if path.is_ident("nested") {
            nested = true;
        } else if path.is_ident("form") {
            attr.parse_nested_meta(|meta| {
                let key = meta
                    .path
                    .get_ident()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                match key.as_str() {
                    "widget" => {
                        let lit: LitStr = meta.value()?.parse()?;
                        let found = WIDGETS.iter().find(|(name, _)| *name == lit.value());
                        let Some((_, variant)) = found else {
                            let known: Vec<&str> = WIDGETS.iter().map(|(n, _)| *n).collect();
                            return Err(syn::Error::new(
                                lit.span(),
                                format!(
                                    "`{}` is not a widget\nhelp: the widgets are {}",
                                    lit.value(),
                                    known.join(", ")
                                ),
                            ));
                        };
                        out.widget = Some(syn::Ident::new(variant, lit.span()));
                    }
                    "hidden" => out.widget = Some(syn::Ident::new("Hidden", meta.path.span())),
                    "secret" => {
                        out.widget = Some(syn::Ident::new("Password", meta.path.span()));
                    }
                    "readonly" => out.readonly = true,
                    "help" => out.help = Some(meta.value()?.parse()?),
                    "placeholder" => out.placeholder = Some(meta.value()?.parse()?),
                    "autocomplete" => out.autocomplete = Some(meta.value()?.parse()?),
                    "accept" => out.accept = Some(meta.value()?.parse()?),
                    "rows" => rows = true,
                    "extra" => {
                        let lit: syn::LitInt = meta.value()?.parse()?;
                        extra = Some(lit.base10_parse()?);
                    }
                    "row" => row = Some(meta.value()?.parse()?),
                    "choices" => {
                        return Err(meta.error(
                            "choices from rows are not built yet (docs/form-builder.md §13)\n\
                             help: a fixed set is an enum that derives `zod::Choice`",
                        ))
                    }
                    other => {
                        return Err(meta.error(format!(
                            "`{other}` is not a form hint\nhelp: the hints are widget, help, \
                             placeholder, autocomplete, accept, hidden, secret, readonly, \
                             rows, extra, row; a rule goes in zod's attributes, not here"
                        )))
                    }
                }
                Ok(())
            })?;
        }
    }
    if wire.starts_with('_') {
        return Err(syn::Error::new(
            field.span(),
            format!(
                "`{wire}` starts with `_`, and a name that starts with `_` belongs to the \
                 form's chrome (`_method`, `_form`, the CSRF token)\n\
                 help: rename the field, or give it `#[name(\"..\")]` without the `_`"
            ),
        ));
    }
    if TAKEN.contains(&ident.to_string().as_str()) {
        return Err(syn::Error::new(
            ident.span(),
            format!(
                "a field called `{ident}` would have its accessor hidden by \
                 `FormView::{ident}`\nhelp: rename the field and keep the wire name with \
                 `#[name(\"{ident}\")]`"
            ),
        ));
    }
    if nested && rows {
        return Err(syn::Error::new(
            ident.span(),
            "a field is `#[nested]` or `#[form(rows)]`, not both\n\
             help: `#[nested]` is one struct; rows are a `Vec` of structs with \
             `#[form(rows)]` alone",
        ));
    }
    if !rows && (extra.is_some() || row.is_some()) {
        return Err(syn::Error::new(
            ident.span(),
            "`extra` and `row` are hints of rows\nhelp: write `#[form(rows, extra = 1)]` \
             on a `Vec` of structs",
        ));
    }
    if (nested || rows) && out.widget.is_some() {
        return Err(syn::Error::new(
            ident.span(),
            "a nested struct or rows take no `widget`, `hidden` or `secret`\n\
             help: put the hint on a field of the struct inside",
        ));
    }
    if nested {
        out.group = Some(Grouping::Nested(field.ty.clone()));
    }
    if rows {
        let Some(item) = vec_item(&field.ty) else {
            return Err(syn::Error::new(
                field.ty.span(),
                "`#[form(rows)]` is for a `Vec` of a struct\nhelp: write the field as \
                 `Vec<Line>`, where `Line` derives `zod::Entry` and `brocanth_forms::Form`",
            ));
        };
        out.group = Some(Grouping::Rows {
            item,
            extra: extra.unwrap_or(1),
            row: row.map_or_else(|| "Row".to_string(), |l| l.value()),
        });
    }
    out.wire = wire;
    Ok(out)
}
