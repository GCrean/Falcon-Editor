//! Which optional features actually work on this machine. UI entry points for a feature (rail icons,
//! status chips, palette commands, action buttons) are only shown while it is available:
//!
//! * language features: an enabled language server whose program is installed
//! * debugging: an enabled debug adapter whose program is installed (or a port-only adapter)
//! * building: an enabled build server (BSP) whose program is installed, or one the workspace announces
//!   in `.bsp/`
//! * previews: an enabled preview server (PSP) whose program is installed, or one announced in `.psp/`
//! * coding agent: the model server answers
//! * file-type actions: the action's program is installed
//!
//! Settings screens stay reachable regardless, because that is where a missing tool gets configured.
use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use gpui::{App, Global};
use ide_core::Settings;

use crate::actions_store::ActionsStore;
use crate::runtime;
use crate::settings_store::SettingsStore;

#[derive(Default)]
pub struct Features {
    /// A language server is configured, enabled and installed.
    pub lsp: bool,
    /// A debug adapter is configured, enabled and installed.
    pub dap: bool,
    /// A build server is configured, enabled and installed.
    pub bsp: bool,
    /// A preview server is configured, enabled and installed.
    pub psp: bool,
    /// The configured model server is reachable.
    pub agent: bool,
    /// Why the agent is unavailable (shown in Settings).
    pub agent_detail: Option<String>,
    /// Installed-ness of every command we looked at (servers, adapters, actions).
    commands: HashMap<String, bool>,
    generation: u64,
}

impl Global for Features {}

/// Commands of every enabled/configured thing that depends on an external program.
fn commands_to_check(settings: &Settings, action_commands: &[String]) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for c in &settings.lsp {
        if !c.command.trim().is_empty() {
            set.insert(c.command.trim().to_string());
        }
    }
    for c in &settings.dap {
        if !c.command.trim().is_empty() {
            set.insert(c.command.trim().to_string());
        }
    }
    for c in &settings.bsp {
        if !c.command.trim().is_empty() {
            set.insert(c.command.trim().to_string());
        }
    }
    for c in &settings.psp {
        if !c.command.trim().is_empty() {
            set.insert(c.command.trim().to_string());
        }
    }
    set.extend(action_commands.iter().filter(|c| !c.trim().is_empty()).map(|c| c.trim().to_string()));
    set
}

/// LSP is usable when an enabled server's program exists (or it is reached over a port only).
pub fn lsp_usable(settings: &Settings, installed: &dyn Fn(&str) -> bool) -> bool {
    settings.lsp.iter().any(|c| c.enabled && ((!c.command.trim().is_empty() && installed(&c.command)) || (c.command.trim().is_empty() && c.port.is_some())))
}

pub fn dap_usable(settings: &Settings, installed: &dyn Fn(&str) -> bool) -> bool {
    settings.dap.iter().any(|c| c.enabled && ((!c.command.trim().is_empty() && installed(&c.command)) || (c.command.trim().is_empty() && c.port.is_some())))
}

pub fn bsp_usable(settings: &Settings, installed: &dyn Fn(&str) -> bool) -> bool {
    settings.bsp.iter().any(|c| c.enabled && ((!c.command.trim().is_empty() && installed(&c.command)) || (c.command.trim().is_empty() && c.port.is_some())))
}

pub fn psp_usable(settings: &Settings, installed: &dyn Fn(&str) -> bool) -> bool {
    settings.psp.iter().any(|c| c.enabled && ((!c.command.trim().is_empty() && installed(&c.command)) || (c.command.trim().is_empty() && (c.port.is_some() || !c.pipe.is_empty()))
        || c.internal))
}

/// Whether `extensions` (as written in an action file, with or without a dot) include `ext`.
fn handles_extension(extensions: &[String], ext: &str) -> bool {
    extensions.iter().any(|e| e.trim().trim_start_matches('.').eq_ignore_ascii_case(ext))
}

/// An enabled server for `ext` that can be started: its program is installed, or it is reached over a port only.
fn server_for_extension<'a>(
    entries: impl Iterator<Item = (bool, &'a [String], &'a str, Option<u16>)>,
    ext: &str,
    installed: &dyn Fn(&str) -> bool,
) -> bool {
    entries.into_iter().any(|(enabled, extensions, command, port)| {
        enabled && handles_extension(extensions, ext) && ((!command.trim().is_empty() && installed(&command)) || (command.trim().is_empty() && port.is_some()))
    })
}

/// A usable language server handles files of type `ext`.
pub fn lsp_usable_for(settings: &Settings, ext: &str, installed: &dyn Fn(&str) -> bool) -> bool {
    server_for_extension(settings.lsp.iter().map(|c| (c.enabled, c.extensions.as_slice(), c.command.as_str(), c.port)), ext, installed)
}

/// A usable debug adapter handles files of type `ext`.
pub fn dap_usable_for(settings: &Settings, ext: &str, installed: &dyn Fn(&str) -> bool) -> bool {
    server_for_extension(settings.dap.iter().map(|c| (c.enabled, c.extensions.as_slice(), c.command.as_str(), c.port)), ext, installed)
}

fn extension_of(path: &std::path::Path) -> Option<String> {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase())
}

impl Features {
    /// A language server that is installed (or reached by port) handles `path`'s file type.
    pub fn lsp_for(cx: &App, path: Option<&std::path::Path>) -> bool {
        let Some(ext) = path.and_then(extension_of) else { return false };
        lsp_usable_for(SettingsStore::get(cx), &ext, &|c| Self::tool_available(cx, c))
    }

    /// A debug adapter that is installed (or reached by port) handles `path`'s file type.
    pub fn dap_for(cx: &App, path: Option<&std::path::Path>) -> bool {
        let Some(ext) = path.and_then(extension_of) else { return false };
        dap_usable_for(SettingsStore::get(cx), &ext, &|c| Self::tool_available(cx, c))
    }

    pub fn init(cx: &mut App) {
        cx.set_global(Features::default());
        Self::refresh(cx);
        // Tools get installed and servers start while the IDE is open: look again now and then.
        cx.spawn(async move |cx| loop {
            cx.background_executor().timer(Duration::from_secs(20)).await;
            if cx.update(|cx| Self::refresh(cx)).is_err() {
                break;
            }
        })
        .detach();
    }

    pub fn lsp(cx: &App) -> bool {
        cx.try_global::<Features>().is_some_and(|f| f.lsp)
    }
    pub fn dap(cx: &App) -> bool {
        cx.try_global::<Features>().is_some_and(|f| f.dap)
    }
    pub fn psp(cx: &App) -> bool {
        cx.try_global::<Features>().is_some_and(|f| f.psp)
    }
    pub fn bsp(cx: &App) -> bool {
        cx.try_global::<Features>().is_some_and(|f| f.bsp)
    }
    pub fn agent(cx: &App) -> bool {
        cx.try_global::<Features>().is_some_and(|f| f.agent)
    }
    pub fn agent_detail(cx: &App) -> Option<String> {
        cx.try_global::<Features>().and_then(|f| f.agent_detail.clone())
    }

    /// `Some(true/false)` once checked, `None` while unknown.
    pub fn command_installed(cx: &App, command: &str) -> Option<bool> {
        cx.try_global::<Features>().and_then(|f| f.commands.get(command.trim()).copied())
    }

    /// An action is offered only once its program is known to be installed.
    pub fn tool_available(cx: &App, command: &str) -> bool {
        Self::command_installed(cx, command) == Some(true)
    }

    /// Re-check everything in the background and update the UI when done.
    pub fn refresh(cx: &mut App) {
        let Some(store) = cx.try_global::<Features>() else { return };
        let generation = store.generation + 1;
        cx.global_mut::<Features>().generation = generation;

        let settings = SettingsStore::get(cx).clone();
        let action_commands: Vec<String> = ActionsStore::get(cx)
            .map(|set| set.types().iter().flat_map(|t| t.actions.iter().map(|a| a.command.clone())).collect())
            .unwrap_or_default();
        let endpoint = crate::agent_panel::endpoint(&settings.agent);
        let to_check = commands_to_check(&settings, &action_commands);

        let no_server = settings.agent.base_url.trim().is_empty();
        let probe = runtime::spawn(cx, async move {
            if no_server {
                return Err(ide_agent::AgentError::Protocol("no model server is configured (Settings > Coding Agent)".into()));
            }
            ide_agent::list_models(&endpoint).await
        });
        let executor = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let installed: HashMap<String, bool> = executor
                .spawn(async move { to_check.into_iter().map(|c| (c.clone(), ide_transport::program_available(&c))).collect() })
                .await;
            let agent = match probe.await {
                Ok(Ok(_)) => (true, None),
                Ok(Err(e)) => (false, Some(e.to_string())),
                Err(e) => (false, Some(e.to_string())),
            };
            cx.update(|cx| {
                let lookup = |c: &str| installed.get(c.trim()).copied().unwrap_or(false);
                let lsp = lsp_usable(&settings, &lookup);
                let dap = dap_usable(&settings, &lookup);
                let bsp = bsp_usable(&settings, &lookup);
                let psp = psp_usable(&settings, &lookup);
                let features = cx.global_mut::<Features>();
                if features.generation != generation {
                    return; // a newer check superseded this one
                }
                let changed = features.lsp != lsp || features.dap != dap || features.bsp != bsp || features.psp != psp || features.agent != agent.0 || features.commands != installed;
                features.lsp = lsp;
                features.dap = dap;
                features.bsp = bsp;
                features.psp = psp;
                features.agent = agent.0;
                features.agent_detail = agent.1;
                features.commands = installed;
                if changed {
                    cx.refresh_windows();
                }
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::settings::{DapAdapterConfig, LspServerConfig};

    fn lsp(name: &str, enabled: bool, command: &str, port: Option<u16>) -> LspServerConfig {
        LspServerConfig { name: name.into(), enabled, command: command.into(), port, ..Default::default() }
    }

    #[test]
    fn lsp_needs_an_enabled_installed_server() {
        let installed = |c: &str| c == "gopls";
        let mut s = Settings::default();
        assert!(!lsp_usable(&s, &installed), "nothing configured");
        s.lsp.push(lsp("rust-analyzer", true, "rust-analyzer", None));
        assert!(!lsp_usable(&s, &installed), "configured but not installed");
        s.lsp.push(lsp("gopls", false, "gopls", None));
        assert!(!lsp_usable(&s, &installed), "installed but disabled");
        s.lsp[1].enabled = true;
        assert!(lsp_usable(&s, &installed));
        let port_only = Settings { lsp: vec![lsp("remote", true, "", Some(9))], ..Default::default() };
        assert!(lsp_usable(&port_only, &installed), "a port-only server needs no program");
        let blank = Settings { lsp: vec![lsp("blank", true, "  ", None)], ..Default::default() };
        assert!(!lsp_usable(&blank, &installed));
    }

    #[test]
    fn dap_follows_the_same_rules() {
        let installed = |c: &str| c == "dlv";
        let adapter = |enabled, command: &str, port| DapAdapterConfig { name: "x".into(), enabled, command: command.into(), port, ..Default::default() };
        assert!(!dap_usable(&Settings::default(), &installed));
        assert!(!dap_usable(&Settings { dap: vec![adapter(true, "debugpy-nope", None)], ..Default::default() }, &installed));
        assert!(dap_usable(&Settings { dap: vec![adapter(true, "dlv", Some(5))], ..Default::default() }, &installed));
        assert!(!dap_usable(&Settings { dap: vec![adapter(false, "dlv", None)], ..Default::default() }, &installed));
    }

    #[test]
    fn servers_are_matched_by_file_type() {
        let installed = |c: &str| c == "gopls" || c == "dlv";
        let mut s = Settings::default();
        s.lsp.push(LspServerConfig { name: "go".into(), enabled: true, command: "gopls".into(), extensions: vec![".go".into()], ..Default::default() });
        s.dap.push(DapAdapterConfig { name: "go".into(), enabled: true, command: "dlv".into(), extensions: vec!["go".into()], ..Default::default() });
        assert!(lsp_usable_for(&s, "go", &installed));
        assert!(!lsp_usable_for(&s, "rs", &installed), "no server for .rs");
        assert!(dap_usable_for(&s, "GO", &installed));
        assert!(!dap_usable_for(&s, "py", &installed));
        s.dap[0].enabled = false;
        assert!(!dap_usable_for(&s, "go", &installed));
    }

    #[test]
    fn bsp_needs_an_enabled_installed_server() {
        let installed = |c: &str| c == "bloop";
        let server = |enabled, command: &str| ide_core::settings::BspServerConfig { name: "x".into(), enabled, command: command.into(), ..Default::default() };
        assert!(!bsp_usable(&Settings::default(), &installed));
        assert!(!bsp_usable(&Settings { bsp: vec![server(true, "missing")], ..Default::default() }, &installed));
        assert!(!bsp_usable(&Settings { bsp: vec![server(false, "bloop")], ..Default::default() }, &installed));
        assert!(bsp_usable(&Settings { bsp: vec![server(true, "bloop")], ..Default::default() }, &installed));
    }

    #[test]
    fn psp_needs_an_enabled_installed_server() {
        let installed = |c: &str| c == "dsl-preview";
        let server = |enabled, command: &str| ide_core::settings::PspServerConfig { name: "x".into(), enabled, command: command.into(), ..Default::default() };
        assert!(!psp_usable(&Settings::default(), &installed));
        assert!(!psp_usable(&Settings { psp: vec![server(true, "missing")], ..Default::default() }, &installed));
        assert!(!psp_usable(&Settings { psp: vec![server(false, "dsl-preview")], ..Default::default() }, &installed));
        assert!(psp_usable(&Settings { psp: vec![server(true, "dsl-preview")], ..Default::default() }, &installed));
    }

    #[test]
    fn collects_every_command_once() {
        let mut s = Settings::default();
        s.lsp.push(lsp("a", true, "gopls", None));
        s.lsp.push(lsp("b", false, "gopls", None));
        let cmds = commands_to_check(&s, &["cargo".into(), "cargo".into(), " ".into(), "python".into()]);
        assert_eq!(cmds.into_iter().collect::<Vec<_>>(), ["cargo", "gopls", "python"]);
    }
}
