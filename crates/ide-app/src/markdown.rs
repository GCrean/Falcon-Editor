//! Renders Markdown (language-server hover text) as GPUI elements: headings, paragraphs with bold /
//! italic / inline code / links, bullet and numbered lists, block quotes, fenced code and rules.
use gpui::{
    div, prelude::*, px, FontStyle, InteractiveText, FontWeight, HighlightStyle, SharedString, StyledText, UnderlineStyle,
};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::theme::{self, c};

/// Inline text with the style of each run of it.
#[derive(Default)]
pub(crate) struct Inline {
    pub(crate) text: String,
    runs: Vec<(std::ops::Range<usize>, Style)>,
    /// Clickable ranges and where they lead.
    links: Vec<(std::ops::Range<usize>, String)>,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Style {
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) code: bool,
    pub(crate) link: bool,
    pub(crate) strike: bool,
    pub(crate) underline: bool,
    /// Text and background colours (`0xRRGGBB`) from HTML styles.
    pub(crate) color: Option<u32>,
    pub(crate) bg: Option<u32>,
}

impl Inline {
    pub(crate) fn push(&mut self, s: &str, style: Style, url: Option<&str>) {
        if s.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(s);
        if let Some(url) = url {
            match self.links.last_mut() {
                Some((range, last)) if range.end == start && last == url => range.end = self.text.len(),
                _ => self.links.push((start..self.text.len(), url.to_string())),
            }
        }
        match self.runs.last_mut() {
            Some((range, last)) if *last == style => range.end = self.text.len(),
            _ => self.runs.push((start..self.text.len(), style)),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }
}

enum Block {
    Text { inline: Inline, heading: Option<u8>, indent: usize, marker: Option<String>, quote: bool },
    Code(String),
    Rule,
}

fn parse(markdown: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut cur = Inline::default();
    let mut style = Style::default();
    let mut url: Option<String> = None;
    let mut heading: Option<u8> = None;
    // One entry per open list: the next number for an ordered list, `None` for a bullet list.
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut pending_marker: Option<String> = None;
    let mut quote = 0usize;
    let mut code: Option<String> = None;

    fn flush(
        blocks: &mut Vec<Block>,
        cur: &mut Inline,
        heading: Option<u8>,
        indent: usize,
        marker: &mut Option<String>,
        quote: usize,
    ) {
        if !cur.is_empty() {
            blocks.push(Block::Text {
                inline: std::mem::take(cur),
                heading,
                indent,
                marker: marker.take(),
                quote: quote > 0,
            });
        } else {
            *cur = Inline::default();
        }
    }

    for event in Parser::new_ext(markdown, Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    heading = Some(match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        _ => 3,
                    });
                }
                Tag::List(start) => lists.push(start),
                Tag::Item => {
                    pending_marker = Some(match lists.last_mut() {
                        Some(Some(n)) => {
                            let m = format!("{n}.");
                            *n += 1;
                            m
                        }
                        _ => "\u{2022}".to_string(),
                    });
                }
                Tag::BlockQuote(_) => quote += 1,
                Tag::CodeBlock(kind) => {
                    let _ = matches!(kind, CodeBlockKind::Indented);
                    code = Some(String::new());
                }
                Tag::Emphasis => style.italic = true,
                Tag::Strong => style.bold = true,
                Tag::Strikethrough => style.strike = true,
                Tag::Link { dest_url, .. } => {
                    style.link = true;
                    url = Some(dest_url.to_string());
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => flush(&mut blocks, &mut cur, None, depth_indent(&lists), &mut pending_marker, quote),
                TagEnd::Heading(_) => {
                    flush(&mut blocks, &mut cur, heading, 0, &mut pending_marker, quote);
                    heading = None;
                }
                TagEnd::Item => flush(&mut blocks, &mut cur, None, depth_indent(&lists), &mut pending_marker, quote),
                TagEnd::List(_) => {
                    flush(&mut blocks, &mut cur, None, depth_indent(&lists), &mut pending_marker, quote);
                    lists.pop();
                }
                TagEnd::BlockQuote(_) => {
                    flush(&mut blocks, &mut cur, None, 0, &mut pending_marker, quote);
                    quote = quote.saturating_sub(1);
                }
                TagEnd::CodeBlock => {
                    if let Some(text) = code.take() {
                        blocks.push(Block::Code(text.trim_end_matches('\n').to_string()));
                    }
                }
                TagEnd::Emphasis => style.italic = false,
                TagEnd::Strong => style.bold = false,
                TagEnd::Strikethrough => style.strike = false,
                TagEnd::Link => {
                    style.link = false;
                    url = None;
                }
                _ => {}
            },
            Event::Text(t) => match code.as_mut() {
                Some(buf) => buf.push_str(&t),
                None => cur.push(&t, style, url.as_deref()),
            },
            Event::Code(t) => cur.push(&t, Style { code: true, ..style }, url.as_deref()),
            Event::SoftBreak => cur.push(" ", style, None),
            Event::HardBreak => cur.push("\n", style, None),
            Event::Rule => {
                flush(&mut blocks, &mut cur, None, 0, &mut pending_marker, quote);
                blocks.push(Block::Rule);
            }
            Event::Html(t) | Event::InlineHtml(t) => {
                if let Some(buf) = code.as_mut() {
                    buf.push_str(&t);
                } else {
                    cur.push(&t, style, None);
                }
            }
            _ => {}
        }
    }
    flush(&mut blocks, &mut cur, None, depth_indent(&lists), &mut pending_marker, quote);
    blocks
}

/// Indentation level (0-based) of text inside the innermost open list.
fn depth_indent(lists: &[Option<u64>]) -> usize {
    lists.len().saturating_sub(1)
}

/// Only web and mail links are opened; anything else (file:, javascript:, ...) is left alone.
fn openable(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

pub(crate) fn styled(inline: Inline, id: usize) -> gpui::AnyElement {
    let links: Vec<(std::ops::Range<usize>, String)> = inline.links.iter().filter(|(_, u)| openable(u)).cloned().collect();
    let mut highlights = Vec::new();
    for (range, s) in inline.runs {
        let mut h = HighlightStyle::default();
        if s.bold {
            h.font_weight = Some(FontWeight::BOLD);
        }
        if s.italic {
            h.font_style = Some(FontStyle::Italic);
        }
        if s.code {
            h.color = Some(c(theme::TEXT()).into());
            h.background_color = Some(c(theme::BG()).into());
        }
        if s.link {
            h.color = Some(c(theme::TEXT_ACCENT()).into());
            h.underline = Some(UnderlineStyle { thickness: px(1.), color: Some(c(theme::TEXT_ACCENT()).into()), wavy: false });
        }
        if let Some(color) = s.color {
            h.color = Some(c(color).into());
        }
        if let Some(bg) = s.bg {
            h.background_color = Some(c(bg).into());
        }
        if s.underline && !s.link {
            h.underline = Some(UnderlineStyle { thickness: px(1.), color: None, wavy: false });
        }
        if s.strike {
            h.strikethrough = Some(gpui::StrikethroughStyle { thickness: px(1.), color: None });
        }
        highlights.push((range, h));
    }
    let text = StyledText::new(SharedString::from(inline.text)).with_highlights(highlights);
    if links.is_empty() {
        return text.into_any_element();
    }
    let ranges = links.iter().map(|(r, _)| r.clone()).collect();
    let urls: Vec<String> = links.into_iter().map(|(_, u)| u).collect();
    InteractiveText::new(("md-text", id), text)
        .on_click(ranges, move |ix, _, cx| {
            if let Some(url) = urls.get(ix) {
                cx.open_url(url);
            }
        })
        .into_any_element()
}

/// Render `markdown` as a column of blocks. `mono` is the editor's monospace font for code blocks.
pub fn render(markdown: &str, mono: SharedString) -> gpui::Div {
    render_styled(markdown, mono, 12.5, theme::TEXT_MUTED())
}

/// Like [`render`] for chat messages: body text in the normal text colour at the chat's size.
pub fn render_chat(markdown: &str, mono: SharedString) -> gpui::Div {
    render_styled(markdown, mono, 13., theme::TEXT())
}

fn render_styled(markdown: &str, mono: SharedString, body_size: f32, body_color: u32) -> gpui::Div {
    let blocks = parse(markdown);
    div().flex().flex_col().gap(px(7.)).children(blocks.into_iter().enumerate().map(|(index, block)| match block {
        Block::Rule => div().h(px(1.)).w_full().bg(c(theme::BORDER())).into_any_element(),
        Block::Code(text) => div()
            .px(px(10.))
            .py(px(7.))
            .rounded(px(6.))
            .bg(c(theme::BG()))
            .border_1()
            .border_color(c(theme::BORDER()))
            .font_family(mono.clone())
            .text_size(px(12.))
            .text_color(c(theme::TEXT()))
            .child(text)
            .into_any_element(),
        Block::Text { inline, heading, indent, marker, quote } => {
            let (size, color, bold) = match heading {
                Some(1) => (body_size + 2.5, theme::TEXT(), true),
                Some(2) => (body_size + 1.5, theme::TEXT(), true),
                Some(_) => (body_size + 0.5, theme::TEXT(), true),
                None => (body_size, body_color, false),
            };
            let body = div().min_w_0().flex_1().text_size(px(size)).text_color(c(color)).when(bold, |d| d.font_weight(FontWeight::BOLD)).child(styled(inline, index));
            div()
                .flex()
                .flex_row()
                .gap(px(6.))
                .pl(px(indent as f32 * 16. + if quote { 10. } else { 0. }))
                .when(quote, |d| d.border_l_2().border_color(c(theme::BORDER_STRONG())))
                .children(marker.map(|m| div().w(px(16.)).flex_shrink_0().text_size(px(size)).text_color(c(theme::TEXT_FAINT())).child(m)))
                .child(body)
                .into_any_element()
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(md: &str) -> Vec<String> {
        parse(md)
            .into_iter()
            .map(|b| match b {
                Block::Text { inline, marker, heading, .. } => {
                    format!("{}{}{}", heading.map(|h| format!("h{h}:")).unwrap_or_default(), marker.map(|m| format!("{m} ")).unwrap_or_default(), inline.text)
                }
                Block::Code(c) => format!("code:{c}"),
                Block::Rule => "---".to_string(),
            })
            .collect()
    }

    #[test]
    fn headings_paragraphs_and_inline_markup() {
        assert_eq!(texts("# Title\n\nSome **bold** and `code` and [a link](http://x)."), ["h1:Title", "Some bold and code and a link."]);
    }

    #[test]
    fn fenced_code_lists_and_rules() {
        let md = "```go\nfunc main() {}\n```\n\n- one\n- two\n\n1. first\n2. second\n\n---\n";
        assert_eq!(texts(md), ["code:func main() {}", "\u{2022} one", "\u{2022} two", "1. first", "2. second", "---"]);
    }

    #[test]
    fn inline_styles_are_tracked_per_run() {
        let blocks = parse("a **b** `c`");
        let Block::Text { inline, .. } = &blocks[0] else { panic!() };
        assert_eq!(inline.text, "a b c");
        assert_eq!(inline.runs.len(), 4);
        assert!(inline.runs[1].1.bold && inline.runs[3].1.code);
    }

    #[test]
    fn links_record_their_target_and_range() {
        let blocks = parse("see [the docs](https://example.com/x) now");
        let Block::Text { inline, .. } = &blocks[0] else { panic!() };
        assert_eq!(inline.links.len(), 1);
        let (range, url) = &inline.links[0];
        assert_eq!(&inline.text[range.clone()], "the docs");
        assert_eq!(url, "https://example.com/x");
        assert!(openable(url) && !openable("file:///etc/passwd") && !openable("javascript:alert(1)"));
    }

    #[test]
    fn link_text_with_code_is_one_clickable_range() {
        let blocks = parse("[`fmt.Println` on pkg.go.dev](https://pkg.go.dev/fmt#Println)");
        let Block::Text { inline, .. } = &blocks[0] else { panic!() };
        assert_eq!(inline.links.len(), 1);
        assert_eq!(inline.links[0].0, 0..inline.text.len());
    }

    #[test]
    fn underscores_in_identifiers_stay_literal() {
        assert_eq!(texts("call my_func_name here"), ["call my_func_name here"]);
    }
}
