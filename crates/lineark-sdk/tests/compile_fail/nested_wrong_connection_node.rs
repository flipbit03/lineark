// `Connection<Row>`'s full type is the connection of `Row`'s full type:
// `Issue.labels` is an `IssueLabelConnection`, not an `IssueConnection`.
use lineark_sdk::generated::types::Issue;
use lineark_sdk::{Connection, GraphQLFields};

#[derive(GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    id: Option<String>,
}

#[derive(GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueWithLabels {
    #[graphql(nested)]
    labels: Connection<IssueRow>,
}

fn main() {}
