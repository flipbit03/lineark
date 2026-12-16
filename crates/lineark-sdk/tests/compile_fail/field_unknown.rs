// `field = "…"` names a schema field: a misspelling is a compile error at the
// string, like a misspelled field name.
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
    #[graphql(field = "childrn", nested)]
    open_children: Connection<ChildRow>,
}

fn main() {}
