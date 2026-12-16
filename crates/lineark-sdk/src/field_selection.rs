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

// Nullable queries: Option<T> delegates to T's selection.
// This allows `client.some_nullable_query::<Option<MyType>>()` to work
// when the GraphQL schema returns a nullable type (e.g. `Issue` vs `Issue!`).
impl<T: GraphQLFields> GraphQLFields for Option<T> {
    type FullType = T::FullType;
    fn selection() -> String {
        T::selection()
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
}

/// Marker trait for compile-time field type compatibility.
///
/// Validates that a full type's field type `Self` is compatible with a custom
/// type's field type `Custom`. Covers common wrapping patterns used in
/// generated types (`Option`, `Box`, `Vec`).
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
}
