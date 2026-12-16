// A nested field's struct must have the schema type of the field as its
// `full_type`: `Issue.team` is a `Team`, not a `User`.
use lineark_sdk::generated::types::{Issue, User};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields)]
#[graphql(full_type = User)]
struct UserLean {
    id: Option<String>,
}

#[derive(GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    #[graphql(nested)]
    team: Option<UserLean>,
}

fn main() {}
