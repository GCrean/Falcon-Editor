//! The Preview window: what a preview server (PSP) renders for the active file, beside the editor.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{canvas, div, prelude::*, px, Context, Entity, ScrollWheelEvent, SharedString, Window};

use crate::psp_hub::{Body, PspHub, RenderStatus};
use crate::theme::{self, c};
use crate::webview_host::WebViewHost;

const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 4.0;
/// Zoom factor change per button click or Ctrl + wheel notch.
const ZOOM_STEP: f32 = 1.1;

/// `zoom` changed by `steps` notches (positive: in), kept within the limits and snapped to whole percents.
fn stepped_zoom(zoom: f32, steps: i32) -> f32 {
    ((zoom * ZOOM_STEP.powi(steps)).clamp(MIN_ZOOM, MAX_ZOOM) * 100.0).round() / 100.0
}

pub struct PreviewPanel {
    hub: Entity<PspHub>,
    /// The embedded web view for HTML frames, made when the first one arrives.
    host: Rc<RefCell<Option<WebViewHost>>>,
    /// Why there is no web view (then the page is drawn by the built-in renderer).
    webview_error: Option<String>,
    /// Set while something is drawn over the preview (a menu, the palette...): the native web view
    /// would cover it, so it is hidden meanwhile.
    suppress: Rc<Cell<bool>>,
    /// Zoom factor of the page (1.0 = 100 %).
    zoom: f32,
    /// Scroll position of the page area.
    scroll: gpui::ScrollHandle,
    /// A drag with the left button pans the page: pointer position and scroll offset at the start.
    pan: Option<(gpui::Point<gpui::Pixels>, gpui::Point<gpui::Pixels>)>,
    _sub: gpui::Subscription,
}

impl PreviewPanel {
    pub fn new(hub: Entity<PspHub>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&hub, |_, _, cx| cx.notify());
        // Ctrl + wheel over the native web view arrives from the page; take it up here.
        if let Some(mut steps) = crate::webview_host::zoom_events() {
            cx.spawn(async move |this, cx| {
                while let Some(step) = steps.recv().await {
                    if this.update(cx, |this, cx| this.set_zoom(stepped_zoom(this.zoom, step), cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        Self { hub, host: Rc::new(RefCell::new(None)), webview_error: None, suppress: Rc::new(Cell::new(false)), zoom: 1.0, scroll: gpui::ScrollHandle::new(), pan: None, _sub: sub }
    }

    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if (self.zoom - zoom).abs() > f32::EPSILON {
            self.zoom = zoom;
            cx.notify();
        }
    }

    /// The flag the workspace sets while it draws something over the preview.
    pub fn suppress_flag(&self) -> Rc<Cell<bool>> {
        self.suppress.clone()
    }

    /// Hide the native web view (the preview is closed or shows something else).
    pub fn hide_webview(&mut self) {
        if let Some(host) = self.host.borrow_mut().as_mut() {
            host.set_visible(false);
        }
    }

    fn message(text: impl Into<SharedString>, error: bool) -> gpui::AnyElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .text_size(px(12.5))
            .text_color(c(if error { theme::ERROR() } else { theme::TEXT_MUTED() }))
            .child(text.into())
            .into_any_element()
    }
}

impl Render for PreviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mono: SharedString = crate::settings_store::SettingsStore::get(cx).editor.font_family.clone().into();
        let hub = self.hub.read(cx);
        let targets = hub.active_targets();
        let status = hub.status.clone();

        let body: gpui::AnyElement = match &hub.shown {
            Some(shown) => match &shown.body {
                Body::Image(image) => {
                    // No width limit: a wide image (or a zoomed one) scrolls sideways instead of being squeezed.
                    let img = gpui::img(image.clone()).object_fit(gpui::ObjectFit::Contain);
                    if shown.width > 0 && shown.height > 0 {
                        let (w, h) = (shown.width as f32 * self.zoom, shown.height as f32 * self.zoom);
                        // The box is as big as the picture, so the scroll area gets something to scroll.
                        div().p_3().w(px(w + 24.)).h(px(h + 24.)).flex_shrink_0().child(img.w(px(w)).h(px(h))).into_any_element()
                    } else {
                        // Natural size unknown: the picture is `zoom` times as wide as the panel. Zoomed in, the box
                        // grows with it (so there is something to scroll); zoomed out, the box stays and the picture shrinks.
                        let box_width = self.zoom.max(1.0);
                        div().p_3().w(gpui::relative(box_width)).child(img.w(gpui::relative(self.zoom / box_width))).into_any_element()
                    }
                }
                Body::Html(doc) => {
                    if self.host.borrow().is_none() && self.webview_error.is_none() {
                        match WebViewHost::create(window, theme::BG()) {
                            Ok(host) => {
                                *self.host.borrow_mut() = Some(host);
                                // GPUI runs no GTK main loop, so the web view's events are handled here.
                                #[cfg(target_os = "linux")]
                                cx.spawn(async move |this, cx| loop {
                                    cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
                                    if this.update(cx, |_, _| crate::webview_host::pump_gtk()).is_err() {
                                        break;
                                    }
                                })
                                .detach();
                            }
                            Err(e) => {
                                tracing::warn!("no embedded web view: {e}");
                                self.webview_error = Some(e);
                            }
                        }
                    }
                    // Windows makes the web view in the background; a failure is noticed here.
                    let failure = self.host.borrow().as_ref().and_then(|h| h.failure());
                    if let Some(e) = failure {
                        tracing::warn!("no embedded web view: {e}");
                        *self.host.borrow_mut() = None;
                        self.webview_error = Some(e);
                    }
                    let mut host = self.host.borrow_mut();
                    match (host.as_mut(), &shown.html_source) {
                        (Some(h), Some(html)) => {
                            let base = shown.html_file.as_ref().and_then(|f| f.parent());
                            h.load(shown.html_key, html, base, theme::BG() < 0x808080);
                            h.set_zoom(self.zoom as f64);
                            drop(host);
                            let (host, suppress) = (self.host.clone(), self.suppress.clone());
                            // The web view is a native child window: it is laid over this box.
                            div()
                                .size_full()
                                .child(
                                    canvas(
                                        |bounds, _, _| bounds,
                                        move |_, bounds, _, _| {
                                            if let Some(h) = host.borrow_mut().as_mut() {
                                                h.place(bounds, !suppress.get());
                                            }
                                        },
                                    )
                                    .size_full(),
                                )
                                .into_any_element()
                        }
                        _ => {
                            drop(host);
                            div()
                                .p_3()
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .child(doc.render(mono.clone()))
                                .child(div().pt(px(6.)).text_size(px(10.5)).text_color(c(theme::TEXT_FAINT())).child(format!(
                                    "The embedded web view is not available{}; this is a simplified view. Use Open in browser for the full page.",
                                    self.webview_error.as_ref().map(|e| format!(" ({e})")).unwrap_or_default()
                                )))
                                .into_any_element()
                        }
                    }
                }
                Body::Unsupported(text) => Self::message(text.clone(), true),
            },
            None => match (&hub.active, targets.is_empty(), &status) {
                (None, _, _) => Self::message("Open a file to preview it.", false),
                (Some(_), true, _) if hub.starting() => Self::message("Starting the preview server...", false),
                (Some(_), true, _) => match hub.failure() {
                    Some(why) => Self::message(format!("The preview server could not start: {why}"), true),
                    None => Self::message("No preview server shows this file. Add a [psp] table to the file type's action file (Settings > Preview Servers), or let the project announce one in a .psp folder.", false),
                },
                (_, _, RenderStatus::Failed(e)) => Self::message(format!("The preview failed: {e}"), true),
                _ => Self::message("Rendering...", false),
            },
        };
        if !matches!(hub.shown.as_ref().map(|s| &s.body), Some(Body::Html(_))) {
            if let Some(host) = self.host.borrow_mut().as_mut() {
                host.set_visible(false);
            }
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(theme::BG()))
            .border_l_1()
            .border_color(c(theme::BORDER()))
            .child(div().relative().flex_1().min_h_0().child(
                div()
                    .id("preview-body")
                    .size_full()
                    .overflow_scroll()
                    .track_scroll(&self.scroll)
                    // Drag with the left button to move the page.
                    .cursor(gpui::CursorStyle::OpenHand)
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, e: &gpui::MouseDownEvent, _, _| {
                        this.pan = Some((e.position, this.scroll.offset()));
                    }))
                    .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                        if let Some((start, offset)) = this.pan {
                            if e.dragging() {
                                this.scroll.set_offset(offset + (e.position - start));
                                cx.notify();
                            } else {
                                this.pan = None;
                            }
                        }
                    }))
                    .on_mouse_up(gpui::MouseButton::Left, cx.listener(|this, _: &gpui::MouseUpEvent, _, _| this.pan = None))
                    .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(|this, _: &gpui::MouseUpEvent, _, _| this.pan = None))
                    .child(body),
            )
            // Ctrl / Cmd + wheel zooms; the plain wheel scrolls. The scroll area stops the wheel event once it
            // has used it, so this looks at the event first (capture phase) and keeps it from the scroll area.
            .child({
                let me = cx.entity();
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, _| {
                        let me = me.clone();
                        window.on_mouse_event(move |e: &ScrollWheelEvent, phase, _, cx| {
                            if phase == gpui::DispatchPhase::Capture && e.modifiers.secondary() && bounds.contains(&e.position) {
                                let delta = e.delta.pixel_delta(px(16.)).y;
                                let steps = if delta > px(0.) { 1 } else if delta < px(0.) { -1 } else { 0 };
                                me.update(cx, |this, cx| this.set_zoom(stepped_zoom(this.zoom, steps), cx));
                                cx.stop_propagation();
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full()
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_steps_stay_within_limits() {
        assert_eq!(stepped_zoom(1.0, 1), 1.1);
        assert_eq!(stepped_zoom(1.0, -1), 0.91);
        assert_eq!(stepped_zoom(MAX_ZOOM, 1), MAX_ZOOM);
        assert_eq!(stepped_zoom(MIN_ZOOM, -3), MIN_ZOOM);
        assert_eq!(stepped_zoom(1.0, 0), 1.0);
    }
}
