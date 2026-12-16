//! Cursor-based pagination types.
//!
//! Linear uses Relay-style connections. [`Connection`] wraps a page of nodes
//! with [`PageInfo`] for cursor-based traversal.
//!
//! Both implement [`GraphQLFields`], so a lean type can hold a nested
//! connection: `#[graphql(nested)] labels: Connection<LabelRow>` selects
//! `labels { nodes { … } pageInfo { … } }`.
//!
//! Every generated connection builder (`client.issues()`, `client.comments()`, …)
//! also reads past the first page: `.all(cap)` returns every node up to `cap` as a
//! [`Collected`], and `.pages()` hands out one page at a time as [`Pages`]. Both
//! page forward with `after`, starting from the builder's own `after`, and each
//! request asks for the builder's `first` (else Linear's default, 50).

use crate::error::LinearError;
use crate::field_selection::{ConnectionOf, GraphQLFields};
use serde::{Deserialize, Serialize};
use std::future::Future;

/// Relay-style page info for cursor-based pagination.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PageInfo {
    pub has_next_page: bool,
    pub end_cursor: Option<String>,
    pub has_previous_page: Option<bool>,
    pub start_cursor: Option<String>,
}

impl PageInfo {
    /// The cursor of the next page: `end_cursor` when `has_next_page`, else `None`
    /// (the last page, or a page without a cursor).
    pub fn next_cursor(&self) -> Option<&str> {
        if self.has_next_page {
            self.end_cursor.as_deref()
        } else {
            None
        }
    }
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

/// The nodes `.all(cap)` collected from a connection builder.
#[derive(Debug, Clone)]
pub struct Collected<T> {
    /// At most `cap` nodes, in the order Linear returned them.
    pub nodes: Vec<T>,
    /// True when `all()` stopped at the cap while more nodes existed (left in the
    /// last page it read, or on a next page). False when every node was returned.
    pub truncated: bool,
}

/// What `all()` and `pages()` need from a generated connection builder. Implemented
/// by codegen; not meant to be implemented or called by hand.
#[doc(hidden)]
pub trait PageSource {
    type Node;
    /// Whether the builder pages backward (`last` or `before` set).
    fn backward(&self) -> bool;
    /// The builder's `after`: the cursor the first page starts from.
    fn start_cursor(&self) -> Option<String>;
    /// One page, with the builder's arguments and `after` in place of its own.
    fn fetch_page(
        &self,
        after: Option<String>,
    ) -> impl Future<Output = Result<Connection<Self::Node>, LinearError>> + Send + '_;
}

fn backward_error() -> LinearError {
    LinearError::Internal("all()/pages() page forward; don't set last/before".into())
}

/// The pages of a connection, one request at a time: from a builder's `.pages()`.
///
/// Each [`next`](Self::next) sends one request (through the client's retries and
/// rate-limit handling) and returns that page; the next one starts from its
/// `endCursor`. It returns `None` after the last page and after the first error,
/// so the pages read before an error stay with the caller. Stop whenever you like:
/// nothing is fetched ahead.
///
/// ```no_run
/// # async fn f(client: &lineark_sdk::Client) -> Result<(), lineark_sdk::LinearError> {
/// use lineark_sdk::generated::types::Comment;
/// let mut pages = client.comments::<Comment>().first(100).pages();
/// while let Some(page) = pages.next().await {
///     let page = page?;
///     println!("{} comments", page.nodes.len());
/// }
/// # Ok(()) }
/// ```
///
/// It is not a `Stream`; wrap it with `futures::stream::unfold` to get one.
#[must_use]
pub struct Pages<S: PageSource> {
    source: S,
    /// The `after` of the next request.
    cursor: Option<String>,
    /// Returned by the next call instead of a request (a page that can't be followed).
    pending: Option<LinearError>,
    done: bool,
}

impl<S: PageSource> Pages<S> {
    #[doc(hidden)]
    pub fn new(source: S) -> Self {
        let cursor = source.start_cursor();
        Self {
            source,
            cursor,
            pending: None,
            done: false,
        }
    }

    /// The next page; `None` once the last page or an error was returned.
    ///
    /// After a page that says `hasNextPage` without an `endCursor`, or with the cursor
    /// it was requested with, the next call returns [`LinearError::Internal`] (it
    /// could only end in a partial list reported as complete, or in paging forever).
    ///
    /// With `last` or `before` set on the builder, the first call returns
    /// [`LinearError::Internal`] without sending a request: paging is forward only.
    pub async fn next(&mut self) -> Option<Result<Connection<S::Node>, LinearError>> {
        if self.done {
            return None;
        }
        if let Some(e) = self.pending.take() {
            self.done = true;
            return Some(Err(e));
        }
        if self.source.backward() {
            self.done = true;
            return Some(Err(backward_error()));
        }
        let sent = self.cursor.clone();
        let result = self.source.fetch_page(sent.clone()).await;
        let page = match result {
            Ok(page) => page,
            Err(e) => {
                self.done = true;
                return Some(Err(e));
            }
        };
        let info = &page.page_info;
        if !info.has_next_page {
            self.done = true;
            return Some(Ok(page));
        }
        // Linear says there is more but gives no way to get it, or hands back the
        // cursor it was just sent (which would page forever): this page is returned,
        // and the next call is an error rather than a partial list reported as
        // complete, or a loop.
        match info.end_cursor.as_deref() {
            None => {
                self.pending = Some(LinearError::Internal(
                    "Linear returned hasNextPage without an endCursor".to_string(),
                ));
            }
            Some(next) if sent.as_deref() == Some(next) => {
                self.pending = Some(LinearError::Internal(format!(
                    "Linear returned the same endCursor ({next}) twice"
                )));
            }
            Some(next) => self.cursor = Some(next.to_owned()),
        }
        Some(Ok(page))
    }
}

/// `.all(cap)` of a generated connection builder: every node up to `cap`.
///
/// A page that crosses the cap is cut, and `truncated` says whether nodes were left
/// (in that page, or on a next page). A cap of 0 sends no request and returns no
/// nodes, untruncated. The first error is returned and the nodes read so far are
/// dropped; use [`Pages`] to keep them.
#[doc(hidden)]
pub async fn collect_all<S: PageSource>(
    source: S,
    cap: usize,
) -> Result<Collected<S::Node>, LinearError> {
    if source.backward() {
        return Err(backward_error());
    }
    let mut nodes = Vec::new();
    if cap == 0 {
        return Ok(Collected {
            nodes,
            truncated: false,
        });
    }
    let mut pages = Pages::new(source);
    while let Some(page) = pages.next().await {
        let page = page?;
        // `has_next_page`, not `next_cursor()`: a page that says there is more but
        // has no cursor still means the list was cut.
        let more = page.page_info.has_next_page;
        let room = cap - nodes.len();
        if page.nodes.len() > room {
            nodes.extend(page.nodes.into_iter().take(room));
            return Ok(Collected {
                nodes,
                truncated: true,
            });
        }
        nodes.extend(page.nodes);
        if nodes.len() == cap {
            return Ok(Collected {
                nodes,
                truncated: more,
            });
        }
    }
    Ok(Collected {
        nodes,
        truncated: false,
    })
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

    fn page_info(has_next_page: bool, end_cursor: Option<&str>) -> PageInfo {
        PageInfo {
            has_next_page,
            end_cursor: end_cursor.map(String::from),
            ..PageInfo::default()
        }
    }

    #[test]
    fn next_cursor_is_end_cursor_when_there_is_a_next_page() {
        assert_eq!(page_info(true, Some("c1")).next_cursor(), Some("c1"));
    }

    #[test]
    fn next_cursor_is_none_on_the_last_page() {
        assert_eq!(page_info(false, Some("c1")).next_cursor(), None);
        assert_eq!(page_info(false, None).next_cursor(), None);
    }

    #[test]
    fn next_cursor_is_none_without_a_cursor() {
        assert_eq!(page_info(true, None).next_cursor(), None);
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
