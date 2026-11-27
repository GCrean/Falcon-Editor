//! Debug panel: execution controls, call stack, variables and the debug console.
use gpui::{div, prelude::*, px, ClickEvent, Context, Entity, EventEmitter, SharedString, Window};
use ide_dap::SessionState;

use crate::debug_hub::{DebugHub, LineKind};
use crate::theme::{self, c};

pub enum DebugPanelEvent {
    /// Start debugging the active file (needs workspace context: file, root, save-first).
    Start,
}

impl EventEmitter<DebugPanelEvent> for DebugPanel {}

pub struct DebugPanel {
    hub: Entity<DebugHub>,
    _sub: gpui::Subscription,
}

impl DebugPanel {
    pub fn new(hub: Entity<DebugHub>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&hub, |_, _, cx| cx.notify());
        Self { hub, _sub: sub }
    }

    fn tool(id: &'static str, label: &'static str, enabled: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .px_2()
            .h(px(22.))
            .flex()
            .items_center()
            .rounded(px(3.))
            .text_size(px(12.))
            .text_color(c(if enabled { theme::TEXT() } else { theme::TEXT_MUTED() }))
            .when(enabled, |d| d.hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer()))
            .child(label)
    }

    fn column(title: &'static str, body: impl IntoElement, id: &'static str) -> impl IntoElement {
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(c(theme::BORDER()))
            .child(div().px_3().py(px(3.)).text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child(title))
            .child(div().id(id).flex_1().min_h_0().overflow_y_scroll().child(body))
    }
}

impl Render for DebugPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = self.hub.read(cx);
        let active = hub.is_active();
        let stopped = hub.is_stopped();
        let running = active && !stopped && hub.state.is_some();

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

        let first_label = if stopped { "Continue" } else { "Start" };
        let can_first = stopped || !active;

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
                    .child(div().px_2().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child("DEBUG"))
                    .child(Self::tool("dbg-start", first_label, can_first).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if stopped {
                            this.hub.update(cx, |h, cx| h.resume(cx));
                        } else if !active {
                            cx.emit(DebugPanelEvent::Start);
                        }
                    })))
                    .child(Self::tool("dbg-pause", "Pause", running).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.hub.update(cx, |h, cx| h.pause(cx)))))
                    .child(Self::tool("dbg-over", "Step Over", stopped).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.hub.update(cx, |h, cx| h.step_over(cx)))))
                    .child(Self::tool("dbg-in", "Step In", stopped).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.hub.update(cx, |h, cx| h.step_in(cx)))))
                    .child(Self::tool("dbg-out", "Step Out", stopped).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.hub.update(cx, |h, cx| h.step_out(cx)))))
                    .child(Self::tool("dbg-stop", "Stop", active).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.hub.update(cx, |h, cx| h.stop(cx)))))
                    .child(div().pl_3().text_size(px(12.)).child(state_text))
                    .child(
                        div()
                            .pl_3()
                            .text_size(px(11.))
                            .text_color(c(if status_err { theme::ERROR() } else { theme::TEXT_MUTED() }))
                            .child(status_text),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(Self::column("CALL STACK", div().children(frames), "dbg-frames"))
                    .child(Self::column("VARIABLES", div().children(vars), "dbg-vars"))
                    .child(Self::column("CONSOLE", div().children(console), "dbg-console")),
            )
    }
}
