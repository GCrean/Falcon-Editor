//! Global holder for per-file-type action configs, loaded off the UI thread.
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Global};
use ide_actions::ActionSet;

use crate::settings_store::SettingsStore;

#[derive(Default)]
pub struct ActionsStore {
    set: Option<Arc<ActionSet>>,
    generation: u64,
    pub loading: bool,
    pub dir_error: Option<String>,
}

impl Global for ActionsStore {}

impl ActionsStore {
    pub fn init(cx: &mut App) {
        cx.set_global(ActionsStore::default());
        Self::reload(cx, Duration::ZERO);
    }

    pub fn get(cx: &App) -> Option<Arc<ActionSet>> {
        cx.try_global::<ActionsStore>()?.set.clone()
    }

    pub fn reload(cx: &mut App, delay: Duration) {
        let store = cx.global_mut::<ActionsStore>();
        store.generation += 1;
        store.loading = true;
        let generation = store.generation;
        cx.refresh_windows();

        let executor = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            if !delay.is_zero() {
                executor.timer(delay).await;
            }
            let dir = cx
                .update(|cx| {
                    (cx.global::<ActionsStore>().generation == generation)
                        .then(|| SettingsStore::get(cx).actions_dir().ok())
                        .flatten()
                })
                .ok()
                .flatten();
            let Some(dir) = dir else {
                cx.update(|cx| {
                    let store = cx.global_mut::<ActionsStore>();
                    if store.generation == generation {
                        store.loading = false;
                        store.dir_error = Some("No config directory available for actions".into());
                    }
                })
                .ok();
                return;
            };
            let (set, dir_error) = executor
                .spawn(async move {
                    let err = std::fs::create_dir_all(&dir).err().map(|e| format!("Could not create {}: {e}", dir.display()));
                    (ActionSet::load_dirs(&ide_actions::action_dirs(dir)), err)
                })
                .await;
            cx.update(|cx| {
                let store = cx.global_mut::<ActionsStore>();
                if store.generation != generation {
                    return;
                }
                store.set = Some(Arc::new(set));
                store.loading = false;
                store.dir_error = dir_error;
                cx.refresh_windows();
                // Servers and adapters are defined in these files.
                crate::servers::sync(cx);
                // The set of tools to look for just changed.
                crate::features::Features::refresh(cx);
            })
            .ok();
        })
        .detach();
    }
}
