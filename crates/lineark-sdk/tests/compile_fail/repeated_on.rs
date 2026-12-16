// One `on` per field: a second one would silently replace the first.
#![allow(unused_imports)]
use lineark_sdk::generated::types::{IssueNotification, Notification, ProjectNotification};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Notification)]
struct MentionRow {
    id: Option<String>,
    #[graphql(on = IssueNotification, on = ProjectNotification)]
    actor_id: Option<String>,
}

fn main() {}
