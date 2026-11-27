//! A small native renderer for the HTML of preview frames. There is no web view in the application,
//! so this draws the common document subset itself: headings, paragraphs, lists, tables, code,
//! quotes, links, images (data and local files) and inline `color` / `background` / bold / italic
//! styles. Scripts and style sheets are ignored; external pictures are never fetched (PSP's
//! `allowExternalUrls` is off). The preview's "Open in browser" button shows the page in full.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{div, prelude::*, px, Image, ImageFormat, SharedString};

use crate::markdown::{styled, Inline, Style};
use crate::theme::{self, c};

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Text(String),
    Element { tag: String, attrs: Vec<(String, String)>, children: Vec<Node> },
}

impl Node {
    fn attr(&self, name: &str) -> Option<&str> {
        match self {
            Node::Element { attrs, .. } => attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()),
            Node::Text(_) => None,
        }
    }
}

/// A parsed page together with the pictures it refers to.
pub struct Doc {
    pub nodes: Vec<Node>,
    images: HashMap<String, Arc<Image>>,
}

const VOID: &[&str] = &["br", "hr", "img", "meta", "link", "input", "area", "base", "col", "embed", "source", "track", "wbr"];
const SKIPPED: &[&str] = &["script", "style", "head", "title", "template", "noscript"];
const BLOCKS: &[&str] = &[
    "p", "div", "ul", "ol", "li", "table", "tr", "blockquote", "pre", "h1", "h2", "h3", "h4", "h5", "h6", "hr", "section", "article", "header", "footer", "nav", "aside",
    "main", "figure", "form", "dl", "dt", "dd",
];

fn entity(name: &str) -> Option<String> {
    let named = match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{a0}",
        "copy" => "\u{a9}",
        "reg" => "\u{ae}",
        "mdash" => "\u{2014}",
        "ndash" => "\u{2013}",
        "hellip" => "\u{2026}",
        "laquo" => "\u{ab}",
        "raquo" => "\u{bb}",
        "bull" => "\u{2022}",
        "middot" => "\u{b7}",
        "times" => "\u{d7}",
        "rarr" => "\u{2192}",
        "larr" => "\u{2190}",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_string());
    }
    let digits = name.strip_prefix('#')?;
    let code = match digits.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => digits.parse().ok()?,
    };
    char::from_u32(code).map(String::from)
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match rest.find(';').filter(|e| *e <= 10).and_then(|e| entity(&rest[1..e]).map(|s| (e, s))) {
            Some((end, s)) => {
                out.push_str(&s);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn parse_attrs(tag: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let chars: Vec<char> = tag.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == '/') {
            i += 1;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() && chars[i] != '=' && chars[i] != '/' {
            i += 1;
        }
        let name: String = chars[start..i].iter().collect::<String>().to_ascii_lowercase();
        if name.is_empty() {
            break;
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < chars.len() && chars[i] == '=' {
            i += 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            if i < chars.len() && (chars[i] == '"' || chars[i] == '\'') {
                let quote = chars[i];
                i += 1;
                while i < chars.len() && chars[i] != quote {
                    value.push(chars[i]);
                    i += 1;
                }
                i += 1;
            } else {
                while i < chars.len() && !chars[i].is_whitespace() {
                    value.push(chars[i]);
                    i += 1;
                }
            }
        }
        attrs.push((name, decode_entities(&value)));
    }
    attrs
}

/// Parse `html` tolerantly into a tree: unknown tags are kept, unclosed tags are closed at the end,
/// stray end tags are ignored.
pub fn parse(html: &str) -> Vec<Node> {
    struct Open {
        tag: String,
        attrs: Vec<(String, String)>,
        children: Vec<Node>,
    }
    let mut stack: Vec<Open> = vec![Open { tag: String::new(), attrs: Vec::new(), children: Vec::new() }];
    fn close_top(stack: &mut Vec<Open>) {
        if stack.len() > 1 {
            let done = stack.pop().unwrap();
            let node = Node::Element { tag: done.tag, attrs: done.attrs, children: done.children };
            stack.last_mut().unwrap().children.push(node);
        }
    }
    let lower = html.to_ascii_lowercase();
    let mut i = 0;
    while i < html.len() {
        let Some(lt) = html[i..].find('<').map(|p| p + i) else {
            let text = decode_entities(&html[i..]);
            stack.last_mut().unwrap().children.push(Node::Text(text));
            break;
        };
        if lt > i {
            stack.last_mut().unwrap().children.push(Node::Text(decode_entities(&html[i..lt])));
        }
        if html[lt..].starts_with("<!--") {
            i = html[lt..].find("-->").map_or(html.len(), |p| lt + p + 3);
            continue;
        }
        let Some(gt) = html[lt..].find('>').map(|p| p + lt) else {
            stack.last_mut().unwrap().children.push(Node::Text(decode_entities(&html[lt..])));
            break;
        };
        let inner = &html[lt + 1..gt];
        i = gt + 1;
        if inner.starts_with('!') || inner.starts_with('?') {
            continue;
        }
        if let Some(end) = inner.strip_prefix('/') {
            let tag = end.trim().to_ascii_lowercase();
            if stack.iter().skip(1).any(|o| o.tag == tag) {
                while stack.len() > 1 {
                    let was = stack.last().unwrap().tag == tag;
                    close_top(&mut stack);
                    if was {
                        break;
                    }
                }
            }
            continue;
        }
        let name_end = inner.find(|ch: char| ch.is_whitespace() || ch == '/').unwrap_or(inner.len());
        let tag = inner[..name_end].to_ascii_lowercase();
        if tag.is_empty() {
            continue;
        }
        let attrs = parse_attrs(&inner[name_end..]);
        if SKIPPED.contains(&tag.as_str()) && !inner.ends_with('/') {
            // Drop everything up to the matching end tag.
            let close = format!("</{tag}");
            i = lower[i..].find(&close).and_then(|p| html[i + p..].find('>').map(|g| i + p + g + 1)).unwrap_or(html.len());
            continue;
        }
        // Implied end tags: a new block closes an open paragraph, a new item closes the previous one.
        let top = stack.last().map(|o| o.tag.clone()).unwrap_or_default();
        let implied = (top == "p" && BLOCKS.contains(&tag.as_str()))
            || (top == "li" && tag == "li")
            || ((top == "td" || top == "th") && (tag == "td" || tag == "th" || tag == "tr"))
            || (top == "tr" && tag == "tr")
            || ((top == "dt" || top == "dd") && (tag == "dt" || tag == "dd"));
        if implied {
            close_top(&mut stack);
            if matches!(tag.as_str(), "tr") && stack.last().is_some_and(|o| o.tag == "tr") {
                close_top(&mut stack);
            }
        }
        if VOID.contains(&tag.as_str()) || inner.ends_with('/') {
            stack.last_mut().unwrap().children.push(Node::Element { tag, attrs, children: Vec::new() });
        } else {
            stack.push(Open { tag, attrs, children: Vec::new() });
        }
    }
    while stack.len() > 1 {
        close_top(&mut stack);
    }
    stack.pop().unwrap().children
}

fn named_color(name: &str) -> Option<u32> {
    Some(match name {
        "black" => 0x000000,
        "white" => 0xffffff,
        "red" => 0xe5484d,
        "green" => 0x3fb950,
        "blue" => 0x4c8dff,
        "yellow" => 0xe5c07b,
        "orange" => 0xf0883e,
        "purple" => 0xb083f0,
        "gray" | "grey" => 0x8b94a4,
        "silver" => 0xc0c0c0,
        "teal" => 0x2ea8a0,
        "navy" => 0x1f3a8a,
        "pink" => 0xf06fa8,
        _ => return None,
    })
}

fn css_color(value: &str) -> Option<u32> {
    let v = value.trim().to_ascii_lowercase();
    ide_core::uitheme::parse_color(&v).filter(|c| *c <= 0xffffff).or_else(|| named_color(&v))
}

/// The inline-affecting declarations of a `style="..."` attribute.
fn apply_style_attr(style: &mut Style, css: &str) {
    for decl in css.split(';') {
        let Some((k, v)) = decl.split_once(':') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase());
        match k.as_str() {
            "color" => style.color = css_color(&v).or(style.color),
            "background" | "background-color" => style.bg = css_color(&v).or(style.bg),
            "font-weight" => style.bold = v == "bold" || v == "bolder" || v.parse::<u32>().is_ok_and(|w| w >= 600),
            "font-style" => style.italic = v == "italic" || v == "oblique",
            "text-decoration" | "text-decoration-line" => {
                style.underline |= v.contains("underline");
                style.strike |= v.contains("line-through");
            }
            _ => {}
        }
    }
}

fn text_of(nodes: &[Node]) -> String {
    let mut out = String::new();
    for n in nodes {
        match n {
            Node::Text(t) => out.push_str(t),
            Node::Element { tag, children, .. } => {
                if tag == "br" {
                    out.push('\n');
                } else {
                    out.push_str(&text_of(children));
                }
            }
        }
    }
    out
}

impl Doc {
    /// Parse `html` and load the pictures it embeds (`data:` URIs and files next to the page).
    pub fn new(html: &str, base: Option<PathBuf>) -> Doc {
        let nodes = parse(html);
        let mut srcs = Vec::new();
        fn collect(nodes: &[Node], out: &mut Vec<String>) {
            for n in nodes {
                if let Node::Element { tag, children, .. } = n {
                    if tag == "img" {
                        if let Some(src) = n.attr("src") {
                            out.push(src.to_string());
                        }
                    }
                    collect(children, out);
                }
            }
        }
        collect(&nodes, &mut srcs);
        let mut images = HashMap::new();
        for src in srcs.into_iter().take(64) {
            if images.contains_key(&src) {
                continue;
            }
            if let Some(image) = load_image(&src, base.as_deref()) {
                images.insert(src, image);
            }
        }
        Doc { nodes, images }
    }

    /// The page as elements. `mono` is the code font.
    pub fn render(&self, mono: SharedString) -> gpui::Div {
        let ctx = Ctx { images: &self.images, mono };
        div().flex().flex_col().gap(px(8.)).children(ctx.blocks(&self.nodes, Style::default(), 0))
    }
}

fn load_image(src: &str, base: Option<&Path>) -> Option<Arc<Image>> {
    let bytes = if src.starts_with("data:") {
        ide_agent::decode_data_uri(src).ok()?
    } else if src.contains("://") && !src.starts_with("file://") {
        return None; // external pictures are never fetched
    } else {
        let path = match ide_lsp::uri_str_to_path(src) {
            Some(p) if src.starts_with("file://") => p,
            _ => {
                let p = PathBuf::from(src);
                if p.is_absolute() { p } else { base?.join(p) }
            }
        };
        if std::fs::metadata(&path).ok()?.len() > ide_agent::MAX_IMAGE_BYTES as u64 {
            return None;
        }
        std::fs::read(path).ok()?
    };
    let format = match ide_agent::sniff(&bytes)? {
        ide_agent::ImageKind::Png => ImageFormat::Png,
        ide_agent::ImageKind::Jpeg => ImageFormat::Jpeg,
        ide_agent::ImageKind::Gif => ImageFormat::Gif,
        ide_agent::ImageKind::Webp => ImageFormat::Webp,
        ide_agent::ImageKind::Bmp => ImageFormat::Bmp,
        ide_agent::ImageKind::Tiff => ImageFormat::Tiff,
        ide_agent::ImageKind::Svg => ImageFormat::Svg,
    };
    let bytes = if format == ImageFormat::Svg { crate::icon_theme::fix_svg_colors(bytes) } else { bytes };
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

struct Ctx<'a> {
    images: &'a HashMap<String, Arc<Image>>,
    mono: SharedString,
}

impl Ctx<'_> {
    /// Block-level content of `nodes`: runs of inline content become paragraphs, block elements their
    /// own boxes.
    fn blocks(&self, nodes: &[Node], style: Style, depth: usize) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        let mut inline = Inline::default();
        let flush = |inline: &mut Inline, out: &mut Vec<gpui::AnyElement>, size: f32| {
            let done = std::mem::take(inline);
            if !done.is_empty() {
                out.push(div().text_size(px(size)).text_color(c(theme::TEXT())).child(styled(done, out.len())).into_any_element());
            }
        };
        for node in nodes {
            match node {
                Node::Text(t) => {
                    // Whitespace collapses; a leading space is dropped at the start of a paragraph.
                    let collapsed = t.split_whitespace().collect::<Vec<_>>().join(" ");
                    if collapsed.is_empty() {
                        if !t.is_empty() && !inline.text.is_empty() && !inline.text.ends_with(' ') {
                            inline.push(" ", style, None);
                        }
                        continue;
                    }
                    let mut text = collapsed;
                    if t.starts_with(char::is_whitespace) && !inline.text.is_empty() && !inline.text.ends_with(' ') {
                        text.insert(0, ' ');
                    }
                    if t.ends_with(char::is_whitespace) {
                        text.push(' ');
                    }
                    inline.push(&text, style, None);
                }
                Node::Element { tag, children, .. } => {
                    let tag = tag.as_str();
                    if !BLOCKS.contains(&tag) && tag != "img" && tag != "table" && tag != "body" && tag != "html" {
                        self.inline(node, style, &mut inline);
                        continue;
                    }
                    flush(&mut inline, &mut out, 13.);
                    let mut s = style;
                    if let Some(css) = node.attr("style") {
                        apply_style_attr(&mut s, css);
                    }
                    match tag {
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                            let size = match tag {
                                "h1" => 22.,
                                "h2" => 18.,
                                "h3" => 16.,
                                _ => 14.,
                            };
                            let mut heading = Inline::default();
                            self.inline_children(children, Style { bold: true, ..s }, &mut heading);
                            out.push(div().pt(px(4.)).text_size(px(size)).text_color(c(theme::TEXT())).child(styled(heading, out.len())).into_any_element());
                        }
                        "hr" => out.push(div().h(px(1.)).w_full().bg(c(theme::BORDER_STRONG())).into_any_element()),
                        "pre" => out.push(
                            div()
                                .px(px(10.))
                                .py(px(7.))
                                .rounded(px(6.))
                                .bg(c(theme::BG_SIDEBAR()))
                                .border_1()
                                .border_color(c(theme::BORDER()))
                                .font_family(self.mono.clone())
                                .text_size(px(12.))
                                .text_color(c(theme::TEXT()))
                                .child(text_of(children).trim_matches('\n').to_string())
                                .into_any_element(),
                        ),
                        "blockquote" => out.push(
                            div()
                                .pl(px(10.))
                                .border_l_2()
                                .border_color(c(theme::BORDER_STRONG()))
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .text_color(c(theme::TEXT_MUTED()))
                                .children(self.blocks(children, s, depth))
                                .into_any_element(),
                        ),
                        "ul" | "ol" => {
                            let mut n = node.attr("start").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
                            let mut items = Vec::new();
                            for item in children {
                                let Node::Element { tag: it, children: ic, .. } = item else { continue };
                                if it != "li" {
                                    continue;
                                }
                                let marker = if tag == "ol" {
                                    n += 1;
                                    format!("{}.", n - 1)
                                } else if depth > 0 {
                                    "\u{25E6}".to_string()
                                } else {
                                    "\u{2022}".to_string()
                                };
                                items.push(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap(px(6.))
                                        .child(div().w(px(20.)).flex_shrink_0().text_color(c(theme::TEXT_FAINT())).text_size(px(13.)).child(marker))
                                        .child(div().flex_1().min_w_0().flex().flex_col().gap(px(3.)).children(self.blocks(ic, s, depth + 1)))
                                        .into_any_element(),
                                );
                            }
                            out.push(div().pl(px(6. + depth as f32 * 10.)).flex().flex_col().gap(px(3.)).children(items).into_any_element());
                        }
                        "table" => out.push(self.table(children, s)),
                        "img" => {
                            let alt = node.attr("alt").unwrap_or("").to_string();
                            match node.attr("src").and_then(|src| self.images.get(src)) {
                                Some(image) => {
                                    let mut img = gpui::img(image.clone()).max_w_full().object_fit(gpui::ObjectFit::Contain);
                                    if let Some(w) = node.attr("width").and_then(|w| w.trim_end_matches("px").parse::<f32>().ok()) {
                                        img = img.w(px(w));
                                    }
                                    if let Some(h) = node.attr("height").and_then(|h| h.trim_end_matches("px").parse::<f32>().ok()) {
                                        img = img.h(px(h));
                                    }
                                    out.push(img.into_any_element());
                                }
                                None => out.push(div().text_size(px(12.)).text_color(c(theme::TEXT_FAINT())).child(format!("[image{}]", if alt.is_empty() { String::new() } else { format!(": {alt}") })).into_any_element()),
                            }
                        }
                        // A paragraph may hold pictures between its runs of text.
                        "p" => out.append(&mut self.blocks(children, s, depth)),
                        // div, section, body...: a box around its own blocks.
                        _ => {
                            let mut inner = self.blocks(children, s, depth);
                            if let Some(bg) = node.attr("style").and_then(|css| {
                                let mut probe = Style::default();
                                apply_style_attr(&mut probe, css);
                                probe.bg
                            }) {
                                out.push(div().p(px(6.)).rounded(px(4.)).bg(c(bg)).flex().flex_col().gap(px(6.)).children(inner).into_any_element());
                            } else {
                                out.append(&mut inner);
                            }
                        }
                    }
                }
            }
        }
        flush(&mut inline, &mut out, 13.);
        out
    }

    fn table(&self, children: &[Node], style: Style) -> gpui::AnyElement {
        fn rows<'n>(nodes: &'n [Node], out: &mut Vec<&'n [Node]>) {
            for n in nodes {
                if let Node::Element { tag, children, .. } = n {
                    match tag.as_str() {
                        "tr" => out.push(children),
                        "thead" | "tbody" | "tfoot" => rows(children, out),
                        _ => {}
                    }
                }
            }
        }
        let mut rs = Vec::new();
        rows(children, &mut rs);
        let rows: Vec<gpui::AnyElement> = rs
            .into_iter()
            .map(|cells| {
                div()
                    .flex()
                    .flex_row()
                    .children(cells.iter().filter_map(|cell| {
                        let Node::Element { tag, children, .. } = cell else { return None };
                        if tag != "td" && tag != "th" {
                            return None;
                        }
                        let mut inline = Inline::default();
                        self.inline_children(children, Style { bold: tag == "th" || style.bold, ..style }, &mut inline);
                        Some(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(8.))
                                .py(px(4.))
                                .border_1()
                                .border_color(c(theme::BORDER()))
                                .text_size(px(12.5))
                                .text_color(c(theme::TEXT()))
                                .child(styled(inline, 0))
                                .into_any_element(),
                        )
                    }))
                    .into_any_element()
            })
            .collect();
        div().flex().flex_col().children(rows).into_any_element()
    }

    fn inline_children(&self, nodes: &[Node], style: Style, out: &mut Inline) {
        for n in nodes {
            match n {
                Node::Text(t) => {
                    let collapsed = t.split_whitespace().collect::<Vec<_>>().join(" ");
                    if collapsed.is_empty() {
                        if !t.is_empty() && !out.text.is_empty() && !out.text.ends_with(' ') {
                            out.push(" ", style, None);
                        }
                        continue;
                    }
                    let mut text = collapsed;
                    if t.starts_with(char::is_whitespace) && !out.text.is_empty() && !out.text.ends_with(' ') {
                        text.insert(0, ' ');
                    }
                    if t.ends_with(char::is_whitespace) {
                        text.push(' ');
                    }
                    out.push(&text, style, None);
                }
                Node::Element { .. } => self.inline(n, style, out),
            }
        }
    }

    fn inline(&self, node: &Node, style: Style, out: &mut Inline) {
        let Node::Element { tag, children, .. } = node else { return };
        let mut s = style;
        match tag.as_str() {
            "b" | "strong" => s.bold = true,
            "i" | "em" | "cite" | "var" | "dfn" => s.italic = true,
            "u" | "ins" => s.underline = true,
            "s" | "strike" | "del" => s.strike = true,
            "code" | "kbd" | "samp" | "tt" => s.code = true,
            "mark" => s.bg = Some(0x5a4a1a),
            "br" => return out.push("\n", style, None),
            "img" => {
                let alt = node.attr("alt").unwrap_or("image");
                return out.push(&format!("[{alt}]"), style, None);
            }
            "a" => {
                if let Some(href) = node.attr("href") {
                    s.link = true;
                    let mut inner = Inline::default();
                    self.inline_children(children, s, &mut inner);
                    out.push(&inner.text, s, Some(href));
                    return;
                }
            }
            _ => {}
        }
        if let Some(css) = node.attr("style") {
            apply_style_attr(&mut s, css);
        }
        if let Some(color) = node.attr("color").and_then(css_color) {
            s.color = Some(color);
        }
        self.inline_children(children, s, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(nodes: &[Node]) -> Vec<String> {
        nodes.iter().filter_map(|n| if let Node::Element { tag, .. } = n { Some(tag.clone()) } else { None }).collect()
    }

    #[test]
    fn markup_is_parsed_tolerantly() {
        let nodes = parse("<!DOCTYPE html><html><head><title>t</title><style>p{}</style></head><body><h1 id=a class='x y'>Hi &amp; bye</h1><p>one<p>two<br>three<ul><li>a<li>b</ul><script>var x = '<p>';</script></body></html>");
        let Node::Element { children: html, .. } = &nodes[0] else { panic!("{nodes:?}") };
        assert_eq!(tags(html), ["body"], "head, title, style are dropped");
        let Node::Element { children: body, .. } = &html[0] else { panic!() };
        assert_eq!(tags(body), ["h1", "p", "p", "ul"], "an open paragraph ends where the next block starts: {body:?}");
        assert_eq!(body[0].attr("class"), Some("x y"));
        assert_eq!(text_of(match &body[0] { Node::Element { children, .. } => children, _ => unreachable!() }), "Hi & bye");
        let Node::Element { children: items, .. } = &body[3] else { panic!() };
        assert_eq!(tags(items), ["li", "li"]);
        assert_eq!(text_of(&body[2..3]), "two\nthree", "<br> is a line break");
    }

    #[test]
    fn entities_attributes_and_styles() {
        assert_eq!(decode_entities("a &lt; b &#65; &#x42; &unknown; &"), "a < b A B &unknown; &");
        let attrs = parse_attrs(r#" href="x?a=1&amp;b=2" disabled data-n='5' alt=plain"#);
        assert_eq!(attrs[0], ("href".to_string(), "x?a=1&b=2".to_string()));
        assert!(attrs.iter().any(|(k, v)| k == "disabled" && v.is_empty()) && attrs.iter().any(|(k, v)| k == "alt" && v == "plain"));
        let mut style = Style::default();
        apply_style_attr(&mut style, "color: #ff0000; font-weight:700; text-decoration: underline; background-color: blue");
        assert_eq!((style.color, style.bold, style.underline, style.bg), (Some(0xff0000), true, true, Some(0x4c8dff)));
    }

    #[test]
    fn stray_and_unclosed_tags_do_not_break_the_tree() {
        let nodes = parse("</div><b>bold <i>both</b> tail</i><p>open");
        assert_eq!(tags(&nodes), ["b", "p"]);
        assert!(parse("").is_empty());
        assert_eq!(parse("plain text"), vec![Node::Text("plain text".into())]);
    }
}
