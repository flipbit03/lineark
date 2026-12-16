# lineark

CLI for the [Linear](https://linear.app) issue tracker — for humans and LLMs.

Part of the [lineark](https://github.com/flipbit03/lineark) project — an unofficial Linear ecosystem for Rust.

## Install

### Pre-built binary (fastest)

```sh
curl -fsSL https://raw.githubusercontent.com/flipbit03/lineark/main/install.sh | sh
```

### Via cargo

```sh
cargo install lineark
```

### Download manually

Grab a binary from the [latest release](https://github.com/flipbit03/lineark/releases/latest).

## Setup

Create a [Linear API token](https://linear.app/settings/account/security) and save it:

```sh
echo "lin_api_..." > ~/.linear_api_token
```

Or use an environment variable (`LINEAR_API_TOKEN`) or the `--api-token` flag.

### Multiple profiles

Store tokens for different workspaces in named files:

```sh
echo "lin_api_..." > ~/.linear_api_token            # "default" API token
echo "lin_api_..." > ~/.linear_api_token_work       # "work" API token
echo "lin_api_..." > ~/.linear_api_token_freelance  # "freelance" API token
```

Then switch with `--profile`:

```sh
lineark whoami                             # uses ~/.linear_api_token (default)
lineark --profile work issues list --mine  # uses ~/.linear_api_token_work
lineark --profile freelance whoami         # uses ~/.linear_api_token_freelance
```


### Acting as an OAuth app

An app token (OAuth client credentials) works like an API key: in `--api-token`, `$LINEAR_API_TOKEN` or a profile file. It lasts 30 days, and the app needs **Client credentials** turned on in its Linear settings. Mint one with:

```sh
(umask 077; curl -fsS -u "$LINEAR_CLIENT_ID:$LINEAR_CLIENT_SECRET" \
  -d grant_type=client_credentials -d scope=read,write \
  https://api.linear.app/oauth/token | jq -er .access_token > ~/.linear_api_token_app)
lineark --profile app whoami
```

and revoke it with `curl -s -X POST -H "Authorization: Bearer $(cat ~/.linear_api_token_app)" https://api.linear.app/oauth/revoke`.

## Usage

Most flags accept human-readable names or UUIDs — `--team` accepts key, name (or a unique prefix of it), or UUID, `--assignee` accepts user name/display name, `--labels` accepts label names, `--project` and `--cycle` accept names. `me` is a special alias that resolves to the authenticated user on `--assignee`, `--lead`, and `--members`.

```
lineark whoami                                   Show authenticated user
lineark teams list                               List all teams
lineark teams read <ID>                          Full team detail (members, states, settings)
lineark teams create <NAME>                      Create a team
  [--key KEY] [--description TEXT] ...           See --help for all options
lineark teams update <ID>                        Update a team
  [--name NAME] [--key KEY] ...                  See --help for all options
lineark teams delete <ID>                        Delete a team
lineark teams members add <TEAM> --user USER     Add a user to a team
lineark teams members remove <TEAM> --user USER  Remove a user from a team
lineark users list [--active]                    List users (--include-disabled: also disabled)
lineark projects list [--led-by-me]              List all projects (with lead)
lineark projects read <NAME-OR-ID>               Full project detail (lead, members, status, dates, teams)
lineark projects create <NAME> --team KEY        Create a project
  [--description TEXT] [--lead NAME-OR-ID|me]    Description, lead, dates
  [--members NAME,...|me]                        Project members (comma-separated)
  [--start-date DATE] [--target-date DATE]       Priority, content, icon, color
  [-p PRIORITY] [--content TEXT] ...             See --help for all options
lineark projects update <NAME-OR-ID>             Update a project
  [--status NAME]                                Retire via --status "Completed"/"Canceled"
  [--name TEXT] [--lead NAME-OR-ID|me] ...       See --help for all options
lineark projects delete <NAME-OR-ID>             Delete a project. To archive one, delete it:
                                                 it goes to the trash and can be unarchived
                                                 while it's there
lineark projects unarchive <NAME-OR-ID>          Unarchive a deleted (trashed) or archived project
lineark labels list [--team KEY]                 List labels (group, team, parent)
lineark labels create <NAME>                     Create a label
  [--team KEY] [--color HEX]                     Team, color
  [--description TEXT]                           Description
  [--parent-label-group ID]                      Nest under a group label
  [--make-label-group]                           Create as a group label
lineark labels update <ID>                       Update a label
  [--name TEXT] [--color HEX]                    Name, color
  [--parent-label-group ID]                      Nest under a group label
  [--clear-parent-label-group]                   Remove parent group
  [--make-label-group] [--clear-label-group]     Promote/demote group
lineark labels delete <ID>                       Delete a label
lineark cycles list [-l N] [--team KEY]          List cycles
  [--active] [--around-active N]                 Active cycle / ± N neighbors
lineark cycles read <ID> [--team KEY]            Read cycle (UUID, name, number)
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
  [--status NAME,...] [--show-done]
lineark issues create <TITLE> --team KEY         Create an issue
  [-p PRIORITY] [-e N] [--assignee NAME-OR-ID|me] Priority (0-4 or name), estimate
  [--labels NAME,...] [-s NAME] ...              Labels, status — see --help
lineark issues update <IDENTIFIER>               Update an issue (old -d text is backed up)
  [-s NAME] [-p PRIORITY] [-e N]                 Status, priority, estimate
  [--assignee NAME-OR-ID|me] [--clear-assignee]  Assign or unassign
  [--project NAME-OR-ID] [--clear-project]       Set or remove project
  [--cycle NAME-OR-ID] [--clear-cycle]           Set or remove cycle
  [--parent ID] [--clear-parent] ...             See --help for all options
  [--sort-order N] [--priority-sort-order N]     Raw order values (also on create);
  [--sub-issue-sort-order N]                     prefer `issues reorder`
lineark issues edit <ID> --replace OLD NEW       Exact edit of the description, all or nothing
  [--check TEXT] [--dry-run]                     Tick a checklist item; preview without writing
lineark issues batch-update ID [ID ...]          Batch update multiple issues
  [-s NAME] [-p PRIORITY] [--assignee ...]       Status, priority, assignee
  [--clear-project] [--clear-cycle]              Clear relations in bulk
  [--clear-assignee]
lineark issues reorder ID ID [ID ...]            Put issues in this order, top first (--help)
  [--field all|manual|priority|sub-issue]        Order fields to set (default: all)
  [--parent ID] [--set-priority LEVEL]           Top of the parent's sub-issues; one priority
lineark issues archive <IDENTIFIER>              Archive an issue
lineark issues unarchive <IDENTIFIER>            Unarchive an issue
lineark issues delete <IDENTIFIER>               Delete (trash) an issue
lineark issues link <IDENTIFIER> <URL>           Attach a URL (PR, doc) to an issue (idempotent)
  [--title TEXT]                                 Attachment title (updated if it differs)
lineark issues unlink <IDENTIFIER> <URL>         Remove that URL's attachments from the issue
lineark comments list <ISSUE-ID> [--all]         All comments, flat, with thread parent
lineark comments create <ISSUE-ID> --body TEXT   Comment on an issue
lineark comments update <COMMENT-UUID>           Update a comment
  --body TEXT                                    New body in markdown
lineark comments resolve <COMMENT-UUID>          Resolve a comment thread
lineark comments unresolve <COMMENT-UUID>        Unresolve a comment thread
lineark comments delete <ID>                     Delete a comment
lineark reactions add <EMOJI>                    React to a comment/issue (idempotent)
  --comment ID | --issue ID                      Exactly one target
lineark reactions remove <EMOJI>                 Remove your own reaction (no-op if absent)
  --comment ID | --issue ID
lineark relations create <ISSUE>                 Create an issue relation
  --blocks <ISSUE>                               Source blocks target
  --blocked-by <ISSUE>                           Source is blocked by target
  --related/--duplicate/--similar <ISSUE>        Other relation types
lineark relations delete <RELATION-UUID>         Delete an issue relation
lineark notifications list [--unread]            Your inbox (grouped; no archived/snoozed)
  [-l N | --all]                                 Default 50; --all up to 1,000
lineark notifications read <ID>... [--undo]      Mark read (--undo: unread), stops at first failure
lineark notifications archive <ID>...            Archive inbox notifications
lineark documents list [--limit N]               List documents (lean output)
  [--project NAME-OR-ID] [--issue ID]            Filter by project or issue
lineark documents read <ID>                      Read document (includes content)
lineark documents create --title TEXT            Create a document
  [--project NAME-OR-ID] [--issue ID]
lineark documents update <ID>                    Update a document
lineark documents delete <ID>                    Delete a document
lineark project-milestones list --project NAME   List milestones for a project
lineark project-milestones read <ID>             Read a milestone
lineark project-milestones create <NAME>         Create a milestone
  --project NAME-OR-ID [--target-date DATE]
lineark project-milestones update <ID>           Update a milestone
lineark project-milestones delete <ID>           Delete a milestone
lineark embeds upload <FILE> [--public]          Upload file, get asset URL
lineark embeds download <URL> [--output PATH]    Download a file by URL
lineark self update                              Update to latest release
lineark usage                                    Compact command reference
-d - / --body -                                  Read the text from stdin (no shell expansion)
```

Every command supports `--help` for full details.

`embeds download` sends your token only to `https://uploads.linear.app`, and streams to disk (any size, constant memory) through `<output>.part`, renamed when complete, so a failed download never leaves a partial file under the requested name.

## Output format

Output auto-detects: human-readable tables in a terminal, JSON when piped. Override with `--format {human,json}`. Lists are plain JSON arrays, e.g. `.comments[]`, `.labels[]`.

```sh
lineark teams list                               # table in terminal
lineark teams list | jq .                        # JSON when piped
lineark teams list --format json                 # force JSON
```

## Backups

Linear's API no longer returns old versions of descriptions, so before an update replaces existing text, lineark saves the current version locally. This covers `issues update -d`, `comments update --body`, `documents update --content`, `projects update --description/--content` and `project-milestones update --description`.

- Path: `~/.local/state/lineark/backups/<kind>/<key>/<UTC time>.md` (`$XDG_STATE_HOME/lineark/backups/...` when set). `<kind>` is `issue`, `comment`, `document`, `project`, `project-content` or `milestone`; `<key>` is the issue identifier or the UUID.
- Directories are `0700` and files `0600`. The newest 50 backups per key are kept. Empty text isn't backed up.
- The update's JSON output includes `"backup": "<path>"` (`"contentBackup"` for a project's content). If the backup can't be written, the update is refused.
- `LINEARK_NO_BACKUP=1` (or `true`/`yes`) turns backups off; `LINEARK_BACKUP_DIR` overrides the directory.
- Restore with the stdin form: `lineark issues update ENG-123 -d - < <backup file>`.

## Retries and timeouts

lineark retries transient failures automatically: connect errors and rate limits (HTTP 429, or HTTP 400 with `RATELIMITED`) for every command, and timeouts and HTTP 502/503/504 for reads. A rate limit is retried only when it lifts within 60 s; otherwise the command fails at once and the error says when the limit resets. Writes are never re-sent after a timeout or 5xx, since they may already have been applied; the error then says `the write may or may not have been applied; check before retrying`. Up to 3 retries wait 1, 3 and 9 s, so reads ride out a network blip of up to ~13 s.

Each request times out after 60 s (connecting: 10 s).

| Variable | Default | Meaning |
|---|---|---|
| `LINEARK_MAX_RETRIES` | `3` | Retries per request; `0` turns them off |
| `LINEARK_TIMEOUT_SECS` | `60` | Overall timeout per API request, in seconds |

## Debugging

Set `LINEARK_DEBUG=1` (or `true`) to print one line per Linear request to stderr: operation name, HTTP status, attempts, complexity and the remaining budget, plus one line per retry. stdout is unchanged, so `--format json` stays parseable. Tokens, variables and request contents are never printed.

```
$ LINEARK_DEBUG=1 lineark issues list --limit 5 >/dev/null
DEBUG lineark.graphql: close time.busy=918µs time.idle=412ms graphql.operation.name=Issues_IssueSummary graphql.operation.type=query http.response.status_code=200 lineark.complexity=56 lineark.rate_limit.complexity_remaining=1998112 lineark.attempts=1
```

The request's duration is `time.busy` + `time.idle` (waiting on the network counts as idle).

## Exit codes

The exit code says what kind of failure it was, so scripts and agents can branch on it instead of parsing stderr:

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | any other error (network, 5xx, `success: false`, local I/O) |
| 2 | usage error (arguments the parser rejects; the CLI's own checks after parsing exit 1) |
| 3 | authentication: no token found, unreadable token file, unknown `--profile`, or the token was refused |
| 4 | forbidden |
| 5 | not found (an issue, team, user, label, … that doesn't exist) |
| 6 | rate limited (after retries) |
| 7 | invalid input (Linear refused the arguments) |

A code's meaning never changes; new classes get new numbers. Test `!= 0` for "failed".

## LLM / AI agent setup

Add this to your LLM's context (e.g. `CLAUDE.md`, `.cursorrules`, system prompt):

```
We use the `lineark` CLI tool for communicating with Linear. Use your Bash tool
to call the `lineark` executable. Run `lineark usage` to see usage information.
```

`lineark usage` gives your agent a complete command reference in under 2,000 tokens.

Long markdown (descriptions, comments, documents) should be piped in rather than passed inline, where the shell expands backticks and `$VARS`. Every multi-line text flag (`-d/--description`, `--body`, `--content`) accepts `-` to read stdin until EOF and sends it byte for byte (Linear itself trims trailing whitespace from issue descriptions). A quoted heredoc delimiter (`<<'EOF'`) keeps the shell from touching the text:

```sh
lineark comments create ENG-123 --body - <<'EOF'
Fixed in `parser.rs`; `$HOME` is no longer expanded.
EOF
```

## License

MIT
