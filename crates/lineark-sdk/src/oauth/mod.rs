//! Acting as a Linear OAuth app: the client credentials grant.
//!
//! [`ClientCredentials`] is a [`TokenProvider`] that fetches app-actor tokens from
//! Linear's token endpoint, renews them at 90% of their lifetime (revoking the one it
//! replaced), and renews early when Linear refuses one. Optional scopes that Linear may
//! refuse go first, with narrower fallbacks ([`ClientCredentials::or_scopes`]).
//!
//! ```no_run
//! # async fn example() -> Result<(), lineark_sdk::LinearError> {
//! use lineark_sdk::{Client, ClientCredentials};
//! use std::sync::Arc;
//!
//! let auth = Arc::new(
//!     ClientCredentials::new("client-id", "client-secret", ["read", "write", "app:mentionable"])
//!         .or_scopes(["read", "write"]),
//! );
//! let client = Client::from_token_provider(auth.clone())?.with_max_retries(3);
//! // … the service runs for months; tokens renew on their own …
//! auth.revoke().await?; // at shutdown
//! # Ok(())
//! # }
//! ```

pub mod store;

pub use store::{FileTokenStore, StoredToken, TokenStore};

use crate::auth::{BoxFuture, Credential, TokenProvider};
use crate::endpoints::Endpoints;
use crate::error::LinearError;
use std::fmt;
use std::time::{Duration, Instant, SystemTime};

/// A token without `expires_in` is taken to last this long (Linear's shortest
/// documented lifetime).
const DEFAULT_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
/// After a failed renewal (while the old token is still valid), wait this long
/// before trying again; a token fetched less than this long ago isn't renewed on a
/// refusal either.
const COOL_DOWN: Duration = Duration::from_secs(60);
/// Longest wait for a token store call: a hung store must not block requests.
const STORE_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest error body kept from the token endpoint.
const MAX_ERROR_TEXT: usize = 500;

/// OAuth client credentials: fetches, caches, renews and revokes app-actor tokens.
/// See the [module docs](self).
pub struct ClientCredentials {
    client_id: String,
    client_secret: String,
    scope_sets: Vec<Vec<String>>,
    endpoints: Endpoints,
    http: Option<reqwest::Client>,
    /// The `User-Agent` of the token and revoke requests.
    user_agent: reqwest::header::HeaderValue,
    /// Where the token is kept across restarts ([`ClientCredentials::with_store`]).
    store: Option<std::sync::Arc<dyn TokenStore>>,
    /// The default HTTP client, built once.
    default_http: std::sync::OnceLock<reqwest::Client>,
    state: std::sync::Mutex<State>,
    /// Serializes fetches: concurrent callers wait for one fetch and read its result.
    fetch_lock: tokio::sync::Mutex<()>,
    /// Tests only: added to the clock, to move past expiry without sleeping.
    #[cfg(test)]
    skew: std::sync::Mutex<Duration>,
}

#[derive(Default)]
struct State {
    cached: Option<Cached>,
    /// After a failed renewal, no new attempt before this.
    next_attempt: Option<Instant>,
    /// Counts finished fetches; with `last_failure`, callers that waited for a fetch
    /// that failed get its error instead of fetching again one after another.
    fetches: u64,
    /// The store was read (successfully) once.
    loaded: bool,
    last_failure: Option<(u64, Failure)>,
}

/// A failed fetch, kept to hand to the callers that were waiting for it
/// (`LinearError` isn't `Clone`).
#[derive(Clone)]
struct Failure {
    class: FailureClass,
    message: String,
}

#[derive(Clone)]
enum FailureClass {
    AuthConfig,
    RateLimited(Option<f64>, u16),
    Http(u16),
    Other,
}

impl Failure {
    fn of(err: &LinearError) -> Self {
        let class = match err {
            LinearError::AuthConfig(_) => FailureClass::AuthConfig,
            LinearError::RateLimited {
                retry_after,
                status,
                ..
            } => FailureClass::RateLimited(*retry_after, *status),
            LinearError::HttpError { status, .. } => FailureClass::Http(*status),
            _ => FailureClass::Other,
        };
        let message = match err {
            LinearError::AuthConfig(m) => m.clone(),
            LinearError::RateLimited { message, .. } => message.clone(),
            LinearError::HttpError { body, .. } => body.clone(),
            other => other.to_string(),
        };
        Self { class, message }
    }

    fn to_error(&self) -> LinearError {
        let message = self.message.clone();
        match self.class {
            FailureClass::AuthConfig => LinearError::AuthConfig(message),
            FailureClass::RateLimited(retry_after, status) => LinearError::RateLimited {
                retry_after,
                message,
                errors: Vec::new(),
                status,
                info: None,
            },
            FailureClass::Http(status) => LinearError::HttpError {
                status,
                body: message,
            },
            FailureClass::Other => {
                LinearError::Internal(format!("Fetching the OAuth token failed: {message}"))
            }
        }
    }
}

#[derive(Clone)]
struct Cached {
    credential: Credential,
    fetched_at: Instant,
    renew_at: Instant,
    expires_at: Instant,
    expires_at_wall: SystemTime,
    issued_at_wall: SystemTime,
    scopes: Vec<String>,
    /// Linear refused it: fetch a new one on the next call.
    stale: bool,
    /// Loaded from the store: its age is uncertain, so a refusal always renews it.
    from_store: bool,
}

#[derive(serde::Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: Option<u64>,
    scope: Option<String>,
}

#[derive(serde::Deserialize)]
struct TokenError {
    error: String,
    error_description: Option<String>,
}

impl ClientCredentials {
    /// A provider for the app `client_id`/`client_secret`, asking for `scopes`
    /// (comma-joined in the request). Enable "Client credentials" in the app's
    /// settings in Linear first.
    pub fn new(
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
        scopes: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            scope_sets: vec![scopes.into_iter().map(Into::into).collect()],
            endpoints: Endpoints::linear(),
            http: None,
            store: None,
            user_agent: crate::client::default_user_agent(),
            default_http: Default::default(),
            state: Default::default(),
            fetch_lock: tokio::sync::Mutex::new(()),
            #[cfg(test)]
            skew: Default::default(),
        }
    }

    /// A narrower scope set to try when Linear refuses the previous ones (HTTP 400 or
    /// 403 from the token endpoint), in order. Every renewal starts again at the first
    /// set: wider scopes an admin allows later are picked up without a restart, and
    /// several instances of one app converge on the same scopes (Linear replaces an
    /// app's tokens when it asks for *different* scopes).
    pub fn or_scopes(mut self, scopes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.scope_sets
            .push(scopes.into_iter().map(Into::into).collect());
        self
    }

    /// Talk to these endpoints (default [`Endpoints::linear`]); the token and revoke
    /// URLs come from [`Endpoints::oauth_token`] and [`Endpoints::oauth_revoke`].
    pub fn with_endpoints(mut self, endpoints: Endpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    /// Keep the token in `store` across restarts: it's loaded at the first
    /// [`credential`](TokenProvider::credential) call (and used when it belongs to this
    /// client id, hasn't expired, and covers one of the configured scope sets), and
    /// every new token is saved, before the one it replaces is revoked. [`revoke`]
    /// clears it (when a token is cached). A failing or hung store (calls time out
    /// after 10 s) never fails a request; see [`store`].
    ///
    /// [`revoke`]: Self::revoke
    pub fn with_store(mut self, store: std::sync::Arc<dyn TokenStore>) -> Self {
        self.store = Some(store);
        self
    }

    /// Name your product in the `User-Agent` of the token and revoke requests, like
    /// [`Client::with_user_agent`](crate::Client::with_user_agent).
    pub fn with_user_agent(mut self, product: &str) -> Result<Self, LinearError> {
        self.user_agent = crate::client::product_user_agent(product)?;
        Ok(self)
    }

    /// Use this HTTP client (like [`Client::with_http_client`](crate::Client::with_http_client)).
    pub fn with_http_client(mut self, http: reqwest::Client) -> Self {
        self.http = Some(http);
        self
    }

    /// The scopes Linear granted with the current token.
    pub fn granted_scopes(&self) -> Option<Vec<String>> {
        self.lock().cached.as_ref().map(|c| c.scopes.clone())
    }

    /// When the current token expires, for monitoring. `None` before the first fetch.
    pub fn expires_at(&self) -> Option<SystemTime> {
        self.lock().cached.as_ref().map(|c| c.expires_at_wall)
    }

    /// Revoke the current token (e.g. at shutdown) and forget it; a later
    /// [`credential`](TokenProvider::credential) fetches a new one. `Ok` when there is
    /// none, or Linear says it's already revoked.
    pub async fn revoke(&self) -> Result<(), LinearError> {
        let _fetching = self.fetch_lock.lock().await;
        let cached = self.lock().cached.clone();
        let Some(c) = cached else { return Ok(()) };
        // Forget it only once Linear confirms: on an error the caller can try again.
        self.revoke_token(&c.credential).await?;
        {
            let mut st = self.lock();
            if st.cached.as_ref().map(|x| &x.credential) == Some(&c.credential) {
                st.cached = None;
            }
        }
        if let Some(store) = &self.store {
            match tokio::time::timeout(STORE_TIMEOUT, store.clear()).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => crate::telemetry::warn("could not clear the stored OAuth token", &e),
                Err(_) => crate::telemetry::warn(
                    "could not clear the stored OAuth token",
                    &LinearError::Internal("the token store timed out".into()),
                ),
            }
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn now(&self) -> Instant {
        #[cfg(test)]
        return Instant::now() + *self.skew.lock().unwrap();
        #[cfg(not(test))]
        Instant::now()
    }

    fn http(&self) -> Result<reqwest::Client, LinearError> {
        if let Some(http) = &self.http {
            return Ok(http.clone());
        }
        if let Some(http) = self.default_http.get() {
            return Ok(http.clone());
        }
        let http = crate::client::build_http(crate::client::DEFAULT_TIMEOUT)?;
        Ok(self.default_http.get_or_init(|| http).clone())
    }

    /// The cached credential when it can be used without a fetch: fresh, or (inside
    /// the renewal window) still valid while a recent renewal failed.
    fn usable(&self, now: Instant) -> Option<Credential> {
        let st = self.lock();
        let c = st
            .cached
            .as_ref()
            .filter(|c| !c.stale && now < c.expires_at)?;
        let cooling_down = st.next_attempt.is_some_and(|t| now < t);
        (now < c.renew_at || cooling_down).then(|| c.credential.clone())
    }

    async fn credential_inner(&self) -> Result<Credential, LinearError> {
        if let Some(c) = self.usable(self.now()) {
            return Ok(c);
        }
        let seen = self.lock().fetches;
        let fetching = self.fetch_lock.lock().await;
        // Another caller may have fetched while this one waited.
        if let Some(c) = self.usable(self.now()) {
            return Ok(c);
        }
        // …or failed: share its error instead of fetching again, one after another.
        let shared = match &self.lock().last_failure {
            Some((n, failure)) if *n > seen => Some(failure.to_error()),
            _ => None,
        };
        if let Some(err) = shared {
            return Err(err);
        }
        // First call with a store: try the token a previous run left there.
        if self.load_stored().await {
            if let Some(c) = self.usable(self.now()) {
                return Ok(c);
            }
        }
        let sent_at = self.now();
        let fetched = self.fetch(sent_at).await;
        match fetched {
            Ok(new) => {
                let credential = new.credential.clone();
                let stored = new.to_stored(&self.client_id);
                let old = {
                    let mut st = self.lock();
                    st.fetches += 1;
                    st.next_attempt = None;
                    st.last_failure = None;
                    st.cached.replace(new)
                };
                // Save before revoking the old one: a crash in between leaves the store
                // with the new token (the old one just expires).
                if let Some(store) = &self.store {
                    let saved = tokio::time::timeout(STORE_TIMEOUT, store.save(&stored)).await;
                    let err = match saved {
                        Ok(Ok(())) => None,
                        Ok(Err(e)) => Some(e),
                        Err(_) => Some(LinearError::Internal("the token store timed out".into())),
                    };
                    if let Some(e) = err {
                        crate::telemetry::warn("could not save the OAuth token", &e);
                    }
                }
                drop(fetching);
                // Renewed before expiry: revoke the replaced token, outside the fetch
                // lock (best effort; a refused one is already dead).
                if let Some(old) = old {
                    if !old.stale && sent_at < old.expires_at && old.credential != credential {
                        let _ = self.revoke_token(&old.credential).await;
                    }
                }
                Ok(credential)
            }
            Err(err) => {
                let now = self.now();
                let mut st = self.lock();
                st.fetches += 1;
                let valid = st
                    .cached
                    .as_ref()
                    .filter(|c| !c.stale && now < c.expires_at)
                    .map(|c| c.credential.clone());
                match valid {
                    // A blip at the token endpoint: keep the old token while it works.
                    Some(credential) => {
                        st.next_attempt = Some(now + COOL_DOWN);
                        Ok(credential)
                    }
                    None => {
                        st.last_failure = Some((st.fetches, Failure::of(&err)));
                        Err(err)
                    }
                }
            }
        }
    }

    /// Load the stored token once (under the fetch lock), installing it when it's this
    /// client's, unexpired and covers a configured scope set. Returns whether a token
    /// was installed. A load error counts as "no token" and is retried next time.
    async fn load_stored(&self) -> bool {
        let Some(store) = &self.store else {
            return false;
        };
        {
            // Only before the first token: the one in memory is always newer than the
            // stored one (and may be refused, which a reload must not undo).
            let st = self.lock();
            if st.loaded || st.cached.is_some() {
                return false;
            }
        }
        let stored = match tokio::time::timeout(STORE_TIMEOUT, store.load()).await {
            Ok(Ok(t)) => t,
            Ok(Err(e)) => {
                crate::telemetry::warn("could not load the stored OAuth token", &e);
                return false;
            }
            Err(_) => {
                crate::telemetry::warn(
                    "could not load the stored OAuth token",
                    &LinearError::Internal("the token store timed out".into()),
                );
                return false;
            }
        };
        let mut st = self.lock();
        st.loaded = true;
        let Some(t) = stored else { return false };
        if t.version != store::STORED_TOKEN_VERSION || t.client_id != self.client_id {
            return false;
        }
        let covers = self
            .scope_sets
            .iter()
            .any(|set| set.iter().all(|s| t.scopes.contains(s)));
        if !covers {
            return false;
        }
        match Cached::from_stored(&t, self.now()) {
            Some(cached) => {
                st.cached = Some(cached);
                true
            }
            None => false,
        }
    }

    /// Fetch a token, trying each scope set in order.
    async fn fetch(&self, sent_at: Instant) -> Result<Cached, LinearError> {
        let http = self.http()?;
        let mut refusals = Vec::new();
        for scopes in &self.scope_sets {
            let body = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("grant_type", "client_credentials")
                .append_pair("scope", &scopes.join(","))
                .finish();
            let response = http
                .post(self.endpoints.oauth_token())
                .timeout(crate::client::DEFAULT_TIMEOUT)
                .basic_auth(&self.client_id, Some(&self.client_secret))
                .header("Content-Type", "application/x-www-form-urlencoded")
                .header("User-Agent", self.user_agent.clone())
                .body(body)
                .send()
                .await?;
            let status = response.status().as_u16();
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<f64>().ok());
            let text = response.text().await?;
            match status {
                200..=299 => {
                    let token: TokenResponse = serde_json::from_str(&text).map_err(|e| {
                        LinearError::MissingData(format!(
                            "Unexpected token response from {}: {e}",
                            self.endpoints.oauth_token()
                        ))
                    })?;
                    // Clamped to 10 years: a huge `expires_in` must not overflow the clock.
                    let lifetime = token
                        .expires_in
                        .map(Duration::from_secs)
                        .unwrap_or(DEFAULT_LIFETIME)
                        .min(Duration::from_secs(10 * 365 * 24 * 3600));
                    let renew_after = renew_after(lifetime);
                    let scopes = token
                        .scope
                        .map(|s| {
                            s.split([' ', ','])
                                .filter(|p| !p.is_empty())
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_else(|| scopes.clone());
                    return Ok(Cached {
                        credential: Credential::bearer(token.access_token),
                        fetched_at: sent_at,
                        renew_at: sent_at + renew_after,
                        expires_at: sent_at + lifetime,
                        expires_at_wall: SystemTime::now() + lifetime,
                        issued_at_wall: SystemTime::now(),
                        scopes,
                        stale: false,
                        from_store: false,
                    });
                }
                401 => {
                    return Err(LinearError::AuthConfig(format!(
                        "client credentials refused: HTTP 401 {} (unknown client or wrong secret)",
                        describe(&text)
                    )))
                }
                400 | 403 => {
                    refusals.push(format!(
                        "[{}] → HTTP {status} {}",
                        scopes.join(","),
                        describe(&text)
                    ));
                }
                429 => {
                    return Err(LinearError::RateLimited {
                        retry_after,
                        message: describe(&text),
                        errors: Vec::new(),
                        status,
                        info: None,
                    })
                }
                _ => {
                    return Err(LinearError::HttpError {
                        status,
                        body: describe(&text),
                    })
                }
            }
        }
        Err(LinearError::AuthConfig(format!(
            "client credentials refused: {}",
            refusals.join("; ")
        )))
    }

    async fn revoke_token(&self, credential: &Credential) -> Result<(), LinearError> {
        let response = self
            .http()?
            .post(self.endpoints.oauth_revoke())
            .timeout(crate::client::DEFAULT_TIMEOUT)
            .header("Authorization", credential.header_value())
            .header("User-Agent", self.user_agent.clone())
            .send()
            .await?;
        match response.status().as_u16() {
            // 400/401: already revoked (or otherwise dead).
            200..=299 | 400 | 401 => Ok(()),
            status => Err(LinearError::HttpError {
                status,
                body: describe(&response.text().await.unwrap_or_default()),
            }),
        }
    }
}

/// When to renew a token of `lifetime`: at 90% of it, and at least 60 s before
/// expiry; a lifetime of 2 min or less renews at half (no token per request).
fn renew_after(lifetime: Duration) -> Duration {
    if lifetime <= 2 * COOL_DOWN {
        lifetime / 2
    } else {
        lifetime.mul_f64(0.9).min(lifetime - COOL_DOWN)
    }
}

fn unix_secs(t: SystemTime) -> u64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Cached {
    /// A stored token in this process's clock, or `None` when it has expired.
    fn from_stored(t: &StoredToken, now: Instant) -> Option<Self> {
        // Clamped like a fetched token's lifetime: corrupt times must not overflow.
        const MAX: Duration = Duration::from_secs(10 * 365 * 24 * 3600);
        let wall_now = SystemTime::now();
        let expires_at_wall =
            SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(t.expires_at))?;
        let remaining = expires_at_wall.duration_since(wall_now).ok()?.min(MAX);
        let expires_at_wall = wall_now + remaining;
        let issued_at_wall = if t.issued_at > 0 {
            SystemTime::UNIX_EPOCH
                .checked_add(Duration::from_secs(t.issued_at))
                .filter(|t| *t <= wall_now)
                .unwrap_or(wall_now)
        } else {
            wall_now
        };
        let age = wall_now
            .duration_since(issued_at_wall)
            .unwrap_or_default()
            .min(MAX);
        let fetched_at = now.checked_sub(age).unwrap_or(now);
        let lifetime = age + remaining;
        Some(Self {
            credential: Credential::bearer(t.access_token.clone()),
            fetched_at,
            renew_at: fetched_at + renew_after(lifetime),
            expires_at: now + remaining,
            expires_at_wall,
            issued_at_wall,
            scopes: t.scopes.clone(),
            stale: false,
            from_store: true,
        })
    }

    fn to_stored(&self, client_id: &str) -> StoredToken {
        StoredToken::new(
            client_id,
            self.credential.secret(),
            unix_secs(self.issued_at_wall),
            unix_secs(self.expires_at_wall),
            self.scopes.clone(),
        )
    }
}

/// An error body from the token endpoint: `error: error_description` when it's
/// OAuth JSON, else the text, cut at 500 characters.
fn describe(text: &str) -> String {
    let text = &match serde_json::from_str::<TokenError>(text) {
        Ok(e) => match e.error_description {
            Some(d) => format!("{}: {d}", e.error),
            None => e.error,
        },
        Err(_) => text.to_string(),
    };
    let mut t: String = text.chars().take(MAX_ERROR_TEXT).collect();
    if t.len() < text.len() {
        t.push('…');
    }
    t
}

impl TokenProvider for ClientCredentials {
    fn credential(&self) -> BoxFuture<'_, Result<Credential, LinearError>> {
        Box::pin(self.credential_inner())
    }

    fn refused(&self, rejected: &Credential) -> bool {
        let now = self.now();
        let mut st = self.lock();
        match st.cached.as_mut() {
            Some(c) if &c.credential == rejected => {
                // A brand-new token being refused won't be fixed by another one (a
                // stored one may be long dead: always renew it).
                if !c.from_store && now.saturating_duration_since(c.fetched_at) < COOL_DOWN {
                    return false;
                }
                c.stale = true;
                true
            }
            // Another task already renewed it (or nothing is cached): just retry.
            _ => true,
        }
    }
}

impl fmt::Debug for ClientCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientCredentials")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("scope_sets", &self.scope_sets)
            .field("token_cached", &self.lock().cached.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Client;
    use std::sync::Arc;
    use wiremock::matchers::{body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    /// Answers the token endpoint with `tok-1`, `tok-2`, … (one per request).
    struct Tokens {
        n: std::sync::atomic::AtomicUsize,
        expires_in: Option<u64>,
        scope: &'static str,
    }

    impl Respond for Tokens {
        fn respond(&self, _: &Request) -> ResponseTemplate {
            let n = self.n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let mut body = serde_json::json!({
                "access_token": format!("tok-{n}"),
                "token_type": "Bearer",
                "scope": self.scope,
            });
            if let Some(e) = self.expires_in {
                body["expires_in"] = e.into();
            }
            ResponseTemplate::new(200).set_body_json(body)
        }
    }

    fn tokens(expires_in: Option<u64>) -> Tokens {
        Tokens {
            n: Default::default(),
            expires_in,
            scope: "read write",
        }
    }

    async fn server_with(tokens: Tokens) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(tokens)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth/revoke"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        server
    }

    fn provider(server: &MockServer) -> ClientCredentials {
        ClientCredentials::new("my-client", "s3cret", ["read", "write"])
            .with_endpoints(Endpoints::from_api_base(&server.uri()).unwrap())
    }

    impl ClientCredentials {
        fn advance(&self, d: Duration) {
            *self.skew.lock().unwrap() += d;
        }
    }

    async fn requests_to(server: &MockServer, p: &str) -> Vec<Request> {
        server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.url.path() == p)
            .collect()
    }

    fn body(r: &Request) -> String {
        String::from_utf8_lossy(&r.body).into_owned()
    }

    #[tokio::test]
    async fn token_request_shape() {
        let server = server_with(tokens(Some(3600))).await;
        let p = provider(&server);
        let c = p.credential().await.unwrap();
        assert_eq!(c, Credential::bearer("tok-1"));
        let r = &requests_to(&server, "/oauth/token").await[0];
        assert_eq!(r.method.as_str(), "POST");
        assert_eq!(
            r.headers.get("content-type").unwrap(),
            "application/x-www-form-urlencoded"
        );
        // base64("my-client:s3cret")
        assert_eq!(
            r.headers.get("authorization").unwrap(),
            "Basic bXktY2xpZW50OnMzY3JldA=="
        );
        assert_eq!(body(r), "grant_type=client_credentials&scope=read%2Cwrite");
        assert!(!body(r).contains("s3cret"));
    }

    #[tokio::test]
    async fn credential_is_cached() {
        let server = server_with(tokens(Some(3600))).await;
        let p = provider(&server);
        p.credential().await.unwrap();
        p.credential().await.unwrap();
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_callers_fetch_once() {
        let server = server_with(tokens(Some(3600))).await;
        let p = Arc::new(provider(&server));
        let tasks: Vec<_> = (0..20)
            .map(|_| {
                let p = p.clone();
                tokio::spawn(async move { p.credential().await.unwrap() })
            })
            .collect();
        for t in tasks {
            assert_eq!(t.await.unwrap(), Credential::bearer("tok-1"));
        }
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 1);
    }

    #[tokio::test]
    async fn renews_at_ninety_percent() {
        let server = server_with(tokens(Some(1000))).await;
        let p = provider(&server);
        p.credential().await.unwrap();
        p.advance(Duration::from_secs(899));
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 1);
        p.advance(Duration::from_secs(2));
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-2"));
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 2);
        let revokes = requests_to(&server, "/oauth/revoke").await;
        assert_eq!(revokes.len(), 1);
        assert_eq!(
            revokes[0].headers.get("authorization").unwrap(),
            "Bearer tok-1"
        );
    }

    #[tokio::test]
    async fn failed_renewal_keeps_old_token() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(tokens(Some(1000)))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let p = provider(&server);
        p.credential().await.unwrap();
        p.advance(Duration::from_secs(901));
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 2);
        // Within 60 s of the failure: no new attempt.
        p.advance(Duration::from_secs(30));
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 2);
        // After 60 s: it tries again.
        p.advance(Duration::from_secs(31));
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 3);
    }

    #[tokio::test]
    async fn failed_fetch_without_token_is_returned() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let err = provider(&server).credential().await.unwrap_err();
        assert!(
            matches!(err, LinearError::HttpError { status: 503, .. }),
            "{err:?}"
        );
    }

    async fn fallback_server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains("app%3Amentionable"))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "error": "invalid_scope", "error_description": "app:mentionable not allowed"
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(Tokens {
                n: Default::default(),
                expires_in: Some(1000),
                scope: "read write",
            })
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth/revoke"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        server
    }

    fn fallback_provider(server: &MockServer) -> ClientCredentials {
        ClientCredentials::new("my-client", "s3cret", ["read", "write", "app:mentionable"])
            .or_scopes(["read", "write"])
            .with_endpoints(Endpoints::from_api_base(&server.uri()).unwrap())
    }

    #[tokio::test]
    async fn scope_fallback_on_400() {
        let server = fallback_server().await;
        let p = fallback_provider(&server);
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
        let bodies: Vec<String> = requests_to(&server, "/oauth/token")
            .await
            .iter()
            .map(body)
            .collect();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].ends_with("scope=read%2Cwrite%2Capp%3Amentionable"));
        assert!(bodies[1].ends_with("scope=read%2Cwrite"));
        assert_eq!(p.granted_scopes().unwrap(), vec!["read", "write"]);
    }

    #[tokio::test]
    async fn scope_fallback_restarts_at_first_set() {
        let server = fallback_server().await;
        let p = fallback_provider(&server);
        p.credential().await.unwrap();
        p.advance(Duration::from_secs(901));
        p.credential().await.unwrap();
        let bodies: Vec<String> = requests_to(&server, "/oauth/token")
            .await
            .iter()
            .map(body)
            .collect();
        assert_eq!(bodies.len(), 4);
        assert!(bodies[2].contains("app%3Amentionable"), "{bodies:?}");
    }

    #[tokio::test]
    async fn unauthorized_client_stops_fallback() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
                "error": "invalid_client"
            })))
            .mount(&server)
            .await;
        let err = fallback_provider(&server).credential().await.unwrap_err();
        assert!(matches!(err, LinearError::AuthConfig(_)), "{err:?}");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn all_sets_refused_lists_each() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "error": "invalid_request", "error_description": "Client does not support the client_credentials grant type"
            })))
            .mount(&server)
            .await;
        let err = fallback_provider(&server).credential().await.unwrap_err();
        let text = err.to_string();
        assert!(matches!(err, LinearError::AuthConfig(_)), "{err:?}");
        assert!(
            text.contains("[read,write,app:mentionable] → HTTP 400"),
            "{text}"
        );
        assert!(text.contains("[read,write] → HTTP 400"), "{text}");
        assert!(
            text.contains("does not support the client_credentials"),
            "{text}"
        );
        assert!(
            !text.contains("s3cret") && !text.contains("Basic"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn refused_marks_stale_and_renews() {
        let server = server_with(tokens(Some(3600))).await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(header("authorization", "Bearer tok-1"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(header("authorization", "Bearer tok-2"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "data": { "viewer": { "id": "app" } } })),
            )
            .mount(&server)
            .await;
        let p = Arc::new(provider(&server));
        p.credential().await.unwrap();
        // Old enough to be renewed on a refusal.
        p.advance(Duration::from_secs(120));
        let client = Client::from_token_provider(p.clone())
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        let v: serde_json::Value = client
            .execute("query { viewer { id } }", serde_json::json!({}), "viewer")
            .await
            .unwrap();
        assert_eq!(v["id"], "app");
        // A refused token is dead already: not revoked.
        assert!(requests_to(&server, "/oauth/revoke").await.is_empty());
    }

    #[tokio::test]
    async fn refused_fresh_token_returns_false() {
        let server = server_with(tokens(Some(3600))).await;
        let p = provider(&server);
        let c = p.credential().await.unwrap();
        p.advance(Duration::from_secs(10));
        assert!(!p.refused(&c));
    }

    #[tokio::test]
    async fn revoke_clears_cache() {
        let server = server_with(tokens(Some(3600))).await;
        let p = provider(&server);
        // Cold: nothing to revoke, no request.
        p.revoke().await.unwrap();
        assert!(requests_to(&server, "/oauth/revoke").await.is_empty());
        p.credential().await.unwrap();
        p.revoke().await.unwrap();
        let revokes = requests_to(&server, "/oauth/revoke").await;
        assert_eq!(revokes.len(), 1);
        assert_eq!(
            revokes[0].headers.get("authorization").unwrap(),
            "Bearer tok-1"
        );
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-2"));
    }

    #[tokio::test]
    async fn revoke_already_revoked_is_ok() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(tokens(Some(3600)))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth/revoke"))
            .respond_with(ResponseTemplate::new(400))
            .mount(&server)
            .await;
        let p = provider(&server);
        p.credential().await.unwrap();
        p.revoke().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn queued_callers_share_a_failed_fetch() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503).set_delay(Duration::from_millis(300)))
            .mount(&server)
            .await;
        let p = Arc::new(provider(&server));
        let tasks: Vec<_> = (0..10)
            .map(|_| {
                let p = p.clone();
                tokio::spawn(async move { p.credential().await })
            })
            .collect();
        for t in tasks {
            let err = t.await.unwrap().unwrap_err();
            assert!(
                matches!(err, LinearError::HttpError { status: 503, .. }),
                "{err:?}"
            );
        }
        // Far fewer than one fetch per caller.
        let n = server.received_requests().await.unwrap().len();
        assert!(n <= 2, "{n} token requests");
    }

    #[tokio::test]
    async fn failed_revoke_keeps_the_token() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(tokens(Some(3600)))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth/revoke"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let p = provider(&server);
        p.credential().await.unwrap();
        assert!(p.revoke().await.is_err());
        // Still cached: a later revoke() can try again, and no new token is minted.
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 1);
    }

    #[tokio::test]
    async fn short_lifetime_does_not_mint_per_call() {
        let server = server_with(tokens(Some(30))).await;
        let p = provider(&server);
        p.credential().await.unwrap();
        p.credential().await.unwrap();
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 1);
        p.advance(Duration::from_secs(16));
        p.credential().await.unwrap();
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 2);
    }

    // ── Token store (#206) ───────────────────────────────────────────────────

    /// A store in memory that counts calls and records each operation in order
    /// (shared with the revoke mock's order through `log`).
    #[derive(Debug, Default)]
    struct MemoryStore {
        token: std::sync::Mutex<Option<StoredToken>>,
        loads: std::sync::atomic::AtomicUsize,
        saves: std::sync::atomic::AtomicUsize,
        fail: bool,
        log: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl TokenStore for MemoryStore {
        fn load(&self) -> BoxFuture<'_, Result<Option<StoredToken>, LinearError>> {
            self.loads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let t = self.token.lock().unwrap().clone();
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    Err(LinearError::Internal("store down".into()))
                } else {
                    Ok(t)
                }
            })
        }
        fn save(&self, token: &StoredToken) -> BoxFuture<'_, Result<(), LinearError>> {
            self.saves.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.log
                .lock()
                .unwrap()
                .push(format!("save {}", token.access_token));
            if !self.fail {
                *self.token.lock().unwrap() = Some(token.clone());
            }
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    Err(LinearError::Internal("store down".into()))
                } else {
                    Ok(())
                }
            })
        }
        fn clear(&self) -> BoxFuture<'_, Result<(), LinearError>> {
            *self.token.lock().unwrap() = None;
            Box::pin(async { Ok(()) })
        }
    }

    /// Logs each revoke into the store's log, to check save-before-revoke.
    struct RevokeLog(Arc<std::sync::Mutex<Vec<String>>>);

    impl Respond for RevokeLog {
        fn respond(&self, r: &Request) -> ResponseTemplate {
            let auth = r.headers.get("authorization").unwrap().to_str().unwrap();
            self.0
                .lock()
                .unwrap()
                .push(format!("revoke {}", auth.trim_start_matches("Bearer ")));
            ResponseTemplate::new(200)
        }
    }

    fn unix_now() -> u64 {
        unix_secs(SystemTime::now())
    }

    fn stored(
        client: &str,
        token: &str,
        issued_ago: u64,
        expires_in: u64,
        scopes: &[&str],
    ) -> StoredToken {
        let now = unix_now();
        StoredToken::new(
            client,
            token,
            now - issued_ago,
            now + expires_in,
            scopes.iter().map(|s| s.to_string()).collect(),
        )
    }

    fn with_memory(server: &MockServer, store: Arc<MemoryStore>) -> ClientCredentials {
        provider(server).with_store(store)
    }

    #[tokio::test]
    async fn stored_token_is_reused() {
        let server = server_with(tokens(Some(3600))).await;
        let store = Arc::new(MemoryStore::default());
        *store.token.lock().unwrap() =
            Some(stored("my-client", "saved", 60, 3000, &["read", "write"]));
        let p = with_memory(&server, store.clone());
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("saved"));
        assert!(requests_to(&server, "/oauth/token").await.is_empty());
        // Loaded once only.
        p.credential().await.unwrap();
        assert_eq!(store.loads.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn stored_token_for_other_client_is_ignored() {
        let server = server_with(tokens(Some(3600))).await;
        let store = Arc::new(MemoryStore::default());
        *store.token.lock().unwrap() =
            Some(stored("other-app", "saved", 60, 3000, &["read", "write"]));
        let p = with_memory(&server, store.clone());
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 1);
        assert_eq!(
            store.token.lock().unwrap().as_ref().unwrap().access_token,
            "tok-1"
        );
    }

    #[tokio::test]
    async fn stored_token_with_fewer_scopes_is_ignored() {
        let server = server_with(tokens(Some(3600))).await;
        let store = Arc::new(MemoryStore::default());
        *store.token.lock().unwrap() = Some(stored("my-client", "saved", 60, 3000, &["read"]));
        let p = with_memory(&server, store);
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
    }

    #[tokio::test]
    async fn expired_stored_token_is_ignored() {
        let server = server_with(tokens(Some(3600))).await;
        let store = Arc::new(MemoryStore::default());
        let mut t = stored("my-client", "saved", 4000, 0, &["read", "write"]);
        t.expires_at = unix_now() - 10;
        *store.token.lock().unwrap() = Some(t);
        let p = with_memory(&server, store);
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
    }

    #[tokio::test]
    async fn stored_token_in_renewal_window_is_renewed_and_revoked() {
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(tokens(Some(3600)))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth/revoke"))
            .respond_with(RevokeLog(log.clone()))
            .mount(&server)
            .await;
        let store = Arc::new(MemoryStore {
            log: log.clone(),
            ..Default::default()
        });
        // 95% of a 1000 s lifetime gone.
        *store.token.lock().unwrap() =
            Some(stored("my-client", "saved", 950, 50, &["read", "write"]));
        let p = with_memory(&server, store);
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 1);
        assert_eq!(
            *log.lock().unwrap(),
            vec!["save tok-1".to_string(), "revoke saved".to_string()]
        );
    }

    #[tokio::test]
    async fn fetch_saves_token() {
        let server = server_with(tokens(Some(3600))).await;
        let store = Arc::new(MemoryStore::default());
        let p = with_memory(&server, store.clone());
        p.credential().await.unwrap();
        assert_eq!(store.saves.load(std::sync::atomic::Ordering::SeqCst), 1);
        let saved = store.token.lock().unwrap().clone().unwrap();
        assert_eq!(saved.access_token, "tok-1");
        assert_eq!(saved.client_id, "my-client");
        assert!(saved.expires_at > unix_now() + 3500);
    }

    #[tokio::test]
    async fn revoke_clears_store() {
        let server = server_with(tokens(Some(3600))).await;
        let store = Arc::new(MemoryStore::default());
        let p = with_memory(&server, store.clone());
        p.credential().await.unwrap();
        p.revoke().await.unwrap();
        assert!(store.token.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn store_errors_do_not_fail_requests() {
        let server = server_with(tokens(Some(1000))).await;
        let store = Arc::new(MemoryStore {
            fail: true,
            ..Default::default()
        });
        let p = with_memory(&server, store.clone());
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
        p.advance(Duration::from_secs(901));
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-2"));
        assert_eq!(store.saves.load(std::sync::atomic::Ordering::SeqCst), 2);
        // A failed load isn't retried once a token is in memory (it's newer than
        // anything stored).
        assert_eq!(store.loads.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn refused_stored_token_renews_at_once() {
        let server = server_with(tokens(Some(3600))).await;
        let store = Arc::new(MemoryStore::default());
        // issued_at unknown (0): its age can't be told.
        let mut t = stored("my-client", "saved", 0, 3000, &["read", "write"]);
        t.issued_at = 0;
        *store.token.lock().unwrap() = Some(t);
        let p = with_memory(&server, store.clone());
        let c = p.credential().await.unwrap();
        assert_eq!(c, Credential::bearer("saved"));
        assert!(
            p.refused(&c),
            "a stored token is always renewed on a refusal"
        );
        // The reload must not bring the refused token back.
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
        assert_eq!(store.loads.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn unknown_version_from_a_custom_store_is_ignored() {
        let server = server_with(tokens(Some(3600))).await;
        let store = Arc::new(MemoryStore::default());
        let mut t = stored("my-client", "saved", 60, 3000, &["read", "write"]);
        t.version = 7;
        *store.token.lock().unwrap() = Some(t);
        let p = with_memory(&server, store);
        assert_eq!(p.credential().await.unwrap(), Credential::bearer("tok-1"));
    }

    #[tokio::test]
    async fn corrupt_stored_times_do_not_panic() {
        let server = server_with(tokens(Some(3600))).await;
        let store = Arc::new(MemoryStore::default());
        let mut t = stored("my-client", "saved", 60, 3000, &["read", "write"]);
        t.expires_at = u64::MAX;
        t.issued_at = u64::MAX;
        *store.token.lock().unwrap() = Some(t);
        let p = with_memory(&server, store);
        p.credential().await.unwrap();
    }

    #[tokio::test]
    async fn two_providers_share_a_file() {
        let server = server_with(tokens(Some(3600))).await;
        let dir = tempfile::tempdir().unwrap();
        let file = Arc::new(FileTokenStore::new(dir.path().join("token.json")));
        let first = provider(&server).with_store(file.clone());
        first.credential().await.unwrap();
        let second = provider(&server).with_store(file);
        assert_eq!(
            second.credential().await.unwrap(),
            Credential::bearer("tok-1")
        );
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 1);
    }

    #[tokio::test]
    async fn client_credentials_sends_user_agent() {
        let server = server_with(tokens(Some(3600))).await;
        let p = provider(&server).with_user_agent("acme/9").unwrap();
        p.credential().await.unwrap();
        p.revoke().await.unwrap();
        let expected = format!("acme/9 lineark-sdk/{}", env!("CARGO_PKG_VERSION"));
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        for r in requests {
            assert_eq!(r.headers.get("user-agent").unwrap(), expected.as_str());
        }
    }

    #[tokio::test]
    async fn debug_hides_secret_and_token() {
        let server = server_with(tokens(Some(3600))).await;
        let p = provider(&server);
        p.credential().await.unwrap();
        let debug = format!("{p:?}");
        assert!(debug.contains("my-client"), "{debug}");
        assert!(
            !debug.contains("s3cret") && !debug.contains("tok-1"),
            "{debug}"
        );
    }

    #[tokio::test]
    async fn missing_expires_in_is_24_hours() {
        let server = server_with(tokens(None)).await;
        let p = provider(&server);
        p.credential().await.unwrap();
        p.advance(Duration::from_secs(24 * 3600 * 9 / 10 - 5));
        p.credential().await.unwrap();
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 1);
        p.advance(Duration::from_secs(10));
        p.credential().await.unwrap();
        assert_eq!(requests_to(&server, "/oauth/token").await.len(), 2);
    }

    #[tokio::test]
    async fn expires_at_follows_expires_in() {
        let server = server_with(tokens(Some(3600))).await;
        let p = provider(&server);
        assert!(p.expires_at().is_none());
        p.credential().await.unwrap();
        let at = p.expires_at().unwrap();
        let expected = SystemTime::now() + Duration::from_secs(3600);
        let diff = expected.duration_since(at).unwrap_or_else(|e| e.duration());
        assert!(diff < Duration::from_secs(5), "{diff:?}");
    }
}
