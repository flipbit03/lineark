//! Retries for transient failures, opt-in via [`Client::with_max_retries`](crate::Client::with_max_retries).
//!
//! | Failure                               | Query | Mutation |
//! |---------------------------------------|-------|----------|
//! | connect error (nothing was sent)      | retry | retry    |
//! | rate limited (HTTP 429, or `RATELIMITED` with HTTP 400) | wait `retry-after`, else until the used-up budget resets, else back off; a wait over 60 s is not made: the error comes back at once with `retry_at()` | same |
//! | timeout, HTTP 502/503/504 (with or without a GraphQL body) | retry | no retry: the write may have happened |
//! | anything else                         | no retry | no retry |

use crate::document::OperationKind;
use crate::error::LinearError;
use std::time::Duration;

/// Longest single wait between attempts.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// How long to wait before retrying after `err`, or `None` when it must not be
/// retried. `attempt` is the number of retries already made (0 after the first
/// failure), giving waits of 1, 3, 9, … seconds.
pub(crate) fn retry_decision(
    err: &LinearError,
    kind: OperationKind,
    attempt: u32,
) -> Option<Duration> {
    let is_mutation = kind == OperationKind::Mutation;
    let backoff = Duration::from_secs(3u64.saturating_pow(attempt)).min(MAX_WAIT);
    match err {
        LinearError::Network(e) if e.is_connect() => Some(backoff),
        LinearError::RateLimited {
            retry_after, info, ..
        } => crate::rate_limit::rate_limit_wait(
            info.as_deref(),
            *retry_after,
            chrono::Utc::now(),
            backoff,
        ),
        LinearError::Network(e) if e.is_timeout() && !is_mutation => Some(backoff),
        _ if matches!(err.status(), Some(502..=504)) && !is_mutation => Some(backoff),
        _ => None,
    }
}

/// Add what the caller needs to know to a final error: how many attempts were
/// made, and whether a failed write may still have been applied. Variants are
/// kept: a network error records both in its [`NetworkError`](crate::error::NetworkError),
/// text variants get them appended (a GraphQL error on its last message).
pub(crate) fn annotate(err: LinearError, attempts: u32, kind: OperationKind) -> LinearError {
    let may_have_applied = kind == OperationKind::Mutation
        && match &err {
            LinearError::Network(e) => e.is_timeout() && !e.is_connect(),
            _ => err.status().is_some_and(|s| s >= 500),
        };
    let note = if may_have_applied {
        "; the write may or may not have been applied; check before retrying"
    } else {
        ""
    };
    if attempts <= 1 && !may_have_applied {
        return err;
    }
    let count = if attempts > 1 {
        format!(" (after {attempts} attempts)")
    } else {
        String::new()
    };
    let mut err = match err {
        LinearError::Network(e) => {
            return LinearError::Network(e.annotated(attempts, may_have_applied))
        }
        other => other,
    };
    match &mut err {
        LinearError::HttpError { body, .. } => {
            *body = if body.is_empty() {
                format!("{count}{note}")
                    .trim_start_matches([' ', ';'])
                    .to_string()
            } else {
                format!("{body}{count}{note}")
            };
        }
        LinearError::RateLimited { message, .. } => message.push_str(&count),
        LinearError::GraphQL { errors, .. } => {
            if let Some(last) = errors.last_mut() {
                last.message.push_str(&format!("{count}{note}"));
            }
        }
        _ => {}
    }
    err
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::document_head;
    use crate::document::OperationKind::{Mutation, Query};
    use crate::Client;
    use std::time::Duration;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, Respond, ResponseTemplate};

    const QUERY: &str = "query Viewer { viewer { id } }";
    const MUTATION: &str = "mutation IssueCreate { issueCreate { success } }";

    /// Responds with each template in turn, repeating the last one.
    struct Sequence(std::sync::Mutex<Vec<ResponseTemplate>>);

    impl Respond for Sequence {
        fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
            let mut v = self.0.lock().unwrap();
            if v.len() > 1 {
                v.remove(0)
            } else {
                v[0].clone()
            }
        }
    }

    fn ok() -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "viewer": { "id": "1" }, "issueCreate": { "success": true } }
        }))
    }

    async fn server(responses: Vec<ResponseTemplate>) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(Sequence(std::sync::Mutex::new(responses)))
            .mount(&server)
            .await;
        server
    }

    fn client(url: String, retries: u32) -> Client {
        Client::from_token("token")
            .unwrap()
            .with_api_base(&url)
            .unwrap()
            .with_max_retries(retries)
            .recording_waits()
    }

    async fn requests(server: &MockServer) -> usize {
        server.received_requests().await.unwrap().len()
    }

    async fn run(c: &Client, query: &str) -> Result<serde_json::Value, LinearError> {
        let path = if document_head(query).kind == Mutation {
            "issueCreate"
        } else {
            "viewer"
        };
        c.execute::<serde_json::Value>(query, serde_json::json!({}), path)
            .await
    }

    /// A real connect error: a port that is bound but not listening.
    async fn connect_error() -> LinearError {
        let (url, _held) = closed_port();
        let c = client(url, 0);
        run(&c, QUERY).await.unwrap_err()
    }

    /// The URL of a port connections are refused on, and the socket that holds it.
    /// The socket is bound but never listens: binding reserves the port (a port
    /// released right away could be taken by a parallel test's server before the
    /// request), and without `listen` every connect is refused. Keep it alive.
    fn closed_port() -> (String, tokio::net::TcpSocket) {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let port = socket.local_addr().unwrap().port();
        (format!("http://127.0.0.1:{port}"), socket)
    }

    async fn timeout_error() -> LinearError {
        let s = server(vec![ok().set_delay(Duration::from_secs(5))]).await;
        let c = client(s.uri(), 0).with_timeout(Duration::from_millis(100));
        run(&c, QUERY).await.unwrap_err()
    }

    fn http(status: u16) -> LinearError {
        LinearError::HttpError {
            status,
            body: String::new(),
        }
    }

    fn rate_limited(retry_after: Option<f64>) -> LinearError {
        LinearError::RateLimited {
            retry_after,
            message: String::new(),
            errors: vec![],
            status: 429,
            info: None,
        }
    }

    fn graphql(status: u16) -> LinearError {
        LinearError::GraphQL {
            errors: vec![],
            query_name: None,
            status,
            partial: None,
        }
    }

    // ── retry_decision: every row of the table ──────────────────────────────

    #[tokio::test]
    async fn decision_connect_error_retries_both() {
        let e = connect_error().await;
        assert!(matches!(&e, LinearError::Network(n) if n.is_connect()));
        assert_eq!(retry_decision(&e, Query, 0), Some(Duration::from_secs(1)));
        assert_eq!(
            retry_decision(&e, Mutation, 1),
            Some(Duration::from_secs(3))
        );
    }

    #[tokio::test]
    async fn decision_timeout_retries_query_only() {
        let e = timeout_error().await;
        assert!(matches!(&e, LinearError::Network(n) if n.is_timeout()));
        assert_eq!(retry_decision(&e, Query, 2), Some(Duration::from_secs(9)));
        assert_eq!(retry_decision(&e, Mutation, 0), None);
    }

    #[test]
    fn decision_429_uses_retry_after_capped() {
        let two = Some(Duration::from_secs(2));
        assert_eq!(retry_decision(&rate_limited(Some(2.0)), Query, 0), two);
        assert_eq!(retry_decision(&rate_limited(Some(2.0)), Mutation, 0), two);
        // A retry-after past the 60 s cap isn't waited for: no retry.
        assert_eq!(retry_decision(&rate_limited(Some(600.0)), Query, 0), None);
        let sixty = Some(Duration::from_secs(60));
        assert_eq!(retry_decision(&rate_limited(Some(60.0)), Query, 0), sixty);
        // No (or a nonsense) retry-after falls back to the backoff.
        let one = Some(Duration::from_secs(1));
        assert_eq!(retry_decision(&rate_limited(None), Query, 0), one);
        assert_eq!(retry_decision(&rate_limited(Some(-1.0)), Mutation, 0), one);
    }

    #[test]
    fn decision_gateway_errors_retry_query_only() {
        for status in [502, 503, 504] {
            assert_eq!(
                retry_decision(&http(status), Query, 0),
                Some(Duration::from_secs(1))
            );
            assert_eq!(retry_decision(&http(status), Mutation, 0), None);
            // A gateway error with a GraphQL body is retried the same way.
            assert_eq!(
                retry_decision(&graphql(status), Query, 0),
                Some(Duration::from_secs(1))
            );
            assert_eq!(retry_decision(&graphql(status), Mutation, 0), None);
        }
    }

    #[test]
    fn decision_everything_else_is_final() {
        for e in [
            http(500),
            http(400),
            LinearError::Authentication {
                message: String::new(),
                errors: vec![],
            },
            LinearError::Forbidden {
                message: String::new(),
                errors: vec![],
            },
            LinearError::MissingData(String::new()),
            graphql(200),
            graphql(400),
            graphql(500),
        ] {
            assert_eq!(retry_decision(&e, Query, 0), None, "{e:?}");
            assert_eq!(retry_decision(&e, Mutation, 0), None, "{e:?}");
        }
    }

    #[test]
    fn backoff_grows_and_caps() {
        let e = http(503);
        let waits: Vec<_> = (0..5)
            .map(|a| retry_decision(&e, Query, a).unwrap().as_secs())
            .collect();
        assert_eq!(waits, vec![1, 3, 9, 27, 60]);
    }

    // ── execute with retries (no test really sleeps: waits are recorded) ────

    #[tokio::test]
    async fn query_survives_two_503s() {
        let s = server(vec![
            ResponseTemplate::new(503),
            ResponseTemplate::new(503),
            ok(),
        ])
        .await;
        let c = client(s.uri(), 3);
        let v = run(&c, QUERY).await.unwrap();
        assert_eq!(v["id"], "1");
        assert_eq!(requests(&s).await, 3);
        assert_eq!(
            c.recorded_waits(),
            vec![Duration::from_secs(1), Duration::from_secs(3)]
        );
    }

    #[tokio::test]
    async fn mutation_503_is_not_retried() {
        let s = server(vec![ResponseTemplate::new(503), ok()]).await;
        let c = client(s.uri(), 3);
        let err = run(&c, MUTATION).await.unwrap_err();
        assert_eq!(requests(&s).await, 1);
        assert!(matches!(err, LinearError::HttpError { status: 503, .. }));
        assert!(
            err.to_string()
                .contains("the write may or may not have been applied; check before retrying"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn ratelimited_400_is_retried() {
        let limited = ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "errors": [{ "message": "Rate limit exceeded", "extensions": { "code": "RATELIMITED" } }]
        }));
        let s = server(vec![limited, ok()]).await;
        let c = client(s.uri(), 1);
        let v = run(&c, MUTATION).await.unwrap();
        assert_eq!(v["success"], true);
        assert_eq!(requests(&s).await, 2);
    }

    #[tokio::test]
    async fn uncoded_json_429_is_retried() {
        let limited = ResponseTemplate::new(429)
            .set_body_json(serde_json::json!({ "errors": [{ "message": "Too many requests" }] }));
        let s = server(vec![limited, ok()]).await;
        let c = client(s.uri(), 1);
        run(&c, QUERY).await.unwrap();
        assert_eq!(requests(&s).await, 2);
    }

    #[tokio::test]
    async fn json_503_is_retried_for_query_not_mutation() {
        let unavailable = || {
            ResponseTemplate::new(503).set_body_json(serde_json::json!({
                "errors": [{ "message": "Service unavailable" }]
            }))
        };
        let s = server(vec![unavailable(), ok()]).await;
        let c = client(s.uri(), 1);
        run(&c, QUERY).await.unwrap();
        assert_eq!(requests(&s).await, 2);

        let s = server(vec![unavailable(), ok()]).await;
        let c = client(s.uri(), 1);
        let err = run(&c, MUTATION).await.unwrap_err();
        assert_eq!(requests(&s).await, 1);
        assert!(
            matches!(err, LinearError::GraphQL { status: 503, .. }),
            "{err:?}"
        );
        assert!(
            err.to_string()
                .contains("the write may or may not have been applied"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn commented_mutation_is_not_retried_after_503() {
        let s = server(vec![ResponseTemplate::new(503), ok()]).await;
        let c = client(s.uri(), 3);
        let err = c
            .execute::<serde_json::Value>(
                "# c\nmutation M { issueCreate { success } }",
                serde_json::json!({}),
                "issueCreate",
            )
            .await
            .unwrap_err();
        assert_eq!(requests(&s).await, 1);
        assert!(err.to_string().contains("may or may not"), "{err}");
    }

    #[tokio::test]
    async fn fragment_first_mutation_is_not_retried_after_timeout() {
        let s = server(vec![ok().set_delay(Duration::from_secs(5))]).await;
        let c = client(s.uri(), 3).with_timeout(Duration::from_millis(100));
        let err = c
            .execute::<serde_json::Value>(
                "fragment C on Comment { id } \
                 mutation M { commentCreate(input: { body: \"{\" }) { comment { ...C } } }",
                serde_json::json!({}),
                "commentCreate",
            )
            .await
            .unwrap_err();
        assert_eq!(requests(&s).await, 1);
        assert!(err.to_string().contains("may or may not"), "{err}");
    }

    #[tokio::test]
    async fn generated_query_still_retried() {
        let s = server(vec![
            ResponseTemplate::new(503),
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "teams": { "nodes": [], "pageInfo": { "hasNextPage": false, "endCursor": null } } }
            })),
        ])
        .await;
        let c = client(s.uri(), 1);
        let conn = c
            .teams::<crate::generated::types::Team>()
            .send()
            .await
            .unwrap();
        assert!(conn.nodes.is_empty());
        assert_eq!(requests(&s).await, 2);
    }

    #[tokio::test]
    async fn error_names_operation_after_fragment() {
        let s = server(vec![ResponseTemplate::new(200).set_body_json(
            serde_json::json!({
                "data": null, "errors": [{ "message": "boom" }]
            }),
        )])
        .await;
        let err = client(s.uri(), 0)
            .execute::<serde_json::Value>(
                "fragment V on User { id } query Q { viewer { ...V } }",
                serde_json::json!({}),
                "viewer",
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&err, LinearError::GraphQL { query_name: Some(n), .. } if n == "Q"),
            "{err:?}"
        );
    }

    /// Rate-limit headers with the complexity budget at `remaining`, resetting
    /// `reset_in` from now.
    fn with_budget(
        template: ResponseTemplate,
        remaining: u64,
        reset_in: chrono::Duration,
    ) -> (ResponseTemplate, chrono::DateTime<chrono::Utc>) {
        let reset = chrono::Utc::now() + reset_in;
        let ms = reset.timestamp_millis().to_string();
        let t = template
            .append_header("X-RateLimit-Requests-Limit", "5000")
            .append_header("X-RateLimit-Requests-Remaining", "4000")
            .append_header("X-RateLimit-Requests-Reset", ms.as_str())
            .append_header("X-RateLimit-Complexity-Limit", "3000000")
            .append_header(
                "X-RateLimit-Complexity-Remaining",
                remaining.to_string().as_str(),
            )
            .append_header("X-RateLimit-Complexity-Reset", ms.as_str())
            .append_header("X-Complexity", "12");
        (t, reset)
    }

    fn limited_400() -> ResponseTemplate {
        ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "errors": [{ "message": "Rate limit exceeded", "extensions": { "code": "RATELIMITED" } }]
        }))
    }

    #[tokio::test]
    async fn last_rate_limit_updates_on_success() {
        let (template, reset) = with_budget(ok(), 2_999_000, chrono::Duration::minutes(30));
        let s = server(vec![template]).await;
        let c = client(s.uri(), 0);
        let clone = c.clone();
        assert!(c.last_rate_limit().is_none());
        run(&c, QUERY).await.unwrap();
        let info = clone
            .last_rate_limit()
            .expect("a clone sees the same state");
        assert_eq!(info.complexity.unwrap().remaining, 2_999_000);
        assert_eq!(info.requests.unwrap().limit, 5000);
        assert_eq!(info.query_complexity, Some(12));
        assert_eq!(
            info.complexity
                .unwrap()
                .reset_at
                .unwrap()
                .timestamp_millis(),
            reset.timestamp_millis()
        );
    }

    #[tokio::test]
    async fn last_rate_limit_updates_on_error() {
        let (template, _) = with_budget(limited_400(), 0, chrono::Duration::minutes(30));
        let s = server(vec![template]).await;
        let c = client(s.uri(), 0);
        run(&c, QUERY).await.unwrap_err();
        assert_eq!(
            c.last_rate_limit().unwrap().complexity.unwrap().remaining,
            0
        );
    }

    #[tokio::test]
    async fn rate_limited_carries_info_and_retry_at() {
        let (template, reset) = with_budget(limited_400(), 0, chrono::Duration::seconds(30));
        let s = server(vec![template]).await;
        let err = run(&client(s.uri(), 0), QUERY).await.unwrap_err();
        match &err {
            LinearError::RateLimited { info: Some(i), .. } => {
                assert_eq!(i.complexity.unwrap().remaining, 0)
            }
            other => panic!("expected RateLimited with info, got {other:?}"),
        }
        let at = err.retry_at().unwrap();
        assert!(
            (at - reset).num_milliseconds().abs() < 1000,
            "{at} vs {reset}"
        );
        let text = err.to_string();
        assert!(
            text.contains("(complexity 0 of 3000000 left, resets at "),
            "{text}"
        );
    }

    #[tokio::test]
    async fn retry_waits_until_reset() {
        let (template, _) = with_budget(limited_400(), 0, chrono::Duration::seconds(30));
        let s = server(vec![template, ok()]).await;
        let c = client(s.uri(), 1);
        run(&c, QUERY).await.unwrap();
        let waits = c.recorded_waits();
        assert_eq!(waits.len(), 1);
        assert!(
            waits[0] > Duration::from_secs(28) && waits[0] <= Duration::from_secs(30),
            "{waits:?}"
        );
    }

    #[tokio::test]
    async fn retry_after_wins_over_reset() {
        let (template, _) = with_budget(
            limited_400().append_header("retry-after", "5"),
            0,
            chrono::Duration::seconds(30),
        );
        let s = server(vec![template, ok()]).await;
        let c = client(s.uri(), 1);
        run(&c, QUERY).await.unwrap();
        assert_eq!(c.recorded_waits(), vec![Duration::from_secs(5)]);
    }

    #[tokio::test]
    async fn rate_limit_beyond_cap_is_not_retried() {
        let (template, reset) = with_budget(limited_400(), 0, chrono::Duration::minutes(20));
        let s = server(vec![template, ok()]).await;
        let c = client(s.uri(), 3);
        let err = run(&c, QUERY).await.unwrap_err();
        assert_eq!(requests(&s).await, 1);
        assert!(c.recorded_waits().is_empty());
        let at = err.retry_at().unwrap();
        assert!(
            (at - reset).num_milliseconds().abs() < 1000,
            "{at} vs {reset}"
        );
    }

    #[tokio::test]
    async fn rate_limit_waits_retry_after() {
        let s = server(vec![
            ResponseTemplate::new(429).append_header("retry-after", "2"),
            ok(),
        ])
        .await;
        let c = client(s.uri(), 3);
        run(&c, MUTATION).await.unwrap();
        assert_eq!(requests(&s).await, 2);
        assert_eq!(c.recorded_waits(), vec![Duration::from_secs(2)]);
    }

    #[tokio::test]
    async fn real_wait_sleeps_for_retry_after() {
        let s = server(vec![
            ResponseTemplate::new(429).append_header("retry-after", "0.3"),
            ok(),
        ])
        .await;
        // No recording: this runs the real sleep.
        let c = Client::from_token("token")
            .unwrap()
            .with_api_base(&s.uri())
            .unwrap()
            .with_max_retries(1);
        let start = std::time::Instant::now();
        run(&c, QUERY).await.unwrap();
        assert!(start.elapsed() >= Duration::from_millis(300));
        assert_eq!(requests(&s).await, 2);
    }

    #[tokio::test]
    async fn empty_body_note_reads_cleanly() {
        let s = server(vec![ResponseTemplate::new(503)]).await;
        let err = run(&client(s.uri(), 3), MUTATION).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "HTTP error 503: the write may or may not have been applied; check before retrying"
        );
    }

    #[tokio::test]
    async fn network_error_keeps_variant_after_retries() {
        let (url, _held) = closed_port();
        let err = run(&client(url, 1), QUERY).await.unwrap_err();
        match &err {
            LinearError::Network(e) => {
                assert_eq!(e.attempts(), 2);
                assert!(e.is_connect());
                assert!(!e.may_have_applied());
                assert!(std::error::Error::source(e).is_some());
            }
            other => panic!("expected Network, got {other:?}"),
        }
        assert!(
            err.to_string()
                .starts_with("Network error after 2 attempts: "),
            "{err}"
        );
    }

    #[tokio::test]
    async fn mutation_timeout_network_error_may_have_applied() {
        let s = server(vec![ok().set_delay(Duration::from_secs(5))]).await;
        let c = client(s.uri(), 1).with_timeout(Duration::from_millis(100));
        let err = run(&c, MUTATION).await.unwrap_err();
        match &err {
            LinearError::Network(e) => {
                assert!(e.is_timeout());
                assert!(e.may_have_applied());
                assert_eq!(e.attempts(), 1);
            }
            other => panic!("expected Network, got {other:?}"),
        }
        assert!(
            err.to_string()
                .ends_with("; the write may or may not have been applied; check before retrying"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn closed_port_retries_then_reports_attempts() {
        let (url, _held) = closed_port();
        let c = client(url, 3);
        let err = run(&c, QUERY).await.unwrap_err();
        assert_eq!(c.recorded_waits().len(), 3);
        let msg = err.to_string();
        assert!(msg.contains("Network error after 4 attempts: "), "{msg}");
        assert!(!msg.contains("may or may not"), "{msg}");
    }

    #[tokio::test]
    async fn timeout_retries_query_not_mutation() {
        let slow = || ok().set_delay(Duration::from_secs(5));

        let s = server(vec![slow()]).await;
        let c = client(s.uri(), 1).with_timeout(Duration::from_millis(100));
        let err = run(&c, QUERY).await.unwrap_err();
        assert_eq!(requests(&s).await, 2);
        assert!(err.to_string().contains("after 2 attempts"), "{err}");

        let s = server(vec![slow()]).await;
        let c = client(s.uri(), 1).with_timeout(Duration::from_millis(100));
        let err = run(&c, MUTATION).await.unwrap_err();
        assert_eq!(requests(&s).await, 1);
        assert!(err.to_string().contains("may or may not"), "{err}");
    }

    #[tokio::test]
    async fn zero_retries_keeps_todays_errors() {
        let s = server(vec![ResponseTemplate::new(503).set_body_string("down")]).await;
        let c = client(s.uri(), 0);
        let err = run(&c, MUTATION).await.unwrap_err();
        assert_eq!(requests(&s).await, 1);
        assert_eq!(err.to_string(), "HTTP error 503: down");

        let (url, _held) = closed_port();
        let c = client(url, 0);
        let err = run(&c, QUERY).await.unwrap_err();
        assert!(matches!(err, LinearError::Network(_)));
    }
}
