//! Global, live settings with debounced persistence to the user config directory.
use std::path::PathBuf;
use std::time::Duration;

use gpui::{App, Global};
use ide_core::Settings;

pub struct SettingsStore {
    settings: Settings,
    path: Option<PathBuf>,
    save_generation: u64,
    pub load_error: Option<String>,
}

impl Global for SettingsStore {}

impl SettingsStore {
    pub fn init(cx: &mut App) {
        let path = Settings::default_path().ok();
        let (settings, load_error) = match &path {
            Some(p) => match Settings::load_from(p) {
                Ok(s) => (s, None),
                Err(e) => {
                    tracing::warn!("could not load settings: {e}");
                    (Settings::default(), Some(format!("Settings not loaded ({e}); using defaults")))
                }
            },
            None => (Settings::default(), Some("No config directory; settings will not persist".into())),
        };
        cx.set_global(SettingsStore { settings, path, save_generation: 0, load_error });
    }

    pub fn get(cx: &App) -> &Settings {
        &cx.global::<SettingsStore>().settings
    }

    /// Mutate settings, redraw all windows immediately and persist shortly after.
    pub fn update(cx: &mut App, f: impl FnOnce(&mut Settings)) {
        let store = cx.global_mut::<SettingsStore>();
        let before = store.settings.clone();
        f(&mut store.settings);
        if store.settings == before {
            return;
        }
        store.save_generation += 1;
        let generation = store.save_generation;
        cx.refresh_windows();

        let executor = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            executor.timer(Duration::from_millis(300)).await;
            let _ = cx.update(|cx| {
                if cx.global::<SettingsStore>().save_generation == generation {
                    Self::flush(cx);
                }
            });
        })
        .detach();
    }

    /// Replace the language servers and debug adapters (they come from the action files and are not
    /// persisted in `settings.toml`). Observers are only told when something changed.
    pub fn set_servers(cx: &mut App, servers: crate::servers::Derived) {
        let current = &cx.global::<SettingsStore>().settings;
        if current.lsp == servers.lsp && current.dap == servers.dap && current.bsp == servers.bsp && current.psp == servers.psp {
            return;
        }
        let store = cx.global_mut::<SettingsStore>();
        store.settings.lsp = servers.lsp;
        store.settings.dap = servers.dap;
        store.settings.bsp = servers.bsp;
        store.settings.psp = servers.psp;
        cx.refresh_windows();
    }

    /// Write settings to disk now (also called on quit).
    pub fn flush(cx: &App) {
        let store = cx.global::<SettingsStore>();
        let Some(path) = store.path.clone() else { return };
        if let Err(e) = store.settings.save_to(&path) {
            tracing::error!("failed to save settings: {e}");
        }
    }
}
