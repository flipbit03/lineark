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
    lineark_with_token(server, "test-token")
}

/// Like [`lineark_at`], with another `--api-token`.
fn lineark_with_token(server: &MockServer, token: &str) -> Command {
    #[allow(deprecated)]
    let mut cmd = Command::cargo_bin("lineark").unwrap();
    cmd.env("LINEARK_TEST_API_BASE", server.uri())
        .env("LINEARK_TEST_UPLOADS_ORIGIN", server.uri())
        .env("LINEARK_MAX_RETRIES", "0")
        .env("LINEARK_NO_BACKUP", "1")
        .env_remove("LINEAR_API_TOKEN")
        .args(["--api-token", token, "--format", "json"]);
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

/// `teams list --format human` prints a borderless table, pinned byte for byte.
#[tokio::test]
async fn teams_list_human_table() {
    let server = mock_linear().await;
    answer(
        &server,
        "teams",
        graphql_ok(
            "teams",
            json!({
                "nodes": [
                    { "id": TEAM_ID, "key": "ENG", "name": "Engineering" },
                    { "id": "t-2", "key": "OPS", "name": "Opérations 🚀" }
                ],
                "pageInfo": { "hasNextPage": false, "endCursor": null }
            }),
        ),
    )
    .await;

    #[allow(deprecated)]
    let output = Command::cargo_bin("lineark")
        .unwrap()
        .env("LINEARK_TEST_API_BASE", server.uri())
        .env("LINEARK_MAX_RETRIES", "0")
        .env_remove("LINEAR_API_TOKEN")
        .args([
            "--api-token",
            "test-token",
            "--format",
            "human",
            "teams",
            "list",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "stdout: {stdout}");
    assert_eq!(
        stdout,
        concat!(
            " id                                     key   name          \n",
            " 6a3e4f41-6f8e-4b38-9d4e-2f4c3cf3c7a1   ENG   Engineering   \n",
            " t-2                                    OPS   Opérations 🚀 \n",
        )
    );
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
    // Exit 5: not found (#201), with the CLI's message (#225).
    assert_eq!(output.status.code(), Some(5), "stderr: {stderr}");
    assert!(
        stderr.contains("Issue '0b9e7c37-7b8a-4f5e-9d61-3f1c2a6e8b40' not found"),
        "stderr: {stderr}"
    );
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
async fn issues_list_accepts_negative_duration_value() {
    let server = mock_linear().await;
    answer(
        &server,
        "issues",
        graphql_ok(
            "issues",
            json!({ "nodes": [], "pageInfo": { "hasNextPage": false, "endCursor": null } }),
        ),
    )
    .await;

    // `--updated-after -P7D`: clap must take `-P7D` as the value, not as a flag.
    let output = lineark_at(&server)
        .args([
            "issues",
            "list",
            "--updated-after",
            "-P7D",
            "--created-after=-P7D",
        ])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json, json!([]));

    let filter = &variables_of(&server, "issues").await["filter"];
    assert_eq!(filter["updatedAt"], json!({ "gte": "-P7D" }), "{filter}");
    assert_eq!(filter["createdAt"], json!({ "gte": "-P7D" }), "{filter}");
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

// ── Exit codes (#201) ────────────────────────────────────────────────────────

/// Answer every GraphQL request with `response`.
async fn answer_all(server: &MockServer, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(wiremock::matchers::path("/graphql"))
        .respond_with(response)
        .mount(server)
        .await;
}

/// Run `args` against a server answering every request with `response`; return the
/// exit code and stderr.
async fn exit_of(response: ResponseTemplate, args: &[&str]) -> (Option<i32>, String) {
    let server = mock_linear().await;
    answer_all(&server, response).await;
    let output = lineark_at(&server).args(args).output().unwrap();
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[tokio::test]
async fn exit_3_on_401() {
    let (code, stderr) = exit_of(
        ResponseTemplate::new(401).set_body_string("Unauthorized"),
        &["whoami"],
    )
    .await;
    assert_eq!(code, Some(3), "{stderr}");
}

#[tokio::test]
async fn exit_3_on_auth_code_200() {
    let (code, stderr) = exit_of(
        graphql_error(200, "AUTHENTICATION_ERROR", "Authentication required"),
        &["whoami"],
    )
    .await;
    assert_eq!(code, Some(3), "{stderr}");
}

#[test]
fn exit_3_on_missing_token() {
    let home = tempfile::tempdir().unwrap();
    #[allow(deprecated)]
    let output = Command::cargo_bin("lineark")
        .unwrap()
        .env("HOME", home.path())
        .env_remove("LINEAR_API_TOKEN")
        .args(["--format", "json", "whoami"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(3), "{stderr}");
}

#[tokio::test]
async fn exit_4_on_forbidden() {
    let (code, stderr) = exit_of(
        graphql_error(200, "FORBIDDEN", "You don't have access"),
        &["whoami"],
    )
    .await;
    assert_eq!(code, Some(4), "{stderr}");
}

#[tokio::test]
async fn exit_5_on_entity_not_found() {
    let (code, stderr) = exit_of(
        graphql_error(200, "INPUT_ERROR", "Entity not found: Issue"),
        &["issues", "read", "NOPE-1"],
    )
    .await;
    assert_eq!(code, Some(5), "{stderr}");
}

#[tokio::test]
async fn exit_5_on_cli_resolution() {
    let (code, stderr) = exit_of(
        graphql_ok(
            "teams",
            json!({
                "nodes": [{ "id": TEAM_ID, "key": "ENG", "name": "Engineering" }],
                "pageInfo": { "hasNextPage": false, "endCursor": null }
            }),
        ),
        &["issues", "create", "T", "--team", "NOPE"],
    )
    .await;
    assert_eq!(code, Some(5), "{stderr}");
    assert!(stderr.contains("Team 'NOPE' not found"), "{stderr}");
}

/// An identifier is looked up with `issue(id:)` (#225), so an unknown one is exit 5
/// with the CLI's message, and nothing is written.
#[tokio::test]
async fn exit_5_on_unknown_identifier() {
    let server = mock_linear().await;
    answer(
        &server,
        "issue",
        graphql_error(200, "INPUT_ERROR", "Entity not found: Issue"),
    )
    .await;
    let output = lineark_at(&server)
        .args(["issues", "update", "ENG-999", "-t", "x"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(5), "stderr: {stderr}");
    assert!(stderr.contains("Issue 'ENG-999' not found"), "{stderr}");
    assert!(all_variables_of(&server, "issueUpdate").await.is_empty());
    assert!(all_variables_of(&server, "searchIssues").await.is_empty());
}

#[tokio::test]
async fn exit_6_on_rate_limit() {
    let (code, stderr) = exit_of(
        graphql_error(400, "RATELIMITED", "Rate limit exceeded"),
        &["whoami"],
    )
    .await;
    assert_eq!(code, Some(6), "{stderr}");
}

#[tokio::test]
async fn exit_7_on_validation() {
    let (code, stderr) = exit_of(
        graphql_error(400, "GRAPHQL_VALIDATION_FAILED", "Cannot query field"),
        &["whoami"],
    )
    .await;
    assert_eq!(code, Some(7), "{stderr}");
}

#[tokio::test]
async fn exit_7_on_input_error() {
    let (code, stderr) = exit_of(
        graphql_error(200, "INPUT_ERROR", "Argument Validation Error"),
        &["whoami"],
    )
    .await;
    assert_eq!(code, Some(7), "{stderr}");
}

#[tokio::test]
async fn exit_1_on_500() {
    let (code, stderr) = exit_of(
        ResponseTemplate::new(500).set_body_string("<html>oops</html>"),
        &["whoami"],
    )
    .await;
    assert_eq!(code, Some(1), "{stderr}");
}

#[tokio::test]
async fn exit_1_on_mutation_failed() {
    let (code, stderr) = exit_of(
        graphql_ok("commentDelete", json!({ "success": false })),
        &["comments", "delete", "6f6a1c1e-1b9a-4c3e-9a3e-2b1a9c8d7e6f"],
    )
    .await;
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains("returned success: false"), "{stderr}");
}

#[tokio::test]
async fn delete_prints_success_and_entity_id() {
    // The SDK returns the typed `DeletePayload` (with Linear's `lastSyncId`); the
    // command prints only `success` and `entityId`, as it always has.
    let server = mock_linear().await;
    Mock::given(method("POST"))
        .respond_with(graphql_ok(
            "issueLabelDelete",
            json!({ "lastSyncId": 1234.0, "success": true, "entityId": "label-1" }),
        ))
        .mount(&server)
        .await;
    let output = lineark_at(&server)
        .args(["labels", "delete", "label-1"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    let printed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(printed, json!({ "success": true, "entityId": "label-1" }));
}

#[tokio::test]
async fn wrapped_download_error_keeps_text_and_class() {
    let server = mock_linear().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404).set_body_string("missing"))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let output = lineark_at(&server)
        .args(["embeds", "download"])
        .arg(format!("{}/files/gone.png", server.uri()))
        .arg("--output")
        .arg(dir.path().join("gone.png"))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(5), "{stderr}");
    assert!(
        stderr.contains("Error: Download failed: HTTP error 404: missing"),
        "{stderr}"
    );
}

#[tokio::test]
async fn mention_hint_keeps_text_and_class() {
    let (code, stderr) = exit_of(
        graphql_error(200, "INPUT_ERROR", "Cannot mention multiple app users"),
        &[
            "comments",
            "create",
            "6f6a1c1e-1b9a-4c3e-9a3e-2b1a9c8d7e6f",
            "--body",
            "hi @bot",
        ],
    )
    .await;
    assert_eq!(code, Some(7), "{stderr}");
    assert!(stderr.contains("hint: Linear reads \"@name\""), "{stderr}");
}

// ── Streaming downloads (#202) ───────────────────────────────────────────────

#[tokio::test]
async fn embeds_download_streams_large_file() {
    const SIZE: usize = 150 * 1024 * 1024;
    let server = mock_linear().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![7u8; SIZE]))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("big.bin");
    let output = lineark_at(&server)
        .args(["embeds", "download"])
        .arg(format!("{}/files/big.bin", server.uri()))
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["size"], SIZE as u64);
    assert_eq!(std::fs::metadata(&out).unwrap().len(), SIZE as u64);
    assert!(!dir.path().join("big.bin.part").exists());
}

// Multi-thread: the raw server task must run while `output()` blocks this thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embeds_download_failure_leaves_no_file() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // Promises 1 MiB, sends 512 KiB, then closes: a truncated transfer.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let _ = sock
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1048576\r\n\r\n")
            .await;
        let _ = sock.write_all(&vec![1u8; 512 * 1024]).await;
        let _ = sock.shutdown().await;
    });
    let server = mock_linear().await;
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("cut.bin");
    let output = lineark_at(&server)
        .env("LINEARK_TEST_UPLOADS_ORIGIN", format!("http://{addr}"))
        .args(["embeds", "download"])
        .arg(format!("http://{addr}/files/cut.bin"))
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("Download failed"), "{stderr}");
    assert!(!out.exists(), "no file under the final name");
    assert!(!dir.path().join("cut.bin.part").exists(), "no .part left");
}

// ── LINEARK_DEBUG (#203) ─────────────────────────────────────────────────────

fn viewer_ok() -> ResponseTemplate {
    graphql_ok(
        "viewer",
        json!({
            "id": "u-1", "name": "Ada", "displayName": "ada", "email": "ada@example.com",
            "active": true, "organization": { "name": "Acme" }, "gitHubUserId": null
        }),
    )
    .append_header("X-Complexity", "3")
}

async fn whoami_with_debug(value: Option<&str>) -> (String, String) {
    let server = mock_linear().await;
    answer(&server, "viewer", viewer_ok()).await;
    let mut cmd = lineark_at(&server);
    match value {
        Some(v) => cmd.env("LINEARK_DEBUG", v),
        None => cmd.env_remove("LINEARK_DEBUG"),
    };
    let output = cmd.arg("whoami").output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let json = stdout_json(&output);
    (json.to_string(), stderr)
}

#[tokio::test]
async fn debug_off_prints_nothing_extra() {
    let (stdout, stderr) = whoami_with_debug(None).await;
    assert!(stderr.is_empty(), "{stderr}");
    assert!(stdout.contains("ada@example.com"));
}

#[tokio::test]
async fn debug_on_prints_operation_line() {
    let (stdout, stderr) = whoami_with_debug(Some("1")).await;
    assert!(
        stderr.contains("graphql.operation.name=Viewer_"),
        "{stderr}"
    );
    assert!(stderr.contains("http.response.status_code=200"), "{stderr}");
    assert!(stderr.contains("lineark.attempts=1"), "{stderr}");
    assert!(stderr.contains("lineark.complexity=3"), "{stderr}");
    // The request's duration (span timing).
    assert!(
        stderr.contains("time.busy=") && stderr.contains("time.idle="),
        "{stderr}"
    );
    assert!(stdout.contains("ada@example.com"), "stdout stays JSON");
}

#[tokio::test]
async fn debug_on_prints_retry_warning() {
    let server = mock_linear().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    answer(&server, "viewer", viewer_ok()).await;
    let output = lineark_at(&server)
        .env("LINEARK_DEBUG", "1")
        .env("LINEARK_MAX_RETRIES", "1")
        .arg("whoami")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(
        stderr.matches("retrying Linear request").count(),
        1,
        "{stderr}"
    );
    assert!(stderr.contains("lineark.attempts=2"), "{stderr}");
}

#[tokio::test]
async fn debug_never_prints_token_or_input() {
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
            json!({ "success": true, "issue": { "id": "i-1", "identifier": "ENG-1", "title": "PRIVATE TITLE" } }),
        ),
    )
    .await;
    let output = lineark_with_token(&server, "lin_api_SECRET")
        .env("LINEARK_DEBUG", "1")
        .args(["issues", "create", "PRIVATE TITLE", "--team", "ENG"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("lineark.graphql"), "debug was on: {stderr}");
    assert!(!stderr.contains("SECRET"), "{stderr}");
    assert!(!stderr.contains("PRIVATE TITLE"), "{stderr}");
}

#[tokio::test]
async fn debug_values() {
    for (value, on) in [
        ("true", true),
        ("TRUE", true),
        (" 1 ", true),
        ("0", false),
        ("yes", false),
    ] {
        let (_, stderr) = whoami_with_debug(Some(value)).await;
        assert_eq!(
            stderr.contains("lineark.graphql"),
            on,
            "LINEARK_DEBUG={value:?}: {stderr}"
        );
    }
}

#[tokio::test]
async fn cli_sends_its_user_agent() {
    let server = mock_linear().await;
    answer(&server, "viewer", viewer_ok()).await;
    let output = lineark_at(&server).arg("whoami").output().unwrap();
    stdout_json(&output);
    let v = env!("CARGO_PKG_VERSION");
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        requests[0].headers.get("user-agent").unwrap(),
        format!("lineark/{v} lineark-sdk/{v}").as_str()
    );
}

// ── Read output shapes (#212) ───────────────────────────────────────────────

/// Linear's page info for a nested connection that fits one page.
fn one_page() -> Value {
    json!({ "hasNextPage": false, "endCursor": "c-end", "hasPreviousPage": false, "startCursor": "c-start" })
}

/// Run `args` against a mock answering `root` with `data`, and return stdout as text.
async fn read_stdout(root: &'static str, data: Value, args: &[&str]) -> String {
    let server = mock_linear().await;
    answer(&server, root, graphql_ok(root, data)).await;
    let output = lineark_at(&server).args(args).output().unwrap();
    stdout_json(&output);
    String::from_utf8(output.stdout).unwrap()
}

const ISSUE_ID: &str = "0b9e7c37-7b8a-4f5e-9d61-3f1c2a6e8b40";

/// `issues read` prints each nested list as a plain array. Pinned to the bytes
/// `origin/main` printed before #212 moved the lists to `Nodes<T>`.
#[tokio::test]
async fn issues_read_json_shape_is_unchanged() {
    let state = json!({ "id": "s-1", "name": "In Progress" });
    let issue = json!({
        "id": ISSUE_ID,
        "identifier": "ENG-7",
        "title": "Fix the thing",
        "description": "It is broken.",
        "priorityLabel": "High",
        "estimate": 3.0,
        "url": "https://linear.app/acme/issue/ENG-7",
        "createdAt": "2026-01-02T03:04:05.000Z",
        "updatedAt": "2026-01-03T03:04:05.000Z",
        "archivedAt": null,
        "completedAt": null,
        "canceledAt": null,
        "sortOrder": -12.5,
        "prioritySortOrder": 4.0,
        "subIssueSortOrder": null,
        "state": state,
        "assignee": { "id": "u-1", "name": "Ada", "email": "ada@example.com" },
        "team": { "id": TEAM_ID, "name": "Engineering", "key": "ENG" },
        "project": null,
        "projectMilestone": { "id": "m-1", "name": "Beta" },
        "cycle": { "id": "cy-1", "name": null, "number": 4.0 },
        "parent": { "id": "p-1", "identifier": "ENG-1", "title": "Epic" },
        "creator": { "id": "u-2", "name": "Grace" },
        "botActor": null,
        "attachments": {
            "nodes": [
                { "title": "PR #9", "url": "https://github.com/acme/app/pull/9", "sourceType": "github" }
            ],
            "pageInfo": one_page()
        },
        "labels": {
            "nodes": [{ "name": "Bug" }, { "name": "Backend" }],
            "pageInfo": one_page()
        },
        "relations": {
            "nodes": [{
                "id": "r-1",
                "type": "blocks",
                "issue": { "id": ISSUE_ID, "identifier": "ENG-7", "title": "Fix the thing" },
                "relatedIssue": { "id": "i-9", "identifier": "ENG-9", "title": "Ship it" }
            }],
            "pageInfo": one_page()
        },
        "inverseRelations": { "nodes": [], "pageInfo": one_page() },
        "children": {
            "nodes": [
                {
                    "identifier": "ENG-8", "title": "Part one", "sortOrder": 1.0,
                    "prioritySortOrder": 2.0, "subIssueSortOrder": 0.5, "state": state
                },
                {
                    "identifier": "ENG-10", "title": "Part two", "sortOrder": null,
                    "prioritySortOrder": null, "subIssueSortOrder": null, "state": null
                }
            ],
            "pageInfo": one_page()
        },
        "comments": {
            "nodes": [
                {
                    "id": "c-1", "body": "Looks good",
                    "user": { "id": "u-2", "name": "Grace", "email": "grace@example.com" },
                    "createdAt": "2026-01-04T00:00:00.000Z"
                },
                { "id": "c-2", "body": "From a bot", "user": null, "createdAt": "2026-01-05T00:00:00.000Z" }
            ],
            "pageInfo": one_page()
        }
    });
    let stdout = read_stdout("issue", issue, &["issues", "read", ISSUE_ID]).await;
    assert_eq!(stdout, ISSUES_READ_JSON);
}

/// `issues read <identifier>` is one `issue(id:)` request, no search (#225).
#[tokio::test]
async fn issues_read_identifier_sends_one_request() {
    let server = mock_linear().await;
    answer(
        &server,
        "issue",
        graphql_ok(
            "issue",
            json!({ "id": ISSUE_ID, "identifier": "ENG-7", "title": "Fix the thing" }),
        ),
    )
    .await;
    let output = lineark_at(&server)
        .args(["issues", "read", "ENG-7"])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["identifier"], "ENG-7");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("Note:"), "{stderr}");

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "exactly one request");
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let query = body["query"].as_str().unwrap();
    assert!(query.contains("issue(id: $id)"), "{query}");
    assert!(!query.contains("searchIssues"), "{query}");
    assert_eq!(body["variables"]["id"], "ENG-7");
}

/// A lowercase identifier is sent uppercased (team keys are), and the same issue in
/// another case is no move.
#[tokio::test]
async fn issues_read_lowercase_identifier_is_sent_uppercase() {
    let server = mock_linear().await;
    answer(
        &server,
        "issue",
        graphql_ok(
            "issue",
            json!({ "id": ISSUE_ID, "identifier": "ENG-7", "title": "Fix the thing" }),
        ),
    )
    .await;
    let output = lineark_at(&server)
        .args(["issues", "read", " eng-7 "])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["identifier"], "ENG-7");
    assert_eq!(variables_of(&server, "issue").await["id"], "ENG-7");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("Note:"), "{stderr}");
}

/// A malformed identifier, which Linear refuses as an argument, names no issue:
/// exit 5 with the CLI's message, as before #225.
#[tokio::test]
async fn exit_5_on_malformed_identifier() {
    let (code, stderr) = exit_of(
        ResponseTemplate::new(200).set_body_json(json!({
            "data": null,
            "errors": [{
                "message": "Argument Validation Error",
                "path": ["issue"],
                "extensions": { "code": "INPUT_ERROR" }
            }]
        })),
        &["issues", "read", "NOPE-12x"],
    )
    .await;
    assert_eq!(code, Some(5), "{stderr}");
    assert!(stderr.contains("Issue 'NOPE-12x' not found"), "{stderr}");
}

/// A not-found error nested in the selection isn't the issue: Linear's error passes
/// through (its own class), not "Issue '…' not found".
#[tokio::test]
async fn issues_read_nested_not_found_passes_through() {
    let (code, stderr) = exit_of(
        ResponseTemplate::new(200).set_body_json(json!({
            "data": { "issue": null },
            "errors": [{
                "message": "Entity not found: Project",
                "path": ["issue", "project"],
                "extensions": { "code": "INPUT_ERROR" }
            }]
        })),
        &["issues", "read", "ENG-7"],
    )
    .await;
    assert!(stderr.contains("Entity not found: Project"), "{stderr}");
    assert!(!stderr.contains("Issue 'ENG-7' not found"), "{stderr}");
    assert_eq!(code, Some(5), "{stderr}");
}

/// `issues reorder` looks its issues up like every other command: an unknown one is
/// exit 5 with the CLI's message, and nothing is written.
#[tokio::test]
async fn issues_reorder_unknown_issue_exits_5() {
    let server = mock_linear().await;
    answer(
        &server,
        "issue",
        graphql_error(200, "INPUT_ERROR", "Entity not found: Issue"),
    )
    .await;
    let output = lineark_at(&server)
        .args(["issues", "reorder", "eng-1", "ENG-2"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(5), "stderr: {stderr}");
    assert!(stderr.contains("Issue 'eng-1' not found"), "{stderr}");
    assert!(all_variables_of(&server, "issueUpdate").await.is_empty());
}

/// A moved issue's old identifier resolves to its new one; stderr says so, stdout
/// is the issue as Linear returns it.
#[tokio::test]
async fn issues_read_moved_identifier_notes_new_one() {
    let server = mock_linear().await;
    answer(
        &server,
        "issue",
        graphql_ok(
            "issue",
            json!({ "id": ISSUE_ID, "identifier": "OPS-4", "title": "Moved" }),
        ),
    )
    .await;
    let output = lineark_at(&server)
        .args(["issues", "read", "ENG-12"])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["identifier"], "OPS-4");
    assert_eq!(variables_of(&server, "issue").await["id"], "ENG-12");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr
            .matches("Note: ENG-12 is now OPS-4 (moved between teams).")
            .count(),
        1,
        "{stderr}"
    );
}

/// `issues read` asks for 250 entries per list and says on stderr which lists have
/// more; stdout stays the plain JSON.
#[tokio::test]
async fn issues_read_notes_cut_lists_on_stderr() {
    let server = mock_linear().await;
    let more = json!({ "hasNextPage": true, "endCursor": "c-250" });
    let issue = json!({
        "id": ISSUE_ID,
        "identifier": "ENG-7",
        "comments": { "nodes": [{ "id": "c-1", "body": "first" }], "pageInfo": more },
        "children": { "nodes": [], "pageInfo": one_page() },
        "attachments": { "nodes": [], "pageInfo": more }
    });
    answer(&server, "issue", graphql_ok("issue", issue)).await;
    let output = lineark_at(&server)
        .args(["issues", "read", ISSUE_ID])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["comments"][0]["body"], "first");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr,
        "Note: showing the first 250 comments of ENG-7.\n\
         Note: showing the first 250 attachments of ENG-7.\n"
    );

    // Every list but the labels' gets `first: 250`, declared as a variable.
    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let query = body["query"].as_str().unwrap();
    for list in [
        "attachments",
        "labels",
        "relations",
        "inverseRelations",
        "children",
        "comments",
    ] {
        let var = body["variables"]
            .as_object()
            .unwrap()
            .iter()
            .find(|(k, _)| k.starts_with(&format!("{list}_")) && k.ends_with("_first"))
            .unwrap_or_else(|| panic!("no variable for {list}: {body}"));
        assert_eq!(var.1, 250, "{list}");
        assert!(query.contains(&format!("${}: Int", var.0)), "{query}");
        assert!(
            query.contains(&format!("{list}(first: ${})", var.0)),
            "{query}"
        );
    }
}

const ISSUES_READ_JSON: &str = r##"{
  "id": "0b9e7c37-7b8a-4f5e-9d61-3f1c2a6e8b40",
  "identifier": "ENG-7",
  "title": "Fix the thing",
  "description": "It is broken.",
  "priority": "High",
  "estimate": 3.0,
  "url": "https://linear.app/acme/issue/ENG-7",
  "createdAt": "2026-01-02T03:04:05.000Z",
  "updatedAt": "2026-01-03T03:04:05.000Z",
  "archivedAt": null,
  "completedAt": null,
  "canceledAt": null,
  "sortOrder": -12.5,
  "prioritySortOrder": 4.0,
  "subIssueSortOrder": null,
  "state": {
    "id": "s-1",
    "name": "In Progress"
  },
  "assignee": {
    "id": "u-1",
    "name": "Ada",
    "email": "ada@example.com"
  },
  "team": {
    "id": "6a3e4f41-6f8e-4b38-9d4e-2f4c3cf3c7a1",
    "name": "Engineering",
    "key": "ENG"
  },
  "project": null,
  "projectMilestone": {
    "id": "m-1",
    "name": "Beta"
  },
  "cycle": {
    "id": "cy-1",
    "name": null,
    "number": 4.0
  },
  "parent": {
    "id": "p-1",
    "identifier": "ENG-1",
    "title": "Epic"
  },
  "creator": {
    "id": "u-2",
    "name": "Grace"
  },
  "botActor": null,
  "attachments": [
    {
      "title": "PR #9",
      "url": "https://github.com/acme/app/pull/9",
      "sourceType": "github"
    }
  ],
  "labels": [
    "Bug",
    "Backend"
  ],
  "relations": [
    {
      "id": "r-1",
      "type": "blocks",
      "issue": {
        "id": "0b9e7c37-7b8a-4f5e-9d61-3f1c2a6e8b40",
        "identifier": "ENG-7",
        "title": "Fix the thing"
      },
      "relatedIssue": {
        "id": "i-9",
        "identifier": "ENG-9",
        "title": "Ship it"
      }
    }
  ],
  "inverseRelations": [],
  "children": [
    {
      "identifier": "ENG-8",
      "title": "Part one",
      "sortOrder": 1.0,
      "prioritySortOrder": 2.0,
      "subIssueSortOrder": 0.5,
      "state": {
        "id": "s-1",
        "name": "In Progress"
      }
    },
    {
      "identifier": "ENG-10",
      "title": "Part two",
      "sortOrder": null,
      "prioritySortOrder": null,
      "subIssueSortOrder": null,
      "state": null
    }
  ],
  "comments": [
    {
      "id": "c-1",
      "body": "Looks good",
      "user": {
        "id": "u-2",
        "name": "Grace",
        "email": "grace@example.com"
      },
      "createdAt": "2026-01-04T00:00:00.000Z"
    },
    {
      "id": "c-2",
      "body": "From a bot",
      "user": null,
      "createdAt": "2026-01-05T00:00:00.000Z"
    }
  ]
}
"##;

/// `projects read` prints `members` and `teams` as plain arrays (pinned to `origin/main`'s
/// bytes before #212).
#[tokio::test]
async fn projects_read_json_shape_is_unchanged() {
    let project = json!({
        "id": "9f0c6a52-3c1b-4e7a-8a51-5d2a7b9c1e04",
        "name": "Launch",
        "slugId": "abc123",
        "description": "Ship v1",
        "priority": 2,
        "startDate": "2026-01-01",
        "targetDate": null,
        "url": "https://linear.app/acme/project/launch-abc123",
        "status": { "name": "In Progress" },
        "lead": { "id": "u-1", "name": "Ada", "displayName": "ada" },
        "members": {
            "nodes": [
                { "id": "u-1", "name": "Ada", "displayName": "ada" },
                { "id": "u-2", "name": "Grace", "displayName": null }
            ],
            "pageInfo": one_page()
        },
        "teams": { "nodes": [{ "key": "ENG", "name": "Engineering" }], "pageInfo": one_page() }
    });
    let stdout = read_stdout(
        "project",
        project,
        &["projects", "read", "9f0c6a52-3c1b-4e7a-8a51-5d2a7b9c1e04"],
    )
    .await;
    assert_eq!(stdout, PROJECTS_READ_JSON);
}

const PROJECTS_READ_JSON: &str = r##"{
  "id": "9f0c6a52-3c1b-4e7a-8a51-5d2a7b9c1e04",
  "name": "Launch",
  "slugId": "abc123",
  "description": "Ship v1",
  "priority": 2,
  "startDate": "2026-01-01",
  "targetDate": null,
  "url": "https://linear.app/acme/project/launch-abc123",
  "status": {
    "name": "In Progress"
  },
  "lead": {
    "id": "u-1",
    "name": "Ada",
    "displayName": "ada"
  },
  "members": [
    {
      "id": "u-1",
      "name": "Ada",
      "displayName": "ada"
    },
    {
      "id": "u-2",
      "name": "Grace",
      "displayName": null
    }
  ],
  "teams": [
    {
      "key": "ENG",
      "name": "Engineering"
    }
  ]
}
"##;

/// `teams read` prints `members` and `states` (sorted) as plain arrays (pinned to
/// `origin/main`'s bytes before #212).
#[tokio::test]
async fn teams_read_json_shape_is_unchanged() {
    let team = json!({
        "id": TEAM_ID,
        "key": "ENG",
        "name": "Engineering",
        "description": null,
        "icon": "Rocket",
        "color": "#5e6ad2",
        "private": false,
        "cyclesEnabled": true,
        "triageEnabled": false,
        "timezone": "Europe/Lisbon",
        "members": {
            "nodes": [{ "id": "u-1", "name": "Ada", "displayName": "ada" }],
            "pageInfo": one_page()
        },
        "defaultIssueState": { "id": "s-todo", "name": "Todo" },
        "triageIssueState": null,
        "states": {
            "nodes": [
                { "id": "s-done", "name": "Done", "type": "completed", "position": 3.0 },
                { "id": "s-todo", "name": "Todo", "type": "unstarted", "position": 1.0 },
                { "id": "s-back", "name": "Backlog", "type": "backlog", "position": 0.0 }
            ],
            "pageInfo": one_page()
        }
    });
    let stdout = read_stdout("team", team, &["teams", "read", TEAM_ID]).await;
    assert_eq!(stdout, TEAMS_READ_JSON);
}

const TEAMS_READ_JSON: &str = r##"{
  "id": "6a3e4f41-6f8e-4b38-9d4e-2f4c3cf3c7a1",
  "key": "ENG",
  "name": "Engineering",
  "description": null,
  "icon": "Rocket",
  "color": "#5e6ad2",
  "private": false,
  "cyclesEnabled": true,
  "triageEnabled": false,
  "timezone": "Europe/Lisbon",
  "members": [
    {
      "id": "u-1",
      "name": "Ada",
      "displayName": "ada"
    }
  ],
  "defaultIssueState": {
    "id": "s-todo",
    "name": "Todo"
  },
  "triageIssueState": null,
  "states": [
    {
      "id": "s-back",
      "name": "Backlog",
      "type": "backlog",
      "position": 0.0
    },
    {
      "id": "s-todo",
      "name": "Todo",
      "type": "unstarted",
      "position": 1.0
    },
    {
      "id": "s-done",
      "name": "Done",
      "type": "completed",
      "position": 3.0
    }
  ]
}
"##;

// ── Connections read inside their parent (#220) ─────────────────────────────

/// Answers `<root> { <field> { … } }` page by page: no `after` is page 0, `p<i>` is
/// page `i`; every page but the last says `hasNextPage` with `endCursor: p<i + 1>`.
struct PagedField {
    root: &'static str,
    field: &'static str,
    pages: Vec<Vec<Value>>,
}

impl wiremock::Respond for PagedField {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let index: usize = match body["variables"]["after"].as_str() {
            None => 0,
            Some(cursor) => cursor.strip_prefix('p').unwrap().parse().unwrap(),
        };
        let more = index + 1 < self.pages.len();
        let page_info = json!({
            "hasNextPage": more,
            "endCursor": more.then(|| format!("p{}", index + 1)),
        });
        ResponseTemplate::new(200).set_body_json(json!({ "data": { self.root: { self.field: {
            "nodes": self.pages[index],
            "pageInfo": page_info,
        } } } }))
    }
}

async fn answer_paged(
    server: &MockServer,
    root: &'static str,
    field: &'static str,
    pages: Vec<Vec<Value>>,
) {
    Mock::given(method("POST"))
        .and(wiremock::matchers::path("/graphql"))
        .and(gql_body_matches(root))
        .respond_with(PagedField { root, field, pages })
        .mount(server)
        .await;
}

/// The variables of every request whose root field is `root`, in order.
async fn all_variables_of(server: &MockServer, root: &str) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| root_field(r).as_deref() == Some(root))
        .map(|r| serde_json::from_slice::<Value>(&r.body).unwrap()["variables"].clone())
        .collect()
}

/// `issues history` reads every page of `issue(id) { history }` (here one entry per
/// page) and prints the same rows, in the same shape, oldest first.
#[tokio::test]
async fn issues_history_json_shape_is_unchanged() {
    let server = mock_linear().await;
    let newest = json!({
        "createdAt": "2026-01-03T00:00:00.000Z",
        "actor": { "id": "u-1", "name": "Ada" },
        "fromTitle": "Old", "toTitle": "New"
    });
    let oldest = json!({
        "createdAt": "2026-01-02T00:00:00.000Z",
        "actor": null,
        "botActor": { "name": "GitHub", "type": "github" },
        "fromState": { "id": "s-todo", "name": "Todo" },
        "toState": { "id": "s-done", "name": "Done" },
        "fromStateId": "s-todo", "toStateId": "s-done",
        "addedLabels": [{ "name": "Bug" }], "addedLabelIds": ["l-1"]
    });
    answer_paged(
        &server,
        "issue",
        "history",
        vec![vec![newest], vec![oldest]],
    )
    .await;
    let output = lineark_at(&server)
        .args(["issues", "history", "ENG-7", "--page-size", "1"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert_eq!(stdout, ISSUES_HISTORY_JSON);
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(
        all_variables_of(&server, "issue").await,
        [
            json!({ "id": "ENG-7", "first": 1 }),
            json!({ "id": "ENG-7", "first": 1, "after": "p1" }),
        ]
    );
}

const ISSUES_HISTORY_JSON: &str = r#"[
  {
    "at": "2026-01-02T00:00:00.000Z",
    "actor": "GitHub",
    "change": "state",
    "from": "Todo",
    "to": "Done"
  },
  {
    "at": "2026-01-02T00:00:00.000Z",
    "actor": "GitHub",
    "change": "labels",
    "from": [],
    "to": [
      "Bug"
    ]
  },
  {
    "at": "2026-01-03T00:00:00.000Z",
    "actor": "Ada",
    "change": "title",
    "from": "Old",
    "to": "New"
  }
]
"#;

/// `issues history` asks for 100 entries per page by default, and says on stderr
/// when it stops at 5000.
#[tokio::test]
async fn issues_history_notes_the_cap() {
    let server = mock_linear().await;
    let entry = json!({ "createdAt": "2026-01-02T00:00:00.000Z", "archived": true });
    answer_paged(
        &server,
        "issue",
        "history",
        vec![vec![entry; 5_000], vec![json!({})]],
    )
    .await;
    let output = lineark_at(&server)
        .args(["issues", "history", "ENG-7"])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json.as_array().unwrap().len(), 5_000);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr, "Note: stopped at 5000 history entries.\n");
    assert_eq!(variables_of(&server, "issue").await["first"], 100);
}

/// `comments list` pages the issue's own `comments` connection and sorts oldest first.
#[tokio::test]
async fn comments_list_pages_the_issue_connection() {
    let server = mock_linear().await;
    let comment = |id: &str, at: &str| json!({ "id": id, "body": id, "createdAt": at, "updatedAt": at, "user": null });
    answer_paged(
        &server,
        "issue",
        "comments",
        vec![
            vec![comment("c-2", "2026-01-03T00:00:00.000Z")],
            vec![comment("c-1", "2026-01-02T00:00:00.000Z")],
        ],
    )
    .await;
    let output = lineark_at(&server)
        .args(["comments", "list", ISSUE_ID, "--all", "--page-size", "1"])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    let ids: Vec<&str> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["c-1", "c-2"]);
    let sent = all_variables_of(&server, "issue").await;
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[1],
        json!({ "id": ISSUE_ID, "first": 1, "after": "p1" })
    );
}

/// `teams members remove` finds the membership on any page of the team's memberships.
#[tokio::test]
async fn teams_members_remove_finds_membership_on_a_later_page() {
    const USER_ID: &str = "3f0a9c1e-2b4d-4e6f-8a9b-0c1d2e3f4a5b";
    let server = mock_linear().await;
    let membership = |id: &str, user: &str| json!({ "id": id, "user": { "id": user } });
    answer_paged(
        &server,
        "team",
        "memberships",
        vec![
            vec![membership("m-1", "u-other")],
            vec![membership("m-2", USER_ID)],
        ],
    )
    .await;
    answer(
        &server,
        "teamMembershipDelete",
        graphql_ok(
            "teamMembershipDelete",
            json!({ "success": true, "entityId": "m-2" }),
        ),
    )
    .await;
    let output = lineark_at(&server)
        .args(["teams", "members", "remove", TEAM_ID, "--user", USER_ID])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["success"], true);
    assert_eq!(
        variables_of(&server, "teamMembershipDelete").await["id"],
        "m-2"
    );
    assert_eq!(
        all_variables_of(&server, "team").await,
        [
            json!({ "id": TEAM_ID, "first": 250 }),
            json!({ "id": TEAM_ID, "first": 250, "after": "p1" }),
        ]
    );
}

/// A user without a membership in the team is an error, after every page is read.
#[tokio::test]
async fn teams_members_remove_reports_a_non_member() {
    const USER_ID: &str = "3f0a9c1e-2b4d-4e6f-8a9b-0c1d2e3f4a5b";
    let server = mock_linear().await;
    answer_paged(
        &server,
        "team",
        "memberships",
        vec![vec![json!({ "id": "m-1", "user": { "id": "u-other" } })]],
    )
    .await;
    let output = lineark_at(&server)
        .args(["teams", "members", "remove", TEAM_ID, "--user", USER_ID])
        .output()
        .unwrap();
    // Exit 5: not found (the user isn't among the team's members).
    assert_eq!(output.status.code(), Some(5));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("User is not a member of this team"),
        "{stderr}"
    );
}

/// With `LINEARK_DEBUG=1`, each page of `issues history` is one span line named
/// after the nested builder (the online tests count these lines).
#[tokio::test]
async fn issues_history_debug_prints_one_line_per_page() {
    let server = mock_linear().await;
    let entry = json!({ "createdAt": "2026-01-02T00:00:00.000Z", "archived": true });
    answer_paged(
        &server,
        "issue",
        "history",
        vec![vec![entry.clone()], vec![entry.clone()], vec![entry]],
    )
    .await;
    let output = lineark_at(&server)
        .env("LINEARK_DEBUG", "1")
        .args(["issues", "history", "ENG-7", "--page-size", "1"])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json.as_array().unwrap().len(), 3);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines = stderr
        .lines()
        .filter(|l| l.contains("graphql.operation.name=HistoryOfIssue"))
        .count();
    assert_eq!(lines, 3, "{stderr}");
}

// ── Reactions and issue links (#223) ───────────────────────────────────────

const COMMENT_ID: &str = "5b1e2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const VIEWER_ID: &str = "u-viewer";

/// `viewer` answers with [`VIEWER_ID`].
async fn answer_viewer(server: &MockServer) {
    answer(
        server,
        "viewer",
        graphql_ok(
            "viewer",
            json!({ "id": VIEWER_ID, "name": "Ada", "displayName": "ada" }),
        ),
    )
    .await;
}

/// `comment` answers [`COMMENT_ID`] with these reactions (`(id, emoji, user id)`).
/// Linear stores standard emoji by canonical name (👍 as `+1`).
async fn answer_comment_reactions(server: &MockServer, reactions: &[(&str, &str, &str)]) {
    let reactions: Vec<Value> = reactions
        .iter()
        .map(|(id, emoji, user)| json!({ "id": id, "emoji": emoji, "user": { "id": user } }))
        .collect();
    answer(
        server,
        "comment",
        graphql_ok(
            "comment",
            json!({ "id": COMMENT_ID, "reactions": reactions }),
        ),
    )
    .await;
}

#[tokio::test]
async fn reactions_add_skips_existing() {
    // 👍, +1 and :thumbsup: all name the stored `+1`.
    for given in ["👍", "+1", ":thumbsup:"] {
        let server = mock_linear().await;
        answer_comment_reactions(&server, &[("r-mine", "+1", VIEWER_ID)]).await;
        answer_viewer(&server).await;

        let output = lineark_at(&server)
            .args(["reactions", "add", given, "--comment", COMMENT_ID])
            .output()
            .unwrap();
        let json = stdout_json(&output);
        assert_eq!(
            json,
            json!({
                "id": "r-mine",
                "emoji": "+1",
                "target": { "type": "comment", "id": COMMENT_ID }
            }),
            "{given}"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("already reacted"), "{given}: {stderr}");
        assert!(
            all_variables_of(&server, "reactionCreate").await.is_empty(),
            "{given}: no reactionCreate"
        );
    }
}

#[tokio::test]
async fn reactions_add_creates_with_the_given_emoji() {
    let server = mock_linear().await;
    // Someone else's 👍 doesn't count.
    answer_comment_reactions(&server, &[("r-other", "+1", "u-other")]).await;
    answer_viewer(&server).await;
    answer(
        &server,
        "reactionCreate",
        graphql_ok(
            "reactionCreate",
            json!({ "success": true, "reaction": { "id": "r-new", "emoji": "+1", "user": { "id": VIEWER_ID } } }),
        ),
    )
    .await;

    let output = lineark_at(&server)
        .args(["reactions", "add", "👍", "--comment", COMMENT_ID])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["id"], "r-new");
    assert_eq!(json["emoji"], "+1");
    assert_eq!(
        all_variables_of(&server, "reactionCreate").await,
        [json!({ "input": { "emoji": "👍", "commentId": COMMENT_ID } })]
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("Note:"), "stderr: {stderr}");
}

#[tokio::test]
async fn reactions_add_notes_the_stored_form_of_an_existing_reaction() {
    let server = mock_linear().await;
    // Linear knows `thumbs_up_alias` as the viewer's existing `+1`; the emoji table
    // doesn't, so the CLI sends the create and Linear returns the existing reaction.
    answer_comment_reactions(&server, &[("r-mine", "+1", VIEWER_ID)]).await;
    answer_viewer(&server).await;
    answer(
        &server,
        "reactionCreate",
        graphql_ok(
            "reactionCreate",
            json!({ "success": true, "reaction": { "id": "r-mine", "emoji": "+1", "user": { "id": VIEWER_ID } } }),
        ),
    )
    .await;

    let output = lineark_at(&server)
        .args([
            "reactions",
            "add",
            "thumbs_up_alias",
            "--comment",
            COMMENT_ID,
        ])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["id"], "r-mine");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("(stored as +1)"), "stderr: {stderr}");
}

#[tokio::test]
async fn reactions_remove_only_own() {
    let server = mock_linear().await;
    answer_comment_reactions(
        &server,
        &[("r-other", "+1", "u-other"), ("r-mine", "+1", VIEWER_ID)],
    )
    .await;
    answer_viewer(&server).await;
    answer(
        &server,
        "reactionDelete",
        graphql_ok(
            "reactionDelete",
            json!({ "success": true, "entityId": "r-mine" }),
        ),
    )
    .await;

    // 👍 matches the stored `+1`.
    let output = lineark_at(&server)
        .args(["reactions", "remove", "👍", "--comment", COMMENT_ID])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["id"], "r-mine");
    assert_eq!(json["emoji"], "+1");
    assert_eq!(json["target"]["type"], "comment");
    assert_eq!(
        all_variables_of(&server, "reactionDelete").await,
        [json!({ "id": "r-mine" })]
    );
}

#[tokio::test]
async fn reactions_remove_missing_is_noop() {
    let server = mock_linear().await;
    answer_comment_reactions(
        &server,
        &[("r-other", "+1", "u-other"), ("r-eyes", "eyes", VIEWER_ID)],
    )
    .await;
    answer_viewer(&server).await;

    let output = lineark_at(&server)
        .args(["reactions", "remove", "👍", "--comment", COMMENT_ID])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.contains(&format!(
            "Note: no 👍 reaction of yours on comment {COMMENT_ID}."
        )),
        "stderr: {stderr}"
    );
    // The note names the viewer's stored reactions, so the next try can use one.
    assert!(stderr.contains("eyes"), "stderr: {stderr}");
    assert!(output.stdout.is_empty());
    assert!(all_variables_of(&server, "reactionDelete").await.is_empty());
}

#[tokio::test]
async fn reactions_add_unknown_comment_exits_5() {
    let server = mock_linear().await;
    answer(
        &server,
        "comment",
        graphql_error(200, "INPUT_ERROR", "Entity not found: Comment"),
    )
    .await;
    answer_viewer(&server).await;

    let output = lineark_at(&server)
        .args(["reactions", "add", "👍", "--comment", COMMENT_ID])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(5), "stderr: {stderr}");
    assert!(stderr.contains("Entity not found"), "stderr: {stderr}");
    assert!(output.stdout.is_empty());
    assert!(all_variables_of(&server, "reactionCreate").await.is_empty());
}

/// `issue` answers both reads of `issues link|unlink`: the id lookup and the issue's
/// attachments with the URL (`(id, title)`, already filtered by Linear).
async fn answer_issue_attachments(server: &MockServer, url: &str, rows: &[(&str, &str)]) {
    let nodes: Vec<Value> = rows
        .iter()
        .map(|(id, title)| json!({ "id": id, "url": url, "title": title, "sourceType": "url" }))
        .collect();
    answer(
        server,
        "issue",
        graphql_ok(
            "issue",
            json!({
                "id": ISSUE_ID,
                "attachments": {
                    "nodes": nodes,
                    "pageInfo": { "hasNextPage": false, "endCursor": null }
                }
            }),
        ),
    )
    .await;
}

/// The variables of the `issue(id) { attachments }` request.
async fn attachments_read_of(server: &MockServer) -> Value {
    all_variables_of(server, "issue")
        .await
        .into_iter()
        .find(|v| v.get("filter").is_some())
        .expect("an attachments read with a filter")
}

#[tokio::test]
async fn issues_link_updates_title_of_existing() {
    const URL: &str = "https://github.com/org/repo/pull/12";
    let server = mock_linear().await;
    answer_issue_attachments(&server, URL, &[("a-1", "Old")]).await;
    answer(
        &server,
        "attachmentUpdate",
        graphql_ok(
            "attachmentUpdate",
            json!({
                "success": true,
                "attachment": { "id": "a-1", "url": URL, "title": "PR #12", "sourceType": "github" }
            }),
        ),
    )
    .await;

    // An identifier is looked up with `issue(id:)`, not the search index.
    let output = lineark_at(&server)
        .args(["issues", "link", "ENG-12", URL, "--title", "PR #12"])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(
        json,
        json!({ "id": "a-1", "url": URL, "title": "PR #12", "sourceType": "github" })
    );
    assert_eq!(
        all_variables_of(&server, "attachmentUpdate").await,
        [json!({ "id": "a-1", "input": { "title": "PR #12" } })]
    );
    assert!(all_variables_of(&server, "attachmentLinkURL")
        .await
        .is_empty());
    assert!(all_variables_of(&server, "searchIssues").await.is_empty());
    let read = attachments_read_of(&server).await;
    assert_eq!(read["id"], ISSUE_ID, "{read}");
    assert_eq!(read["filter"], json!({ "url": { "eq": URL } }), "{read}");
}

#[tokio::test]
async fn issues_link_creates_when_missing() {
    const URL: &str = "https://example.com/doc";
    let server = mock_linear().await;
    answer_issue_attachments(&server, URL, &[]).await;
    answer(
        &server,
        "attachmentLinkURL",
        graphql_ok(
            "attachmentLinkURL",
            json!({
                "success": true,
                "attachment": { "id": "a-new", "url": URL, "title": "Doc", "sourceType": "url" }
            }),
        ),
    )
    .await;

    let output = lineark_at(&server)
        .args(["issues", "link", ISSUE_ID, URL, "--title", "Doc"])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json["id"], "a-new");
    assert_eq!(
        all_variables_of(&server, "attachmentLinkURL").await,
        [json!({ "url": URL, "issueId": ISSUE_ID, "title": "Doc" })]
    );
}

#[tokio::test]
async fn issues_link_unknown_issue_exits_5() {
    let server = mock_linear().await;
    answer(
        &server,
        "issue",
        graphql_error(200, "INPUT_ERROR", "Entity not found: Issue"),
    )
    .await;

    let output = lineark_at(&server)
        .args(["issues", "link", ISSUE_ID, "https://example.com/doc"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(5), "stderr: {stderr}");
    assert!(all_variables_of(&server, "attachmentLinkURL")
        .await
        .is_empty());
}

#[tokio::test]
async fn issues_unlink_missing_is_noop() {
    const URL: &str = "https://example.com/doc";
    let server = mock_linear().await;
    answer_issue_attachments(&server, URL, &[]).await;

    let output = lineark_at(&server)
        .args(["issues", "unlink", ISSUE_ID, URL])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert!(output.stdout.is_empty(), "nothing on stdout for a no-op");
    assert!(stderr.contains("is not linked to"), "stderr: {stderr}");
    assert!(all_variables_of(&server, "attachmentDelete")
        .await
        .is_empty());
}

#[tokio::test]
async fn issues_unlink_reports_deleted_before_a_failure() {
    const URL: &str = "https://example.com/doc";
    let server = mock_linear().await;
    answer_issue_attachments(&server, URL, &[("a-1", "Doc"), ("a-2", "Doc")]).await;
    // The first delete succeeds, the second fails.
    Mock::given(method("POST"))
        .and(wiremock::matchers::path("/graphql"))
        .and(gql_body_matches("attachmentDelete"))
        .respond_with(graphql_ok(
            "attachmentDelete",
            json!({ "success": true, "entityId": "a-1" }),
        ))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    answer(
        &server,
        "attachmentDelete",
        graphql_error(200, "INPUT_ERROR", "Entity not found: Attachment"),
    )
    .await;

    let output = lineark_at(&server)
        .args(["issues", "unlink", ISSUE_ID, URL])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(5), "stderr: {stderr}");
    assert!(
        stderr.contains("Note: already removed: a-1."),
        "stderr: {stderr}"
    );
}

// ── Notifications ───────────────────────────────────────────────────────────

const NOTIF_1: &str = "0b7f1c2e-1111-4a6e-9a51-6f3f0d8e1a01";
const NOTIF_2: &str = "0b7f1c2e-2222-4a6e-9a51-6f3f0d8e1a02";
const NOTIF_3: &str = "0b7f1c2e-3333-4a6e-9a51-6f3f0d8e1a03";

/// A notification as a mutation returns it.
fn notification_node(id: &str, read_at: Value) -> Value {
    json!({
        "__typename": "IssueNotification", "id": id, "type": "issueMention",
        "createdAt": "2026-12-01T10:00:00.000Z", "readAt": read_at,
        "actor": { "id": "u-2", "name": "Grace", "email": "g@example.com" },
        "botActor": null, "externalUserActor": null,
        "issue": { "id": "i-1", "identifier": "ENG-1", "title": "Fix it" },
        "comment": null
    })
}

/// Answer `root` for the notification `id`: `inboxNotificationUpdate` (matched on
/// its `id` variable) or `notificationArchiveAll` (matched on `input.id`); success
/// with the requested notification, or Linear's not-found error.
async fn answer_notification_mutation(server: &MockServer, root: &'static str, id: &str, ok: bool) {
    let archive = root == "notificationArchiveAll";
    let node = notification_node(id, json!("2026-12-02T00:00:00.000Z"));
    let response = match (ok, archive) {
        (false, _) => graphql_error(200, "INPUT_ERROR", "Entity not found: Notification"),
        // The whole group: another notification first, so the CLI must pick by id.
        (true, true) => graphql_ok(
            root,
            json!({ "success": true, "notifications": [
                notification_node("n-same-group", json!("2026-12-02T00:00:00.000Z")),
                node
            ] }),
        ),
        (true, false) => graphql_ok(root, json!({ "success": true, "notification": node })),
    };
    let vars = if archive {
        json!({ "variables": { "input": { "id": id } } })
    } else {
        json!({ "variables": { "id": id } })
    };
    Mock::given(method("POST"))
        .and(wiremock::matchers::path("/graphql"))
        .and(gql_body_matches(root))
        .and(wiremock::matchers::body_partial_json(vars))
        .respond_with(response)
        .mount(server)
        .await;
}

#[tokio::test]
async fn notifications_list_maps_issue_and_project_rows() {
    let server = mock_linear().await;
    answer(
        &server,
        "inboxNotifications",
        graphql_ok(
            "inboxNotifications",
            json!({
                "nodes": [
                    {
                        "__typename": "IssueNotification", "id": "n-1", "type": "issueNewComment",
                        "createdAt": "2026-12-01T10:00:00.000Z", "readAt": null,
                        "actor": { "id": "u-2", "name": "Grace", "email": "g@example.com" },
                        "botActor": null, "externalUserActor": null,
                        "issue": { "id": "i-1", "identifier": "ENG-1", "title": "Fix it" },
                        "comment": { "id": "c-1", "body": "line one\nline two" }
                    },
                    {
                        "__typename": "ProjectNotification", "id": "n-2", "type": "projectUpdateCreated",
                        "createdAt": "2026-12-01T09:00:00.000Z", "readAt": "2026-12-01T11:00:00.000Z",
                        "actor": null, "botActor": { "name": "GitHub", "type": "github" },
                        "externalUserActor": null,
                        "project": { "id": "p-1", "name": "Apollo" },
                        "projectComment": { "id": "c-2", "body": "On the update" }
                    },
                    {
                        "__typename": "DocumentNotification", "id": "n-3", "type": "documentMention",
                        "createdAt": "2026-12-01T08:00:00.000Z", "readAt": null,
                        "actor": null, "botActor": null,
                        "externalUserActor": { "displayName": "slack.person", "name": "Slack Person" }
                    }
                ],
                "pageInfo": { "hasNextPage": false, "endCursor": null }
            }),
        ),
    )
    .await;

    let output = lineark_at(&server)
        .args(["notifications", "list", "--unread", "--limit", "7"])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(
        json,
        json!([
            {
                "id": "n-1", "kind": "IssueNotification", "type": "issueNewComment",
                "at": "2026-12-01T10:00:00.000Z", "read_at": null, "actor": "Grace",
                "issue": { "id": "i-1", "identifier": "ENG-1", "title": "Fix it" },
                // Never trimmed: the whole body.
                "comment": { "id": "c-1", "body": "line one\nline two" }
            },
            {
                "id": "n-2", "kind": "ProjectNotification", "type": "projectUpdateCreated",
                "at": "2026-12-01T09:00:00.000Z", "read_at": "2026-12-01T11:00:00.000Z",
                "actor": "GitHub", "project": { "id": "p-1", "name": "Apollo" },
                "comment": { "id": "c-2", "body": "On the update" }
            },
            {
                // A type the CLI doesn't know keeps its kind and the common fields.
                "id": "n-3", "kind": "DocumentNotification", "type": "documentMention",
                "at": "2026-12-01T08:00:00.000Z", "read_at": null, "actor": "slack.person"
            }
        ])
    );
    let vars = variables_of(&server, "inboxNotifications").await;
    assert_eq!(vars["unreadOnly"], json!(true), "{vars}");
    assert_eq!(vars["first"], json!(7), "{vars}");
    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let query = body["query"].as_str().unwrap();
    assert!(query.contains("... on IssueNotification"), "{query}");
    assert!(query.contains("... on ProjectNotification"), "{query}");
    assert!(query.contains("projectComment: comment"), "{query}");
}

#[tokio::test]
async fn notifications_read_sends_read_at() {
    // The inbox group (inboxNotificationUpdate), not the single notification.
    let server = mock_linear().await;
    answer_notification_mutation(&server, "inboxNotificationUpdate", NOTIF_1, true).await;
    answer_notification_mutation(&server, "inboxNotificationUpdate", NOTIF_2, true).await;

    let output = lineark_at(&server)
        .args(["notifications", "read", NOTIF_1, NOTIF_2])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json.as_array().map(Vec::len), Some(2), "{json}");
    assert_eq!(json[0]["id"], NOTIF_1);
    assert_eq!(json[1]["id"], NOTIF_2);
    let sent = all_variables_of(&server, "inboxNotificationUpdate").await;
    assert_eq!(sent.len(), 2);
    for (vars, id) in sent.iter().zip([NOTIF_1, NOTIF_2]) {
        assert_eq!(vars["id"], id, "{vars}");
        // Only the read state: nothing else of the group changes.
        assert_eq!(vars["input"], json!({ "read": true }), "{vars}");
    }
    assert!(all_variables_of(&server, "notificationUpdate")
        .await
        .is_empty());
}

#[tokio::test]
async fn notifications_read_undo_sends_null() {
    // `--undo` marks the group unread: `read: false` (inboxNotificationUpdate has
    // no readAt; false is its "unread").
    let server = mock_linear().await;
    answer_notification_mutation(&server, "inboxNotificationUpdate", NOTIF_1, true).await;

    let output = lineark_at(&server)
        .args(["notifications", "read", "--undo", NOTIF_1])
        .output()
        .unwrap();
    stdout_json(&output);
    let vars = variables_of(&server, "inboxNotificationUpdate").await;
    assert_eq!(vars["id"], NOTIF_1);
    assert_eq!(vars["input"], json!({ "read": false }), "{vars}");
}

#[tokio::test]
async fn notifications_read_stops_at_first_failure() {
    let server = mock_linear().await;
    answer_notification_mutation(&server, "inboxNotificationUpdate", NOTIF_1, true).await;
    answer_notification_mutation(&server, "inboxNotificationUpdate", NOTIF_2, false).await;
    answer_notification_mutation(&server, "inboxNotificationUpdate", NOTIF_3, true).await;

    let output = lineark_at(&server)
        .args(["notifications", "read", NOTIF_1, NOTIF_2, NOTIF_3])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(5), "stderr: {stderr}");
    assert!(
        stderr.contains(&format!("marked read before the error: {NOTIF_1}.")),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains(&format!("Not sent: {NOTIF_3}.")),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains(&format!("notification {NOTIF_2}")),
        "stderr: {stderr}"
    );
    assert!(output.stdout.is_empty());
    let ids: Vec<Value> = all_variables_of(&server, "inboxNotificationUpdate")
        .await
        .into_iter()
        .map(|v| v["id"].clone())
        .collect();
    assert_eq!(ids, [json!(NOTIF_1), json!(NOTIF_2)]);
}

#[tokio::test]
async fn notifications_archive_sends_each_id() {
    // The inbox group (notificationArchiveAll with the notification's id), not the
    // single notification; the row is the requested one, picked by id.
    let server = mock_linear().await;
    answer_notification_mutation(&server, "notificationArchiveAll", NOTIF_1, true).await;
    answer_notification_mutation(&server, "notificationArchiveAll", NOTIF_2, true).await;

    // One argument may hold several IDs.
    let output = lineark_at(&server)
        .args(["notifications", "archive", &format!("{NOTIF_1},{NOTIF_2}")])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json.as_array().map(Vec::len), Some(2), "{json}");
    assert_eq!(json[0]["id"], NOTIF_1, "{json}");
    assert_eq!(json[0]["issue"]["identifier"], "ENG-1", "{json}");
    assert_eq!(json[1]["id"], NOTIF_2, "{json}");
    let inputs: Vec<Value> = all_variables_of(&server, "notificationArchiveAll")
        .await
        .into_iter()
        .map(|v| v["input"].clone())
        .collect();
    assert_eq!(inputs, [json!({ "id": NOTIF_1 }), json!({ "id": NOTIF_2 })]);
    assert!(all_variables_of(&server, "notificationArchive")
        .await
        .is_empty());
}

#[tokio::test]
async fn notifications_archive_empty_answer_prints_the_id() {
    // A group with nothing left to archive: success with no notifications, not an
    // error; the row is just the id.
    let server = mock_linear().await;
    answer(
        &server,
        "notificationArchiveAll",
        graphql_ok(
            "notificationArchiveAll",
            json!({ "success": true, "notifications": [] }),
        ),
    )
    .await;

    let output = lineark_at(&server)
        .args(["notifications", "archive", NOTIF_1])
        .output()
        .unwrap();
    let json = stdout_json(&output);
    assert_eq!(json.as_array().map(Vec::len), Some(1), "{json}");
    assert_eq!(json[0]["id"], NOTIF_1, "{json}");
}

#[tokio::test]
async fn notifications_read_unknown_id_exits_5() {
    let server = mock_linear().await;
    answer_notification_mutation(&server, "inboxNotificationUpdate", NOTIF_1, false).await;

    let output = lineark_at(&server)
        .args(["notifications", "read", NOTIF_1])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(5), "stderr: {stderr}");
    assert!(stderr.contains("Entity not found"), "stderr: {stderr}");
    // One id: no progress note.
    assert!(!stderr.contains("before the error"), "stderr: {stderr}");
    assert!(output.stdout.is_empty());
}
