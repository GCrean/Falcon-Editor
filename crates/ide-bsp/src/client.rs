use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ide_lsp::{path_to_uri, uri_str_to_path, ClientState, Diagnostic, Severity};
use ide_transport::{Connection, TransportError};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

const BSP_VERSION: &str = "2.1.0";
const INIT_TIMEOUT: Duration = Duration::from_secs(120);
const QUICK_TIMEOUT: Duration = Duration::from_secs(60);
/// Builds, tests and runs take as long as they take.
const LONG_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, thiserror::Error)]
pub enum BspError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error("build server disconnected")]
    Disconnected,
    #[error("request '{0}' timed out")]
    Timeout(String),
    #[error("server error {code}: {message}")]
    Server { code: i64, message: String },
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("{0} cannot be sent to a build server (needs an absolute path)")]
    BadPath(PathBuf),
}

/// How a build, test or run ended (BSP `StatusCode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusCode {
    Ok,
    Error,
    Cancelled,
}

impl StatusCode {
    fn from_value(v: Option<&Value>) -> StatusCode {
        match v.and_then(Value::as_i64) {
            Some(1) => StatusCode::Ok,
            Some(3) => StatusCode::Cancelled,
            _ => StatusCode::Error,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            StatusCode::Ok => "succeeded",
            StatusCode::Error => "failed",
            StatusCode::Cancelled => "was cancelled",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warning,
    Info,
    Log,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TaskEvent {
    Start { message: Option<String> },
    Progress { message: Option<String>, done: Option<u64>, total: Option<u64> },
    Finish { message: Option<String>, status: StatusCode },
}

#[derive(Clone, Debug, PartialEq)]
pub enum BspEvent {
    /// `reset`: this list replaces what was published for the file before; otherwise it adds to it.
    Diagnostics { path: PathBuf, reset: bool, diagnostics: Vec<Diagnostic> },
    Log { level: LogLevel, message: String },
    Task { id: String, event: TaskEvent },
    /// The server's build targets changed: ask for them again.
    TargetsChanged,
    State(ClientState),
}

/// One build target (a module, a test suite, an application...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildTarget {
    /// The target's identifier, a URI.
    pub id: String,
    pub name: String,
    pub base_dir: Option<PathBuf>,
    pub tags: Vec<String>,
    pub languages: Vec<String>,
    pub can_compile: bool,
    pub can_test: bool,
    pub can_run: bool,
}

/// What the server said about itself in `build/initialize`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub bsp_version: String,
    pub can_reload: bool,
}

type Pending = HashMap<i64, oneshot::Sender<Result<Value, BspError>>>;

struct Shared {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    pending: Mutex<Pending>,
    state: Mutex<ClientState>,
    events: mpsc::UnboundedSender<BspEvent>,
    next_id: AtomicI64,
}

impl Shared {
    fn send(&self, v: Value) -> Result<(), BspError> {
        let bytes = serde_json::to_vec(&v).map_err(|e| BspError::Protocol(e.to_string()))?;
        self.tx.send(bytes).map_err(|_| BspError::Disconnected)
    }

    fn set_state(&self, state: ClientState) {
        let mut cur = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *cur != state {
            *cur = state;
            let _ = self.events.send(BspEvent::State(state));
        }
    }

    fn state(&self) -> ClientState {
        *self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fail_all_pending(&self) {
        let drained: Vec<_> = self.pending.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
        for (_, tx) in drained {
            let _ = tx.send(Err(BspError::Disconnected));
        }
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, BspError> {
        if self.state() == ClientState::Stopped {
            return Err(BspError::Disconnected);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        if let Err(e) = self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})) {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(BspError::Disconnected),
            Err(_) => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(BspError::Timeout(method.to_string()))
            }
        }
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), BspError> {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    fn handle_notification(&self, method: &str, params: Value) {
        let task_id = |p: &Value| p.pointer("/taskId/id").and_then(Value::as_str).unwrap_or("").to_string();
        let text = |p: &Value, key: &str| p.get(key).and_then(Value::as_str).map(str::to_string);
        let event = match method {
            "build/publishDiagnostics" => {
                let Some(path) = params.pointer("/textDocument/uri").and_then(Value::as_str).and_then(uri_str_to_path) else { return };
                let diagnostics = params.get("diagnostics").and_then(Value::as_array).map(|a| a.iter().filter_map(convert_diagnostic).collect()).unwrap_or_default();
                BspEvent::Diagnostics { path, reset: params.get("reset").and_then(Value::as_bool).unwrap_or(false), diagnostics }
            }
            "build/logMessage" | "build/showMessage" => {
                let Some(message) = text(&params, "message") else { return };
                let level = match params.get("type").and_then(Value::as_i64) {
                    Some(1) => LogLevel::Error,
                    Some(2) => LogLevel::Warning,
                    Some(3) => LogLevel::Info,
                    _ => LogLevel::Log,
                };
                BspEvent::Log { level, message }
            }
            "build/taskStart" => BspEvent::Task { id: task_id(&params), event: TaskEvent::Start { message: text(&params, "message") } },
            "build/taskProgress" => BspEvent::Task {
                id: task_id(&params),
                event: TaskEvent::Progress { message: text(&params, "message"), done: params.get("progress").and_then(Value::as_u64), total: params.get("total").and_then(Value::as_u64) },
            },
            "build/taskFinish" => BspEvent::Task { id: task_id(&params), event: TaskEvent::Finish { message: text(&params, "message"), status: StatusCode::from_value(params.get("status")) } },
            "buildTarget/didChange" => BspEvent::TargetsChanged,
            _ => return,
        };
        let _ = self.events.send(event);
    }

    fn dispatch(&self, raw: &[u8]) {
        let Ok(mut msg) = serde_json::from_slice::<Value>(raw) else {
            tracing::warn!("ignoring non-JSON message from build server");
            return;
        };
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).map(str::to_string);
        let params = msg.get_mut("params").map(Value::take).unwrap_or(Value::Null);
        match (id, method) {
            // The protocol has no requests from the server to the client.
            (Some(id), Some(method)) => {
                let _ = self.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {method}")}}));
            }
            (None, Some(method)) => self.handle_notification(&method, params),
            (Some(id), None) => {
                let Some(id) = id.as_i64() else { return };
                let Some(tx) = self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) else { return };
                let result = match msg.get("error") {
                    Some(err) => Err(BspError::Server {
                        code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
                        message: err.get("message").and_then(Value::as_str).unwrap_or("").to_string(),
                    }),
                    None => Ok(msg.get_mut("result").map(Value::take).unwrap_or(Value::Null)),
                };
                let _ = tx.send(result);
            }
            (None, None) => {}
        }
    }
}

fn convert_diagnostic(d: &Value) -> Option<Diagnostic> {
    let pos = |p: &str, k: &str| d.pointer(&format!("/range/{p}/{k}")).and_then(Value::as_u64).unwrap_or(0) as u32;
    let message = d.get("message").and_then(Value::as_str)?.to_string();
    Some(Diagnostic {
        start_line: pos("start", "line"),
        start_col: pos("start", "character"),
        end_line: pos("end", "line"),
        end_col: pos("end", "character"),
        severity: match d.get("severity").and_then(Value::as_i64) {
            Some(2) => Severity::Warning,
            Some(3) => Severity::Info,
            Some(4) => Severity::Hint,
            _ => Severity::Error,
        },
        message,
        source: d.get("source").and_then(Value::as_str).map(str::to_string),
        code: d.get("code").map(|c| c.as_str().map(str::to_string).unwrap_or_else(|| c.to_string())),
        unnecessary: d.get("tags").and_then(Value::as_array).is_some_and(|t| t.iter().any(|v| v.as_i64() == Some(1))),
    })
}

pub struct BspClient {
    shared: Arc<Shared>,
    conn: Mutex<Connection>,
    root_uri: String,
    pub info: ServerInfo,
}

impl BspClient {
    /// Perform the `build/initialize` / `build/initialized` handshake over `conn`. Diagnostics, logs,
    /// task progress and state changes arrive on `events`. `languages` are the language ids this
    /// client says it understands (an empty list means "any").
    pub async fn start(mut conn: Connection, root: &Path, languages: &[String], events: mpsc::UnboundedSender<BspEvent>) -> Result<Arc<BspClient>, BspError> {
        let root_uri = path_to_uri(root).ok_or_else(|| BspError::BadPath(root.to_path_buf()))?.as_str().to_string();
        let shared = Arc::new(Shared {
            tx: conn.outgoing.clone(),
            pending: Mutex::new(HashMap::new()),
            state: Mutex::new(ClientState::Initializing),
            events: events.clone(),
            next_id: AtomicI64::new(1),
        });
        let mut incoming = conn.take_incoming();
        let reader = shared.clone();
        tokio::spawn(async move {
            while let Some(raw) = incoming.recv().await {
                reader.dispatch(&raw);
            }
            reader.fail_all_pending();
            reader.set_state(ClientState::Stopped);
        });
        let mut stderr = conn.take_stderr();
        let log_events = events.clone();
        tokio::spawn(async move {
            while let Some(line) = stderr.recv().await {
                let _ = log_events.send(BspEvent::Log { level: LogLevel::Log, message: line });
            }
        });

        let params = json!({
            "displayName": "Falcon Editor",
            "version": env!("CARGO_PKG_VERSION"),
            "bspVersion": BSP_VERSION,
            "rootUri": root_uri,
            "capabilities": {"languageIds": languages},
        });
        let init = match shared.request("build/initialize", params, INIT_TIMEOUT).await {
            Ok(v) => v,
            Err(e) => {
                conn.kill();
                return Err(e);
            }
        };
        let text = |key: &str| init.get(key).and_then(Value::as_str).unwrap_or("").to_string();
        let info = ServerInfo {
            name: text("displayName"),
            version: text("version"),
            bsp_version: text("bspVersion"),
            can_reload: init.pointer("/capabilities/canReload").and_then(Value::as_bool).unwrap_or(false),
        };
        shared.notify("build/initialized", Value::Null)?;
        shared.set_state(ClientState::Ready);
        Ok(Arc::new(BspClient { shared, conn: Mutex::new(conn), root_uri, info }))
    }

    pub fn state(&self) -> ClientState {
        self.shared.state()
    }

    pub fn root_uri(&self) -> &str {
        &self.root_uri
    }

    /// `workspace/buildTargets`.
    pub async fn build_targets(&self) -> Result<Vec<BuildTarget>, BspError> {
        let v = self.shared.request("workspace/buildTargets", Value::Null, QUICK_TIMEOUT).await?;
        let targets = v.get("targets").and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(targets
            .iter()
            .filter_map(|t| {
                let id = t.pointer("/id/uri").and_then(Value::as_str)?.to_string();
                let strings = |key: &str| t.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default();
                let flag = |key: &str| t.pointer(&format!("/capabilities/{key}")).and_then(Value::as_bool).unwrap_or(false);
                let name = t.get("displayName").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| id.clone());
                let base_dir = t.get("baseDirectory").and_then(Value::as_str).and_then(uri_str_to_path);
                Some(BuildTarget {
                    id,
                    name,
                    base_dir,
                    tags: strings("tags"),
                    languages: strings("languageIds"),
                    can_compile: flag("canCompile"),
                    can_test: flag("canTest"),
                    can_run: flag("canRun"),
                })
            })
            .collect())
    }

    /// `buildTarget/compile`. `origin` is echoed back by the server so the caller can match output.
    pub async fn compile(&self, targets: &[String], origin: &str) -> Result<StatusCode, BspError> {
        let ids: Vec<Value> = targets.iter().map(|t| json!({"uri": t})).collect();
        let v = self.shared.request("buildTarget/compile", json!({"targets": ids, "originId": origin}), LONG_TIMEOUT).await?;
        Ok(StatusCode::from_value(v.get("statusCode")))
    }

    /// `buildTarget/test`.
    pub async fn test(&self, targets: &[String], origin: &str) -> Result<StatusCode, BspError> {
        let ids: Vec<Value> = targets.iter().map(|t| json!({"uri": t})).collect();
        let v = self.shared.request("buildTarget/test", json!({"targets": ids, "originId": origin}), LONG_TIMEOUT).await?;
        Ok(StatusCode::from_value(v.get("statusCode")))
    }

    /// `buildTarget/run`.
    pub async fn run(&self, target: &str, origin: &str) -> Result<StatusCode, BspError> {
        let v = self.shared.request("buildTarget/run", json!({"target": {"uri": target}, "originId": origin}), LONG_TIMEOUT).await?;
        Ok(StatusCode::from_value(v.get("statusCode")))
    }

    /// `workspace/reload`, for servers that support it.
    pub async fn reload(&self) -> Result<(), BspError> {
        self.shared.request("workspace/reload", Value::Null, LONG_TIMEOUT).await.map(drop)
    }

    /// Orderly shutdown: `build/shutdown` request, `build/exit` notification, then end the process.
    pub async fn shutdown(&self) {
        if self.state() == ClientState::Stopped {
            return;
        }
        self.shared.set_state(ClientState::ShuttingDown);
        let _ = self.shared.request("build/shutdown", Value::Null, Duration::from_secs(5)).await;
        let _ = self.shared.notify("build/exit", Value::Null);
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.conn.lock().unwrap_or_else(|e| e.into_inner()).kill();
        self.shared.fail_all_pending();
        self.shared.set_state(ClientState::Stopped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    /// A scripted in-memory build server.
    fn fake_server(mut server: Connection) {
        tokio::spawn(async move {
            let send = |server: &Connection, v: Value| {
                let _ = server.outgoing.send(serde_json::to_vec(&v).unwrap());
            };
            while let Some(raw) = server.incoming.recv().await {
                let msg: Value = serde_json::from_slice(&raw).unwrap();
                let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_string();
                let id = msg.get("id").cloned();
                match (method.as_str(), id) {
                    ("build/initialize", Some(id)) => send(&server, json!({"jsonrpc":"2.0","id":id,"result":{
                        "displayName":"fake-build","version":"1.2.3","bspVersion":"2.1.0",
                        "capabilities":{"compileProvider":{"languageIds":["rust"]},"canReload":true}}})),
                    ("workspace/buildTargets", Some(id)) => send(&server, json!({"jsonrpc":"2.0","id":id,"result":{"targets":[
                        {"id":{"uri":"file:///proj/app"},"displayName":"app","baseDirectory":"file:///proj/app/","tags":["application"],
                         "languageIds":["rust"],"dependencies":[],"capabilities":{"canCompile":true,"canTest":false,"canRun":true}},
                        {"id":{"uri":"file:///proj/lib"},"tags":[],"languageIds":[],"dependencies":[],"capabilities":{"canCompile":true,"canTest":true,"canRun":false}}]}})),
                    ("buildTarget/compile", Some(id)) => {
                        let origin = msg["params"]["originId"].clone();
                        let diag_uri = if cfg!(windows) { "file:///C:/proj/app/src/main.rs" } else { "file:///proj/app/src/main.rs" };
                        send(&server, json!({"jsonrpc":"2.0","method":"build/taskStart","params":{"taskId":{"id":"t1"},"message":"compiling app"}}));
                        send(&server, json!({"jsonrpc":"2.0","method":"build/taskProgress","params":{"taskId":{"id":"t1"},"progress":1,"total":2,"message":"half"}}));
                        send(&server, json!({"jsonrpc":"2.0","method":"build/publishDiagnostics","params":{
                            "textDocument":{"uri":diag_uri},"buildTarget":{"uri":"file:///proj/app"},"reset":true,
                            "diagnostics":[{"range":{"start":{"line":2,"character":4},"end":{"line":2,"character":9}},"severity":1,"code":"E0425","source":"rustc","message":"cannot find value"},
                                           {"range":{"start":{"line":5,"character":0},"end":{"line":5,"character":1}},"severity":2,"message":"unused"}]}}));
                        send(&server, json!({"jsonrpc":"2.0","method":"build/logMessage","params":{"type":3,"message":"hello from the server"}}));
                        send(&server, json!({"jsonrpc":"2.0","method":"build/taskFinish","params":{"taskId":{"id":"t1"},"status":2,"message":"done"}}));
                        send(&server, json!({"jsonrpc":"2.0","id":id,"result":{"originId":origin,"statusCode":2}}));
                    }
                    ("buildTarget/run", Some(id)) => send(&server, json!({"jsonrpc":"2.0","id":id,"result":{"statusCode":1}})),
                    ("buildTarget/test", Some(id)) => send(&server, json!({"jsonrpc":"2.0","id":id,"error":{"code":-32001,"message":"no tests"}})),
                    ("workspace/reload", Some(id)) => {
                        send(&server, json!({"jsonrpc":"2.0","method":"buildTarget/didChange","params":{"changes":[]}}));
                        send(&server, json!({"jsonrpc":"2.0","id":id,"result":null}));
                    }
                    ("build/shutdown", Some(id)) => send(&server, json!({"jsonrpc":"2.0","id":id,"result":null})),
                    ("build/exit", None) => return,
                    // A request from the server the client cannot serve must get an error back.
                    (_, None) if method == "build/initialized" => send(&server, json!({"jsonrpc":"2.0","id":"s1","method":"client/unknown","params":{}})),
                    _ => {}
                }
            }
        });
    }

    async fn connect() -> (Arc<BspClient>, mpsc::UnboundedReceiver<BspEvent>) {
        let (c2s_w, c2s_r) = duplex(1 << 16);
        let (s2c_w, s2c_r) = duplex(1 << 16);
        fake_server(Connection::new(c2s_r, s2c_w));
        let (tx, rx) = mpsc::unbounded_channel();
        let client = BspClient::start(Connection::new(s2c_r, c2s_w), Path::new(if cfg!(windows) { "C:/proj" } else { "/proj" }), &["rust".to_string()], tx).await.unwrap();
        (client, rx)
    }

    #[tokio::test]
    async fn handshake_reports_the_server_and_targets_are_listed() {
        let (client, _rx) = connect().await;
        assert_eq!((client.info.name.as_str(), client.info.version.as_str(), client.info.bsp_version.as_str(), client.info.can_reload), ("fake-build", "1.2.3", "2.1.0", true));
        assert_eq!(client.state(), ClientState::Ready);
        let targets = client.build_targets().await.unwrap();
        assert_eq!(targets.len(), 2);
        assert_eq!((targets[0].name.as_str(), targets[0].can_compile, targets[0].can_test, targets[0].can_run), ("app", true, false, true));
        assert_eq!(targets[0].tags, ["application"]);
        assert_eq!(targets[0].languages, ["rust"]);
        assert_eq!(targets[1].name, "file:///proj/lib", "the id stands in for a missing display name");
        assert!(targets[1].can_test);
    }

    #[tokio::test]
    async fn a_compile_reports_tasks_diagnostics_logs_and_the_result() {
        let (client, mut rx) = connect().await;
        let status = client.compile(&["file:///proj/app".to_string()], "origin-1").await.unwrap();
        assert_eq!(status, StatusCode::Error);
        let mut events = Vec::new();
        while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
            events.push(e);
        }
        assert!(events.iter().any(|e| matches!(e, BspEvent::Task { id, event: TaskEvent::Start { message: Some(m) } } if id == "t1" && m == "compiling app")));
        assert!(events.iter().any(|e| matches!(e, BspEvent::Task { event: TaskEvent::Progress { done: Some(1), total: Some(2), .. }, .. })));
        assert!(events.iter().any(|e| matches!(e, BspEvent::Task { event: TaskEvent::Finish { status: StatusCode::Error, .. }, .. })));
        assert!(events.iter().any(|e| matches!(e, BspEvent::Log { level: LogLevel::Info, message } if message == "hello from the server")));
        let diag = events.iter().find_map(|e| match e {
            BspEvent::Diagnostics { path, reset, diagnostics } => Some((path.clone(), *reset, diagnostics.clone())),
            _ => None,
        });
        let (path, reset, diagnostics) = diag.expect("diagnostics were published");
        assert!(reset && path.ends_with("main.rs"));
        assert_eq!(diagnostics.len(), 2);
        assert_eq!((diagnostics[0].start_line, diagnostics[0].start_col, diagnostics[0].severity, diagnostics[0].code.as_deref()), (2, 4, Severity::Error, Some("E0425")));
        assert_eq!(diagnostics[1].severity, Severity::Warning);
    }

    #[tokio::test]
    async fn run_test_reload_and_errors() {
        let (client, mut rx) = connect().await;
        assert_eq!(client.run("file:///proj/app", "o").await.unwrap(), StatusCode::Ok);
        match client.test(&["file:///proj/lib".to_string()], "o").await {
            Err(BspError::Server { code: -32001, message }) => assert_eq!(message, "no tests"),
            other => panic!("{other:?}"),
        }
        client.reload().await.unwrap();
        let mut changed = false;
        while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
            changed |= e == BspEvent::TargetsChanged;
        }
        assert!(changed);
    }

    #[tokio::test]
    async fn shutdown_stops_the_client_and_later_requests_fail() {
        let (client, _rx) = connect().await;
        client.shutdown().await;
        assert_eq!(client.state(), ClientState::Stopped);
        assert!(matches!(client.build_targets().await, Err(BspError::Disconnected)));
    }
}
