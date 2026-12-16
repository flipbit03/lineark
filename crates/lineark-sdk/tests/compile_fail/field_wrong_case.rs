// `field` is the schema field's exact GraphQL name: `assigned_issues` would find
// the generated struct's snake_case field, but Linear only knows `assignedIssues`.
use lineark_sdk::generated::types::{Issue, User};
use lineark_sdk::{Connection, GraphQLFields};

#[derive(serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRow {
    id: Option<String>,
}

#[derive(serde::Deserialize, GraphQLFields)]
#[graphql(full_type = User)]
#[serde(rename_all = "camelCase")]
struct ViewerIssues {
    #[graphql(field = "assigned_issues", nested, args(first = 1))]
    newest: Connection<IssueRow>,
}

fn main() {}
