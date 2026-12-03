//! Local backups of text lineark is about to overwrite.
//!
//! Linear's public API no longer returns old versions of rich text, so before an
//! update replaces a description, comment body or content, lineark saves the
//! current text to `<root>/<kind>/<key>/<UTC timestamp>.md`. The root is
//! `$LINEARK_BACKUP_DIR`, else `$XDG_STATE_HOME/lineark/backups`, else
//! `~/.local/state/lineark/backups`. Directories are 0700 and files 0600, and only
//! the newest [`KEEP`] backups per key are kept. `LINEARK_NO_BACKUP=1` turns
//! backups off. Restore with e.g. `lineark issues update ENG-123 -d - < <file>`.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Backups kept per key; older ones are deleted after each write.
pub const KEEP: usize = 50;

/// Whether `LINEARK_NO_BACKUP` turns backups off (`1`, `true` or `yes`).
pub fn disabled() -> bool {
    disabled_by(std::env::var_os("LINEARK_NO_BACKUP"))
}

fn disabled_by(value: Option<OsString>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.to_string_lossy().trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}

/// Save `text`, the current value about to be overwritten. Returns the file
/// written, or `None` when backups are off or the old text is empty. An error
/// means the update must not happen.
pub fn save(kind: &str, key: &str, text: &str) -> anyhow::Result<Option<PathBuf>> {
    if disabled() || text.is_empty() {
        return Ok(None);
    }
    let root = root(|name| std::env::var_os(name), home::home_dir())?;
    save_in(&root, kind, key, text, chrono::Utc::now())
        .map(Some)
        .map_err(|e| {
            anyhow::anyhow!(
                "Could not back up the current text of {kind} {key} under {} ({e}), so \
                 nothing was changed. Fix the directory, or set LINEARK_NO_BACKUP=1 to \
                 update without a backup.",
                root.display()
            )
        })
}

/// The backups root, from the environment (`var`) and the home directory.
fn root(var: impl Fn(&str) -> Option<OsString>, home: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let non_empty = |name: &str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = non_empty("LINEARK_BACKUP_DIR") {
        return Ok(dir);
    }
    // The XDG spec says to ignore a relative XDG_STATE_HOME.
    let state = non_empty("XDG_STATE_HOME")
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| h.join(".local").join("state")))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Could not find a directory for backups (no HOME). Set LINEARK_BACKUP_DIR, \
                 or LINEARK_NO_BACKUP=1 to update without a backup."
            )
        })?;
    Ok(state.join("lineark").join("backups"))
}

fn save_in(
    root: &Path,
    kind: &str,
    key: &str,
    text: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> std::io::Result<PathBuf> {
    let dir = root.join(path_segment(kind)).join(path_segment(key));
    create_private_dir(&dir)?;
    let stamp = now.format("%Y%m%dT%H%M%S%.3fZ").to_string();
    let mut path = dir.join(format!("{stamp}.md"));
    let mut n = 1;
    let mut file = loop {
        match open_private_new(&path) {
            Ok(f) => break f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                n += 1;
                path = dir.join(format!("{stamp}-{n}.md"));
            }
            Err(e) => return Err(e),
        }
    };
    // A partial file would look like a valid (truncated) backup: remove it.
    if let Err(e) = file
        .write_all(text.as_bytes())
        .and_then(|_| file.sync_all())
    {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    if let Err(e) = rotate(&dir, KEEP) {
        eprintln!(
            "warning: could not delete old backups in {}: {e}",
            dir.display()
        );
    }
    Ok(path)
}

/// Keep a key's directory to one path segment, whatever the identifier holds.
fn path_segment(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "_".into()
    } else {
        cleaned
    }
}

/// Delete all but the newest `keep` backups in `dir` (names sort by time).
fn rotate(dir: &Path, keep: usize) -> std::io::Result<()> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    if files.len() <= keep {
        return Ok(());
    }
    files.sort();
    for old in &files[..files.len() - keep] {
        std::fs::remove_file(old)?;
    }
    Ok(())
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    // The key directory holds the text; make sure it's private even if it existed.
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(unix)]
fn open_private_new(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_private_new(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(secs: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc.timestamp_opt(1_800_000_000 + secs, 0).unwrap()
    }

    #[test]
    fn layout_and_content() {
        let tmp = tempfile::tempdir().unwrap();
        let path = save_in(tmp.path(), "issue", "ENG-123", "old text\n", at(0)).unwrap();
        assert_eq!(
            path.parent().unwrap(),
            tmp.path().join("issue").join("ENG-123")
        );
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(name.ends_with("Z.md") && name.starts_with("2027"), "{name}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old text\n");
    }

    #[cfg(unix)]
    #[test]
    fn private_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = save_in(tmp.path(), "comment", "abc", "x", at(0)).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&tmp.path().join("comment")), 0o700);
    }

    #[test]
    fn rotation_keeps_newest_50() {
        let tmp = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for i in 0..55 {
            paths.push(save_in(tmp.path(), "issue", "ENG-1", &format!("v{i}"), at(i)).unwrap());
        }
        let dir = tmp.path().join("issue").join("ENG-1");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), KEEP);
        assert!(!paths[4].exists(), "oldest backups are deleted");
        assert!(paths[5].exists() && paths[54].exists());
    }

    #[test]
    fn same_millisecond_does_not_overwrite() {
        let tmp = tempfile::tempdir().unwrap();
        let a = save_in(tmp.path(), "issue", "ENG-1", "a", at(0)).unwrap();
        let b = save_in(tmp.path(), "issue", "ENG-1", "b", at(0)).unwrap();
        assert_ne!(a, b);
        assert_eq!(std::fs::read_to_string(a).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(b).unwrap(), "b");
    }

    #[test]
    fn keys_stay_one_segment() {
        assert_eq!(path_segment("../../etc"), "______etc");
        assert_eq!(path_segment("ENG-123"), "ENG-123");
        assert_eq!(path_segment(""), "_");
    }

    #[test]
    fn empty_text_is_not_backed_up() {
        // `save` returns before touching the filesystem.
        assert_eq!(save("issue", "ENG-1", "").unwrap(), None);
    }

    #[test]
    fn no_backup_env() {
        assert!(disabled_by(Some("1".into())));
        assert!(disabled_by(Some("true".into())));
        assert!(disabled_by(Some("yes".into())));
        assert!(!disabled_by(Some("false".into())));
        assert!(!disabled_by(Some("0".into())));
        assert!(!disabled_by(Some("".into())));
        assert!(!disabled_by(None));
    }

    #[test]
    fn root_precedence() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| OsString::from(v))
            }
        };
        let home = Some(PathBuf::from("/home/u"));
        assert_eq!(
            root(
                env(&[("LINEARK_BACKUP_DIR", "/b"), ("XDG_STATE_HOME", "/s")]),
                home.clone()
            )
            .unwrap(),
            PathBuf::from("/b")
        );
        assert_eq!(
            root(env(&[("XDG_STATE_HOME", "/s")]), home.clone()).unwrap(),
            PathBuf::from("/s/lineark/backups")
        );
        assert_eq!(
            root(env(&[("XDG_STATE_HOME", "")]), home.clone()).unwrap(),
            PathBuf::from("/home/u/.local/state/lineark/backups")
        );
        assert_eq!(
            root(env(&[("XDG_STATE_HOME", "relative/dir")]), home.clone()).unwrap(),
            PathBuf::from("/home/u/.local/state/lineark/backups"),
            "a relative XDG_STATE_HOME is ignored"
        );
        assert!(root(env(&[]), None).is_err());
    }
}
