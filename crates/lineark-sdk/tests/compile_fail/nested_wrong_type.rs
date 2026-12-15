use lineark_sdk::generated::types::{Issue, User};
use lineark_sdk::GraphQLFields;
use serde::Deserialize;

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
struct UserLean {
    id: Option<String>,
}

#[derive(Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    #[graphql(nested)]
    team: Option<UserLean>,
}

fn main() {}
