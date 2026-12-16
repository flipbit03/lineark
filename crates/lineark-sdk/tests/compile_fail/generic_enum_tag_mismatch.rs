// A generic enum's variant holding a pinned parameter (`V(I)`) has its serde tag
// checked against the pinned full type's name, as for a concrete lean type.
use lineark_sdk::generated::types::{IssueNotification, Notification};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(full_type = Notification)]
#[serde(tag = "__typename")]
enum Inbox<I: GraphQLFields<FullType = IssueNotification>> {
    Issue(I),
}

fn main() {}
