// A variant's serde tag must equal its lean type's GraphQL type name: `Project`
// isn't `ProjectNotification`, so every project notification would become `Other`.
use lineark_sdk::generated::types::{Notification, ProjectNotification};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = ProjectNotification)]
struct ProjectNotifRow {
    id: Option<String>,
}

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
enum Inbox {
    Project(ProjectNotifRow),
    #[serde(other)]
    Other,
}

fn main() {}
