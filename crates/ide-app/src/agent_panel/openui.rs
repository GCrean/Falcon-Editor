//! Draws OpenUI Lang (see `ide-openui`) inside the agent panel: layout, text, tables, tabs, forms,
//! buttons and charts as native widgets. Buttons and forms send their message back to the agent as
//! the user's next turn.
use std::collections::{HashMap, HashSet};

use gpui::{canvas, div, point, prelude::*, px, relative, App, ClickEvent, Context, Entity, PathBuilder, SharedString};
use ide_openui::{format_number, Node, Value};

use super::{AgentEvent, AgentPanel};
use crate::icons::{icon_sized, Icon};
use crate::text_field::TextField;
use crate::theme::{self, c};

const SERIES: [u32; 6] = [0x6ea8fe, 0x7fd69a, 0xe5c07b, 0xf07178, 0xc3a6e8, 0x6bd1e0];

/// Interactive state of rendered components, by `<message>:<block>/<node id>`.
#[derive(Default)]
pub(super) struct UiState {
    tabs: HashMap<String, usize>,
    open: HashSet<String>,
    fields: HashMap<String, Entity<TextField>>,
    values: HashMap<String, String>,
}

/// What every component needs to know about where it is drawn.
struct Ctx<'a> {
    prefix: &'a str,
    mono: &'a SharedString,
}

fn key_of(s: &str) -> usize {
    // FNV-1a: stable element ids across frames.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h as usize
}

fn text(s: impl Into<SharedString>, size: f32, color: u32) -> gpui::Div {
    div().text_size(px(size)).text_color(c(color)).child(s.into())
}

fn series_color(i: usize) -> u32 {
    SERIES[i % SERIES.len()]
}

fn alpha(hex: u32, a: u8) -> gpui::Rgba {
    gpui::rgba((hex << 8) | a as u32)
}

fn variant_color(variant: &str) -> u32 {
    match variant.to_ascii_lowercase().as_str() {
        "info" => 0x3794ff,
        "success" => 0x7fd69a,
        "warning" => 0xe5c07b,
        "error" | "danger" => 0xf07178,
        _ => theme::TEXT_MUTED(),
    }
}

fn gap_of(name: &str) -> f32 {
    match name {
        "none" => 0.,
        "s" | "small" => 4.,
        "l" | "large" => 14.,
        _ => 8.,
    }
}

fn safe_url(url: &str) -> bool {
    let l = url.trim().to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://") || l.starts_with("mailto:")
}

/// Nice axis bounds: 0 (or the minimum when negative) up to the largest value.
fn value_range(values: impl Iterator<Item = f64>) -> (f64, f64) {
    let (mut lo, mut hi) = (0.0f64, 0.0f64);
    for v in values {
        lo = lo.min(v);
        hi = hi.max(v);
    }
    if (hi - lo).abs() < f64::EPSILON { (lo, lo + 1.0) } else { (lo, hi) }
}

fn series_of<'a>(n: &'a Node, i: usize) -> Vec<(String, Vec<f64>)> {
    n.nodes(i).into_iter().filter(|s| s.component == "Series").map(|s| (s.str(0).unwrap_or_default(), s.numbers(1))).collect()
}

impl AgentPanel {
    /// Ask the agent something on the user's behalf (button clicks, submitted forms).
    fn send_ui_message(&mut self, text: String, cx: &mut Context<Self>) {
        if self.handle.is_some() || text.trim().is_empty() {
            return;
        }
        cx.emit(AgentEvent::Send { text, file: false, selection: false, diagnostics: false });
    }

    /// The body of an `openui` code block, drawn as components.
    pub(super) fn render_openui(&self, prefix: &str, source: &str, streaming: bool, mono: &SharedString, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (tree, parsed) = ide_openui::parse_tree(source);
        let ctx = Ctx { prefix, mono };
        let body = match &tree.root {
            Some(root) => self.ui_value(&ctx, root, cx),
            None => text(if streaming { "Building the interface..." } else { "(empty OpenUI block)" }, 12., theme::TEXT_MUTED()).into_any_element(),
        };
        let mut notes: Vec<String> = Vec::new();
        if !streaming {
            notes.extend(parsed.errors.iter().take(3).map(|e| format!("Skipped: {e}")));
            if !tree.unknown.is_empty() {
                notes.push(format!("Unknown components: {}", tree.unknown.join(", ")));
            }
        }
        div()
            .my_1()
            .flex()
            .flex_col()
            .gap_1()
            .child(body)
            .children(notes.into_iter().map(|n| text(n, 10.5, theme::TEXT_FAINT())))
            .into_any_element()
    }

    fn ui_key(&self, ctx: &Ctx, node: &Node) -> String {
        format!("{}/{}", ctx.prefix, node.id)
    }

    fn ui_value(&self, ctx: &Ctx, v: &Value, cx: &mut Context<Self>) -> gpui::AnyElement {
        match v {
            Value::Node(n) => self.ui_node(ctx, n, cx),
            Value::Pending(_) => div().h(px(14.)).w(px(140.)).rounded(px(4.)).bg(c(theme::BG_RAISED())).into_any_element(),
            Value::List(items) => div().flex().flex_col().gap(px(6.)).children(items.iter().map(|i| self.ui_value(ctx, i, cx))).into_any_element(),
            other => match other.as_text() {
                Some(t) => text(t, 12.5, theme::TEXT()).into_any_element(),
                None => div().into_any_element(),
            },
        }
    }

    /// Children given as a list or as one component.
    fn ui_children(&self, ctx: &Ctx, n: &Node, i: usize, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        n.list(i).into_iter().map(|v| self.ui_value(ctx, v, cx)).collect()
    }

    fn ui_node(&self, ctx: &Ctx, n: &Node, cx: &mut Context<Self>) -> gpui::AnyElement {
        let key = self.ui_key(ctx, n);
        let uid = key_of(&key);
        match n.component.as_str() {
            // ---- layout and content ----
            "Stack" => {
                let row = n.str(1).is_some_and(|d| d.eq_ignore_ascii_case("row"));
                let gap = gap_of(n.str(2).as_deref().unwrap_or("m"));
                let d = div().flex().gap(px(gap)).min_w_0();
                let d = if row { d.flex_row().flex_wrap() } else { d.flex_col() };
                let d = match n.str(3).as_deref() {
                    Some("start") => d.items_start(),
                    Some("center") => d.items_center(),
                    Some("end") => d.items_end(),
                    _ => d,
                };
                d.children(self.ui_children(ctx, n, 0, cx)).into_any_element()
            }
            "Card" => {
                let variant = n.str(1).unwrap_or_default();
                let d = div().flex().flex_col().gap(px(8.)).p(px(12.)).rounded(px(8.)).min_w_0();
                let d = match variant.as_str() {
                    "clear" => d,
                    "sunk" => d.bg(c(theme::BG())).border_1().border_color(c(theme::BORDER())),
                    _ => d.bg(c(theme::BG_SIDEBAR())).border_1().border_color(c(theme::BORDER_STRONG())),
                };
                d.children(self.ui_children(ctx, n, 0, cx)).into_any_element()
            }
            "CardHeader" => div()
                .flex()
                .flex_col()
                .child(text(n.str(0).unwrap_or_default(), 14., theme::TEXT()).font_weight(gpui::FontWeight::SEMIBOLD))
                .children(n.str(1).map(|s| text(s, 11.5, theme::TEXT_MUTED())))
                .into_any_element(),
            "TextContent" => {
                let t = n.str(0).unwrap_or_default();
                match n.str(1).as_deref().unwrap_or("default") {
                    "small" => text(t, 11., theme::TEXT_MUTED()).into_any_element(),
                    "large" => crate::markdown::render(&format!("### {t}"), ctx.mono.clone()).into_any_element(),
                    "heading" => crate::markdown::render(&format!("## {t}"), ctx.mono.clone()).into_any_element(),
                    _ => crate::markdown::render(&t, ctx.mono.clone()).into_any_element(),
                }
            }
            "Callout" => {
                let color = variant_color(&n.str(0).unwrap_or_default());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(alpha(color, 0x1f))
                    .border_l_2()
                    .border_color(c(color))
                    .child(text(n.str(1).unwrap_or_default(), 12.5, theme::TEXT()).font_weight(gpui::FontWeight::SEMIBOLD))
                    .children(n.str(2).map(|t| text(t, 12., theme::TEXT_MUTED())))
                    .into_any_element()
            }
            "Separator" => div().h(px(1.)).w_full().my(px(2.)).bg(c(theme::BORDER())).into_any_element(),
            "Tag" => self.ui_tag(&n.str(0).unwrap_or_default(), n.str(1).as_deref().unwrap_or("neutral")),
            "TagBlock" => div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(6.))
                .children(n.list(0).into_iter().map(|v| match v {
                    Value::Node(t) if t.component == "Tag" => self.ui_tag(&t.str(0).unwrap_or_default(), t.str(1).as_deref().unwrap_or("neutral")),
                    other => self.ui_tag(&other.as_text().unwrap_or_default(), "neutral"),
                }))
                .into_any_element(),
            "CodeBlock" => self.render_code(uid, &n.str(0).unwrap_or_default(), &n.str(1).unwrap_or_default(), ctx.mono, cx).into_any_element(),
            "List" => {
                let ordered = n.bool(1).unwrap_or(false);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(n.list(0).into_iter().enumerate().map(|(i, item)| {
                        let marker = if ordered { format!("{}.", i + 1) } else { "\u{2022}".to_string() };
                        let content = match item {
                            Value::Node(it) if it.component == "ListItem" => self.ui_list_item(it),
                            other => self.ui_value(ctx, other, cx),
                        };
                        div().flex().flex_row().gap(px(8.)).child(div().w(px(18.)).flex_shrink_0().text_size(px(12.5)).text_color(c(theme::TEXT_FAINT())).child(marker)).child(div().min_w_0().flex_1().child(content))
                    }))
                    .into_any_element()
            }
            "ListItem" => self.ui_list_item(n),
            "Link" => {
                let (label, url) = (n.str(0).unwrap_or_default(), n.str(1).unwrap_or_default());
                let ok = safe_url(&url);
                div()
                    .id(("oui-link", uid))
                    .text_size(px(12.5))
                    .text_color(c(theme::TEXT_ACCENT()))
                    .when(ok, |d| d.hover(|s| s.cursor_pointer().text_color(c(theme::TEXT()))))
                    .when(ok, |d| d.on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&url))))
                    .child(label)
                    .into_any_element()
            }
            "Image" => self.ui_image(n, uid, cx),
            "Metric" => {
                let delta = n.str(2);
                let delta_color = match delta.as_deref().map(str::trim) {
                    Some(d) if d.starts_with('-') => theme::ERROR(),
                    Some(d) if d.starts_with('+') => theme::SUCCESS(),
                    _ => theme::TEXT_MUTED(),
                };
                div()
                    .flex()
                    .flex_col()
                    .p(px(8.))
                    .child(text(n.str(0).unwrap_or_default(), 11., theme::TEXT_MUTED()))
                    .child(text(n.str(1).unwrap_or_default(), 20., theme::TEXT()).font_weight(gpui::FontWeight::SEMIBOLD))
                    .children(delta.map(|d| text(d, 11.5, delta_color)))
                    .into_any_element()
            }
            "Progress" => {
                let value = n.num(0).unwrap_or(0.).clamp(0., 100.);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .child(text(n.str(1).unwrap_or_default(), 12., theme::TEXT_MUTED()))
                            .child(text(format!("{}%", format_number(value)), 11.5, theme::TEXT_MUTED())),
                    )
                    .child(div().h(px(8.)).w_full().rounded(px(4.)).bg(c(theme::BG_RAISED())).child(div().h_full().w(relative((value / 100.) as f32)).rounded(px(4.)).bg(c(theme::ACCENT()))))
                    .into_any_element()
            }
            "Steps" => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(n.list(0).into_iter().enumerate().map(|(i, item)| {
                    let (title, details) = match item {
                        Value::Node(s) => (s.str(0).unwrap_or_default(), s.str(1)),
                        other => (other.as_text().unwrap_or_default(), None),
                    };
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(10.))
                        .child(div().w(px(22.)).h(px(22.)).flex_shrink_0().rounded(px(11.)).bg(c(theme::ACCENT())).flex().items_center().justify_center().text_size(px(11.)).text_color(c(0x101216)).child((i + 1).to_string()))
                        .child(div().flex().flex_col().min_w_0().child(text(title, 12.5, theme::TEXT())).children(details.map(|d| text(d, 11.5, theme::TEXT_MUTED()))))
                }))
                .into_any_element(),
            "StepsItem" => div().flex().flex_col().child(text(n.str(0).unwrap_or_default(), 12.5, theme::TEXT())).children(n.str(1).map(|d| text(d, 11.5, theme::TEXT_MUTED()))).into_any_element(),
            "Carousel" => div()
                .id(("oui-carousel", uid))
                .flex()
                .flex_row()
                .gap(px(8.))
                .overflow_x_scroll()
                .children(self.ui_children(ctx, n, 0, cx).into_iter().map(|child| div().w(px(230.)).flex_shrink_0().child(child)))
                .into_any_element(),
            "Table" => self.ui_table(ctx, n, cx),
            "Col" => text(n.str(0).unwrap_or_default(), 12., theme::TEXT_MUTED()).into_any_element(),
            "Tabs" => {
                let items = n.nodes(0);
                if items.is_empty() {
                    return div().into_any_element();
                }
                let selected = self.ui.borrow().tabs.get(&key).copied().unwrap_or(0).min(items.len() - 1);
                let strip = div().flex().flex_row().flex_wrap().border_b_1().border_color(c(theme::BORDER())).children(items.iter().enumerate().map(|(i, it)| {
                    let key = key.clone();
                    let active = i == selected;
                    div()
                        .id(("oui-tab", key_of(&format!("{key}#{i}"))))
                        .px(px(10.))
                        .py(px(5.))
                        .text_size(px(12.5))
                        .text_color(c(if active { theme::TEXT() } else { theme::TEXT_MUTED() }))
                        .border_b_2()
                        .border_color(c(if active { theme::ACCENT() } else { 0x00000000 }))
                        .hover(|s| s.cursor_pointer().text_color(c(theme::TEXT())))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.ui.borrow_mut().tabs.insert(key.clone(), i);
                            cx.notify();
                        }))
                        .child(it.str(0).unwrap_or_else(|| format!("Tab {}", i + 1)))
                }));
                let content = self.ui_children(ctx, items[selected], 1, cx);
                div().flex().flex_col().gap(px(8.)).child(strip).child(div().flex().flex_col().gap(px(8.)).children(content)).into_any_element()
            }
            "Accordion" => div()
                .flex()
                .flex_col()
                .rounded(px(6.))
                .border_1()
                .border_color(c(theme::BORDER()))
                .children(n.nodes(0).into_iter().enumerate().map(|(i, it)| {
                    let item_key = format!("{key}#{i}");
                    let open = self.ui.borrow().open.contains(&item_key);
                    let toggle_key = item_key.clone();
                    let content = if open { Some(self.ui_children(ctx, it, 1, cx)) } else { None };
                    div()
                        .flex()
                        .flex_col()
                        .border_b_1()
                        .border_color(c(theme::BORDER()))
                        .child(
                            div()
                                .id(("oui-acc", key_of(&item_key)))
                                .px(px(10.))
                                .py(px(7.))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    let mut ui = this.ui.borrow_mut();
                                    if !ui.open.remove(&toggle_key) {
                                        ui.open.insert(toggle_key.clone());
                                    }
                                    drop(ui);
                                    cx.notify();
                                }))
                                .child(icon_sized(if open { Icon::ChevronDown } else { Icon::ChevronRight }, px(12.)).text_color(c(theme::TEXT_FAINT())))
                                .child(text(it.str(0).unwrap_or_default(), 12.5, theme::TEXT())),
                        )
                        .children(content.map(|c| div().px(px(12.)).pb(px(8.)).flex().flex_col().gap(px(6.)).children(c)))
                }))
                .into_any_element(),
            // ---- actions and forms ----
            "Button" => self.ui_button(n, uid, cx),
            "Buttons" => div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(8.))
                .children(n.list(0).into_iter().map(|v| match v {
                    Value::Node(b) if b.component == "Button" => self.ui_button(b, key_of(&self.ui_key(ctx, b)), cx),
                    other => self.ui_value(ctx, other, cx),
                }))
                .into_any_element(),
            "Form" => self.ui_form(ctx, n, &key, uid, cx),
            "FormControl" => self.ui_form_control(ctx, n, cx),
            "Input" | "TextArea" => {
                let field = self.ui_field(&key, n.str(1).unwrap_or_default(), cx);
                div().w_full().child(field).into_any_element()
            }
            "Select" => {
                let current = self.ui.borrow().values.get(&key).cloned();
                let options = n.strings(1);
                let placeholder = n.str(2);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children((current.is_none() && placeholder.is_some()).then(|| text(placeholder.clone().unwrap_or_default(), 11., theme::TEXT_FAINT())))
                    .child(div().flex().flex_row().flex_wrap().gap(px(6.)).children(options.into_iter().enumerate().map(|(i, opt)| {
                        let active = current.as_deref() == Some(opt.as_str());
                        let (key, value) = (key.clone(), opt.clone());
                        div()
                            .id(("oui-opt", key_of(&format!("{key}#{i}"))))
                            .px(px(10.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .rounded(px(12.))
                            .border_1()
                            .border_color(c(if active { theme::ACCENT() } else { theme::BORDER() }))
                            .bg(c(if active { theme::BG_ACTIVE() } else { theme::BG_RAISED() }))
                            .text_size(px(12.))
                            .text_color(c(if active { theme::TEXT() } else { theme::TEXT_MUTED() }))
                            .hover(|s| s.cursor_pointer().text_color(c(theme::TEXT())))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.ui.borrow_mut().values.insert(key.clone(), value.clone());
                                cx.notify();
                            }))
                            .child(opt)
                    })))
                    .into_any_element()
            }
            "RadioGroup" => {
                let current = self.ui.borrow().values.get(&key).cloned();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .children(n.strings(1).into_iter().enumerate().map(|(i, opt)| {
                        let active = current.as_deref() == Some(opt.as_str());
                        let (key, value) = (key.clone(), opt.clone());
                        div()
                            .id(("oui-radio", key_of(&format!("{key}#{i}"))))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .hover(|s| s.cursor_pointer())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.ui.borrow_mut().values.insert(key.clone(), value.clone());
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w(px(14.))
                                    .h(px(14.))
                                    .rounded(px(7.))
                                    .border_1()
                                    .border_color(c(if active { theme::ACCENT() } else { theme::BORDER_STRONG() }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .children(active.then(|| div().w(px(8.)).h(px(8.)).rounded(px(4.)).bg(c(theme::ACCENT())))),
                            )
                            .child(text(opt, 12.5, theme::TEXT()))
                    }))
                    .into_any_element()
            }
            "CheckBox" => {
                let checked = self.ui.borrow().values.get(&key).map(|v| v == "true").unwrap_or_else(|| n.bool(2).unwrap_or(false));
                let toggle_key = key.clone();
                div()
                    .id(("oui-check", uid))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .hover(|s| s.cursor_pointer())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.ui.borrow_mut().values.insert(toggle_key.clone(), (!checked).to_string());
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(15.))
                            .h(px(15.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(c(if checked { theme::ACCENT() } else { theme::BORDER_STRONG() }))
                            .bg(c(if checked { theme::ACCENT() } else { theme::BG_INPUT() }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(checked.then(|| icon_sized(Icon::Check, px(11.)).text_color(c(0x101216)))),
                    )
                    .child(text(n.str(1).unwrap_or_default(), 12.5, theme::TEXT()))
                    .into_any_element()
            }
            "Switch" => {
                let on = self.ui.borrow().values.get(&key).map(|v| v == "true").unwrap_or_else(|| n.bool(2).unwrap_or(false));
                let toggle_key = key.clone();
                div()
                    .id(("oui-switch", uid))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .hover(|s| s.cursor_pointer())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.ui.borrow_mut().values.insert(toggle_key.clone(), (!on).to_string());
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(32.))
                            .h(px(18.))
                            .rounded(px(9.))
                            .bg(c(if on { theme::ACCENT() } else { theme::BG_RAISED() }))
                            .border_1()
                            .border_color(c(theme::BORDER_STRONG()))
                            .flex()
                            .flex_row()
                            .items_center()
                            .when(on, |d| d.justify_end())
                            .px(px(2.))
                            .child(div().w(px(12.)).h(px(12.)).rounded(px(6.)).bg(c(theme::TEXT()))),
                    )
                    .child(text(n.str(1).unwrap_or_default(), 12.5, theme::TEXT()))
                    .into_any_element()
            }
            "Slider" => {
                let (min, max) = (n.num(1).unwrap_or(0.), n.num(2).unwrap_or(100.));
                let (lo, hi) = (min.min(max), min.max(max));
                let step = n.num(4).filter(|s| *s > 0.).unwrap_or(((hi - lo) / 20.).max(f64::EPSILON));
                let value = self.ui.borrow().values.get(&key).and_then(|v| v.parse::<f64>().ok()).or_else(|| n.num(3)).unwrap_or(lo).clamp(lo, hi);
                let fraction = if hi > lo { ((value - lo) / (hi - lo)) as f32 } else { 0. };
                let stepper = |id: &'static str, label: &'static str, delta: f64, cx: &mut Context<Self>| {
                    let key = key.clone();
                    div()
                        .id((id, uid))
                        .w(px(24.))
                        .h(px(24.))
                        .rounded(px(5.))
                        .bg(c(theme::BG_RAISED()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(13.))
                        .text_color(c(theme::TEXT()))
                        .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let next = (value + delta).clamp(lo, hi);
                            this.ui.borrow_mut().values.insert(key.clone(), format_number((next * 1e6).round() / 1e6));
                            cx.notify();
                        }))
                        .child(label)
                };
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(stepper("oui-slider-dec", "\u{2212}", -step, cx))
                    .child(div().flex_1().h(px(6.)).rounded(px(3.)).bg(c(theme::BG_RAISED())).child(div().h_full().w(relative(fraction)).rounded(px(3.)).bg(c(theme::ACCENT()))))
                    .child(stepper("oui-slider-inc", "+", step, cx))
                    .child(div().w(px(46.)).text_size(px(12.)).text_color(c(theme::TEXT())).child(format_number((value * 1e6).round() / 1e6)))
                    .into_any_element()
            }
            // ---- charts ----
            "BarChart" => self.ui_bar_chart(n),
            "LineChart" => self.ui_line_chart(n, false),
            "AreaChart" => self.ui_line_chart(n, true),
            "PieChart" => self.ui_pie_chart(n, false),
            "DonutChart" => self.ui_pie_chart(n, true),
            "RadarChart" => self.ui_radar_chart(n),
            "ScatterChart" => self.ui_scatter_chart(n),
            // Helper components used on their own, and anything the library does not have.
            "Series" | "Slice" | "Point" | "TabItem" | "AccordionItem" => {
                text(format!("{}: {}", n.component, n.args.iter().filter_map(Value::as_text).collect::<Vec<_>>().join(", ")), 11., theme::TEXT_FAINT()).into_any_element()
            }
            other => div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(8.))
                .rounded(px(6.))
                .border_1()
                .border_color(c(theme::BORDER()))
                .child(text(format!("Unknown component {other}"), 11., theme::TEXT_FAINT()))
                .children(n.args.iter().map(|a| self.ui_value(ctx, a, cx)))
                .into_any_element(),
        }
    }

    /// A picture: downloaded in the background the first time it is seen, then drawn.
    fn ui_image(&self, n: &Node, uid: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        const MAX_PICTURES: usize = 64;
        let (src, alt) = (n.str(0).unwrap_or_default(), n.str(1));
        let openable = safe_url(&src);
        if self.images.borrow().get(&src).is_none() && self.images.borrow().len() < MAX_PICTURES && !src.is_empty() {
            self.images.borrow_mut().insert(src.clone(), super::ImageState::Loading);
            let address = src.clone();
            let task = crate::runtime::spawn(cx, async move { ide_agent::fetch_image(&address).await });
            let key = src.clone();
            cx.spawn(async move |this, cx| {
                let outcome = match task.await {
                    Ok(Ok(img)) => {
                        let format = match img.kind {
                            ide_agent::ImageKind::Png => gpui::ImageFormat::Png,
                            ide_agent::ImageKind::Jpeg => gpui::ImageFormat::Jpeg,
                            ide_agent::ImageKind::Gif => gpui::ImageFormat::Gif,
                            ide_agent::ImageKind::Webp => gpui::ImageFormat::Webp,
                            ide_agent::ImageKind::Bmp => gpui::ImageFormat::Bmp,
                            ide_agent::ImageKind::Tiff => gpui::ImageFormat::Tiff,
                            ide_agent::ImageKind::Svg => gpui::ImageFormat::Svg,
                        };
                        let bytes = if format == gpui::ImageFormat::Svg { crate::icon_theme::fix_svg_colors(img.bytes) } else { img.bytes };
                        super::ImageState::Ready(std::sync::Arc::new(gpui::Image::from_bytes(format, bytes)))
                    }
                    Ok(Err(e)) => super::ImageState::Failed(e),
                    Err(e) => super::ImageState::Failed(e.to_string()),
                };
                this.update(cx, |this, cx| {
                    this.images.borrow_mut().insert(key, outcome);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        let state = self.images.borrow().get(&src).cloned();
        let frame = |content: gpui::AnyElement| {
            let mut d = div().id(("oui-image", uid)).flex().flex_col().gap(px(3.)).min_w_0().child(content);
            if openable {
                let src = src.clone();
                d = d.hover(|s| s.cursor_pointer()).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&src)));
            }
            d.children(alt.clone().filter(|a| !a.is_empty()).map(|a| text(a, 10.5, theme::TEXT_FAINT()))).into_any_element()
        };
        match state {
            Some(super::ImageState::Ready(image)) => frame(gpui::img(image).max_w(px(480.)).max_h(px(320.)).rounded(px(6.)).into_any_element()),
            Some(super::ImageState::Failed(why)) => frame(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p(px(10.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(c(theme::BORDER()))
                    .bg(c(theme::BG()))
                    .child(text(format!("Image could not be loaded: {why}"), 11.5, theme::TEXT_MUTED()))
                    .child(text(src.chars().take(120).collect::<String>(), 10.5, theme::TEXT_FAINT()))
                    .into_any_element(),
            ),
            _ => frame(
                div()
                    .h(px(90.))
                    .w_full()
                    .rounded(px(6.))
                    .bg(c(theme::BG_RAISED()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(text("Loading image...", 11.5, theme::TEXT_FAINT()))
                    .into_any_element(),
            ),
        }
    }

    fn ui_tag(&self, label: &str, variant: &str) -> gpui::AnyElement {
        let color = variant_color(variant);
        div().px(px(8.)).h(px(20.)).flex().items_center().rounded(px(10.)).bg(alpha(color, 0x26)).text_size(px(11.)).text_color(c(if variant == "neutral" { theme::TEXT() } else { color })).child(label.to_string()).into_any_element()
    }

    fn ui_list_item(&self, n: &Node) -> gpui::AnyElement {
        div().flex().flex_col().child(text(n.str(0).unwrap_or_default(), 12.5, theme::TEXT())).children(n.str(1).map(|s| text(s, 11.5, theme::TEXT_MUTED()))).into_any_element()
    }

    fn ui_button(&self, n: &Node, uid: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let label = n.str(0).unwrap_or_else(|| "Button".into());
        let message = n.str(1).unwrap_or_else(|| label.clone());
        let primary = n.str(2).map(|v| !v.eq_ignore_ascii_case("secondary")).unwrap_or(true);
        div()
            .id(("oui-button", uid))
            .px(px(12.))
            .h(px(26.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .text_size(px(12.5))
            .bg(c(if primary { theme::ACCENT() } else { theme::BG_RAISED() }))
            .text_color(c(if primary { 0x101216 } else { theme::TEXT() }))
            .hover(|s| s.opacity(0.85).cursor_pointer())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.send_ui_message(message.clone(), cx)))
            .child(label)
            .into_any_element()
    }

    /// The text box for an input, created on first use.
    fn ui_field(&self, key: &str, placeholder: String, cx: &mut Context<Self>) -> Entity<TextField> {
        let mut ui = self.ui.borrow_mut();
        ui.fields.entry(key.to_string()).or_insert_with(|| cx.new(|cx| TextField::new("", &placeholder, cx))).clone()
    }

    fn ui_form_control(&self, ctx: &Ctx, n: &Node, cx: &mut Context<Self>) -> gpui::AnyElement {
        let input = n.arg(1).map(|v| self.ui_value(ctx, v, cx));
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(text(n.str(0).unwrap_or_default(), 12., theme::TEXT_MUTED()))
            .children(input)
            .children(n.str(2).map(|h| text(h, 10.5, theme::TEXT_FAINT())))
            .into_any_element()
    }

    /// Current value of every input inside `n`, as (name, value).
    fn form_values(&self, ctx: &Ctx, n: &Node, cx: &App, out: &mut Vec<(String, String)>) {
        let visit = |v: &Value, out: &mut Vec<(String, String)>| {
            if let Value::Node(node) = v {
                self.form_values(ctx, node, cx, out);
            }
        };
        match n.component.as_str() {
            "Input" | "TextArea" => {
                let key = self.ui_key(ctx, n);
                let value = self.ui.borrow().fields.get(&key).map(|f| f.read(cx).text().to_string()).unwrap_or_default();
                out.push((n.str(0).unwrap_or_default(), value));
            }
            "Select" | "RadioGroup" => {
                let key = self.ui_key(ctx, n);
                out.push((n.str(0).unwrap_or_default(), self.ui.borrow().values.get(&key).cloned().unwrap_or_default()));
            }
            "CheckBox" | "Switch" => {
                let key = self.ui_key(ctx, n);
                let on = self.ui.borrow().values.get(&key).map(|v| v == "true").unwrap_or_else(|| n.bool(2).unwrap_or(false));
                out.push((n.str(0).unwrap_or_default(), on.to_string()));
            }
            "Slider" => {
                let key = self.ui_key(ctx, n);
                let value = self.ui.borrow().values.get(&key).cloned().or_else(|| n.num(3).or(n.num(1)).map(format_number)).unwrap_or_default();
                out.push((n.str(0).unwrap_or_default(), value));
            }
            _ => n.args.iter().for_each(|a| match a {
                Value::List(items) => items.iter().for_each(|i| visit(i, out)),
                other => visit(other, out),
            }),
        }
    }

    fn ui_form(&self, ctx: &Ctx, n: &Node, _key: &str, uid: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let label = n.str(1).unwrap_or_else(|| "Submit".into());
        let name = n.str(2).unwrap_or_else(|| "Form".into());
        let mut values = Vec::new();
        self.form_values(ctx, n, cx, &mut values);
        // Fixed, owned copies for the click handler; values are re-read at click time.
        let form = n.clone();
        let prefix = ctx.prefix.to_string();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .children(self.ui_children(ctx, n, 0, cx))
            .child(
                div()
                    .id(("oui-submit", uid))
                    .px(px(14.))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(c(theme::ACCENT()))
                    .text_color(c(0x101216))
                    .text_size(px(12.5))
                    .hover(|s| s.opacity(0.85).cursor_pointer())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let mono: SharedString = SharedString::default();
                        let ctx = Ctx { prefix: &prefix, mono: &mono };
                        let mut values = Vec::new();
                        this.form_values(&ctx, &form, cx, &mut values);
                        let fields: Vec<String> = values.into_iter().map(|(k, v)| format!("{k} = {v}")).collect();
                        this.send_ui_message(format!("{name} submitted: {}", if fields.is_empty() { "(no fields)".to_string() } else { fields.join("; ") }), cx);
                    }))
                    .child(label),
            )
            .into_any_element()
    }

    fn ui_table(&self, ctx: &Ctx, n: &Node, cx: &mut Context<Self>) -> gpui::AnyElement {
        let cols = n.nodes(0);
        let rows: Vec<&Value> = n.list(1);
        let width = cols.len().max(rows.iter().map(|r| if let Value::List(c) = r { c.len() } else { 1 }).max().unwrap_or(0));
        let align = |i: usize| cols.get(i).and_then(|c| c.str(1)).unwrap_or_default();
        let cell = |content: gpui::AnyElement, i: usize| {
            let d = div().flex_1().min_w_0().px(px(8.)).py(px(5.)).text_size(px(12.5));
            match align(i).as_str() {
                "right" => d.flex().justify_end().child(content),
                "center" => d.flex().justify_center().child(content),
                _ => d.child(content),
            }
        };
        let header = div().flex().flex_row().bg(c(theme::BG_RAISED())).children((0..width).map(|i| {
            let label = cols.get(i).and_then(|c| c.str(0)).unwrap_or_default();
            cell(text(label, 11.5, theme::TEXT_MUTED()).font_weight(gpui::FontWeight::SEMIBOLD).into_any_element(), i)
        }));
        let body = rows.into_iter().map(|row| {
            let cells: Vec<&Value> = match row {
                Value::List(items) => items.iter().collect(),
                other => vec![other],
            };
            div().flex().flex_row().border_t_1().border_color(c(theme::BORDER())).children((0..width).map(|i| {
                let content = match cells.get(i) {
                    Some(v) => self.ui_value(ctx, v, cx),
                    None => div().into_any_element(),
                };
                cell(content, i)
            }))
        });
        div().flex().flex_col().rounded(px(6.)).border_1().border_color(c(theme::BORDER())).overflow_hidden().child(header).children(body).into_any_element()
    }

    // ---- charts ----

    fn chart_frame(&self, title: Option<String>, legend: Vec<(String, u32)>, body: gpui::AnyElement) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(title.map(|t| text(t, 12.5, theme::TEXT()).font_weight(gpui::FontWeight::SEMIBOLD)))
            .child(body)
            .children((!legend.is_empty()).then(|| {
                div().flex().flex_row().flex_wrap().gap(px(10.)).children(legend.into_iter().map(|(label, color)| {
                    div().flex().flex_row().items_center().gap(px(5.)).child(div().w(px(9.)).h(px(9.)).rounded(px(2.)).bg(c(color))).child(text(label, 11., theme::TEXT_MUTED()))
                }))
            }))
            .into_any_element()
    }

    /// Labels under a chart; long label lists are thinned out so they stay readable.
    fn axis_labels(labels: &[String]) -> gpui::AnyElement {
        let every = labels.len().div_ceil(8).max(1);
        div()
            .flex()
            .flex_row()
            .children(labels.iter().enumerate().map(|(i, l)| div().flex_1().min_w_0().truncate().text_size(px(10.5)).text_color(c(theme::TEXT_MUTED())).child(if i % every == 0 { l.clone() } else { String::new() })))
            .into_any_element()
    }

    fn ui_bar_chart(&self, n: &Node) -> gpui::AnyElement {
        let labels = n.strings(0);
        let series = series_of(n, 1);
        let (lo, hi) = value_range(series.iter().flat_map(|(_, v)| v.iter().copied()));
        let height = 130.0f32;
        let count = labels.len().max(series.iter().map(|(_, v)| v.len()).max().unwrap_or(0));
        let zero = if hi > lo { ((0.0 - lo) / (hi - lo)) as f32 } else { 0. };
        let groups = (0..count).map(|i| {
            div().flex_1().min_w_0().h(px(height)).flex().flex_row().items_end().justify_center().gap(px(2.)).children(series.iter().enumerate().map(|(si, (_, vals))| {
                let v = vals.get(i).copied().unwrap_or(0.);
                let frac = if hi > lo { ((v - lo) / (hi - lo)) as f32 - zero } else { 0. };
                // Negative values hang below the zero line; they are drawn as short stubs for simplicity.
                div().flex_1().max_w(px(28.)).h(px((frac.abs() * height).max(1.))).rounded_t(px(3.)).bg(c(if v < 0. { theme::ERROR() } else { series_color(si) }))
            }))
        });
        let plot = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .child(div().w(px(34.)).h(px(height)).flex().flex_col().justify_between().text_size(px(10.)).text_color(c(theme::TEXT_FAINT())).child(format_number(hi)).child(format_number(lo)))
                    .child(div().flex_1().flex().flex_row().gap(px(6.)).border_b_1().border_color(c(theme::BORDER())).children(groups)),
            )
            .child(div().pl(px(40.)).child(Self::axis_labels(&labels)))
            .into_any_element();
        self.chart_frame(n.str(2), series.iter().enumerate().map(|(i, (l, _))| (l.clone(), series_color(i))).collect(), plot)
    }

    fn ui_line_chart(&self, n: &Node, filled: bool) -> gpui::AnyElement {
        let labels = n.strings(0);
        let series = series_of(n, 1);
        let (lo, hi) = value_range(series.iter().flat_map(|(_, v)| v.iter().copied()));
        let points = labels.len().max(series.iter().map(|(_, v)| v.len()).max().unwrap_or(0)).max(2);
        let data: Vec<Vec<f64>> = series.iter().map(|(_, v)| v.clone()).collect();
        let height = 140.0f32;
        let plot = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let (w, h) = (f32::from(bounds.size.width).max(1.), f32::from(bounds.size.height).max(1.));
                let at = |i: usize, v: f64| {
                    let x = if points > 1 { i as f32 / (points - 1) as f32 } else { 0. };
                    let y = if hi > lo { ((v - lo) / (hi - lo)) as f32 } else { 0. };
                    point(bounds.left() + px(x * w), bounds.top() + px((1. - y) * (h - 2.) + 1.))
                };
                // Grid.
                for g in 0..=2 {
                    let y = bounds.top() + px(h * g as f32 / 2.);
                    let mut b = PathBuilder::stroke(px(1.));
                    b.move_to(point(bounds.left(), y.min(bounds.bottom() - px(0.5))));
                    b.line_to(point(bounds.right(), y.min(bounds.bottom() - px(0.5))));
                    if let Ok(path) = b.build() {
                        window.paint_path(path, c(theme::BORDER()));
                    }
                }
                for (si, values) in data.iter().enumerate() {
                    if values.is_empty() {
                        continue;
                    }
                    let color = series_color(si);
                    if filled {
                        let mut b = PathBuilder::fill();
                        b.move_to(point(at(0, 0.).x, bounds.bottom()));
                        for (i, v) in values.iter().enumerate() {
                            b.line_to(at(i, *v));
                        }
                        b.line_to(point(at(values.len() - 1, 0.).x, bounds.bottom()));
                        b.close();
                        if let Ok(path) = b.build() {
                            window.paint_path(path, alpha(color, 0x33));
                        }
                    }
                    let mut b = PathBuilder::stroke(px(2.));
                    for (i, v) in values.iter().enumerate() {
                        if i == 0 {
                            b.move_to(at(i, *v));
                        } else {
                            b.line_to(at(i, *v));
                        }
                    }
                    if let Ok(path) = b.build() {
                        window.paint_path(path, c(color));
                    }
                    for (i, v) in values.iter().enumerate() {
                        let p = at(i, *v);
                        window.paint_quad(gpui::fill(gpui::Bounds::new(point(p.x - px(2.5), p.y - px(2.5)), gpui::size(px(5.), px(5.))), c(color)));
                    }
                }
            },
        )
        .w_full()
        .h(px(height));
        let body = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .child(div().w(px(34.)).h(px(height)).flex().flex_col().justify_between().text_size(px(10.)).text_color(c(theme::TEXT_FAINT())).child(format_number(hi)).child(format_number(lo)))
                    .child(div().flex_1().child(plot)),
            )
            .child(div().pl(px(40.)).child(Self::axis_labels(&labels)))
            .into_any_element();
        self.chart_frame(n.str(2), series.iter().enumerate().map(|(i, (l, _))| (l.clone(), series_color(i))).collect(), body)
    }

    fn ui_pie_chart(&self, n: &Node, donut: bool) -> gpui::AnyElement {
        let slices: Vec<(String, f64)> = n.nodes(0).into_iter().filter(|s| s.component == "Slice").map(|s| (s.str(0).unwrap_or_default(), s.num(1).unwrap_or(0.).max(0.))).collect();
        let total: f64 = slices.iter().map(|(_, v)| v).sum();
        let values: Vec<f64> = slices.iter().map(|(_, v)| *v).collect();
        let size = 140.0f32;
        let plot = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let centre = bounds.center();
                let radius = f32::from(bounds.size.width).min(f32::from(bounds.size.height)) / 2. - 1.;
                if total <= 0. {
                    return;
                }
                let mut start = -std::f32::consts::FRAC_PI_2;
                for (i, v) in values.iter().enumerate() {
                    let sweep = (*v / total) as f32 * std::f32::consts::TAU;
                    if sweep <= 0. {
                        continue;
                    }
                    let steps = ((sweep.to_degrees() / 3.).ceil() as usize).max(1);
                    let mut b = PathBuilder::fill();
                    b.move_to(centre);
                    for s in 0..=steps {
                        let a = start + sweep * s as f32 / steps as f32;
                        b.line_to(point(centre.x + px(radius * a.cos()), centre.y + px(radius * a.sin())));
                    }
                    b.close();
                    if let Ok(path) = b.build() {
                        window.paint_path(path, c(series_color(i)));
                    }
                    start += sweep;
                }
                if donut {
                    let mut b = PathBuilder::fill();
                    let hole = radius * 0.55;
                    for s in 0..=72 {
                        let a = std::f32::consts::TAU * s as f32 / 72.;
                        let p = point(centre.x + px(hole * a.cos()), centre.y + px(hole * a.sin()));
                        if s == 0 {
                            b.move_to(p);
                        } else {
                            b.line_to(p);
                        }
                    }
                    b.close();
                    if let Ok(path) = b.build() {
                        window.paint_path(path, c(theme::BG_SIDEBAR()));
                    }
                }
            },
        )
        .w(px(size))
        .h(px(size))
        .flex_shrink_0();
        let legend = div().flex().flex_col().gap(px(3.)).justify_center().children(slices.iter().enumerate().map(|(i, (label, v))| {
            let pct = if total > 0. { v / total * 100. } else { 0. };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(div().w(px(9.)).h(px(9.)).rounded(px(2.)).bg(c(series_color(i))))
                .child(text(format!("{label}  {}  ({:.0}%)", format_number(*v), pct), 11.5, theme::TEXT_MUTED()))
        }));
        self.chart_frame(n.str(1), Vec::new(), div().flex().flex_row().gap(px(14.)).items_start().flex_wrap().child(plot).child(legend).into_any_element())
    }

    fn ui_radar_chart(&self, n: &Node) -> gpui::AnyElement {
        let labels = n.strings(0);
        let series = series_of(n, 1);
        let (_, hi) = value_range(series.iter().flat_map(|(_, v)| v.iter().copied()));
        let axes = labels.len().max(series.iter().map(|(_, v)| v.len()).max().unwrap_or(0)).max(3);
        let data: Vec<Vec<f64>> = series.iter().map(|(_, v)| v.clone()).collect();
        let size = 170.0f32;
        let plot = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let centre = bounds.center();
                let radius = f32::from(bounds.size.width).min(f32::from(bounds.size.height)) / 2. - 6.;
                let at = |axis: usize, frac: f32| {
                    let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * axis as f32 / axes as f32;
                    point(centre.x + px(radius * frac * a.cos()), centre.y + px(radius * frac * a.sin()))
                };
                for ring in 1..=4 {
                    let mut b = PathBuilder::stroke(px(1.));
                    for axis in 0..=axes {
                        let p = at(axis % axes, ring as f32 / 4.);
                        if axis == 0 {
                            b.move_to(p);
                        } else {
                            b.line_to(p);
                        }
                    }
                    if let Ok(path) = b.build() {
                        window.paint_path(path, c(theme::BORDER()));
                    }
                }
                for axis in 0..axes {
                    let mut b = PathBuilder::stroke(px(1.));
                    b.move_to(centre);
                    b.line_to(at(axis, 1.));
                    if let Ok(path) = b.build() {
                        window.paint_path(path, c(theme::BORDER()));
                    }
                }
                for (si, values) in data.iter().enumerate() {
                    let frac = |i: usize| if hi > 0. { (values.get(i).copied().unwrap_or(0.) / hi).clamp(0., 1.) as f32 } else { 0. };
                    let mut fill = PathBuilder::fill();
                    let mut line = PathBuilder::stroke(px(2.));
                    for axis in 0..axes {
                        let p = at(axis, frac(axis));
                        if axis == 0 {
                            fill.move_to(p);
                            line.move_to(p);
                        } else {
                            fill.line_to(p);
                            line.line_to(p);
                        }
                    }
                    fill.close();
                    line.line_to(at(0, frac(0)));
                    if let Ok(path) = fill.build() {
                        window.paint_path(path, alpha(series_color(si), 0x33));
                    }
                    if let Ok(path) = line.build() {
                        window.paint_path(path, c(series_color(si)));
                    }
                }
            },
        )
        .w(px(size))
        .h(px(size))
        .flex_shrink_0();
        let caption = text(format!("Axes, clockwise from the top: {}", labels.join(", ")), 10.5, theme::TEXT_FAINT());
        self.chart_frame(n.str(2), series.iter().enumerate().map(|(i, (l, _))| (l.clone(), series_color(i))).collect(), div().flex().flex_col().gap(px(4.)).child(plot).child(caption).into_any_element())
    }

    fn ui_scatter_chart(&self, n: &Node) -> gpui::AnyElement {
        let points: Vec<(f64, f64, String)> = n.nodes(0).into_iter().filter(|p| p.component == "Point").map(|p| (p.num(0).unwrap_or(0.), p.num(1).unwrap_or(0.), p.str(2).unwrap_or_default())).collect();
        let (x0, x1) = {
            let (lo, hi) = (points.iter().map(|p| p.0).fold(f64::INFINITY, f64::min), points.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max));
            if points.is_empty() || (hi - lo).abs() < f64::EPSILON { (lo.min(0.), lo.min(0.) + 1.) } else { (lo, hi) }
        };
        let (y0, y1) = {
            let (lo, hi) = (points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min), points.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max));
            if points.is_empty() || (hi - lo).abs() < f64::EPSILON { (lo.min(0.), lo.min(0.) + 1.) } else { (lo, hi) }
        };
        let dots = points.iter().map(|(x, y, label)| {
            let fx = (((x - x0) / (x1 - x0)) as f32).clamp(0., 1.) * 0.96 + 0.02;
            let fy = (1. - ((y - y0) / (y1 - y0)) as f32).clamp(0., 1.) * 0.96 + 0.02;
            let _ = label;
            div().absolute().left(relative(fx)).top(relative(fy)).ml(px(-4.)).mt(px(-4.)).w(px(8.)).h(px(8.)).rounded(px(4.)).bg(c(series_color(0)))
        });
        let labelled: Vec<String> = points.iter().filter(|p| !p.2.is_empty()).map(|p| format!("{} ({}, {})", p.2, format_number(p.0), format_number(p.1))).take(8).collect();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().relative().w_full().h(px(150.)).rounded(px(4.)).border_1().border_color(c(theme::BORDER())).bg(c(theme::BG())).children(dots))
            .child(text(format!("x: {} to {}   y: {} to {}", format_number(x0), format_number(x1), format_number(y0), format_number(y1)), 10.5, theme::TEXT_FAINT()))
            .children((!labelled.is_empty()).then(|| text(labelled.join("  \u{b7}  "), 10.5, theme::TEXT_MUTED())))
            .into_any_element();
        self.chart_frame(n.str(1), Vec::new(), body)
    }
}
