//! Line-level comparison of a file with its committed text, for the editor's gutter marks.
use similar::TextDiff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineChangeKind {
    Added,
    Modified,
    /// Lines were deleted just before `line`.
    Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineChange {
    /// First affected line of the new text (0-based).
    pub line: usize,
    /// Number of lines in the new text (0 for `Removed`).
    pub count: usize,
    pub kind: LineChangeKind,
}

/// Differences between `old` (HEAD) and `new` (the buffer), as ranges of `new`'s lines.
pub fn line_changes(old: &str, new: &str) -> Vec<LineChange> {
    let diff = TextDiff::from_lines(old, new);
    let mut out = Vec::new();
    for group in diff.grouped_ops(0) {
        for op in group {
            let (tag, _old_range, new_range) = op.as_tag_tuple();
            let old_len = _old_range.len();
            match tag {
                similar::DiffTag::Equal => {}
                similar::DiffTag::Insert => out.push(LineChange { line: new_range.start, count: new_range.len(), kind: LineChangeKind::Added }),
                similar::DiffTag::Delete => out.push(LineChange { line: new_range.start, count: 0, kind: LineChangeKind::Removed }),
                similar::DiffTag::Replace => {
                    // More lines than before: the surplus is new, the rest were edited.
                    let modified = old_len.min(new_range.len());
                    out.push(LineChange { line: new_range.start, count: modified, kind: LineChangeKind::Modified });
                    if new_range.len() > modified {
                        out.push(LineChange { line: new_range.start + modified, count: new_range.len() - modified, kind: LineChangeKind::Added });
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use LineChangeKind::*;

    fn lc(line: usize, count: usize, kind: LineChangeKind) -> LineChange {
        LineChange { line, count, kind }
    }

    #[test]
    fn no_changes() {
        assert!(line_changes("a\nb\n", "a\nb\n").is_empty());
    }

    #[test]
    fn added_modified_and_removed_lines() {
        assert_eq!(line_changes("a\nb\n", "a\nb\nc\nd\n"), [lc(2, 2, Added)]);
        assert_eq!(line_changes("a\nb\nc\n", "a\nB\nc\n"), [lc(1, 1, Modified)]);
        assert_eq!(line_changes("a\nb\nc\n", "a\nc\n"), [lc(1, 0, Removed)]);
        assert_eq!(line_changes("a\nb\n", "a\nX\nY\nZ\n"), [lc(1, 1, Modified), lc(2, 2, Added)]);
    }

    #[test]
    fn a_new_file_is_all_added() {
        assert_eq!(line_changes("", "x\ny\n"), [lc(0, 2, Added)]);
    }
}
