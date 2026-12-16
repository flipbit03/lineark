// A type from a `macro_rules!` `$t:ty` fragment is checked like one written out:
// `Issue.parent` is one issue (`Option<Box<Issue>>`), not a list.
use lineark_sdk::generated::types::Issue;
use lineark_sdk::GraphQLFields;

#[derive(GraphQLFields)]
#[graphql(full_type = Issue)]
struct IssueRef {
    id: Option<String>,
}

macro_rules! lean_issue {
    ($parent:ty) => {
        #[derive(GraphQLFields)]
        #[graphql(full_type = Issue)]
        struct IssueRow {
            #[graphql(nested)]
            parent: $parent,
        }
    };
}
lean_issue!(Vec<IssueRef>);

fn main() {}
