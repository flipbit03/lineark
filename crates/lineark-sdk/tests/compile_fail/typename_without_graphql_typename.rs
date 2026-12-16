// A field read from `__typename` must say `#[graphql(typename)]`, or the selection
// asks for `typename`, which Linear rejects.
#![allow(unused_imports)]
use lineark_sdk::generated::types::Notification;
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Notification)]
struct MentionRow {
    #[serde(rename = "__typename")]
    typename: Option<String>,
    id: Option<String>,
}

fn main() {}
