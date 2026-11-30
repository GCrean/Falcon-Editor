//! Language servers and debug adapters are defined next to the actions of their file type, in the
//! `[lsp]` and `[dap]` tables of the action files. This module turns those definitions into the
//! configs the language-server and debugger code uses, switches them on and off by editing the file,
//! and moves entries that an older version kept in `settings.toml` into the action files.
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::App;
use ide_actions::{ActionSet, BspSpec, DapSpec, LspSpec, PspSpec, ServerDef};
use ide_core::settings::{BspServerConfig, DapAdapterConfig, LspServerConfig, PspServerConfig};
use serde::Serialize;

use crate::actions_store::ActionsStore;
use crate::settings_store::SettingsStore;

/// Entries from an old `settings.toml` could not be moved; keep them in memory until they can.
static LEGACY_PENDING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Lsp,
    Dap,
    Bsp,
    Psp,
}

impl Kind {
    fn table(self) -> &'static str {
        match self {
            Kind::Lsp => "lsp",
            Kind::Dap => "dap",
            Kind::Bsp => "bsp",
            Kind::Psp => "psp",
        }
    }
}

fn language_id(explicit: &str, extensions: &[String]) -> String {
    if explicit.trim().is_empty() { extensions.first().cloned().unwrap_or_default() } else { explicit.trim().to_string() }
}

pub fn lsp_config(def: &ServerDef<LspSpec>) -> LspServerConfig {
    let s = &def.spec;
    LspServerConfig {
        name: if s.name.trim().is_empty() { s.command.clone() } else { s.name.clone() },
        enabled: s.enabled,
        extensions: def.extensions.clone(),
        language_id: language_id(&s.language_id, &def.extensions),
        command: s.command.clone(),
        args: s.args.clone(),
        root_markers: s.root_markers.clone(),
        env: s.env.clone(),
        port: s.port,
        init_options: s.init_options.clone(),
    }
}

pub fn dap_config(def: &ServerDef<DapSpec>) -> DapAdapterConfig {
    let s = &def.spec;
    DapAdapterConfig {
        name: if s.name.trim().is_empty() { s.command.clone() } else { s.name.clone() },
        enabled: s.enabled,
        extensions: def.extensions.clone(),
        language_id: language_id(&s.language_id, &def.extensions),
        command: s.command.clone(),
        args: s.args.clone(),
        port: s.port,
        adapter_type: s.adapter_type.clone(),
        launch_defaults: s.launch_defaults.clone(),
    }
}

pub fn bsp_config(def: &ServerDef<BspSpec>) -> BspServerConfig {
    let s = &def.spec;
    BspServerConfig {
        name: if s.name.trim().is_empty() { s.command.clone() } else { s.name.clone() },
        enabled: s.enabled,
        extensions: def.extensions.clone(),
        command: s.command.clone(),
        args: s.args.clone(),
        root_markers: s.root_markers.clone(),
        env: s.env.clone(),
        port: s.port,
    }
}

pub fn psp_config(def: &ServerDef<PspSpec>) -> PspServerConfig {
    let s = &def.spec;
    PspServerConfig {
        name: if s.name.trim().is_empty() { s.command.clone() } else { s.name.clone() },
        enabled: s.enabled,
        extensions: def.extensions.clone(),
        command: s.command.clone(),
        args: s.args.clone(),
        root_markers: s.root_markers.clone(),
        env: s.env.clone(),
        format: s.format.trim().to_ascii_lowercase(),
        port: s.port,
        pipe: s.pipe.trim().to_string(),
        internal: s.internal,
    }
}

/// Every kind of server defined by `set`, in the order the settings screen lists them.
pub struct Derived {
    pub lsp: Vec<LspServerConfig>,
    pub dap: Vec<DapAdapterConfig>,
    pub bsp: Vec<BspServerConfig>,
    pub psp: Vec<PspServerConfig>,
}

pub fn derive(set: &ActionSet) -> Derived {
    Derived {
        lsp: set.lsp_servers().iter().map(lsp_config).collect(),
        dap: set.dap_adapters().iter().map(dap_config).collect(),
        bsp: set.bsp_servers().iter().map(bsp_config).collect(),
        psp: set.psp_servers().iter().map(psp_config).collect(),
    }
}

/// Hand the servers defined in the action files to the rest of the program.
pub fn sync(cx: &mut App) {
    if LEGACY_PENDING.load(Ordering::Relaxed) {
        return;
    }
    let Some(set) = ActionsStore::get(cx) else { return };
    SettingsStore::set_servers(cx, derive(&set));
}

/// Switch a server or adapter on or off by editing `enabled` in the action file that defines it.
pub fn set_enabled(cx: &mut App, kind: Kind, source: &Path, enabled: bool) -> Result<(), String> {
    let text = std::fs::read_to_string(source).map_err(|e| format!("{}: {e}", source.display()))?;
    let edited = ide_actions::set_table_enabled(&text, kind.table(), enabled).ok_or_else(|| format!("{} has no [{}] table", source.display(), kind.table()))?;
    std::fs::write(source, edited).map_err(|e| format!("{}: {e}", source.display()))?;
    ActionsStore::reload(cx, Duration::ZERO);
    Ok(())
}

/// What the "add a server" form of the settings screen collects.
pub struct NewServer {
    pub name: String,
    /// The file types it serves (extensions, with or without the dot).
    pub extensions: Vec<String>,
    pub command: String,
    pub args: Vec<String>,
    /// LSP: the language id. DAP: the adapter type. BSP: root marker files (comma separated). PSP: the
    /// preferred format.
    pub extra: String,
    /// Language servers: files that mark a project's root.
    pub root_markers: Vec<String>,
    /// Language servers: a JSON object for the server's `initializationOptions` (empty for none).
    pub init_options: String,
    /// Connect over TCP to this port instead of using stdio (the command may then be empty).
    pub port: Option<u16>,
    /// Preview servers: the editor renders the files itself, no program is needed.
    pub internal: bool,
}

/// Initialization options are empty or one JSON object.
pub fn check_init_options(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Ok(());
    }
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(v) if v.is_object() => Ok(()),
        Ok(_) => Err("The initialization options must be a JSON object, e.g. {\"semanticTokens\": true}.".into()),
        Err(e) => Err(format!("The initialization options are not valid JSON: {e}")),
    }
}

/// Define a new server or adapter: its table goes into the action file of its file type (a new file when the
/// type has none). A file type has one server of each kind, so a type that already has one is refused.
pub fn add_server(cx: &mut App, kind: Kind, new: NewServer) -> Result<String, String> {
    let extensions: Vec<String> = new.extensions.iter().map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase()).filter(|e| !e.is_empty()).collect();
    if extensions.is_empty() {
        return Err("Enter the file extensions the server is for, e.g. rs or py, pyi.".into());
    }
    if new.command.trim().is_empty() && new.port.is_none() && !(new.internal && kind == Kind::Psp) {
        return Err("Enter the command that starts the server (or a TCP port to connect to).".into());
    }
    if new.port == Some(0) {
        return Err("The TCP port must be between 1 and 65535.".into());
    }
    if kind == Kind::Lsp {
        check_init_options(&new.init_options)?;
    }
    let dir = SettingsStore::get(cx).actions_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let set = ActionSet::load(&dir);
    if let Some(existing) = set.for_extension(&extensions[0]) {
        let has = match kind {
            Kind::Lsp => existing.lsp.is_some(),
            Kind::Dap => existing.dap.is_some(),
            Kind::Bsp => existing.bsp.is_some(),
            Kind::Psp => existing.psp.is_some(),
        };
        if has {
            return Err(format!("The file type {} already has one ({}). Remove it first or edit its action file.", existing.name, existing.source.display()));
        }
    }
    let name = if !new.name.trim().is_empty() {
        new.name.trim().to_string()
    } else if new.command.trim().is_empty() && new.internal {
        format!("{} (built-in)", extensions[0])
    } else if new.command.trim().is_empty() {
        format!("{} (port {})", extensions[0], new.port.unwrap_or_default())
    } else {
        new.command.trim().to_string()
    };
    let extra = new.extra.trim().to_string();
    let value = match kind {
        Kind::Lsp => toml::Value::try_from(LspSpec { name: name.clone(), command: new.command.clone(), args: new.args, language_id: if extra.is_empty() { extensions[0].clone() } else { extra }, root_markers: new.root_markers.clone(), port: new.port, init_options: new.init_options.trim().to_string(), ..Default::default() }),
        Kind::Dap => toml::Value::try_from(DapSpec { name: name.clone(), command: new.command.clone(), args: new.args, adapter_type: extra, port: new.port, ..Default::default() }),
        Kind::Bsp => toml::Value::try_from(BspSpec { name: name.clone(), command: new.command.clone(), args: new.args, root_markers: extra.split(',').map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).collect(), port: new.port, ..Default::default() }),
        Kind::Psp => {
            let format = extra.to_ascii_lowercase();
            if !format.is_empty() && !matches!(format.as_str(), "html" | "svg" | "png" | "rgba") {
                return Err("The preferred format is html, svg, png or rgba (or empty).".into());
            }
            toml::Value::try_from(PspSpec { name: name.clone(), command: new.command.clone(), args: new.args, format, port: new.port, internal: new.internal, ..Default::default() })
        }
    }
    .map_err(|e| e.to_string())?;
    let mut table = toml::Table::new();
    table.insert(kind.table().to_string(), value);
    let text = toml::to_string_pretty(&table).map_err(|e| e.to_string())?;
    write_entry(&dir, &extensions, kind, text)?;
    ActionsStore::reload(cx, Duration::ZERO);
    Ok(name)
}

/// Remove a server or adapter: its table leaves the action file that defines it (the file's actions stay).
pub fn remove_server(cx: &mut App, kind: Kind, source: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(source).map_err(|e| format!("{}: {e}", source.display()))?;
    let edited = ide_actions::remove_table(&text, kind.table()).ok_or_else(|| format!("{} has no [{}] table", source.display(), kind.table()))?;
    std::fs::write(source, edited).map_err(|e| format!("{}: {e}", source.display()))?;
    ActionsStore::reload(cx, Duration::ZERO);
    Ok(())
}

#[derive(Serialize)]
struct LspTable<'a> {
    lsp: &'a LspSpec,
}

#[derive(Serialize)]
struct DapTable<'a> {
    dap: &'a DapSpec,
}

fn lsp_spec(c: &LspServerConfig) -> LspSpec {
    LspSpec { name: c.name.clone(), enabled: c.enabled, command: c.command.clone(), args: c.args.clone(), language_id: c.language_id.clone(), root_markers: c.root_markers.clone(), env: c.env.clone(), port: c.port, init_options: c.init_options.clone() }
}

fn dap_spec(c: &DapAdapterConfig) -> DapSpec {
    DapSpec { name: c.name.clone(), enabled: c.enabled, command: c.command.clone(), args: c.args.clone(), language_id: c.language_id.clone(), port: c.port, adapter_type: c.adapter_type.clone(), launch_defaults: c.launch_defaults.clone() }
}

/// Put one server or adapter table into the action file of its file type (creating the file when the
/// type has none); replaces a table of the same kind that is already there.
fn write_entry(dir: &Path, extensions: &[String], kind: Kind, table: String) -> Result<(), String> {
    let first = extensions.first().map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase()).unwrap_or_default();
    let set = ActionSet::load(dir);
    let existing = set.for_extension(&first).map(|t| t.source.clone());
    let (path, text) = match existing {
        Some(path) => {
            let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            (path, text)
        }
        None => {
            // Named after the file type; the extension stands in for it when the type is not known.
            let type_name = first.to_ascii_uppercase();
            let mut path = dir.join(ide_actions::file_name_for(&type_name));
            let mut n = 2;
            while path.exists() {
                path = dir.join(ide_actions::file_name_for(&format!("{type_name} {n}")));
                n += 1;
            }
            let exts = extensions.iter().map(|e| format!("\"{}\"", e.trim_start_matches('.'))).collect::<Vec<_>>().join(", ");
            (path, format!("# Actions, language server and debug adapter for these files.\nname = \"{type_name}\"\nextensions = [{exts}]\n"))
        }
    };
    let updated = ide_actions::upsert_table(&text, kind.table(), &table);
    std::fs::write(&path, updated).map_err(|e| format!("{}: {e}", path.display()))
}

fn move_legacy(dir: &Path, lsp: &[LspServerConfig], dap: &[DapAdapterConfig]) -> Result<usize, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut moved = 0;
    for c in lsp {
        let table = toml::to_string_pretty(&LspTable { lsp: &lsp_spec(c) }).map_err(|e| e.to_string())?;
        write_entry(dir, &c.extensions, Kind::Lsp, table)?;
        moved += 1;
    }
    for c in dap {
        let table = toml::to_string_pretty(&DapTable { dap: &dap_spec(c) }).map_err(|e| e.to_string())?;
        write_entry(dir, &c.extensions, Kind::Dap, table)?;
        moved += 1;
    }
    Ok(moved)
}

/// Move language servers and debug adapters found in `settings.toml` into the action files, once.
/// Runs at start-up before the action files are loaded.
pub fn migrate_legacy(cx: &mut App) {
    let settings = SettingsStore::get(cx);
    if let Ok(dir) = settings.actions_dir() {
        for (from, to) in ide_actions::rename_legacy_files(&dir) {
            tracing::info!("renamed {} to {}", from.display(), to.display());
        }
    }
    if settings.lsp.is_empty() && settings.dap.is_empty() {
        return;
    }
    let (lsp, dap) = (settings.lsp.clone(), settings.dap.clone());
    let Ok(dir) = settings.actions_dir() else { return };
    match move_legacy(&dir, &lsp, &dap) {
        Ok(n) => {
            tracing::info!("moved {n} language server / debug adapter definition(s) into {}", dir.display());
            SettingsStore::update(cx, |s| {
                s.lsp.clear();
                s.dap.clear();
            });
            SettingsStore::flush(cx);
        }
        Err(e) => {
            tracing::error!("could not move server settings into the action files: {e}");
            LEGACY_PENDING.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("falcon-servers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn legacy_lsp(name: &str, ext: &str, command: &str) -> LspServerConfig {
        LspServerConfig { name: name.into(), enabled: true, extensions: vec![ext.into()], language_id: ext.into(), command: command.into(), root_markers: vec!["go.mod".into()], ..Default::default() }
    }

    #[test]
    fn old_settings_are_moved_into_new_and_existing_action_files() {
        let dir = temp("move");
        // An existing file type keeps its actions and gets the server's table.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Rust.actions"), "name = \"Rust\"\nextensions = [\"rs\"]\n\n[[action]]\nid = \"b\"\nlabel = \"Build\"\ncommand = \"cargo\"\n").unwrap();
        let mut env = std::collections::BTreeMap::new();
        env.insert("RA_LOG".to_string(), "info".to_string());
        let rust = LspServerConfig { env, ..legacy_lsp("my-rust-analyzer", "rs", "rust-analyzer") };
        let go = legacy_lsp("gopls", "go", "gopls");
        let delve = DapAdapterConfig { name: "delve".into(), enabled: true, extensions: vec!["go".into()], command: "dlv".into(), args: vec!["dap".into()], port: Some(38697), adapter_type: "go".into(), launch_defaults: "{\"mode\":\"debug\"}".into(), ..Default::default() };
        assert_eq!(move_legacy(&dir, &[rust, go], &[delve]).unwrap(), 3);

        let set = ActionSet::load(&dir);
        assert!(set.issues.is_empty(), "{:?}", set.issues);
        let rs = set.for_extension("rs").unwrap();
        assert_eq!(rs.actions.len(), 1, "actions are kept");
        let lsp = set.lsp_servers();
        let ra = lsp.iter().find(|d| d.spec.command == "rust-analyzer").unwrap();
        assert_eq!((ra.spec.name.as_str(), ra.spec.env["RA_LOG"].as_str()), ("my-rust-analyzer", "info"));
        let g = lsp.iter().find(|d| d.spec.command == "gopls").unwrap();
        assert_eq!(g.extensions, ["go"]);
        let d = set.dap_adapters();
        assert_eq!((d.len(), d[0].spec.port, d[0].spec.launch_defaults.as_str()), (1, Some(38697), "{\"mode\":\"debug\"}"));
        assert_eq!(d[0].source, g.source, "the debug adapter joins the Go file");

        // The derived configs match what was moved.
        let Derived { lsp: derived_lsp, dap: derived_dap, .. } = derive(&set);
        assert!(derived_lsp.iter().any(|c| c.name == "gopls" && c.language_id == "go" && c.enabled));
        assert_eq!(derived_dap[0].command, "dlv");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_missing_folder_is_created_and_the_old_servers_replace_the_ones_in_a_file() {
        let dir = temp("fresh").join("actions");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Go.actions"), "name = \"Go\"
extensions = [\"go\"]
[lsp]
command = \"gopls\"

[[action]]
id = \"run\"
label = \"Go Run\"
command = \"go\"
").unwrap();
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Go.actions"), "name = \"Go\"
extensions = [\"go\"]
[lsp]
command = \"gopls\"

[[action]]
id = \"run\"
label = \"Go Run\"
command = \"go\"
").unwrap();
        let custom = LspServerConfig { args: vec!["--special".into()], ..legacy_lsp("gopls", "go", "gopls-custom") };
        move_legacy(&dir, &[custom], &[]).unwrap();
        let set = ActionSet::load(&dir);
        let lsp = set.lsp_servers();
        let go = lsp.iter().find(|d| d.extensions == ["go"]).unwrap();
        assert_eq!((go.spec.command.as_str(), go.spec.args.clone()), ("gopls-custom", vec!["--special".to_string()]), "the old setting wins");
        assert_eq!(set.for_extension("go").unwrap().actions.len(), 1, "the file keeps its actions");
        let fresh = temp("fresh2").join("new");
        move_legacy(&fresh, &[legacy_lsp("x", "zz", "xls")], &[]).unwrap();
        assert!(fresh.join("ZZ.actions").exists());
        std::fs::remove_dir_all(fresh.parent().unwrap()).ok();
        std::fs::remove_dir_all(dir.parent().unwrap()).ok();
    }
}
