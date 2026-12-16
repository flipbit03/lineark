// `args(…)` are checked against the schema field `field` names, not the Rust
// field's name: `Issue.identifier` takes no arguments.
use lineark_sdk::generated::types::Issue;
use lineark_sdk::GraphQLFields;

#[derive(serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[serde(rename_all = "camelCase")]
struct IssueRow {
    #[graphql(field = "identifier", args(first = 1))]
    children: Option<String>,
}

fn main() {}
