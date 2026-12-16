//! Error types for the Linear SDK.
//!
//! [`LinearError`] covers authentication failures, HTTP transport errors,
//! GraphQL-level errors, rate limiting, and more.
//!
//! A response is classified by its GraphQL errors' `extensions.code`, then their
//! `extensions.type`, then the HTTP status, whatever the status: never by message text.
//! The only text matches are [`LinearError::is_not_found`] and
//! [`LinearError::is_conflict`], because Linear gives those cases no code of their own.

use serde::{Deserialize, Serialize};
use std::fmt;

/// A single GraphQL error from the API response.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct GraphQLError {
    pub message: String,
    #[serde(default)]
    pub extensions: Option<serde_json::Value>,
    #[serde(default)]
    pub path: Option<Vec<serde_json::Value>>,
}

impl GraphQLError {
    fn extension_str(&self, key: &str) -> Option<&str> {
        self.extensions.as_ref()?.get(key)?.as_str()
    }

    /// Linear's error code (`extensions.code`), e.g. `INPUT_ERROR`, `RATELIMITED`,
    /// `AUTHENTICATION_ERROR`, `FORBIDDEN`, `GRAPHQL_VALIDATION_FAILED`.
    pub fn code(&self) -> Option<&str> {
        self.extension_str("code")
    }

    /// Linear's error type (`extensions.type`), e.g. `"invalid input"`, `"ratelimited"`.
    pub fn error_type(&self) -> Option<&str> {
        self.extension_str("type")
    }

    /// The message Linear says is fit to show a user (`extensions.userPresentableMessage`).
    pub fn user_message(&self) -> Option<&str> {
        self.extension_str("userPresentableMessage")
    }

    /// Whether Linear marks this as the user's error (`extensions.userError == true`).
    pub fn is_user_error(&self) -> bool {
        self.extensions
            .as_ref()
            .and_then(|e| e.get("userError"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// Whether this error is about the whole request, not one field: a rate limit
    /// or a refused credential. A batch never gives such an error to one part.
    pub(crate) fn is_request_level(&self) -> bool {
        self.is_class("RATELIMITED", "ratelimited")
            || self.is_class("AUTHENTICATION_ERROR", "authentication error")
    }

    /// Whether this error has `code` or, failing that, `error_type` (both compared
    /// case-insensitively).
    fn is_class(&self, code: &str, error_type: &str) -> bool {
        self.code().is_some_and(|c| c.eq_ignore_ascii_case(code))
            || self
                .error_type()
                .is_some_and(|t| t.eq_ignore_ascii_case(error_type))
    }
}

/// Errors that can occur when interacting with the Linear API.
///
/// `#[non_exhaustive]`, like its struct variants: match with a wildcard arm and `..`.
#[derive(Debug)]
#[non_exhaustive]
pub enum LinearError {
    /// Authentication failed (invalid, expired or revoked token): code
    /// `AUTHENTICATION_ERROR`, type `authentication error`, or HTTP 401.
    #[non_exhaustive]
    Authentication {
        /// The first such error's user-presentable message, else its message, else the body.
        message: String,
        /// The GraphQL errors, when the body had any.
        errors: Vec<GraphQLError>,
    },
    /// Not allowed (insufficient permissions): code `FORBIDDEN`, type `forbidden`, or HTTP 403.
    #[non_exhaustive]
    Forbidden {
        /// The first such error's user-presentable message, else its message, else the body.
        message: String,
        /// The GraphQL errors, when the body had any.
        errors: Vec<GraphQLError>,
    },
    /// Rate limited: code `RATELIMITED`, type `ratelimited` (Linear sends these with
    /// HTTP 400), or HTTP 429.
    #[non_exhaustive]
    RateLimited {
        /// Seconds to wait, from the `retry-after` header.
        retry_after: Option<f64>,
        /// The first such error's user-presentable message, else its message, else the body.
        message: String,
        /// The GraphQL errors, when the body had any.
        errors: Vec<GraphQLError>,
        /// The HTTP status (400 or 429).
        status: u16,
        /// Linear's rate-limit state from this response's headers (boxed, so every
        /// `LinearError` stays small).
        info: Option<Box<crate::RateLimitInfo>>,
    },
    /// GraphQL errors returned by the API, without a more specific class.
    #[non_exhaustive]
    GraphQL {
        errors: Vec<GraphQLError>,
        /// The operation name, when the query had one.
        query_name: Option<String>,
        /// The HTTP status: 200 for most errors (e.g. `INPUT_ERROR`), 400 for an
        /// invalid document (`GRAPHQL_VALIDATION_FAILED`).
        status: u16,
        /// The data Linear returned next to the errors (a partial result), at the
        /// operation's data path (for a mutation, its entity); HTTP 2xx only, never
        /// `null`. Read it with [`LinearError::partial_data`].
        partial: Option<Box<PartialData>>,
    },
    /// A mutation returned `success: false`.
    #[non_exhaustive]
    MutationFailed {
        /// The mutation field, e.g. `issueCreate`.
        operation: String,
        /// The payload Linear returned.
        payload: serde_json::Value,
    },
    /// Network or HTTP transport error (connect error, timeout, broken connection).
    Network(NetworkError),
    /// Non-2xx HTTP response whose body holds no GraphQL errors.
    #[non_exhaustive]
    HttpError { status: u16, body: String },
    /// The requested data path was not found in the response.
    MissingData(String),
    /// Auth configuration error (no token found).
    AuthConfig(String),
    /// Invalid configuration, e.g. an endpoint URL that isn't https.
    Config(String),
    /// [`Download::linear_only`](crate::helpers::Download::linear_only) refused a URL
    /// outside the uploads origin; no request was sent.
    #[non_exhaustive]
    DownloadRefused {
        /// The refused URL's host, if it had one.
        host: Option<String>,
        /// The only origin allowed (scheme, host and port).
        allowed: String,
    },
    /// A download was larger than [`Client::with_max_download_size`](crate::Client::with_max_download_size)
    /// allows (100 MiB by default).
    #[non_exhaustive]
    DownloadTooLarge {
        /// The limit in bytes.
        limit: u64,
        /// The bytes received (or announced by `Content-Length`) when it was refused.
        received: u64,
    },
    /// Internal error (e.g. runtime creation failure, or a local write error while
    /// streaming a download with `to_writer`).
    Internal(String),
}

impl LinearError {
    /// The GraphQL errors this error carries; empty for variants without them.
    pub fn graphql_errors(&self) -> &[GraphQLError] {
        match self {
            Self::Authentication { errors, .. }
            | Self::Forbidden { errors, .. }
            | Self::RateLimited { errors, .. }
            | Self::GraphQL { errors, .. } => errors,
            _ => &[],
        }
    }

    /// A short, stable name for the variant (`rate_limited`, `graphql`, …), used as
    /// `error.type` in tracing spans.
    #[allow(dead_code)] // Only read by telemetry with the `tracing` feature.
    pub(crate) fn kind_name(&self) -> &'static str {
        match self {
            Self::Authentication { .. } => "authentication",
            Self::Forbidden { .. } => "forbidden",
            Self::RateLimited { .. } => "rate_limited",
            Self::GraphQL { .. } => "graphql",
            Self::MutationFailed { .. } => "mutation_failed",
            Self::Network(_) => "network",
            Self::HttpError { .. } => "http",
            Self::MissingData(_) => "missing_data",
            Self::AuthConfig(_) => "auth_config",
            Self::Config(_) => "config",
            Self::DownloadRefused { .. } => "download_refused",
            Self::DownloadTooLarge { .. } => "download_too_large",
            Self::Internal(_) => "internal",
        }
    }

    /// The data Linear returned next to the errors of a partial result, deserialized
    /// as `T` (the type the call would have returned; for a connection query,
    /// `Connection<Row>`). `None` when there is none; `Some(Err(_))` when it doesn't
    /// fit `T`, typically a non-`Option` field that the failed part set to `null`:
    /// lean types with `Option` fields survive partial results best.
    ///
    /// Only [`LinearError::GraphQL`] carries partial data (a 200 whose errors are
    /// coded `FORBIDDEN` or `AUTHENTICATION_ERROR` is classified as such and keeps
    /// none). **For a mutation, partial data means the write was applied**: Linear
    /// ran it and only part of the returned selection failed.
    ///
    /// ```ignore
    /// match client.issues::<Row>().first(50).send().await {
    ///     Ok(conn) => handle(conn.nodes),
    ///     Err(e) => match e.partial_data::<Connection<Row>>() {
    ///         Some(Ok(conn)) => {
    ///             log::warn!("partial result: {:?}", e.graphql_errors()); // `path` says what failed
    ///             handle(conn.nodes)
    ///         }
    ///         _ => return Err(e),
    ///     },
    /// }
    /// ```
    pub fn partial_data<T: serde::de::DeserializeOwned>(
        &self,
    ) -> Option<Result<T, serde_json::Error>> {
        match self {
            Self::GraphQL {
                partial: Some(data),
                ..
            } => Some(T::deserialize(&data.0)),
            _ => None,
        }
    }

    /// The code (`extensions.code`) of the first GraphQL error that has one.
    pub fn code(&self) -> Option<&str> {
        self.graphql_errors().iter().find_map(|e| e.code())
    }

    /// The HTTP status, when known.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::RateLimited { status, .. }
            | Self::GraphQL { status, .. }
            | Self::HttpError { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// The first user-presentable message (`extensions.userPresentableMessage`).
    pub fn user_message(&self) -> Option<&str> {
        self.graphql_errors().iter().find_map(|e| e.user_message())
    }

    /// When to try again after a rate limit: `retry-after` (from now) if Linear sent
    /// it, else the reset of the used-up budget. `None` for other errors, or when
    /// Linear said neither.
    pub fn retry_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        match self {
            Self::RateLimited {
                retry_after, info, ..
            } => match retry_after.filter(|s| s.is_finite() && *s >= 0.0) {
                Some(secs) => std::time::Duration::try_from_secs_f64(secs)
                    .ok()
                    .and_then(|d| chrono::Duration::from_std(d).ok())
                    .and_then(|d| chrono::Utc::now().checked_add_signed(d)),
                None => info.as_ref().and_then(|i| i.exhausted_until()),
            },
            _ => None,
        }
    }

    /// Whether the request was rate limited ([`LinearError::RateLimited`]).
    pub fn is_rate_limited(&self) -> bool {
        matches!(self, Self::RateLimited { .. })
    }

    /// Whether the entity asked for doesn't exist: a GraphQL error whose message
    /// starts with `Entity not found` (any case), or HTTP 404 (a file download).
    ///
    /// Matches message text: Linear sends `INPUT_ERROR` both for a missing entity
    /// and for bad input, so the code can't tell them apart. The online test
    /// `unknown_issue_is_not_found` pins the text.
    pub fn is_not_found(&self) -> bool {
        if let Self::HttpError { status: 404, .. } = self {
            return true;
        }
        self.graphql_errors().iter().any(|e| {
            e.message
                .get(..16)
                .is_some_and(|p| p.eq_ignore_ascii_case("entity not found"))
        })
    }

    /// Whether an entity with that id or unique key already exists: a GraphQL
    /// error whose message contains `conflict on insert` or `already exists`.
    /// This is what makes a create with a client-chosen `id` idempotent.
    ///
    /// Matches message text: Linear gives these errors no code of their own. The
    /// online test `comment_create` pins the text.
    pub fn is_conflict(&self) -> bool {
        self.graphql_errors().iter().any(|e| {
            let m = e.message.to_lowercase();
            m.contains("conflict on insert") || m.contains("already exists")
        })
    }
}

/// The data of a partial result (see [`LinearError::partial_data`]). Its `Debug`
/// shows only its size: the data can be large, and it's user content (or, for a
/// file upload, a signed URL).
#[derive(Clone, PartialEq)]
pub struct PartialData(pub(crate) serde_json::Value);

impl PartialData {
    /// The raw JSON.
    pub fn value(&self) -> &serde_json::Value {
        &self.0
    }
}

impl fmt::Debug for PartialData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let size = serde_json::to_string(&self.0).map(|s| s.len()).unwrap_or(0);
        write!(f, "PartialData(<{size} bytes>)")
    }
}

/// Raw GraphQL response shape.
#[derive(Deserialize)]
pub(crate) struct GraphQLResponse {
    pub(crate) data: Option<serde_json::Value>,
    pub(crate) errors: Option<Vec<GraphQLError>>,
}

/// Classify a response that isn't a success: one whose body holds GraphQL errors,
/// or whose HTTP status isn't 2xx.
///
/// | Body                                         | Status        | Result           |
/// |----------------------------------------------|---------------|------------------|
/// | an error with code `RATELIMITED` / type `ratelimited` | any  | `RateLimited`    |
/// | an error with code `AUTHENTICATION_ERROR` / type `authentication error` | any | `Authentication` |
/// | an error with code `FORBIDDEN` / type `forbidden` | any      | `Forbidden`      |
/// | other GraphQL errors                         | 401 / 403 / 429 | `Authentication` / `Forbidden` / `RateLimited` |
/// | other GraphQL errors                         | other         | `GraphQL`        |
/// | not JSON, or no errors                       | 401 / 403 / 429 | `Authentication` / `Forbidden` / `RateLimited` |
/// | not JSON, or no errors                       | other         | `HttpError`      |
///
/// `retry_after` on `RateLimited` is left `None`: it comes from a header.
pub(crate) fn classify(status: u16, body: &[u8], query_name: Option<String>) -> LinearError {
    let errors = serde_json::from_slice::<GraphQLResponse>(body)
        .ok()
        .and_then(|r| r.errors)
        .filter(|e| !e.is_empty());
    let text = || String::from_utf8_lossy(body).into_owned();
    let Some(errors) = errors else {
        return match status {
            401 => LinearError::Authentication {
                message: text(),
                errors: Vec::new(),
            },
            403 => LinearError::Forbidden {
                message: text(),
                errors: Vec::new(),
            },
            429 => LinearError::RateLimited {
                retry_after: None,
                message: text(),
                errors: Vec::new(),
                status,
                info: None,
            },
            _ => LinearError::HttpError {
                status,
                body: text(),
            },
        };
    };
    classify_errors(status, errors, query_name)
}

/// [`classify`] for a body that holds `errors` (not empty): by their code or type,
/// then by the status. Also gives a batch part its errors' class.
pub(crate) fn classify_errors(
    status: u16,
    errors: Vec<GraphQLError>,
    query_name: Option<String>,
) -> LinearError {
    let message_of = |code: &str, error_type: &str| -> Option<String> {
        let e = errors.iter().find(|e| e.is_class(code, error_type))?;
        Some(e.user_message().unwrap_or(&e.message).to_string())
    };
    if let Some(message) = message_of("RATELIMITED", "ratelimited") {
        return LinearError::RateLimited {
            retry_after: None,
            message,
            errors,
            status,
            info: None,
        };
    }
    if let Some(message) = message_of("AUTHENTICATION_ERROR", "authentication error") {
        return LinearError::Authentication { message, errors };
    }
    if let Some(message) = message_of("FORBIDDEN", "forbidden") {
        return LinearError::Forbidden { message, errors };
    }
    // No code or type says what the errors are: the status is the last resort.
    let first = || {
        let e = &errors[0];
        e.user_message().unwrap_or(&e.message).to_string()
    };
    match status {
        401 => {
            let message = first();
            return LinearError::Authentication { message, errors };
        }
        403 => {
            let message = first();
            return LinearError::Forbidden { message, errors };
        }
        429 => {
            let message = first();
            return LinearError::RateLimited {
                retry_after: None,
                message,
                errors,
                status,
                info: None,
            };
        }
        _ => {}
    }
    LinearError::GraphQL {
        errors,
        query_name,
        status,
        partial: None,
    }
}

/// Each error as `message at path (extensions)`, joined by `; `.
fn format_errors(errors: &[GraphQLError]) -> String {
    errors
        .iter()
        .map(|e| {
            let mut parts = vec![e.message.clone()];
            if let Some(path) = &e.path {
                let path_str: Vec<String> = path.iter().map(|p| p.to_string()).collect();
                parts.push(format!("at {}", path_str.join(".")));
            }
            if let Some(ext) = &e.extensions {
                parts.push(format!("({})", ext));
            }
            parts.join(" ")
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// `prefix: message`, then the GraphQL errors (with their codes) when there are any.
fn write_classified(
    f: &mut fmt::Formatter<'_>,
    prefix: &str,
    message: &str,
    errors: &[GraphQLError],
) -> fmt::Result {
    write!(f, "{prefix}: {message}")?;
    if !errors.is_empty() {
        write!(f, " [{}]", format_errors(errors))?;
    }
    Ok(())
}

impl fmt::Display for LinearError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authentication { message, errors } => {
                write_classified(f, "Authentication error", message, errors)
            }
            Self::RateLimited {
                message,
                errors,
                retry_after,
                info,
                ..
            } => {
                write_classified(f, "Rate limited", message, errors)?;
                let secs = retry_after.filter(|s| s.is_finite() && *s >= 0.0);
                match (secs, info.as_ref().and_then(|i| i.describe_exhausted())) {
                    (Some(secs), _) => write!(f, " (retry after {secs} s)"),
                    (None, Some(budget)) => write!(f, " ({budget})"),
                    (None, None) => Ok(()),
                }
            }
            Self::Forbidden { message, errors } => {
                write_classified(f, "Forbidden", message, errors)
            }
            Self::Network(e) => write!(f, "{}", e),
            Self::GraphQL {
                errors, query_name, ..
            } => match query_name {
                Some(name) => write!(f, "GraphQL errors in {}: {}", name, format_errors(errors)),
                None => write!(f, "GraphQL errors: {}", format_errors(errors)),
            },
            Self::MutationFailed { operation, payload } => write!(
                f,
                "Mutation '{}' returned success: false: {}",
                operation, payload
            ),
            Self::HttpError { status, body } => {
                write!(f, "HTTP error {}: {}", status, body)
            }
            Self::MissingData(path) => write!(f, "Missing data at path: {}", path),
            Self::AuthConfig(msg) => write!(f, "Auth configuration error: {}", msg),
            Self::Config(msg) => write!(f, "Configuration error: {}", msg),
            Self::DownloadRefused { host, allowed } => write!(
                f,
                "Refused to download from {}: only {} is allowed (linear_only)",
                host.as_deref().unwrap_or("a URL without a host"),
                allowed
            ),
            Self::DownloadTooLarge { limit, received } => write!(
                f,
                "Download exceeds the {}-byte limit (received at least {} bytes); \
                 raise it with Client::with_max_download_size or the download's .max_size(n)",
                limit, received
            ),
            Self::Internal(msg) => write!(f, "Internal error: {}", msg),
        }
    }
}

impl std::error::Error for LinearError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            // The reqwest error itself: `NetworkError` is this error's own detail.
            Self::Network(e) => std::error::Error::source(e),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for LinearError {
    fn from(e: reqwest::Error) -> Self {
        Self::Network(e.into())
    }
}

/// A network or transport failure: lineark's own type, so the error type doesn't
/// change with reqwest's versions. The underlying error is its
/// [`source`](std::error::Error::source).
#[derive(Debug)]
pub struct NetworkError {
    inner: reqwest::Error,
    attempts: u32,
    may_have_applied: bool,
}

impl NetworkError {
    /// Whether the connection couldn't be made (nothing was sent).
    pub fn is_connect(&self) -> bool {
        self.inner.is_connect()
    }

    /// Whether the request timed out.
    pub fn is_timeout(&self) -> bool {
        self.inner.is_timeout()
    }

    /// How many attempts were made (1 without retries).
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// Whether this was a mutation that may still have been applied (it timed out
    /// after being sent). Check before retrying it.
    pub fn may_have_applied(&self) -> bool {
        self.may_have_applied
    }

    /// Record the retries made and whether a write may have been applied.
    pub(crate) fn annotated(mut self, attempts: u32, may_have_applied: bool) -> Self {
        self.attempts = attempts;
        self.may_have_applied = may_have_applied;
        self
    }
}

impl From<reqwest::Error> for NetworkError {
    fn from(inner: reqwest::Error) -> Self {
        Self {
            inner: scrub(inner),
            attempts: 1,
            may_have_applied: false,
        }
    }
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Network error")?;
        if self.attempts > 1 {
            write!(f, " after {} attempts", self.attempts)?;
        }
        write!(f, ": {}", error_chain(&self.inner))?;
        if self.may_have_applied {
            f.write_str("; the write may or may not have been applied; check before retrying")?;
        }
        Ok(())
    }
}

impl std::error::Error for NetworkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.inner)
    }
}

/// Drop the query and fragment of the URL inside a reqwest error: signed upload
/// and download URLs carry their signature there (credentials go too). Scheme, host
/// and path stay. Every
/// reqwest error entering [`LinearError`] passes through here (via [`NetworkError`]).
fn scrub(mut e: reqwest::Error) -> reqwest::Error {
    if let Some(url) = e.url_mut() {
        url.set_query(None);
        url.set_fragment(None);
        let _ = url.set_username("");
        let _ = url.set_password(None);
    }
    e
}

/// `e` followed by its sources, e.g. "error sending request …: tcp connect error: …".
fn error_chain(e: &(dyn std::error::Error + 'static)) -> String {
    let mut out = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        let text = s.to_string();
        if !out.contains(&text) {
            out.push_str(": ");
            out.push_str(&text);
        }
        source = s.source();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn gql(message: &str, extensions: Option<serde_json::Value>) -> GraphQLError {
        GraphQLError {
            message: message.to_string(),
            extensions,
            path: None,
        }
    }

    fn body(errors: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&json!({ "data": null, "errors": errors })).unwrap()
    }

    // ── classify ────────────────────────────────────────────────────────────

    #[test]
    fn classify_validation_error_on_400_is_graphql() {
        let b = body(json!([{
            "message": "Cannot query field \"idd\" on type \"User\".",
            "extensions": { "code": "GRAPHQL_VALIDATION_FAILED" }
        }]));
        let e = classify(400, &b, Some("Viewer".into()));
        assert!(matches!(
            &e,
            LinearError::GraphQL { status: 400, query_name: Some(n), .. } if n == "Viewer"
        ));
        assert_eq!(e.code(), Some("GRAPHQL_VALIDATION_FAILED"));
        assert_eq!(e.status(), Some(400));
    }

    #[test]
    fn classify_ratelimited_code_on_400() {
        let b = body(json!([{
            "message": "Rate limit exceeded",
            "extensions": { "code": "RATELIMITED", "userPresentableMessage": "Slow down." }
        }]));
        let e = classify(400, &b, None);
        assert!(
            matches!(&e, LinearError::RateLimited { status: 400, retry_after: None, message, .. } if message == "Slow down.")
        );
        assert!(e.is_rate_limited());
    }

    #[test]
    fn ratelimited_type_without_code_is_rate_limited() {
        let b = body(json!([{ "message": "x", "extensions": { "type": "Ratelimited" } }]));
        assert!(classify(400, &b, None).is_rate_limited());
    }

    #[test]
    fn classify_priority_rate_limit_then_auth_then_forbidden() {
        let b = body(json!([
            { "message": "f", "extensions": { "code": "FORBIDDEN" } },
            { "message": "a", "extensions": { "code": "AUTHENTICATION_ERROR" } },
            { "message": "r", "extensions": { "code": "RATELIMITED" } }
        ]));
        assert!(classify(200, &b, None).is_rate_limited());
        let b = body(json!([
            { "message": "f", "extensions": { "code": "FORBIDDEN" } },
            { "message": "a", "extensions": { "code": "AUTHENTICATION_ERROR" } }
        ]));
        assert!(matches!(
            classify(200, &b, None),
            LinearError::Authentication { message, errors, .. } if message == "a" && errors.len() == 2
        ));
        let b = body(json!([
            { "message": "i", "extensions": { "code": "INPUT_ERROR" } },
            { "message": "f", "extensions": { "type": "forbidden" } }
        ]));
        assert!(
            matches!(classify(200, &b, None), LinearError::Forbidden { message, .. } if message == "f")
        );
    }

    #[test]
    fn classify_plain_bodies_by_status() {
        assert!(matches!(
            classify(401, b"nope", None),
            LinearError::Authentication { message, errors, .. } if message == "nope" && errors.is_empty()
        ));
        assert!(matches!(
            classify(403, b"", None),
            LinearError::Forbidden { .. }
        ));
        assert!(matches!(
            classify(429, b"slow", None),
            LinearError::RateLimited { status: 429, .. }
        ));
        assert!(matches!(
            classify(502, b"<html>bad gateway</html>", None),
            LinearError::HttpError { status: 502, body } if body.contains("bad gateway")
        ));
        // JSON without errors is still classified by status.
        assert!(matches!(
            classify(500, br#"{"data":null}"#, None),
            LinearError::HttpError { status: 500, .. }
        ));
        assert!(matches!(
            classify(500, br#"{"errors":[]}"#, None),
            LinearError::HttpError { status: 500, .. }
        ));
    }

    #[test]
    fn classify_uncoded_errors_fall_back_to_status() {
        let b = body(json!([{ "message": "Too many requests" }]));
        assert!(matches!(
            classify(429, &b, None),
            LinearError::RateLimited { status: 429, message, errors, .. } if message == "Too many requests" && errors.len() == 1
        ));
        assert!(matches!(
            classify(401, &b, None),
            LinearError::Authentication { .. }
        ));
        assert!(matches!(
            classify(403, &b, None),
            LinearError::Forbidden { .. }
        ));
        assert!(matches!(
            classify(400, &b, None),
            LinearError::GraphQL { status: 400, .. }
        ));
    }

    #[test]
    fn classified_display_keeps_raw_errors_and_codes() {
        let b = body(json!([{
            "message": "App user not valid",
            "extensions": { "code": "FORBIDDEN", "userPresentableMessage": "Not allowed." }
        }]));
        let text = classify(200, &b, None).to_string();
        assert!(text.starts_with("Forbidden: Not allowed. ["), "{text}");
        assert!(text.contains("App user not valid"), "{text}");
        assert!(text.contains("FORBIDDEN"), "{text}");
    }

    #[test]
    fn classify_never_reads_message_text() {
        let b = body(json!([{ "message": "You are unauthorized to delete this comment" }]));
        assert!(matches!(
            classify(200, &b, None),
            LinearError::GraphQL { status: 200, .. }
        ));
    }

    // ── helpers ─────────────────────────────────────────────────────────────

    #[test]
    fn graphql_error_helpers() {
        let e = gql(
            "Entity not found: Issue",
            Some(json!({
                "code": "INPUT_ERROR",
                "type": "invalid input",
                "userError": true,
                "userPresentableMessage": "Could not find referenced Issue."
            })),
        );
        assert_eq!(e.code(), Some("INPUT_ERROR"));
        assert_eq!(e.error_type(), Some("invalid input"));
        assert_eq!(e.user_message(), Some("Could not find referenced Issue."));
        assert!(e.is_user_error());
        let bare = gql("x", None);
        assert_eq!(bare.code(), None);
        assert!(!bare.is_user_error());
    }

    #[test]
    fn not_found_and_conflict_helpers() {
        let err = |m: &str| LinearError::GraphQL {
            errors: vec![gql(m, None)],
            query_name: None,
            status: 200,
            partial: None,
        };
        assert!(err("Entity not found: Issue").is_not_found());
        assert!(err("entity NOT found").is_not_found());
        assert!(!err("Something about an entity not found later").is_not_found());
        assert!(LinearError::HttpError {
            status: 404,
            body: String::new()
        }
        .is_not_found());
        assert!(err("conflict on insert of Comment").is_conflict());
        assert!(err("Entity Comment with id 1f2e already exists").is_conflict());
        assert!(!err("Entity not found: Issue").is_conflict());
        assert!(!LinearError::MissingData("conflict on insert".into()).is_conflict());
        assert_eq!(err("x").graphql_errors().len(), 1);
        assert!(LinearError::AuthConfig(String::new())
            .graphql_errors()
            .is_empty());
        assert_eq!(LinearError::AuthConfig(String::new()).status(), None);
    }

    #[test]
    fn retry_at_never_panics_on_huge_retry_after() {
        for secs in [1e13, 1e20, f64::MAX] {
            let err = LinearError::RateLimited {
                retry_after: Some(secs),
                message: String::new(),
                errors: vec![],
                status: 429,
                info: None,
            };
            assert_eq!(err.retry_at(), None, "{secs}");
        }
    }

    // ── Display ─────────────────────────────────────────────────────────────

    #[test]
    fn error_display_formats() {
        let cases: Vec<(LinearError, &str)> = vec![
            (
                LinearError::Authentication {
                    message: "Invalid token".into(),
                    errors: vec![],
                },
                "Authentication error: Invalid token",
            ),
            (
                LinearError::Forbidden {
                    message: "not allowed".into(),
                    errors: vec![],
                },
                "Forbidden: not allowed",
            ),
            (
                LinearError::RateLimited {
                    retry_after: Some(30.0),
                    message: "Too many requests".into(),
                    errors: vec![],
                    status: 429,
                    info: None,
                },
                "Rate limited: Too many requests (retry after 30 s)",
            ),
            (
                LinearError::GraphQL {
                    errors: vec![gql("Field not found", None)],
                    query_name: None,
                    status: 200,
                    partial: None,
                },
                "GraphQL errors: Field not found",
            ),
            (
                LinearError::MutationFailed {
                    operation: "issueCreate".into(),
                    payload: json!({ "success": false }),
                },
                "Mutation 'issueCreate' returned success: false: {\"success\":false}",
            ),
            (
                LinearError::HttpError {
                    status: 500,
                    body: "Internal Server Error".into(),
                },
                "HTTP error 500: Internal Server Error",
            ),
            (
                LinearError::MissingData("No 'viewer' in response data".into()),
                "Missing data at path: No 'viewer' in response data",
            ),
            (
                LinearError::AuthConfig("Token file not found".into()),
                "Auth configuration error: Token file not found",
            ),
            (
                LinearError::Internal("Failed to create tokio runtime: foo".into()),
                "Internal error: Failed to create tokio runtime: foo",
            ),
        ];
        for (err, want) in cases {
            assert_eq!(err.to_string(), want);
        }
    }

    #[test]
    fn display_graphql_error_with_extensions() {
        let err = LinearError::GraphQL {
            errors: vec![gql("Error", Some(json!({"code": "VALIDATION"})))],
            query_name: None,
            status: 200,
            partial: None,
        };
        let display = err.to_string();
        assert!(display.contains("Error"));
        assert!(display.contains("VALIDATION"));
    }

    #[test]
    fn display_graphql_error_multiple() {
        let err = LinearError::GraphQL {
            errors: vec![gql("Error 1", None), gql("Error 2", None)],
            query_name: None,
            status: 200,
            partial: None,
        };
        let display = err.to_string();
        assert!(display.contains("Error 1"));
        assert!(display.contains("Error 2"));
        assert!(display.contains("; "));
    }

    #[test]
    fn display_graphql_error_with_query_name() {
        let err = LinearError::GraphQL {
            errors: vec![GraphQLError {
                message: "Internal server error".to_string(),
                extensions: None,
                path: Some(vec![
                    json!("viewer"),
                    json!("drafts"),
                    json!("nodes"),
                    json!(0),
                    json!("customerNeed"),
                ]),
            }],
            query_name: Some("Viewer".to_string()),
            status: 200,
            partial: None,
        };
        let display = err.to_string();
        assert!(display.contains("in Viewer"));
        assert!(display.contains("at \"viewer\""));
        assert!(display.contains("\"customerNeed\""));
    }

    #[test]
    fn graphql_error_deserializes() {
        let json = r#"{"message": "Something failed", "extensions": {"code": "BAD_INPUT"}}"#;
        let err: GraphQLError = serde_json::from_str(json).unwrap();
        assert_eq!(err.message, "Something failed");
        assert_eq!(err.code(), Some("BAD_INPUT"));
    }

    #[test]
    fn graphql_error_deserializes_without_extensions() {
        let json = r#"{"message": "Something failed"}"#;
        let err: GraphQLError = serde_json::from_str(json).unwrap();
        assert_eq!(err.message, "Something failed");
        assert!(err.extensions.is_none());
    }

    #[test]
    fn graphql_error_serializes() {
        let json = serde_json::to_value(gql("test", None)).unwrap();
        assert_eq!(json["message"], "test");
    }

    #[test]
    fn linear_error_is_std_error_without_source() {
        let err = LinearError::AuthConfig("test".to_string());
        let dyn_err: &dyn std::error::Error = &err;
        assert!(dyn_err.source().is_none());
    }
}
