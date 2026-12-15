#[allow(unused_imports)]
use lineark_sdk::generated::types::Issue;
use lineark_sdk::GraphQLFields;
use serde::Deserialize;

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    #[graphql(nestd)]
    title: Option<String>,
}

fn main() {}
