// Without `#[serde(tag = "__typename")]`, serde expects externally tagged JSON
// (`{"IssueNotification": {…}}`) and every response fails.
#![allow(unused_imports)]
use lineark_sdk::generated::types::{IssueNotification, Notification};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = IssueNotification)]
struct IssueNotifRow {
    id: Option<String>,
}

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Notification)]
enum Inbox {
    IssueNotification(IssueNotifRow),
}

fn main() {}
