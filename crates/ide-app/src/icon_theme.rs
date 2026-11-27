//! Icon themes: each folder under an `icons` folder is a theme. Its image files are named after what
//! they show: `rs.svg` for `.rs` files, `makefile.svg` for a file of that name, `folder.svg` and
//! `folder-open.svg` for folders, and `default.svg` for every other file. Anything not found falls
//! back to `default`, and then to the built-in icon.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{App, Global, Image, ImageFormat};

use crate::settings_store::SettingsStore;

const MAX_ICON_BYTES: u64 = 1024 * 1024;
const MAX_ICONS: usize = 600;

#[derive(Default)]
pub struct IconStore {
    /// Theme name and folder; a later `icons` folder replaces a theme of the same name.
    themes: Vec<(String, PathBuf)>,
    /// Images of the selected theme by lower-case file stem.
    images: HashMap<String, Arc<Image>>,
}

impl Global for IconStore {}

fn format_of(ext: &str) -> Option<ImageFormat> {
    Some(match ext.to_ascii_lowercase().as_str() {
        "svg" => ImageFormat::Svg,
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::Webp,
        "bmp" => ImageFormat::Bmp,
        _ => return None,
    })
}

/// Theme folders (one per sub-folder) in `dirs`; later folders win for the same name.
fn find_themes(dirs: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut themes: Vec<(String, PathBuf)> = Vec::new();
    for dir in dirs {
        let Ok(read) = std::fs::read_dir(dir) else { continue };
        let mut found: Vec<(String, PathBuf)> = read
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .collect();
        found.sort_by_key(|(n, _)| n.to_lowercase());
        for (name, path) in found {
            themes.retain(|(n, _)| !n.eq_ignore_ascii_case(&name));
            themes.push((name, path));
        }
    }
    themes.sort_by_key(|(n, _)| n.to_lowercase());
    themes
}

/// GPUI draws SVG pictures with red and blue swapped (it forgets the RGBA to BGRA conversion that it
/// does for bitmaps). Swap them in the SVG text beforehand so the colours come out as written.
/// Handles `#rgb`, `#rrggbb` and `rgb(r, g, b)`; named colours are left alone.
pub fn fix_svg_colors(bytes: Vec<u8>) -> Vec<u8> {
    let Ok(text) = String::from_utf8(bytes) else { return Vec::new() };
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '#' {
            let digits: String = chars[i + 1..].iter().take_while(|c| c.is_ascii_hexdigit()).collect();
            if digits.len() == 6 || digits.len() == 3 {
                let swapped: String = if digits.len() == 6 {
                    format!("{}{}{}", &digits[4..6], &digits[2..4], &digits[0..2])
                } else {
                    format!("{}{}{}", &digits[2..3], &digits[1..2], &digits[0..1])
                };
                out.push('#');
                out.push_str(&swapped);
                i += 1 + digits.len();
                continue;
            }
        }
        if chars[i..].starts_with(&['r', 'g', 'b', '(']) {
            if let Some(end) = chars[i..].iter().position(|c| *c == ')') {
                let inner: String = chars[i + 4..i + end].iter().collect();
                let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
                if parts.len() == 3 {
                    out.push_str(&format!("rgb({}, {}, {})", parts[2], parts[1], parts[0]));
                    i += end + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out.into_bytes()
}

/// The images in a theme folder by lower-case file stem. SVG wins over a bitmap of the same name.
fn load_images(dir: &Path) -> HashMap<String, Arc<Image>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| r.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file()).collect())
        .unwrap_or_default();
    files.sort();
    let mut images: HashMap<String, (bool, Arc<Image>)> = HashMap::new();
    for path in files.into_iter().take(MAX_ICONS) {
        let (Some(stem), Some(ext)) = (path.file_stem().map(|s| s.to_string_lossy().to_lowercase()), path.extension().map(|e| e.to_string_lossy().into_owned())) else { continue };
        let Some(format) = format_of(&ext) else { continue };
        if std::fs::metadata(&path).map_or(true, |m| m.len() > MAX_ICON_BYTES) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let is_svg = format == ImageFormat::Svg;
        let bytes = if is_svg { fix_svg_colors(bytes) } else { bytes };
        if images.get(&stem).is_some_and(|(svg, _)| *svg && !is_svg) {
            continue;
        }
        images.insert(stem, (is_svg, Arc::new(Image::from_bytes(format, bytes))));
    }
    images.into_iter().map(|(k, (_, v))| (k, v)).collect()
}

/// The keys to try, in order, for a file called `name` (lower-cased by the caller is not needed).
pub fn file_keys(name: &str) -> Vec<String> {
    let lower = name.to_lowercase();
    let mut keys = vec![lower.clone()];
    // `archive.tar.gz` tries `tar.gz`, then `gz`.
    let mut rest = lower.as_str();
    while let Some((_, after)) = rest.split_once('.') {
        if !after.is_empty() {
            keys.push(after.to_string());
        }
        rest = after;
    }
    keys.push("default".into());
    keys.dedup();
    keys
}

/// A folder tries `folder-<name>-open` / `folder-<name>` (for `src`, `tests`, `.git`...), then the
/// plain `folder-open` / `folder`.
pub fn folder_keys(name: &str, expanded: bool) -> Vec<String> {
    let lower = name.to_lowercase();
    let mut keys = Vec::new();
    if expanded {
        keys.push(format!("folder-{lower}-open"));
    }
    keys.push(format!("folder-{lower}"));
    if expanded {
        keys.push("folder-open".into());
    }
    keys.push("folder".into());
    keys
}

impl IconStore {
    pub fn init(cx: &mut App) {
        cx.set_global(IconStore::default());
        Self::reload(cx);
    }

    /// Scan the icon folders again and load the selected theme.
    pub fn reload(cx: &mut App) {
        let settings = SettingsStore::get(cx);
        let dirs = settings.icons_dir().map(|d| ide_core::settings::resource_dirs("icons", d)).unwrap_or_default();
        let themes = find_themes(&dirs);
        let wanted = settings.editor.icon_theme.clone();
        let images = themes.iter().find(|(n, _)| n.eq_ignore_ascii_case(&wanted)).map(|(_, p)| load_images(p)).unwrap_or_default();
        let store = cx.global_mut::<IconStore>();
        store.themes = themes;
        store.images = images;
        cx.refresh_windows();
    }

    pub fn names(cx: &App) -> Vec<String> {
        cx.global::<IconStore>().themes.iter().map(|(n, _)| n.clone()).collect()
    }

    /// The icon of the selected theme for a file or folder, `None` for the built-in icon.
    pub fn icon(cx: &App, name: &str, is_dir: bool, expanded: bool) -> Option<Arc<Image>> {
        let store = cx.global::<IconStore>();
        if store.images.is_empty() {
            return None;
        }
        if is_dir {
            folder_keys(name, expanded).iter().find_map(|k| store.images.get(k).cloned())
        } else {
            file_keys(name).iter().find_map(|k| store.images.get(k).cloned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_tries_its_full_name_then_each_extension_then_the_default() {
        assert_eq!(file_keys("main.rs"), ["main.rs", "rs", "default"]);
        assert_eq!(file_keys("Makefile"), ["makefile", "default"]);
        assert_eq!(file_keys("a.TAR.gz"), ["a.tar.gz", "tar.gz", "gz", "default"]);
        assert_eq!(file_keys(".gitignore"), [".gitignore", "gitignore", "default"]);
        assert_eq!(folder_keys("Src", true), ["folder-src-open", "folder-src", "folder-open", "folder"]);
        assert_eq!(folder_keys(".git", false), ["folder-.git", "folder"]);
    }

    #[test]
    fn svg_colours_swap_red_and_blue() {
        let fixed = |s: &str| String::from_utf8(fix_svg_colors(s.as_bytes().to_vec())).unwrap();
        assert_eq!(fixed(r##"<path fill="#e8946a" stroke="#fa0"/>"##), r##"<path fill="#6a94e8" stroke="#0af"/>"##);
        assert_eq!(fixed(r##"<rect fill="rgb(10, 20, 30)" id="#12345"/>"##), r##"<rect fill="rgb(30, 20, 10)" id="#12345"/>"##);
        assert_eq!(fixed(r#"<g fill="none"/>"#), r#"<g fill="none"/>"#);
    }

    #[test]
    fn theme_folders_and_their_images_are_found() {
        let base = std::env::temp_dir().join(format!("ide-icons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(a.join("Colour")).unwrap();
        std::fs::create_dir_all(b.join("colour")).unwrap();
        std::fs::create_dir_all(b.join("Plain")).unwrap();
        std::fs::write(a.join("stray.svg"), "<svg/>").unwrap();
        let themes = find_themes(&[a.clone(), b.clone()]);
        assert_eq!(themes.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["colour", "Plain"]);

        let dir = b.join("Plain");
        std::fs::write(dir.join("RS.svg"), "<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
        std::fs::write(dir.join("rs.png"), [0u8; 4]).unwrap();
        std::fs::write(dir.join("py.png"), [0u8; 4]).unwrap();
        std::fs::write(dir.join("notes.txt"), "not an image").unwrap();
        let images = load_images(&dir);
        let mut keys: Vec<_> = images.keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["py", "rs"]);
        assert_eq!(images["rs"].format, ImageFormat::Svg, "svg wins over a bitmap of the same name");
        std::fs::remove_dir_all(&base).ok();
    }
}
