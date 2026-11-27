use crate::types::{Message, Role};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagLine {
    /// 1-based line number.
    pub line: usize,
    pub severity: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionInfo {
    pub text: String,
    /// 1-based, inclusive.
    pub start_line: usize,
    pub end_line: usize,
}

/// What the user chose to attach to a message.
#[derive(Clone, Debug, Default)]
pub struct ContextInput {
    pub root: Option<String>,
    /// Workspace-relative path shown to the model.
    pub file_path: Option<String>,
    pub file_text: Option<String>,
    /// 1-based caret line.
    pub cursor_line: Option<usize>,
    pub selection: Option<SelectionInfo>,
    pub diagnostics: Vec<DiagLine>,
    pub open_files: Vec<String>,
    /// The workspace's directory structure, one path per line.
    pub tree: Option<String>,
}

const MAX_SELECTION_CHARS: usize = 8_000;
const MAX_DIAGNOSTICS: usize = 40;
const MAX_OPEN_FILES: usize = 30;
const MAX_TREE_CHARS: usize = 6_000;

/// Rough token estimate (about four characters per token); good enough for budgeting.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let head: String = text.chars().take(max_chars).collect();
        format!("{head}\n... (truncated)")
    }
}

/// Take whole lines around `cursor_line` (1-based) until `max_chars` is reached.
/// Returns (text, first_line, last_line, total_lines), lines 1-based.
fn window_around(text: &str, cursor_line: usize, max_chars: usize) -> (String, usize, usize, usize) {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    if text.chars().count() <= max_chars || total == 0 {
        return (text.to_string(), 1, total.max(1), total);
    }
    let cursor = cursor_line.clamp(1, total) - 1;
    let (mut lo, mut hi) = (cursor, cursor + 1);
    let mut used = lines[cursor].chars().count() + 1;
    loop {
        let mut grew = false;
        if lo > 0 && used + lines[lo - 1].chars().count() < max_chars {
            lo -= 1;
            used += lines[lo].chars().count() + 1;
            grew = true;
        }
        if hi < total && used + lines[hi].chars().count() < max_chars {
            used += lines[hi].chars().count() + 1;
            hi += 1;
            grew = true;
        }
        if !grew {
            break;
        }
    }
    (lines[lo..hi].join("\n"), lo + 1, hi, total)
}

/// Render the attached context as markdown for the model, keeping it within `budget_chars`.
pub fn build_context(input: &ContextInput, budget_chars: usize) -> String {
    let mut out = String::new();
    if let Some(root) = &input.root {
        out.push_str(&format!("## Workspace\nRoot: {root}\n"));
        if !input.open_files.is_empty() {
            let shown: Vec<_> = input.open_files.iter().take(MAX_OPEN_FILES).cloned().collect();
            out.push_str(&format!("Open files: {}\n", shown.join(", ")));
        }
        if let Some(tree) = input.tree.as_deref().filter(|t| !t.trim().is_empty()) {
            out.push_str(&format!("\n### Project files\n```\n{}\n```\n", clip(tree, MAX_TREE_CHARS)));
        }
        out.push('\n');
    }

    let mut tail = String::new();
    if let (Some(sel), Some(path)) = (&input.selection, &input.file_path) {
        tail.push_str(&format!(
            "## Selection (lines {}-{} of {path})\n```\n{}\n```\n\n",
            sel.start_line,
            sel.end_line,
            clip(&sel.text, MAX_SELECTION_CHARS)
        ));
    }
    if !input.diagnostics.is_empty() {
        tail.push_str("## Diagnostics\n");
        for d in input.diagnostics.iter().take(MAX_DIAGNOSTICS) {
            let msg = d.message.lines().next().unwrap_or("");
            tail.push_str(&format!("- line {}: {}: {}\n", d.line, d.severity, clip(msg, 300)));
        }
        if input.diagnostics.len() > MAX_DIAGNOSTICS {
            tail.push_str(&format!("- ... and {} more\n", input.diagnostics.len() - MAX_DIAGNOSTICS));
        }
        tail.push('\n');
    }

    if let (Some(path), Some(text)) = (&input.file_path, &input.file_text) {
        let remaining = budget_chars.saturating_sub(out.chars().count() + tail.chars().count() + 200).max(500);
        let cursor = input.cursor_line.unwrap_or(1);
        let (body, first, last, total) = window_around(text, cursor, remaining);
        out.push_str(&format!("## Active file: {path} (caret on line {cursor})\n"));
        if first > 1 || last < total {
            out.push_str(&format!("(showing lines {first}-{last} of {total}; the rest is omitted)\n"));
        }
        out.push_str(&format!("```\n{body}\n```\n\n"));
    }
    out.push_str(&tail);
    out.trim_end().to_string()
}

/// System prompt describing the action protocol. Disabled capabilities are stated explicitly so the
/// model does not propose things the IDE will refuse.
pub fn system_prompt(extra: &str, allow_edits: bool, allow_run: bool, allow_read: bool) -> String {
    let mut p = String::from(
        "You are a coding assistant inside a desktop IDE. Be concise and precise. The user may attach \
         the active file, a selection and diagnostics; treat them as the source of truth. Paths are \
         relative to the workspace root.\n\n",
    );
    if allow_edits {
        p.push_str(
            "To create a new file (folders are created as needed), output a block in exactly this format \
             (outside code fences) with the complete content of the file:\n\
             <<<<<<< NEW path/to/file.ext\n\
             the whole content of the new file\n\
             >>>>>>> NEW\n\
             Use it only for files that do not exist yet; give every file you are asked to create its own \
             block, with a complete, working content.\n\n\
             To change an existing file, output one or more edit blocks in exactly this format (outside code fences):\n\
             <<<<<<< SEARCH path/to/file.ext\n\
             exact existing lines to replace\n\
             =======\n\
             new lines\n\
             >>>>>>> REPLACE\n\n\
             Rules: the SEARCH text must match the file exactly and occur once, so include enough \
             surrounding lines to be unique; keep edits small; the user reviews every edit as a diff before it is applied.\n\n",
        );
    } else {
        p.push_str("File editing is disabled: show code in normal fenced code blocks and never emit SEARCH/REPLACE blocks.\n\n");
    }
    if allow_run {
        p.push_str(
            "To run a shell command in the workspace, output a fenced block whose language is `run`:\n\
             ```run\n\
             cargo test\n\
             ```\n\
             The user must approve each command; prefer read-only commands and never ask for destructive ones.\n\n",
        );
    } else {
        p.push_str("Running commands is disabled: describe commands in normal code blocks instead of `run` blocks.\n\n");
    }
    if allow_read {
        p.push_str(
            "You can look at the project yourself. The workspace's directory structure is in the context. \
             To see more, output fenced blocks and the IDE answers automatically with the result, after which \
             you continue:\n\
             ```read\n\
             src/main.rs\n\
             src/lib.rs:10-80\n\
             ```\n\
             (one path per line, optionally with a line range) to read files,\n\
             ```list\n\
             src\n\
             ```\n\
             to list a folder, and\n\
             ```search\n\
             text to find\n\
             ```\n\
             to search the files. Use only paths from the project listing. Read a file before you edit it and \
             never guess what a file contains. Ask for what you need in one block, then stop and wait for the \
             result.\n\n",
        );
    } else {
        p.push_str("Reading project files is disabled: work with what the user attached and never emit `read`, `list` or `search` blocks.\n\n");
    }
    p.push_str(
        "You have no clock. When you need the current date or time (or the time zone), output an empty fenced \
         block whose language is `time` and the IDE answers with the local date, time and time zone:\n\
         ```time\n\
         ```\n\n",
    );
    p.push_str("Explain briefly why you make a change, after the block(s).");
    if !extra.trim().is_empty() {
        p.push_str("\n\nAdditional instructions from the user:\n");
        p.push_str(extra.trim());
    }
    p
}

/// A tool of an MCP server, as the model is told about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpToolDesc {
    pub server: String,
    pub name: String,
    pub description: String,
    /// e.g. `city: string (required), days: integer`.
    pub params: String,
}

/// The part of the system prompt that teaches the model to call MCP tools (empty without tools).
pub fn mcp_prompt(tools: &[McpToolDesc]) -> String {
    if tools.is_empty() {
        return String::new();
    }
    let mut p = String::from(
        "You can also use tools of external MCP servers. To call one, output a fenced block whose language is \
         `mcp`, one call per line, as `server.tool` followed by the arguments as a JSON object on the same line:\n\
         ```mcp\n\
         server.tool {\"argument\": \"value\"}\n\
         ```\n\
         The result is sent back to you automatically; wait for it before you continue and never invent results. \
         The user may deny a call. Available tools:\n",
    );
    for t in tools {
        let desc: String = t.description.lines().next().unwrap_or("").chars().take(200).collect();
        p.push_str(&format!("- {}.{}: {}", t.server, t.name, desc));
        if !t.params.is_empty() {
            p.push_str(&format!(" (arguments: {})", t.params));
        }
        p.push('\n');
    }
    p
}

/// Fit `messages` into `max_tokens`: system messages are always kept, the oldest other messages
/// are dropped first, and if the newest message alone is too large its middle is cut out.
pub fn trim_history(messages: &[Message], max_tokens: usize) -> Vec<Message> {
    let cost = |m: &Message| estimate_tokens(&m.content) + 4;
    let (system, mut rest): (Vec<Message>, Vec<Message>) = messages.iter().cloned().partition(|m| m.role == Role::System);
    let fixed: usize = system.iter().map(cost).sum();
    let budget = max_tokens.saturating_sub(fixed).max(256);

    while rest.len() > 1 && rest.iter().map(cost).sum::<usize>() > budget {
        rest.remove(0);
    }
    if let Some(last) = rest.last_mut() {
        if cost(last) > budget {
            let keep_chars = budget.saturating_sub(40) * 4;
            let chars: Vec<char> = last.content.chars().collect();
            if chars.len() > keep_chars {
                let half = keep_chars / 2;
                let head: String = chars[..half].iter().collect();
                let tail: String = chars[chars.len() - half..].iter().collect();
                last.content = format!("{head}\n... (middle omitted to fit the context window) ...\n{tail}");
            }
        }
    }
    system.into_iter().chain(rest).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> ContextInput {
        ContextInput {
            root: Some("/proj".into()),
            file_path: Some("src/main.rs".into()),
            file_text: Some("fn main() {\n    let x = 1;\n}\n".into()),
            cursor_line: Some(2),
            selection: Some(SelectionInfo { text: "let x = 1;".into(), start_line: 2, end_line: 2 }),
            diagnostics: vec![DiagLine { line: 2, severity: "warning".into(), message: "unused variable: `x`\nhelp: ...".into() }],
            open_files: vec!["src/main.rs".into(), "Cargo.toml".into()],
            tree: Some("Cargo.toml  (1 KB)
src/
src/main.rs  (30 B)".into()),
        }
    }

    #[test]
    fn context_includes_everything_attached() {
        let c = build_context(&input(), 10_000);
        assert!(c.contains("Root: /proj"));
        assert!(c.contains("Open files: src/main.rs, Cargo.toml"));
        assert!(c.contains("### Project files") && c.contains("src/main.rs  (30 B)"));
        assert!(c.contains("## Active file: src/main.rs (caret on line 2)"));
        assert!(c.contains("fn main() {"));
        assert!(c.contains("## Selection (lines 2-2 of src/main.rs)"));
        assert!(c.contains("- line 2: warning: unused variable: `x`"));
        assert!(!c.contains("help: ..."), "only the first diagnostic line is sent");
    }

    #[test]
    fn omitted_parts_stay_omitted() {
        let c = build_context(&ContextInput { file_path: Some("a.rs".into()), file_text: None, ..Default::default() }, 1000);
        assert!(c.is_empty(), "{c:?}");
    }

    #[test]
    fn big_files_are_windowed_around_the_caret() {
        let text: String = (1..=1000).map(|i| format!("line number {i}\n")).collect();
        let c = build_context(
            &ContextInput { file_path: Some("big.txt".into()), file_text: Some(text), cursor_line: Some(500), ..Default::default() },
            3_000,
        );
        assert!(c.contains("line number 500"));
        assert!(!c.contains("line number 1\n") && !c.contains("line number 1000"));
        assert!(c.contains("of 1000; the rest is omitted"));
        assert!(c.chars().count() < 3_600, "stays near the budget: {}", c.chars().count());
    }

    #[test]
    fn system_prompt_reflects_permissions() {
        let both = system_prompt("Use tabs.", true, true, true);
        assert!(both.contains("<<<<<<< SEARCH") && both.contains("<<<<<<< NEW") && both.contains("```run") && both.contains("Use tabs.") && both.contains("```read"));
        let none = system_prompt("", false, false, false);
        assert!(none.contains("editing is disabled") && none.contains("commands is disabled") && none.contains("Reading project files is disabled"));
        assert!(!none.contains("<<<<<<< SEARCH path"));
        assert!(none.contains("```time"), "the clock needs no permission");
    }

    #[test]
    fn mcp_tools_are_described_for_the_model() {
        assert_eq!(mcp_prompt(&[]), "");
        let p = mcp_prompt(&[McpToolDesc { server: "weather".into(), name: "forecast".into(), description: "Get the forecast.\nMore".into(), params: "city: string (required)".into() }]);
        assert!(p.contains("```mcp") && p.contains("- weather.forecast: Get the forecast. (arguments: city: string (required))"), "{p}");
    }

    #[test]
    fn history_trimming_keeps_system_and_latest() {
        let mut msgs = vec![Message::new(Role::System, "sys")];
        for i in 0..10 {
            msgs.push(Message::new(Role::User, format!("question {i} {}", "x".repeat(400))));
            msgs.push(Message::new(Role::Assistant, format!("answer {i} {}", "y".repeat(400))));
        }
        let trimmed = trim_history(&msgs, 1000);
        assert_eq!(trimmed[0].role, Role::System);
        assert!(trimmed.len() < msgs.len());
        assert!(trimmed.last().unwrap().content.starts_with("answer 9"), "newest message survives");
        assert!(trimmed.iter().map(|m| estimate_tokens(&m.content) + 4).sum::<usize>() <= 1000);

        let huge = vec![Message::new(Role::System, "s"), Message::new(Role::User, "z".repeat(40_000))];
        let t = trim_history(&huge, 2000);
        assert!(t[1].content.contains("middle omitted") && t[1].content.chars().count() < 9_000);
    }
}
