// `Issue.identifier` takes no arguments.
use lineark_sdk::generated::types::Issue;
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields)]
#[graphql(full_type = Issue)]
struct ReadIssue {
    id: Option<String>,
    #[graphql(args(first = 5))]
    identifier: Option<String>,
}

fn main() {
    let _ = ReadIssue::selection();
}
