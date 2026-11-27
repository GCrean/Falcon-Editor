//! The interface colour themes found in the `themes` folders and the one in use. Choosing a theme
//! (Settings > Editor) or editing a theme file takes effect immediately.
use gpui::{App, Global};
use ide_core::uitheme::UiTheme;

use crate::settings_store::SettingsStore;
use crate::theme;

#[derive(Default)]
pub struct ThemeStore {
    themes: Vec<UiTheme>,
}

impl Global for ThemeStore {}

impl ThemeStore {
    pub fn init(cx: &mut App) {
        cx.set_global(ThemeStore::default());
        Self::reload(cx);
    }

    /// Read the theme folders again and apply the selected theme.
    pub fn reload(cx: &mut App) {
        let dirs = SettingsStore::get(cx).themes_dir().map(|d| ide_core::settings::resource_dirs("themes", d)).unwrap_or_default();
        let (themes, issues) = ide_core::uitheme::load_dirs(&dirs);
        for issue in &issues {
            tracing::warn!("theme: {issue}");
        }
        let store = cx.global_mut::<ThemeStore>();
        store.themes = themes;
        Self::apply(cx);
    }

    fn selected(cx: &App) -> Option<UiTheme> {
        let name = SettingsStore::get(cx).editor.ui_theme.clone();
        cx.global::<ThemeStore>().themes.iter().find(|t| t.name.eq_ignore_ascii_case(&name)).cloned()
    }

    /// Set the palette from the selected theme (the built-in one when none is selected or found).
    pub fn apply(cx: &mut App) {
        theme::reset();
        if let Some(t) = Self::selected(cx) {
            for (key, value) in &t.colors {
                if !theme::set(key, *value) {
                    tracing::warn!("theme {}: unknown colour '{key}'", t.name);
                }
            }
        }
        cx.refresh_windows();
    }

    /// The code-colour theme the selected interface theme asks for, if any.
    pub fn syntax_theme(cx: &App) -> Option<String> {
        Self::selected(cx).and_then(|t| t.syntax_theme)
    }

    pub fn names(cx: &App) -> Vec<String> {
        cx.global::<ThemeStore>().themes.iter().map(|t| t.name.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_themes_parse_and_use_known_colours_only() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
        let (themes, issues) = ide_core::uitheme::load_dirs(&[dir]);
        assert!(issues.is_empty(), "{issues:?}");
        assert!(themes.len() >= 4);
        for t in &themes {
            for key in t.colors.keys() {
                assert!(theme::COLORS.iter().any(|(k, _)| k == key), "{}: unknown colour {key}", t.name);
            }
            assert_eq!(t.colors.len(), theme::COLORS.len(), "{} sets every colour", t.name);
        }
    }
}
