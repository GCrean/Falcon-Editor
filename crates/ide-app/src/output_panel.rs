//! Dockable output / console panel for external processes started from file-type actions.
use gpui::{
    div, prelude::*, px, uniform_list, ClickEvent, Context, EventEmitter, SharedString,
    UniformListScrollHandle, Window,
};
use gpui::ScrollStrategy;
use ide_actions::{RunEvent, RunHandle, RunSpec, Stream};

use crate::settings_store::SettingsStore;
use crate::theme::{self, c};

/// Oldest lines are dropped beyond this, so chatty processes cannot exhaust memory.
const MAX_LINES: usize = 20_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dock {
    Bottom,
    Right,
}

pub enum OutputEvent {
    ToggleDock,
    Close,
    /// A tracked process ended; `tail` is its last output (for feeding back to the agent).
    Finished { id: u64, code: Option<i32>, tail: String },
}

impl EventEmitter<OutputEvent> for OutputPanel {}

#[derive(Clone, PartialEq, Eq, Debug)]
enum RunState {
    Running,
    Exited(Option<i32>),
    Failed,
    Detached,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Command,
    Stdout,
    Stderr,
    Status,
}

struct Run {
    id: u64,
    title: SharedString,
    lines: Vec<(Kind, SharedString)>,
    state: RunState,
    handle: Option<RunHandle>,
}

pub struct OutputPanel {
    runs: Vec<Run>,
    selected: usize,
    next_id: u64,
    scroll: UniformListScrollHandle,
    pub dock: Dock,
}

impl OutputPanel {
    pub fn new() -> Self {
        Self { runs: Vec::new(), selected: 0, next_id: 1, scroll: UniformListScrollHandle::new(), dock: Dock::Bottom }
    }

    pub fn running_count(&self) -> usize {
        self.runs.iter().filter(|r| r.state == RunState::Running).count()
    }

    /// Start `spec` and stream its events into a new run tab.
    pub fn start(&mut self, title: String, spec: RunSpec, rt: tokio::runtime::Handle, cx: &mut Context<Self>) -> u64 {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = ide_actions::spawn(&rt, spec.clone(), tx);
        let id = self.next_id;
        self.next_id += 1;
        self.runs.push(Run {
            id,
            title: title.into(),
            lines: vec![
                (Kind::Command, format!("$ {}", spec.display()).into()),
                (Kind::Status, format!("  in {}", spec.cwd.display()).into()),
            ],
            state: RunState::Running,
            handle: Some(handle),
        });
        self.selected = self.runs.len() - 1;
        self.scroll_to_end();
        cx.notify();

        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
                if this.update(cx, |this, cx| this.apply(id, event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        id
    }

    fn apply(&mut self, id: u64, event: RunEvent, cx: &mut Context<Self>) {
        let Some(ix) = self.runs.iter().position(|r| r.id == id) else { return };
        let run = &mut self.runs[ix];
        let mut finished: Option<Option<i32>> = None;
        match event {
            RunEvent::Started { pid } => {
                if let Some(pid) = pid {
                    run.lines.push((Kind::Status, format!("  pid {pid}").into()));
                }
            }
            RunEvent::Output { stream, line } => {
                let kind = if stream == Stream::Stderr { Kind::Stderr } else { Kind::Stdout };
                run.lines.push((kind, line.into()));
                if run.lines.len() > MAX_LINES {
                    run.lines.drain(..run.lines.len() - MAX_LINES);
                }
            }
            RunEvent::Detached => {
                run.state = RunState::Detached;
                run.handle = None;
                run.lines.push((Kind::Status, "Started detached (output is not captured).".into()));
            }
            RunEvent::Exited { code } => {
                run.state = RunState::Exited(code);
                finished = Some(code);
                run.handle = None;
                let msg = match code {
                    Some(0) => "Process exited with code 0".to_string(),
                    Some(c) => format!("Process exited with code {c}"),
                    None => "Process was terminated".to_string(),
                };
                run.lines.push((Kind::Status, msg.into()));
            }
            RunEvent::Failed(msg) => {
                run.state = RunState::Failed;
                finished = Some(None);
                run.handle = None;
                run.lines.push((Kind::Stderr, msg.into()));
            }
        }
        if let Some(code) = finished {
            let tail: Vec<&str> = self.runs[ix]
                .lines
                .iter()
                .filter(|(k, _)| matches!(k, Kind::Stdout | Kind::Stderr))
                .map(|(_, t)| t.as_ref())
                .collect();
            let start = tail.len().saturating_sub(60);
            let mut tail = tail[start..].join("\n");
            if tail.chars().count() > 4000 {
                tail = tail.chars().rev().take(4000).collect::<Vec<_>>().into_iter().rev().collect();
            }
            cx.emit(OutputEvent::Finished { id, code, tail });
        }
        if ix == self.selected {
            self.scroll_to_end();
        }
        cx.notify();
    }

    fn scroll_to_end(&self) {
        if let Some(run) = self.runs.get(self.selected) {
            if !run.lines.is_empty() {
                self.scroll.scroll_to_item(run.lines.len() - 1, ScrollStrategy::Bottom);
            }
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.runs.get_mut(self.selected).and_then(|r| r.handle.as_mut()) {
            handle.kill();
            cx.notify();
        }
    }

    /// Remove finished runs (running ones stay).
    fn clear(&mut self, cx: &mut Context<Self>) {
        let selected_id = self.runs.get(self.selected).map(|r| r.id);
        self.runs.retain(|r| r.state == RunState::Running);
        self.selected = selected_id
            .and_then(|id| self.runs.iter().position(|r| r.id == id))
            .unwrap_or(self.runs.len().saturating_sub(1));
        cx.notify();
    }

    fn button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .px_2()
            .h(px(22.))
            .flex()
            .items_center()
            .rounded(px(3.))
            .text_size(px(12.))
            .text_color(c(theme::TEXT_MUTED()))
            .hover(|s| s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT())).cursor_pointer())
            .child(label)
    }
}

impl Render for OutputPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font_family: SharedString = SettingsStore::get(cx).editor.font_family.clone().into();
        let selected = self.selected;
        let tabs = self.runs.iter().enumerate().map(|(ix, run)| {
            let (mark, color) = match &run.state {
                RunState::Running => ("\u{25B6}", theme::TEXT_ACCENT()),
                RunState::Exited(Some(0)) | RunState::Detached => ("\u{2713}", 0x89d185),
                RunState::Exited(_) | RunState::Failed => ("\u{2717}", theme::ERROR()),
            };
            div()
                .id(("run-tab", ix))
                .px_2()
                .h_full()
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(12.))
                .when(ix == selected, |d| d.bg(c(theme::BG())).text_color(c(theme::TEXT())))
                .when(ix != selected, |d| d.text_color(c(theme::TEXT_MUTED())))
                .hover(|s| s.cursor_pointer())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.selected = ix;
                    this.scroll_to_end();
                    cx.notify();
                }))
                .child(div().text_color(c(color)).child(mark))
                .child(run.title.clone())
        });

        let line_count = self.runs.get(selected).map(|r| r.lines.len()).unwrap_or(0);
        let body = if self.runs.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(c(theme::TEXT_MUTED()))
                .child("Output from file-type actions appears here")
                .into_any_element()
        } else {
            uniform_list(
                "output-lines",
                line_count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, _| {
                    let Some(run) = this.runs.get(this.selected) else { return Vec::new() };
                    range
                        .filter_map(|ix| run.lines.get(ix).map(|l| (ix, l.clone())))
                        .map(|(ix, (kind, text))| {
                            let color = match kind {
                                Kind::Command => theme::TEXT_ACCENT(),
                                Kind::Stdout => theme::TEXT(),
                                Kind::Stderr => theme::ERROR(),
                                Kind::Status => theme::TEXT_MUTED(),
                            };
                            div().id(ix).px_3().whitespace_nowrap().text_color(c(color)).child(text)
                        })
                        .collect()
                }),
            )
            .track_scroll(self.scroll.clone())
            .flex_1()
            .into_any_element()
        };

        let dock_label = if self.dock == Dock::Bottom { "Dock Right" } else { "Dock Bottom" };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(theme::BG()))
            .border_t_1()
            .border_l_1()
            .border_color(c(theme::BORDER()))
            .child(
                div()
                    .h(px(28.))
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .bg(c(theme::BG_TAB_BAR()))
                    .child(div().px_3().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child("OUTPUT"))
                    .child(div().id("run-tabs").flex_1().min_w_0().h_full().flex().flex_row().overflow_x_scroll().children(tabs))
                    .child(Self::button("output-stop", "Stop").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.stop(cx))))
                    .child(Self::button("output-clear", "Clear").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.clear(cx))))
                    .child(Self::button("output-dock", dock_label).on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(OutputEvent::ToggleDock))))
                    .child(Self::button("output-close", "\u{00D7}").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(OutputEvent::Close)))),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .font_family(font_family)
                    .text_size(px(12.))
                    .child(body),
            )
    }
}
