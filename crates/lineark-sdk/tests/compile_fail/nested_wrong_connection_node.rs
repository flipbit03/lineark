use lineark_sdk::generated::types::{Issue, IssueLabel};
use lineark_sdk::GraphQLFields;
use serde::Deserialize;

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = IssueLabel)]
struct LabelRow {
    id: Option<String>,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    #[graphql(nested)]
    labels: Option<LabelRow>,
}

fn main() {}
