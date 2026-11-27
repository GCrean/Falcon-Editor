use std::ops::Range;
use std::time::{Duration, Instant};

use syntect::highlighting::{HighlightIterator, HighlightState, Highlighter, Style, FontStyle};
use syntect::parsing::{ParseState, ScopeStack};

use crate::{GrammarSet, DEFAULT_THEME};

/// Parser state is checkpointed every `STRIDE` lines; a visible range is re-parsed from the
/// nearest checkpoint, so scrolling and edits only cost O(STRIDE + visible lines).
const STRIDE: usize = 32;
/// Lines longer than this are left unhighlighted (minified files would stall the parser).
const MAX_LINE_BYTES: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    /// Byte range within the line text (never includes the newline).
    pub range: Range<usize>,
    pub color: [u8; 3],
    pub bold: bool,
    pub italic: bool,
}

pub struct DocumentHighlights {
    syntax_ix: usize,
    theme: String,
    /// `checkpoints[k]` is the state at the start of line `k * STRIDE`.
    checkpoints: Vec<(ParseState, HighlightState)>,
}

impl DocumentHighlights {
    pub fn new(set: &GrammarSet, syntax_ix: usize, theme: &str) -> Self {
        let syntax = &set.syntaxes.syntaxes()[syntax_ix];
        let theme_ref = set.theme(theme).or_else(|| set.theme(DEFAULT_THEME)).expect("bundled themes exist");
        let highlighter = Highlighter::new(theme_ref);
        let initial = (ParseState::new(syntax), HighlightState::new(&highlighter, ScopeStack::new()));
        Self { syntax_ix, theme: theme.to_string(), checkpoints: vec![initial] }
    }

    pub fn is_for(&self, syntax_ix: usize, theme: &str) -> bool {
        self.syntax_ix == syntax_ix && self.theme == theme
    }

    /// First line without a checkpoint at or below it.
    pub fn covered_lines(&self) -> usize {
        self.checkpoints.len() * STRIDE
    }

    /// Text changed at `line`: later checkpoints are stale.
    pub fn invalidate_from(&mut self, line: usize) {
        self.checkpoints.truncate(line / STRIDE + 1);
    }

    /// Parse forward until a checkpoint exists at or beyond `target_line`, or `budget` runs out.
    /// Returns `true` when the target is covered.
    pub fn extend_to(
        &mut self,
        set: &GrammarSet,
        target_line: usize,
        line_count: usize,
        line_text: &dyn Fn(usize) -> String,
        budget: Duration,
    ) -> bool {
        let start = Instant::now();
        let theme = set.theme(&self.theme).or_else(|| set.theme(DEFAULT_THEME)).expect("bundled themes exist");
        let highlighter = Highlighter::new(theme);
        while self.covered_lines() <= target_line {
            if start.elapsed() > budget {
                return false;
            }
            let k = self.checkpoints.len() - 1;
            let first = k * STRIDE;
            if first >= line_count {
                return true; // nothing left to parse
            }
            let (mut parse, mut hl) = self.checkpoints[k].clone();
            for line in first..(first + STRIDE).min(line_count) {
                step(set, &highlighter, &mut parse, &mut hl, &line_text(line), false);
            }
            self.checkpoints.push((parse, hl));
        }
        true
    }

    /// Spans for lines `first..last`. An entry is `None` when no checkpoint covers that line
    /// yet (call [`extend_to`](Self::extend_to) first) or the line is too long to highlight.
    pub fn spans(
        &self,
        set: &GrammarSet,
        first: usize,
        last: usize,
        line_count: usize,
        line_text: &dyn Fn(usize) -> String,
    ) -> Vec<Option<Vec<Span>>> {
        let last = last.min(line_count);
        let mut out: Vec<Option<Vec<Span>>> = vec![None; last.saturating_sub(first)];
        let k = first / STRIDE;
        let Some((parse, hl)) = self.checkpoints.get(k) else { return out };
        let theme = set.theme(&self.theme).or_else(|| set.theme(DEFAULT_THEME)).expect("bundled themes exist");
        let highlighter = Highlighter::new(theme);
        let (mut parse, mut hl) = (parse.clone(), hl.clone());
        for line in k * STRIDE..last {
            let text = line_text(line);
            let want = line >= first;
            let spans = step(set, &highlighter, &mut parse, &mut hl, &text, want);
            if want {
                out[line - first] = spans;
            }
        }
        out
    }
}

/// Advance parser state over one line, optionally collecting styled spans.
fn step(
    set: &GrammarSet,
    highlighter: &Highlighter<'_>,
    parse: &mut ParseState,
    hl: &mut HighlightState,
    text: &str,
    collect: bool,
) -> Option<Vec<Span>> {
    if text.len() > MAX_LINE_BYTES {
        return None;
    }
    let mut with_nl = String::with_capacity(text.len() + 1);
    with_nl.push_str(text);
    with_nl.push('\n');
    let ops = match parse.parse_line(&with_nl, &set.syntaxes) {
        Ok(ops) => ops,
        Err(e) => {
            tracing::debug!("syntax parse error: {e}");
            return None;
        }
    };
    let iter = HighlightIterator::new(hl, &ops, &with_nl, highlighter);
    if !collect {
        iter.for_each(drop);
        return None;
    }
    let mut spans = Vec::new();
    let mut at = 0;
    for (style, piece) in iter {
        let end = (at + piece.len()).min(text.len());
        if end > at {
            spans.push(span(at..end, style));
        }
        at += piece.len();
    }
    Some(spans)
}

fn span(range: Range<usize>, style: Style) -> Span {
    Span {
        range,
        color: [style.foreground.r, style.foreground.g, style.foreground.b],
        bold: style.font_style.contains(FontStyle::BOLD),
        italic: style.font_style.contains(FontStyle::ITALIC),
    }
}
