// A pinned parameter is checked like a concrete lean type: `Issue.comments` holds
// comments, not users.
use lineark_sdk::generated::types::{Issue, User};
use lineark_sdk::{Connection, GraphQLFields};

#[derive(GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueWith<C: GraphQLFields<FullType = User>> {
    identifier: Option<String>,
    #[graphql(nested)]
    comments: Connection<C>,
}

fn main() {}
