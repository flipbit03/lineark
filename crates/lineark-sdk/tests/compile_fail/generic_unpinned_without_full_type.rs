// The pin is required without `full_type` too: `Connection<C>` itself needs `C`'s
// full type (to find its connection type).
use lineark_sdk::{Connection, GraphQLFields};

#[derive(GraphQLFields)]
struct Comments<C: GraphQLFields> {
    #[graphql(nested)]
    comments: Connection<C>,
}

fn main() {}
