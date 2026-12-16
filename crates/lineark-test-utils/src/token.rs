//! Test API token loading with optional multi-workspace pooling.
//!
//! `~/.linear_api_token_test` (and the `LINEAR_TEST_TOKEN` GitHub secret)
//! holds one or more Linear API tokens, separated by `;` (any whitespace
//! around separators is trimmed; an empty trailing token is ignored, so a
//! trailing `;` is harmless). One token per line is also accepted, which
//! makes a single-token file (the original format) work unchanged.
//!
//! When multiple tokens are present, [`test_token`] picks one at random
//! per test process and returns the same one for the lifetime of that
//! process (resources created by one test reference the same workspace
//! the next test runs against). Across many test runs the load is
//! distributed roughly uniformly, which spreads pressure on Linear's
//! free-plan resource limits and trash-retention quirks across N
//! workspaces instead of hammering one.

use std::sync::OnceLock;

const TOKEN_FILE: &str = ".linear_api_token_test";

fn token_path() -> Option<std::path::PathBuf> {
    home::home_dir().map(|h| h.join(TOKEN_FILE))
}

/// Returns `Some(reason)` if the test token file is missing, `None` if present.
/// Used with `test_with::runtime_ignore_if` to skip online tests gracefully.
pub fn no_online_test_token() -> Option<String> {
    let path = token_path()?;
    if path.exists() {
        None
    } else {
        Some(format!("~/{TOKEN_FILE} not found"))
    }
}

/// Read the test API token from `~/.linear_api_token_test`. When the file
/// holds multiple `;`-separated tokens, picks one at random per process.
/// The choice is cached so every test in the same process uses the same
/// workspace.
pub fn test_token() -> String {
    static CHOSEN: OnceLock<String> = OnceLock::new();
    CHOSEN.get_or_init(load_and_pick).clone()
}

/// Read all tokens from `~/.linear_api_token_test`. Used by housekeeping
/// jobs (e.g. the `cleanup-test-workspace` binary) that need to operate
/// on every pooled workspace, not just the random one this process drew.
pub fn all_test_tokens() -> Vec<String> {
    let path = token_path().expect("could not determine home directory");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()));
    let tokens: Vec<String> = parse_tokens(&raw).into_iter().map(String::from).collect();
    assert!(
        !tokens.is_empty(),
        "no API tokens found in {} — file should contain one or more `;`-separated tokens",
        path.display()
    );
    tokens
}

fn load_and_pick() -> String {
    let path = token_path().expect("could not determine home directory");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()));
    let tokens = parse_tokens(&raw);
    assert!(
        !tokens.is_empty(),
        "no API tokens found in {} — file should contain one or more `;`-separated tokens",
        path.display()
    );
    let idx = pseudo_random_index(tokens.len());
    let chosen = tokens[idx].to_string();
    eprintln!(
        "test_token: using workspace {}/{} (token ending …{})",
        idx + 1,
        tokens.len(),
        // Last 6 chars of the chosen token — enough to identify which
        // workspace was picked when triaging a failure, without dumping
        // the whole secret.
        chosen.get(chosen.len().saturating_sub(6)..).unwrap_or("?")
    );
    chosen
}

/// Parse a `;`- and/or newline-separated list of API tokens. Whitespace and
/// blank entries are dropped; lines whose first non-whitespace character is
/// `#` are treated as comments and dropped *before* `;`-splitting (so a
/// `;` inside a comment line doesn't accidentally produce fake tokens).
/// A trailing `;` produces an empty entry which is dropped.
fn parse_tokens(raw: &str) -> Vec<&str> {
    raw.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(|line| line.split(';'))
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect()
}

/// Cheap, dependency-free per-process pseudo-random index. Doesn't need to
/// be cryptographically random — just needs to vary across test processes
/// so different runs hit different tokens. Uses the process ID XORed with
/// the current nanosecond.
fn pseudo_random_index(len: usize) -> usize {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let pid = std::process::id() as u64;
    ((nanos ^ pid).wrapping_mul(6364136223846793005)) as usize % len
}

// ── OAuth app credentials (client credentials grant) ────────────────────────

const APP_CREDENTIALS_FILE: &str = ".linear_app_credentials_test";

/// Returns `Some(reason)` if `~/.linear_app_credentials_test` is missing, `None` if
/// present. Used with `test_with::runtime_ignore_if` to skip the OAuth app tests.
pub fn no_online_test_app_credentials() -> Option<String> {
    match home::home_dir() {
        Some(home) => no_app_credentials_in(&home),
        None => Some("no home directory".to_string()),
    }
}

/// [`no_online_test_app_credentials`] for a given home directory.
pub fn no_app_credentials_in(home: &std::path::Path) -> Option<String> {
    if home.join(APP_CREDENTIALS_FILE).exists() {
        None
    } else {
        Some(format!("~/{APP_CREDENTIALS_FILE} not found"))
    }
}

/// The test OAuth app's `(client_id, client_secret)` from
/// `~/.linear_app_credentials_test` (`client_id:client_secret` entries, separated by
/// `;` or newlines, `#` comment lines ignored). With several entries (one per
/// workspace), one is picked at random per process.
pub fn test_app_credentials() -> (String, String) {
    static CHOSEN: OnceLock<(String, String)> = OnceLock::new();
    CHOSEN
        .get_or_init(|| {
            let home = home::home_dir().expect("could not determine home directory");
            let path = home.join(APP_CREDENTIALS_FILE);
            let raw = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()));
            let entries =
                parse_app_credentials(&raw).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(
                !entries.is_empty(),
                "no app credentials in {}",
                path.display()
            );
            entries[pseudo_random_index(entries.len())].clone()
        })
        .clone()
}

/// Parse `client_id:client_secret` entries separated by `;` or newlines, skipping
/// blank and `#` comment lines. An entry without `:` is an error naming its line.
pub fn parse_app_credentials(raw: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for (n, line) in raw.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        for entry in line.split(';').map(str::trim).filter(|e| !e.is_empty()) {
            let (id, secret) = entry.split_once(':').ok_or_else(|| {
                format!(
                    "line {}: expected client_id:client_secret, got an entry without ':'",
                    n + 1
                )
            })?;
            let (id, secret) = (id.trim(), secret.trim());
            if id.is_empty() || secret.is_empty() {
                return Err(format!("line {}: empty client_id or client_secret", n + 1));
            }
            out.push((id.to_string(), secret.to_string()));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_app_credentials_without_file() {
        let dir = std::env::temp_dir().join(format!("lineark-appcreds-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let reason = no_app_credentials_in(&dir).expect("missing file");
        assert!(reason.contains(".linear_app_credentials_test"), "{reason}");
        std::fs::write(dir.join(".linear_app_credentials_test"), "id:secret").unwrap();
        assert_eq!(no_app_credentials_in(&dir), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parse_app_credentials_formats() {
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            parse_app_credentials("id1:s1;id2:s2").unwrap(),
            vec![pair("id1", "s1"), pair("id2", "s2")]
        );
        assert_eq!(
            parse_app_credentials("# test app\nid1:s1\n\nid2:s2;\n").unwrap(),
            vec![pair("id1", "s1"), pair("id2", "s2")]
        );
        let err = parse_app_credentials("id1:s1\nbroken").unwrap_err();
        assert!(err.contains("line 2"), "{err}");
    }

    #[test]
    fn parse_single_token() {
        assert_eq!(parse_tokens("lin_api_one"), vec!["lin_api_one"]);
        assert_eq!(parse_tokens("lin_api_one\n"), vec!["lin_api_one"]);
        assert_eq!(parse_tokens("  lin_api_one  "), vec!["lin_api_one"]);
    }

    #[test]
    fn parse_multi_token_semicolon() {
        assert_eq!(
            parse_tokens("lin_api_one;lin_api_two;lin_api_three"),
            vec!["lin_api_one", "lin_api_two", "lin_api_three"]
        );
    }

    #[test]
    fn trailing_semicolon_is_harmless() {
        assert_eq!(
            parse_tokens("lin_api_one;"),
            vec!["lin_api_one"],
            "single token with trailing ; should parse as one"
        );
        assert_eq!(
            parse_tokens("lin_api_one;lin_api_two;"),
            vec!["lin_api_one", "lin_api_two"]
        );
    }

    #[test]
    fn newlines_also_separate() {
        assert_eq!(
            parse_tokens("lin_api_one\nlin_api_two"),
            vec!["lin_api_one", "lin_api_two"]
        );
    }

    #[test]
    fn comments_and_blanks_are_ignored() {
        let raw = "# workspace A\nlin_api_one;\n\n# workspace B\nlin_api_two\n";
        assert_eq!(parse_tokens(raw), vec!["lin_api_one", "lin_api_two"]);
    }

    #[test]
    fn empty_input_yields_empty() {
        assert!(parse_tokens("").is_empty());
        assert!(parse_tokens(";;;").is_empty());
        assert!(parse_tokens("# only comments\n").is_empty());
    }

    #[test]
    fn pseudo_random_index_in_range() {
        for len in 1..10 {
            let idx = pseudo_random_index(len);
            assert!(idx < len, "idx={idx} out of range for len={len}");
        }
    }
}
