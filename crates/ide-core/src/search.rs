//! Find and replace: a matcher for one text, and a search over a folder of files.
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use regex::{Regex, RegexBuilder};

/// Matches per text and per search are capped so a one-letter query cannot freeze the editor.
pub const MAX_MATCHES_PER_TEXT: usize = 20_000;
pub const MAX_TOTAL_HITS: usize = 5_000;
const MAX_FILES_WITH_HITS: usize = 1_000;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PREVIEW_CHARS: usize = 200;

/// Folders that are never searched.
const SKIP_DIRS: &[&str] = &[".git", ".hg", ".svn", "node_modules", "target", "__pycache__", ".venv", ".idea", ".vs"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

/// A compiled query.
#[derive(Clone, Debug)]
pub struct Matcher {
    re: Regex,
    regex_mode: bool,
}

impl Matcher {
    /// `Err` carries a message fit for the UI (an invalid regular expression, an empty query).
    pub fn new(query: &str, opts: SearchOptions) -> Result<Self, String> {
        if query.is_empty() {
            return Err("Nothing to search for".into());
        }
        let mut pattern = if opts.regex { query.to_string() } else { regex::escape(query) };
        if opts.whole_word {
            pattern = format!(r"\b(?:{pattern})\b");
        }
        let re = RegexBuilder::new(&pattern)
            .case_insensitive(!opts.case_sensitive)
            .multi_line(true)
            .size_limit(10 * 1024 * 1024)
            .build()
            .map_err(|e| {
                let text = e.to_string();
                text.lines().last().unwrap_or("invalid pattern").trim().trim_start_matches("error:").trim().to_string()
            })?;
        Ok(Self { re, regex_mode: opts.regex })
    }

    /// Byte ranges of the matches in `text` (empty matches are skipped).
    pub fn find_all(&self, text: &str) -> Vec<Range<usize>> {
        self.re.find_iter(text).filter(|m| !m.is_empty()).take(MAX_MATCHES_PER_TEXT).map(|m| m.range()).collect()
    }

    /// What `range` (a match in `text`) turns into: `replacement` as typed, with `$1`, `${name}` and
    /// `$$` expanded in regular-expression mode.
    pub fn replacement_for(&self, text: &str, range: &Range<usize>, replacement: &str) -> String {
        if !self.regex_mode {
            return replacement.to_string();
        }
        match self.re.captures_at(text, range.start) {
            Some(caps) if caps.get(0).is_some_and(|m| m.range() == *range) => {
                let mut out = String::new();
                caps.expand(replacement, &mut out);
                out
            }
            _ => replacement.to_string(),
        }
    }

    /// `text` with every match replaced, and how many were.
    pub fn replace_all(&self, text: &str, replacement: &str) -> (String, usize) {
        let matches = self.find_all(text);
        if matches.is_empty() {
            return (text.to_string(), 0);
        }
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for m in &matches {
            out.push_str(&text[last..m.start]);
            out.push_str(&self.replacement_for(text, m, replacement));
            last = m.end;
        }
        out.push_str(&text[last..]);
        (out, matches.len())
    }
}

/// Convert ascending byte ranges of `text` to character ranges.
pub fn byte_ranges_to_chars(text: &str, ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut out = Vec::with_capacity(ranges.len());
    let (mut byte, mut chars) = (0usize, 0usize);
    let mut advance = |target: usize| {
        chars += text[byte..target].chars().count();
        byte = target;
        chars
    };
    for r in ranges {
        let start = advance(r.start);
        let end = advance(r.end);
        out.push(start..end);
    }
    out
}

/// One match in a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    /// 0-based line and column (in characters).
    pub line: usize,
    pub col: usize,
    /// Length of the match in characters (first line only).
    pub len: usize,
    /// The line, trimmed and shortened, and the match's character range inside it.
    pub preview: String,
    pub preview_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileHits {
    pub path: PathBuf,
    pub hits: Vec<Hit>,
}

#[derive(Clone, Debug, Default)]
pub struct SearchResults {
    pub files: Vec<FileHits>,
    pub files_searched: usize,
    pub total_hits: usize,
    /// A cap was reached; there are more matches than listed.
    pub truncated: bool,
    pub cancelled: bool,
}

/// The hits of `matcher` in `text`, one per match.
pub fn hits_in(text: &str, matcher: &Matcher) -> Vec<Hit> {
    let ranges = matcher.find_all(text);
    if ranges.is_empty() {
        return Vec::new();
    }
    // Byte offset of the start of every line.
    let mut line_starts = vec![0usize];
    line_starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    ranges
        .iter()
        .map(|r| {
            let line = line_starts.partition_point(|&s| s <= r.start) - 1;
            let start = line_starts[line];
            let end = text[start..].find('\n').map_or(text.len(), |i| start + i);
            let line_text = text[start..end].trim_end_matches('\r');
            let col = text[start..r.start].chars().count();
            let match_end = r.end.min(start + line_text.len()).max(r.start);
            let len = text[r.start..match_end].chars().count();
            // Drop indentation, then keep a window around the match.
            let chars: Vec<char> = line_text.chars().collect();
            let indent = chars.iter().take_while(|c| c.is_whitespace()).count();
            let from = indent.max(col.saturating_sub(60)).min(chars.len());
            let to = (from + MAX_PREVIEW_CHARS).min(chars.len());
            let preview: String = chars[from..to].iter().collect();
            let rel_start = col.saturating_sub(from);
            let rel_end = (rel_start + len).min(to - from);
            Hit { line, col, len, preview, preview_range: rel_start.min(rel_end)..rel_end }
        })
        .collect()
}

/// A glob over `/`-separated relative paths: `*` stays inside one segment, `**` crosses segments,
/// `?` is one character.
fn glob_match(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some('*') if p.get(1) == Some(&'*') => {
                let rest = &p[2..];
                let rest = rest.strip_prefix(&['/']).unwrap_or(rest);
                (0..=t.len()).any(|i| go(rest, &t[i..]))
            }
            Some('*') => (0..=t.len()).take_while(|&i| i == 0 || t[i - 1] != '/').any(|i| go(&p[1..], &t[i..])),
            Some('?') => t.first().is_some_and(|c| *c != '/') && go(&p[1..], &t[1..]),
            Some(c) => t.first().is_some_and(|x| x.eq_ignore_ascii_case(c)) && go(&p[1..], &t[1..]),
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    go(&p, &t)
}

/// Whether the relative path passes the comma-separated include globs (an empty list passes all).
/// A pattern without `/` matches the file name or a folder name on the way; a folder path such as
/// `src` or `crates/*/src` also includes everything below it.
pub fn include_matches(include: &str, rel: &str) -> bool {
    let patterns: Vec<&str> = include.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    if patterns.is_empty() {
        return true;
    }
    let rel = rel.replace('\\', "/");
    let segments: Vec<&str> = rel.split('/').collect();
    let name = segments.last().copied().unwrap_or("");
    patterns.iter().any(|p| {
        let p = p.replace('\\', "/");
        let p = p.trim_start_matches("./");
        if p.contains('/') {
            glob_match(p, &rel) || glob_match(&format!("{}/**", p.trim_end_matches('/')), &rel)
        } else {
            glob_match(p, name) || segments[..segments.len().saturating_sub(1)].iter().any(|dir| glob_match(p, dir))
        }
    })
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|b| *b == 0)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>, cancel: &AtomicBool) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = read.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(kind) = e.file_type() else { continue };
        let path = e.path();
        if kind.is_dir() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !SKIP_DIRS.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
                walk(&path, out, cancel);
            }
        } else if kind.is_file() {
            out.push(path);
        }
    }
}

/// Search the files below `root`. `open` holds the current text of files that are open in the editor
/// (they win over the copy on disk). Binary, huge and non-UTF-8 files are skipped.
pub fn search_dir(root: &Path, matcher: &Matcher, include: &str, open: &HashMap<PathBuf, String>, cancel: &AtomicBool) -> SearchResults {
    let mut files = Vec::new();
    walk(root, &mut files, cancel);
    let mut results = SearchResults::default();
    for path in files {
        if cancel.load(Ordering::Relaxed) {
            results.cancelled = true;
            break;
        }
        let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
        if !include_matches(include, &rel) {
            continue;
        }
        let owned;
        let text: &str = match open.get(&path) {
            Some(t) => t,
            None => {
                if std::fs::metadata(&path).map_or(true, |m| m.len() > MAX_FILE_BYTES) {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&path) else { continue };
                if is_binary(&bytes) {
                    continue;
                }
                let Ok(t) = String::from_utf8(bytes) else { continue };
                owned = t;
                &owned
            }
        };
        results.files_searched += 1;
        let mut hits = hits_in(text, matcher);
        if hits.is_empty() {
            continue;
        }
        let room = MAX_TOTAL_HITS - results.total_hits;
        if hits.len() > room {
            hits.truncate(room);
            results.truncated = true;
        }
        results.total_hits += hits.len();
        results.files.push(FileHits { path, hits });
        if results.total_hits >= MAX_TOTAL_HITS || results.files.len() >= MAX_FILES_WITH_HITS {
            results.truncated = true;
            break;
        }
    }
    results
}

/// Replace every match in the file on disk. Returns how many were replaced (0: the file is untouched).
pub fn replace_in_file(path: &Path, matcher: &Matcher, replacement: &str) -> Result<usize, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8 text", path.display()))?;
    let (out, n) = matcher.replace_all(&text, replacement);
    if n > 0 {
        let tmp = path.with_extension("falcon-replace.tmp");
        std::fs::write(&tmp, out).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{}: {e}", path.display())
        })?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(q: &str, case: bool, word: bool, regex: bool) -> Matcher {
        Matcher::new(q, SearchOptions { case_sensitive: case, whole_word: word, regex }).unwrap()
    }

    #[test]
    fn options_change_what_matches() {
        let text = "Foo foo FOO food";
        assert_eq!(m("foo", false, false, false).find_all(text).len(), 4);
        assert_eq!(m("foo", true, false, false).find_all(text).len(), 2);
        assert_eq!(m("foo", false, true, false).find_all(text).len(), 3);
        assert_eq!(m("fo+", true, false, true).find_all(text), vec![4..7, 12..15]);
        assert_eq!(m("a.b", false, false, false).find_all("a.b axb"), vec![0..3], "plain text is not a pattern");
        assert!(Matcher::new("(", SearchOptions { regex: true, ..Default::default() }).is_err());
        assert!(Matcher::new("", SearchOptions::default()).is_err());
        assert_eq!(m("^b", true, false, true).find_all("a\nb\nbb").len(), 2, "^ matches at each line");
    }

    #[test]
    fn replacing_expands_groups_only_in_regex_mode() {
        let re = m(r"(\w+)@(\w+)", true, false, true);
        assert_eq!(re.replace_all("a@b c@d", "$2:$1"), ("b:a d:c".to_string(), 2));
        let plain = m("x", true, false, false);
        assert_eq!(plain.replace_all("axbx", "$1"), ("a$1b$1".to_string(), 2));
        assert_eq!(plain.replace_all("none", "y"), ("none".to_string(), 0));
        assert_eq!(m("é", false, false, false).replace_all("café é", "e").0, "cafe e");
    }

    #[test]
    fn byte_ranges_become_character_ranges() {
        let text = "é€ foo é foo";
        let found = m("foo", true, false, false).find_all(text);
        assert_eq!(byte_ranges_to_chars(text, &found), vec![3..6, 9..12]);
    }

    #[test]
    fn hits_carry_line_column_and_a_trimmed_preview() {
        let text = "fn a() {}\r\n    let needle = 1;\n\nneedle needle";
        let hits = hits_in(text, &m("needle", true, false, false));
        assert_eq!(hits.len(), 3);
        assert_eq!((hits[0].line, hits[0].col, hits[0].len), (1, 8, 6));
        assert_eq!(hits[0].preview, "let needle = 1;");
        assert_eq!(&hits[0].preview[hits[0].preview_range.clone()], "needle");
        assert_eq!((hits[1].line, hits[1].col), (3, 0));
        assert_eq!((hits[2].line, hits[2].col), (3, 7));
        let long = format!("{}needle{}", "x".repeat(500), "y".repeat(500));
        let h = &hits_in(&long, &m("needle", true, false, false))[0];
        assert!(h.preview.chars().count() <= MAX_PREVIEW_CHARS);
        assert_eq!(h.preview.chars().skip(h.preview_range.start).take(6).collect::<String>(), "needle");
    }

    #[test]
    fn include_globs() {
        assert!(include_matches("", "a/b.rs"));
        assert!(include_matches("*.rs", "src/main.rs") && !include_matches("*.rs", "src/main.py"));
        assert!(include_matches("*.rs, *.toml", "Cargo.toml"));
        assert!(include_matches("src", "src/a/b.rs") && !include_matches("src", "tests/a.rs"));
        assert!(include_matches("src/**/*.rs", "src/a/b.rs") && !include_matches("src/*.rs", "src/a/b.rs"));
        assert!(include_matches("crates/*/src", "crates/x/src/lib.rs"));
    }

    #[test]
    fn searching_a_folder_skips_junk_and_prefers_open_buffers() {
        let root = std::env::temp_dir().join(format!("ide-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["src", "target", ".git", "node_modules/x"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("src/a.rs"), "let needle = 1;\nneedle\n").unwrap();
        std::fs::write(root.join("src/b.txt"), "no match").unwrap();
        std::fs::write(root.join("src/bin.dat"), b"needle\0\x01").unwrap();
        std::fs::write(root.join("target/c.rs"), "needle").unwrap();
        std::fs::write(root.join(".git/config"), "needle").unwrap();
        std::fs::write(root.join("node_modules/x/i.js"), "needle").unwrap();
        std::fs::write(root.join("top.md"), "disk needle").unwrap();
        let matcher = m("needle", true, false, false);
        let mut open = HashMap::new();
        open.insert(root.join("top.md"), "edited: needle needle needle".to_string());
        let r = search_dir(&root, &matcher, "", &open, &AtomicBool::new(false));
        let names: Vec<_> = r.files.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.rs", "top.md"]);
        assert_eq!((r.total_hits, r.files[1].hits.len(), r.truncated), (5, 3, false));
        let only_rs = search_dir(&root, &matcher, "*.rs", &open, &AtomicBool::new(false));
        assert_eq!(only_rs.files.len(), 1);
        let stopped = search_dir(&root, &matcher, "", &open, &AtomicBool::new(true));
        assert!(stopped.files.is_empty());

        assert_eq!(replace_in_file(&root.join("src/a.rs"), &matcher, "pin").unwrap(), 2);
        assert_eq!(std::fs::read_to_string(root.join("src/a.rs")).unwrap(), "let pin = 1;\npin\n");
        assert_eq!(replace_in_file(&root.join("src/b.txt"), &matcher, "pin").unwrap(), 0);
        assert!(replace_in_file(&root.join("missing"), &matcher, "x").is_err());
        std::fs::remove_dir_all(&root).ok();
    }
}
