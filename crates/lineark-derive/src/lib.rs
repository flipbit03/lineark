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
//! each field exists on the full type with a compatible type (for a nested field,
//! that the nested struct's `full_type` is the schema type of the field), and that
//! each argument in `args(…)` exists on that field with a compatible type. An
//! unknown or malformed `#[graphql(…)]` key is a compile error.
//!
//! `#[graphql(field = "children")]` selects the schema field `children` under the
//! struct field's camelCase name, a GraphQL alias (`openChildren: children(…)`), so
//! one schema field can be selected twice.
//!
//! For an interface or union full type, `#[graphql(on = IssueNotification)]`
//! selects a field in an inline fragment (`... on IssueNotification { … }`), and
//! `#[graphql(typename)]` selects `__typename`.
//!
//! On an enum over an interface or union, each variant holds the lean type of one
//! concrete type, and serde picks the variant by `__typename`:
//!
//! ```ignore
//! #[derive(GraphQLFields, Deserialize)]
//! #[graphql(full_type = Notification)]
//! #[serde(tag = "__typename")]
//! enum Inbox {
//!     IssueNotification(IssueNotifRow), // IssueNotifRow: full_type = IssueNotification
//!     #[serde(rename = "ProjectNotification")]
//!     Project(ProjectNotifRow),
//!     #[serde(other)]
//!     Other,
//! }
//! ```
//!
//! Generates: `"__typename ... on IssueNotification { <IssueNotifRow::selection()> }
//! ... on ProjectNotification { <ProjectNotifRow::selection()> }"`.

use heck::ToSnakeCase;
use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::{format_ident, quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{parse_macro_input, Data, DeriveInput, Expr, Fields, Ident, Type};

/// Derive `GraphQLFields` for a struct, or for an enum over an interface or union
/// (see "Enums" below).
///
/// Each field becomes a GraphQL selection entry:
/// - Plain fields → `camelCaseName`
/// - `#[graphql(nested)]` fields → `camelCaseName { <InnerType::selection()> }`
/// - `#[graphql(args(name = expr, …))]` (with or without `nested`) →
///   `camelCaseName(name: $var, …)`, the values sent as GraphQL variables.
/// - `#[graphql(on = X)]` → inside `... on X { … }` (see below)
/// - `#[graphql(typename)]` → `__typename`
/// - `#[graphql(field = "children")]` → `camelCaseName: children` (see "Aliases")
///
/// # Struct-level attributes
///
/// - `#[graphql(full_type = Path)]` — enables compile-time validation against
///   the specified generated type. Without this, `FullType = Self` and no
///   validation is performed (used by codegen for full types). Required for
///   `args(…)`.
/// - `#[graphql(transparent)]` — see "Generics and wrappers".
///
/// A field takes `nested`, `args(…)`, `on = …`, `typename` and `field = "…"`.
/// Any other key, a repeated one, or a malformed value is a compile error at its
/// tokens.
///
/// # Checks against the full type
///
/// Each field must exist on the full type with a compatible type
/// (`lineark_sdk::FieldCompatible`: `T` matches
/// `Option<T>`, `Option<Box<T>>`, …). For a `nested` field, the derive replaces the
/// leaf of the field's type (after `Option`, `Vec` and `Box`) by the leaf's
/// `FullType`, drops `Box` (codegen boxes only to break type cycles, so a lean type
/// may box or not), and checks that: `labels: Option<Vec<LabelRow>>` must match
/// `Option<Vec<<LabelRow as GraphQLFields>::FullType>>`, so the nested struct's
/// `full_type` must be the schema type of the field. `Connection<Row>` is a leaf
/// whose full type is the connection type, and a derived enum one whose full type
/// is its interface or union. The wrappers are recognised by how they're written
/// (`Option<…>`, `std::option::Option<…>`, through `macro_rules!` type fragments),
/// so a nested field spells them out: a type alias (`type Rows = Vec<IssueRef>;`)
/// isn't seen through, it's taken for the leaf, and the check may then reject a
/// right type or accept a wrong one.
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
/// A field's variables are named `<key>_<hash>_<argument>` (`key` is its response
/// key, see "Aliases"), the hash taken over the struct, its full type, the `on`
/// type (if any), the schema field and the `args(…)` tokens: the same lean type
/// used twice in one request declares its variables once, and two lean types with
/// different arguments on one field don't clash.
///
/// # Aliases
///
/// A field's response key is its Rust name as serde's `rename_all = "camelCase"`
/// writes it (each `_` dropped and the next letter uppercased: `open_children` →
/// `openChildren`, `r#type` → `type`), so serde reads it with that attribute.
/// Without `field` the key is also the schema field, and must be its exact name.
/// `#[graphql(field = "<name>")]`
/// names the schema field to select, as the schema writes it (a string: it may be a
/// Rust keyword); when it differs from the key, the selection is `<key>: <name>`, a
/// GraphQL alias. So one schema field can be selected twice with different
/// arguments, and a field can get a clearer Rust name:
///
/// ```ignore
/// #[graphql(field = "children", nested, args(filter = open_filter()))]
/// open_children: Connection<ChildRow>,   // openChildren: children(filter: $…)
/// #[graphql(field = "type")]
/// kind: Option<String>,                  // kind: type
/// ```
///
/// The checks (existence and type, the nested check, `args(…)`) are the schema
/// field's. Its exact name is checked through the hidden `__field_<name>` marker
/// codegen emits on every object and interface type (so `assigned_issues` or
/// `TYPE` is a compile error at the string), and its type through its field on
/// the generated struct (codegen's name: snake_case, `r#` for a keyword). Two fields with one response key (`foo_bar` and `fooBar`, or a
/// `typename` field and another `__typename`) are a compile error at the second,
/// and so is a field-level `#[serde(rename = "x")]` other than the key (serde would
/// read another key than the selection asks for). Keys of different variants of a
/// derived enum aren't compared: Linear refuses `... on A { x: foo } ... on B { x:
/// bar }` when the two differ in type, so give such fields different names.
///
/// # Generics and wrappers
///
/// A generic struct gets a generic impl (its parameters and where clause; lifetimes
/// and const parameters pass through). A type parameter used in a nested field's
/// leaf is bounded by `GraphQLFields` in the impl, and must pin its full type, or
/// the derive refuses it (with or without `full_type`: `Connection<C>` itself needs
/// `C`'s full type):
///
/// ```ignore
/// #[derive(GraphQLFields, Deserialize)]
/// #[graphql(full_type = Issue)]
/// struct IssueWith<C: GraphQLFields<FullType = Comment>> {
///     identifier: Option<String>,
///     #[graphql(nested, args(first = 100))]
///     comments: Connection<C>,
/// }
/// ```
///
/// The nested check compares the field's schema type with the leaf's `FullType`;
/// with the pinned bound, `<Connection<C> as GraphQLFields>::FullType` is
/// `CommentConnection` in generic code, so the check runs (in a function with the
/// struct's generics) as for a concrete row. `full_type` can't mention a type
/// parameter: the checks read its fields. A generic struct's variables are scoped
/// by its instantiation (`IssueWith<RowA>` and `IssueWith<RowB>` name their own),
/// so `args(first = N)` with a const parameter may differ between instantiations
/// in one request. A plain (not nested) field can't have a type parameter as its
/// type: its check needs `FieldCompatible<T>` of the schema field for any `T`.
///
/// `#[graphql(transparent)]` on a struct with one field (tuple or named) takes that
/// field's `FullType`, selection and arguments, with the where clause
/// `FieldType: GraphQLFields`: `struct Nodes<T>(Connection<T>);`. It takes no
/// `full_type` and no field attributes, and does no checks (the field type's impl
/// did them). A named field also needs `#[serde(transparent)]`, so serde reads the
/// JSON the selection asks for (a tuple newtype already does).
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
///
/// # Enums
///
/// An enum with `#[graphql(full_type = <interface or union>)]` (its only
/// `graphql` key; variants take none) and `#[serde(tag = "__typename")]` has one
/// variant per concrete type it handles:
///
/// - A one-field tuple variant `V(Lean)` selects `... on <TYPE_NAME> {
///   <Lean::selection()> }`, `TYPE_NAME` being
///   `<Lean::FullType as PossibleType<FullType>>::TYPE_NAME` (a compile error if
///   `Lean`'s full type isn't a possible type), and forwards `Lean::arguments()`.
///   Its serde tag (the variant's name, or its `rename`) must equal `TYPE_NAME`: a
///   const assertion makes a mismatch a compile error.
/// - At most one unit variant, marked `#[serde(other)]`, gets every type the enum
///   doesn't list. It can't hold data (serde's rule).
///
/// The selection starts with `__typename`; a variant whose lean type selects
/// nothing gets no fragment. A variant's lean type's full type must be a concrete
/// object type (`ObjectType`), and the lean type can't read `__typename` (the
/// enum's tag consumes it): both are compile errors. So are other variant shapes,
/// `untagged`/`skip`/`skip_deserializing` variants, attributes on a variant's
/// field, a missing or different serde `tag`, `untagged`, `content`, and a
/// `rename_all` other than `PascalCase` (it would change the tags).
///
/// A generic enum follows the struct rules: a type parameter used in a variant
/// pins its full type (`I: GraphQLFields<FullType = IssueNotification>`). A
/// variant holding the bare parameter (`IssueNotification(I)`) has its tag checked
/// against the pinned type at once. The other checks of a generic variant (`I`
/// reading `__typename`, the tag of `V(Wrapper<I>)`) need the concrete lean type:
/// they're evaluated when the enum's selection is instantiated, a compile error in
/// `cargo build` or `cargo test` that `cargo check` doesn't report.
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
    /// `field = "name"`: the schema field to select, under the field's response key.
    field: Option<syn::LitStr>,
}

/// What `#[serde(…)]` says about a field, struct, enum or variant, as far as the
/// derive checks it.
#[derive(Default)]
struct SerdeAttrs {
    /// `default` or `default = "path"`.
    default: bool,
    /// The name serde deserializes the field (or variant) from: `rename = "x"` or
    /// `rename(deserialize = "x")`.
    deserialize_name: Option<String>,
    /// Enum: `tag = "x"`.
    tag: Option<syn::LitStr>,
    /// Enum: the span of `content = …` (adjacently tagged).
    content: Option<Span>,
    /// Enum: the span of `untagged`.
    untagged: Option<Span>,
    /// Enum: the rule serde renames variants by when deserializing: `rename_all =
    /// "x"` or `rename_all(deserialize = "x")`.
    rename_all: Option<syn::LitStr>,
    /// Variant: `other`.
    other: bool,
    /// Variant: `skip` or `skip_deserializing`, as written.
    skip: Option<syn::Path>,
    /// Struct: `transparent`.
    transparent: bool,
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
    if let Data::Enum(data) = &input.data {
        return expand_enum(input, data);
    }
    let name = &input.ident;

    let struct_attrs = parse_struct_attrs(&input.attrs)?;
    let struct_serde = parse_serde_attrs(&input.attrs);
    if let Some(span) = struct_attrs.transparent {
        return expand_transparent(input, span, &struct_attrs, &struct_serde);
    }
    let full_type_path = struct_attrs.full_type;

    // The struct's type parameters (const ones too: neither may appear in
    // `full_type`; only type parameters are bounded for nested fields).
    let generics = &input.generics;
    let type_params: Vec<&Ident> = generics.type_params().map(|p| &p.ident).collect();
    let all_params: Vec<&Ident> = generics
        .type_params()
        .map(|p| &p.ident)
        .chain(generics.const_params().map(|p| &p.ident))
        .collect();
    if let Some(full_type) = &full_type_path {
        if let Some((param, span)) = mentioned_params(quote!(#full_type), &all_params).first() {
            return Err(syn::Error::new(
                *span,
                format!(
                    "`full_type` can't mention type parameter `{param}`: the field checks read the \
                     full type's fields, which generic code can't see through a parameter. For \
                     a wrapper whose full type is its field's, use `#[graphql(transparent)]`"
                ),
            ));
        }
    }
    // Type parameters used in a nested field's leaf, each bounded by
    // `GraphQLFields` in the impl (and pinned to a full type by the user).
    let mut nested_params: Vec<&Ident> = Vec::new();

    let fields = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(named) => &named.named,
            _ => {
                return Err(syn::Error::new_spanned(
                    input,
                    "GraphQLFields can only be derived on structs with named fields, or on a \
                     one-field struct with `#[graphql(transparent)]`",
                ));
            }
        },
        _ => {
            return Err(syn::Error::new_spanned(
                input,
                "GraphQLFields can only be derived on structs and enums",
            ));
        }
    };

    let mut entries: Vec<Entry> = Vec::new();
    let mut argument_parts = Vec::new();
    let mut args_helpers = Vec::new();
    // The checks against the full type, then one group per `on` type.
    let mut validation_checks = Vec::new();
    let mut on_checks: Vec<(String, syn::Path, Vec<proc_macro2::TokenStream>)> = Vec::new();
    let mut reads_typename = false;
    // Each response key and the field that has it: one field per key.
    let mut keys: Vec<(String, &Ident)> = Vec::new();

    for field in fields {
        let field_name = field.ident.as_ref().expect("named field should have ident");

        // The response key: the name serde reads the field from with `rename_all =
        // "camelCase"` (raw identifiers too: r#type → type).
        let rust_name = field_name.to_string();
        let clean_name = rust_name.strip_prefix("r#").unwrap_or(&rust_name);
        let key = serde_camel_case(clean_name);

        let attrs = parse_field_attrs(field)?;
        let field_serde = parse_serde_attrs(&field.attrs);

        if let Some(typename_span) = attrs.typename {
            if attrs.nested || attrs.args.is_some() || attrs.on.is_some() || attrs.field.is_some() {
                return Err(syn::Error::new(
                    typename_span,
                    "`typename` selects `__typename` only: it can't be combined with \
                     `nested`, `args(…)`, `on = …` or `field = …`",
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
            claim_key(&mut keys, "__typename", field_name)?;
            entries.push(Entry::Field(
                quote! { ::std::string::ToString::to_string("__typename") },
            ));
            reads_typename = true;
            continue;
        }
        // The schema field: `field = "…"`, or the response key.
        let schema_name = attrs
            .field
            .as_ref()
            .map_or_else(|| key.clone(), |f| f.value());
        // A plain `typename` field would select `typename`, which no Linear type has
        // (the generated interface structs' `typename` is `__typename`).
        if schema_name == "typename"
            || field_serde.deserialize_name.as_deref() == Some("__typename")
        {
            return Err(syn::Error::new_spanned(
                field_name,
                format!(
                    "field `{rust_name}` reads `__typename`: add `#[graphql(typename)]` so the \
                     selection asks for `__typename` (without it, it selects `{schema_name}`, \
                     which Linear rejects)"
                ),
            ));
        }
        if !is_graphql_name(&key) {
            return Err(syn::Error::new_spanned(
                field_name,
                format!(
                    "field `{rust_name}`'s response key `{key}` (its camelCase name) isn't a \
                     GraphQL name (`[_A-Za-z][_0-9A-Za-z]*`, not starting with `__`): rename the \
                     field"
                ),
            ));
        }
        // Serde must read the field from the key the selection asks for.
        if let Some(de) = &field_serde.deserialize_name {
            if *de != key {
                return Err(syn::Error::new_spanned(
                    field_name,
                    format!(
                        "serde reads field `{rust_name}` from `{de}`, but the selection's \
                         response key is `{key}` (the field's camelCase name): remove the serde \
                         rename, and to select another schema field use \
                         `#[graphql(field = \"{de}\")]`"
                    ),
                ));
            }
        }
        claim_key(&mut keys, &key, field_name)?;
        // `<key>: <field>` when they differ (a GraphQL alias), else the field.
        let head = if key == schema_name {
            key.clone()
        } else {
            format!("{key}: {schema_name}")
        };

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
                // Located at `args`, with the derive's context: rustc would otherwise
                // suggest replacing `args` by a similarly named `__field_…` marker.
                let ctor = format_ident!(
                    "__args_{}",
                    schema_name.to_snake_case(),
                    span = Span::call_site().located_at(*args_span)
                );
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

                let prefix =
                    variable_prefix(name, full_type, attrs.on.as_ref(), &key, &schema_name, args);
                // Scoped by the module at runtime too, so two lean types with one name in
                // different modules (whose `args` may evaluate differently) never share a
                // name. A generic struct is scoped by its instantiation instead (its type
                // name, which includes the module): `args(first = N)` may differ between
                // `Page<3>` and `Page<5>` in one request.
                let scope = if all_params.is_empty() {
                    quote! { ::core::module_path!() }
                } else {
                    quote! { ::core::any::type_name::<Self>() }
                };
                let prefix = quote! {
                    &::lineark_sdk::field_selection::scoped_prefix(#prefix, #scope)
                };
                argument_parts.push(quote! {
                    ::core::iter::Extend::extend(
                        &mut __args,
                        ::lineark_sdk::field_selection::variables(#prefix, &Self::#helper()),
                    );
                });
                quote! { ::lineark_sdk::field_selection::call_args(#prefix, &Self::#helper()) }
            }
        };

        // The type the full type's field must be compatible with: the field's own
        // type, or for a nested field, that type with its leaf (the lean struct,
        // `Connection<Row>`, or a derived enum) replaced by the leaf's full type.
        let (part, expected_ty) = if attrs.nested {
            // Extract the inner type (unwrap Option<T>, Vec<T>, Box<T>).
            let inner_ty = unwrap_type(&field.ty);
            for (param, _) in mentioned_params(quote!(#inner_ty), &type_params) {
                // The nested check compares the field's schema type with the leaf's
                // full type, which a generic impl knows only through a pinned bound;
                // so do the leaf's own impls (`Connection<C>` needs
                // `C::FullType: ConnectionOf`), with or without `full_type`.
                require_pinned(generics, param, &format!("nested field `{rust_name}`"))?;
                if !nested_params.contains(&param) {
                    nested_params.push(param);
                }
            }
            argument_parts.push(quote! {
                ::core::iter::Extend::extend(
                    &mut __args,
                    <#inner_ty as ::lineark_sdk::GraphQLFields>::arguments(),
                );
            });
            (
                quote! {
                    {
                        let nested = <#inner_ty as ::lineark_sdk::GraphQLFields>::selection();
                        ::std::format!("{}{} {{ {} }}", #head, #call, nested)
                    }
                },
                rebuild_with_full_type(&field.ty),
            )
        } else {
            let part = if attrs.args.is_some() {
                quote! { ::std::format!("{}{}", #head, #call) }
            } else {
                quote! { ::std::string::ToString::to_string(#head) }
            };
            (part, field.ty.clone())
        };
        // The field exists on the full type (or `on` type) with a compatible type. A
        // mismatch is reported at the field's type, for a nested field at its leaf
        // (the lean struct). Only the location is the type's: the hygiene stays the
        // derive's, so `__v` resolves when the type comes from a `macro_rules!`.
        let check_span = Span::call_site().located_at(if attrs.nested {
            unwrap_type(&field.ty).span()
        } else {
            field.ty.span()
        });
        //
        // The owner's hidden `__field_<name>` marker (codegen emits one per field,
        // named as the schema writes it) makes the name exact: `assigned_issues`
        // or `TYPE` would still find the snake_case struct field. Both are named at
        // the `field` string if there is one, so a misspelling is reported there;
        // only the location is the string's (rustc would suggest replacing the
        // string by a bare identifier).
        let check = match owner_type {
            None => None,
            Some(owner) => {
                let name_span = attrs.field.as_ref().map_or(field_name.span(), |f| {
                    Span::call_site().located_at(f.span())
                });
                let accessor = field_accessor(&schema_name, name_span)?;
                let marker = Ident::new(&format!("__field_{schema_name}"), name_span);
                Some(quote_spanned! {check_span=>
                    {
                        let _: () = <#owner>::#marker;
                        fn __check<__F: ::lineark_sdk::FieldCompatible<__C>, __C>(_: &__F) {}
                        __check::<_, #expected_ty>(&__v.#accessor);
                    }
                })
            }
        };

        match &attrs.on {
            None => {
                entries.push(Entry::Field(part));
                validation_checks.extend(check);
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
                let check = check.expect("`on` needs `full_type`, checked above");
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
                        let inner: ::std::vec::Vec<::std::string::String> =
                            ::std::vec![#(#parts),*];
                        ::std::format!("... on {} {{ {} }}", #type_name, inner.join(" "))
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

    // The impl's generics: the struct's, plus `P: GraphQLFields` for each type
    // parameter in a nested leaf. The checks run in functions with the same
    // generics, so a pinned parameter's full type is known there.
    let bounded = with_graphql_bounds(generics, &nested_params);
    let (impl_generics, ty_generics, where_clause) = bounded.split_for_impl();
    let fn_where = where_without_self(where_clause, quote!(#name #ty_generics));

    let mut validators = Vec::new();
    if !validation_checks.is_empty() {
        let full_type = full_type_path.as_ref().unwrap();
        validators.push(quote! {
            #[allow(unused)]
            fn __graphql_validate #impl_generics (__v: &#full_type) #fn_where {
                #(#validation_checks)*
            }
        });
    }
    for (i, (_, on, checks)) in on_checks.iter().enumerate() {
        let validator = format_ident!("__graphql_validate_on_{}", i);
        validators.push(quote! {
            #[allow(unused)]
            fn #validator #impl_generics (__v: &#on) #fn_where {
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
            impl #impl_generics #name #ty_generics #where_clause {
                #(#args_helpers)*
            }
        }
    };

    // A derived enum's variant can't read `__typename`: the enum's tag consumes it.
    let reads_typename_const = if reads_typename {
        quote! { const READS_TYPENAME: bool = true; }
    } else {
        quote! {}
    };

    Ok(quote! {
        impl #impl_generics ::lineark_sdk::GraphQLFields for #name #ty_generics #where_clause {
            #full_type_assoc
            #reads_typename_const

            fn selection() -> ::std::string::String {
                let parts: ::std::vec::Vec<::std::string::String> = ::std::vec![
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

/// The derive on a `#[graphql(transparent)]` struct: one field, whose type's
/// `FullType`, selection, arguments and `READS_TYPENAME` the struct takes over.
/// That type's own impl did the checks, so there are none here.
fn expand_transparent(
    input: &DeriveInput,
    span: Span,
    attrs: &StructAttrs,
    serde: &SerdeAttrs,
) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;
    if let Some(full_type) = &attrs.full_type {
        return Err(syn::Error::new_spanned(
            full_type,
            "a `transparent` struct takes its full type from its field: remove `full_type`",
        ));
    }
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new(
            span,
            "`#[graphql(transparent)]` goes on a struct with one field",
        ));
    };
    let fields: Vec<&syn::Field> = data.fields.iter().collect();
    let [field] = fields[..] else {
        return Err(syn::Error::new(
            span,
            format!(
                "`#[graphql(transparent)]` needs exactly one field, the type it delegates to; \
                 `{name}` has {}",
                fields.len()
            ),
        ));
    };
    if let Some(attr) = field.attrs.iter().find(|a| a.path().is_ident("graphql")) {
        return Err(syn::Error::new_spanned(
            attr,
            "a `transparent` struct's field takes no `#[graphql(…)]`: its type's own impl \
             says what to select",
        ));
    }
    if let Some(ident) = &field.ident {
        if !serde.transparent {
            return Err(syn::Error::new_spanned(
                ident,
                format!(
                    "`#[graphql(transparent)]` selects field `{ident}`'s type in place of \
                     `{name}`, so serde must read it the same way: add `#[serde(transparent)]` \
                     to the struct (a tuple struct `{name}(T)` needs nothing)"
                ),
            ));
        }
    }
    let ty = &field.ty;
    let mut generics = input.generics.clone();
    generics
        .make_where_clause()
        .predicates
        .push(syn::parse_quote!(#ty: ::lineark_sdk::GraphQLFields));
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics ::lineark_sdk::GraphQLFields for #name #ty_generics #where_clause {
            type FullType = <#ty as ::lineark_sdk::GraphQLFields>::FullType;
            const READS_TYPENAME: bool = <#ty as ::lineark_sdk::GraphQLFields>::READS_TYPENAME;

            fn selection() -> ::std::string::String {
                <#ty as ::lineark_sdk::GraphQLFields>::selection()
            }

            fn arguments() -> ::std::vec::Vec<::lineark_sdk::field_selection::Argument> {
                <#ty as ::lineark_sdk::GraphQLFields>::arguments()
            }
        }
    })
}

/// The parameters of `params` that `tokens` mentions, with where: an identifier
/// equal to one, not after `::` or `'` (`C`, `Connection<C>`, `C::X`, not `m::C`
/// or the lifetime `'C`).
fn mentioned_params<'a>(
    tokens: proc_macro2::TokenStream,
    params: &[&'a Ident],
) -> Vec<(&'a Ident, Span)> {
    fn walk<'a>(
        tokens: proc_macro2::TokenStream,
        params: &[&'a Ident],
        out: &mut Vec<(&'a Ident, Span)>,
    ) {
        let mut after_colon = false;
        for tree in tokens {
            match &tree {
                proc_macro2::TokenTree::Ident(ident) if !after_colon => {
                    if let Some(param) = params.iter().find(|p| **p == ident) {
                        if !out.iter().any(|(p, _)| p == param) {
                            out.push((param, ident.span()));
                        }
                    }
                }
                proc_macro2::TokenTree::Group(group) => walk(group.stream(), params, out),
                _ => {}
            }
            after_colon = matches!(&tree, proc_macro2::TokenTree::Punct(p) if matches!(p.as_char(), ':' | '\''));
        }
    }
    let mut out = Vec::new();
    walk(tokens, params, &mut out);
    out
}

/// Whether `tokens` mention one of `lifetimes` (`'a`: a `'` then the identifier).
fn mentions_lifetime(tokens: proc_macro2::TokenStream, lifetimes: &[&Ident]) -> bool {
    let mut after_quote = false;
    tokens.into_iter().any(|tree| {
        let found = match &tree {
            proc_macro2::TokenTree::Ident(ident) => after_quote && lifetimes.contains(&ident),
            proc_macro2::TokenTree::Group(group) => mentions_lifetime(group.stream(), lifetimes),
            _ => false,
        };
        after_quote = matches!(&tree, proc_macro2::TokenTree::Punct(p) if p.as_char() == '\'');
        found
    })
}

/// `where_clause` for a free function next to the impl of `self_ty`, with each
/// `Self` replaced by `self_ty` (a free function has no `Self`).
fn where_without_self(
    where_clause: Option<&syn::WhereClause>,
    self_ty: proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    fn replace(
        tokens: proc_macro2::TokenStream,
        self_ty: &proc_macro2::TokenStream,
    ) -> proc_macro2::TokenStream {
        tokens
            .into_iter()
            .map(|tree| match tree {
                proc_macro2::TokenTree::Ident(ident) if ident == "Self" => self_ty.clone(),
                proc_macro2::TokenTree::Group(group) => {
                    let mut out = proc_macro2::Group::new(
                        group.delimiter(),
                        replace(group.stream(), self_ty),
                    );
                    out.set_span(group.span());
                    quote!(#out)
                }
                other => quote!(#other),
            })
            .collect()
    }
    replace(quote!(#where_clause), &self_ty)
}

/// The type `param`'s bounds (inline or in the where clause) bind `FullType` to,
/// or an error at its declaration. `used_in` says where it's used
/// (`nested field `comments``).
fn require_pinned(generics: &syn::Generics, param: &Ident, used_in: &str) -> syn::Result<Type> {
    let pin = |bounds: &syn::punctuated::Punctuated<syn::TypeParamBound, syn::Token![+]>| {
        bounds.iter().find_map(|bound| {
            let syn::TypeParamBound::Trait(t) = bound else {
                return None;
            };
            match &t.path.segments.last()?.arguments {
                syn::PathArguments::AngleBracketed(a) => a.args.iter().find_map(|g| match g {
                    syn::GenericArgument::AssocType(at) if at.ident == "FullType" => {
                        Some(at.ty.clone())
                    }
                    _ => None,
                }),
                _ => None,
            }
        })
    };
    let declared = generics.type_params().find(|p| p.ident == *param);
    let inline = declared.and_then(|p| pin(&p.bounds));
    let in_where = || {
        generics.where_clause.as_ref()?.predicates.iter().find_map(|pred| match pred {
            syn::WherePredicate::Type(pt)
                if matches!(peel(&pt.bounded_ty), Type::Path(tp) if tp.qself.is_none() && tp.path.is_ident(param)) =>
            {
                pin(&pt.bounds)
            }
            _ => None,
        })
    };
    inline.or_else(in_where).ok_or_else(|| {
        syn::Error::new_spanned(
            declared.map_or(param, |p| &p.ident),
            format!(
                "type parameter `{param}` is used in {used_in}; pin its schema type: \
                 `{param}: GraphQLFields<FullType = …>`"
            ),
        )
    })
}

/// `generics` with `P: ::lineark_sdk::GraphQLFields` added to the where clause for
/// each of `params`. The parameter is named at the derive's span: with the user's,
/// clippy would take the predicate for theirs (`multiple_bound_locations`).
fn with_graphql_bounds(generics: &syn::Generics, params: &[&Ident]) -> syn::Generics {
    let mut out = generics.clone();
    if !params.is_empty() {
        let where_clause = out.make_where_clause();
        for param in params {
            let param = Ident::new(&param.to_string(), Span::call_site());
            where_clause
                .predicates
                .push(syn::parse_quote!(#param: ::lineark_sdk::GraphQLFields));
        }
    }
    out
}

/// The variant shapes a `GraphQLFields` enum accepts, for its compile errors.
const ENUM_SHAPES: &str = "a variant of a GraphQLFields enum is either a one-field tuple variant \
     holding a lean type (`IssueNotification(IssueRow)`), or one unit variant marked \
     `#[serde(other)]` (`#[serde(other)] Other`)";

/// The derive on an enum over an interface or union: one variant per concrete type,
/// tagged by `__typename`. Serde's internally tagged enum does the deserializing;
/// this emits the selection (`__typename ... on <TYPE_NAME> { <Inner::selection()> }`
/// per variant), the arguments, and the compile-time checks.
fn expand_enum(input: &DeriveInput, data: &syn::DataEnum) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;
    let full_type = parse_enum_full_type(input)?;
    let generics = &input.generics;
    let all_params: Vec<&Ident> = generics
        .type_params()
        .map(|p| &p.ident)
        .chain(generics.const_params().map(|p| &p.ident))
        .collect();
    if let Some((param, span)) = mentioned_params(quote!(#full_type), &all_params).first() {
        return Err(syn::Error::new(
            *span,
            format!(
                "`full_type` can't mention type parameter `{param}`: it names the interface or \
                 union the variants are possible types of"
            ),
        ));
    }
    let serde = parse_serde_attrs(&input.attrs);

    if let Some(span) = serde.untagged {
        return Err(syn::Error::new(
            span,
            "a GraphQLFields enum is tagged by `__typename`: replace `untagged` with \
             `tag = \"__typename\"`",
        ));
    }
    match &serde.tag {
        None => {
            return Err(syn::Error::new_spanned(
                name,
                "a GraphQLFields enum needs `#[serde(tag = \"__typename\")]`: the selection asks \
                 for `__typename` and serde picks the variant by it (without it, serde expects \
                 externally tagged JSON and every response fails)",
            ))
        }
        Some(tag) if tag.value() != "__typename" => {
            return Err(syn::Error::new_spanned(
                tag,
                "a GraphQLFields enum is tagged by `__typename`, the key the selection asks for: \
                 use `#[serde(tag = \"__typename\")]`",
            ))
        }
        Some(_) => {}
    }
    if let Some(span) = serde.content {
        return Err(syn::Error::new(
            span,
            "a GraphQLFields enum is internally tagged (Linear puts `__typename` next to the \
             type's fields): remove `content = …`",
        ));
    }
    // Serde's `PascalCase` leaves variant names as they are; any other rule would
    // make the tags differ from the GraphQL type names they must equal.
    if let Some(rule) = &serde.rename_all {
        if rule.value() != "PascalCase" {
            return Err(syn::Error::new_spanned(
                rule,
                "`rename_all` would rename the variant tags, which must equal GraphQL type \
                 names: remove it, and name each variant after its type or add \
                 `#[serde(rename = \"<TypeName>\")]` to it",
            ));
        }
    }

    // (variant, lean type, serde tag) per tuple variant.
    let mut variants: Vec<(&Ident, &Type, String)> = Vec::new();
    let mut other: Option<&Ident> = None;
    for variant in &data.variants {
        if let Some(attr) = variant.attrs.iter().find(|a| a.path().is_ident("graphql")) {
            return Err(syn::Error::new_spanned(
                attr,
                "`#[graphql(…)]` takes no keys on an enum variant: the variant's concrete type \
                 is its lean type's `full_type`",
            ));
        }
        let variant_serde = parse_serde_attrs(&variant.attrs);
        let ident = &variant.ident;
        if let Some(span) = variant_serde.untagged {
            return Err(syn::Error::new(
                span,
                format!(
                    "variant `{ident}` can't be `untagged`: serde picks the variant by \
                     `__typename`: {ENUM_SHAPES}"
                ),
            ));
        }
        if let Some(skip) = &variant_serde.skip {
            return Err(syn::Error::new_spanned(
                skip,
                format!(
                    "variant `{ident}` can't be `{}`: drop the variant instead (its type then \
                     goes to the `#[serde(other)]` variant): {ENUM_SHAPES}",
                    quote!(#skip)
                ),
            ));
        }
        match &variant.fields {
            Fields::Unit => {
                if !variant_serde.other {
                    return Err(syn::Error::new_spanned(
                        variant,
                        format!(
                            "unit variant `{ident}` needs `#[serde(other)]` (it gets the types \
                             the enum doesn't list): {ENUM_SHAPES}"
                        ),
                    ));
                }
                if let Some(first) = other {
                    return Err(syn::Error::new_spanned(
                        variant,
                        format!(
                            "`{first}` is already the `#[serde(other)]` variant: {ENUM_SHAPES}"
                        ),
                    ));
                }
                other = Some(ident);
            }
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                let field = &fields.unnamed[0];
                if let Some(attr) = field
                    .attrs
                    .iter()
                    .find(|a| a.path().is_ident("graphql") || a.path().is_ident("serde"))
                {
                    return Err(syn::Error::new_spanned(
                        attr,
                        format!(
                            "variant `{ident}`'s field takes no `#[graphql(…)]` or `#[serde(…)]`: \
                             the lean type it holds says what to select and how to read it"
                        ),
                    ));
                }
                if variant_serde.other {
                    return Err(syn::Error::new_spanned(
                        variant,
                        format!("`#[serde(other)]` goes on a unit variant: {ENUM_SHAPES}"),
                    ));
                }
                let rust_name = ident.to_string();
                let tag = variant_serde
                    .deserialize_name
                    .unwrap_or_else(|| rust_name.strip_prefix("r#").unwrap_or(&rust_name).into());
                if let Some((first, _, _)) = variants.iter().find(|(_, _, t)| *t == tag) {
                    return Err(syn::Error::new_spanned(
                        variant,
                        format!("`{first}` already has tag `{tag}`: one variant per concrete type"),
                    ));
                }
                variants.push((ident, &field.ty, tag));
            }
            Fields::Unnamed(_) => {
                return Err(syn::Error::new_spanned(
                    variant,
                    format!("variant `{ident}` holds more than one type: {ENUM_SHAPES}"),
                ));
            }
            Fields::Named(_) => {
                return Err(syn::Error::new_spanned(
                    variant,
                    format!("struct variant `{ident}` isn't supported: {ENUM_SHAPES}"),
                ));
            }
        }
    }

    // Type parameters a variant's lean type mentions: bounded by `GraphQLFields` in
    // the impl, and pinned to a full type by the user (the possible-type check and
    // the fragment's name need it). The tag and `__typename` checks of a variant
    // that mentions any parameter (type, const or lifetime) can't run in a `const _`
    // item (no generics there): they're an associated const the selection
    // evaluates, so a mismatch is a compile error where the enum is used.
    let type_params: Vec<&Ident> = generics.type_params().map(|p| &p.ident).collect();
    let mut variant_params: Vec<&Ident> = Vec::new();
    // Per variant: whether its lean type mentions a parameter, and the pinned full
    // type when the lean type is a bare parameter (`V(I)`): then the tag is checked
    // against that type right away, in the `const _` item.
    let mut generic_variant = Vec::new();
    let mut pinned_full: Vec<Option<Type>> = Vec::new();
    let const_params: Vec<&Ident> = generics.const_params().map(|p| &p.ident).collect();
    let lifetimes: Vec<&Ident> = generics.lifetimes().map(|l| &l.lifetime.ident).collect();
    for (ident, ty, _) in &variants {
        let mentioned = mentioned_params(quote!(#ty), &type_params);
        // A const parameter or a lifetime doesn't need a pin, but its checks still
        // can't run in the non-generic `const _` item.
        let generic = !mentioned.is_empty()
            || !mentioned_params(quote!(#ty), &const_params).is_empty()
            || mentions_lifetime(quote!(#ty), &lifetimes);
        let mut bare = None;
        for (param, _) in &mentioned {
            let pinned = require_pinned(generics, param, &format!("variant `{ident}`"))?;
            if matches!(peel(ty), Type::Path(tp) if tp.qself.is_none() && tp.path.is_ident(*param))
            {
                bare = Some(pinned);
            }
            if !variant_params.contains(param) {
                variant_params.push(param);
            }
        }
        generic_variant.push(generic);
        pinned_full.push(bare);
    }
    let bounded = with_graphql_bounds(generics, &variant_params);
    let (impl_generics, ty_generics, where_clause) = bounded.split_for_impl();
    let fn_where = where_without_self(where_clause, quote!(#name #ty_generics));

    let tys: Vec<&Type> = variants.iter().map(|(_, ty, _)| *ty).collect();
    // One expression is both the possible-type check (a compile error when the lean
    // type's full type isn't one) and the name to write after `... on`.
    let type_names: Vec<proc_macro2::TokenStream> = tys
        .iter()
        .map(|ty| {
            quote_spanned! {ty.span()=>
                <<#ty as ::lineark_sdk::GraphQLFields>::FullType
                    as ::lineark_sdk::field_selection::PossibleType<#full_type>>::TYPE_NAME
            }
        })
        .collect();
    let tag_checks: Vec<proc_macro2::TokenStream> = variants
        .iter()
        .zip(&type_names)
        .zip(&pinned_full)
        .map(|(((ident, ty, tag), type_name), pinned)| {
            let type_name = match pinned {
                Some(full) => quote_spanned! {ty.span()=>
                    <#full as ::lineark_sdk::field_selection::PossibleType<#full_type>>::TYPE_NAME
                },
                None => type_name.clone(),
            };
            let lean = quote!(#ty).to_string().replace(' ', "");
            let message = format!(
                "variant `{ident}` has serde tag `{tag}`, which must equal the GraphQL type name \
                 of `{lean}`'s full_type (name the variant after the type, or add \
                 #[serde(rename = \"<TypeName>\")])"
            );
            quote_spanned! {ident.span()=>
                ::lineark_sdk::field_selection::__private::assert_tag(#type_name, #tag, #message);
            }
        })
        .collect();
    // The enum's tag consumes `__typename`, so a variant's lean type can't read it.
    let typename_checks: Vec<proc_macro2::TokenStream> = variants
        .iter()
        .map(|(ident, ty, _)| {
            let message = format!(
            "variant `{ident}`: a variant's lean type can't read `__typename`, the enum's serde \
             tag consumes it; drop the `typename` field"
        );
            quote_spanned! {ty.span()=>
                ::core::assert!(!<#ty as ::lineark_sdk::GraphQLFields>::READS_TYPENAME, #message);
            }
        })
        .collect();
    let (mut const_checks, mut deferred_checks) = (Vec::new(), Vec::new());
    for (((tag, typename), generic), pinned) in tag_checks
        .into_iter()
        .zip(typename_checks)
        .zip(&generic_variant)
        .zip(&pinned_full)
    {
        if !*generic {
            const_checks.extend([tag, typename]);
        } else if pinned.is_some() {
            const_checks.push(tag);
            deferred_checks.push(typename);
        } else {
            deferred_checks.extend([tag, typename]);
        }
    }
    let (deferred_const, deferred_use) = if deferred_checks.is_empty() {
        (quote! {}, quote! {})
    } else {
        (
            quote! {
                impl #impl_generics #name #ty_generics #where_clause {
                    #[doc(hidden)]
                    const __LINEARK_VARIANT_CHECKS: () = {
                        #(#deferred_checks)*
                    };
                }
            },
            quote! { let () = Self::__LINEARK_VARIANT_CHECKS; },
        )
    };
    // `__typename` always names a concrete type: an interface variant never matches.
    let object_checks = tys.iter().map(|ty| {
        quote_spanned! {ty.span()=>
            __object::<<#ty as ::lineark_sdk::GraphQLFields>::FullType>();
        }
    });

    Ok(quote! {
        impl #impl_generics ::lineark_sdk::GraphQLFields for #name #ty_generics #where_clause {
            type FullType = #full_type;
            const READS_TYPENAME: bool = true;

            fn selection() -> ::std::string::String {
                #deferred_use
                let mut __parts: ::std::vec::Vec<::std::string::String> =
                    ::std::vec![::std::string::ToString::to_string("__typename")];
                #(
                    // A lean type with no fields: no fragment (`{ }` isn't GraphQL);
                    // the node still deserializes into it from its tag alone.
                    let __inner = <#tys as ::lineark_sdk::GraphQLFields>::selection();
                    if !__inner.is_empty() {
                        __parts.push(::std::format!("... on {} {{ {} }}", #type_names, __inner));
                    }
                )*
                __parts.join(" ")
            }

            fn arguments() -> ::std::vec::Vec<::lineark_sdk::field_selection::Argument> {
                #[allow(unused_mut)]
                let mut __args = ::std::vec::Vec::new();
                #(
                    ::core::iter::Extend::extend(
                        &mut __args,
                        <#tys as ::lineark_sdk::GraphQLFields>::arguments(),
                    );
                )*
                __args
            }
        }

        #deferred_const

        const _: () = {
            #(#const_checks)*
            #[allow(dead_code)]
            fn __object<T: ::lineark_sdk::field_selection::ObjectType + ?::core::marker::Sized>() {}
            #[allow(dead_code)]
            fn __objects #impl_generics () #fn_where {
                #(#object_checks)*
            }
        };
    })
}

/// An enum's `#[graphql(full_type = Path)]`: required, and the only key.
fn parse_enum_full_type(input: &DeriveInput) -> syn::Result<syn::Path> {
    let mut full_type: Option<syn::Path> = None;
    for attr in &input.attrs {
        if !attr.path().is_ident("graphql") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("full_type") {
                return Err(meta.error(
                    "a GraphQLFields enum takes only `#[graphql(full_type = …)]`, the interface \
                     or union its variants are possible types of",
                ));
            }
            if full_type.is_some() {
                return Err(meta.error("`full_type` is repeated on this enum: give it once"));
            }
            full_type = Some(meta.value()?.parse()?);
            Ok(())
        })?;
    }
    full_type.ok_or_else(|| {
        syn::Error::new_spanned(
            &input.ident,
            "a GraphQLFields enum needs `#[graphql(full_type = …)]`: the interface or union its \
             variants are possible types of",
        )
    })
}

/// The keys `#[graphql(…)]` takes on a struct, with how each is written (for
/// error messages). Anything else is a compile error.
const STRUCT_KEYS: &[(&str, &str)] = &[
    ("full_type", "`full_type = …`"),
    ("transparent", "`transparent`"),
];

/// The keys `#[graphql(…)]` takes on a struct's field, with how each is written.
/// Anything else is a compile error.
const FIELD_KEYS: &[(&str, &str)] = &[
    ("nested", "`nested`"),
    ("args", "`args(…)`"),
    ("on", "`on = …`"),
    ("typename", "`typename`"),
    ("field", "`field = \"…\"`"),
];

/// The error for a key `level` (`"struct"`, `"field"`) doesn't take, listing the
/// ones it does.
fn unknown_key(
    meta: &syn::meta::ParseNestedMeta,
    level: &str,
    allowed: &[(&str, &str)],
) -> syn::Error {
    let path = &meta.path;
    let expected: Vec<&str> = allowed.iter().map(|(_, form)| *form).collect();
    meta.error(format!(
        "unknown `#[graphql(…)]` key `{}` on a {level}: expected {}",
        quote!(#path).to_string().replace(' ', ""),
        expected.join(", ")
    ))
}

/// The error for a flag key (`nested`, `typename`) written with a value.
fn reject_value(meta: &syn::meta::ParseNestedMeta, key: &str) -> syn::Result<()> {
    if meta.input.peek(syn::Token![=]) || meta.input.peek(syn::token::Paren) {
        return Err(meta.error(format!("`{key}` takes no value: write `#[graphql({key})]`")));
    }
    Ok(())
}

/// The key `meta` names, if it is one of `allowed`.
fn known_key<'a>(
    meta: &syn::meta::ParseNestedMeta,
    allowed: &[(&'a str, &str)],
) -> Option<&'a str> {
    let ident = meta.path.get_ident()?;
    allowed.iter().map(|(key, _)| *key).find(|key| ident == key)
}

/// What `#[graphql(…)]` says about a struct.
#[derive(Default)]
struct StructAttrs {
    /// `full_type = Path`.
    full_type: Option<syn::Path>,
    /// `transparent`: the span of `transparent`.
    transparent: Option<Span>,
}

/// A struct's `#[graphql(full_type = Path, transparent)]`.
fn parse_struct_attrs(attrs: &[syn::Attribute]) -> syn::Result<StructAttrs> {
    let mut out = StructAttrs::default();
    for attr in attrs {
        if !attr.path().is_ident("graphql") {
            continue;
        }
        attr.parse_nested_meta(|meta| match known_key(&meta, STRUCT_KEYS) {
            Some("full_type") => {
                if out.full_type.is_some() {
                    return Err(meta.error("`full_type` is repeated on this struct: give it once"));
                }
                out.full_type = Some(meta.value()?.parse()?);
                Ok(())
            }
            Some("transparent") => {
                if out.transparent.is_some() {
                    return Err(
                        meta.error("`transparent` is repeated on this struct: give it once")
                    );
                }
                reject_value(&meta, "transparent")?;
                out.transparent = Some(meta.path.span());
                Ok(())
            }
            _ => Err(unknown_key(&meta, "struct", STRUCT_KEYS)),
        })?;
    }
    Ok(out)
}

/// Parse a field's `#[graphql(nested, args(name = value, …), on = X, typename,
/// field = "name")]`.
/// An unknown, repeated or malformed key is an error at its tokens.
fn parse_field_attrs(field: &syn::Field) -> syn::Result<FieldAttrs> {
    let mut attrs = FieldAttrs::default();
    for attr in &field.attrs {
        if !attr.path().is_ident("graphql") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            let Some(key) = known_key(&meta, FIELD_KEYS) else {
                return Err(unknown_key(&meta, "field", FIELD_KEYS));
            };
            let repeated = || {
                let hint = if key == "on" {
                    "one `on` per field; for several possible types use separate fields"
                } else {
                    "give it once"
                };
                Err(meta.error(format!("`{key}` is repeated on this field: {hint}")))
            };
            match key {
                "nested" => {
                    if attrs.nested {
                        return repeated();
                    }
                    reject_value(&meta, key)?;
                    attrs.nested = true;
                }
                "typename" => {
                    if attrs.typename.is_some() {
                        return repeated();
                    }
                    reject_value(&meta, key)?;
                    attrs.typename = Some(meta.path.span());
                }
                "on" => {
                    if attrs.on.is_some() {
                        return repeated();
                    }
                    if !meta.input.peek(syn::Token![=]) {
                        return Err(meta.error("expected `on = <possible type>`"));
                    }
                    attrs.on = Some(meta.value()?.parse::<syn::Path>()?);
                }
                "args" => {
                    if attrs.args.is_some() {
                        return repeated();
                    }
                    if !meta.input.peek(syn::token::Paren) {
                        return Err(meta.error("expected `args(name = value, …)`"));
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
                }
                "field" => {
                    if attrs.field.is_some() {
                        return repeated();
                    }
                    if !meta.input.peek(syn::Token![=]) {
                        return Err(meta.error("expected `field = \"<schema field name>\"`"));
                    }
                    attrs.field = Some(parse_field_name(meta.value()?)?);
                }
                _ => unreachable!("every key of FIELD_KEYS is handled"),
            }
            Ok(())
        })?;
    }
    Ok(attrs)
}

/// Skip a `serde` key the derive doesn't read: `key`, `key = value` or `key(…)`.
fn skip_meta(meta: &syn::meta::ParseNestedMeta) -> syn::Result<()> {
    if meta.input.peek(syn::Token![=]) {
        let _: Expr = meta.value()?.parse()?;
    } else if meta.input.peek(syn::token::Paren) {
        let _content;
        syn::parenthesized!(_content in meta.input);
    }
    Ok(())
}

/// Read `default`, the deserialize name, and the enum keys (`tag`, `content`,
/// `untagged`, `rename_all`, `other`) from `#[serde(…)]` attributes. Malformed ones
/// are left to serde's derive to report.
fn parse_serde_attrs(attrs: &[syn::Attribute]) -> SerdeAttrs {
    let mut out = SerdeAttrs::default();
    for attr in attrs {
        if !attr.path().is_ident("serde") {
            continue;
        }
        // A malformed `serde` key is serde's derive's to report, not ours: stop
        // reading this attribute and keep what was read.
        let _: syn::Result<()> = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("default") {
                out.default = true;
                if meta.input.peek(syn::Token![=]) {
                    let _: syn::LitStr = meta.value()?.parse()?;
                }
            } else if meta.path.is_ident("rename") {
                if let Some(lit) = deserialize_value(&meta)? {
                    out.deserialize_name = Some(lit.value());
                }
            } else if meta.path.is_ident("rename_all") {
                if let Some(lit) = deserialize_value(&meta)? {
                    out.rename_all = Some(lit);
                }
            } else if meta.path.is_ident("tag") {
                out.tag = Some(meta.value()?.parse()?);
            } else if meta.path.is_ident("content") {
                out.content = Some(meta.path.span());
                skip_meta(&meta)?;
            } else if meta.path.is_ident("untagged") {
                out.untagged = Some(meta.path.span());
            } else if meta.path.is_ident("other") {
                out.other = true;
            } else if meta.path.is_ident("transparent") {
                out.transparent = true;
            } else if meta.path.is_ident("skip") || meta.path.is_ident("skip_deserializing") {
                out.skip = Some(meta.path.clone());
            } else {
                skip_meta(&meta)?;
            }
            Ok(())
        });
    }
    out
}

/// The deserialize side of `key = "x"` or `key(serialize = "…", deserialize = "x")`.
fn deserialize_value(meta: &syn::meta::ParseNestedMeta) -> syn::Result<Option<syn::LitStr>> {
    if meta.input.peek(syn::Token![=]) {
        return Ok(Some(meta.value()?.parse()?));
    }
    let mut out = None;
    meta.parse_nested_meta(|inner| {
        if inner.path.is_ident("deserialize") {
            out = Some(inner.value()?.parse()?);
        } else {
            skip_meta(&inner)?;
        }
        Ok(())
    })?;
    Ok(out)
}

/// Whether `ty` is spelled `Option<…>` (any path ending in `Option`).
fn is_option(ty: &Type) -> bool {
    matches!(peel(ty), Type::Path(p) if p.qself.is_none()
        && p.path.segments.last().is_some_and(|s| s.ident == "Option"))
}

/// `ty` without the invisible groups a `macro_rules!` `$t:ty` fragment wraps it in,
/// and without parentheses: `(Option<Row>)` → `Option<Row>`.
fn peel(ty: &Type) -> &Type {
    match ty {
        Type::Group(group) => peel(&group.elem),
        Type::Paren(paren) => peel(&paren.elem),
        _ => ty,
    }
}

/// `<key>_<hash>`, `key` being the field's response key (two aliases of one field
/// get two names): FNV-1a 32 over the struct, its full type, the `on` type (if any:
/// the same field in two fragments gets two names), the schema field name and the
/// `args(…)` tokens. `scoped_prefix` folds the module path in at runtime (a proc
/// macro can't see it).
fn variable_prefix(
    owner: &Ident,
    full_type: &syn::Path,
    on: Option<&syn::Path>,
    key: &str,
    schema_name: &str,
    args: &[(Ident, Expr)],
) -> String {
    let args_tokens: Vec<String> = args
        .iter()
        .map(|(name, value)| quote!(#name = #value).to_string())
        .collect();
    let prefix_key = key;
    let mut hashed = format!(
        "{}\0{}\0{}\0{}",
        owner,
        quote!(#full_type),
        schema_name,
        args_tokens.join(",")
    );
    // Appended only with `on`, so plain fields keep their names.
    if let Some(on) = on {
        hashed.push_str(&format!("\0on {}", quote!(#on)));
    }
    format!("{prefix_key}_{:08x}", fnv1a32(hashed.as_bytes()))
}

/// Record `key` as `field`'s response key: an error at `field` if another field
/// already has it (GraphQL merges two selections under one key only when they're
/// identical, and serde reads one key into one field).
fn claim_key<'a>(
    keys: &mut Vec<(String, &'a Ident)>,
    key: &str,
    field: &'a Ident,
) -> syn::Result<()> {
    if let Some((_, first)) = keys.iter().find(|(k, _)| k == key) {
        return Err(syn::Error::new_spanned(
            field,
            format!(
                "response key `{key}` is already field `{first}`'s: each field needs its own \
                 key (its camelCase name); rename this field, and select the schema field with \
                 `#[graphql(field = \"…\")]`"
            ),
        ));
    }
    keys.push((key.to_string(), field));
    Ok(())
}

/// `field` as serde's `rename_all = "camelCase"` names it: drop each `_` and
/// uppercase the letter after it, then lowercase the first letter; other letters
/// are kept (`subscribed_to_dpa` → `subscribedToDpa`, `subscribedToDPA` stays).
fn serde_camel_case(field: &str) -> String {
    let mut pascal = String::with_capacity(field.len());
    let mut capitalize = true;
    for ch in field.chars() {
        if ch == '_' {
            capitalize = true;
        } else if capitalize {
            pascal.push(ch.to_ascii_uppercase());
            capitalize = false;
        } else {
            pascal.push(ch);
        }
    }
    let mut chars = pascal.chars();
    match chars.next() {
        Some(first) => first.to_ascii_lowercase().to_string() + chars.as_str(),
        None => pascal,
    }
}

/// Whether `name` is a GraphQL name a lean type may select or alias:
/// `[_A-Za-z][_0-9A-Za-z]*`, not starting with `__` (reserved for introspection).
fn is_graphql_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
        && !name.starts_with("__")
}

/// `field = "<schema field name>"`'s value: a string literal holding a GraphQL name.
fn parse_field_name(input: syn::parse::ParseStream) -> syn::Result<syn::LitStr> {
    let value: Expr = input.parse()?;
    let Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(lit),
        ..
    }) = &value
    else {
        return Err(syn::Error::new_spanned(
            &value,
            format!(
                "`field` takes the schema field's name as a string: `field = \"{}\"`",
                quote!(#value).to_string().replace(' ', "")
            ),
        ));
    };
    if lit.value() == "__typename" {
        return Err(syn::Error::new_spanned(
            lit,
            "select `__typename` with `#[graphql(typename)]`",
        ));
    }
    if lit.value() == "typename" {
        return Err(syn::Error::new_spanned(
            lit,
            "no Linear type has a field `typename` (generated types' `typename` is \
             `__typename`): select `__typename` with `#[graphql(typename)]`",
        ));
    }
    if !is_graphql_name(&lit.value()) {
        return Err(syn::Error::new_spanned(
            lit,
            format!(
                "`{}` isn't a GraphQL field name (`[_A-Za-z][_0-9A-Za-z]*`, not starting with \
                 `__`): write the field as the schema does, e.g. `field = \"children\"`",
                lit.value()
            ),
        ));
    }
    Ok(lit.clone())
}

/// Rust keywords: a schema field with one of these names is a raw identifier on
/// the generated struct (`r#type`). Codegen's list (`parser::RUST_KEYWORDS`).
const RUST_KEYWORDS: &[&str] = &[
    "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for",
    "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return",
    "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where",
    "while", "async", "await", "dyn", "abstract", "become", "box", "do", "final", "macro",
    "override", "priv", "typeof", "unsized", "virtual", "yield", "try",
];

/// The name codegen gives schema field `name` on a generated struct: snake_case,
/// `r#` before a Rust keyword (codegen's `to_snake_case` + `parser::safe_ident`).
fn field_accessor_name(name: &str) -> String {
    let snake = name.to_snake_case();
    if RUST_KEYWORDS.contains(&snake.as_str()) {
        format!("r#{snake}")
    } else {
        snake
    }
}

/// [`field_accessor_name`] as an identifier at `span`: an error there for a name
/// no generated struct can have (`self`, `crate`, … can't be raw identifiers).
fn field_accessor(name: &str, span: Span) -> syn::Result<Ident> {
    let accessor = field_accessor_name(name);
    let ident = match accessor.strip_prefix("r#") {
        Some(raw) if !["self", "Self", "super", "crate"].contains(&raw) => {
            Some(Ident::new_raw(raw, span))
        }
        Some(_) => None,
        None => syn::parse_str::<Ident>(&accessor)
            .ok()
            .map(|i| Ident::new(&i.to_string(), span)),
    };
    ident.ok_or_else(|| {
        syn::Error::new(
            span,
            format!("schema field `{name}` has no Rust field `{accessor}` on a generated type"),
        )
    })
}

fn fnv1a32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for b in bytes {
        hash ^= u32::from(*b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// The type a wrapper the derive sees through holds: `T` in `Option<T>`, `Vec<T>`
/// or `Box<T>`, recognised by the last segment of the path as written
/// (`std::option::Option<T>` too, a type alias of one not), through macro groups
/// and parentheses. `None` for anything else.
fn wrapper_inner(ty: &Type) -> Option<&Type> {
    let Type::Path(type_path) = peel(ty) else {
        return None;
    };
    if type_path.qself.is_some() {
        return None;
    }
    let segment = type_path.path.segments.last()?;
    if !["Option", "Vec", "Box"].iter().any(|w| segment.ident == w) {
        return None;
    }
    match &segment.arguments {
        syn::PathArguments::AngleBracketed(args) => match args.args.first() {
            Some(syn::GenericArgument::Type(inner)) => Some(inner),
            _ => None,
        },
        _ => None,
    }
}

/// Unwrap wrapper types to get the "leaf" type for nested selections.
/// `Option<Box<Foo>>` → `Foo`, `Vec<Bar>` → `Bar`, `Option<Vec<Baz>>` → `Baz`, etc.
fn unwrap_type(ty: &Type) -> &Type {
    match wrapper_inner(ty) {
        Some(inner) => unwrap_type(inner),
        None => peel(ty),
    }
}

/// Whether `ty` (seen through groups and parentheses) is spelled `Box<…>`.
fn is_box(ty: &Type) -> bool {
    matches!(peel(ty), Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Box"))
}

/// A nested field's type with its leaf replaced by the leaf's full type, `Option`
/// and `Vec` kept as written and `Box` dropped: `Option<Vec<LabelRow>>` →
/// `Option<Vec<<LabelRow as ::lineark_sdk::GraphQLFields>::FullType>>`,
/// `Option<Box<UserRef>>` → `Option<<UserRef as …>::FullType>`. The derive checks
/// it against the full type's field with `FieldCompatible`, so the nested struct
/// must have the schema type of the field. `Box` changes neither the JSON nor the
/// selection, and codegen boxes a field only to break a type cycle, so a lean type
/// may box a field or not whatever the schema type does (`FieldCompatible` matches
/// `Option<T>` against both `Option<T>` and `Option<Box<T>>`).
fn rebuild_with_full_type(ty: &Type) -> Type {
    let Some(inner) = wrapper_inner(ty) else {
        let leaf = peel(ty);
        return syn::parse_quote_spanned! {leaf.span()=>
            <#leaf as ::lineark_sdk::GraphQLFields>::FullType
        };
    };
    if is_box(ty) {
        return rebuild_with_full_type(inner);
    }
    let mut out = peel(ty).clone();
    if let Type::Path(type_path) = &mut out {
        if let Some(segment) = type_path.path.segments.last_mut() {
            if let syn::PathArguments::AngleBracketed(args) = &mut segment.arguments {
                if let Some(syn::GenericArgument::Type(inner)) = args.args.first_mut() {
                    *inner = rebuild_with_full_type(inner);
                }
            }
        }
    }
    out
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
        let p = variable_prefix(&owner, &full, None, "labels", "labels", &a);
        assert!(
            p.starts_with("labels_") && p.len() == "labels_".len() + 8,
            "{p}"
        );
        assert_eq!(
            p,
            variable_prefix(&owner, &full, None, "labels", "labels", &a)
        );
        assert_ne!(
            p,
            variable_prefix(&owner, &full, None, "labels", "labels", &b)
        );
        assert_ne!(
            p,
            variable_prefix(&other, &full, None, "labels", "labels", &a)
        );
    }

    #[test]
    fn prefix_depends_on_fragment_type() {
        let owner: Ident = syn::parse_quote!(MentionRow);
        let full: syn::Path = syn::parse_quote!(Notification);
        let issue: syn::Path = syn::parse_quote!(IssueNotification);
        let project: syn::Path = syn::parse_quote!(ProjectNotification);
        let a: Vec<(Ident, Expr)> = vec![(syn::parse_quote!(first), syn::parse_quote!(5))];
        let plain = variable_prefix(&owner, &full, None, "subscriptions", "subscriptions", &a);
        let on_issue = variable_prefix(
            &owner,
            &full,
            Some(&issue),
            "subscriptions",
            "subscriptions",
            &a,
        );
        let on_project = variable_prefix(
            &owner,
            &full,
            Some(&project),
            "subscriptions",
            "subscriptions",
            &a,
        );
        assert_ne!(on_issue, on_project);
        assert_ne!(on_issue, plain);
    }

    #[test]
    fn prefix_names_the_response_key_and_hashes_the_schema_field() {
        let owner: Ident = syn::parse_quote!(IssueChildren);
        let full: syn::Path = syn::parse_quote!(Issue);
        let a: Vec<(Ident, Expr)> = vec![(syn::parse_quote!(first), syn::parse_quote!(5))];
        let open = variable_prefix(&owner, &full, None, "openChildren", "children", &a);
        let done = variable_prefix(&owner, &full, None, "doneChildren", "children", &a);
        let plain = variable_prefix(&owner, &full, None, "children", "children", &a);
        assert!(open.starts_with("openChildren_"), "{open}");
        assert!(done.starts_with("doneChildren_"), "{done}");
        // The hash is the schema field's, whatever the key.
        assert_eq!(
            open.rsplit_once('_').unwrap().1,
            plain.rsplit_once('_').unwrap().1
        );
        let other = variable_prefix(&owner, &full, None, "openChildren", "comments", &a);
        assert_ne!(open, other);
    }

    // Codegen's `parser::safe_ident` cases (after `to_snake_case`, as codegen names
    // a generated struct's fields).
    #[test]
    fn field_accessor_follows_codegen() {
        assert_eq!(field_accessor_name("type"), "r#type");
        assert_eq!(field_accessor_name("match"), "r#match");
        assert_eq!(field_accessor_name("async"), "r#async");
        assert_eq!(field_accessor_name("self"), "r#self");
        assert_eq!(field_accessor_name("name"), "name");
        assert_eq!(field_accessor_name("id"), "id");
        assert_eq!(field_accessor_name("user_name"), "user_name");
        assert_eq!(field_accessor_name("issueCount"), "issue_count");
        assert_eq!(field_accessor_name("assignedIssues"), "assigned_issues");
        let span = Span::call_site();
        assert_eq!(field_accessor("type", span).unwrap().to_string(), "r#type");
        assert_eq!(
            field_accessor("children", span).unwrap().to_string(),
            "children"
        );
        // `r#self` isn't an identifier: no generated type has it.
        assert!(field_accessor("self", span).is_err());
        assert!(field_accessor("crate", span).is_err());
    }

    #[test]
    fn response_key_is_serde_camel_case() {
        for (field, key) in [
            ("issue_count", "issueCount"),
            ("type", "type"),
            ("id", "id"),
            ("subscribed_to_dpa", "subscribedToDpa"),
            ("subscribedToDPA", "subscribedToDPA"),
            ("url_v2", "urlV2"),
            ("issue_2fa", "issue2fa"),
            ("_private", "private"),
        ] {
            assert_eq!(serde_camel_case(field), key, "{field}");
        }
    }

    #[test]
    fn graphql_names() {
        for ok in ["children", "_x", "issueCount", "a1"] {
            assert!(is_graphql_name(ok), "{ok}");
        }
        for bad in ["", "1a", "foo-bar", "__typename", "__schema", "café"] {
            assert!(!is_graphql_name(bad), "{bad}");
        }
    }

    #[test]
    fn field_key_is_parsed_and_checked() {
        let field: syn::Field =
            syn::parse_quote! { #[graphql(field = "type")] kind: Option<String> };
        let attrs = parse_field_attrs(&field).unwrap();
        assert_eq!(attrs.field.map(|f| f.value()).as_deref(), Some("type"));
        let cases: Vec<(syn::Field, &str)> = vec![
            (
                syn::parse_quote! { #[graphql(field = children)] a: Option<String> },
                "`field` takes the schema field's name as a string: `field = \"children\"`",
            ),
            (
                syn::parse_quote! { #[graphql(field = 3)] a: Option<String> },
                "`field` takes the schema field's name as a string",
            ),
            (
                syn::parse_quote! { #[graphql(field)] a: Option<String> },
                "expected `field = \"<schema field name>\"`",
            ),
            (
                syn::parse_quote! { #[graphql(field = "foo-bar")] a: Option<String> },
                "`foo-bar` isn't a GraphQL field name",
            ),
            (
                syn::parse_quote! { #[graphql(field = "__typename")] a: Option<String> },
                "select `__typename` with `#[graphql(typename)]`",
            ),
            (
                syn::parse_quote! { #[graphql(field = "typename")] a: Option<String> },
                "no Linear type has a field `typename`",
            ),
            (
                syn::parse_quote! { #[graphql(field = "a", field = "b")] a: Option<String> },
                "`field` is repeated on this field",
            ),
        ];
        for (field, expected) in cases {
            let err = parse_field_attrs(&field).err().expect(expected);
            assert!(
                err.to_string().contains(expected),
                "{expected:?} not in {err}"
            );
        }
    }

    #[test]
    fn response_keys_are_unique_and_agree_with_serde() {
        let cases: Vec<(DeriveInput, &str)> = vec![
            (
                syn::parse_quote! {
                    struct S { foo_bar: Option<String>, #[allow(non_snake_case)] fooBar: Option<String> }
                },
                "response key `fooBar` is already field `foo_bar`'s",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    struct S {
                        title: Option<String>,
                        #[graphql(on = IssueNotification, field = "issue")]
                        title_: Option<String>,
                    }
                },
                "response key `title` is already field `title`'s",
            ),
            (
                syn::parse_quote! {
                    struct S {
                        #[graphql(typename)]
                        #[serde(rename = "__typename")]
                        a: String,
                        #[graphql(typename)]
                        #[serde(rename = "__typename")]
                        b: String,
                    }
                },
                "response key `__typename` is already field `a`'s",
            ),
            (
                syn::parse_quote! {
                    struct S { #[graphql(field = "type")] #[serde(rename = "type")] kind: Option<String> }
                },
                "serde reads field `kind` from `type`, but the selection's response key is `kind`",
            ),
            (
                syn::parse_quote! {
                    struct S { #[graphql(typename, field = "x")] #[serde(rename = "__typename")] a: String }
                },
                "can't be combined with `nested`, `args(…)`, `on = …` or `field = …`",
            ),
            (
                syn::parse_quote! {
                    struct S { typename: Option<String> }
                },
                "add `#[graphql(typename)]`",
            ),
        ];
        for (input, expected) in cases {
            let err = expand_error(input);
            assert!(err.contains(expected), "{expected:?} not in {err:?}");
        }
        // A serde rename equal to the key is fine.
        let ok: DeriveInput = syn::parse_quote! {
            struct S { #[serde(rename = "issueCount")] issue_count: Option<i64> }
        };
        assert!(expand(&ok).is_ok());
    }

    // Without `full_type` nothing is checked, so no accessor is needed: `self_`
    // has none (`r#self` isn't an identifier) and still derives.
    #[test]
    fn unchecked_fields_need_no_accessor() {
        let input: DeriveInput = syn::parse_quote! {
            struct S { self_: Option<String>, crate_: Option<String>, super_: Option<String> }
        };
        assert!(expand(&input).is_ok());
    }

    #[test]
    fn alias_is_emitted_only_when_key_and_field_differ() {
        let input: DeriveInput = syn::parse_quote! {
            struct S {
                #[graphql(field = "type")]
                kind: Option<String>,
                #[graphql(field = "title")]
                title: Option<String>,
            }
        };
        let out = expand(&input).unwrap().to_string();
        assert!(out.contains("\"kind: type\""), "{out}");
        assert!(out.contains("\"title\""), "{out}");
        assert!(!out.contains("title: title"), "{out}");
    }

    #[test]
    fn unknown_and_malformed_field_keys_are_errors() {
        let cases: Vec<(syn::Field, &str)> = vec![
            (
                syn::parse_quote! { #[graphql(nestd)] a: Option<String> },
                "unknown `#[graphql(…)]` key `nestd` on a field: expected `nested`, `args(…)`, \
                 `on = …`, `typename`, `field = \"…\"`",
            ),
            (
                syn::parse_quote! { #[graphql(full_type = Issue)] a: Option<String> },
                "unknown `#[graphql(…)]` key `full_type` on a field",
            ),
            (
                syn::parse_quote! { #[graphql(nested, a::b)] a: Option<String> },
                "unknown `#[graphql(…)]` key `a::b` on a field",
            ),
            (
                syn::parse_quote! { #[graphql(nested = true)] a: Option<String> },
                "`nested` takes no value",
            ),
            (
                syn::parse_quote! { #[graphql(typename(x))] a: Option<String> },
                "`typename` takes no value",
            ),
            (
                syn::parse_quote! { #[graphql(on)] a: Option<String> },
                "expected `on = <possible type>`",
            ),
            (
                syn::parse_quote! { #[graphql(on = "Issue")] a: Option<String> },
                "expected identifier",
            ),
            (
                syn::parse_quote! { #[graphql(args = 3)] a: Option<String> },
                "expected `args(name = value, …)`",
            ),
            (
                syn::parse_quote! { #[graphql(args(first))] a: Option<String> },
                "expected `=`",
            ),
        ];
        for (field, expected) in cases {
            let err = parse_field_attrs(&field).err().expect(expected);
            assert!(
                err.to_string().contains(expected),
                "{expected:?} not in {err}"
            );
        }
    }

    #[test]
    fn unknown_and_malformed_struct_keys_are_errors() {
        let cases: Vec<(DeriveInput, &str)> = vec![
            (
                syn::parse_quote! { #[graphql(full_typ = Issue)] struct S { a: Option<String> } },
                "unknown `#[graphql(…)]` key `full_typ` on a struct: expected `full_type = …`",
            ),
            (
                syn::parse_quote! { #[graphql(nested)] struct S { a: Option<String> } },
                "unknown `#[graphql(…)]` key `nested` on a struct",
            ),
            (
                syn::parse_quote! { #[graphql(full_type)] struct S { a: Option<String> } },
                "expected `=`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Issue)]
                    #[graphql(full_type = Team)]
                    struct S { a: Option<String> }
                },
                "`full_type` is repeated on this struct",
            ),
        ];
        for (input, expected) in cases {
            let err = expand_error(input);
            assert!(err.contains(expected), "{expected:?} not in {err:?}");
        }
    }

    #[test]
    fn generics_are_checked() {
        let cases: Vec<(DeriveInput, &str)> = vec![
            (
                syn::parse_quote! {
                    #[graphql(full_type = Issue)]
                    struct S<C: GraphQLFields> { #[graphql(nested)] comments: Connection<C> }
                },
                "type parameter `C` is used in nested field `comments`; pin its schema type: \
                 `C: GraphQLFields<FullType = …>`",
            ),
            (
                // A bound on another parameter doesn't pin this one.
                syn::parse_quote! {
                    #[graphql(full_type = Issue)]
                    struct S<C, D> where D: GraphQLFields<FullType = Comment> {
                        #[graphql(nested)] parent: Option<Box<Wrap<C>>>
                    }
                },
                "type parameter `C` is used in nested field `parent`",
            ),
            (
                // Without `full_type` too: `Connection<C>` needs `C`'s full type.
                syn::parse_quote! {
                    struct S<C> { #[graphql(nested)] comments: Connection<C> }
                },
                "type parameter `C` is used in nested field `comments`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Wrap<T>)]
                    struct S<T> { id: Option<String> }
                },
                "`full_type` can't mention type parameter `T`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Page<N>)]
                    struct S<const N: usize> { id: Option<String> }
                },
                "`full_type` can't mention type parameter `N`",
            ),
        ];
        for (input, expected) in cases {
            let err = expand_error(input);
            assert!(err.contains(expected), "{expected:?} not in {err:?}");
        }
        for input in [
            // Pinned inline, in the where clause, or not needed without `full_type`.
            syn::parse_quote! {
                #[graphql(full_type = Issue)]
                struct S<'a, C: GraphQLFields<FullType = Comment>, const N: i64> {
                    #[graphql(nested, args(first = N))] comments: Connection<C>,
                    title: Option<std::borrow::Cow<'a, str>>,
                }
            },
            syn::parse_quote! {
                #[graphql(full_type = Issue)]
                struct S<C> where C: lineark_sdk::GraphQLFields<FullType = Comment> {
                    #[graphql(nested)] comments: Connection<C>
                }
            },
            syn::parse_quote! {
                struct S<C: GraphQLFields<FullType = Comment>> {
                    #[graphql(nested)] comments: Connection<C>
                }
            },
            // A path that ends in a parameter's name isn't the parameter.
            syn::parse_quote! {
                #[graphql(full_type = types::C)]
                struct S<C> { id: Option<String>, other: Option<C> }
            },
        ] {
            let input: DeriveInput = input;
            if let Err(err) = expand(&input) {
                panic!("{err}");
            }
        }
    }

    #[test]
    fn transparent_is_checked() {
        let cases: Vec<(DeriveInput, &str)> = vec![
            (
                syn::parse_quote! { #[graphql(transparent)] struct S<T>(Connection<T>, u8); },
                "needs exactly one field, the type it delegates to; `S` has 2",
            ),
            (
                syn::parse_quote! { #[graphql(transparent)] struct S; },
                "`S` has 0",
            ),
            (
                syn::parse_quote! {
                    #[graphql(transparent, full_type = IssueConnection)]
                    struct S<T>(Connection<T>);
                },
                "remove `full_type`",
            ),
            (
                syn::parse_quote! { #[graphql(transparent)] struct S<T>(#[graphql(nested)] Connection<T>); },
                "a `transparent` struct's field takes no `#[graphql(…)]`",
            ),
            (
                syn::parse_quote! { #[graphql(transparent)] struct S<T> { inner: Connection<T> } },
                "add `#[serde(transparent)]` to the struct",
            ),
            (
                syn::parse_quote! { #[graphql(transparent = true)] struct S<T>(Connection<T>); },
                "`transparent` takes no value",
            ),
            (
                syn::parse_quote! { #[graphql(transparent, transparent)] struct S<T>(Connection<T>); },
                "`transparent` is repeated on this struct",
            ),
            (
                syn::parse_quote! { #[graphql(transparent)] enum E { A(Ar) } },
                "a GraphQLFields enum takes only `#[graphql(full_type = …)]`",
            ),
            (
                syn::parse_quote! { struct S<T>(Connection<T>); },
                "or on a one-field struct with `#[graphql(transparent)]`",
            ),
        ];
        for (input, expected) in cases {
            let err = expand_error(input);
            assert!(err.contains(expected), "{expected:?} not in {err:?}");
        }
        let named: DeriveInput = syn::parse_quote! {
            #[graphql(transparent)]
            #[serde(transparent)]
            struct S<T> { inner: Connection<T> }
        };
        let out = expand(&named).unwrap().to_string().replace(' ', "");
        assert!(
            out.contains("whereConnection<T>:::lineark_sdk::GraphQLFields"),
            "{out}"
        );
        assert!(
            out.contains("typeFullType=<Connection<T>as::lineark_sdk::GraphQLFields>::FullType"),
            "{out}"
        );
    }

    #[test]
    fn nested_type_is_rebuilt_with_the_leaf_full_type() {
        let rebuilt = |ty: Type| {
            let out = rebuild_with_full_type(&ty);
            quote!(#out).to_string().replace(' ', "")
        };
        assert_eq!(
            rebuilt(syn::parse_quote!(Option<Vec<LabelRow>>)),
            "Option<Vec<<LabelRowas::lineark_sdk::GraphQLFields>::FullType>>"
        );
        assert_eq!(
            rebuilt(syn::parse_quote!(std::option::Option<Box<IssueRef>>)),
            "std::option::Option<<IssueRefas::lineark_sdk::GraphQLFields>::FullType>"
        );
        assert_eq!(
            rebuilt(syn::parse_quote!(Option<Vec<Box<LabelRow>>>)),
            "Option<Vec<<LabelRowas::lineark_sdk::GraphQLFields>::FullType>>"
        );
        assert_eq!(
            rebuilt(syn::parse_quote!(Box<UserRef>)),
            "<UserRefas::lineark_sdk::GraphQLFields>::FullType"
        );
        // A `macro_rules!` `$t:ty` arrives wrapped in an invisible group.
        let grouped = Type::Group(syn::TypeGroup {
            group_token: Default::default(),
            elem: Box::new(syn::parse_quote!(Vec<IssueRef>)),
        });
        assert_eq!(
            rebuilt(grouped.clone()),
            "Vec<<IssueRefas::lineark_sdk::GraphQLFields>::FullType>"
        );
        assert!(!is_option(&grouped));
        assert!(is_option(&syn::parse_quote!((Option<IssueRef>))));
        assert_eq!(
            rebuilt(syn::parse_quote!(Connection<LabelRow>)),
            "<Connection<LabelRow>as::lineark_sdk::GraphQLFields>::FullType"
        );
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

    /// `expand`'s error on a struct or enum, or a panic if it expands.
    fn expand_error(input: DeriveInput) -> String {
        match expand(&input) {
            Ok(_) => panic!("expected an error"),
            Err(err) => err.to_string(),
        }
    }

    #[test]
    fn enum_shapes_and_attributes_are_checked() {
        let cases: Vec<(DeriveInput, &str)> = vec![
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E { A(Ar), #[serde(other)] B, #[serde(other)] C }
                },
                "`B` is already the `#[serde(other)]` variant",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E { A(Ar, Br) }
                },
                "holds more than one type",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E { #[serde(other)] A(Ar) }
                },
                "`#[serde(other)]` goes on a unit variant",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E { #[graphql(on = IssueNotification)] A(Ar) }
                },
                "takes no keys on an enum variant",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E { IssueNotification(Ar), #[serde(rename = "IssueNotification")] B(Br) }
                },
                "`IssueNotification` already has tag `IssueNotification`",
            ),
            (
                syn::parse_quote! {
                    #[serde(tag = "__typename")]
                    enum E { A(Ar) }
                },
                "needs `#[graphql(full_type = …)]`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification, nested)]
                    #[serde(tag = "__typename")]
                    enum E { A(Ar) }
                },
                "takes only `#[graphql(full_type = …)]`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E { A(Ar) }
                },
                "`full_type` is repeated",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "kind")]
                    enum E { A(Ar) }
                },
                "use `#[serde(tag = \"__typename\")]`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename", content = "data")]
                    enum E { A(Ar) }
                },
                "remove `content = …`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(untagged)]
                    enum E { A(Ar) }
                },
                "replace `untagged`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename", rename_all = "camelCase")]
                    enum E { A(Ar) }
                },
                "`rename_all` would rename the variant tags",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename", rename_all(deserialize = "snake_case"))]
                    enum E { A(Ar) }
                },
                "`rename_all` would rename the variant tags",
            ),
        ];
        for (input, expected) in cases {
            let err = expand_error(input);
            assert!(err.contains(expected), "{expected:?} not in {err:?}");
        }
    }

    #[test]
    fn enum_variant_attributes_are_checked() {
        let cases: Vec<(DeriveInput, &str)> = vec![
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E { #[serde(untagged)] A(Ar) }
                },
                "variant `A` can't be `untagged`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E { #[serde(skip)] A(Ar) }
                },
                "variant `A` can't be `skip`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E { #[serde(skip_deserializing)] A(Ar) }
                },
                "variant `A` can't be `skip_deserializing`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E { A(#[graphql(nested)] Ar) }
                },
                "variant `A`'s field takes no `#[graphql(…)]` or `#[serde(…)]`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E { A(#[serde(default)] Ar) }
                },
                "variant `A`'s field takes no `#[graphql(…)]` or `#[serde(…)]`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Notification)]
                    #[serde(tag = "__typename")]
                    enum E<T: GraphQLFields> { A(T) }
                },
                "type parameter `T` is used in variant `A`; pin its schema type: \
                 `T: GraphQLFields<FullType = …>`",
            ),
            (
                syn::parse_quote! {
                    #[graphql(full_type = Wrapper<T>)]
                    #[serde(tag = "__typename")]
                    enum E<T> { A(Ar) }
                },
                "`full_type` can't mention type parameter `T`",
            ),
        ];
        for (input, expected) in cases {
            let err = expand_error(input);
            assert!(err.contains(expected), "{expected:?} not in {err:?}");
        }
    }

    #[test]
    fn enum_accepts_pascal_case_and_serialize_only_renames() {
        for input in [
            syn::parse_quote! {
                #[graphql(full_type = Notification)]
                #[serde(tag = "__typename", rename_all = "PascalCase")]
                enum E { IssueNotification(Ar), #[serde(other)] Other }
            },
            syn::parse_quote! {
                #[graphql(full_type = Notification)]
                #[serde(tag = "__typename", rename_all(serialize = "camelCase"))]
                enum E { IssueNotification(Ar) }
            },
        ] {
            let input: DeriveInput = input;
            assert!(expand(&input).is_ok());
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
