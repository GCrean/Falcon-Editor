//! Owns the debug session: breakpoints, execution control, call stack, variables and console.
//! Like `LspHub`, every DAP call runs on the Tokio runtime.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, EventEmitter};
use ide_actions::{expand, TemplateContext};
use ide_core::settings::DapAdapterConfig;
use ide_dap::{DapClient, DapEvent, SessionRequest, SessionState, StackFrame, StartConfig, Variable};
use ide_transport::{Connection, ProcessSpec};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::runtime;
use crate::settings_store::SettingsStore;

const MAX_CONSOLE_LINES: usize = 2000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineKind {
    Info,
    Stdout,
    Stderr,
    Log,
}

pub struct VarRow {
    pub depth: usize,
    pub var: Variable,
    pub expanded: bool,
}

pub enum DebugHubEvent {
    /// Show this source location (line is 0-based).
    Navigate { path: PathBuf, line: usize },
}

impl EventEmitter<DebugHubEvent> for DebugHub {}

type StackResult = Result<(Vec<StackFrame>, Vec<Variable>), String>;

pub struct DebugHub {
    /// 1-based line numbers per file; persists across sessions (not across restarts of the IDE).
    pub breakpoints: HashMap<PathBuf, BTreeSet<u32>>,
    client: Option<Arc<DapClient>>,
    session: u64,
    pub starting: bool,
    pub state: Option<SessionState>,
    pub frames: Vec<StackFrame>,
    pub selected_frame: usize,
    pub vars: Vec<VarRow>,
    pub console: VecDeque<(LineKind, String)>,
    pub status: Option<(String, bool)>,
}

impl DebugHub {
    pub fn new() -> Self {
        Self {
            breakpoints: HashMap::new(),
            client: None,
            session: 0,
            starting: false,
            state: None,
            frames: Vec::new(),
            selected_frame: 0,
            vars: Vec::new(),
            console: VecDeque::new(),
            status: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.starting || self.state.as_ref().is_some_and(SessionState::is_active)
    }

    pub fn is_stopped(&self) -> bool {
        self.state.as_ref().is_some_and(SessionState::is_stopped)
    }

    fn stopped_thread(&self) -> Option<i64> {
        match &self.state {
            Some(SessionState::Stopped { thread_id, .. }) => *thread_id,
            _ => None,
        }
    }

    pub fn breakpoint_lines(&self, path: &Path) -> BTreeSet<usize> {
        self.breakpoints.get(path).map(|s| s.iter().map(|l| (*l as usize).saturating_sub(1)).collect()).unwrap_or_default()
    }

    /// Where execution is currently paused (0-based line), for the editor highlight.
    pub fn exec_location(&self) -> Option<(PathBuf, usize)> {
        if !self.is_stopped() {
            return None;
        }
        let frame = self.frames.get(self.selected_frame)?;
        Some((frame.path()?.to_path_buf(), (frame.line as usize).saturating_sub(1)))
    }

    fn say(&mut self, kind: LineKind, text: impl Into<String>) {
        self.console.push_back((kind, text.into()));
        while self.console.len() > MAX_CONSOLE_LINES {
            self.console.pop_front();
        }
    }

    fn fail(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        let msg = msg.into();
        self.say(LineKind::Stderr, msg.clone());
        self.status = Some((msg, true));
        cx.notify();
    }

    // ---- breakpoints ----

    pub fn toggle_breakpoint(&mut self, path: &Path, line1: u32, cx: &mut Context<Self>) {
        let set = self.breakpoints.entry(path.to_path_buf()).or_default();
        if !set.remove(&line1) {
            set.insert(line1);
        }
        let lines: Vec<u32> = set.iter().copied().collect();
        if set.is_empty() {
            self.breakpoints.remove(path);
        }
        if let Some(client) = self.client.clone().filter(|_| self.is_active()) {
            let path = path.to_path_buf();
            runtime::spawn(cx, async move {
                if let Err(e) = client.set_breakpoints(&path, &lines).await {
                    tracing::warn!("setBreakpoints failed: {e}");
                }
            })
            .detach();
        }
        cx.notify();
    }

    // ---- session start ----

    fn adapter_for(&self, file: &Path, cx: &gpui::App) -> Option<DapAdapterConfig> {
        let ext = file.extension()?.to_string_lossy().to_ascii_lowercase();
        SettingsStore::get(cx)
            .dap
            .iter()
            .find(|c| {
                c.enabled
                    && !(c.command.trim().is_empty() && c.port.is_none())
                    && c.extensions.iter().any(|e| e.trim().trim_start_matches('.').eq_ignore_ascii_case(&ext))
            })
            .cloned()
    }

    pub fn start(&mut self, file: PathBuf, root: PathBuf, cx: &mut Context<Self>) {
        if self.is_active() {
            return self.fail("A debug session is already running", cx);
        }
        let Some(config) = self.adapter_for(&file, cx) else {
            return self.fail(
                format!("No enabled debug adapter is configured for .{} files (Settings > Debug Adapters)", file.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()),
                cx,
            );
        };
        let ctx = TemplateContext { file: Some(file.clone()), line: 1, col: 1, project_root: root.clone() };
        let (request, arguments) = match build_launch(&config, &ctx) {
            Ok(r) => r,
            Err(e) => return self.fail(format!("{}: {e}", config.name), cx),
        };

        self.session += 1;
        let session = self.session;
        self.starting = true;
        self.state = None;
        self.frames.clear();
        self.vars.clear();
        self.console.clear();
        self.status = Some((format!("Starting {}...", config.name), false));
        self.say(LineKind::Info, format!("Starting {} ({})", config.name, config.command));

        let port = config.port;
        let spec = ProcessSpec {
            command: config.command.clone(),
            args: config.args.iter().map(|a| a.replace("{port}", &port.map(|p| p.to_string()).unwrap_or_default())).collect(),
            env: BTreeMap::new(),
            cwd: Some(root),
        };
        let adapter_id = if config.adapter_type.is_empty() { config.name.clone() } else { config.adapter_type.clone() };
        let breakpoints: HashMap<PathBuf, Vec<u32>> =
            self.breakpoints.iter().map(|(p, s)| (p.clone(), s.iter().copied().collect())).collect();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let start = runtime::spawn(cx, async move {
            let conn = match port {
                Some(p) => Connection::spawn_and_connect(Some(&spec), "127.0.0.1", p, Duration::from_secs(20)).await,
                None => Connection::spawn_process(&spec),
            }
            .map_err(|e| e.to_string())?;
            DapClient::start(conn, StartConfig { request, adapter_id, arguments, breakpoints }, tx)
                .await
                .map_err(|e| e.to_string())
        });

        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
                if this.update(cx, |hub, cx| hub.on_event(session, event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = start.await.map_err(|e| e.to_string()).and_then(|r| r);
            this.update(cx, |hub, cx| {
                if hub.session != session {
                    return;
                }
                hub.starting = false;
                match result {
                    Ok(client) => {
                        hub.status = Some(("Debugging".into(), false));
                        hub.client = Some(client);
                    }
                    Err(e) => {
                        hub.state = Some(SessionState::Terminated);
                        hub.fail(format!("Could not start debug session: {e}"), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn on_event(&mut self, session: u64, event: DapEvent, cx: &mut Context<Self>) {
        if session != self.session {
            return;
        }
        match event {
            DapEvent::State(state) => {
                let stopped = state.is_stopped();
                let ended = !state.is_active();
                self.state = Some(state);
                if stopped {
                    self.refresh_stack(cx);
                } else if ended {
                    self.client = None;
                    self.frames.clear();
                    self.vars.clear();
                    self.say(LineKind::Info, "Debug session ended");
                    self.status = Some(("Debug session ended".into(), false));
                }
            }
            DapEvent::Output { category, text } => {
                let kind = match category.as_str() {
                    "stderr" => LineKind::Stderr,
                    "stdout" => LineKind::Stdout,
                    _ => LineKind::Info,
                };
                for line in text.trim_end_matches('\n').split('\n') {
                    self.say(kind, line.trim_end_matches('\r'));
                }
            }
            DapEvent::Log(line) => self.say(LineKind::Log, line),
            DapEvent::Exited(code) => self.say(LineKind::Info, format!("Program exited with code {code}")),
            DapEvent::ThreadStarted(_) => {}
        }
        cx.notify();
    }

    // ---- stack and variables ----

    fn refresh_stack(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        let thread = self.stopped_thread();
        let task = runtime::spawn(cx, async move {
            let tid = match thread {
                Some(t) => t,
                None => client.threads().await.map_err(|e| e.to_string())?.first().map(|t| t.id).ok_or("no threads")?,
            };
            let frames = client.stack_trace(tid).await.map_err(|e| e.to_string())?;
            let vars = frame_variables(&client, frames.first()).await;
            Ok::<_, String>((frames, vars))
        });
        let session = self.session;
        cx.spawn(async move |this, cx| {
            let result: StackResult = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            this.update(cx, |hub, cx| {
                if hub.session != session || !hub.is_stopped() {
                    return;
                }
                match result {
                    Ok((frames, vars)) => {
                        hub.frames = frames;
                        hub.selected_frame = 0;
                        hub.vars = vars.into_iter().map(|var| VarRow { depth: 0, var, expanded: false }).collect();
                        hub.navigate_to_selected(cx);
                    }
                    Err(e) => hub.fail(format!("Could not read the call stack: {e}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn navigate_to_selected(&mut self, cx: &mut Context<Self>) {
        if let Some((path, line)) = self.exec_location() {
            cx.emit(DebugHubEvent::Navigate { path, line });
        }
    }

    pub fn select_frame(&mut self, ix: usize, cx: &mut Context<Self>) {
        let (Some(client), Some(frame)) = (self.client.clone(), self.frames.get(ix).cloned()) else { return };
        self.selected_frame = ix;
        self.navigate_to_selected(cx);
        let task = runtime::spawn(cx, async move { frame_variables(&client, Some(&frame)).await });
        let session = self.session;
        cx.spawn(async move |this, cx| {
            let vars = task.await.unwrap_or_default();
            this.update(cx, |hub, cx| {
                if hub.session == session && hub.selected_frame == ix {
                    hub.vars = vars.into_iter().map(|var| VarRow { depth: 0, var, expanded: false }).collect();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn toggle_variable(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(row) = self.vars.get(ix) else { return };
        if row.var.variables_reference == 0 {
            return;
        }
        if row.expanded {
            let depth = row.depth;
            let end = self.vars[ix + 1..].iter().position(|r| r.depth <= depth).map_or(self.vars.len(), |p| ix + 1 + p);
            self.vars.drain(ix + 1..end);
            self.vars[ix].expanded = false;
            cx.notify();
            return;
        }
        let Some(client) = self.client.clone() else { return };
        let (reference, name, depth) = (row.var.variables_reference, row.var.name.clone(), row.depth);
        let task = runtime::spawn(cx, async move { client.variables(reference).await.map_err(|e| e.to_string()) });
        let session = self.session;
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            this.update(cx, |hub, cx| {
                if hub.session != session {
                    return;
                }
                match result {
                    Ok(children) => {
                        // The list may have changed while loading; only splice if the row is still there.
                        if hub.vars.get(ix).is_some_and(|r| r.var.name == name && !r.expanded) {
                            hub.vars[ix].expanded = true;
                            let rows = children.into_iter().map(|var| VarRow { depth: depth + 1, var, expanded: false });
                            hub.vars.splice(ix + 1..ix + 1, rows);
                        }
                    }
                    Err(e) => hub.fail(format!("Could not read variables: {e}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ---- execution control ----

    fn control<F, Fut>(&mut self, cx: &mut Context<Self>, f: F)
    where
        F: FnOnce(Arc<DapClient>, Option<i64>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), ide_dap::DapError>> + Send + 'static,
    {
        let Some(client) = self.client.clone() else { return };
        let thread = self.stopped_thread();
        let task = runtime::spawn(cx, async move { f(client, thread).await.map_err(|e| e.to_string()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(e)) = task.await {
                this.update(cx, |hub, cx| hub.fail(e, cx)).ok();
            }
        })
        .detach();
    }

    pub fn resume(&mut self, cx: &mut Context<Self>) {
        if self.is_stopped() {
            self.control(cx, |c, t| async move { c.resume(t.unwrap_or(0)).await });
        }
    }
    pub fn step_over(&mut self, cx: &mut Context<Self>) {
        if self.is_stopped() {
            self.control(cx, |c, t| async move { c.step_over(t.unwrap_or(0)).await });
        }
    }
    pub fn step_in(&mut self, cx: &mut Context<Self>) {
        if self.is_stopped() {
            self.control(cx, |c, t| async move { c.step_in(t.unwrap_or(0)).await });
        }
    }
    pub fn step_out(&mut self, cx: &mut Context<Self>) {
        if self.is_stopped() {
            self.control(cx, |c, t| async move { c.step_out(t.unwrap_or(0)).await });
        }
    }
    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if self.client.is_some() && !self.is_stopped() {
            self.control(cx, |c, _| async move {
                let tid = c.threads().await?.first().map(|t| t.id).unwrap_or(1);
                c.pause(tid).await
            });
        }
    }

    /// End the session and wait (bounded) so the adapter and debuggee do not outlive the IDE.
    pub fn stop_blocking(&mut self, rt: &tokio::runtime::Handle) {
        if let Some(client) = self.client.take() {
            rt.block_on(async move {
                let _ = tokio::time::timeout(Duration::from_millis(1500), client.stop()).await;
            });
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(client) = self.client.take() {
            self.status = Some(("Stopping...".into(), false));
            runtime::spawn(cx, async move { client.stop().await }).detach();
            cx.notify();
        }
    }
}

async fn frame_variables(client: &DapClient, frame: Option<&StackFrame>) -> Vec<Variable> {
    let Some(frame) = frame else { return Vec::new() };
    let Ok(scopes) = client.scopes(frame.id).await else { return Vec::new() };
    match scopes.iter().find(|s| !s.expensive) {
        Some(scope) => client.variables(scope.variables_reference).await.unwrap_or_default(),
        None => Vec::new(),
    }
}

/// Parse the adapter's `launch_defaults` JSON and expand `{file}`-style placeholders in every string.
/// A `"request": "attach"` entry switches the session to an attach request.
fn build_launch(config: &DapAdapterConfig, ctx: &TemplateContext) -> Result<(SessionRequest, Value), String> {
    let text = if config.launch_defaults.trim().is_empty() { "{}" } else { config.launch_defaults.as_str() };
    let mut value: Value = serde_json::from_str(text).map_err(|e| format!("launch defaults are not valid JSON: {e}"))?;
    let request = {
        let obj = value.as_object_mut().ok_or("launch defaults must be a JSON object")?;
        match obj.remove("request").as_ref().and_then(Value::as_str) {
            Some("attach") => SessionRequest::Attach,
            _ => SessionRequest::Launch,
        }
    };
    expand_strings(&mut value, ctx)?;
    Ok((request, value))
}

fn expand_strings(value: &mut Value, ctx: &TemplateContext) -> Result<(), String> {
    match value {
        Value::String(s) => *s = expand(s, ctx).map_err(|e| e.to_string())?,
        Value::Array(items) => items.iter_mut().try_for_each(|v| expand_strings(v, ctx))?,
        Value::Object(map) => map.values_mut().try_for_each(|v| expand_strings(v, ctx))?,
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> TemplateContext {
        TemplateContext { file: Some("/p/src/main.py".into()), line: 1, col: 1, project_root: "/p".into() }
    }

    #[test]
    fn launch_defaults_are_expanded_and_request_extracted() {
        let cfg = DapAdapterConfig {
            launch_defaults: r#"{"program":"{file}","args":["--root","{project_root}"],"nested":{"cwd":"{dir}"},"stopOnEntry":false}"#.into(),
            ..Default::default()
        };
        let (req, v) = build_launch(&cfg, &ctx()).unwrap();
        assert_eq!(req, SessionRequest::Launch);
        assert_eq!(v["program"], Path::new("/p/src/main.py").display().to_string());
        assert_eq!(v["nested"]["cwd"], Path::new("/p/src").display().to_string());
        assert_eq!(v["stopOnEntry"], false);

        let attach = DapAdapterConfig { launch_defaults: r#"{"request":"attach","port":5678}"#.into(), ..Default::default() };
        let (req, v) = build_launch(&attach, &ctx()).unwrap();
        assert_eq!(req, SessionRequest::Attach);
        assert!(v.get("request").is_none());
    }

    #[test]
    fn bad_launch_defaults_are_reported() {
        let bad = |s: &str| build_launch(&DapAdapterConfig { launch_defaults: s.into(), ..Default::default() }, &ctx());
        assert!(bad("{nope").unwrap_err().contains("not valid JSON"));
        assert!(bad("[1,2]").unwrap_err().contains("JSON object"));
        assert!(bad(r#"{"p":"{unknown}"}"#).unwrap_err().contains("unknown placeholder"));
        assert!(bad("").is_ok(), "blank means empty object");
    }
}
