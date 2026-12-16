//! Cursor-based pagination types.
//!
//! Linear uses Relay-style connections. [`Connection`] wraps a page of nodes
//! with [`PageInfo`] for cursor-based traversal.
//!
//! Both implement [`GraphQLFields`], so a lean type can hold a nested
//! connection: `#[graphql(nested)] labels: Connection<LabelRow>` selects
//! `labels { nodes { … } pageInfo { … } }`.

use crate::field_selection::{ConnectionOf, GraphQLFields};
use serde::{Deserialize, Serialize};

/// Relay-style page info for cursor-based pagination.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PageInfo {
    pub has_next_page: bool,
    pub end_cursor: Option<String>,
    pub has_previous_page: Option<bool>,
    pub start_cursor: Option<String>,
}

/// Selects all four fields, so both forward (`after`) and backward (`before`)
/// paging can be driven from the result.
impl GraphQLFields for PageInfo {
    type FullType = crate::generated::types::PageInfo;

    fn selection() -> String {
        "hasNextPage endCursor hasPreviousPage startCursor".into()
    }
}

/// A paginated collection of nodes with page info.
///
/// As a field of a lean type (`#[graphql(nested)] labels: Connection<LabelRow>`)
/// it selects `nodes { <T> } pageInfo { <PageInfo> }`. Its `FullType` is the
/// schema's connection type for `T`'s full type (`IssueLabel` →
/// `IssueLabelConnection`, through [`ConnectionOf`]), the type the parent field
/// (`Issue.labels`) holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
// `T: Deserialize<'de>`, not `DeserializeOwned`, so a generic type holding a
// plain `Connection<C>` field needs no bound of its own (one that marks the field
// `#[serde(default)]` still gets an inferred `C: Default` from serde). Spelled out
// because serde would otherwise also infer `T: Default` from `#[serde(default)]`
// on `nodes`.
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct Connection<T> {
    #[serde(default)]
    pub nodes: Vec<T>,
    #[serde(rename = "pageInfo", default)]
    pub page_info: PageInfo,
}

// By hand: the derive would require `T: Default`.
impl<T> Default for Connection<T> {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            page_info: PageInfo::default(),
        }
    }
}

impl<T: GraphQLFields> GraphQLFields for Connection<T>
where
    T::FullType: ConnectionOf,
{
    type FullType = <T::FullType as ConnectionOf>::Connection;

    fn selection() -> String {
        format!(
            "nodes {{ {} }} pageInfo {{ {} }}",
            T::selection(),
            PageInfo::selection()
        )
    }

    fn arguments() -> Vec<crate::field_selection::Argument> {
        T::arguments()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::types::{IssueLabel, IssueLabelConnection};
    // The trait and the derive.
    use crate::GraphQLFields;

    #[allow(dead_code)]
    #[derive(GraphQLFields)]
    #[graphql(full_type = IssueLabel)]
    struct LabelRow {
        name: Option<String>,
    }

    #[test]
    fn connection_selection_wraps_nodes_and_page_info() {
        assert_eq!(
            <Connection<LabelRow> as GraphQLFields>::selection(),
            "nodes { name } pageInfo { hasNextPage endCursor hasPreviousPage startCursor }"
        );
    }

    #[test]
    fn connection_full_type_is_the_parent_connection() {
        // Compile-time proof: Connection<LabelRow>'s full type is what `Issue.labels` holds.
        fn f<T: GraphQLFields<FullType = IssueLabelConnection>>() {}
        f::<Connection<LabelRow>>();
    }

    #[test]
    fn page_info_selects_all_four_fields() {
        assert_eq!(
            <PageInfo as GraphQLFields>::selection(),
            "hasNextPage endCursor hasPreviousPage startCursor"
        );
    }

    #[test]
    fn connection_default_needs_no_default_nodes() {
        struct NoDefault;
        let conn = Connection::<NoDefault>::default();
        assert!(conn.nodes.is_empty());
        assert!(!conn.page_info.has_next_page);
    }

    #[test]
    fn page_info_deserializes_camel_case() {
        let json = r#"{
            "hasNextPage": true,
            "endCursor": "abc123",
            "hasPreviousPage": false,
            "startCursor": "xyz"
        }"#;
        let pi: PageInfo = serde_json::from_str(json).unwrap();
        assert!(pi.has_next_page);
        assert_eq!(pi.end_cursor, Some("abc123".to_string()));
        assert_eq!(pi.has_previous_page, Some(false));
        assert_eq!(pi.start_cursor, Some("xyz".to_string()));
    }

    #[test]
    fn page_info_defaults() {
        let json = r#"{}"#;
        let pi: PageInfo = serde_json::from_str(json).unwrap();
        assert!(!pi.has_next_page);
        assert!(pi.end_cursor.is_none());
        assert!(pi.has_previous_page.is_none());
        assert!(pi.start_cursor.is_none());
    }

    #[test]
    fn connection_deserializes_with_nodes() {
        let json = r#"{
            "nodes": [{"value": 1}, {"value": 2}],
            "pageInfo": {"hasNextPage": true, "endCursor": "cur"}
        }"#;
        let conn: Connection<serde_json::Value> = serde_json::from_str(json).unwrap();
        assert_eq!(conn.nodes.len(), 2);
        assert!(conn.page_info.has_next_page);
        assert_eq!(conn.page_info.end_cursor, Some("cur".to_string()));
    }

    #[test]
    fn connection_deserializes_empty_nodes() {
        let json = r#"{
            "nodes": [],
            "pageInfo": {"hasNextPage": false}
        }"#;
        let conn: Connection<serde_json::Value> = serde_json::from_str(json).unwrap();
        assert!(conn.nodes.is_empty());
        assert!(!conn.page_info.has_next_page);
    }

    #[test]
    fn connection_defaults_when_missing() {
        let json = r#"{}"#;
        let conn: Connection<serde_json::Value> = serde_json::from_str(json).unwrap();
        assert!(conn.nodes.is_empty());
        assert!(!conn.page_info.has_next_page);
    }

    #[test]
    fn page_info_serializes_camel_case() {
        let pi = PageInfo {
            has_next_page: true,
            end_cursor: Some("abc".to_string()),
            has_previous_page: Some(false),
            start_cursor: None,
        };
        let json = serde_json::to_value(&pi).unwrap();
        assert_eq!(json["hasNextPage"], true);
        assert_eq!(json["endCursor"], "abc");
    }
}
