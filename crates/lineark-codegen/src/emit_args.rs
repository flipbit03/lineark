//! Argument handling shared by the query and mutation emitters: how a root
//! operation's arguments become Rust parameters, builder setters and GraphQL
//! variables. Queries and mutations follow the same rule: an operation with a
//! nullable argument gets a builder (required arguments in the call, optional
//! ones as setters, then `.send()`); one whose arguments are all required is a
//! direct `async fn`.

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
            }
        })
        .collect()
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

/// `(a: $a, b: $b)` arguments and `($a: T, $b: U)` variable definitions, without
/// the parentheses; both empty for an operation without arguments.
pub fn build_gql_strings(args: &[ArgInfo]) -> (String, String) {
    let gql_args: Vec<String> = args
        .iter()
        .map(|a| format!("{}: ${}", a.gql_name, a.gql_name))
        .collect();
    let gql_params: Vec<String> = args
        .iter()
        .map(|a| format!("${}: {}", a.gql_name, a.gql_type_str))
        .collect();
    (gql_args.join(", "), gql_params.join(", "))
}

/// Whether the operation gets a builder: it has a nullable argument.
pub fn needs_builder(args: &[ArgInfo]) -> bool {
    args.iter().any(|a| !a.is_required)
}

/// The pieces of a direct (all arguments required) operation function.
pub struct DirectParts {
    /// `name: Type` parameters, in schema order.
    pub params: Vec<TokenStream>,
    /// `let mut map = serde_json::Map::new();` and one insert per argument; finish
    /// with [`declare_nested`].
    pub build_variables: TokenStream,
    /// The parameter names, to forward the call.
    pub call_args: Vec<TokenStream>,
}

pub fn direct_parts(args: &[ArgInfo]) -> DirectParts {
    let inserts = args.iter().map(|a| {
        let gql_name = &a.gql_name;
        let name = &a.param_name;
        quote! { map.insert(#gql_name.to_string(), serde_json::json!(#name)); }
    });
    DirectParts {
        params: args
            .iter()
            .map(|a| {
                let name = &a.param_name;
                let ty = &a.rust_inner_type;
                quote! { #name: #ty }
            })
            .collect(),
        build_variables: quote! {
            let mut map = serde_json::Map::new();
            #(#inserts)*
        },
        call_args: args
            .iter()
            .map(|a| {
                let name = &a.param_name;
                quote! { #name }
            })
            .collect(),
    }
}

/// After the root arguments are in `map`: add the variables of nested-field
/// arguments in `selection_type`'s selection (`T::arguments()`), keep their
/// declarations as `nested`, and bind `variables`. Every operation that sends a
/// selection does this, so its header declares every variable the selection uses.
pub fn declare_nested(selection_type: TokenStream) -> TokenStream {
    quote! {
        let nested = crate::field_selection::declare(
            <#selection_type as crate::field_selection::GraphQLFields>::arguments(),
            &mut map,
        );
        let variables = serde_json::Value::Object(map);
    }
}

/// `let definitions = …;`: the operation's variable definitions at runtime, from
/// the root ones (`root`, a static `$a: T, …`) and the `nested` ones from
/// [`declare_nested`]; `""` when there are none.
pub fn variable_definitions(root: &str) -> TokenStream {
    quote! { let definitions = crate::field_selection::variable_definitions(#root, &nested); }
}

/// The pieces of a builder: struct fields, setters, the variables map, and the
/// factory's parameters and field initializers. The emitters add the `client`
/// field (and a `PhantomData<T>` marker when generic).
pub struct BuilderParts {
    /// Required arguments as `name: T`, optional ones as `name: Option<T>`.
    pub struct_fields: Vec<TokenStream>,
    /// One setter per optional argument (`impl Into<String>` for strings).
    pub setters: Vec<TokenStream>,
    /// `let mut map = …;` from `self`: required arguments always, optional ones
    /// only when set (an unset optional argument is absent, not `null`). Finish
    /// with [`declare_nested`].
    pub build_variables: TokenStream,
    /// The factory's parameters: the required arguments.
    pub constructor_params: Vec<TokenStream>,
    /// Field initializers for the required and optional fields.
    pub field_inits: Vec<TokenStream>,
    /// The required arguments' names, to forward the factory call.
    pub call_args: Vec<TokenStream>,
}

/// `let mut map = …;` from a builder's `self`: required arguments always, optional
/// ones when set. `local` names an optional argument read from a local
/// `Option<…>` of the same name instead of `self` (a connection's `after`, which
/// `fetch` takes as a parameter).
pub fn builder_variables(args: &[ArgInfo], local: Option<&str>) -> TokenStream {
    let required_inserts = args.iter().filter(|a| a.is_required).map(|a| {
        let gql_name = &a.gql_name;
        let name = &a.param_name;
        quote! { map.insert(#gql_name.to_string(), serde_json::json!(self.#name)); }
    });
    let optional_inserts = args.iter().filter(|a| !a.is_required).map(|a| {
        let gql_name = &a.gql_name;
        let name = &a.param_name;
        let source = if local == Some(a.gql_name.as_str()) {
            quote! { #name }
        } else {
            quote! { self.#name }
        };
        quote! {
            if let Some(ref v) = #source {
                map.insert(#gql_name.to_string(), serde_json::json!(v));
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
        let ty = &a.rust_inner_type;
        struct_fields.push(quote! { #name: #ty });
    }
    for a in &optional {
        let name = &a.param_name;
        let ty = &a.rust_inner_type;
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
                quote! {
                    pub fn #name(mut self, value: #ty) -> Self {
                        self.#name = Some(value);
                        self
                    }
                }
            }
        })
        .collect();

    let build_variables = builder_variables(args, None);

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
        build_variables,
        constructor_params,
        field_inits,
        call_args,
    }
}
