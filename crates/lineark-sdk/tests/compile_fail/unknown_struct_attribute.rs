// An unknown `#[graphql(…)]` key on a struct is an error (a misspelled `full_type`
// silently turned the field checks off).
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields)]
#[graphql(full_typ = Issue)]
struct IssueRow {
    id: Option<String>,
}

fn main() {}
