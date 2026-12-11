//! Diffs of the agent's own file writes (architecture.md §4.6). The old content is read before
//! the write and the new one after; only UTF-8 text up to [LIMIT_BYTES] gets a diff.

use crate::agent::records::FileChange;
use similar::{ChangeTag, TextDiff};
use std::path::Path;

pub const LIMIT_BYTES: u64 = 1_048_576;

/// A file's text before a write, or why it gets no diff.
pub enum Before {
    Text(String),
    NoDiff(String),
}

/// Reads `path` before a write. A missing file is empty text: the write creates it.
pub fn before(path: &Path) -> Before {
    match read_text(path) {
        Ok(text) => Before::Text(text),
        Err(Unreadable::Missing) => Before::Text(String::new()),
        Err(Unreadable::Reason(reason)) => Before::NoDiff(reason),
    }
}

/// The change a finished write made.
pub fn after(path: &Path, before: Before) -> FileChange {
    let old = match before {
        Before::Text(text) => text,
        Before::NoDiff(reason) => return FileChange::NotGenerated { reason },
    };
    match read_text(path) {
        Ok(new) => text_change(&old, &new, &path.display().to_string()),
        Err(Unreadable::Missing) => FileChange::NotGenerated {
            reason: "the file is gone after the write".into(),
        },
        Err(Unreadable::Reason(reason)) => FileChange::NotGenerated { reason },
    }
}

/// A unified diff of `old` and `new` with its line counts.
pub fn text_change(old: &str, new: &str, name: &str) -> FileChange {
    let diff = TextDiff::from_lines(old, new);
    let (mut added, mut removed) = (0_u32, 0_u32);
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    FileChange::Text {
        diff: diff
            .unified_diff()
            .context_radius(3)
            .header(name, name)
            .to_string(),
        added,
        removed,
    }
}

enum Unreadable {
    Missing,
    Reason(String),
}

fn read_text(path: &Path) -> Result<String, Unreadable> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Unreadable::Missing);
        }
        Err(error) => return Err(Unreadable::Reason(format!("cannot read the file: {error}"))),
    };
    if !metadata.is_file() {
        return Err(Unreadable::Reason("not a regular file".into()));
    }
    if metadata.len() > LIMIT_BYTES {
        return Err(Unreadable::Reason("larger than 1 MB".into()));
    }
    let bytes = std::fs::read(path)
        .map_err(|error| Unreadable::Reason(format!("cannot read the file: {error}")))?;
    String::from_utf8(bytes).map_err(|_| Unreadable::Reason("not UTF-8 text".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_yields_a_unified_diff_with_counts() {
        let path = std::env::temp_dir().join(format!(
            "harnessgeek-diff-{}.sh",
            uuid::Uuid::new_v4().simple()
        ));
        let created = before(&path);
        std::fs::write(&path, "a\nb\nc\n").unwrap();
        let FileChange::Text { added, removed, .. } = after(&path, created) else {
            panic!()
        };
        assert_eq!((added, removed), (3, 0));
        let edited = before(&path);
        std::fs::write(&path, "a\nB\nc\nd\n").unwrap();
        let FileChange::Text {
            diff,
            added,
            removed,
        } = after(&path, edited)
        else {
            panic!()
        };
        assert_eq!((added, removed), (2, 1));
        assert!(diff.contains("-b\n+B\n"), "{diff}");
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert!(matches!(before(&path), Before::NoDiff(reason) if reason == "not UTF-8 text"));
        std::fs::remove_file(path).unwrap();
    }
}
