//! Colours for language-server semantic tokens, taken from the active theme: each token type is
//! mapped to the TextMate scope themes conventionally style it with and looked up like a grammar would.
use std::str::FromStr;

use syntect::highlighting::{FontStyle, Highlighter, Theme};
use syntect::parsing::ScopeStack;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenStyle {
    pub color: [u8; 3],
    pub bold: bool,
    pub italic: bool,
}

/// The scopes a semantic token type stands for, most specific first; themes rarely style all of them.
fn scopes_for(token_type: &str) -> &'static [&'static str] {
    const TYPE: &[&str] = &["entity.name.type", "entity.name.class", "support.class", "support.type"];
    match token_type {
        "namespace" => &["entity.name.namespace", "entity.name.type", "entity.name.class", "support.class"],
        "type" => TYPE,
        "class" => &["entity.name.type.class", "entity.name.class", "entity.name.type", "support.class"],
        "enum" => &["entity.name.type.enum", "entity.name.type", "entity.name.class", "support.class"],
        "interface" => &["entity.name.type.interface", "entity.name.type", "entity.name.class", "support.class"],
        "struct" => &["entity.name.type.struct", "entity.name.type", "entity.name.class", "support.class"],
        "typeParameter" => &["entity.name.type.parameter", "entity.name.type", "entity.name.class", "support.class"],
        "parameter" => &["variable.parameter"],
        "variable" => &["variable.other"],
        "property" => &["variable.other.member", "variable.other.property"],
        "enumMember" => &["constant.other.enum", "variable.other.enummember", "constant.other"],
        "event" | "function" | "method" => &["entity.name.function"],
        "macro" => &["entity.name.function.preprocessor", "entity.name.function"],
        "keyword" => &["keyword.control"],
        "modifier" => &["storage.modifier"],
        "comment" => &["comment"],
        "string" => &["string.quoted"],
        "number" => &["constant.numeric"],
        "regexp" => &["string.regexp"],
        "operator" => &["keyword.operator"],
        "decorator" => &["meta.annotation", "storage.type.annotation", "entity.name.function"],
        _ => &[],
    }
}

/// The style `theme` gives a token of `token_type`, or `None` when the theme has no rule for it
/// (the token is then left to the grammar's colouring rather than painted in the plain text colour).
pub fn token_style(theme: &Theme, token_type: &str) -> Option<TokenStyle> {
    let highlighter = Highlighter::new(theme);
    let style_of = |scopes: &str| ScopeStack::from_str(scopes).ok().map(|s| highlighter.style_for_stack(s.as_slice()));
    let base = style_of("source")?;
    scopes_for(token_type).iter().find_map(|scope| {
        let style = style_of(&format!("source {scope}"))?;
        if style.foreground == base.foreground && style.font_style == base.font_style {
            return None;
        }
        let c = style.foreground;
        Some(TokenStyle {
            color: [c.r, c.g, c.b],
            bold: style.font_style.contains(FontStyle::BOLD),
            italic: style.font_style.contains(FontStyle::ITALIC),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GrammarSet, DEFAULT_THEME};

    #[test]
    fn themed_types_get_a_colour_and_unknown_ones_do_not() {
        let set = GrammarSet::empty();
        let theme = set.theme(DEFAULT_THEME).expect("built-in theme");
        let comment = token_style(theme, "comment").expect("themes style comments");
        let keyword = token_style(theme, "keyword").expect("themes style keywords");
        assert_ne!(comment.color, keyword.color);
        assert_eq!(token_style(theme, "no-such-type"), None);
        // A type the theme only styles as a class falls back to the class colour.
        assert_eq!(token_style(theme, "struct"), token_style(theme, "class"));
        assert!(token_style(theme, "struct").is_some());
    }
}

