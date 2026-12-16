//! Offline CLI tests for lineark.
//!
//! These tests don't need any API token — they test usage, help, and error handling.
//! Online tests that hit the real Linear API live in `cli_online.rs`.

use assert_cmd::Command;
use predicates::prelude::*;

fn lineark() -> Command {
    #[allow(deprecated)]
    Command::cargo_bin("lineark").unwrap()
}

// ── Profile test helper ─────────────────────────────────────────────────────

/// Set up a temp HOME with profile token files and return a pre-configured command.
/// Pass `("default", "tok")` for `~/.linear_api_token`, or `("work", "tok")` for
/// `~/.linear_api_token_work`.
fn lineark_with_profiles(profiles: &[(&str, &str)]) -> (tempfile::TempDir, Command) {
    let tmpdir = tempfile::tempdir().unwrap();
    for (name, token) in profiles {
        let filename = if *name == "default" {
            ".linear_api_token".to_string()
        } else {
            format!(".linear_api_token_{name}")
        };
        std::fs::write(tmpdir.path().join(filename), token).unwrap();
    }
    let mut cmd = lineark();
    cmd.env("HOME", tmpdir.path());
    cmd.env_remove("LINEAR_API_TOKEN");
    (tmpdir, cmd)
}

// ── Usage command ───────────────────────────────────────────────────────────

#[test]
fn usage_prints_command_reference() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("lineark"))
        .stdout(predicate::str::contains("COMMANDS"))
        .stdout(predicate::str::contains("whoami"))
        .stdout(predicate::str::contains("teams"))
        .stdout(predicate::str::contains("issues"))
        .stdout(predicate::str::contains("AUTH"));
}

/// `usage` is the agent's entry point, and the docs promise it fits in under
/// 2,000 tokens (~4 bytes/token). New features fit by shortening or merging
/// rows, not by raising this number; if it ever must go up, say why in the PR.
const USAGE_BYTE_BUDGET: usize = 8_000;

#[test]
fn usage_stays_within_budget() {
    // Empty HOME and no env token keep the AUTH lines stable (no profile list).
    let (_home, mut cmd) = lineark_with_profiles(&[]);
    let output = cmd.arg("usage").output().unwrap();
    assert!(output.status.success());
    let size = output.stdout.len();
    assert!(
        size <= USAGE_BYTE_BUDGET,
        "`lineark usage` is {size} bytes, over the {USAGE_BYTE_BUDGET}-byte budget. \
         Shorten or merge rows and move details to --help instead of raising the budget."
    );
}

#[test]
fn usage_mentions_global_options() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("--api-token"))
        .stdout(predicate::str::contains("--profile"))
        .stdout(predicate::str::contains("--format"));
}

// ── Help flags ──────────────────────────────────────────────────────────────

#[test]
fn help_flag_shows_help() {
    lineark()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("lineark"))
        .stdout(predicate::str::contains("Usage"));
}

#[test]
fn version_flag_shows_version() {
    lineark()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains("lineark"));
}

#[test]
fn teams_help_shows_subcommands() {
    lineark()
        .args(["teams", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("list"))
        .stdout(predicate::str::contains("read"))
        .stdout(predicate::str::contains("create"))
        .stdout(predicate::str::contains("update"))
        .stdout(predicate::str::contains("delete"))
        .stdout(predicate::str::contains("members"));
}

#[test]
fn issues_help_shows_subcommands() {
    lineark()
        .args(["issues", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("list"))
        .stdout(predicate::str::contains("read"))
        .stdout(predicate::str::contains("search"))
        .stdout(predicate::str::contains("create"))
        .stdout(predicate::str::contains("update"))
        .stdout(predicate::str::contains("archive"))
        .stdout(predicate::str::contains("unarchive"))
        .stdout(predicate::str::contains("delete"));
}

#[test]
fn issues_create_help_shows_flags() {
    lineark()
        .args(["issues", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--team"))
        .stdout(predicate::str::contains("--priority"))
        .stdout(predicate::str::contains("--description"))
        .stdout(predicate::str::contains("--assignee"))
        .stdout(predicate::str::contains("--labels"));
}

#[test]
fn issues_create_rejects_invalid_priority_name() {
    lineark()
        .args([
            "issues",
            "create",
            "test",
            "--team",
            "FAKE",
            "--priority",
            "bogus",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid priority"));
}

#[test]
fn issues_create_accepts_textual_priority_in_help() {
    lineark()
        .args(["issues", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("none, urgent, high, medium, low"));
}

#[test]
fn issues_update_help_shows_flags() {
    lineark()
        .args(["issues", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--status"))
        .stdout(predicate::str::contains("--priority"))
        .stdout(predicate::str::contains("--labels"))
        .stdout(predicate::str::contains("--label-by"))
        .stdout(predicate::str::contains("--clear-labels"))
        .stdout(predicate::str::contains("--assignee"))
        .stdout(predicate::str::contains("--parent"));
}

#[test]
fn comments_help_shows_subcommands() {
    lineark()
        .args(["comments", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("create"));
}

#[test]
fn comments_create_help_shows_flags() {
    lineark()
        .args(["comments", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--body"))
        .stdout(predicate::str::contains("<ISSUE>"));
}

#[test]
fn usage_includes_write_commands() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("issues create"))
        .stdout(predicate::str::contains("issues update"))
        .stdout(predicate::str::contains("archive"))
        .stdout(predicate::str::contains("unarchive"))
        .stdout(predicate::str::contains("delete"))
        .stdout(predicate::str::contains("comments create"));
}

#[test]
fn issues_archive_help_shows_identifier() {
    lineark()
        .args(["issues", "archive", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<IDENTIFIER>"));
}

#[test]
fn issues_unarchive_help_shows_identifier() {
    lineark()
        .args(["issues", "unarchive", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<IDENTIFIER>"));
}

#[test]
fn issues_delete_help_shows_flags() {
    lineark()
        .args(["issues", "delete", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--permanently"))
        .stdout(predicate::str::contains("<IDENTIFIER>"));
}

// ── Documents ───────────────────────────────────────────────────────────────

#[test]
fn documents_help_shows_subcommands() {
    lineark()
        .args(["documents", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("list"))
        .stdout(predicate::str::contains("read"))
        .stdout(predicate::str::contains("create"))
        .stdout(predicate::str::contains("update"))
        .stdout(predicate::str::contains("delete"));
}

#[test]
fn documents_create_help_shows_flags() {
    lineark()
        .args(["documents", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--title"))
        .stdout(predicate::str::contains("--content"))
        .stdout(predicate::str::contains("--project"))
        .stdout(predicate::str::contains("--issue"));
}

#[test]
fn documents_update_help_shows_flags() {
    lineark()
        .args(["documents", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--title"))
        .stdout(predicate::str::contains("--content"));
}

// ── Embeds ──────────────────────────────────────────────────────────────────

#[test]
fn embeds_help_shows_subcommands() {
    lineark()
        .args(["embeds", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("download"))
        .stdout(predicate::str::contains("upload"));
}

#[test]
fn embeds_download_help_shows_flags() {
    lineark()
        .args(["embeds", "download", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--output"))
        .stdout(predicate::str::contains("--overwrite"));
}

#[test]
fn embeds_upload_help_shows_flags() {
    lineark()
        .args(["embeds", "upload", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--public"));
}

// ── Cycles ──────────────────────────────────────────────────────────────────

#[test]
fn cycles_help_shows_subcommands() {
    lineark()
        .args(["cycles", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("list"))
        .stdout(predicate::str::contains("read"));
}

#[test]
fn cycles_list_help_shows_flags() {
    lineark()
        .args(["cycles", "list", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--active"))
        .stdout(predicate::str::contains("--team"))
        .stdout(predicate::str::contains("--around-active"))
        .stdout(predicate::str::contains("--limit"));
}

#[test]
fn cycles_read_help_shows_team_flag() {
    lineark()
        .args(["cycles", "read", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--team"));
}

// ── Usage includes Phase 3 commands ─────────────────────────────────────────

#[test]
fn usage_includes_documents_commands() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("documents list"))
        .stdout(predicate::str::contains("documents read"))
        .stdout(predicate::str::contains("documents create|update|delete"));
}

#[test]
fn usage_includes_embeds_commands() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("embeds upload|download"));
}

#[test]
fn usage_includes_cycles_flags() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("--active"))
        .stdout(predicate::str::contains("--around-active"));
}

// ── Labels ──────────────────────────────────────────────────────────────────

#[test]
fn labels_list_help_shows_team_flag() {
    lineark()
        .args(["labels", "list", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--team"));
}

#[test]
fn labels_help_shows_subcommands() {
    lineark()
        .args(["labels", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("list"))
        .stdout(predicate::str::contains("create"))
        .stdout(predicate::str::contains("update"))
        .stdout(predicate::str::contains("delete"));
}

#[test]
fn labels_create_help_shows_flags() {
    lineark()
        .args(["labels", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--color"))
        .stdout(predicate::str::contains("--team"))
        .stdout(predicate::str::contains("--description"))
        .stdout(predicate::str::contains("--parent"));
}

#[test]
fn labels_update_help_shows_flags() {
    lineark()
        .args(["labels", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--name"))
        .stdout(predicate::str::contains("--color"))
        .stdout(predicate::str::contains("--description"))
        .stdout(predicate::str::contains("--parent"));
}

#[test]
fn labels_update_no_flags_prints_error() {
    lineark()
        .args(["--api-token", "fake-token", "labels", "update", "some-uuid"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No update fields provided"));
}

#[test]
fn labels_delete_help_shows_description() {
    lineark()
        .args(["labels", "delete", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<ID>"));
}

#[test]
fn usage_includes_labels_crud() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("labels list"))
        .stdout(predicate::str::contains("labels create|update|delete"));
}

// ── Auth error handling ─────────────────────────────────────────────────────

#[test]
fn invalid_token_prints_error_and_exits_nonzero() {
    lineark()
        .args(["--api-token", "invalid_token_abc", "whoami"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Error"));
}

#[test]
fn empty_token_prints_error() {
    lineark()
        .args(["--api-token", "", "whoami"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Error"));
}

// ── --active and --around-active conflict (issue #4) ────────────────────────

#[test]
fn cycles_list_active_and_around_active_conflict() {
    lineark()
        .args(["cycles", "list", "--active", "--around-active", "2"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}

// ── No-op update validation (issue #9) ──────────────────────────────────────

#[test]
fn issues_update_no_flags_prints_error() {
    // Use a fake token to skip auth, but the validation should fire before any API call
    lineark()
        .args(["--api-token", "fake-token", "issues", "update", "ENG-123"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No update fields provided"));
}

#[test]
fn documents_update_no_flags_prints_error() {
    lineark()
        .args([
            "--api-token",
            "fake-token",
            "documents",
            "update",
            "doc-uuid",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No update fields provided"));
}

// ── Projects ────────────────────────────────────────────────────────────────

#[test]
fn projects_help_shows_subcommands() {
    lineark()
        .args(["projects", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("list"))
        .stdout(predicate::str::contains("read"))
        .stdout(predicate::str::contains("create"));
}

#[test]
fn projects_create_help_shows_flags() {
    lineark()
        .args(["projects", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--team"))
        .stdout(predicate::str::contains("--description"))
        .stdout(predicate::str::contains("--lead"))
        .stdout(predicate::str::contains("--members"))
        .stdout(predicate::str::contains("--start-date"))
        .stdout(predicate::str::contains("--target-date"))
        .stdout(predicate::str::contains("--priority"))
        .stdout(predicate::str::contains("--content"))
        .stdout(predicate::str::contains("--icon"))
        .stdout(predicate::str::contains("--color"));
}

/// Regression test for #146: `--icon` help text must document the two
/// formats Linear's API actually accepts — emoji *shortcodes* (`:repeat:`)
/// and named icons (`Computer`) — and warn that raw unicode emoji (`🔁`)
/// are rejected at runtime despite the GraphQL schema docstring claiming
/// otherwise. Without this, users (especially LLM consumers) reach for
/// raw unicode and hit a confusing `INVALID_INPUT` error from the
/// upstream validator.
#[test]
fn projects_create_help_icon_documents_accepted_formats() {
    lineark()
        .args(["projects", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains(":repeat:"))
        .stdout(predicate::str::contains("Computer"))
        .stdout(predicate::str::contains("rejects raw unicode emoji"));
}

#[test]
fn projects_update_help_shows_flags() {
    lineark()
        .args(["projects", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--name"))
        .stdout(predicate::str::contains("--description"))
        .stdout(predicate::str::contains("--content"))
        .stdout(predicate::str::contains("--lead"))
        .stdout(predicate::str::contains("--clear-lead"))
        .stdout(predicate::str::contains("--members"))
        .stdout(predicate::str::contains("--team"))
        .stdout(predicate::str::contains("--start-date"))
        .stdout(predicate::str::contains("--clear-start-date"))
        .stdout(predicate::str::contains("--target-date"))
        .stdout(predicate::str::contains("--clear-target-date"))
        .stdout(predicate::str::contains("--priority"))
        .stdout(predicate::str::contains("--status"))
        .stdout(predicate::str::contains("--icon"))
        .stdout(predicate::str::contains("--color"))
        .stdout(predicate::str::contains("--labels"));
}

/// Regression test for #146 — same documentation must appear on `update` help.
#[test]
fn projects_update_help_icon_documents_accepted_formats() {
    lineark()
        .args(["projects", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains(":repeat:"))
        .stdout(predicate::str::contains("Computer"))
        .stdout(predicate::str::contains("rejects raw unicode emoji"));
}

#[test]
fn projects_list_help_shows_led_by_me_flag() {
    lineark()
        .args(["projects", "list", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--led-by-me"));
}

#[test]
fn projects_read_help_shows_description() {
    lineark()
        .args(["projects", "read", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Project name or UUID"));
}

#[test]
fn projects_create_requires_team_flag() {
    lineark()
        .args([
            "--api-token",
            "fake-token",
            "projects",
            "create",
            "My Project",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--team"));
}

#[test]
fn projects_delete_help_says_it_archives_and_is_restorable() {
    lineark()
        .args(["projects", "delete", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("archive"))
        .stdout(predicate::str::contains("projects unarchive"));
}

#[test]
fn projects_unarchive_help_shows_description() {
    lineark()
        .args(["projects", "unarchive", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Unarchive a deleted"))
        .stdout(predicate::str::contains("Project name or UUID"));
}

#[test]
fn usage_includes_projects_delete_and_unarchive() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("projects delete|unarchive"))
        .stdout(predicate::str::contains("To archive, delete"))
        .stdout(predicate::str::contains("No archive cmd").not());
}

#[test]
fn usage_includes_projects_create() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("projects create"));
}

// ── Project milestones ──────────────────────────────────────────────────────

#[test]
fn milestones_help_shows_subcommands() {
    lineark()
        .args(["project-milestones", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("list"))
        .stdout(predicate::str::contains("read"))
        .stdout(predicate::str::contains("create"))
        .stdout(predicate::str::contains("update"))
        .stdout(predicate::str::contains("delete"));
}

#[test]
fn milestones_list_help_shows_project_flag() {
    lineark()
        .args(["project-milestones", "list", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--project"))
        .stdout(predicate::str::contains("--limit"));
}

#[test]
fn milestones_create_help_shows_flags() {
    lineark()
        .args(["project-milestones", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--project"))
        .stdout(predicate::str::contains("--target-date"))
        .stdout(predicate::str::contains("--description"));
}

#[test]
fn milestones_update_help_shows_flags() {
    lineark()
        .args(["project-milestones", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--project"))
        .stdout(predicate::str::contains("--name"))
        .stdout(predicate::str::contains("--target-date"))
        .stdout(predicate::str::contains("--description"));
}

#[test]
fn milestones_update_no_flags_prints_error() {
    lineark()
        .args([
            "--api-token",
            "fake-token",
            "project-milestones",
            "update",
            "some-uuid",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No update fields provided"));
}

#[test]
fn usage_includes_milestones_commands() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("project-milestones"));
}

// ── Issues: new flags ──────────────────────────────────────────────────────

#[test]
fn issues_create_help_shows_project_and_cycle() {
    lineark()
        .args(["issues", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--project"))
        .stdout(predicate::str::contains("--cycle"))
        .stdout(predicate::str::contains("--status"));
}

#[test]
fn issues_update_help_shows_clear_parent_and_project() {
    lineark()
        .args(["issues", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--clear-parent"))
        .stdout(predicate::str::contains("--project"))
        .stdout(predicate::str::contains("--cycle"));
}

#[test]
fn issues_update_help_shows_clear_relation_flags() {
    lineark()
        .args(["issues", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--clear-project"))
        .stdout(predicate::str::contains("--clear-cycle"))
        .stdout(predicate::str::contains("--clear-assignee"));
}

#[test]
fn issues_batch_update_help_shows_clear_relation_flags() {
    lineark()
        .args(["issues", "batch-update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--clear-project"))
        .stdout(predicate::str::contains("--clear-cycle"))
        .stdout(predicate::str::contains("--clear-assignee"));
}

#[test]
fn usage_mentions_projects_status_and_clear_flags() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("--status"))
        .stdout(predicate::str::contains("--clear-project"))
        .stdout(predicate::str::contains("--clear-cycle"))
        .stdout(predicate::str::contains("--clear-assignee"));
}

#[test]
fn issues_search_help_shows_filter_flags() {
    lineark()
        .args(["issues", "search", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--team"))
        .stdout(predicate::str::contains("--assignee"))
        .stdout(predicate::str::contains("--status"));
}

#[test]
fn issues_update_clear_parent_conflicts_with_parent() {
    lineark()
        .args([
            "--api-token",
            "fake",
            "issues",
            "update",
            "ENG-123",
            "--parent",
            "ENG-456",
            "--clear-parent",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}

#[test]
fn issues_update_clear_flags_conflict_with_setters() {
    for (setter, value, clearer) in [
        ("--project", "Alpha", "--clear-project"),
        ("--cycle", "3", "--clear-cycle"),
        ("--assignee", "me", "--clear-assignee"),
    ] {
        lineark()
            .args([
                "--api-token",
                "fake",
                "issues",
                "update",
                "ENG-123",
                setter,
                value,
                clearer,
            ])
            .assert()
            .failure()
            .stderr(predicate::str::contains("cannot be used with"));
    }
}

#[test]
fn issues_batch_update_clear_flags_conflict_with_setters() {
    for (setter, value, clearer) in [
        ("--project", "Alpha", "--clear-project"),
        ("--cycle", "3", "--clear-cycle"),
        ("--assignee", "me", "--clear-assignee"),
    ] {
        lineark()
            .args([
                "--api-token",
                "fake",
                "issues",
                "batch-update",
                "ENG-123",
                setter,
                value,
                clearer,
            ])
            .assert()
            .failure()
            .stderr(predicate::str::contains("cannot be used with"));
    }
}

// ── Help formatting ────────────────────────────────────────────────────────

#[test]
fn help_keeps_example_lines_separate() {
    // Without verbatim_doc_comment, clap joins the example lines into one paragraph.
    for (args, first_example) in [
        (
            vec!["issues", "create", "--help"],
            "\n  lineark issues create ",
        ),
        (
            vec!["teams", "members", "add", "--help"],
            "\n  lineark teams members add ",
        ),
        (
            vec!["comments", "create", "--help"],
            "\n  lineark comments create ",
        ),
    ] {
        lineark()
            .args(&args)
            .assert()
            .success()
            .stdout(predicate::str::contains("Examples:\n"))
            .stdout(predicate::str::contains(first_example))
            .stdout(predicate::str::contains("Examples: lineark").not());
    }
}

// ── Issues reorder ─────────────────────────────────────────────────────────

#[test]
fn usage_mentions_issues_reorder() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("issues reorder"))
        .stdout(predicate::str::contains(
            "--field all|manual|priority|sub-issue",
        ))
        .stdout(predicate::str::contains("--set-priority"));
}

#[test]
fn issues_reorder_help_shows_flags() {
    lineark()
        .args(["issues", "reorder", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--parent"))
        .stdout(predicate::str::contains("--field"))
        .stdout(predicate::str::contains("sub-issue"))
        .stdout(predicate::str::contains("subIssueSortOrder"))
        .stdout(predicate::str::contains("--set-priority"))
        .stdout(predicate::str::contains("group issues by priority"));
}

#[test]
fn issues_reorder_set_priority_rejects_fields_without_priority_order() {
    for field in ["manual", "sub-issue"] {
        lineark()
            .args([
                "--api-token",
                "fake",
                "issues",
                "reorder",
                "ENG-1",
                "ENG-2",
                "--field",
                field,
                "--set-priority",
                "high",
            ])
            .assert()
            .failure()
            .stderr(predicate::str::contains("--set-priority only helps"));
    }
}

#[test]
fn issues_reorder_rejects_unknown_priority() {
    lineark()
        .args([
            "--api-token",
            "fake",
            "issues",
            "reorder",
            "ENG-1",
            "ENG-2",
            "--set-priority",
            "bogus",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid priority"));
}

#[test]
fn issues_reorder_rejects_unknown_field() {
    lineark()
        .args([
            "--api-token",
            "fake",
            "issues",
            "reorder",
            "ENG-1",
            "ENG-2",
            "--field",
            "bogus",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid value"));
}

#[test]
fn issues_reorder_single_issue_without_parent_errors() {
    lineark()
        .args(["--api-token", "fake", "issues", "reorder", "ENG-1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("at least two issues"));
}

#[test]
fn issues_reorder_parent_rejects_manual_field() {
    lineark()
        .args([
            "--api-token",
            "fake",
            "issues",
            "reorder",
            "--parent",
            "ENG-1",
            "ENG-2",
            "--field",
            "manual",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "--field sub-issue or --field priority",
        ));
}

#[test]
fn issues_update_and_create_help_show_sort_order_flags() {
    for cmd in ["update", "create"] {
        lineark()
            .args(["issues", cmd, "--help"])
            .assert()
            .success()
            .stdout(predicate::str::contains("--sort-order"))
            .stdout(predicate::str::contains("--priority-sort-order"))
            .stdout(predicate::str::contains("--sub-issue-sort-order"));
    }
}

#[test]
fn issues_update_accepts_negative_sort_order() {
    // Fails at the API (fake token), not at argument parsing.
    lineark()
        .args([
            "--api-token",
            "fake",
            "issues",
            "update",
            "ENG-123",
            "--sort-order",
            "-615877.5",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument").not())
        .stderr(predicate::str::contains("No update fields provided").not());
}

// ── Documents: filter flags ────────────────────────────────────────────────

#[test]
fn documents_list_help_shows_filter_flags() {
    lineark()
        .args(["documents", "list", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--project"))
        .stdout(predicate::str::contains("--issue"));
}

// ── Short flag aliases ─────────────────────────────────────────────────────

#[test]
fn issues_list_accepts_short_limit_flag() {
    // -l should be accepted as --limit alias (will fail on API call, but parsing should succeed)
    lineark()
        .args(["--api-token", "fake", "issues", "list", "-l", "5"])
        .assert()
        .failure() // fails on API, not on arg parsing
        .stderr(predicate::str::contains("limit").not()); // should not complain about limit flag
}

#[test]
fn issues_create_accepts_short_flags() {
    lineark()
        .args(["issues", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("-p"))
        .stdout(predicate::str::contains("-d"))
        .stdout(predicate::str::contains("-s"));
}

#[test]
fn issues_update_accepts_short_flags() {
    lineark()
        .args(["issues", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("-p"))
        .stdout(predicate::str::contains("-d"))
        .stdout(predicate::str::contains("-t"))
        .stdout(predicate::str::contains("-s"));
}

// ── Usage includes name resolution info ────────────────────────────────────

#[test]
fn usage_includes_name_resolution() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("NAME RESOLUTION"));
}

#[test]
fn usage_includes_me_alias() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("`me`"));
}

#[test]
fn usage_includes_projects_read() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("projects read"));
}

#[test]
fn usage_includes_led_by_me() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("--led-by-me"));
}

#[test]
fn usage_includes_members_flag() {
    // --members is now behind --help (collapsed), but "members" still appears
    // in the teams members line.
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("members"));
}

// ── Cycle number parsing rejects NaN/inf (issue #6) ─────────────────────────

#[test]
fn cycles_read_rejects_nan() {
    // NaN should not parse as i64, so it will be treated as a name lookup
    // which requires --team. This verifies it doesn't silently succeed as f64.
    lineark()
        .args(["--api-token", "fake", "cycles", "read", "NaN"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--team"));
}

#[test]
fn cycles_read_rejects_inf() {
    lineark()
        .args(["--api-token", "fake", "cycles", "read", "inf"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--team"));
}

// ── Teams CRUD ──────────────────────────────────────────────────────────

#[test]
fn teams_create_help_shows_flags() {
    lineark()
        .args(["teams", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--key"))
        .stdout(predicate::str::contains("--description"))
        .stdout(predicate::str::contains("--icon"))
        .stdout(predicate::str::contains("--color"))
        .stdout(predicate::str::contains("--timezone"))
        .stdout(predicate::str::contains("--private"))
        .stdout(predicate::str::contains("--cycles-enabled"))
        .stdout(predicate::str::contains("--triage-enabled"));
}

#[test]
fn teams_update_help_shows_flags() {
    lineark()
        .args(["teams", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--name"))
        .stdout(predicate::str::contains("--key"))
        .stdout(predicate::str::contains("--description"))
        .stdout(predicate::str::contains("--icon"))
        .stdout(predicate::str::contains("--color"))
        .stdout(predicate::str::contains("--timezone"))
        .stdout(predicate::str::contains("--private"))
        .stdout(predicate::str::contains("--cycles-enabled"))
        .stdout(predicate::str::contains("--triage-enabled"));
}

#[test]
fn teams_update_no_fields_errors() {
    lineark()
        .args(["--api-token", "fake-token", "teams", "update", "ENG"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No update fields provided"));
}

#[test]
fn teams_delete_help_shows_description() {
    lineark()
        .args(["teams", "delete", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<ID>"));
}

#[test]
fn teams_read_help_shows_description() {
    lineark()
        .args(["teams", "read", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<ID>"));
}

#[test]
fn teams_members_add_help_shows_flags() {
    lineark()
        .args(["teams", "members", "add", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--user"));
}

#[test]
fn teams_members_remove_help_shows_flags() {
    lineark()
        .args(["teams", "members", "remove", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--user"));
}

#[test]
fn teams_members_add_requires_user_flag() {
    lineark()
        .args([
            "--api-token",
            "fake-token",
            "teams",
            "members",
            "add",
            "ENG",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--user"));
}

#[test]
fn usage_includes_teams_create() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("teams create|update|delete"))
        .stdout(predicate::str::contains("teams read"))
        .stdout(predicate::str::contains("teams members add|remove"));
}

// ── Issues find-branch ───────────────────────────────────────────────────────

#[test]
fn issues_find_branch_help_shows_description() {
    lineark()
        .args(["issues", "find-branch", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Git branch name"));
}

#[test]
fn issues_help_shows_find_branch_subcommand() {
    lineark()
        .args(["issues", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("find-branch"));
}

#[test]
fn usage_includes_find_branch() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("issues find-branch"));
}

// ── Batch update ─────────────────────────────────────────────────────────────

#[test]
fn issues_batch_update_help_shows_flags() {
    lineark()
        .args(["issues", "batch-update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--status"))
        .stdout(predicate::str::contains("--priority"))
        .stdout(predicate::str::contains("--labels"))
        .stdout(predicate::str::contains("--assignee"))
        .stdout(predicate::str::contains("--project"))
        .stdout(predicate::str::contains("--cycle"));
}

#[test]
fn issues_batch_update_requires_identifiers() {
    lineark()
        .args(["--api-token", "fake-token", "issues", "batch-update"])
        .assert()
        .failure();
}

#[test]
fn issues_batch_update_no_flags_prints_error() {
    lineark()
        .args([
            "--api-token",
            "fake-token",
            "issues",
            "batch-update",
            "ENG-1",
            "ENG-2",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No update fields provided"));
}

#[test]
fn issues_help_shows_batch_update() {
    lineark()
        .args(["issues", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("batch-update"));
}

#[test]
fn usage_includes_batch_update() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("batch-update"));
}

// ── Self command ─────────────────────────────────────────────────────────────

#[test]
fn self_help_shows_update_subcommand() {
    lineark()
        .args(["self", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("update"));
}

#[test]
fn self_update_help_shows_check_flag() {
    lineark()
        .args(["self", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--check"));
}

#[test]
fn self_update_dev_build_exits_cleanly() {
    // Dev builds have version 0.0.0 — self update should print a message and succeed.
    lineark()
        .args(["self", "update"])
        .assert()
        .success()
        .stderr(predicate::str::contains("dev build"));
}

#[test]
fn self_update_check_dev_build_exits_cleanly() {
    lineark()
        .args(["self", "update", "--check"])
        .assert()
        .success()
        .stderr(predicate::str::contains("dev build"));
}

#[test]
fn usage_includes_self_update_commands() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("self update"));
}

// ── Comments delete ─────────────────────────────────────────────────────────

#[test]
fn comments_help_shows_delete_subcommand() {
    lineark()
        .args(["comments", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("delete"));
}

#[test]
fn comments_delete_help_shows_id_arg() {
    lineark()
        .args(["comments", "delete", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<ID>"));
}

#[test]
fn usage_includes_comments_delete() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "comments update|resolve|unresolve|delete",
        ));
}

// ── Comments update/resolve/unresolve ──────────────────────────────────────

#[test]
fn comments_help_shows_update_subcommand() {
    lineark()
        .args(["comments", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("update"));
}

#[test]
fn comments_update_help_shows_flags() {
    lineark()
        .args(["comments", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--body"))
        .stdout(predicate::str::contains("<ID>"));
}

#[test]
fn comments_update_no_flags_prints_error() {
    lineark()
        .args([
            "--api-token",
            "fake-token",
            "comments",
            "update",
            "some-uuid",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No update fields provided"));
}

#[test]
fn comments_help_shows_resolve_subcommand() {
    lineark()
        .args(["comments", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("resolve"));
}

#[test]
fn comments_help_shows_unresolve_subcommand() {
    lineark()
        .args(["comments", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("unresolve"));
}

#[test]
fn comments_resolve_help_shows_flags() {
    lineark()
        .args(["comments", "resolve", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<ID>"))
        .stdout(predicate::str::contains("--resolving-comment"));
}

#[test]
fn comments_unresolve_help_shows_id() {
    lineark()
        .args(["comments", "unresolve", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<ID>"));
}

#[test]
fn usage_includes_comments_update() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("update|resolve|unresolve|delete"));
}

// ── Issues list --project filter ────────────────────────────────────────────

#[test]
fn issues_list_help_shows_project_flag() {
    lineark()
        .args(["issues", "list", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--project"));
}

#[test]
fn usage_includes_issues_list_project_filter() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("--project"));
}

// ── Estimate flag ───────────────────────────────────────────────────────────

#[test]
fn issues_create_help_shows_estimate() {
    lineark()
        .args(["issues", "create", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--estimate"))
        .stdout(predicate::str::contains("-e"));
}

#[test]
fn issues_update_help_shows_estimate() {
    lineark()
        .args(["issues", "update", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--estimate"))
        .stdout(predicate::str::contains("-e"));
}

#[test]
fn issues_update_no_flags_error_mentions_estimate() {
    lineark()
        .args(["--api-token", "fake-token", "issues", "update", "ENG-123"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--estimate"));
}

// ── Profile support ─────────────────────────────────────────────────────────

#[test]
fn profile_and_api_token_conflict() {
    lineark()
        .args(["--api-token", "fake", "--profile", "work", "whoami"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}

#[test]
fn help_shows_profile_flag() {
    lineark()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("--profile"));
}

#[test]
fn usage_shows_profile_flag() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("--profile"));
}

#[test]
fn profile_missing_file_shows_error_with_profile_name() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[]);
    cmd.args(["--profile", "nonexistent", "whoami"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"))
        .stderr(predicate::str::contains("No profiles found"))
        .stderr(predicate::str::contains("~/.linear_api_token_nonexistent"));
}

#[test]
fn profile_missing_file_shows_available_profiles() {
    let (_tmpdir, mut cmd) =
        lineark_with_profiles(&[("default", "tok-default"), ("banana", "tok-banana")]);
    cmd.args(["--profile", "nonexistent", "whoami"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("\"default\""))
        .stderr(predicate::str::contains("\"banana\""));
}

#[test]
fn profile_reads_named_token_file() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[("work", "fake-work-token")]);
    // The token is fake, so the API call fails — but we verify it gets past auth resolution.
    cmd.args(["--profile", "work", "whoami"])
        .assert()
        .failure()
        // Should NOT be an auth config error — should be an API error.
        .stderr(predicate::str::contains("Profile").not());
}

#[test]
fn profile_skips_env_var() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[("work", "profile-token")]);
    // Even with LINEAR_API_TOKEN set, --profile should use the file.
    cmd.env("LINEAR_API_TOKEN", "env-token-should-be-ignored")
        .args(["--profile", "work", "whoami"])
        .assert()
        .failure()
        // Should fail on API call, not auth — profile file exists.
        .stderr(predicate::str::contains("Profile").not());
}

#[test]
fn default_auth_uses_env_then_file() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[("default", "file-token")]);
    // Without --profile or --api-token, should use file token (env not set).
    cmd.args(["whoami"])
        .assert()
        .failure()
        // Should fail on API call, not auth.
        .stderr(predicate::str::contains("token").not());
}

#[test]
fn usage_discovers_profiles() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[
        ("default", "tok"),
        ("work", "tok"),
        ("banana", "tok"),
        ("test", "tok"), // _test should be filtered out
    ]);
    cmd.arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(r#"active profile: "default")"#))
        .stdout(predicate::str::contains(
            r#"other available profiles: "banana", "work"."#,
        ))
        .stdout(predicate::str::contains("switch with --profile <name>"))
        .stdout(predicate::str::contains("\"test\"").not());
}

#[test]
fn profile_default_reads_default_token_file() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[("default", "fake-default-token")]);
    // --profile default should use ~/.linear_api_token (not ~/.linear_api_token_default).
    cmd.args(["--profile", "default", "whoami"])
        .assert()
        .failure()
        // Should fail on API call, not auth config.
        .stderr(predicate::str::contains("Profile").not());
}

#[test]
fn usage_default_active_no_others() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[("default", "tok")]);
    cmd.arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            r#"(found, active profile: "default")"#,
        ))
        .stdout(predicate::str::contains("other available").not());
}

#[test]
fn usage_default_active_with_others() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[("default", "tok"), ("work", "tok")]);
    cmd.arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            r#"(found, active profile: "default")"#,
        ))
        .stdout(predicate::str::contains(
            r#"other available profiles: "work"."#,
        ))
        .stdout(predicate::str::contains("switch with --profile <name>"));
}

#[test]
fn usage_with_named_profile_active() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[("default", "tok"), ("work", "tok")]);
    cmd.args(["--profile", "work", "usage"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            r#"~/.linear_api_token_work file (found, active profile: "work")"#,
        ))
        .stdout(predicate::str::contains(
            r#"other available profiles: "default"."#,
        ));
}

#[test]
fn usage_with_missing_profile_shows_not_found() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[("default", "tok")]);
    cmd.args(["--profile", "missing", "usage"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "~/.linear_api_token_missing file (not found)",
        ))
        .stdout(predicate::str::contains(
            r#"other available profiles: "default"."#,
        ))
        .stdout(predicate::str::contains("switch with --profile <name>"));
}

#[test]
fn usage_with_missing_profile_no_others() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[]);
    cmd.args(["--profile", "missing", "usage"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "~/.linear_api_token_missing file (not found)",
        ))
        .stdout(predicate::str::contains("other available").not());
}

// ── Profile edge cases ──────────────────────────────────────────────────────

#[test]
fn profile_with_hyphenated_name() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[("work-prod", "fake-token")]);
    cmd.args(["--profile", "work-prod", "whoami"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Profile").not());
}

#[test]
fn profile_with_dotted_name() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[("my.company", "fake-token")]);
    cmd.args(["--profile", "my.company", "whoami"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Profile").not());
}

#[test]
fn profile_whitespace_only_token_file_shows_error() {
    let (_tmpdir, mut cmd) = lineark_with_profiles(&[("bad", "   \n")]);
    cmd.args(["--profile", "bad", "whoami"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Error"));
}

// ── Full generated types guard ──────────────────────────────────────────────

/// Files allowed to mention a full generated type, with how many times. These are
/// display commands that print a whole entity, so nothing Linear offers is hidden
/// from the user. Everything else (notably name resolution) must use a lean
/// `#[derive(GraphQLFields)]` type, so a field Linear removes breaks at most the
/// command that prints it. Entries are `(file under crates/lineark/src, type, count)`.
const FULL_TYPE_ALLOWLIST: &[(&str, &str, usize)] = &[
    ("commands/cycles.rs", "Cycle", 7),
    ("commands/users.rs", "User", 1),
    ("commands/teams.rs", "Team", 1),
    ("commands/documents.rs", "Document", 1),
    ("commands/milestones.rs", "ProjectMilestone", 1),
];

/// Names of the structs generated into `lineark-sdk/src/generated/types.rs`.
fn generated_type_names() -> std::collections::HashSet<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../lineark-sdk/src/generated/types.rs");
    let src = std::fs::read_to_string(&path).unwrap();
    src.lines()
        .filter_map(|l| l.strip_prefix("pub struct "))
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect()
        })
        .collect()
}

/// Counts every path in code whose last segment names a generated type: turbofish
/// arguments (also inside `Option<..>`/`Vec<..>`), type annotations, field types of
/// lean structs, signatures. `use` items, attributes such as `#[graphql(full_type
/// = X)]`, strings and comments are not paths, so they don't count.
struct FullTypeUses<'a> {
    generated: &'a std::collections::HashSet<String>,
    found: std::collections::BTreeMap<String, usize>,
}

impl<'ast> syn::visit::Visit<'ast> for FullTypeUses<'_> {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if let Some(last) = path.segments.last() {
            let name = last.ident.to_string();
            if self.generated.contains(&name) {
                *self.found.entry(name).or_default() += 1;
            }
        }
        syn::visit::visit_path(self, path);
    }
}

fn full_type_uses(
    src: &str,
    generated: &std::collections::HashSet<String>,
) -> std::collections::BTreeMap<String, usize> {
    let file = syn::parse_file(src).unwrap();
    let mut v = FullTypeUses {
        generated,
        found: Default::default(),
    };
    syn::visit::Visit::visit_file(&mut v, &file);
    v.found
}

fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_full_types_outside_display() {
    let generated = generated_type_names();
    assert!(
        generated.contains("Team"),
        "failed to parse generated types"
    );

    let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src_dir, &mut files);

    let mut found: std::collections::BTreeMap<(String, String), usize> = Default::default();
    for file in &files {
        let rel = file
            .strip_prefix(&src_dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let src = std::fs::read_to_string(file).unwrap();
        for (ty, n) in full_type_uses(&src, &generated) {
            found.insert((rel.clone(), ty), n);
        }
    }

    let allowed: std::collections::BTreeMap<(String, String), usize> = FULL_TYPE_ALLOWLIST
        .iter()
        .map(|(f, t, n)| ((f.to_string(), t.to_string()), *n))
        .collect();

    let mut problems = Vec::new();
    for ((file, ty), count) in &found {
        match allowed.get(&(file.clone(), ty.clone())) {
            Some(n) if n == count => {}
            Some(n) => problems.push(format!(
                "{file}: uses full type `{ty}` {count} time(s), allowlist says {n}"
            )),
            None => problems.push(format!(
                "{file}: uses full generated type `{ty}` {count} time(s); define a lean \
                 #[derive(GraphQLFields)] type instead"
            )),
        }
    }
    for (file, ty) in allowed.keys() {
        if !found.contains_key(&(file.clone(), ty.clone())) {
            problems.push(format!(
                "{file}: allowlist entry for `{ty}` is stale; remove it"
            ));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn full_type_guard_sees_every_form() {
    let generated: std::collections::HashSet<String> = ["Team", "User", "Cycle"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let src = r#"
        use lineark_sdk::generated::types::{Team, User};
        #[derive(GraphQLFields)]
        #[graphql(full_type = Team)]
        struct Lean {
            #[graphql(nested)]
            lead: Option<User>,
        }
        async fn f(client: &Client) {
            // client.teams::<Team>() in a comment does not count
            let _ = "Team in a string does not count";
            client.teams::<Team>();
            client.whoami::<Option<User>>();
            let c: Connection<lineark_sdk::generated::types::Cycle> = client.cycles().send();
        }
    "#;
    let found = full_type_uses(src, &generated);
    let expected: std::collections::BTreeMap<String, usize> =
        [("Team", 1), ("User", 2), ("Cycle", 1)]
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect();
    assert_eq!(found, expected);
}

// ── Retries and timeouts ────────────────────────────────────────────────────

#[test]
fn invalid_retry_env_is_rejected() {
    lineark()
        .args(["--api-token", "lin_api_fake", "whoami"])
        .env("LINEARK_MAX_RETRIES", "lots")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "LINEARK_MAX_RETRIES must be a whole number, got 'lots'",
        ));
}

#[test]
fn zero_timeout_env_is_rejected() {
    lineark()
        .args(["--api-token", "lin_api_fake", "whoami"])
        .env("LINEARK_TIMEOUT_SECS", "0")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "LINEARK_TIMEOUT_SECS must be at least 1",
        ));
}

// ── Text flags from stdin ───────────────────────────────────────────────────

#[test]
fn usage_mentions_stdin_text_flags() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("-d - / --body -"))
        .stdout(predicate::str::contains("Read the text from stdin"));
}

#[test]
fn text_flag_help_mentions_stdin() {
    for args in [
        &["issues", "create", "--help"][..],
        &["issues", "update", "--help"],
        &["comments", "create", "--help"],
        &["comments", "update", "--help"],
        &["documents", "create", "--help"],
        &["documents", "update", "--help"],
        &["projects", "create", "--help"],
        &["projects", "update", "--help"],
        &["project-milestones", "create", "--help"],
        &["project-milestones", "update", "--help"],
        &["labels", "create", "--help"],
        &["labels", "update", "--help"],
        &["teams", "create", "--help"],
        &["teams", "update", "--help"],
    ] {
        lineark()
            .args(args)
            .assert()
            .success()
            .stdout(predicate::str::contains("Use - to read from stdin"));
    }
}

#[test]
fn two_stdin_flags_fail_before_any_api_call() {
    // A fake token: the command must fail on the flags, not on auth.
    lineark()
        .args([
            "--api-token",
            "lin_api_fake",
            "projects",
            "update",
            "00000000-0000-0000-0000-000000000000",
            "--description",
            "-",
            "--content",
            "-",
        ])
        .write_stdin("x")
        .assert()
        .failure()
        .stderr(predicate::str::contains("only one flag can read stdin"));
}

// ── Comments list ───────────────────────────────────────────────────────────

#[test]
fn usage_includes_comments_list() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "lineark comments list <ISSUE-ID> [--all]",
        ));
}

#[test]
fn comments_list_help() {
    lineark()
        .args(["comments", "list", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("oldest first"))
        .stdout(predicate::str::contains("parentId"))
        .stdout(predicate::str::contains("--all"))
        .stdout(predicate::str::contains("--limit"))
        // Test-only flag stays hidden.
        .stdout(predicate::str::contains("--page-size").not());
}

#[test]
fn comments_list_limit_conflicts_with_all() {
    lineark()
        .args([
            "--api-token",
            "lin_api_fake",
            "comments",
            "list",
            "ENG-1",
            "-l",
            "5",
            "--all",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}

// ── Backups ─────────────────────────────────────────────────────────────────

#[test]
fn update_help_explains_backups() {
    for args in [
        &["issues", "update", "--help"][..],
        &["comments", "update", "--help"],
        &["documents", "update", "--help"],
        &["projects", "update", "--help"],
        &["project-milestones", "update", "--help"],
    ] {
        lineark()
            .args(args)
            .assert()
            .success()
            .stdout(predicate::str::contains(".local/state/lineark/backups/"))
            .stdout(predicate::str::contains("LINEARK_NO_BACKUP=1"))
            .stdout(predicate::str::contains("Restore: lineark"))
            .stdout(predicate::str::contains("BACKUP-FILE"));
    }
}

#[test]
fn usage_mentions_backups() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Update an issue (old -d text is backed up)",
        ));
}

// ── Issues edit ─────────────────────────────────────────────────────────────

#[test]
fn usage_includes_issues_edit() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "lineark issues edit <ID> --replace OLD NEW",
        ))
        .stdout(predicate::str::contains("[--check TEXT] [--dry-run]"));
}

#[test]
fn issues_edit_help_explains_rules() {
    lineark()
        .args(["issues", "edit", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("exactly once"))
        .stdout(predicate::str::contains("--uncheck"))
        .stdout(predicate::str::contains("--edits-file"))
        .stdout(predicate::str::contains("updatedAt"))
        .stdout(predicate::str::contains("--dry-run"))
        .stdout(predicate::str::contains("exits 1"));
}

#[test]
fn issues_edit_without_edits_fails_before_any_api_call() {
    lineark()
        .args(["--api-token", "lin_api_fake", "issues", "edit", "ENG-1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No edits given"));
}

#[test]
fn issues_edit_bad_edits_file_fails_before_any_api_call() {
    lineark()
        .args([
            "--api-token",
            "lin_api_fake",
            "issues",
            "edit",
            "ENG-1",
            "--edits-file",
            "-",
        ])
        .write_stdin(r#"{"old": "a", "new": "b"}"#)
        .assert()
        .failure()
        .stderr(predicate::str::contains("JSON array"));
}

#[test]
fn issues_edit_accepts_values_starting_with_a_dash() {
    // A fake token: parsing must succeed, so the failure is about auth, not args.
    let output = lineark()
        .args(["--api-token", "lin_api_fake", "issues", "edit", "ENG-1"])
        .args([
            "--replace",
            "- [ ] a",
            "- [x] a",
            "--check",
            "-x",
            "--uncheck",
            "- y",
        ])
        .env("LINEARK_MAX_RETRIES", "0")
        .output()
        .unwrap();
    assert_ne!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("unexpected argument"), "{stderr}");
}

// ── Issues history ──────────────────────────────────────────────────────────

#[test]
fn usage_includes_issues_history() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "lineark issues history <ID> [--states-only]",
        ))
        .stdout(predicate::str::contains("PR links"));
}

#[test]
fn issues_history_help_lists_changes_and_limit() {
    lineark()
        .args(["issues", "history", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("{at, actor, change, from, to}"))
        .stdout(predicate::str::contains("description"))
        .stdout(predicate::str::contains("archived"))
        .stdout(predicate::str::contains("Reads the whole history"))
        .stdout(predicate::str::contains("5000 entries"))
        .stdout(predicate::str::contains("--page-size"))
        .stdout(predicate::str::contains("newest 50").not());
}

#[test]
fn issues_history_page_size_is_bounded() {
    for bad in ["0", "251"] {
        lineark()
            .args(["issues", "history", "ENG-1", "--page-size", bad])
            .assert()
            .failure()
            .stderr(predicate::str::contains("--page-size"));
    }
}

// ── Issues list filters ─────────────────────────────────────────────────────

#[test]
fn usage_includes_issues_list_filters() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "[--status NAME,...] [--label NAME,...]",
        ))
        .stdout(predicate::str::contains("[-l N|--all]"))
        .stdout(predicate::str::contains("--include-disabled"));
}

#[test]
fn issues_list_help_shows_filters() {
    let out = lineark()
        .args(["issues", "list", "--help"])
        .output()
        .unwrap();
    let help = String::from_utf8_lossy(&out.stdout);
    for flag in [
        "--all",
        "--status",
        "--label",
        "--assignee",
        "--creator",
        "--cycle",
        "--created-after",
        "--updated-after",
        "5,000",
        "needs --team",
    ] {
        assert!(help.contains(flag), "missing {flag} in:\n{help}");
    }
    assert!(
        !help.contains("--page-size"),
        "--page-size must stay hidden"
    );
}

#[test]
fn issues_list_all_conflicts_with_limit() {
    lineark()
        .args([
            "--api-token",
            "lin_api_fake",
            "issues",
            "list",
            "--all",
            "-l",
            "5",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}

#[test]
fn issues_list_rejects_bad_dates() {
    lineark()
        .args([
            "--api-token",
            "lin_api_fake",
            "issues",
            "list",
            "--created-after",
            "last week",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "use YYYY-MM-DD, RFC 3339 (e.g. 2026-09-01T12:00:00Z), or an ISO 8601 duration",
        ));
}

#[test]
fn issues_list_cycle_requires_team() {
    lineark()
        .args([
            "--api-token",
            "lin_api_fake",
            "issues",
            "list",
            "--cycle",
            "3",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--team"));
}

#[test]
fn users_list_help_shows_include_disabled() {
    lineark()
        .args(["users", "list", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--include-disabled"));
}

// ── Teams read: workflow states ─────────────────────────────────────────────

#[test]
fn teams_read_mentions_states() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Full team detail (members, states, settings)",
        ));
    lineark()
        .args(["teams", "read", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("triage, backlog, unstarted"))
        .stdout(predicate::str::contains("defaultIssueState"));
}

// ── Several IDs in one argument; team name prefixes ─────────────────────────

#[test]
fn several_ids_in_one_argument_get_a_zsh_hint() {
    lineark()
        .args(["--api-token", "x", "issues", "read", "ENG-1 ENG-2"])
        .env("LINEARK_MAX_RETRIES", "0")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "looks like several values in one argument",
        ))
        .stderr(predicate::str::contains("${=VAR}"));
}

#[test]
fn usage_mentions_team_prefix() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains("(or a unique prefix of it)"));
}

#[test]
fn reorder_and_batch_update_help_mention_one_argument_ids() {
    for cmd in ["reorder", "batch-update"] {
        lineark()
            .args(["issues", cmd, "--help"])
            .assert()
            .success()
            .stdout(predicate::str::contains("separated by spaces or commas"));
    }
}

#[test]
fn empty_id_arguments_fail_cleanly() {
    lineark()
        .args([
            "--api-token",
            "x",
            "issues",
            "batch-update",
            ",",
            "--status",
            "Done",
        ])
        .env("LINEARK_MAX_RETRIES", "0")
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("No issue IDs given"));
}

#[test]
fn parent_with_several_values_gets_the_hint() {
    lineark()
        .args([
            "--api-token",
            "x",
            "issues",
            "list",
            "--parent",
            "ENG-3 ENG-4",
        ])
        .env("LINEARK_MAX_RETRIES", "0")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "looks like several values in one argument",
        ));
}

/// The binary these tests run is built without the `test-hooks` feature, so it must
/// not contain the mock-Linear hook. Fails under `--all-features` (or any run of this
/// target with `test-hooks`) by design: that builds the binary with the hook. The
/// release guard proper is the "Check the binary has no test hooks" step in
/// `.github/workflows/release.yml`.
#[test]
fn release_build_has_no_test_hooks() {
    #[allow(deprecated)]
    let path = assert_cmd::cargo::cargo_bin("lineark");
    let bytes = std::fs::read(&path).unwrap();
    let needle = b"LINEARK_TEST_API_BASE";
    assert!(
        !bytes.windows(needle.len()).any(|w| w == needle),
        "{} contains the test hook (built with `test-hooks`?)",
        path.display()
    );
}

// ── Exit codes ───────────────────────────────────────────────────────────────

#[test]
fn help_lists_exit_codes() {
    let output = lineark().arg("--help").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Exit codes:"), "{stdout}");
    assert!(stdout.contains("5  not found"), "{stdout}");
}

#[test]
fn usage_lists_exit_codes() {
    let (_home, mut cmd) = lineark_with_profiles(&[]);
    let output = cmd.arg("usage").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("EXIT CODES: 1 other, 2 usage, 3 auth, 4 forbidden, 5 not found"),
        "{stdout}"
    );
}

/// For each line of `src`, whether it belongs to a `#[cfg(test)] mod … { … }`: the
/// attribute through the module's matching `}`, counting braces. Code after a test
/// module (helpers.rs has several, with real code between them) is not test code.
fn test_module_lines(src: &str) -> Vec<bool> {
    let lines: Vec<&str> = src.lines().collect();
    let mut in_test = vec![false; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim_start().starts_with("#[cfg(test)]") {
            // The module's opening brace is on this line or one of the next two.
            let Some(open) = (i..lines.len().min(i + 3))
                .find(|&j| lines[j].contains("mod ") && lines[j].contains('{'))
            else {
                i += 1;
                continue;
            };
            let mut depth = 0i32;
            let mut j = open;
            loop {
                for c in lines[j].chars() {
                    match c {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                }
                in_test[j] = true;
                if depth <= 0 || j + 1 == lines.len() {
                    break;
                }
                j += 1;
            }
            in_test[i..open].iter_mut().for_each(|t| *t = true);
            i = j + 1;
            continue;
        }
        i += 1;
    }
    in_test
}

/// Line numbers (1-based) of `anyhow!(`/`bail!(` calls outside `#[cfg(test)] mod … { … }`
/// bodies whose line or next 3 lines say "not found": such errors must be typed
/// (`crate::exit::not_found`) so they exit 5.
fn untyped_not_found(src: &str) -> Vec<usize> {
    let lines: Vec<&str> = src.lines().collect();
    let in_test = test_module_lines(src);
    (0..lines.len())
        .filter(|&i| !in_test[i])
        .filter(|&i| lines[i].contains("anyhow!(") || lines[i].contains("bail!("))
        .filter(|&i| {
            lines[i..lines.len().min(i + 4)]
                .iter()
                .any(|l| l.to_lowercase().contains("not found"))
        })
        .map(|i| i + 1)
        .collect()
}

#[test]
fn guard_sees_code_between_test_modules() {
    let src = r#"
fn real() {}

#[cfg(test)]
mod a {
    fn t() { let _ = anyhow::anyhow!("X not found in a test"); }
}

fn between() -> anyhow::Error {
    anyhow::anyhow!(
        "Team '{}' not found",
        "x"
    )
}

#[cfg(test)]
mod b {
    #[test]
    fn t() { anyhow::bail!("not found either"); }
}
"#;
    assert_eq!(untyped_not_found(src), vec![10]);
}

#[test]
fn not_found_errors_are_typed() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands");
    let mut hits = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        // embeds.rs: a missing *local* file isn't a Linear lookup (exit 1).
        if path.extension().is_none_or(|e| e != "rs")
            || path.file_name().is_some_and(|n| n == "embeds.rs")
        {
            continue;
        }
        let src = std::fs::read_to_string(&path).unwrap();
        for line in untyped_not_found(&src) {
            hits.push(format!("{}:{line}", path.display()));
        }
    }
    assert!(
        hits.is_empty(),
        "\"not found\" errors must use crate::exit::not_found (exit 5): {hits:?}"
    );
}

/// Line numbers (1-based) of lenient `from_value` calls (anything but
/// `strict::from_value`) outside `#[cfg(test)] mod … { … }` bodies and comments.
fn lenient_from_value(src: &str) -> Vec<usize> {
    let in_test = test_module_lines(src);
    src.lines()
        .enumerate()
        .filter(|&(i, _)| !in_test[i])
        .filter(|(_, l)| !l.trim_start().starts_with("//"))
        .filter(|(_, l)| l.contains("from_value") && !l.contains("strict::from_value"))
        .map(|(i, _)| i + 1)
        .collect()
}

#[test]
fn strict_guard_sees_code_after_test_module() {
    let src = r#"
fn real() -> anyhow::Result<IssueFilter> {
    // serde_json::from_value would drop unknown keys.
    lineark_sdk::strict::from_value(json!({}))
}

#[cfg(test)]
mod tests {
    #[test]
    fn t() {
        let _: IssueFilter = serde_json::from_value(json!({})).unwrap();
    }
}

fn after() -> IssueFilter {
    serde_json::from_value(json!({})).expect("valid IssueFilter")
}
"#;
    assert_eq!(lenient_from_value(src), vec![16]);
}

/// The CLI builds filters with `helpers::filter` (strict: an unknown key is an error),
/// never `serde_json::from_value`, which drops a misspelled key and widens the filter.
#[test]
fn cli_filters_are_built_strictly() {
    fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    rust_files(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(files.len() > 10, "found only {files:?}");
    let mut hits = Vec::new();
    for path in files {
        let src = std::fs::read_to_string(&path).unwrap();
        for line in lenient_from_value(&src) {
            hits.push(format!("{}:{line}", path.display()));
        }
    }
    assert!(
        hits.is_empty(),
        "build filters with commands::helpers::filter, not serde_json::from_value: {hits:?}"
    );
}

/// The calls that send hand-written GraphQL: `Client::execute*`, and the
/// string-based `query`/`query_connection` the SDK no longer has.
const RAW_GRAPHQL_CALLS: &[&str] = &[
    ".execute(",
    ".execute::<",
    ".execute_connection",
    "::execute(",
    "::execute::<",
    "::execute_connection",
    ".query::<",
    ".query_connection",
];

/// Line numbers (1-based) of raw-GraphQL calls outside `#[cfg(test)] mod … { … }`
/// bodies and comments.
fn raw_graphql_calls(src: &str) -> Vec<usize> {
    let in_test = test_module_lines(src);
    src.lines()
        .enumerate()
        .filter(|&(i, _)| !in_test[i])
        .filter(|(_, l)| !l.trim_start().starts_with("//"))
        .filter(|(_, l)| RAW_GRAPHQL_CALLS.iter().any(|c| l.contains(c)))
        .map(|(i, _)| i + 1)
        .collect()
}

#[test]
fn raw_graphql_guard_finds_calls() {
    let src = r#"
async fn real(client: &Client) {
    // client.execute(...) in a comment is fine.
    let _: Issue = client.execute("query { … }", json!({}), "issue").await?;
    let _ = client
        .execute_connection::<Issue>(q, v, "issues")
        .await?;
}

#[cfg(test)]
mod tests {
    fn t(client: &Client) { client.execute::<Value>(q, v, "x"); }
}

fn after(client: &Client) { client.query::<Value>(q).await; }

async fn ufcs(client: &Client) {
    let _: Value = Client::execute(client, q, v, "x").await?;
    let _ = lineark_sdk::Client::execute::<Value>(client, q, v, "x").await?;
    let _ = Client::execute_connection::<Issue>(client, q, v, "issues").await?;
    let _ = execute_issue(client);
}
"#;
    assert_eq!(raw_graphql_calls(src), vec![4, 6, 15, 18, 19, 20]);
}

/// The CLI sends only generated operations: no command or flag takes GraphQL text,
/// and nothing calls `Client::execute*`, whose query text nothing checks.
#[test]
fn cli_never_sends_raw_graphql() {
    let mut files = Vec::new();
    rust_files(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(files.len() > 10, "found only {files:?}");
    let mut hits = Vec::new();
    for path in files {
        let src = std::fs::read_to_string(&path).unwrap();
        for line in raw_graphql_calls(&src) {
            hits.push(format!("{}:{line}", path.display()));
        }
    }
    assert!(
        hits.is_empty(),
        "the CLI calls generated SDK methods only, never Client::execute* with GraphQL text: {hits:?}"
    );
}

#[test]
fn help_mentions_lineark_debug() {
    let output = lineark().arg("--help").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Environment:"), "{stdout}");
    assert!(stdout.contains("LINEARK_DEBUG=1"), "{stdout}");
}

// ── Reactions and issue links ───────────────────────────────────────────────

#[test]
fn reactions_help_shows_subcommands() {
    lineark()
        .args(["reactions", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("add"))
        .stdout(predicate::str::contains("remove"));
    for sub in ["add", "remove"] {
        lineark()
            .args(["reactions", sub, "--help"])
            .assert()
            .success()
            .stdout(predicate::str::contains("--comment"))
            .stdout(predicate::str::contains("--issue"))
            .stdout(predicate::str::contains("<EMOJI>"))
            .stdout(predicate::str::contains("idempotent"))
            .stdout(predicate::str::contains("Examples:\n"));
    }
}

#[test]
fn reactions_add_requires_exactly_one_target() {
    // clap rejects both cases (exit 2) before main reads a token or sends anything.
    lineark()
        .args(["--api-token", "fake", "reactions", "add", "👍"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--comment"));
    lineark()
        .args([
            "--api-token",
            "fake",
            "reactions",
            "add",
            "👍",
            "--comment",
            "0b9e7c37-7b8a-4f5e-9d61-3f1c2a6e8b40",
            "--issue",
            "ENG-1",
        ])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("cannot be used with"));
}

#[test]
fn issues_link_help_shows_flags() {
    lineark()
        .args(["issues", "link", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<IDENTIFIER>"))
        .stdout(predicate::str::contains("<URL>"))
        .stdout(predicate::str::contains("--title"))
        .stdout(predicate::str::contains("idempotent"));
    lineark()
        .args(["issues", "unlink", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<IDENTIFIER>"))
        .stdout(predicate::str::contains("<URL>"));
}

#[test]
fn usage_includes_reactions_and_links() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "lineark reactions add|remove <EMOJI>",
        ))
        .stdout(predicate::str::contains("--comment ID|--issue ID"))
        .stdout(predicate::str::contains(
            "lineark issues link|unlink <ID> <URL>",
        ))
        .stdout(predicate::str::contains("[--title T]"));
}

#[test]
fn issues_link_rejects_empty_title() {
    lineark()
        .args([
            "--api-token",
            "fake",
            "issues",
            "link",
            "ENG-1",
            "https://example.com",
            "--title",
            "",
        ])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--title"));
}

// ── Notifications ───────────────────────────────────────────────────────────

#[test]
fn notifications_help_shows_subcommands() {
    lineark()
        .args(["notifications", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("list"))
        .stdout(predicate::str::contains("read"))
        .stdout(predicate::str::contains("archive"));
    lineark()
        .args(["notifications", "list", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--unread"))
        .stdout(predicate::str::contains("--all"))
        .stdout(predicate::str::contains("snoozed"));
    lineark()
        .args(["notifications", "read", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--undo"))
        .stdout(predicate::str::contains("<ID>..."));
    lineark()
        .args(["notifications", "archive", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<ID>..."));
}

#[test]
fn notifications_read_requires_an_id() {
    // clap rejects it (exit 2) before main reads a token or sends anything.
    for sub in ["read", "archive"] {
        lineark()
            .args(["--api-token", "fake", "notifications", sub])
            .assert()
            .code(2)
            .stderr(predicate::str::contains("<ID>"));
    }
    // Arguments that hold no ID at all: an error before any request.
    lineark()
        .args(["--api-token", "fake", "notifications", "read", " , "])
        .env("LINEARK_MAX_RETRIES", "0")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("No notification IDs given"));
}

#[test]
fn notifications_list_limit_range() {
    for limit in ["0", "251"] {
        lineark()
            .args([
                "--api-token",
                "fake",
                "notifications",
                "list",
                "--limit",
                limit,
            ])
            .assert()
            .code(2)
            .stderr(predicate::str::contains("1..=250"));
    }
    lineark()
        .args([
            "--api-token",
            "fake",
            "notifications",
            "list",
            "--limit",
            "5",
            "--all",
        ])
        .assert()
        .code(2);
}

#[test]
fn usage_includes_notifications() {
    lineark()
        .arg("usage")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "lineark notifications list|read|archive",
        ))
        .stdout(predicate::str::contains("--unread"));
}

// ── Issue identifiers are looked up exactly ─────────────────────────────────

/// The SDK's issue text searches: `searchIssues` and the deprecated `issueSearch`.
const ISSUE_SEARCHES: &[&str] = &["search_issues", "issue_search"];

/// Finds an issue text search ([`ISSUE_SEARCHES`], a method call or a path, e.g.
/// `queries::search_issues(..)`) outside a match arm on `IssuesAction::Search`,
/// naming the enclosing function.
#[derive(Default)]
struct SearchIssuesUses {
    in_search_arm: bool,
    current_fn: String,
    outside: Vec<String>,
}

impl SearchIssuesUses {
    fn hit(&mut self) {
        if !self.in_search_arm {
            self.outside.push(self.current_fn.clone());
        }
    }
}

/// Whether `pat` matches `IssuesAction::Search` (a struct, tuple-struct or unit pattern).
fn is_issues_search_pattern(pat: &syn::Pat) -> bool {
    let path = match pat {
        syn::Pat::Struct(p) => &p.path,
        syn::Pat::TupleStruct(p) => &p.path,
        syn::Pat::Path(p) => &p.path,
        syn::Pat::Or(p) => return p.cases.iter().any(is_issues_search_pattern),
        _ => return false,
    };
    let names: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    names.ends_with(&["IssuesAction".to_string(), "Search".to_string()])
}

impl<'ast> syn::visit::Visit<'ast> for SearchIssuesUses {
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        let outer = std::mem::replace(&mut self.current_fn, f.sig.ident.to_string());
        syn::visit::visit_item_fn(self, f);
        self.current_fn = outer;
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        let outer = std::mem::replace(&mut self.current_fn, f.sig.ident.to_string());
        syn::visit::visit_impl_item_fn(self, f);
        self.current_fn = outer;
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        let outer = self.in_search_arm;
        self.in_search_arm |= is_issues_search_pattern(&arm.pat);
        syn::visit::visit_arm(self, arm);
        self.in_search_arm = outer;
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if ISSUE_SEARCHES.iter().any(|m| call.method == m) {
            self.hit();
        }
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_path(&mut self, p: &'ast syn::ExprPath) {
        if p.path
            .segments
            .last()
            .is_some_and(|s| ISSUE_SEARCHES.iter().any(|m| s.ident == m))
        {
            self.hit();
        }
        syn::visit::visit_expr_path(self, p);
    }
}

/// The functions of `src` (outside `#[cfg(test)] mod … { … }`) that use an issue
/// text search outside the `IssuesAction::Search` arm.
fn search_issues_outside_search(src: &str) -> Vec<String> {
    let in_test = test_module_lines(src);
    let code: String = src
        .lines()
        .zip(&in_test)
        .map(|(l, &t)| {
            if t {
                "\n".to_string()
            } else {
                format!("{l}\n")
            }
        })
        .collect();
    let file = syn::parse_file(&code).unwrap();
    let mut v = SearchIssuesUses::default();
    syn::visit::Visit::visit_file(&mut v, &file);
    v.outside
}

#[test]
fn search_guard_allows_only_the_search_arm() {
    let src = r#"
async fn run(action: IssuesAction, client: &Client) {
    match action {
        IssuesAction::Search { query, .. } => {
            let _ = client.search_issues::<SearchSummary>(query).first(5);
        }
        IssuesAction::Read { identifier } => {
            let _ = client.search_issues::<Lookup>(identifier);
        }
    }
}

// client.search_issues in a comment does not count.
async fn resolve(client: &Client) {
    let _ = "search_issues in a string does not count";
    let _ = lineark_sdk::generated::queries::search_issues::<Lookup>(client, "x");
}

#[allow(deprecated)]
async fn legacy(client: &Client) {
    let _ = client.issue_search::<Lookup>().query("x");
}

#[cfg(test)]
mod tests {
    fn t(client: &Client) { let _ = client.search_issues::<Lookup>("x"); }
}
"#;
    assert_eq!(
        search_issues_outside_search(src),
        vec!["run", "resolve", "legacy"]
    );
}

/// Identifiers are resolved with `issue(id:)`, an exact lookup. `searchIssues` is a
/// ranked text search limited to 30 requests per minute, so only `issues search`,
/// which wants text search, may use it.
#[test]
fn search_issues_only_in_issues_search() {
    let mut files = Vec::new();
    rust_files(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(files.len() > 10, "found only {files:?}");
    let mut hits = Vec::new();
    let mut allowed = 0;
    for path in files {
        let src = std::fs::read_to_string(&path).unwrap();
        allowed += src.matches(".search_issues").count();
        for f in search_issues_outside_search(&src) {
            hits.push(format!("{}: fn {f}", path.display()));
        }
    }
    assert!(allowed > 0, "the guard found no `.search_issues` at all");
    assert!(
        hits.is_empty(),
        "resolve issues with helpers::lookup_issue / resolve_issue_id (issue(id:)); \
         `search_issues` / `issue_search` belong only to the IssuesAction::Search handler: \
         {hits:?}"
    );
}
