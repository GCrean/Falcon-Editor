//! Find / replace across the files of the folder: query, replacement and file filter, the options,
//! and the list of matches grouped by file. The workspace runs the search and the replacements.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui::{div, prelude::*, px, uniform_list, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Window};
use ide_core::search::{FileHits, Hit, SearchOptions, SearchResults};

use crate::actions::RunSearch;
use crate::text_field::TextField;
use crate::theme::{self, c};
use crate::widgets::{icon_button, tip};
use crate::icons::Icon;

const ROW_HEIGHT: f32 = 22.;

pub enum SearchEvent {
    Run,
    /// Open the file and select the match.
    Open { path: PathBuf, line: usize, col: usize, len: usize },
    ReplaceAll,
    ReplaceInFile(PathBuf),
    /// Close the panel (its close button, or Escape).
    Close,
}

impl EventEmitter<SearchEvent> for SearchPanel {}

#[derive(Clone)]
enum Row {
    File(usize),
    Hit(usize, usize),
}

pub struct SearchPanel {
    query: Entity<TextField>,
    replace: Entity<TextField>,
    include: Entity<TextField>,
    pub opts: SearchOptions,
    /// Folder the paths in the results are shown relative to.
    pub root: PathBuf,
    results: Vec<FileHits>,
    rows: Vec<Row>,
    collapsed: HashSet<PathBuf>,
    status: SharedString,
    status_is_error: bool,
    pub busy: bool,
}

impl SearchPanel {
    pub fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        Self {
            query: cx.new(|cx| TextField::new("", "Search", cx)),
            replace: cx.new(|cx| TextField::new("", "Replace", cx)),
            include: cx.new(|cx| TextField::new("", "Files to include, e.g. *.rs, src", cx)),
            opts: SearchOptions::default(),
            root,
            results: Vec::new(),
            rows: Vec::new(),
            collapsed: HashSet::new(),
            status: "Type a query and press Enter".into(),
            status_is_error: false,
            busy: false,
        }
    }

    pub fn query(&self, cx: &gpui::App) -> String {
        self.query.read(cx).text().to_string()
    }

    pub fn replacement(&self, cx: &gpui::App) -> String {
        self.replace.read(cx).text().to_string()
    }

    pub fn include(&self, cx: &gpui::App) -> String {
        self.include.read(cx).text().to_string()
    }

    /// Paths of the files that have matches.
    pub fn result_paths(&self) -> Vec<PathBuf> {
        self.results.iter().map(|f| f.path.clone()).collect()
    }

    pub fn total_hits(&self) -> usize {
        self.results.iter().map(|f| f.hits.len()).sum()
    }

    pub fn set_query(&mut self, text: &str, cx: &mut Context<Self>) {
        self.query.update(cx, |f, cx| {
            f.set_text(text, cx);
            f.select_everything();
        });
    }

    pub fn focus_query(&self, window: &mut Window, cx: &gpui::App) {
        window.focus(&self.query.focus_handle(cx));
    }

    pub fn focus_replace(&self, window: &mut Window, cx: &gpui::App) {
        window.focus(&self.replace.focus_handle(cx));
    }

    pub fn set_status(&mut self, text: impl Into<SharedString>, is_error: bool, cx: &mut Context<Self>) {
        self.status = text.into();
        self.status_is_error = is_error;
        cx.notify();
    }

    pub fn set_results(&mut self, results: SearchResults, cx: &mut Context<Self>) {
        let hits = results.total_hits;
        let files = results.files.len();
        self.status = if hits == 0 {
            format!("No results in {} files", results.files_searched)
        } else {
            let more = if results.truncated { " (more not shown, refine the query)" } else { "" };
            format!("{hits} result{} in {files} file{}{more}", if hits == 1 { "" } else { "s" }, if files == 1 { "" } else { "s" })
        }
        .into();
        self.status_is_error = false;
        self.results = results.files;
        self.collapsed.retain(|p| self.results.iter().any(|f| &f.path == p));
        self.rebuild_rows();
        self.busy = false;
        cx.notify();
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        for (fi, file) in self.results.iter().enumerate() {
            self.rows.push(Row::File(fi));
            if !self.collapsed.contains(&file.path) {
                self.rows.extend((0..file.hits.len()).map(|hi| Row::Hit(fi, hi)));
            }
        }
    }

    fn rel(&self, path: &Path) -> String {
        path.strip_prefix(&self.root).unwrap_or(path).display().to_string()
    }

    fn toggle(id: &'static str, label: &'static str, hint: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .w(px(26.))
            .h(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .text_size(px(12.))
            .when(on, |d| d.bg(c(theme::ACCENT())).text_color(c(0xffffff)))
            .when(!on, |d| d.text_color(c(theme::TEXT_MUTED())).hover(|s| s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT()))))
            .cursor_pointer()
            .tooltip(tip(hint))
            .child(label)
    }

    fn button(id: &'static str, label: &'static str, primary: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .h(px(26.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .text_size(px(12.))
            .cursor_pointer()
            .when(primary, |d| d.bg(c(theme::ACCENT())).text_color(c(0xffffff)))
            .when(!primary, |d| d.border_1().border_color(c(theme::BORDER())).text_color(c(theme::TEXT())).hover(|s| s.bg(c(theme::BG_HOVER()))))
            .child(label)
    }

    fn hit_row(&self, fi: usize, hi: usize, hit: &Hit, path: PathBuf, cx: &mut Context<Self>) -> gpui::AnyElement {
        let chars: Vec<char> = hit.preview.chars().collect();
        let (s, e) = (hit.preview_range.start.min(chars.len()), hit.preview_range.end.min(chars.len()));
        let part = |r: std::ops::Range<usize>| chars[r].iter().collect::<String>();
        let (line, col, len) = (hit.line, hit.col, hit.len);
        div()
            .id(("search-hit", fi * 100_000 + hi))
            .w_full()
            .h(px(ROW_HEIGHT))
            .pl(px(28.))
            .pr(px(10.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .whitespace_nowrap()
            .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(SearchEvent::Open { path: path.clone(), line, col, len })))
            .child(div().w(px(44.)).flex_shrink_0().text_color(c(theme::TEXT_FAINT())).child(format!("{}", hit.line + 1)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .text_color(c(theme::TEXT_MUTED()))
                    .child(part(0..s))
                    .child(div().bg(gpui::rgba(0xe5c07b55)).text_color(c(theme::TEXT())).child(part(s..e)))
                    .child(part(e..chars.len())),
            )
            .into_any_element()
    }

    fn file_row(&self, fi: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let file = &self.results[fi];
        let path = file.path.clone();
        let collapsed = self.collapsed.contains(&path);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let rel = self.rel(&path);
        let dir = rel.strip_suffix(&name).unwrap_or("").trim_end_matches(['/', '\\']).to_string();
        let toggle_path = path.clone();
        let replace_path = path.clone();
        div()
            .id(("search-file", fi))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(10.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .text_size(px(12.))
            .bg(c(theme::BG_TAB_BAR()))
            .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !this.collapsed.remove(&toggle_path) {
                    this.collapsed.insert(toggle_path.clone());
                }
                this.rebuild_rows();
                cx.notify();
            }))
            .child(div().w(px(12.)).flex_shrink_0().text_color(c(theme::TEXT_FAINT())).child(if collapsed { "\u{25B8}" } else { "\u{25BE}" }))
            .child(div().flex_shrink_0().text_color(c(theme::TEXT())).child(name))
            .child(div().flex_1().min_w_0().truncate().text_color(c(theme::TEXT_FAINT())).child(dir))
            .child(div().flex_shrink_0().text_color(c(theme::TEXT_MUTED())).child(format!("{}", file.hits.len())))
            .child(
                div()
                    .id(("search-file-replace", fi))
                    .flex_shrink_0()
                    .px(px(6.))
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .rounded(px(3.))
                    .text_size(px(11.))
                    .text_color(c(theme::TEXT_MUTED()))
                    .hover(|s| s.bg(c(theme::BG_ACTIVE())).text_color(c(theme::TEXT())))
                    .tooltip(tip("Replace every match in this file"))
                    .child("Replace")
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(SearchEvent::ReplaceInFile(replace_path.clone()));
                    })),
            )
            .into_any_element()
    }
}

impl Focusable for SearchPanel {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.query.focus_handle(cx)
    }
}

impl Render for SearchPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let opts = self.opts;
        let busy = self.busy;
        let status_color = if self.status_is_error { theme::ERROR() } else { theme::TEXT_MUTED() };
        let have_results = !self.rows.is_empty();
        let list = if have_results {
            uniform_list(
                "search-results",
                self.rows.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|ix| this.rows.get(ix).cloned().map(|r| (ix, r)))
                        .map(|(_, row)| match row {
                            Row::File(fi) => this.file_row(fi, cx),
                            Row::Hit(fi, hi) => {
                                let file = &this.results[fi];
                                this.hit_row(fi, hi, &file.hits[hi], file.path.clone(), cx)
                            }
                        })
                        .collect()
                }),
            )
            .size_full()
            .into_any_element()
        } else {
            div().size_full().into_any_element()
        };
        div()
            .key_context("SearchPanel")
            .on_action(cx.listener(|_, _: &RunSearch, _, cx| cx.emit(SearchEvent::Run)))
            .on_key_down(cx.listener(|_, e: &gpui::KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    cx.emit(SearchEvent::Close);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(c(theme::BG()))
            .border_t_1()
            .border_color(c(theme::BORDER()))
            .child(
                div()
                    .h(px(28.))
                    .flex_shrink_0()
                    .px(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .bg(c(theme::BG_TAB_BAR()))
                    .child(div().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child("SEARCH IN FILES"))
                    .child(icon_button("search-close", Icon::Close, "Close (Esc)").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(SearchEvent::Close)))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(10.))
                    .py(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .bg(c(theme::BG_TAB_BAR()))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(div().flex_1().min_w_0().child(self.query.clone()))
                            .child(div().flex_1().min_w_0().child(self.replace.clone()))
                            .child(div().flex_1().min_w_0().child(self.include.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child(Self::toggle("search-case", "Aa", "Match case", opts.case_sensitive).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.opts.case_sensitive = !this.opts.case_sensitive;
                                cx.notify();
                            })))
                            .child(Self::toggle("search-word", "W", "Whole word", opts.whole_word).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.opts.whole_word = !this.opts.whole_word;
                                cx.notify();
                            })))
                            .child(Self::toggle("search-regex", ".*", "Regular expression ($1 in the replacement refers to groups)", opts.regex).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.opts.regex = !this.opts.regex;
                                cx.notify();
                            })))
                            .child(Self::button("search-run", if busy { "Searching..." } else { "Search" }, true).on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(SearchEvent::Run))))
                            .child(Self::button("search-replace-all", "Replace All", false).on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(SearchEvent::ReplaceAll))))
                            .child(div().flex_1().min_w_0().truncate().pl(px(8.)).text_size(px(11.5)).text_color(c(status_color)).child(self.status.clone())),
                    ),
            )
            .child(div().flex_1().min_h_0().child(list))
    }
}
