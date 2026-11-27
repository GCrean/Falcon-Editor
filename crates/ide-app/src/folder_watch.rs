//! Watches the grammars and file-type actions folders and reloads them when files in them are added,
//! changed or removed. A cheap fingerprint of the folders (names, sizes, modification times) is
//! compared every couple of seconds on the background executor.
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::App;

use crate::actions_store::ActionsStore;
use crate::settings_store::SettingsStore;
use crate::syntax_store::SyntaxStore;

const POLL: Duration = Duration::from_secs(2);
const SETTLE: Duration = Duration::from_millis(400);

/// A number that changes when anything under `dirs` does (files up to a few levels deep).
fn fingerprint(dirs: &[PathBuf]) -> u64 {
    fn walk(dir: &Path, depth: usize, hash: &mut u64) {
        let Ok(read) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = read.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(meta) = entry.metadata() else { continue };
            let modified = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
            for b in entry.file_name().to_string_lossy().bytes().chain(meta.len().to_le_bytes()).chain(modified.to_le_bytes()) {
                *hash ^= b as u64;
                *hash = hash.wrapping_mul(0x100000001b3);
            }
            if meta.is_dir() && depth < 3 {
                walk(&entry.path(), depth + 1, hash);
            }
        }
    }
    let mut hash = 0xcbf29ce484222325u64;
    for dir in dirs {
        walk(dir, 0, &mut hash);
    }
    hash
}

/// Start watching. The initial load is done by the stores themselves.
pub fn start(cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut last: Option<(u64, u64, u64)> = None;
        loop {
            cx.background_executor().timer(POLL).await;
            let Ok((grammars, actions, looks)) = cx.update(|cx| {
                let settings = SettingsStore::get(cx);
                let dirs = |name: &str, primary: Option<PathBuf>| primary.map(|p| ide_core::settings::resource_dirs(name, p)).unwrap_or_default();
                let mut looks = dirs("themes", settings.themes_dir().ok());
                looks.extend(dirs("icons", settings.icons_dir().ok()));
                (settings.grammars_dir().ok().map(ide_syntax::grammar_dirs).unwrap_or_default(), settings.actions_dir().ok().map(ide_actions::action_dirs).unwrap_or_default(), looks)
            }) else {
                break;
            };
            let now = cx.background_executor().spawn(async move { (fingerprint(&grammars), fingerprint(&actions), fingerprint(&looks)) }).await;
            if let Some(before) = last {
                if now.0 != before.0 {
                    cx.update(|cx| SyntaxStore::reload(cx, SETTLE)).ok();
                }
                if now.1 != before.1 {
                    cx.update(|cx| ActionsStore::reload(cx, SETTLE)).ok();
                }
                if now.2 != before.2 {
                    cx.update(|cx| {
                        crate::theme_store::ThemeStore::reload(cx);
                        crate::icon_theme::IconStore::reload(cx);
                    })
                    .ok();
                }
            }
            last = Some(now);
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fingerprint_changes_when_files_come_go_or_change() {
        let dir = std::env::temp_dir().join(format!("falcon-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let empty = fingerprint(&[dir.clone()]);
        assert_eq!(empty, fingerprint(&[dir.clone()]), "stable while nothing changes");

        std::fs::write(dir.join("a.sublime-syntax"), "x").unwrap();
        let one = fingerprint(&[dir.clone()]);
        assert_ne!(empty, one);
        std::fs::write(dir.join("sub").join("b.toml"), "y").unwrap();
        let two = fingerprint(&[dir.clone()]);
        assert_ne!(one, two);
        std::fs::write(dir.join("a.sublime-syntax"), "longer").unwrap();
        assert_ne!(two, fingerprint(&[dir.clone()]), "a size change counts");
        std::fs::remove_file(dir.join("sub").join("b.toml")).unwrap();
        assert_ne!(two, fingerprint(&[dir.clone()]));
        assert_eq!(fingerprint(&[dir.join("missing")]), fingerprint(&[]), "a missing folder is empty");
        std::fs::remove_dir_all(&dir).ok();
    }
}
