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

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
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
const TAKEN: &[&str] = &["at", "verb", "csrf", "enhance", "view", "into_view"];

/// Write `brocanth_forms::Form` and the accessors for a struct with named
/// fields that also derives `zod::Entry`.
///
/// # On the struct
///
/// - `#[form(submit = "Create the account")]`: the submit button's text.
///   Without it, `Save`.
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
                return Err(meta.error(
                    "`model` is not built yet (docs/form-builder.md §11, phase 4)\n\
                     help: read the model into the struct by hand for now",
                ));
            }
            Err(meta.error("expected `submit = \"..\"`"))
        })?;
    }

    let mut hints = Vec::new();
    for field in &fields.named {
        hints.push(hint(field)?);
    }

    let fields_name = format_ident!("{}Fields", name);
    let count = hints.len();
    let accessors = hints.iter().enumerate().map(|(i, h)| {
        let ident = &h.ident;
        let doc = format!(
            "The `{}` field: its name, value, errors and attributes.",
            h.wire
        );
        quote! {
            #[doc = #doc]
            #vis fn #ident(&self) -> &::brocanth_forms::FieldView {
                &self.view.fields[#i]
            }
        }
    });
    let table = hints.iter().map(|h| {
        let wire = &h.wire;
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
        quote! {
            ::brocanth_forms::Hint {
                field: #wire,
                widget: #widget,
                help: #help,
                placeholder: #placeholder,
                autocomplete: #autocomplete,
                accept: #accept,
                readonly: #readonly,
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

    Ok(quote! {
        #[doc = #fields_doc]
        #[derive(Clone, Debug)]
        #vis struct #fields_name {
            view: ::brocanth_forms::View,
        }

        impl #fields_name {
            #(#accessors)*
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

            const SUBMIT: &'static str = #submit;

            fn hints() -> &'static [::brocanth_forms::Hint] {
                &[#(#table),*]
            }
        }
    })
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
    };
    for attr in &field.attrs {
        let path = attr.path();
        if path.is_ident("name") {
            wire = attr.parse_args::<LitStr>()?.value();
        } else if path.is_ident("nested") {
            return Err(syn::Error::new(
                attr.span(),
                "a nested struct in a form is not built yet (docs/form-builder.md §11, phase 3)\n\
                 help: flatten the nested fields into this struct for now",
            ));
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
                    "extra" => {
                        return Err(meta.error(
                            "`extra` rows are not built yet (docs/form-builder.md §11, phase 3)",
                        ))
                    }
                    "choices" => return Err(meta.error(
                        "choices from rows are not built yet (docs/form-builder.md §11, phase 4)\n\
                             help: a fixed set is an enum that derives `zod::Choice`",
                    )),
                    other => {
                        return Err(meta.error(format!(
                            "`{other}` is not a form hint\nhelp: the hints are widget, help, \
                             placeholder, autocomplete, accept, hidden, secret, readonly; \
                             a rule goes in zod's attributes, not here"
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
    out.wire = wire;
    Ok(out)
}
