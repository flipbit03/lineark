// `field` takes the schema field's name as a string literal (it may be a Rust
// keyword, like `type`).
use lineark_sdk::generated::types::Issue;
use lineark_sdk::{Connection, GraphQLFields};

#[derive(serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
struct ChildRow {
    id: Option<String>,
}

#[derive(serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[serde(rename_all = "camelCase")]
struct IssueChildren {
    #[graphql(field = children, nested)]
    open_children: Connection<ChildRow>,
}

fn main() {}
