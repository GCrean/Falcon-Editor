//! Small shared UI pieces: tooltips, keyboard-shortcut chips, status dots and section titles.
use gpui::{div, prelude::*, px, App, Context, IntoElement, Render, SharedString, Window};

use crate::theme::{self, c};

pub struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py(px(4.))
            .rounded(px(6.))
            .bg(c(theme::BG_OVERLAY()))
            .border_1()
            .border_color(c(theme::BORDER_STRONG()))
            .text_size(px(11.5))
            .text_color(c(theme::TEXT()))
            .shadow_md()
            .child(self.0.clone())
    }
}

/// Tooltip builder for `.tooltip(...)`.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text: SharedString = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

/// A keyboard-shortcut chip.
pub fn kbd(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(c(theme::BG_RAISED()))
        .border_1()
        .border_color(c(theme::BORDER()))
        .text_size(px(10.5))
        .text_color(c(theme::TEXT_MUTED()))
        .child(text.into())
}

/// A row of chips for a shortcut like `Ctrl+Shift+P`.
pub fn shortcut_chips(shortcut: &str) -> gpui::Div {
    div().flex().flex_row().gap(px(3.)).children(shortcut.split('+').map(|k| kbd(k.to_string())))
}

/// A small round status indicator.
pub fn status_dot(color: u32) -> gpui::Div {
    div().w(px(8.)).h(px(8.)).rounded(px(4.)).flex_shrink_0().bg(c(color))
}

/// A square, borderless icon button with a tooltip (attach `.on_click(..)` to it).
pub fn icon_button(id: &'static str, glyph: crate::icons::Icon, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(26.))
        .h(px(26.))
        .flex_shrink_0()
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
        .tooltip(tip(label))
        .child(crate::icons::icon_sized(glyph, px(15.)).text_color(c(theme::TEXT_MUTED())))
}

/// `file:///C:/dir/page.html` (or `file:///home/...`) for a local path, so a browser can open it.
pub fn file_url(path: &std::path::Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    let encoded: String = text
        .chars()
        .map(|c| match c {
            ' ' => "%20".to_string(),
            '#' => "%23".to_string(),
            '%' => "%25".to_string(),
            c => c.to_string(),
        })
        .collect();
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

#[cfg(test)]
mod file_url_tests {
    use super::*;

    #[test]
    fn file_urls_for_windows_and_unix_paths() {
        assert_eq!(file_url(std::path::Path::new(r"C:\Users\me\My Dir\a#b.html")), "file:///C:/Users/me/My%20Dir/a%23b.html");
        assert_eq!(file_url(std::path::Path::new("/tmp/x y.html")), "file:///tmp/x%20y.html");
    }
}
