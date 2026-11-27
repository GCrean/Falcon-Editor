use std::ops::Range;
use std::path::{Path, PathBuf};

use ropey::Rope;

use crate::error::{CoreError, Result};
use crate::text::is_word_char;

/// A selection in char offsets. `head` is the moving end (the caret).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn caret(at: usize) -> Self {
        Self { anchor: at, head: at }
    }
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineEnding {
    Lf,
    CrLf,
}

#[derive(Clone, Debug)]
struct Edit {
    at: usize,
    removed: String,
    inserted: String,
    before: Selection,
    after: Selection,
}

/// A text document with selection and undo history. All offsets are char offsets.
pub struct Buffer {
    rope: Rope,
    path: Option<PathBuf>,
    selection: Selection,
    goal_col: Option<usize>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    saved_depth: Option<usize>,
    coalesce: bool,
    line_ending: LineEnding,
    version: u64,
    changed_from: Option<usize>,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::from_text("")
    }
}

impl Buffer {
    pub fn from_text(text: &str) -> Self {
        let line_ending = if text.contains("\r\n") { LineEnding::CrLf } else { LineEnding::Lf };
        let normalized = text.replace("\r\n", "\n");
        Self {
            rope: Rope::from_str(&normalized),
            path: None,
            selection: Selection::default(),
            goal_col: None,
            undo: Vec::new(),
            redo: Vec::new(),
            saved_depth: Some(0),
            coalesce: false,
            line_ending,
            version: 0,
            changed_from: None,
        }
    }

    /// Replace the whole content with `text` read from disk: history is cleared and the buffer is
    /// clean. Used when a file changes on disk and the buffer has no unsaved edits.
    pub fn reload(&mut self, text: &str) {
        self.line_ending = if text.contains("\r\n") { LineEnding::CrLf } else { LineEnding::Lf };
        self.rope = Rope::from_str(&text.replace("\r\n", "\n"));
        self.undo.clear();
        self.redo.clear();
        self.saved_depth = Some(0);
        self.coalesce = false;
        self.goal_col = None;
        self.version += 1;
        self.changed_from = Some(0);
        let max = self.rope.len_chars();
        self.selection = Selection { anchor: self.selection.anchor.min(max), head: self.selection.head.min(max) };
    }

    pub fn from_bytes(path: PathBuf, bytes: Vec<u8>) -> Result<Self> {
        let text = String::from_utf8(bytes).map_err(|_| CoreError::NotUtf8(path.clone()))?;
        let mut buf = Self::from_text(text.strip_prefix('\u{feff}').unwrap_or(&text));
        buf.path = Some(path);
        Ok(buf)
    }

    // ---- inspection ----
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
    /// First line touched since the last call; consumers use it to invalidate per-line caches.
    pub fn take_changed_from(&mut self) -> Option<usize> {
        self.changed_from.take()
    }
    /// Increments on every content change (including undo/redo).
    pub fn version(&self) -> u64 {
        self.version
    }
    pub fn is_dirty(&self) -> bool {
        self.saved_depth != Some(self.undo.len())
    }
    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }
    pub fn line_count(&self) -> usize {
        self.rope.len_lines()
    }
    pub fn text(&self) -> String {
        self.rope.to_string()
    }
    pub fn slice(&self, range: Range<usize>) -> String {
        let max = self.len_chars();
        self.rope.slice(range.start.min(max)..range.end.min(max)).to_string()
    }
    /// Text of line `idx` without its trailing newline.
    pub fn line_text(&self, idx: usize) -> String {
        if idx >= self.line_count() {
            return String::new();
        }
        let mut s = self.rope.line(idx).to_string();
        if s.ends_with('\n') {
            s.pop();
        }
        s
    }
    pub fn line_len_chars(&self, idx: usize) -> usize {
        if idx >= self.line_count() {
            return 0;
        }
        let line = self.rope.line(idx);
        let n = line.len_chars();
        if n > 0 && line.char(n - 1) == '\n' {
            n - 1
        } else {
            n
        }
    }
    pub fn char_to_line_col(&self, offset: usize) -> (usize, usize) {
        let offset = offset.min(self.len_chars());
        let line = self.rope.char_to_line(offset);
        (line, offset - self.rope.line_to_char(line))
    }
    pub fn line_col_to_char(&self, line: usize, col: usize) -> usize {
        let line = line.min(self.line_count().saturating_sub(1));
        self.rope.line_to_char(line) + col.min(self.line_len_chars(line))
    }
    pub fn char_to_utf16(&self, offset: usize) -> usize {
        self.rope.char_to_utf16_cu(offset.min(self.len_chars()))
    }
    pub fn utf16_to_char(&self, offset: usize) -> usize {
        self.rope.utf16_cu_to_char(offset.min(self.rope.len_utf16_cu()))
    }
    pub fn selection(&self) -> Selection {
        self.selection
    }
    pub fn cursor(&self) -> usize {
        self.selection.head
    }
    pub fn selected_text(&self) -> Option<String> {
        (!self.selection.is_empty()).then(|| self.slice(self.selection.range()))
    }
    /// Content as it should be written to disk (original line endings restored).
    pub fn to_disk_string(&self) -> String {
        match self.line_ending {
            LineEnding::Lf => self.text(),
            LineEnding::CrLf => self.text().replace('\n', "\r\n"),
        }
    }
    /// Record the file path without touching the saved/dirty state.
    pub fn set_path(&mut self, path: PathBuf) {
        self.path = Some(path);
    }
    pub fn mark_saved(&mut self, path: Option<PathBuf>) {
        if let Some(p) = path {
            self.path = Some(p);
        }
        self.saved_depth = Some(self.undo.len());
        self.coalesce = false;
    }

    // ---- selection ----
    pub fn set_selection(&mut self, sel: Selection) {
        let max = self.len_chars();
        self.selection = Selection { anchor: sel.anchor.min(max), head: sel.head.min(max) };
        self.goal_col = None;
        self.coalesce = false;
    }
    pub fn select_all(&mut self) {
        self.set_selection(Selection { anchor: 0, head: self.len_chars() });
    }

    fn move_head(&mut self, head: usize, extend: bool) {
        self.selection.head = head;
        if !extend {
            self.selection.anchor = head;
        }
        self.coalesce = false;
    }

    pub fn move_left(&mut self, extend: bool) {
        self.goal_col = None;
        if !extend && !self.selection.is_empty() {
            let start = self.selection.range().start;
            return self.move_head(start, false);
        }
        self.move_head(self.selection.head.saturating_sub(1), extend);
    }
    pub fn move_right(&mut self, extend: bool) {
        self.goal_col = None;
        if !extend && !self.selection.is_empty() {
            let end = self.selection.range().end;
            return self.move_head(end, false);
        }
        self.move_head((self.selection.head + 1).min(self.len_chars()), extend);
    }
    /// Move the caret by `lines`, preserving the goal column across short lines.
    pub fn move_vertical(&mut self, lines: isize, extend: bool) {
        let (line, col) = self.char_to_line_col(self.selection.head);
        let goal = self.goal_col.unwrap_or(col);
        let target = line as isize + lines;
        let head = if target < 0 {
            0
        } else if target as usize >= self.line_count() {
            self.len_chars()
        } else {
            self.line_col_to_char(target as usize, goal)
        };
        self.move_head(head, extend);
        self.goal_col = Some(goal);
    }
    /// Smart home: goes to the first non-blank column, or to column 0 if already there.
    pub fn move_line_start(&mut self, extend: bool) {
        let (line, col) = self.char_to_line_col(self.selection.head);
        let indent = self.line_text(line).chars().take_while(|c| *c == ' ' || *c == '\t').count();
        let target = if col == indent { 0 } else { indent };
        self.goal_col = None;
        self.move_head(self.line_col_to_char(line, target), extend);
    }
    pub fn move_line_end(&mut self, extend: bool) {
        let (line, _) = self.char_to_line_col(self.selection.head);
        self.goal_col = None;
        self.move_head(self.line_col_to_char(line, usize::MAX), extend);
    }
    pub fn move_doc_start(&mut self, extend: bool) {
        self.goal_col = None;
        self.move_head(0, extend);
    }
    pub fn move_doc_end(&mut self, extend: bool) {
        self.goal_col = None;
        self.move_head(self.len_chars(), extend);
    }
    pub fn word_boundary_left(&self, from: usize) -> usize {
        let mut i = from;
        while i > 0 && !is_word_char(self.rope.char(i - 1)) {
            i -= 1;
        }
        while i > 0 && is_word_char(self.rope.char(i - 1)) {
            i -= 1;
        }
        i
    }
    pub fn word_boundary_right(&self, from: usize) -> usize {
        let n = self.len_chars();
        let mut i = from;
        while i < n && !is_word_char(self.rope.char(i)) {
            i += 1;
        }
        while i < n && is_word_char(self.rope.char(i)) {
            i += 1;
        }
        i
    }
    pub fn move_word_left(&mut self, extend: bool) {
        self.goal_col = None;
        self.move_head(self.word_boundary_left(self.selection.head), extend);
    }
    pub fn move_word_right(&mut self, extend: bool) {
        self.goal_col = None;
        self.move_head(self.word_boundary_right(self.selection.head), extend);
    }

    // ---- editing ----
    /// Replace `range` with `text`, recording undo history. Caret lands after the inserted text.
    pub fn replace(&mut self, range: Range<usize>, text: &str) {
        let max = self.len_chars();
        let range = range.start.min(max)..range.end.min(max);
        if range.is_empty() && text.is_empty() {
            return;
        }
        let removed = self.slice(range.clone());
        let before = self.selection;
        self.apply(range.start, range.end, text);
        self.selection = Selection::caret(range.start + text.chars().count());
        self.goal_col = None;
        let edit = Edit {
            at: range.start,
            removed,
            inserted: text.to_string(),
            before,
            after: self.selection,
        };
        self.push_edit(edit);
    }

    /// Replace several ranges as one undoable edit (overlapping ranges are dropped). The caret lands
    /// after the last replacement.
    pub fn replace_many(&mut self, mut edits: Vec<(Range<usize>, String)>) {
        let max = self.len_chars();
        edits.retain(|(r, _)| r.start <= r.end && r.end <= max);
        edits.sort_by_key(|(r, _)| (r.start, r.end));
        let mut kept: Vec<(Range<usize>, String)> = Vec::with_capacity(edits.len());
        for e in edits {
            if kept.last().map_or(true, |(prev, _)| prev.end <= e.0.start) {
                kept.push(e);
            }
        }
        let (Some(first), Some(last)) = (kept.first().map(|(r, _)| r.start), kept.last().map(|(r, _)| r.end)) else { return };
        let mut combined = String::new();
        let mut at = first;
        for (range, text) in &kept {
            combined.push_str(&self.slice(at..range.start));
            combined.push_str(text);
            at = range.end;
        }
        self.replace(first..last, &combined);
    }

    fn apply(&mut self, start: usize, end: usize, text: &str) {
        let line = self.rope.char_to_line(start.min(self.rope.len_chars()));
        self.changed_from = Some(self.changed_from.map_or(line, |l| l.min(line)));
        if end > start {
            self.rope.remove(start..end);
        }
        if !text.is_empty() {
            self.rope.insert(start, text);
        }
        self.version += 1;
    }

    fn push_edit(&mut self, edit: Edit) {
        if !self.redo.is_empty() {
            self.redo.clear();
            if self.saved_depth.is_some_and(|d| d > self.undo.len()) {
                self.saved_depth = None;
            }
        }
        let single = edit.removed.is_empty()
            && edit.inserted.chars().count() == 1
            && edit.inserted != "\n";
        if self.coalesce && single {
            if let Some(last) = self.undo.last_mut() {
                if last.removed.is_empty() && last.at + last.inserted.chars().count() == edit.at {
                    last.inserted.push_str(&edit.inserted);
                    last.after = edit.after;
                    return;
                }
            }
        }
        self.coalesce = single;
        self.undo.push(edit);
    }

    /// Replace the selection (or insert at the caret).
    pub fn insert(&mut self, text: &str) {
        self.replace(self.selection.range(), text);
    }

    /// Insert a newline keeping the current line's indentation.
    pub fn insert_newline(&mut self) {
        let (line, col) = self.char_to_line_col(self.selection.range().start);
        let indent: String = self
            .line_text(line)
            .chars()
            .take(col)
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        self.insert(&format!("\n{indent}"));
    }

    pub fn delete_backward(&mut self) {
        if !self.selection.is_empty() {
            return self.insert("");
        }
        let at = self.selection.head;
        if at > 0 {
            self.replace(at - 1..at, "");
        }
    }
    pub fn delete_forward(&mut self) {
        if !self.selection.is_empty() {
            return self.insert("");
        }
        let at = self.selection.head;
        if at < self.len_chars() {
            self.replace(at..at + 1, "");
        }
    }
    pub fn delete_word_backward(&mut self) {
        if self.selection.is_empty() {
            let at = self.selection.head;
            self.replace(self.word_boundary_left(at)..at, "");
        } else {
            self.insert("");
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(edit) = self.undo.pop() else { return false };
        let end = edit.at + edit.inserted.chars().count();
        self.apply(edit.at, end, &edit.removed);
        self.selection = edit.before;
        self.goal_col = None;
        self.coalesce = false;
        self.redo.push(edit);
        true
    }
    pub fn redo(&mut self) -> bool {
        let Some(edit) = self.redo.pop() else { return false };
        let end = edit.at + edit.removed.chars().count();
        self.apply(edit.at, end, &edit.inserted);
        self.selection = edit.after;
        self.goal_col = None;
        self.coalesce = false;
        self.undo.push(edit);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_replacements_undo_together() {
        let mut b = Buffer::from_text("one two one two one");
        b.replace_many(vec![(0..3, "1".into()), (8..11, "1".into()), (16..19, "1".into()), (4..7, "2".into()), (5..6, "zz".into())]);
        assert_eq!(b.text(), "1 2 1 two 1");
        assert!(b.undo());
        assert_eq!(b.text(), "one two one two one");
        assert!(!b.undo(), "one step");
        assert!(b.redo());
        assert_eq!(b.text(), "1 2 1 two 1");
        b.replace_many(vec![]);
    }

    #[test]
    fn typing_coalesces_and_undoes() {
        let mut b = Buffer::default();
        for c in "hello".chars() {
            b.insert(&c.to_string());
        }
        assert_eq!(b.text(), "hello");
        assert!(b.is_dirty());
        assert!(b.undo());
        assert_eq!(b.text(), "");
        assert!(!b.is_dirty());
        assert!(b.redo());
        assert_eq!(b.text(), "hello");
        assert_eq!(b.cursor(), 5);
    }

    #[test]
    fn dirty_tracks_save_point() {
        let mut b = Buffer::from_text("abc");
        b.set_selection(Selection::caret(3));
        b.insert("d");
        b.mark_saved(None);
        assert!(!b.is_dirty());
        b.insert("e");
        assert!(b.is_dirty());
        b.undo();
        assert_eq!(b.text(), "abcd");
        assert!(!b.is_dirty());
    }

    #[test]
    fn crlf_is_preserved() {
        let b = Buffer::from_text("a\r\nb\r\n");
        assert_eq!(b.text(), "a\nb\n");
        assert_eq!(b.to_disk_string(), "a\r\nb\r\n");
        assert_eq!(b.line_count(), 3);
    }

    #[test]
    fn vertical_movement_keeps_goal_column() {
        let mut b = Buffer::from_text("abcdef\nab\nabcdef");
        b.set_selection(Selection::caret(5));
        b.move_vertical(1, false);
        assert_eq!(b.char_to_line_col(b.cursor()), (1, 2));
        b.move_vertical(1, false);
        assert_eq!(b.char_to_line_col(b.cursor()), (2, 5));
    }

    #[test]
    fn newline_keeps_indent_and_selection_replace() {
        let mut b = Buffer::from_text("    foo");
        b.move_doc_end(false);
        b.insert_newline();
        assert_eq!(b.text(), "    foo\n    ");
        b.select_all();
        b.insert("x");
        assert_eq!(b.text(), "x");
        b.undo();
        assert_eq!(b.text(), "    foo\n    ");
    }

    #[test]
    fn smart_home_toggles() {
        let mut b = Buffer::from_text("    foo");
        b.move_doc_end(false);
        b.move_line_start(false);
        assert_eq!(b.cursor(), 4);
        b.move_line_start(false);
        assert_eq!(b.cursor(), 0);
    }

    #[test]
    fn reload_resets_history_and_dirty_state() {
        let mut b = Buffer::from_text("old");
        b.set_selection(Selection::caret(3));
        b.insert("!");
        assert!(b.is_dirty());
        let v = b.version();
        b.reload("brand new\r\ntext");
        assert_eq!(b.text(), "brand new\ntext");
        assert!(!b.is_dirty());
        assert!(!b.undo(), "history is gone");
        assert!(b.version() > v);
        assert_eq!(b.to_disk_string(), "brand new\r\ntext");
        assert_eq!(b.take_changed_from(), Some(0));
    }

    #[test]
    fn utf16_conversion() {
        let b = Buffer::from_text("a\u{1F600}b");
        assert_eq!(b.char_to_utf16(2), 3);
        assert_eq!(b.utf16_to_char(3), 2);
    }
}
