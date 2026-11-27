//! Printable, syntax-highlighted HTML for a source file. The page is meant to be opened in a
//! browser, which provides the print dialog (and "Save as PDF").
use std::path::Path;

use syntect::easy::HighlightLines;
use syntect::highlighting::Theme;
use syntect::html::{styled_line_to_highlighted_html, IncludeBackground};
use syntect::util::LinesWithEndings;

use crate::GrammarSet;

/// Themes suited to dark text on white paper, best first.
const PAPER_THEMES: [&str; 3] = ["InspiredGitHub", "base16-ocean.light", "Solarized (light)"];

fn paper_theme(set: &GrammarSet) -> Option<&Theme> {
    PAPER_THEMES.iter().find_map(|n| set.themes.get(*n))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A complete HTML document with `text` highlighted by the grammar matching `path`. Colours come
/// from a light theme so they stay readable on paper; without a matching grammar the text is plain.
/// `print_on_load` makes the browser open its print dialog as soon as the page has loaded.
pub fn highlighted_html(set: &GrammarSet, path: Option<&Path>, title: &str, text: &str, print_on_load: bool) -> String {
    let first_line = text.lines().next().unwrap_or("");
    let syntax = set.syntax_index(path, first_line).and_then(|i| set.syntax(i));
    let theme = paper_theme(set).or_else(|| set.themes.values().next());

    let mut body = String::with_capacity(text.len() * 2);
    let mut highlighter = syntax.zip(theme).map(|(s, t)| HighlightLines::new(s, t));
    for (n, line) in LinesWithEndings::from(text).enumerate() {
        let html = highlighter
            .as_mut()
            .and_then(|h| h.highlight_line(line, &set.syntaxes).ok())
            .and_then(|regions| styled_line_to_highlighted_html(&regions, IncludeBackground::No).ok())
            .unwrap_or_else(|| escape(line));
        // Line endings are dropped (inside `pre-wrap` blocks they would add blank lines): every source line is one row.
        let html = html.replace(['\n', '\r'], "");
        let blank = line.trim_end_matches(['\n', '\r']).is_empty();
        body.push_str(&format!("<div class=\"l\"><span class=\"n\">{}</span>{}</div>\n", n + 1, if blank { "&nbsp;" } else { html.as_str() }));
    }
    let width = text.lines().count().max(1).to_string().len();
    let script = if print_on_load { "<script>window.addEventListener('load',function(){setTimeout(function(){window.print()},300)})</script>" } else { "" };
    format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>{title}</title>\n<style>\n\
         @page {{ margin: 14mm; }}\n\
         body {{ margin: 0; background: #fff; color: #1f2328; }}\n\
         h1 {{ font: 600 11pt Segoe UI, Helvetica, Arial, sans-serif; margin: 0 0 8px; padding-bottom: 6px; border-bottom: 1px solid #d0d7de; }}\n\
         .code {{ font: 9pt/1.35 Consolas, 'Cascadia Mono', Menlo, 'DejaVu Sans Mono', monospace; tab-size: 4; }}\n\
         .l {{ white-space: pre-wrap; overflow-wrap: anywhere; padding-left: {indent}ch; text-indent: -{indent}ch; }}\n\
         .n {{ display: inline-block; width: {width}ch; margin-right: 2ch; text-align: right; color: #8c959f; text-indent: 0; user-select: none; }}\n\
         * {{ -webkit-print-color-adjust: exact; print-color-adjust: exact; }}\n\
         </style></head><body>\n<h1>{title}</h1>\n<div class=\"code\">\n{body}</div>\n{script}</body></html>\n",
        title = escape(title),
        indent = width + 2,
        width = width,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn set_with(name: &str, extension: &str) -> GrammarSet {
        let dir = std::env::temp_dir().join(format!("ide-print-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let grammar = format!("%YAML 1.2\n---\nname: Toy\nfile_extensions: [{extension}]\nscope: source.toy\ncontexts:\n  main:\n    - match: '\\bfoo\\b'\n      scope: keyword.control.toy\n");
        std::fs::write(dir.join("toy.sublime-syntax"), grammar).unwrap();
        GrammarSet::load(&[dir])
    }

    #[test]
    fn highlighted_lines_carry_colours_and_are_escaped() {
        let set = set_with("a", "toy");
        let html = highlighted_html(&set, Some(&PathBuf::from("x.toy")), "x.toy", "foo <b> & bar\nfoo\n", false);
        assert!(html.contains("<span style=\"color:#"), "keyword span expected: {html}");
        assert!(html.contains("&lt;b&gt; &amp; bar"));
        assert!(html.contains("<span class=\"n\">1</span>") && html.contains("<span class=\"n\">2</span>"));
        assert!(!html.contains("window.print"));
        let rows: Vec<&str> = html.lines().filter(|l| l.starts_with("<div class=\"l\">")).collect();
        assert_eq!(rows.len(), 2, "one row per source line, none split by a stray newline");
        assert!(rows.iter().all(|r| r.ends_with("</div>")));
    }

    #[test]
    fn unknown_types_print_plain_and_can_auto_print() {
        let set = set_with("b", "toy");
        let html = highlighted_html(&set, Some(&PathBuf::from("notes.zzz")), "notes.zzz", "a < b\n\nc", true);
        assert!(html.contains("a &lt; b"));
        assert!(html.contains("&nbsp;"), "empty lines keep their height");
        assert!(html.contains("window.print"));
    }
}
