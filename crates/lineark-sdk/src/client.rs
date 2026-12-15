//! Async Linear API client.
//!
//! The primary entry point for interacting with Linear's GraphQL API.
//! Construct a [`Client`] via [`Client::from_token`], [`Client::from_env`],
//! or [`Client::from_token_file`], then call generated query and mutation
//! methods.

use crate::auth;
use crate::error::{self, GraphQLResponse, LinearError};
use crate::pagination::Connection;
use crate::retry;
use serde::de::DeserializeOwned;
use std::path::Path;
use std::time::Duration;

const LINEAR_API_URL: &str = "https://api.linear.app/graphql";

/// Default time limit for establishing a connection.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default time limit for a whole GraphQL request, response included.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// The Linear API client.
#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    token: String,
    base_url: String,
    timeout: Duration,
    max_retries: u32,
    /// When set (tests only), waits between attempts are recorded instead of slept.
    #[cfg(test)]
    recorded_waits: Option<std::sync::Arc<std::sync::Mutex<Vec<Duration>>>>,
}

/// HTTP client with a connect timeout, and a read timeout so a stalled transfer
/// (GraphQL, upload or download) can't hang forever. The overall limit is set per
/// GraphQL request, so a large upload or download that keeps making progress isn't
/// cut off.
fn build_http(read_timeout: Duration) -> Result<reqwest::Client, LinearError> {
    reqwest::Client::builder()
        .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
        .read_timeout(read_timeout)
        .build()
        .map_err(|e| LinearError::Internal(format!("Failed to build HTTP client: {e}")))
}

/// The operation name of a GraphQL document (`"query Viewer { … }"` → `Viewer`).
pub(crate) fn operation_name_of(query: &str) -> Option<String> {
    query
        .trim_start()
        .strip_prefix("query ")
        .or_else(|| query.trim_start().strip_prefix("mutation "))
        .and_then(|rest| rest.split(['(', ' ', '{']).next())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

impl Client {
    /// Create a client with an explicit API token.
    pub fn from_token(token: impl Into<String>) -> Result<Self, LinearError> {
        let token = token.into();
        if token.is_empty() {
            return Err(LinearError::AuthConfig("Token cannot be empty".to_string()));
        }
        Ok(Self {
            http: build_http(DEFAULT_TIMEOUT)?,
            token,
            base_url: LINEAR_API_URL.to_string(),
            timeout: DEFAULT_TIMEOUT,
            max_retries: 0,
            #[cfg(test)]
            recorded_waits: None,
        })
    }

    /// Set the time limit for a whole GraphQL request (default: 60 s).
    ///
    /// File uploads and downloads aren't limited in total, only when no data
    /// arrives for this long.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        if let Ok(http) = build_http(timeout) {
            self.http = http;
        }
        self
    }

    /// Retry transient failures up to `n` times, waiting 1, 3, 9, … seconds
    /// (default: 0, no retries).
    ///
    /// Connect errors are retried for every request, since nothing was sent, and
    /// HTTP 429 after its `retry-after` (capped at 60 s). Timeouts and HTTP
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

    /// Execute a GraphQL query and extract a single object from the response.
    ///
    /// Transient failures are retried as configured by [`with_max_retries`](Self::with_max_retries).
    pub async fn execute<T: DeserializeOwned>(
        &self,
        query: &str,
        variables: serde_json::Value,
        data_path: &str,
    ) -> Result<T, LinearError> {
        let is_mutation = retry::is_mutation(query);
        let mut attempt = 0;
        loop {
            let err = match self.execute_once(query, &variables, data_path).await {
                Ok(v) => return Ok(v),
                Err(e) => e,
            };
            let wait = retry::retry_decision(&err, is_mutation, attempt)
                .filter(|_| attempt < self.max_retries);
            match wait {
                Some(wait) => {
                    self.wait(wait).await;
                    attempt += 1;
                }
                None if self.max_retries == 0 => return Err(err),
                None => return Err(retry::annotate(err, attempt + 1, is_mutation)),
            }
        }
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

    /// Send one GraphQL request, without retries.
    async fn execute_once<T: DeserializeOwned>(
        &self,
        query: &str,
        variables: &serde_json::Value,
        data_path: &str,
    ) -> Result<T, LinearError> {
        let body = serde_json::json!({
            "query": query,
            "variables": variables,
        });

        let response = self
            .http
            .post(&self.base_url)
            .header("Authorization", &self.token)
            .header("Content-Type", "application/json")
            .header(
                "User-Agent",
                format!("lineark-sdk/{}", env!("CARGO_PKG_VERSION")),
            )
            .timeout(self.timeout)
            .json(&body)
            .send()
            .await?;

        let status = response.status();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<f64>().ok());
        let bytes = response.bytes().await?;

        // Parse first, then classify: Linear sends structured errors with 4xx too.
        let parsed = serde_json::from_slice::<GraphQLResponse>(&bytes);
        let has_errors =
            matches!(&parsed, Ok(r) if r.errors.as_ref().is_some_and(|e| !e.is_empty()));
        if has_errors || !status.is_success() {
            let mut err = error::classify(status.as_u16(), &bytes, operation_name_of(query));
            if let LinearError::RateLimited {
                retry_after: ra, ..
            } = &mut err
            {
                *ra = retry_after;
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

        let value = data
            .get(data_path)
            .ok_or_else(|| {
                LinearError::MissingData(format!("No '{}' in response data", data_path))
            })?
            .clone();

        serde_json::from_value(value).map_err(|e| {
            LinearError::MissingData(format!("Failed to deserialize '{}': {}", data_path, e))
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
    /// 2. Checks the `success` field — returns an error if false
    /// 3. Extracts and deserializes `payload[entity_field]` as `T`
    pub(crate) async fn execute_mutation<T: DeserializeOwned>(
        &self,
        query: &str,
        variables: serde_json::Value,
        data_path: &str,
        entity_field: &str,
    ) -> Result<T, LinearError> {
        let payload = self
            .execute::<serde_json::Value>(query, variables, data_path)
            .await?;

        // Check success field.
        if payload.get("success").and_then(|v| v.as_bool()) != Some(true) {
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

    /// Execute a mutation that returns only a payload (deletes, archives, …) and
    /// return the payload. A present `"success": false` is
    /// [`LinearError::MutationFailed`].
    pub(crate) async fn execute_payload(
        &self,
        query: &str,
        variables: serde_json::Value,
        data_path: &str,
    ) -> Result<serde_json::Value, LinearError> {
        let payload = self
            .execute::<serde_json::Value>(query, variables, data_path)
            .await?;
        if payload.get("success").and_then(|v| v.as_bool()) == Some(false) {
            return Err(LinearError::MutationFailed {
                operation: data_path.to_string(),
                payload,
            });
        }
        Ok(payload)
    }

    /// Access the underlying HTTP client.
    ///
    /// Used internally by [`helpers`](crate::helpers) for file download/upload
    /// operations that go outside the GraphQL API.
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    /// Override the base URL (for testing against mock servers).
    #[cfg(test)]
    pub(crate) fn with_base_url(mut self, url: String) -> Self {
        self.base_url = url;
        self
    }

    /// Allow integration tests (in tests/ directory) to set base URL.
    #[doc(hidden)]
    pub fn set_base_url(&mut self, url: String) {
        self.base_url = url;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn from_token_valid() {
        let client = Client::from_token("lin_api_test123").unwrap();
        assert_eq!(client.token, "lin_api_test123");
        assert_eq!(client.base_url, LINEAR_API_URL);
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
            .with_base_url(server.uri());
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
            .with_base_url(server.uri());
        let err = client
            .execute_mutation::<serde_json::Value>(
                "mutation IssueCreate { issueCreate { success issue { id } } }",
                serde_json::json!({}),
                "issueCreate",
                "issue",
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
            .with_base_url(server.uri());

        let result = client
            .execute::<serde_json::Value>("query { foo }", serde_json::json!({}), "foo")
            .await;

        assert!(matches!(result, Err(LinearError::GraphQL { .. })));
    }

    #[test]
    fn operation_names() {
        assert_eq!(
            operation_name_of("query Viewer { viewer { id } }").as_deref(),
            Some("Viewer")
        );
        assert_eq!(
            operation_name_of("  mutation IssueCreate($input: IssueCreateInput!) { x }").as_deref(),
            Some("IssueCreate")
        );
        assert_eq!(operation_name_of("query { viewer { id } }"), None);
        assert_eq!(operation_name_of("{ viewer { id } }"), None);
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
            .with_base_url(server.uri());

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
            .with_base_url(server.uri());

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
            .with_base_url(server.uri());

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
            .with_base_url(server.uri());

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
            .with_base_url(server.uri());

        let result: serde_json::Value = client
            .execute("query { viewer { id } }", serde_json::json!({}), "viewer")
            .await
            .unwrap();

        assert_eq!(result["id"], "1");
    }
}
