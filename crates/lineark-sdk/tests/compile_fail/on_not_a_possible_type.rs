// `on = X` needs `X` to be a possible type of the full type: `Team` doesn't
// implement `Notification`.
use lineark_sdk::generated::types::{Notification, Team};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields)]
#[graphql(full_type = Notification)]
struct MentionRow {
    id: Option<String>,
    #[graphql(on = Team)]
    key: Option<String>,
}

fn main() {}
