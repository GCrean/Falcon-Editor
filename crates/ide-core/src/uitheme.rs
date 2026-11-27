//! Colour themes for the editor's own interface, read from `*.theme` files (TOML):
//!
//! ```toml
//! name = "Midnight"                 # optional, defaults to the file name
//! syntax_theme = "base16-ocean.dark" # optional: the code colours used with this theme
//!
//! [colors]
//! bg = "#15181d"
//! text = "#dde1e8"
//! ```
//!
//! Colours that a file leaves out keep the built-in values.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Clone, Debug, PartialEq)]
pub struct UiTheme {
    pub name: String,
    pub syntax_theme: Option<String>,
    /// Colour name (lower case, e.g. `bg_sidebar`) to `0xRRGGBB`, or `0xRRGGBBAA` for 8-digit values.
    pub colors: BTreeMap<String, u32>,
    pub source: PathBuf,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawTheme {
    name: Option<String>,
    syntax_theme: Option<String>,
    colors: BTreeMap<String, String>,
}

/// `#rrggbb`, `rrggbb`, `#rrggbbaa` or `#rgb`.
pub fn parse_color(text: &str) -> Option<u32> {
    let t = text.trim().trim_start_matches('#');
    if !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match t.len() {
        6 | 8 => u32::from_str_radix(t, 16).ok(),
        3 => {
            let v = u32::from_str_radix(t, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
            Some((r * 17) << 16 | (g * 17) << 8 | b * 17)
        }
        _ => None,
    }
}

/// Parse one theme file's text. `Err` is a message for the settings screen.
pub fn parse(text: &str, fallback_name: &str, source: &Path) -> Result<UiTheme, String> {
    let raw: RawTheme = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut colors = BTreeMap::new();
    let mut bad = Vec::new();
    for (key, value) in raw.colors {
        match parse_color(&value) {
            Some(v) => {
                colors.insert(key.trim().to_ascii_lowercase().replace('-', "_"), v);
            }
            None => bad.push(format!("{key} = \"{value}\"")),
        }
    }
    if !bad.is_empty() {
        return Err(format!("not a colour: {}", bad.join(", ")));
    }
    let name = raw.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| fallback_name.to_string());
    Ok(UiTheme { name, syntax_theme: raw.syntax_theme.filter(|s| !s.trim().is_empty()), colors, source: source.to_path_buf() })
}

/// Load every `*.theme` in `dirs`; a theme in a later folder replaces one of the same name from an
/// earlier folder. Returns the themes sorted by name and the problems found.
pub fn load_dirs(dirs: &[PathBuf]) -> (Vec<UiTheme>, Vec<String>) {
    let mut themes: Vec<UiTheme> = Vec::new();
    let mut issues = Vec::new();
    for dir in dirs {
        let Ok(read) = std::fs::read_dir(dir) else { continue };
        let mut files: Vec<PathBuf> = read
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("theme")))
            .collect();
        files.sort();
        for path in files {
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| parse(&t, &stem, &path)) {
                Ok(theme) => {
                    themes.retain(|t| !t.name.eq_ignore_ascii_case(&theme.name));
                    themes.push(theme);
                }
                Err(e) => issues.push(format!("{}: {e}", path.display())),
            }
        }
    }
    themes.sort_by_key(|t| t.name.to_lowercase());
    (themes, issues)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_parse_in_the_common_notations() {
        assert_eq!(parse_color("#15181d"), Some(0x15181d));
        assert_eq!(parse_color("15181D"), Some(0x15181d));
        assert_eq!(parse_color(" #8b94a44d "), Some(0x8b94a44d));
        assert_eq!(parse_color("#fa0"), Some(0xffaa00));
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("red"), None);
        assert_eq!(parse_color(""), None);
    }

    #[test]
    fn a_theme_file_is_read_and_checked() {
        let t = parse("name = \"Mine\"\nsyntax_theme = \"InspiredGitHub\"\n[colors]\nBG = \"#ffffff\"\nbg-hover = \"#eee\"\n", "file", Path::new("x.theme")).unwrap();
        assert_eq!((t.name.as_str(), t.syntax_theme.as_deref()), ("Mine", Some("InspiredGitHub")));
        assert_eq!(t.colors["bg"], 0xffffff);
        assert_eq!(t.colors["bg_hover"], 0xeeeeee);
        assert_eq!(parse("[colors]\nbg = \"#fff\"\n", "fallback", Path::new("x")).unwrap().name, "fallback");
        assert!(parse("[colors]\nbg = \"nope\"\n", "f", Path::new("x")).unwrap_err().contains("not a colour"));
        assert!(parse("this is = not toml [", "f", Path::new("x")).is_err());
    }

    #[test]
    fn folders_are_merged_and_bad_files_reported() {
        let base = std::env::temp_dir().join(format!("ide-uitheme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("One.theme"), "[colors]\nbg = \"#111111\"\n").unwrap();
        std::fs::write(a.join("Two.theme"), "[colors]\nbg = \"#222222\"\n").unwrap();
        std::fs::write(b.join("one.theme"), "name = \"One\"\n[colors]\nbg = \"#333333\"\n").unwrap();
        std::fs::write(b.join("Broken.theme"), "[colors]\nbg = \"zz\"\n").unwrap();
        std::fs::write(b.join("notes.txt"), "ignored").unwrap();
        let (themes, issues) = load_dirs(&[a, b.clone(), base.join("missing")]);
        assert_eq!(themes.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
        assert_eq!(themes[0].colors["bg"], 0x333333, "the later folder wins");
        assert_eq!(issues.len(), 1);
        std::fs::remove_dir_all(&base).ok();
    }
}
