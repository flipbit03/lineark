// `args(…)` is checked against the full type's field: it needs `full_type`.
use lineark_sdk::generated::types::IssueLabel;
use lineark_sdk::{Connection, GraphQLFields};

#[derive(GraphQLFields)]
#[graphql(full_type = IssueLabel)]
struct LabelRow {
    name: Option<String>,
}

#[derive(GraphQLFields)]
struct ReadIssue {
    id: Option<String>,
    #[graphql(nested, args(first = 250))]
    labels: Connection<LabelRow>,
}

fn main() {}
