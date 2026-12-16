// Two fields with one response key (`fooBar` here, the camelCase of both names)
// are an error at the second: GraphQL merges same-key selections only when they
// are identical, and serde reads one key into one field.
#![allow(non_snake_case, unused_imports, unreachable_patterns)]
use lineark_sdk::generated::types::Issue;
use lineark_sdk::GraphQLFields;

#[derive(serde::Deserialize, GraphQLFields)]
#[graphql(full_type = Issue)]
#[serde(rename_all = "camelCase")]
struct IssueRow {
    #[graphql(field = "title")]
    foo_bar: Option<String>,
    #[graphql(field = "identifier")]
    fooBar: Option<String>,
}

fn main() {}
