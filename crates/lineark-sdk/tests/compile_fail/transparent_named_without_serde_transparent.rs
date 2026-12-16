// A named one-field `transparent` struct selects its field's type in its own
// place, so serde must read it the same way: `#[serde(transparent)]` is required
// (without it serde expects `{ "inner": … }`).
use lineark_sdk::{Connection, GraphQLFields};

#[derive(GraphQLFields, serde::Deserialize)]
#[graphql(transparent)]
struct Nodes<T> {
    inner: Connection<T>,
}

fn main() {}
