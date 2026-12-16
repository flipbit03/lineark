// `on = X` is checked against the full type's possible types: it needs `full_type`.
#![allow(unused_imports)]
use lineark_sdk::generated::types::IssueNotification;
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields)]
struct MentionRow {
    id: Option<String>,
    #[graphql(on = IssueNotification)]
    comment_id: Option<String>,
}

fn main() {}
