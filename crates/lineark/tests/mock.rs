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
    // Exit 5: not found (#201).
    assert_eq!(output.status.code(), Some(5), "stderr: {stderr}");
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
