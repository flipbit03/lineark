#[allow(unused_imports)]
use lineark_sdk::generated::types::Issue;
use lineark_sdk::GraphQLFields;
use serde::Deserialize;

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_typ = Issue)]
struct IssueRow {
    id: Option<String>,
}

fn main() {}
