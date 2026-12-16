//! Async Linear API client.
//!
//! The primary entry point for interacting with Linear's GraphQL API.
//! Construct a [`Client`] via [`Client::from_token`], [`Client::from_env`],
//! or [`Client::from_token_file`], then call generated query and mutation
//! methods.

use crate::auth;
use crate::document::{document_head, try_document_head, OperationKind};
use crate::endpoints::Endpoints;
use crate::error::{self, GraphQLResponse, LinearError};
use crate::pagination::Connection;
use crate::retry;
use crate::telemetry;
use serde::de::DeserializeOwned;
use std::path::Path;
use std::time::Duration;

/// Default time limit for establishing a connection.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default time limit for a whole GraphQL request, response included.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// Default limit for [`Client::download_url`]: 100 MiB.
pub const DEFAULT_MAX_DOWNLOAD_SIZE: u64 = 100 * 1024 * 1024;

/// The Linear API client.
///
/// Its `Debug` output never shows the token.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    /// Whether `http` came from the caller ([`Client::with_http_client`]): then
    /// lineark never rebuilds it.
    custom_http: bool,
    /// Where each request's credential comes from; shared by clones, so a renewal
    /// is seen everywhere.
    auth: std::sync::Arc<dyn auth::TokenProvider>,
    endpoints: Endpoints,
    timeout: Duration,
    max_retries: u32,
    max_download_size: u64,
    /// The `User-Agent` of every request ([`Client::with_user_agent`]).
    user_agent: reqwest::header::HeaderValue,
    /// `public-file-urls-expire-in` for every GraphQL request ([`Client::with_signed_file_urls`]).
    signed_file_urls: Option<Duration>,
    /// Fixed operation name for every SDK-built document ([`Client::with_operation_name`]).
    operation_name: Option<std::sync::Arc<str>>,
    /// Linear's latest rate-limit state, shared by clones.
    rate_limit: std::sync::Arc<std::sync::Mutex<Option<crate::RateLimitInfo>>>,
    /// When set (tests only), waits between attempts are recorded instead of slept.
    #[cfg(test)]
    recorded_waits: Option<std::sync::Arc<std::sync::Mutex<Vec<Duration>>>>,
}

/// A reqwest client builder with lineark's defaults: a 10 s connect timeout, and TLS
/// that trusts the system certificate store (corporate proxies) plus Mozilla's roots
/// bundled from `webpki-root-certs`, so a static binary still connects in a container
/// without a CA bundle.
///
/// Start from it to customize the client you pass to
/// [`Client::with_http_client`] (add a proxy, a read timeout, …) without losing
/// those defaults.
pub fn http_client_builder() -> reqwest::ClientBuilder {
    let bundled = webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .filter_map(|der| reqwest::Certificate::from_der(der).ok());
    reqwest::Client::builder()
        .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
        .tls_certs_merge(bundled)
}

/// The default HTTP client: [`http_client_builder`] plus a read timeout, so a
/// stalled transfer (GraphQL, upload or download) can't hang forever. The overall
/// limit is set per GraphQL request, so a large upload or download that keeps
/// making progress isn't cut off.
pub(crate) fn build_http(read_timeout: Duration) -> Result<reqwest::Client, LinearError> {
    http_client_builder()
        .read_timeout(read_timeout)
        .build()
        .map_err(|e| LinearError::Internal(format!("Failed to build HTTP client: {e}")))
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("auth", &self.auth)
            .field("endpoints", &self.endpoints)
            .field("timeout", &self.timeout)
            .field("max_retries", &self.max_retries)
            .field("max_download_size", &self.max_download_size)
            .field("user_agent", &self.user_agent)
            .field("signed_file_urls", &self.signed_file_urls)
            .field("custom_http", &self.custom_http)
            .field("operation_name", &self.operation_name)
            .finish_non_exhaustive()
    }
}

/// A name made only of `[_0-9A-Za-z]` (others become `_`), not starting with a digit.
fn sanitize(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

/// `T`'s name without module paths, with `Vec<…>` / `Option<…>` / `Box<…>` unwrapped:
/// `alloc::vec::Vec<my_app::IssueRef>` gives `IssueRef`; other generics keep their
/// arguments (`IssueWith<Comment>` gives `IssueWith_Comment`). Empty when nothing
/// readable is left (e.g. `()`).
fn short_type_name<T: ?Sized>() -> String {
    const DELIMITERS: &[char] = &['<', '>', ',', '(', ')', '[', ']', '&', ';', ' ', '*', '\''];
    let full = std::any::type_name::<T>();
    // Keep only the last segment of every path: `a::b::C<d::E>` -> `C<E>`.
    let mut short = String::with_capacity(full.len());
    for piece in full.split_inclusive(DELIMITERS) {
        let (path, delimiter) = match piece.strip_suffix(DELIMITERS) {
            Some(path) => (path, &piece[path.len()..]),
            None => (piece, ""),
        };
        short.push_str(path.rsplit("::").next().unwrap_or(path));
        short.push_str(delimiter);
    }
    let mut s = short.as_str();
    while let Some(inner) = ["Vec<", "Option<", "Box<"]
        .iter()
        .find_map(|w| s.strip_prefix(w).and_then(|r| r.strip_suffix('>')))
    {
        s = inner;
    }
    let mut out = String::new();
    for c in sanitize(s).chars() {
        if !(c == '_' && out.ends_with('_')) {
            out.push(c);
        }
    }
    out.trim_matches('_').to_string()
}

/// lineark's own product token: the default `User-Agent`.
pub(crate) fn default_user_agent() -> reqwest::header::HeaderValue {
    reqwest::header::HeaderValue::from_str(&format!("lineark-sdk/{}", env!("CARGO_PKG_VERSION")))
        .expect("a valid header value")
}

/// `<product> lineark-sdk/<version>`, validated now so a bad value shows at startup.
pub(crate) fn product_user_agent(
    product: &str,
) -> Result<reqwest::header::HeaderValue, LinearError> {
    let product = product.trim();
    // Visible ASCII only, whatever the `http` crate version accepts.
    if product.is_empty() || !product.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return Err(LinearError::Config(format!(
            "invalid User-Agent product token {product:?}: use visible ASCII, e.g. \"my-app/1.0\""
        )));
    }
    let value = format!(
        "{} {}",
        product,
        default_user_agent().to_str().unwrap_or("")
    );
    reqwest::header::HeaderValue::from_str(&value)
        .map_err(|_| LinearError::Config(format!("invalid User-Agent product token {product:?}")))
}

/// The value at `path` in `data` (`&[]` is `data` itself). A missing key or a `null`
/// before the last segment is [`LinearError::MissingData`] naming that segment; the
/// last value may be `null` (it deserializes into an `Option`).
fn value_at(data: serde_json::Value, path: &[&str]) -> Result<serde_json::Value, LinearError> {
    let mut value = data;
    for (i, segment) in path.iter().enumerate() {
        let next = match value {
            serde_json::Value::Object(mut map) => map.remove(*segment),
            _ => None,
        };
        value = match next {
            Some(v) if v.is_null() && i + 1 < path.len() => {
                return Err(LinearError::MissingData(format!(
                    "'{}' is null in response data",
                    path[..=i].join(".")
                )))
            }
            Some(v) => v,
            None if i == 0 => {
                return Err(LinearError::MissingData(format!(
                    "No '{}' in response data",
                    segment
                )))
            }
            None => {
                return Err(LinearError::MissingData(format!(
                    "No '{}' in '{}' in response data",
                    segment,
                    path[..i].join(".")
                )))
            }
        };
    }
    Ok(value)
}

impl Client {
    /// Create a client with an explicit API key, sent as is (`Authorization: <key>`).
    pub fn from_token(token: impl Into<String>) -> Result<Self, LinearError> {
        let token = token.into();
        if token.is_empty() {
            return Err(LinearError::AuthConfig("Token cannot be empty".to_string()));
        }
        Self::from_token_provider(std::sync::Arc::new(auth::StaticToken::new(
            auth::Credential::api_key(token),
        )))
    }

    /// Create a client with an OAuth access token minted elsewhere, sent as
    /// `Authorization: Bearer <token>`. It isn't renewed; for that, use a provider
    /// ([`from_token_provider`](Self::from_token_provider)).
    pub fn from_oauth_token(token: impl Into<String>) -> Result<Self, LinearError> {
        let token = token.into();
        if token.is_empty() {
            return Err(LinearError::AuthConfig("Token cannot be empty".to_string()));
        }
        Self::from_token_provider(std::sync::Arc::new(auth::StaticToken::new(
            auth::Credential::bearer(token),
        )))
    }

    /// Create a client that asks `provider` for the credential before every request.
    /// Clones share it. When Linear refuses a credential and the provider's
    /// [`refused`](auth::TokenProvider::refused) says it can renew, the request is sent
    /// once more with the new credential (mutations too: a refused request wasn't run),
    /// outside [`with_max_retries`](Self::with_max_retries).
    pub fn from_token_provider(
        provider: std::sync::Arc<dyn auth::TokenProvider>,
    ) -> Result<Self, LinearError> {
        Ok(Self {
            http: build_http(DEFAULT_TIMEOUT)?,
            custom_http: false,
            auth: provider,
            endpoints: Endpoints::linear(),
            timeout: DEFAULT_TIMEOUT,
            max_retries: 0,
            max_download_size: DEFAULT_MAX_DOWNLOAD_SIZE,
            user_agent: default_user_agent(),
            signed_file_urls: None,
            operation_name: None,
            rate_limit: Default::default(),
            #[cfg(test)]
            recorded_waits: None,
        })
    }

    /// Set the time limit for a whole GraphQL request (default: 60 s).
    ///
    /// With the default HTTP client, file uploads and downloads aren't limited in
    /// total, only when no data arrives for this long. A client passed to
    /// [`with_http_client`](Self::with_http_client) is kept as is: its own connect
    /// and read timeouts apply.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        if !self.custom_http {
            if let Ok(http) = build_http(timeout) {
                self.http = http;
            }
        }
        self
    }

    /// A clone of this client that names every generated operation (and file
    /// upload) `name`
    /// (sanitized to `[_0-9A-Za-z]`), sent as `operationName` and shown in errors.
    ///
    /// Without it, generated operations are named `<RootField>_<SelectionType>`
    /// (e.g. `Issues_MentionRow`), which tells call sites apart in logs and traces;
    /// that default is for humans, not for matching (it comes from
    /// `std::any::type_name`). Use this per call site when you need a stable name:
    ///
    /// ```ignore
    /// let rows = client.with_operation_name("PollMentions").issues::<MentionRow>().first(50).send().await?;
    /// ```
    ///
    /// The clone is cheap (the HTTP client is shared). A long-lived clone names
    /// everything it sends the same. Hand-written documents passed to
    /// [`execute`](Self::execute) keep their own name, and [`query`](Self::query) /
    /// [`query_connection`](Self::query_connection) stay anonymous.
    pub fn with_operation_name(&self, name: impl AsRef<str>) -> Client {
        let mut client = self.clone();
        client.operation_name = Some(sanitize(name.as_ref()).into());
        client
    }

    /// The name of an SDK-built operation on `root` selecting `T`: the override,
    /// or `<root>_<T's short name>`.
    pub(crate) fn op_name<T: ?Sized>(&self, root: &str) -> String {
        match &self.operation_name {
            Some(name) => name.to_string(),
            None => match short_type_name::<T>() {
                short if short.is_empty() => root.to_string(),
                short => format!("{root}_{short}"),
            },
        }
    }

    /// The name of an SDK-built operation without a selection type (payload-only
    /// mutations, helpers): the override, or `root`.
    pub(crate) fn op_name_plain(&self, root: &str) -> String {
        match &self.operation_name {
            Some(name) => name.to_string(),
            None => root.to_string(),
        }
    }

    /// Linear's latest rate-limit state ([`RateLimitInfo`](crate::RateLimitInfo)):
    /// requests and complexity left this hour, when they reset, and the last query's
    /// complexity. It's the most recent response received by this client or any of
    /// its clones that carried the headers (with concurrent requests, the last one
    /// to arrive). `None` before the first such response.
    pub fn last_rate_limit(&self) -> Option<crate::RateLimitInfo> {
        self.rate_limit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Ask Linear to sign every file URL in this client's responses for `expires_in`
    /// (the `public-file-urls-expire-in` header, in whole seconds; under 1 s rounds up
    /// to 1 s). A signed URL works without a token until it expires, so another system
    /// (a browser, a chat message, a model reading images) can fetch the file.
    ///
    /// **A signed URL is a bearer credential while it lives**: anyone holding it can
    /// fetch the file. Linear may cap the lifetime. Use a clone for the calls that need
    /// it, since the header changes every file URL in the response.
    pub fn with_signed_file_urls(mut self, expires_in: Duration) -> Self {
        self.signed_file_urls = Some(expires_in);
        self
    }

    /// Refuse downloads larger than `bytes` with [`LinearError::DownloadTooLarge`]
    /// (default: [`DEFAULT_MAX_DOWNLOAD_SIZE`], 100 MiB). [`download_url`](Self::download_url)
    /// holds the whole file in memory, so this bounds its memory use.
    pub fn with_max_download_size(mut self, bytes: u64) -> Self {
        self.max_download_size = bytes;
        self
    }

    pub(crate) fn max_download_size(&self) -> u64 {
        self.max_download_size
    }

    /// Name your product in the `User-Agent`, in front of lineark's:
    /// `with_user_agent("acme-triage-bot/2.3")` sends
    /// `acme-triage-bot/2.3 lineark-sdk/<version>` on every request (GraphQL and file
    /// transfers). A second call replaces the first. An invalid header value is
    /// [`LinearError::Config`]. A `User-Agent` default header on a client passed to
    /// [`with_http_client`](Self::with_http_client) is replaced by this one.
    pub fn with_user_agent(mut self, product: &str) -> Result<Self, LinearError> {
        self.user_agent = product_user_agent(product)?;
        Ok(self)
    }

    /// The `User-Agent` sent on every request.
    pub(crate) fn user_agent(&self) -> &reqwest::header::HeaderValue {
        &self.user_agent
    }

    /// Use this HTTP client for every request: GraphQL, file upload and download,
    /// OAuth.
    ///
    /// The client is used as is: its proxies, TLS settings, pool, redirects and
    /// connect/read timeouts apply. lineark still sets the `User-Agent` on every
    /// request ([`with_user_agent`](Self::with_user_agent)), and on GraphQL requests the
    /// overall timeout ([`with_timeout`](Self::with_timeout)), `Content-Type` and
    /// `Authorization`; file uploads and downloads rely on the
    /// client's own connect and read timeouts, so give it a read timeout.
    ///
    /// Start from [`http_client_builder`] to keep lineark's defaults (connect
    /// timeout, bundled TLS roots); it's built with the reqwest version re-exported
    /// as [`lineark_sdk::reqwest`](crate::reqwest).
    pub fn with_http_client(mut self, http: reqwest::Client) -> Self {
        self.http = http;
        self.custom_http = true;
        self
    }

    /// Talk to these endpoints instead of Linear's production API.
    pub fn with_endpoints(mut self, endpoints: Endpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    /// Talk to the API under `base`: GraphQL at `{base}/graphql`. Shorthand for
    /// `with_endpoints(Endpoints::from_api_base(base)?)`. `base` must be https,
    /// except on a loopback host.
    pub fn with_api_base(self, base: &str) -> Result<Self, LinearError> {
        Ok(self.with_endpoints(Endpoints::from_api_base(base)?))
    }

    /// The endpoints this client talks to.
    pub fn endpoints(&self) -> &Endpoints {
        &self.endpoints
    }

    /// Retry transient failures up to `n` times, waiting 1, 3, 9, … seconds
    /// (default: 0, no retries).
    ///
    /// Connect errors are retried for every request, since nothing was sent. A rate
    /// limit (HTTP 429, or 400 with `RATELIMITED`) waits `retry-after`, else the reset
    /// of the used-up budget, else backs off; a limit that lifts more than 60 s later
    /// isn't retried (see [`LinearError::retry_at`]). Timeouts and HTTP
    /// 502/503/504 are retried for queries only: a mutation may already have been
    /// applied, so it is never sent twice. A final error after retries says how
    /// many attempts were made, and a mutation that failed with a timeout or 5xx
    /// says the write may or may not have been applied.
    pub fn with_max_retries(mut self, n: u32) -> Self {
        self.max_retries = n;
        self
    }

    /// Create a client from the `LINEAR_API_TOKEN` environment variable.
    pub fn from_env() -> Result<Self, LinearError> {
        Self::from_token(auth::token_from_env()?)
    }

    /// Create a client from a token file at the given path.
    pub fn from_token_file(path: &Path) -> Result<Self, LinearError> {
        Self::from_token(auth::token_from_file(path)?)
    }

    /// Execute a GraphQL document and extract the value at `data_path` from `data`.
    ///
    /// The low-level layer, for documents the generated methods don't cover (aliased or
    /// multi-root ones). Transient failures are retried as configured by
    /// [`with_max_retries`](Self::with_max_retries). The document is read with the
    /// GraphQL grammar to decide whether it's a mutation (never resent after a timeout
    /// or 5xx): it counts as one if it contains any mutation, or if its head can't be
    /// read.
    pub async fn execute<T: DeserializeOwned>(
        &self,
        query: &str,
        variables: serde_json::Value,
        data_path: &str,
    ) -> Result<T, LinearError> {
        let head = document_head(query);
        self.execute_at(
            head.kind,
            head.name.as_deref(),
            query,
            variables,
            &[data_path],
        )
        .await
    }

    /// The one place a GraphQL request is sent: retries, rate-limit handling,
    /// token renewal and tracing spans all live here (or below it).
    ///
    /// - `kind` decides the retry policy (a mutation is never resent after a timeout or 5xx).
    /// - `name` names the operation in errors; it must equal the name inside `query`
    ///   (checked with `debug_assert!` against the document, when it can be read).
    ///   `None` for anonymous documents.
    /// - `path` is the data path to deserialize: `&["issue"]` for a root field,
    ///   `&["issue", "history"]` for a connection nested in a root lookup,
    ///   `&[]` for the whole `data` object (a document with several root fields).
    pub(crate) async fn execute_at<T: DeserializeOwned>(
        &self,
        kind: OperationKind,
        name: Option<&str>,
        query: &str,
        variables: serde_json::Value,
        path: &[&str],
    ) -> Result<T, LinearError> {
        // A document the scanner can't read (e.g. a hand-written selection with
        // unbalanced braces) goes to the server, which reports the syntax error.
        if let Some(head) = try_document_head(query) {
            debug_assert_eq!(
                head.name.as_deref(),
                name,
                "execute_at: `name` must match the document's operation name"
            );
        }
        let span = telemetry::graphql_span(name, kind == OperationKind::Mutation);
        // The last attempt's status and rate-limit state, for the span: `None` when it
        // got no response (a transport error), so an earlier attempt's values never
        // show up as the final ones.
        let mut last = None;
        let attempts = async {
            let mut attempt = 0;
            // One more request after the provider renewed a refused credential.
            let mut auth_retried = false;
            loop {
                // Requests made so far, the renewal included (for the span and the
                // error's "after N attempts").
                let sent = attempt + 1 + u32::from(auth_retried);
                last = None;
                // A failure getting the credential sent nothing: it's retried like a
                // read, and never reported as a write that may have been applied.
                let mut nothing_sent = false;
                let err = match self.auth.credential().await {
                    Ok(cred) => match self
                        .execute_once(&cred, &mut last, name, query, &variables, path)
                        .await
                    {
                        Ok(v) => return (sent, Ok(v)),
                        Err(LinearError::Authentication { .. })
                            if !auth_retried && self.auth.refused(&cred) =>
                        {
                            auth_retried = true;
                            telemetry::renewing_credential();
                            continue;
                        }
                        Err(e) => e,
                    },
                    Err(e) => {
                        nothing_sent = true;
                        e
                    }
                };
                let kind = if nothing_sent {
                    OperationKind::Query
                } else {
                    kind
                };
                let wait = retry::retry_decision(&err, kind, attempt)
                    .filter(|_| attempt < self.max_retries);
                match wait {
                    Some(wait) => {
                        telemetry::retrying(attempt + 1, wait, &err);
                        self.wait(wait).await;
                        attempt += 1;
                    }
                    None if self.max_retries == 0 => return (sent, Err(err)),
                    None => return (sent, Err(retry::annotate(err, sent, kind))),
                }
            }
        };
        let (attempts, result) = telemetry::in_span(&span, attempts).await;
        if let Some((status, info)) = &last {
            telemetry::record_response(&span, *status, info.as_ref());
        }
        telemetry::record_outcome(&span, attempts, result.as_ref().err());
        result
    }

    async fn wait(&self, d: Duration) {
        #[cfg(test)]
        if let Some(waits) = &self.recorded_waits {
            waits.lock().unwrap().push(d);
            return;
        }
        tokio::time::sleep(d).await;
    }

    /// Record waits between attempts instead of sleeping (tests only).
    #[cfg(test)]
    pub(crate) fn recording_waits(mut self) -> Self {
        self.recorded_waits = Some(Default::default());
        self
    }

    #[cfg(test)]
    pub(crate) fn recorded_waits(&self) -> Vec<Duration> {
        self.recorded_waits
            .as_ref()
            .map(|w| w.lock().unwrap().clone())
            .unwrap_or_default()
    }

    /// Send one GraphQL request, without retries, and deserialize the value at `path`.
    async fn execute_once<T: DeserializeOwned>(
        &self,
        cred: &auth::Credential,
        last: &mut Option<(u16, Option<crate::RateLimitInfo>)>,
        name: Option<&str>,
        query: &str,
        variables: &serde_json::Value,
        path: &[&str],
    ) -> Result<T, LinearError> {
        *last = None;
        let mut body = serde_json::json!({
            "query": query,
            "variables": variables,
        });
        if let Some(name) = name {
            body["operationName"] = serde_json::Value::from(name);
        }

        let mut request = self
            .http
            .post(self.endpoints.graphql().clone())
            .header("Authorization", cred.header_value())
            .header("Content-Type", "application/json")
            .header("User-Agent", self.user_agent.clone())
            .timeout(self.timeout);
        if let Some(expires_in) = self.signed_file_urls {
            let secs = expires_in
                .as_secs()
                .saturating_add(u64::from(expires_in.subsec_nanos() > 0));
            request = request.header("public-file-urls-expire-in", secs.max(1).to_string());
        }
        let response = request.json(&body).send().await?;

        let status = response.status();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<f64>().ok());
        let rate_limit = crate::rate_limit::from_headers(response.headers());
        *last = Some((status.as_u16(), rate_limit.clone()));
        if let Some(info) = &rate_limit {
            *self.rate_limit.lock().unwrap_or_else(|e| e.into_inner()) = Some(info.clone());
        }
        let bytes = response.bytes().await?;

        // Parse first, then classify: Linear sends structured errors with 4xx too.
        let parsed = serde_json::from_slice::<GraphQLResponse>(&bytes);
        let has_errors =
            matches!(&parsed, Ok(r) if r.errors.as_ref().is_some_and(|e| !e.is_empty()));
        if has_errors || !status.is_success() {
            let mut err = error::classify(status.as_u16(), &bytes, name.map(str::to_string));
            if let LinearError::RateLimited {
                retry_after: ra,
                info,
                ..
            } = &mut err
            {
                *ra = retry_after;
                *info = rate_limit.map(Box::new);
            }
            // A 2xx with both data and errors is a partial result: keep the data at
            // the operation's path, for `LinearError::partial_data`. (A 4xx with
            // errors is a refused request, whatever data it carries.)
            if let LinearError::GraphQL {
                partial,
                status: 200..=299,
                ..
            } = &mut err
            {
                *partial = parsed
                    .ok()
                    .and_then(|r| r.data)
                    .and_then(|data| value_at(data, path).ok())
                    .filter(|v| !v.is_null())
                    .map(|v| Box::new(error::PartialData(v)));
            }
            return Err(err);
        }
        let gql_response = parsed.map_err(|_| LinearError::HttpError {
            status: status.as_u16(),
            body: String::from_utf8_lossy(&bytes).into_owned(),
        })?;

        let data = gql_response
            .data
            .ok_or_else(|| LinearError::MissingData("No data in response".to_string()))?;
        let value = value_at(data, path)?;
        serde_json::from_value(value).map_err(|e| {
            let at = if path.is_empty() {
                "data".to_string()
            } else {
                path.join(".")
            };
            LinearError::MissingData(format!("Failed to deserialize '{}': {}", at, e))
        })
    }

    /// Execute a GraphQL query and extract a Connection from the response.
    pub async fn execute_connection<T: DeserializeOwned>(
        &self,
        query: &str,
        variables: serde_json::Value,
        data_path: &str,
    ) -> Result<Connection<T>, LinearError> {
        self.execute::<Connection<T>>(query, variables, data_path)
            .await
    }

    /// Execute a typed query using the type's [`GraphQLFields`](crate::GraphQLFields) implementation.
    ///
    /// Builds the query from `T::selection()` — define a struct with only
    /// the fields you need for zero-overfetch queries.
    ///
    /// ```ignore
    /// #[derive(Deserialize)]
    /// struct MyViewer { name: Option<String>, email: Option<String> }
    ///
    /// impl GraphQLFields for MyViewer {
    ///     fn selection() -> String { "name email".into() }
    /// }
    ///
    /// let me: MyViewer = client.query::<MyViewer>("viewer").await?;
    /// ```
    pub async fn query<T: DeserializeOwned + crate::GraphQLFields>(
        &self,
        field: &str,
    ) -> Result<T, LinearError> {
        let selection = T::selection();
        let query = format!("query {{ {} {{ {} }} }}", field, selection);
        self.execute::<T>(&query, serde_json::json!({}), field)
            .await
    }

    /// Execute a typed connection query using the node type's
    /// [`GraphQLFields`](crate::GraphQLFields) implementation.
    ///
    /// Builds `{ field { nodes { <T::selection()> } pageInfo { ... } } }`.
    pub async fn query_connection<T: DeserializeOwned + crate::GraphQLFields>(
        &self,
        field: &str,
    ) -> Result<Connection<T>, LinearError> {
        let selection = T::selection();
        let query = format!(
            "query {{ {} {{ nodes {{ {} }} pageInfo {{ hasNextPage endCursor }} }} }}",
            field, selection
        );
        self.execute_connection::<T>(&query, serde_json::json!({}), field)
            .await
    }

    /// Execute a mutation, check `success`, and extract the entity field.
    ///
    /// Many Linear mutations return a payload shaped like
    /// `{ success: Boolean, entityField: { ... } }`. This helper:
    /// 1. Executes the query and extracts the payload at `data_path`
    /// 2. When `check_success` (the payload has a `success` field), checks it —
    ///    returns an error unless it is `true`
    /// 3. Extracts and deserializes `payload[entity_field]` as `T`
    pub(crate) async fn execute_mutation<T: DeserializeOwned>(
        &self,
        name: &str,
        query: &str,
        variables: serde_json::Value,
        data_path: &str,
        entity_field: &str,
        check_success: bool,
    ) -> Result<T, LinearError> {
        let payload = self
            .execute_at::<serde_json::Value>(
                OperationKind::Mutation,
                Some(name),
                query,
                variables,
                &[data_path],
            )
            .await
            .map_err(|mut err| {
                // A partial result holds the payload: narrow it to the entity, the
                // type this call returns.
                if let LinearError::GraphQL { partial, .. } = &mut err {
                    *partial = partial
                        .take()
                        .and_then(|p| p.0.get(entity_field).cloned())
                        .filter(|v| !v.is_null())
                        .map(|v| Box::new(error::PartialData(v)));
                }
                err
            })?;

        // Check the success field, when the payload has one.
        if check_success && payload.get("success").and_then(|v| v.as_bool()) != Some(true) {
            return Err(LinearError::MutationFailed {
                operation: data_path.to_string(),
                payload,
            });
        }

        // Extract and deserialize the entity.
        let entity = payload
            .get(entity_field)
            .ok_or_else(|| {
                LinearError::MissingData(format!(
                    "No '{}' field in '{}' payload",
                    entity_field, data_path
                ))
            })?
            .clone();

        serde_json::from_value(entity).map_err(|e| {
            LinearError::MissingData(format!(
                "Failed to deserialize '{}' from '{}': {}",
                entity_field, data_path, e
            ))
        })
    }

    /// Execute a mutation whose payload has no entity (deletes, uploads from a URL,
    /// …) and deserialize the payload as `T` (its generated payload type). A present
    /// `"success": false` is [`LinearError::MutationFailed`], checked before
    /// deserializing, so a failed mutation never comes back as `Ok`.
    pub(crate) async fn execute_payload<T: DeserializeOwned>(
        &self,
        name: &str,
        query: &str,
        variables: serde_json::Value,
        data_path: &str,
    ) -> Result<T, LinearError> {
        let payload = self
            .execute_at::<serde_json::Value>(
                OperationKind::Mutation,
                Some(name),
                query,
                variables,
                &[data_path],
            )
            .await?;
        if payload.get("success").and_then(|v| v.as_bool()) == Some(false) {
            return Err(LinearError::MutationFailed {
                operation: data_path.to_string(),
                payload,
            });
        }
        serde_json::from_value(payload).map_err(|e| {
            LinearError::MissingData(format!("Failed to deserialize '{}': {}", data_path, e))
        })
    }

    /// Access the underlying HTTP client.
    ///
    /// Used internally by [`helpers`](crate::helpers) for file download/upload
    /// operations that go outside the GraphQL API.
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// The token provider (for file downloads, which renew the same way).
    pub(crate) fn auth(&self) -> &dyn auth::TokenProvider {
        self.auth.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_name_short_type_names() {
        struct IssueRef;
        struct IssueWith<C>(C);
        assert_eq!(short_type_name::<IssueRef>(), "IssueRef");
        assert_eq!(short_type_name::<Vec<IssueRef>>(), "IssueRef");
        assert_eq!(short_type_name::<Option<Vec<IssueRef>>>(), "IssueRef");
        assert_eq!(
            short_type_name::<IssueWith<IssueRef>>(),
            "IssueWith_IssueRef"
        );
        assert_eq!(short_type_name::<serde_json::Value>(), "Value");
        assert_eq!(short_type_name::<&'static str>(), "str");
        assert_eq!(short_type_name::<()>(), "");
        assert_eq!(
            short_type_name::<std::collections::HashMap<String, Vec<IssueRef>>>(),
            "HashMap_String_Vec_IssueRef"
        );
    }

    #[test]
    fn op_name_sanitize() {
        assert_eq!(sanitize("poll mentions!"), "poll_mentions_");
        assert_eq!(sanitize("Ok_Name9"), "Ok_Name9");
        assert_eq!(sanitize("9lives"), "_9lives");
        assert_eq!(sanitize(""), "_");
    }

    #[test]
    fn op_name_default_and_override() {
        struct Me;
        let c = Client::from_token("t").unwrap();
        assert_eq!(c.op_name::<Me>("Viewer"), "Viewer_Me");
        assert_eq!(c.op_name_plain("IssueDelete"), "IssueDelete");
        assert_eq!(c.op_name::<()>("Viewer"), "Viewer");
        let o = c.with_operation_name("Poll");
        assert_eq!(o.op_name::<Me>("Viewer"), "Poll");
        assert_eq!(o.op_name_plain("IssueDelete"), "Poll");
        // The original is unchanged.
        assert_eq!(c.op_name::<Me>("Viewer"), "Viewer_Me");
    }
    use wiremock::matchers::{header, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn from_token_valid() {
        let client = Client::from_token("lin_api_test123").unwrap();
        assert!(format!("{client:?}").contains("ApiKey"));
        assert_eq!(client.endpoints(), &Endpoints::linear());
    }

    #[test]
    fn from_token_empty_fails() {
        let err = Client::from_token("").unwrap_err();
        assert!(matches!(err, LinearError::AuthConfig(_)));
        assert!(err.to_string().contains("empty"));
    }

    /// Run `query { viewer { id } }` against a server that always answers `template`.
    async fn respond(template: ResponseTemplate) -> Result<serde_json::Value, LinearError> {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(template)
            .mount(&server)
            .await;
        let client = Client::from_token("token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        client
            .execute::<serde_json::Value>(
                "query Viewer { viewer { id } }",
                serde_json::json!({}),
                "viewer",
            )
            .await
    }

    fn errors_body(errors: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "data": null, "errors": errors })
    }

    #[tokio::test]
    async fn http_401_plain_text_is_authentication() {
        let err = respond(ResponseTemplate::new(401).set_body_string("Unauthorized"))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, LinearError::Authentication { message, errors, .. } if message == "Unauthorized" && errors.is_empty()),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn http_403_plain_text_is_forbidden() {
        let err = respond(ResponseTemplate::new(403).set_body_string("Forbidden"))
            .await
            .unwrap_err();
        assert!(matches!(err, LinearError::Forbidden { .. }), "{err:?}");
    }

    #[tokio::test]
    async fn http_429_plain_text_is_rate_limited() {
        let err = respond(
            ResponseTemplate::new(429)
                .append_header("retry-after", "30")
                .set_body_string("Too Many Requests"),
        )
        .await
        .unwrap_err();
        match err {
            LinearError::RateLimited {
                retry_after,
                message,
                status,
                ..
            } => {
                assert_eq!(retry_after, Some(30.0));
                assert_eq!(message, "Too Many Requests");
                assert_eq!(status, 429);
            }
            other => panic!("Expected RateLimited, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn http_500_html_is_http_error() {
        let err = respond(
            ResponseTemplate::new(500)
                .set_body_string("<html><body>Internal Server Error</body></html>"),
        )
        .await
        .unwrap_err();
        match err {
            LinearError::HttpError { status, body } => {
                assert_eq!(status, 500);
                assert!(body.contains("Internal Server Error"));
            }
            other => panic!("Expected HttpError, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn non_json_2xx_is_http_error() {
        let err = respond(ResponseTemplate::new(200).set_body_string("<html>maintenance</html>"))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, LinearError::HttpError { status: 200, body } if body.contains("maintenance")),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn http_400_validation_error_is_structured() {
        let err = respond(ResponseTemplate::new(400).set_body_json(errors_body(
            serde_json::json!([{
                "message": "Cannot query field \"idd\" on type \"User\".",
                "extensions": { "code": "GRAPHQL_VALIDATION_FAILED" }
            }]),
        )))
        .await
        .unwrap_err();
        assert!(
            matches!(&err, LinearError::GraphQL { status: 400, query_name: Some(n), .. } if n == "Viewer"),
            "{err:?}"
        );
        assert_eq!(err.code(), Some("GRAPHQL_VALIDATION_FAILED"));
        assert!(err.to_string().contains("Cannot query field"), "{err}");
    }

    #[tokio::test]
    async fn http_400_ratelimited_is_rate_limited() {
        let err = respond(
            ResponseTemplate::new(400)
                .append_header("retry-after", "5")
                .set_body_json(errors_body(serde_json::json!([{
                    "message": "Rate limit exceeded",
                    "extensions": { "code": "RATELIMITED", "type": "ratelimited" }
                }]))),
        )
        .await
        .unwrap_err();
        assert!(err.is_rate_limited(), "{err:?}");
        assert!(matches!(
            err,
            LinearError::RateLimited {
                status: 400,
                retry_after: Some(r),
                ..
            } if r == 5.0
        ));
    }

    #[tokio::test]
    async fn auth_code_on_http_200_is_authentication() {
        let err = respond(ResponseTemplate::new(200).set_body_json(errors_body(
            serde_json::json!([{
                "message": "Authentication required",
                "extensions": { "code": "AUTHENTICATION_ERROR" }
            }]),
        )))
        .await
        .unwrap_err();
        assert!(
            matches!(&err, LinearError::Authentication { message, .. } if message == "Authentication required"),
            "{err:?}"
        );
        assert_eq!(err.code(), Some("AUTHENTICATION_ERROR"));
    }

    #[tokio::test]
    async fn auth_code_on_http_400_is_authentication() {
        let err = respond(ResponseTemplate::new(400).set_body_json(errors_body(
            serde_json::json!([{
                "message": "Authentication required, not authenticated",
                "extensions": {
                    "code": "AUTHENTICATION_ERROR",
                    "type": "authentication error",
                    "userPresentableMessage": "You need to authenticate to access this operation."
                }
            }]),
        )))
        .await
        .unwrap_err();
        assert!(
            matches!(&err, LinearError::Authentication { message, .. } if message == "You need to authenticate to access this operation."),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn unauthorized_text_without_code_is_graphql() {
        for message in [
            "Authentication required",
            "You are unauthorized to delete this comment",
        ] {
            let err = respond(
                ResponseTemplate::new(200)
                    .set_body_json(errors_body(serde_json::json!([{ "message": message }]))),
            )
            .await
            .unwrap_err();
            assert!(
                matches!(err, LinearError::GraphQL { status: 200, .. }),
                "{err:?}"
            );
        }
    }

    #[tokio::test]
    async fn not_found_helper() {
        let err = respond(ResponseTemplate::new(200).set_body_json(errors_body(
            serde_json::json!([{
                "message": "Entity not found: Issue",
                "extensions": {
                    "code": "INPUT_ERROR",
                    "userPresentableMessage": "Could not find referenced Issue."
                }
            }]),
        )))
        .await
        .unwrap_err();
        assert!(err.is_not_found());
        assert!(!err.is_conflict());
        assert_eq!(err.code(), Some("INPUT_ERROR"));
        assert_eq!(err.user_message(), Some("Could not find referenced Issue."));
    }

    #[tokio::test]
    async fn conflict_helper() {
        for message in [
            "conflict on insert of Comment",
            "Entity Comment with id 6a3e4f41-6f8e-4b38-9d4e-2f4c3cf3c7a1 already exists",
        ] {
            let err = respond(ResponseTemplate::new(200).set_body_json(errors_body(
                serde_json::json!([{ "message": message, "extensions": { "code": "INPUT_ERROR" } }]),
            )))
            .await
            .unwrap_err();
            assert!(err.is_conflict(), "{message}");
            assert!(!err.is_not_found(), "{message}");
        }
        let err = respond(ResponseTemplate::new(200).set_body_json(errors_body(
            serde_json::json!([{ "message": "Argument Validation Error" }]),
        )))
        .await
        .unwrap_err();
        assert!(!err.is_conflict());
    }

    #[tokio::test]
    async fn mutation_success_false_is_mutation_failed() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "issueCreate": { "success": false, "issue": null } }
            })))
            .mount(&server)
            .await;
        let client = Client::from_token("token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        let err = client
            .execute_mutation::<serde_json::Value>(
                "IssueCreate",
                "mutation IssueCreate { issueCreate { success issue { id } } }",
                serde_json::json!({}),
                "issueCreate",
                "issue",
                true,
            )
            .await
            .unwrap_err();
        match &err {
            LinearError::MutationFailed { operation, payload } => {
                assert_eq!(operation, "issueCreate");
                assert_eq!(payload["success"], false);
            }
            other => panic!("Expected MutationFailed, got {other:?}"),
        }
        assert!(err
            .to_string()
            .starts_with("Mutation 'issueCreate' returned success: false: "));
    }

    async fn serve(body: serde_json::Value) -> (MockServer, Client) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        let client = Client::from_token("token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        (server, client)
    }

    #[tokio::test]
    async fn execute_at_nested_path() {
        let (_s, client) = serve(serde_json::json!({ "data": { "issue": { "history": {
            "nodes": [{ "id": "h1" }, { "id": "h2" }],
            "pageInfo": { "hasNextPage": false, "endCursor": null }
        } } } }))
        .await;
        let conn: Connection<serde_json::Value> = client
            .execute_at(
                OperationKind::Query,
                Some("History"),
                "query History { issue(id: \"x\") { history { nodes { id } pageInfo { hasNextPage endCursor } } } }",
                serde_json::json!({}),
                &["issue", "history"],
            )
            .await
            .unwrap();
        assert_eq!(conn.nodes.len(), 2);
        assert_eq!(conn.nodes[1]["id"], "h2");
    }

    #[tokio::test]
    async fn execute_at_empty_path_is_whole_data() {
        #[derive(serde::Deserialize)]
        struct Both {
            viewer: serde_json::Value,
            organization: serde_json::Value,
        }
        let (_s, client) = serve(serde_json::json!({ "data": {
            "viewer": { "id": "u1" }, "organization": { "id": "o1" }
        } }))
        .await;
        let both: Both = client
            .execute_at(
                OperationKind::Query,
                Some("Both"),
                "query Both { viewer { id } organization { id } }",
                serde_json::json!({}),
                &[],
            )
            .await
            .unwrap();
        assert_eq!(both.viewer["id"], "u1");
        assert_eq!(both.organization["id"], "o1");
    }

    #[tokio::test]
    async fn execute_at_null_segment_is_missing_data() {
        let (_s, client) = serve(serde_json::json!({ "data": { "issue": null } })).await;
        let err = client
            .execute_at::<serde_json::Value>(
                OperationKind::Query,
                Some("History"),
                "query History { issue(id: \"x\") { history { nodes { id } } } }",
                serde_json::json!({}),
                &["issue", "history"],
            )
            .await
            .unwrap_err();
        match err {
            LinearError::MissingData(msg) => assert!(msg.contains("'issue' is null"), "{msg}"),
            other => panic!("expected MissingData, got {other:?}"),
        }
        // A null last segment deserializes into an Option.
        let v: Option<serde_json::Value> = client
            .execute_at(
                OperationKind::Query,
                None,
                "{ issue(id: \"x\") { id } }",
                serde_json::json!({}),
                &["issue"],
            )
            .await
            .unwrap();
        assert!(v.is_none());
    }

    #[tokio::test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "must match the document's operation name")]
    async fn execute_at_name_mismatch_panics_in_debug() {
        let (_s, client) = serve(serde_json::json!({ "data": { "x": 1 } })).await;
        let _ = client
            .execute_at::<serde_json::Value>(
                OperationKind::Query,
                Some("A"),
                "query B { x }",
                serde_json::json!({}),
                &["x"],
            )
            .await;
    }

    fn header_client() -> reqwest::Client {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-test", reqwest::header::HeaderValue::from_static("1"));
        reqwest::Client::builder()
            .default_headers(headers)
            .build()
            .unwrap()
    }

    async fn viewer_ok_server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(wiremock::matchers::path("/graphql"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "data": { "viewer": { "id": "1" } } })),
            )
            .mount(&server)
            .await;
        server
    }

    async fn viewer(client: &Client) -> Result<serde_json::Value, LinearError> {
        client
            .execute::<serde_json::Value>(
                "query { viewer { id } }",
                serde_json::json!({}),
                "viewer",
            )
            .await
    }

    #[tokio::test]
    async fn custom_http_client_is_used() {
        let server = viewer_ok_server().await;
        let client = Client::from_token("tok")
            .unwrap()
            .with_http_client(header_client())
            .with_api_base(&server.uri())
            .unwrap();
        viewer(&client).await.unwrap();
        let req = &server.received_requests().await.unwrap()[0];
        assert_eq!(req.headers.get("x-test").unwrap(), "1");
        assert_eq!(req.headers.get("authorization").unwrap(), "tok");
        assert!(req
            .headers
            .get("user-agent")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("lineark-sdk/"));
    }

    #[tokio::test]
    async fn with_timeout_keeps_custom_client() {
        let server = viewer_ok_server().await;
        let client = Client::from_token("tok")
            .unwrap()
            .with_http_client(header_client())
            .with_timeout(Duration::from_secs(5))
            .with_api_base(&server.uri())
            .unwrap();
        viewer(&client).await.unwrap();
        let req = &server.received_requests().await.unwrap()[0];
        assert_eq!(req.headers.get("x-test").unwrap(), "1");
    }

    #[tokio::test]
    async fn with_api_base_routes_graphql() {
        // The mock only answers POST /graphql.
        let server = viewer_ok_server().await;
        let client = Client::from_token("tok")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        assert_eq!(
            client.endpoints().graphql().as_str(),
            format!("{}/graphql", server.uri())
        );
        assert_eq!(viewer(&client).await.unwrap()["id"], "1");
    }

    #[test]
    fn with_api_base_rejects_plain_http_off_loopback() {
        let err = Client::from_token("tok")
            .unwrap()
            .with_api_base("http://example.com")
            .unwrap_err();
        assert!(matches!(err, LinearError::Config(_)), "{err:?}");
        assert!(
            err.to_string().starts_with("Configuration error: "),
            "{err}"
        );
    }

    // ── Partial results ──────────────────────────────────────────────────────

    #[derive(Debug, serde::Deserialize)]
    struct LooseRow {
        id: String,
        title: Option<String>,
    }

    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code)]
    struct StrictRow {
        id: String,
        title: String,
    }

    impl crate::GraphQLFields for LooseRow {
        type FullType = crate::generated::types::Issue;
        fn selection() -> String {
            "id title".into()
        }
    }

    fn partial_issues() -> serde_json::Value {
        serde_json::json!({
            "data": { "issues": {
                "nodes": [
                    { "id": "a", "title": "A" },
                    { "id": "b", "title": null },
                    { "id": "c", "title": "C" }
                ],
                "pageInfo": { "hasNextPage": false, "endCursor": null }
            } },
            "errors": [{
                "message": "Internal server error",
                "path": ["issues", "nodes", 1, "title"],
                "extensions": { "code": "INTERNAL_SERVER_ERROR" }
            }]
        })
    }

    async fn issues_error(status: u16, body: serde_json::Value) -> LinearError {
        let (_s, client) = {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .mount(&server)
                .await;
            let client = Client::from_token("token")
                .unwrap()
                .with_api_base(&server.uri())
                .unwrap();
            (server, client)
        };
        client.issues::<LooseRow>().send().await.unwrap_err()
    }

    #[tokio::test]
    async fn partial_list_is_error_with_data() {
        let err = issues_error(200, partial_issues()).await;
        assert!(matches!(err, LinearError::GraphQL { .. }), "{err:?}");
        let conn = err
            .partial_data::<Connection<LooseRow>>()
            .expect("partial data")
            .expect("fits a type with Option fields");
        assert_eq!(conn.nodes.len(), 3);
        assert_eq!(conn.nodes[1].id, "b");
        assert_eq!(conn.nodes[1].title, None);
        assert_eq!(conn.nodes[2].title.as_deref(), Some("C"));
        // The error's path says which part failed.
        let path = err.graphql_errors()[0].path.clone().unwrap();
        assert_eq!(path[1], "nodes");
    }

    #[tokio::test]
    async fn partial_into_strict_type_is_some_err() {
        let err = issues_error(200, partial_issues()).await;
        assert!(matches!(
            err.partial_data::<Connection<StrictRow>>(),
            Some(Err(_))
        ));
    }

    #[tokio::test]
    async fn null_data_path_is_no_partial() {
        let mut body = partial_issues();
        body["data"]["issues"] = serde_json::Value::Null;
        let err = issues_error(200, body).await;
        assert!(err.partial_data::<serde_json::Value>().is_none(), "{err:?}");
    }

    #[tokio::test]
    async fn no_data_is_no_partial() {
        let mut body = partial_issues();
        body.as_object_mut().unwrap().remove("data");
        let err = issues_error(200, body).await;
        assert!(
            matches!(err, LinearError::GraphQL { partial: None, .. }),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn http_400_with_data_is_no_partial() {
        let err = issues_error(400, partial_issues()).await;
        assert!(
            matches!(
                err,
                LinearError::GraphQL {
                    status: 400,
                    partial: None,
                    ..
                }
            ),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn nested_path_partial() {
        let server = MockServer::start().await;
        let body = serde_json::json!({
            "data": { "issue": { "history": { "nodes": [{ "id": "h1" }] } } },
            "errors": [{ "message": "boom", "path": ["issue", "history", "nodes", 0, "actor"] }]
        });
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        let client = Client::from_token("t")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        let err = client
            .execute_at::<serde_json::Value>(
                OperationKind::Query,
                Some("H"),
                "query H { issue(id: \"x\") { history { nodes { id actor { id } } } } }",
                serde_json::json!({}),
                &["issue", "history"],
            )
            .await
            .unwrap_err();
        let history = err.partial_data::<serde_json::Value>().unwrap().unwrap();
        assert_eq!(history["nodes"][0]["id"], "h1");
    }

    #[tokio::test]
    async fn mutation_partial_is_the_entity() {
        let server = MockServer::start().await;
        let body = serde_json::json!({
            "data": { "issueCreate": { "success": true, "issue": { "id": "i-1", "title": null } } },
            "errors": [{ "message": "boom", "path": ["issueCreate", "issue", "title"] }]
        });
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        let client = Client::from_token("t")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        let err = client
            .execute_mutation::<serde_json::Value>(
                "IssueCreate",
                "mutation IssueCreate { issueCreate { success issue { id title } } }",
                serde_json::json!({}),
                "issueCreate",
                "issue",
                true,
            )
            .await
            .unwrap_err();
        let issue = err.partial_data::<LooseRow>().unwrap().unwrap();
        assert_eq!(issue.id, "i-1");
        assert_eq!(issue.title, None);
    }

    #[tokio::test]
    async fn debug_hides_partial_data() {
        let err = issues_error(200, partial_issues()).await;
        let debug = format!("{err:?}");
        assert!(debug.contains("PartialData(<"), "{debug}");
        assert!(!debug.contains("\"A\""), "{debug}");
    }

    #[tokio::test]
    async fn display_does_not_print_partial() {
        let err = issues_error(200, partial_issues()).await;
        let text = err.to_string();
        assert!(text.contains("Internal server error"), "{text}");
        assert!(!text.contains("\"A\"") && !text.contains("\"C\""), "{text}");
    }

    #[tokio::test]
    async fn execute_returns_graphql_errors() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": null,
                "errors": [{"message": "Field 'foo' not found"}]
            })))
            .mount(&server)
            .await;

        let client = Client::from_token("token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();

        let result = client
            .execute::<serde_json::Value>("query { foo }", serde_json::json!({}), "foo")
            .await;

        assert!(matches!(result, Err(LinearError::GraphQL { .. })));
    }

    #[tokio::test]
    async fn execute_missing_data_path() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"other": {"id": "123"}}
            })))
            .mount(&server)
            .await;

        let client = Client::from_token("token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();

        let result = client
            .execute::<serde_json::Value>(
                "query { viewer { id } }",
                serde_json::json!({}),
                "viewer",
            )
            .await;

        match result {
            Err(LinearError::MissingData(msg)) => {
                assert!(msg.contains("viewer"));
            }
            other => panic!("Expected MissingData, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn execute_no_data_in_response() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": null
            })))
            .mount(&server)
            .await;

        let client = Client::from_token("token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();

        let result = client
            .execute::<serde_json::Value>(
                "query { viewer { id } }",
                serde_json::json!({}),
                "viewer",
            )
            .await;

        assert!(matches!(result, Err(LinearError::MissingData(_))));
    }

    #[tokio::test]
    async fn execute_success_deserializes() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {
                    "viewer": {
                        "id": "user-123",
                        "name": "Test User",
                        "email": "test@example.com",
                        "active": true
                    }
                }
            })))
            .mount(&server)
            .await;

        let client = Client::from_token("token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();

        let result: serde_json::Value = client
            .execute("query { viewer { id } }", serde_json::json!({}), "viewer")
            .await
            .unwrap();

        assert_eq!(result["id"], "user-123");
        assert_eq!(result["name"], "Test User");
    }

    #[tokio::test]
    async fn execute_connection_deserializes() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {
                    "teams": {
                        "nodes": [
                            {"id": "team-1", "name": "Engineering", "key": "ENG"},
                            {"id": "team-2", "name": "Design", "key": "DES"}
                        ],
                        "pageInfo": {
                            "hasNextPage": false,
                            "endCursor": "cursor-abc"
                        }
                    }
                }
            })))
            .mount(&server)
            .await;

        let client = Client::from_token("token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();

        let conn: Connection<serde_json::Value> = client
            .execute_connection(
                "query { teams { nodes { id } pageInfo { hasNextPage endCursor } } }",
                serde_json::json!({}),
                "teams",
            )
            .await
            .unwrap();

        assert_eq!(conn.nodes.len(), 2);
        assert_eq!(conn.nodes[0]["id"], "team-1");
        assert!(!conn.page_info.has_next_page);
        assert_eq!(conn.page_info.end_cursor, Some("cursor-abc".to_string()));
    }

    #[tokio::test]
    async fn execute_sends_authorization_header() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("Authorization", "my-secret-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": {"viewer": {"id": "1"}}
            })))
            .mount(&server)
            .await;

        let client = Client::from_token("my-secret-token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();

        let result: serde_json::Value = client
            .execute("query { viewer { id } }", serde_json::json!({}), "viewer")
            .await
            .unwrap();

        assert_eq!(result["id"], "1");
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;
    use crate::auth::{BoxFuture, Credential, TokenProvider};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use wiremock::matchers::{header, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Hands out `t1` until Linear refuses it, then `t2`; counts calls.
    #[derive(Debug, Default)]
    struct RotatingProvider {
        renewed: Mutex<bool>,
        renewals: AtomicUsize,
        credential_calls: AtomicUsize,
        refused_calls: AtomicUsize,
    }

    impl TokenProvider for RotatingProvider {
        fn credential(&self) -> BoxFuture<'_, Result<Credential, LinearError>> {
            self.credential_calls.fetch_add(1, Ordering::SeqCst);
            let token = if *self.renewed.lock().unwrap() {
                "t2"
            } else {
                "t1"
            };
            Box::pin(async move { Ok(Credential::bearer(token)) })
        }

        fn refused(&self, rejected: &Credential) -> bool {
            self.refused_calls.fetch_add(1, Ordering::SeqCst);
            let mut renewed = self.renewed.lock().unwrap();
            match rejected.secret() {
                // Renew once; a stale report for t1 after that just retries.
                "t1" => {
                    if !*renewed {
                        *renewed = true;
                        self.renewals.fetch_add(1, Ordering::SeqCst);
                    }
                    true
                }
                _ => false,
            }
        }
    }

    #[derive(Debug)]
    struct FailingProvider;

    impl TokenProvider for FailingProvider {
        fn credential(&self) -> BoxFuture<'_, Result<Credential, LinearError>> {
            Box::pin(async { Err(LinearError::AuthConfig("no credentials".into())) })
        }
    }

    fn ok() -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "viewer": { "id": "u" }, "issueCreate": { "success": true } }
        }))
    }

    fn unauthorized() -> ResponseTemplate {
        ResponseTemplate::new(401).set_body_string("Unauthorized")
    }

    async fn server(t1: ResponseTemplate, t2: ResponseTemplate) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer t1"))
            .respond_with(t1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer t2"))
            .respond_with(t2)
            .mount(&server)
            .await;
        server
    }

    fn rotating(server: &MockServer) -> (Arc<RotatingProvider>, Client) {
        let provider = Arc::new(RotatingProvider::default());
        let client = Client::from_token_provider(provider.clone())
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        (provider, client)
    }

    async fn query(client: &Client) -> Result<serde_json::Value, LinearError> {
        client
            .execute::<serde_json::Value>(
                "query { viewer { id } }",
                serde_json::json!({}),
                "viewer",
            )
            .await
    }

    async fn requests(server: &MockServer) -> usize {
        server.received_requests().await.unwrap().len()
    }

    #[tokio::test]
    async fn from_oauth_token_sends_bearer() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer my-oauth-token"))
            .respond_with(ok())
            .mount(&server)
            .await;
        let client = Client::from_oauth_token("my-oauth-token")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        query(&client).await.unwrap();
    }

    #[test]
    fn client_debug_hides_oauth_token() {
        let debug = format!(
            "{:?}",
            Client::from_oauth_token("lin_oauth_secret").unwrap()
        );
        assert!(!debug.contains("lin_oauth_secret"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[tokio::test]
    async fn auth_error_renews_and_retries_once() {
        let server = server(unauthorized(), ok()).await;
        let (provider, client) = rotating(&server);
        query(&client).await.unwrap();
        assert_eq!(requests(&server).await, 2);
        assert_eq!(provider.renewals.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn auth_error_retry_applies_to_mutations() {
        let server = server(unauthorized(), ok()).await;
        let (_, client) = rotating(&server);
        client
            .execute::<serde_json::Value>(
                "mutation M { issueCreate { success } }",
                serde_json::json!({}),
                "issueCreate",
            )
            .await
            .unwrap();
        assert_eq!(requests(&server).await, 2);
    }

    #[tokio::test]
    async fn second_auth_error_is_returned() {
        let server = server(unauthorized(), unauthorized()).await;
        let (_, client) = rotating(&server);
        let err = query(&client).await.unwrap_err();
        assert!(matches!(err, LinearError::Authentication { .. }), "{err:?}");
        assert_eq!(requests(&server).await, 2);
    }

    #[tokio::test]
    async fn static_token_auth_error_is_not_retried() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(unauthorized())
            .mount(&server)
            .await;
        let client = Client::from_token("k")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        let err = query(&client).await.unwrap_err();
        assert!(matches!(err, LinearError::Authentication { .. }), "{err:?}");
        assert_eq!(requests(&server).await, 1);
    }

    #[tokio::test]
    async fn stale_refusal_does_not_renew_twice() {
        let server = server(unauthorized(), ok()).await;
        let (provider, client) = rotating(&server);
        let other = client.clone();
        let (a, b) = tokio::join!(query(&client), query(&other));
        a.unwrap();
        b.unwrap();
        // Both went out with t1 (4 requests, 2 refusals), yet one renewal.
        assert_eq!(requests(&server).await, 4);
        assert_eq!(provider.refused_calls.load(Ordering::SeqCst), 2);
        assert_eq!(provider.renewals.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn graphql_auth_error_renews() {
        let coded = ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "errors": [{ "message": "Authentication required", "extensions": { "code": "AUTHENTICATION_ERROR" } }]
        }));
        let server = server(coded, ok()).await;
        let (provider, client) = rotating(&server);
        query(&client).await.unwrap();
        assert_eq!(provider.renewals.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn unauthorized_message_without_code_is_not_renewed() {
        let uncoded = ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "errors": [{ "message": "You are unauthorized to delete this comment" }]
        }));
        let server = server(uncoded, ok()).await;
        let (provider, client) = rotating(&server);
        let err = query(&client).await.unwrap_err();
        assert!(matches!(err, LinearError::GraphQL { .. }), "{err:?}");
        assert_eq!(provider.refused_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn forbidden_is_not_renewed() {
        let server = server(ResponseTemplate::new(403).set_body_string("no"), ok()).await;
        let (provider, client) = rotating(&server);
        let err = query(&client).await.unwrap_err();
        assert!(matches!(err, LinearError::Forbidden { .. }), "{err:?}");
        assert_eq!(requests(&server).await, 1);
        assert_eq!(provider.refused_calls.load(Ordering::SeqCst), 0);
    }

    /// Fails with a 503 once, then hands out `t1`.
    #[derive(Debug, Default)]
    struct FlakyProvider(AtomicUsize);

    impl TokenProvider for FlakyProvider {
        fn credential(&self) -> BoxFuture<'_, Result<Credential, LinearError>> {
            let n = self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    Err(LinearError::HttpError {
                        status: 503,
                        body: "token endpoint down".into(),
                    })
                } else {
                    Ok(Credential::bearer("t1"))
                }
            })
        }
    }

    #[tokio::test]
    async fn provider_failure_on_a_mutation_is_retried_as_nothing_was_sent() {
        let server = server(ok(), ok()).await;
        let client = Client::from_token_provider(Arc::new(FlakyProvider::default()))
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap()
            .with_max_retries(1)
            .recording_waits();
        client
            .execute::<serde_json::Value>(
                "mutation M { issueCreate { success } }",
                serde_json::json!({}),
                "issueCreate",
            )
            .await
            .unwrap();
        assert_eq!(requests(&server).await, 1);
    }

    #[tokio::test]
    async fn provider_error_is_returned() {
        let server = MockServer::start().await;
        let client = Client::from_token_provider(Arc::new(FailingProvider))
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap();
        let err = query(&client).await.unwrap_err();
        assert!(matches!(err, LinearError::AuthConfig(_)), "{err:?}");
        assert_eq!(requests(&server).await, 0);
    }

    // ── File downloads ──────────────────────────────────────────────────────

    fn uploads_client(server: &MockServer, client: Client) -> Client {
        let endpoints = crate::Endpoints::linear()
            .with_uploads_origin(&server.uri())
            .unwrap();
        client.with_endpoints(endpoints)
    }

    #[tokio::test]
    async fn download_sends_bearer_for_oauth_token() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(header("authorization", "Bearer oauth-tok"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1, 2, 3]))
            .mount(&server)
            .await;
        let client = uploads_client(&server, Client::from_oauth_token("oauth-tok").unwrap());
        let url = format!("{}/f", server.uri());
        assert_eq!(
            client.download(&url).bytes().await.unwrap().bytes,
            vec![1, 2, 3]
        );
        let mut out = Vec::new();
        client.download(&url).to_writer(&mut out).await.unwrap();
        assert_eq!(out, vec![1, 2, 3]);
    }

    #[tokio::test]
    async fn download_auth_error_renews_once() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(header("authorization", "Bearer t1"))
            .respond_with(unauthorized())
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(header("authorization", "Bearer t2"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![9]))
            .mount(&server)
            .await;
        let provider = Arc::new(RotatingProvider::default());
        let client = uploads_client(
            &server,
            Client::from_token_provider(provider.clone()).unwrap(),
        );
        let r = client
            .download(&format!("{}/f", server.uri()))
            .bytes()
            .await
            .unwrap();
        assert_eq!(r.bytes, vec![9]);
        assert_eq!(requests(&server).await, 2);
        assert_eq!(provider.renewals.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn download_second_auth_error_is_returned() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(unauthorized())
            .mount(&server)
            .await;
        let provider = Arc::new(RotatingProvider::default());
        let client = uploads_client(&server, Client::from_token_provider(provider).unwrap());
        let err = client
            .download(&format!("{}/f", server.uri()))
            .bytes()
            .await
            .unwrap_err();
        assert!(
            matches!(err, LinearError::HttpError { status: 401, .. }),
            "{err:?}"
        );
        assert_eq!(requests(&server).await, 2);
    }
}

#[cfg(test)]
mod user_agent_tests {
    use super::*;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn sdk() -> String {
        default_user_agent().to_str().unwrap().to_string()
    }

    async fn sent_user_agents(client: Client, server: &MockServer) -> Vec<String> {
        let client = client.with_api_base(&server.uri()).unwrap();
        let _ = client
            .execute::<serde_json::Value>(
                "query { viewer { id } }",
                serde_json::json!({}),
                "viewer",
            )
            .await;
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|r| {
                r.headers
                    .get("user-agent")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    async fn server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "data": { "viewer": { "id": "u" } } })),
            )
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn default_user_agent_is_sdk_only() {
        let s = server().await;
        assert_eq!(
            sent_user_agents(Client::from_token("t").unwrap(), &s).await,
            vec![sdk()]
        );
    }

    #[tokio::test]
    async fn custom_user_agent_prefixes_sdk_token() {
        let s = server().await;
        let c = Client::from_token("t")
            .unwrap()
            .with_user_agent("acme-triage-bot/2.3")
            .unwrap();
        assert_eq!(
            sent_user_agents(c, &s).await,
            vec![format!("acme-triage-bot/2.3 {}", sdk())]
        );
    }

    #[tokio::test]
    async fn user_agent_replaced_not_accumulated() {
        let s = server().await;
        let c = Client::from_token("t")
            .unwrap()
            .with_user_agent("first/1")
            .unwrap()
            .with_user_agent("second/2")
            .unwrap();
        assert_eq!(
            sent_user_agents(c, &s).await,
            vec![format!("second/2 {}", sdk())]
        );
    }

    #[test]
    fn invalid_user_agent_is_config_error() {
        let err = Client::from_token("t")
            .unwrap()
            .with_user_agent("bad\nvalue")
            .unwrap_err();
        assert!(matches!(err, LinearError::Config(_)), "{err:?}");
        for bad in ["café/1", "", "   "] {
            assert!(
                Client::from_token("t")
                    .unwrap()
                    .with_user_agent(bad)
                    .is_err(),
                "{bad:?}"
            );
        }
    }

    #[tokio::test]
    async fn user_agent_beats_custom_client_default_header() {
        let s = server().await;
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("user-agent", reqwest::header::HeaderValue::from_static("x"));
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .build()
            .unwrap();
        let c = Client::from_token("t")
            .unwrap()
            .with_http_client(http)
            .with_user_agent("mine/1")
            .unwrap();
        assert_eq!(
            sent_user_agents(c, &s).await,
            vec![format!("mine/1 {}", sdk())]
        );
    }

    #[tokio::test]
    async fn user_agent_on_file_transfers() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1]))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "fileUpload": { "success": true, "uploadFile": {
                    "uploadUrl": format!("{}/put", server.uri()), "assetUrl": "https://uploads.linear.app/a",
                    "filename": "f", "contentType": "text/plain", "size": 1, "headers": []
                } } }
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let c = Client::from_token("t")
            .unwrap()
            .with_api_base(&server.uri())
            .unwrap()
            .with_user_agent("files/1")
            .unwrap();
        let url = format!("{}/f", server.uri());
        c.download(&url).bytes().await.unwrap();
        c.download(&url).to_writer(&mut Vec::new()).await.unwrap();
        c.upload_file("f", "text/plain", vec![1], false)
            .await
            .unwrap();
        let expected = format!("files/1 {}", sdk());
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 4);
        for r in requests {
            assert_eq!(
                r.headers.get("user-agent").unwrap(),
                expected.as_str(),
                "{}",
                r.method
            );
        }
    }
}
