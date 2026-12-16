//! Derive macro for the `GraphQLFields` trait.
//!
//! Automatically generates `selection()` from a struct's field definitions.
//! No manual GraphQL strings needed — the struct shape IS the query shape.
//!
//! # Usage
//!
//! ```ignore
//! use lineark_sdk::GraphQLFields;
//! use lineark_sdk::generated::types::Issue;
//!
//! #[derive(GraphQLFields, Deserialize)]
//! #[graphql(full_type = Issue)]
//! #[serde(rename_all = "camelCase")]
//! struct MyIssue {
//!     id: Option<String>,
//!     title: Option<String>,
//!     #[graphql(nested)]
//!     state: Option<StateRef>,
//!     #[graphql(nested, args(first = 250))]
//!     labels: Connection<LabelRow>,
//! }
//! ```
//!
//! Generates: `"id title state { <StateRef::selection()> } labels(first: $labels_<hash>_first) { … }"`,
//! and `arguments()` returns the `$labels_<hash>_first` variable with its value.
//!
//! With `full_type`, the macro also generates compile-time validation that
//! each field exists on the full type with a compatible type, and that each
//! argument in `args(…)` exists on that field with a compatible type.

use heck::{ToLowerCamelCase, ToSnakeCase};
use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::{format_ident, quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{parse_macro_input, Data, DeriveInput, Expr, Fields, Ident, Type};

/// Derive `GraphQLFields` for a struct.
///
/// Each field becomes a GraphQL selection entry:
/// - Plain fields → `camelCaseName`
/// - `#[graphql(nested)]` fields → `camelCaseName { <InnerType::selection()> }`
/// - `#[graphql(args(name = expr, …))]` (with or without `nested`) →
///   `camelCaseName(name: $var, …)`, the values sent as GraphQL variables.
///
/// # Struct-level attributes
///
/// - `#[graphql(full_type = Path)]` — enables compile-time validation against
///   the specified generated type. Without this, `FullType = Self` and no
///   validation is performed (used by codegen for full types). Required for
///   `args(…)`.
///
/// # Arguments on fields
///
/// `args(first = 250, order_by = PaginationOrderBy::CreatedAt)` fills the field's
/// generated args struct (`IssueLabelsArgs` for `Issue.labels`, found through
/// `<FullType>::__args_labels()`): each `name = expr` sets `name` to
/// `Some(Into::into(expr))`. An unknown argument, a value of the wrong type, or
/// `args` on a field that takes none is a compile error. Values must be constant
/// expressions: they're evaluated each time the selection is built.
///
/// A field's variables are named `<field>_<hash>_<argument>`, the hash taken over
/// the struct, its full type, the field and the `args(…)` tokens: the same lean
/// type used twice in one request declares its variables once, and two lean types
/// with different arguments on one field don't clash.
#[proc_macro_derive(GraphQLFields, attributes(graphql))]
pub fn derive_graphql_fields(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand(&input) {
        Ok(tokens) => tokens.into(),
        Err(err) => err.to_compile_error().into(),
    }
}

/// What `#[graphql(…)]` says about one field.
#[derive(Default)]
struct FieldAttrs {
    nested: bool,
    /// `args(…)`: the span of `args`, and each `name = value`.
    args: Option<(Span, Vec<(Ident, Expr)>)>,
}

fn expand(input: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;

    // Parse optional #[graphql(full_type = Path)] from struct-level attributes
    let full_type_path = parse_full_type(&input.attrs);

    let fields = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(named) => &named.named,
            _ => {
                return Err(syn::Error::new_spanned(
                    input,
                    "GraphQLFields can only be derived on structs with named fields",
                ));
            }
        },
        _ => {
            return Err(syn::Error::new_spanned(
                input,
                "GraphQLFields can only be derived on structs",
            ));
        }
    };

    let mut selection_parts = Vec::new();
    let mut argument_parts = Vec::new();
    let mut args_helpers = Vec::new();
    let mut validation_checks = Vec::new();

    for field in fields {
        let field_name = field.ident.as_ref().expect("named field should have ident");

        // Convert Rust snake_case field name to GraphQL camelCase.
        // Handle raw identifiers (r#type → type).
        let rust_name = field_name.to_string();
        let clean_name = rust_name.strip_prefix("r#").unwrap_or(&rust_name);
        let gql_name = clean_name.to_lower_camel_case();

        let attrs = parse_field_attrs(field)?;

        // `args(…)`: a private helper builds the field's args struct; `call` is the
        // `(name: $var, …)` text to put after the field name.
        let call = match &attrs.args {
            None => quote! { "" },
            Some((args_span, args)) => {
                let Some(full_type) = &full_type_path else {
                    return Err(syn::Error::new(
                        *args_span,
                        "`args(…)` needs `#[graphql(full_type = …)]` on the struct: \
                         arguments are checked against the full type's field",
                    ));
                };
                let helper = format_ident!("__lineark_args_{}", clean_name);
                let ctor = format_ident!("__args_{}", gql_name.to_snake_case(), span = *args_span);
                let sets = args.iter().map(|(arg, value)| {
                    let into = quote_spanned! {value.span()=>
                        ::core::option::Option::Some(::core::convert::Into::into(#value))
                    };
                    quote! { __a.#arg = #into; }
                });
                let ctor_call = quote_spanned! {*args_span=> <#full_type>::#ctor() };
                args_helpers.push(quote! {
                    #[doc(hidden)]
                    #[allow(non_snake_case)]
                    fn #helper() -> impl ::lineark_sdk::field_selection::FieldArguments {
                        #[allow(unused_mut)]
                        let mut __a = #ctor_call;
                        #(#sets)*
                        __a
                    }
                });

                let prefix = variable_prefix(name, full_type, &gql_name, args);
                // Scoped by the module at runtime too, so two lean types with one name in
                // different modules (whose `args` may evaluate differently) never share a name.
                let prefix = quote! {
                    &::lineark_sdk::field_selection::scoped_prefix(#prefix, ::core::module_path!())
                };
                argument_parts.push(quote! {
                    __args.extend(::lineark_sdk::field_selection::variables(#prefix, &Self::#helper()));
                });
                quote! { ::lineark_sdk::field_selection::call_args(#prefix, &Self::#helper()) }
            }
        };

        if attrs.nested {
            // Extract the inner type (unwrap Option<T>, Vec<T>, Box<T>).
            let inner_ty = unwrap_type(&field.ty);
            selection_parts.push(quote! {
                {
                    let nested = <#inner_ty as GraphQLFields>::selection();
                    format!("{}{} {{ {} }}", #gql_name, #call, nested)
                }
            });
            argument_parts.push(quote! {
                __args.extend(<#inner_ty as GraphQLFields>::arguments());
            });
            // For nested fields, only validate field existence (not type compatibility,
            // since the parent can't know the nested type's FullType).
            if full_type_path.is_some() {
                validation_checks.push(quote! {
                    { let _ = &__v.#field_name; }
                });
            }
        } else {
            if attrs.args.is_some() {
                selection_parts.push(quote! {
                    format!("{}{}", #gql_name, #call)
                });
            } else {
                selection_parts.push(quote! {
                    #gql_name.to_string()
                });
            }
            // For scalar fields, validate both field existence AND type compatibility.
            if full_type_path.is_some() {
                let field_ty = &field.ty;
                validation_checks.push(quote! {
                    {
                        fn __check<__F: ::lineark_sdk::FieldCompatible<__C>, __C>(_: &__F) {}
                        __check::<_, #field_ty>(&__v.#field_name);
                    }
                });
            }
        }
    }

    let full_type_assoc = if let Some(ref path) = full_type_path {
        quote! { type FullType = #path; }
    } else {
        quote! { type FullType = Self; }
    };

    let validation_block = if !validation_checks.is_empty() {
        let full_type = full_type_path.as_ref().unwrap();
        quote! {
            const _: () = {
                #[allow(unused)]
                fn __graphql_validate(__v: &#full_type) {
                    #(#validation_checks)*
                }
            };
        }
    } else {
        quote! {}
    };

    // Only types with nested fields or arguments override the default (none).
    let arguments_fn = if argument_parts.is_empty() {
        quote! {}
    } else {
        quote! {
            fn arguments() -> ::std::vec::Vec<::lineark_sdk::field_selection::Argument> {
                let mut __args = ::std::vec::Vec::new();
                #(#argument_parts)*
                __args
            }
        }
    };

    let helpers_impl = if args_helpers.is_empty() {
        quote! {}
    } else {
        quote! {
            impl #name {
                #(#args_helpers)*
            }
        }
    };

    Ok(quote! {
        impl GraphQLFields for #name {
            #full_type_assoc

            fn selection() -> String {
                let parts: Vec<String> = vec![
                    #(#selection_parts),*
                ];
                parts.join(" ")
            }

            #arguments_fn
        }

        #helpers_impl

        #validation_block
    })
}

/// Parse a field's `#[graphql(nested, args(name = value, …))]`. Unknown keys are
/// skipped (with their `= value` or `(…)`).
fn parse_field_attrs(field: &syn::Field) -> syn::Result<FieldAttrs> {
    let mut attrs = FieldAttrs::default();
    for attr in &field.attrs {
        if !attr.path().is_ident("graphql") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("nested") {
                attrs.nested = true;
            } else if meta.path.is_ident("args") {
                let span = meta.path.span();
                let mut args = Vec::new();
                meta.parse_nested_meta(|arg| {
                    let ident = arg.path.get_ident().cloned().ok_or_else(|| {
                        arg.error("expected an argument name: `args(first = 50)`")
                    })?;
                    let value: Expr = arg.value()?.parse()?;
                    args.push((ident, value));
                    Ok(())
                })?;
                attrs.args = Some((span, args));
            } else if meta.input.peek(syn::Token![=]) {
                let _: Expr = meta.value()?.parse()?;
            } else if meta.input.peek(syn::token::Paren) {
                let _content;
                syn::parenthesized!(_content in meta.input);
            }
            Ok(())
        })?;
    }
    Ok(attrs)
}

/// `<field>_<hash>`: FNV-1a 32 over the struct, its full type, the GraphQL field
/// name and the `args(…)` tokens. `scoped_prefix` folds the module path in at
/// runtime (a proc macro can't see it).
fn variable_prefix(
    owner: &Ident,
    full_type: &syn::Path,
    gql_name: &str,
    args: &[(Ident, Expr)],
) -> String {
    let args_tokens: Vec<String> = args
        .iter()
        .map(|(name, value)| quote!(#name = #value).to_string())
        .collect();
    let key = format!(
        "{}\0{}\0{}\0{}",
        owner,
        quote!(#full_type),
        gql_name,
        args_tokens.join(",")
    );
    format!("{gql_name}_{:08x}", fnv1a32(key.as_bytes()))
}

fn fnv1a32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for b in bytes {
        hash ^= u32::from(*b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Parse `#[graphql(full_type = Path)]` from struct-level attributes.
fn parse_full_type(attrs: &[syn::Attribute]) -> Option<syn::Path> {
    for attr in attrs {
        if !attr.path().is_ident("graphql") {
            continue;
        }
        let mut full_type = None;
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("full_type") {
                let value = meta.value()?;
                full_type = Some(value.parse::<syn::Path>()?);
            }
            Ok(())
        });
        if full_type.is_some() {
            return full_type;
        }
    }
    None
}

/// Unwrap wrapper types to get the "leaf" type for nested selections.
/// `Option<Box<Foo>>` → `Foo`, `Vec<Bar>` → `Bar`, `Option<Vec<Baz>>` → `Baz`, etc.
fn unwrap_type(ty: &Type) -> &Type {
    if let Type::Path(type_path) = ty {
        if let Some(segment) = type_path.path.segments.last() {
            let ident = segment.ident.to_string();
            if ident == "Option" || ident == "Vec" || ident == "Box" {
                if let syn::PathArguments::AngleBracketed(args) = &segment.arguments {
                    if let Some(syn::GenericArgument::Type(inner)) = args.args.first() {
                        return unwrap_type(inner);
                    }
                }
            }
        }
    }
    ty
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a32_matches_reference_vectors() {
        assert_eq!(fnv1a32(b""), 0x811c_9dc5);
        assert_eq!(fnv1a32(b"a"), 0xe40c_292c);
        assert_eq!(fnv1a32(b"foobar"), 0xbf9c_f968);
    }

    #[test]
    fn prefix_depends_on_owner_and_args() {
        let owner: Ident = syn::parse_quote!(ReadIssue);
        let other: Ident = syn::parse_quote!(ChildIssue);
        let full: syn::Path = syn::parse_quote!(Issue);
        let a: Vec<(Ident, Expr)> = vec![(syn::parse_quote!(first), syn::parse_quote!(250))];
        let b: Vec<(Ident, Expr)> = vec![(syn::parse_quote!(first), syn::parse_quote!(3))];
        let p = variable_prefix(&owner, &full, "labels", &a);
        assert!(
            p.starts_with("labels_") && p.len() == "labels_".len() + 8,
            "{p}"
        );
        assert_eq!(p, variable_prefix(&owner, &full, "labels", &a));
        assert_ne!(p, variable_prefix(&owner, &full, "labels", &b));
        assert_ne!(p, variable_prefix(&other, &full, "labels", &a));
    }
}
