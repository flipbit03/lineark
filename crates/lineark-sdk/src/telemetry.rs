//! Optional `tracing` instrumentation (feature `tracing`, off by default).
//!
//! The only module that knows about `tracing`: everything else calls the functions
//! here, which are empty inlined stubs without the feature, so the rest of the SDK
//! needs no `cfg`.
//!
//! - `lineark.graphql` (`DEBUG`): one span per operation, around all its attempts.
//! - `retrying Linear request` (`WARN`): one event per retry.
//! - `lineark.upload` / `lineark.download` (`DEBUG`): file transfers.
//!
//! Never recorded: the token, request variables, the document text, response bodies,
//! URL paths or queries.

use crate::error::LinearError;
use crate::rate_limit::RateLimitInfo;
use std::future::Future;
use std::time::Duration;

#[cfg(feature = "tracing")]
pub(crate) use tracing::Span;

/// Stands in for `tracing::Span` without the feature: zero-sized, does nothing.
#[cfg(not(feature = "tracing"))]
#[derive(Clone)]
pub(crate) struct Span;

/// A file transfer's direction.
#[derive(Clone, Copy)]
pub(crate) enum Transfer {
    Upload,
    Download,
}

/// The span of one GraphQL operation (all its attempts).
#[inline]
pub(crate) fn graphql_span(op_name: Option<&str>, is_mutation: bool) -> Span {
    #[cfg(feature = "tracing")]
    {
        use tracing::field::Empty;
        let op_type = if is_mutation { "mutation" } else { "query" };
        tracing::debug_span!(
            target: "lineark_sdk",
            "lineark.graphql",
            graphql.operation.name = op_name.map(tracing::field::display),
            graphql.operation.type = tracing::field::display(op_type),
            http.response.status_code = Empty,
            lineark.attempts = Empty,
            lineark.complexity = Empty,
            lineark.rate_limit.requests_remaining = Empty,
            lineark.rate_limit.complexity_remaining = Empty,
            error.type = Empty,
            error.code = Empty,
        )
    }
    #[cfg(not(feature = "tracing"))]
    {
        let _ = (op_name, is_mutation);
        Span
    }
}

/// `fut`, run inside `span` (active across its `.await` points). Without the feature
/// it is `fut` itself.
#[inline]
pub(crate) fn in_span<F: Future>(span: &Span, fut: F) -> impl Future<Output = F::Output> {
    #[cfg(feature = "tracing")]
    {
        use tracing::Instrument;
        fut.instrument(span.clone())
    }
    #[cfg(not(feature = "tracing"))]
    {
        let _ = span;
        fut
    }
}

/// Record the last attempt's response: its status and the rate-limit state it reported.
#[inline]
pub(crate) fn record_response(span: &Span, status: u16, info: Option<&RateLimitInfo>) {
    #[cfg(feature = "tracing")]
    {
        span.record("http.response.status_code", status);
        if let Some(info) = info {
            if let Some(c) = info.query_complexity {
                span.record("lineark.complexity", c);
            }
            if let Some(b) = info.requests {
                span.record("lineark.rate_limit.requests_remaining", b.remaining);
            }
            if let Some(b) = info.complexity {
                span.record("lineark.rate_limit.complexity_remaining", b.remaining);
            }
        }
    }
    #[cfg(not(feature = "tracing"))]
    let _ = (span, status, info);
}

/// Record how the operation ended: the number of attempts and the error, if any.
#[inline]
pub(crate) fn record_outcome(span: &Span, attempts: u32, err: Option<&LinearError>) {
    #[cfg(feature = "tracing")]
    {
        span.record("lineark.attempts", attempts);
        if let Some(err) = err {
            span.record("error.type", tracing::field::display(err.kind_name()));
            if let Some(code) = err.code() {
                span.record("error.code", tracing::field::display(code));
            }
        }
    }
    #[cfg(not(feature = "tracing"))]
    let _ = (span, attempts, err);
}

/// Linear refused the credential and the provider renewed it: the request goes out
/// once more (a `DEBUG` event).
#[inline]
pub(crate) fn renewing_credential() {
    #[cfg(feature = "tracing")]
    tracing::debug!(
        target: "lineark_sdk",
        "credential refused, retrying with a renewed one"
    );
}

/// A retry is about to wait `wait` after `err` (`attempt` is the retry's number, from 1).
#[inline]
pub(crate) fn retrying(attempt: u32, wait: Duration, err: &LinearError) {
    #[cfg(feature = "tracing")]
    {
        tracing::warn!(
            target: "lineark_sdk",
            attempt,
            wait_ms = wait.as_millis() as u64,
            error.type = tracing::field::display(err.kind_name()),
            "retrying Linear request"
        );
    }
    #[cfg(not(feature = "tracing"))]
    let _ = (attempt, wait, err);
}

/// The span of a file transfer. `host` is recorded alone, never a path or query.
#[inline]
pub(crate) fn transfer_span(kind: Transfer, host: Option<&str>) -> Span {
    #[cfg(feature = "tracing")]
    {
        use tracing::field::Empty;
        match kind {
            Transfer::Upload => tracing::debug_span!(
                target: "lineark_sdk",
                "lineark.upload",
                http.response.status_code = Empty,
                lineark.bytes = Empty,
            ),
            Transfer::Download => tracing::debug_span!(
                target: "lineark_sdk",
                "lineark.download",
                url.host = host.map(tracing::field::display),
                http.response.status_code = Empty,
                lineark.bytes = Empty,
            ),
        }
    }
    #[cfg(not(feature = "tracing"))]
    {
        let _ = (kind, host);
        Span
    }
}

/// Record a transfer's status and, when known, its size.
#[inline]
pub(crate) fn record_transfer(span: &Span, status: u16, bytes: Option<u64>) {
    #[cfg(feature = "tracing")]
    {
        span.record("http.response.status_code", status);
        if let Some(bytes) = bytes {
            span.record("lineark.bytes", bytes);
        }
    }
    #[cfg(not(feature = "tracing"))]
    let _ = (span, status, bytes);
}

/// A `WARN` event for a degraded state outside a request (e.g. a token store that
/// can't be written), with `error.type` and `error.code`.
#[inline]
#[allow(dead_code)] // Used by later features (token stores).
pub(crate) fn warn(message: &'static str, err: &LinearError) {
    #[cfg(feature = "tracing")]
    {
        tracing::event!(
            target: "lineark_sdk",
            tracing::Level::WARN,
            error.type = tracing::field::display(err.kind_name()),
            error.code = err.code().map(tracing::field::display),
            "{}",
            message
        );
    }
    #[cfg(not(feature = "tracing"))]
    let _ = (message, err);
}

#[cfg(all(test, feature = "tracing"))]
mod tests {
    use super::*;
    use crate::Client;
    use std::sync::{Arc, Mutex};
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Level, Subscriber};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
    use tracing_subscriber::registry::LookupSpan;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Everything recorded: spans by name with their fields, and events.
    #[derive(Default, Debug)]
    struct Recorded {
        spans: Vec<(String, Vec<(String, String)>)>,
        /// lineark's own events (target `lineark_sdk`).
        events: Vec<(Level, Vec<(String, String)>)>,
        /// Every other event (the HTTP stack's), for the no-secrets check.
        other_events: Vec<(Level, Vec<(String, String)>)>,
    }

    impl Recorded {
        fn span(&self, name: &str) -> Vec<(String, String)> {
            self.spans
                .iter()
                .filter(|(n, _)| n == name)
                .flat_map(|(_, f)| f.clone())
                .collect()
        }

        fn everything(&self) -> String {
            format!("{self:?}")
        }
    }

    fn field<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
        fields
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    struct Fields<'a>(&'a mut Vec<(String, String)>);

    impl Visit for Fields<'_> {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0
                .push((field.name().to_string(), format!("{value:?}")));
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.push((field.name().to_string(), value.to_string()));
        }
    }

    struct Capture(Arc<Mutex<Recorded>>);

    impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Capture {
        fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
            let mut fields = Vec::new();
            attrs.record(&mut Fields(&mut fields));
            let name = ctx.span(id).unwrap().name().to_string();
            self.0.lock().unwrap().spans.push((name, fields));
        }
        fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
            let mut fields = Vec::new();
            values.record(&mut Fields(&mut fields));
            let name = ctx.span(id).unwrap().name().to_string();
            self.0.lock().unwrap().spans.push((name, fields));
        }
        fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
            let mut fields = Vec::new();
            event.record(&mut Fields(&mut fields));
            if let Some(span) = ctx.event_span(event) {
                fields.push(("in_span".to_string(), span.name().to_string()));
            }
            let level = *event.metadata().level();
            let mut r = self.0.lock().unwrap();
            if event.metadata().target() == "lineark_sdk" {
                r.events.push((level, fields));
            } else {
                r.other_events.push((level, fields));
            }
        }
    }

    /// Install a capturing subscriber for this thread (the test's current-thread
    /// runtime polls everything here).
    fn capture() -> (Arc<Mutex<Recorded>>, tracing::subscriber::DefaultGuard) {
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        let subscriber = tracing_subscriber::registry().with(Capture(recorded.clone()));
        let guard = tracing::subscriber::set_default(subscriber);
        (recorded, guard)
    }

    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code)]
    struct Me {
        id: Option<String>,
    }

    impl crate::GraphQLFields for Me {
        type FullType = crate::generated::types::User;
        fn selection() -> String {
            "id".into()
        }
    }

    async fn server(templates: Vec<ResponseTemplate>) -> MockServer {
        let server = MockServer::start().await;
        for t in templates {
            Mock::given(method("POST"))
                .respond_with(t)
                .up_to_n_times(1)
                .mount(&server)
                .await;
        }
        server
    }

    fn viewer_ok() -> ResponseTemplate {
        ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({ "data": { "viewer": { "id": "u" } } }))
    }

    fn client(uri: &str) -> Client {
        Client::from_token("lin_api_SECRET")
            .unwrap()
            .with_api_base(uri)
            .unwrap()
    }

    #[tokio::test]
    async fn span_has_operation_status_and_attempts() {
        let (rec, _g) = capture();
        let s = server(vec![viewer_ok()
            .append_header("X-Complexity", "7")
            .append_header("X-RateLimit-Requests-Limit", "5000")
            .append_header("X-RateLimit-Requests-Remaining", "4999")])
        .await;
        client(&s.uri()).whoami::<Me>().await.unwrap();
        let r = rec.lock().unwrap();
        let f = r.span("lineark.graphql");
        assert_eq!(field(&f, "graphql.operation.name"), Some("Viewer_Me"));
        assert_eq!(field(&f, "graphql.operation.type"), Some("query"));
        assert_eq!(field(&f, "http.response.status_code"), Some("200"));
        assert_eq!(field(&f, "lineark.attempts"), Some("1"));
        assert_eq!(field(&f, "lineark.complexity"), Some("7"));
        assert_eq!(
            field(&f, "lineark.rate_limit.requests_remaining"),
            Some("4999")
        );
        assert_eq!(field(&f, "error.type"), None);
    }

    #[tokio::test]
    async fn retry_emits_warn_and_counts_attempts() {
        let (rec, _g) = capture();
        let s = server(vec![ResponseTemplate::new(503), viewer_ok()]).await;
        let c = client(&s.uri()).with_max_retries(1).recording_waits();
        c.whoami::<Me>().await.unwrap();
        let r = rec.lock().unwrap();
        let warns: Vec<_> = r.events.iter().filter(|(l, _)| *l == Level::WARN).collect();
        assert_eq!(warns.len(), 1, "{:?}", r.events);
        assert_eq!(field(&warns[0].1, "error.type"), Some("http"));
        assert_eq!(field(&warns[0].1, "attempt"), Some("1"));
        assert_eq!(field(&warns[0].1, "in_span"), Some("lineark.graphql"));
        assert_eq!(
            field(&r.span("lineark.graphql"), "lineark.attempts"),
            Some("2")
        );
    }

    #[tokio::test]
    async fn failure_records_error_type_and_code() {
        let (rec, _g) = capture();
        let s = server(
            vec![ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "errors": [{ "message": "bad", "extensions": { "code": "GRAPHQL_VALIDATION_FAILED" } }]
        }))],
        )
        .await;
        client(&s.uri()).whoami::<Me>().await.unwrap_err();
        let r = rec.lock().unwrap();
        let f = r.span("lineark.graphql");
        assert_eq!(field(&f, "error.type"), Some("graphql"));
        assert_eq!(field(&f, "error.code"), Some("GRAPHQL_VALIDATION_FAILED"));
        assert_eq!(field(&f, "http.response.status_code"), Some("400"));
        // The final error is the caller's to log: no event for it.
        assert!(r.events.is_empty(), "{:?}", r.events);
    }

    #[tokio::test]
    async fn nothing_secret_is_recorded() {
        let (rec, _g) = capture();
        let s = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&s)
            .await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1, 2, 3]))
            .mount(&s)
            .await;
        // The mock is the uploads origin, so the download carries the token too.
        let endpoints = crate::Endpoints::from_api_base(&s.uri())
            .unwrap()
            .with_uploads_origin(&s.uri())
            .unwrap();
        let c = Client::from_token("lin_api_SECRET")
            .unwrap()
            .with_endpoints(endpoints)
            .with_max_retries(1)
            .recording_waits();
        let _ = c
            .execute::<serde_json::Value>(
                "mutation M($title: String) { x(title: $title) }",
                serde_json::json!({ "title": "PRIVATE" }),
                "x",
            )
            .await;
        c.download_url(&format!("{}/f.png?signature=SIG", s.uri()))
            .await
            .unwrap();
        let r = rec.lock().unwrap();
        assert!(!r.span("lineark.graphql").is_empty(), "{r:?}");
        assert!(!r.span("lineark.download").is_empty(), "{r:?}");
        let text = r.everything();
        for secret in ["SECRET", "PRIVATE", "SIG", "f.png", "x(title"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    }

    #[tokio::test]
    async fn download_span_records_host_only() {
        let (rec, _g) = capture();
        let s = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1, 2, 3]))
            .mount(&s)
            .await;
        Client::from_token("t")
            .unwrap()
            .download_url(&format!("{}/dir/file.png?q=1", s.uri()))
            .await
            .unwrap();
        let r = rec.lock().unwrap();
        let f = r.span("lineark.download");
        assert_eq!(field(&f, "url.host"), Some("127.0.0.1"));
        assert_eq!(field(&f, "http.response.status_code"), Some("200"));
        assert_eq!(field(&f, "lineark.bytes"), Some("3"));
        assert!(!format!("{f:?}").contains("dir"), "{f:?}");
    }

    #[tokio::test]
    async fn fmt_renders_string_fields_unquoted() {
        #[derive(Clone, Default)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Buf {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buf = Buf::default();
        let writer = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(Level::DEBUG)
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::CLOSE)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let _g = tracing::subscriber::set_default(subscriber);
        let s = server(vec![viewer_ok()]).await;
        client(&s.uri()).whoami::<Me>().await.unwrap();
        let text = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains("graphql.operation.name=Viewer_Me"), "{text}");
        assert!(text.contains("graphql.operation.type=query"), "{text}");
        assert!(!text.contains("graphql.operation.name=\""), "{text}");
    }

    #[tokio::test]
    async fn transport_error_after_response_leaves_no_stale_status() {
        let (rec, _g) = capture();
        // 503, then a response slower than the timeout: the last attempt got none.
        let s = server(vec![
            ResponseTemplate::new(503).append_header("X-Complexity", "9"),
            viewer_ok().set_delay(Duration::from_secs(5)),
        ])
        .await;
        let c = client(&s.uri())
            .with_max_retries(1)
            .with_timeout(Duration::from_millis(200))
            .recording_waits();
        c.whoami::<Me>().await.unwrap_err();
        let r = rec.lock().unwrap();
        let f = r.span("lineark.graphql");
        assert_eq!(field(&f, "error.type"), Some("network"));
        assert_eq!(field(&f, "lineark.attempts"), Some("2"));
        assert_eq!(field(&f, "http.response.status_code"), None, "{f:?}");
        assert_eq!(field(&f, "lineark.complexity"), None, "{f:?}");
    }

    #[test]
    fn warn_event_has_error_type() {
        let (rec, _g) = capture();
        warn("x", &LinearError::AuthConfig("no token".into()));
        let r = rec.lock().unwrap();
        assert_eq!(r.events.len(), 1);
        assert_eq!(r.events[0].0, Level::WARN);
        assert_eq!(field(&r.events[0].1, "error.type"), Some("auth_config"));
    }
}
