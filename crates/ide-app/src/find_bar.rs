//! The find / replace bar that floats over the top right of the editor. It owns the two text fields
//! and the search options; the workspace does the searching in the active editor.
use gpui::{div, prelude::*, px, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Window};
use ide_core::search::SearchOptions;

use crate::actions::{CloseFind, FindNext, FindPrevious};
use crate::icons::{icon_sized, Icon};
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::{self, c};
use crate::widgets::tip;

pub enum FindEvent {
    /// The query or an option changed: search again and jump to the first match after the caret.
    Changed,
    Next,
    Previous,
    Replace,
    ReplaceAll,
    Close,
    /// Search the whole folder with the current query.
    InFiles,
}

impl EventEmitter<FindEvent> for FindBar {}

pub struct FindBar {
    find: Entity<TextField>,
    replace: Entity<TextField>,
    pub opts: SearchOptions,
    pub show_replace: bool,
    /// "3 of 12", "No results", or an error from the pattern.
    status: SharedString,
    status_is_error: bool,
    _subs: Vec<gpui::Subscription>,
}

impl FindBar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let find = cx.new(|cx| TextField::new("", "Find", cx));
        let replace = cx.new(|cx| TextField::new("", "Replace", cx));
        let subs = vec![cx.subscribe(&find, |_, _, _: &TextFieldEvent, cx| cx.emit(FindEvent::Changed))];
        Self { find, replace, opts: SearchOptions::default(), show_replace: false, status: "".into(), status_is_error: false, _subs: subs }
    }

    pub fn query(&self, cx: &gpui::App) -> String {
        self.find.read(cx).text().to_string()
    }

    pub fn replacement(&self, cx: &gpui::App) -> String {
        self.replace.read(cx).text().to_string()
    }

    /// Put `text` in the find field (selected, so typing replaces it) without searching.
    pub fn set_query(&mut self, text: &str, cx: &mut Context<Self>) {
        self.find.update(cx, |f, cx| {
            f.set_text(text, cx);
            f.select_everything();
        });
    }

    pub fn set_status(&mut self, text: impl Into<SharedString>, is_error: bool, cx: &mut Context<Self>) {
        let text = text.into();
        if self.status != text || self.status_is_error != is_error {
            self.status = text;
            self.status_is_error = is_error;
            cx.notify();
        }
    }

    pub fn focus_find(&self, window: &mut Window, cx: &gpui::App) {
        window.focus(&self.find.focus_handle(cx));
    }

    pub fn focus_replace(&self, window: &mut Window, cx: &gpui::App) {
        window.focus(&self.replace.focus_handle(cx));
    }

    fn toggle(id: &'static str, label: &'static str, hint: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .w(px(26.))
            .h(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .text_size(px(12.))
            .when(on, |d| d.bg(c(theme::ACCENT())).text_color(c(0xffffff)))
            .when(!on, |d| d.text_color(c(theme::TEXT_MUTED())).hover(|s| s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT()))))
            .cursor_pointer()
            .tooltip(tip(hint))
            .child(label)
    }

    fn icon_button(id: &'static str, glyph: Icon, hint: &'static str) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .w(px(24.))
            .h(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|s| s.bg(c(theme::BG_HOVER())))
            .tooltip(tip(hint))
            .child(icon_sized(glyph, px(14.)).text_color(c(theme::TEXT_MUTED())))
    }

    fn text_button(id: &'static str, label: &'static str, hint: &'static str) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .h(px(26.))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .border_1()
            .border_color(c(theme::BORDER()))
            .text_size(px(12.))
            .text_color(c(theme::TEXT()))
            .cursor_pointer()
            .hover(|s| s.bg(c(theme::BG_HOVER())))
            .tooltip(tip(hint))
            .child(label)
    }
}

impl Focusable for FindBar {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.find.focus_handle(cx)
    }
}

impl Render for FindBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let opts = self.opts;
        let show_replace = self.show_replace;
        let status_color = if self.status_is_error { theme::ERROR() } else { theme::TEXT_MUTED() };
        let first_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(
                Self::icon_button("find-expand", if show_replace { Icon::ChevronDown } else { Icon::ChevronRight }, "Toggle replace")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.show_replace = !this.show_replace;
                        cx.notify();
                        let _ = window;
                    })),
            )
            .child(div().flex_1().min_w_0().child(self.find.clone()))
            .child(Self::toggle("find-case", "Aa", "Match case", opts.case_sensitive).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.opts.case_sensitive = !this.opts.case_sensitive;
                cx.emit(FindEvent::Changed);
                cx.notify();
            })))
            .child(Self::toggle("find-word", "W", "Whole word", opts.whole_word).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.opts.whole_word = !this.opts.whole_word;
                cx.emit(FindEvent::Changed);
                cx.notify();
            })))
            .child(Self::toggle("find-regex", ".*", "Regular expression", opts.regex).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.opts.regex = !this.opts.regex;
                cx.emit(FindEvent::Changed);
                cx.notify();
            })))
            .child(div().w(px(84.)).flex_shrink_0().text_size(px(11.)).text_color(c(status_color)).truncate().child(self.status.clone()))
            .child(Self::icon_button("find-prev", Icon::ChevronUp, "Previous match (Shift+Enter)").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FindEvent::Previous))))
            .child(Self::icon_button("find-next", Icon::ChevronDown, "Next match (Enter)").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FindEvent::Next))))
            .child(Self::icon_button("find-files", Icon::Search, "Find in files").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FindEvent::InFiles))))
            .child(Self::icon_button("find-close", Icon::Close, "Close (Esc)").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FindEvent::Close))));
        let second_row = show_replace.then(|| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(div().w(px(24.)).flex_shrink_0())
                .child(div().flex_1().min_w_0().child(self.replace.clone()))
                .child(Self::text_button("replace-one", "Replace", "Replace this match").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FindEvent::Replace))))
                .child(Self::text_button("replace-all", "Replace All", "Replace every match in this file").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FindEvent::ReplaceAll))))
        });
        div()
            .key_context("FindBar")
            .on_action(cx.listener(|_, _: &FindNext, _, cx| cx.emit(FindEvent::Next)))
            .on_action(cx.listener(|_, _: &FindPrevious, _, cx| cx.emit(FindEvent::Previous)))
            .on_action(cx.listener(|_, _: &CloseFind, _, cx| cx.emit(FindEvent::Close)))
            .w(px(620.))
            .p(px(6.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .rounded(px(8.))
            .bg(c(theme::BG_OVERLAY()))
            .border_1()
            .border_color(c(theme::BORDER_STRONG()))
            .shadow_lg()
            // The bar floats over the editor: a click on it must not also reach the editor underneath
            // (that moved the caret, dropped the selected match and took the keyboard focus).
            .occlude()
            .child(first_row)
            .children(second_row)
    }
}
