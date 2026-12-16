//! Strict deserialization: an unknown key, at any depth, is an error.
//!
//! lineark's types deserialize leniently, as serde does by default: a key the
//! type doesn't know is dropped, and a nullable input field that's absent stays
//! [`MaybeUndefined::Undefined`](crate::MaybeUndefined). For JSON you don't
//! control (config files, saved filters, an LLM's tool call) that turns a typo
//! into a silent change of meaning: `{"tema": {...}}` makes an empty
//! `IssueFilter`, which matches every issue, and `{"assigneId": ...}` makes an
//! update that succeeds and changes nothing.
//!
//! [`from_value`] and [`from_str`] deserialize any type the usual way and also
//! collect every key serde ignored, at any depth. If there is one, they return
//! [`StrictError::UnknownFields`] with each key's dotted path
//! (`and.0.labels.some.nmae`). The default deserialization is unchanged.
//!
//! ```
//! use lineark_sdk::generated::inputs::IssueFilter;
//! use lineark_sdk::strict::{self, StrictError};
//!
//! let err = strict::from_value::<IssueFilter>(serde_json::json!({
//!     "tema": { "id": { "eq": "x" } }
//! }))
//! .unwrap_err();
//! assert!(matches!(err, StrictError::UnknownFields(ref keys) if keys == &["tema"]));
//! ```

use serde::de::DeserializeOwned;
use std::fmt;

/// Why [`from_value`] or [`from_str`] refused the JSON.
#[derive(Debug)]
pub enum StrictError {
    /// Not valid for the type: malformed JSON, a wrong value type, a missing
    /// required field. serde's usual error.
    ///
    /// An unknown value of a generated enum is *not* an error: every generated
    /// enum has an `Unknown` catch-all (so new values Linear adds still parse),
    /// which strict deserialization keeps. Check for `Unknown` yourself where an
    /// enum value comes from untrusted JSON.
    Invalid(serde_json::Error),
    /// Valid for the type, but these keys aren't fields of it. Every unknown
    /// key is listed, as a dotted path from the root, in the order serde met
    /// it: document order for [`from_str`], the `Value`'s map order for
    /// [`from_value`] (alphabetical, unless serde_json's `preserve_order`
    /// feature is on).
    UnknownFields(Vec<String>),
}

impl fmt::Display for StrictError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StrictError::Invalid(e) => e.fmt(f),
            StrictError::UnknownFields(keys) => {
                write!(f, "unknown field(s): {}", keys.join(", "))
            }
        }
    }
}

impl std::error::Error for StrictError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            // `Display` already prints `e`; returning it here too would print the
            // message twice in an error chain (`{:#}`).
            StrictError::Invalid(_) | StrictError::UnknownFields(_) => None,
        }
    }
}

/// Deserialize `value` into `T`, failing on any key `T` doesn't know.
pub fn from_value<T: DeserializeOwned>(value: serde_json::Value) -> Result<T, StrictError> {
    let mut unknown = Vec::new();
    let parsed = serde_ignored::deserialize(value, |path| unknown.push(clean(&path)))
        .map_err(StrictError::Invalid)?;
    finish(parsed, unknown)
}

/// Parse `s` as JSON into `T`, failing on any key `T` doesn't know.
pub fn from_str<T: DeserializeOwned>(s: &str) -> Result<T, StrictError> {
    let mut unknown = Vec::new();
    let mut de = serde_json::Deserializer::from_str(s);
    let parsed = serde_ignored::deserialize(&mut de, |path| unknown.push(clean(&path)))
        .map_err(StrictError::Invalid)?;
    de.end().map_err(StrictError::Invalid)?;
    finish(parsed, unknown)
}

fn finish<T>(parsed: T, unknown: Vec<String>) -> Result<T, StrictError> {
    if unknown.is_empty() {
        Ok(parsed)
    } else {
        Err(StrictError::UnknownFields(unknown))
    }
}

/// `path` as dotted keys and indexes, without the `?` that `serde_ignored`
/// writes for each `Option` (every `MaybeUndefined`) or newtype on the way.
fn clean(path: &serde_ignored::Path) -> String {
    fn segments(path: &serde_ignored::Path, out: &mut Vec<String>) {
        use serde_ignored::Path;
        match path {
            Path::Root => {}
            Path::Seq { parent, index } => {
                segments(parent, out);
                out.push(index.to_string());
            }
            Path::Map { parent, key } => {
                segments(parent, out);
                out.push(key.clone());
            }
            Path::Some { parent }
            | Path::NewtypeStruct { parent }
            | Path::NewtypeVariant { parent } => segments(parent, out),
        }
    }
    let mut out = Vec::new();
    segments(path, &mut out);
    if out.is_empty() {
        ".".to_string()
    } else {
        out.join(".")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::inputs::{IssueFilter, IssueUpdateInput};
    use serde_json::json;

    fn unknown<T: DeserializeOwned + fmt::Debug>(value: serde_json::Value) -> Vec<String> {
        match from_value::<T>(value) {
            Err(StrictError::UnknownFields(keys)) => keys,
            other => panic!("expected UnknownFields, got {other:?}"),
        }
    }

    #[test]
    fn unknown_top_level_key_is_reported() {
        let keys = unknown::<IssueFilter>(json!({ "tema": { "id": { "eq": "x" } } }));
        assert_eq!(keys, ["tema"]);
    }

    #[test]
    fn unknown_nested_keys_are_all_reported() {
        let value = json!({
            "team": { "id": { "eqq": "x" } },
            "and": [{ "labels": { "some": { "nmae": { "eq": "bug" } } } }]
        });
        // `from_str` reports in document order.
        let text =
            r#"{"team":{"id":{"eqq":"x"}},"and":[{"labels":{"some":{"nmae":{"eq":"bug"}}}}]}"#;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(text).unwrap(),
            value
        );
        let err = from_str::<IssueFilter>(text).unwrap_err();
        assert!(
            matches!(err, StrictError::UnknownFields(ref keys)
                if keys == &["team.id.eqq", "and.0.labels.some.nmae"]),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            "unknown field(s): team.id.eqq, and.0.labels.some.nmae"
        );
        // `from_value` reports the same keys, in the `Value`'s map order.
        let mut keys = unknown::<IssueFilter>(value);
        keys.sort();
        assert_eq!(keys, ["and.0.labels.some.nmae", "team.id.eqq"]);
    }

    #[test]
    fn valid_filter_with_null_passes() {
        let filter: IssueFilter = from_value(json!({
            "team": { "id": { "eq": "t1" } },
            "assignee": null,
            "state": { "name": { "in": ["Todo", "In Progress"] } },
            "createdAt": { "gte": "-P7D" },
            "or": [{ "priority": { "eq": 1 } }, { "number": { "in": [1, 2] } }]
        }))
        .unwrap();
        let back = serde_json::to_value(&filter).unwrap();
        assert_eq!(back["assignee"], serde_json::Value::Null);
        assert_eq!(back["team"]["id"]["eq"], "t1");
        assert_eq!(back["createdAt"]["gte"], "-P7D");
    }

    #[test]
    fn unknown_key_in_update_input() {
        let err = from_str::<IssueUpdateInput>(r#"{"assigneId":"u1","title":"t"}"#).unwrap_err();
        assert!(
            matches!(err, StrictError::UnknownFields(ref keys) if keys == &["assigneId"]),
            "{err:?}"
        );
        let input: IssueUpdateInput = from_str(r#"{"assigneeId":"u1","title":"t"}"#).unwrap();
        assert_eq!(
            serde_json::to_value(&input).unwrap(),
            json!({ "assigneeId": "u1", "title": "t" })
        );
    }

    #[test]
    fn wrong_value_type_is_invalid() {
        let err = from_value::<IssueFilter>(json!({ "priority": { "eq": "high" } })).unwrap_err();
        assert!(matches!(err, StrictError::Invalid(_)), "{err:?}");
        let err = from_str::<IssueFilter>(r#"{"team": {}} trailing"#).unwrap_err();
        assert!(matches!(err, StrictError::Invalid(_)), "{err:?}");
    }

    #[test]
    fn unknown_enum_value_is_kept_as_unknown() {
        // Documented on `StrictError::Invalid`: the generated `Unknown` catch-all wins.
        let input: crate::generated::inputs::IssueRelationCreateInput = from_value(json!({
            "issueId": "a", "relatedIssueId": "b", "type": "blokcs"
        }))
        .unwrap();
        assert_eq!(
            input.r#type,
            crate::generated::enums::IssueRelationType::Unknown
        );
    }

    #[test]
    fn invalid_message_is_not_repeated_in_chains() {
        let err = from_str::<IssueFilter>(r#"{"team": {}} trailing"#).unwrap_err();
        assert!(std::error::Error::source(&err).is_none());
    }

    #[test]
    fn lenient_from_value_still_ignores() {
        let filter: IssueFilter =
            serde_json::from_value(json!({ "tema": { "id": { "eq": "x" } } })).unwrap();
        assert_eq!(serde_json::to_string(&filter).unwrap(), "{}");
    }

    #[test]
    fn paths_have_no_option_markers() {
        // `assignee`, `parent` and `labels` are `MaybeUndefined` (an `Option` to serde).
        let keys = unknown::<IssueFilter>(json!({
            "assignee": { "nmae": { "eq": "x" } },
            "labels": { "every": { "nmae": { "eq": "bug" } } },
            "parent": { "assignee": { "id": { "eqq": "u" } } }
        }));
        assert_eq!(
            keys,
            [
                "assignee.nmae",
                "labels.every.nmae",
                "parent.assignee.id.eqq"
            ]
        );
        assert!(keys.iter().all(|k| !k.contains('?')), "{keys:?}");
    }
}
