use std::collections::HashMap;

/// Tracks which documents the server knows about and their versions, so the client never sends
/// `didChange` for an unopened document or reuses a version number. Pure logic, no I/O.
#[derive(Debug, Default)]
pub struct DocumentSync {
    versions: HashMap<String, i32>,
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
        self.versions.remove(key).is_some()
    }

    pub fn clear(&mut self) {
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
