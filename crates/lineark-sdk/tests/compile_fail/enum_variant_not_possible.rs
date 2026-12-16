// A variant's lean type must have a possible type of the enum's full type as its
// full type: `Team` doesn't implement `Notification`.
use lineark_sdk::generated::types::{Notification, Team};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Team)]
struct TeamRow {
    key: Option<String>,
}

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
enum Inbox {
    Team(TeamRow),
    #[serde(other)]
    Other,
}

fn main() {}
