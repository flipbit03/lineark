//! Linear's rate-limit state, read from the headers of every response.
//!
//! Linear meters requests and query complexity per hour (see
//! <https://linear.app/developers/rate-limiting>). Every response says how much of
//! each budget is left; [`Client::last_rate_limit`](crate::Client::last_rate_limit)
//! returns the latest, and [`LinearError::RateLimited`](crate::LinearError::RateLimited)
//! carries it.

use chrono::{DateTime, TimeZone, Utc};
use reqwest::header::HeaderMap;
use std::time::Duration;

/// The longest wait a retry makes for a rate limit. A limit that lifts later is not
/// retried: the error comes back at once, and [`LinearError::retry_at`](crate::LinearError::retry_at)
/// says when to try again.
pub(crate) const MAX_RATE_LIMIT_WAIT: Duration = Duration::from_secs(60);

/// Linear's rate-limit state from one response's headers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct RateLimitInfo {
    /// Requests per hour (`X-RateLimit-Requests-*`).
    pub requests: Option<Budget>,
    /// Query complexity per hour (`X-RateLimit-Complexity-*`).
    pub complexity: Option<Budget>,
    /// The operation's own limit, for operations that have one
    /// (`X-RateLimit-Endpoint-*`).
    pub endpoint: Option<EndpointBudget>,
    /// The complexity of the query this response answered (`X-Complexity`).
    pub query_complexity: Option<u64>,
}

/// One budget: how much is allowed, how much is left, and when it resets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Budget {
    pub limit: u64,
    pub remaining: u64,
    pub reset_at: Option<DateTime<Utc>>,
}

/// An operation's own budget, with the operation's name when Linear sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EndpointBudget {
    pub name: Option<String>,
    pub budget: Budget,
}

impl RateLimitInfo {
    /// The latest reset among the budgets that are used up (remaining == 0), if any.
    pub fn exhausted_until(&self) -> Option<DateTime<Utc>> {
        self.exhausted().map(|(_, b)| b.reset_at).max().flatten()
    }

    /// The used-up budgets, labelled.
    fn exhausted(&self) -> impl Iterator<Item = (String, &Budget)> {
        let endpoint = self.endpoint.as_ref().map(|e| {
            let label = match &e.name {
                Some(name) => format!("{name} requests"),
                None => "endpoint requests".to_string(),
            };
            (label, &e.budget)
        });
        [
            self.requests.as_ref().map(|b| ("requests".to_string(), b)),
            self.complexity
                .as_ref()
                .map(|b| ("complexity".to_string(), b)),
            endpoint,
        ]
        .into_iter()
        .flatten()
        .filter(|(_, b)| b.remaining == 0)
    }

    /// A short description of the used-up budget that resets last, e.g.
    /// `complexity 0 of 3000000 left, resets at 2026-12-15T13:00:00Z`.
    pub(crate) fn describe_exhausted(&self) -> Option<String> {
        let (label, budget) = self.exhausted().max_by_key(|(_, b)| b.reset_at)?;
        let mut text = format!("{label} 0 of {} left", budget.limit);
        if let Some(at) = budget.reset_at {
            text.push_str(&format!(
                ", resets at {}",
                at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            ));
        }
        Some(text)
    }
}

/// Read the rate-limit headers, or `None` when the response has none of them. A
/// header that doesn't parse is left out; it never fails the request.
pub(crate) fn from_headers(headers: &HeaderMap) -> Option<RateLimitInfo> {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let number = |name: &str| text(name).and_then(|v| v.trim().parse::<u64>().ok());
    // An overdrawn budget may be reported below zero: it's used up, not unknown.
    let remaining = |name: &str| {
        text(name)
            .and_then(|v| v.trim().parse::<i64>().ok())
            .map(|n| n.max(0) as u64)
    };
    let budget = |prefix: &str| {
        Some(Budget {
            limit: number(&format!("{prefix}-limit"))?,
            remaining: remaining(&format!("{prefix}-remaining"))?,
            reset_at: text(&format!("{prefix}-reset")).and_then(parse_reset),
        })
    };
    let info = RateLimitInfo {
        requests: budget("x-ratelimit-requests"),
        complexity: budget("x-ratelimit-complexity"),
        endpoint: budget("x-ratelimit-endpoint-requests").map(|budget| EndpointBudget {
            name: text("x-ratelimit-endpoint-name").map(str::to_string),
            budget,
        }),
        query_complexity: number("x-complexity"),
    };
    // Nothing usable (e.g. a proxy's own `X-RateLimit-Limit`): keep the last good state.
    (info != RateLimitInfo::default()).then_some(info)
}

/// A reset time: UTC epoch milliseconds, as Linear documents. A value under 10^11 is
/// taken as seconds (real values are ~1.7×10^12 ms or ~1.7×10^9 s, so the two can't be
/// confused).
fn parse_reset(value: &str) -> Option<DateTime<Utc>> {
    let n: i64 = value.trim().parse().ok()?;
    if n < 0 {
        return None;
    }
    if n < 100_000_000_000 {
        Utc.timestamp_opt(n, 0).single()
    } else {
        Utc.timestamp_millis_opt(n).single()
    }
}

/// How long to wait before retrying a rate limit, or `None` to not retry:
///
/// 1. `retry-after`, when it is at most 60 s (longer: don't retry);
/// 2. else the reset of the used-up budget, when it is in the future and at most 60 s
///    away (further: don't retry);
/// 3. else (no headers, no budget at zero, or a reset in the past) the 1, 3, 9 s
///    backoff `backoff`.
pub(crate) fn rate_limit_wait(
    info: Option<&RateLimitInfo>,
    retry_after: Option<f64>,
    now: DateTime<Utc>,
    backoff: Duration,
) -> Option<Duration> {
    if let Some(secs) = retry_after.filter(|s| s.is_finite() && *s >= 0.0) {
        // Compare before converting: a huge value must not panic in `from_secs_f64`.
        if secs > MAX_RATE_LIMIT_WAIT.as_secs_f64() {
            return None;
        }
        return Some(Duration::from_secs_f64(secs));
    }
    if let Some(reset) = info.and_then(|i| i.exhausted_until()).filter(|r| *r > now) {
        let wait = (reset - now).to_std().ok()?;
        return (wait <= MAX_RATE_LIMIT_WAIT).then_some(wait);
    }
    Some(backoff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderName, HeaderValue};

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    fn at(ms: i64) -> DateTime<Utc> {
        Utc.timestamp_millis_opt(ms).unwrap()
    }

    fn budget(remaining: u64, reset_ms: i64) -> Option<Budget> {
        Some(Budget {
            limit: 100,
            remaining,
            reset_at: Some(at(reset_ms)),
        })
    }

    const T: i64 = 1_765_803_600_000;

    #[test]
    fn parses_all_headers() {
        let info = from_headers(&headers(&[
            ("X-RateLimit-Requests-Limit", "5000"),
            ("X-RateLimit-Requests-Remaining", "4999"),
            ("X-RateLimit-Requests-Reset", "1765803600000"),
            ("X-RateLimit-Complexity-Limit", "3000000"),
            ("X-RateLimit-Complexity-Remaining", "2999000"),
            ("X-RateLimit-Complexity-Reset", "1765803600000"),
            ("X-Complexity", "1000"),
            ("X-RateLimit-Endpoint-Requests-Limit", "10"),
            ("X-RateLimit-Endpoint-Requests-Remaining", "9"),
            ("X-RateLimit-Endpoint-Requests-Reset", "1765803600000"),
            ("X-RateLimit-Endpoint-Name", "issueSearch"),
        ]))
        .unwrap();
        let expected_budget = |limit, remaining| Budget {
            limit,
            remaining,
            reset_at: Some(at(T)),
        };
        assert_eq!(info.requests, Some(expected_budget(5000, 4999)));
        assert_eq!(info.complexity, Some(expected_budget(3_000_000, 2_999_000)));
        assert_eq!(info.query_complexity, Some(1000));
        let endpoint = info.endpoint.unwrap();
        assert_eq!(endpoint.name.as_deref(), Some("issueSearch"));
        assert_eq!(endpoint.budget, expected_budget(10, 9));
    }

    #[test]
    fn no_rate_limit_headers_is_none() {
        assert_eq!(from_headers(&headers(&[("content-type", "x")])), None);
    }

    #[test]
    fn reset_accepts_ms_and_seconds() {
        assert_eq!(parse_reset("1765803600000"), parse_reset("1765803600"));
        assert_eq!(parse_reset("1765803600000"), Some(at(T)));
    }

    #[test]
    fn garbage_header_is_none_not_error() {
        let info = from_headers(&headers(&[
            ("X-RateLimit-Requests-Limit", "lots"),
            ("X-RateLimit-Requests-Remaining", "1"),
            ("X-RateLimit-Complexity-Limit", "10"),
            ("X-RateLimit-Complexity-Remaining", "5"),
            ("X-RateLimit-Complexity-Reset", "soon"),
            ("X-Complexity", "-3"),
        ]))
        .unwrap();
        assert_eq!(info.requests, None);
        assert_eq!(info.complexity.unwrap().reset_at, None);
        // Only unusable or unrelated headers: nothing.
        assert_eq!(
            from_headers(&headers(&[
                ("X-RateLimit-Limit", "100"),
                ("X-RateLimit-Requests-Remaining", "x")
            ])),
            None
        );
        assert_eq!(info.query_complexity, None);
        assert_eq!(parse_reset("-5"), None);
    }

    #[test]
    fn negative_remaining_is_used_up() {
        let info = from_headers(&headers(&[
            ("X-RateLimit-Complexity-Limit", "100"),
            ("X-RateLimit-Complexity-Remaining", "-40"),
        ]))
        .unwrap();
        assert_eq!(info.complexity.unwrap().remaining, 0);
    }

    #[test]
    fn budget_needs_limit_and_remaining() {
        let info = from_headers(&headers(&[
            ("X-RateLimit-Requests-Remaining", "3"),
            ("X-Complexity", "5"),
        ]))
        .unwrap();
        assert_eq!(info.requests, None);
        assert_eq!(info.query_complexity, Some(5));
    }

    #[test]
    fn exhausted_until_picks_latest_exhausted_budget() {
        let mut info = RateLimitInfo {
            requests: budget(0, T),
            complexity: budget(5, T + 60_000),
            ..Default::default()
        };
        assert_eq!(info.exhausted_until(), Some(at(T)));
        info.complexity = budget(0, T + 60_000);
        assert_eq!(info.exhausted_until(), Some(at(T + 60_000)));
        assert!(info
            .describe_exhausted()
            .unwrap()
            .starts_with("complexity 0 of 100 left, resets at "));
        info.requests = budget(1, T);
        info.complexity = budget(1, T);
        assert_eq!(info.exhausted_until(), None);
        assert_eq!(info.describe_exhausted(), None);
    }

    #[test]
    fn wait_prefers_retry_after_then_reset_then_backoff() {
        let now = at(T);
        let backoff = Duration::from_secs(3);
        let info = RateLimitInfo {
            complexity: budget(0, T + 30_000),
            ..Default::default()
        };
        // retry-after wins.
        assert_eq!(
            rate_limit_wait(Some(&info), Some(2.0), now, backoff),
            Some(Duration::from_secs(2))
        );
        // Then the reset of the used-up budget.
        assert_eq!(
            rate_limit_wait(Some(&info), None, now, backoff),
            Some(Duration::from_secs(30))
        );
        // A reset in the past (clock skew) or no info: the backoff.
        assert_eq!(
            rate_limit_wait(Some(&info), None, at(T + 31_000), backoff),
            Some(backoff)
        );
        assert_eq!(rate_limit_wait(None, None, now, backoff), Some(backoff));
        // A nonsense retry-after is ignored.
        assert_eq!(
            rate_limit_wait(None, Some(-1.0), now, backoff),
            Some(backoff)
        );
    }

    #[test]
    fn wait_beyond_cap_is_none() {
        let now = at(T);
        let backoff = Duration::from_secs(1);
        assert_eq!(rate_limit_wait(None, Some(600.0), now, backoff), None);
        // Huge values don't panic.
        assert_eq!(rate_limit_wait(None, Some(1e20), now, backoff), None);
        assert_eq!(rate_limit_wait(None, Some(f64::MAX), now, backoff), None);
        let far = RateLimitInfo {
            requests: budget(0, T + 600_000),
            ..Default::default()
        };
        assert_eq!(rate_limit_wait(Some(&far), None, now, backoff), None);
        // Exactly 60 s still waits.
        let edge = RateLimitInfo {
            requests: budget(0, T + 60_000),
            ..Default::default()
        };
        assert_eq!(
            rate_limit_wait(Some(&edge), None, now, backoff),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            rate_limit_wait(None, Some(60.0), now, backoff),
            Some(Duration::from_secs(60))
        );
    }
}
