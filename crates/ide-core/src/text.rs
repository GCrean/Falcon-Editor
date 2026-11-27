//! Helpers for mapping between buffer text and its on-screen (tab-expanded) form.

/// Expand tabs to the next tab stop. Columns are counted in chars.
pub fn expand_tabs(line: &str, tab_width: usize) -> String {
    let tab_width = tab_width.max(1);
    let mut out = String::with_capacity(line.len());
    let mut col = 0;
    for ch in line.chars() {
        if ch == '\t' {
            let n = tab_width - col % tab_width;
            out.extend(std::iter::repeat(' ').take(n));
            col += n;
        } else {
            out.push(ch);
            col += 1;
        }
    }
    out
}

/// Convert a byte index within `line` to a byte index within its tab-expanded form.
pub fn byte_to_display(line: &str, byte: usize, tab_width: usize) -> usize {
    let tab_width = tab_width.max(1);
    let (mut col, mut disp) = (0, 0);
    for (i, ch) in line.char_indices() {
        if i >= byte {
            break;
        }
        if ch == '\t' {
            let n = tab_width - col % tab_width;
            col += n;
            disp += n;
        } else {
            col += 1;
            disp += ch.len_utf8();
        }
    }
    disp
}

/// Inverse of [`byte_to_display`]; a display index inside a tab snaps to the nearer edge.
pub fn display_to_byte(line: &str, display: usize, tab_width: usize) -> usize {
    let tab_width = tab_width.max(1);
    let (mut col, mut disp) = (0, 0);
    for (i, ch) in line.char_indices() {
        let width = if ch == '\t' { tab_width - col % tab_width } else { ch.len_utf8() };
        if disp + width > display {
            return if ch == '\t' && display - disp > width / 2 { i + 1 } else { i };
        }
        disp += width;
        col += if ch == '\t' { width } else { 1 };
    }
    line.len()
}

pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_round_trip() {
        let line = "a\tbc\td";
        assert_eq!(expand_tabs(line, 4), "a   bc  d");
        for (byte, _) in line.char_indices() {
            let d = byte_to_display(line, byte, 4);
            assert_eq!(display_to_byte(line, d, 4), byte);
        }
        assert_eq!(display_to_byte(line, 999, 4), line.len());
    }
}
