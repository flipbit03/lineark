//! Type-driven GraphQL field selection.
//!
//! Each type that implements [`GraphQLFields`] knows how to describe its
//! own GraphQL selection string. Generated types return all their scalar
//! fields. Consumers can define custom lean types with only the fields
//! they need — the struct shape *is* the query shape.
//!
//! The `FullType` associated type provides compile-time validation:
//! - Generated types implement `GraphQLFields` with `FullType = Self`
//! - Custom types use `#[graphql(full_type = X)]` to validate fields at compile time
//!
//! Fields of one possible type of an interface or union
//! (`#[graphql(on = IssueNotification)]`) are selected in an inline fragment
//! (`... on IssueNotification { … }`); [`PossibleType`] links the two. A derived
//! enum over an interface or union selects one such fragment per variant.
//!
//! Arguments on nested fields (`#[graphql(nested, args(first = 250))]`) are sent
//! as GraphQL variables: [`GraphQLFields::arguments`] lists them, and every
//! operation that sends a selection declares them in its header with [`declare`].

use serde_json::{Map, Value};

/// Trait implemented by types that know their GraphQL field selection.
///
/// The `FullType` associated type ties this implementation to a specific
/// GraphQL schema type, enabling compile-time validation:
/// - **Generated types** set `FullType = Self` — they validate against themselves.
/// - **Custom lean types** set `FullType` to the corresponding generated type,
///   enabling compile-time field existence and type checks via `#[graphql(full_type = X)]`.
///
/// # Example
///
/// ```ignore
/// use lineark_sdk::generated::types::Team;
///
/// #[derive(Deserialize, GraphQLFields)]
/// #[graphql(full_type = Team)]
/// struct TeamRow {
///     id: String,
///     key: String,
///     name: String,
/// }
///
/// // Compile-time validated: TeamRow fields exist on Team with compatible types
/// let teams = client.teams::<TeamRow>().first(10).send().await?;
/// ```
pub trait GraphQLFields {
    /// The full generated type this implementation validates against.
    type FullType;

    /// Return the GraphQL field selection string for this type.
    ///
    /// For flat types, this is just space-separated field names.
    /// For types with nested objects, include sub-selections:
    /// `"id title team { id name }"`.
    fn selection() -> String;

    /// The variables used by arguments on nested fields of this selection
    /// (`labels(first: $labels_69eec81a_first)`), with their values. Default:
    /// none.
    ///
    /// Every operation that sends [`selection`](Self::selection) declares these in
    /// its header (see [`declare`]). A hand-written impl whose `selection()` embeds
    /// another type's selection must forward that type's `arguments()` too, or the
    /// request uses undeclared variables and Linear refuses it.
    fn arguments() -> Vec<Argument> {
        Vec::new()
    }

    /// Whether this type reads `__typename` itself (a `#[graphql(typename)]`
    /// field, or a derived enum's tag). A derived enum's variant can't: the enum's
    /// serde tag consumes `__typename` before the variant sees it, and the
    /// derive checks this at compile time. Default: `false`.
    #[doc(hidden)]
    const READS_TYPENAME: bool = false;
}

/// A GraphQL variable used by an argument on a nested field: its name (without
/// `$`), its declared GraphQL type (`Int`, `[IssueSortInput!]`, `String!`) and its
/// value.
#[derive(Debug, Clone, PartialEq)]
pub struct Argument {
    pub name: String,
    pub gql_type: &'static str,
    pub value: Value,
}

/// The arguments of one field of a schema type, as codegen emits them in
/// [`generated::args`](crate::generated::args) (`IssueLabelsArgs` for
/// `Issue.labels`): one `Option` per argument, set ones sent.
pub trait FieldArguments {
    /// (GraphQL name, declared GraphQL type, value) of each argument that is set,
    /// in schema order.
    fn set_arguments(&self) -> Vec<(&'static str, &'static str, Value)>;
}

/// The variables of `args`, named `<prefix>_<argument>`. Used by
/// `#[derive(GraphQLFields)]`'s `arguments()`.
pub fn variables<A: FieldArguments>(prefix: &str, args: &A) -> Vec<Argument> {
    args.set_arguments()
        .into_iter()
        .map(|(name, gql_type, value)| Argument {
            name: format!("{prefix}_{name}"),
            gql_type,
            value,
        })
        .collect()
}

/// The call of a field with `args`: `(first: $<prefix>_first, orderBy:
/// $<prefix>_orderBy)` for the set arguments, or `""` when none is set. Used by
/// `#[derive(GraphQLFields)]`'s `selection()`.
pub fn call_args<A: FieldArguments>(prefix: &str, args: &A) -> String {
    let set = args.set_arguments();
    if set.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = set
        .iter()
        .map(|(name, _, _)| format!("{name}: ${prefix}_{name}"))
        .collect();
    format!("({})", parts.join(", "))
}

/// The arguments of a field the operation itself calls (the connection of a
/// generated `<field>_of_<root>` builder): each set argument goes into `variables`
/// under its own GraphQL name. Returns the `$name: Type` declarations for the header
/// and the field's call, `(first: $first, after: $after)`, or `""` when none is set.
/// Used by generated code.
#[doc(hidden)]
pub fn own_arguments<A: FieldArguments>(
    args: &A,
    variables: &mut Map<String, Value>,
) -> (Vec<String>, String) {
    let set = args.set_arguments();
    if set.is_empty() {
        return (Vec::new(), String::new());
    }
    let mut declarations = Vec::with_capacity(set.len());
    let mut call = Vec::with_capacity(set.len());
    for (name, gql_type, value) in set {
        declarations.push(format!("${name}: {gql_type}"));
        call.push(format!("{name}: ${name}"));
        variables.insert(name.to_string(), value);
    }
    (declarations, format!("({})", call.join(", ")))
}

/// Add the nested arguments `args` to an operation's `variables` and return their
/// `$name: Type` declarations for its header. Several arguments with one name (the
/// same lean type used twice in a tree gives the same names and values) are declared
/// once; one nested name with two different values panics. A variable already in
/// `variables` is neither overwritten nor declared again.
///
/// Generated operations call this with `T::arguments()`; call it yourself when you
/// send a lean type's selection through [`Client::execute`](crate::Client::execute)
/// in your own document.
pub fn declare(args: Vec<Argument>, variables: &mut Map<String, Value>) -> Vec<String> {
    let mut declarations = Vec::new();
    for arg in args {
        if let Some(existing) = variables.get(&arg.name) {
            // Nested names (`<field>_<hash>_<arg>`) are unique per lean type and
            // module, so a repeat is the same field of the same type: same value.
            // Anything else would send one field the other's value; refuse it.
            assert!(
                !arg.name.contains('_') || *existing == arg.value,
                "nested argument variable `${}` is set to two different values ({existing} and {}); \
                 argument values in `#[graphql(args(...))]` must be constant",
                arg.name,
                arg.value
            );
            continue;
        }
        declarations.push(format!("${}: {}", arg.name, arg.gql_type));
        variables.insert(arg.name, arg.value);
    }
    declarations
}

/// `<field>_<hash>` with the hash re-mixed with the lean type's module path, so
/// same-named lean types in different modules get different variable names. Used
/// by `#[derive(GraphQLFields)]`.
#[doc(hidden)]
pub fn scoped_prefix(prefix: &str, module_path: &str) -> String {
    let (field, hash) = prefix.rsplit_once('_').unwrap_or((prefix, ""));
    let mut h: u32 = 0x811c_9dc5;
    for b in hash.bytes().chain([0]).chain(module_path.bytes()) {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{field}_{h:08x}")
}

/// An operation's variable definitions: `root` (the root arguments' `$a: T, …`,
/// possibly empty) and the `nested` declarations from [`declare`], in parentheses,
/// or `""` when there are none (GraphQL has no empty `()`).
#[doc(hidden)]
pub fn variable_definitions(root: &str, nested: &[String]) -> String {
    let mut all: Vec<&str> = Vec::with_capacity(nested.len() + 1);
    if !root.is_empty() {
        all.push(root);
    }
    all.extend(nested.iter().map(String::as_str));
    if all.is_empty() {
        String::new()
    } else {
        format!("({})", all.join(", "))
    }
}

/// Links a generated node type to the schema's connection type for it:
/// `IssueLabel` → `IssueLabelConnection`.
///
/// Codegen emits one impl per `*Connection` object type. It's what makes
/// [`Connection<T>`](crate::Connection)'s `FullType` the parent field's
/// connection type: `Connection<LabelRow>` (with `LabelRow`'s full type
/// `IssueLabel`) has full type `IssueLabelConnection`, which is what
/// `Issue.labels` holds.
pub trait ConnectionOf {
    /// The generated connection type whose `nodes` are `Self`.
    type Connection;
}

/// `Self` is a possible type of the interface or union `A`: an object (or
/// interface) that implements the interface `A`, or a member of the union `A`.
///
/// Codegen emits one impl per `implements` entry in the schema (inherited
/// interfaces included: `IssueNotification` is a possible type of
/// `Notification`, `Entity` and `Node`) and per union member. The derive's
/// `#[graphql(on = X)]` uses it twice in one expression: `X` must be a possible
/// type of the struct's `full_type` (else this trait's compile error), and
/// [`TYPE_NAME`](Self::TYPE_NAME) is what it writes in `... on <TYPE_NAME> { … }`,
/// whatever path or alias names `X` in the source.
///
/// A derived enum over an interface or union uses it the same way for each
/// variant's lean type's `FullType`, and also checks the variant's serde tag
/// against `TYPE_NAME`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a possible type of `{A}`",
    label = "not a possible type of `{A}`",
    note = "`#[graphql(on = X)]`, and an enum variant whose lean type has `full_type = X`, need `X` \
            to be a possible type of `{A}`: a type that implements the interface, or a member of \
            the union, in Linear's schema"
)]
pub trait PossibleType<A> {
    /// The GraphQL name of `Self` (`"IssueNotification"`), as `__typename`
    /// returns it.
    const TYPE_NAME: &'static str;
}

/// A concrete object type of the schema (`IssueNotification`), not an interface or
/// union. Codegen implements it for every object type. A derived enum's variant
/// needs one as its lean type's full type: `__typename` always names a concrete
/// type, so a variant for an interface would never match.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a concrete object type of Linear's schema",
    label = "the full type of this variant's lean type",
    note = "a variant of a GraphQLFields enum needs a lean type whose `full_type` is a concrete \
            object type (`IssueNotification`), not an interface or union: `__typename` always \
            names the concrete type, so such a variant would never match"
)]
pub trait ObjectType {}

/// Helpers for the code `#[derive(GraphQLFields)]` generates. Not a public API.
#[doc(hidden)]
pub mod __private {
    /// The derive's check, for an enum over an interface or union, that a variant's
    /// serde tag equals the GraphQL name of its lean type's full type. Called in a
    /// `const _: () = …` item, so a mismatch is a compile error (with `message`,
    /// which names the variant and its tag): serde would put every node of that
    /// type in the `#[serde(other)]` variant at runtime.
    #[track_caller]
    pub const fn assert_tag(type_name: &str, tag: &str, message: &str) {
        let (a, b) = (type_name.as_bytes(), tag.as_bytes());
        let mut equal = a.len() == b.len();
        let mut i = 0;
        while equal && i < a.len() {
            equal = a[i] == b[i];
            i += 1;
        }
        if !equal {
            panic!("{}", message);
        }
    }
}

// Nullable queries: Option<T> delegates to T's selection.
// This allows `client.some_nullable_query::<Option<MyType>>()` to work
// when the GraphQL schema returns a nullable type (e.g. `Issue` vs `Issue!`).
impl<T: GraphQLFields> GraphQLFields for Option<T> {
    type FullType = T::FullType;
    fn selection() -> String {
        T::selection()
    }
    fn arguments() -> Vec<Argument> {
        T::arguments()
    }
}

// Batch mutations: Vec<T> delegates to T's selection.
// This allows mutations returning lists (e.g. `issueBatchUpdate`) to use
// `execute_mutation::<Vec<T>>()` — the selection set is the same as for T.
impl<T: GraphQLFields> GraphQLFields for Vec<T> {
    type FullType = T::FullType;
    fn selection() -> String {
        T::selection()
    }
    fn arguments() -> Vec<Argument> {
        T::arguments()
    }
}

/// Marker trait for compile-time field type compatibility.
///
/// Validates that a full type's field type `Self` is compatible with a custom
/// type's field type `Custom`. Covers common wrapping patterns used in
/// generated types (`Option`, `Box`, `Vec`).
///
/// For a `#[graphql(nested)]` field, `Custom` is the field's type with its leaf
/// replaced by the leaf's `FullType` and `Box` dropped (`Option<Box<TeamRef>>` →
/// `Option<Team>`), so the nested struct's `full_type` must be the schema type of
/// the field.
#[diagnostic::on_unimplemented(
    message = "field type `{Custom}` does not match the schema type `{Self}`",
    note = "if this is a `#[graphql(nested)]` field, the nested struct's `full_type` must be the \
            schema type of this field"
)]
pub trait FieldCompatible<Custom> {}

// Exact match
impl<T> FieldCompatible<T> for T {}

// Unwrap Option: full type has Option<T>, custom type has T
impl<T> FieldCompatible<T> for Option<T> {}

// Unwrap Option<Box<T>>: full type has Option<Box<T>>, custom type has T
impl<T> FieldCompatible<T> for Option<Box<T>> {}

// Unbox, keep Option: full type has Option<Box<T>>, custom type has Option<T>
impl<T> FieldCompatible<Option<T>> for Option<Box<T>> {}

// Cross-type: DateTime serializes as ISO 8601 string in JSON
impl FieldCompatible<String> for chrono::DateTime<chrono::Utc> {}
impl FieldCompatible<Option<String>> for Option<chrono::DateTime<chrono::Utc>> {}
impl FieldCompatible<String> for Option<chrono::DateTime<chrono::Utc>> {}

// Cross-type: the date-or-duration scalars serialize as strings and deserialize from
// them. They appear only in filter inputs today; these keep a lean `String` field
// compiling if Linear ever returns one.
impl FieldCompatible<String> for Option<crate::time_scalars::DateTimeOrDuration> {}
impl FieldCompatible<Option<String>> for Option<crate::time_scalars::DateTimeOrDuration> {}
impl FieldCompatible<String> for Option<crate::time_scalars::TimelessDateOrDuration> {}
impl FieldCompatible<Option<String>> for Option<crate::time_scalars::TimelessDateOrDuration> {}
impl FieldCompatible<String> for Option<crate::time_scalars::IsoDuration> {}
impl FieldCompatible<Option<String>> for Option<crate::time_scalars::IsoDuration> {}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeFullType;

    struct FakeIssue;
    impl GraphQLFields for FakeIssue {
        type FullType = FakeFullType;
        fn selection() -> String {
            "id title url".to_string()
        }
    }

    #[test]
    fn string_is_compatible_with_relative_scalars() {
        use crate::time_scalars::{DateTimeOrDuration, IsoDuration, TimelessDateOrDuration};
        fn compatible<Full: FieldCompatible<String> + FieldCompatible<Option<String>>>() {}
        compatible::<Option<DateTimeOrDuration>>();
        compatible::<Option<TimelessDateOrDuration>>();
        compatible::<Option<IsoDuration>>();
    }

    #[test]
    fn option_delegates_selection_to_inner_type() {
        assert_eq!(
            <Option<FakeIssue> as GraphQLFields>::selection(),
            "id title url"
        );
    }

    #[test]
    fn vec_delegates_selection_to_inner_type() {
        assert_eq!(
            <Vec<FakeIssue> as GraphQLFields>::selection(),
            "id title url"
        );
    }

    #[test]
    fn option_preserves_full_type() {
        // Compile-time proof: Option/Vec<FakeIssue>::FullType == FakeFullType
        fn assert_full_type<T: GraphQLFields<FullType = FakeFullType>>() {}
        assert_full_type::<FakeIssue>();
        assert_full_type::<Option<FakeIssue>>();
        assert_full_type::<Vec<FakeIssue>>();
    }

    #[test]
    fn option_nullable_query_deserialization() {
        // Proves the full chain: Option<T> with GraphQLFields + serde handles null
        #[derive(serde::Deserialize)]
        struct MyIssue {
            id: String,
        }
        impl GraphQLFields for MyIssue {
            type FullType = FakeFullType;
            fn selection() -> String {
                "id".to_string()
            }
        }

        // Null → None
        let null_val = serde_json::Value::Null;
        let result: Option<MyIssue> = serde_json::from_value(null_val).unwrap();
        assert!(result.is_none());

        // Object → Some
        let obj_val = serde_json::json!({"id": "abc-123"});
        let result: Option<MyIssue> = serde_json::from_value(obj_val).unwrap();
        assert_eq!(result.unwrap().id, "abc-123");

        // Selection works through Option
        assert_eq!(<Option<MyIssue> as GraphQLFields>::selection(), "id");
    }

    struct FakeArgs {
        first: Option<i64>,
        order_by: Option<&'static str>,
    }
    impl FieldArguments for FakeArgs {
        fn set_arguments(&self) -> Vec<(&'static str, &'static str, Value)> {
            let mut out = Vec::new();
            if let Some(v) = self.first {
                out.push(("first", "Int", Value::from(v)));
            }
            if let Some(v) = self.order_by {
                out.push(("orderBy", "PaginationOrderBy", Value::from(v)));
            }
            out
        }
    }

    #[test]
    fn call_args_lists_set_arguments_only() {
        let both = FakeArgs {
            first: Some(3),
            order_by: Some("createdAt"),
        };
        assert_eq!(
            call_args("labels_1", &both),
            "(first: $labels_1_first, orderBy: $labels_1_orderBy)"
        );
        let none = FakeArgs {
            first: None,
            order_by: None,
        };
        assert_eq!(call_args("labels_1", &none), "");
    }

    #[test]
    fn variables_are_prefixed() {
        let args = FakeArgs {
            first: Some(3),
            order_by: None,
        };
        assert_eq!(
            variables("labels_1", &args),
            vec![Argument {
                name: "labels_1_first".into(),
                gql_type: "Int",
                value: Value::from(3),
            }]
        );
    }

    #[test]
    fn declare_once_and_never_overwrites() {
        let arg = |name: &str, value: i64| Argument {
            name: name.into(),
            gql_type: "Int",
            value: Value::from(value),
        };
        let mut vars = Map::new();
        vars.insert("id".into(), Value::from("ENG-1"));
        let decls = declare(
            // A repeat of a nested name carries the same value (one lean type used
            // twice); a different value panics (`declare_refuses_…` in tests/offline.rs).
            vec![arg("a_1_first", 1), arg("a_1_first", 1), arg("id", 9)],
            &mut vars,
        );
        assert_eq!(decls, ["$a_1_first: Int"]);
        assert_eq!(vars["a_1_first"], 1);
        assert_eq!(vars["id"], "ENG-1");
    }

    #[test]
    fn variable_definitions_join_root_and_nested() {
        assert_eq!(variable_definitions("", &[]), "");
        assert_eq!(variable_definitions("$id: String!", &[]), "($id: String!)");
        assert_eq!(
            variable_definitions("", &["$a_1_first: Int".into()]),
            "($a_1_first: Int)"
        );
        assert_eq!(
            variable_definitions("$id: String!", &["$a_1_first: Int".into()]),
            "($id: String!, $a_1_first: Int)"
        );
    }

    #[test]
    fn wrappers_forward_arguments() {
        struct WithArgs;
        impl GraphQLFields for WithArgs {
            type FullType = FakeFullType;
            fn selection() -> String {
                "labels(first: $l_1_first) { name }".into()
            }
            fn arguments() -> Vec<Argument> {
                vec![Argument {
                    name: "l_1_first".into(),
                    gql_type: "Int",
                    value: Value::from(3),
                }]
            }
        }
        assert_eq!(<Option<WithArgs>>::arguments(), WithArgs::arguments());
        assert_eq!(<Vec<WithArgs>>::arguments(), WithArgs::arguments());
        assert!(FakeIssue::arguments().is_empty());
    }
}
