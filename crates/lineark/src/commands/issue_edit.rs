//! Exact, all-or-nothing edits of an issue description (`issues edit`).
//!
//! [`apply_edits`] is pure: it applies every edit in order to a copy of the text
//! and fails on the first edit that doesn't match exactly once, so nothing is
//! written unless all of them apply.

/// One edit, applied to the text as it stands after the previous ones.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// Replace `old`, which must occur exactly once, with `new`.
    Replace { old: String, new: String },
    /// Tick the one unchecked checklist line containing the text.
    Check(String),
    /// Untick the one checked checklist line containing the text.
    Uncheck(String),
}

impl Edit {
    fn describe(&self) -> String {
        match self {
            Edit::Replace { old, .. } => format!("--replace {:?}", short(old)),
            Edit::Check(t) => format!("--check {:?}", short(t)),
            Edit::Uncheck(t) => format!("--uncheck {:?}", short(t)),
        }
    }
}

fn short(s: &str) -> String {
    if s.chars().count() > 60 {
        format!("{}…", s.chars().take(59).collect::<String>())
    } else {
        s.to_string()
    }
}

/// What one edit changed, for `--dry-run`: the 1-based line where it starts and
/// the whole lines it touched, before and after.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Change {
    pub edit: usize,
    pub line: usize,
    pub old: Vec<String>,
    pub new: Vec<String>,
}

/// Apply `edits` in order. Returns the new text and what each edit changed, or an
/// error naming the first edit that didn't match exactly once.
pub fn apply_edits(text: &str, edits: &[Edit]) -> Result<(String, Vec<Change>), String> {
    let mut text = text.to_string();
    let mut changes = Vec::with_capacity(edits.len());
    for (i, edit) in edits.iter().enumerate() {
        let n = i + 1;
        let fail =
            |why: String| format!("edit {n} ({}): {why}; nothing was changed", edit.describe());
        let (start, end, replacement) = match edit {
            Edit::Replace { old, new } => {
                if old.is_empty() {
                    return Err(fail("the text to replace is empty".into()));
                }
                let found = occurrences(&text, old);
                if found.len() != 1 {
                    return Err(fail(format!(
                        "the text occurs {} times, it must occur exactly once",
                        found.len()
                    )));
                }
                (found[0], found[0] + old.len(), new.clone())
            }
            Edit::Check(needle) => checkbox(&text, needle, false).map_err(fail)?,
            Edit::Uncheck(needle) => checkbox(&text, needle, true).map_err(fail)?,
        };
        let line_start = text[..start].rfind('\n').map_or(0, |p| p + 1);
        let line_end = text[end..].find('\n').map_or(text.len(), |p| end + p);
        let old_lines = text[line_start..line_end].to_string();
        let new_lines = format!(
            "{}{}{}",
            &text[line_start..start],
            replacement,
            &text[end..line_end]
        );
        let line = text[..start].matches('\n').count() + 1;
        text.replace_range(start..end, &replacement);
        changes.push(Change {
            edit: n,
            line,
            old: split_lines(&old_lines),
            new: split_lines(&new_lines),
        });
    }
    Ok((text, changes))
}

/// Start offsets of every occurrence of `needle`, overlapping ones included
/// ("aa" occurs twice in "aaa"), so "exactly once" really means once.
fn occurrences(text: &str, needle: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    let mut from = 0;
    while let Some(p) = text[from..].find(needle) {
        let at = from + p;
        hits.push(at);
        from = at + text[at..].chars().next().map_or(1, char::len_utf8);
    }
    hits
}

fn split_lines(s: &str) -> Vec<String> {
    s.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect()
}

/// Find the one checklist line containing `needle` whose box is in the other
/// state, and return the byte range of its box and the box to put there.
fn checkbox(text: &str, needle: &str, checked: bool) -> Result<(usize, usize, String), String> {
    if needle.is_empty() {
        return Err("the text to look for is empty".into());
    }
    let mut wanted = Vec::new();
    let mut other_state = 0;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if let Some((box_at, is_checked, rest)) = checklist_box(line) {
            if rest.contains(needle) {
                if is_checked == checked {
                    wanted.push(offset + box_at);
                } else {
                    other_state += 1;
                }
            }
        }
        offset += line.len();
    }
    let (want, have) = if checked {
        ("checked", "unchecked")
    } else {
        ("unchecked", "checked")
    };
    match wanted.len() {
        1 => {
            let at = wanted[0];
            let new_box = if checked { "[ ]" } else { "[x]" };
            Ok((at, at + 3, new_box.to_string()))
        }
        0 if other_state > 0 => Err(format!(
            "no {want} checklist line contains it ({other_state} {have} one(s) do: already done?)"
        )),
        count => Err(format!(
            "{count} {want} checklist lines contain it, exactly one must"
        )),
    }
}

/// For a checklist line (`- [ ] `, `* [ ] `, `- [x] `, also indented), the byte
/// offset of its box within the line, whether it's checked, and the item text.
fn checklist_box(line: &str) -> Option<(usize, bool, &str)> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[indent..];
    let after_bullet = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))?;
    let checked = match after_bullet.get(..4)? {
        "[ ] " => false,
        "[x] " | "[X] " => true,
        _ => return None,
    };
    Some((indent + 2, checked, &after_bullet[4..]))
}

/// Parse an `--edits-file` body: `[{"old": "...", "new": "..."}, ...]`.
pub fn parse_edits_file(json: &str) -> Result<Vec<Edit>, String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Entry {
        old: String,
        new: String,
    }
    let entries: Vec<Entry> = serde_json::from_str(json).map_err(|e| {
        format!("--edits-file must be a JSON array of {{\"old\": ..., \"new\": ...}}: {e}")
    })?;
    Ok(entries
        .into_iter()
        .map(|e| Edit::Replace {
            old: e.old,
            new: e.new,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rep(old: &str, new: &str) -> Edit {
        Edit::Replace {
            old: old.into(),
            new: new.into(),
        }
    }

    #[test]
    fn unique_match_replaces_only_it() {
        let (out, changes) = apply_edits("alpha\nbeta\ngamma", &[rep("beta", "BETA")]).unwrap();
        assert_eq!(out, "alpha\nBETA\ngamma");
        assert_eq!(
            changes,
            vec![Change {
                edit: 1,
                line: 2,
                old: vec!["beta".into()],
                new: vec!["BETA".into()],
            }]
        );
    }

    #[test]
    fn no_match_fails_with_count() {
        let err = apply_edits("alpha", &[rep("zeta", "x")]).unwrap_err();
        assert!(
            err.contains("edit 1") && err.contains("occurs 0 times"),
            "{err}"
        );
    }

    #[test]
    fn two_matches_fail_with_count() {
        let err = apply_edits("a b a", &[rep("a", "x")]).unwrap_err();
        assert!(err.contains("occurs 2 times"), "{err}");
    }

    #[test]
    fn overlapping_matches_count() {
        let err = apply_edits("aaa", &[rep("aa", "b")]).unwrap_err();
        assert!(err.contains("occurs 2 times"), "{err}");
        let text = "- [ ] x\n- [ ] x\n- [ ] x";
        let err = apply_edits(text, &[rep("- [ ] x\n- [ ] x", "y")]).unwrap_err();
        assert!(err.contains("occurs 2 times"), "{err}");
        // Multi-byte text still matches on character boundaries.
        let (out, _) = apply_edits("é—é", &[rep("—", "-")]).unwrap();
        assert_eq!(out, "é-é");
    }

    #[test]
    fn edits_apply_in_sequence() {
        let (out, _) = apply_edits("one", &[rep("one", "two"), rep("two", "three")]).unwrap();
        assert_eq!(out, "three");
        // A later failure means nothing applies (the caller writes nothing).
        let err = apply_edits("one", &[rep("one", "two"), rep("one", "x")]).unwrap_err();
        assert!(err.starts_with("edit 2"), "{err}");
    }

    #[test]
    fn check_and_uncheck() {
        let text = "Todo:\n- [ ] write tests\n- [ ] ship it\n";
        let (out, changes) = apply_edits(text, &[Edit::Check("tests".into())]).unwrap();
        assert_eq!(out, "Todo:\n- [x] write tests\n- [ ] ship it\n");
        assert_eq!(changes[0].line, 2);
        assert_eq!(changes[0].old, vec!["- [ ] write tests"]);
        assert_eq!(changes[0].new, vec!["- [x] write tests"]);
        let (back, _) = apply_edits(&out, &[Edit::Uncheck("tests".into())]).unwrap();
        assert_eq!(back, text);
        // `*` bullets, indentation and `[X]` work too.
        let (out, _) = apply_edits("  * [X] nested", &[Edit::Uncheck("nested".into())]).unwrap();
        assert_eq!(out, "  * [ ] nested");
    }

    #[test]
    fn already_checked_line_fails() {
        let err = apply_edits("- [x] done", &[Edit::Check("done".into())]).unwrap_err();
        assert!(err.contains("already done"), "{err}");
    }

    #[test]
    fn check_needs_exactly_one_line() {
        let err = apply_edits("- [ ] a1\n- [ ] a2", &[Edit::Check("a".into())]).unwrap_err();
        assert!(err.contains("2 unchecked checklist lines"), "{err}");
        let err = apply_edits("a plain line", &[Edit::Check("plain".into())]).unwrap_err();
        assert!(err.contains("0 unchecked checklist lines"), "{err}");
    }

    #[test]
    fn crlf_text_keeps_its_line_endings() {
        let text = "- [ ] a\r\n- [ ] b\r\nend";
        let (out, changes) = apply_edits(text, &[Edit::Check("b".into())]).unwrap();
        assert_eq!(out, "- [ ] a\r\n- [x] b\r\nend");
        assert_eq!(changes[0].old, vec!["- [ ] b"]);
        let (out, _) = apply_edits(text, &[rep("a\r\n- [ ] b", "ab")]).unwrap();
        assert_eq!(out, "- [ ] ab\r\nend");
    }

    #[test]
    fn multi_line_change_lists_whole_lines() {
        let (_, changes) = apply_edits("x\nfoo\nbar\ny", &[rep("oo\nba", "OO\nBA\nnew")]).unwrap();
        assert_eq!(changes[0].line, 2);
        assert_eq!(changes[0].old, vec!["foo", "bar"]);
        assert_eq!(changes[0].new, vec!["fOO", "BA", "newr"]);
    }

    #[test]
    fn empty_old_text_is_rejected() {
        assert!(apply_edits("abc", &[rep("", "x")]).is_err());
    }

    #[test]
    fn edits_file_parses() {
        let edits = parse_edits_file(r#"[{"old": "a\nb", "new": "c"}]"#).unwrap();
        assert_eq!(edits, vec![rep("a\nb", "c")]);
        assert!(parse_edits_file(r#"[{"old": "a"}]"#).is_err());
        assert!(parse_edits_file(r#"{"old": "a", "new": "b"}"#).is_err());
    }
}
