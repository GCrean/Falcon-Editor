//! Debug panel: call stack, variables and the debug console, one tab each. Stepping and starting are in
//! the Run menu (and on F5, F10, F11...).
use gpui::{div, prelude::*, px, ClickEvent, Context, Entity, SharedString, Window};
use ide_dap::SessionState;

use crate::debug_hub::{DebugHub, LineKind};
use crate::theme::{self, c};

#[derive(Clone, Copy, PartialEq, Eq)]
enum DebugTab {
    CallStack,
    Variables,
    Console,
}

impl DebugTab {
    const ALL: [DebugTab; 3] = [DebugTab::CallStack, DebugTab::Variables, DebugTab::Console];

    fn label(self) -> &'static str {
        match self {
            DebugTab::CallStack => "Call Stack",
            DebugTab::Variables => "Variables",
            DebugTab::Console => "Console",
        }
    }
}

pub struct DebugPanel {
    hub: Entity<DebugHub>,
    tab: DebugTab,
    _sub: gpui::Subscription,
}

impl DebugPanel {
    pub fn new(hub: Entity<DebugHub>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&hub, |_, _, cx| cx.notify());
        Self { hub, tab: DebugTab::CallStack, _sub: sub }
    }
}

impl Render for DebugPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = self.hub.read(cx);

        let state_text = match (&hub.state, hub.starting) {
            (_, true) => "Starting...".to_string(),
            (Some(SessionState::Stopped { reason, .. }), _) => format!("Paused ({reason})"),
            (Some(SessionState::Running), _) | (Some(SessionState::Configuring), _) | (Some(SessionState::Initializing), _) => "Running".to_string(),
            (Some(SessionState::Terminated), _) => "Ended".to_string(),
            (None, _) => "Not debugging".to_string(),
        };
        let (status_text, status_err) = hub.status.clone().unwrap_or_default();

        let frames = hub.frames.iter().enumerate().map(|(ix, f)| {
            let loc = f
                .path()
                .and_then(|p| p.file_name())
                .map(|n| format!("{}:{}", n.to_string_lossy(), f.line))
                .unwrap_or_default();
            div()
                .id(("frame", ix))
                .px_3()
                .py(px(2.))
                .flex()
                .flex_row()
                .justify_between()
                .gap_2()
                .text_size(px(12.))
                .when(ix == hub.selected_frame, |d| d.bg(c(theme::SELECTION())))
                .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.hub.update(cx, |h, cx| h.select_frame(ix, cx));
                }))
                .child(f.name.clone())
                .child(div().text_color(c(theme::TEXT_MUTED())).child(loc))
        });

        let vars = hub.vars.iter().enumerate().map(|(ix, row)| {
            let expandable = row.var.variables_reference > 0;
            let glyph = match (expandable, row.expanded) {
                (false, _) => "  ",
                (true, true) => "\u{25BE} ",
                (true, false) => "\u{25B8} ",
            };
            div()
                .id(("var", ix))
                .pl(px(12. + row.depth as f32 * 14.))
                .pr_2()
                .py(px(1.))
                .flex()
                .flex_row()
                .gap_2()
                .text_size(px(12.))
                .when(expandable, |d| d.hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.hub.update(cx, |h, cx| h.toggle_variable(ix, cx));
                }))
                .child(div().text_color(c(theme::TEXT_ACCENT())).child(format!("{glyph}{}", row.var.name)))
                .child(div().text_color(c(theme::TEXT())).child(row.var.value.clone()))
                .children(row.var.type_name.clone().map(|t| div().text_color(c(theme::TEXT_MUTED())).child(t)))
        });

        let console = hub.console.iter().map(|(kind, text)| {
            let color = match kind {
                LineKind::Info => theme::TEXT_ACCENT(),
                LineKind::Stdout => theme::TEXT(),
                LineKind::Stderr => theme::ERROR(),
                LineKind::Log => theme::TEXT_MUTED(),
            };
            div().px_3().text_size(px(12.)).text_color(c(color)).whitespace_nowrap().child(SharedString::from(text.clone()))
        });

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
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .bg(c(theme::BG_TAB_BAR()))
                    .children(DebugTab::ALL.into_iter().map(|tab| {
                        let selected = self.tab == tab;
                        div()
                            .id(tab.label())
                            .px_2()
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .rounded(px(3.))
                            .text_size(px(12.))
                            .text_color(c(if selected { theme::TEXT() } else { theme::TEXT_MUTED() }))
                            .when(selected, |d| d.bg(c(theme::BG_ACTIVE())))
                            .when(!selected, |d| d.hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer()))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.tab = tab;
                                cx.notify();
                            }))
                            .child(tab.label())
                    }))
                    .child(div().pl_3().text_size(px(12.)).text_color(c(theme::TEXT())).child(state_text))
                    .child(
                        div()
                            .pl_3()
                            .text_size(px(11.))
                            .text_color(c(if status_err { theme::ERROR() } else { theme::TEXT_MUTED() }))
                            .child(status_text),
                    ),
            )
            .child(match self.tab {
                DebugTab::CallStack => body("dbg-frames", div().children(frames)).into_any_element(),
                DebugTab::Variables => body("dbg-vars", div().children(vars)).into_any_element(),
                DebugTab::Console => body("dbg-console", div().children(console)).into_any_element(),
            })
    }
}

/// The scrolling area under the tab bar.
fn body(id: &'static str, content: impl IntoElement) -> impl IntoElement {
    div().id(id).flex_1().min_h_0().overflow_y_scroll().child(content)
}
