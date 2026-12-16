// An argument the field doesn't take: `Issue.children` has `first`, not `firstt`.
use lineark_sdk::generated::types::{Issue, IssueLabel};
use lineark_sdk::{Connection, GraphQLFields};

#[derive(GraphQLFields)]
#[graphql(full_type = IssueLabel)]
struct LabelRow {
    name: Option<String>,
}

#[derive(GraphQLFields)]
#[graphql(full_type = Issue)]
struct ChildRow {
    id: Option<String>,
    #[graphql(nested, args(first = 5))]
    labels: Connection<LabelRow>,
}

#[derive(GraphQLFields)]
#[graphql(full_type = Issue)]
struct ReadIssue {
    id: Option<String>,
    #[graphql(nested, args(firstt = 5))]
    children: Connection<ChildRow>,
}

fn main() {
    let _ = ReadIssue::selection();
}
