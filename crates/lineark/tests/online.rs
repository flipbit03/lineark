//! Online CLI tests for lineark — these hit the real Linear API.
//!
//! Requires a valid Linear API token at `~/.linear_api_token_test`.
//! When the token file is missing, tests are automatically skipped with a message.

use assert_cmd::Command;
use lineark_sdk::generated::inputs::ProjectCreateInput;
use lineark_sdk::generated::types::{Comment, Issue, IssueRelation, Project};
use lineark_sdk::Client;
use lineark_test_utils::*;
use predicates::prelude::*;

fn lineark() -> Command {
    #[allow(deprecated)]
    let mut cmd = Command::cargo_bin("lineark").unwrap();
    // Keep backups on (so every text update exercises its backup read), but out of
    // the real ~/.local/state.
    cmd.env_remove("LINEARK_NO_BACKUP").env(
        "LINEARK_BACKUP_DIR",
        std::env::temp_dir().join(format!("lineark-online-backups-{}", std::process::id())),
    );
    cmd
}

/// Run a lineark CLI command with retry logic.
/// Run `lineark <args>` with persistent retry on Linear's "conflict on insert" failure.
///
/// The conflict is a transient Linear API bug: `*Create` returns
/// "Entity X with id <UUID> already exists" for a UUID that doesn't
/// actually exist server-side (verified by `read` immediately returning
/// "Entity not found"). Empirically the API has a "cold start" window —
/// the first few project creates from a fresh test process all conflict,
/// then it abruptly starts working. Probes locally show 3 back-to-back
/// failures followed by 7 successes in a row.
///
/// The fix:
/// 1. **Retry persistently inside the test** — up to 15 attempts with
///    backoffs `[0, 2, 5, 10, 20, 30, 60, 60, 60, 60, 60, 60, 60, 60, 60]`
///    seconds (~9 min worst case). Per-test persistence beats
///    suite-level retry: if 1 of 67 tests can't get past Linear's
///    cold window, retrying that one test internally is much cheaper
///    than re-running the whole suite.
/// 2. **Mutate the request body each retry** by appending a fresh suffix
///    to the `<name>` positional. Linear's stuck UUIDs are keyed on body
///    content, so a different body avoids the cached state on retry.
///
/// Returns a tuple of `(process output, name actually used on the final
/// attempt)`. The returned name differs from the original when retries
/// had to mutate the body — callers that look the entity up later by
/// name **must** use this value, not their original `unique_name`, or
/// they'll drift from server state.
fn run_lineark_with_retry(args: &[&str]) -> (std::process::Output, String) {
    run_lineark_with_retry_stdin(args, None)
}

/// [`run_lineark_with_retry`], feeding `stdin` to every attempt (for `-` text flags).
fn run_lineark_with_retry_stdin(
    args: &[&str],
    stdin: Option<&str>,
) -> (std::process::Output, String) {
    let run = |args: &[&str]| {
        let mut cmd = lineark();
        cmd.args(args);
        if let Some(text) = stdin {
            cmd.write_stdin(text);
        }
        cmd.output().expect("failed to execute lineark")
    };
    // Decide whether we can safely mutate the request body between retries.
    //
    // Most `<resource> create <name>` subcommands take a text name positional
    // (labels/issues/teams/projects/milestones), where mutating the name
    // with a fresh suffix is exactly the trick that dodges Linear's phantom
    // UUID conflicts. But `comments create <issue-uuid>` and
    // `relations create <issue-uuid>` take a UUID positional — mutating
    // that would corrupt the request and the mutation would definitely
    // fail. Gate mutation on the `[test]` prefix our test naming
    // convention uses, so we only rewrite text we know is ours.
    let name_idx = args.iter().position(|&a| a == "create").map(|p| p + 1);
    let original_positional = name_idx
        .and_then(|i| args.get(i).copied())
        .unwrap_or("")
        .to_string();
    let mutable_name = original_positional.starts_with("[test]");

    let mut owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut current_name = original_positional.clone();

    const BACKOFFS: &[u64] = &[0, 2, 5, 10, 20, 30, 60, 60, 60, 60, 60, 60, 60, 60, 60];

    let mut last_output = run(args);

    for &wait in BACKOFFS.iter().skip(1) {
        if last_output.status.success() {
            return (last_output, current_name);
        }
        let stderr = String::from_utf8_lossy(&last_output.stderr);
        if !stderr.contains("conflict on insert") {
            return (last_output, current_name);
        }

        std::thread::sleep(std::time::Duration::from_secs(wait));

        // Mutate the name with a fresh suffix so the next request body
        // differs from the previous one — Linear's stuck UUID is keyed on
        // body content. Only safe for text names we own (`[test] ...`).
        if mutable_name {
            if let Some(idx) = name_idx {
                current_name = format!(
                    "{original_positional} retry-{}",
                    &uuid::Uuid::new_v4().to_string()[..6]
                );
                owned[idx] = current_name.clone();
            }
        }

        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        last_output = run(&refs);
    }

    (last_output, current_name)
}

/// Helper: create a fresh test team via the SDK.
fn create_test_team() -> TestTeam {
    let client = Client::from_token(test_token()).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(lineark_test_utils::create_test_team(&client))
}

/// Helper: create a `[test]` issue via the CLI (with retry). Returns its UUID,
/// identifier, and a guard that deletes it on drop.
fn create_test_issue(
    token: &str,
    team_key: &str,
    title: &str,
    extra: &[&str],
) -> (String, String, IssueGuard) {
    let mut args = vec![
        "--api-token",
        token,
        "--format",
        "json",
        "issues",
        "create",
        title,
        "--team",
        team_key,
    ];
    args.extend_from_slice(extra);
    let (output, _) = run_lineark_with_retry(&args);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "issue creation failed.\nstdout: {stdout}\nstderr: {stderr}"
    );
    let issue: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let id = issue["id"].as_str().unwrap().to_string();
    let identifier = issue["identifier"].as_str().unwrap().to_string();
    let guard = IssueGuard {
        token: token.to_string(),
        id: id.clone(),
    };
    (id, identifier, guard)
}

/// Helper: read an issue's (sortOrder, prioritySortOrder, subIssueSortOrder) via `issues read`.
/// subIssueSortOrder is null on an issue without a parent.
fn read_sort_orders(token: &str, id: &str) -> (f64, f64, Option<f64>) {
    let output = lineark()
        .args([
            "--api-token",
            token,
            "--format",
            "json",
            "issues",
            "read",
            id,
        ])
        .output()
        .expect("failed to execute lineark");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "issues read failed.\nstdout: {stdout}\nstderr: {stderr}"
    );
    let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let field = |name: &str| {
        detail[name]
            .as_f64()
            .unwrap_or_else(|| panic!("{name} missing in issues read: {stdout}"))
    };
    (
        field("sortOrder"),
        field("prioritySortOrder"),
        detail["subIssueSortOrder"].as_f64(),
    )
}

/// Helper: run `issues reorder` with `args` and return the identifiers in output order.
/// Retries only while Linear's children index catches up (fewer issues than expected).
/// Any command failure, including a failed order verification, fails the test at once.
fn reorder(token: &str, args: &[&str], expected_len: usize) -> Vec<String> {
    let (issues, _) = reorder_output(token, args, expected_len);
    issues
        .iter()
        .map(|i| i["identifier"].as_str().unwrap().to_string())
        .collect()
}

/// Helper: like `reorder`, but return the output rows and stderr (warnings, notes).
fn reorder_output(
    token: &str,
    args: &[&str],
    expected_len: usize,
) -> (Vec<serde_json::Value>, String) {
    retry_with_backoff(8, || {
        let output = lineark()
            .args([
                "--api-token",
                token,
                "--format",
                "json",
                "issues",
                "reorder",
            ])
            .args(args)
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues reorder failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let issues: Vec<serde_json::Value> = serde_json::from_str(&stdout).unwrap();
        if issues.len() != expected_len {
            return Err(format!(
                "expected {expected_len} issues in reorder output, got: {stdout}"
            ));
        }
        Ok((issues, stderr.to_string()))
    })
    .expect("issues reorder should list every issue (after retries)")
}

/// The reactions on a comment, read through the SDK (the CLI has no command that
/// lists them).
#[derive(Debug, Default, serde::Deserialize, lineark_sdk::GraphQLFields)]
#[graphql(full_type = Comment)]
#[serde(rename_all = "camelCase", default)]
struct CommentReactionsProbe {
    #[graphql(nested)]
    reactions: Option<Vec<ReactionProbe>>,
}

#[derive(Debug, Default, serde::Deserialize, lineark_sdk::GraphQLFields)]
#[graphql(full_type = lineark_sdk::generated::types::Reaction)]
#[serde(rename_all = "camelCase", default)]
struct ReactionProbe {
    id: Option<String>,
    emoji: Option<String>,
}

/// The ids of the reactions on `comment_id`.
fn comment_reaction_ids(token: &str, comment_id: &str) -> Result<Vec<String>, String> {
    let client = Client::from_token(token).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let comment = rt
        .block_on(
            client
                .comment::<CommentReactionsProbe>()
                .id(comment_id.to_string())
                .send(),
        )
        .map_err(|e| format!("reading the comment's reactions: {e}"))?;
    Ok(comment
        .reactions
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| r.id)
        .collect())
}

#[derive(Debug, Default, serde::Deserialize, lineark_sdk::GraphQLFields)]
#[graphql(full_type = lineark_sdk::generated::types::Attachment)]
#[serde(rename_all = "camelCase", default)]
struct AttachmentProbe {
    id: Option<String>,
    url: Option<String>,
}

/// Wait until the issue's attachments with `url` are exactly `ids` (in any order), so
/// a command that reads them right after a link or unlink sees the change.
fn wait_for_url_attachments(token: &str, issue_id: &str, url: &str, ids: &[&str]) {
    let client = Client::from_token(token).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut want: Vec<&str> = ids.to_vec();
    want.sort_unstable();
    retry_with_backoff(8, || {
        let conn = rt
            .block_on(
                client
                    .attachments_of_issue::<AttachmentProbe>(issue_id)
                    .first(250)
                    .send(),
            )
            .map_err(|e| format!("issue attachments: {e}"))?;
        let mut got: Vec<String> = conn
            .nodes
            .into_iter()
            .filter(|a| a.url.as_deref() == Some(url))
            .filter_map(|a| a.id)
            .collect();
        got.sort_unstable();
        if got == want {
            Ok(())
        } else {
            Err(format!(
                "attachmentsForURL({url}) lists {got:?}, want {want:?}"
            ))
        }
    })
    .unwrap_or_else(|e| panic!("{e}"));
}

/// Run `lineark --api-token TOKEN --format json ARGS` once.
fn run_json(token: &str, args: &[&str]) -> std::process::Output {
    lineark()
        .args(["--api-token", token, "--format", "json"])
        .args(args)
        .output()
        .expect("failed to execute lineark")
}

/// The attachments with `url` in `issues read ISSUE`'s output.
fn issue_attachments_with_url(
    token: &str,
    issue_id: &str,
    url: &str,
) -> Result<Vec<serde_json::Value>, String> {
    let output = run_json(token, &["issues", "read", issue_id]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(format!(
            "issues read failed.\nstdout: {stdout}\nstderr: {stderr}"
        ));
    }
    let detail: serde_json::Value =
        serde_json::from_str(&stdout).map_err(|e| format!("{e}: {stdout}"))?;
    Ok(detail["attachments"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|a| a["url"].as_str() == Some(url))
        .collect())
}

fn main() {
    let mut args = libtest_with::Arguments::from_args();
    // Online tests share free-plan workspaces: serial unless the caller asks otherwise.
    args.test_threads.get_or_insert(1);
    let (_env, tests) = online::_runtime_tests();
    libtest_with::run(&args, tests).exit();
}

#[test_with::module]
mod online {
    // ── Whoami ────────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn whoami_json_returns_valid_json() {
        let token = test_token();
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "whoami"])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "whoami should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        assert!(json.is_object(), "whoami JSON should be an object");
        assert!(json.get("id").is_some(), "whoami should contain id");
        assert!(json.get("email").is_some(), "whoami should contain email");
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn whoami_without_system_ca_bundle() {
        // SSL_CERT_FILE / SSL_CERT_DIR steer only the Linux trust store; elsewhere
        // this would prove nothing. A runtime check keeps the test list the same on
        // every platform.
        if !cfg!(target_os = "linux") {
            eprintln!("skipped: Linux only");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let empty_file = dir.path().join("empty.pem");
        std::fs::write(&empty_file, "").unwrap();
        let empty_dir = dir.path().join("certs");
        std::fs::create_dir(&empty_dir).unwrap();
        let token = test_token();
        let output = lineark()
            .env("SSL_CERT_FILE", &empty_file)
            .env("SSL_CERT_DIR", &empty_dir)
            .args(["--api-token", &token, "--format", "json", "whoami"])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "whoami should connect with the bundled roots alone\nstdout: {stdout}\nstderr: {stderr}"
        );
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn whoami_human_shows_user_info() {
        let token = test_token();
        lineark()
            .args(["--api-token", &token, "--format", "human", "whoami"])
            .assert()
            .success()
            .stdout(predicate::str::contains("name"));
    }

    // ── Teams ─────────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn teams_list_json_returns_array() {
        let token = test_token();
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "teams", "list"])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "teams list should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        assert!(json.is_array(), "teams list JSON should be an array");
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn teams_list_human_shows_table() {
        let token = test_token();
        lineark()
            .args(["--api-token", &token, "--format", "human", "teams", "list"])
            .assert()
            .success()
            .stdout(predicate::str::contains("name"));
    }

    // ── Users ─────────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn users_list_json_returns_array() {
        let token = test_token();
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "users", "list"])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "users list should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        assert!(json.is_array(), "users list JSON should be an array");
    }

    // ── Labels ────────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn labels_list_json_returns_array() {
        let token = test_token();
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "labels", "list"])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "labels list should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        assert!(json.is_array(), "labels list JSON should be an array");
    }

    /// Regression: labels list must include team field (#65)
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn labels_list_json_includes_team_field() {
        let token = test_token();
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "labels", "list"])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "labels list should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        let arr = json.as_array().expect("should be an array");

        if let Some(label) = arr.first() {
            assert!(
                label.get("team").is_some(),
                "each label should include a 'team' field"
            );
            // team should be a string (team key or empty for workspace-wide)
            assert!(
                label["team"].is_string(),
                "team should be a string, got: {}",
                label["team"]
            );
        }
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn labels_create_update_and_delete() {
        let token = test_token();

        // Create a workspace-level label.
        let unique_name = format!("[test] lbl-crud {}", &uuid::Uuid::new_v4().to_string()[..8]);
        let (output, unique_name) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "labels",
            "create",
            &unique_name,
            "--color",
            "#eb5757",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "labels create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let label_id = created["id"]
            .as_str()
            .expect("created label should have id")
            .to_string();
        let _label_guard = LabelGuard {
            token: token.clone(),
            id: label_id.clone(),
        };
        assert_eq!(created["name"].as_str(), Some(unique_name.as_str()));
        assert_eq!(created["color"].as_str(), Some("#eb5757"));

        // Update the label color.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "labels",
                "update",
                &label_id,
                "--color",
                "#4ea7fc",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "labels update should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let updated: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(updated["color"].as_str(), Some("#4ea7fc"));

        // Delete the label via CLI.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "labels",
                "delete",
                &label_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "labels delete should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn labels_group_lifecycle() {
        let token = test_token();
        let uid = &uuid::Uuid::new_v4().to_string()[..8];

        // 1. Create a group label with --group.
        let group_name = format!("[test] Group {uid}");
        let (output, group_name) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "labels",
            "create",
            &group_name,
            "--color",
            "#000000",
            "--make-label-group",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "group create failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let group: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let group_id = group["id"].as_str().unwrap().to_string();
        let _group_guard = LabelGuard {
            token: token.clone(),
            id: group_id.clone(),
        };

        // 2. Create a child label under the group.
        let child_name = format!("[test] Child {uid}");
        let (output, child_name) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "labels",
            "create",
            &child_name,
            "--color",
            "#ffffff",
            "--parent-label-group",
            &group_id,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "child create failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let child: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let child_id = child["id"].as_str().unwrap().to_string();
        let _child_guard = LabelGuard {
            token: token.clone(),
            id: child_id.clone(),
        };

        // 3. List labels — child should show parent name, group should show "yes".
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "labels", "list"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "labels list failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let labels: Vec<serde_json::Value> = serde_json::from_str(&stdout).unwrap();

        let group_row = labels
            .iter()
            .find(|l| l["name"].as_str() == Some(group_name.as_str()))
            .expect("group should appear in list");
        assert_eq!(
            group_row["is_label_group"].as_str(),
            Some("yes"),
            "group label should show 'yes' in is_label_group column"
        );

        let child_row = labels
            .iter()
            .find(|l| l["name"].as_str() == Some(child_name.as_str()))
            .expect("child should appear in list");
        assert_eq!(
            child_row["parent_label"].as_str(),
            Some(group_name.as_str()),
            "child should show parent_label name in list"
        );

        // 4. Clear the child's parent with --clear-parent.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "labels",
                "update",
                &child_id,
                "--clear-parent-label-group",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "clear-parent failed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // 5. Demote the group back to a plain label with --no-group.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "labels",
                "update",
                &group_id,
                "--clear-label-group",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "demote group failed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // 6. List again — group column should be empty, parent should be empty.
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "labels", "list"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "labels list failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let labels: Vec<serde_json::Value> = serde_json::from_str(&stdout).unwrap();

        let group_row = labels
            .iter()
            .find(|l| l["name"].as_str() == Some(group_name.as_str()))
            .expect("group should still appear in list");
        assert_eq!(
            group_row["is_label_group"].as_str(),
            Some(""),
            "is_label_group should be empty after --no-group"
        );

        let child_row = labels
            .iter()
            .find(|l| l["name"].as_str() == Some(child_name.as_str()))
            .expect("child should appear in list");
        assert_eq!(
            child_row["parent_label"].as_str(),
            Some(""),
            "parent_label should be empty after --clear-parent"
        );
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_create_with_spaced_label_and_read_back() {
        let token = test_token();
        let team = create_test_team();
        let team_id = team.id.clone();

        // Create a label with a space in the name.
        let uid = &uuid::Uuid::new_v4().to_string()[..8];
        let label_name = format!("[test] Tech Debt {uid}");
        let (output, label_name) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "labels",
            "create",
            &label_name,
            "--color",
            "#eb5757",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "labels create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let label_id = created["id"].as_str().unwrap().to_string();
        let _label_guard = LabelGuard {
            token: token.clone(),
            id: label_id,
        };

        // Create an issue with the spaced label.
        let issue_title = format!("[test] spaced label {uid}");
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &issue_title,
            "--team",
            &team_id,
            "--labels",
            &label_name,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create with spaced label should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let issue: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_id = issue["id"].as_str().unwrap().to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Read the issue back and verify label appears by name.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &issue_id,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues read should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let labels = detail["labels"]
            .as_array()
            .expect("labels should be a flat array of names");
        let label_names: Vec<&str> = labels.iter().filter_map(|l| l.as_str()).collect();
        assert!(
            label_names.contains(&label_name.as_str()),
            "issue should have the spaced label '{label_name}', got: {label_names:?}"
        );
    }

    // ── Issues ────────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_list_json_returns_array() {
        let token = test_token();
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "issues", "list"])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "issues list should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        let arr = json
            .as_array()
            .expect("issues list JSON should be an array");

        // Regression: relation fields must be populated, not null (#63)
        if let Some(issue) = arr.first() {
            assert!(
                issue.get("state").is_some_and(|v| !v.is_null()),
                "state should be populated"
            );
            assert!(
                issue.get("team").is_some_and(|v| !v.is_null()),
                "team should be populated"
            );
            // assignee can legitimately be null (unassigned issues), so just check the field exists
            assert!(
                issue.get("assignee").is_some(),
                "assignee field should be present"
            );
        }
    }

    /// Regression: issues list JSON must be flat — no nested objects (#65)
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_list_json_is_flat() {
        let token = test_token();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "list",
                "--limit",
                "1",
            ])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "issues list should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        let arr = json.as_array().expect("should be an array");

        if let Some(issue) = arr.first() {
            // state, assignee, team must be flat strings, not nested objects
            assert!(
                issue["state"].is_string(),
                "state should be a flat string, got: {}",
                issue["state"]
            );
            assert!(
                issue["team"].is_string(),
                "team should be a flat string, got: {}",
                issue["team"]
            );
            // assignee can be "" for unassigned
            assert!(
                issue["assignee"].is_string(),
                "assignee should be a flat string, got: {}",
                issue["assignee"]
            );
            // id must be absent
            assert!(
                issue.get("id").is_none(),
                "id (UUID) should not be in list output"
            );
            // priority should be a text label, not numeric; priorityLabel should be gone
            assert!(
                issue.get("priority").is_some_and(|v| v.is_string()),
                "priority should be a text label in list output"
            );
            assert!(
                issue.get("priorityLabel").is_none(),
                "priorityLabel should not be in list output (renamed to priority)"
            );
            // url must be present
            assert!(issue.get("url").is_some(), "url should be in list output");
        }
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_search_json_returns_array() {
        let token = test_token();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "search",
                "test",
            ])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "issues search should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        let arr = json
            .as_array()
            .expect("issues search JSON should be an array");

        // Regression: relation fields must be populated, not null (#63)
        if let Some(issue) = arr.first() {
            assert!(
                issue.get("state").is_some_and(|v| !v.is_null()),
                "state should be populated"
            );
            assert!(
                issue.get("team").is_some_and(|v| !v.is_null()),
                "team should be populated"
            );
            assert!(
                issue.get("assignee").is_some(),
                "assignee field should be present"
            );
        }
    }

    /// Regression: issues search JSON must be flat — same as list (#65)
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_search_json_is_flat() {
        let token = test_token();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "search",
                "test",
                "--limit",
                "1",
            ])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "issues search should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        let arr = json.as_array().expect("should be an array");

        if let Some(issue) = arr.first() {
            assert!(
                issue["state"].is_string(),
                "state should be a flat string in search output"
            );
            assert!(
                issue["team"].is_string(),
                "team should be a flat string in search output"
            );
            assert!(
                issue.get("id").is_none(),
                "id (UUID) should not be in search output"
            );
            assert!(
                issue.get("priority").is_some_and(|v| v.is_string()),
                "priority should be a text label in search output"
            );
            assert!(
                issue.get("priorityLabel").is_none(),
                "priorityLabel should not be in search output (renamed to priority)"
            );
        }
    }

    // ── Issues create + update + archive ─────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_create_update_and_archive() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI create+update {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create an issue.
        let (output, unique_name) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "4",
            "--description",
            "Automated CLI test — will be archived.",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_id = created["id"]
            .as_str()
            .expect("created issue should have id (UUID)");
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.to_string(),
        };

        // Update the issue (use UUID to avoid search index lag).
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "update",
                issue_id,
                "--priority",
                "2",
                "--title",
                &format!("{unique_name} — updated"),
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues update should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        // Mutation now returns only the entity with `id` (serde_json::Value
        // selects only `id`), so we just verify the command succeeded and
        // the output is valid JSON with an id.
        let updated: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            updated.get("id").is_some(),
            "update response should contain id"
        );

        // Clean up: permanently delete the issue.
        delete_issue(issue_id);
    }

    // ── Issues create/update with textual priority names ───────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_create_with_textual_priority_and_update() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI textual priority {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create with --priority urgent (textual).
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "urgent",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "create with --priority urgent should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_id = created["id"]
            .as_str()
            .expect("created issue should have id");
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.to_string(),
        };

        // Read back and verify "priority": "Urgent".
        let read_output = retry_with_backoff(5, || {
            let out = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "issues",
                    "read",
                    issue_id,
                ])
                .output()
                .expect("failed to execute lineark");
            if !out.status.success() {
                return Err(format!(
                    "issues read failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            let json: serde_json::Value =
                serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
            let prio = json.get("priority").and_then(|v| v.as_str()).unwrap_or("");
            if prio == "Urgent" {
                Ok(out)
            } else {
                Err(format!("priority is '{prio}', expected 'Urgent'"))
            }
        })
        .expect("reading issue with Urgent priority should succeed");
        let read_json: serde_json::Value = serde_json::from_slice(&read_output.stdout).unwrap();
        assert_eq!(
            read_json.get("priority").and_then(|v| v.as_str()),
            Some("Urgent"),
            "read should show priority as 'Urgent'"
        );
        // priorityLabel should not be in output.
        assert!(
            read_json.get("priorityLabel").is_none(),
            "priorityLabel should not appear in read output"
        );

        // Update with --priority low (textual).
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "update",
                issue_id,
                "--priority",
                "low",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "update with --priority low should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Read back and verify "priority": "Low".
        let read_output = retry_with_backoff(5, || {
            let out = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "issues",
                    "read",
                    issue_id,
                ])
                .output()
                .expect("failed to execute lineark");
            if !out.status.success() {
                return Err(format!(
                    "issues read failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            let json: serde_json::Value =
                serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
            let prio = json.get("priority").and_then(|v| v.as_str()).unwrap_or("");
            if prio == "Low" {
                Ok(out)
            } else {
                Err(format!("priority is '{prio}', expected 'Low'"))
            }
        })
        .expect("reading issue with Low priority should succeed");
        let read_json: serde_json::Value = serde_json::from_slice(&read_output.stdout).unwrap();
        assert_eq!(
            read_json.get("priority").and_then(|v| v.as_str()),
            Some("Low"),
            "read should show priority as 'Low' after update"
        );

        // Clean up.
        delete_issue(issue_id);
    }

    // ── Issues archive / unarchive ─────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_archive_and_unarchive_cycle() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI archive/unarchive {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create an issue.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_id = created["id"]
            .as_str()
            .expect("created issue should have id (UUID)")
            .to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Archive the issue.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "archive",
                &issue_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues archive should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        // Mutation now returns the entity directly (no payload wrapper).
        // Success is checked internally by the SDK; the CLI just outputs the entity.
        let archived: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            archived.get("id").is_some(),
            "archive response should contain id"
        );

        // Read the issue and verify archivedAt is set (retry for eventual consistency).
        let token_r = token.clone();
        let issue_id_r = issue_id.clone();
        retry_with_backoff(5, move || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token_r,
                    "--format",
                    "json",
                    "issues",
                    "read",
                    &issue_id_r,
                ])
                .output()
                .unwrap();
            assert!(output.status.success());
            let detail: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            if detail.get("archivedAt").and_then(|v| v.as_str()).is_some() {
                Ok(())
            } else {
                Err("archivedAt should be set after archiving".to_string())
            }
        })
        .expect("archivedAt should be set after archiving");

        // Unarchive the issue.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "unarchive",
                &issue_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues unarchive should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let unarchived: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            unarchived.get("id").is_some(),
            "unarchive response should contain id"
        );

        // Read again and verify archivedAt is cleared (retry for eventual consistency).
        let token_r = token.clone();
        let issue_id_r = issue_id.clone();
        retry_with_backoff(5, move || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token_r,
                    "--format",
                    "json",
                    "issues",
                    "read",
                    &issue_id_r,
                ])
                .output()
                .unwrap();
            assert!(output.status.success());
            let detail: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            if detail.get("archivedAt").unwrap().is_null() {
                Ok(())
            } else {
                Err("archivedAt should be null after unarchiving".to_string())
            }
        })
        .expect("archivedAt should be null after unarchiving");

        // Clean up: permanently delete.
        delete_issue(&issue_id);
    }

    // ── Issues unarchive by human identifier ───────────────────────────────────
    // Regression test: resolve_issue_id must find archived issues (it looks them up
    // with issue(id:)), otherwise `lineark issues unarchive CAD-XXXX` fails with
    // "not found".

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_unarchive_by_human_identifier() {
        let token = test_token();
        let unique_name = format!(
            "[test] unarchive by identifier {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create an issue.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_id = created["id"].as_str().unwrap().to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };
        let identifier = created["identifier"]
            .as_str()
            .expect("created issue should have identifier (e.g. CAD-1234)")
            .to_string();

        // Archive the issue.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "archive",
                &issue_id,
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "archive should succeed");

        // Wait for the archive to propagate before searching.
        std::thread::sleep(std::time::Duration::from_secs(5));

        // Unarchive using the HUMAN identifier (e.g. CAD-1234), not the UUID.
        // This is the regression case: resolve_issue_id must find archived issues.
        //
        // Linear is eventually consistent; retry with generous backoff to avoid
        // flakiness.
        let stdout = retry_with_backoff(12, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "issues",
                    "unarchive",
                    &identifier,
                ])
                .output()
                .expect("failed to execute lineark");
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if output.status.success() {
                Ok(stdout)
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr).to_string();
                Err(format!("stdout: {stdout}\nstderr: {stderr}"))
            }
        })
        .expect("unarchive by human identifier should succeed (after retries)");
        let unarchived: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            unarchived.get("id").is_some(),
            "unarchive response should contain id"
        );

        // Clean up.
        delete_issue(&issue_id);
    }

    // ── Issues read of an archived issue ───────────────────────────────────────
    // `issues read <identifier>` looks the issue up with issue(id:), which returns
    // archived issues too (#225).

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_read_archived_issue() {
        let token = test_token();
        let unique_name = format!(
            "[test] read archived {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_id = created["id"].as_str().unwrap().to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };
        let identifier = created["identifier"]
            .as_str()
            .expect("created issue should have identifier (e.g. CAD-1234)")
            .to_string();

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "archive",
                &identifier,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues archive should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Read by identifier; the archive may take a moment to show.
        let detail = retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "issues",
                    "read",
                    &identifier,
                ])
                .output()
                .expect("failed to execute lineark");
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            if !output.status.success() {
                return Err(format!("stdout: {stdout}\nstderr: {stderr}"));
            }
            let detail: serde_json::Value =
                serde_json::from_str(&stdout).map_err(|e| format!("not JSON ({e}): {stdout}"))?;
            if detail["archivedAt"].is_string() {
                Ok(detail)
            } else {
                Err(format!("archivedAt not set yet: {stdout}"))
            }
        })
        .expect("issues read of an archived issue should succeed and show archivedAt");
        assert_eq!(detail["id"], issue_id.as_str());
        assert_eq!(detail["identifier"], identifier.as_str());

        // The identifier in lowercase finds the same issue (it is sent uppercased),
        // with no "moved" note.
        let lower = identifier.to_lowercase();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &lower,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues read {lower} should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(detail["id"], issue_id.as_str());
        assert!(!stderr.contains("Note:"), "stderr: {stderr}");

        // A malformed identifier names no issue: exit 5 (not found).
        let malformed = format!("{team_key}-12x");
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &malformed,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(5),
            "issues read {malformed} should exit 5 (not found); got {:?}.\nstderr: {stderr}",
            output.status.code()
        );
        assert!(
            stderr.contains(&format!("Issue '{malformed}' not found")),
            "stderr: {stderr}"
        );
    }

    // ── Issues delete ──────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_delete_permanently() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI issues delete {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create an issue to delete.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_id = created["id"]
            .as_str()
            .expect("created issue should have id (UUID)");
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.to_string(),
        };

        // Delete the issue permanently via CLI.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "delete",
                issue_id,
                "--permanently",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues delete --permanently should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        // Delete mutations may not return an entity (just success checked
        // internally). Verify the command succeeded above is sufficient.
        // If output is present, just verify it's valid JSON.
        if !stdout.trim().is_empty() {
            let _deleted: serde_json::Value = serde_json::from_str(&stdout)
                .expect("delete output should be valid JSON if present");
        }
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_delete_trash_and_verify() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI issues trash {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create an issue.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_id = created["id"]
            .as_str()
            .expect("created issue should have id (UUID)")
            .to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Delete without --permanently (trash).
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "delete",
                &issue_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues delete (trash) should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        // Trash mutation returns the entity directly (no payload wrapper).
        if !stdout.trim().is_empty() {
            let _trashed: serde_json::Value = serde_json::from_str(&stdout)
                .expect("trash output should be valid JSON if present");
        }

        // Clean up: permanently delete the trashed issue.
        delete_issue(&issue_id);
    }

    // ── Documents ─────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn documents_list_json_returns_array() {
        let token = test_token();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "documents",
                "list",
            ])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "documents list should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        assert!(json.is_array(), "documents list JSON should be an array");
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn documents_create_read_update_and_delete() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let issue_name = format!("[test] doc parent issue {suffix}");
        let doc_name = format!("[test] CLI documents CRUD {suffix}");

        // Create a team + issue to associate the document with.
        let team = create_test_team();
        let team_key = team.key.clone();

        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &issue_name,
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        assert!(output.status.success(), "issue creation should succeed");
        let issue: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_id = issue["id"].as_str().unwrap().to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Create a document associated with the issue.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "documents",
            "create",
            "--title",
            &doc_name,
            "--content",
            "Automated CLI test document.",
            "--issue",
            &issue_id,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "documents create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let doc_id = created["id"]
            .as_str()
            .expect("created document should have id");

        // Read the document.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "documents",
                "read",
                doc_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "documents read should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let read_doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(read_doc["title"].as_str(), Some(doc_name.as_str()));

        // Update the document.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "documents",
                "update",
                doc_id,
                "--title",
                &format!("{doc_name} — updated"),
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "documents update should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        // Mutation returns the entity with only `id` selected (serde_json::Value),
        // so we just verify the command succeeded and output has an id.
        let updated: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            updated.get("id").is_some(),
            "document update response should contain id"
        );

        // Delete the document.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "documents",
                "delete",
                doc_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "documents delete should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Clean up the parent issue.
        delete_issue(&issue_id);
    }

    // ── Cycles ───────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn cycles_list_json_returns_array() {
        let token = test_token();
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "cycles", "list"])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "cycles list should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        assert!(json.is_array(), "cycles list JSON should be an array");
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn cycles_list_active_json() {
        let token = test_token();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "cycles",
                "list",
                "--active",
            ])
            .output()
            .expect("failed to execute lineark");
        assert!(
            output.status.success(),
            "cycles list --active should succeed"
        );
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        assert!(
            json.is_array(),
            "cycles list --active JSON should be an array"
        );
        // Active filter should return 0 or 1 cycle.
        let arr = json.as_array().unwrap();
        assert!(
            arr.len() <= 1,
            "cycles list --active should return at most 1 cycle, got {}",
            arr.len()
        );
    }

    // ── Cycles --team and --around-active ────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn cycles_list_with_team_filter() {
        let token = test_token();

        let team = create_test_team();
        let team_key = team.key.clone();

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "cycles",
                "list",
                "--team",
                &team_key,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "cycles list --team should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(json.is_array(), "cycles list --team should return an array");
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn cycles_list_around_active() {
        let token = test_token();

        let team = create_test_team();
        let team_key = team.key.clone();

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "cycles",
                "list",
                "--team",
                &team_key,
                "--around-active",
                "1",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "cycles list --around-active should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let arr = json.as_array().expect("should be an array");
        // --around-active 1 returns at most 3 cycles (active ± 1).
        assert!(
            arr.len() <= 3,
            "cycles list --around-active 1 should return at most 3 cycles, got {}",
            arr.len()
        );
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn cycles_read_by_uuid() {
        let token = test_token();

        // Get a cycle UUID from the list.
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "cycles", "list"])
            .output()
            .unwrap();
        let cycles: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let arr = cycles.as_array().unwrap();
        if arr.is_empty() {
            // No cycles in workspace — skip.
            return;
        }
        let cycle_id = arr[0]["id"].as_str().unwrap();

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "cycles",
                "read",
                cycle_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "cycles read by UUID should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let read_cycle: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(read_cycle.get("id").is_some(), "cycle should have an id");
    }

    // ── Embeds upload + download ─────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn embeds_upload_and_download_round_trip() {
        let token = test_token();
        let dir = tempfile::tempdir().unwrap();

        // Create a temp file to upload.
        let upload_path = dir.path().join("test-upload.txt");
        let content = "lineark CLI embeds round-trip test content";
        std::fs::write(&upload_path, content).unwrap();

        // Upload.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "embeds",
                "upload",
                upload_path.to_str().unwrap(),
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "embeds upload should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let upload_result: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let asset_url = upload_result["assetUrl"]
            .as_str()
            .expect("upload result should have assetUrl");
        assert!(
            asset_url.starts_with("https://"),
            "asset URL should be HTTPS, got: {asset_url}"
        );

        // Download the uploaded file.
        let download_path = dir.path().join("downloaded.txt");
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "embeds",
                "download",
                asset_url,
                "--output",
                download_path.to_str().unwrap(),
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "embeds download should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Verify the downloaded file exists and has content.
        assert!(download_path.exists(), "downloaded file should exist");
        let downloaded = std::fs::read_to_string(&download_path).unwrap();
        assert_eq!(
            downloaded, content,
            "downloaded content should match uploaded content"
        );
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn embeds_download_overwrite_flag() {
        let token = test_token();
        let dir = tempfile::tempdir().unwrap();

        // Create and upload a file.
        let upload_path = dir.path().join("overwrite-test.txt");
        std::fs::write(&upload_path, "overwrite test").unwrap();

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "embeds",
                "upload",
                upload_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(output.status.success());
        let upload_result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let asset_url = upload_result["assetUrl"].as_str().unwrap();

        // Download to a path.
        let download_path = dir.path().join("target.txt");
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "embeds",
                "download",
                asset_url,
                "--output",
                download_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "first download should succeed");

        // Try downloading again without --overwrite — should fail.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "embeds",
                "download",
                asset_url,
                "--output",
                download_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "download without --overwrite should fail when file exists"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("already exists"),
            "error should mention file already exists"
        );

        // Try with --overwrite — should succeed.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "embeds",
                "download",
                asset_url,
                "--output",
                download_path.to_str().unwrap(),
                "--overwrite",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "download with --overwrite should succeed"
        );
    }

    // ── Issues read with relations ──────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_read_shows_relations() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create two issues.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &format!("[test] relation parent {suffix}"),
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let issue_a: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_a_id = issue_a["id"].as_str().unwrap().to_string();
        let _issue_a_guard = IssueGuard {
            token: token.clone(),
            id: issue_a_id.clone(),
        };

        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &format!("[test] relation child {suffix}"),
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let issue_b: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_b_id = issue_b["id"].as_str().unwrap().to_string();
        let _issue_b_guard = IssueGuard {
            token: token.clone(),
            id: issue_b_id.clone(),
        };

        // Create a relation between them via the SDK.
        {
            use lineark_sdk::generated::enums::IssueRelationType;
            use lineark_sdk::generated::inputs::IssueRelationCreateInput;
            let client = Client::from_token(test_token()).unwrap();
            let input = IssueRelationCreateInput {
                id: lineark_sdk::MaybeUndefined::Undefined,
                issue_id: issue_a_id.clone(),
                related_issue_id: issue_b_id.clone(),
                r#type: IssueRelationType::Blocks,
            };
            tokio::runtime::Runtime::new().unwrap().block_on(async {
                client
                    .issue_relation_create::<IssueRelation>(input)
                    .send()
                    .await
                    .unwrap()
            });
        }

        // Read issue A via CLI — should show the relation.
        // Linear's API may take a moment to propagate relations, so retry.
        let issue_b_id_clone = issue_b_id.clone();
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "issues",
                    "read",
                    &issue_a_id,
                ])
                .output()
                .expect("failed to execute lineark");
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if !output.status.success() {
                return Err(format!("issues read failed: {stdout}"));
            }
            let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            let relations = detail.get("relations").and_then(|n| n.as_array());
            let Some(relations) = relations else {
                return Err("relations field missing".to_string());
            };
            if relations.is_empty() {
                return Err("relations is empty".to_string());
            }
            let has_our_relation = relations.iter().any(|r| {
                r.get("relatedIssue")
                    .and_then(|ri| ri.get("id"))
                    .and_then(|id| id.as_str())
                    == Some(&issue_b_id_clone)
            });
            if !has_our_relation {
                return Err("relation to issue B not found".to_string());
            }
            Ok(())
        })
        .expect("relations should contain the relation to issue B (after retries)");

        // Clean up.
        delete_issue(&issue_a_id);
        delete_issue(&issue_b_id);
    }

    // ── Issues read: sub-issues and comments ─────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_read_shows_children_and_comments() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create a parent issue.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &format!("[test] parent with children {suffix}"),
            "--team",
            &team_key,
            "-p",
            "4",
        ]);
        assert!(
            output.status.success(),
            "parent issue creation should succeed"
        );
        let parent: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let parent_id = parent["id"].as_str().unwrap().to_string();
        let _parent_guard = IssueGuard {
            token: token.clone(),
            id: parent_id.clone(),
        };

        // Create a child issue with --parent.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &format!("[test] child issue {suffix}"),
            "--team",
            &team_key,
            "-p",
            "4",
            "--parent",
            &parent_id,
        ]);
        assert!(
            output.status.success(),
            "child issue creation should succeed"
        );
        let child: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let child_id = child["id"].as_str().unwrap().to_string();
        let _child_guard = IssueGuard {
            token: token.clone(),
            id: child_id.clone(),
        };

        // Add a comment on the parent.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "comments",
            "create",
            &parent_id,
            "--body",
            "Test comment for children+comments test",
        ]);
        assert!(output.status.success(), "comment creation should succeed");

        // Read the parent — should include children and comments.
        // Linear may take a moment to propagate children/comments, so retry.
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "issues",
                    "read",
                    &parent_id,
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if !output.status.success() {
                return Err(format!("issues read failed: {stdout}"));
            }
            let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();

            let children = detail.get("children").and_then(|n| n.as_array());
            let Some(children) = children else {
                return Err("children field missing".to_string());
            };
            if children.is_empty() {
                return Err("children is empty".to_string());
            }

            let comments = detail.get("comments").and_then(|n| n.as_array());
            let Some(comments) = comments else {
                return Err("comments field missing".to_string());
            };
            if comments.is_empty() {
                return Err("comments is empty".to_string());
            }

            Ok(())
        })
        .expect("parent should have children and comments (after retries)");

        // Clean up.
        delete_issue(&child_id);
        delete_issue(&parent_id);
    }

    // ── Issues search with filters ──────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_search_with_team_filter() {
        let token = test_token();

        let team = create_test_team();
        let team_key = team.key.clone();

        // Search with --team filter.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "search",
                "test",
                "--team",
                &team_key,
                "--limit",
                "5",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues search with --team should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let arr = json.as_array().expect("should be an array");
        // All results should belong to the specified team.
        for issue in arr {
            assert_eq!(
                issue["team"].as_str(),
                Some(team_key.as_str()),
                "all search results should belong to team {team_key}"
            );
        }
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_search_with_status_filter() {
        let token = test_token();

        // Search with --status filter.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "search",
                "test",
                "--status",
                "Backlog",
                "--limit",
                "5",
                "--show-done",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues search with --status should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let arr = json.as_array().expect("should be an array");
        for issue in arr {
            assert_eq!(
                issue["state"].as_str(),
                Some("Backlog"),
                "all search results should have status Backlog"
            );
        }
    }

    // ── Issues create/update with --clear-parent ────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_create_with_parent_and_clear_parent() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create parent.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &format!("[test] clear-parent parent {suffix}"),
            "--team",
            &team_key,
            "-p",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let parent: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let parent_id = parent["id"].as_str().unwrap().to_string();
        let _parent_guard = IssueGuard {
            token: token.clone(),
            id: parent_id.clone(),
        };

        // Create child with --parent.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &format!("[test] clear-parent child {suffix}"),
            "--team",
            &team_key,
            "-p",
            "4",
            "--parent",
            &parent_id,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let child: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let child_id = child["id"].as_str().unwrap().to_string();
        let _child_guard = IssueGuard {
            token: token.clone(),
            id: child_id.clone(),
        };

        // Update child with --clear-parent.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "update",
                &child_id,
                "--clear-parent",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues update --clear-parent should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Read parent and verify child is no longer in children.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &parent_id,
            ])
            .output()
            .unwrap();
        assert!(output.status.success());
        let detail: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let children = detail["children"].as_array().unwrap();
        assert!(
            children.is_empty(),
            "after --clear-parent, parent should have no children"
        );

        // Clean up.
        delete_issue(&child_id);
        delete_issue(&parent_id);
    }

    // ── Issues update: --clear-project / --clear-cycle / --clear-assignee ───

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_update_clears_project_cycle_assignee() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];

        let team = create_test_team();
        let team_id = team.id.clone();
        let team_key = team.key.clone();

        // Enable cycles — Linear auto-creates upcoming cycles server-side.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "teams",
                "update",
                &team_key,
                "--cycles-enabled",
                "true",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "teams update --cycles-enabled should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Cycle generation is asynchronous — wait until cycle 1 is queryable.
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "cycles",
                    "list",
                    "--team",
                    &team_key,
                ])
                .output()
                .unwrap();
            if !output.status.success() {
                return Err("cycles list failed".to_string());
            }
            let cycles: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            match cycles.as_array() {
                Some(arr) if !arr.is_empty() => Ok(()),
                _ => Err("no cycles generated yet".to_string()),
            }
        })
        .expect("team should have auto-generated cycles (after retries)");

        // Create a project via the SDK.
        let client = Client::from_token(test_token()).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let project: Project = rt.block_on(async {
            let input = ProjectCreateInput {
                name: format!("[test] clear-flags project {suffix}"),
                team_ids: vec![team_id],
                ..Default::default()
            };
            retry_create(|| {
                let input = input.clone();
                async { client.project_create::<Project>(input).send().await }
            })
            .await
        });
        let project_id = project.id.as_ref().unwrap().to_string();
        let _project_guard = ProjectGuard {
            token: token.clone(),
            id: project_id.clone(),
        };

        // Create an issue with project, cycle, and assignee all set.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &format!("[test] clear-flags issue {suffix}"),
            "--team",
            &team_key,
            "--project",
            &project_id,
            "--cycle",
            "1",
            "--assignee",
            "me",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let issue: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_id = issue["id"].as_str().unwrap().to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Sanity check: all three relations are set.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &issue_id,
            ])
            .output()
            .unwrap();
        assert!(output.status.success());
        let detail: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            detail["project"].is_object(),
            "issue should have a project before clearing"
        );
        assert!(
            detail["cycle"].is_object(),
            "issue should have a cycle before clearing"
        );
        assert!(
            detail["assignee"].is_object(),
            "issue should have an assignee before clearing"
        );

        // Clear all three in one update.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "update",
                &issue_id,
                "--clear-project",
                "--clear-cycle",
                "--clear-assignee",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues update with clear flags should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Verify all three relations are gone.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &issue_id,
            ])
            .output()
            .unwrap();
        assert!(output.status.success());
        let detail: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            detail["project"].is_null(),
            "project should be null after --clear-project, got: {}",
            detail["project"]
        );
        assert!(
            detail["cycle"].is_null(),
            "cycle should be null after --clear-cycle, got: {}",
            detail["cycle"]
        );
        assert!(
            detail["assignee"].is_null(),
            "assignee should be null after --clear-assignee, got: {}",
            detail["assignee"]
        );

        // Re-set project and assignee, then clear via batch-update.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "update",
                &issue_id,
                "--project",
                &project_id,
                "--assignee",
                "me",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "re-setting project/assignee should succeed"
        );

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "batch-update",
                &issue_id,
                "--clear-project",
                "--clear-assignee",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues batch-update with clear flags should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &issue_id,
            ])
            .output()
            .unwrap();
        assert!(output.status.success());
        let detail: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            detail["project"].is_null(),
            "project should be null after batch-update --clear-project"
        );
        assert!(
            detail["assignee"].is_null(),
            "assignee should be null after batch-update --clear-assignee"
        );

        // Clean up.
        delete_issue(&issue_id);
    }

    // ── Project milestones CRUD ──────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn project_milestones_full_crud() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let project_label = format!("[test] milestones CRUD project {suffix}");
        let milestone_name = format!("[test] Beta Release {suffix}");
        let milestone_updated = format!("[test] GA Release {suffix}");

        // Create a team (projectCreate requires teamIds).
        let team = create_test_team();
        let team_id = team.id.clone();

        // Create a test project via the SDK.
        let client = Client::from_token(test_token()).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let project: Project = rt.block_on(async {
            let input = ProjectCreateInput {
                name: project_label.clone(),
                team_ids: vec![team_id],
                ..Default::default()
            };
            retry_create(|| {
                let input = input.clone();
                async { client.project_create::<Project>(input).send().await }
            })
            .await
        });
        let project_id = project.id.as_ref().unwrap().to_string();
        let _project_guard = ProjectGuard {
            token: token.clone(),
            id: project_id.clone(),
        };

        // Create a milestone via CLI (use project_id to avoid ambiguity with stale data).
        let (output, milestone_name) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "project-milestones",
            "create",
            &milestone_name,
            "--project",
            &project_id,
            "--target-date",
            "2026-12-31",
            "--description",
            "Test milestone for CLI CRUD.",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "milestone create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let milestone_id = created["id"]
            .as_str()
            .expect("milestone should have id")
            .to_string();

        // List milestones.
        // Linear may take a moment to propagate the new milestone, so retry.
        let milestone_id_clone = milestone_id.clone();
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "project-milestones",
                    "list",
                    "--project",
                    &project_id,
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if !output.status.success() {
                return Err(format!("milestone list failed: {stdout}"));
            }
            let milestones: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            let arr = milestones.as_array().ok_or("not an array")?;
            if arr
                .iter()
                .any(|m| m["id"].as_str() == Some(&milestone_id_clone))
            {
                Ok(())
            } else {
                Err("created milestone not in list".to_string())
            }
        })
        .expect("list should include the created milestone (after retries)");

        // Read the milestone by name (uses name resolution).
        // Name resolution queries the same list, so also retry.
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "project-milestones",
                    "read",
                    &milestone_name,
                    "--project",
                    &project_id,
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if !output.status.success() {
                return Err(format!("milestone read by name failed: {stdout}"));
            }
            let read_ms: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            if read_ms["id"].as_str() == Some(milestone_id.as_str()) {
                Ok(())
            } else {
                Err("read returned wrong milestone".to_string())
            }
        })
        .expect("milestone read by name should return the created milestone (after retries)");

        // Update the milestone.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "project-milestones",
                "update",
                &milestone_id,
                "--name",
                &milestone_updated,
                "--target-date",
                "2027-03-15",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "milestone update should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let updated: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(
            updated["name"].as_str(),
            Some(milestone_updated.as_str()),
            "updated name should match"
        );

        // Delete the milestone.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "project-milestones",
                "delete",
                &milestone_id,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "milestone delete should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Clean up: delete the test project.
        rt.block_on(async {
            client.project_delete::<Project>(project_id).await.unwrap();
        });
    }

    // ── Projects create ─────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn projects_create_and_delete() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI projects create {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create a project via CLI (with retry for transient "conflict on insert" errors).
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "projects",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--description",
            "Automated CLI test project — will be deleted.",
            "--priority",
            "3",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "projects create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let project_id = created["id"]
            .as_str()
            .expect("created project should have id")
            .to_string();
        let _project_guard = ProjectGuard {
            token: token.clone(),
            id: project_id.clone(),
        };
        assert!(
            created.get("name").is_some(),
            "created project should have name"
        );
        assert!(
            created.get("slugId").is_some(),
            "created project should have slugId"
        );

        // List projects and verify the created one is present.
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "projects",
                    "list",
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if !output.status.success() {
                return Err(format!("projects list failed: {stdout}"));
            }
            let projects: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            let arr = projects.as_array().ok_or("not an array")?;
            if arr.iter().any(|p| p["id"].as_str() == Some(&project_id)) {
                Ok(())
            } else {
                Err("created project not in list".to_string())
            }
        })
        .expect("projects list should include the created project (after retries)");

        // Clean up: delete the test project via SDK.
        let client = Client::from_token(test_token()).unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            client.project_delete::<Project>(project_id).await.unwrap();
        });
    }

    // ── Projects delete / unarchive ────────────────────────────────────────

    /// Lists active projects through the CLI and reports whether `project_id` is among them.
    fn project_in_active_list(token: &str, project_id: &str) -> Result<bool, String> {
        let output = lineark()
            .args(["--api-token", token, "--format", "json", "projects", "list"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            return Err(format!(
                "projects list failed.\nstdout: {stdout}\nstderr: {stderr}"
            ));
        }
        let projects: serde_json::Value =
            serde_json::from_str(&stdout).map_err(|e| e.to_string())?;
        let arr = projects.as_array().ok_or("not an array")?;
        Ok(arr.iter().any(|p| p["id"].as_str() == Some(project_id)))
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn projects_delete_and_unarchive_by_name() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI projects delete/unarchive {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        let (output, name) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "projects",
            "create",
            &unique_name,
            "--team",
            &team_key,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "projects create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let project_id = created["id"]
            .as_str()
            .expect("created project should have id")
            .to_string();
        let _project_guard = ProjectGuard {
            token: token.clone(),
            id: project_id.clone(),
        };

        // Delete by name (retried: name lookup is eventually consistent after a create).
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "projects",
                    "delete",
                    &name,
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !output.status.success() {
                return Err(format!(
                    "projects delete failed.\nstdout: {stdout}\nstderr: {stderr}"
                ));
            }
            let deleted: serde_json::Value =
                serde_json::from_str(&stdout).map_err(|e| e.to_string())?;
            assert_eq!(deleted["id"].as_str(), Some(project_id.as_str()));
            Ok(())
        })
        .expect("projects delete by name should succeed (after retries)");

        retry_with_backoff(8, || match project_in_active_list(&token, &project_id)? {
            false => Ok(()),
            true => Err("deleted project still in projects list".to_string()),
        })
        .expect("a deleted project should drop out of projects list");

        // Unarchive by name: the lookup must find the trashed project.
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "projects",
                    "unarchive",
                    &name,
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !output.status.success() {
                return Err(format!(
                    "projects unarchive failed.\nstdout: {stdout}\nstderr: {stderr}"
                ));
            }
            let unarchived: serde_json::Value =
                serde_json::from_str(&stdout).map_err(|e| e.to_string())?;
            assert_eq!(unarchived["id"].as_str(), Some(project_id.as_str()));
            Ok(())
        })
        .expect("projects unarchive by name should succeed (after retries)");

        retry_with_backoff(8, || match project_in_active_list(&token, &project_id)? {
            true => Ok(()),
            false => Err("unarchived project not back in projects list".to_string()),
        })
        .expect("an unarchived project should be back in projects list");
    }

    // ── Projects list includes lead field ─────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn projects_list_json_includes_lead_field() {
        let token = test_token();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "projects",
                "list",
            ])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "projects list should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        let arr = json.as_array().expect("should be an array");
        // Every project row should have a "lead" field (string, possibly empty).
        for project in arr {
            assert!(
                project.get("lead").is_some(),
                "each project should have a 'lead' field"
            );
            assert!(
                project["lead"].is_string(),
                "lead should be a flat string, got: {}",
                project["lead"]
            );
        }
    }

    // ── Projects list --led-by-me ──────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn projects_list_led_by_me_returns_array() {
        let token = test_token();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "projects",
                "list",
                "--led-by-me",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "projects list --led-by-me should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            json.is_array(),
            "projects list --led-by-me should return an array"
        );
    }

    // ── Projects read ──────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn projects_read_by_id_and_name() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI projects read {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create a project with --lead me (with retry for transient API errors).
        // Shadow `unique_name` so subsequent reads/asserts use the name actually
        // sent to Linear — the helper may have appended a retry suffix.
        let (output, unique_name) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "projects",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--lead",
            "me",
            "--description",
            "Test project for read command.",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "projects create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let project_id = created["id"].as_str().unwrap().to_string();
        let _project_guard = ProjectGuard {
            token: token.clone(),
            id: project_id.clone(),
        };

        // Read by UUID.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "projects",
                "read",
                &project_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "projects read by UUID should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(detail["id"].as_str(), Some(project_id.as_str()));
        assert_eq!(detail["name"].as_str(), Some(unique_name.as_str()));
        assert!(
            detail.get("lead").is_some() && !detail["lead"].is_null(),
            "read output should have a lead (set to me)"
        );
        assert!(
            detail.get("members").is_some(),
            "read output should have members field"
        );
        assert!(
            detail.get("teams").is_some(),
            "read output should have teams field"
        );
        assert!(
            detail.get("description").is_some(),
            "read output should have description field"
        );

        // Read by name (with retry for propagation).
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "projects",
                    "read",
                    &unique_name,
                ])
                .output()
                .expect("failed to execute lineark");
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).to_string();
                return Err(format!(
                    "read by name failed.\nstdout: {stdout}\nstderr: {stderr}"
                ));
            }
            let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            if detail["id"].as_str() == Some(project_id.as_str()) {
                Ok(())
            } else {
                Err("read by name returned wrong project".to_string())
            }
        })
        .expect("projects read by name should resolve correctly (after retries)");

        // Clean up.
        let client = Client::from_token(test_token()).unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            client.project_delete::<Project>(project_id).await.unwrap();
        });
    }

    // ── Projects create with --members ──────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn projects_create_with_members_and_read_back() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI members test {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create a project with --lead me --members me (with retry for transient API errors).
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "projects",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--lead",
            "me",
            "--members",
            "me",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "projects create with --members should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let project_id = created["id"].as_str().unwrap().to_string();
        let _project_guard = ProjectGuard {
            token: token.clone(),
            id: project_id.clone(),
        };

        // Get the authenticated user's info for comparison.
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "whoami"])
            .output()
            .unwrap();
        let whoami: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let my_id = whoami["id"].as_str().unwrap();

        // Read the project back and verify members.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "projects",
                "read",
                &project_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "projects read should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();

        // Lead should be me.
        let lead = &detail["lead"];
        assert!(!lead.is_null(), "lead should not be null");
        assert_eq!(
            lead["id"].as_str(),
            Some(my_id),
            "lead should be the authenticated user"
        );

        // Members should include me.
        let members = detail["members"]
            .as_array()
            .expect("members should be an array");
        assert!(
            members.iter().any(|m| m["id"].as_str() == Some(my_id)),
            "members should include the authenticated user"
        );

        // Clean up.
        let client = Client::from_token(test_token()).unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            client.project_delete::<Project>(project_id).await.unwrap();
        });
    }

    // ── Projects update ─────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn projects_update_multiple_fields_and_clear_lead() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI projects update {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );
        let updated_name = format!("{unique_name} (renamed)");

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create a project with a lead and target date set.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "projects",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--lead",
            "me",
            "--description",
            "Initial description.",
            "--target-date",
            "2026-12-31",
            "--priority",
            "3",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "projects create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let project_id = created["id"].as_str().unwrap().to_string();
        let _project_guard = ProjectGuard {
            token: token.clone(),
            id: project_id.clone(),
        };

        // Update name, description, and priority in a single call.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "projects",
                "update",
                &project_id,
                "--name",
                &updated_name,
                "--description",
                "Updated description.",
                "--priority",
                "urgent",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "projects update should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let updated: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(
            updated["name"].as_str(),
            Some(updated_name.as_str()),
            "name should be updated"
        );

        // Read it back and verify the description/priority also persisted.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "projects",
                "read",
                &project_id,
            ])
            .output()
            .unwrap();
        let detail: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("read output should parse");
        assert_eq!(
            detail["description"].as_str(),
            Some("Updated description."),
            "description should be updated"
        );
        assert_eq!(detail["priority"].as_i64(), Some(1), "priority should be 1");
        assert!(
            !detail["lead"].is_null(),
            "lead should still be set before clear-lead"
        );

        // Clear the lead and target date.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "projects",
                "update",
                &project_id,
                "--clear-lead",
                "--clear-target-date",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "projects update --clear-lead should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Read back and verify lead/target-date are now null.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "projects",
                "read",
                &project_id,
            ])
            .output()
            .unwrap();
        let detail: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            detail["lead"].is_null(),
            "lead should be null after --clear-lead, got: {}",
            detail["lead"]
        );
        assert!(
            detail["targetDate"].is_null(),
            "targetDate should be null after --clear-target-date, got: {}",
            detail["targetDate"]
        );
    }

    // ── Projects update requires at least one field ─────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn projects_update_without_fields_fails() {
        let token = test_token();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "projects",
                "update",
                "any-id",
            ])
            .output()
            .expect("failed to execute lineark");
        assert!(
            !output.status.success(),
            "projects update without fields should fail"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("No update fields provided"),
            "expected 'No update fields provided' error, got: {stderr}"
        );
    }

    // ── Issues create with --assignee me ───────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_create_with_assignee_me() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI assignee me {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Get my user ID.
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "whoami"])
            .output()
            .unwrap();
        let whoami: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let my_name = whoami["name"].as_str().unwrap_or("").to_string();

        // Create an issue with --assignee me.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--assignee",
            "me",
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create --assignee me should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_id = created["id"].as_str().unwrap().to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Read the issue back and verify assignee.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &issue_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let detail: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let assignee_name = detail["assignee"]["name"].as_str().unwrap_or("");
        assert_eq!(
            assignee_name, my_name,
            "assignee should be the authenticated user"
        );

        // Clean up.
        delete_issue(&issue_id);
    }

    // ── Issues update with --assignee me ───────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_update_with_assignee_me() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI update assignee me {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Get my user ID.
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "whoami"])
            .output()
            .unwrap();
        let whoami: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let my_name = whoami["name"].as_str().unwrap_or("").to_string();

        // Create an unassigned issue.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_id = created["id"].as_str().unwrap().to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Update with --assignee me.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "update",
                &issue_id,
                "--assignee",
                "me",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues update --assignee me should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Read the issue back and verify assignee (retry for eventual consistency).
        let token_r = token.clone();
        let issue_id_r = issue_id.clone();
        let my_name_r = my_name.clone();
        retry_with_backoff(5, move || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token_r,
                    "--format",
                    "json",
                    "issues",
                    "read",
                    &issue_id_r,
                ])
                .output()
                .unwrap();
            let detail: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            let assignee_name = detail["assignee"]["name"].as_str().unwrap_or("");
            if assignee_name == my_name_r {
                Ok(())
            } else {
                Err(format!(
                    "after update, assignee should be '{}', got '{}'",
                    my_name_r, assignee_name
                ))
            }
        })
        .expect("after update, assignee should be the authenticated user");

        // Clean up.
        delete_issue(&issue_id);
    }

    // ── Text flags from stdin ────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn stdin_text_flags_store_text_byte_for_byte() {
        let token = test_token();
        // lineark sends the text byte for byte. Linear stores comment bodies
        // exactly, but trims trailing whitespace from issue descriptions, so the
        // description comes back as `text.trim_end()`. Interior bytes (backticks,
        // `$VARS`, inner newlines) must round-trip unchanged either way.
        let text = "a `b` $HOME\nsecond line\n";
        let trimmed_by_linear = text.trim_end();
        let unique_name = format!(
            "[test] CLI stdin_text {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );
        let team = create_test_team();

        let (output, _) = run_lineark_with_retry_stdin(
            &[
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "create",
                &unique_name,
                "--team",
                &team.key,
                "-d",
                "-",
            ],
            Some(text),
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issue create with -d - should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_id = created["id"].as_str().unwrap().to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        let (output, _) = run_lineark_with_retry_stdin(
            &[
                "--api-token",
                &token,
                "--format",
                "json",
                "comments",
                "create",
                &issue_id,
                "--body",
                "-",
            ],
            Some(text),
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "comment create with --body - should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &issue_id,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues read should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let issue: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(
            issue["description"].as_str(),
            Some(trimmed_by_linear),
            "description bytes"
        );
        let bodies: Vec<&str> = issue["comments"]
            .as_array()
            .expect("comments array")
            .iter()
            .filter_map(|c| c["body"].as_str())
            .collect();
        assert_eq!(bodies, vec![text], "comment body bytes");
    }

    // ── Teams read: workflow states ──────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn teams_read_lists_workflow_states_sorted() {
        let token = test_token();
        let team = create_test_team();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "teams",
                "read",
                &team.id,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "teams read should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let states = detail["states"]
            .as_array()
            .expect("states should be a flat array");
        assert!(
            states.iter().any(|s| s["type"] == "completed"),
            "a fresh team has a completed state: {stdout}"
        );
        for s in states {
            assert!(s["id"].is_string(), "state id: {s}");
            assert!(s["name"].is_string(), "state name: {s}");
            assert!(s["type"].is_string(), "state type: {s}");
            assert!(s["position"].is_number(), "state position: {s}");
        }
        // Sorted by type in workflow order.
        let order = [
            "triage",
            "backlog",
            "unstarted",
            "started",
            "completed",
            "canceled",
        ];
        let ranks: Vec<usize> = states
            .iter()
            .map(|s| {
                order
                    .iter()
                    .position(|o| s["type"] == *o)
                    .unwrap_or(order.len())
            })
            .collect();
        assert!(
            ranks.windows(2).all(|w| w[0] <= w[1]),
            "not sorted: {stdout}"
        );
        assert!(detail["defaultIssueState"]["name"].is_string(), "{stdout}");
    }

    // ── Issues list filters ──────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_list_filters_by_label_and_status_and_pages_with_all() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();

        // Two team labels with unique names.
        let started = chrono::Utc::now() - chrono::Duration::minutes(1);
        let mut label_names = Vec::new();
        let mut label_ids = Vec::new();
        let mut _label_guards = Vec::new();
        for tag in ["a", "b"] {
            let (output, name) = run_lineark_with_retry(&[
                "--api-token",
                &token,
                "--format",
                "json",
                "labels",
                "create",
                &format!("[test] lf-{tag} {suffix}"),
                "--team",
                &team.key,
            ]);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "labels create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
            );
            let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            let id = created["id"].as_str().unwrap().to_string();
            _label_guards.push(LabelGuard {
                token: token.clone(),
                id: id.clone(),
            });
            label_names.push(name);
            label_ids.push(id);
        }

        // Issue A: label a, In Progress. Issue B: label b, Todo. Issue C: no label, Backlog.
        let mut ids = Vec::new();
        let mut _issue_guards = Vec::new();
        for (tag, label, status) in [
            // By UUID: no name lookup right after the labels were created.
            ("A", Some(&label_ids[0]), "In Progress"),
            ("B", Some(&label_ids[1]), "Todo"),
            ("C", None, "Backlog"),
        ] {
            let title = format!("[test] CLI list filters {tag} {suffix}");
            let mut args = vec![
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "create",
                &title,
                "--team",
                &team.key,
                "--status",
                status,
            ];
            if let Some(l) = label {
                args.extend(["--labels", l.as_str()]);
            }
            let (output, _) = run_lineark_with_retry(&args);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "issue create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
            );
            let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            _issue_guards.push(IssueGuard {
                token: token.clone(),
                id: created["id"].as_str().unwrap().to_string(),
            });
            // `issues list` JSON identifies issues by `identifier`.
            ids.push(created["identifier"].as_str().unwrap().to_string());
        }

        let list = |extra: &[&str]| -> Result<Vec<String>, String> {
            let mut args = vec![
                "--api-token",
                token.as_str(),
                "--format",
                "json",
                "issues",
                "list",
                "--team",
                team.key.as_str(),
            ];
            args.extend_from_slice(extra);
            let output = lineark().args(&args).output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !output.status.success() {
                return Err(format!(
                    "issues list failed\nstdout: {stdout}\nstderr: {stderr}"
                ));
            }
            let items: Vec<serde_json::Value> =
                serde_json::from_str(&stdout).map_err(|e| format!("{e}: {stdout}"))?;
            Ok(items
                .iter()
                .filter_map(|i| i["identifier"].as_str().map(str::to_string))
                .collect())
        };
        let only = |extra: &[&str], want: &[&String]| {
            retry_with_backoff(8, || {
                let mut got = list(extra)?;
                got.sort();
                let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
                want.sort();
                if got == want {
                    Ok(())
                } else {
                    Err(format!("{extra:?}: got {got:?}, want {want:?}"))
                }
            })
            .unwrap_or_else(|e| panic!("{e}"));
        };

        only(&["--label", label_names[0].as_str()], &[&ids[0]]);
        only(&["--status", "Todo"], &[&ids[1]]);
        only(
            &["--label", &format!("{},{}", label_names[0], label_names[1])],
            &[&ids[0], &ids[1]],
        );
        // Filters combine (AND).
        let both = format!("{},{}", label_names[0], label_names[1]);
        only(&["--label", &both, "--status", "Todo"], &[&ids[1]]);
        only(&["--state", "In Progress"], &[&ids[0]]);
        only(
            &["--creator", "me", "--show-done"],
            &[&ids[0], &ids[1], &ids[2]],
        );
        only(&["--assignee", "me"], &[]);
        let since = started.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        only(&["--created-after", &since], &[&ids[0], &ids[1], &ids[2]]);
        only(&["--updated-after", "2999-01-01"], &[]);
        // Paging: 2 per request still returns all 3.
        only(
            &["--all", "--page-size", "2", "--show-done"],
            &[&ids[0], &ids[1], &ids[2]],
        );

        // users list --include-disabled works and lists at least everyone else.
        let count = |extra: &[&str]| {
            let mut args = vec![
                "--api-token",
                token.as_str(),
                "--format",
                "json",
                "users",
                "list",
            ];
            args.extend_from_slice(extra);
            let output = lineark().args(&args).output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "users list {extra:?} should succeed.\nstdout: {stdout}\nstderr: {stderr}"
            );
            serde_json::from_str::<Vec<serde_json::Value>>(&stdout)
                .unwrap()
                .len()
        };
        assert!(count(&["--include-disabled"]) >= count(&[]));
    }

    /// Linear resolves an ISO 8601 duration in `--updated-after` relative to now.
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_list_updated_after_relative_duration() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();
        let (_id, identifier, _issue_guard) = create_test_issue(
            &token,
            &team.key,
            &format!("[test] CLI updated-after duration {suffix}"),
            &[],
        );

        let list = |after: &str| -> Result<Vec<String>, String> {
            let output = lineark()
                .args([
                    "--api-token",
                    token.as_str(),
                    "--format",
                    "json",
                    "issues",
                    "list",
                    "--team",
                    team.key.as_str(),
                    "--updated-after",
                    after,
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !output.status.success() {
                return Err(format!(
                    "issues list --updated-after {after} failed\nstdout: {stdout}\nstderr: {stderr}"
                ));
            }
            let items: Vec<serde_json::Value> =
                serde_json::from_str(&stdout).map_err(|e| format!("{e}: {stdout}"))?;
            Ok(items
                .iter()
                .filter_map(|i| i["identifier"].as_str().map(str::to_string))
                .collect())
        };

        // Updated within the last day: found once the filter index catches up.
        retry_with_backoff(8, || {
            let got = list("-P1D")?;
            if got.contains(&identifier) {
                Ok(())
            } else {
                Err(format!("-P1D: {identifier} not in {got:?}"))
            }
        })
        .unwrap_or_else(|e| panic!("{e}"));

        // A day from now: nothing was updated after that.
        let got = list("P1D").unwrap_or_else(|e| panic!("{e}"));
        assert!(got.is_empty(), "P1D should match nothing: {got:?}");
    }

    // ── Issues history ───────────────────────────────────────────────────────

    // The free test workspaces return an empty `history` for every issue (checked
    // against the raw API: two status changes, polled for 9+ minutes, with and
    // without the team's groupIssueHistory). So this checks the command and its
    // output shape; `history_rows` has unit tests for the content, and the output
    // was checked by hand against a real workspace's history.
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_history_returns_state_rows() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();

        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &format!("[test] CLI issues_history {suffix}"),
            "--team",
            &team.key,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issue create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_id = created["id"].as_str().unwrap().to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "history",
                &issue_id,
            ])
            .arg("--states-only")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues history should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let rows: Vec<serde_json::Value> = serde_json::from_str(&stdout).unwrap();
        for r in &rows {
            assert_eq!(r["change"], "state", "{stdout}");
            for key in ["at", "actor", "from", "to"] {
                assert!(r.get(key).is_some(), "row missing {key}: {r}");
            }
        }

        // `issues read` gains creator, botActor and attachments (a flat array).
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &issue_id,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues read should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let issue: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(issue["creator"]["name"].is_string(), "creator: {stdout}");
        assert!(issue.get("botActor").is_some(), "botActor key: {stdout}");
        assert!(issue["attachments"].is_array(), "attachments: {stdout}");
    }

    /// `issues history --page-size 1` sends one request per entry (the cursor loop of
    /// `history_of_issue`) and prints exactly what the default page size prints. Linear
    /// may group close changes into one entry (and the free test workspaces may record
    /// none), so this never asserts a number of entries; the deterministic paging proof
    /// is `comments_list_pages_inside_the_issue`.
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_history_page_size_one_matches_default() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();
        let rt = tokio::runtime::Runtime::new().unwrap();

        let (issue_id, _identifier, _issue_guard) = create_test_issue(
            &token,
            &team.key,
            &format!("[test] CLI issues_history_paging {suffix}"),
            &[],
        );
        rt.block_on(settle());

        // Two writes, settled apart: a state change and a title change.
        let new_title = format!("[test] CLI issues_history_paging {suffix} renamed");
        for change in [["--status", "In Progress"], ["--title", new_title.as_str()]] {
            let output = retry_with_backoff(5, || {
                let output = lineark()
                    .args([
                        "--api-token",
                        &token,
                        "--format",
                        "json",
                        "issues",
                        "update",
                        &issue_id,
                    ])
                    .args(change)
                    .output()
                    .unwrap();
                if output.status.success() {
                    Ok(output)
                } else {
                    Err(format!(
                        "issues update {change:?} failed\nstdout: {}\nstderr: {}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    ))
                }
            })
            .unwrap_or_else(|e| panic!("{e}"));
            assert!(output.status.success());
            rt.block_on(settle());
        }

        let history = |extra: &[&str]| -> Result<(Vec<serde_json::Value>, String), String> {
            let output = lineark()
                .env("LINEARK_DEBUG", "1")
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "issues",
                    "history",
                    &issue_id,
                ])
                .args(extra)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            if !output.status.success() {
                return Err(format!(
                    "issues history {extra:?} failed\nstdout: {stdout}\nstderr: {stderr}"
                ));
            }
            let rows: Vec<serde_json::Value> =
                serde_json::from_str(&stdout).map_err(|e| format!("{e}: {stdout}"))?;
            Ok((rows, stderr))
        };

        // Read both until they agree: history recorded between the two reads would
        // make them differ for a reason other than paging.
        let (paged, stderr, default) = retry_with_backoff(5, || {
            let (paged, stderr) = history(&["--page-size", "1"])?;
            let (default, _) = history(&[])?;
            if paged != default {
                return Err(format!(
                    "--page-size 1 and the default differ:\n{paged:#?}\nvs\n{default:#?}"
                ));
            }
            Ok((paged, stderr, default))
        })
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(paged, default, "paging loses or duplicates nothing");

        // One request per entry at page size 1: at least one per distinct `at` (an
        // entry's rows share its `at`).
        let distinct_at: std::collections::HashSet<String> =
            paged.iter().map(|r| r["at"].to_string()).collect();
        let requests = stderr
            .lines()
            .filter(|l| {
                l.contains("graphql.operation.name=HistoryOfIssue") && l.contains("time.busy")
            })
            .count();
        assert!(
            requests >= distinct_at.len().max(1),
            "{requests} HistoryOfIssue requests for {} entries\nstderr: {stderr}",
            distinct_at.len()
        );
    }

    // ── Issues edit ──────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_edit_checks_one_item_and_leaves_the_rest() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();
        let text =
            format!("Plan {suffix}:\n- [ ] first item\n- [ ] second item\n\nfooter `x` $HOME");

        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &format!("[test] CLI issues_edit {suffix}"),
            "--team",
            &team.key,
            "-d",
            &text,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issue create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_id = created["id"].as_str().unwrap().to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Linear normalizes markdown when storing it (e.g. a blank line before a
        // list), so compare against the live description, not the text sent.
        let read_description = || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "issues",
                    "read",
                    &issue_id,
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "issues read should succeed.\nstdout: {stdout}\nstderr: {stderr}"
            );
            let issue: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            issue["description"].as_str().unwrap().to_string()
        };
        let before = read_description();
        assert!(before.contains("- [ ] second item"), "{before:?}");

        // A failing edit writes nothing.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "edit",
                &issue_id,
            ])
            .args(["--check", "second", "--replace", "not in the text", "x"])
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "an edit that doesn't match must fail"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("occurs 0 times"), "stderr: {stderr}");

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "edit",
                &issue_id,
            ])
            .args(["--check", "second"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues edit should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let edited: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(edited["edits"], 1);

        // Only the box changed. Linear stores a checked box as `[X]`.
        let after = read_description();
        let expected = before.replace("- [ ] second item", "- [x] second item");
        assert_eq!(after.replace("- [X] ", "- [x] "), expected);
    }

    // ── Backups ──────────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_update_backs_up_and_restores_description() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();
        let backups = tempfile::tempdir().unwrap();
        let text_a = format!("original `A` $HOME {suffix}\nsecond line");
        let text_b = format!("replacement B {suffix}");

        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &format!("[test] CLI backup {suffix}"),
            "--team",
            &team.key,
            "-d",
            &text_a,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issue create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_id = created["id"].as_str().unwrap().to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        let with_backups = || {
            let mut cmd = lineark();
            cmd.env("LINEARK_BACKUP_DIR", backups.path());
            cmd
        };

        // Overwrite A with B: A is backed up and its path is printed.
        let output = with_backups()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "update",
                &issue_id,
            ])
            .args(["-d", &text_b])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issue update should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let updated: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let backup = std::path::PathBuf::from(
            updated["backup"]
                .as_str()
                .expect("update output should include backup"),
        );
        assert!(
            backup.starts_with(backups.path().join("issue")),
            "{backup:?}"
        );
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), text_a);

        // Restore A from the backup through stdin; B gets backed up in turn.
        let output = with_backups()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "update",
                &issue_id,
            ])
            .args(["-d", "-"])
            .pipe_stdin(&backup)
            .unwrap()
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "restore should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let restored: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let second = restored["backup"].as_str().expect("second backup path");
        assert_eq!(std::fs::read_to_string(second).unwrap(), text_b);

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &issue_id,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues read should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let issue: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(issue["description"].as_str(), Some(text_a.as_str()));
    }

    // ── Comments list ────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn comments_list_flat_oldest_first_with_thread_parent() {
        use lineark_sdk::generated::inputs::{CommentCreateInput, IssueCreateInput};

        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();
        let client = Client::from_token(token.clone()).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();

        // An issue with 3 root comments and one reply to the first, created in order.
        let issue: Issue = rt.block_on(async {
            let input = IssueCreateInput {
                title: Some(format!("[test] CLI comments_list {suffix}")).into(),
                team_id: team.id.clone(),
                ..Default::default()
            };
            retry_create(|| {
                let input = input.clone();
                async { client.issue_create::<Issue>(input).await }
            })
            .await
        });
        let issue_id = issue.id.clone().unwrap();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        let mut comment_ids: Vec<String> = Vec::new();
        for (i, parent) in [(1, None), (2, None), (3, None), (4, Some(0usize))] {
            let input = CommentCreateInput {
                body: Some(format!("comment {i} {suffix}")).into(),
                issue_id: Some(issue_id.clone()).into(),
                parent_id: parent.map(|p: usize| comment_ids[p].clone()).into(),
                ..Default::default()
            };
            let comment: Comment = rt.block_on(retry_create(|| {
                let input = input.clone();
                async { client.comment_create::<Comment>(input).await }
            }));
            comment_ids.push(comment.id.clone().unwrap());
        }

        let list = |extra: &[&str]| -> Result<Vec<serde_json::Value>, String> {
            let mut args = vec![
                "--api-token",
                &token,
                "--format",
                "json",
                "comments",
                "list",
                &issue_id,
            ];
            args.extend_from_slice(extra);
            let output = lineark().args(&args).output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !output.status.success() {
                return Err(format!(
                    "comments list failed\nstdout: {stdout}\nstderr: {stderr}"
                ));
            }
            let items: Vec<serde_json::Value> =
                serde_json::from_str(&stdout).map_err(|e| format!("{e}: {stdout}"))?;
            if items.len() != 4 {
                return Err(format!(
                    "expected 4 comments, got {}: {stdout}",
                    items.len()
                ));
            }
            Ok(items)
        };

        let check = |items: &[serde_json::Value]| {
            let ids: Vec<&str> = items.iter().map(|c| c["id"].as_str().unwrap()).collect();
            assert_eq!(ids, comment_ids, "comments should be oldest first");
            assert!(items[..3].iter().all(|c| c["parentId"].is_null()));
            assert_eq!(items[3]["parentId"].as_str(), Some(comment_ids[0].as_str()));
            assert_eq!(
                items[0]["body"].as_str(),
                Some(format!("comment 1 {suffix}").as_str())
            );
            assert!(items[0]["user"]["name"].is_string(), "user should be set");
            for key in ["createdAt", "updatedAt", "resolvedAt", "botActor"] {
                assert!(items[0].get(key).is_some(), "missing {key}");
            }
        };

        let items = retry_with_backoff(8, || list(&[])).expect("comments list should return 4");
        check(&items);

        // Paging path: 2 per request still returns all 4, in order.
        let items = retry_with_backoff(8, || list(&["--all", "--page-size", "2"]))
            .expect("comments list --all --page-size 2 should return 4");
        check(&items);
    }

    /// `comments list` pages the issue's own `comments` connection
    /// (`comments_of_issue`): at page size 1, two comments take two requests, and both
    /// are listed oldest first.
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn comments_list_pages_inside_the_issue() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();
        let rt = tokio::runtime::Runtime::new().unwrap();

        let (issue_id, _identifier, _issue_guard) = create_test_issue(
            &token,
            &team.key,
            &format!("[test] CLI comments_list_paging {suffix}"),
            &[],
        );

        let mut bodies = Vec::new();
        for i in 1..=2 {
            // No `[test]` prefix: Linear may hand markdown brackets back escaped, and
            // the bodies are compared exactly (the issue guard deletes the comments).
            let body = format!("comment {i} {suffix}");
            let (output, _) = run_lineark_with_retry(&[
                "--api-token",
                &token,
                "--format",
                "json",
                "comments",
                "create",
                &issue_id,
                "--body",
                &body,
            ]);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "comments create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
            );
            bodies.push(body);
            rt.block_on(settle());
        }

        let (items, stderr) = retry_with_backoff(8, || {
            let output = lineark()
                .env("LINEARK_DEBUG", "1")
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "comments",
                    "list",
                    &issue_id,
                    "--page-size",
                    "1",
                    "--all",
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            if !output.status.success() {
                return Err(format!(
                    "comments list failed\nstdout: {stdout}\nstderr: {stderr}"
                ));
            }
            let items: Vec<serde_json::Value> =
                serde_json::from_str(&stdout).map_err(|e| format!("{e}: {stdout}"))?;
            if items.len() != 2 {
                return Err(format!(
                    "expected 2 comments, got {}: {stdout}",
                    items.len()
                ));
            }
            Ok((items, stderr))
        })
        .unwrap_or_else(|e| panic!("{e}"));

        let listed: Vec<&str> = items.iter().map(|c| c["body"].as_str().unwrap()).collect();
        assert_eq!(listed, bodies, "comments should be oldest first");
        let requests = stderr
            .lines()
            // Span-close lines only (`time.busy`), so a retried request counts once.
            .filter(|l| {
                l.contains("graphql.operation.name=CommentsOfIssue") && l.contains("time.busy")
            })
            .count();
        assert!(
            requests >= 2,
            "the cursor loop should send a second page; {requests} CommentsOfIssue requests\nstderr: {stderr}"
        );
    }

    // ── Comments create ──────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn comments_create_on_issue() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI comments_create {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create an issue to comment on.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        assert!(output.status.success(), "issue creation should succeed");
        let created: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_id = created["id"]
            .as_str()
            .expect("created issue should have id (UUID)");
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.to_string(),
        };

        // Create a comment (use UUID to avoid search index lag).
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "comments",
            "create",
            issue_id,
            "--body",
            "Automated CLI test comment.",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "comment create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let comment: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            comment.get("id").is_some(),
            "comment should have an id field"
        );

        // Clean up: permanently delete the issue.
        delete_issue(issue_id);
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn comments_create_and_delete() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI comments_delete {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create an issue to comment on.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        assert!(output.status.success(), "issue creation should succeed");
        let created: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let issue_id = created["id"]
            .as_str()
            .expect("created issue should have id (UUID)")
            .to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Create a comment.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "comments",
            "create",
            &issue_id,
            "--body",
            "Comment that will be deleted.",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "comment create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let comment: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let comment_id = comment["id"]
            .as_str()
            .expect("comment should have an id")
            .to_string();

        // Delete the comment.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "comments",
                "delete",
                &comment_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "comments delete should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        // Verify the delete response indicates success.
        let delete_result: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(
            delete_result["success"].as_bool(),
            Some(true),
            "delete response should have success: true"
        );

        // Verify the comment is gone from the issue.
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "issues",
                    "read",
                    &issue_id,
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if !output.status.success() {
                return Err(format!("issues read failed: {stdout}"));
            }
            let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            let comments = detail.get("comments").and_then(|n| n.as_array());
            let Some(comments) = comments else {
                return Err("comments field missing".to_string());
            };
            let has_deleted = comments
                .iter()
                .any(|c| c["id"].as_str() == Some(&comment_id));
            if has_deleted {
                Err("deleted comment still present".to_string())
            } else {
                Ok(())
            }
        })
        .expect("comment should be gone after deletion (after retries)");

        // Clean up: permanently delete the issue.
        delete_issue(&issue_id);
    }

    // ── Teams CRUD ──────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn teams_create_and_delete() {
        let token = test_token();

        // Create a team via CLI.
        let unique_name = format!(
            "[test] tm-create {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "teams",
            "create",
            &unique_name,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "teams create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let team_id = created["id"]
            .as_str()
            .expect("created team should have id")
            .to_string();
        let _team_guard = TeamGuard {
            token: token.clone(),
            id: team_id.clone(),
        };
        assert!(
            created.get("name").is_some(),
            "created team should have name"
        );
        assert!(created.get("key").is_some(), "created team should have key");

        // Verify the team appears in the list.
        retry_with_backoff(8, || {
            let output = lineark()
                .args(["--api-token", &token, "--format", "json", "teams", "list"])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if !output.status.success() {
                return Err(format!("teams list failed: {stdout}"));
            }
            let teams: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            let arr = teams.as_array().ok_or("not an array")?;
            if arr.iter().any(|t| t["id"].as_str() == Some(&team_id)) {
                Ok(())
            } else {
                Err("created team not in list".to_string())
            }
        })
        .expect("teams list should include the created team (after retries)");

        // Clean up: delete the test team via SDK.
        delete_team(&team_id);
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn teams_create_update_read_and_delete() {
        let token = test_token();

        // Create a team.
        let unique_name = format!("[test] tm-crud {}", &uuid::Uuid::new_v4().to_string()[..8]);
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "teams",
            "create",
            &unique_name,
            "--description",
            "Original description.",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "teams create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let team_id = created["id"].as_str().unwrap().to_string();
        let _team_guard = TeamGuard {
            token: token.clone(),
            id: team_id.clone(),
        };

        // Update the team's description.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "teams",
                "update",
                &team_id,
                "--description",
                "Updated description.",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "teams update should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Read the team back and verify.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "teams",
                "read",
                &team_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "teams read should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(detail["id"].as_str(), Some(team_id.as_str()));
        assert_eq!(detail["description"].as_str(), Some("Updated description."));
        assert!(
            detail.get("members").is_some(),
            "read output should have members field"
        );

        // Delete the team via CLI.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "teams",
                "delete",
                &team_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "teams delete should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn teams_create_private() {
        let token = test_token();

        // `private` is no longer on TeamCreateInput's public schema, so the CLI
        // applies it with a follow-up teamUpdate. Verify the end state.
        let unique_name = format!(
            "[test] tm-private {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );
        let (output, used_name) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "teams",
            "create",
            &unique_name,
            "--private",
            "true",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        // Free-plan workspaces can't have private teams. There the CLI must
        // fail cleanly and roll back the team it created, not leave a public one.
        if !output.status.success() && stderr.contains("privateTeams") {
            assert!(
                stderr.contains("so it was not kept"),
                "failed private create should report the rollback.\nstderr: {stderr}"
            );
            // The list is eventually consistent, so give the delete time to show.
            retry_with_backoff(8, || {
                let output = lineark()
                    .args(["--api-token", &token, "--format", "json", "teams", "list"])
                    .output()
                    .unwrap();
                let stdout = String::from_utf8_lossy(&output.stdout).to_string();
                if !output.status.success() {
                    return Err(format!("teams list failed: {stdout}"));
                }
                let teams: serde_json::Value =
                    serde_json::from_str(&stdout).map_err(|e| e.to_string())?;
                let listed = teams
                    .as_array()
                    .ok_or("not an array")?
                    .iter()
                    .any(|t| t["name"].as_str() == Some(used_name.as_str()));
                if listed {
                    Err(format!("rolled-back team still listed: {used_name}"))
                } else {
                    Ok(())
                }
            })
            .expect("rolled-back team should not be listed (after retries)");
            return;
        }

        assert!(
            output.status.success(),
            "teams create --private should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let team_id = created["id"].as_str().unwrap().to_string();
        let _team_guard = TeamGuard {
            token: token.clone(),
            id: team_id.clone(),
        };

        let detail = retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "teams",
                    "read",
                    &team_id,
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            if !output.status.success() {
                return Err(format!("teams read failed: {stdout}\n{stderr}"));
            }
            let detail: serde_json::Value =
                serde_json::from_str(&stdout).map_err(|e| e.to_string())?;
            if detail["private"].as_bool() == Some(true) {
                Ok(detail)
            } else {
                Err(format!("team not private yet: {detail}"))
            }
        })
        .expect("created team should be private (after retries)");
        assert_eq!(detail["id"].as_str(), Some(team_id.as_str()));
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn teams_members_add_and_remove() {
        let token = test_token();

        // Create a team (the authenticated user becomes creator + auto-member).
        let unique_name = format!(
            "[test] tm-members {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "teams",
            "create",
            &unique_name,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "teams create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let team_id = created["id"].as_str().unwrap().to_string();
        let _team_guard = TeamGuard {
            token: token.clone(),
            id: team_id.clone(),
        };

        // Discover a different user to add as a member.
        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "whoami"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "whoami should succeed\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let whoami: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let my_id = whoami["id"].as_str().unwrap().to_string();

        let output = lineark()
            .args(["--api-token", &token, "--format", "json", "users", "list"])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "users list should succeed");
        let users: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
        let other_user = users
            .iter()
            .find(|u| u["id"].as_str() != Some(&my_id))
            .expect("workspace must have at least two users to run this test");
        let other_user_id = other_user["id"].as_str().unwrap().to_string();

        // Add the other user as a member — must succeed cleanly.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "teams",
                "members",
                "add",
                &team_id,
                "--user",
                &other_user_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "teams members add should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let membership: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            membership.get("id").is_some(),
            "membership should have an id"
        );

        // Verify the other user appears in team members.
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "teams",
                    "read",
                    &team_id,
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if !output.status.success() {
                return Err(format!("teams read failed: {stdout}"));
            }
            let detail: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            let members = detail["members"].as_array().ok_or("members missing")?;
            if members
                .iter()
                .any(|m| m["id"].as_str() == Some(&other_user_id))
            {
                Ok(())
            } else {
                Err("other user not found in team members".to_string())
            }
        })
        .expect("team should contain the added member (after retries)");

        // Remove the other user.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "teams",
                "members",
                "remove",
                &team_id,
                "--user",
                &other_user_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "teams members remove should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Clean up: delete the team.
        delete_team(&team_id);
    }

    // ── Relations ────────────────────────────────────────────────────────────

    /// Helper: create two test issues, returning their UUIDs and guards.
    fn create_two_issues(
        token: &str,
        team_key: &str,
    ) -> ((String, IssueGuard), (String, IssueGuard)) {
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let name_a = format!("[test] relation issue A {suffix}");
        let (out1, _) = run_lineark_with_retry(&[
            "--api-token",
            token,
            "--format",
            "json",
            "issues",
            "create",
            &name_a,
            "--team",
            team_key,
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&out1.stdout);
        let stderr = String::from_utf8_lossy(&out1.stderr);
        assert!(
            out1.status.success(),
            "issue A creation should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let a: serde_json::Value = serde_json::from_slice(&out1.stdout).unwrap();
        let a_id = a["id"].as_str().unwrap().to_string();
        let a_guard = IssueGuard {
            token: token.to_string(),
            id: a_id.clone(),
        };

        let name_b = format!("[test] relation issue B {suffix}");
        let (out2, _) = run_lineark_with_retry(&[
            "--api-token",
            token,
            "--format",
            "json",
            "issues",
            "create",
            &name_b,
            "--team",
            team_key,
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&out2.stdout);
        let stderr = String::from_utf8_lossy(&out2.stderr);
        assert!(
            out2.status.success(),
            "issue B creation should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let b: serde_json::Value = serde_json::from_slice(&out2.stdout).unwrap();
        let b_id = b["id"].as_str().unwrap().to_string();
        let b_guard = IssueGuard {
            token: token.to_string(),
            id: b_id.clone(),
        };

        ((a_id, a_guard), (b_id, b_guard))
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn relations_create_blocks() {
        let token = test_token();
        let team = create_test_team();
        let team_key = team.key.clone();
        let ((a_id, _ga), (b_id, _gb)) = create_two_issues(&token, &team_key);

        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "relations",
            "create",
            &a_id,
            "--blocks",
            &b_id,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "relations create --blocks should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let rel: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(rel.get("id").is_some(), "relation should have an id");
        assert_eq!(rel["type"].as_str(), Some("blocks"));
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn relations_create_blocked_by() {
        let token = test_token();
        let team = create_test_team();
        let team_key = team.key.clone();
        let ((a_id, _ga), (b_id, _gb)) = create_two_issues(&token, &team_key);

        // "A --blocked-by B" means B blocks A.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "relations",
            "create",
            &a_id,
            "--blocked-by",
            &b_id,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "relations create --blocked-by should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let rel: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(rel.get("id").is_some(), "relation should have an id");
        assert_eq!(rel["type"].as_str(), Some("blocks"));
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn relations_create_related() {
        let token = test_token();
        let team = create_test_team();
        let team_key = team.key.clone();
        let ((a_id, _ga), (b_id, _gb)) = create_two_issues(&token, &team_key);

        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "relations",
            "create",
            &a_id,
            "--related",
            &b_id,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "relations create --related should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let rel: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(rel.get("id").is_some(), "relation should have an id");
        assert_eq!(rel["type"].as_str(), Some("related"));
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn relations_create_duplicate() {
        let token = test_token();
        let team = create_test_team();
        let team_key = team.key.clone();
        let ((a_id, _ga), (b_id, _gb)) = create_two_issues(&token, &team_key);

        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "relations",
            "create",
            &a_id,
            "--duplicate",
            &b_id,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "relations create --duplicate should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let rel: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(rel.get("id").is_some(), "relation should have an id");
        assert_eq!(rel["type"].as_str(), Some("duplicate"));
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn relations_create_similar() {
        let token = test_token();
        let team = create_test_team();
        let team_key = team.key.clone();
        let ((a_id, _ga), (b_id, _gb)) = create_two_issues(&token, &team_key);

        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "relations",
            "create",
            &a_id,
            "--similar",
            &b_id,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "relations create --similar should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let rel: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(rel.get("id").is_some(), "relation should have an id");
        assert_eq!(rel["type"].as_str(), Some("similar"));
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn relations_create_and_delete() {
        let token = test_token();
        let team = create_test_team();
        let team_key = team.key.clone();
        let ((a_id, _ga), (b_id, _gb)) = create_two_issues(&token, &team_key);

        // Create a relation.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "relations",
            "create",
            &a_id,
            "--blocks",
            &b_id,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "relations create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let rel: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let rel_id = rel["id"]
            .as_str()
            .expect("relation should have id")
            .to_string();

        // Delete the relation.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "relations",
                "delete",
                &rel_id,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "relations delete should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let result: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(result["success"].as_bool(), Some(true));
    }

    // ── Comments update/resolve/unresolve ──────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn comments_update_resolve_unresolve_lifecycle() {
        let token = test_token();
        let client = Client::from_token(token.clone()).unwrap();
        let team = create_test_team();
        let team_id = team.id.clone();

        // Create an issue via SDK (more reliable than CLI for setup).
        let issue = tokio::runtime::Runtime::new().unwrap().block_on(async {
            client
                .issue_create::<Issue>(lineark_sdk::generated::inputs::IssueCreateInput {
                    title: Some(format!(
                        "[test] CLI comments_lifecycle {}",
                        &uuid::Uuid::new_v4().to_string()[..8]
                    ))
                    .into(),
                    team_id,
                    priority: Some(4).into(),
                    ..Default::default()
                })
                .await
                .unwrap()
        });
        let issue_id = issue.id.clone().unwrap();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Create a comment (retry to allow issue propagation).
        let comment_id = retry_with_backoff(8, || {
            let (output, _) = run_lineark_with_retry(&[
                "--api-token",
                &token,
                "--format",
                "json",
                "comments",
                "create",
                &issue_id,
                "--body",
                "Original body",
            ]);
            if !output.status.success() {
                return Err(String::from_utf8_lossy(&output.stderr).to_string());
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            let comment: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            Ok(comment["id"].as_str().unwrap().to_string())
        })
        .expect("comment create should succeed (after retries)");

        // Update the comment body.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "comments",
                "update",
                &comment_id,
                "--body",
                "Updated body",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "comment update should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let updated: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(
            updated["body"].as_str(),
            Some("Updated body"),
            "body should be updated"
        );

        // Resolve the comment.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "comments",
                "resolve",
                &comment_id,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "comment resolve should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let resolved: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            resolved["resolvedAt"].as_str().is_some(),
            "resolvedAt should be set after resolve"
        );

        // Unresolve the comment.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "comments",
                "unresolve",
                &comment_id,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "comment unresolve should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let unresolved: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            unresolved["resolvedAt"].is_null(),
            "resolvedAt should be null after unresolve"
        );

        // Delete the comment.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "comments",
                "delete",
                &comment_id,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "comment delete should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );

        // Clean up: permanently delete the issue.
        delete_issue(&issue_id);
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn comments_resolve_with_resolving_comment() {
        use lineark_sdk::generated::inputs::{CommentCreateInput, IssueCreateInput};

        let token = test_token();
        let client = Client::from_token(token.clone()).unwrap();
        let team = create_test_team();
        let team_id = team.id.clone();

        // Create an issue via SDK.
        let issue = tokio::runtime::Runtime::new().unwrap().block_on(async {
            client
                .issue_create::<Issue>(IssueCreateInput {
                    title: Some(format!(
                        "[test] CLI comments_resolve_with_resolving_comment {}",
                        &uuid::Uuid::new_v4().to_string()[..8]
                    ))
                    .into(),
                    team_id,
                    priority: Some(4).into(),
                    ..Default::default()
                })
                .await
                .unwrap()
        });
        let issue_id = issue.id.clone().unwrap();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Create a parent comment via CLI (retry to allow issue propagation).
        let parent_id = retry_with_backoff(8, || {
            let (output, _) = run_lineark_with_retry(&[
                "--api-token",
                &token,
                "--format",
                "json",
                "comments",
                "create",
                &issue_id,
                "--body",
                "Parent comment thread",
            ]);
            if !output.status.success() {
                return Err(String::from_utf8_lossy(&output.stderr).to_string());
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            let parent: serde_json::Value = serde_json::from_str(&stdout).unwrap();
            Ok(parent["id"].as_str().unwrap().to_string())
        })
        .expect("parent comment create should succeed (after retries)");

        // Create a reply comment via SDK (using parent_id).
        let reply = tokio::runtime::Runtime::new().unwrap().block_on(async {
            client
                .comment_create::<Comment>(CommentCreateInput {
                    body: Some("Reply that resolves thread".to_string()).into(),
                    issue_id: Some(issue_id.clone()).into(),
                    parent_id: Some(parent_id.clone()).into(),
                    ..Default::default()
                })
                .await
                .unwrap()
        });
        let reply_id = reply.id.clone().unwrap();

        // Resolve parent with --resolving-comment.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "comments",
                "resolve",
                &parent_id,
                "--resolving-comment",
                &reply_id,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "comment resolve with resolving-comment should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let resolved: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            resolved["resolvedAt"].as_str().is_some(),
            "resolvedAt should be set after resolve with resolving-comment"
        );

        // Clean up: permanently delete the issue.
        delete_issue(&issue_id);
    }

    // ── Issues find-branch ──────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_find_branch_returns_issue() {
        use lineark_sdk::generated::inputs::IssueCreateInput;

        let token = test_token();
        let client = Client::from_token(&token).unwrap();
        let team = create_test_team();
        let team_id = team.id.clone();

        // Create an issue via SDK to get the branch name.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (issue_id, branch_name) = rt.block_on(async {
            let input = IssueCreateInput {
                title: Some(format!(
                    "[test] CLI find-branch {}",
                    &uuid::Uuid::new_v4().to_string()[..8]
                ))
                .into(),
                team_id,
                priority: Some(4).into(),
                ..Default::default()
            };
            let entity = retry_create(|| {
                let input = input.clone();
                async { client.issue_create::<Issue>(input).await }
            })
            .await;
            let issue_id = entity.id.clone().unwrap();
            let branch_name = entity
                .branch_name
                .clone()
                .expect("created issue should have a branchName");
            (issue_id, branch_name)
        });

        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Run the CLI find-branch command.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "find-branch",
                &branch_name,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues find-branch should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            json.get("identifier").is_some(),
            "find-branch JSON should contain identifier"
        );
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_find_branch_no_match_exits_nonzero() {
        let token = test_token();
        lineark()
            .args([
                "--api-token",
                &token,
                "issues",
                "find-branch",
                "nonexistent-branch-abc-xyz-987654321",
            ])
            .assert()
            .failure()
            .stderr(predicate::str::contains("No issue found"));
    }

    // ── Issues list with --project filter ───────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_list_with_project_filter() {
        let token = test_token();

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create a project for the test (unique name to avoid conflicts).
        let project_label = format!(
            "[test] CLI project filter {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "projects",
            "create",
            &project_label,
            "--team",
            &team_key,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "projects create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created_project: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let project_id = created_project["id"]
            .as_str()
            .expect("created project should have id")
            .to_string();
        let project_name = created_project["name"]
            .as_str()
            .expect("created project should have name")
            .to_string();
        let _project_guard = ProjectGuard {
            token: token.clone(),
            id: project_id,
        };

        // Create an issue inside that project.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &format!(
                "[test] project filter issue {}",
                &uuid::Uuid::new_v4().to_string()[..8]
            ),
            "--team",
            &team_key,
            "--project",
            &project_name,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created_issue: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_id = created_issue["id"]
            .as_str()
            .expect("created issue should have id")
            .to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id,
        };

        // List issues with --project filter (retry for eventual consistency).
        retry_with_backoff(5, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "issues",
                    "list",
                    "--project",
                    &project_name,
                    "--limit",
                    "5",
                ])
                .output()
                .unwrap();
            if !output.status.success() {
                return Err(format!(
                    "issues list --project failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            let json: serde_json::Value =
                serde_json::from_str(&stdout).map_err(|e| format!("invalid JSON: {e}"))?;
            let arr = json
                .as_array()
                .ok_or_else(|| "expected array".to_string())?;
            if arr.is_empty() {
                return Err("no issues returned yet".to_string());
            }
            for issue in arr {
                assert!(
                    issue.get("identifier").is_some(),
                    "each issue should have an identifier"
                );
            }
            Ok(())
        })
        .expect("issues list --project should return at least one issue");
    }

    // ── Issues create with --estimate ───────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_create_with_estimate() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI estimate flag {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create an issue with --estimate.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "4",
            "--estimate",
            "3",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create --estimate should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_id = created["id"]
            .as_str()
            .expect("created issue should have id")
            .to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Update the issue with a different estimate.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "update",
                &issue_id,
                "--estimate",
                "5",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues update --estimate should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
    }

    // ── Issues list includes estimate field ─────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_list_json_includes_estimate_field() {
        let token = test_token();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "list",
                "--limit",
                "1",
            ])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "issues list should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        let arr = json.as_array().expect("should be an array");
        if let Some(issue) = arr.first() {
            assert!(
                issue.get("estimate").is_some(),
                "each issue in list output should have an 'estimate' field"
            );
        }
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_search_json_includes_estimate_field() {
        let token = test_token();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "search",
                "test",
                "--limit",
                "1",
            ])
            .output()
            .expect("failed to execute lineark");
        assert!(output.status.success(), "issues search should succeed");
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("output should be valid JSON");
        let arr = json.as_array().expect("should be an array");
        if let Some(issue) = arr.first() {
            assert!(
                issue.get("estimate").is_some(),
                "each issue in search output should have an 'estimate' field"
            );
        }
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_read_json_includes_estimate_field() {
        let token = test_token();
        let unique_name = format!(
            "[test] CLI estimate read {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );

        let team = create_test_team();
        let team_key = team.key.clone();

        // Create an issue.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "create",
            &unique_name,
            "--team",
            &team_key,
            "--priority",
            "4",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues create should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let created: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_id = created["id"]
            .as_str()
            .expect("created issue should have id")
            .to_string();
        let _issue_guard = IssueGuard {
            token: token.clone(),
            id: issue_id.clone(),
        };

        // Read the issue.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "read",
                &issue_id,
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues read should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let detail: serde_json::Value =
            serde_json::from_str(&stdout).expect("output should be valid JSON");
        assert!(
            detail.get("estimate").is_some(),
            "issues read output should have an 'estimate' field"
        );
        // Regression for #149: these association fields must be present in the
        // output (as null here, since this issue has none), not silently omitted.
        for key in ["project", "projectMilestone", "cycle", "parent"] {
            assert!(
                detail.get(key).is_some(),
                "issues read output should have a '{key}' key.\nstdout: {stdout}"
            );
        }
    }

    // ── Batch update ─────────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_batch_update_changes_priority() {
        use lineark_sdk::generated::inputs::IssueCreateInput;

        let token = test_token();
        let client = Client::from_token(&token).unwrap();
        let team = create_test_team();
        let team_id = team.id.clone();

        // Create two issues via SDK.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let issue_a = rt.block_on(async {
            client
                .issue_create::<Issue>(IssueCreateInput {
                    title: Some(format!(
                        "[test] CLI batch-update A {}",
                        &uuid::Uuid::new_v4().to_string()[..8]
                    ))
                    .into(),
                    team_id: team_id.clone(),
                    priority: Some(4).into(),
                    ..Default::default()
                })
                .await
                .unwrap()
        });
        let id_a = issue_a.id.clone().unwrap();
        let _guard_a = IssueGuard {
            token: token.clone(),
            id: id_a.clone(),
        };

        let issue_b = rt.block_on(async {
            client
                .issue_create::<Issue>(IssueCreateInput {
                    title: Some(format!(
                        "[test] CLI batch-update B {}",
                        &uuid::Uuid::new_v4().to_string()[..8]
                    ))
                    .into(),
                    team_id,
                    priority: Some(4).into(),
                    ..Default::default()
                })
                .await
                .unwrap()
        });
        let id_b = issue_b.id.clone().unwrap();
        let _guard_b = IssueGuard {
            token: token.clone(),
            id: id_b.clone(),
        };

        // Run batch-update via CLI.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "batch-update",
                &id_a,
                &id_b,
                "--priority",
                "1",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "batch-update should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let result: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let arr = result.as_array().expect("should be an array");
        assert_eq!(arr.len(), 2, "should return 2 updated issues");
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_batch_update_changes_status() {
        use lineark_sdk::generated::inputs::IssueCreateInput;

        let token = test_token();
        let client = Client::from_token(&token).unwrap();
        let team = create_test_team();
        let team_id = team.id.clone();

        // Create two issues.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let issue_a = rt.block_on(async {
            client
                .issue_create::<Issue>(IssueCreateInput {
                    title: Some(format!(
                        "[test] CLI batch-update status A {}",
                        &uuid::Uuid::new_v4().to_string()[..8]
                    ))
                    .into(),
                    team_id: team_id.clone(),
                    priority: Some(4).into(),
                    ..Default::default()
                })
                .await
                .unwrap()
        });
        let id_a = issue_a.id.clone().unwrap();
        let _guard_a = IssueGuard {
            token: token.clone(),
            id: id_a.clone(),
        };

        let issue_b = rt.block_on(async {
            client
                .issue_create::<Issue>(IssueCreateInput {
                    title: Some(format!(
                        "[test] CLI batch-update status B {}",
                        &uuid::Uuid::new_v4().to_string()[..8]
                    ))
                    .into(),
                    team_id,
                    priority: Some(4).into(),
                    ..Default::default()
                })
                .await
                .unwrap()
        });
        let id_b = issue_b.id.clone().unwrap();
        let _guard_b = IssueGuard {
            token: token.clone(),
            id: id_b.clone(),
        };

        // Run batch-update with --status "Done".
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "batch-update",
                &id_a,
                &id_b,
                "--status",
                "Done",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "batch-update --status should succeed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let result: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let arr = result.as_array().expect("should be an array");
        assert_eq!(arr.len(), 2, "should return 2 updated issues");
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_batch_update_invalid_id_fails() {
        let token = test_token();
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "batch-update",
                "FAKE-99999",
                "--priority",
                "2",
            ])
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "batch-update with invalid ID should fail"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("not found") || stderr.contains("Error"),
            "stderr should contain an error message, got: {stderr}"
        );
    }

    // ── Issues reorder ──────────────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_reorder_sets_all_three_order_fields() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();

        let (parent_id, _, _parent_guard) = create_test_issue(
            &token,
            &team.key,
            &format!("[test] reorder parent {suffix}"),
            &[],
        );
        // Same priority, so prioritySortOrder alone decides the order in Priority views.
        let mut children = Vec::new();
        for name in ["a", "b", "c"] {
            children.push(create_test_issue(
                &token,
                &team.key,
                &format!("[test] reorder child {name} {suffix}"),
                &["-p", "3", "--parent", &parent_id],
            ));
        }
        let (a, b, c) = (&children[0], &children[1], &children[2]);

        // Wanted order: C, A, B.
        let order = reorder(&token, &[&c.1, &a.1, &b.1], 3);
        assert_eq!(order, vec![c.1.clone(), a.1.clone(), b.1.clone()]);

        let values: Vec<(f64, f64, Option<f64>)> = [c, a, b]
            .iter()
            .map(|issue| read_sort_orders(&token, &issue.0))
            .collect();
        for w in values.windows(2) {
            assert!(w[0].0 < w[1].0, "sortOrder not ascending: {values:?}");
            assert!(
                w[0].1 < w[1].1,
                "prioritySortOrder not ascending: {values:?}"
            );
            assert!(
                w[0].2.unwrap() < w[1].2.unwrap(),
                "subIssueSortOrder not ascending: {values:?}"
            );
        }

        // A second reorder moves the block again; it must not trip Linear's tie handling.
        let order = reorder(&token, &[&b.1, &c.1, &a.1], 3);
        assert_eq!(order, vec![b.1.clone(), c.1.clone(), a.1.clone()]);
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_reorder_partial_does_not_interleave_with_unlisted_issues() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();

        let (parent_id, _, _parent_guard) = create_test_issue(
            &token,
            &team.key,
            &format!("[test] partial reorder parent {suffix}"),
            &[],
        );
        let mut children = Vec::new();
        for name in ["a", "b", "c", "d"] {
            children.push(create_test_issue(
                &token,
                &team.key,
                &format!("[test] partial reorder child {name} {suffix}"),
                &["-p", "3", "--parent", &parent_id],
            ));
        }
        let ids: Vec<&str> = children.iter().map(|c| c.1.as_str()).collect();

        // A full reorder packs A..D 0.01 apart; then move D to the top, with A after it.
        reorder(&token, &ids, 4);
        let order = reorder(&token, &[ids[3], ids[0]], 2);
        assert_eq!(order, vec![ids[3], ids[0]]);

        // Every field must read D, A, B, C: B and C were not listed and must not end up
        // between D and A.
        let values: Vec<(f64, f64, Option<f64>)> = [3, 0, 1, 2]
            .iter()
            .map(|&i| read_sort_orders(&token, &children[i].0))
            .collect();
        for w in values.windows(2) {
            assert!(w[0].0 < w[1].0, "sortOrder not D, A, B, C: {values:?}");
            assert!(
                w[0].1 < w[1].1,
                "prioritySortOrder not D, A, B, C: {values:?}"
            );
            assert!(
                w[0].2.unwrap() < w[1].2.unwrap(),
                "subIssueSortOrder not D, A, B, C: {values:?}"
            );
        }

        // `issues list --parent` shows the same order values, without reading each child.
        retry_with_backoff(8, || {
            let output = lineark()
                .args([
                    "--api-token",
                    &token,
                    "--format",
                    "json",
                    "issues",
                    "list",
                    "--parent",
                    &parent_id,
                ])
                .output()
                .expect("failed to execute lineark");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "issues list failed.\nstdout: {stdout}\nstderr: {stderr}"
            );
            let rows: Vec<serde_json::Value> = serde_json::from_str(&stdout).unwrap();
            // The filter index can lag: retry until every child shows the values just read.
            for (&i, value) in [3, 0, 1, 2].iter().zip(&values) {
                let Some(row) = rows
                    .iter()
                    .find(|r| r["identifier"].as_str() == Some(ids[i]))
                else {
                    return Err(format!("{} missing from issues list: {stdout}", ids[i]));
                };
                let got = (
                    row["sortOrder"].as_f64(),
                    row["prioritySortOrder"].as_f64(),
                    row["subIssueSortOrder"].as_f64(),
                );
                if got != (Some(value.0), Some(value.1), value.2) {
                    return Err(format!("{} has {got:?}, expected {value:?}", ids[i]));
                }
            }
            Ok(())
        })
        .expect("issues list --parent should show every child's order values (after retries)");

        // One field at a time: C before B in Manual order only.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "reorder",
                ids[2],
                ids[1],
                "--field",
                "manual",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues reorder --field manual failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let after: Vec<(f64, f64, Option<f64>)> = [3, 0, 2, 1]
            .iter()
            .map(|&i| read_sort_orders(&token, &children[i].0))
            .collect();
        assert!(
            after.windows(2).all(|w| w[0].0 < w[1].0),
            "sortOrder not D, A, C, B: {after:?}"
        );
        // prioritySortOrder and subIssueSortOrder are untouched: still D, A, B, C.
        assert_eq!(after[2].1, values[3].1, "{after:?}");
        assert_eq!(after[3].1, values[2].1, "{after:?}");
        assert_eq!(after[2].2, values[3].2, "{after:?}");
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_reorder_top_level_issues() {
        // Issues without a parent: subIssueSortOrder stays null, the other two fields order.
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();

        let mut issues = Vec::new();
        for name in ["a", "b", "c"] {
            issues.push(create_test_issue(
                &token,
                &team.key,
                &format!("[test] reorder top-level {name} {suffix}"),
                &["-p", "3"],
            ));
        }
        let (a, b, c) = (&issues[0], &issues[1], &issues[2]);

        let order = reorder(&token, &[&b.1, &c.1, &a.1], 3);
        assert_eq!(order, vec![b.1.clone(), c.1.clone(), a.1.clone()]);

        let values: Vec<(f64, f64, Option<f64>)> = [b, c, a]
            .iter()
            .map(|issue| read_sort_orders(&token, &issue.0))
            .collect();
        for w in values.windows(2) {
            assert!(w[0].0 < w[1].0, "sortOrder not ascending: {values:?}");
            assert!(
                w[0].1 < w[1].1,
                "prioritySortOrder not ascending: {values:?}"
            );
        }
        assert!(
            values.iter().all(|v| v.2.is_none()),
            "subIssueSortOrder should stay null: {values:?}"
        );

        // Partial reorder of team neighbours: A before B, with C (not listed) staying below.
        let order = reorder(&token, &[&a.1, &b.1], 2);
        assert_eq!(order, vec![a.1.clone(), b.1.clone()]);
        let values: Vec<(f64, f64, Option<f64>)> = [a, b, c]
            .iter()
            .map(|issue| read_sort_orders(&token, &issue.0))
            .collect();
        for w in values.windows(2) {
            assert!(w[0].0 < w[1].0, "sortOrder not A, B, C: {values:?}");
            assert!(w[0].1 < w[1].1, "prioritySortOrder not A, B, C: {values:?}");
        }

        // --field sub-issue has nothing to order here.
        let output = lineark()
            .args([
                "--api-token",
                &token,
                "issues",
                "reorder",
                &a.1,
                &b.1,
                "--field",
                "sub-issue",
            ])
            .output()
            .expect("failed to execute lineark");
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("share a parent"));
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_reorder_parent_field_sub_issue_changes_only_sub_issue_order() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();

        let (parent_id, parent_identifier, _parent_guard) = create_test_issue(
            &token,
            &team.key,
            &format!("[test] reorder parent {suffix}"),
            &[],
        );
        let mut children = Vec::new();
        for name in ["a", "b", "c"] {
            children.push(create_test_issue(
                &token,
                &team.key,
                &format!("[test] reorder child {name} {suffix}"),
                &["--parent", &parent_id],
            ));
        }

        let before: Vec<(f64, f64, Option<f64>)> = children
            .iter()
            .map(|issue| read_sort_orders(&token, &issue.0))
            .collect();

        // Move B to the top. A and C keep their current relative order after it.
        let b = &children[1];
        let args = ["--parent", &parent_identifier, &b.1, "--field", "sub-issue"];
        let order = reorder(&token, &args, 3);
        let mut rest: Vec<(f64, String)> = [0, 2]
            .iter()
            .map(|&i| (before[i].2.unwrap(), children[i].1.clone()))
            .collect();
        rest.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut expected = vec![b.1.clone()];
        expected.extend(rest.into_iter().map(|(_, identifier)| identifier));
        assert_eq!(order, expected);

        let mut sub_issue_values = Vec::new();
        for identifier in &order {
            let index = children.iter().position(|c| &c.1 == identifier).unwrap();
            let after = read_sort_orders(&token, &children[index].0);
            assert_eq!(
                after.0, before[index].0,
                "--field sub-issue must not change sortOrder"
            );
            assert_eq!(
                after.1, before[index].1,
                "--field sub-issue must not change prioritySortOrder"
            );
            sub_issue_values.push(after.2.unwrap());
        }
        assert!(
            sub_issue_values.windows(2).all(|w| w[0] < w[1]),
            "subIssueSortOrder not ascending: {sub_issue_values:?}"
        );

        // A re-run with the grid already in place must still succeed.
        let order = reorder(&token, &args, 3);
        assert_eq!(order, expected);
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_reorder_warns_when_priority_fights_the_order() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();

        let mut issues = Vec::new();
        for (name, priority) in [
            ("low", "4"),
            ("none", "0"),
            ("medium", "3"),
            ("medium2", "3"),
        ] {
            issues.push(create_test_issue(
                &token,
                &team.key,
                &format!("[test] reorder priority {name} {suffix}"),
                &["-p", priority],
            ));
        }
        let (low, none, medium, medium2) = (&issues[0], &issues[1], &issues[2], &issues[3]);

        // Low and No priority above Medium: a Priority view shows Medium first.
        let (_, stderr) = reorder_output(&token, &[&low.1, &none.1, &medium.1], 3);
        assert!(stderr.contains("Warning"), "expected a warning: {stderr}");
        assert!(
            stderr.contains(&format!("{} (Low) is above {} (Medium)", low.1, medium.1)),
            "{stderr}"
        );
        assert!(
            stderr.contains(&format!(
                "{} (No priority) is above {} (Medium)",
                none.1, medium.1
            )),
            "{stderr}"
        );

        // Priorities that go Medium, Low, No priority fit the order: no warning. Each issue
        // is alone in its priority group, so prioritySortOrder has nothing to change.
        let before: Vec<f64> = [medium, low, none]
            .iter()
            .map(|issue| read_sort_orders(&token, &issue.0).1)
            .collect();
        let (rows, stderr) = reorder_output(&token, &[&medium.1, &low.1, &none.1], 3);
        assert!(!stderr.contains("Warning"), "unexpected warning: {stderr}");
        let priorities: Vec<&str> = rows
            .iter()
            .map(|r| r["priority"].as_str().unwrap())
            .collect();
        assert_eq!(priorities, vec!["Medium", "Low", "No priority"]);
        let after: Vec<f64> = [medium, low, none]
            .iter()
            .map(|issue| read_sort_orders(&token, &issue.0).1)
            .collect();
        assert_eq!(before, after, "prioritySortOrder should not change");

        // --field priority with two Medium issues around a Low one: the Medium pair is
        // ordered as its own block, and the Low issue (alone in its group) does not move.
        // List the pair against their current order so a write is needed.
        let (first, last) =
            if read_sort_orders(&token, &medium.0).1 < read_sort_orders(&token, &medium2.0).1 {
                (medium2, medium)
            } else {
                (medium, medium2)
            };
        let before = read_sort_orders(&token, &low.0);
        let (_, stderr) = reorder_output(
            &token,
            &[&first.1, &low.1, &last.1, "--field", "priority"],
            3,
        );
        assert!(
            stderr.contains(&format!("{} (Low) is above {} (Medium)", low.1, last.1)),
            "{stderr}"
        );
        assert!(
            read_sort_orders(&token, &first.0).1 < read_sort_orders(&token, &last.0).1,
            "the Medium pair should be in the given order"
        );
        assert_eq!(
            read_sort_orders(&token, &low.0),
            before,
            "Low should not move"
        );

        // --field manual targets Manual views only: no warning.
        let (_, stderr) = reorder_output(&token, &[&none.1, &medium.1, "--field", "manual"], 2);
        assert!(!stderr.contains("Warning"), "unexpected warning: {stderr}");

        // --set-priority puts them in one group, ordered by prioritySortOrder.
        let (rows, stderr) = reorder_output(
            &token,
            &[&none.1, &low.1, &medium.1, "--set-priority", "high"],
            3,
        );
        assert!(!stderr.contains("Warning"), "unexpected warning: {stderr}");
        let identifiers: Vec<&str> = rows
            .iter()
            .map(|r| r["identifier"].as_str().unwrap())
            .collect();
        assert_eq!(identifiers, vec![&none.1, &low.1, &medium.1]);
        assert!(
            rows.iter().all(|r| r["priority"].as_str() == Some("High")),
            "every listed issue should be High: {rows:?}"
        );
        let values: Vec<f64> = [none, low, medium]
            .iter()
            .map(|issue| read_sort_orders(&token, &issue.0).1)
            .collect();
        assert!(
            values.windows(2).all(|w| w[0] < w[1]),
            "prioritySortOrder not ascending: {values:?}"
        );
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_reorder_parent_sets_priority_order_within_groups() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();

        let (parent_id, parent_identifier, _parent_guard) = create_test_issue(
            &token,
            &team.key,
            &format!("[test] reorder priority parent {suffix}"),
            &[],
        );
        let mut children = Vec::new();
        for (name, priority) in [("a", "3"), ("b", "3"), ("c", "3"), ("d", "4")] {
            children.push(create_test_issue(
                &token,
                &team.key,
                &format!("[test] reorder priority child {name} {suffix}"),
                &["-p", priority, "--parent", &parent_id],
            ));
        }
        let (a, b, c, d) = (&children[0], &children[1], &children[2], &children[3]);
        let before: Vec<(f64, f64, Option<f64>)> = children
            .iter()
            .map(|issue| read_sort_orders(&token, &issue.0))
            .collect();

        // C, B to the top of the Medium group: right above A, the other Medium child.
        let (_, stderr) = reorder_output(&token, &["--parent", &parent_identifier, &c.1, &b.1], 4);
        assert!(!stderr.contains("Warning"), "unexpected warning: {stderr}");
        let after: Vec<(f64, f64, Option<f64>)> = children
            .iter()
            .map(|issue| read_sort_orders(&token, &issue.0))
            .collect();
        assert!(
            after[2].1 < after[1].1 && after[1].1 < after[0].1,
            "prioritySortOrder not C, B, A: {after:?}"
        );
        assert!(
            after[2].2.unwrap() < after[1].2.unwrap(),
            "subIssueSortOrder not C, B: {after:?}"
        );
        for (i, (old, new)) in before.iter().zip(&after).enumerate() {
            assert_eq!(
                old.0, new.0,
                "--parent must not change sortOrder of child {i}"
            );
        }

        // A re-run changes nothing and still passes verification.
        let (_, stderr) = reorder_output(&token, &["--parent", &parent_identifier, &c.1, &b.1], 4);
        assert!(!stderr.contains("Warning"), "unexpected warning: {stderr}");
        let rerun: Vec<(f64, f64, Option<f64>)> = children
            .iter()
            .map(|issue| read_sort_orders(&token, &issue.0))
            .collect();
        assert_eq!(after, rerun, "a re-run should not change any value");

        // D (Low) on top: the Medium children still come first in a Priority view.
        let (_, stderr) = reorder_output(&token, &["--parent", &parent_identifier, &d.1], 4);
        // Which Medium child is named depends on sub-issue order: don't pin it.
        assert!(
            stderr.contains(&format!("{} (Low) is above ", d.1))
                && stderr.contains("(Medium, not listed)"),
            "expected a warning about D: {stderr}"
        );
        assert!(stderr.contains("Medium or higher"), "{stderr}");

        // --set-priority medium moves D into the Medium group, above C.
        let (rows, stderr) = reorder_output(
            &token,
            &[
                "--parent",
                &parent_identifier,
                &d.1,
                "--set-priority",
                "medium",
            ],
            4,
        );
        assert!(!stderr.contains("Warning"), "unexpected warning: {stderr}");
        let d_row = rows
            .iter()
            .find(|r| r["identifier"].as_str() == Some(d.1.as_str()))
            .unwrap();
        assert_eq!(d_row["priority"].as_str(), Some("Medium"), "{rows:?}");
        let values: Vec<f64> = [d, c, b, a]
            .iter()
            .map(|issue| read_sort_orders(&token, &issue.0).1)
            .collect();
        assert!(
            values.windows(2).all(|w| w[0] < w[1]),
            "prioritySortOrder not D, C, B, A: {values:?}"
        );
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_create_and_update_set_raw_sort_orders() {
        let token = test_token();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let team = create_test_team();

        // subIssueSortOrder is null on an issue without a parent.
        let (parent_id, _, _parent_guard) = create_test_issue(
            &token,
            &team.key,
            &format!("[test] raw sort order parent {suffix}"),
            &[],
        );
        let (id, _, _guard) = create_test_issue(
            &token,
            &team.key,
            &format!("[test] raw sort order {suffix}"),
            &["--parent", &parent_id, "--priority-sort-order", "-4242.25"],
        );
        assert_eq!(read_sort_orders(&token, &id).1, -4242.25);

        let output = lineark()
            .args([
                "--api-token",
                &token,
                "--format",
                "json",
                "issues",
                "update",
                &id,
                "--sort-order",
                "-1234.5",
                "--sub-issue-sort-order",
                "777",
            ])
            .output()
            .expect("failed to execute lineark");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues update failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        // The update output carries the stored order values.
        let updated: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(updated["sortOrder"].as_f64(), Some(-1234.5), "{stdout}");
        assert_eq!(
            updated["prioritySortOrder"].as_f64(),
            Some(-4242.25),
            "{stdout}"
        );
        assert_eq!(
            updated["subIssueSortOrder"].as_f64(),
            Some(777.0),
            "{stdout}"
        );
        assert_eq!(
            updated["parent"]["id"].as_str(),
            Some(parent_id.as_str()),
            "{stdout}"
        );

        let (sort_order, priority_sort_order, sub_issue_sort_order) = read_sort_orders(&token, &id);
        assert_eq!(sort_order, -1234.5);
        assert_eq!(priority_sort_order, -4242.25);
        assert_eq!(sub_issue_sort_order, Some(777.0));
    }

    // ── Reactions and issue links ────────────────────────────────────────────

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn reactions_add_remove_on_comment() {
        let token = test_token();
        let team = create_test_team();
        let title = format!(
            "[test] CLI reactions {}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );
        let (issue_id, identifier, _issue_guard) =
            create_test_issue(&token, &team.key, &title, &[]);

        // The comment goes away with the issue (and the team), with its reactions.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "comments",
            "create",
            &issue_id,
            "--body",
            &format!("Reaction target {}", &uuid::Uuid::new_v4().to_string()[..8]),
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "comment create failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let comment: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let comment_id = comment["id"].as_str().unwrap().to_string();

        // add 👍: creates the reaction and prints the form Linear stores.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "reactions",
            "add",
            "👍",
            "--comment",
            &comment_id,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "reactions add failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let first: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let reaction_id = first["id"].as_str().expect("reaction id").to_string();
        let stored = first["emoji"].as_str().expect("stored emoji").to_string();
        // Recorded for `reactions add --help` (run with --nocapture to see it).
        println!("Linear stores 👍 as {stored:?}");
        // `reactions add --help` says so.
        assert_eq!(stored, "+1", "{stdout}");
        assert_eq!(first["target"]["type"], "comment", "{stdout}");
        assert_eq!(first["target"]["id"], comment_id.as_str(), "{stdout}");

        // Once the comment shows the reaction, add 👍 again: the CLI finds the viewer's
        // reaction (stored as `+1`) and sends nothing; still one reaction.
        let ids = retry_with_backoff(8, || {
            let ids = comment_reaction_ids(&token, &comment_id)?;
            if ids.is_empty() {
                return Err("the reaction isn't visible yet".into());
            }
            Ok(ids)
        })
        .expect("the comment should show the reaction");
        assert_eq!(ids, std::slice::from_ref(&reaction_id), "one reaction");
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "reactions",
            "add",
            "👍",
            "--comment",
            &comment_id,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "second reactions add failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let second: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(second["id"], reaction_id.as_str(), "{stdout}\n{stderr}");
        assert!(stderr.contains("already reacted"), "stderr: {stderr}");
        assert_eq!(
            comment_reaction_ids(&token, &comment_id).unwrap(),
            std::slice::from_ref(&reaction_id),
            "one reaction after two adds"
        );

        // remove 👍: matches the stored form and deletes the reaction.
        let output = run_json(
            &token,
            &["reactions", "remove", "👍", "--comment", &comment_id],
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "reactions remove failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let removed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(removed["id"], reaction_id.as_str(), "{stdout}");

        // remove 👍 again: a no-op with the note, exit 0, nothing on stdout.
        let output = run_json(
            &token,
            &["reactions", "remove", "👍", "--comment", &comment_id],
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
        assert!(
            output.stdout.is_empty(),
            "stdout: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            stderr.contains("Note: no 👍 reaction of yours on comment"),
            "stderr: {stderr}"
        );
        retry_with_backoff(8, || {
            let ids = comment_reaction_ids(&token, &comment_id)?;
            if ids.is_empty() {
                Ok(())
            } else {
                Err(format!("reactions left: {ids:?}"))
            }
        })
        .expect("no reaction should be left");

        // --issue takes an identifier: add `eyes`, then remove it as 👀.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "reactions",
            "add",
            "eyes",
            "--issue",
            &identifier,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "reactions add --issue failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let on_issue: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let issue_reaction_id = on_issue["id"].as_str().expect("reaction id").to_string();
        println!("Linear stores eyes as {:?}", on_issue["emoji"]);
        assert_eq!(on_issue["target"]["type"], "issue", "{stdout}");
        assert_eq!(on_issue["target"]["id"], issue_id.as_str(), "{stdout}");
        // Retried while the issue doesn't show the new reaction yet (a no-op prints
        // nothing on stdout).
        let removed = retry_with_backoff(8, || {
            let output = run_json(
                &token,
                &["reactions", "remove", "👀", "--issue", &identifier],
            );
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "reactions remove --issue failed.\nstdout: {stdout}\nstderr: {stderr}"
            );
            if stdout.trim().is_empty() {
                return Err(format!("nothing removed yet: {stderr}"));
            }
            Ok(serde_json::from_str::<serde_json::Value>(&stdout).unwrap())
        })
        .expect("remove 👀 --issue should delete the eyes reaction");
        assert_eq!(removed["id"], issue_reaction_id.as_str(), "{removed}");
    }

    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn issues_link_and_unlink_url() {
        let token = test_token();
        let team = create_test_team();
        let suffix = &uuid::Uuid::new_v4().to_string()[..8];
        let title = format!("[test] CLI issues link {suffix}");
        let (issue_id, _, _issue_guard) = create_test_issue(&token, &team.key, &title, &[]);
        // The attachment goes away with the issue (and the team).
        let url = format!("https://example.com/lineark-test-{suffix}");

        // link --title A: creates the attachment.
        let (output, _) = run_lineark_with_retry(&[
            "--api-token",
            &token,
            "--format",
            "json",
            "issues",
            "link",
            &issue_id,
            &url,
            "--title",
            "A",
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues link failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let first: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let attachment_id = first["id"].as_str().expect("attachment id").to_string();
        assert_eq!(first["url"], url.as_str(), "{stdout}");
        assert_eq!(first["title"], "A", "{stdout}");

        // link --title B: updates the same attachment, once the issue shows it.
        wait_for_url_attachments(&token, &issue_id, &url, &[attachment_id.as_str()]);
        let output = run_json(&token, &["issues", "link", &issue_id, &url, "--title", "B"]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "second issues link failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let second: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(
            second["id"],
            attachment_id.as_str(),
            "the second link must reuse the attachment: {stdout}"
        );
        assert_eq!(second["title"], "B");

        // issues read shows exactly one attachment for the URL, titled B.
        retry_with_backoff(8, || {
            let found = issue_attachments_with_url(&token, &issue_id, &url)?;
            match found.as_slice() {
                [a] if a["title"] == "B" => Ok(()),
                _ => Err(format!("attachments with {url}: {found:?}")),
            }
        })
        .expect("issues read should show the linked URL");

        // unlink: removes it.
        let output = run_json(&token, &["issues", "unlink", &issue_id, &url]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "issues unlink failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let removed: Vec<serde_json::Value> = serde_json::from_str(&stdout).unwrap();
        assert_eq!(removed.len(), 1, "{stdout}");
        assert_eq!(removed[0]["id"], attachment_id.as_str(), "{stdout}");

        // unlink again, once the issue drops it: a no-op with the note, exit 0, and
        // nothing on stdout.
        wait_for_url_attachments(&token, &issue_id, &url, &[]);
        let output = run_json(&token, &["issues", "unlink", &issue_id, &url]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(0),
            "second unlink.\nstdout: {stdout}\nstderr: {stderr}"
        );
        assert!(
            stdout.trim().is_empty(),
            "stdout: {stdout}\nstderr: {stderr}"
        );
        assert!(stderr.contains("is not linked to"), "stderr: {stderr}");

        retry_with_backoff(8, || {
            let found = issue_attachments_with_url(&token, &issue_id, &url)?;
            if found.is_empty() {
                Ok(())
            } else {
                Err(format!("still linked: {found:?}"))
            }
        })
        .expect("issues read should no longer show the URL");
    }

    // ── Notifications ───────────────────────────────────────────────────────

    /// The inbox reads: a JSON array, possibly empty (a token can't notify its own
    /// user, so the test workspaces' inboxes are usually empty).
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn notifications_list_reads_inbox() {
        let token = test_token();
        let output = run_json(
            &token,
            &["notifications", "list", "--unread", "--limit", "5"],
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "notifications list failed.\nstdout: {stdout}\nstderr: {stderr}"
        );
        let rows: Vec<serde_json::Value> = serde_json::from_str(&stdout)
            .unwrap_or_else(|e| panic!("not a JSON array ({e}): {stdout}"));
        assert!(rows.len() <= 5, "{stdout}");
        for row in &rows {
            assert!(row["id"].is_string(), "{row}");
            assert!(row["kind"].is_string(), "{row}");
            assert!(
                row["read_at"].is_null(),
                "--unread returned a read one: {row}"
            );
        }
    }

    /// An unknown id fails with Linear's error (`read` sends inboxNotificationUpdate,
    /// the group's read state). Linear's class for it isn't pinned
    /// live (not found, 5, or invalid input, 7), so this asserts only a non-zero
    /// exit and prints the code; the mock test pins the mapping.
    #[test_with::runtime_ignore_if(no_online_test_token)]
    fn notifications_read_unknown_id_fails() {
        let token = test_token();
        let id = uuid::Uuid::new_v4().to_string();
        let output = run_json(&token, &["notifications", "read", &id]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        println!(
            "notifications read <unknown id> exit code: {:?}\nstderr: {stderr}",
            output.status.code()
        );
        assert!(
            !output.status.success(),
            "an unknown id should fail.\nstdout: {stdout}\nstderr: {stderr}"
        );
        assert!(stdout.trim().is_empty(), "stdout: {stdout}");
        assert!(stderr.contains(&id), "the error names the id: {stderr}");
    }
}
