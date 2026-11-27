//! Design tokens. The built-in palette is a cool, low-contrast dark one: three surface levels
//! (chrome < editor < raised), one accent colour, and semantic colours for success / warning / error.
//! A `*.theme` file can replace any colour while the program runs (see `theme_store`), so every
//! colour is read through a function: `theme::BG()`.
#![allow(non_snake_case)]
use std::sync::atomic::{AtomicU32, Ordering};

use gpui::{rgb, Rgba};

macro_rules! palette {
    ($($name:ident = $default:expr, $key:literal;)*) => {
        /// Colour names a theme file may set, with the built-in value.
        pub const COLORS: &[(&str, u32)] = &[$(($key, $default)),*];
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[derive(Clone, Copy)]
        enum Slot { $($name),* }
        static VALUES: [AtomicU32; COLORS.len()] = [$(AtomicU32::new($default)),*];
        $(pub fn $name() -> u32 { VALUES[Slot::$name as usize].load(Ordering::Relaxed) })*
    };
}

palette! {
    // Surfaces
    BG_CHROME = 0x101216, "bg_chrome"; // rail, tab strip, status bar
    BG = 0x15181d, "bg"; // editor and main panes
    BG_SIDEBAR = 0x1a1d23, "bg_sidebar"; // side panels, cards
    BG_RAISED = 0x22262e, "bg_raised"; // inputs, buttons, chips
    BG_HOVER = 0x282d37, "bg_hover";
    BG_ACTIVE = 0x2b3140, "bg_active";
    BG_CURRENT_LINE = 0x1b1f26, "bg_current_line";
    BG_OVERLAY = 0x1d2128, "bg_overlay"; // palette, popovers
    // Lines
    BORDER = 0x252a33, "border";
    BORDER_STRONG = 0x363d4a, "border_strong";
    // Text
    TEXT = 0xdde1e8, "text";
    TEXT_MUTED = 0x8b94a4, "text_muted";
    TEXT_FAINT = 0x5b6475, "text_faint";
    // Accent
    ACCENT = 0x5b8cff, "accent";
    TEXT_ACCENT = 0x82a8ff, "text_accent";
    SELECTION = 0x2b4575, "selection";
    CARET = 0x82a8ff, "caret";
    // Editor chrome (the scrollbar colours carry an alpha byte: #rrggbbaa)
    GUTTER_TEXT = 0x4b5262, "gutter_text";
    GUTTER_ACTIVE = 0xa4acbc, "gutter_active";
    SCROLLBAR = 0x8b94a44d, "scrollbar";
    SCROLLBAR_ACTIVE = 0xb4bccc80, "scrollbar_active";
    // Semantic
    SUCCESS = 0x7fd69a, "success";
    WARNING = 0xe5b567, "warning";
    ERROR = 0xf07178, "error";
}

// Aliases used around the code base
pub fn BG_TAB_BAR() -> u32 {
    BG_CHROME()
}
pub fn BG_INPUT() -> u32 {
    BG_RAISED()
}
pub fn DIRTY() -> u32 {
    WARNING()
}

/// Back to the built-in colours.
pub fn reset() {
    for (slot, (_, default)) in VALUES.iter().zip(COLORS) {
        slot.store(*default, Ordering::Relaxed);
    }
}

/// Set one colour by its theme-file name; `false` for an unknown name.
pub fn set(key: &str, value: u32) -> bool {
    match COLORS.iter().position(|(k, _)| *k == key) {
        Some(ix) => {
            VALUES[ix].store(value, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

pub fn c(hex: u32) -> Rgba {
    rgb(hex)
}

/// Accent colour for a file's icon, by extension. Subtle hints, not a rainbow.
pub fn file_color(ext: &str) -> u32 {
    match ext.to_ascii_lowercase().as_str() {
        "rs" => 0xe8946a,
        "py" => 0x6fb1e8,
        "js" | "jsx" | "mjs" => 0xe5c76b,
        "ts" | "tsx" => 0x5b9be8,
        "go" => 0x6bd1e0,
        "c" | "h" | "cpp" | "hpp" | "cc" => 0x8fa6d6,
        "java" | "kt" => 0xe08a6b,
        "json" | "toml" | "yaml" | "yml" => 0xc3a6e8,
        "md" | "txt" => 0x9aa4b6,
        "html" | "css" => 0xe0856b,
        "sh" | "bat" | "ps1" => 0x8fd18f,
        _ => 0x8b94a4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_can_be_replaced_and_reset() {
        assert_eq!(BG(), 0x15181d);
        assert!(set("bg", 0x101010));
        assert_eq!(BG(), 0x101010);
        assert_eq!(BG_TAB_BAR(), BG_CHROME());
        assert!(!set("no_such_colour", 1));
        reset();
        assert_eq!(BG(), 0x15181d);
        assert_eq!(COLORS.len(), 24);
    }
}
