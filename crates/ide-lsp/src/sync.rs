use std::collections::HashMap;

/// Tracks which documents the server knows about and their versions, so the client never sends
/// `didChange` for an unopened document or reuses a version number. Pure logic, no I/O.
#[derive(Debug, Default)]
pub struct DocumentSync {
    versions: HashMap<String, i32>,
    /// The text the server has, to send only what changed.
    texts: HashMap<String, String>,
}

/// One edit of a document: replace the range (0-based line, UTF-16 column) with `text`.
#[derive(Debug, PartialEq, Eq)]
pub struct TextChange {
    pub start: (u32, u32),
    pub end: (u32, u32),
    pub text: String,
}

/// Line and UTF-16 column of byte offset `at` in `s` (lines end at `\n`).
fn position_at(s: &str, at: usize) -> (u32, u32) {
    let before = &s[..at];
    let line = before.matches('\n').count() as u32;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    (line, before[line_start..].encode_utf16().count() as u32)
}

/// The smallest single edit that turns `old` into `new`: everything outside the common start and end stays.
/// `None` when the texts are equal.
pub fn text_change(old: &str, new: &str) -> Option<TextChange> {
    if old == new {
        return None;
    }
    let prefix = old.chars().zip(new.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum::<usize>();
    let (old_rest, new_rest) = (&old[prefix..], &new[prefix..]);
    let suffix = old_rest.chars().rev().zip(new_rest.chars().rev()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum::<usize>();
    Some(TextChange {
        start: position_at(old, prefix),
        end: position_at(old, old.len() - suffix),
        text: new_rest[..new_rest.len() - suffix].to_string(),
    })
}

impl DocumentSync {
    pub fn is_open(&self, key: &str) -> bool {
        self.versions.contains_key(key)
    }

    /// Returns the initial version, or `None` if already open.
    pub fn open(&mut self, key: &str) -> Option<i32> {
        if self.is_open(key) {
            return None;
        }
        self.versions.insert(key.to_string(), 1);
        Some(1)
    }

    /// Returns the next version, or `None` if the document is not open.
    pub fn change(&mut self, key: &str) -> Option<i32> {
        let v = self.versions.get_mut(key)?;
        *v += 1;
        Some(*v)
    }

    pub fn close(&mut self, key: &str) -> bool {
        self.texts.remove(key);
        self.versions.remove(key).is_some()
    }

    /// Remember `text` as what the server has; returns what it had before.
    pub fn set_text(&mut self, key: &str, text: &str) -> Option<String> {
        self.texts.insert(key.to_string(), text.to_string())
    }

    /// Number of lines of the text the server has for `key`.
    pub fn line_count(&self, key: &str) -> Option<usize> {
        self.texts.get(key).map(|t| t.split('\n').count())
    }

    pub fn clear(&mut self) {
        self.texts.clear();
        self.versions.clear();
    }

    pub fn open_count(&self) -> usize {
        self.versions.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_the_smallest_edit() {
        assert_eq!(text_change("same", "same"), None);
        let c = text_change("fn main() {\n    a();\n}\n", "fn main() {\n    ab();\n}\n").unwrap();
        assert_eq!((c.start, c.end, c.text.as_str()), ((1, 5), (1, 5), "b"));
        let c = text_change("a\nb\nc", "a\nc").unwrap();
        assert_eq!((c.start, c.end, c.text.as_str()), ((1, 0), (2, 0), ""), "a deleted line");
        let c = text_change("", "hi").unwrap();
        assert_eq!((c.start, c.end, c.text.as_str()), ((0, 0), (0, 0), "hi"));
        // Columns count UTF-16 units: the emoji is two.
        let c = text_change("\u{1F600}x", "\u{1F600}yx").unwrap();
        assert_eq!((c.start, c.end, c.text.as_str()), ((0, 2), (0, 2), "y"));
    }

    use super::*;

    #[test]
    fn versions_are_monotonic_and_guarded() {
        let mut s = DocumentSync::default();
        assert_eq!(s.change("a"), None, "change before open");
        assert_eq!(s.open("a"), Some(1));
        assert_eq!(s.open("a"), None, "double open");
        assert_eq!(s.change("a"), Some(2));
        assert_eq!(s.change("a"), Some(3));
        assert!(s.close("a"));
        assert!(!s.close("a"));
        assert_eq!(s.open("a"), Some(1), "reopen restarts at 1");
    }
}
