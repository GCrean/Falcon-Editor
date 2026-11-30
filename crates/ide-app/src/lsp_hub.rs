//! Owns language-server processes, tracks which documents each server has, stores diagnostics and
//! exposes hover / definition / completion. All client calls run on the Tokio runtime (the clients
//! use Tokio timers), never on the UI executor.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, Task};
use ide_core::settings::LspServerConfig;
use ide_lsp::{ClientState, ColorInfo, Completion, Diagnostic, FoldingRange, LanguageService, LspClient, LspEvent, Location, SemanticTokens};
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
    /// Foldable regions and colour literals the servers reported per document.
    pub folds: HashMap<PathBuf, Vec<FoldingRange>>,
    pub colors: HashMap<PathBuf, Vec<ColorInfo>>,
    /// Counts the fold answers received per document. The editor moves its fold ranges along with
    /// edits right away, so it must adopt each answer once, not re-apply an old one on every redraw.
    pub fold_rev: HashMap<PathBuf, u64>,
    /// Semantic tokens per document, tagged like `fold_rev` so an editor adopts each answer once.
    pub semantic: HashMap<PathBuf, (u64, Arc<SemanticTokens>)>,
    fold_rev_counter: u64,
    /// Latest fold/colour request per document, so a slow answer never overwrites a newer one.
    feature_gen: HashMap<PathBuf, u64>,
    workspace_root: PathBuf,
}

/// Per-server status line for the Problems panel.
pub struct ServerStatus {
    pub name: String,
    pub text: String,
    pub is_error: bool,
}

/// The server's `init_options`: nothing, or one JSON object.
fn parse_init_options(text: &str) -> Result<Option<serde_json::Value>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(v) if v.is_object() => Ok(Some(v)),
        Ok(_) => Err("init_options must be a JSON object".to_string()),
        Err(e) => Err(format!("init_options is not valid JSON: {e}")),
    }
}

fn ext_of(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

impl LspHub {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            slots: HashMap::new(),
            docs: HashMap::new(),
            diagnostics: HashMap::new(),
            folds: HashMap::new(),
            colors: HashMap::new(),
            fold_rev: HashMap::new(),
            semantic: HashMap::new(),
            fold_rev_counter: 0,
            feature_gen: HashMap::new(),
            workspace_root,
        }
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
            self.refresh_features(path, cx);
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

    pub fn update_document(&mut self, path: &Path, text: String, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get_mut(path) else { return };
        doc.text = text;
        if let Some(client) = self.client_for(path) {
            let text = &self.docs[path].text;
            if let Err(e) = client.did_change(path, text) {
                tracing::warn!("didChange failed: {e}");
            }
            self.refresh_features(path, cx);
        }
    }

    pub fn save_document(&mut self, path: &Path, text: String, cx: &mut Context<Self>) {
        self.update_document(path, text, cx);
        if let (Some(client), Some(doc)) = (self.client_for(path), self.docs.get(path)) {
            let _ = client.did_save(path, &doc.text);
        }
    }

    pub fn close_document(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some(client) = self.client_for(path) {
            let _ = client.did_close(path);
        }
        self.docs.remove(path);
        self.feature_gen.remove(path);
        self.fold_rev.remove(path);
        let had = [
            self.diagnostics.remove(path).is_some(),
            self.folds.remove(path).is_some(),
            self.colors.remove(path).is_some(),
            self.semantic.remove(path).is_some(),
        ];
        if had.contains(&true) {
            cx.notify();
        }
    }

    /// Ask the document's server for its fold ranges, colour literals and semantic tokens (whichever it supports).
    fn refresh_features(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(client) = self.client_for(path) else { return };
        let (folding, colors, tokens) = (client.supports_folding(), client.supports_colors(), client.supports_semantic_tokens());
        if !folding && !colors && !tokens {
            return;
        }
        let generation = {
            let g = self.feature_gen.entry(path.to_path_buf()).or_insert(0);
            *g += 1;
            *g
        };
        // A big file's first colours come from a `range` request for its top, ahead of the (slower) full answer.
        const BIG_FILE_LINES: usize = 1500;
        const FIRST_WINDOW_LINES: u32 = 300;
        if tokens
            && !self.semantic.contains_key(path)
            && client.supports_semantic_range()
            && self.docs.get(path).is_some_and(|d| d.text.matches('\n').count() > BIG_FILE_LINES)
        {
            let (client, doc, owner) = (client.clone(), path.to_path_buf(), path.to_path_buf());
            let quick = runtime::spawn(cx, async move { client.semantic_tokens_range(&doc, 0, FIRST_WINDOW_LINES).await.ok() });
            cx.spawn(async move |this, cx| {
                let Ok(Some(tokens)) = quick.await else { return };
                this.update(cx, |hub, cx| hub.on_first_tokens(owner, generation, tokens, cx)).ok();
            })
            .detach();
        }
        let doc = path.to_path_buf();
        let task = runtime::spawn(cx, async move {
            let folds = if folding { client.folding_ranges(&doc).await.ok() } else { None };
            let colors = if colors { client.document_colors(&doc).await.ok() } else { None };
            let tokens = if tokens { client.semantic_tokens(&doc).await.ok() } else { None };
            (folds, colors, tokens)
        });
        let path = path.to_path_buf();
        cx.spawn(async move |this, cx| {
            let Ok((folds, colors, tokens)) = task.await else { return };
            this.update(cx, |hub, cx| hub.on_features(path, generation, folds, colors, tokens, cx)).ok();
        })
        .detach();
    }

    /// The quick `range` answer for the top of a big file: only used while nothing better is there yet.
    fn on_first_tokens(&mut self, path: PathBuf, generation: u64, tokens: SemanticTokens, cx: &mut Context<Self>) {
        if self.feature_gen.get(&path) != Some(&generation) || self.semantic.contains_key(&path) || tokens.tokens.is_empty() {
            return;
        }
        self.fold_rev_counter += 1;
        self.semantic.insert(path, (self.fold_rev_counter, Arc::new(tokens)));
        cx.notify();
    }

    /// `None` means the request failed or was not made: keep what is shown.
    fn on_features(
        &mut self,
        path: PathBuf,
        generation: u64,
        folds: Option<Vec<FoldingRange>>,
        colors: Option<Vec<ColorInfo>>,
        tokens: Option<SemanticTokens>,
        cx: &mut Context<Self>,
    ) {
        if self.feature_gen.get(&path) != Some(&generation) {
            return;
        }
        let mut changed = false;
        if let Some(folds) = folds {
            self.fold_rev_counter += 1;
            self.fold_rev.insert(path.clone(), self.fold_rev_counter);
            changed = true;
            if folds.is_empty() { self.folds.remove(&path); } else { self.folds.insert(path.clone(), folds); }
        }
        if let Some(tokens) = tokens {
            self.fold_rev_counter += 1;
            changed = true;
            if tokens.tokens.is_empty() {
                self.semantic.remove(&path);
            } else {
                self.semantic.insert(path.clone(), (self.fold_rev_counter, Arc::new(tokens)));
            }
        }
        if let Some(colors) = colors {
            if self.colors.get(&path).map_or(!colors.is_empty(), |old| *old != colors) {
                changed = true;
                if colors.is_empty() { self.colors.remove(&path); } else { self.colors.insert(path, colors); }
            }
        }
        if changed {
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
        let init_options = match parse_init_options(&config.init_options) {
            Ok(options) => options,
            Err(e) => {
                self.log(format!("{}: {e}", config.name));
                self.slots.insert(key, Slot { config, state: SlotState::Failed(e) });
                cx.notify();
                return;
            }
        };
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
            LspClient::start_with_options(conn, &start_root, tx, init_options).await.map_err(|e| e.to_string())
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
                    self.refresh_features(&p, cx);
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
            LspEvent::RefreshSemanticTokens => {
                // Tokens are stale server-side (e.g. indexing finished): ask again for this server's documents.
                let paths: Vec<_> = self.docs.iter().filter(|(_, d)| d.slot.as_deref() == Some(key)).map(|(p, _)| p.clone()).collect();
                for p in paths {
                    self.refresh_features(&p, cx);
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
        self.folds.clear();
        self.colors.clear();
        self.fold_rev.clear();
        self.semantic.clear();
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

    /// What the running server of `path` can format: (whole document, a selection). `None` when no server is
    /// running for the file.
    pub fn format_support(&self, path: &Path) -> Option<(bool, bool)> {
        let client = self.client_for(path)?;
        Some((client.supports_formatting(), client.supports_range_formatting()))
    }

    /// Format the whole document, or `range` = (start line, start column, end line, end column) of it.
    pub fn format(&self, path: &Path, range: Option<(u32, u32, u32, u32)>, cx: &gpui::App) -> Option<Task<anyhow::Result<Result<Vec<ide_lsp::LspTextEdit>, String>>>> {
        let client = self.client_for(path)?;
        let path = path.to_path_buf();
        let editor = &SettingsStore::get(cx).editor;
        let options = ide_lsp::FormatOptions { tab_size: editor.tab_width.max(1) as u32, insert_spaces: editor.insert_spaces };
        Some(runtime::spawn(cx, async move {
            let edits = match range {
                Some(range) => client.format_range(&path, range, options).await,
                None => client.format_document(&path, options).await,
            };
            edits.map_err(|e| e.to_string())
        }))
    }

    pub fn completion(&self, path: &Path, line: u32, col: u32, cx: &gpui::App) -> Option<Task<anyhow::Result<Result<Vec<Completion>, String>>>> {
        let client = self.client_for(path)?;
        let path = path.to_path_buf();
        Some(runtime::spawn(cx, async move { client.completion(&path, line, col).await.map_err(|e| e.to_string()) }))
    }
}
