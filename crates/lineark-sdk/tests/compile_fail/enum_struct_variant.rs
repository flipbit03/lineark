// Variants hold a lean type: struct variants aren't supported.
#![allow(unused_imports)]
use lineark_sdk::generated::types::Notification;
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
enum Inbox {
    IssueNotification { id: Option<String> },
    #[serde(other)]
    Other,
}

fn main() {}
