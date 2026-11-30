//! Owns build-server (BSP) processes: starts the ones configured in the action files when a matching
//! file opens and the ones the workspace announces in `.bsp/`, lists their build targets, runs
//! compile / test / run, and collects diagnostics, task progress and the build log.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::Context;
use ide_bsp::{BspClient, BspEvent, BuildTarget, ClientState, ConnectionFile, Diagnostic, LogLevel, StatusCode, TaskEvent};
use ide_core::settings::BspServerConfig;
use ide_transport::{Connection, ProcessSpec};
use tokio::sync::mpsc;

use crate::runtime;
use crate::settings_store::SettingsStore;

const MAX_LOG_LINES: usize = 2000;

/// Where a server's start command comes from.
#[derive(Clone, PartialEq)]
enum Source {
    /// A `[bsp]` table in an action file.
    Configured(BspServerConfig),
    /// A connection file in the workspace's `.bsp` folder.
    Announced(ConnectionFile),
}

impl Source {
    fn name(&self) -> String {
        match self {
            Source::Configured(c) => c.name.clone(),
            Source::Announced(f) => f.name.clone(),
        }
    }

    fn process(&self, root: &Path) -> ProcessSpec {
        match self {
            Source::Configured(c) => {
                let port = c.port.map(|p| p.to_string()).unwrap_or_default();
                let args = c.args.iter().map(|a| a.replace("{port}", &port)).collect();
                ProcessSpec { command: c.command.clone(), args, env: c.env.clone(), cwd: Some(root.to_path_buf()) }
            }
            Source::Announced(f) => ProcessSpec { command: f.argv[0].clone(), args: f.argv[1..].to_vec(), env: Default::default(), cwd: Some(root.to_path_buf()) },
        }
    }

    /// The TCP port to connect to instead of talking over the program's stdio.
    fn port(&self) -> Option<u16> {
        match self {
            Source::Configured(c) => c.port,
            Source::Announced(_) => None,
        }
    }

    fn languages(&self) -> Vec<String> {
        match self {
            Source::Configured(_) => Vec::new(),
            Source::Announced(f) => f.languages.clone(),
        }
    }
}

enum SlotState {
    Starting,
    Ready(Arc<BspClient>),
    Failed(String),
}

struct Slot {
    source: Source,
    root: PathBuf,
    state: SlotState,
    targets: Vec<BuildTarget>,
    /// Compile / test / run requests in flight.
    busy: usize,
}

/// A line of the build log.
#[derive(Clone, Debug, PartialEq)]
pub struct LogLine {
    pub level: LogLevel,
    pub text: String,
}

/// A task a server reported as running (`build/taskStart` without a finish yet).
#[derive(Clone, Debug, PartialEq)]
pub struct RunningTask {
    pub server: String,
    pub id: String,
    pub message: String,
    pub done: Option<u64>,
    pub total: Option<u64>,
}

/// What the Build panel shows about one server.
pub struct ServerView {
    pub key: String,
    pub name: String,
    pub root: PathBuf,
    pub status: String,
    pub is_error: bool,
    pub ready: bool,
    pub busy: bool,
    pub targets: Vec<BuildTarget>,
}

pub struct BspHub {
    slots: HashMap<String, Slot>,
    workspace_root: PathBuf,
    /// Diagnostics published by build servers, by file.
    pub diagnostics: HashMap<PathBuf, Vec<Diagnostic>>,
    pub log: Vec<LogLine>,
    pub tasks: Vec<RunningTask>,
    next_origin: u64,
    /// Files that are open in the editor; the servers configured for them are (re)started when the
    /// settings change, since the action files may load after the first file opens.
    docs: std::collections::HashSet<PathBuf>,
}

fn ext_of(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn slot_key(name: &str, root: &Path) -> String {
    format!("{name}\u{0}{}", root.display())
}

impl BspHub {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self { slots: HashMap::new(), workspace_root, diagnostics: HashMap::new(), log: Vec::new(), tasks: Vec::new(), next_origin: 1, docs: Default::default() }
    }

    pub fn set_workspace_root(&mut self, root: PathBuf) {
        self.workspace_root = root;
    }

    fn push_log(&mut self, level: LogLevel, text: impl Into<String>) {
        self.log.push(LogLine { level, text: text.into() });
        if self.log.len() > MAX_LOG_LINES {
            let excess = self.log.len() - MAX_LOG_LINES;
            self.log.drain(..excess);
        }
    }

    pub fn clear_log(&mut self, cx: &mut Context<Self>) {
        self.log.clear();
        cx.notify();
    }

    /// Whether any server is running (or starting) for the workspace.
    pub fn has_servers(&self) -> bool {
        !self.slots.is_empty()
    }

    pub fn views(&self) -> Vec<ServerView> {
        let mut out: Vec<_> = self
            .slots
            .iter()
            .map(|(key, slot)| {
                let (status, is_error, ready) = match &slot.state {
                    SlotState::Starting => ("starting...".to_string(), false, false),
                    SlotState::Ready(c) => {
                        let info = &c.info;
                        let who = if info.name.is_empty() { String::new() } else { format!("{} {}", info.name, info.version).trim().to_string() };
                        (if who.is_empty() { "running".to_string() } else { format!("running ({who})") }, false, true)
                    }
                    SlotState::Failed(e) => (format!("failed: {e}"), true, false),
                };
                ServerView { key: key.clone(), name: slot.source.name(), root: slot.root.clone(), status, is_error, ready, busy: slot.busy > 0, targets: slot.targets.clone() }
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.root.cmp(&b.root)));
        out
    }

    fn client(&self, key: &str) -> Option<Arc<BspClient>> {
        match &self.slots.get(key)?.state {
            SlotState::Ready(c) => Some(c.clone()),
            _ => None,
        }
    }

    // ---- finding servers ----

    /// Nearest ancestor of `path` that holds one of the server's root markers, else the workspace.
    fn root_for(&self, path: &Path, markers: &[String]) -> PathBuf {
        for dir in path.ancestors().skip(1) {
            if markers.iter().any(|m| dir.join(m).exists()) {
                return dir.to_path_buf();
            }
            if dir == self.workspace_root {
                break;
            }
        }
        self.workspace_root.clone()
    }

    /// Start the servers the workspace announces in `.bsp/`.
    pub fn discover_workspace(&mut self, cx: &mut Context<Self>) {
        let (files, problems) = ide_bsp::discover(&self.workspace_root);
        for p in problems {
            self.push_log(LogLevel::Warning, p);
        }
        let root = self.workspace_root.clone();
        for file in files {
            let key = slot_key(&file.name, &root);
            self.ensure_server(key, Source::Announced(file), root.clone(), cx);
        }
        cx.notify();
    }

    /// A file was opened: start the configured build server for its type, if there is one.
    pub fn open_document(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.docs.insert(path.to_path_buf());
        self.start_for(path, cx);
    }

    pub fn close_document(&mut self, path: &Path) {
        self.docs.remove(path);
    }

    fn start_for(&mut self, path: &Path, cx: &mut Context<Self>) {
        let ext = ext_of(path);
        let config = SettingsStore::get(cx)
            .bsp
            .iter()
            .find(|c| c.enabled && !(c.command.trim().is_empty() && c.port.is_none()) && c.extensions.iter().any(|e| e.trim().trim_start_matches('.').eq_ignore_ascii_case(&ext)))
            .cloned();
        let Some(config) = config else { return };
        let root = self.root_for(path, &config.root_markers);
        let key = slot_key(&config.name, &root);
        self.ensure_server(key, Source::Configured(config), root, cx);
    }

    // ---- lifecycle ----

    fn ensure_server(&mut self, key: String, source: Source, root: PathBuf, cx: &mut Context<Self>) {
        if self.slots.get(&key).is_some_and(|s| s.source == source) {
            return; // starting, running, or failed with this exact definition: do not retry in a loop
        }
        if let Some(old) = self.slots.remove(&key) {
            Self::shutdown_slot(old, cx);
        }
        self.slots.insert(key.clone(), Slot { source: source.clone(), root: root.clone(), state: SlotState::Starting, targets: Vec::new(), busy: 0 });
        self.push_log(LogLevel::Info, format!("Starting build server {} in {}", source.name(), root.display()));

        let (tx, mut rx) = mpsc::unbounded_channel();
        let spec = source.process(&root);
        let port = source.port();
        let languages = source.languages();
        let start_root = root.clone();
        let start = runtime::spawn(cx, async move {
            let conn = match port {
                Some(port) => Connection::spawn_and_connect(Some(&spec), "127.0.0.1", port, std::time::Duration::from_secs(20)).await,
                None => Connection::spawn_process(&spec),
            }
            .map_err(|e| e.to_string())?;
            BspClient::start(conn, &start_root, &languages, tx).await.map_err(|e| e.to_string())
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

    fn on_started(&mut self, key: &str, result: Result<Arc<BspClient>, String>, cx: &mut Context<Self>) {
        let Some(slot) = self.slots.get_mut(key) else {
            if let Ok(client) = result {
                runtime::spawn(cx, async move { client.shutdown().await }).detach();
            }
            return;
        };
        let name = slot.source.name();
        match result {
            Ok(client) => {
                slot.state = SlotState::Ready(client);
                self.push_log(LogLevel::Info, format!("{name} is ready"));
                self.refresh_targets(key, cx);
            }
            Err(e) => {
                slot.state = SlotState::Failed(e.clone());
                self.push_log(LogLevel::Error, format!("{name}: {e}"));
            }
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
        let clients: Vec<_> = self.slots.drain().filter_map(|(_, s)| if let SlotState::Ready(c) = s.state { Some(c) } else { None }).collect();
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

    /// Stop every server and start the announced ones again.
    pub fn restart_all(&mut self, cx: &mut Context<Self>) {
        for (_, slot) in self.slots.drain() {
            Self::shutdown_slot(slot, cx);
        }
        self.diagnostics.clear();
        self.tasks.clear();
        self.discover_workspace(cx);
        cx.notify();
    }

    /// Settings changed: stop servers whose definition changed or was disabled.
    pub fn reconcile(&mut self, cx: &mut Context<Self>) {
        let configs = SettingsStore::get(cx).bsp.clone();
        let stale: Vec<String> = self
            .slots
            .iter()
            .filter(|(_, slot)| match &slot.source {
                Source::Configured(c) => !configs.iter().any(|x| x.enabled && x == c),
                Source::Announced(_) => false,
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale {
            if let Some(slot) = self.slots.remove(&key) {
                Self::shutdown_slot(slot, cx);
            }
        }
        let docs: Vec<PathBuf> = self.docs.iter().cloned().collect();
        for path in docs {
            self.start_for(&path, cx);
        }
        cx.notify();
    }

    // ---- events ----

    fn on_event(&mut self, key: &str, event: BspEvent, cx: &mut Context<Self>) {
        let Some(slot) = self.slots.get(key) else { return };
        let server = slot.source.name();
        match event {
            BspEvent::Diagnostics { path, reset, diagnostics } => {
                if reset {
                    self.diagnostics.remove(&path);
                }
                if !diagnostics.is_empty() {
                    self.diagnostics.entry(path).or_default().extend(diagnostics);
                }
            }
            BspEvent::Log { level, message } => self.push_log(level, message),
            BspEvent::Task { id, event } => match event {
                TaskEvent::Start { message } => {
                    let message = message.unwrap_or_default();
                    if !message.is_empty() {
                        self.push_log(LogLevel::Info, message.clone());
                    }
                    self.tasks.push(RunningTask { server, id, message, done: None, total: None });
                }
                TaskEvent::Progress { message, done, total } => {
                    if let Some(t) = self.tasks.iter_mut().find(|t| t.server == server && t.id == id) {
                        if let Some(m) = message.filter(|m| !m.is_empty()) {
                            t.message = m;
                        }
                        t.done = done.or(t.done);
                        t.total = total.or(t.total);
                    }
                }
                TaskEvent::Finish { message, status } => {
                    let finished = self.tasks.iter().position(|t| t.server == server && t.id == id).map(|i| self.tasks.remove(i));
                    let text = message.filter(|m| !m.is_empty()).or_else(|| finished.map(|t| t.message)).unwrap_or_default();
                    if status != StatusCode::Ok && !text.is_empty() {
                        self.push_log(if status == StatusCode::Error { LogLevel::Error } else { LogLevel::Warning }, format!("{text} {}", status.label()));
                    }
                }
            },
            BspEvent::TargetsChanged => self.refresh_targets(key, cx),
            BspEvent::State(ClientState::Stopped) => {
                self.tasks.retain(|t| t.server != server);
                if let Some(slot) = self.slots.get_mut(key) {
                    if matches!(slot.state, SlotState::Ready(_)) {
                        slot.state = SlotState::Failed("server exited unexpectedly".into());
                    }
                }
            }
            BspEvent::State(_) => {}
        }
        cx.notify();
    }

    // ---- requests ----

    pub fn refresh_targets(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(client) = self.client(key) else { return };
        let task = runtime::spawn(cx, async move { client.build_targets().await.map_err(|e| e.to_string()) });
        let key = key.to_string();
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(r) => r,
                Err(e) => Err(e.to_string()),
            };
            this.update(cx, |hub, cx| {
                match result {
                    Ok(targets) => {
                        if let Some(slot) = hub.slots.get_mut(&key) {
                            slot.targets = targets;
                        }
                    }
                    Err(e) => hub.push_log(LogLevel::Error, format!("Could not list build targets: {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Ask the server to re-read the build definition, then list the targets again.
    pub fn reload(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(client) = self.client(key) else { return };
        let key = key.to_string();
        self.push_log(LogLevel::Info, "Reloading the build...");
        let task = runtime::spawn(cx, async move { client.reload().await.map_err(|e| e.to_string()) });
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(r) => r,
                Err(e) => Err(e.to_string()),
            };
            this.update(cx, |hub, cx| {
                match result {
                    Ok(()) => hub.refresh_targets(&key, cx),
                    Err(e) => hub.push_log(LogLevel::Error, format!("Reload failed: {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Compile or test `targets`, or run the first of them.
    pub fn run_operation(&mut self, key: &str, op: Operation, targets: Vec<String>, cx: &mut Context<Self>) {
        let Some(client) = self.client(key) else { return };
        if targets.is_empty() {
            return;
        }
        let origin = format!("falcon-{}", self.next_origin);
        self.next_origin += 1;
        let names: Vec<String> = {
            let known = self.slots.get(key).map(|s| s.targets.clone()).unwrap_or_default();
            targets.iter().map(|id| known.iter().find(|t| &t.id == id).map(|t| t.name.clone()).unwrap_or_else(|| id.clone())).collect()
        };
        let what = names.join(", ");
        self.push_log(LogLevel::Info, format!("{} {what}...", op.verb()));
        if let Some(slot) = self.slots.get_mut(key) {
            slot.busy += 1;
        }
        let task = runtime::spawn(cx, async move {
            let result = match op {
                Operation::Compile => client.compile(&targets, &origin).await,
                Operation::Test => client.test(&targets, &origin).await,
                Operation::Run => client.run(&targets[0], &origin).await,
            };
            result.map_err(|e| e.to_string())
        });
        let key = key.to_string();
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(r) => r,
                Err(e) => Err(e.to_string()),
            };
            this.update(cx, |hub, cx| {
                if let Some(slot) = hub.slots.get_mut(&key) {
                    slot.busy = slot.busy.saturating_sub(1);
                }
                match result {
                    Ok(status) => {
                        let level = if status == StatusCode::Ok { LogLevel::Info } else { LogLevel::Error };
                        hub.push_log(level, format!("{} of {what} {}", op.noun(), status.label()));
                    }
                    Err(e) => hub.push_log(LogLevel::Error, format!("{} of {what} failed: {e}", op.noun())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Compile every target that each ready server can compile.
    pub fn compile_all(&mut self, cx: &mut Context<Self>) {
        let jobs: Vec<(String, Vec<String>)> = self
            .slots
            .iter()
            .filter(|(_, s)| matches!(s.state, SlotState::Ready(_)))
            .map(|(k, s)| (k.clone(), s.targets.iter().filter(|t| t.can_compile).map(|t| t.id.clone()).collect::<Vec<_>>()))
            .filter(|(_, ids)| !ids.is_empty())
            .collect();
        if jobs.is_empty() {
            self.push_log(LogLevel::Warning, "No build server is ready with targets to compile");
        }
        for (key, ids) in jobs {
            self.run_operation(&key, Operation::Compile, ids, cx);
        }
        cx.notify();
    }

    /// (errors, warnings) across all files.
    pub fn counts(&self) -> (usize, usize) {
        let all = self.diagnostics.values().flatten();
        let errors = all.clone().filter(|d| d.severity == ide_bsp::Severity::Error).count();
        let warnings = all.filter(|d| d.severity == ide_bsp::Severity::Warning).count();
        (errors, warnings)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Compile,
    Test,
    Run,
}

impl Operation {
    fn verb(self) -> &'static str {
        match self {
            Operation::Compile => "Compiling",
            Operation::Test => "Testing",
            Operation::Run => "Running",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Operation::Compile => "Compile",
            Operation::Test => "Test run",
            Operation::Run => "Run",
        }
    }
}
