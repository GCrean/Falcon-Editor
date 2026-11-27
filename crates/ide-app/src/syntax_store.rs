//! Global holder for loaded grammars/themes. Loading happens on the background executor so
//! startup and folder changes never block the UI; editors render plain text until it finishes.
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Global};
use ide_syntax::GrammarSet;

use crate::settings_store::SettingsStore;

#[derive(Default)]
pub struct SyntaxStore {
    set: Option<Arc<GrammarSet>>,
    /// Bumped every time a new set is installed; editors use it to drop stale highlight caches.
    id: u64,
    generation: u64,
    pub loading: bool,
    /// Set when the grammars folder could not be created.
    pub dir_error: Option<String>,
}

impl Global for SyntaxStore {}

impl SyntaxStore {
    pub fn init(cx: &mut App) {
        cx.set_global(SyntaxStore::default());
        Self::reload(cx, Duration::ZERO);
    }

    pub fn get(cx: &App) -> Option<(Arc<GrammarSet>, u64)> {
        let store = cx.try_global::<SyntaxStore>()?;
        store.set.clone().map(|s| (s, store.id))
    }

    /// (Re)load grammars from the configured folders after `delay` (used to debounce typing in
    /// the settings field). Newer requests supersede older ones.
    pub fn reload(cx: &mut App, delay: Duration) {
        let store = cx.global_mut::<SyntaxStore>();
        store.generation += 1;
        store.loading = true;
        let generation = store.generation;
        cx.refresh_windows();

        let executor = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            if !delay.is_zero() {
                executor.timer(delay).await;
            }
            let Ok(Some(primary)) = cx.update(|cx| {
                if cx.global::<SyntaxStore>().generation != generation {
                    return None;
                }
                SettingsStore::get(cx).grammars_dir().ok()
            }) else {
                // Superseded, or there is no usable config directory.
                cx.update(|cx| {
                    let store = cx.global_mut::<SyntaxStore>();
                    if store.generation == generation {
                        store.loading = false;
                        store.dir_error = Some("No config directory available for grammars".into());
                    }
                })
                .ok();
                return;
            };

            let dir_error = ide_syntax::ensure_dir(&primary)
                .err()
                .map(|e| format!("Could not create {}: {e}", primary.display()));
            let dirs = ide_syntax::grammar_dirs(primary);
            let set = executor.spawn(async move { GrammarSet::load(&dirs) }).await;

            cx.update(|cx| {
                let store = cx.global_mut::<SyntaxStore>();
                if store.generation != generation {
                    return;
                }
                store.set = Some(Arc::new(set));
                store.id += 1;
                store.loading = false;
                store.dir_error = dir_error;
                cx.refresh_windows();
            })
            .ok();
        })
        .detach();
    }
}
