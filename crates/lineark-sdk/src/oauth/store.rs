//! Keeping the OAuth app token across restarts.
//!
//! A [`ClientCredentials`](super::ClientCredentials) given a [`TokenStore`]
//! ([`with_store`](super::ClientCredentials::with_store)) loads its token from the
//! store at the first `credential()` call and saves every token it gets, so a
//! restarting service reuses its still-valid token instead of minting one per start.
//! [`FileTokenStore`] keeps it in a file; implement the trait for anything else (a
//! database row, a secrets manager).
//!
//! A store failing never fails a request: a load error counts as "no token", a save
//! error leaves the token in memory, both are reported with a `WARN` event (feature
//! `tracing`) and retried at the next fetch.

use crate::auth::BoxFuture;
use crate::error::LinearError;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

/// The format version [`StoredToken::version`] this crate writes and reads.
pub const STORED_TOKEN_VERSION: u32 = 1;

/// Where a [`ClientCredentials`](super::ClientCredentials) keeps its token. A store
/// holds one token: one store per provider.
///
/// Several instances of one app may share a store (a database row, a file): an
/// instance that starts after another loads its token, so they share it. When one
/// renews it, the replaced token is revoked, and each other instance pays one refused
/// request (it renews and retries at once). Calls time out after 10 s.
///
/// A sketch over a database table:
///
/// ```ignore
/// // create table linear_token (id int primary key, json text not null)
/// #[derive(Debug)]
/// struct DbStore(sqlx::PgPool);
///
/// impl TokenStore for DbStore {
///     fn load(&self) -> BoxFuture<'_, Result<Option<StoredToken>, LinearError>> {
///         Box::pin(async move {
///             let row: Option<(String,)> = sqlx::query_as("select json from linear_token where id = 1")
///                 .fetch_optional(&self.0).await.map_err(|e| LinearError::Internal(e.to_string()))?;
///             Ok(row.and_then(|(json,)| serde_json::from_str(&json).ok()))
///         })
///     }
///     fn save(&self, token: &StoredToken) -> BoxFuture<'_, Result<(), LinearError>> {
///         let json = serde_json::to_string(token).unwrap();
///         Box::pin(async move {
///             sqlx::query("insert into linear_token values (1, $1) on conflict (id) do update set json = $1")
///                 .bind(json).execute(&self.0).await.map_err(|e| LinearError::Internal(e.to_string()))?;
///             Ok(())
///         })
///     }
///     fn clear(&self) -> BoxFuture<'_, Result<(), LinearError>> {
///         Box::pin(async move {
///             sqlx::query("delete from linear_token where id = 1").execute(&self.0).await
///                 .map_err(|e| LinearError::Internal(e.to_string()))?;
///             Ok(())
///         })
///     }
/// }
/// ```
pub trait TokenStore: Send + Sync + fmt::Debug + 'static {
    /// The stored token, or `None`.
    fn load(&self) -> BoxFuture<'_, Result<Option<StoredToken>, LinearError>>;
    /// Replace the stored token.
    fn save(&self, token: &StoredToken) -> BoxFuture<'_, Result<(), LinearError>>;
    /// Remove the stored token.
    fn clear(&self) -> BoxFuture<'_, Result<(), LinearError>>;
}

/// A token as stored: wall-clock times (Unix seconds), since a monotonic clock
/// means nothing in another process. Never holds the client secret. Its `Debug`
/// output hides the token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct StoredToken {
    /// The format version ([`STORED_TOKEN_VERSION`]); an unknown one is ignored.
    pub version: u32,
    /// The app it belongs to: a provider ignores another app's token.
    pub client_id: String,
    /// The access token itself (a live credential).
    pub access_token: String,
    /// When it expires (Unix seconds).
    pub expires_at: u64,
    /// When it was issued (Unix seconds), to place the renewal window; 0 when unknown.
    #[serde(default)]
    pub issued_at: u64,
    /// The scopes Linear granted.
    pub scopes: Vec<String>,
}

impl StoredToken {
    /// A token to store (current format version).
    pub fn new(
        client_id: impl Into<String>,
        access_token: impl Into<String>,
        issued_at: u64,
        expires_at: u64,
        scopes: Vec<String>,
    ) -> Self {
        Self {
            version: STORED_TOKEN_VERSION,
            client_id: client_id.into(),
            access_token: access_token.into(),
            expires_at,
            issued_at,
            scopes,
        }
    }
}

impl fmt::Debug for StoredToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredToken")
            .field("version", &self.version)
            .field("client_id", &self.client_id)
            .field("access_token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("issued_at", &self.issued_at)
            .field("scopes", &self.scopes)
            .finish()
    }
}

/// A [`TokenStore`] in a JSON file.
///
/// - Writes are atomic (a temp file in the same directory, `fsync`, rename), so a
///   crash mid-write never leaves a truncated file.
/// - On Unix the file is created with mode `0600`, and a file readable by group or
///   others is refused (like `ssh` with private keys). No permission check elsewhere.
/// - A missing file is "no token"; a file that isn't a valid token (or has an unknown
///   version) is ignored with a warning and overwritten at the next save.
/// - The parent directory must exist.
///
/// The file holds a live token: don't commit it or bake it into an image.
#[derive(Debug, Clone)]
pub struct FileTokenStore {
    path: PathBuf,
}

impl FileTokenStore {
    /// A store at `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The file's path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn io_error(path: &Path, what: &str, e: std::io::Error) -> LinearError {
    LinearError::Internal(format!("Could not {what} {}: {e}", path.display()))
}

fn load_file(path: &Path) -> Result<Option<StoredToken>, LinearError> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(path, "read", e)),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(LinearError::AuthConfig(format!(
                "{} is accessible by other users; chmod 600 it",
                path.display()
            )));
        }
    }
    #[cfg(not(unix))]
    let _ = meta;
    let raw = std::fs::read_to_string(path).map_err(|e| io_error(path, "read", e))?;
    match serde_json::from_str::<StoredToken>(&raw) {
        Ok(t) if t.version == STORED_TOKEN_VERSION => Ok(Some(t)),
        Ok(t) => {
            crate::telemetry::warn(
                "ignoring the stored OAuth token",
                &LinearError::AuthConfig(format!(
                    "{}: unknown version {}",
                    path.display(),
                    t.version
                )),
            );
            Ok(None)
        }
        Err(e) => {
            crate::telemetry::warn(
                "ignoring the stored OAuth token",
                &LinearError::AuthConfig(format!("{}: not a stored token: {e}", path.display())),
            );
            Ok(None)
        }
    }
}

fn save_file(path: &Path, token: &StoredToken) -> Result<(), LinearError> {
    use std::io::Write;
    let json = serde_json::to_string_pretty(token)
        .map_err(|e| LinearError::Internal(format!("Could not encode the token: {e}")))?;
    // A fresh name per save (two providers in one process may save at once), created
    // exclusively: an existing file or symlink planted there is never written through.
    static SAVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SAVES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(format!(".tmp-{}-{n}", std::process::id()));
    let tmp = PathBuf::from(tmp_name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&tmp)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(io_error(path, "write", e));
    }
    Ok(())
}

fn clear_file(path: &Path) -> Result<(), LinearError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_error(path, "remove", e)),
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, LinearError> + Send + 'static,
) -> Result<T, LinearError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| LinearError::Internal(format!("token store task failed: {e}")))?
}

impl TokenStore for FileTokenStore {
    fn load(&self) -> BoxFuture<'_, Result<Option<StoredToken>, LinearError>> {
        let path = self.path.clone();
        Box::pin(blocking(move || load_file(&path)))
    }

    fn save(&self, token: &StoredToken) -> BoxFuture<'_, Result<(), LinearError>> {
        let path = self.path.clone();
        let token = token.clone();
        Box::pin(blocking(move || save_file(&path, &token)))
    }

    fn clear(&self) -> BoxFuture<'_, Result<(), LinearError>> {
        let path = self.path.clone();
        Box::pin(blocking(move || clear_file(&path)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> StoredToken {
        StoredToken::new(
            "client",
            "lin_oauth_SECRET",
            1_700_000_000,
            1_702_592_000,
            vec!["read".into(), "write".into()],
        )
    }

    #[tokio::test]
    async fn file_store_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileTokenStore::new(dir.path().join("t.json"));
        store.save(&token()).await.unwrap();
        assert_eq!(store.load().await.unwrap(), Some(token()));
        store.clear().await.unwrap();
        assert_eq!(store.load().await.unwrap(), None);
        // Clearing twice is fine.
        store.clear().await.unwrap();
    }

    #[tokio::test]
    async fn file_store_missing_file_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileTokenStore::new(dir.path().join("missing.json"));
        assert_eq!(store.load().await.unwrap(), None);
    }

    fn write_private(path: &Path, content: &str) {
        std::fs::write(path, content).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    #[tokio::test]
    async fn file_store_garbage_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        write_private(&path, "not json");
        let store = FileTokenStore::new(&path);
        assert_eq!(store.load().await.unwrap(), None);
        store.save(&token()).await.unwrap();
        assert_eq!(store.load().await.unwrap(), Some(token()));
    }

    #[tokio::test]
    async fn file_store_unknown_version_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        let mut t = token();
        t.version = 99;
        write_private(&path, &serde_json::to_string(&t).unwrap());
        assert_eq!(FileTokenStore::new(&path).load().await.unwrap(), None);
    }

    #[tokio::test]
    async fn file_store_without_issued_at_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        write_private(
            &path,
            r#"{"version":1,"client_id":"c","access_token":"a","expires_at":5,"scopes":["read"]}"#,
        );
        let t = FileTokenStore::new(&path).load().await.unwrap().unwrap();
        assert_eq!(t.issued_at, 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn file_store_creates_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        FileTokenStore::new(&path).save(&token()).await.unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn file_store_refuses_world_readable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        let store = FileTokenStore::new(&path);
        store.save(&token()).await.unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let err = store.load().await.unwrap_err();
        assert!(matches!(err, LinearError::AuthConfig(_)), "{err:?}");
        assert!(err.to_string().contains("t.json"), "{err}");
    }

    #[tokio::test]
    async fn file_store_write_is_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileTokenStore::new(dir.path().join("t.json"));
        store.save(&token()).await.unwrap();
        store.save(&token()).await.unwrap();
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["t.json".to_string()]);
    }

    #[test]
    fn stored_token_debug_hides_secret() {
        let debug = format!("{:?}", token());
        assert!(!debug.contains("lin_oauth_SECRET"), "{debug}");
        assert!(debug.contains("client"), "{debug}");
    }
}
