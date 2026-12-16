// An `on` field is absent from every other type's JSON: it must be `Option<_>` or
// have `#[serde(default)]`.
#![allow(unused_imports)]
use lineark_sdk::generated::types::{IssueNotification, Notification};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Notification)]
#[serde(rename_all = "camelCase")]
struct MentionRow {
    id: Option<String>,
    #[graphql(on = IssueNotification)]
    comment_id: String,
}

fn main() {}
