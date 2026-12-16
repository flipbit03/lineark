// An unknown `#[graphql(…)]` key on a field is an error (it was silently ignored,
// and `team` was selected without a sub-selection).
#![allow(unused_imports)]
use lineark_sdk::generated::types::{Issue, Team};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields)]
#[graphql(full_type = Team)]
struct TeamRef {
    id: Option<String>,
}

#[derive(GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    #[graphql(nestd)]
    team: Option<TeamRef>,
}

fn main() {}
