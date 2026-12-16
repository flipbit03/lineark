//! Typed values for Linear's date-or-duration scalars.
//!
//! Linear's date filters (`DateComparator`, `NullableDateComparator`,
//! `NullableTimelessDateComparator`, `NullableDurationComparator`) take a date,
//! a timestamp, or an ISO 8601 duration relative to when the filter runs. Codegen
//! maps the three scalars behind them to the types here:
//!
//! | Scalar | Rust type |
//! |---|---|
//! | `DateTimeOrDuration` | [`DateTimeOrDuration`] |
//! | `TimelessDateOrDuration` | [`TimelessDateOrDuration`] |
//! | `Duration` | [`IsoDuration`] |
//!
//! Values are checked when they're built, so a typo fails here instead of at Linear:
//!
//! ```
//! use lineark_sdk::generated::inputs::{DateComparator, IssueFilter};
//! use lineark_sdk::{DateTimeOrDuration, IsoDuration};
//!
//! // Issues updated in the last 7 days.
//! let filter = IssueFilter {
//!     updated_at: DateComparator {
//!         gte: DateTimeOrDuration::from(IsoDuration::days(-7)).into(),
//!         ..Default::default()
//!     }
//!     .into(),
//!     ..Default::default()
//! };
//!
//! // Or parse a string: a duration, a `YYYY-MM-DD` date, or an RFC 3339 timestamp.
//! let since: DateTimeOrDuration = "2026-11-06T14:30:00Z".parse().unwrap();
//! assert!("P-7D".parse::<DateTimeOrDuration>().is_err());
//! # let _ = (filter, since);
//! ```
//!
//! Durations are sent as written and resolved by Linear when the filter runs, so a
//! saved filter keeps its relative meaning. [`IsoDuration`] keeps the validated
//! string rather than a `chrono::TimeDelta`: `P1M` (one month) has no fixed length.
//!
//! Linear's plain `DateTime` and `TimelessDate` inputs (e.g. `dueDate`) also accept
//! durations, but they stay `chrono::DateTime<Utc>` / `chrono::NaiveDate` in the SDK:
//! the relative form is rarely used there, and an either-type would burden every
//! create and update call.

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

const DURATION_FORMS: &str = "an ISO 8601 duration such as P7D, -P7D or PT2H";
const DATE_TIME_OR_DURATION_FORMS: &str = "a YYYY-MM-DD date, an RFC 3339 timestamp \
     (e.g. 2026-11-06T14:30:00Z), or an ISO 8601 duration relative to now (e.g. -P7D)";
const TIMELESS_DATE_OR_DURATION_FORMS: &str =
    "a YYYY-MM-DD date or an ISO 8601 duration relative to today (e.g. -P7D)";

/// A value that isn't one of the forms a date-or-duration scalar accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScalarParseError {
    value: String,
    expected: &'static str,
}

impl ScalarParseError {
    fn new(value: &str, expected: &'static str) -> Self {
        Self {
            value: value.to_string(),
            expected,
        }
    }

    /// The rejected value.
    pub fn value(&self) -> &str {
        &self.value
    }
}

impl fmt::Display for ScalarParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid value '{}': use {}", self.value, self.expected)
    }
}

impl std::error::Error for ScalarParseError {}

// ── IsoDuration ─────────────────────────────────────────────────────────────

/// An ISO 8601 duration, validated: `P7D`, `-P7D`, `PT2H`, `P1Y2M3W4DT5H6M7.5S`.
///
/// Accepted grammar: an optional sign (`+`/`-`), `P`, then `nY nM nW nD` (whole
/// numbers, each optional, in that order), then optionally `T` and `nH nM n[.n]S`.
/// At least one component is required, and `T` must be followed by one.
///
/// Serializes as its string. Deserializes from a string or from an integer number
/// of milliseconds (Linear's `Duration` accepts both), see [`IsoDuration::from_millis`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IsoDuration(String);

impl IsoDuration {
    fn signed(n: i64, time: bool, unit: char) -> Self {
        let sign = if n < 0 { "-" } else { "" };
        let t = if time { "T" } else { "" };
        Self(format!("{sign}P{t}{}{unit}", n.unsigned_abs()))
    }

    /// `n` days: `P7D`, or `-P7D` (seven days ago) for a negative `n`.
    pub fn days(n: i64) -> Self {
        Self::signed(n, false, 'D')
    }

    /// `n` weeks: `P2W` / `-P2W`.
    pub fn weeks(n: i64) -> Self {
        Self::signed(n, false, 'W')
    }

    /// `n` hours: `PT2H` / `-PT2H`.
    pub fn hours(n: i64) -> Self {
        Self::signed(n, true, 'H')
    }

    /// `n` minutes: `PT30M` / `-PT30M`.
    pub fn minutes(n: i64) -> Self {
        Self::signed(n, true, 'M')
    }

    /// `n` seconds: `PT45S` / `-PT45S`.
    pub fn seconds(n: i64) -> Self {
        Self::signed(n, true, 'S')
    }

    /// A number of milliseconds, in seconds: `PT7200S` for `7_200_000`,
    /// `PT1.5S` for `1_500`.
    pub fn from_millis(ms: i64) -> Self {
        let sign = if ms < 0 { "-" } else { "" };
        let abs = ms.unsigned_abs();
        let (secs, frac) = (abs / 1000, abs % 1000);
        if frac == 0 {
            Self(format!("{sign}PT{secs}S"))
        } else {
            let frac = format!("{frac:03}");
            Self(format!("{sign}PT{secs}.{}S", frac.trim_end_matches('0')))
        }
    }

    /// The duration string, as sent to Linear.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whether `s` is a duration in the subset of ISO 8601 that [`IsoDuration`] accepts.
fn is_iso_duration(s: &str) -> bool {
    let s = s.strip_prefix(['+', '-']).unwrap_or(s);
    let Some(rest) = s.strip_prefix('P') else {
        return false;
    };
    let (date, time) = match rest.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (rest, None),
    };
    let Some(date_count) = components(date, &['Y', 'M', 'W', 'D'], false) else {
        return false;
    };
    let time_count = match time {
        None => 0,
        Some(time) => match components(time, &['H', 'M', 'S'], true) {
            Some(0) | None => return false, // `T` needs a component after it.
            Some(n) => n,
        },
    };
    date_count + time_count > 0
}

/// Count the `<number><unit>` components of `s`, whose units must appear in the order
/// of `units`, each at most once. Only `S` takes a fraction (`7.5S`, when
/// `seconds_fraction`). `None` when `s` isn't such a sequence.
fn components(mut s: &str, units: &[char], seconds_fraction: bool) -> Option<usize> {
    let mut next_unit = 0;
    let mut count = 0;
    while !s.is_empty() {
        let int_len = s.bytes().take_while(u8::is_ascii_digit).count();
        if int_len == 0 {
            return None;
        }
        let mut num_len = int_len;
        if s[int_len..].starts_with('.') {
            let frac_len = s[int_len + 1..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
            if frac_len == 0 {
                return None;
            }
            num_len = int_len + 1 + frac_len;
        }
        let unit = s[num_len..].chars().next()?;
        let pos = units[next_unit..].iter().position(|&u| u == unit)? + next_unit;
        if num_len != int_len && !(seconds_fraction && unit == 'S') {
            return None;
        }
        next_unit = pos + 1;
        count += 1;
        s = &s[num_len + unit.len_utf8()..];
    }
    Some(count)
}

impl FromStr for IsoDuration {
    type Err = ScalarParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if is_iso_duration(s) {
            Ok(Self(s.to_string()))
        } else {
            Err(ScalarParseError::new(s, DURATION_FORMS))
        }
    }
}

impl fmt::Display for IsoDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for IsoDuration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for IsoDuration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct DurationVisitor;

        impl Visitor<'_> for DurationVisitor {
            type Value = IsoDuration;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{DURATION_FORMS}, or a number of milliseconds")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                v.parse().map_err(E::custom)
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(IsoDuration::from_millis(v))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                i64::try_from(v)
                    .map(IsoDuration::from_millis)
                    .map_err(|_| E::custom(format!("duration of {v} ms is out of range")))
            }
        }

        deserializer.deserialize_any(DurationVisitor)
    }
}

// ── DateTimeOrDuration ──────────────────────────────────────────────────────

/// Linear's `DateTimeOrDuration`: a timestamp, a date, or a duration relative to
/// when the filter runs.
///
/// Serializes as an RFC 3339 UTC timestamp with milliseconds
/// (`2026-11-06T14:30:00.000Z`), a `YYYY-MM-DD` date (midnight UTC to Linear), or the
/// duration string. Parses (and deserializes from) the same forms; a timestamp with
/// an offset is converted to UTC.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DateTimeOrDuration {
    /// A point in time.
    At(DateTime<Utc>),
    /// A calendar date.
    Date(NaiveDate),
    /// A duration relative to when the filter runs, e.g. `-P7D` for seven days ago.
    Relative(IsoDuration),
}

fn looks_like_duration(s: &str) -> bool {
    s.starts_with('P') || s.starts_with("-P") || s.starts_with("+P")
}

fn parse_date(s: &str) -> Option<NaiveDate> {
    // Exactly `YYYY-MM-DD`: chrono alone would also take `2026-9-1`.
    let b = s.as_bytes();
    let shaped = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    shaped
        .then(|| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .flatten()
}

impl FromStr for DateTimeOrDuration {
    type Err = ScalarParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ScalarParseError::new(s, DATE_TIME_OR_DURATION_FORMS);
        if looks_like_duration(s) {
            return s.parse().map(Self::Relative).map_err(|_| err());
        }
        if let Some(d) = parse_date(s) {
            return Ok(Self::Date(d));
        }
        DateTime::parse_from_rfc3339(s)
            .map(|dt| Self::At(dt.with_timezone(&Utc)))
            .map_err(|_| err())
    }
}

impl fmt::Display for DateTimeOrDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::At(dt) => f.write_str(&dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
            Self::Date(d) => write!(f, "{}", d.format("%Y-%m-%d")),
            Self::Relative(d) => f.write_str(d.as_str()),
        }
    }
}

impl From<DateTime<Utc>> for DateTimeOrDuration {
    /// Truncated to milliseconds, the precision it's sent with (so it round-trips).
    fn from(v: DateTime<Utc>) -> Self {
        use chrono::DurationRound;
        Self::At(
            v.duration_trunc(chrono::TimeDelta::milliseconds(1))
                .unwrap_or(v),
        )
    }
}

impl From<NaiveDate> for DateTimeOrDuration {
    fn from(v: NaiveDate) -> Self {
        Self::Date(v)
    }
}

impl From<IsoDuration> for DateTimeOrDuration {
    fn from(v: IsoDuration) -> Self {
        Self::Relative(v)
    }
}

// ── TimelessDateOrDuration ──────────────────────────────────────────────────

/// Linear's `TimelessDateOrDuration`: a calendar date, or a duration relative to
/// today. Serializes as `YYYY-MM-DD` or the duration string; timestamps are rejected.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TimelessDateOrDuration {
    /// A calendar date.
    Date(NaiveDate),
    /// A duration relative to today, e.g. `-P7D` for seven days ago.
    Relative(IsoDuration),
}

impl FromStr for TimelessDateOrDuration {
    type Err = ScalarParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ScalarParseError::new(s, TIMELESS_DATE_OR_DURATION_FORMS);
        if looks_like_duration(s) {
            return s.parse().map(Self::Relative).map_err(|_| err());
        }
        parse_date(s).map(Self::Date).ok_or_else(err)
    }
}

impl fmt::Display for TimelessDateOrDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Date(d) => write!(f, "{}", d.format("%Y-%m-%d")),
            Self::Relative(d) => f.write_str(d.as_str()),
        }
    }
}

impl From<NaiveDate> for TimelessDateOrDuration {
    fn from(v: NaiveDate) -> Self {
        Self::Date(v)
    }
}

impl From<IsoDuration> for TimelessDateOrDuration {
    fn from(v: IsoDuration) -> Self {
        Self::Relative(v)
    }
}

// ── String-based serde for the two either-types ─────────────────────────────

macro_rules! serde_via_str {
    ($ty:ty, $forms:expr) => {
        impl Serialize for $ty {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct StrVisitor;

                impl Visitor<'_> for StrVisitor {
                    type Value = $ty;

                    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                        f.write_str($forms)
                    }

                    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                        v.parse().map_err(E::custom)
                    }
                }

                deserializer.deserialize_str(StrVisitor)
            }
        }
    };
}

serde_via_str!(DateTimeOrDuration, DATE_TIME_OR_DURATION_FORMS);
serde_via_str!(TimelessDateOrDuration, TIMELESS_DATE_OR_DURATION_FORMS);

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn iso_duration_accepts_valid_forms() {
        for s in [
            "P7D",
            "-P7D",
            "+P1W",
            "PT2H",
            "PT0.5S",
            "P1Y2M3W4DT5H6M7S",
            "P1Y2M3W4DT5H6M7.5S",
            "P1M",
            "PT1M",
            "P1DT12H",
        ] {
            let d: IsoDuration = s.parse().unwrap_or_else(|e| panic!("{s}: {e}"));
            assert_eq!(d.as_str(), s);
            assert_eq!(d.to_string(), s);
        }
    }

    #[test]
    fn iso_duration_rejects_invalid() {
        for s in [
            "", "P", "PT", "7D", "P-7D", "P7", "P7DT", "P1.5D", "-", "--P7D", "P7D ", " P7D",
            "P1D1D", "P1D2Y", "PT1S2H", "P7d", "PT.5S", "PT5.S", "P1H", "PT1D", "P7DX",
        ] {
            let err = s.parse::<IsoDuration>().unwrap_err();
            assert_eq!(err.value(), s);
            assert!(err.to_string().contains("ISO 8601 duration"), "{err}");
        }
    }

    #[test]
    fn iso_duration_constructors() {
        assert_eq!(IsoDuration::days(-7).as_str(), "-P7D");
        assert_eq!(IsoDuration::days(7).as_str(), "P7D");
        assert_eq!(IsoDuration::weeks(2).as_str(), "P2W");
        assert_eq!(IsoDuration::hours(-2).as_str(), "-PT2H");
        assert_eq!(IsoDuration::minutes(30).as_str(), "PT30M");
        assert_eq!(IsoDuration::seconds(0).as_str(), "PT0S");
        assert_eq!(
            IsoDuration::days(i64::MIN).as_str(),
            "-P9223372036854775808D"
        );
        for d in [
            IsoDuration::days(-7),
            IsoDuration::weeks(2),
            IsoDuration::hours(-2),
            IsoDuration::minutes(30),
            IsoDuration::seconds(0),
        ] {
            assert!(is_iso_duration(d.as_str()), "{d}");
        }
    }

    #[test]
    fn iso_duration_from_millis() {
        assert_eq!(IsoDuration::from_millis(7_200_000).as_str(), "PT7200S");
        assert_eq!(IsoDuration::from_millis(1_500).as_str(), "PT1.5S");
        assert_eq!(IsoDuration::from_millis(1).as_str(), "PT0.001S");
        assert_eq!(IsoDuration::from_millis(0).as_str(), "PT0S");
        assert_eq!(IsoDuration::from_millis(-60_000).as_str(), "-PT60S");
        for ms in [7_200_000, 1_500, 1, 0, -60_000, 120] {
            let d = IsoDuration::from_millis(ms);
            assert!(is_iso_duration(d.as_str()), "{d}");
        }
    }

    #[test]
    fn iso_duration_deserializes_from_integer_millis() {
        let d: IsoDuration = serde_json::from_value(json!(7_200_000)).unwrap();
        assert_eq!(d.as_str(), "PT7200S");
        let d: IsoDuration = serde_json::from_value(json!(-1_500)).unwrap();
        assert_eq!(d.as_str(), "-PT1.5S");
        let d: IsoDuration = serde_json::from_value(json!("PT2H")).unwrap();
        assert_eq!(serde_json::to_value(&d).unwrap(), json!("PT2H"));
        assert!(serde_json::from_value::<IsoDuration>(json!("2H")).is_err());
        assert!(serde_json::from_value::<IsoDuration>(json!(u64::MAX)).is_err());
        assert!(serde_json::from_value::<IsoDuration>(json!(true)).is_err());
    }

    #[test]
    fn date_time_or_duration_round_trips() {
        let at = Utc.with_ymd_and_hms(2026, 11, 6, 14, 30, 0).unwrap()
            + chrono::TimeDelta::milliseconds(250);
        let cases = [
            (
                DateTimeOrDuration::At(at),
                json!("2026-11-06T14:30:00.250Z"),
            ),
            (
                DateTimeOrDuration::Date(NaiveDate::from_ymd_opt(2026, 9, 1).unwrap()),
                json!("2026-09-01"),
            ),
            (
                DateTimeOrDuration::Relative(IsoDuration::days(-7)),
                json!("-P7D"),
            ),
        ];
        for (value, wire) in cases {
            let ser = serde_json::to_value(&value).unwrap();
            assert_eq!(ser, wire);
            let back: DateTimeOrDuration = serde_json::from_value(ser).unwrap();
            assert_eq!(back, value);
            assert_eq!(
                value.to_string().parse::<DateTimeOrDuration>().unwrap(),
                value
            );
        }

        for (value, wire) in [
            (
                TimelessDateOrDuration::Date(NaiveDate::from_ymd_opt(2026, 9, 1).unwrap()),
                json!("2026-09-01"),
            ),
            (
                TimelessDateOrDuration::Relative(IsoDuration::weeks(-1)),
                json!("-P1W"),
            ),
        ] {
            let ser = serde_json::to_value(&value).unwrap();
            assert_eq!(ser, wire);
            let back: TimelessDateOrDuration = serde_json::from_value(ser).unwrap();
            assert_eq!(back, value);
        }
    }

    #[test]
    fn date_time_or_duration_parses_offset_to_utc() {
        let v: DateTimeOrDuration = "2026-11-06T14:30:00+02:00".parse().unwrap();
        assert_eq!(
            v,
            DateTimeOrDuration::At(Utc.with_ymd_and_hms(2026, 11, 6, 12, 30, 0).unwrap())
        );
        assert_eq!(v.to_string(), "2026-11-06T12:30:00.000Z");
    }

    #[test]
    fn date_time_or_duration_rejects_invalid() {
        for s in [
            "",
            "yesterday",
            "2026-13-01",
            "2026-9-1",
            "P-7D",
            "2026-11-06T14:30:00",
        ] {
            let err = s.parse::<DateTimeOrDuration>().unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains(&format!("'{s}'")), "{msg}");
            assert!(msg.contains("YYYY-MM-DD"), "{msg}");
            assert!(msg.contains("RFC 3339"), "{msg}");
            assert!(msg.contains("ISO 8601 duration"), "{msg}");
        }
        assert!(serde_json::from_value::<DateTimeOrDuration>(json!("P-7D")).is_err());
        assert!(serde_json::from_value::<DateTimeOrDuration>(json!(7)).is_err());
    }

    #[test]
    fn timeless_date_or_duration_rejects_timestamp() {
        assert!("2026-11-06T14:30:00Z"
            .parse::<TimelessDateOrDuration>()
            .is_err());
        assert!(
            serde_json::from_value::<TimelessDateOrDuration>(json!("2026-11-06T14:30:00Z"))
                .is_err()
        );
        assert_eq!(
            "-P7D".parse::<TimelessDateOrDuration>().unwrap(),
            TimelessDateOrDuration::Relative(IsoDuration::days(-7))
        );
    }

    #[test]
    fn from_impls() {
        let now = Utc::now();
        let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        // Truncated to the millisecond it's sent with, so it round-trips.
        let from_now = DateTimeOrDuration::from(now);
        match &from_now {
            DateTimeOrDuration::At(t) => {
                assert!(now.signed_duration_since(*t) < chrono::TimeDelta::milliseconds(1));
                assert_eq!(t.timestamp_subsec_nanos() % 1_000_000, 0);
            }
            other => panic!("{other:?}"),
        }
        let json = serde_json::to_value(&from_now).unwrap();
        assert_eq!(
            serde_json::from_value::<DateTimeOrDuration>(json).unwrap(),
            from_now
        );
        assert_eq!(
            DateTimeOrDuration::from(date),
            DateTimeOrDuration::Date(date)
        );
        assert_eq!(
            TimelessDateOrDuration::from(IsoDuration::days(1)),
            TimelessDateOrDuration::Relative(IsoDuration::days(1))
        );
    }
}
