//! The Preview window: what a preview server (PSP) renders for the active file, beside the editor.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{canvas, div, prelude::*, px, ClickEvent, Context, Entity, EventEmitter, SharedString, Window};

use crate::icons::Icon;
use crate::psp_hub::{Body, PspHub, RenderStatus};
use crate::theme::{self, c};
use crate::webview_host::WebViewHost;
use crate::widgets::icon_button;

pub enum PreviewEvent {
    Close,
}

impl EventEmitter<PreviewEvent> for PreviewPanel {}

pub struct PreviewPanel {
    hub: Entity<PspHub>,
    /// The embedded web view for HTML frames, made when the first one arrives.
    host: Rc<RefCell<Option<WebViewHost>>>,
    /// Why there is no web view (then the page is drawn by the built-in renderer).
    webview_error: Option<String>,
    /// Set while something is drawn over the preview (a menu, the palette...): the native web view
    /// would cover it, so it is hidden meanwhile.
    suppress: Rc<Cell<bool>>,
    _sub: gpui::Subscription,
}

impl PreviewPanel {
    pub fn new(hub: Entity<PspHub>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&hub, |_, _, cx| cx.notify());
        Self { hub, host: Rc::new(RefCell::new(None)), webview_error: None, suppress: Rc::new(Cell::new(false)), _sub: sub }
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

    fn pill(id: impl Into<gpui::ElementId>, label: SharedString, active: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .h(px(20.))
            .px(px(7.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .text_size(px(11.))
            .cursor_pointer()
            .border_1()
            .border_color(c(if active { theme::ACCENT() } else { theme::BORDER() }))
            .text_color(c(if active { theme::TEXT() } else { theme::TEXT_MUTED() }))
            .hover(|s| s.bg(c(theme::BG_HOVER())))
            .child(label)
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

/// Show an HTML page in the default browser: the file the server wrote, or a temporary copy.
fn open_in_browser(html: &str, file: Option<&std::path::Path>, cx: &mut gpui::App) {
    let path = match file {
        Some(p) => p.to_path_buf(),
        None => {
            let p = std::env::temp_dir().join(format!("falcon-preview-{}.html", std::process::id()));
            if let Err(e) = std::fs::write(&p, html) {
                tracing::warn!("could not write the preview page: {e}");
                return;
            }
            p
        }
    };
    if let Some(uri) = ide_lsp::path_to_uri(&path) {
        cx.open_url(uri.as_str());
    }
}

impl Render for PreviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mono: SharedString = crate::settings_store::SettingsStore::get(cx).editor.font_family.clone().into();
        let hub = self.hub.read(cx);
        let targets = hub.active_targets();
        let selected = hub.selected.min(targets.len().saturating_sub(1));
        let server = hub.server_label();
        let (errors, warnings) = hub.counts();
        let status = hub.status.clone();
        let rendering = status == RenderStatus::Rendering;
        let info = hub.shown.as_ref().map(|s| s.frame_info.clone());
        let html_source = hub.shown.as_ref().and_then(|s| s.html_source.clone());
        let html_file = hub.shown.as_ref().and_then(|s| s.html_file.clone());

        let body: gpui::AnyElement = match &hub.shown {
            Some(shown) => match &shown.body {
                Body::Image(image) => {
                    let mut img = gpui::img(image.clone()).max_w_full().object_fit(gpui::ObjectFit::Contain);
                    if shown.width > 0 && shown.height > 0 {
                        img = img.w(px(shown.width as f32)).h(px(shown.height as f32));
                    }
                    div().p_3().child(img).into_any_element()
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
                            use std::hash::{Hash, Hasher};
                            let mut hasher = std::collections::hash_map::DefaultHasher::new();
                            (shown.html_file.as_ref(), html).hash(&mut hasher);
                            let base = shown.html_file.as_ref().and_then(|f| f.parent());
                            h.load(hasher.finish(), html, base, theme::BG() < 0x808080);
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
        let failed = match &status {
            RenderStatus::Failed(e) if hub.shown.is_some() => Some(e.clone()),
            _ => None,
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(theme::BG()))
            .border_l_1()
            .border_color(c(theme::BORDER()))
            .child(
                div()
                    .min_h(px(36.))
                    .flex_shrink_0()
                    .px_3()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .bg(c(theme::BG_TAB_BAR()))
                    .child(div().flex_shrink_0().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child("PREVIEW"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.))
                            .children(targets.iter().enumerate().map(|(i, t)| {
                                Self::pill(("preview-target", i), SharedString::from(t.name.clone()), i == selected).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.hub.update(cx, |h, cx| h.select_target(i, cx));
                                }))
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(c(if rendering { theme::TEXT_ACCENT() } else { theme::TEXT_FAINT() }))
                                    .child(if rendering { "rendering...".to_string() } else { info.clone().unwrap_or_default() }),
                            ),
                    )
                    .children((errors + warnings > 0).then(|| div().flex_shrink_0().text_size(px(11.)).text_color(c(if errors > 0 { theme::ERROR() } else { theme::WARNING() })).child(format!("{errors} errors, {warnings} warnings"))))
                    .children(html_source.clone().map(|html| {
                        let file = html_file.clone();
                        Self::pill("preview-browser", "Open in browser".into(), false).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| open_in_browser(&html, file.as_deref(), cx)))
                    }))
                    .child(icon_button("preview-refresh", Icon::Refresh, "Render again").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.hub.update(cx, |h, cx| h.refresh(cx)))))
                    .child(icon_button("preview-close", Icon::Close, "Close the preview").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(PreviewEvent::Close)))),
            )
            .children(server.map(|s| div().px_3().py(px(2.)).flex_shrink_0().text_size(px(10.5)).text_color(c(theme::TEXT_FAINT())).child(s)))
            .children(failed.map(|e| div().px_3().py(px(2.)).flex_shrink_0().text_size(px(11.)).text_color(c(theme::ERROR())).child(format!("Last render failed: {e}"))))
            .child(div().id("preview-body").flex_1().min_h_0().overflow_scroll().child(body))
    }
}
