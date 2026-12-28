//! `#[derive(SearchParams)]`: a struct that derives `zod::Entry` written
//! back as a query string (`docs/tanstack.md`, T16 and T37).
//!
//! Do not depend on this crate: `brocanth-input` re-exports the derive, and
//! the code it writes names `::brocanth` and `::brocanth_input`.
//!
//! The derive writes `brocanth::routing::SearchParams` for the struct:
//!
//! - `KEYS`: each field's name in the URL, in declaration order. A field's
//!   `#[name("..")]` is zod's, and the derive reads the same attribute, so
//!   the key it writes is the key zod reads.
//! - `write`: the struct through `zod::Give`, each field compared with the
//!   same field of `Default::default()`, and the fields that differ written
//!   as `key=value`, percent-encoded (`brocanth_input::search::write`).
//!
//! Reading stays zod's (`ctx.search_params::<T>()`), so one set of rules
//! covers both directions.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::spanned::Spanned as _;
use syn::{Data, DeriveInput, Fields, LitStr};

/// Write `brocanth::routing::SearchParams` for a struct with named fields
/// that also derives `zod::Entry` and implements `Default`.
///
/// ```ignore
/// #[derive(zod::Entry, brocanth_input::SearchParams, Default)]
/// pub struct PostsParams {
///     #[text(max = 64)]
///     pub tag: Option<String>,
///     #[int(min = 1, max = 10_000)]
///     pub page: u64,
/// }
/// ```
#[proc_macro_derive(SearchParams, attributes(name))]
pub fn derive_search_params(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as DeriveInput);
    match expand(&input) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

fn expand(input: &DeriveInput) -> syn::Result<Tokens> {
    let name = &input.ident;
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new(
            input.span(),
            "`SearchParams` is for a struct with named fields: each field is one key \
             of the query string\n\
             help: write `struct Params { tag: Option<String>, page: u64 }`",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new(
            data.fields.span(),
            "`SearchParams` needs named fields: a field's name is its key in the URL\n\
             help: write `struct Params { page: u64 }`, not `struct Params(u64)`",
        ));
    };

    let mut keys = Vec::with_capacity(fields.named.len());
    for field in &fields.named {
        let ident = field.ident.as_ref().expect("named fields have names");
        let mut key = ident.to_string();
        if let Some(bare) = key.strip_prefix("r#") {
            key = bare.to_owned();
        }
        for attr in &field.attrs {
            if attr.path().is_ident("name") {
                key = attr.parse_args::<LitStr>()?.value();
            } else if attr.path().is_ident("nested") {
                return Err(syn::Error::new(
                    attr.span(),
                    "a search param is one flat value, and a nested struct has no \
                     place in a query string\n\
                     help: put the nested struct's fields on this struct",
                ));
            }
        }
        if keys.contains(&key) {
            return Err(syn::Error::new(
                field.span(),
                format!("two fields write the key `{key}`; each key names one field"),
            ));
        }
        keys.push(key);
    }

    let (impl_generics, type_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics ::brocanth::routing::SearchParams for #name #type_generics #where_clause {
            const KEYS: &'static [&'static str] = &[#(#keys),*];

            fn write(&self, out: &mut ::std::string::String) {
                ::brocanth_input::search::write(
                    &::brocanth_input::zod::Give::give(self),
                    &::brocanth_input::zod::Give::give(&<Self as ::core::default::Default>::default()),
                    out,
                );
            }
        }
    })
}
