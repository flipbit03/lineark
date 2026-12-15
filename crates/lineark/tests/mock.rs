//! CLI tests against a mock Linear (wiremock).
//!
//! The binary is built with the `test-hooks` feature (this target's
//! `required-features`), which lets `LINEARK_TEST_API_BASE` and
//! `LINEARK_TEST_UPLOADS_ORIGIN` point it at a local mock server. Release builds don't
//! contain the hook. Run with `cargo test -p lineark --features test-hooks --test mock`
//! (`make test` does).
//!
//! Use these tests for CLI behavior that depends on Linear's responses (errors, exit
//! codes, output shapes, paging); use online tests for what only the real API proves.

use assert_cmd::Command;
use serde_json::{json, Value};
use wiremock::matchers::method;
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

/// Start a mock Linear.
async fn mock_linear() -> MockServer {
    MockServer::start().await
}

/// `lineark` pointed at `server`: test token, JSON output, no retries (override
/// `LINEARK_MAX_RETRIES` to test them).
fn lineark_at(server: &MockServer) -> Command {
    #[allow(deprecated)]
    let mut cmd = Command::cargo_bin("lineark").unwrap();
    cmd.env("LINEARK_TEST_API_BASE", server.uri())
        .env("LINEARK_TEST_UPLOADS_ORIGIN", server.uri())
        .env("LINEARK_MAX_RETRIES", "0")
        .env("LINEARK_NO_BACKUP", "1")
        .env_remove("LINEAR_API_TOKEN")
        .args(["--api-token", "test-token", "--format", "json"]);
    cmd
}

/// A successful GraphQL response: `{"data": {data_path: json}}`.
fn graphql_ok(data_path: &str, json: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({ "data": { data_path: json } }))
}

/// A GraphQL error response with Linear's shape.
fn graphql_error(status: u16, code: &str, message: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({
        "data": null,
        "errors": [{
            "message": message,
            "extensions": { "code": code, "userPresentableMessage": message }
        }]
    }))
}

/// Matches a GraphQL request whose operation's first root field is `root`, so one
/// server can answer the several queries a command sends.
struct RootField(&'static str);

impl Match for RootField {
    fn matches(&self, request: &Request) -> bool {
        root_field(request).as_deref() == Some(self.0)
    }
}

fn gql_body_matches(operation_root: &'static str) -> RootField {
    RootField(operation_root)
}

/// The first root field of the request's operation (`query X($a: T) { teams(…) {…} }`
/// → `teams`). Assumes SDK-shaped documents: the first `{` opens the selection set
/// (no variable defaults with objects) and the root field has no alias.
fn root_field(request: &Request) -> Option<String> {
    let body: Value = serde_json::from_slice(&request.body).ok()?;
    let query = body.get("query")?.as_str()?;
    let rest = &query[query.find('{')? + 1..];
    let name: String = rest
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// The variables of the request whose root field is `root`.
async fn variables_of(server: &MockServer, root: &str) -> Value {
    let requests = server.received_requests().await.unwrap();
    let request = requests
        .iter()
        .find(|r| root_field(r).as_deref() == Some(root))
        .unwrap_or_else(|| panic!("no '{root}' request was sent"));
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    body["variables"].clone()
}

async fn answer(server: &MockServer, root: &'static str, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(wiremock::matchers::path("/graphql"))
        .and(gql_body_matches(root))
        .respond_with(response)
        .mount(server)
        .await;
}

fn stdout_json(output: &std::process::Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "lineark failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({e}): {stdout}"))
}

const TEAM_ID: &str = "6a3e4f41-6f8e-4b38-9d4e-2f4c3cf3c7a1";

// ── Tests ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn whoami_prints_viewer_json() {
    let server = mock_linear().await;
    answer(
        &server,
        "viewer",
        graphql_ok(
            "viewer",
            json!({
                "id": "u-1", "name": "Ada", "displayName": "ada", "email": "ada@example.com",
                "active": true, "organization": { "name": "Acme" }, "gitHubUserId": null
            }),
        ),
    )
    .await;

    let output = lineark_at(&server).arg("whoami").output().unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["id"], "u-1");
    assert_eq!(json["email"], "ada@example.com");
    assert_eq!(json["organization"]["name"], "Acme");

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].headers.get("authorization").unwrap(),
        "test-token"
    );
}

#[tokio::test]
async fn teams_list_prints_nodes() {
    let server = mock_linear().await;
    answer(
        &server,
        "teams",
        graphql_ok(
            "teams",
            json!({
                "nodes": [
                    { "id": TEAM_ID, "key": "ENG", "name": "Engineering" },
                    { "id": "t-2", "key": "OPS", "name": "Operations" }
                ],
                "pageInfo": { "hasNextPage": false, "endCursor": null }
            }),
        ),
    )
    .await;

    let output = lineark_at(&server)
        .args(["teams", "list"])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    let rows = json.as_array().expect("an array of teams");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["key"], "ENG");
    assert_eq!(rows[1]["name"], "Operations");
}

#[tokio::test]
async fn issue_read_not_found_exits_nonzero() {
    let server = mock_linear().await;
    answer(
        &server,
        "issue",
        graphql_error(200, "INPUT_ERROR", "Entity not found: Issue"),
    )
    .await;

    let output = lineark_at(&server)
        .args(["issues", "read", "0b9e7c37-7b8a-4f5e-9d61-3f1c2a6e8b40"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    // Today: exit 1 with Linear's message (#201 maps "not found" to its own code).
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains("Entity not found"), "stderr: {stderr}");
    assert!(output.stdout.is_empty());
}

#[tokio::test]
async fn issue_create_sends_expected_input() {
    let server = mock_linear().await;
    answer(
        &server,
        "teams",
        graphql_ok(
            "teams",
            json!({
                "nodes": [{ "id": TEAM_ID, "key": "ENG", "name": "Engineering" }],
                "pageInfo": { "hasNextPage": false, "endCursor": null }
            }),
        ),
    )
    .await;
    answer(
        &server,
        "issueCreate",
        graphql_ok(
            "issueCreate",
            json!({
                "success": true,
                "issue": { "id": "i-1", "identifier": "ENG-1", "title": "T", "priority": 2.0 }
            }),
        ),
    )
    .await;

    let output = lineark_at(&server)
        .args(["issues", "create", "T", "--team", "ENG", "-p", "2"])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["identifier"], "ENG-1");

    let input = &variables_of(&server, "issueCreate").await["input"];
    assert_eq!(
        input,
        &json!({ "title": "T", "teamId": TEAM_ID, "priority": 2 }),
        "the IssueCreateInput sent"
    );
}

#[tokio::test]
async fn embeds_download_writes_file() {
    let server = mock_linear().await;
    Mock::given(method("GET"))
        .and(wiremock::matchers::path("/files/pic.png"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(vec![0x89, b'P', b'N', b'G'])
                .insert_header("content-type", "image/png"),
        )
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("pic.png");

    let output = lineark_at(&server)
        .args(["embeds", "download"])
        .arg(format!("{}/files/pic.png", server.uri()))
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["path"], out.display().to_string());
    assert_eq!(std::fs::read(&out).unwrap(), vec![0x89, b'P', b'N', b'G']);

    // The mock is the uploads origin, so it's trusted with the token.
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        requests[0].headers.get("authorization").unwrap(),
        "test-token"
    );
}
