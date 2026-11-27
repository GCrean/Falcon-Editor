//! Crisp vector icons (24x24, 1.75px rounded strokes) embedded in the binary and served to GPUI's
//! SVG renderer. Colour comes from the element's text colour.
use std::borrow::Cow;

use gpui::{px, svg, AssetSource, Pixels, SharedString, Styled, Svg};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Files,
    FileText,
    Folder,
    ChevronRight,
    ChevronLeft,
    ChevronDown,
    ChevronUp,
    Plus,
    Close,
    Search,
    Sliders,
    Play,
    Stop,
    Bug,
    Alert,
    Check,
    Terminal,
    Sparkles,
    Plug,
    Refresh,
    PanelBottom,
    PanelRight,
    Send,
    Trash,
    Wrench,
    GitBranch,
}

fn wrap(body: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" \
         stroke=\"black\" stroke-width=\"1.75\" stroke-linecap=\"round\" stroke-linejoin=\"round\">{body}</svg>"
    )
}

impl Icon {
    pub fn path(self) -> &'static str {
        match self {
            Icon::Files => "icons/files.svg",
            Icon::FileText => "icons/file-text.svg",
            Icon::Folder => "icons/folder.svg",
            Icon::ChevronRight => "icons/chevron-right.svg",
            Icon::ChevronLeft => "icons/chevron-left.svg",
            Icon::ChevronDown => "icons/chevron-down.svg",
            Icon::ChevronUp => "icons/chevron-up.svg",
            Icon::Plus => "icons/plus.svg",
            Icon::Close => "icons/close.svg",
            Icon::Search => "icons/search.svg",
            Icon::Sliders => "icons/sliders.svg",
            Icon::Play => "icons/play.svg",
            Icon::Stop => "icons/stop.svg",
            Icon::Bug => "icons/bug.svg",
            Icon::Alert => "icons/alert.svg",
            Icon::Check => "icons/check.svg",
            Icon::Terminal => "icons/terminal.svg",
            Icon::Sparkles => "icons/sparkles.svg",
            Icon::Plug => "icons/plug.svg",
            Icon::Refresh => "icons/refresh.svg",
            Icon::PanelBottom => "icons/panel-bottom.svg",
            Icon::PanelRight => "icons/panel-right.svg",
            Icon::Send => "icons/send.svg",
            Icon::Trash => "icons/trash.svg",
            Icon::Wrench => "icons/wrench.svg",
            Icon::GitBranch => "icons/git-branch.svg",
        }
    }

    fn svg_source(self) -> String {
        match self {
            Icon::Files => wrap("<path d=\"M15 3H9.5A1.5 1.5 0 0 0 8 4.5V16a1.5 1.5 0 0 0 1.5 1.5h8A1.5 1.5 0 0 0 19 16V7z\"/><path d=\"M15 3v4h4\"/><path d=\"M16 20.5H8A3 3 0 0 1 5 17.5V8\"/>"),
            Icon::FileText => wrap("<path d=\"M14 3H7.5A1.5 1.5 0 0 0 6 4.5v15A1.5 1.5 0 0 0 7.5 21h9a1.5 1.5 0 0 0 1.5-1.5V7z\"/><path d=\"M14 3v4h4\"/><path d=\"M9 12.5h6M9 16h6\"/>"),
            Icon::Folder => wrap("<path d=\"M3.5 7.5A1.5 1.5 0 0 1 5 6h4.2a1.5 1.5 0 0 1 1.1.5L11.8 8H19a1.5 1.5 0 0 1 1.5 1.5v8A1.5 1.5 0 0 1 19 19H5a1.5 1.5 0 0 1-1.5-1.5z\"/>"),
            Icon::ChevronRight => wrap("<path d=\"M9.5 6l6 6-6 6\"/>"),
            Icon::ChevronLeft => wrap("<path d=\"M14.5 6l-6 6 6 6\"/>"),
            Icon::ChevronDown => wrap("<path d=\"M6 9.5l6 6 6-6\"/>"),
            Icon::ChevronUp => wrap("<path d=\"M6 14.5l6-6 6 6\"/>"),
            Icon::Plus => wrap("<path d=\"M12 5v14M5 12h14\"/>"),
            Icon::Close => wrap("<path d=\"M6.5 6.5l11 11M17.5 6.5l-11 11\"/>"),
            Icon::Search => wrap("<circle cx=\"10.5\" cy=\"10.5\" r=\"6.5\"/><path d=\"M20 20l-4.9-4.9\"/>"),
            Icon::Sliders => wrap("<path d=\"M4 7h9M17 7h3M4 17h3M11 17h9M15 4.5v5M9 14.5v5\"/>"),
            Icon::Play => wrap("<path d=\"M8 5.5v13l11-6.5z\" fill=\"black\"/>"),
            Icon::Stop => wrap("<rect x=\"7\" y=\"7\" width=\"10\" height=\"10\" rx=\"1.5\" fill=\"black\"/>"),
            Icon::Bug => wrap("<path d=\"M9 8.5a3 3 0 0 1 6 0V9H9z\"/><path d=\"M7.5 9h9v5.5a4.5 4.5 0 0 1-9 0z\"/><path d=\"M12 9v10M4 12.5h3.5M16.5 12.5H20M5 18l2.7-1.5M19 18l-2.7-1.5M5 7l2.5 1.8M19 7l-2.5 1.8\"/>"),
            Icon::Alert => wrap("<path d=\"M12 4.5L21 19.5H3z\"/><path d=\"M12 10v4.5M12 17.2v.1\"/>"),
            Icon::Check => wrap("<path d=\"M5 12.5l4.5 4.5L19 7.5\"/>"),
            Icon::Terminal => wrap("<path d=\"M4.5 7l5 5-5 5M12.5 17.5h7\"/>"),
            Icon::Sparkles => wrap("<path d=\"M12 3.5l1.9 5.6 5.6 1.9-5.6 1.9L12 18.5l-1.9-5.6L4.5 11l5.6-1.9z\"/><path d=\"M19 3v3.5M17.25 4.75h3.5\"/>"),
            Icon::Plug => wrap("<path d=\"M9 3.5v5M15 3.5v5\"/><path d=\"M6.5 8.5h11v3.5a5.5 5.5 0 0 1-11 0z\"/><path d=\"M12 17.5v3\"/>"),
            Icon::Refresh => wrap("<path d=\"M20 12a8 8 0 1 1-2.5-5.8\"/><path d=\"M20 4.5v4.5h-4.5\"/>"),
            Icon::PanelBottom => wrap("<rect x=\"4\" y=\"5\" width=\"16\" height=\"14\" rx=\"2\"/><path d=\"M4 14h16\"/>"),
            Icon::PanelRight => wrap("<rect x=\"4\" y=\"5\" width=\"16\" height=\"14\" rx=\"2\"/><path d=\"M14.5 5v14\"/>"),
            Icon::Send => wrap("<path d=\"M5 12h14M13 6l6 6-6 6\"/>"),
            Icon::Trash => wrap("<path d=\"M5 7h14M10 7V5h4v2M7 7l1 12h8l1-12\"/>"),
            Icon::GitBranch => wrap("<path d=\"M6 3.5v11\"/><circle cx=\"18\" cy=\"6.5\" r=\"2.5\"/><circle cx=\"6\" cy=\"18\" r=\"2.5\"/><path d=\"M18 9a8.5 8.5 0 0 1-8.5 8.5\"/>"),
            Icon::Wrench => wrap("<path d=\"M14.5 6.5a4 4 0 0 0-5 5L4.5 16.5a1.8 1.8 0 0 0 2.5 2.5l5-5a4 4 0 0 0 5-5l-2.5 2.5-2.2-.5-.5-2.2z\"/>"),
        }
    }
}

const ALL: &[Icon] = &[
    Icon::Files, Icon::FileText, Icon::Folder, Icon::ChevronRight, Icon::ChevronLeft, Icon::ChevronDown, Icon::ChevronUp, Icon::Plus, Icon::Close,
    Icon::Search, Icon::Sliders, Icon::Play, Icon::Stop, Icon::Bug, Icon::Alert, Icon::Check, Icon::Terminal,
    Icon::Sparkles, Icon::Plug, Icon::Refresh, Icon::PanelBottom, Icon::PanelRight, Icon::Send, Icon::Trash,
    Icon::Wrench, Icon::GitBranch,
];

/// Serves the embedded icons to GPUI.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(ALL.iter().find(|i| i.path() == path).map(|i| Cow::Owned(i.svg_source().into_bytes())))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(ALL.iter().filter(|i| i.path().starts_with(path)).map(|i| SharedString::from(i.path())).collect())
    }
}

/// An icon element of `size`; set its colour with `.text_color(..)`.
pub fn icon_sized(icon: Icon, size: Pixels) -> Svg {
    svg().path(icon.path()).size(size).flex_none()
}

/// A 16px icon.
pub fn icon(icon: Icon) -> Svg {
    icon_sized(icon, px(16.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_served_with_well_formed_svg() {
        let assets = Assets;
        for i in ALL {
            let bytes = assets.load(i.path()).unwrap().unwrap_or_else(|| panic!("{:?} missing", i));
            let text = String::from_utf8(bytes.into_owned()).unwrap();
            assert!(text.starts_with("<svg ") && text.ends_with("</svg>"), "{i:?}");
            assert_eq!(text.matches('<').count(), text.matches('>').count(), "{i:?} has unbalanced tags");
        }
        assert!(assets.load("icons/nope.svg").unwrap().is_none());
        let paths: std::collections::HashSet<_> = ALL.iter().map(|i| i.path()).collect();
        assert_eq!(paths.len(), ALL.len(), "paths are unique");
    }
}
