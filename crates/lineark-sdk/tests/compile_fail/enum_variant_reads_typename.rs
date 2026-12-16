// The enum's serde tag consumes `__typename`, so a variant's lean type can't read
// it: deserializing would fail with "missing field `__typename`".
#![allow(unused_imports)]
use lineark_sdk::generated::types::{IssueNotification, Notification};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = IssueNotification)]
struct IssueNotifRow {
    #[graphql(typename)]
    #[serde(rename = "__typename")]
    kind: String,
    id: Option<String>,
}

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
enum Inbox {
    IssueNotification(IssueNotifRow),
    #[serde(other)]
    Other,
}

fn main() {}
