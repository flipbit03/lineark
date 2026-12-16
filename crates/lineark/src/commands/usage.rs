use crate::profile;
use crate::version_check;

/// Print a compact LLM-friendly command reference (under 2,000 tokens).
///
/// Its size is enforced by the `usage_stays_within_budget` offline test.
pub async fn run(active_profile: Option<&str>) {
    let env_hint = if std::env::var("LINEAR_API_TOKEN").is_ok() {
        " (set)"
    } else {
        ""
    };

    let home = home::home_dir();

    // Determine which token file to show on line 3, and build profile hints.
    let active_name = match active_profile {
        Some("default") | None => "default",
        Some(p) => p,
    };
    let token_file_display = profile::display_path(active_name);

    let (file_hint, profile_extra_lines) = match &home {
        Some(h) => {
            let found = profile::token_path(h, active_name).exists();

            // Discover other profiles (excluding the active one).
            let mut others: Vec<String> = Vec::new();
            if h.join(".linear_api_token").exists() && active_name != "default" {
                others.push("\"default\"".to_string());
            }
            for p in profile::discover(h) {
                if p != active_name {
                    others.push(format!("\"{p}\""));
                }
            }

            let hint = if found {
                format!(" (found, active profile: \"{active_name}\")")
            } else {
                " (not found)".to_string()
            };

            let extra = if others.is_empty() {
                String::new()
            } else {
                format!(
                    "\n    other available profiles: {}.\
                     \n    switch with --profile <name>",
                    others.join(", ")
                )
            };

            (hint, extra)
        }
        None => (String::new(), String::new()),
    };

    print!(
        r#"lineark — Linear CLI for humans and LLMs

NAME RESOLUTION: Most flags accept names or UUIDs. Team flags accept key, name
(or a unique prefix of it), or UUID. --assignee accepts user name/display name.
--labels accepts label names. --project and --cycle accept names. UUIDs always
work as fallback.
`me` is a special alias that resolves to the authenticated user at runtime.
It works on --assignee, --lead, and --members (case-insensitive).

COMMANDS:
  lineark whoami                                   Show authenticated user
  lineark teams list                               List all teams
  lineark teams read <KEY-OR-ID>                   Full team detail (members, states, settings)
  lineark teams create|update|delete ...           Manage teams (--help for flags)
  lineark teams members add|remove ...             Manage membership (--help for flags)
  lineark users list [--active]                    List users (--include-disabled: also disabled)
  lineark projects list [--led-by-me]              List all projects (with lead)
  lineark projects read <NAME-OR-ID>               Full project detail (lead, members, status, dates, teams)
  lineark projects create <NAME> --team KEY ...    Create project (--help for flags)
  lineark projects update <NAME-OR-ID> ...         Update project (--help for flags)
    [--status NAME]                                Retire via --status "Completed"/"Canceled"
  lineark projects delete|unarchive <NAME-OR-ID>   To archive, delete (trashes it); unarchive brings it back
  lineark labels list [--team KEY]                 List labels (group, team, parent, color)
  lineark labels create|update|delete ...          Manage labels (--help for flags)
  lineark cycles list [-l N] [--team KEY]          List cycles
    [--active] [--around-active N]                 Active cycle / ± N neighbors
  lineark cycles read <ID> [--team KEY]            Read cycle (UUID, name, or number)
  lineark issues list [-l N|--all] [--team KEY]    Active issues (done/canceled hidden), newest first
    [--project NAME-OR-ID] [--mine]                Filter by project, assignee
    [--status NAME,...] [--label NAME,...]         Filter by status (shows done too), labels
    [--creator NAME|me] [--updated-after DATE]     Also --assignee, --cycle, --created-after
    [--parent ID]                                  Only sub-issues of ID (JSON has order fields)
    [--show-done]                                  Include done/canceled issues
  lineark issues read <IDENTIFIER>                 Full detail: project, sub-issues, comments, relations, PR links
  lineark issues history <ID> [--states-only]      Who changed what (status, assignee...), oldest first
  lineark issues find-branch <BRANCH>              Find issue by Git branch name
  lineark issues search <QUERY> [-l N]             Full-text search
    [--team KEY] [--assignee NAME-OR-ID|me]        Filter by team, assignee, status
    [--status NAME,...] [--show-done]              Comma-separated status names
  lineark issues create <TITLE> --team KEY         Create an issue
    [-p PRIORITY] [-e N] [--assignee NAME-OR-ID|me] 0-4 or none/urgent/high/medium/low
    [--labels NAME,...] [-d TEXT] [-s NAME]        Label names, status name
    [--parent ID] [--project NAME-OR-ID]           Parent issue, project, cycle
    [--cycle NAME-OR-ID]
  lineark issues update <IDENTIFIER>               Update an issue (old -d text is backed up)
    [-s NAME] [-p PRIORITY] [-e N]                 Status, priority, estimate
    [--assignee NAME-OR-ID|me] [--clear-assignee]  Assign or unassign
    [--labels NAME,...] [--label-by adding|replacing|removing]
    [--clear-labels] [-t TEXT] [-d TEXT]           Title, description
    [--parent ID] [--clear-parent]                 Set or remove parent
    [--project NAME-OR-ID] [--clear-project]       Set or remove project
    [--cycle NAME-OR-ID] [--clear-cycle]           Set or remove cycle
    [--sort-order N] [--priority-sort-order N]     Raw order values (also on create;
    [--sub-issue-sort-order N]                     prefer `issues reorder`)
  lineark issues edit <ID> --replace OLD NEW       Exact edit of the description, all or nothing
    [--check TEXT] [--dry-run]                     Tick a checklist item; preview without writing
  lineark issues batch-update ID [ID ...]          Batch update (--help for flags)
  lineark issues reorder ID ID [ID ...]            Put issues in this order, top first (--help)
    [--field all|manual|priority|sub-issue]        Order fields to set (default: all)
    [--parent ID] [--set-priority LEVEL]           Top of the parent's sub-issues; one priority
  lineark issues archive|unarchive|delete ...      Lifecycle ops (--help for flags)
  lineark issues link|unlink <ID> <URL>            Attach a URL (PR, doc) to an issue, or detach it
    [--title T]                                    Link title (updated if it differs)
  lineark comments list <ISSUE-ID> [--all]         All comments, flat, with thread parent
  lineark comments create <ISSUE-ID> --body TEXT   Comment on an issue
  lineark comments update|resolve|unresolve|delete Manage comments (--help for flags)
  lineark reactions add|remove <EMOJI>             React to a comment/issue
    --comment ID|--issue ID                        Exactly one target
  lineark relations create|delete ...              Issue relations (--help for flags)
  lineark notifications list|read|archive ...      Your inbox (--unread); mark read, archive
  lineark documents list [--limit N]               List documents (lean output)
    [--project NAME-OR-ID] [--issue ID]            Filter by project or issue
  lineark documents read <ID>                      Read document (includes content)
  lineark documents create|update|delete ...       Manage documents (--help for flags)
  lineark project-milestones ...                   Milestones CRUD (--help for flags)
  lineark embeds upload|download ...               File embeds (--help for flags)
  lineark self update [--check]                    Update lineark / check for updates

GLOBAL OPTIONS:
  --api-token <TOKEN>   Override API token
  --profile <NAME>      Use API token from ~/.linear_api_token_<NAME>
  --format human|json   Force output format (auto-detected by default)
  -d - / --body -       Read the text from stdin (no shell expansion)

EXIT CODES: 1 other, 2 usage, 3 auth, 4 forbidden, 5 not found, 6 rate limited, 7 invalid input

AUTH (in precedence order):
  1. --api-token flag
  2. $LINEAR_API_TOKEN env var{env_hint}
  3. {token_file_display} file{file_hint}{profile_extra_lines}
"#
    );

    // Show update hint (uses cache, goes online at most once per 24h).
    if !version_check::is_dev_build() {
        let latest = version_check::get_latest_version(false).await;
        let hint = crate::format_update_hint(latest.as_deref());
        if !hint.is_empty() {
            print!("{hint}");
        }
    }
}
