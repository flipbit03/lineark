# CLAUDE.md — lineark

## What is this

lineark is an unofficial Linear (issue tracker) ecosystem for Rust:
- **lineark-sdk** (`crates/lineark-sdk/`) — Async-first Rust SDK for the Linear GraphQL API
- **lineark-derive** (`crates/lineark-derive/`) — Proc macro crate providing `#[derive(GraphQLFields)]` for type-driven field selection
- **lineark** (`crates/lineark/`) — CLI for humans and LLMs, powered by lineark-sdk
- **lineark-codegen** (`crates/lineark-codegen/`) — Internal tool that reads `schema/schema.graphql` and generates typed Rust code into `crates/lineark-sdk/src/generated/`

See `docs/MASTERPLAN.md` for the full architecture, roadmap, and design decisions (huge file, only read if needed, to keep token consumption down in day-to-day work).

## Workspace layout

```
Cargo.toml              # workspace root
crates/
  lineark-sdk/          # library (published to crates.io)
  lineark-derive/       # proc macro for #[derive(GraphQLFields)]
  lineark/              # CLI binary (published to crates.io + binary releases)
  lineark-codegen/      # codegen tool (not published)
schema/
  schema.graphql        # Linear's GraphQL schema (checked in, fetched from API)
  operations.toml       # renames and the denylist of operations codegen can't express
docs/
  MASTERPLAN.md         # full project plan and roadmap
```

## Key commands

```bash
rustup update stable                     # sync local toolchain with CI (do this before developing)
cargo run -p lineark-codegen             # regenerate SDK types from schema
cargo run -p lineark -- <args>           # run the CLI
make check                               # lint + doc + build (no tests); also clippy with the SDK's `tracing` feature
make test                                # offline tests (unit + integration + CLI-vs-mock + SDK with `tracing`, fast, no API token)
make test-online                         # FULL online suite (live API, serial, needs token) — use sparingly
```

`cargo test -p lineark-sdk --test offline compile_fail` runs the derive's compile-fail cases (`crates/lineark-sdk/tests/compile_fail/*.rs`, with trybuild; linux x86_64 gnu only, part of `make test`). After a rustc update rewords an error, refresh their `.stderr` snapshots with `TRYBUILD=overwrite cargo test -p lineark-sdk --test offline compile_fail` and review the diff.

`make check && make test` is the canonical local pre-push check. Online tests are opt-in; see "When to run online tests" below before running any.

### When to run online tests

The test workspaces are **FREE Linear plans and severely rate limited**, and local runs and CI share them. Every online test spends that budget, so:

- **Prefer local, targeted runs.** Run only the online tests that cover what you changed. Both online binaries run serially by default and take one name filter: `cargo test -p <crate> --test online -- --test-threads=1 --exact <name>` (e.g. `-p lineark … --exact issues_reorder_sets_all_three_order_fields`; without `--exact`, a name substring). To run several tests, run one command per test. `-- --list` lists the names. Run SDK online tests only when you changed SDK request behavior.
- **CLI behavior that depends on Linear's responses is tested offline** in `crates/lineark/tests/mock.rs` (feature `test-hooks`: the binary talks to a wiremock server via `LINEARK_TEST_API_BASE`); use online tests for what only the real API can prove.
- **Skip online tests entirely** for changes the offline suite fully covers: docs, `usage`/`--help` text, output formatting, arg parsing and validation that fails before any API call, refactors the compiler checks (e.g. lean field-selection types), and CI/config changes.
- **Run the full suite very sparingly**, i.e. once on a PR's final, reviewed commit, and only when the PR changes how lineark talks to the API in ways targeted tests can't cover: new or changed queries/mutations, SDK client or retry behavior, schema/codegen updates, or test helpers/guards shared by many tests. Never re-run it to "check again"; never run it while another online run (local or CI) is going.
- **CI never runs them automatically.** `ci.yml` runs lint, builds and offline tests only. To run the full online suite in CI, add the `run-online` label to the PR (it runs once on the current head, then the label is removed; re-add it to run again), or `gh workflow run ci-online.yml --ref <branch>`. Fork PRs use the `safe-to-test` label. A PR that needs the online suite isn't ready to merge until that run is green; say in the PR's test plan which online tests ran (locally or via the label) or why none were needed.

**Online tests must run serially** (the online binaries default to one thread). They hit the live Linear API, which has plan-level limits (e.g. max teams). Running them in parallel causes spurious failures from resource exhaustion. `make test-online` handles this automatically.

### Writing online tests: the three pillars

Linear's API has permanent, structural consistency issues — not "temporary flakiness that will go away". Treat them as part of the environment you're testing against. **Every online test must apply all three of these**, in every CRUD path it touches, or it will flake in CI:

**1. Proactive cleanup.** Never assume the workspace is empty, and never leak resources between tests.

- Call `create_test_team()` (from `lineark-test-utils`) for every test that needs a team. It invokes `cleanup_zombies()` once per process and assigns a fresh unique team key, dodging Linear's indexed-identifier collisions.
- Wrap every created resource in the matching RAII guard from `lineark_test_utils::guards` (`TeamGuard`, `IssueGuard`, `ProjectGuard`, `DocumentGuard`, `LabelGuard`) *immediately* after the create returns its ID. Guards delete on drop, so cleanup happens even when a later assert panics. Never rely on explicit `.delete(...)` calls — a panic will skip them.
- If the test creates resources through a path the guards don't yet cover (e.g. a new Linear entity type), add a new guard to `crates/lineark-test-utils/src/guards.rs` before shipping the test.

**2. Unique names per attempt.** Linear's API returns phantom "conflict on insert" errors keyed on request body content, so two attempts with the same body get the same sticky conflict.

- Generate a per-test random suffix: `format!("[test] <what> {}", &uuid::Uuid::new_v4().to_string()[..8])`. The `[test]` prefix is what `cleanup_workspace` looks for.
- If a helper retries a mutation on transient failure (see pillar 3), it **must mutate the request body between attempts** — not just re-send. Our CLI helper `run_lineark_with_retry` appends a fresh `retry-<uuid6>` suffix to the `<name>` positional and returns the actually-used name so the test can look the entity up later.
- Don't reuse fixture names across tests. Each test call site should get its own UUID-suffixed name.

**3. Retries on every API call that can fail transiently.**

- **Creates** (`retry_create` in `lineark-test-utils`): **15 attempts** with backoffs `[0, 2, 5, 10, 20, 30, 60×9]`s (~9 min worst case), retries on "conflict on insert" / "already exists". Use for any SDK `*_create` call. The CLI-shell variant is `run_lineark_with_retry` in `crates/lineark/tests/online.rs` — same 15-attempt budget, plus body mutation (appends a fresh `retry-<uuid6>` suffix to the positional after `"create"`, gated on `[test]` prefix so UUID positionals like `comments create <uuid>` aren't corrupted).
- **Reads after a recent create** (`retry_search` / `retry_with_backoff`): Linear's search/filter indexes are eventually consistent — a freshly-created resource may not be queryable by name for several seconds. Use `retry_search` with a predicate, or `retry_with_backoff` for arbitrary checks that need time to propagate.
- **`settle()` (5s sleep)** between a create and the subsequent assertion, when retry-with-predicate isn't applicable.
- **No suite-level retry.** The online suite runs single-shot (locally and in `ci-online.yml`). Per-call persistence inside the helpers above is the line of defense — if a test fails, it's a real regression, not a flake worth retrying. Earlier iterations had a 3x suite wrapper + `continue-on-error: true`; both removed once per-call retries became persistent enough to stand on their own.

### Other online-test rules

- **Check process exit before parsing output.** For tests that shell out to `lineark`, always `assert!(output.status.success(), "<msg>\nstdout: {stdout}\nstderr: {stderr}")` **before** `serde_json::from_str`. A bare `.unwrap()` on JSON parsing hides the real error (usually auth, schema drift, or a new required field).
- **Skip when no token.** Guard every online test with `#[test_with::runtime_ignore_if(no_online_test_token)]` so contributors without a token aren't blocked.
- **No production tokens.** The test token must point at a dedicated test workspace. `cleanup_workspace` deletes everything with the `[test]` prefix — running against prod would be catastrophic.
- **OAuth app credentials.** `~/.linear_app_credentials_test` (and the `LINEAR_TEST_APP_CREDENTIALS` GitHub secret, written by the ci-online workflows when set) holds the test OAuth app's `client_id:client_secret` (`;`- or newline-separated entries, one per workspace). Tests that act as the app (`client_credentials_lifecycle`) are guarded by `no_online_test_app_credentials` and revoke every token they create.
- **Multi-workspace token pool.** `~/.linear_api_token_test` (and the `LINEAR_TEST_TOKEN` GitHub secret) accept a `;`-separated pool of API tokens — one per Linear workspace. `test_token()` picks one at random per test process and pins it for the process lifetime, spreading load across workspaces (free-plan limits, trash retention). Single-token files still work unchanged. Newlines also separate; `#`-prefixed comment lines are ignored. The `cleanup-test-workspace` binary iterates every pooled workspace, not just the one drawn this run.

## Updating the schema

`schema/schema.graphql` is a vendored copy of Linear's public GraphQL schema (SDL). It's checked in for reproducible builds and reviewable diffs. To update it:

```bash
make update-schema    # fetch latest schema + regenerate SDK types
# or equivalently:
cargo run -p lineark-codegen -- --fetch
```

This fetches the schema via introspection (no API key needed — Linear's endpoint is public), writes `schema/schema.graphql`, then runs codegen to regenerate `crates/lineark-sdk/src/generated/`. Pure Rust, no external tools.

To regenerate without fetching (e.g. after editing `operations.toml` or codegen):

```bash
make codegen
```

After updating, fix any compilation errors caused by schema changes, then `make check`.

Codegen refuses an operation it can't express yet with a panic naming the operation and what to do: a non-object mutation result, or a result with nothing to select (no scalar fields), fails codegen unless the operation is in `operations.toml`'s `[exclude]` (with the reason as its value); a method name that collides with another operation's or a hand-written `Client` method needs a rename in `operations.toml`. A schema update that removes an operation removes its method: list it in the release notes.

There's a Claude Code command for the full workflow (fetch + codegen + fix breakage + lint):

```
/update-linear-schema
```

## Conventions

- **All generated code** lives in `crates/lineark-sdk/src/generated/`. Never hand-edit these files — they are overwritten by codegen.
- **Schema-first SDK.** lineark-sdk is a thin hand-written layer (transport, auth, errors, pagination, the derive) glued to code generated directly from Linear's GraphQL schema. Anything that can be derived from the schema is generated, never hand-written. Keep the hand-written layer simple and LLM-readable.
- **Codegen uses `apollo-parser`** crate to parse the schema SDL into a CST, then emits `.rs` files formatted with `prettyplease`.
- **Every root query and mutation is generated;** `operations.toml` holds only renames and `[exclude]` entries, each with a reason. Operations Linear marks `@deprecated` get `#[deprecated]`. Nested connection builders (`history_of_issue(id)`, `<field>_of_<root>`) are generated for every eligible (root lookup, connection field) pair; `operations.toml`'s `[nested]` table only renames them.
- **Auth precedence:** `--api-token` flag > `$LINEAR_API_TOKEN` env var > `~/.linear_api_token` file.
- **Output format:** auto-detect with `std::io::IsTerminal` — human tables when interactive, JSON when piped. Override with `--format human|json`.
- **Async only.** The SDK uses tokio + reqwest async. Consumers who need sync access can wrap calls with `tokio::runtime::Runtime::block_on()`.
- **Generic queries.** All query and mutation functions are generic over `T: DeserializeOwned + GraphQLFields`. Generated types have auto-generated `impl GraphQLFields` from codegen. Consumers can define custom lean types with `#[derive(GraphQLFields)]` to avoid overfetching; the derive validates their fields against `full_type` at compile time, including the type of nested fields, and rejects unknown `#[graphql(…)]` keys.
- **No full generated types in the CLI.** The CLI never selects a full generated type (e.g. `client.teams::<Team>()`); define a lean `#[derive(GraphQLFields)]` type. Exception: commands that print a whole entity may select its full type, so nothing is hidden from the user; they're on the allowlist of the `no_full_types_outside_display` guard test in `crates/lineark/tests/offline.rs`. Shared lookup types for name resolution live in `crates/lineark/src/commands/helpers.rs`.
- **Strict filters.** The CLI builds filters with `helpers::filter` (`lineark_sdk::strict::from_value`: an unknown key is an error), never `serde_json::from_value`, which drops a misspelled key and widens the filter. The `cli_filters_are_built_strictly` offline test enforces it.
- **Minimal proc macros.** The only proc macro is `#[derive(GraphQLFields)]` in `lineark-derive` — it enables consumer-defined lean types for field selection. Codegen emits plain Rust structs and `impl GraphQLFields` blocks.

## CLI discoverability

- **`lineark usage`** is the LLM entry point — a compact command reference (under 2,000 tokens). Keep it small for token efficiency. Only add flags/commands here when they're important enough that an LLM should know about them upfront.
- **`--help`** on every command/subcommand is the detailed reference. All flags, descriptions, defaults, and examples go here via clap doc comments. Commands should be fully self-discoverable via `--help`.
- Rule of thumb: `usage` = "what can I do?", `--help` = "how exactly does this work?"
- **`usage` has a byte budget enforced by `usage_stays_within_budget`** (8,000 bytes, in `crates/lineark/tests/offline.rs`). A new command gets one row, flags fold into existing rows, and details go to `--help`. Make room by shortening or merging rows, not by raising the number; if it ever must go up, justify it in the PR description.
- **Errors keep their class (exit codes).** A new error a user can hit returns a typed error (`crate::exit::not_found(..)`, or a `LinearError` kept in the chain with `?`, `.context(..)` or `exit::framed(..)`); never rebuild an SDK error as a new string (`anyhow!("{}", e)`), or its exit code is lost. The exit-code table (`crates/lineark/src/exit.rs`, shown in `--help` and `usage`) is a contract: codes never change meaning. The `not_found_errors_are_typed` guard test enforces the "not found" part.
- **Keep `usage` in sync with structural changes.** When adding or removing a command, or materially changing a flag's shape/semantics (not cosmetic tweaks, renames of hidden internals, or adding a `visible_alias`), review `crates/lineark/src/commands/usage.rs` and update it. If the "what can I do?" answer changed, `usage` must reflect it.

## PR guidelines

Every PR must pass CI before merge. Locally: `make check && make test` covers lint, doc, build, and offline tests. Online tests are on demand (targeted local runs, or the `run-online` label for the full suite); see "When to run online tests".

These run on five targets: `x86_64-unknown-linux-gnu`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-gnu`, `aarch64-unknown-linux-musl`, `aarch64-apple-darwin`.

When opening a PR, include a summary of changes and a test plan. If codegen was modified, verify with `cargo run -p lineark-codegen` that the generated output is clean (codegen runs `cargo fmt` as a post-step).

Before merging, run `/update-docs` to review and update all documentation (top-level README, CLI README, SDK README) so they reflect the current codebase. Documentation must stay in sync with code.

**Working on contributor fork branches:** When a contributor grants push access to their fork, use `git merge origin/main` (not rebase) to bring their branch up to date. Rebasing rewrites their commit history and requires force-pushing to their branch, which is inconsiderate if they're working concurrently.

## Commit style

- Use conventional commits (`feat:`, `fix:`, `chore:`, `docs:`, etc.)
- No `Co-Authored-By` lines
- No "Generated with Claude Code" footers
- Keep messages concise, focused on "why" not "what"

## Versioning

All crates use `version = "0.0.0"` in their Cargo.toml — this is intentional. It means "current dev". Actual versions are set dynamically at release time by the GitHub Actions release workflow (`.github/workflows/release.yml`), which is triggered by publishing a GitHub Release. The workflow:

1. Extracts the version from the release tag (`v1.2.3` → `1.2.3`)
2. Patches all `0.0.0` placeholders with `scripts/patch-version.sh` (workspace version + every `lineark-*` dependency's version, whatever else its line holds; fails if a placeholder survives). CI dry-runs it on every PR (job "Release version patch")
3. Publishes in dependency order: `lineark-derive` → `lineark-sdk` → `lineark`
4. Builds platform binaries and uploads them to the release

Never manually set version numbers in Cargo.toml files. To release, create a GitHub Release with a semver tag like `v0.1.0` (via the GitHub UI or `gh release create v0.1.0 --generate-notes`).

**Always check the current version before reasoning about version bumps.** The `0.0.0` placeholder in Cargo.toml is a dev sentinel, not the real version. Run `gh release list --limit 5` to see the actual most recent release, then decide the next tag. Don't assume "pre-1.0" or guess from stale context — the project has shipped past 1.0 and is subject to normal semver rules (breaking changes → major bump, new features → minor, fixes → patch). If a PR introduces a breaking change, call out in the PR description which major version the next release should be (current_major + 1).

## Issue tracking

Issue tracking for lineark development happens in GitHub Issues, not in Linear. Use `gh issue` commands to view, create, and manage issues.

## What NOT to do

- Don't hand-edit files in `crates/lineark-sdk/src/generated/` — run codegen instead
- Don't add proc macro dependencies beyond `lineark-derive`
- Don't add webhook support or an MCP server — these are out of scope
- Don't add a CLI command or flag that takes GraphQL text; the CLI never calls `Client::execute*` (guard test `cli_never_sends_raw_graphql`)
- Don't remove `~/.linear_api_token` auth support
- Don't enable the `test-hooks` feature for anything but `--test mock`: never in a release build, `binary-release` or `cargo install`. Under `--all-features` (or `--features test-hooks` without `--test mock`), `release_build_has_no_test_hooks` fails by design; use `make test`. `release.yml` refuses a binary that contains the hook

## Dependencies (key choices, don't change without good reason)

| Purpose | Crate |
|---|---|
| HTTP client | `reqwest` 0.13 (async; rustls; Mozilla roots merged from `webpki-root-certs` so static binaries work without a system CA bundle). The CLI has no reqwest dependency of its own: it uses the SDK's re-export `lineark_sdk::reqwest`, so the workspace never pulls two versions |
| Async runtime | `tokio` |
| Serialization | `serde` + `serde_json` |
| Strict deserialization: report unknown keys | `serde_ignored` (SDK: `lineark_sdk::strict`) |
| Date/time | `chrono` |
| CLI framework | `clap` (derive) |
| Table output | `tabled` |
| Terminal colors | `colored` |
| Emoji names for reaction matching | `emojis` (CLI only) |
| Derive macro | `lineark-derive` (workspace crate) |
| Schema parsing | `apollo-parser` (in codegen only) |
| Code formatting | `prettyplease` (in codegen only) |
| Compile-fail tests of the derive | `trybuild` (SDK dev-dependency) |
