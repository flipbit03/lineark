.PHONY: codegen update-schema check test test-online

# Fetch the latest Linear GraphQL schema + regenerate SDK types.
# No API key required — Linear's introspection endpoint is public.
update-schema:
	cargo run -p lineark-codegen -- --fetch

# Run codegen from the local schema (no fetch).
codegen:
	cargo run -p lineark-codegen

# Lint, doc, and build checks (no tests).
check:
	cargo fmt --check
	cargo run -q -p lineark-lint
	cargo clippy --workspace -- -D warnings
	cargo clippy -p lineark --features test-hooks --all-targets -- -D warnings
	cargo clippy -p lineark-sdk --all-features --all-targets -- -D warnings
	cargo clippy -p lineark-sdk --examples --features tracing -- -D warnings
	RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps
	cargo build --workspace
	cargo test --workspace --no-run

# Run offline tests (unit + integration). Safe, fast, no API token needed.
test:
	cargo test --workspace --lib --bins
	cargo test --workspace --test offline
	cargo test -p lineark --features test-hooks --test mock
	cargo test -p lineark-sdk --features tracing --lib

# Run online tests against the live Linear API. Requires ~/.linear_api_token_test.
# Cleans the test workspace before running to avoid stale resource conflicts.
# Runs tests serially (one thread by default, and `--test-threads=1` here too); each test reports its own result.
#
# Linear's API has a known transient failure mode on `*Create` mutations
# (returns "conflict on insert" with a UUID it just generated, with no
# matching record server-side — confirmed by `read` returning "not found").
# The per-call `run_lineark_with_retry` helper in
# `crates/lineark/tests/online.rs` retries up to 15 times with body
# mutation (~9 min worst case per call), persistent enough that a single
# unlucky test no longer needs a suite-level wrapper to compensate.
test-online:
	cargo run -p lineark-test-utils --bin cleanup-test-workspace
	cargo test --workspace --test online -- --test-threads=1
