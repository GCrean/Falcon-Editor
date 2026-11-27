//! Text edits as language servers describe them (0-based line, UTF-16 column) and a pure function
//! that applies them to a string.
use std::path::PathBuf;

/// Replace the range with `new_text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspTextEdit {
    pub start_line: u32,
    pub start_col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub new_text: String,
}

/// All edits a server wants in one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEdits {
    pub path: PathBuf,
    pub edits: Vec<LspTextEdit>,
}

/// Byte offset of (line, UTF-16 column) in `text`; positions past the end clamp to it.
fn offset_of(text: &str, line: u32, col: u32) -> usize {
    let mut start = 0usize;
    for _ in 0..line {
        match text[start..].find('\n') {
            Some(i) => start += i + 1,
            None => return text.len(),
        }
    }
    let line_end = text[start..].find('\n').map(|i| start + i).unwrap_or(text.len());
    let mut units = 0u32;
    for (i, ch) in text[start..line_end].char_indices() {
        if units >= col {
            return start + i;
        }
        units += ch.len_utf16() as u32;
    }
    // A trailing '\r' of a CRLF line is not part of the addressable columns.
    let content_end = if text[start..line_end].ends_with('\r') { line_end - 1 } else { line_end };
    content_end.max(start)
}

/// Apply non-overlapping `edits` (any order) to `text`.
pub fn apply_edits(text: &str, edits: &[LspTextEdit]) -> String {
    let mut spans: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            let start = offset_of(text, e.start_line, e.start_col);
            let end = offset_of(text, e.end_line, e.end_col).max(start);
            (start, end, e.new_text.as_str())
        })
        .collect();
    spans.sort_by_key(|(s, e, _)| (*s, *e));
    let mut out = String::with_capacity(text.len());
    let mut at = 0usize;
    for (start, end, new_text) in spans {
        if start < at {
            continue; // overlapping edit: servers must not send these; skip rather than corrupt
        }
        out.push_str(&text[at..start]);
        out.push_str(new_text);
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(sl: u32, sc: u32, el: u32, ec: u32, t: &str) -> LspTextEdit {
        LspTextEdit { start_line: sl, start_col: sc, end_line: el, end_col: ec, new_text: t.into() }
    }

    #[test]
    fn renames_every_occurrence_in_any_order() {
        let text = "fn foo() {}\nfoo();\n";
        let out = apply_edits(text, &[edit(1, 0, 1, 3, "bar"), edit(0, 3, 0, 6, "bar")]);
        assert_eq!(out, "fn bar() {}\nbar();\n");
    }

    #[test]
    fn columns_are_utf16_units() {
        // '😀' is two UTF-16 units; the identifier starts at column 3.
        let out = apply_edits("😀 ab\n", &[edit(0, 3, 0, 5, "xyz")]);
        assert_eq!(out, "😀 xyz\n");
    }

    #[test]
    fn multi_line_range_and_crlf() {
        let out = apply_edits("a\r\nbc\r\nd", &[edit(0, 1, 1, 1, "-")]);
        assert_eq!(out, "a-c\r\nd");
    }

    #[test]
    fn positions_past_the_end_clamp() {
        assert_eq!(apply_edits("ab", &[edit(0, 2, 5, 9, "!")]), "ab!");
        assert_eq!(apply_edits("", &[edit(0, 0, 0, 0, "x")]), "x");
    }
}
