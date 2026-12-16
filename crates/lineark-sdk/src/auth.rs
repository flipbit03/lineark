//! Authentication: token resolution and token providers.
//!
//! A [`Client`](crate::Client) asks its [`TokenProvider`] for a [`Credential`] before
//! every request. [`StaticToken`] holds a fixed one (an API key, or an OAuth token
//! minted elsewhere); a provider that can renew its token (e.g. OAuth client
//! credentials) implements [`TokenProvider::refused`], and the client then retries a
//! refused request once with the renewed credential.
//!
//! Token resolution supports three sources (in precedence order): explicit token,
//! the `LINEAR_API_TOKEN` environment variable, and a token file at any path.

use crate::error::LinearError;
use std::fmt;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

/// A boxed, `Send` future, also at the crate root as `lineark_sdk::BoxFuture`.
///
/// [`TokenProvider::credential`] returns one (`async fn` in a trait isn't
/// object-safe, and the client stores `Arc<dyn TokenProvider>`), and so does a
/// connection builder's `.all(cap)`. A generated request's futures are boxed
/// (`.send()` and `.await` give a [`RequestFuture`](crate::RequestFuture)), and its
/// builder boxes its input-object arguments, so awaiting a generated query or
/// mutation adds only a pointer-sized future to the caller's async state, however
/// deep the call chain.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Where a [`Client`](crate::Client) gets the credential for each request.
///
/// Called before every request, from every clone of the client (they share the
/// provider): implementations cache and renew internally.
///
/// `Client`'s `Debug` output includes the provider's: keep tokens in [`Credential`]s
/// (whose `Debug` hides the secret) or write `Debug` by hand.
pub trait TokenProvider: Send + Sync + fmt::Debug + 'static {
    /// The credential for the next request.
    fn credential(&self) -> BoxFuture<'_, Result<Credential, LinearError>>;

    /// Linear refused `rejected` (an authentication error). Return `true` when a later
    /// [`credential`](Self::credential) call may return a different credential; the
    /// client then retries the request once. Called with the credential that was sent,
    /// so a provider can tell a stale report (it already renewed) from a fresh one.
    /// Default: `false` (nothing to renew).
    fn refused(&self, rejected: &Credential) -> bool {
        let _ = rejected;
        false
    }
}

/// How a credential goes in the `Authorization` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthScheme {
    /// `Authorization: <key>`: a Linear API key (sent byte for byte).
    ApiKey,
    /// `Authorization: Bearer <token>`: an OAuth access token.
    Bearer,
}

/// A secret and how to send it. Its `Debug` output never shows the secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    secret: String,
    scheme: AuthScheme,
}

impl Credential {
    /// An API key: `Authorization: <secret>`, byte for byte.
    pub fn api_key(secret: impl Into<String>) -> Self {
        Self {
            secret: secret.into(),
            scheme: AuthScheme::ApiKey,
        }
    }

    /// An OAuth access token: `Authorization: Bearer <secret>` (pass the token alone,
    /// without a `Bearer ` prefix).
    pub fn bearer(secret: impl Into<String>) -> Self {
        Self {
            secret: secret.into(),
            scheme: AuthScheme::Bearer,
        }
    }

    /// How it's sent.
    pub fn scheme(&self) -> AuthScheme {
        self.scheme
    }

    /// The secret itself (e.g. to revoke it).
    pub fn secret(&self) -> &str {
        &self.secret
    }

    /// The `Authorization` header value.
    pub(crate) fn header_value(&self) -> String {
        match self.scheme {
            AuthScheme::ApiKey => self.secret.clone(),
            AuthScheme::Bearer => format!("Bearer {}", self.secret),
        }
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("scheme", &self.scheme)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// A fixed credential: never renewed ([`TokenProvider::refused`] is `false`).
#[derive(Debug, Clone)]
pub struct StaticToken(Credential);

impl StaticToken {
    /// A provider that always returns `credential`.
    pub fn new(credential: Credential) -> Self {
        Self(credential)
    }
}

impl TokenProvider for StaticToken {
    fn credential(&self) -> BoxFuture<'_, Result<Credential, LinearError>> {
        let credential = self.0.clone();
        Box::pin(async move { Ok(credential) })
    }
}

/// Resolve a Linear API token from a file at the given path.
pub fn token_from_file(path: &Path) -> Result<String, LinearError> {
    let content = std::fs::read_to_string(path).map_err(|e| {
        LinearError::AuthConfig(format!(
            "Could not read token file {}: {}",
            path.display(),
            e
        ))
    })?;
    let token = content.trim().to_string();
    if token.is_empty() {
        return Err(LinearError::AuthConfig(format!(
            "Token file {} is empty",
            path.display()
        )));
    }
    Ok(token)
}

/// Resolve a Linear API token from the environment variable `LINEAR_API_TOKEN`.
pub fn token_from_env() -> Result<String, LinearError> {
    match std::env::var("LINEAR_API_TOKEN") {
        Ok(val) if !val.trim().is_empty() => Ok(val.trim().to_string()),
        _ => Err(LinearError::AuthConfig(
            "LINEAR_API_TOKEN environment variable not set".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_header_values() {
        assert_eq!(Credential::api_key("k").header_value(), "k");
        assert_eq!(Credential::bearer("t").header_value(), "Bearer t");
        assert_eq!(
            Credential::api_key("Bearer xyz").header_value(),
            "Bearer xyz"
        );
        assert_eq!(Credential::bearer("t").scheme(), AuthScheme::Bearer);
        assert_eq!(Credential::bearer("t").secret(), "t");
    }

    #[test]
    fn credential_debug_hides_secret() {
        let debug = format!("{:?}", Credential::bearer("secret-xyz"));
        assert!(!debug.contains("secret-xyz"), "{debug}");
        assert!(debug.contains("Bearer"), "{debug}");
        let debug = format!("{:?}", StaticToken::new(Credential::api_key("secret-xyz")));
        assert!(!debug.contains("secret-xyz"), "{debug}");
    }

    #[tokio::test]
    async fn static_token_never_renews() {
        let t = StaticToken::new(Credential::api_key("k"));
        let c = t.credential().await.unwrap();
        assert_eq!(c, Credential::api_key("k"));
        assert!(!t.refused(&c));
    }
    use std::sync::Mutex;

    /// Guards all tests that manipulate the `LINEAR_API_TOKEN` env var.
    /// Tests run in parallel by default — without this, one test's `remove_var`
    /// races with another test's `set_var`, causing spurious failures.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Run a closure with `LINEAR_API_TOKEN` set to `value`, restoring the
    /// original value (or removing it) when done — even on panic.
    fn with_env_token<F: FnOnce()>(value: Option<&str>, f: F) {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let original = std::env::var("LINEAR_API_TOKEN").ok();
        match value {
            Some(v) => std::env::set_var("LINEAR_API_TOKEN", v),
            None => std::env::remove_var("LINEAR_API_TOKEN"),
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        match &original {
            Some(v) => std::env::set_var("LINEAR_API_TOKEN", v),
            None => std::env::remove_var("LINEAR_API_TOKEN"),
        }
        if let Err(e) = result {
            std::panic::resume_unwind(e);
        }
    }

    #[test]
    fn token_from_env_success() {
        with_env_token(Some("test-token-12345"), || {
            assert_eq!(token_from_env().unwrap(), "test-token-12345");
        });
    }

    #[test]
    fn token_from_env_missing() {
        with_env_token(None, || {
            let result = token_from_env();
            assert!(result.is_err());
            assert!(result.unwrap_err().to_string().contains("LINEAR_API_TOKEN"));
        });
    }

    #[test]
    fn token_from_env_empty_string_is_treated_as_absent() {
        with_env_token(Some(""), || {
            assert!(token_from_env().is_err());
        });
    }

    #[test]
    fn token_from_env_whitespace_only_is_treated_as_absent() {
        with_env_token(Some("   "), || {
            assert!(token_from_env().is_err());
        });
    }

    #[test]
    fn token_from_env_trims_whitespace() {
        with_env_token(Some("  my-token  "), || {
            assert_eq!(token_from_env().unwrap(), "my-token");
        });
    }

    #[test]
    fn token_from_file_reads_and_trims() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".linear_api_token");
        std::fs::write(&path, "  my-token-123  \n").unwrap();
        assert_eq!(token_from_file(&path).unwrap(), "my-token-123");
    }

    #[test]
    fn token_from_file_missing_file() {
        let path = std::path::PathBuf::from("/tmp/nonexistent_token_file_xyz");
        let err = token_from_file(&path).unwrap_err();
        assert!(err.to_string().contains("nonexistent_token_file_xyz"));
    }

    #[test]
    fn token_from_file_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".linear_api_token");
        std::fs::write(&path, "  \n").unwrap();
        let err = token_from_file(&path).unwrap_err();
        assert!(err.to_string().contains("empty"));
    }
}
