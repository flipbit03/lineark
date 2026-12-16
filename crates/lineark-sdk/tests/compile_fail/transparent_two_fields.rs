// `transparent` delegates to one field's type: two fields is an error.
use lineark_sdk::{Connection, GraphQLFields};

#[derive(GraphQLFields)]
#[graphql(transparent)]
struct Nodes<T>(Connection<T>, Option<String>);

fn main() {}
