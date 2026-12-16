//! Exit codes by error class, and the typed errors the CLI uses to keep them.
//!
//! The table is a contract: once released, a code's meaning never changes, and new
//! classes take new numbers.
//!
//! | Code | Meaning |
//! |---|---|
//! | 1 | any other error |
//! | 2 | usage error (clap) |
//! | 3 | authentication (also: no token found, unreadable token file, unknown profile) |
//! | 4 | forbidden |
//! | 5 | not found |
//! | 6 | rate limited (after retries) |
//! | 7 | invalid input |
//!
//! An error keeps its class only while its cause stays in the `anyhow` chain: wrap
//! with `.context(…)`, [`framed`] or [`not_found`], never by formatting an SDK error
//! into a new string.

use lineark_sdk::LinearError;
use std::fmt;

pub const EXIT_OTHER: i32 = 1;
#[allow(dead_code)] // clap exits with it on its own.
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_AUTH: i32 = 3;
pub const EXIT_FORBIDDEN: i32 = 4;
pub const EXIT_NOT_FOUND: i32 = 5;
pub const EXIT_RATE_LIMITED: i32 = 6;
pub const EXIT_INVALID_INPUT: i32 = 7;

/// The exit-code table, for `--help` and `usage`.
pub const EXIT_CODES_HELP: &str = "\
Exit codes:
  0  success
  1  any other error
  2  usage error
  3  authentication (no token, unreadable token file, unknown profile, token refused)
  4  forbidden
  5  not found
  6  rate limited (after retries)
  7  invalid input
A code's meaning never changes; new classes get new numbers.";

/// A Linear entity the CLI looked up doesn't exist (exit 5). The text is shown as is.
#[derive(Debug)]
pub struct NotFound(pub String);

impl fmt::Display for NotFound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotFound {}

/// An error saying a Linear entity wasn't found (exit 5).
pub fn not_found(msg: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(NotFound(msg.into()))
}

/// An error shown as `before` + the inner error + `after`, keeping the inner one (and
/// its class) in the chain.
#[derive(Debug)]
pub struct Framed {
    before: String,
    inner: anyhow::Error,
    after: String,
}

impl fmt::Display for Framed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}{}", self.before, render(&self.inner), self.after)
    }
}

impl std::error::Error for Framed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.inner.as_ref())
    }
}

/// Wrap `inner` with text before and after it, keeping its class.
pub fn framed(
    before: impl Into<String>,
    inner: impl Into<anyhow::Error>,
    after: impl Into<String>,
) -> anyhow::Error {
    anyhow::Error::new(Framed {
        before: before.into(),
        inner: inner.into(),
        after: after.into(),
    })
}

/// Whether `e`'s text already says everything about its causes, so the chain stops
/// there when rendered.
fn self_contained(e: &(dyn std::error::Error + 'static)) -> bool {
    e.is::<LinearError>() || e.is::<Framed>() || e.is::<NotFound>()
}

/// The text of `err`: each context, then its cause, joined by `: `, up to the first
/// error whose own text already holds its causes (a `LinearError` prints its whole
/// chain itself).
pub fn render(err: &anyhow::Error) -> String {
    let mut parts = Vec::new();
    for cause in err.chain() {
        parts.push(cause.to_string());
        if self_contained(cause) {
            break;
        }
    }
    parts.join(": ")
}

/// The exit code for `err`: the first `LinearError` or `NotFound` in its chain
/// decides; anything else is 1.
pub fn exit_code(err: &anyhow::Error) -> i32 {
    for cause in err.chain() {
        if cause.is::<NotFound>() {
            return EXIT_NOT_FOUND;
        }
        if let Some(e) = cause.downcast_ref::<LinearError>() {
            return linear_exit_code(e);
        }
    }
    EXIT_OTHER
}

fn linear_exit_code(e: &LinearError) -> i32 {
    match e {
        LinearError::Authentication { .. } | LinearError::AuthConfig(_) => EXIT_AUTH,
        LinearError::Forbidden { .. } => EXIT_FORBIDDEN,
        // Not found wins over invalid input: Linear sends INPUT_ERROR for both.
        _ if e.is_not_found() => EXIT_NOT_FOUND,
        LinearError::RateLimited { .. } => EXIT_RATE_LIMITED,
        LinearError::GraphQL { .. }
            if matches!(e.code(), Some("INPUT_ERROR" | "GRAPHQL_VALIDATION_FAILED")) =>
        {
            EXIT_INVALID_INPUT
        }
        _ => EXIT_OTHER,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[test]
    fn not_found_deep_in_a_chain_is_5() {
        let err = Err::<(), _>(not_found("Team 'X' not found"))
            .context("resolving the team")
            .unwrap_err();
        assert_eq!(exit_code(&err), EXIT_NOT_FOUND);
        assert_eq!(render(&err), "resolving the team: Team 'X' not found");
    }

    #[test]
    fn plain_anyhow_is_1() {
        assert_eq!(exit_code(&anyhow::anyhow!("boom")), EXIT_OTHER);
    }

    #[test]
    fn linear_classes() {
        let auth = anyhow::Error::from(LinearError::AuthConfig("no token".into()));
        assert_eq!(exit_code(&auth), EXIT_AUTH);
        let framed_auth = framed("before ", auth, " after");
        assert_eq!(exit_code(&framed_auth), EXIT_AUTH);
        assert_eq!(
            render(&framed_auth),
            "before Auth configuration error: no token after"
        );
    }
}
