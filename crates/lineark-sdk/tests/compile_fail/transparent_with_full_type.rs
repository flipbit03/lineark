// A `transparent` struct's full type is its field's: `full_type` is an error.
use lineark_sdk::{Connection, GraphQLFields};

#[derive(GraphQLFields)]
#[graphql(transparent, full_type = lineark_sdk::generated::types::IssueConnection)]
struct Nodes<T>(Connection<T>);

fn main() {}
