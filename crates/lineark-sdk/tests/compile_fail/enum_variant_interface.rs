// `Notification` is a possible type of `Entity`, but an interface: `__typename`
// always names a concrete type, so this variant would never match.
#![allow(unused_imports)]
use lineark_sdk::generated::types::{Entity, Notification};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Notification)]
struct NotifRow {
    id: Option<String>,
}

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Entity)]
#[serde(tag = "__typename")]
enum Entities {
    Notification(NotifRow),
    #[serde(other)]
    Other,
}

fn main() {}
