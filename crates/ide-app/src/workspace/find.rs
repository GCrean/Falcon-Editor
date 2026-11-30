//! Find and replace: the find bar over the active editor, and the Search panel that works across
//! the files of the folder.
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use ide_core::search::{self, Matcher};

use super::*;
use crate::find_bar::FindEvent;
use crate::search_panel::SearchEvent;

/// The matches of the find bar's query in one editor, kept until the text, query or options change.
pub(super) struct FindCache {
    editor: EntityId,
    version: u64,
    query: String,
    opts: search::SearchOptions,
    /// Character ranges.
    ranges: Vec<Range<usize>>,
}

/// A match the Search panel asked to show: selected once its file is open.
pub(super) struct PendingSelect {
    path: PathBuf,
    line: usize,
    col: usize,
    len: usize,
}

impl Workspace {
    // ---- the find bar ----

    pub(super) fn open_find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let seed = self.selection_seed(cx);
        let seeded = seed.is_some();
        self.find_visible = true;
        self.find_bar.update(cx, |bar, cx| {
            if replace {
                bar.show_replace = true;
            }
            let text = seed.unwrap_or_else(|| bar.query(cx));
            bar.set_query(&text, cx);
            cx.notify();
        });
        self.find_cache = None;
        self.refresh_find(true, cx);
        let bar = self.find_bar.clone();
        if replace && seeded {
            bar.read(cx).focus_replace(window, cx);
        } else {
            bar.read(cx).focus_find(window, cx);
        }
        cx.notify();
    }

    /// The selected text, when it is a sensible search term (one short line).
    fn selection_seed(&self, cx: &App) -> Option<String> {
        let text = self.active_editor()?.read(cx).buffer.selected_text()?;
        (!text.is_empty() && !text.contains('\n') && text.chars().count() <= 200).then_some(text)
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.find_visible {
            return;
        }
        self.find_visible = false;
        self.find_cache = None;
        for e in self.editors() {
            e.update(cx, |ed, cx| ed.clear_find(cx));
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    fn find_matcher(&self, cx: &App) -> Result<Matcher, String> {
        let bar = self.find_bar.read(cx);
        Matcher::new(&bar.query(cx), bar.opts)
    }

    /// Search the active editor again and show the matches. With `jump`, select the first match at or
    /// after the caret (incremental search while typing).
    pub(super) fn refresh_find(&mut self, jump: bool, cx: &mut Context<Self>) {
        if !self.find_visible {
            return;
        }
        let Some(editor) = self.active_editor() else {
            return self.find_bar.update(cx, |b, cx| b.set_status("", false, cx));
        };
        let (query, opts) = {
            let bar = self.find_bar.read(cx);
            (bar.query(cx), bar.opts)
        };
        if query.is_empty() {
            editor.update(cx, |ed, cx| ed.clear_find(cx));
            self.find_cache = None;
            return self.find_bar.update(cx, |b, cx| b.set_status("", false, cx));
        }
        let matcher = match Matcher::new(&query, opts) {
            Ok(m) => m,
            Err(e) => {
                editor.update(cx, |ed, cx| ed.clear_find(cx));
                self.find_cache = None;
                return self.find_bar.update(cx, |b, cx| b.set_status(e, true, cx));
            }
        };
        let (version, selection) = {
            let ed = editor.read(cx);
            (ed.buffer.version(), ed.buffer.selection().range())
        };
        let fresh = self.find_cache.as_ref().is_some_and(|c| c.editor == editor.entity_id() && c.version == version && c.query == query && c.opts == opts);
        if !fresh {
            let text = editor.read(cx).buffer.text();
            let bytes = matcher.find_all(&text);
            self.find_cache = Some(FindCache { editor: editor.entity_id(), version, query, opts, ranges: search::byte_ranges_to_chars(&text, &bytes) });
        }
        let ranges = self.find_cache.as_ref().map(|c| c.ranges.clone()).unwrap_or_default();
        let mut current = ranges.iter().position(|r| *r == selection);
        if current.is_none() && jump && !ranges.is_empty() {
            let ix = ranges.iter().position(|r| r.start >= selection.start).unwrap_or(0);
            editor.update(cx, |ed, cx| ed.select_range(ranges[ix].clone(), cx));
            current = Some(ix);
        }
        let status = match (ranges.len(), current) {
            (0, _) => "No results".to_string(),
            (n, Some(i)) => format!("{} of {n}", i + 1),
            (1, None) => "1 result".to_string(),
            (n, None) => format!("{n} results"),
        };
        let none = ranges.is_empty();
        editor.update(cx, |ed, cx| ed.set_find(ranges, current, cx));
        self.find_bar.update(cx, |b, cx| b.set_status(status, none, cx));
    }

    pub(super) fn find_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.find_visible {
            return self.open_find(false, window, cx);
        }
        self.refresh_find(false, cx);
        let (Some(editor), Some(cache)) = (self.active_editor(), self.find_cache.as_ref()) else { return };
        if cache.ranges.is_empty() {
            return;
        }
        let sel = editor.read(cx).buffer.selection().range();
        let ix = if forward {
            cache.ranges.iter().position(|r| r.start >= sel.end).unwrap_or(0)
        } else {
            cache.ranges.iter().rposition(|r| r.end <= sel.start).unwrap_or(cache.ranges.len() - 1)
        };
        let target = cache.ranges[ix].clone();
        editor.update(cx, |ed, cx| ed.select_range(target, cx));
        self.refresh_find(false, cx); // "n of m" for the new match
        cx.notify(); // the status bar shows the caret position
    }

    fn replace_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(editor), Ok(matcher)) = (self.active_editor(), self.find_matcher(cx)) else { return };
        let replacement = self.find_bar.read(cx).replacement(cx);
        let (text, sel) = {
            let ed = editor.read(cx);
            (ed.buffer.text(), ed.buffer.selection().range())
        };
        let bytes = matcher.find_all(&text);
        let chars = search::byte_ranges_to_chars(&text, &bytes);
        if let Some(i) = chars.iter().position(|r| *r == sel) {
            let new_text = matcher.replacement_for(&text, &bytes[i], &replacement);
            editor.update(cx, |ed, cx| ed.replace_ranges(vec![(sel, new_text)], cx));
        }
        self.find_step(true, window, cx);
    }

    fn replace_all_current(&mut self, cx: &mut Context<Self>) {
        let (Some(editor), Ok(matcher)) = (self.active_editor(), self.find_matcher(cx)) else { return };
        let replacement = self.find_bar.read(cx).replacement(cx);
        let n = Self::replace_in_editor(&editor, &matcher, &replacement, cx);
        self.find_bar.update(cx, |b, cx| b.set_status(if n == 0 { "No results".to_string() } else { format!("Replaced {n}") }, false, cx));
    }

    /// Replace every match in an open editor as one undoable edit; returns how many.
    fn replace_in_editor(editor: &Entity<EditorView>, matcher: &Matcher, replacement: &str, cx: &mut Context<Self>) -> usize {
        let text = editor.read(cx).buffer.text();
        let bytes = matcher.find_all(&text);
        if bytes.is_empty() {
            return 0;
        }
        let chars = search::byte_ranges_to_chars(&text, &bytes);
        let edits: Vec<(Range<usize>, String)> = bytes.iter().zip(chars).map(|(b, c)| (c, matcher.replacement_for(&text, b, replacement))).collect();
        let n = edits.len();
        editor.update(cx, |ed, cx| ed.replace_ranges(edits, cx));
        n
    }

    pub(super) fn on_find_event(&mut self, ev: &FindEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            FindEvent::Changed => {
                self.find_cache = None;
                self.refresh_find(true, cx);
            }
            FindEvent::Next => self.find_step(true, window, cx),
            FindEvent::Previous => self.find_step(false, window, cx),
            FindEvent::Replace => self.replace_current(window, cx),
            FindEvent::ReplaceAll => self.replace_all_current(cx),
            FindEvent::Close => self.close_find(window, cx),
            FindEvent::InFiles => {
                let query = self.find_bar.read(cx).query(cx);
                let opts = self.find_bar.read(cx).opts;
                self.search.update(cx, |p, cx| {
                    p.opts = opts;
                    cx.notify();
                });
                self.open_search(Some(query), false, window, cx);
            }
        }
    }

    // ---- search in files ----

    /// Show the Search panel and focus it. `seed` fills the query; `replace` focuses the replacement.
    pub(super) fn open_search(&mut self, seed: Option<String>, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let seed = seed.or_else(|| self.selection_seed(cx));
        let root = self.tree.root().to_path_buf();
        self.search.update(cx, |p, cx| {
            p.root = root;
            if let Some(q) = seed.filter(|q| !q.is_empty()) {
                p.set_query(&q, cx);
            }
        });
        self.panel = BottomPanel::Search;
        self.output_visible = true;
        let panel = self.search.clone();
        if replace {
            panel.read(cx).focus_replace(window, cx);
        } else {
            panel.read(cx).focus_query(window, cx);
        }
        cx.notify();
    }

    fn run_search(&mut self, cx: &mut Context<Self>) {
        let (query, opts, include) = {
            let p = self.search.read(cx);
            (p.query(cx), p.opts, p.include(cx))
        };
        let matcher = match Matcher::new(&query, opts) {
            Ok(m) => m,
            Err(e) => return self.search.update(cx, |p, cx| p.set_status(e, true, cx)),
        };
        let root = self.tree.root().to_path_buf();
        self.search_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.search_cancel = cancel.clone();
        // Files open in the editor are searched as they are in the editor, not as they are on disk.
        let open: HashMap<PathBuf, String> = self
            .editors()
            .iter()
            .filter_map(|e| {
                let ed = e.read(cx);
                ed.buffer.path().filter(|p| p.starts_with(&root)).map(|p| (p.to_path_buf(), ed.buffer.text()))
            })
            .collect();
        self.search.update(cx, |p, cx| {
            p.root = root.clone();
            p.busy = true;
            p.set_status("Searching...", false, cx);
        });
        let job = {
            let cancel = cancel.clone();
            cx.background_executor().spawn(async move { search::search_dir(&root, &matcher, &include, &open, &cancel) })
        };
        cx.spawn(async move |this, cx| {
            let results = job.await;
            this.update(cx, |this, cx| {
                if results.cancelled || cancel.load(Ordering::Relaxed) {
                    return; // a newer search took over
                }
                this.search.update(cx, |p, cx| p.set_results(results, cx));
            })
            .ok();
        })
        .detach();
    }

    fn open_search_hit(&mut self, path: PathBuf, line: usize, col: usize, len: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_select = Some(PendingSelect { path: path.clone(), line, col, len });
        self.open_path_at(path, Some((line, 0)), window, cx);
    }

    /// Called once `path` is open and the caret is on its line: select the match the panel asked for.
    pub(super) fn apply_pending_select(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(p) = self.pending_select.take_if(|p| p.path == path) else { return };
        if let Some(Tab::Editor(e)) = self.find_open(path, cx).and_then(|ix| self.tabs.get(ix)) {
            e.update(cx, |ed, cx| {
                let line = p.line.min(ed.buffer.line_count().saturating_sub(1));
                let start = ed.buffer.line_col_to_char(line, p.col);
                ed.select_range(start..start + p.len, cx);
            });
        }
    }

    /// Replace in every file of the results, or only in `only`. Asks first when it touches many files.
    fn replace_in_files(&mut self, only: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let (query, opts, replacement) = {
            let p = self.search.read(cx);
            (p.query(cx), p.opts, p.replacement(cx))
        };
        let matcher = match Matcher::new(&query, opts) {
            Ok(m) => m,
            Err(e) => return self.search.update(cx, |p, cx| p.set_status(e, true, cx)),
        };
        let paths: Vec<PathBuf> = match only {
            Some(p) => vec![p],
            None => self.search.read(cx).result_paths(),
        };
        if paths.is_empty() {
            return self.search.update(cx, |p, cx| p.set_status("Search first, then replace", true, cx));
        }
        let hits = self.search.read(cx).total_hits();
        let many = paths.len() > 1;
        let message = if many { format!("Replace {hits} matches in {} files?", paths.len()) } else { "Replace the matches in this file?".to_string() };
        let detail = if replacement.is_empty() { "The matches will be deleted." } else { "Files that are open change in the editor and can be undone; the others are written to disk right away." };
        let rx = window.prompt(PromptLevel::Warning, &message, Some(detail), &["Replace", "Cancel"], cx);
        cx.spawn(async move |this, cx| {
            if !matches!(rx.await, Ok(0)) {
                return;
            }
            this.update(cx, |this, cx| this.do_replace_in_files(paths, matcher, replacement, cx)).ok();
        })
        .detach();
    }

    fn do_replace_in_files(&mut self, paths: Vec<PathBuf>, matcher: Matcher, replacement: String, cx: &mut Context<Self>) {
        let mut replaced = 0usize;
        let mut files = 0usize;
        let mut on_disk = Vec::new();
        for path in paths {
            match self.find_open(&path, cx).and_then(|ix| self.tabs.get(ix)) {
                Some(Tab::Editor(e)) => {
                    let e = e.clone();
                    let n = Self::replace_in_editor(&e, &matcher, &replacement, cx);
                    if n > 0 {
                        replaced += n;
                        files += 1;
                    }
                }
                _ => on_disk.push(path),
            }
        }
        let job = {
            let matcher = matcher.clone();
            cx.background_executor().spawn(async move {
                let mut done = (0usize, 0usize, Vec::new());
                for p in on_disk {
                    match search::replace_in_file(&p, &matcher, &replacement) {
                        Ok(0) => {}
                        Ok(n) => {
                            done.0 += n;
                            done.1 += 1;
                        }
                        Err(e) => done.2.push(e),
                    }
                }
                done
            })
        };
        cx.spawn(async move |this, cx| {
            let (n, f, errors) = job.await;
            this.update(cx, |this, cx| {
                let (replaced, files) = (replaced + n, files + f);
                let mut text = format!("Replaced {replaced} match{} in {files} file{}", if replaced == 1 { "" } else { "es" }, if files == 1 { "" } else { "s" });
                if let Some(first) = errors.first() {
                    text.push_str(&format!("; {} failed: {first}", errors.len()));
                }
                let failed = !errors.is_empty();
                this.set_status(text.clone(), failed, cx);
                this.refresh_tree();
                this.run_search(cx);
                this.search.update(cx, |p, cx| p.set_status(text, failed, cx));
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn on_search_event(&mut self, ev: &SearchEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            SearchEvent::Run => self.run_search(cx),
            SearchEvent::Open { path, line, col, len } => self.open_search_hit(path.clone(), *line, *col, *len, window, cx),
            SearchEvent::ReplaceAll => self.replace_in_files(None, window, cx),
            SearchEvent::ReplaceInFile(p) => self.replace_in_files(Some(p.clone()), window, cx),
            SearchEvent::Close => {
                self.output_visible = false;
                self.focus_active(window, cx);
                cx.notify();
            }
        }
    }
}
