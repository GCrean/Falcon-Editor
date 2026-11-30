// No console window on Windows for release builds; debug builds keep one for log output.
#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod actions;
mod actions_store;
mod agent_mcp;
mod agent_panel;
mod bsp_hub;
mod build_panel;
mod cli;
mod command_palette;
mod console;
mod debug_hub;
mod debug_panel;
mod editor;
mod features;
mod find_bar;
mod folder_watch;
mod form_text;
mod headless;
mod html_view;
mod icon_theme;
mod icons;
mod lsp_hub;
mod markdown;
mod mcp;
mod output_panel;
mod preview_panel;
mod problems_panel;
mod psp_hub;
mod runtime;
mod search_panel;
mod servers;
mod settings_store;
mod settings_view;
mod syntax_store;
mod theme_store;
mod text_field;
mod webview_host;
mod widgets;
mod theme;
mod workspace;

use std::path::PathBuf;

use clap::Parser;
use gpui::prelude::*;
use gpui::{px, size, Application, Bounds, WindowBounds, WindowOptions};

use crate::settings_store::SettingsStore;
use crate::workspace::Workspace;

fn main() -> anyhow::Result<()> {
    // Must run before argument parsing so --help / errors can reach the terminal on Windows.
    console::attach_for_cli();
    let cli = cli::Cli::parse();
    let overrides = cli.overrides();
    let headless = cli.headless();

    // A folder argument sets the explorer root; files are opened as tabs.
    let mut root = None;
    let blank_tab = cli.paths.is_empty();
    let mut files: Vec<cli::Target> = Vec::new();
    for arg in &cli.paths {
        let target = cli::parse_target(arg);
        if target.path.is_dir() {
            root = Some(target.path);
        } else {
            files.push(target);
        }
    }
    // Language servers, the agent and MCP sandbox all need absolute paths.
    let absolute = |p: PathBuf| std::path::absolute(&p).unwrap_or(p);
    let files: Vec<cli::Target> = files.into_iter().map(|t| cli::Target { path: absolute(t.path), goto: t.goto }).collect();
    let root = root
        .map(absolute)
        .or_else(|| files.first().and_then(|f| f.path.parent().map(|p| p.to_path_buf())).filter(|p| !p.as_os_str().is_empty()))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));

    // Running as an MCP server: no window, and GPUI is never even initialised.
    if headless {
        return headless::run(overrides, root);
    }

    Application::new().with_assets(icons::Assets).run(move |cx| {
        let mut root = root;
        if let Err(e) = runtime::init(cx) {
            eprintln!("fatal: {e:#}");
            cx.quit();
            return;
        }
        cx.set_global(overrides);
        cx.set_global(mcp::McpState::default());
        SettingsStore::init(cx);
        // Servers an older version kept in settings.toml move into the action files first.
        servers::migrate_legacy(cx);
        theme_store::ThemeStore::init(cx);
        icon_theme::IconStore::init(cx);
        syntax_store::SyntaxStore::init(cx);
        // A plain launch (no paths given) reopens the folder of the last run if it still exists.
        if blank_tab {
            if let Some(last) = SettingsStore::get(cx).last_folder.clone().filter(|p| p.is_dir()) {
                root = last;
            }
        }
        actions_store::ActionsStore::init(cx);
        folder_watch::start(cx);
        features::Features::init(cx);
        actions::bind_keys(cx);

        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                let workspace = cx.new(|cx| Workspace::new(root, files, blank_tab, window, cx));
                let handle = workspace.clone();
                window.on_window_should_close(cx, move |window, cx| {
                    handle.update(cx, |ws, cx| ws.request_quit(window, cx))
                });
                workspace
            },
        );
        match opened {
            Ok(_) => cx.activate(true),
            Err(e) => {
                tracing::error!("failed to open window: {e:#}");
                cx.quit();
            }
        }
    });
    Ok(())
}
