// A nested field in an `on = X` fragment is checked against `X`'s field:
// `IssueNotification.issue` is an `Issue`, not a `User`.
use lineark_sdk::generated::types::{IssueNotification, Notification, User};
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields)]
#[graphql(full_type = User)]
struct UserLean {
    id: Option<String>,
}

#[derive(GraphQLFields)]
#[graphql(full_type = Notification)]
struct MentionRow {
    id: Option<String>,
    #[graphql(nested, on = IssueNotification)]
    issue: Option<UserLean>,
}

fn main() {}
