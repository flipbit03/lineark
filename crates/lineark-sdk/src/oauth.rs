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
    scopes: Vec<String>,
    /// Linear refused it: fetch a new one on the next call.
    stale: bool,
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
        let mut st = self.lock();
        if st.cached.as_ref().map(|x| &x.credential) == Some(&c.credential) {
            st.cached = None;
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
        let sent_at = self.now();
        let fetched = self.fetch(sent_at).await;
        match fetched {
            Ok(new) => {
                let credential = new.credential.clone();
                let old = {
                    let mut st = self.lock();
                    st.fetches += 1;
                    st.next_attempt = None;
                    st.last_failure = None;
                    st.cached.replace(new)
                };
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
                .header("User-Agent", crate::client::user_agent())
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
                    // Renew at 90% of the lifetime, and at least 60 s before expiry; a
                    // lifetime of 2 min or less renews at half (no token per request).
                    let renew_after = if lifetime <= 2 * COOL_DOWN {
                        lifetime / 2
                    } else {
                        lifetime.mul_f64(0.9).min(lifetime - COOL_DOWN)
                    };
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
                        scopes,
                        stale: false,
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
            .header("User-Agent", crate::client::user_agent())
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
                // A brand-new token being refused won't be fixed by another one.
                if now.saturating_duration_since(c.fetched_at) < COOL_DOWN {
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
