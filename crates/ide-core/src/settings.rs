use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

const APP_DIR: &str = ".falcon-editor";

/// User configuration directory: `.falcon-editor` in the home folder (`~/.falcon-editor`).
/// Setting `FALCON_EDITOR_CONFIG_DIR` overrides it (portable
/// installs, tests, trying a clean profile).
pub fn config_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("FALCON_EDITOR_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    dirs::home_dir().map(|d| d.join(APP_DIR)).ok_or(CoreError::NoConfigDir)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorSettings {
    pub font_family: String,
    pub font_size: f32,
    pub tab_width: usize,
    pub insert_spaces: bool,
    pub line_numbers: bool,
    pub wrap: bool,
    /// Syntax color theme name (bundled or from a `.tmTheme` in the grammars folder).
    pub theme: String,
    /// Name of the interface colour theme (a `*.theme` file); empty = the built-in dark theme.
    pub ui_theme: String,
    /// Name of the icon theme (a folder under `icons`); empty = the built-in icons.
    pub icon_theme: String,
    /// Folder with TextMate grammars; `None` = `<config>/grammars`.
    pub grammars_dir: Option<PathBuf>,
    /// Folder with per-file-type action files; `None` = `<config>/actions`.
    pub actions_dir: Option<PathBuf>,
}

impl Default for EditorSettings {
    fn default() -> Self {
        let font_family = if cfg!(target_os = "windows") {
            "Consolas"
        } else if cfg!(target_os = "macos") {
            "Menlo"
        } else {
            "DejaVu Sans Mono"
        };
        Self {
            font_family: font_family.into(),
            font_size: 14.0,
            tab_width: 4,
            insert_spaces: true,
            line_numbers: true,
            wrap: false,
            theme: "base16-ocean.dark".into(),
            ui_theme: String::new(),
            icon_theme: String::new(),
            grammars_dir: None,
            actions_dir: None,
        }
    }
}

impl EditorSettings {
    pub const MIN_FONT: f32 = 8.0;
    pub const MAX_FONT: f32 = 48.0;
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LspServerConfig {
    pub name: String,
    pub enabled: bool,
    /// File extensions (without dot) this server handles.
    pub extensions: Vec<String>,
    pub language_id: String,
    pub command: String,
    pub args: Vec<String>,
    /// Files whose presence marks a project root (e.g. `Cargo.toml`).
    pub root_markers: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// If set, connect to `127.0.0.1:<port>` instead of using stdio (the command is still
    /// launched first when non-empty; `{port}` in args is replaced).
    pub port: Option<u16>,
    /// A JSON object sent to the server as `initializationOptions`; empty for none.
    pub init_options: String,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BspServerConfig {
    pub name: String,
    pub enabled: bool,
    /// File extensions (without dot) whose files start this build server.
    pub extensions: Vec<String>,
    pub command: String,
    pub args: Vec<String>,
    pub root_markers: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// If set, connect to `127.0.0.1:<port>` instead of using stdio (the command is still launched
    /// first when non-empty; `{port}` in args is replaced).
    pub port: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PspServerConfig {
    pub name: String,
    pub enabled: bool,
    /// File extensions (without dot) whose files this preview server shows.
    pub extensions: Vec<String>,
    pub command: String,
    pub args: Vec<String>,
    pub root_markers: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// The format to ask for first (`html`, `svg`, `png`, `rgba`); empty = the server's choice.
    pub format: String,
    /// Connect over TCP to this port instead of using stdio.
    pub port: Option<u16>,
    /// Connect to this Unix domain socket or Windows named pipe instead of using stdio.
    pub pipe: String,
    /// The editor renders these files itself in its web view (no server program).
    pub internal: bool,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DapAdapterConfig {
    pub name: String,
    pub enabled: bool,
    pub extensions: Vec<String>,
    pub language_id: String,
    pub command: String,
    pub args: Vec<String>,
    /// If set, connect over TCP to this port instead of using stdio.
    pub port: Option<u16>,
    pub adapter_type: String,
    /// JSON text merged into the launch request.
    pub launch_defaults: String,
}

/// An MCP server whose tools the coding agent may call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpServerConfig {
    /// How the agent refers to the server (letters, digits, `_` and `-`).
    pub name: String,
    pub enabled: bool,
    /// The program to start (it speaks MCP on stdin / stdout); empty when `address` or `url` is used.
    pub command: String,
    pub args: Vec<String>,
    /// `host:port` of a server that is already running (instead of starting `command`).
    pub address: String,
    /// `http://` or `https://` URL of an HTTP server (Streamable HTTP, or the older HTTP + SSE).
    pub url: String,
    /// Run its tools without asking each time. Off: every call is asked for in the agent panel.
    pub auto_approve: bool,
    /// Environment variables of the started program (written last: TOML tables).
    pub env: BTreeMap<String, String>,
    /// Headers sent with every HTTP request, e.g. `Authorization = "Bearer ..."` (kept in plain text).
    pub headers: BTreeMap<String, String>,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
            command: String::new(),
            args: Vec::new(),
            address: String::new(),
            url: String::new(),
            auto_approve: false,
            env: BTreeMap::new(),
            headers: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSettings {
    pub base_url: String,
    pub model: String,
    pub temperature: f32,
    pub context_window: u32,
    pub allow_file_edits: bool,
    pub allow_run_commands: bool,
    /// Let the agent see the project's directory structure and read, list and search its files itself.
    pub allow_file_reads: bool,
    /// "ollama" (native /api/chat) or "openai" (OpenAI-compatible /v1/chat/completions).
    pub api_kind: String,
    /// Sent as a Bearer token when non-empty. Stored in plain text in settings.toml.
    pub api_key: String,
    /// Extra instructions appended to the agent's system prompt.
    pub system_prompt: String,
    /// Let the agent answer with generative UI (OpenUI Lang blocks rendered in the agent panel).
    pub openui_enabled: bool,
    /// Width of the agent panel when docked at the right (pixels; dragged with the panel's left edge).
    pub panel_width: f32,
    /// MCP servers whose tools the agent can call (written last: they are TOML tables).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<McpServerConfig>,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            // No model server is assumed: the user sets one in Settings > Coding Agent.
            base_url: String::new(),
            model: String::new(),
            temperature: 0.2,
            context_window: 32768,
            allow_file_edits: true,
            allow_run_commands: false,
            allow_file_reads: true,
            api_kind: "ollama".into(),
            api_key: String::new(),
            system_prompt: String::new(),
            openui_enabled: false,
            panel_width: 460.0,
            mcp_servers: Vec::new(),
        }
    }
}

/// Persisted settings. The MCP server has none: it is configured on the command line only.
/// (An `[mcp]` table left in an older settings file is ignored.)
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub editor: EditorSettings,
    /// Language servers and debug adapters now live in the per-file-type action files. These lists
    /// hold what the action files define (filled in at run time) and are never written to
    /// `settings.toml`; entries found there by an older version are read once so they can be moved.
    #[serde(skip_serializing)]
    pub lsp: Vec<LspServerConfig>,
    #[serde(skip_serializing)]
    pub dap: Vec<DapAdapterConfig>,
    /// Build servers (BSP), defined in the action files like the two lists above.
    #[serde(skip_serializing)]
    pub bsp: Vec<BspServerConfig>,
    /// Preview servers (PSP), defined in the action files too.
    #[serde(skip_serializing)]
    pub psp: Vec<PspServerConfig>,
    pub agent: AgentSettings,
    /// Files opened most recently, newest first (File > Recent Files).
    pub recent_files: Vec<PathBuf>,
    /// The folder that was open when the editor last ran; reopened on a plain launch if it still exists.
    pub last_folder: Option<PathBuf>,
    /// Files that were open in tabs (in tab order) and the one that was active; restored on a plain launch.
    pub open_tabs: Vec<PathBuf>,
    pub active_tab: Option<PathBuf>,
}

/// Folders searched for a kind of resource (`themes`, `icons`): the one next to the executable
/// (shipped as plain files), then the user's own `primary`, whose entries win.
pub fn resource_dirs(name: &str, primary: PathBuf) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = bundled_dirs(name).into_iter().filter(|d| *d != primary).collect();
    dirs.push(primary);
    dirs
}

/// Where an installer puts the shipped copy of `name` (`grammars`, `actions`, `themes`, `icons`):
/// next to the executable (Windows, portable installs), in the `Resources` folder of a macOS app
/// bundle, in `../lib/<program name>` (the deb and AppImage layout of cargo-packager, with the
/// program in `/usr/bin`), or in `../share/falcon-editor` (a Linux prefix). Only folders that exist
/// are returned.
pub fn bundled_dirs(name: &str) -> Vec<PathBuf> {
    let Some(exe) = std::env::current_exe().ok() else { return Vec::new() };
    let (Some(exe_dir), Some(stem)) = (exe.parent(), exe.file_stem().map(|s| s.to_string_lossy().into_owned())) else { return Vec::new() };
    bundled_dirs_for(exe_dir, &stem, name)
}

fn bundled_dirs_for(exe_dir: &Path, program: &str, name: &str) -> Vec<PathBuf> {
    let mut candidates = vec![exe_dir.join(name)];
    if let Some(parent) = exe_dir.parent() {
        candidates.push(parent.join("Resources").join(name));
        candidates.push(parent.join("lib").join(program).join(name));
        candidates.push(parent.join("share").join("falcon-editor").join(name));
    }
    candidates.into_iter().filter(|p| p.is_dir()).collect()
}

/// How many recent files are remembered.
pub const MAX_RECENT_FILES: usize = 12;

impl Settings {
    /// Put `path` at the top of the recent files (once), keeping the list short.
    pub fn note_recent(&mut self, path: &Path) {
        self.recent_files.retain(|p| p != path);
        self.recent_files.insert(0, path.to_path_buf());
        self.recent_files.truncate(MAX_RECENT_FILES);
    }

    pub fn default_path() -> Result<PathBuf> {
        Ok(config_dir()?.join("settings.toml"))
    }

    /// Load from `path`; a missing file yields defaults.
    pub fn load_from(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(toml::from_str(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(CoreError::io(path, e)),
        }
    }

    /// Atomically write to `path` (temp file + rename), creating parent directories.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|e| CoreError::io(&tmp, e))?;
        std::fs::rename(&tmp, path).map_err(|e| CoreError::io(path, e))
    }

    pub fn grammars_dir(&self) -> Result<PathBuf> {
        match &self.editor.grammars_dir {
            Some(p) => Ok(p.clone()),
            None => Ok(config_dir()?.join("grammars")),
        }
    }

    pub fn themes_dir(&self) -> Result<PathBuf> {
        Ok(config_dir()?.join("themes"))
    }

    pub fn icons_dir(&self) -> Result<PathBuf> {
        Ok(config_dir()?.join("icons"))
    }

    pub fn actions_dir(&self) -> Result<PathBuf> {
        match &self.editor.actions_dir {
            Some(p) => Ok(p.clone()),
            None => Ok(config_dir()?.join("actions")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_round_trips() {
        let s = Settings { last_folder: Some("/proj".into()), open_tabs: vec!["/proj/a.rs".into(), "/proj/b.rs".into()], active_tab: Some("/proj/b.rs".into()), ..Default::default() };
        let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!((back.last_folder, back.open_tabs, back.active_tab), (s.last_folder, s.open_tabs, s.active_tab));
        let old: Settings = toml::from_str("recent_files = []").unwrap();
        assert!(old.last_folder.is_none() && old.open_tabs.is_empty());
    }

    #[test]
    fn shipped_folders_are_found_in_every_install_layout() {
        let base = std::env::temp_dir().join(format!("ide-bundled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for dir in ["win/grammars", "app/Contents/MacOS", "app/Contents/Resources/themes", "usr/bin", "usr/share/falcon-editor/icons", "usr/lib/Falcon-Editor/actions"] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
        }
        assert_eq!(bundled_dirs_for(&base.join("win"), "Falcon-Editor", "grammars"), [base.join("win/grammars")]);
        assert!(bundled_dirs_for(&base.join("win"), "Falcon-Editor", "themes").is_empty());
        assert_eq!(bundled_dirs_for(&base.join("app/Contents/MacOS"), "Falcon-Editor", "themes"), [base.join("app/Contents/Resources/themes")]);
        assert_eq!(bundled_dirs_for(&base.join("usr/bin"), "Falcon-Editor", "icons"), [base.join("usr/share/falcon-editor/icons")]);
        assert_eq!(bundled_dirs_for(&base.join("usr/bin"), "Falcon-Editor", "actions"), [base.join("usr/lib/Falcon-Editor/actions")]);
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn recent_files_are_newest_first_without_duplicates_and_capped() {
        let mut s = Settings::default();
        for i in 0..20 {
            s.note_recent(Path::new(&format!("/f{i}")));
        }
        s.note_recent(Path::new("/f15"));
        assert_eq!(s.recent_files.len(), MAX_RECENT_FILES);
        assert_eq!(s.recent_files[0], Path::new("/f15"));
        assert_eq!(s.recent_files.iter().filter(|p| **p == Path::new("/f15")).count(), 1);
        let text = toml::to_string_pretty(&s).unwrap();
        assert_eq!(toml::from_str::<Settings>(&text).unwrap().recent_files, s.recent_files);
    }

    #[test]
    fn round_trip_and_partial_files() {
        let dir = std::env::temp_dir().join(format!("ide-settings-test-{}", std::process::id()));
        let path = dir.join("settings.toml");
        let mut s = Settings::default();
        s.editor.font_size = 18.0;
        s.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path).unwrap(), s);

        std::fs::write(&path, "[editor]\ntab_width = 2\n").unwrap();
        let partial = Settings::load_from(&path).unwrap();
        assert_eq!(partial.editor.tab_width, 2);
        assert_eq!(partial.editor.font_size, 14.0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn servers_from_an_older_file_are_read_but_never_written_back() {
        let dir = std::env::temp_dir().join(format!("ide-settings-servers-{}", std::process::id()));
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "[[lsp]]
name = \"gopls\"
enabled = true
extensions = [\"go\"]
command = \"gopls\"

[[dap]]
name = \"delve\"
extensions = [\"go\"]
command = \"dlv\"
").unwrap();
        let s = Settings::load_from(&path).unwrap();
        assert_eq!((s.lsp.len(), s.dap.len()), (1, 1));
        assert_eq!(s.lsp[0].command, "gopls");
        s.save_to(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("lsp") && !text.contains("dap") && !text.contains("gopls"), "{text}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn mcp_servers_round_trip() {
        let dir = std::env::temp_dir().join(format!("ide-settings-mcp-{}", std::process::id()));
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Settings::default();
        s.agent.mcp_servers.push(McpServerConfig { name: "git".into(), command: "uvx".into(), args: vec!["mcp-server-git".into()], auto_approve: true, ..Default::default() });
        s.agent.mcp_servers.push(McpServerConfig { name: "remote".into(), address: "127.0.0.1:7000".into(), enabled: false, ..Default::default() });
        s.agent.mcp_servers.push(McpServerConfig {
            name: "web".into(),
            url: "https://example.com/mcp".into(),
            headers: [("Authorization".to_string(), "Bearer t".to_string())].into(),
            env: [("KEY".to_string(), "v".to_string())].into(),
            ..Default::default()
        });
        s.save_to(&path).unwrap();
        let back = Settings::load_from(&path).unwrap();
        assert_eq!(back.agent.mcp_servers, s.agent.mcp_servers);
        // Older files without MCP servers load with none.
        std::fs::write(&path, "[agent]
model = \"m\"
").unwrap();
        assert!(Settings::load_from(&path).unwrap().agent.mcp_servers.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn legacy_mcp_table_is_ignored() {
        let dir = std::env::temp_dir().join(format!("ide-settings-legacy-{}", std::process::id()));
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "[editor]\ntab_width = 2\n\n[mcp]\nstdio = true\ntcp = true\ntcp_bind = \"0.0.0.0:1\"\n").unwrap();
        let s = Settings::load_from(&path).expect("old files with an [mcp] table still load");
        assert_eq!(s.editor.tab_width, 2);
        // Saving drops the obsolete table.
        s.save_to(&path).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("mcp"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_file_is_default() {
        let s = Settings::load_from(Path::new("/definitely/not/here.toml")).unwrap();
        assert_eq!(s, Settings::default());
    }
}
