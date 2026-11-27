//! Command palette overlay: built-in commands plus the active file type's actions.
use gpui::{
    div, prelude::*, px, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    ScrollHandle, Window,
};
use ide_actions::ActionDef;
use ide_lsp::Location;

use crate::actions::{Cancel, Confirm, Down, Up};
use crate::text_field::{TextField, TextFieldEvent};
use crate::icons::{icon, Icon};
use crate::theme::{self, c};
use crate::widgets::{kbd, shortcut_chips};

/// Source-control commands (only offered inside a git repository).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GitCmd {
    Commit,
    StageAll,
    UnstageAll,
    Pull,
    Push,
    Fetch,
    SwitchBranch,
    NewBranch,
    DiffCurrent,
    Refresh,
}

#[derive(Clone)]
pub enum Command {
    Git(GitCmd),
    GitCheckout(String),
    NewFile,
    OpenFile,
    OpenFolder,
    Save,
    SaveAs,
    CloseTab,
    OpenSettings,
    ToggleOutput,
    ZoomIn,
    ZoomOut,
    Run(ActionDef),
    Goto(Location),
    RestartLsp,
    ShowBuild,
    CompileAll,
    RestartBsp,
    TogglePreview,
    RestartPsp,
    GotoDefinition,
    ShowHover,
    TriggerCompletion,
    DebugStart,
    DebugStop,
    ToggleBreakpoint,
    ShowProblems,
    ShowDebug,
    ShowOutput,
    ToggleAgent,
    AskAgent,
}

#[derive(Clone)]
pub struct Entry {
    pub label: String,
    pub detail: String,
    pub command: Command,
}

pub enum PaletteEvent {
    Run(Command),
    Dismiss,
}

impl EventEmitter<PaletteEvent> for CommandPalette {}

pub struct CommandPalette {
    entries: Vec<Entry>,
    query: Entity<TextField>,
    filtered: Vec<usize>,
    selected: usize,
    list_scroll: ScrollHandle,
    _sub: gpui::Subscription,
}

const MAX_SHOWN: usize = 60;

impl CommandPalette {
    pub fn new(entries: Vec<Entry>, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| TextField::new("", "Type a command or search...", cx).plain());
        let sub = cx.subscribe(&query, |this, _, ev: &TextFieldEvent, cx| {
            let TextFieldEvent::Changed(text) = ev;
            this.refilter(text);
            cx.notify();
        });
        let mut this = Self {
            entries,
            query,
            filtered: Vec::new(),
            selected: 0,
            list_scroll: ScrollHandle::new(),
            _sub: sub,
        };
        this.refilter("");
        this
    }

    pub fn focus(&self, window: &mut Window, cx: &gpui::App) {
        window.focus(&self.query.focus_handle(cx));
    }

    fn refilter(&mut self, query: &str) {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        self.filtered = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let hay = format!("{} {}", e.label, e.detail).to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .map(|(i, _)| i)
            .take(MAX_SHOWN)
            .collect();
        self.selected = 0;
    }

    fn select(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.filtered.is_empty() {
            return;
        }
        let n = self.filtered.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(n) as usize;
        self.list_scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn run(&mut self, filtered_ix: usize, cx: &mut Context<Self>) {
        if let Some(entry) = self.filtered.get(filtered_ix).and_then(|&i| self.entries.get(i)) {
            cx.emit(PaletteEvent::Run(entry.command.clone()));
        }
    }
}

impl Focusable for CommandPalette {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.query.focus_handle(cx)
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.filtered.iter().enumerate().map(|(row, &ix)| {
            let entry = &self.entries[ix];
            let selected = row == self.selected;
            // "Ctrl+Shift+P" renders as key chips; "Rust / Build  Ctrl+B" stays descriptive text.
            let looks_like_shortcut = !entry.detail.is_empty() && !entry.detail.contains('/') && !entry.detail.contains(' ');
            div()
                .id(("palette-row", row))
                .relative()
                .h(px(34.))
                .mx(px(6.))
                .px(px(12.))
                .rounded(px(8.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_4()
                .text_size(px(13.))
                .when(selected, |d| {
                    d.bg(c(theme::BG_ACTIVE()))
                        .child(div().absolute().left_0().top(px(8.)).bottom(px(8.)).w(px(2.)).rounded(px(2.)).bg(c(theme::ACCENT())))
                })
                .hover(move |s| if selected { s.cursor_pointer() } else { s.bg(c(theme::BG_HOVER())).cursor_pointer() })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.run(row, cx)))
                .child(div().min_w_0().truncate().text_color(c(theme::TEXT())).child(entry.label.clone()))
                .child(if looks_like_shortcut {
                    shortcut_chips(&entry.detail).into_any_element()
                } else {
                    div().flex_shrink_0().text_size(px(11.5)).text_color(c(theme::TEXT_FAINT())).child(entry.detail.clone()).into_any_element()
                })
        });

        div()
            .key_context("Palette")
            .w(px(640.))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(c(theme::BG_OVERLAY()))
            .border_1()
            .border_color(c(theme::BORDER_STRONG()))
            .shadow_lg()
            .overflow_hidden()
            .on_action(cx.listener(|this, _: &Up, _, cx| this.select(-1, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.select(1, cx)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.run(this.selected, cx)))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(PaletteEvent::Dismiss)))
            .child(
                div()
                    .h(px(48.))
                    .px(px(16.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .border_b_1()
                    .border_color(c(theme::BORDER()))
                    .child(icon(Icon::Search).text_color(c(theme::TEXT_MUTED())))
                    .child(div().flex_1().child(self.query.clone())),
            )
            .child(
                div()
                    .id("palette-list")
                    .max_h(px(360.))
                    .py(px(6.))
                    .overflow_y_scroll()
                    .track_scroll(&self.list_scroll)
                    .children(rows)
                    .when(self.filtered.is_empty(), |d| {
                        d.child(div().p(px(16.)).text_size(px(12.5)).text_color(c(theme::TEXT_MUTED())).child("No matching commands"))
                    }),
            )
            .child(
                div()
                    .h(px(30.))
                    .px(px(16.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(14.))
                    .border_t_1()
                    .border_color(c(theme::BORDER()))
                    .text_size(px(11.))
                    .text_color(c(theme::TEXT_FAINT()))
                    .child(div().flex().gap(px(5.)).items_center().child(kbd("Up")).child(kbd("Down")).child("navigate"))
                    .child(div().flex().gap(px(5.)).items_center().child(kbd("Enter")).child("run"))
                    .child(div().flex().gap(px(5.)).items_center().child(kbd("Esc")).child("close")),
            )
    }
}
