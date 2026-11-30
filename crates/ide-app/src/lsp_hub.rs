//! Owns language-server processes, tracks which documents each server has, stores diagnostics and
//! exposes hover / definition / completion. All client calls run on the Tokio runtime (the clients
//! use Tokio timers), never on the UI executor.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, Task};
use ide_core::settings::LspServerConfig;
use ide_lsp::{ClientState, Completion, Diagnostic, LanguageService, LspClient, LspEvent, Location};
use ide_transport::{Connection, ProcessSpec};
use tokio::sync::mpsc;

use crate::runtime;
use crate::settings_store::SettingsStore;

enum SlotState {
    Starting,
    Ready(Arc<LspClient>),
    Failed(String),
}

struct Slot {
    config: LspServerConfig,
    state: SlotState,
}

struct Doc {
    text: String,
    language_id: String,
    /// Key of the server slot that owns this document, if one is configured for it.
    slot: Option<String>,
}

/// Which "go to" request to make.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NavKind {
    Definition,
    Declaration,
    TypeDefinition,
    Implementation,
    References,
}

impl NavKind {
    pub fn label(self) -> &'static str {
        match self {
            NavKind::Definition => "definition",
            NavKind::Declaration => "declaration",
            NavKind::TypeDefinition => "type definition",
            NavKind::Implementation => "implementation",
            NavKind::References => "references",
        }
    }
}

pub struct LspHub {
    slots: HashMap<String, Slot>,
    docs: HashMap<PathBuf, Doc>,
    pub diagnostics: HashMap<PathBuf, Vec<Diagnostic>>,
    workspace_root: PathBuf,
}

/// Per-server status line for the Problems panel.
pub struct ServerStatus {
    pub name: String,
    pub text: String,
    pub is_error: bool,
}

fn ext_of(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

impl LspHub {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self { slots: HashMap::new(), docs: HashMap::new(), diagnostics: HashMap::new(), workspace_root }
    }

    pub fn set_workspace_root(&mut self, root: PathBuf) {
        self.workspace_root = root;
    }

    fn config_for(&self, path: &Path, cx: &gpui::App) -> Option<LspServerConfig> {
        let ext = ext_of(path);
        SettingsStore::get(cx)
            .lsp
            .iter()
            .find(|c| {
                c.enabled
                    && !(c.command.trim().is_empty() && c.port.is_none())
                    && c.extensions.iter().any(|e| e.trim().trim_start_matches('.').eq_ignore_ascii_case(&ext))
            })
            .cloned()
    }

    /// Nearest ancestor containing one of the server's root markers, else the workspace root.
    fn root_for(&self, path: &Path, config: &LspServerConfig) -> PathBuf {
        for dir in path.ancestors().skip(1) {
            if config.root_markers.iter().any(|m| dir.join(m).exists()) {
                return dir.to_path_buf();
            }
            if dir == self.workspace_root {
                break;
            }
        }
        self.workspace_root.clone()
    }

    /// Server chatter goes to the tracing log, not the UI.
    fn log(&mut self, line: impl Into<String>) {
        tracing::debug!("{}", line.into());
    }

    pub fn statuses(&self) -> Vec<ServerStatus> {
        let mut out: Vec<_> = self
            .slots
            .values()
            .map(|slot| {
                let (text, is_error) = match &slot.state {
                    SlotState::Starting => ("starting...".to_string(), false),
                    SlotState::Ready(_) => ("running".to_string(), false),
                    SlotState::Failed(e) => (format!("failed: {e}"), true),
                };
                ServerStatus { name: slot.config.name.clone(), text, is_error }
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn client_for(&self, path: &Path) -> Option<Arc<LspClient>> {
        let key = self.docs.get(path)?.slot.as_ref()?;
        match &self.slots.get(key)?.state {
            SlotState::Ready(c) => Some(c.clone()),
            _ => None,
        }
    }

    // ---- document sync ----

    pub fn open_document(&mut self, path: &Path, text: String, cx: &mut Context<Self>) {
        let config = self.config_for(path, cx);
        let slot = config.as_ref().map(|c| format!("{}\u{0}{}", c.name, self.root_for(path, c).display()));
        let language_id = config
            .as_ref()
            .map(|c| if c.language_id.is_empty() { ext_of(path) } else { c.language_id.clone() })
            .unwrap_or_else(|| ext_of(path));
        self.docs.insert(path.to_path_buf(), Doc { text, language_id, slot: slot.clone() });
        if let (Some(key), Some(config)) = (slot, config) {
            let root = self.root_for(path, &config);
            self.ensure_server(key, config, root, cx);
            // If the server is already running, announce the document now.
            self.send_open(path);
        }
        cx.notify();
    }

    fn send_open(&self, path: &Path) {
        let Some(doc) = self.docs.get(path) else { return };
        if let Some(client) = self.client_for(path) {
            if let Err(e) = client.did_open(path, &doc.language_id, &doc.text) {
                tracing::warn!("didOpen failed: {e}");
            }
        }
    }

    pub fn update_document(&mut self, path: &Path, text: String) {
        let Some(doc) = self.docs.get_mut(path) else { return };
        doc.text = text;
        if let Some(client) = self.client_for(path) {
            let text = &self.docs[path].text;
            if let Err(e) = client.did_change(path, text) {
                tracing::warn!("didChange failed: {e}");
            }
        }
    }

    pub fn save_document(&mut self, path: &Path, text: String) {
        self.update_document(path, text);
        if let (Some(client), Some(doc)) = (self.client_for(path), self.docs.get(path)) {
            let _ = client.did_save(path, &doc.text);
        }
    }

    pub fn close_document(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some(client) = self.client_for(path) {
            let _ = client.did_close(path);
        }
        self.docs.remove(path);
        if self.diagnostics.remove(path).is_some() {
            cx.notify();
        }
    }

    // ---- server lifecycle ----

    fn ensure_server(&mut self, key: String, config: LspServerConfig, root: PathBuf, cx: &mut Context<Self>) {
        if let Some(slot) = self.slots.get(&key) {
            if slot.config == config {
                return; // starting, running, or failed with this exact config: do not retry in a loop
            }
        }
        if let Some(old) = self.slots.remove(&key) {
            Self::shutdown_slot(old, cx);
        }
        self.slots.insert(key.clone(), Slot { config: config.clone(), state: SlotState::Starting });
        self.log(format!("Starting {} in {}", config.name, root.display()));

        let (tx, mut rx) = mpsc::unbounded_channel();
        let spec = ProcessSpec {
            command: config.command.clone(),
            args: config.args.iter().map(|a| a.replace("{port}", &config.port.map(|p| p.to_string()).unwrap_or_default())).collect(),
            env: config.env.clone(),
            cwd: Some(root.clone()),
        };
        let port = config.port;
        let start_root = root.clone();
        let start = runtime::spawn(cx, async move {
            let conn = match port {
                Some(p) => Connection::spawn_and_connect(Some(&spec), "127.0.0.1", p, Duration::from_secs(20)).await,
                None => Connection::spawn_process(&spec),
            }
            .map_err(|e| e.to_string())?;
            LspClient::start(conn, &start_root, tx).await.map_err(|e| e.to_string())
        });

        let event_key = key.clone();
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
                if this.update(cx, |hub, cx| hub.on_event(&event_key, event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = match start.await {
                Ok(r) => r,
                Err(e) => Err(e.to_string()),
            };
            this.update(cx, |hub, cx| hub.on_started(&key, result, cx)).ok();
        })
        .detach();
    }

    fn on_started(&mut self, key: &str, result: Result<Arc<LspClient>, String>, cx: &mut Context<Self>) {
        let Some(slot) = self.slots.get_mut(key) else {
            // Replaced or removed while starting: shut the orphan down.
            if let Ok(client) = result {
                runtime::spawn(cx, async move { client.shutdown().await }).detach();
            }
            return;
        };
        match result {
            Ok(client) => {
                slot.state = SlotState::Ready(client);
                let paths: Vec<_> = self.docs.iter().filter(|(_, d)| d.slot.as_deref() == Some(key)).map(|(p, _)| p.clone()).collect();
                for p in paths {
                    self.send_open(&p);
                }
            }
            Err(e) => {
                let name = slot.config.name.clone();
                slot.state = SlotState::Failed(e.clone());
                self.log(format!("{name}: {e}"));
            }
        }
        cx.notify();
    }

    fn on_event(&mut self, key: &str, event: LspEvent, cx: &mut Context<Self>) {
        if !self.slots.contains_key(key) {
            return;
        }
        match event {
            LspEvent::Diagnostics { path, diagnostics } => {
                if diagnostics.is_empty() {
                    self.diagnostics.remove(&path);
                } else {
                    self.diagnostics.insert(path, diagnostics);
                }
            }
            LspEvent::Log(line) => {
                let name = self.slots.get(key).map(|s| s.config.name.clone()).unwrap_or_default();
                self.log(format!("[{name}] {line}"));
            }
            LspEvent::State(ClientState::Stopped) => {
                if let Some(slot) = self.slots.get_mut(key) {
                    if matches!(slot.state, SlotState::Ready(_)) {
                        slot.state = SlotState::Failed("server exited unexpectedly".into());
                    }
                }
            }
            LspEvent::State(_) => {}
        }
        cx.notify();
    }

    fn shutdown_slot(slot: Slot, cx: &mut Context<Self>) {
        if let SlotState::Ready(client) = slot.state {
            runtime::spawn(cx, async move { client.shutdown().await }).detach();
        }
    }

    /// Shut every server down and wait (bounded) so no child process outlives the IDE.
    pub fn shutdown_blocking(&mut self, rt: &tokio::runtime::Handle) {
        let clients: Vec<_> = self
            .slots
            .drain()
            .filter_map(|(_, s)| if let SlotState::Ready(c) = s.state { Some(c) } else { None })
            .collect();
        if clients.is_empty() {
            return;
        }
        rt.block_on(async move {
            let tasks: Vec<_> = clients.into_iter().map(|c| tokio::spawn(async move { c.shutdown().await })).collect();
            for t in tasks {
                let _ = tokio::time::timeout(Duration::from_millis(1500), t).await;
            }
        });
    }

    /// Stop every server and start the ones still configured for open documents.
    pub fn restart_all(&mut self, cx: &mut Context<Self>) {
        for (_, slot) in self.slots.drain() {
            Self::shutdown_slot(slot, cx);
        }
        self.diagnostics.clear();
        let paths: Vec<_> = self.docs.keys().cloned().collect();
        for path in paths {
            let text = self.docs[&path].text.clone();
            self.open_document(&path, text, cx);
        }
        cx.notify();
    }

    /// Settings changed: stop servers whose config changed or was disabled, then (re)attach only the
    /// documents that are not already served by an up-to-date server.
    pub fn reconcile(&mut self, cx: &mut Context<Self>) {
        let configs = SettingsStore::get(cx).lsp.clone();
        let stale: Vec<String> = self
            .slots
            .iter()
            .filter(|(_, slot)| !configs.iter().any(|c| c.enabled && *c == slot.config))
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale {
            if let Some(slot) = self.slots.remove(&key) {
                Self::shutdown_slot(slot, cx);
            }
        }
        let paths: Vec<_> = self.docs.keys().cloned().collect();
        for path in paths {
            let wanted = self.config_for(&path, cx).map(|c| format!("{}\u{0}{}", c.name, self.root_for(&path, &c).display()));
            let served = wanted.as_ref().is_some_and(|k| self.slots.contains_key(k) && self.docs[&path].slot.as_ref() == Some(k));
            if wanted.is_none() && self.docs[&path].slot.is_none() || served {
                continue;
            }
            let text = self.docs[&path].text.clone();
            self.open_document(&path, text, cx);
        }
        cx.notify();
    }

    // ---- language features ----

    pub fn hover(&self, path: &Path, line: u32, col: u32, cx: &gpui::App) -> Option<Task<anyhow::Result<Result<Option<String>, String>>>> {
        let client = self.client_for(path)?;
        let path = path.to_path_buf();
        Some(runtime::spawn(cx, async move { client.hover(&path, line, col).await.map_err(|e| e.to_string()) }))
    }

    /// Go to definition / declaration / type definition / implementations, or list references.
    pub fn navigate(&self, kind: NavKind, path: &Path, line: u32, col: u32, cx: &gpui::App) -> Option<Task<anyhow::Result<Result<Vec<Location>, String>>>> {
        let client = self.client_for(path)?;
        let path = path.to_path_buf();
        Some(runtime::spawn(cx, async move {
            let result = match kind {
                NavKind::Definition => client.definition(&path, line, col).await,
                NavKind::Declaration => client.declaration(&path, line, col).await,
                NavKind::TypeDefinition => client.type_definition(&path, line, col).await,
                NavKind::Implementation => client.implementation(&path, line, col).await,
                NavKind::References => client.references(&path, line, col).await,
            };
            result.map_err(|e| e.to_string())
        }))
    }

    pub fn rename(&self, path: &Path, line: u32, col: u32, new_name: String, cx: &gpui::App) -> Option<Task<anyhow::Result<Result<Vec<ide_lsp::FileEdits>, String>>>> {
        let client = self.client_for(path)?;
        let path = path.to_path_buf();
        Some(runtime::spawn(cx, async move { client.rename(&path, line, col, &new_name).await.map_err(|e| e.to_string()) }))
    }

    pub fn completion(&self, path: &Path, line: u32, col: u32, cx: &gpui::App) -> Option<Task<anyhow::Result<Result<Vec<Completion>, String>>>> {
        let client = self.client_for(path)?;
        let path = path.to_path_buf();
        Some(runtime::spawn(cx, async move { client.completion(&path, line, col).await.map_err(|e| e.to_string()) }))
    }
}
