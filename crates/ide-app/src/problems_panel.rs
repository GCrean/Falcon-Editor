//! Problems panel: language-server status, diagnostics across open files, and the server log.
use std::path::PathBuf;

use gpui::{div, prelude::*, px, ClickEvent, Context, Entity, EventEmitter, Window};
use ide_lsp::Severity;

use crate::lsp_hub::LspHub;
use crate::theme::{self, c};

pub enum ProblemsEvent {
    /// Open `path` at a 0-based line and UTF-16 column.
    Open { path: PathBuf, line: usize, col: usize },
    Restart,
}

impl EventEmitter<ProblemsEvent> for ProblemsPanel {}

pub struct ProblemsPanel {
    hub: Entity<LspHub>,
    _sub: gpui::Subscription,
}

const MAX_ROWS: usize = 500;

impl ProblemsPanel {
    pub fn new(hub: Entity<LspHub>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&hub, |_, _, cx| cx.notify());
        Self { hub, _sub: sub }
    }

    /// (errors, warnings) across all files, for the status bar.
    pub fn counts(hub: &LspHub) -> (usize, usize) {
        let all = hub.diagnostics.values().flatten().filter(|d| !d.is_fade_only());
        let errors = all.clone().filter(|d| d.severity == Severity::Error).count();
        let warnings = all.filter(|d| d.severity == Severity::Warning).count();
        (errors, warnings)
    }
}

impl Render for ProblemsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = self.hub.read(cx);
        let statuses = hub.statuses();
        let (errors, warnings) = Self::counts(hub);

        let mut rows: Vec<(PathBuf, ide_lsp::Diagnostic)> = hub
            .diagnostics
            .iter()
            .flat_map(|(p, ds)| ds.iter().filter(|d| !d.is_fade_only()).map(move |d| (p.clone(), d.clone())))
            .collect();
        rows.sort_by(|a, b| {
            let rank = |s: Severity| match s {
                Severity::Error => 0,
                Severity::Warning => 1,
                Severity::Info => 2,
                Severity::Hint => 3,
            };
            rank(a.1.severity).cmp(&rank(b.1.severity)).then(a.0.cmp(&b.0)).then(a.1.start_line.cmp(&b.1.start_line))
        });
        let truncated = rows.len() > MAX_ROWS;
        rows.truncate(MAX_ROWS);

        let list = rows.into_iter().enumerate().map(|(ix, (path, d))| {
            let (mark, color) = match d.severity {
                Severity::Error => ("\u{25CF}", 0xf14c4c),
                Severity::Warning => ("\u{25CF}", 0xcca700),
                Severity::Info => ("\u{25CF}", 0x3794ff),
                Severity::Hint => ("\u{25CF}", 0x888888),
            };
            let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let (line, col) = (d.start_line as usize, d.start_col as usize);
            let target = path.clone();
            div()
                .id(("problem", ix))
                .px_3()
                .py(px(2.))
                .flex()
                .flex_row()
                .gap_2()
                .text_size(px(12.))
                .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(ProblemsEvent::Open { path: target.clone(), line, col });
                }))
                .child(div().text_color(c(color)).child(mark))
                .child(div().flex_shrink_0().text_color(c(theme::TEXT_ACCENT())).child(format!("{file}:{}", d.start_line + 1)))
                .child(div().child(d.message.lines().next().unwrap_or("").to_string()))
                .children(d.source.map(|s| div().text_color(c(theme::TEXT_MUTED())).child(format!("({s})"))))
        });

        let status_rows = statuses.iter().map(|s| {
            div()
                .px_3()
                .text_size(px(12.))
                .text_color(c(if s.is_error { theme::ERROR() } else { theme::TEXT_MUTED() }))
                .child(format!("{}: {}", s.name, s.text))
        });

        let has_servers = !statuses.is_empty();

        div()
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
                    .px_3()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .bg(c(theme::BG_TAB_BAR()))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(c(theme::TEXT_MUTED()))
                            .child(format!("PROBLEMS    {errors} errors, {warnings} warnings")),
                    )
                    .child(
                        div()
                            .id("restart-lsp")
                            .px_2()
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .rounded(px(3.))
                            .text_size(px(12.))
                            .text_color(c(theme::TEXT_MUTED()))
                            .hover(|s| s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT())).cursor_pointer())
                            .child("Restart Servers")
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(ProblemsEvent::Restart))),
                    ),
            )
            .child(
                div()
                    .id("problems-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .py_1()
                    .children(status_rows)
                    .when(!has_servers, |d| {
                        d.child(
                            div()
                                .px_3()
                                .text_size(px(12.))
                                .text_color(c(theme::TEXT_MUTED()))
                                .child("No language server running. Add one under Settings > Language Servers (LSP), enable it, and open a matching file."),
                        )
                    })
                    .children(list)
                    .when(truncated, |d| {
                        d.child(div().px_3().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child(format!("Showing the first {MAX_ROWS} problems")))
                    }),
            )
    }
}
