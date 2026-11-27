//! Small text edits on action files that keep everything else (comments, order, formatting) intact:
//! switching a table's `enabled` flag and replacing or adding a whole table.

/// Whether `line` is the header of the TOML table `[name]` (or `[name.sub]` when `with_sub`).
fn is_header(line: &str, name: &str, with_sub: bool) -> bool {
    let t = line.trim();
    if t == format!("[{name}]") {
        return true;
    }
    with_sub && t.starts_with(&format!("[{name}.")) && t.ends_with(']') && !t.starts_with("[[")
}

/// Any table header line (`[x]` or `[[x]]`).
fn is_any_header(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('[') && t.ends_with(']') && !t.contains('=')
}

/// Line range of the table `name` (its header up to the next header that is not one of its own
/// sub-tables), as `(start, end)` indices into `lines`.
fn table_range(lines: &[&str], name: &str) -> Option<(usize, usize)> {
    let start = lines.iter().position(|l| is_header(l, name, false))?;
    let mut end = lines.len();
    for (i, line) in lines.iter().enumerate().skip(start + 1) {
        if is_any_header(line) && !is_header(line, name, true) {
            end = i;
            break;
        }
    }
    Some((start, end))
}

/// Set `enabled = <value>` inside the table `[name]`; adds the line when missing. `None` when the
/// file has no such table.
pub fn set_table_enabled(text: &str, name: &str, enabled: bool) -> Option<String> {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.lines().collect();
    let (start, end) = table_range(&lines, name)?;
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    let value_line = format!("enabled = {enabled}");
    // Only direct keys count, not those of sub-tables such as [lsp.env].
    let direct_end = (start + 1..end).find(|&i| is_any_header(lines[i])).unwrap_or(end);
    match (start + 1..direct_end).find(|&i| lines[i].trim_start().starts_with("enabled") && lines[i].contains('=')) {
        Some(i) => out[i] = value_line,
        None => out.insert(start + 1, value_line),
    }
    let mut joined = out.join(newline);
    if text.ends_with('\n') {
        joined.push_str(newline);
    }
    Some(joined)
}

/// Remove the table `[name]` with its sub-tables; `None` when the file has no such table.
pub fn remove_table(text: &str, name: &str) -> Option<String> {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.lines().collect();
    let (start, mut end) = table_range(&lines, name)?;
    while end < lines.len() && is_header(lines[end], name, true) {
        end += 1;
        while end < lines.len() && !is_any_header(lines[end]) {
            end += 1;
        }
    }
    // The blank line that separated the table from what came before goes with it.
    let start = if start > 0 && lines[start - 1].trim().is_empty() { start - 1 } else { start };
    let kept: Vec<&str> = lines[..start].iter().chain(lines[end..].iter()).copied().collect();
    let mut joined = kept.join(newline);
    if !joined.is_empty() {
        joined.push_str(newline);
    }
    Some(joined)
}

/// Replace the table `[name]` (and its sub-tables) with `table`, or append it when absent.
pub fn upsert_table(text: &str, name: &str, table: &str) -> String {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.lines().collect();
    let table = table.trim_end().replace("\r\n", "\n").replace('\n', newline);
    match table_range(&lines, name) {
        Some((start, mut end)) => {
            // Sub-tables that follow the main one belong to it too.
            while end < lines.len() && is_header(lines[end], name, true) {
                end += 1;
                while end < lines.len() && !is_any_header(lines[end]) {
                    end += 1;
                }
            }
            let mut out: Vec<String> = lines[..start].iter().map(|l| l.to_string()).collect();
            out.push(table);
            if end < lines.len() {
                out.push(String::new());
                out.extend(lines[end..].iter().map(|l| l.to_string()));
            }
            let mut joined = out.join(newline);
            joined.push_str(newline);
            joined
        }
        None => {
            let mut out = text.trim_end().to_string();
            if !out.is_empty() {
                out.push_str(newline);
                out.push_str(newline);
            }
            out.push_str(&table);
            out.push_str(newline);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "# Go\nname = \"Go\"\nextensions = [\"go\"]\n\n[lsp]\nname = \"gopls\"\nenabled = true\ncommand = \"gopls\"\n\n[lsp.env]\nA = \"1\"\n\n[dap]\nname = \"delve\"\ncommand = \"dlv\"\n\n[[action]]\nid = \"run\"\nlabel = \"Run\"\ncommand = \"go\"\n";

    #[test]
    fn enabled_is_changed_in_place_or_added() {
        let off = set_table_enabled(FILE, "lsp", false).unwrap();
        assert!(off.contains("[lsp]\nname = \"gopls\"\nenabled = false\n"), "{off}");
        assert!(off.contains("[dap]\nname = \"delve\"\ncommand = \"dlv\"\n"), "other tables untouched");
        let added = set_table_enabled(FILE, "dap", false).unwrap();
        assert!(added.contains("[dap]\nenabled = false\nname = \"delve\""), "{added}");
        assert!(set_table_enabled(FILE, "missing", true).is_none());
        // A CRLF file stays CRLF.
        let crlf = FILE.replace('\n', "\r\n");
        let out = set_table_enabled(&crlf, "lsp", false).unwrap();
        assert!(out.contains("enabled = false\r\n") && !out.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn a_table_is_replaced_with_its_subtables_or_appended() {
        let replaced = upsert_table(FILE, "lsp", "[lsp]\nname = \"new\"\ncommand = \"x\"");
        assert!(replaced.contains("[lsp]\nname = \"new\"\ncommand = \"x\"\n\n[dap]"), "{replaced}");
        assert!(!replaced.contains("[lsp.env]") && !replaced.contains("gopls"), "{replaced}");
        assert!(replaced.contains("[[action]]") && replaced.starts_with("# Go\nname"));
        let appended = upsert_table("name = \"Py\"\n", "lsp", "[lsp]\ncommand = \"p\"");
        assert_eq!(appended, "name = \"Py\"\n\n[lsp]\ncommand = \"p\"\n");
        assert_eq!(upsert_table("", "dap", "[dap]\ncommand = \"d\""), "[dap]\ncommand = \"d\"\n");
    }

    #[test]
    fn a_table_and_its_sub_tables_can_be_removed() {
        let out = remove_table(FILE, "lsp").unwrap();
        assert!(!out.contains("gopls") && !out.contains("[lsp") && !out.contains("A = \"1\""), "{out}");
        assert!(out.contains("[dap]") && out.contains("delve") && out.contains("[[action]]") && out.starts_with("# Go\nname = \"Go\""), "{out}");
        assert!(remove_table(&out, "lsp").is_none());
        let crlf = remove_table(&FILE.replace('\n', "\r\n"), "dap").unwrap();
        assert!(crlf.contains("\r\n") && !crlf.contains("delve") && crlf.contains("gopls"), "{crlf:?}");
    }
}
