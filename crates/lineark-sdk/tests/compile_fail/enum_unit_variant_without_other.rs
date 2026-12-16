// A unit variant must be the `#[serde(other)]` fallback.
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
#[serde(tag = "__typename")]
enum Inbox {
    IssueNotification(IssueNotifRow),
    ProjectNotification,
}

fn main() {}
