// A value of the wrong type: `first` is an `Int`.
use lineark_sdk::generated::types::{Issue, IssueLabel};
use lineark_sdk::{Connection, GraphQLFields};

#[derive(GraphQLFields)]
#[graphql(full_type = IssueLabel)]
struct LabelRow {
    name: Option<String>,
}

#[derive(GraphQLFields)]
#[graphql(full_type = Issue)]
struct ReadIssue {
    id: Option<String>,
    #[graphql(nested, args(first = "many"))]
    labels: Connection<LabelRow>,
}

fn main() {
    let _ = ReadIssue::selection();
}
