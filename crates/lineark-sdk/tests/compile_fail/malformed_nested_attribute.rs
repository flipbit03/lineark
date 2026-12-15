#[allow(unused_imports)]
use lineark_sdk::generated::types::Issue;
use lineark_sdk::GraphQLFields;
use serde::Deserialize;

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    #[graphql(nested = true)]
    team: Option<TeamLean>,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = lineark_sdk::generated::types::Team)]
struct TeamLean {
    key: Option<String>,
}

fn main() {}
