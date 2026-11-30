use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::runner::RunSpec;
use crate::template::{expand, TemplateContext, TemplateError};

fn yes() -> bool {
    true
}

/// The `[lsp]` table of a file-type config: the language server for this file type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LspSpec {
    /// Display name; the command when empty.
    pub name: String,
    pub enabled: bool,
    pub command: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Defaults to the file type's first extension.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub language_id: String,
    /// Files whose presence marks a project root (e.g. `Cargo.toml`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub root_markers: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Connect to `127.0.0.1:<port>` instead of using stdio.
    pub port: Option<u16>,
    /// A JSON object handed to the server as its `initializationOptions` (and as the answer to its
    /// `workspace/configuration` requests), e.g. `'{"semanticTokens": true}'`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub init_options: String,
}

impl Default for LspSpec {
    fn default() -> Self {
        Self { name: String::new(), enabled: true, command: String::new(), args: Vec::new(), language_id: String::new(), root_markers: Vec::new(), env: BTreeMap::new(), port: None, init_options: String::new() }
    }
}

/// The `[dap]` table of a file-type config: the debug adapter for this file type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DapSpec {
    pub name: String,
    pub enabled: bool,
    pub command: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub language_id: String,
    /// Connect over TCP to this port instead of using stdio (`{port}` in args is replaced).
    pub port: Option<u16>,
    /// Sent as `adapterID`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub adapter_type: String,
    /// JSON object merged into the launch request.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub launch_defaults: String,
}

impl Default for DapSpec {
    fn default() -> Self {
        Self { name: String::new(), enabled: true, command: String::new(), args: Vec::new(), language_id: String::new(), port: None, adapter_type: String::new(), launch_defaults: String::new() }
    }
}

/// The `[bsp]` table of a file-type config: the build server for this file type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BspSpec {
    /// Display name; the command when empty.
    pub name: String,
    pub enabled: bool,
    pub command: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Files whose presence marks a project root (e.g. `build.sbt`); the workspace folder otherwise.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub root_markers: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Connect over TCP to `127.0.0.1:<port>` instead of using stdio (`{port}` in args is replaced).
    pub port: Option<u16>,
}

impl Default for BspSpec {
    fn default() -> Self {
        Self { name: String::new(), enabled: true, command: String::new(), args: Vec::new(), root_markers: Vec::new(), env: BTreeMap::new(), port: None }
    }
}

/// The `[psp]` table of a file-type config: the preview server (PSP) for this file type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PspSpec {
    /// Display name; the command when empty.
    pub name: String,
    pub enabled: bool,
    pub command: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub root_markers: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The format to ask for first: `html`, `svg`, `png` or `rgba` (the server's choice when empty).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// Connect over TCP to `127.0.0.1:<port>` instead of using stdio (`{port}` in args is replaced).
    pub port: Option<u16>,
    /// Connect to this Unix domain socket or Windows named pipe instead of using stdio (`{pipe}` in args is replaced).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pipe: String,
    /// The editor renders files of this type itself in its embedded web view (HTML, SVG and common image
    /// formats); no server program is needed. A command, port or pipe may still be given in addition.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub internal: bool,
}

impl Default for PspSpec {
    fn default() -> Self {
        Self { name: String::new(), enabled: true, command: String::new(), args: Vec::new(), root_markers: Vec::new(), env: BTreeMap::new(), format: String::new(), port: None, pipe: String::new(), internal: false }
    }
}

/// A language server, debug adapter, build server or preview server found in an action file, with the extensions it serves.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerDef<T> {
    pub spec: T,
    pub extensions: Vec<String>,
    /// The action file that defines it.
    pub source: PathBuf,
    /// The file type's name (e.g. "Go").
    pub file_type: String,
}

/// One entry of `[[action]]` in a file-type config.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionDef {
    pub id: String,
    pub label: String,
    /// Keystroke such as `secondary-shift-b` (`secondary` = Cmd on macOS, Ctrl elsewhere).
    #[serde(default)]
    pub shortcut: Option<String>,
    /// Group heading in the action bar / command palette (e.g. "Build").
    #[serde(default)]
    pub menu: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Working directory template; defaults to `{project_root}`.
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Capture stdout/stderr into the output panel.
    #[serde(default = "yes")]
    pub capture: bool,
    /// Start the program and do not wait for it (e.g. launching a GUI app).
    #[serde(default)]
    pub detach: bool,
    /// Save the active file before running.
    #[serde(default = "yes")]
    pub save_first: bool,
}

impl ActionDef {
    pub fn resolve(&self, ctx: &TemplateContext) -> Result<RunSpec, TemplateError> {
        let args = self.args.iter().map(|a| expand(a, ctx)).collect::<Result<Vec<_>, _>>()?;
        let cwd = match &self.cwd {
            Some(c) => PathBuf::from(expand(c, ctx)?),
            None => ctx.project_root.clone(),
        };
        let env = self
            .env
            .iter()
            .map(|(k, v)| Ok((k.clone(), expand(v, ctx)?)))
            .collect::<Result<BTreeMap<_, _>, TemplateError>>()?;
        Ok(RunSpec {
            program: expand(&self.command, ctx)?,
            args,
            cwd,
            env,
            capture: self.capture && !self.detach,
            detach: self.detach,
        })
    }
}

#[derive(Debug, Default, Deserialize)]
struct RawFile {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    extensions: Vec<String>,
    #[serde(default, rename = "action")]
    actions: Vec<ActionDef>,
    #[serde(default)]
    lsp: Option<LspSpec>,
    #[serde(default)]
    dap: Option<DapSpec>,
    #[serde(default)]
    bsp: Option<BspSpec>,
    #[serde(default)]
    psp: Option<PspSpec>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileTypeActions {
    pub name: String,
    pub extensions: Vec<String>,
    pub actions: Vec<ActionDef>,
    pub source: PathBuf,
    pub lsp: Option<LspSpec>,
    pub dap: Option<DapSpec>,
    pub bsp: Option<BspSpec>,
    pub psp: Option<PspSpec>,
}

#[derive(Default)]
pub struct ActionSet {
    by_ext: HashMap<String, Arc<FileTypeActions>>,
    types: Vec<Arc<FileTypeActions>>,
    /// Problems found while loading; bad actions/files are skipped, never fatal.
    pub issues: Vec<String>,
    pub dir: PathBuf,
}

impl ActionSet {
    /// Load every `*.actions` file in `dir` (plus `*.toml` files from older versions). A file is named
    /// after its file type (`C++.actions`) and holds that type's menu actions, `[lsp]`, `[dap]`, `[bsp]` and `[psp]`.
    /// Files that declare no `extensions` apply to the extension named by their file stem
    /// (`rs.actions` -> `.rs`). Files for the same extension are merged,
    /// later file names overriding earlier actions with the same id.
    pub fn load(dir: &Path) -> Self {
        Self::load_dirs(&[dir.to_path_buf()])
    }

    /// Load several folders; files of a later folder override those of an earlier one. The last
    /// folder is the user's own ([`ActionSet::dir`]).
    pub fn load_dirs(dirs: &[PathBuf]) -> Self {
        let mut set = ActionSet { dir: dirs.last().cloned().unwrap_or_default(), ..Default::default() };
        let mut files: Vec<PathBuf> = Vec::new();
        for dir in dirs {
            let read = match std::fs::read_dir(dir) {
                Ok(r) => r,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    set.issues.push(format!("{}: {e}", dir.display()));
                    continue;
                }
            };
            let mut found: Vec<PathBuf> = read
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("actions") || e.eq_ignore_ascii_case("toml")))
                .collect();
            found.sort();
            files.extend(found);
        }

        let mut merged: HashMap<String, FileTypeActions> = HashMap::new();
        for path in files {
            let raw: RawFile = match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|t| toml::from_str(&t).map_err(|e| e.to_string()))
            {
                Ok(r) => r,
                Err(e) => {
                    set.issues.push(format!("{}: {e}", path.display()));
                    continue;
                }
            };
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
            let mut exts: Vec<String> = raw
                .extensions
                .iter()
                .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
                .filter(|e| !e.is_empty())
                .collect();
            if exts.is_empty() {
                exts.push(stem.to_ascii_lowercase());
            }
            let name = raw.name.clone().unwrap_or_else(|| stem.clone());

            let mut lsp = raw.lsp.clone();
            if let Some(l) = &lsp {
                if l.command.trim().is_empty() && l.port.is_none() {
                    set.issues.push(format!("{}: [lsp] needs a command (or a port)", path.display()));
                    lsp = None;
                }
            }
            let mut dap = raw.dap.clone();
            if let Some(d) = &dap {
                if d.command.trim().is_empty() && d.port.is_none() {
                    set.issues.push(format!("{}: [dap] needs a command (or a port)", path.display()));
                    dap = None;
                }
            }
            let mut bsp = raw.bsp.clone();
            if let Some(b) = &bsp {
                if b.command.trim().is_empty() && b.port.is_none() {
                    set.issues.push(format!("{}: [bsp] needs a command (or a port)", path.display()));
                    bsp = None;
                }
            }
            let mut psp = raw.psp.clone();
            if let Some(p) = &psp {
                if p.command.trim().is_empty() && p.port.is_none() && p.pipe.trim().is_empty() && !p.internal {
                    set.issues.push(format!("{}: [psp] needs a command (or a port, a pipe or internal = true)", path.display()));
                    psp = None;
                } else if !p.format.trim().is_empty() && !matches!(p.format.trim().to_ascii_lowercase().as_str(), "html" | "svg" | "png" | "rgba") {
                    set.issues.push(format!("{}: [psp] format must be html, svg, png or rgba", path.display()));
                    psp = None;
                }
            }
            let mut valid = Vec::new();
            for action in raw.actions {
                if action.id.trim().is_empty() || action.label.trim().is_empty() || action.command.trim().is_empty() {
                    set.issues.push(format!("{}: action needs non-empty id, label and command", path.display()));
                } else if let Some(sc) = action.shortcut.as_deref().filter(|s| s.trim().is_empty()) {
                    set.issues.push(format!("{}: action '{}' has blank shortcut {sc:?}", path.display(), action.id));
                } else {
                    valid.push(action);
                }
            }
            for ext in exts.iter().cloned() {
                let entry = merged.entry(ext.clone()).or_insert_with(|| FileTypeActions {
                    name: name.clone(),
                    extensions: vec![ext],
                    actions: Vec::new(),
                    source: path.clone(),
                    lsp: None,
                    dap: None,
                    bsp: None,
                    psp: None,
                });
                // A later file for the same extension overrides the server of an earlier one.
                if lsp.is_some() {
                    entry.lsp = lsp.clone();
                    entry.source = path.clone();
                }
                if psp.is_some() {
                    entry.psp = psp.clone();
                    entry.source = path.clone();
                }
                if bsp.is_some() {
                    entry.bsp = bsp.clone();
                    entry.source = path.clone();
                }
                if dap.is_some() {
                    entry.dap = dap.clone();
                    entry.source = path.clone();
                }
                for a in &valid {
                    match entry.actions.iter_mut().find(|x| x.id == a.id) {
                        Some(slot) => *slot = a.clone(),
                        None => entry.actions.push(a.clone()),
                    }
                }
            }
        }

        let mut exts: Vec<_> = merged.into_iter().collect();
        exts.sort_by(|a, b| a.0.cmp(&b.0));
        for (ext, fta) in exts {
            let arc = Arc::new(fta);
            set.types.push(arc.clone());
            set.by_ext.insert(ext, arc);
        }
        set
    }

    pub fn for_extension(&self, ext: &str) -> Option<&Arc<FileTypeActions>> {
        self.by_ext.get(&ext.to_ascii_lowercase())
    }

    pub fn types(&self) -> &[Arc<FileTypeActions>] {
        &self.types
    }

    /// Language servers in the action files; file types sharing one server definition are merged
    /// into one entry listing all their extensions.
    pub fn lsp_servers(&self) -> Vec<ServerDef<LspSpec>> {
        group(&self.types, |t| t.lsp.clone())
    }

    /// Preview servers (PSP) in the action files (merged like [`ActionSet::lsp_servers`]).
    pub fn psp_servers(&self) -> Vec<ServerDef<PspSpec>> {
        group(&self.types, |t| t.psp.clone())
    }

    /// Build servers (BSP) in the action files (merged like [`ActionSet::lsp_servers`]).
    pub fn bsp_servers(&self) -> Vec<ServerDef<BspSpec>> {
        group(&self.types, |t| t.bsp.clone())
    }

    /// Debug adapters in the action files (merged like [`ActionSet::lsp_servers`]).
    pub fn dap_adapters(&self) -> Vec<ServerDef<DapSpec>> {
        group(&self.types, |t| t.dap.clone())
    }
}

fn group<T: Clone + PartialEq>(types: &[Arc<FileTypeActions>], pick: impl Fn(&FileTypeActions) -> Option<T>) -> Vec<ServerDef<T>> {
    let mut out: Vec<ServerDef<T>> = Vec::new();
    for t in types {
        let Some(spec) = pick(t) else { continue };
        match out.iter_mut().find(|d| d.spec == spec && d.source == t.source) {
            Some(d) => d.extensions.extend(t.extensions.iter().cloned()),
            None => out.push(ServerDef { spec, extensions: t.extensions.clone(), source: t.source.clone(), file_type: t.name.clone() }),
        }
    }
    out
}

/// Folders searched for action files: `actions/` next to the executable (shipped with the program as
/// plain files), then the user's folder, whose files win.
pub fn action_dirs(primary: PathBuf) -> Vec<PathBuf> {
    ide_core::settings::resource_dirs("actions", primary)
}

/// A file name for the file type `name` (`C++` -> `C++.actions`): characters Windows forbids in
/// file names are replaced.
pub fn file_name_for(name: &str) -> String {
    let cleaned: String = name.trim().chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '-' } else { c }).collect();
    let cleaned = cleaned.trim_matches(|c| c == '.' || c == ' ' || c == '-');
    format!("{}.actions", if cleaned.is_empty() { "Untitled" } else { cleaned })
}

/// Rename the `*.toml` files of older versions to `<file type name>.actions`. A file whose new name
/// is taken, or that cannot be read, keeps its name (it is still loaded). Returns the renames made.
pub fn rename_legacy_files(dir: &Path) -> Vec<(PathBuf, PathBuf)> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut old: Vec<PathBuf> = read.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("toml"))).collect();
    old.sort();
    let mut done = Vec::new();
    for path in old {
        let Ok(raw) = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| toml::from_str::<RawFile>(&t).map_err(|e| e.to_string())) else { continue };
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
        let name = raw.name.filter(|n| !n.trim().is_empty()).unwrap_or(stem);
        let target = dir.join(file_name_for(&name));
        if !target.exists() && std::fs::rename(&path, &target).is_ok() {
            done.push((path, target));
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ide-actions-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn files_are_named_after_the_file_type_and_old_toml_files_are_renamed() {
        assert_eq!(file_name_for("C++"), "C++.actions");
        assert_eq!(file_name_for(" A/B:c? "), "A-B-c.actions");
        assert_eq!(file_name_for(""), "Untitled.actions");
        let dir = temp("rename");
        std::fs::write(dir.join("cpp.toml"), "name = \"C++\"
extensions = [\"cpp\", \"h\"]
[[action]]
id = \"b\"
label = \"Build\"
command = \"make\"
").unwrap();
        std::fs::write(dir.join("zz.toml"), "extensions = [\"zz\"]
").unwrap();
        std::fs::write(dir.join("bad.toml"), "not [valid").unwrap();
        let done = rename_legacy_files(&dir);
        assert_eq!(done.len(), 2);
        assert!(dir.join("C++.actions").exists() && dir.join("zz.actions").exists() && dir.join("bad.toml").exists());
        let set = ActionSet::load(&dir);
        assert_eq!(set.for_extension("h").unwrap().name, "C++");
        assert_eq!(set.issues.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_shipped_actions_folder_parses_cleanly() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../actions");
        let set = ActionSet::load(&dir);
        assert!(set.issues.is_empty(), "{:?}", set.issues);
        assert_eq!(set.for_extension("RS").unwrap().actions.len(), 3);
        assert_eq!(set.for_extension("py").unwrap().actions[0].shortcut.as_deref(), Some("secondary-shift-r"));
        let lsp = set.lsp_servers();
        assert!(lsp.iter().any(|d| d.spec.name == "gopls" && d.extensions == ["go"] && d.file_type == "Go"));
        assert!(lsp.len() >= 4 && set.dap_adapters().len() >= 3);
        assert!(set.for_extension("cpp").is_some() && set.for_extension("h").is_some());
    }

    #[test]
    fn a_later_folder_overrides_an_earlier_one() {
        let (a, b) = (temp("dirs-a"), temp("dirs-b"));
        std::fs::write(a.join("Go.actions"), "extensions=['go']
[lsp]
name='shipped'
command='one'
").unwrap();
        std::fs::write(b.join("Go.actions"), "extensions=['go']
[lsp]
name='mine'
command='two'
").unwrap();
        let set = ActionSet::load_dirs(&[a.clone(), b.clone()]);
        assert_eq!(set.lsp_servers()[0].spec.name, "mine");
        assert_eq!(set.dir, b);
        std::fs::remove_dir_all(&a).ok();
        std::fs::remove_dir_all(&b).ok();
    }

    #[test]
    fn preview_servers_are_read_from_psp_tables() {
        let dir = temp("psp");
        std::fs::write(dir.join("Dsl.actions"), "extensions=['dsl','dsx']\n[psp]\nname='dsl-preview'\ncommand='dsl-preview'\nargs=['--stdio']\nformat='SVG'\n").unwrap();
        std::fs::write(dir.join("Net.actions"), "extensions=['net']\n[psp]\nport=7001\n").unwrap();
        std::fs::write(dir.join("Pipe.actions"), "extensions=['pip']\n[psp]\npipe='/tmp/psp.sock'\ncommand='srv'\nargs=['{pipe}']\n").unwrap();
        std::fs::write(dir.join("Bad1.actions"), "extensions=['q1']\n[psp]\nname='nothing'\n").unwrap();
        std::fs::write(dir.join("Bad2.actions"), "extensions=['q2']\n[psp]\ncommand='x'\nformat='gif'\n").unwrap();
        let set = ActionSet::load(&dir);
        assert_eq!(set.issues.len(), 2, "{:?}", set.issues);
        let psp = set.psp_servers();
        assert_eq!(psp.len(), 3);
        std::fs::write(dir.join("Inner.actions"), "extensions=['htm']\n[psp]\ninternal=true\n").unwrap();
        let reloaded = ActionSet::load(&dir);
        assert!(reloaded.psp_servers().iter().any(|d| d.spec.internal && d.extensions == ["htm"]), "{:?}", reloaded.issues);
        assert!(psp.iter().any(|d| d.spec.port == Some(7001)) && psp.iter().any(|d| d.spec.pipe == "/tmp/psp.sock"));
        assert_eq!((psp[0].spec.name.as_str(), psp[0].spec.args.clone(), psp[0].spec.format.as_str()), ("dsl-preview", vec!["--stdio".to_string()], "SVG"));
        assert!(psp[0].extensions.iter().any(|e| e == "dsx"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lsp_init_options_are_read_and_written_back() {
        let dir = temp("initopts");
        std::fs::write(dir.join("Go.actions"), "extensions=['go']\n[lsp]\nname='gopls'\ncommand='gopls'\ninit_options='{\"semanticTokens\": true}'\n").unwrap();
        std::fs::write(dir.join("Plain.actions"), "extensions=['pl']\n[lsp]\ncommand='pls'\n").unwrap();
        let set = ActionSet::load(&dir);
        let lsp = set.lsp_servers();
        assert_eq!(lsp.iter().find(|d| d.spec.name == "gopls").unwrap().spec.init_options, "{\"semanticTokens\": true}");
        assert_eq!(lsp.iter().find(|d| d.spec.command == "pls").unwrap().spec.init_options, "");
        // Written back as a table, the option survives; an empty one is not written at all.
        let written = toml::to_string(&LspSpec { command: "x".into(), init_options: "{\"a\":1}".into(), ..Default::default() }).unwrap();
        assert!(written.contains("init_options"), "{written}");
        assert!(!toml::to_string(&LspSpec { command: "x".into(), ..Default::default() }).unwrap().contains("init_options"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn build_servers_are_read_from_bsp_tables() {
        let dir = temp("bsp");
        std::fs::write(dir.join("Scala.actions"), "extensions=['scala','sbt']\n[bsp]\nname='bloop'\ncommand='bloop'\nargs=['bsp']\nroot_markers=['build.sbt']\n").unwrap();
        std::fs::write(dir.join("Off.actions"), "extensions=['zz']\n[bsp]\nenabled=false\ncommand='x'\n").unwrap();
        std::fs::write(dir.join("Bad.actions"), "extensions=['qq']\n[bsp]\nname='nothing'\n").unwrap();
        let set = ActionSet::load(&dir);
        assert_eq!(set.issues.len(), 1, "{:?}", set.issues);
        let bsp = set.bsp_servers();
        assert_eq!(bsp.len(), 2);
        let bloop = bsp.iter().find(|d| d.spec.name == "bloop").unwrap();
        let mut exts = bloop.extensions.clone();
        exts.sort();
        assert_eq!((exts, bloop.spec.args.clone(), bloop.spec.root_markers.clone()), (vec!["sbt".to_string(), "scala".to_string()], vec!["bsp".to_string()], vec!["build.sbt".to_string()]));
        assert!(!bsp.iter().find(|d| d.spec.command == "x").unwrap().spec.enabled);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn servers_in_action_files_are_read_merged_and_validated() {
        let dir = temp("servers");
        std::fs::write(dir.join("web.actions"), "extensions=['ts','tsx']\n[lsp]\nname='tsserver'\ncommand='typescript-language-server'\nargs=['--stdio']\n[lsp.env]\nA='1'\n").unwrap();
        std::fs::write(dir.join("off.toml"), "extensions=['zz']\n[dap]\nenabled=false\ncommand='adapter'\nport=5000\n").unwrap();
        std::fs::write(dir.join("broken.toml"), "extensions=['qq']\n[lsp]\nname='nothing'\n").unwrap();
        let set = ActionSet::load(&dir);
        assert_eq!(set.issues.len(), 1, "{:?}", set.issues);
        let lsp = set.lsp_servers();
        assert_eq!(lsp.len(), 1, "ts and tsx share one definition");
        assert_eq!(lsp[0].extensions, ["ts", "tsx"]);
        assert_eq!(lsp[0].spec.env["A"], "1");
        assert!(lsp[0].spec.enabled, "enabled defaults to true");
        let dap = set.dap_adapters();
        assert_eq!((dap.len(), dap[0].spec.enabled, dap[0].spec.port), (1, false, Some(5000)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stem_is_default_extension_and_files_merge() {
        let dir = temp("merge");
        let a = "[[action]]\nid='x'\nlabel='One'\ncommand='a'\n";
        let b = "extensions=['.ts','tsx']\n[[action]]\nid='x'\nlabel='Two'\ncommand='b'\n[[action]]\nid='y'\nlabel='Y'\ncommand='c'\n";
        std::fs::write(dir.join("ts.toml"), a).unwrap();
        std::fs::write(dir.join("typescript.toml"), b).unwrap();
        std::fs::write(dir.join("bad.toml"), "this is = not [valid").unwrap();
        std::fs::write(dir.join("empty.toml"), "[[action]]\nid='z'\nlabel=''\ncommand='c'\n").unwrap();
        let set = ActionSet::load(&dir);
        assert_eq!(set.issues.len(), 2, "{:?}", set.issues);
        let ts = set.for_extension("ts").unwrap();
        assert_eq!(ts.actions.len(), 2);
        assert_eq!(ts.actions[0].label, "Two", "later file overrides same id");
        assert!(set.for_extension("tsx").is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_expands_templates() {
        let def = ActionDef {
            id: "r".into(),
            label: "R".into(),
            shortcut: None,
            menu: None,
            command: "tool".into(),
            args: vec!["{file}".into(), "--at={line}:{col}".into()],
            cwd: None,
            env: BTreeMap::from([("ROOT".to_string(), "{project_root}".to_string())]),
            capture: true,
            detach: true,
            save_first: true,
        };
        let ctx = TemplateContext { file: Some("/p/a.rs".into()), line: 2, col: 5, project_root: "/p".into() };
        let spec = def.resolve(&ctx).unwrap();
        assert_eq!(spec.args[1], "--at=2:5");
        assert_eq!(spec.cwd, PathBuf::from("/p"));
        assert_eq!(spec.env["ROOT"], Path::new("/p").display().to_string());
        assert!(spec.detach && !spec.capture, "detach implies no capture");
    }
}
