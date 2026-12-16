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
//!
//! For an interface or union full type, `#[graphql(on = IssueNotification)]`
//! selects a field in an inline fragment (`... on IssueNotification { … }`), and
//! `#[graphql(typename)]` selects `__typename`.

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
/// - `#[graphql(on = X)]` → inside `... on X { … }` (see below)
/// - `#[graphql(typename)]` → `__typename`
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
/// the struct, its full type, the `on` type (if any), the field and the `args(…)`
/// tokens: the same lean type used twice in one request declares its variables
/// once, and two lean types with different arguments on one field don't clash.
///
/// # Interfaces and unions
///
/// - `#[graphql(on = X)]`: the field is selected in `... on X { … }`; fields with
///   the same `X` share one fragment, placed where the first of them appears. `X`
///   must be a possible type of `full_type` (`X: PossibleType<FullType>`, a compile
///   error otherwise), and the fragment names `X` by
///   `<X as PossibleType<FullType>>::TYPE_NAME`, not by the tokens written. The
///   field is checked against `X`'s struct, and `args(…)` against `X`'s field.
///   The field must be `Option<_>` or have `#[serde(default)]` (on the field or
///   the struct), since other types' JSON doesn't have it. Needs `full_type`.
/// - `#[graphql(typename)]`: selects `__typename`. The field must also have
///   `#[serde(rename = "__typename")]` (or `rename(deserialize = "__typename")`).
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
    /// `on = X`: select the field in `... on X { … }`.
    on: Option<syn::Path>,
    /// `typename`: select `__typename`; the span of `typename`.
    typename: Option<Span>,
}

/// What `#[serde(…)]` says about a field or struct, as far as the derive checks it.
#[derive(Default)]
struct SerdeAttrs {
    /// `default` or `default = "path"`.
    default: bool,
    /// The name serde deserializes the field from: `rename = "x"` or
    /// `rename(deserialize = "x")`.
    deserialize_name: Option<String>,
}

/// One entry of the selection: a field, or an inline fragment holding the fields
/// that share one `on = X`.
enum Entry {
    Field(proc_macro2::TokenStream),
    Fragment {
        /// `X`'s tokens, to group fields by.
        key: String,
        on: syn::Path,
        parts: Vec<proc_macro2::TokenStream>,
    },
}

fn expand(input: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;

    // Parse optional #[graphql(full_type = Path)] from struct-level attributes
    let full_type_path = parse_full_type(&input.attrs);
    let struct_serde = parse_serde_attrs(&input.attrs);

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

    let mut entries: Vec<Entry> = Vec::new();
    let mut argument_parts = Vec::new();
    let mut args_helpers = Vec::new();
    // The checks against the full type, then one group per `on` type.
    let mut validation_checks = Vec::new();
    let mut on_checks: Vec<(String, syn::Path, Vec<proc_macro2::TokenStream>)> = Vec::new();

    for field in fields {
        let field_name = field.ident.as_ref().expect("named field should have ident");

        // Convert Rust snake_case field name to GraphQL camelCase.
        // Handle raw identifiers (r#type → type).
        let rust_name = field_name.to_string();
        let clean_name = rust_name.strip_prefix("r#").unwrap_or(&rust_name);
        let gql_name = clean_name.to_lower_camel_case();

        let attrs = parse_field_attrs(field)?;
        let field_serde = parse_serde_attrs(&field.attrs);

        if let Some(typename_span) = attrs.typename {
            if attrs.nested || attrs.args.is_some() || attrs.on.is_some() {
                return Err(syn::Error::new(
                    typename_span,
                    "`typename` selects `__typename` only: it can't be combined with \
                     `nested`, `args(…)` or `on = …`",
                ));
            }
            if field_serde.deserialize_name.as_deref() != Some("__typename") {
                return Err(syn::Error::new(
                    typename_span,
                    format!(
                        "`#[graphql(typename)]` selects `__typename`, but serde reads field \
                         `{rust_name}` from another key: add `#[serde(rename = \"__typename\")]` \
                         to the field"
                    ),
                ));
            }
            entries.push(Entry::Field(quote! { "__typename".to_string() }));
            continue;
        }
        // A plain `typename` field would select `typename`, which no Linear type has
        // (the generated interface structs' `typename` is `__typename`).
        if gql_name == "typename" || field_serde.deserialize_name.as_deref() == Some("__typename") {
            return Err(syn::Error::new_spanned(
                field_name,
                format!(
                    "field `{rust_name}` reads `__typename`: add `#[graphql(typename)]` so the \
                     selection asks for `__typename` (without it, it selects `{gql_name}`, which \
                     Linear rejects)"
                ),
            ));
        }

        // `on = X`: the field is X's, in X's fragment; its arguments are X's field's.
        if let Some(on) = &attrs.on {
            if full_type_path.is_none() {
                return Err(syn::Error::new_spanned(
                    on,
                    "`on = …` needs `#[graphql(full_type = …)]` on the struct: the fragment's \
                     type must be a possible type of the full type",
                ));
            }
            if !is_option(&field.ty) && !field_serde.default && !struct_serde.default {
                return Err(syn::Error::new_spanned(
                    &field.ty,
                    format!(
                        "field `{rust_name}` is selected `on = {}`, so it is absent from the JSON \
                         of every other type: make it `Option<_>`, or add `#[serde(default)]` to \
                         the field or the struct",
                        quote!(#on)
                    ),
                ));
            }
        }
        // The type that owns the field: `X` for `on = X`, else the full type.
        let owner_type = attrs.on.as_ref().or(full_type_path.as_ref());

        // `args(…)`: a private helper builds the field's args struct; `call` is the
        // `(name: $var, …)` text to put after the field name.
        let call = match &attrs.args {
            None => quote! { "" },
            Some((args_span, args)) => {
                let (Some(full_type), Some(owner)) = (&full_type_path, owner_type) else {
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
                let ctor_call = quote_spanned! {*args_span=> <#owner>::#ctor() };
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

                let prefix = variable_prefix(name, full_type, attrs.on.as_ref(), &gql_name, args);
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

        let (part, check) = if attrs.nested {
            // Extract the inner type (unwrap Option<T>, Vec<T>, Box<T>).
            let inner_ty = unwrap_type(&field.ty);
            argument_parts.push(quote! {
                __args.extend(<#inner_ty as GraphQLFields>::arguments());
            });
            // For nested fields, only validate field existence (not type compatibility,
            // since the parent can't know the nested type's FullType).
            (
                quote! {
                    {
                        let nested = <#inner_ty as GraphQLFields>::selection();
                        format!("{}{} {{ {} }}", #gql_name, #call, nested)
                    }
                },
                quote! {
                    { let _ = &__v.#field_name; }
                },
            )
        } else {
            let part = if attrs.args.is_some() {
                quote! { format!("{}{}", #gql_name, #call) }
            } else {
                quote! { #gql_name.to_string() }
            };
            // For scalar fields, validate both field existence AND type compatibility.
            let field_ty = &field.ty;
            (
                part,
                quote! {
                    {
                        fn __check<__F: ::lineark_sdk::FieldCompatible<__C>, __C>(_: &__F) {}
                        __check::<_, #field_ty>(&__v.#field_name);
                    }
                },
            )
        };

        match &attrs.on {
            None => {
                entries.push(Entry::Field(part));
                if full_type_path.is_some() {
                    validation_checks.push(check);
                }
            }
            Some(on) => {
                let key = quote!(#on).to_string();
                let existing = entries.iter_mut().find_map(|e| match e {
                    Entry::Fragment { key: k, parts, .. } if *k == key => Some(parts),
                    _ => None,
                });
                match existing {
                    Some(parts) => parts.push(part),
                    None => entries.push(Entry::Fragment {
                        key: key.clone(),
                        on: on.clone(),
                        parts: vec![part],
                    }),
                }
                match on_checks.iter_mut().find(|(k, _, _)| *k == key) {
                    Some((_, _, checks)) => checks.push(check),
                    None => on_checks.push((key, on.clone(), vec![check])),
                }
            }
        }
    }

    let selection_parts: Vec<proc_macro2::TokenStream> = entries
        .into_iter()
        .map(|entry| match entry {
            Entry::Field(part) => part,
            Entry::Fragment { on, parts, .. } => {
                let full_type = full_type_path.as_ref().expect("checked above");
                // One expression is both the possible-type check (a compile error when
                // `X` isn't one) and the name to write, whatever path names `X` here.
                let type_name = quote_spanned! {on.span()=>
                    <#on as ::lineark_sdk::field_selection::PossibleType<#full_type>>::TYPE_NAME
                };
                quote! {
                    {
                        let inner: Vec<String> = vec![#(#parts),*];
                        format!("... on {} {{ {} }}", #type_name, inner.join(" "))
                    }
                }
            }
        })
        .collect();

    let full_type_assoc = if let Some(ref path) = full_type_path {
        quote! { type FullType = #path; }
    } else {
        quote! { type FullType = Self; }
    };

    let mut validators = Vec::new();
    if !validation_checks.is_empty() {
        let full_type = full_type_path.as_ref().unwrap();
        validators.push(quote! {
            #[allow(unused)]
            fn __graphql_validate(__v: &#full_type) {
                #(#validation_checks)*
            }
        });
    }
    for (i, (_, on, checks)) in on_checks.iter().enumerate() {
        let validator = format_ident!("__graphql_validate_on_{}", i);
        validators.push(quote! {
            #[allow(unused)]
            fn #validator(__v: &#on) {
                #(#checks)*
            }
        });
    }
    let validation_block = if validators.is_empty() {
        quote! {}
    } else {
        quote! {
            const _: () = {
                #(#validators)*
            };
        }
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

/// Parse a field's `#[graphql(nested, args(name = value, …), on = X, typename)]`.
/// Unknown keys are skipped (with their `= value` or `(…)`).
fn parse_field_attrs(field: &syn::Field) -> syn::Result<FieldAttrs> {
    let mut attrs = FieldAttrs::default();
    for attr in &field.attrs {
        if !attr.path().is_ident("graphql") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            let repeated = |key: &str| {
                let hint = if key == "on" {
                    "one `on` per field; for several possible types use separate fields"
                } else {
                    "give it once"
                };
                Err(meta.error(format!("`{key}` is repeated on this field: {hint}")))
            };
            if meta.path.is_ident("nested") {
                if attrs.nested {
                    return repeated("nested");
                }
                attrs.nested = true;
            } else if meta.path.is_ident("typename") {
                if attrs.typename.is_some() {
                    return repeated("typename");
                }
                attrs.typename = Some(meta.path.span());
            } else if meta.path.is_ident("on") {
                if attrs.on.is_some() {
                    return repeated("on");
                }
                attrs.on = Some(meta.value()?.parse::<syn::Path>()?);
            } else if meta.path.is_ident("args") {
                if attrs.args.is_some() {
                    return repeated("args");
                }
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
            } else {
                skip_meta(&meta)?;
            }
            Ok(())
        })?;
    }
    Ok(attrs)
}

/// Skip an unknown `key`, `key = value` or `key(…)` in an attribute.
fn skip_meta(meta: &syn::meta::ParseNestedMeta) -> syn::Result<()> {
    if meta.input.peek(syn::Token![=]) {
        let _: Expr = meta.value()?.parse()?;
    } else if meta.input.peek(syn::token::Paren) {
        let _content;
        syn::parenthesized!(_content in meta.input);
    }
    Ok(())
}

/// Read `default` and the deserialize name from `#[serde(…)]` attributes. Malformed
/// ones are left to serde's derive to report.
fn parse_serde_attrs(attrs: &[syn::Attribute]) -> SerdeAttrs {
    let mut out = SerdeAttrs::default();
    for attr in attrs {
        if !attr.path().is_ident("serde") {
            continue;
        }
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("default") {
                out.default = true;
                if meta.input.peek(syn::Token![=]) {
                    let _: syn::LitStr = meta.value()?.parse()?;
                }
            } else if meta.path.is_ident("rename") {
                if meta.input.peek(syn::Token![=]) {
                    let lit: syn::LitStr = meta.value()?.parse()?;
                    out.deserialize_name = Some(lit.value());
                } else {
                    meta.parse_nested_meta(|inner| {
                        if inner.path.is_ident("deserialize") {
                            let lit: syn::LitStr = inner.value()?.parse()?;
                            out.deserialize_name = Some(lit.value());
                        } else {
                            skip_meta(&inner)?;
                        }
                        Ok(())
                    })?;
                }
            } else {
                skip_meta(&meta)?;
            }
            Ok(())
        });
    }
    out
}

/// Whether `ty` is spelled `Option<…>` (any path ending in `Option`).
fn is_option(ty: &Type) -> bool {
    matches!(ty, Type::Path(p) if p.qself.is_none()
        && p.path.segments.last().is_some_and(|s| s.ident == "Option"))
}

/// `<field>_<hash>`: FNV-1a 32 over the struct, its full type, the `on` type (if
/// any: the same field in two fragments gets two names), the GraphQL field name
/// and the `args(…)` tokens. `scoped_prefix` folds the module path in at runtime
/// (a proc macro can't see it).
fn variable_prefix(
    owner: &Ident,
    full_type: &syn::Path,
    on: Option<&syn::Path>,
    gql_name: &str,
    args: &[(Ident, Expr)],
) -> String {
    let args_tokens: Vec<String> = args
        .iter()
        .map(|(name, value)| quote!(#name = #value).to_string())
        .collect();
    let mut key = format!(
        "{}\0{}\0{}\0{}",
        owner,
        quote!(#full_type),
        gql_name,
        args_tokens.join(",")
    );
    // Appended only with `on`, so plain fields keep their names.
    if let Some(on) = on {
        key.push_str(&format!("\0on {}", quote!(#on)));
    }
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
        let p = variable_prefix(&owner, &full, None, "labels", &a);
        assert!(
            p.starts_with("labels_") && p.len() == "labels_".len() + 8,
            "{p}"
        );
        assert_eq!(p, variable_prefix(&owner, &full, None, "labels", &a));
        assert_ne!(p, variable_prefix(&owner, &full, None, "labels", &b));
        assert_ne!(p, variable_prefix(&other, &full, None, "labels", &a));
    }

    #[test]
    fn prefix_depends_on_fragment_type() {
        let owner: Ident = syn::parse_quote!(MentionRow);
        let full: syn::Path = syn::parse_quote!(Notification);
        let issue: syn::Path = syn::parse_quote!(IssueNotification);
        let project: syn::Path = syn::parse_quote!(ProjectNotification);
        let a: Vec<(Ident, Expr)> = vec![(syn::parse_quote!(first), syn::parse_quote!(5))];
        let plain = variable_prefix(&owner, &full, None, "subscriptions", &a);
        let on_issue = variable_prefix(&owner, &full, Some(&issue), "subscriptions", &a);
        let on_project = variable_prefix(&owner, &full, Some(&project), "subscriptions", &a);
        assert_ne!(on_issue, on_project);
        assert_ne!(on_issue, plain);
    }

    #[test]
    fn repeated_keys_are_errors() {
        let two_attrs: syn::Field = syn::parse_quote! {
            #[graphql(on = IssueNotification)]
            #[graphql(on = ProjectNotification)]
            actor_id: Option<String>
        };
        let err = parse_field_attrs(&two_attrs).err().expect("repeated `on`");
        assert!(err.to_string().contains("one `on` per field"), "{err}");
        for field in [
            syn::parse_quote! { #[graphql(nested, nested)] a: Option<String> },
            syn::parse_quote! { #[graphql(typename, typename)] a: Option<String> },
            syn::parse_quote! { #[graphql(args(first = 1), args(first = 2))] a: Option<String> },
        ] {
            let field: syn::Field = field;
            let err = parse_field_attrs(&field).err().expect("repeated key");
            assert!(
                err.to_string().contains("is repeated on this field"),
                "{err}"
            );
        }
    }

    #[test]
    fn serde_attrs_find_rename_and_default() {
        let field: syn::Field = syn::parse_quote! {
            #[serde(rename = "__typename", default)]
            kind: String
        };
        let attrs = parse_serde_attrs(&field.attrs);
        assert_eq!(attrs.deserialize_name.as_deref(), Some("__typename"));
        assert!(attrs.default);
        let field: syn::Field = syn::parse_quote! {
            #[serde(rename(serialize = "kind", deserialize = "__typename"))]
            kind: String
        };
        let attrs = parse_serde_attrs(&field.attrs);
        assert_eq!(attrs.deserialize_name.as_deref(), Some("__typename"));
        assert!(!attrs.default);
        let field: syn::Field = syn::parse_quote! {
            #[serde(skip_serializing_if = "Option::is_none", default = "fallback")]
            kind: String
        };
        let attrs = parse_serde_attrs(&field.attrs);
        assert!(attrs.default);
        assert!(attrs.deserialize_name.is_none());
    }
}
