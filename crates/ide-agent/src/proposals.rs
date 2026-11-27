//! The agent's action protocol: parse proposals out of a model response, resolve their paths inside
//! the workspace sandbox, locate the text an edit targets, and render diffs.
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proposal {
    /// Replace `search` with `replace` in `path`. An empty `search` creates a new file.
    Edit { path: String, search: String, replace: String },
    Run { command: String },
}

/// A read-only request the agent makes to look at the project. The IDE answers it by itself and sends
/// the result back to the model; nothing is changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolCall {
    /// List the files and folders under `path` (recursively).
    List { path: String },
    /// Read a file, or lines `start..=end` (1-based) of it.
    Read { path: String, start: Option<usize>, end: Option<usize> },
    /// Find text in the project's files.
    Search { query: String },
    /// Call a tool of an MCP server; `args` is the JSON text of the arguments.
    Mcp { server: String, tool: String, args: String },
    /// The current local date and time.
    Time,
}

impl ToolCall {
    /// A short description for the conversation, e.g. `Reading src/main.rs:10-40`.
    pub fn describe(&self) -> String {
        match self {
            ToolCall::List { path } => format!("Listing {}", if path.is_empty() { "." } else { path }),
            ToolCall::Read { path, start: Some(s), end: Some(e) } => format!("Reading {path}:{s}-{e}"),
            ToolCall::Read { path, start: Some(s), end: None } => format!("Reading {path}:{s}-"),
            ToolCall::Read { path, .. } => format!("Reading {path}"),
            ToolCall::Search { query } => format!("Searching for '{query}'"),
            ToolCall::Mcp { server, tool, .. } => format!("Calling {server}.{tool}"),
            ToolCall::Time => "Checking the date and time".to_string(),
        }
    }
}

/// Parse one line of a ```read block: `path`, `path:start` or `path:start-end`.
fn parse_read_line(line: &str) -> Option<ToolCall> {
    let line = clean_path(line);
    if line.is_empty() {
        return None;
    }
    if let Some((path, range)) = line.rsplit_once(':') {
        let range = range.trim();
        let (a, b) = match range.split_once('-') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (range, ""),
        };
        if !path.is_empty() && !a.is_empty() && a.chars().all(|c| c.is_ascii_digit()) && b.chars().all(|c| c.is_ascii_digit()) {
            return Some(ToolCall::Read { path: clean_path(path), start: a.parse().ok(), end: b.parse().ok() });
        }
    }
    Some(ToolCall::Read { path: line, start: None, end: None })
}

/// Parse one line of an ```mcp block: `server.tool {"arg": "value"}` (the arguments are optional).
fn parse_mcp_line(line: &str) -> Option<ToolCall> {
    let line = line.trim();
    let (name, rest) = match line.split_once(char::is_whitespace) {
        Some((n, r)) => (n, r.trim()),
        None => (line, ""),
    };
    let (server, tool) = name.trim_matches('`').split_once('.')?;
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    let args = if rest.is_empty() { "{}".to_string() } else { rest.to_string() };
    Some(ToolCall::Mcp { server: server.to_string(), tool: tool.to_string(), args })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    Text(String),
    Code { lang: String, body: String },
    /// Index into [`Parsed::proposals`].
    Proposal(usize),
    /// Index into [`Parsed::tools`].
    Tool(usize),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    pub segments: Vec<Segment>,
    pub proposals: Vec<Proposal>,
    pub tools: Vec<ToolCall>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProposalError {
    #[error("the path '{0}' is not allowed (it must be relative and stay inside the workspace)")]
    BadPath(String),
    #[error("the SEARCH text was not found in the file")]
    NotFound,
    #[error("the SEARCH text matches {0} places; it must be unique")]
    Ambiguous(usize),
    #[error("the file does not exist, so the edit needs an empty SEARCH section to create it")]
    FileMissing,
    #[error("the file already exists and has content; an empty SEARCH would overwrite it")]
    WouldOverwrite,
}

struct EditState {
    path: String,
    /// A `<<<<<<< NEW path` block: the whole body is the content of a new file.
    create: bool,
    in_replace: bool,
    search: Vec<String>,
    replace: Vec<String>,
    raw: Vec<String>,
}

struct FenceState {
    lang: String,
    body: Vec<String>,
}

fn clean_path(raw: &str) -> String {
    raw.trim().trim_matches(|c| c == '`' || c == '"' || c == '\'').trim().to_string()
}

fn push_text(segments: &mut Vec<Segment>, buf: &mut Vec<String>) {
    let text = buf.join("\n");
    buf.clear();
    if !text.trim().is_empty() {
        segments.push(Segment::Text(text.trim_matches('\n').to_string()));
    }
}

/// Split a model response into prose, code blocks and proposals. Incomplete trailing constructs
/// (while streaming) are returned as plain text/code so nothing the model wrote is hidden.
pub fn parse_response(text: &str) -> Parsed {
    let mut out = Parsed::default();
    let mut prose: Vec<String> = Vec::new();
    let mut fence: Option<FenceState> = None;
    let mut edit: Option<EditState> = None;

    for line in text.lines() {
        if let Some(e) = edit.as_mut() {
            e.raw.push(line.to_string());
            let t = line.trim_end();
            if !e.in_replace && t == "=======" {
                e.in_replace = true;
            } else if (e.in_replace && t.trim_start().starts_with(">>>>>>> REPLACE")) || (e.create && t.trim_start().starts_with(">>>>>>>")) {
                let done = edit.take().expect("edit in progress");
                push_text(&mut out.segments, &mut prose);
                out.proposals.push(Proposal::Edit {
                    path: clean_path(&done.path),
                    search: done.search.join("\n"),
                    replace: done.replace.join("\n"),
                });
                out.segments.push(Segment::Proposal(out.proposals.len() - 1));
            } else if e.in_replace {
                e.replace.push(line.to_string());
            } else {
                e.search.push(line.to_string());
            }
            continue;
        }

        if let Some(rest) = line.trim_start().strip_prefix("<<<<<<< NEW") {
            edit = Some(EditState {
                path: rest.to_string(),
                create: true,
                in_replace: true,
                search: Vec::new(),
                replace: Vec::new(),
                raw: vec![line.to_string()],
            });
            continue;
        }

        if let Some(rest) = line.trim_start().strip_prefix("<<<<<<< SEARCH") {
            edit = Some(EditState {
                path: rest.to_string(),
                create: false,
                in_replace: false,
                search: Vec::new(),
                replace: Vec::new(),
                raw: vec![line.to_string()],
            });
            continue;
        }

        match fence.as_mut() {
            Some(f) => {
                if line.trim() == "```" {
                    let f = fence.take().expect("fence open");
                    let body = f.body.join("\n");
                    if f.lang == "run" {
                        push_text(&mut out.segments, &mut prose);
                        let command = body.trim().to_string();
                        if !command.is_empty() {
                            out.proposals.push(Proposal::Run { command });
                            out.segments.push(Segment::Proposal(out.proposals.len() - 1));
                        }
                    } else if f.lang == "time" {
                        push_text(&mut out.segments, &mut prose);
                        out.tools.push(ToolCall::Time);
                        out.segments.push(Segment::Tool(out.tools.len() - 1));
                    } else if matches!(f.lang.as_str(), "read" | "list" | "search" | "mcp") {
                        push_text(&mut out.segments, &mut prose);
                        for line in body.lines().filter(|l| !l.trim().is_empty()) {
                            let call = match f.lang.as_str() {
                                "read" => parse_read_line(line),
                                "list" => Some(ToolCall::List { path: clean_path(line) }),
                                "mcp" => parse_mcp_line(line),
                                _ => Some(ToolCall::Search { query: line.trim().to_string() }),
                            };
                            if let Some(call) = call {
                                out.tools.push(call);
                                out.segments.push(Segment::Tool(out.tools.len() - 1));
                            }
                        }
                    } else if !body.trim().is_empty() {
                        push_text(&mut out.segments, &mut prose);
                        out.segments.push(Segment::Code { lang: f.lang, body });
                    }
                } else {
                    f.body.push(line.to_string());
                }
            }
            None => {
                if let Some(info) = line.trim_start().strip_prefix("```") {
                    fence = Some(FenceState { lang: info.split_whitespace().next().unwrap_or("").to_string(), body: Vec::new() });
                } else {
                    prose.push(line.to_string());
                }
            }
        }
    }

    // Anything still open at the end of the text is shown as-is.
    if let Some(e) = edit {
        prose.extend(e.raw);
    }
    if let Some(f) = fence {
        push_text(&mut out.segments, &mut prose);
        let body = f.body.join("\n");
        if !body.trim().is_empty() || !f.lang.is_empty() {
            out.segments.push(Segment::Code { lang: f.lang, body });
        }
    }
    push_text(&mut out.segments, &mut prose);
    out
}

/// Resolve a model-supplied relative path inside `root` (see `ide_core::sandbox`).
pub fn resolve_in_workspace(root: &Path, rel: &str) -> Result<PathBuf, ProposalError> {
    ide_core::sandbox::resolve_in_workspace(root, rel, false).map_err(|_| ProposalError::BadPath(rel.to_string()))
}

fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n")
}

/// Find the byte range in `original` (with `\n` newlines) that `search` targets. Exact matches must
/// be unique; if there is none, a whitespace-tolerant line match (trailing spaces, surrounding blank
/// lines) is tried, again requiring uniqueness.
pub fn locate_edit(original: &str, search: &str) -> Result<Range<usize>, ProposalError> {
    let search = normalize_newlines(search);
    if search.trim().is_empty() {
        return Err(ProposalError::NotFound);
    }
    let exact: Vec<usize> = original.match_indices(search.as_str()).map(|(i, _)| i).collect();
    match exact.len() {
        1 => return Ok(exact[0]..exact[0] + search.len()),
        n if n > 1 => return Err(ProposalError::Ambiguous(n)),
        _ => {}
    }

    // Fallback: compare line by line ignoring trailing whitespace and blank edge lines.
    let mut wanted: Vec<&str> = search.lines().map(str::trim_end).collect();
    while wanted.first().is_some_and(|l| l.trim().is_empty()) {
        wanted.remove(0);
    }
    while wanted.last().is_some_and(|l| l.trim().is_empty()) {
        wanted.pop();
    }
    if wanted.is_empty() {
        return Err(ProposalError::NotFound);
    }
    let mut starts = Vec::new();
    let mut offset = 0;
    for line in original.split_inclusive('\n') {
        starts.push((offset, line.trim_end_matches('\n').trim_end()));
        offset += line.len();
    }
    let hits: Vec<usize> = (0..starts.len().saturating_sub(wanted.len() - 1))
        .filter(|&i| wanted.iter().enumerate().all(|(k, w)| starts[i + k].1 == *w))
        .collect();
    match hits.len() {
        0 => Err(ProposalError::NotFound),
        1 => {
            let first = hits[0];
            let last = first + wanted.len() - 1;
            let end = starts[last].0 + starts[last].1.len();
            Ok(starts[first].0..end)
        }
        n => Err(ProposalError::Ambiguous(n)),
    }
}

/// The file content after applying an edit. `original` is `None` when the file does not exist.
/// Line endings of the original (CRLF or LF) are preserved.
pub fn apply_edit(original: Option<&str>, search: &str, replace: &str) -> Result<String, ProposalError> {
    match original {
        None if search.trim().is_empty() => Ok(replace.to_string()),
        None => Err(ProposalError::FileMissing),
        Some(orig) if search.trim().is_empty() => {
            if orig.trim().is_empty() {
                Ok(replace.to_string())
            } else {
                Err(ProposalError::WouldOverwrite)
            }
        }
        Some(orig) => {
            let crlf = orig.contains("\r\n");
            let text = normalize_newlines(orig);
            let range = locate_edit(&text, search)?;
            let mut out = String::with_capacity(text.len() + replace.len());
            out.push_str(&text[..range.start]);
            out.push_str(&normalize_newlines(replace));
            out.push_str(&text[range.end..]);
            Ok(if crlf { out.replace('\n', "\r\n") } else { out })
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Hunk,
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

/// Unified-diff style lines (3 lines of context) between `old` and `new`.
pub fn unified_diff(old: &str, new: &str) -> Vec<DiffLine> {
    use similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_lines(old, new);
    let mut out = Vec::new();
    for hunk in diff.unified_diff().context_radius(3).iter_hunks() {
        out.push(DiffLine { kind: DiffKind::Hunk, text: hunk.header().to_string() });
        for change in hunk.iter_changes() {
            let kind = match change.tag() {
                ChangeTag::Equal => DiffKind::Context,
                ChangeTag::Insert => DiffKind::Added,
                ChangeTag::Delete => DiffKind::Removed,
            };
            out.push(DiffLine { kind, text: change.value().trim_end_matches(['\n', '\r']).to_string() });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESPONSE: &str = "I'll fix both.\n\n<<<<<<< SEARCH src/lib.rs\nfn old() {}\n=======\nfn new() {}\n>>>>>>> REPLACE\n\nThen run:\n\n```run\ncargo test\n```\n\nExample:\n\n```rust\nlet x = 1;\n```\nDone.";

    #[test]
    fn parses_edits_runs_code_and_prose() {
        let p = parse_response(RESPONSE);
        assert_eq!(
            p.proposals,
            vec![
                Proposal::Edit { path: "src/lib.rs".into(), search: "fn old() {}".into(), replace: "fn new() {}".into() },
                Proposal::Run { command: "cargo test".into() },
            ]
        );
        assert_eq!(
            p.segments,
            vec![
                Segment::Text("I'll fix both.".into()),
                Segment::Proposal(0),
                Segment::Text("Then run:".into()),
                Segment::Proposal(1),
                Segment::Text("Example:".into()),
                Segment::Code { lang: "rust".into(), body: "let x = 1;".into() },
                Segment::Text("Done.".into()),
            ]
        );
    }

    #[test]
    fn edits_inside_fences_and_new_files_and_multiline() {
        let text = "```\n<<<<<<< SEARCH `a/b.txt`\n\n=======\nhello\nworld\n>>>>>>> REPLACE\n```\n";
        let p = parse_response(text);
        assert_eq!(p.proposals, vec![Proposal::Edit { path: "a/b.txt".into(), search: "".into(), replace: "hello\nworld".into() }]);
        assert_eq!(p.segments, vec![Segment::Proposal(0)], "an edit wrapped in a fence leaves no empty code block");
    }

    #[test]
    fn partial_streaming_text_is_never_hidden() {
        let partial = "Working on it\n<<<<<<< SEARCH x.rs\nfn a() {\n=======\nfn b";
        let p = parse_response(partial);
        assert!(p.proposals.is_empty());
        let shown: String = p.segments.iter().map(|s| if let Segment::Text(t) = s { t.clone() } else { String::new() }).collect();
        assert!(shown.contains("<<<<<<< SEARCH x.rs") && shown.contains("fn b"), "{shown}");

        let open_fence = parse_response("text\n```python\nprint(1)");
        assert_eq!(open_fence.segments.last(), Some(&Segment::Code { lang: "python".into(), body: "print(1)".into() }));
        assert!(parse_response("```run\nrm -rf x").proposals.is_empty(), "an unfinished run block is not actionable");
    }

    #[test]
    fn sandbox_rejects_escapes() {
        let root = std::env::temp_dir().join(format!("ide-agent-sandbox-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        assert_eq!(resolve_in_workspace(&root, "src/main.rs").unwrap(), root.join("src").join("main.rs"));
        assert_eq!(resolve_in_workspace(&root, "./new/dir/f.txt").unwrap(), root.join("new").join("dir").join("f.txt"));
        for bad in ["", "../x", "src/../../x", "/etc/passwd", "\\windows\\x", "C:\\Windows\\x", ".", "a/../.."] {
            assert!(matches!(resolve_in_workspace(&root, bad), Err(ProposalError::BadPath(_))), "{bad:?} must be rejected");
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn locate_requires_a_unique_match() {
        let text = "a\nb\nc\nb\n";
        assert_eq!(locate_edit(text, "a"), Ok(0..1));
        assert_eq!(locate_edit(text, "b"), Err(ProposalError::Ambiguous(2)));
        assert_eq!(locate_edit(text, "zzz"), Err(ProposalError::NotFound));
        assert_eq!(locate_edit(text, "a\nb\nc"), Ok(0..5));
        assert_eq!(locate_edit(text, "  \n"), Err(ProposalError::NotFound));
    }

    #[test]
    fn locate_tolerates_trailing_whitespace_and_blank_edges() {
        let text = "fn a() {\n    let x = 1;   \n}\n";
        let range = locate_edit(text, "\nfn a() {\n    let x = 1;\n}\n\n").unwrap();
        assert_eq!(&text[range], "fn a() {\n    let x = 1;   \n}");
    }

    #[test]
    fn apply_edit_cases() {
        assert_eq!(apply_edit(Some("one\ntwo\n"), "two", "2"), Ok("one\n2\n".into()));
        assert_eq!(apply_edit(None, "", "new file\n"), Ok("new file\n".into()));
        assert_eq!(apply_edit(None, "x", "y"), Err(ProposalError::FileMissing));
        assert_eq!(apply_edit(Some("existing"), "", "oops"), Err(ProposalError::WouldOverwrite));
        assert_eq!(apply_edit(Some("  \n"), "", "fresh"), Ok("fresh".into()), "empty files may be filled");
        assert_eq!(apply_edit(Some("x\nx\n"), "x", "y"), Err(ProposalError::Ambiguous(2)));
        // CRLF files stay CRLF, and the model's LF text still matches.
        assert_eq!(apply_edit(Some("a\r\nb\r\nc\r\n"), "b\nc", "B\nC\nD"), Ok("a\r\nB\r\nC\r\nD\r\n".into()));
    }

    #[test]
    fn diff_marks_changes_with_context() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n";
        let new = "1\n2\n3\nFOUR\n5\n6\n7\n8\n";
        let d = unified_diff(old, new);
        assert_eq!(d[0].kind, DiffKind::Hunk);
        assert!(d.contains(&DiffLine { kind: DiffKind::Removed, text: "4".into() }));
        assert!(d.contains(&DiffLine { kind: DiffKind::Added, text: "FOUR".into() }));
        assert!(d.iter().filter(|l| l.kind == DiffKind::Context).count() >= 6);
        assert!(unified_diff("same\n", "same\n").is_empty());
    }

    #[test]
    fn read_list_and_search_blocks_become_tool_calls() {
        let text = "Let me look.\n```read\nsrc/main.rs\nsrc/lib.rs:10-80\n`docs/a.md`:5\n```\n```list\nsrc\n```\n```search\nfn main\n```\nDone.";
        let p = parse_response(text);
        assert_eq!(
            p.tools,
            vec![
                ToolCall::Read { path: "src/main.rs".into(), start: None, end: None },
                ToolCall::Read { path: "src/lib.rs".into(), start: Some(10), end: Some(80) },
                ToolCall::Read { path: "docs/a.md".into(), start: Some(5), end: None },
                ToolCall::List { path: "src".into() },
                ToolCall::Search { query: "fn main".into() },
            ]
        );
        assert!(p.proposals.is_empty());
        assert_eq!(p.segments.iter().filter(|s| matches!(s, Segment::Tool(_))).count(), 5);
        assert!(p.segments.iter().all(|s| !matches!(s, Segment::Code { .. })));
        assert_eq!(p.tools[1].describe(), "Reading src/lib.rs:10-80");
        // A Windows-looking name without a range is a plain path.
        assert_eq!(parse_read_line("a:b.txt"), Some(ToolCall::Read { path: "a:b.txt".into(), start: None, end: None }));
    }

    #[test]
    fn new_blocks_create_files() {
        let text = "I will create it.\n<<<<<<< NEW src/util/helpers.rs\npub fn one() -> u8 {\n    1\n}\n=======\nnot a separator here\n>>>>>>> NEW\nDone.";
        let p = parse_response(text);
        assert_eq!(
            p.proposals,
            vec![Proposal::Edit { path: "src/util/helpers.rs".into(), search: String::new(), replace: "pub fn one() -> u8 {\n    1\n}\n=======\nnot a separator here".into() }]
        );
        assert!(p.segments.iter().any(|s| matches!(s, Segment::Proposal(0))));
        // Unfinished while streaming: shown as text, not as a proposal.
        let partial = parse_response("<<<<<<< NEW a.txt\nhalf");
        assert!(partial.proposals.is_empty());
    }

    #[test]
    fn mcp_blocks_become_tool_calls() {
        let p = parse_response("```mcp\nweather.forecast {\"city\": \"Oslo\"}\ngit.status\nbroken line\n```");
        assert_eq!(
            p.tools,
            vec![
                ToolCall::Mcp { server: "weather".into(), tool: "forecast".into(), args: "{\"city\": \"Oslo\"}".into() },
                ToolCall::Mcp { server: "git".into(), tool: "status".into(), args: "{}".into() },
            ]
        );
        assert_eq!(p.tools[0].describe(), "Calling weather.forecast");
    }

    #[test]
    fn time_blocks_become_a_tool_call_even_when_empty() {
        let p = parse_response("One moment.\n```time\n```\nThen more.");
        assert_eq!(p.tools, vec![ToolCall::Time]);
        assert_eq!(p.tools[0].describe(), "Checking the date and time");
        assert!(p.segments.iter().any(|s| matches!(s, Segment::Tool(0))));
    }
}
