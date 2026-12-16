# lineark

Unofficial [Linear](https://linear.app/) CLI and Rust SDK, for humans and coding agents.

[![CI](https://github.com/flipbit03/lineark/actions/workflows/ci.yml/badge.svg)](https://github.com/flipbit03/lineark/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/lineark?label=lineark)](https://crates.io/crates/lineark)
[![crates.io](https://img.shields.io/crates/v/lineark-sdk?label=lineark-sdk)](https://crates.io/crates/lineark-sdk)
[![docs.rs](https://img.shields.io/docsrs/lineark-sdk?label=docs.rs)](https://docs.rs/lineark-sdk)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

## Why lineark?

I was using the Linear MCP server for agentic coding and found it ate ~13,000 tokens just to describe its tools, before doing anything useful.

So I built a CLI for Linear. The agent calls it via its shell tool, and when it needs to know what commands exist, it runs `lineark usage` and gets the full command reference in **under 2,000 tokens**.

A nice side effect is that I now have a proper Linear CLI for personal scripts and quick lookups.

It's also a standalone **Rust SDK** ([lineark-sdk](https://crates.io/crates/lineark-sdk)) that covers the whole Linear API (every query and mutation, typed) if you want to build your own Linear integrations.

## Quick start

### Install

```sh
curl -fsSL https://raw.githubusercontent.com/flipbit03/lineark/main/install.sh | sh
```

Or via cargo: `cargo install lineark`

To update to the latest version: `lineark self update`

### Set up your AI agent

Add these lines to your agent's context file (`CLAUDE.md`, `.cursorrules`, system prompt, etc.):

```
We track our tickets and projects in Linear (https://linear.app), a project management tool.
We use the `lineark` CLI tool for communicating with Linear. Use your Bash tool to call the
`lineark` executable. Run `lineark usage` to see usage information.
```

Your agent discovers all commands at runtime via `lineark usage` — no tool schemas, no function definitions, no context bloat. Failures exit with a code per class (3 auth, 5 not found, 6 rate limited, …), so an agent can branch on the exit code instead of parsing the message.

### Authenticate

Create a [Linear Personal API key](https://linear.app/settings/account/security) and save it:

```sh
echo "lin_api_..." > ~/.linear_api_token
```

For multiple workspaces, use named profiles (`~/.linear_api_token_{name}`) and switch with `--profile`:

```sh
echo "lin_api_..." > ~/.linear_api_token_work
lineark --profile work whoami
```

That's it! Your agent is ready to use lineark.

## What it can do

| Area | Commands |
|------|----------|
| **Issues** | `list`, `read`, `search`, `find-branch`, `history`, `create`, `update`, `edit`, `batch-update`, `reorder`, `link`, `unlink`, `archive`, `unarchive`, `delete` |
| **Comments** | `list`, `create`, `update`, `resolve`, `unresolve`, `delete` |
| **Reactions** | `add`, `remove` (on comments and issues; idempotent) |
| **Relations** | `create` (blocks, blocked-by, related, duplicate, similar), `delete` |
| **Notifications** | `list` (your inbox; `--unread`), `read` (`--undo`: unread), `archive` |
| **Labels** | `list`, `create`, `update`, `delete` (groups, parent labels, team-scoped) |
| **Projects** | `list`, `read`, `create`, `update`, `delete`, `unarchive` |
| **Milestones** | `list`, `read`, `create`, `update`, `delete` |
| **Cycles** | `list`, `read` |
| **Documents** | `list`, `read`, `create`, `update`, `delete` |
| **Teams** | `list`, `read`, `create`, `update`, `delete`, `members add`, `members remove` |
| **Users** | `list` |
| **File embeds** | `upload`, `download` |

Every command supports `--help` for full details. Most flags accept human-readable names — `--team ENG`, `--assignee "Jane Doe"`, `--labels "Bug,P0"` — no UUIDs required.

Run `lineark usage` for the complete command reference.

## SDK: lineark-sdk

Use lineark-sdk as a library in your own Rust projects:

```sh
cargo add lineark-sdk
```

```rust
use lineark_sdk::Client;
use lineark_sdk::generated::types::{User, Team, IssueSearchResult};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::from_env()?;

    let me = client.whoami::<User>().await?;
    println!("{:?}", me);

    let teams = client.teams::<Team>().first(10).send().await?;
    for team in &teams.nodes {
        println!("{}: {}", team.key.as_deref().unwrap_or("?"), team.name.as_deref().unwrap_or("?"));
    }

    let results = client.search_issues::<IssueSearchResult>("bug").first(5).send().await?;
    println!("Found {} issues", results.nodes.len());

    Ok(())
}
```

Every root query and mutation of Linear's schema has a generated method (deprecated ones carry `#[deprecated]`). All query methods are generic over `T: DeserializeOwned + GraphQLFields` — define custom lean structs with `#[derive(GraphQLFields)]` to fetch only the fields you need. Interfaces and unions are supported too: notifications (`client.notifications::<T>()`), with `#[graphql(on = IssueNotification)]` inline fragments and `#[graphql(typename)]`, or as an enum with one variant per concrete type; see the [SDK README](crates/lineark-sdk/README.md#interfaces-and-unions). Several operations can go in one HTTP request, each with its typed result (`client.query_batch()`; see [Batching](crates/lineark-sdk/README.md#batching)).

It acts as a Linear OAuth app too (client credentials, tokens kept across restarts); see the [long-running service example](crates/lineark-sdk/examples/app_service.rs) and its [walkthrough](crates/lineark-sdk/README.md#running-in-a-long-running-service).

## Architecture

lineark is four crates:

- **lineark-codegen** — reads Linear's GraphQL schema and generates typed Rust code
- **lineark-sdk** — the whole Linear API: generated types and operations + hand-written core (client, auth, pagination)
- **lineark-derive** — `#[derive(GraphQLFields)]` for custom lean types with zero overfetching
- **lineark** — the CLI, a pure SDK consumer with no raw GraphQL

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for diagrams and detailed walkthrough.

## License

Licensed under the MIT License. See [LICENSE](LICENSE) for details.
