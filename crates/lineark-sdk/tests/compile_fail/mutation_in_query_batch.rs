// A query batch takes queries only: GraphQL can't mix a mutation into a query
// document, so adding one doesn't compile.
use lineark_sdk::Client;

fn main() {
    let client = Client::from_token("token").unwrap();
    let mut batch = client.query_batch();
    let _ = batch.add(client.comment_delete("c-1".to_string()));
}
