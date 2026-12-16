//! Argument handling shared by the query and mutation emitters: how a root
//! operation's arguments become Rust parameters, builder setters and GraphQL
//! variables. Queries and mutations follow the same rule: an operation with a
//! nullable argument gets a builder (required arguments in the call, optional
//! ones as setters, then `.send()`); one whose arguments are all required gets a
//! request struct whose constructor takes them all. Both are request values (see
//! [`crate::emit_request`]).

use crate::emit_scalars::graphql_type_to_rust;
use crate::parser::{self, ArgumentDef, GqlType, TypeKind};
use proc_macro2::TokenStream;
use quote::quote;
use std::collections::HashMap;

/// One argument of a root operation.
pub struct ArgInfo {
    pub param_name: proc_macro2::Ident,
    pub gql_name: String,
    /// The Rust type without the `Option` for nullability (`Vec<…>` for lists).
    pub rust_inner_type: TokenStream,
    pub gql_type_str: String,
    pub is_required: bool,
    /// `String`/`ID`: constructor parameters and setters take `impl Into<…>`.
    pub is_string_type: bool,
    /// An input object held as is (not in a `Vec`): a builder or request struct
    /// stores it as `Box<T>`, so the request stays small whatever the input's size
    /// (an `IssueFilter` is several KB). Parameters and setters still take `T`.
    pub boxed: bool,
}

/// How list arguments of enum or input-object type are typed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NamedLists {
    /// `[IssueSortInput!]` → `Vec<IssueSortInput>` (mutations).
    Vec,
    /// `[IssueSortInput!]` → `IssueSortInput`, relying on GraphQL's coercion of a
    /// single value to a one-element list (queries, as they always were; scalar
    /// lists are still `Vec`).
    Single,
}

/// Classify an operation's arguments. Scalars map through
/// [`graphql_type_to_rust`] (`DateTime` → `chrono::DateTime<Utc>`, …); enums and
/// input objects use their generated type; lists become `Vec<…>` (see
/// [`NamedLists`] for lists of enums and inputs).
pub fn classify_args(
    arguments: &[ArgumentDef],
    type_kind_map: &HashMap<String, TypeKind>,
    named_lists: NamedLists,
) -> Vec<ArgInfo> {
    arguments
        .iter()
        .map(|arg| {
            let base = arg.ty.base_name();
            let is_scalar = matches!(type_kind_map.get(base), Some(TypeKind::Scalar));
            let is_input = matches!(type_kind_map.get(base), Some(TypeKind::InputObject));
            let rust_inner_type = if is_scalar || named_lists == NamedLists::Vec {
                resolve_arg_inner(&arg.ty)
            } else {
                graphql_type_to_rust(base)
            };
            ArgInfo {
                param_name: parser::param_ident(&arg.name),
                gql_name: arg.name.clone(),
                rust_inner_type,
                gql_type_str: gql_type_string(&arg.ty),
                is_required: matches!(arg.ty, GqlType::NonNull(_)),
                is_string_type: matches!(base, "String" | "ID"),
                boxed: is_input && (named_lists == NamedLists::Single || !is_list(&arg.ty)),
            }
        })
        .collect()
}

/// Whether a type is a list (possibly non-null).
fn is_list(ty: &GqlType) -> bool {
    match ty {
        GqlType::List(_) => true,
        GqlType::NonNull(inner) => is_list(inner),
        GqlType::Named(_) => false,
    }
}

/// The type a request stores an argument as: `Box<T>` for a boxed input object,
/// else the argument's own type.
fn stored_type(a: &ArgInfo) -> TokenStream {
    let ty = &a.rust_inner_type;
    if a.boxed {
        quote! { Box<#ty> }
    } else {
        quote! { #ty }
    }
}

/// The Rust type of an argument, without nullability.
fn resolve_arg_inner(ty: &GqlType) -> TokenStream {
    match ty {
        GqlType::Named(name) => graphql_type_to_rust(name),
        GqlType::NonNull(inner) => resolve_arg_inner(inner),
        GqlType::List(inner) => {
            let elem = resolve_arg_inner(inner);
            quote! { Vec<#elem> }
        }
    }
}

/// Convert GqlType back to a GraphQL type string (e.g., `String!`, `[String!]`).
pub fn gql_type_string(ty: &GqlType) -> String {
    match ty {
        GqlType::Named(name) => name.clone(),
        GqlType::NonNull(inner) => format!("{}!", gql_type_string(inner)),
        GqlType::List(inner) => format!("[{}]", gql_type_string(inner)),
    }
}

/// Whether the operation gets a builder: it has a nullable argument.
pub fn needs_builder(args: &[ArgInfo]) -> bool {
    args.iter().any(|a| !a.is_required)
}

/// The pieces of a direct (all arguments required) operation's request struct.
pub struct DirectParts {
    /// `name: Type` parameters, in schema order.
    pub params: Vec<TokenStream>,
    /// The parameter names, to forward the call.
    pub call_args: Vec<TokenStream>,
    /// The struct's field initializers (`input: Box::new(input)` for a boxed one).
    pub field_inits: Vec<TokenStream>,
}

pub fn direct_parts(args: &[ArgInfo]) -> DirectParts {
    DirectParts {
        params: args
            .iter()
            .map(|a| {
                let name = &a.param_name;
                let ty = &a.rust_inner_type;
                quote! { #name: #ty }
            })
            .collect(),
        call_args: args
            .iter()
            .map(|a| {
                let name = &a.param_name;
                quote! { #name }
            })
            .collect(),
        field_inits: args
            .iter()
            .map(|a| {
                let name = &a.param_name;
                if a.boxed {
                    quote! { #name: Box::new(#name) }
                } else {
                    quote! { #name }
                }
            })
            .collect(),
    }
}

/// The key of a root argument's variable: `format!("{prefix}id")`.
fn prefixed(gql_name: &str) -> TokenStream {
    let format = format!("{{prefix}}{gql_name}");
    quote! { format!(#format) }
}

/// The pieces of a builder: struct fields, setters, the variables map, and the
/// factory's parameters and field initializers. The emitters add the `client`
/// field (and a `PhantomData<T>` marker when generic).
pub struct BuilderParts {
    /// Required arguments as `name: T`, optional ones as `name: Option<T>`.
    pub struct_fields: Vec<TokenStream>,
    /// One setter per optional argument (`impl Into<String>` for strings).
    pub setters: Vec<TokenStream>,
    /// The factory's parameters: the required arguments.
    pub constructor_params: Vec<TokenStream>,
    /// Field initializers for the required and optional fields.
    pub field_inits: Vec<TokenStream>,
    /// The required arguments' names, to forward the factory call.
    pub call_args: Vec<TokenStream>,
}

/// `let mut map = …;` from the request's `self`: required arguments always,
/// optional ones when set, each under `<prefix><name>` (`prefix` is a `&str` in
/// scope). `local` names an optional argument read from a local `Option<…>` of
/// the same name instead of `self` (a connection's `after`, which `fetch` takes as
/// a parameter).
pub fn builder_variables(args: &[ArgInfo], local: Option<&str>) -> TokenStream {
    let required_inserts = args.iter().filter(|a| a.is_required).map(|a| {
        let key = prefixed(&a.gql_name);
        let name = &a.param_name;
        quote! { map.insert(#key, serde_json::json!(self.#name)); }
    });
    let optional_inserts = args.iter().filter(|a| !a.is_required).map(|a| {
        let key = prefixed(&a.gql_name);
        let name = &a.param_name;
        let source = if local == Some(a.gql_name.as_str()) {
            quote! { #name }
        } else {
            quote! { self.#name }
        };
        quote! {
            if let Some(ref v) = #source {
                map.insert(#key, serde_json::json!(v));
            }
        }
    });
    quote! {
        let mut map = serde_json::Map::new();
        #(#required_inserts)*
        #(#optional_inserts)*
    }
}

pub fn builder_parts(args: &[ArgInfo]) -> BuilderParts {
    let required: Vec<&ArgInfo> = args.iter().filter(|a| a.is_required).collect();
    let optional: Vec<&ArgInfo> = args.iter().filter(|a| !a.is_required).collect();

    let mut struct_fields = Vec::new();
    for a in &required {
        let name = &a.param_name;
        let ty = stored_type(a);
        struct_fields.push(quote! { #name: #ty });
    }
    for a in &optional {
        let name = &a.param_name;
        let ty = stored_type(a);
        struct_fields.push(quote! { #name: Option<#ty> });
    }

    let setters = optional
        .iter()
        .map(|a| {
            let name = &a.param_name;
            let ty = &a.rust_inner_type;
            if a.is_string_type {
                quote! {
                    pub fn #name(mut self, value: impl Into<#ty>) -> Self {
                        self.#name = Some(value.into());
                        self
                    }
                }
            } else {
                let value = if a.boxed {
                    quote! { Box::new(value) }
                } else {
                    quote! { value }
                };
                quote! {
                    pub fn #name(mut self, value: #ty) -> Self {
                        self.#name = Some(#value);
                        self
                    }
                }
            }
        })
        .collect();

    let constructor_params = required
        .iter()
        .map(|a| {
            let name = &a.param_name;
            let ty = &a.rust_inner_type;
            if a.is_string_type {
                quote! { #name: impl Into<#ty> }
            } else {
                quote! { #name: #ty }
            }
        })
        .collect();

    let mut field_inits = Vec::new();
    for a in &required {
        let name = &a.param_name;
        if a.is_string_type {
            field_inits.push(quote! { #name: #name.into() });
        } else if a.boxed {
            field_inits.push(quote! { #name: Box::new(#name) });
        } else {
            field_inits.push(quote! { #name });
        }
    }
    for a in &optional {
        let name = &a.param_name;
        field_inits.push(quote! { #name: None });
    }

    let call_args = required
        .iter()
        .map(|a| {
            let name = &a.param_name;
            quote! { #name }
        })
        .collect();

    BuilderParts {
        struct_fields,
        setters,
        constructor_params,
        field_inits,
        call_args,
    }
}
