// A type parameter used in a nested field must pin its schema type: the nested
// check compares the field's schema type with the leaf's `FullType`, which generic
// code knows only through `C: GraphQLFields<FullType = …>`.
use lineark_sdk::{Connection, GraphQLFields};

#[derive(GraphQLFields)]
#[graphql(full_type = lineark_sdk::generated::types::Issue)]
struct IssueWith<C: GraphQLFields> {
    identifier: Option<String>,
    #[graphql(nested)]
    comments: Connection<C>,
}

fn main() {}
