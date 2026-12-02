//! The code editor view: a custom GPUI element that virtualizes lines, handles scrolling,
//! selection, clipboard, IME input and scrollbars on top of `ide_core::Buffer`.
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

use gpui::{
    div, fill, font, point, prelude::*, px, relative, size, App, Bounds, ClipboardItem, ContentMask,
    Context, Corners, CursorStyle, DispatchPhase, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, Focusable, FocusHandle, Font, GlobalElementId, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    ScrollWheelEvent, ShapedLine, SharedString, Style, TextRun, UTF16Selection, Window,
};
use ide_core::text::{byte_to_display, display_to_byte, expand_tabs};
use ide_core::{Buffer, Selection};
use ide_core::fold::FoldState;
use ide_lsp::{ColorInfo, Completion, Diagnostic, SemanticTokens, Severity};
use ide_syntax::{DocumentHighlights, GrammarSet, Span, TokenStyle};
use std::collections::BTreeSet;

use crate::actions::*;
use crate::settings_store::SettingsStore;
use crate::syntax_store::SyntaxStore;
use crate::theme::{self, c};

const SCROLLBAR: Pixels = px(12.);
/// Horizontal padding between the text area's left edge and the first column of text.
const TEXT_PAD: Pixels = px(8.);
const MIN_THUMB: Pixels = px(24.);

pub struct EditorChanged;
impl EventEmitter<EditorChanged> for EditorView {}

/// The user clicked the breakpoint margin of a line (0-based).
pub struct GutterClicked(pub usize);
impl EventEmitter<GutterClicked> for EditorView {}

/// The pointer rested on a word: ask for hover information at this LSP position (0-based line,
/// UTF-16 column). `anchor` is a window position just below the word for the popup.
pub struct HoverRequested {
    pub line: u32,
    pub col: u32,
    pub anchor: Point<Pixels>,
    /// Diagnostics (errors/warnings) reported for the spot under the pointer, formatted as text.
    pub diagnostic: Option<String>,
}
impl EventEmitter<HoverRequested> for EditorView {}

/// The pointer moved off the word it was resting on (or left the editor).
pub struct HoverCancelled;
impl EventEmitter<HoverCancelled> for EditorView {}

/// Completion candidates were asked for at the caret (a word was started or `.` typed, or Ctrl+Space).
/// `req` must be passed back to `EditorView::set_completions` so stale answers are dropped.
pub struct CompletionRequested {
    pub req: u64,
    /// Asked for with Ctrl+Space (as opposed to opening by itself while typing).
    pub explicit: bool,
    pub line: u32,
    pub col: u32,
}
impl EventEmitter<CompletionRequested> for EditorView {}

/// Open completion popup: all candidates, filtered live by the word typed since `start_col`.
struct CompletionList {
    items: Vec<Completion>,
    selected: usize,
    line: usize,
    start_col: usize,
    /// Came from a language server, which may only list matches for the text typed at request time.
    server: bool,
}

/// One row of the completion popup.
pub struct CompletionRow {
    pub label: String,
    pub detail: String,
    pub selected: bool,
}

/// The pointer is on a scrollbar mark: show why it is there.
pub struct MarkHovered {
    pub text: String,
    pub anchor: Point<Pixels>,
}
impl EventEmitter<MarkHovered> for EditorView {}

/// The user right-clicked the text; the workspace shows the editor's context menu at `position`.
pub struct ContextMenuRequested {
    pub position: Point<Pixels>,
}
impl EventEmitter<ContextMenuRequested> for EditorView {}

/// How long the pointer must rest on a word before hover information is requested.
const HOVER_DELAY: Duration = Duration::from_millis(400);

#[derive(Clone, Copy)]
enum Drag {
    None,
    Select,
    VScroll { grab: Pixels },
    HScroll { grab: Pixels },
}

/// Geometry captured during the last paint; used for hit-testing and viewport math.
#[derive(Clone)]
struct Metrics {
    font: Font,
    font_size: Pixels,
    line_height: Pixels,
    tab_width: usize,
    /// Left edge of the editor (start of the gutter).
    left: Pixels,
    /// Text area (right of the gutter).
    text_bounds: Bounds<Pixels>,
    max_scroll: Point<Pixels>,
    v_track: Option<Bounds<Pixels>>,
    v_thumb: Option<Bounds<Pixels>>,
    /// Scrollbar diagnostic marks as (y position, 0-based line, explanation), for click-to-jump and hover.
    v_marks: Vec<(Pixels, usize, String)>,
    h_track: Option<Bounds<Pixels>>,
    h_thumb: Option<Bounds<Pixels>>,
    /// Fold chevrons and `...` markers on screen, each with the line whose fold they toggle.
    fold_hits: Vec<(Bounds<Pixels>, usize)>,
}

pub struct EditorView {
    pub buffer: Buffer,
    /// Number for "Untitled-N" naming when the buffer has no path.
    pub untitled: u32,
    focus_handle: FocusHandle,
    scroll: Point<Pixels>,
    reveal: bool,
    /// With `reveal`: a caret near the top or bottom edge is scrolled to the middle instead (find results
    /// would otherwise sit under the find bar or on the last row).
    reveal_center: bool,
    drag: Drag,
    /// Char offset of the start of the word the pointer is resting on, if any.
    hover_target: Option<usize>,
    hover_gen: u64,
    /// Line of the scrollbar mark the pointer is on.
    mark_hover: Option<usize>,
    marked: Option<Range<usize>>,
    metrics: Option<Metrics>,
    max_cols: usize,
    max_cols_version: Option<u64>,
    highlights: Option<DocumentHighlights>,
    syntax_key: Option<(Option<std::path::PathBuf>, u64)>,
    syntax_ix: Option<usize>,
    pub diagnostics: Vec<Diagnostic>,
    pub breakpoints: BTreeSet<usize>,
    pub exec_line: Option<usize>,
    /// The file's committed text, when it is in a git repository; lines that differ get gutter marks.
    git_base: Option<std::sync::Arc<String>>,
    git_changes: Vec<ide_git::LineChange>,
    /// Compact mode: no gutter, line highlight or syntax; used for the agent's chat input.
    pub compact: bool,
    key_ctx: &'static str,
    /// Matches of the find bar (ascending character ranges) and the one that is current.
    find_ranges: Vec<Range<usize>>,
    find_current: Option<usize>,
    completion: Option<CompletionList>,
    completion_req: u64,
    /// Foldable regions reported by the language server and which of them are collapsed.
    pub folds: FoldState,
    /// Which language-server answer `folds` last took its ranges from (see `LspHub::fold_rev`).
    fold_rev: u64,
    /// Colour literals reported by the language server, sorted by position.
    colors: Vec<ColorInfo>,
    /// Semantic tokens from the language server, painted over the grammar's colours; `semantic_rev` is the
    /// answer they came from (see `LspHub::semantic`).
    semantic: Option<std::sync::Arc<SemanticTokens>>,
    semantic_rev: u64,
}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EditorView {
    pub fn new(buffer: Buffer, untitled: u32, cx: &mut Context<Self>) -> Self {
        Self {
            buffer,
            untitled,
            focus_handle: cx.focus_handle(),
            scroll: point(px(0.), px(0.)),
            reveal: true,
            reveal_center: false,
            drag: Drag::None,
            hover_target: None,
            hover_gen: 0,
            mark_hover: None,
            marked: None,
            metrics: None,
            max_cols: 0,
            max_cols_version: None,
            highlights: None,
            syntax_key: None,
            syntax_ix: None,
            diagnostics: Vec::new(),
            breakpoints: BTreeSet::new(),
            exec_line: None,
            git_base: None,
            git_changes: Vec::new(),
            compact: false,
            key_ctx: "Editor",
            find_ranges: Vec::new(),
            find_current: None,
            completion: None,
            completion_req: 0,
            folds: FoldState::default(),
            fold_rev: 0,
            colors: Vec::new(),
            semantic: None,
            semantic_rev: 0,
        }
    }

    /// A small multi-line text box (no gutter or highlighting) whose Enter key is bound to
    /// `SendMessage` instead of inserting a newline.
    pub fn new_compact(cx: &mut Context<Self>) -> Self {
        let mut this = Self::new(Buffer::default(), 0, cx);
        this.compact = true;
        this.key_ctx = "AgentInput";
        this
    }

    /// A multi-line text box (no gutter or highlighting) where Enter inserts a new line; used for
    /// long free-form text such as the agent's extra instructions.
    pub fn new_text_box(text: &str, cx: &mut Context<Self>) -> Self {
        let mut this = Self::new(Buffer::from_text(text), 0, cx);
        this.compact = true;
        this
    }

    pub fn text(&self) -> String {
        self.buffer.text()
    }

    /// Replace the content with text that changed on disk (history is discarded, buffer is clean).
    pub fn reload_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buffer.reload(text);
        self.folds.unfold_all();
        self.folds.clamp(self.buffer.line_count());
        self.semantic = None;
        self.recompute_git_changes();
        self.marked = None;
        self.reveal = false;
        cx.emit(EditorChanged);
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.edit(cx, |b| {
            b.select_all();
            b.insert("");
        });
    }

    pub fn title(&self) -> String {
        match self.buffer.path() {
            Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()),
            None => format!("Untitled-{}", self.untitled),
        }
    }

    /// Apply a buffer mutation, keep the caret visible and redraw.
    pub fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Buffer)) {
        let (caret_before, lines_before) = (self.caret_line(), self.buffer.line_count());
        let before = self.semantic.is_some().then(|| {
            let (line, col) = self.buffer.char_to_line_col(self.buffer.cursor());
            (line, col, self.buffer.line_len_chars(line))
        });
        f(&mut self.buffer);
        self.sync_folds(caret_before, lines_before);
        self.shift_semantic(before, lines_before);
        self.marked = None;
        self.reveal = true;
        self.revalidate_completion();
        self.recompute_git_changes();
        cx.emit(EditorChanged);
        cx.notify();
    }

    pub fn set_diagnostics(&mut self, diagnostics: Vec<Diagnostic>, cx: &mut Context<Self>) {
        if self.diagnostics != diagnostics {
            self.diagnostics = diagnostics;
            cx.notify();
        }
    }

    // ---- folding and colour swatches ----

    fn caret_line(&self) -> usize {
        self.buffer.char_to_line_col(self.buffer.cursor()).0
    }

    /// The text changed: move the fold ranges along with it (the server will send exact ones shortly),
    /// and unfold whatever now hides the caret.
    fn sync_folds(&mut self, caret_before: usize, lines_before: usize) {
        if self.folds.ranges().is_empty() {
            return;
        }
        let lines = self.buffer.line_count();
        let caret = self.caret_line();
        if lines != lines_before {
            self.folds.shift_after(caret.min(caret_before), lines as isize - lines_before as isize);
            self.folds.clamp(lines);
        }
        self.folds.reveal(caret);
    }

    /// Fold ranges from the language server's answer number `rev`; an answer is taken once, because
    /// edits since then have moved the ranges on. Collapsed ranges stay collapsed while they still start on the same line.
    pub fn set_fold_ranges(&mut self, rev: u64, ranges: &[ide_lsp::FoldingRange], cx: &mut Context<Self>) {
        if rev == self.fold_rev {
            return;
        }
        self.fold_rev = rev;
        let lines = self.buffer.line_count();
        let changed = self.folds.set_ranges(ranges.iter().map(|r| (r.start_line as usize, r.end_line as usize)), lines);
        if changed {
            self.folds.reveal(self.caret_line());
            cx.notify();
        }
    }

    /// Semantic tokens from the language server's answer number `rev` (taken once, like fold ranges).
    pub fn set_semantic_tokens(&mut self, rev: u64, tokens: Option<std::sync::Arc<SemanticTokens>>, cx: &mut Context<Self>) {
        if rev == self.semantic_rev {
            return;
        }
        self.semantic_rev = rev;
        self.semantic = tokens;
        cx.notify();
    }

    /// The text changed under tokens that the server has not re-sent yet: keep them on the text they
    /// described. `before` is the caret's (line, column, line length) before the edit.
    fn shift_semantic(&mut self, before: Option<(usize, usize, usize)>, lines_before: usize) {
        let (Some((line_before, _, len_before)), Some(tokens)) = (before, self.semantic.as_mut()) else { return };
        let tokens = std::sync::Arc::make_mut(tokens);
        let (line, col) = self.buffer.char_to_line_col(self.buffer.cursor());
        let lines = self.buffer.line_count();
        if lines != lines_before {
            // Lines below the edit move; tokens on lines that were removed go away.
            let at = line.min(line_before) as u32;
            let delta = lines as i64 - lines_before as i64;
            tokens.tokens.retain_mut(|t| {
                if t.line <= at {
                    return true;
                }
                let moved = t.line as i64 + delta;
                if delta < 0 && moved <= at as i64 {
                    return false;
                }
                t.line = moved as u32;
                true
            });
        } else if line == line_before {
            // Typing or deleting on one line: the tokens after the caret slide, one around it grows or shrinks.
            let n = self.buffer.line_len_chars(line) as i64 - len_before as i64;
            if n == 0 {
                return;
            }
            let pos = if n > 0 { col as i64 - n } else { col as i64 }.max(0) as u32;
            let shift = |v: u32| (v as i64 + n).max(0) as u32;
            for t in tokens.tokens.iter_mut().filter(|t| t.line as usize == line) {
                if t.start >= pos {
                    t.start = shift(t.start);
                } else if t.start + t.length > pos {
                    t.length = shift(t.length);
                }
            }
        }
    }

    pub fn set_colors(&mut self, mut colors: Vec<ColorInfo>, cx: &mut Context<Self>) {
        colors.sort_by_key(|c| (c.start_line, c.start_col));
        if self.colors != colors {
            self.colors = colors;
            cx.notify();
        }
    }

    pub fn has_folds(&self) -> bool {
        !self.folds.ranges().is_empty()
    }

    /// After folding: a caret inside the hidden lines moves to the end of the line that stays visible.
    fn keep_caret_visible(&mut self) {
        let line = self.caret_line();
        if self.folds.is_hidden(line) {
            let shown = self.folds.prev_visible(line);
            let end = self.buffer.line_col_to_char(shown, self.buffer.line_len_chars(shown));
            self.buffer.set_selection(Selection::caret(end));
        }
    }

    /// Fold the innermost range around the caret that is not folded yet.
    pub fn fold_at_caret(&mut self, cx: &mut Context<Self>) {
        let line = self.caret_line();
        let target = self.folds.enclosing(line).into_iter().find(|s| !self.folds.is_collapsed(*s));
        if let Some(start) = target {
            self.folds.fold(start);
            self.keep_caret_visible();
            cx.emit(EditorChanged);
            cx.notify();
        }
    }

    /// Unfold the range that starts on the caret's line, else the innermost folded range around it.
    pub fn unfold_at_caret(&mut self, cx: &mut Context<Self>) {
        let line = self.caret_line();
        let target = self.folds.enclosing(line).into_iter().find(|s| self.folds.is_collapsed(*s));
        if let Some(start) = target {
            self.folds.unfold(start);
            cx.notify();
        }
    }

    pub fn toggle_fold(&mut self, line: usize, cx: &mut Context<Self>) {
        if self.folds.toggle(line) {
            self.keep_caret_visible();
            cx.emit(EditorChanged);
            cx.notify();
        }
    }

    pub fn fold_all(&mut self, cx: &mut Context<Self>) {
        if self.folds.fold_all() {
            self.keep_caret_visible();
            cx.emit(EditorChanged);
            cx.notify();
        }
    }

    pub fn unfold_all(&mut self, cx: &mut Context<Self>) {
        if self.folds.unfold_all() {
            cx.notify();
        }
    }

    /// Window y of the top of `line`'s row.
    fn line_top(&self, m: &Metrics, line: usize) -> Pixels {
        m.text_bounds.top() + m.line_height * self.folds.row_of(line) as f32 - self.scroll.y
    }

    /// How many buffer lines the caret must move to go `rows` rows up (negative) or down: a folded
    /// region counts as the one row it is drawn on.
    fn row_delta(&self, rows: isize) -> isize {
        if !self.folds.has_collapsed() {
            return rows;
        }
        let (line, count) = (self.caret_line() as isize, self.buffer.line_count() as isize);
        let target = self.folds.row_of(line as usize) as isize + rows;
        if target < 0 {
            -line - 1
        } else if target >= self.folds.row_count(count as usize) as isize {
            count - line
        } else {
            self.folds.line_of_row(target as usize) as isize - line
        }
    }

    /// Set (or clear) the committed text this buffer is compared with in the gutter.
    pub fn set_git_base(&mut self, base: Option<std::sync::Arc<String>>, cx: &mut Context<Self>) {
        let unchanged = match (&self.git_base, &base) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        self.git_base = base;
        self.recompute_git_changes();
        cx.notify();
    }

    fn recompute_git_changes(&mut self) {
        // Very large buffers are not diffed on every keystroke.
        const MAX_CHARS: usize = 400_000;
        self.git_changes = match &self.git_base {
            Some(base) if self.buffer.len_chars() <= MAX_CHARS && base.len() <= MAX_CHARS => {
                ide_git::line_changes(&normalize_newlines(base), &self.buffer.text())
            }
            _ => Vec::new(),
        };
    }

    pub fn set_breakpoints(&mut self, lines: BTreeSet<usize>, cx: &mut Context<Self>) {
        if self.breakpoints != lines {
            self.breakpoints = lines;
            cx.notify();
        }
    }

    pub fn set_exec_line(&mut self, line: Option<usize>, cx: &mut Context<Self>) {
        if self.exec_line != line {
            self.exec_line = line;
            cx.notify();
        }
    }

    /// Move the caret to `line` / UTF-16 column (as language servers report) and scroll to it.
    pub fn goto(&mut self, line: usize, utf16_col: usize, cx: &mut Context<Self>) {
        let line = line.min(self.buffer.line_count().saturating_sub(1));
        let col = utf16_to_char_col(&self.buffer.line_text(line), utf16_col as u32);
        let offset = self.buffer.line_col_to_char(line, col);
        self.buffer.set_selection(Selection::caret(offset));
        self.folds.reveal(line);
        self.reveal = true;
        cx.emit(EditorChanged);
        cx.notify();
    }

    /// Show the find bar's matches (ascending character ranges) with the current one marked.
    pub fn set_find(&mut self, ranges: Vec<Range<usize>>, current: Option<usize>, cx: &mut Context<Self>) {
        if self.find_ranges != ranges || self.find_current != current {
            self.find_ranges = ranges;
            self.find_current = current;
            cx.notify();
        }
    }

    pub fn clear_find(&mut self, cx: &mut Context<Self>) {
        self.set_find(Vec::new(), None, cx);
    }

    /// Select `range` (characters) and scroll to it.
    pub fn select_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let len = self.buffer.len_chars();
        self.buffer.set_selection(Selection { anchor: range.start.min(len), head: range.end.min(len) });
        for offset in [range.start, range.end] {
            let line = self.buffer.char_to_line_col(offset).0;
            self.folds.reveal(line);
        }
        self.reveal = true;
        self.reveal_center = true;
        cx.emit(EditorChanged);
        cx.notify();
    }

    /// Replace several ranges (characters) in one undoable step.
    pub fn replace_ranges(&mut self, edits: Vec<(Range<usize>, String)>, cx: &mut Context<Self>) {
        self.edit(cx, |b| b.replace_many(edits));
    }

    /// Caret position as (line, UTF-16 column), the units LSP uses.
    pub fn lsp_position(&self) -> (u32, u32) {
        let (line, col) = self.buffer.char_to_line_col(self.buffer.cursor());
        (line as u32, char_to_utf16_col(&self.buffer.line_text(line), col))
    }

    /// Window position just below the caret, for anchoring popups.
    pub fn caret_window_position(&self, window: &Window) -> Option<Point<Pixels>> {
        let m = self.metrics.as_ref()?;
        let (line, col) = self.buffer.char_to_line_col(self.buffer.cursor());
        let text = self.buffer.line_text(line);
        let byte: usize = text.chars().take(col).map(char::len_utf8).sum();
        let (shaped, tab_width) = self.shape(window, &text)?;
        let x = shaped.x_for_index(byte_to_display(&text, byte, tab_width));
        Some(point(
            m.text_bounds.left() + px(8.) + x - self.scroll.x,
            m.text_bounds.top() + m.line_height * (self.folds.row_of(line) + 1) as f32 - self.scroll.y,
        ))
    }

    /// Insert a completion, replacing the server-provided range or the identifier before the caret.
    pub fn apply_completion(&mut self, completion: &Completion, cx: &mut Context<Self>) {
        let range = match completion.replace {
            Some((sl, sc, el, ec)) => {
                let start = self.buffer.line_col_to_char(sl as usize, utf16_to_char_col(&self.buffer.line_text(sl as usize), sc));
                let end = self.buffer.line_col_to_char(el as usize, utf16_to_char_col(&self.buffer.line_text(el as usize), ec));
                // The user may have typed more since the server computed the range.
                start..end.max(self.buffer.cursor())
            }
            None => {
                let cursor = self.buffer.cursor();
                let (line, col) = self.buffer.char_to_line_col(cursor);
                let prefix = self.buffer.line_text(line).chars().take(col).collect::<Vec<_>>();
                let typed = prefix.iter().rev().take_while(|c| ide_core::text::is_word_char(**c)).count();
                cursor - typed..cursor
            }
        };
        let text = completion.insert_text.clone();
        self.edit(cx, |b| b.replace(range, &text));
    }

    /// The identifier at (or just before) the caret.
    pub fn word_under_caret(&self) -> String {
        let (line, col) = self.buffer.char_to_line_col(self.buffer.cursor());
        let chars: Vec<char> = self.buffer.line_text(line).chars().collect();
        let mut start = col.min(chars.len());
        let mut end = start;
        while start > 0 && ide_core::text::is_word_char(chars[start - 1]) {
            start -= 1;
        }
        while end < chars.len() && ide_core::text::is_word_char(chars[end]) {
            end += 1;
        }
        chars[start..end].iter().collect()
    }

    /// Apply edits from a language server (e.g. a rename), last position first so earlier offsets stay valid.
    /// The selection as an LSP range (start line, start column, end line, end column; columns in UTF-16 units),
    /// or `None` when nothing is selected.
    pub fn selection_lsp_range(&self) -> Option<(u32, u32, u32, u32)> {
        let sel = self.buffer.selection();
        if sel.is_empty() {
            return None;
        }
        let r = sel.range();
        let position = |offset: usize| {
            let (line, col) = self.buffer.char_to_line_col(offset);
            (line as u32, char_to_utf16_col(&self.buffer.line_text(line), col))
        };
        let ((sl, sc), (el, ec)) = (position(r.start), position(r.end));
        Some((sl, sc, el, ec))
    }

    /// Apply a formatter's edits as one undoable step and keep the caret on the same line and column
    /// (as far as they still exist).
    pub fn apply_format_edits(&mut self, edits: &[ide_lsp::LspTextEdit], cx: &mut Context<Self>) {
        let (line, col) = self.buffer.char_to_line_col(self.buffer.cursor());
        self.apply_lsp_edits(edits, cx);
        let line = line.min(self.buffer.line_count().saturating_sub(1));
        let caret = self.buffer.line_col_to_char(line, col);
        self.buffer.set_selection(Selection::caret(caret));
        cx.notify();
    }

    pub fn apply_lsp_edits(&mut self, edits: &[ide_lsp::LspTextEdit], cx: &mut Context<Self>) {
        let ranges: Vec<(Range<usize>, String)> = edits
            .iter()
            .map(|e| {
                let to_offset = |line: u32, col: u32| {
                    let line = (line as usize).min(self.buffer.line_count().saturating_sub(1));
                    self.buffer.line_col_to_char(line, utf16_to_char_col(&self.buffer.line_text(line), col))
                };
                let start = to_offset(e.start_line, e.start_col);
                let end = to_offset(e.end_line, e.end_col).max(start);
                (start..end, e.new_text.clone())
            })
            .collect();
        // One undoable step, whatever order the server listed the edits in.
        self.edit(cx, |b| b.replace_many(ranges));
    }

    fn on_right_click(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.compact {
            return;
        }
        let Some(m) = self.metrics.as_ref() else { return };
        if !m.text_bounds.contains(&e.position) {
            return;
        }
        window.focus(&self.focus_handle);
        self.completion = None;
        self.cancel_hover(cx);
        let offset = self.offset_at(window, e.position);
        // Right-clicking inside the selection keeps it; elsewhere the caret moves to the click.
        if !self.buffer.selection().range().contains(&offset) {
            self.buffer.set_selection(Selection::caret(offset));
        }
        cx.emit(ContextMenuRequested { position: e.position });
        cx.notify();
    }

    // ---- completion popup ----

    /// Ask for candidates at the caret (the workspace answers through `set_completions`).
    pub fn request_completion(&mut self, explicit: bool, cx: &mut Context<Self>) {
        self.completion_req += 1;
        let (line, col) = self.lsp_position();
        cx.emit(CompletionRequested { req: self.completion_req, explicit, line, col });
    }

    /// (line, char column) where the identifier ending at the caret starts.
    fn word_start_col(&self) -> (usize, usize) {
        let (line, col) = self.buffer.char_to_line_col(self.buffer.cursor());
        let chars: Vec<char> = self.buffer.line_text(line).chars().take(col).collect();
        let typed = chars.iter().rev().take_while(|c| ide_core::text::is_word_char(**c)).count();
        (line, col - typed)
    }

    /// Show `items` (an answer to request `req`); ignored when a newer request made it stale.
    pub fn set_completions(&mut self, req: u64, mut items: Vec<Completion>, server: bool, cx: &mut Context<Self>) {
        if req != self.completion_req {
            return;
        }
        items.truncate(500);
        let (line, start_col) = self.word_start_col();
        self.completion = Some(CompletionList { items, selected: 0, line, start_col, server });
        self.revalidate_completion();
        cx.notify();
    }

    /// Candidates taken from words already in this file, for when no language server answers.
    pub fn word_completions(&self) -> Vec<Completion> {
        let (line, start_col) = self.word_start_col();
        let (_, caret_col) = self.buffer.char_to_line_col(self.buffer.cursor());
        let typing = self.buffer.line_text(line).chars().skip(start_col).take(caret_col - start_col).collect::<String>();
        let mut seen = std::collections::BTreeSet::new();
        for l in 0..self.buffer.line_count() {
            let text = self.buffer.line_text(l);
            for word in text.split(|c: char| !ide_core::text::is_word_char(c)) {
                if word.chars().count() >= 3 && !(l == line && word == typing) {
                    seen.insert(word.to_string());
                }
            }
        }
        seen.into_iter().map(|w| Completion { label: w.clone(), detail: Some("word in file".into()), insert_text: w, replace: None }).collect()
    }

    /// Text typed since the popup's anchor, or `None` when the caret left the word (popup must close).
    fn completion_prefix(&self) -> Option<String> {
        let list = self.completion.as_ref()?;
        let (line, col) = self.buffer.char_to_line_col(self.buffer.cursor());
        if line != list.line || col < list.start_col {
            return None;
        }
        let typed: String = self.buffer.line_text(line).chars().skip(list.start_col).take(col - list.start_col).collect();
        typed.chars().all(ide_core::text::is_word_char).then_some(typed)
    }

    /// Indices into `items` that match the typed prefix, best matches (prefix) first.
    fn completion_matches(&self) -> Vec<usize> {
        let (Some(list), Some(prefix)) = (self.completion.as_ref(), self.completion_prefix()) else { return Vec::new() };
        let p = prefix.to_lowercase();
        let mut starts = Vec::new();
        let mut contains = Vec::new();
        for (i, item) in list.items.iter().enumerate() {
            let l = item.label.to_lowercase();
            if l == p && item.insert_text.to_lowercase() == p {
                continue; // already fully typed
            }
            if l.starts_with(&p) {
                starts.push(i);
            } else if !p.is_empty() && l.contains(&p) {
                contains.push(i);
            }
        }
        starts.extend(contains);
        starts
    }

    /// Close the popup when the caret left the word or nothing matches any more.
    fn revalidate_completion(&mut self) {
        if self.completion.is_some() {
            let n = self.completion_matches().len();
            match self.completion.as_mut() {
                Some(l) if n > 0 => l.selected = l.selected.min(n - 1),
                _ => self.completion = None,
            }
        }
    }

    pub fn close_completion(&mut self, cx: &mut Context<Self>) {
        if self.completion.take().is_some() {
            cx.notify();
        }
    }

    /// The popup rows to show (a window of at most `max` rows that includes the selection).
    pub fn completion_rows(&self, max: usize) -> Vec<CompletionRow> {
        let Some(list) = self.completion.as_ref() else { return Vec::new() };
        let matches = self.completion_matches();
        matches
            .iter()
            .enumerate()
            .skip(self.completion_first_row(max))
            .take(max)
            .map(|(pos, &i)| CompletionRow {
                label: list.items[i].label.clone(),
                detail: list.items[i].detail.clone().unwrap_or_default(),
                selected: pos == list.selected,
            })
            .collect()
    }

    /// Match position of the first row `completion_rows(max)` returns.
    pub fn completion_first_row(&self, max: usize) -> usize {
        let n = self.completion_matches().len();
        let Some(list) = self.completion.as_ref() else { return 0 };
        list.selected.saturating_sub(max.saturating_sub(1)).min(n.saturating_sub(max))
    }

    /// Window position just below the start of the word being completed (popup anchor).
    pub fn completion_anchor(&self, window: &Window) -> Option<Point<Pixels>> {
        let list = self.completion.as_ref()?;
        let m = self.metrics.as_ref()?;
        let text = self.buffer.line_text(list.line);
        let byte: usize = text.chars().take(list.start_col).map(char::len_utf8).sum();
        let (shaped, tab_width) = self.shape(window, &text)?;
        let x = shaped.x_for_index(byte_to_display(&text, byte, tab_width));
        Some(point(
            m.text_bounds.left() + TEXT_PAD + x - self.scroll.x,
            m.text_bounds.top() + m.line_height * (self.folds.row_of(list.line) + 1) as f32 - self.scroll.y,
        ))
    }

    fn move_completion(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.completion_matches().len();
        if let (Some(list), true) = (self.completion.as_mut(), n > 0) {
            list.selected = (list.selected as isize + delta).rem_euclid(n as isize) as usize;
            cx.notify();
        }
    }

    /// Insert the candidate at match position `pos` and close the popup.
    pub fn accept_completion_at(&mut self, pos: usize, cx: &mut Context<Self>) {
        let matches = self.completion_matches();
        let Some(&i) = matches.get(pos) else { return };
        let Some(item) = self.completion.as_ref().map(|l| l.items[i].clone()) else { return };
        self.apply_completion(&item, cx);
        self.completion = None;
        cx.notify();
    }

    /// Typing the first letter of a word, or `.`, opens completion; further letters just filter it.
    fn maybe_trigger_completion(&mut self, typed: &str, cx: &mut Context<Self>) {
        let mut chars = typed.chars();
        let (Some(ch), None) = (chars.next(), chars.next()) else { return };
        if self.compact {
            return;
        }
        let (_, start) = self.word_start_col();
        let (_, col) = self.buffer.char_to_line_col(self.buffer.cursor());
        let starts_word = ide_core::text::is_word_char(ch) && col - start == 1;
        let before: Option<char> = col.checked_sub(2).and_then(|i| self.buffer.line_text(self.buffer.char_to_line_col(self.buffer.cursor()).0).chars().nth(i));
        let member = ch == '.' || (ch == ':' && before == Some(':')) || (ch == '>' && before == Some('-'));
        // A server's list can be incomplete for a longer word, so ask again as the word grows.
        let refresh = ide_core::text::is_word_char(ch) && self.completion.as_ref().is_some_and(|l| l.server);
        if member || refresh || (starts_word && self.completion.is_none()) {
            self.request_completion(false, cx);
        }
    }

    fn ensure_max_cols(&mut self) {
        if self.max_cols_version == Some(self.buffer.version()) {
            return;
        }
        self.max_cols = (0..self.buffer.line_count()).map(|l| self.buffer.line_len_chars(l)).max().unwrap_or(0);
        self.max_cols_version = Some(self.buffer.version());
    }

    /// Highlight spans for lines `first..last`, plus whether parsing is still catching up.
    fn highlight_range(
        &mut self,
        set: &GrammarSet,
        set_id: u64,
        theme: &str,
        first: usize,
        last: usize,
    ) -> (Vec<Option<Vec<Span>>>, bool) {
        let changed = self.buffer.take_changed_from();
        let key = (self.buffer.path().map(Path::to_path_buf), set_id);
        if self.syntax_key.as_ref() != Some(&key) {
            self.syntax_ix = set.syntax_index(key.0.as_deref(), &self.buffer.line_text(0));
            self.syntax_key = Some(key);
            self.highlights = None;
        }
        let none = || vec![None; last.saturating_sub(first)];
        let Some(ix) = self.syntax_ix else { return (none(), false) };
        if !self.highlights.as_ref().is_some_and(|h| h.is_for(ix, theme)) {
            self.highlights = Some(DocumentHighlights::new(set, ix, theme));
        }
        let Some(h) = self.highlights.as_mut() else { return (none(), false) };
        if let Some(line) = changed {
            h.invalidate_from(line);
        }
        let buffer = &self.buffer;
        let line_text = |i: usize| buffer.line_text(i);
        let line_count = buffer.line_count();
        let caught_up = h.extend_to(set, first, line_count, &line_text, Duration::from_millis(6));
        (h.spans(set, first, last, line_count, &line_text), !caught_up)
    }

    fn page_rows(&self) -> isize {
        self.metrics
            .as_ref()
            .map(|m| ((m.text_bounds.size.height / m.line_height) as isize - 1).max(1))
            .unwrap_or(20)
    }

    fn clamp_scroll(&mut self) {
        let max = self.metrics.as_ref().map(|m| m.max_scroll).unwrap_or_default();
        self.scroll.x = self.scroll.x.clamp(px(0.), max.x.max(px(0.)));
        self.scroll.y = self.scroll.y.clamp(px(0.), max.y.max(px(0.)));
    }

    fn scroll_by(&mut self, dx: Pixels, dy: Pixels, cx: &mut Context<Self>) {
        self.scroll.x += dx;
        self.scroll.y += dy;
        self.clamp_scroll();
        cx.notify();
    }

    // ---- hit testing ----

    fn shape(&self, window: &Window, text: &str) -> Option<(ShapedLine, usize)> {
        let m = self.metrics.as_ref()?;
        let expanded = expand_tabs(text, m.tab_width);
        let display = if expanded.is_empty() { " ".to_string() } else { expanded };
        let run = TextRun {
            len: display.len(),
            font: m.font.clone(),
            color: c(theme::TEXT()).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        Some((window.text_system().shape_line(display.into(), m.font_size, &[run], None), m.tab_width))
    }

    /// Buffer char offset closest to a window position.
    fn offset_at(&self, window: &Window, pos: Point<Pixels>) -> usize {
        let Some(m) = self.metrics.as_ref() else { return self.buffer.cursor() };
        let rel_y = pos.y - m.text_bounds.top() + self.scroll.y;
        let line = if rel_y < px(0.) { 0 } else { self.folds.line_of_row((rel_y / m.line_height) as usize).min(self.buffer.line_count() - 1) };
        let text = self.buffer.line_text(line);
        // Text is painted `TEXT_PAD` right of the text area's edge; account for it when hit-testing.
        let x = pos.x - m.text_bounds.left() - TEXT_PAD + self.scroll.x;
        if x <= px(0.) || text.is_empty() {
            return self.buffer.line_col_to_char(line, 0);
        }
        let Some((shaped, tab_width)) = self.shape(window, &text) else { return self.buffer.cursor() };
        let display_idx = shaped.closest_index_for_x(x).min(expand_tabs(&text, tab_width).len());
        let byte = display_to_byte(&text, display_idx, tab_width);
        let col = text[..byte.min(text.len())].chars().count();
        self.buffer.line_col_to_char(line, col)
    }

    fn word_range_at(&self, offset: usize) -> Range<usize> {
        let start = self.buffer.word_boundary_left(self.buffer.word_boundary_right(offset));
        let end = self.buffer.word_boundary_right(start);
        if start <= offset && offset <= end { start..end } else { offset..offset }
    }

    fn line_range_at(&self, offset: usize) -> Range<usize> {
        let (line, _) = self.buffer.char_to_line_col(offset);
        let start = self.buffer.line_col_to_char(line, 0);
        let end = if line + 1 < self.buffer.line_count() {
            self.buffer.line_col_to_char(line + 1, 0)
        } else {
            self.buffer.len_chars()
        };
        start..end
    }

    // ---- mouse ----

    fn on_mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle);
        self.completion = None;
        let Some(m) = self.metrics.clone() else { return };

        // Clicking a diagnostic mark on the scrollbar jumps to that line.
        if m.v_track.is_some_and(|t| t.contains(&e.position)) {
            if let Some(&(_, line, _)) = m.v_marks.iter().find(|(y, ..)| (*y - e.position.y).abs() <= px(5.)) {
                let offset = self.buffer.line_col_to_char(line, 0);
                self.buffer.set_selection(Selection::caret(offset));
                self.reveal = true;
                cx.emit(EditorChanged);
                cx.notify();
                return;
            }
        }

        if let Some(t) = m.v_thumb.filter(|t| t.contains(&e.position)) {
            self.drag = Drag::VScroll { grab: e.position.y - t.top() };
            return;
        }
        if let (Some(track), Some(thumb)) = (m.v_track, m.v_thumb) {
            if track.contains(&e.position) {
                let page = m.text_bounds.size.height - m.line_height;
                let dy = if e.position.y < thumb.top() { -page } else { page };
                self.scroll_by(px(0.), dy, cx);
                return;
            }
        }
        if let Some(t) = m.h_thumb.filter(|t| t.contains(&e.position)) {
            self.drag = Drag::HScroll { grab: e.position.x - t.left() };
            return;
        }
        if let (Some(track), Some(thumb)) = (m.h_track, m.h_thumb) {
            if track.contains(&e.position) {
                let dx = if e.position.x < thumb.left() { -m.text_bounds.size.width } else { m.text_bounds.size.width };
                self.scroll_by(dx * 0.8, px(0.), cx);
                return;
            }
        }

        // A fold chevron in the gutter, or the `...` of a collapsed region, toggles that fold.
        if let Some(&(_, line)) = m.fold_hits.iter().find(|(b, _)| b.contains(&e.position)) {
            self.toggle_fold(line, cx);
            return;
        }
        let offset = self.offset_at(window, e.position);
        let in_gutter = e.position.x < m.text_bounds.left();
        if in_gutter && e.position.x < m.left + px(20.) {
            let rel_y = (e.position.y - m.text_bounds.top() + self.scroll.y).max(px(0.));
            let line = self.folds.line_of_row((rel_y / m.line_height) as usize).min(self.buffer.line_count().saturating_sub(1));
            cx.emit(GutterClicked(line));
            return;
        }
        let selection = if in_gutter || e.click_count >= 3 {
            let r = self.line_range_at(offset);
            Selection { anchor: r.start, head: r.end }
        } else if e.click_count == 2 {
            let r = self.word_range_at(offset);
            Selection { anchor: r.start, head: r.end }
        } else if e.modifiers.shift {
            Selection { anchor: self.buffer.selection().anchor, head: offset }
        } else {
            Selection::caret(offset)
        };
        self.buffer.set_selection(selection);
        self.marked = None;
        self.drag = if in_gutter { Drag::None } else { Drag::Select };
        self.reveal = false;
        cx.emit(EditorChanged);
        cx.notify();
    }

    fn on_mouse_drag(&mut self, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.metrics.clone() else { return };
        match self.drag {
            Drag::None => {}
            Drag::Select => {
                // Auto-scroll proportionally to how far the pointer is outside the text area.
                let tb = m.text_bounds;
                let dy = if pos.y < tb.top() { pos.y - tb.top() } else if pos.y > tb.bottom() { pos.y - tb.bottom() } else { px(0.) };
                let dx = if pos.x < tb.left() { pos.x - tb.left() } else if pos.x > tb.right() { pos.x - tb.right() } else { px(0.) };
                self.scroll.x += dx * 0.3;
                self.scroll.y += dy * 0.3;
                self.clamp_scroll();
                let head = self.offset_at(window, pos);
                let sel = self.buffer.selection();
                self.buffer.set_selection(Selection { anchor: sel.anchor, head });
                cx.notify();
            }
            Drag::VScroll { grab } => {
                if let (Some(track), Some(thumb)) = (m.v_track, m.v_thumb) {
                    let travel = (track.size.height - thumb.size.height).max(px(1.));
                    let top = (pos.y - grab - track.top()).clamp(px(0.), travel);
                    self.scroll.y = m.max_scroll.y * (top / travel);
                    self.clamp_scroll();
                    cx.notify();
                }
            }
            Drag::HScroll { grab } => {
                if let (Some(track), Some(thumb)) = (m.h_track, m.h_thumb) {
                    let travel = (track.size.width - thumb.size.width).max(px(1.));
                    let left = (pos.x - grab - track.left()).clamp(px(0.), travel);
                    self.scroll.x = m.max_scroll.x * (left / travel);
                    self.clamp_scroll();
                    cx.notify();
                }
            }
        }
    }

    /// The word under the pointer, as the char offset of its start (identifiers only).
    fn hover_word_at(&self, window: &Window, pos: Point<Pixels>) -> Option<(usize, Option<String>)> {
        let m = self.metrics.as_ref()?;
        let rel_y = pos.y - m.text_bounds.top() + self.scroll.y;
        if rel_y < px(0.) {
            return None;
        }
        let line = self.folds.line_of_row((rel_y / m.line_height) as usize);
        if line >= self.buffer.line_count() {
            return None;
        }
        let text = self.buffer.line_text(line);
        if text.is_empty() {
            return None;
        }
        let x = pos.x - m.text_bounds.left() - TEXT_PAD + self.scroll.x;
        if x < px(0.) {
            return None;
        }
        let (shaped, tab_width) = self.shape(window, &text)?;
        // `None` when the pointer is past the end of the line's text.
        let display_idx = shaped.index_for_x(x)?.min(expand_tabs(&text, tab_width).len());
        let byte = display_to_byte(&text, display_idx, tab_width).min(text.len());
        let col = text[..byte].chars().count();
        let chars: Vec<char> = text.chars().collect();
        let utf16 = char_to_utf16_col(&text, col);
        let (faded, covering): (Vec<&Diagnostic>, Vec<&Diagnostic>) =
            self.diagnostics.iter().filter(|d| diagnostic_covers(d, line as u32, utf16)).partition(|d| fades(d));
        // Nothing pops up over faded code, unless a real problem is reported at the same spot.
        if !faded.is_empty() && covering.is_empty() {
            return None;
        }
        let diagnostic = (!covering.is_empty()).then(|| {
            covering
                .iter()
                .map(|d| {
                    let kind = match d.severity {
                        Severity::Error => "Error",
                        Severity::Warning => "Warning",
                        Severity::Info => "Info",
                        Severity::Hint => "Hint",
                    };
                    let origin = match (&d.source, &d.code) {
                        (Some(s), Some(c)) => format!(" ({s} {c})"),
                        (Some(s), None) => format!(" ({s})"),
                        (None, Some(c)) => format!(" ({c})"),
                        (None, None) => String::new(),
                    };
                    format!("{kind}{origin}: {}", d.message)
                })
                .collect::<Vec<_>>()
                .join("

")
        });
        if chars.get(col).is_some_and(|c| ide_core::text::is_word_char(*c)) {
            let mut start = col;
            while start > 0 && ide_core::text::is_word_char(chars[start - 1]) {
                start -= 1;
            }
            return Some((self.buffer.line_col_to_char(line, start), diagnostic));
        }
        // Not on an identifier (e.g. a missing semicolon): still explain a diagnostic that spans this spot.
        let first = covering.first()?;
        let dl = (first.start_line as usize).min(self.buffer.line_count() - 1);
        let dc = utf16_to_char_col(&self.buffer.line_text(dl), first.start_col);
        Some((self.buffer.line_col_to_char(dl, dc), diagnostic))
    }

    fn cancel_hover(&mut self, cx: &mut Context<Self>) {
        if self.hover_target.take().is_some() {
            self.hover_gen += 1;
            cx.emit(HoverCancelled);
        }
    }

    /// Track the pointer; after it rests on a word for `HOVER_DELAY`, request hover information.
    fn on_hover_move(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.compact || e.dragging() || !matches!(self.drag, Drag::None) {
            return;
        }
        let Some(m) = self.metrics.clone() else { return };
        // Over a scrollbar mark: explain it.
        let on_mark = m.v_track.filter(|t| t.contains(&e.position)).and_then(|_| {
            m.v_marks.iter().find(|(y, ..)| (*y - e.position.y).abs() <= px(5.)).cloned()
        });
        match on_mark {
            Some((y, line, text)) => {
                if self.mark_hover != Some(line) {
                    self.mark_hover = Some(line);
                    self.cancel_hover(cx);
                    let anchor = point(e.position.x, y + m.line_height * 0.7);
                    cx.emit(MarkHovered { text, anchor });
                }
                return;
            }
            None if self.mark_hover.take().is_some() => cx.emit(HoverCancelled),
            None => {}
        }
        let over_text = m.text_bounds.contains(&e.position)
            && !m.v_track.is_some_and(|t| t.contains(&e.position))
            && !m.h_track.is_some_and(|t| t.contains(&e.position));
        let found = if over_text { self.hover_word_at(window, e.position) } else { None };
        let target = found.as_ref().map(|(offset, _)| *offset);
        if target == self.hover_target {
            return;
        }
        let anchor = point(e.position.x, e.position.y + m.line_height * 0.7);
        self.cancel_hover(cx);
        let Some((word_start, diagnostic)) = found else { return };
        self.hover_target = Some(word_start);
        let generation = self.hover_gen;
        let (line, col) = self.buffer.char_to_line_col(word_start);
        let utf16_col = char_to_utf16_col(&self.buffer.line_text(line), col);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOVER_DELAY).await;
            this.update(cx, |this, cx| {
                if this.hover_gen == generation && this.hover_target.is_some() {
                    cx.emit(HoverRequested { line: line as u32, col: utf16_col, anchor, diagnostic });
                }
            })
            .ok();
        })
        .detach();
    }

    fn on_scroll_wheel(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.cancel_hover(cx);
        let Some(line_h) = self.metrics.as_ref().map(|m| m.line_height) else { return };
        let mut delta = e.delta.pixel_delta(line_h);
        if e.modifiers.shift && delta.x == px(0.) {
            delta = point(delta.y, px(0.));
        }
        self.scroll_by(-delta.x, -delta.y, cx);
    }

    // ---- actions ----

    fn clipboard_text(cx: &mut Context<Self>) -> Option<String> {
        cx.read_from_clipboard().and_then(|i| i.text()).map(|t| t.replace("\r\n", "\n").replace('\r', "\n"))
    }
}

macro_rules! editor_actions {
    ($($method:ident: $action:ty => |$b:ident| $body:expr;)*) => {
        impl EditorView {
            $(fn $method(&mut self, _: &$action, _: &mut Window, cx: &mut Context<Self>) {
                self.edit(cx, |$b| { $body; });
            })*
        }
    };
}

editor_actions! {
    backspace: Backspace => |b| b.delete_backward();
    delete: Delete => |b| b.delete_forward();
    delete_word_back: DeleteWordBackward => |b| b.delete_word_backward();
    left: Left => |b| b.move_left(false);
    right: Right => |b| b.move_right(false);
    select_left: SelectLeft => |b| b.move_left(true);
    select_right: SelectRight => |b| b.move_right(true);
    word_left: WordLeft => |b| b.move_word_left(false);
    word_right: WordRight => |b| b.move_word_right(false);
    select_word_left: SelectWordLeft => |b| b.move_word_left(true);
    select_word_right: SelectWordRight => |b| b.move_word_right(true);
    home: Home => |b| b.move_line_start(false);
    end: End => |b| b.move_line_end(false);
    select_home: SelectHome => |b| b.move_line_start(true);
    select_end: SelectEnd => |b| b.move_line_end(true);
    doc_start: DocStart => |b| b.move_doc_start(false);
    doc_end: DocEnd => |b| b.move_doc_end(false);
    select_doc_start: SelectDocStart => |b| b.move_doc_start(true);
    select_doc_end: SelectDocEnd => |b| b.move_doc_end(true);
    select_all: SelectAll => |b| b.select_all();
    undo: Undo => |b| b.undo();
    redo: Redo => |b| b.redo();
}

impl EditorView {
    fn move_rows(&mut self, rows: isize, extend: bool, cx: &mut Context<Self>) {
        let lines = self.row_delta(rows);
        self.edit(cx, |b| b.move_vertical(lines, extend));
    }
    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rows(-self.page_rows(), false, cx);
    }
    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rows(self.page_rows(), false, cx);
    }
    fn select_page_up(&mut self, _: &SelectPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rows(-self.page_rows(), true, cx);
    }
    fn select_page_down(&mut self, _: &SelectPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rows(self.page_rows(), true, cx);
    }
    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rows(-1, true, cx);
    }
    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_rows(1, true, cx);
    }
    fn fold(&mut self, _: &Fold, _: &mut Window, cx: &mut Context<Self>) {
        self.fold_at_caret(cx);
    }
    fn unfold(&mut self, _: &Unfold, _: &mut Window, cx: &mut Context<Self>) {
        self.unfold_at_caret(cx);
    }
    fn fold_all_action(&mut self, _: &FoldAll, _: &mut Window, cx: &mut Context<Self>) {
        self.fold_all(cx);
    }
    fn unfold_all_action(&mut self, _: &UnfoldAll, _: &mut Window, cx: &mut Context<Self>) {
        self.unfold_all(cx);
    }
    fn scroll_line_up(&mut self, _: &ScrollLineUp, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(h) = self.metrics.as_ref().map(|m| m.line_height) {
            self.scroll_by(px(0.), -h, cx);
        }
    }
    fn scroll_line_down(&mut self, _: &ScrollLineDown, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(h) = self.metrics.as_ref().map(|m| m.line_height) {
            self.scroll_by(px(0.), h, cx);
        }
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if self.completion.is_some() {
            return self.move_completion(-1, cx);
        }
        self.move_rows(-1, false, cx);
    }
    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if self.completion.is_some() {
            return self.move_completion(1, cx);
        }
        self.move_rows(1, false, cx);
    }
    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(sel) = self.completion.as_ref().map(|l| l.selected) {
            return self.accept_completion_at(sel, cx);
        }
        self.edit(cx, |b| b.insert_newline());
    }
    fn on_key_down(&mut self, e: &gpui::KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.key == "escape" && self.completion.is_some() {
            self.close_completion(cx);
            cx.stop_propagation();
        }
    }

    fn tab(&mut self, _: &Tab, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(sel) = self.completion.as_ref().map(|l| l.selected) {
            return self.accept_completion_at(sel, cx);
        }
        let (spaces, width) = {
            let s = &SettingsStore::get(cx).editor;
            (s.insert_spaces, s.tab_width.max(1))
        };
        let text = if spaces {
            let (_, col) = self.buffer.char_to_line_col(self.buffer.selection().range().start);
            " ".repeat(width - col % width)
        } else {
            "\t".to_string()
        };
        self.edit(cx, |b| b.insert(&text));
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.buffer.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.buffer.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.edit(cx, |b| b.insert(""));
        }
    }
    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = Self::clipboard_text(cx) {
            self.edit(cx, |b| b.insert(&text));
        }
    }

    // ---- UTF-16 helpers for the IME protocol ----
    fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.buffer.utf16_to_char(r.start)..self.buffer.utf16_to_char(r.end)
    }
    fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.buffer.char_to_utf16(r.start)..self.buffer.char_to_utf16(r.end)
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual.replace(self.range_to_utf16(&range));
        Some(self.buffer.slice(range))
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let sel = self.buffer.selection();
        Some(UTF16Selection { range: self.range_to_utf16(&sel.range()), reversed: sel.head < sel.anchor })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or(self.marked.clone())
            .unwrap_or_else(|| self.buffer.selection().range());
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.edit(cx, |b| b.replace(range, &text));
        self.maybe_trigger_completion(&text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        new_selected_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or(self.marked.clone())
            .unwrap_or_else(|| self.buffer.selection().range());
        let start = range.start;
        let len = text.chars().count();
        self.edit(cx, |b| b.replace(range, text));
        self.marked = (len > 0).then(|| start..start + len);
        if let Some(sel) = new_selected_utf16 {
            // The selection is relative to the start of the marked text.
            let base = self.buffer.char_to_utf16(start);
            let a = self.buffer.utf16_to_char(base + sel.start);
            let b = self.buffer.utf16_to_char(base + sel.end);
            self.buffer.set_selection(Selection { anchor: a, head: b });
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Anchor IME candidate windows at the start of the range.
        let m = self.metrics.clone()?;
        let start = self.buffer.utf16_to_char(range_utf16.start);
        let (line, col) = self.buffer.char_to_line_col(start);
        let text = self.buffer.line_text(line);
        let byte: usize = text.chars().take(col).map(char::len_utf8).sum();
        let (shaped, tab_width) = self.shape(window, &text)?;
        let x = shaped.x_for_index(byte_to_display(&text, byte, tab_width));
        let origin = point(
            m.text_bounds.left() + TEXT_PAD + x - self.scroll.x,
            self.line_top(&m, line),
        );
        Some(Bounds::new(origin, size(px(2.), m.line_height)))
    }

    fn character_index_for_point(&mut self, p: Point<Pixels>, window: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let offset = self.offset_at(window, p);
        Some(self.buffer.char_to_utf16(offset))
    }
}

// ---------------------------------------------------------------------------------------------
// Element
// ---------------------------------------------------------------------------------------------

struct EditorElement {
    editor: Entity<EditorView>,
}

struct VisibleLine {
    /// Row the line is drawn on (differs from its line number when folds hide lines above it).
    row: usize,
    shaped: ShapedLine,
    number: Option<ShapedLine>,
}

struct Prepaint {
    lines: Vec<VisibleLine>,
    text_bounds: Bounds<Pixels>,
    gutter_bounds: Bounds<Pixels>,
    line_height: Pixels,
    scroll: Point<Pixels>,
    current_line: Option<Bounds<Pixels>>,
    selections: Vec<Bounds<Pixels>>,
    diag_quads: Vec<(Bounds<Pixels>, u32)>,
    /// Find matches on screen: (bounds, is the current match).
    find_quads: Vec<(Bounds<Pixels>, bool)>,
    dots: Vec<Bounds<Pixels>>,
    /// Git change marks in the gutter: (bounds, colour).
    git_marks: Vec<(Bounds<Pixels>, u32)>,
    exec_band: Option<Bounds<Pixels>>,
    /// `...` placed after the text of a collapsed line.
    fold_markers: Vec<(Bounds<Pixels>, ShapedLine)>,
    /// Fold chevrons in the gutter: (origin, glyph).
    chevrons: Vec<(Point<Pixels>, ShapedLine)>,
    /// Colour chips drawn after the text of lines that contain colour literals.
    swatches: Vec<(Bounds<Pixels>, gpui::Rgba)>,
    caret: Option<Bounds<Pixels>>,
    v_thumb: Option<Bounds<Pixels>>,
    h_thumb: Option<Bounds<Pixels>>,
    /// Areas with their own pointer shape (made during prepaint, applied while painting).
    gutter_hit: Option<gpui::Hitbox>,
    track_hits: Vec<gpui::Hitbox>,
    /// Diagnostic marks drawn over the vertical scrollbar.
    marks: Vec<(Bounds<Pixels>, u32)>,
    metrics: Metrics,
}

impl IntoElement for EditorElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

/// Pick the configured font if the platform can resolve it, else a sensible monospace fallback.
fn resolve_font(window: &Window, family: &str) -> Font {
    let installed = window.text_system().all_font_names();
    let candidates = [family, "Cascadia Mono", "Consolas", "Menlo", "DejaVu Sans Mono", "Liberation Mono", "Courier New"];
    for name in candidates {
        if installed.iter().any(|n| n == name) {
            return font(SharedString::from(name.to_string()));
        }
    }
    font(SharedString::from(family.to_string()))
}

/// Byte offset in `text` of an LSP UTF-16 column (clamped to the line's end).
fn utf16_to_byte(text: &str, utf16: u32) -> usize {
    let mut units = 0u32;
    for (byte, ch) in text.char_indices() {
        if units >= utf16 {
            return byte;
        }
        units += ch.len_utf16() as u32;
    }
    text.len()
}

/// The coloured spans of `line` from semantic tokens (ordered by position), for token types the theme styles.
fn semantic_spans(tokens: &SemanticTokens, styles: &[Option<TokenStyle>], line: usize, text: &str) -> Vec<Span> {
    let first = tokens.tokens.partition_point(|t| (t.line as usize) < line);
    let mut out: Vec<Span> = Vec::new();
    for t in tokens.tokens[first..].iter().take_while(|t| t.line as usize == line) {
        let Some(Some(style)) = styles.get(t.token_type as usize) else { continue };
        let range = utf16_to_byte(text, t.start)..utf16_to_byte(text, t.start.saturating_add(t.length));
        // Tokens must not overlap (the protocol forbids it, but servers and stale data can).
        if range.is_empty() || out.last().is_some_and(|last| range.start < last.range.end) {
            continue;
        }
        out.push(Span { range, color: style.color, bold: style.bold, italic: style.italic });
    }
    out
}

/// `base` with `over` painted on top: the parts of base spans under an overlay span are cut away.
fn overlay_spans(base: Option<&[Span]>, over: Vec<Span>) -> Vec<Span> {
    let mut out = Vec::with_capacity(base.map_or(0, <[Span]>::len) + over.len());
    for b in base.unwrap_or(&[]) {
        let mut start = b.range.start;
        for o in over.iter().filter(|o| o.range.end > b.range.start && o.range.start < b.range.end) {
            if o.range.start > start {
                out.push(Span { range: start..o.range.start, ..b.clone() });
            }
            start = start.max(o.range.end);
        }
        if start < b.range.end {
            out.push(Span { range: start..b.range.end, ..b.clone() });
        }
    }
    out.extend(over);
    out.sort_by_key(|s| s.range.start);
    out
}

/// Opacity of text a server reports as unnecessary.
const FADED_ALPHA: f32 = 0.5;

/// Whether a diagnostic is shown by fading its text instead of underlining it. Errors keep their underline
/// (an unused variable can be a compile error), as do empty ranges, which have no text to fade.
fn fades(d: &Diagnostic) -> bool {
    d.is_fade_only() && (d.start_line, d.start_col) != (d.end_line, d.end_col)
}

/// The byte ranges of the tab-expanded line `index` that are to be faded.
fn faded_ranges(diagnostics: &[Diagnostic], index: usize, text: &str, tab_width: usize) -> Vec<Range<usize>> {
    let display = |utf16| byte_to_display(text, utf16_to_byte(text, utf16), tab_width);
    diagnostics
        .iter()
        .filter(|d| fades(d) && (d.start_line as usize) <= index && index <= d.end_line as usize)
        .filter_map(|d| {
            let start = if d.start_line as usize == index { display(d.start_col) } else { 0 };
            let end = display(if d.end_line as usize == index { d.end_col } else { u32::MAX });
            (start < end).then_some(start..end)
        })
        .collect()
}

/// `runs` with the text inside `ranges` made translucent, splitting runs at the range edges.
fn fade_runs(runs: Vec<TextRun>, ranges: &[Range<usize>]) -> Vec<TextRun> {
    if ranges.is_empty() {
        return runs;
    }
    let mut out = Vec::with_capacity(runs.len() + ranges.len() * 2);
    let mut start = 0;
    for run in runs {
        let end = start + run.len;
        while start < end {
            let next = ranges.iter().flat_map(|r| [r.start, r.end]).filter(|&b| b > start && b < end).min().unwrap_or(end);
            let mut part = TextRun { len: next - start, ..run.clone() };
            if ranges.iter().any(|r| r.contains(&start)) {
                part.color.a *= FADED_ALPHA;
            }
            out.push(part);
            start = next;
        }
    }
    out
}

/// Build text runs for a tab-expanded line from highlight spans over the raw line text.
fn runs_for_line(raw: &str, expanded_len: usize, tab_width: usize, spans: Option<&[Span]>, base: &TextRun) -> Vec<TextRun> {
    let Some(spans) = spans else {
        return vec![TextRun { len: expanded_len, ..base.clone() }];
    };
    let mut runs = Vec::with_capacity(spans.len() + 1);
    let mut covered = 0;
    for s in spans {
        let a = byte_to_display(raw, s.range.start, tab_width);
        let b = byte_to_display(raw, s.range.end, tab_width).min(expanded_len);
        if b <= a || a < covered {
            continue;
        }
        if a > covered {
            runs.push(TextRun { len: a - covered, ..base.clone() });
        }
        let [r, g, bl] = s.color;
        let mut font = base.font.clone();
        if s.bold {
            font.weight = gpui::FontWeight::BOLD;
        }
        if s.italic {
            font.style = gpui::FontStyle::Italic;
        }
        runs.push(TextRun {
            len: b - a,
            font,
            color: c(((r as u32) << 16) | ((g as u32) << 8) | bl as u32).into(),
            ..base.clone()
        });
        covered = b;
    }
    if covered < expanded_len {
        runs.push(TextRun { len: expanded_len - covered, ..base.clone() });
    }
    runs
}

impl gpui::Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let settings = SettingsStore::get(cx).editor.clone();
        let font = resolve_font(window, &settings.font_family);
        let font_size = px(settings.font_size.clamp(
            ide_core::settings::EditorSettings::MIN_FONT,
            ide_core::settings::EditorSettings::MAX_FONT,
        ));
        let line_height = (font_size * 1.5).round();
        let text_system = window.text_system().clone();
        let font_id = text_system.resolve_font(&font);
        let char_width = text_system.em_advance(font_id, font_size).unwrap_or(font_size * 0.6);
        let tab_width = settings.tab_width.max(1);

        self.editor.update(cx, |ed, _| ed.ensure_max_cols());
        let ed = self.editor.read(cx);
        let line_count = ed.buffer.line_count();

        let gutter_w = if settings.line_numbers && !ed.compact {
            let digits = line_count.to_string().len().max(3);
            char_width * digits as f32 + px(28.)
        } else {
            px(10.)
        };
        let gutter_bounds = Bounds::new(bounds.origin, size(gutter_w, bounds.size.height));
        let text_bounds = Bounds::new(
            point(bounds.left() + gutter_w, bounds.top()),
            size((bounds.size.width - gutter_w).max(px(1.)), bounds.size.height),
        );

        // Scroll limits and clamping.
        let (vw, vh) = (text_bounds.size.width, text_bounds.size.height);
        let pad = px(8.);
        let row_count = ed.folds.row_count(line_count);
        let max_y = (row_count as f32 * line_height - line_height).max(px(0.));
        let content_w = char_width * ed.max_cols as f32 + pad * 2.;
        let max_x = (content_w - vw).max(px(0.));
        let mut scroll = ed.scroll;

        // Keep the caret in view after edits and keyboard movement.
        let (caret_line, caret_col) = ed.buffer.char_to_line_col(ed.buffer.cursor());
        let caret_text = ed.buffer.line_text(caret_line);
        let caret_prefix: String = caret_text.chars().take(caret_col).collect();
        let caret_x = char_width * expand_tabs(&caret_prefix, tab_width).chars().count() as f32;
        let caret_y = line_height * ed.folds.row_of(caret_line) as f32;
        if ed.reveal {
            let edge = line_height * 3.;
            if ed.reveal_center && (caret_y < scroll.y + edge || caret_y + line_height > scroll.y + vh - edge) {
                scroll.y = caret_y - (vh - line_height) / 2.;
            } else if caret_y < scroll.y {
                scroll.y = caret_y;
            } else if caret_y + line_height > scroll.y + vh {
                scroll.y = caret_y + line_height - vh;
            }
            let margin = char_width * 3.;
            if caret_x < scroll.x {
                scroll.x = (caret_x - margin).max(px(0.));
            } else if caret_x + char_width + pad > scroll.x + vw {
                scroll.x = caret_x + char_width + pad + margin - vw;
            }
        }
        scroll.y = scroll.y.clamp(px(0.), max_y);
        scroll.x = scroll.x.clamp(px(0.), max_x);

        // Visible line range (+1 line of slack so partially visible lines are drawn).
        let first_row = ((scroll.y / line_height) as usize).min(row_count - 1);
        let last_row = (((scroll.y + vh) / line_height).ceil() as usize + 1).min(row_count);
        let visible = ed.folds.visible_lines(first_row, last_row - first_row, line_count);

        let base_run = TextRun {
            len: 0,
            font: font.clone(),
            color: c(theme::TEXT()).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let sel = ed.buffer.selection();
        let sel_range = sel.range();
        let sem = ed.semantic.clone();
        // An interface theme may bring its own code colours.
        let code_theme = crate::theme_store::ThemeStore::syntax_theme(cx);
        let (spans, pending, styles) = match SyntaxStore::get(cx) {
            Some((set, id)) => {
                let name = code_theme.filter(|t| set.themes.contains_key(t)).unwrap_or_else(|| settings.theme.clone());
                // The theme's colour for each token type of the server's legend (`None`: leave it to the grammar).
                let styles: Vec<Option<TokenStyle>> = sem
                    .as_ref()
                    .map(|t| t.types.iter().map(|ty| set.theme(&name).and_then(|theme| ide_syntax::token_style(theme, ty))).collect())
                    .unwrap_or_default();
                let (spans, pending) = self.editor.update(cx, |ed, _| {
                    // Folded lines split the window into runs of consecutive lines; highlight each run.
                    let (mut spans, mut pending, mut i) = (Vec::with_capacity(visible.len()), false, 0);
                    while i < visible.len() {
                        let mut j = i + 1;
                        while j < visible.len() && visible[j].1 == visible[j - 1].1 + 1 {
                            j += 1;
                        }
                        let (run, behind) = ed.highlight_range(&set, id, &name, visible[i].1, visible[j - 1].1 + 1);
                        spans.extend(run);
                        pending |= behind;
                        i = j;
                    }
                    (spans, pending)
                });
                (spans, pending, styles)
            }
            None => (vec![None; visible.len()], false, Vec::new()),
        };
        if pending {
            window.request_animation_frame();
        }
        let ed = self.editor.read(cx);
        let mut lines = Vec::with_capacity(visible.len());
        let mut selections = Vec::new();
        let mut diag_quads: Vec<(Bounds<Pixels>, u32)> = Vec::new();
        let mut find_quads: Vec<(Bounds<Pixels>, bool)> = Vec::new();
        let mut dots: Vec<Bounds<Pixels>> = Vec::new();
        let mut git_marks: Vec<(Bounds<Pixels>, u32)> = Vec::new();
        let mut exec_band = None;
        let mut fold_markers: Vec<(Bounds<Pixels>, ShapedLine)> = Vec::new();
        let mut chevrons: Vec<(Point<Pixels>, ShapedLine)> = Vec::new();
        let mut fold_hits: Vec<(Bounds<Pixels>, usize)> = Vec::new();
        let mut swatches: Vec<(Bounds<Pixels>, gpui::Rgba)> = Vec::new();
        for (slot, &(row, index)) in visible.iter().enumerate() {
            let text = ed.buffer.line_text(index);
            let expanded = expand_tabs(&text, tab_width);
            let display: SharedString = if expanded.is_empty() { " ".into() } else { expanded.clone().into() };
            let runs = if expanded.is_empty() {
                vec![TextRun { len: 1, ..base_run.clone() }]
            } else {
                // Semantic tokens from the language server win over the grammar's colours where they overlap.
                let merged;
                let line_spans: Option<&[Span]> = match &sem {
                    Some(tokens) if !styles.is_empty() => {
                        let over = semantic_spans(tokens, &styles, index, &text);
                        if over.is_empty() {
                            spans[slot].as_deref()
                        } else {
                            merged = overlay_spans(spans[slot].as_deref(), over);
                            Some(&merged)
                        }
                    }
                    _ => spans[slot].as_deref(),
                };
                let runs = runs_for_line(&text, expanded.len(), tab_width, line_spans, &base_run);
                fade_runs(runs, &faded_ranges(&ed.diagnostics, index, &text, tab_width))
            };
            let shaped = text_system.shape_line(display, font_size, &runs, None);

            let line_top = text_bounds.top() + line_height * row as f32 - scroll.y;
            let line_left = text_bounds.left() + pad - scroll.x;

            // Diagnostics: underline the affected range of this line (faded ones are marked by their text colour).
            let col_x = |col: usize| {
                let byte: usize = text.chars().take(col).map(char::len_utf8).sum();
                shaped.x_for_index(byte_to_display(&text, byte, tab_width).min(expanded.len().max(1)))
            };
            if !ed.find_ranges.is_empty() {
                let line_start = ed.buffer.line_col_to_char(index, 0);
                let line_chars = text.chars().count();
                let first_hit = ed.find_ranges.partition_point(|r| r.end <= line_start);
                for (i, r) in ed.find_ranges.iter().enumerate().skip(first_hit).take_while(|(_, r)| r.start <= line_start + line_chars) {
                    let start = r.start.max(line_start) - line_start;
                    let end = (r.end.min(line_start + line_chars)).max(line_start) - line_start;
                    let (x0, x1) = (col_x(start), col_x(end.max(start)));
                    find_quads.push((Bounds::new(point(line_left + x0, line_top), size((x1 - x0).max(char_width * 0.5), line_height)), ed.find_current == Some(i)));
                }
            }
            for d in ed.diagnostics.iter().filter(|d| !fades(d) && (d.start_line as usize) <= index && index <= d.end_line as usize) {
                let start_col = if d.start_line as usize == index { utf16_to_char_col(&text, d.start_col) } else { 0 };
                let end_col = if d.end_line as usize == index { utf16_to_char_col(&text, d.end_col) } else { text.chars().count() };
                let (x0, x1) = (col_x(start_col), col_x(end_col.max(start_col)));
                let width = (x1 - x0).max(char_width * 0.6);
                let color = match d.severity {
                    Severity::Error => 0xf14c4c,
                    Severity::Warning => 0xcca700,
                    Severity::Info => 0x3794ff,
                    Severity::Hint => 0x888888,
                };
                diag_quads.push((Bounds::new(point(line_left + x0, line_top + line_height - px(3.)), size(width, px(2.))), color));
            }
            for change in ed.git_changes.iter().filter(|ch| match ch.kind {
                ide_git::LineChangeKind::Removed => ch.line == index,
                _ => ch.line <= index && index < ch.line + ch.count,
            }) {
                let x = bounds.left() + gutter_w - px(5.);
                match change.kind {
                    ide_git::LineChangeKind::Added => git_marks.push((Bounds::new(point(x, line_top), size(px(3.), line_height)), 0x7fd69a)),
                    ide_git::LineChangeKind::Modified => git_marks.push((Bounds::new(point(x, line_top), size(px(3.), line_height)), 0x6ea8fe)),
                    ide_git::LineChangeKind::Removed => git_marks.push((Bounds::new(point(x - px(2.), line_top - px(1.)), size(px(7.), px(2.))), 0xf07178)),
                }
            }
            if ed.breakpoints.contains(&index) {
                let d = px(10.);
                dots.push(Bounds::new(point(bounds.left() + px(5.), line_top + (line_height - d) / 2.), size(d, d)));
            }
            if ed.exec_line == Some(index) {
                exec_band = Some(Bounds::new(point(bounds.left(), line_top), size(bounds.size.width, line_height)));
            }

            // Selection rectangle for this line (includes the newline when it is selected).
            let line_start = ed.buffer.line_col_to_char(index, 0);
            let line_len = ed.buffer.line_len_chars(index);
            let (s, e) = (sel_range.start.max(line_start), sel_range.end.min(line_start + line_len + 1));
            if !sel.is_empty() && s < e && sel_range.start <= line_start + line_len && sel_range.end > line_start {
                let to_x = |col: usize| {
                    let byte: usize = text.chars().take(col).map(char::len_utf8).sum();
                    shaped.x_for_index(byte_to_display(&text, byte, tab_width).min(expanded.len().max(1)))
                };
                let x0 = to_x(s - line_start);
                let mut x1 = if e - line_start > line_len { to_x(line_len) + char_width } else { to_x(e - line_start) };
                if x1 <= x0 {
                    x1 = x0 + char_width;
                }
                selections.push(Bounds::new(point(line_left + x0, line_top), size(x1 - x0, line_height)));
            }

            let number = (settings.line_numbers && !ed.compact).then(|| {
                let label = (index + 1).to_string();
                let is_current = index == caret_line;
                let run = TextRun {
                    len: label.len(),
                    color: c(if is_current { theme::GUTTER_ACTIVE() } else { theme::GUTTER_TEXT() }).into(),
                    ..base_run.clone()
                };
                text_system.shape_line(label.into(), font_size, &[run], None)
            });

            // Fold chevron in the gutter, and a `...` marker after the text of a collapsed line.
            let mut text_end = line_left + shaped.width;
            if !ed.compact && ed.folds.is_foldable(index) {
                let collapsed = ed.folds.is_collapsed(index);
                if settings.line_numbers {
                    let glyph = if collapsed { "\u{25B8}" } else { "\u{25BE}" };
                    let run = TextRun {
                        len: glyph.len(),
                        color: c(if collapsed { theme::GUTTER_ACTIVE() } else { theme::GUTTER_TEXT() }).into(),
                        ..base_run.clone()
                    };
                    let origin = point(gutter_bounds.right() - px(13.), line_top);
                    chevrons.push((origin, text_system.shape_line(glyph.into(), font_size, &[run], None)));
                    fold_hits.push((Bounds::new(point(gutter_bounds.right() - px(16.), line_top), size(px(16.), line_height)), index));
                }
                if collapsed {
                    let run = TextRun { len: 3, color: c(theme::GUTTER_ACTIVE()).into(), ..base_run.clone() };
                    let dots = text_system.shape_line("...".into(), font_size, &[run], None);
                    let marker = Bounds::new(
                        point(text_end + char_width, line_top + px(2.)),
                        size(dots.width + px(8.), line_height - px(4.)),
                    );
                    text_end = marker.right() + char_width * 0.5;
                    fold_hits.push((marker, index));
                    fold_markers.push((marker, dots));
                }
            }

            // Colour chips after the text (and the fold marker) of the line.
            let first_color = ed.colors.partition_point(|col| (col.start_line as usize) < index);
            let chip = line_height * 0.55;
            let mut chip_x = text_end + char_width;
            for col in ed.colors[first_color..].iter().take_while(|col| col.start_line as usize == index) {
                let rgba = gpui::Rgba { r: col.red, g: col.green, b: col.blue, a: col.alpha };
                swatches.push((Bounds::new(point(chip_x, line_top + (line_height - chip) / 2.), size(chip, chip)), rgba));
                chip_x += chip + px(4.);
            }

            lines.push(VisibleLine { row, shaped, number });
        }

        let caret = Some(Bounds::new(
            point(text_bounds.left() + pad - scroll.x + caret_x, text_bounds.top() + caret_y - scroll.y),
            size(px(2.), line_height),
        ));
        let current_line = (sel.is_empty() && !ed.compact).then(|| {
            Bounds::new(
                point(bounds.left(), text_bounds.top() + caret_y - scroll.y),
                size(bounds.size.width, line_height),
            )
        });

        // Scrollbars.
        let ext_y = max_y + vh;
        let ext_x = max_x + vw;
        let show_v = max_y > px(0.);
        let show_h = max_x > px(0.);
        let v_track = show_v.then(|| {
            Bounds::new(
                point(bounds.right() - SCROLLBAR, bounds.top()),
                size(SCROLLBAR, bounds.size.height - if show_h { SCROLLBAR } else { px(0.) }),
            )
        });
        let h_track = show_h.then(|| {
            Bounds::new(
                point(text_bounds.left(), bounds.bottom() - SCROLLBAR),
                size(text_bounds.size.width - if show_v { SCROLLBAR } else { px(0.) }, SCROLLBAR),
            )
        });
        let v_thumb = v_track.map(|t| {
            let h = (t.size.height * (vh / ext_y)).clamp(MIN_THUMB.min(t.size.height), t.size.height);
            let travel = t.size.height - h;
            let top = t.top() + if max_y > px(0.) { travel * (scroll.y / max_y) } else { px(0.) };
            Bounds::new(point(t.left(), top), size(t.size.width, h))
        });
        let h_thumb = h_track.map(|t| {
            let w = (t.size.width * (vw / ext_x)).clamp(MIN_THUMB.min(t.size.width), t.size.width);
            let travel = t.size.width - w;
            let left = t.left() + if max_x > px(0.) { travel * (scroll.x / max_x) } else { px(0.) };
            Bounds::new(point(left, t.top()), size(w, t.size.height))
        });

        // Diagnostic marks on the scrollbar: proportional to the line's position in the file, one per
        // ~3px bucket with the most severe diagnostic winning, so even huge problem lists stay cheap.
        let mut marks: Vec<(Bounds<Pixels>, u32)> = Vec::new();
        let mut v_marks: Vec<(Pixels, usize, String)> = Vec::new();
        if let Some(track) = v_track.filter(|_| !ed.diagnostics.is_empty() && !ed.compact) {
            // The track stands for the whole scrollable height (`ext_y`), exactly like the thumb does,
            // so a mark sits where the thumb is when that line is at the top of the window.
            let mut buckets: std::collections::BTreeMap<i32, (u8, Pixels, usize, Vec<(usize, &'static str, String)>)> = std::collections::BTreeMap::new();
            for d in &ed.diagnostics {
                let (rank, kind) = match d.severity {
                    Severity::Error => (3, "Error"),
                    Severity::Warning => (2, "Warning"),
                    Severity::Info => (1, "Info"),
                    Severity::Hint => (0, "Hint"),
                };
                let y = track.top() + track.size.height * ((ed.folds.row_of(d.start_line as usize) as f32 * line_height + line_height * 0.5) / ext_y);
                let key = (y / px(3.)) as i32;
                let entry = buckets.entry(key).or_insert((rank, y, d.start_line as usize, Vec::new()));
                if rank > entry.0 {
                    entry.0 = rank;
                    entry.1 = y;
                    entry.2 = d.start_line as usize;
                }
                entry.3.push((d.start_line as usize, kind, d.message.lines().next().unwrap_or("").to_string()));
            }
            let mut ordered: Vec<_> = buckets.into_values().collect();
            ordered.sort_by_key(|(rank, ..)| *rank); // errors are painted last, on top
            for (rank, y, line, mut items) in ordered {
                let color = match rank {
                    3 => 0xf14c4c,
                    2 => 0xcca700,
                    1 => 0x3794ff,
                    _ => 0x8b94a4,
                };
                marks.push((Bounds::new(point(track.left() + px(2.), y - px(2.)), size(track.size.width - px(4.), px(4.))), color));
                items.sort_by_key(|(l, ..)| *l);
                let mut text = items.iter().take(6).map(|(l, kind, msg)| format!("Line {}: {kind}: {msg}", l + 1)).collect::<Vec<_>>().join("\n\n");
                if items.len() > 6 {
                    text.push_str(&format!("\n\n...and {} more", items.len() - 6));
                }
                v_marks.push((y, line, text));
            }
        }

        let metrics = Metrics {
            font,
            font_size,
            line_height,
            tab_width,
            left: bounds.left(),
            text_bounds,
            max_scroll: point(max_x, max_y),
            v_track,
            v_thumb,
            h_track,
            h_thumb,
            v_marks,
            fold_hits,
        };

        let (gutter_hit, track_hits) = if ed.compact {
            (None, Vec::new())
        } else {
            let gutter = (gutter_bounds.size.width > px(0.)).then(|| window.insert_hitbox(gutter_bounds, gpui::HitboxBehavior::Normal));
            let tracks = [v_track, h_track].into_iter().flatten().map(|t| window.insert_hitbox(t, gpui::HitboxBehavior::Normal)).collect();
            (gutter, tracks)
        };
        Prepaint {
            lines,
            text_bounds,
            gutter_bounds,
            line_height,
            scroll,
            current_line,
            selections,
            diag_quads,
            find_quads,
            dots,
            git_marks,
            exec_band,
            fold_markers,
            chevrons,
            swatches,
            caret,
            v_thumb,
            h_thumb,
            gutter_hit,
            track_hits,
            marks,
            metrics,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        pre: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.editor.read(cx).focus_handle.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.editor.clone()), cx);

        window.paint_quad(fill(bounds, c(theme::BG())));
        // The line bands follow the scroll position: keep them inside the editor when their line is off screen.
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(cl) = pre.current_line {
                window.paint_quad(fill(cl, c(theme::BG_CURRENT_LINE())));
            }
        });
        let pad = px(8.);
        let line_height = pre.line_height;
        let scroll = pre.scroll;
        let text_bounds = pre.text_bounds;
        let gutter_bounds = pre.gutter_bounds;

        if let Some(band) = pre.exec_band {
            window.with_content_mask(Some(ContentMask { bounds }), |window| window.paint_quad(fill(band, gpui::rgba(0xe2c08d44))));
        }
        window.with_content_mask(Some(ContentMask { bounds: text_bounds }), |window| {
            for (quad, current) in &pre.find_quads {
                window.paint_quad(fill(*quad, gpui::rgba(if *current { 0xe5c07b99 } else { 0xe5c07b44 })));
            }
            for s in &pre.selections {
                window.paint_quad(fill(*s, c(theme::SELECTION())));
            }
            for line in &pre.lines {
                let origin = point(
                    text_bounds.left() + pad - scroll.x,
                    text_bounds.top() + line_height * line.row as f32 - scroll.y,
                );
                if let Err(e) = line.shaped.paint(origin, line_height, window, cx) {
                    tracing::warn!("line paint failed: {e}");
                }
            }
            for (marker, dots) in &pre.fold_markers {
                let mut quad: PaintQuad = fill(*marker, gpui::rgba(0x8b94a433));
                quad.corner_radii = Corners::all(px(3.));
                window.paint_quad(quad);
                if let Err(e) = dots.paint(point(marker.left() + px(4.), marker.top() - px(2.)), line_height, window, cx) {
                    tracing::warn!("fold marker paint failed: {e}");
                }
            }
            for (chip, color) in &pre.swatches {
                let mut quad: PaintQuad = fill(*chip, *color);
                quad.corner_radii = Corners::all(px(2.));
                quad.border_widths = gpui::Edges::all(px(1.));
                quad.border_color = gpui::rgba(0x8b94a4aa).into();
                window.paint_quad(quad);
            }
            for (quad, color) in &pre.diag_quads {
                window.paint_quad(fill(*quad, c(*color)));
            }
            if focus.is_focused(window) {
                if let Some(caret) = pre.caret {
                    window.paint_quad(fill(caret, c(theme::CARET())));
                }
            }
        });

        // Gutter (opaque, so horizontally scrolled text never shows beneath it).
        window.paint_quad(fill(gutter_bounds, c(theme::BG())));
        window.with_content_mask(Some(ContentMask { bounds: gutter_bounds }), |window| {
            if let Some(cl) = pre.current_line {
                let band = Bounds::new(gutter_bounds.origin, size(gutter_bounds.size.width, cl.size.height));
                window.paint_quad(fill(Bounds::new(point(band.left(), cl.top()), band.size), c(theme::BG_CURRENT_LINE())));
            }
            for line in &pre.lines {
                if let Some(number) = &line.number {
                    let x = gutter_bounds.right() - px(14.) - number.width;
                    let y = text_bounds.top() + line_height * line.row as f32 - scroll.y;
                    if let Err(e) = number.paint(point(x, y), line_height, window, cx) {
                        tracing::warn!("gutter paint failed: {e}");
                    }
                }
            }
            for (origin, glyph) in &pre.chevrons {
                if let Err(e) = glyph.paint(*origin, line_height, window, cx) {
                    tracing::warn!("fold chevron paint failed: {e}");
                }
            }
        });

        // Pointer shape: the gutter selects whole lines, the scrollbars are plain arrows.
        if let Some(hit) = &pre.gutter_hit {
            window.set_cursor_style(CursorStyle::PointingHand, hit);
        }
        for hit in &pre.track_hits {
            window.set_cursor_style(CursorStyle::Arrow, hit);
        }

        for (mark, color) in &pre.git_marks {
            window.paint_quad(fill(*mark, c(*color)));
        }
        for dot in &pre.dots {
            let mut quad: PaintQuad = fill(*dot, c(0xe51400));
            quad.corner_radii = Corners::all(px(5.));
            window.paint_quad(quad);
        }

        let thumb_color = |active: bool| gpui::rgba(if active { theme::SCROLLBAR_ACTIVE() } else { theme::SCROLLBAR() });
        let (v_active, h_active) = match self.editor.read(cx).drag {
            Drag::VScroll { .. } => (true, false),
            Drag::HScroll { .. } => (false, true),
            _ => (false, false),
        };
        for (thumb, active) in [(pre.v_thumb, v_active), (pre.h_thumb, h_active)] {
            if let Some(t) = thumb {
                let inset = Bounds::new(point(t.left() + px(2.), t.top() + px(2.)), size(t.size.width - px(4.), t.size.height - px(4.)));
                let mut quad: PaintQuad = fill(inset, thumb_color(active));
                quad.corner_radii = Corners::all(px(4.));
                window.paint_quad(quad);
            }
        }
        // Error / warning / info marks sit on top of the thumb so they are always visible.
        for (mark, color) in &pre.marks {
            let mut quad: PaintQuad = fill(*mark, c(*color));
            quad.corner_radii = Corners::all(px(1.5));
            window.paint_quad(quad);
        }

        // Drag tracking runs at window level so it keeps working outside the editor bounds.
        let editor = self.editor.clone();
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && e.dragging() {
                editor.update(cx, |ed, cx| ed.on_mouse_drag(e.position, window, cx));
            }
        });
        let editor = self.editor.clone();
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                editor.update(cx, |ed, cx| {
                    if !matches!(ed.drag, Drag::None) {
                        ed.drag = Drag::None;
                        cx.notify();
                    }
                });
            }
        });

        let (scroll, metrics) = (pre.scroll, pre.metrics.clone());
        self.editor.update(cx, |ed, _| {
            ed.scroll = scroll;
            ed.metrics = Some(metrics);
            ed.reveal = false;
            ed.reveal_center = false;
        });
    }
}

impl Render for EditorView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id(("editor", cx.entity_id().as_u64() as usize))
            .key_context(self.key_ctx)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .size_full()
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_back))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::select_doc_start))
            .on_action(cx.listener(Self::select_doc_end))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::select_page_up))
            .on_action(cx.listener(Self::select_page_down))
            .on_action(cx.listener(Self::scroll_line_up))
            .on_action(cx.listener(Self::scroll_line_down))
            .on_action(cx.listener(Self::fold))
            .on_action(cx.listener(Self::unfold))
            .on_action(cx.listener(Self::fold_all_action))
            .on_action(cx.listener(Self::unfold_all_action))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::tab))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_click))
            .on_mouse_move(cx.listener(Self::on_hover_move))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.cancel_hover(cx);
                }
            }))
            .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
            .child(EditorElement { editor: cx.entity() })
    }
}

/// Git reports committed text with the repository's line endings; the buffer always uses `\n`.
fn normalize_newlines(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains('\r') { std::borrow::Cow::Owned(text.replace("\r\n", "\n")) } else { std::borrow::Cow::Borrowed(text) }
}

/// Whether a diagnostic's range includes the (line, UTF-16 column) position; empty ranges cover their column.
fn diagnostic_covers(d: &Diagnostic, line: u32, col: u32) -> bool {
    if line < d.start_line || line > d.end_line {
        return false;
    }
    if line == d.start_line && col < d.start_col {
        return false;
    }
    if line == d.end_line && col > d.end_col.max(d.start_col) {
        return false;
    }
    // A range ending exactly at `col` on the same line only counts when it is empty.
    !(line == d.end_line && d.end_col > d.start_col && col == d.end_col)
}

/// Convert an LSP UTF-16 column into a char column within `text`.
fn utf16_to_char_col(text: &str, utf16: u32) -> usize {
    let mut units = 0u32;
    for (i, ch) in text.chars().enumerate() {
        if units >= utf16 {
            return i;
        }
        units += ch.len_utf16() as u32;
    }
    text.chars().count()
}

fn char_to_utf16_col(text: &str, col: usize) -> u32 {
    text.chars().take(col).map(|c| c.len_utf16() as u32).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_lsp::SemanticToken;

    fn span(range: Range<usize>, c: u8) -> Span {
        Span { range, color: [c, 0, 0], bold: false, italic: false }
    }

    fn unused(start: (u32, u32), end: (u32, u32), severity: Severity) -> Diagnostic {
        Diagnostic {
            start_line: start.0,
            start_col: start.1,
            end_line: end.0,
            end_col: end.1,
            severity,
            message: "unused".into(),
            source: None,
            code: None,
            unnecessary: true,
        }
    }

    #[test]
    fn unnecessary_ranges_cover_each_of_their_lines_but_not_errors() {
        let diags = [unused((1, 2), (3, 1), Severity::Hint), unused((2, 0), (2, 1), Severity::Error)];
        // The leading tab expands to 4 columns, so UTF-16 column 2 is display byte 5.
        assert_eq!(faded_ranges(&diags, 1, "\tab", 4), [5..6]);
        assert_eq!(faded_ranges(&diags, 2, "abc", 4), [0..3]);
        assert_eq!(faded_ranges(&diags, 3, "abc", 4), [0..1]);
        assert!(faded_ranges(&diags, 0, "abc", 4).is_empty());
        assert!(!fades(&unused((0, 1), (0, 1), Severity::Warning)));
    }

    #[test]
    fn fading_splits_runs_at_the_range_edges() {
        let run = |len| TextRun { len, font: gpui::font("x"), color: gpui::white(), background_color: None, underline: None, strikethrough: None };
        let got: Vec<_> = fade_runs(vec![run(4), run(6)], &[2..7]).iter().map(|r| (r.len, r.color.a)).collect();
        assert_eq!(got, [(2, 1.0), (2, FADED_ALPHA), (3, FADED_ALPHA), (3, 1.0)]);
    }

    #[test]
    fn overlay_cuts_the_grammar_spans_under_a_token() {
        let base = [span(0..10, 1), span(12..15, 2)];
        let merged = overlay_spans(Some(&base), vec![span(3..5, 9), span(9..13, 8)]);
        let got: Vec<_> = merged.iter().map(|s| (s.range.clone(), s.color[0])).collect();
        assert_eq!(got, [(0..3, 1), (3..5, 9), (5..9, 1), (9..13, 8), (13..15, 2)]);
        // Without a grammar the tokens stand alone.
        assert_eq!(overlay_spans(None, vec![span(1..2, 5)]).len(), 1);
    }

    #[test]
    fn token_columns_are_utf16_and_untyped_or_overlapping_tokens_are_skipped() {
        // "a😀 fn": the emoji is 2 UTF-16 units and 4 bytes, so `fn` starts at unit 4 / byte 6.
        let text = "a\u{1F600} fn";
        assert_eq!((utf16_to_byte(text, 1), utf16_to_byte(text, 3), utf16_to_byte(text, 4), utf16_to_byte(text, 99)), (1, 5, 6, text.len()));
        let style = Some(TokenStyle { color: [7, 7, 7], bold: true, italic: false });
        let tokens = SemanticTokens {
            types: vec!["keyword".into(), "other".into()],
            modifiers: vec![],
            tokens: vec![
                SemanticToken { line: 0, start: 0, length: 1, token_type: 1, modifiers: 0 }, // type the theme does not style
                SemanticToken { line: 1, start: 4, length: 2, token_type: 0, modifiers: 0 },
                SemanticToken { line: 1, start: 5, length: 1, token_type: 0, modifiers: 0 }, // overlaps the previous one
            ],
        };
        let styles = [style, None];
        assert!(semantic_spans(&tokens, &styles, 0, text).is_empty());
        let spans = semantic_spans(&tokens, &styles, 1, text);
        assert_eq!(spans.len(), 1);
        assert_eq!((spans[0].range.clone(), spans[0].color, spans[0].bold), (6..8, [7, 7, 7], true));
    }
}
