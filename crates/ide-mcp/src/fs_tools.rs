//! The workspace filesystem tools as pure functions over a root directory. Every path argument goes
//! through the shared sandbox; errors are plain strings that are shown to the model.
use std::fs;
use std::path::{Path, PathBuf};

use ide_core::sandbox::resolve_in_workspace;

const IGNORED_DIRS: &[&str] = &[".git", ".hg", ".svn", "target", "node_modules", "__pycache__"];
const MAX_DEPTH: usize = 12;
const MAX_READ_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SEARCH_FILE_BYTES: u64 = 1024 * 1024;
const MAX_WRITE_BYTES: usize = 5 * 1024 * 1024;
const MAX_OUTPUT_CHARS: usize = 200_000;
const MAX_LINE_CHARS: usize = 300;

fn rel_display(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

fn resolve(root: &Path, rel: &str, allow_root: bool) -> Result<PathBuf, String> {
    resolve_in_workspace(root, rel, allow_root).map_err(|e| e.to_string())
}

fn human_size(n: u64) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{:.1} KB", n as f64 / 1024.0),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

/// Directory entries sorted folders-first then by name; symlinks are listed but never followed.
fn read_sorted(dir: &Path) -> Vec<(String, PathBuf, bool, u64)> {
    let Ok(read) = fs::read_dir(dir) else { return Vec::new() };
    let mut entries: Vec<_> = read
        .filter_map(|e| e.ok())
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let ft = e.file_type().ok();
            let is_dir = ft.is_some_and(|t| t.is_dir());
            let size = if is_dir { 0 } else { e.metadata().map(|m| m.len()).unwrap_or(0) };
            (name, e.path(), is_dir, size)
        })
        .collect();
    entries.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    entries
}

/// List files and folders under `rel` (default the root), one per line.
pub fn list_files(root: &Path, rel: Option<&str>, recursive: bool, max_entries: usize) -> Result<String, String> {
    let dir = resolve(root, rel.unwrap_or("."), true)?;
    if !dir.is_dir() {
        return Err(format!("'{}' is not a directory", rel.unwrap_or(".")));
    }
    let max = max_entries.clamp(1, 5000);
    let mut lines = Vec::new();
    let mut truncated = false;

    fn walk(root: &Path, dir: &Path, depth: usize, recursive: bool, max: usize, lines: &mut Vec<String>, truncated: &mut bool) {
        for (name, path, is_dir, size) in read_sorted(dir) {
            if *truncated {
                return;
            }
            if is_dir && IGNORED_DIRS.contains(&name.as_str()) {
                continue;
            }
            if lines.len() >= max {
                *truncated = true;
                return;
            }
            let shown = rel_display(root, &path);
            if is_dir {
                lines.push(format!("{shown}/"));
                if recursive && depth < MAX_DEPTH {
                    walk(root, &path, depth + 1, recursive, max, lines, truncated);
                }
            } else {
                lines.push(format!("{shown}  ({})", human_size(size)));
            }
        }
    }
    walk(root, &dir, 0, recursive, max, &mut lines, &mut truncated);

    if lines.is_empty() {
        return Ok("(empty directory)".into());
    }
    if truncated {
        lines.push(format!("... truncated at {max} entries"));
    }
    Ok(lines.join("\n"))
}

fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|b| *b == 0)
}

/// Read a text file, optionally only lines `start..=end` (1-based).
pub fn read_file(root: &Path, rel: &str, start: Option<usize>, end: Option<usize>) -> Result<String, String> {
    let path = resolve(root, rel, false)?;
    let meta = fs::metadata(&path).map_err(|e| format!("cannot read '{rel}': {e}"))?;
    if meta.is_dir() {
        return Err(format!("'{rel}' is a directory; use list_files"));
    }
    if meta.len() > MAX_READ_BYTES {
        return Err(format!("'{rel}' is too large ({}); read part of it with start_line/end_line is not possible beyond 2 MB", human_size(meta.len())));
    }
    let bytes = fs::read(&path).map_err(|e| format!("cannot read '{rel}': {e}"))?;
    if looks_binary(&bytes) {
        return Err(format!("'{rel}' looks like a binary file"));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("'{rel}' is not valid UTF-8 text"))?;
    Ok(slice_lines(&text, start, end))
}

/// Return `text` or the requested line range (with a header saying which lines).
pub fn slice_lines(text: &str, start: Option<usize>, end: Option<usize>) -> String {
    let body = if start.is_none() && end.is_none() {
        text.to_string()
    } else {
        let lines: Vec<&str> = text.lines().collect();
        let total = lines.len();
        let s = start.unwrap_or(1).max(1);
        let e = end.unwrap_or(total).min(total);
        if s > e {
            return format!("[no lines in range {s}-{e}; the file has {total} lines]");
        }
        format!("[lines {s}-{e} of {total}]\n{}", lines[s - 1..e].join("\n"))
    };
    if body.chars().count() > MAX_OUTPUT_CHARS {
        let cut: String = body.chars().take(MAX_OUTPUT_CHARS).collect();
        format!("{cut}\n... truncated at {MAX_OUTPUT_CHARS} characters; request a narrower line range")
    } else {
        body
    }
}

pub struct SearchOptions {
    pub regex: bool,
    pub case_sensitive: bool,
    pub max_results: usize,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self { regex: false, case_sensitive: false, max_results: 100 }
    }
}

/// Search file contents under `rel` (default the root); one `path:line: text` per match.
pub fn search_text(root: &Path, query: &str, rel: Option<&str>, opts: &SearchOptions) -> Result<String, String> {
    if query.is_empty() {
        return Err("query must not be empty".into());
    }
    let pattern = if opts.regex { query.to_string() } else { regex::escape(query) };
    let re = regex::RegexBuilder::new(&pattern)
        .case_insensitive(!opts.case_sensitive)
        .build()
        .map_err(|e| format!("invalid regular expression: {e}"))?;
    let start = resolve(root, rel.unwrap_or("."), true)?;
    let max = opts.max_results.clamp(1, 1000);

    let mut files = Vec::new();
    if start.is_file() {
        files.push(start);
    } else {
        collect_files(&start, 0, &mut files);
    }

    let mut results = Vec::new();
    let mut truncated = false;
    'files: for path in files {
        let Ok(meta) = fs::metadata(&path) else { continue };
        if meta.len() > MAX_SEARCH_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        if looks_binary(&bytes) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else { continue };
        for (i, line) in text.lines().enumerate() {
            if re.is_match(line) {
                if results.len() >= max {
                    truncated = true;
                    break 'files;
                }
                let shown: String = line.trim().chars().take(MAX_LINE_CHARS).collect();
                results.push(format!("{}:{}: {shown}", rel_display(root, &path), i + 1));
            }
        }
    }
    if results.is_empty() {
        return Ok("No matches".into());
    }
    if truncated {
        results.push(format!("... truncated at {max} results"));
    }
    Ok(results.join("\n"))
}

fn collect_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    for (name, path, is_dir, _) in read_sorted(dir) {
        if is_dir {
            if depth < MAX_DEPTH && !IGNORED_DIRS.contains(&name.as_str()) {
                collect_files(&path, depth + 1, out);
            }
        } else {
            out.push(path);
        }
    }
}

/// Write `content` to `rel`, creating parent folders. Goes through a temp file and a rename so a
/// crash cannot leave a half-written file behind.
pub fn write_file(root: &Path, rel: &str, content: &str) -> Result<String, String> {
    if content.len() > MAX_WRITE_BYTES {
        return Err(format!("content is too large ({}); the limit is {}", human_size(content.len() as u64), human_size(MAX_WRITE_BYTES as u64)));
    }
    let path = resolve(root, rel, false)?;
    if path.is_dir() {
        return Err(format!("'{rel}' is a directory"));
    }
    let existed = path.exists();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("cannot create folders for '{rel}': {e}"))?;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.ide-tmp"));
    fs::write(&tmp, content).map_err(|e| format!("cannot write '{rel}': {e}"))?;
    if let Err(e) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("cannot write '{rel}': {e}"));
    }
    Ok(format!("{} {} bytes to {}", if existed { "Overwrote" } else { "Created" }, content.len(), rel_display(root, &path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ide-mcp-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("target")).unwrap();
        fs::write(root.join("README.md"), "# Title\nhello world\n").unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {\n    println!(\"Hello\");\n}\n").unwrap();
        fs::write(root.join("src/deep/lib.rs"), "pub fn hello() {}\npub fn bye() {}\n").unwrap();
        fs::write(root.join(".git/config"), "hello secret\n").unwrap();
        fs::write(root.join("target/out.txt"), "hello build output\n").unwrap();
        fs::write(root.join("blob.bin"), [0u8, 1, 2, 0, 255]).unwrap();
        root
    }

    #[test]
    fn lists_sorted_skips_ignored_and_supports_recursion() {
        let root = workspace("list");
        let top = list_files(&root, None, false, 500).unwrap();
        assert_eq!(top.lines().collect::<Vec<_>>(), ["src/", "blob.bin  (5 B)", "README.md  (20 B)"]);
        let all = list_files(&root, Some("."), true, 500).unwrap();
        assert!(all.contains("src/deep/lib.rs") && all.contains("src/main.rs"));
        assert!(!all.contains(".git") && !all.contains("target"), "{all}");
        let sub = list_files(&root, Some("src"), false, 500).unwrap();
        assert_eq!(sub.lines().next(), Some("src/deep/"));
        let capped = list_files(&root, None, true, 2).unwrap();
        assert!(capped.ends_with("... truncated at 2 entries"), "{capped}");
        assert!(list_files(&root, Some("README.md"), false, 5).unwrap_err().contains("not a directory"));
        assert!(list_files(&root, Some(".."), false, 5).is_err());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn reads_whole_files_ranges_and_rejects_bad_ones() {
        let root = workspace("read");
        assert_eq!(read_file(&root, "README.md", None, None).unwrap(), "# Title\nhello world\n");
        assert_eq!(read_file(&root, "src/main.rs", Some(2), Some(2)).unwrap(), "[lines 2-2 of 3]\n    println!(\"Hello\");");
        assert_eq!(read_file(&root, "src/main.rs", Some(3), None).unwrap(), "[lines 3-3 of 3]\n}");
        assert!(read_file(&root, "src/main.rs", Some(9), Some(10)).unwrap().contains("no lines in range"));
        assert!(read_file(&root, "blob.bin", None, None).unwrap_err().contains("binary"));
        assert!(read_file(&root, "src", None, None).unwrap_err().contains("directory"));
        assert!(read_file(&root, "missing.txt", None, None).unwrap_err().contains("cannot read"));
        for escape in ["../outside.txt", "/etc/passwd", "src/../../x"] {
            assert!(read_file(&root, escape, None, None).unwrap_err().contains("not allowed"), "{escape}");
        }
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn searches_literal_regex_and_case() {
        let root = workspace("search");
        let hits = search_text(&root, "hello", None, &SearchOptions::default()).unwrap();
        assert_eq!(hits.lines().count(), 3, "{hits}");
        assert!(hits.contains("README.md:2: hello world"));
        assert!(hits.contains("src/main.rs:2: println!(\"Hello\");"), "case-insensitive by default");
        assert!(hits.contains("src/deep/lib.rs:1: pub fn hello() {}"));
        assert!(!hits.contains("secret") && !hits.contains("build output"), "ignored dirs are skipped");

        let sensitive = search_text(&root, "hello", None, &SearchOptions { case_sensitive: true, ..Default::default() }).unwrap();
        assert!(!sensitive.contains("main.rs"));
        let re = search_text(&root, r"pub fn \w+\(\)", Some("src"), &SearchOptions { regex: true, ..Default::default() }).unwrap();
        assert_eq!(re.lines().count(), 2);
        let literal = search_text(&root, "fn main() {", None, &SearchOptions::default()).unwrap();
        assert!(literal.contains("src/main.rs:1"), "regex metacharacters are escaped in literal mode");
        assert_eq!(search_text(&root, "zzz-nothing", None, &SearchOptions::default()).unwrap(), "No matches");
        assert!(search_text(&root, "(", None, &SearchOptions { regex: true, ..Default::default() }).unwrap_err().contains("invalid regular expression"));
        assert!(search_text(&root, "", None, &SearchOptions::default()).is_err());
        let capped = search_text(&root, "hello", None, &SearchOptions { max_results: 1, ..Default::default() }).unwrap();
        assert!(capped.ends_with("... truncated at 1 results"));
        assert!(search_text(&root, "x", Some("../.."), &SearchOptions::default()).is_err());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn writes_atomically_inside_the_sandbox() {
        let root = workspace("write");
        assert_eq!(write_file(&root, "new/dir/f.txt", "abc").unwrap(), "Created 3 bytes to new/dir/f.txt");
        assert_eq!(fs::read_to_string(root.join("new/dir/f.txt")).unwrap(), "abc");
        assert_eq!(write_file(&root, "new/dir/f.txt", "abcdef").unwrap(), "Overwrote 6 bytes to new/dir/f.txt");
        assert!(!root.join("new/dir/.f.txt.ide-tmp").exists(), "no temp file left behind");
        assert!(write_file(&root, "src", "x").unwrap_err().contains("directory"));
        for escape in ["../evil.txt", "/tmp/evil.txt", "a/../../evil.txt"] {
            assert!(write_file(&root, escape, "x").unwrap_err().contains("not allowed"), "{escape}");
        }
        assert!(!root.parent().unwrap().join("evil.txt").exists());
        assert!(write_file(&root, "big.txt", &"x".repeat(MAX_WRITE_BYTES + 1)).unwrap_err().contains("too large"));
        fs::remove_dir_all(&root).ok();
    }
}
