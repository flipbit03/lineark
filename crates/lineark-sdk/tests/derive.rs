//! Positive tests for `#[derive(GraphQLFields)]`.
//!
//! Note: `GraphQLFields` is intentionally not imported here. The derive must
//! name the trait with a qualified path, as it does for `FieldCompatible`.

use lineark_sdk::generated::types::{Issue, IssueLabel, Team};
use serde::Deserialize;

#[allow(dead_code)]
#[derive(Deserialize, lineark_sdk::GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    id: Option<String>,
    #[graphql(nested)]
    team: Option<TeamLean>,
    #[graphql(nested)]
    labels: Option<LabelConn>,
}

#[allow(dead_code)]
#[derive(Deserialize, lineark_sdk::GraphQLFields)]
#[graphql(full_type = Team)]
struct TeamLean {
    key: Option<String>,
}

#[allow(dead_code)]
#[derive(Deserialize, lineark_sdk::GraphQLFields)]
#[graphql(full_type = lineark_sdk::generated::types::IssueLabelConnection)]
struct LabelConn {
    #[graphql(nested)]
    nodes: Vec<LabelLean>,
}

#[allow(dead_code)]
#[derive(Deserialize, lineark_sdk::GraphQLFields)]
#[graphql(full_type = IssueLabel)]
struct LabelLean {
    name: Option<String>,
}

#[test]
fn nested_selection_uses_inner_types() {
    assert_eq!(
        <IssueRow as lineark_sdk::GraphQLFields>::selection(),
        "id team { key } labels { nodes { name } }"
    );
}

#[test]
fn nested_full_type_matches_schema() {
    fn assert_full_type<T: lineark_sdk::GraphQLFields<FullType = Issue>>() {}
    assert_full_type::<IssueRow>();
}
