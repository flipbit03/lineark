// `full_type` can't be built from a type parameter: the field checks read the full
// type's fields, which generic code doesn't see. Wrappers use `transparent`.
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields)]
#[graphql(full_type = F)]
struct AnyRow<F> {
    id: Option<String>,
    full: Option<F>,
}

fn main() {}
