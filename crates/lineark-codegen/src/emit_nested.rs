//! Connections inside a parent: one builder per (root lookup, connection field)
//! pair, `history_of_issue(id)` for `issue(id) { history(…) { … } }`.
//!
//! Every eligible pair is generated; `operations.toml`'s `[nested]` table only
//! renames (`"issue.history" = "issue_history"`). A pair is eligible when:
//!
//! - the root query returns a single object (not a list, not a connection), is
//!   not `@deprecated`, and its arguments are all required or none (`issue(id:
//!   String!)`, `viewer`);
//! - the field, on that object, returns a connection (`nodes` + `pageInfo`) and
//!   takes `first` and `after`. Its node type may be an interface or a union.
//!
//! Skipped by rule (see [`SkipReason`]): roots with optional arguments
//! (`comment(id: String, hash: String)`), whose optional arguments would have no
//! place in a builder whose setters belong to the nested field; and deprecated
//! roots (`attachmentIssue`), where new API on a deprecated entry point is churn.
//! Roots in `operations.toml`'s `[exclude]` get no builders either.
//! A deprecated field is generated with `#[deprecated]`.
//!
//! The builder keeps the field's arguments in its `generated::args` struct (the
//! one `#[graphql(nested, args(…))]` uses) and sends them under their own names
//! (`history(first: $first)`, or `$q0_first` in a batch), like the root's: the
//! root's and the field's argument names never overlap (checked per pair), and
//! nested-selection variables always have an `_<8 hex digits>_` segment, which a
//! (prefixed) schema name never has. Like every generated request, it is an
//! `Operation` (see [`crate::emit_request`]): each page is the root field
//! `issue(id: …) { history(…) { … } }`, decoded from the root's value.

use crate::emit_args::{self, NamedLists};
use crate::emit_field_args::args_struct_name;
use crate::emit_queries::{is_connection_type, is_list_type, query_builder_name};
use crate::parser::{self, FieldDef, ObjectDef, ParsedSchema, TypeKind};
use crate::GeneratedMethod;
use heck::{ToSnakeCase, ToUpperCamelCase};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::{HashMap, HashSet};

/// Why a (root, connection field) pair gets no builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The root query has an optional argument (`comment(id: String, hash: String)`).
    RootHasOptionalArguments,
    /// The root query is `@deprecated` (`attachmentIssue`).
    DeprecatedRoot,
    /// The root query is in `operations.toml`'s `[exclude]`.
    ExcludedRoot,
}

impl SkipReason {
    pub fn describe(self) -> &'static str {
        match self {
            SkipReason::RootHasOptionalArguments => "the root query has optional arguments",
            SkipReason::DeprecatedRoot => "the root query is deprecated",
            SkipReason::ExcludedRoot => "the root query is excluded in operations.toml",
        }
    }
}

/// A (root lookup, connection field) pair of the schema.
pub struct Pair<'a> {
    /// The root query (`issue`).
    pub root: &'a FieldDef,
    /// The object type it returns (`Issue`).
    pub root_type: &'a str,
    /// The connection field on that type (`history`).
    pub field: &'a FieldDef,
    /// The connection's node type (`IssueHistory`).
    pub node_type: &'a str,
    /// `None` when it gets a builder.
    pub skipped: Option<SkipReason>,
}

impl Pair<'_> {
    /// `issue.history`: the pair's key in `operations.toml`'s `[nested]` table.
    pub fn key(&self) -> String {
        format!("{}.{}", self.root.name, self.field.name)
    }

    /// The default method name: `<field>_of_<root>` (`history_of_issue`).
    pub fn default_name(&self) -> String {
        format!(
            "{}_of_{}",
            self.field.name.to_snake_case(),
            self.root.name.to_snake_case()
        )
    }
}

/// Every pair whose root returns a single object and whose field is a connection
/// taking `first` and `after`, in schema order, eligible or skipped.
pub fn pairs<'a>(schema: &'a ParsedSchema) -> Vec<Pair<'a>> {
    let object_map: HashMap<&str, &ObjectDef> = schema
        .objects
        .iter()
        .map(|o| (o.name.as_str(), o))
        .collect();
    let mut out = Vec::new();
    for root in &schema.query_fields {
        let root_type = root.ty.base_name();
        if is_list_type(&root.ty)
            || schema.type_kind_map.get(root_type) != Some(&TypeKind::Object)
            || is_connection_type(root_type, &object_map)
        {
            continue;
        }
        let Some(obj) = object_map.get(root_type) else {
            continue;
        };
        let skipped = if root.deprecated.is_some() {
            Some(SkipReason::DeprecatedRoot)
        } else if !root.arguments.is_empty()
            && root
                .arguments
                .iter()
                .any(|a| !matches!(a.ty, parser::GqlType::NonNull(_)))
        {
            Some(SkipReason::RootHasOptionalArguments)
        } else {
            None
        };
        for field in &obj.fields {
            let conn = field.ty.base_name();
            if is_list_type(&field.ty) || !is_connection_type(conn, &object_map) {
                continue;
            }
            let has = |n: &str| field.arguments.iter().any(|a| a.name == n);
            if !has("first") || !has("after") {
                continue;
            }
            let node_type = object_map[conn]
                .fields
                .iter()
                .find(|f| f.name == "nodes")
                .map(|f| f.ty.base_name())
                .unwrap_or(conn);
            out.push(Pair {
                root,
                root_type: obj.name.as_str(),
                field,
                node_type,
                skipped,
            });
        }
    }
    out
}

/// The emitted nested builders.
pub struct NestedEmitResult {
    /// Builder structs, their impls and the standalone functions, appended to
    /// `generated/queries.rs`.
    pub queries_tokens: TokenStream,
    /// The `Client` methods, inside `impl Client` in `generated/client_impl.rs`.
    pub client_impl_tokens: TokenStream,
    /// Every `Client` method emitted, for the name-collision checks.
    pub methods: Vec<GeneratedMethod>,
    /// The pairs skipped by rule, as (`root.field`, reason).
    pub skipped: Vec<(String, SkipReason)>,
}

/// Emit a builder for every eligible pair whose root isn't in `excluded_roots`
/// (root queries in `operations.toml`'s `[exclude]`). `renames` maps `root.field`
/// to a method name; a key that names no generated pair panics (a typo must not
/// pass silently).
pub fn emit(
    schema: &ParsedSchema,
    renames: &HashMap<String, String>,
    excluded_roots: &HashSet<String>,
) -> NestedEmitResult {
    let object_map: HashMap<&str, &ObjectDef> = schema
        .objects
        .iter()
        .map(|o| (o.name.as_str(), o))
        .collect();
    let mut all = pairs(schema);
    for pair in &mut all {
        if excluded_roots.contains(&pair.root.name) {
            pair.skipped = Some(SkipReason::ExcludedRoot);
        }
    }
    let generated_keys: HashSet<String> = all
        .iter()
        .filter(|p| p.skipped.is_none())
        .map(Pair::key)
        .collect();
    let mut unknown: Vec<&String> = renames
        .keys()
        .filter(|k| !generated_keys.contains(*k))
        .collect();
    unknown.sort();
    if let Some(key) = unknown.first() {
        panic!(
            "operations.toml [nested] key '{key}' names no generated nested builder; \
             keys are \"<root query>.<connection field>\" of an eligible pair (e.g. \"issue.history\")"
        );
    }

    let mut queries = Vec::new();
    let mut client_methods = Vec::new();
    let mut methods = Vec::new();
    let mut skipped = Vec::new();
    for pair in &all {
        if let Some(reason) = pair.skipped {
            skipped.push((pair.key(), reason));
            continue;
        }
        let key = pair.key();
        let rust_name = renames
            .get(&key)
            .cloned()
            .unwrap_or_else(|| pair.default_name());
        let (builder, client_method) =
            emit_pair(pair, &rust_name, &object_map, &schema.type_kind_map);
        queries.push(builder);
        client_methods.push(client_method);
        methods.push(GeneratedMethod {
            rust_name: parser::param_ident(&rust_name).to_string(),
            kind: "nested query",
            gql_name: key,
            builder: Some(query_builder_name(&rust_name)),
        });
    }

    NestedEmitResult {
        queries_tokens: quote! { #(#queries)* },
        client_impl_tokens: quote! { #(#client_methods)* },
        methods,
        skipped,
    }
}

/// Methods and fields of a nested builder that an argument name must not take.
const RESERVED: &[&str] = &[
    "all",
    "pages",
    "fetch",
    "render_page",
    "send",
    "client",
    "args",
];

/// The builder (struct, impls, standalone function) and the `Client` method of one
/// pair.
fn emit_pair(
    pair: &Pair,
    rust_name: &str,
    object_map: &HashMap<&str, &ObjectDef>,
    type_kind_map: &HashMap<String, TypeKind>,
) -> (TokenStream, TokenStream) {
    let key = pair.key();
    let node_type = pair.node_type;
    match type_kind_map.get(node_type) {
        Some(TypeKind::Interface) | Some(TypeKind::Union) => {}
        Some(TypeKind::Object)
            if object_map.get(node_type).is_some_and(|o| {
                !crate::emit_types::selection_fields(o, type_kind_map).is_empty()
            }) => {}
        _ => panic!(
            "nested builder '{key}': node type '{node_type}' has nothing to select; codegen can't express it yet"
        ),
    }

    let root_args =
        emit_args::classify_args(&pair.root.arguments, type_kind_map, NamedLists::Single);
    let field_args =
        emit_args::classify_args(&pair.field.arguments, type_kind_map, NamedLists::Single);
    for a in &field_args {
        if root_args.iter().any(|r| r.gql_name == a.gql_name) {
            panic!(
                "nested builder '{key}': argument '{}' is both the root's and the field's; \
                 their variables would clash",
                a.gql_name
            );
        }
        if a.is_required {
            panic!(
                "nested builder '{key}': field argument '{}' is required; codegen can't express it yet",
                a.gql_name
            );
        }
    }
    for a in root_args.iter().chain(&field_args) {
        let name = a.param_name.to_string();
        if RESERVED.contains(&name.as_str()) || name == "_marker" {
            panic!(
                "nested builder '{key}': argument '{}' would shadow the builder's `{name}`",
                a.gql_name
            );
        }
    }
    let after = field_args
        .iter()
        .find(|a| a.gql_name == "after")
        .expect("eligible pairs take `after`");
    assert!(
        after.is_string_type,
        "nested builder '{key}': `after` is not a String"
    );

    let method_name = parser::param_ident(rust_name);
    let builder_name = format_ident!("{}", query_builder_name(rust_name));
    let op_name = rust_name.to_upper_camel_case();
    let node_ident = format_ident!("{}", node_type);
    let args_ident = format_ident!("{}", args_struct_name(pair.root_type, &pair.field.name));
    let root_gql = &pair.root.name;
    let field_gql = &pair.field.name;
    let root_type = pair.root_type;

    // Documentation.
    let root_call = if pair.root.arguments.is_empty() {
        root_gql.clone()
    } else {
        let names: Vec<&str> = pair
            .root
            .arguments
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        format!("{root_gql}({})", names.join(", "))
    };
    let base_doc = parser::doc_comment_tokens(&pair.field.description);
    let place = format!(
        " The `{field_gql}` connection of one [`{root_type}`](super::types::{root_type}): `{root_call} {{ {field_gql} }}`."
    );
    let type_hint = format!(" Full type: [`{node_type}`](super::types::{node_type})");
    let separator = pair
        .field
        .description
        .as_ref()
        .map(|_| quote! { #[doc = ""] });
    let doc = quote! { #base_doc #separator #[doc = #place] #[doc = ""] #[doc = #type_hint] };
    let (deprecated, allow_deprecated) = parser::deprecation_tokens(&pair.field.deprecated);

    // The root's arguments: constructor parameters and struct fields.
    let emit_args::BuilderParts {
        struct_fields,
        constructor_params,
        field_inits,
        call_args,
        ..
    } = emit_args::builder_parts(&root_args);
    let root_variables = emit_args::builder_variables(&root_args, None);
    let root_args_call = crate::emit_request::root_args(&root_args);
    // `issue{call} { history{call} { nodes { … } pageInfo { … } } }`
    let format = [
        root_gql.as_str(),
        "{} {{ ",
        field_gql,
        "{} {{ nodes {{ {} }} pageInfo {{ {} }} }} }}",
    ]
    .concat();
    let render = quote! {
        #root_variables
        let args = super::args::#args_ident { after, ..(*self.args).clone() };
        let (own, field_call) = crate::field_selection::own_arguments(prefix, &args, &mut map);
        let (call, mut declarations) = #root_args_call;
        declarations.extend(own);
        declarations.extend(crate::field_selection::declare(<T as GraphQLFields>::arguments(), &mut map));
        crate::batch::Rendered {
            field: format!(
                #format,
                call, field_call, T::selection(),
                <crate::pagination::PageInfo as GraphQLFields>::selection()
            ),
            declarations,
            variables: map,
        }
    };

    // The field's arguments: setters into the args struct.
    let setters = field_args.iter().map(|a| {
        let name = &a.param_name;
        let ty = &a.rust_inner_type;
        if a.is_string_type {
            quote! {
                pub fn #name(mut self, value: impl Into<#ty>) -> Self {
                    self.args.#name = Some(value.into());
                    self
                }
            }
        } else {
            quote! {
                pub fn #name(mut self, value: #ty) -> Self {
                    self.args.#name = Some(value);
                    self
                }
            }
        }
    });
    let backward: Vec<&proc_macro2::Ident> = field_args
        .iter()
        .filter(|a| a.gql_name == "last" || a.gql_name == "before")
        .map(|a| &a.param_name)
        .collect();
    let backward = if backward.is_empty() {
        quote! { false }
    } else {
        quote! { #(self.args.#backward.is_some())||* }
    };

    let bound = quote! { DeserializeOwned + GraphQLFields<FullType = super::types::#node_ident> };
    let request = crate::emit_request::Request {
        name: builder_name.clone(),
        bound: Some(bound.clone()),
        kind: crate::emit_request::Kind::Query,
        output: quote! { Connection<T> },
        root: root_gql.clone(),
        op_name: quote! { self.client.op_name::<T>(#op_name) },
        render,
        paged_after: Some(quote! { self.args.after.clone() }),
        decode: quote! {
            crate::batch::decode_nested::<Connection<T>>(value, #root_gql, #field_gql)
        },
        partial: Some(quote! { crate::batch::partial_field(value, #field_gql) }),
    };
    let methods = request.methods();
    let trait_impls = request.trait_impls();
    let builder_doc = format!(" Query builder: the `{field_gql}` connection of one `{root_type}` (`{root_call} {{ {field_gql} }}`).");
    let builder = quote! {
        #[doc = #builder_doc]
        #[doc = ""]
        #[doc = #type_hint]
        ///
        /// Use setter methods to set the connection's arguments, then call
        /// [`.send()`](Self::send) for one page, [`.all(cap)`](Self::all) for every
        /// node up to `cap`, or [`.pages()`](Self::pages) for the pages one at a time.
        #[must_use]
        pub struct #builder_name<'a, T> {
            client: &'a Client,
            #(#struct_fields,)*
            // Boxed: the field's arguments can hold an input object (a filter of
            // several KB), and the builder stays small whatever they are.
            args: Box<super::args::#args_ident>,
            _marker: std::marker::PhantomData<fn() -> T>,
        }

        impl<'a, T: #bound> #builder_name<'a, T> {
            #(#setters)*

            #methods
        }

        #trait_impls

        impl<'a, T: #bound + Send> #builder_name<'a, T> {
            /// Every node, following cursors from the builder's `after`, up to
            /// `cap` nodes. Each request asks for the builder's `first` (else
            /// Linear's default, 50); `truncated` is true when it stopped at `cap`
            /// while more nodes existed. Forward only: with `last` or `before`
            /// set it returns [`LinearError::Internal`] without a request.
            ///
            /// The future is boxed ([`BoxFuture`](crate::BoxFuture)): awaiting it
            /// adds a pointer to the caller's state, not the builder and its pages.
            pub fn all(self, cap: usize) -> crate::BoxFuture<'a, Result<Collected<T>, LinearError>>
            where
                T: 'a,
            {
                Box::pin(crate::pagination::collect_all(self, cap))
            }

            /// The pages one at a time, from the builder's `after`; see [`Pages`].
            pub fn pages(self) -> Pages<Self> {
                Pages::new(self)
            }
        }

        impl<'a, T: #bound + Send> crate::pagination::PageSource for #builder_name<'a, T> {
            type Node = T;

            fn backward(&self) -> bool {
                #backward
            }

            fn start_cursor(&self) -> Option<String> {
                self.args.after.clone()
            }

            fn fetch_page(&self, after: Option<String>) -> impl std::future::Future<Output = Result<Connection<T>, LinearError>> + Send + '_ {
                self.fetch(after)
            }
        }

        #doc
        #deprecated
        pub fn #method_name<'a, T>(client: &'a Client, #(#constructor_params),*) -> #builder_name<'a, T> {
            #builder_name {
                client,
                #(#field_inits,)*
                args: Box::default(),
                _marker: std::marker::PhantomData,
            }
        }
    };

    let client_method = quote! {
        #doc
        #deprecated
        pub fn #method_name<T>(&self, #(#constructor_params),*) -> crate::generated::queries::#builder_name<'_, T> {
            #allow_deprecated
            crate::generated::queries::#method_name(self, #(#call_args),*)
        }
    };

    (builder, client_method)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = r#"
        enum PaginationOrderBy { createdAt updatedAt }
        type PageInfo { hasNextPage: Boolean! endCursor: String }
        type IssueHistory { id: ID! createdAt: String }
        type IssueHistoryConnection { nodes: [IssueHistory!]! pageInfo: PageInfo! }
        type Comment { id: ID! body: String! }
        type CommentConnection { nodes: [Comment!]! pageInfo: PageInfo! }
        type Issue {
            id: ID!
            title: String!
            history(before: String, after: String, first: Int, last: Int, orderBy: PaginationOrderBy): IssueHistoryConnection!
            comments(after: String, first: Int): CommentConnection!
            unpaged(first: Int): CommentConnection!
            commentList: [Comment!]!
            parent: Issue
        }
        type User { id: ID! comments(after: String, first: Int): CommentConnection! }
        type Query {
            issue(id: String!): Issue!
            issueByHash(id: String, hash: String): Issue!
            oldIssue(id: String!): Issue! @deprecated(reason: "Use issue.")
            viewer: User!
            issues(after: String, first: Int): IssueHistoryConnection!
            issueList: [Issue!]!
        }
    "#;

    fn emitted(renames: &[(&str, &str)]) -> (NestedEmitResult, String) {
        let schema = parser::parse(SCHEMA);
        let renames: HashMap<String, String> = renames
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let out = emit(&schema, &renames, &HashSet::new());
        let code = format!(
            "{} impl Client {{ {} }}",
            out.queries_tokens, out.client_impl_tokens
        );
        syn::parse_file(&code).expect("emitted nested builders parse");
        let code: String = code.split_whitespace().collect();
        (out, code)
    }

    fn names(out: &NestedEmitResult) -> Vec<(&str, &str)> {
        out.methods
            .iter()
            .map(|m| (m.gql_name.as_str(), m.rust_name.as_str()))
            .collect()
    }

    #[test]
    fn nested_emits_builder_with_field_args() {
        let (_, code) = emitted(&[]);
        assert!(code.contains("pubstructHistoryOfIssueQueryBuilder<'a,T>{client:&'aClient,id:String,args:Box<super::args::IssueHistoryArgs>,"), "{code}");
        assert!(code.contains("args:Box::default(),"), "{code}");
        assert!(code.contains("pubfnall(self,cap:usize)->crate::BoxFuture<'a,Result<Collected<T>,LinearError>>whereT:'a,{Box::pin(crate::pagination::collect_all(self,cap))}"), "{code}");
        for setter in [
            "pubfnfirst(mutself,value:i64)->Self{self.args.first=Some(value);self}",
            "pubfnafter(mutself,value:implInto<String>)->Self{self.args.after=Some(value.into());self}",
            "pubfnorder_by(mutself,value:PaginationOrderBy)->Self{self.args.order_by=Some(value);self}",
        ] {
            assert!(code.contains(setter), "missing {setter}: {code}");
        }
        // The root's argument is a constructor parameter; the node type is `FullType`.
        assert!(code.contains("pubfnhistory_of_issue<'a,T>(client:&'aClient,id:implInto<String>)->HistoryOfIssueQueryBuilder<'a,T>"), "{code}");
        assert!(
            code.contains("GraphQLFields<FullType=super::types::IssueHistory>"),
            "{code}"
        );
        // The root field wraps the connection; decoded from the root's value. The op
        // name is the method in upper camel.
        assert!(
            code.contains(
                "crate::batch::decode_nested::<Connection<T>>(value,\"issue\",\"history\")"
            ),
            "{code}"
        );
        assert!(
            code.contains("crate::batch::partial_field(value,\"history\")"),
            "{code}"
        );
        assert!(code.contains("constROOT:&'staticstr=\"issue\";"), "{code}");
        assert!(code.contains("op_name::<T>(\"HistoryOfIssue\")"), "{code}");
        assert!(code.contains("\"issue{}{{history{}{{nodes"), "{code}");
        assert!(
            code.contains("crate::batch::root_args(prefix,&[(\"id\",\"String!\")])"),
            "{code}"
        );
        assert!(
            code.contains("crate::field_selection::own_arguments(prefix,&args,&mutmap)"),
            "{code}"
        );
        // The node selection's nested arguments are declared; paging comes from #219.
        assert!(
            code.contains(
                "crate::field_selection::declare(<TasGraphQLFields>::arguments(),&mutmap)"
            ),
            "{code}"
        );
        assert!(
            code.contains("crate::pagination::PageSourceforHistoryOfIssueQueryBuilder"),
            "{code}"
        );
        assert!(
            code.contains("self.args.before.is_some()||self.args.last.is_some()"),
            "{code}"
        );
        assert!(code.contains("self.args.after.clone()"), "{code}");
        // The Client method delegates.
        assert!(code.contains("pubfnhistory_of_issue<T>(&self,id:implInto<String>)->crate::generated::queries::HistoryOfIssueQueryBuilder<'_,T>"), "{code}");
        // A root without arguments: no header from the root.
        assert!(code.contains("\"viewer{}{{comments{}{{nodes"), "{code}");
        assert!(
            code.contains("crate::batch::root_args(prefix,&[])"),
            "{code}"
        );
    }

    #[test]
    fn nested_name_is_field_of_root() {
        let (out, _) = emitted(&[]);
        assert_eq!(
            names(&out),
            [
                ("issue.history", "history_of_issue"),
                ("issue.comments", "comments_of_issue"),
                ("viewer.comments", "comments_of_viewer"),
            ]
        );
        assert_eq!(
            out.methods[0].builder.as_deref(),
            Some("HistoryOfIssueQueryBuilder")
        );
    }

    #[test]
    fn nested_skips_root_with_optional_args() {
        let (out, code) = emitted(&[]);
        assert!(out.skipped.contains(&(
            "issueByHash.history".to_string(),
            SkipReason::RootHasOptionalArguments
        )));
        assert!(!code.contains("of_issue_by_hash"), "{code}");
    }

    #[test]
    fn nested_skips_deprecated_root() {
        let (out, code) = emitted(&[]);
        assert!(out
            .skipped
            .contains(&("oldIssue.comments".to_string(), SkipReason::DeprecatedRoot)));
        assert!(!code.contains("of_old_issue"), "{code}");
        assert_eq!(out.skipped.len(), 4, "{:?}", out.skipped);
    }

    #[test]
    fn nested_skips_excluded_root() {
        let schema = parser::parse(SCHEMA);
        let excluded: HashSet<String> = ["issue".to_string()].into();
        let out = emit(&schema, &HashMap::new(), &excluded);
        assert!(out
            .skipped
            .contains(&("issue.history".to_string(), SkipReason::ExcludedRoot)));
        let keys: Vec<&str> = out.methods.iter().map(|m| m.gql_name.as_str()).collect();
        assert_eq!(keys, ["viewer.comments"]);
        // A rename of an excluded root's pair names no generated pair.
        let renames: HashMap<String, String> =
            [("issue.history".to_string(), "issue_history".to_string())].into();
        let err = std::panic::catch_unwind(|| emit(&schema, &renames, &excluded))
            .err()
            .expect("a rename of an excluded pair panics");
        let msg = err.downcast_ref::<String>().unwrap();
        assert!(msg.contains("names no generated nested builder"), "{msg}");
    }

    #[test]
    fn nested_skips_non_connection_field() {
        let (out, code) = emitted(&[]);
        let keys: Vec<&str> = out.methods.iter().map(|m| m.gql_name.as_str()).collect();
        // A list, an object, a connection without `after`, a scalar; and roots that
        // return a connection or a list.
        for key in [
            "issue.commentList",
            "issue.parent",
            "issue.unpaged",
            "issue.title",
        ] {
            assert!(!keys.contains(&key), "{key} got a builder");
        }
        assert!(!code.contains("of_issues"), "{code}");
        assert!(!code.contains("of_issue_list"), "{code}");
    }

    #[test]
    fn nested_rename_applies() {
        let (out, code) = emitted(&[("issue.history", "issue_history")]);
        assert!(names(&out).contains(&("issue.history", "issue_history")));
        assert!(code.contains("pubstructIssueHistoryQueryBuilder"), "{code}");
        assert!(code.contains("op_name::<T>(\"IssueHistory\")"), "{code}");
        assert!(!code.contains("history_of_issue"), "{code}");
    }

    #[test]
    #[should_panic(expected = "[nested] key 'issue.histroy' names no generated nested builder")]
    fn nested_unknown_rename_key_panics() {
        emitted(&[("issue.histroy", "issue_history")]);
    }

    #[test]
    #[should_panic(expected = "[nested] key 'oldIssue.comments' names no generated nested builder")]
    fn nested_rename_of_skipped_pair_panics() {
        emitted(&[("oldIssue.comments", "old_comments")]);
    }

    #[test]
    #[should_panic(
        expected = "nested builder 'issue.comments': argument 'id' is both the root's and the field's"
    )]
    fn nested_root_and_field_argument_overlap_panics() {
        let schema = parser::parse(
            r#"
            type PageInfo { hasNextPage: Boolean! }
            type Comment { id: ID! }
            type CommentConnection { nodes: [Comment!]! pageInfo: PageInfo! }
            type Issue { id: ID! comments(id: String, after: String, first: Int): CommentConnection! }
            type Query { issue(id: String!): Issue! }
            "#,
        );
        emit(&schema, &HashMap::new(), &HashSet::new());
    }

    #[test]
    fn nested_deprecated_field_is_deprecated() {
        let schema = parser::parse(
            r#"
            type PageInfo { hasNextPage: Boolean! }
            type Comment { id: ID! }
            type CommentConnection { nodes: [Comment!]! pageInfo: PageInfo! }
            type Issue { id: ID! comments(after: String, first: Int): CommentConnection! @deprecated(reason: "Gone.") }
            type Query { issue(id: String!): Issue! }
            "#,
        );
        let out = emit(&schema, &HashMap::new(), &HashSet::new());
        let code: String = out
            .client_impl_tokens
            .to_string()
            .split_whitespace()
            .collect();
        assert!(
            code.contains("#[deprecated(note=\"Gone.\")]pubfncomments_of_issue"),
            "{code}"
        );
        assert!(
            code.contains("#[allow(deprecated)]crate::generated::queries::comments_of_issue"),
            "{code}"
        );
    }

    /// The whole schema: every (single-object root, connection field with
    /// `first`/`after`) pair is either generated or skipped for one of the two
    /// rules, the code parses, and no generated name collides with a root
    /// operation's (all of them enabled) or a hand-written method.
    #[test]
    fn nested_pairs_cover_every_eligible_field() {
        let schema_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/schema.graphql");
        let schema = parser::parse(&std::fs::read_to_string(&schema_path).unwrap());
        let object_map: HashMap<&str, &ObjectDef> = schema
            .objects
            .iter()
            .map(|o| (o.name.as_str(), o))
            .collect();

        // Independently of `pairs`: walk every root returning one object.
        let mut expected: Vec<String> = Vec::new();
        let mut expected_skipped: Vec<String> = Vec::new();
        for root in &schema.query_fields {
            let ty = root.ty.base_name();
            let Some(obj) = object_map.get(ty) else {
                continue;
            };
            if is_list_type(&root.ty) || obj.fields.iter().any(|f| f.name == "pageInfo") {
                continue;
            }
            let optional = root
                .arguments
                .iter()
                .any(|a| !matches!(a.ty, parser::GqlType::NonNull(_)));
            for field in &obj.fields {
                let Some(conn) = object_map.get(field.ty.base_name()) else {
                    continue;
                };
                let is_conn = !is_list_type(&field.ty)
                    && conn.fields.iter().any(|f| f.name == "nodes")
                    && conn.fields.iter().any(|f| f.name == "pageInfo");
                let paged = ["first", "after"]
                    .iter()
                    .all(|n| field.arguments.iter().any(|a| a.name == *n));
                if !is_conn || !paged {
                    continue;
                }
                let key = format!("{}.{}", root.name, field.name);
                if optional || root.deprecated.is_some() {
                    expected_skipped.push(key);
                } else {
                    expected.push(key);
                }
            }
        }

        let out = emit(&schema, &HashMap::new(), &HashSet::new());
        let generated: Vec<String> = out.methods.iter().map(|m| m.gql_name.clone()).collect();
        assert_eq!(generated, expected, "a pair is missing or extra");
        let skipped: Vec<String> = out.skipped.iter().map(|(k, _)| k.clone()).collect();
        assert_eq!(skipped, expected_skipped);
        assert!(
            generated.len() > 50,
            "only {} nested builders; the check would pass vacuously",
            generated.len()
        );
        println!(
            "{} nested builders, {} pairs skipped",
            generated.len(),
            skipped.len()
        );

        // No name collides, with every root operation enabled (the duplicate checks
        // in `emit_operations` panic), and the emitted code parses.
        let refused: HashSet<&str> = schema
            .query_fields
            .iter()
            .filter(|f| {
                crate::emit_queries::unsupported_reason(f, &object_map, &schema.type_kind_map)
                    .is_some()
            })
            .map(|f| f.name.as_str())
            .collect();
        let queries: HashSet<String> = schema
            .query_fields
            .iter()
            .map(|f| f.name.clone())
            .filter(|n| !refused.contains(n.as_str()))
            .collect();
        let mutations: HashSet<String> = schema
            .mutation_fields
            .iter()
            .map(|f| f.name.clone())
            .collect();
        let renames: HashMap<String, String> = [
            ("viewer", "whoami"),
            ("projectUpdate", "project_update_by_id"),
            ("initiativeUpdate", "initiative_update_by_id"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let ops = crate::emit_operations(
            &schema,
            &queries,
            &renames,
            &mutations,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(
            ops.methods.len(),
            queries.len() + mutations.len() + generated.len()
        );
        syn::parse_file(&ops.queries_tokens.to_string()).expect("queries.rs parses");
        let client_impl = ops.client_impl_tokens.to_string();
        syn::parse_file(&client_impl).expect("client_impl.rs parses");
        // Every method returns a request value (#222), none is an `async fn`.
        assert!(
            !client_impl.contains("async fn"),
            "a Client method is async"
        );
    }
}
