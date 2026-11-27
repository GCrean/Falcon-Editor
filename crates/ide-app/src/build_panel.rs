//! The Build panel: the build servers (BSP), their build targets with compile / test / run buttons,
//! the running tasks and the build log.
use gpui::{div, prelude::*, px, uniform_list, ClickEvent, Context, Entity, EventEmitter, SharedString, UniformListScrollHandle, Window};
use ide_bsp::LogLevel;

use crate::bsp_hub::{BspHub, Operation};
use crate::icons::Icon;
use crate::theme::{self, c};
use crate::widgets::{icon_button, status_dot};

pub enum BuildEvent {
    Close,
}

impl EventEmitter<BuildEvent> for BuildPanel {}

pub struct BuildPanel {
    hub: Entity<BspHub>,
    scroll: UniformListScrollHandle,
    _sub: gpui::Subscription,
}

impl BuildPanel {
    pub fn new(hub: Entity<BspHub>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&hub, |_, _, cx| cx.notify());
        Self { hub, scroll: UniformListScrollHandle::new(), _sub: sub }
    }

    fn pill(id: impl Into<gpui::ElementId>, label: &'static str, enabled: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .h(px(20.))
            .px(px(7.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .text_size(px(11.))
            .border_1()
            .border_color(c(theme::BORDER()))
            .text_color(c(if enabled { theme::TEXT() } else { theme::TEXT_FAINT() }))
            .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(c(theme::BG_HOVER()))))
            .child(label)
    }
}

impl Render for BuildPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = self.hub.read(cx);
        let views = hub.views();
        let tasks = hub.tasks.clone();
        let log_len = hub.log.len();
        let (errors, warnings) = hub.counts();

        let mut left = div().id("build-servers").w(px(380.)).flex_shrink_0().h_full().overflow_y_scroll().border_r_1().border_color(c(theme::BORDER())).py(px(4.));
        if views.is_empty() {
            left = left.child(
                div()
                    .px_3()
                    .py_2()
                    .text_size(px(12.))
                    .text_color(c(theme::TEXT_MUTED()))
                    .child("No build server is running. Add a [bsp] table to an action file (Settings > Build Servers), or let your build tool write a connection file into the .bsp folder of the project."),
            );
        }
        for (si, view) in views.into_iter().enumerate() {
            let key = view.key.clone();
            let compile_all: Vec<String> = view.targets.iter().filter(|t| t.can_compile).map(|t| t.id.clone()).collect();
            let test_all: Vec<String> = view.targets.iter().filter(|t| t.can_test).map(|t| t.id.clone()).collect();
            let ready = view.ready;
            let header = div()
                .px_3()
                .py(px(3.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(status_dot(if view.is_error { theme::ERROR() } else if view.ready { theme::SUCCESS() } else { theme::WARNING() }))
                        .child(div().text_size(px(12.5)).text_color(c(theme::TEXT())).child(view.name.clone()))
                        .child(div().flex_1().min_w_0().truncate().text_size(px(11.)).text_color(c(if view.is_error { theme::ERROR() } else { theme::TEXT_MUTED() })).child(view.status.clone())),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(5.))
                        .child(Self::pill(("build-all", si), "Compile all", ready && !compile_all.is_empty()).on_click({
                            let key = key.clone();
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let (key, ids) = (key.clone(), compile_all.clone());
                                this.hub.update(cx, |h, cx| h.run_operation(&key, Operation::Compile, ids, cx));
                            })
                        }))
                        .child(Self::pill(("build-test-all", si), "Test all", ready && !test_all.is_empty()).on_click({
                            let key = key.clone();
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let (key, ids) = (key.clone(), test_all.clone());
                                this.hub.update(cx, |h, cx| h.run_operation(&key, Operation::Test, ids, cx));
                            })
                        }))
                        .child(Self::pill(("build-reload", si), "Reload", ready).on_click({
                            let key = key.clone();
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let key = key.clone();
                                this.hub.update(cx, |h, cx| h.reload(&key, cx));
                            })
                        }))
                        .children(view.busy.then(|| div().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child("working..."))),
                );
            left = left.child(header);
            for (ti, target) in view.targets.iter().enumerate() {
                let id = target.id.clone();
                let (can_c, can_t, can_r) = (target.can_compile, target.can_test, target.can_run);
                let tags = if target.tags.is_empty() { String::new() } else { target.tags.join(", ") };
                let row_id = si * 10_000 + ti;
                left = left.child(
                    div()
                        .pl(px(26.))
                        .pr_3()
                        .h(px(24.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .child(div().flex_1().min_w_0().truncate().text_color(c(theme::TEXT())).child(target.name.clone()))
                        .child(div().flex_shrink_0().text_size(px(10.5)).text_color(c(theme::TEXT_FAINT())).child(tags))
                        .child(Self::pill(("t-compile", row_id), "Compile", ready && can_c).on_click({
                            let (key, id) = (key.clone(), id.clone());
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let (key, id) = (key.clone(), id.clone());
                                this.hub.update(cx, |h, cx| h.run_operation(&key, Operation::Compile, vec![id], cx));
                            })
                        }))
                        .child(Self::pill(("t-test", row_id), "Test", ready && can_t).on_click({
                            let (key, id) = (key.clone(), id.clone());
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let (key, id) = (key.clone(), id.clone());
                                this.hub.update(cx, |h, cx| h.run_operation(&key, Operation::Test, vec![id], cx));
                            })
                        }))
                        .child(Self::pill(("t-run", row_id), "Run", ready && can_r).on_click({
                            let (key, id) = (key.clone(), id.clone());
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let (key, id) = (key.clone(), id.clone());
                                this.hub.update(cx, |h, cx| h.run_operation(&key, Operation::Run, vec![id], cx));
                            })
                        })),
                );
            }
        }

        let task_lines: Vec<gpui::AnyElement> = tasks
            .iter()
            .map(|t| {
                let progress = match (t.done, t.total) {
                    (Some(d), Some(total)) if total > 0 => format!("  {d}/{total}"),
                    (Some(d), None) => format!("  {d}"),
                    _ => String::new(),
                };
                div().px_3().text_size(px(11.5)).text_color(c(theme::TEXT_ACCENT())).child(format!("\u{25B8} {}{progress}", if t.message.is_empty() { "working".to_string() } else { t.message.clone() })).into_any_element()
            })
            .collect();

        let log = if log_len == 0 {
            div().flex_1().flex().items_center().justify_center().text_size(px(12.)).text_color(c(theme::TEXT_MUTED())).child("The build log appears here").into_any_element()
        } else {
            uniform_list(
                "build-log",
                log_len,
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    let hub = this.hub.read(cx);
                    range
                        .filter_map(|ix| hub.log.get(ix).map(|l| (ix, l.clone())))
                        .map(|(ix, line)| {
                            let color = match line.level {
                                LogLevel::Error => theme::ERROR(),
                                LogLevel::Warning => theme::WARNING(),
                                LogLevel::Info => theme::TEXT(),
                                LogLevel::Log => theme::TEXT_MUTED(),
                            };
                            div().id(ix).px_3().whitespace_nowrap().text_size(px(12.)).text_color(c(color)).child(SharedString::from(line.text))
                        })
                        .collect()
                }),
            )
            .track_scroll(self.scroll.clone())
            .flex_1()
            .into_any_element()
        };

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
                    .child(div().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child(format!("BUILD    {errors} errors, {warnings} warnings")))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child(Self::pill("build-clear", "Clear log", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.hub.update(cx, |h, cx| h.clear_log(cx)))))
                            .child(Self::pill("build-restart", "Restart servers", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.hub.update(cx, |h, cx| h.restart_all(cx)))))
                            .child(icon_button("build-close", Icon::Close, "Close").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(BuildEvent::Close)))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(left)
                    .child(div().flex_1().min_w_0().h_full().flex().flex_col().py(px(4.)).children(task_lines).child(log)),
            )
    }
}
