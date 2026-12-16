// `#[graphql(typename)]` selects `__typename`; serde must read the field from it.
#![allow(unused_imports)]
use lineark_sdk::generated::types::Notification;
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Notification)]
struct MentionRow {
    #[graphql(typename)]
    kind: String,
    id: Option<String>,
}

fn main() {}
