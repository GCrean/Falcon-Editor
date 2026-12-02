use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ide_lsp::{path_to_uri, uri_str_to_path, ClientState, Diagnostic, Severity};
use ide_transport::{Connection, TransportError};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

use crate::frame::{decode_frame, Format, Frame, PreviewTarget, Viewport};

const PSP_VERSION: &str = "0.1.0";
const INIT_TIMEOUT: Duration = Duration::from_secs(60);
const QUICK_TIMEOUT: Duration = Duration::from_secs(30);
const RENDER_TIMEOUT: Duration = Duration::from_secs(60);
/// Largest payload a server may send inline (`maxInlineBytes`).
const MAX_INLINE_BYTES: u64 = 8 * 1024 * 1024;
/// JSON-RPC / LSP code for a request the client cancelled.
const REQUEST_CANCELLED: i64 = -32800;

/// Formats and transports this client can show.
const CLIENT_FORMATS: [Format; 4] = [Format::Html, Format::Svg, Format::Png, Format::Rgba];

#[derive(Debug, thiserror::Error)]
pub enum PspError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error("preview server disconnected")]
    Disconnected,
    #[error("request '{0}' timed out")]
    Timeout(String),
    #[error("server error {code}: {message}")]
    Server { code: i64, message: String },
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("not supported by this client: {0}")]
    Unsupported(String),
    #[error("the render was cancelled")]
    Cancelled,
    #[error("{0} cannot be sent to a preview server (needs an absolute path)")]
    BadPath(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warning,
    Info,
    Log,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PspEvent {
    Diagnostics { path: Option<PathBuf>, target_id: Option<String>, revision: Option<u64>, diagnostics: Vec<Diagnostic> },
    Log { level: LogLevel, message: String },
    /// The server rendered on its own (`preview/didRender`), e.g. after an asset changed on disk.
    Rendered(Frame),
    State(ClientState),
}

/// What the server said about itself in `preview/initialize`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub psp_version: String,
    pub formats: Vec<Format>,
    /// How long the server wants edits to settle before a render is asked for.
    pub debounce_ms: u64,
}

type Pending = HashMap<i64, oneshot::Sender<Result<Value, PspError>>>;

struct Shared {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    pending: Mutex<Pending>,
    state: Mutex<ClientState>,
    events: mpsc::UnboundedSender<PspEvent>,
    next_id: AtomicI64,
    /// The render request in flight for each target, so a newer one can cancel it.
    inflight: Mutex<HashMap<String, i64>>,
}

impl Shared {
    fn send(&self, v: Value) -> Result<(), PspError> {
        let bytes = serde_json::to_vec(&v).map_err(|e| PspError::Protocol(e.to_string()))?;
        self.tx.send(bytes).map_err(|_| PspError::Disconnected)
    }

    fn set_state(&self, state: ClientState) {
        let mut cur = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *cur != state {
            *cur = state;
            let _ = self.events.send(PspEvent::State(state));
        }
    }

    fn state(&self) -> ClientState {
        *self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fail_all_pending(&self) {
        let drained: Vec<_> = self.pending.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
        for (_, tx) in drained {
            let _ = tx.send(Err(PspError::Disconnected));
        }
    }

    fn next_id(&self) -> i64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, PspError> {
        let id = self.next_id();
        self.request_with_id(id, method, params, timeout).await
    }

    async fn request_with_id(&self, id: i64, method: &str, params: Value, timeout: Duration) -> Result<Value, PspError> {
        if self.state() == ClientState::Stopped {
            return Err(PspError::Disconnected);
        }
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        if let Err(e) = self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})) {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(PspError::Disconnected),
            Err(_) => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(PspError::Timeout(method.to_string()))
            }
        }
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), PspError> {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    fn handle_notification(&self, method: &str, params: Value) {
        let event = match method {
            "preview/publishDiagnostics" => PspEvent::Diagnostics {
                path: params.get("uri").and_then(Value::as_str).and_then(uri_str_to_path),
                target_id: params.get("targetId").and_then(Value::as_str).map(str::to_string),
                revision: params.get("revision").and_then(Value::as_u64),
                diagnostics: params.get("diagnostics").and_then(Value::as_array).map(|a| a.iter().filter_map(convert_diagnostic).collect()).unwrap_or_default(),
            },
            "preview/didRender" => match decode_frame(&params) {
                Ok(frame) => PspEvent::Rendered(frame),
                Err(e) => PspEvent::Log { level: LogLevel::Error, message: format!("unusable preview/didRender: {e}") },
            },
            "preview/logMessage" => {
                let Some(message) = params.get("message").and_then(Value::as_str) else { return };
                let level = match params.get("type").and_then(Value::as_i64) {
                    Some(1) => LogLevel::Error,
                    Some(2) => LogLevel::Warning,
                    Some(3) => LogLevel::Info,
                    _ => LogLevel::Log,
                };
                PspEvent::Log { level, message: message.to_string() }
            }
            _ => return,
        };
        let _ = self.events.send(event);
    }

    fn dispatch(&self, raw: &[u8]) {
        let Ok(mut msg) = serde_json::from_slice::<Value>(raw) else {
            tracing::warn!("ignoring non-JSON message from preview server");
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
                    Some(err) => {
                        let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
                        if code == REQUEST_CANCELLED {
                            Err(PspError::Cancelled)
                        } else {
                            Err(PspError::Server { code, message: err.get("message").and_then(Value::as_str).unwrap_or("").to_string() })
                        }
                    }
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

pub struct PspClient {
    shared: Arc<Shared>,
    conn: Mutex<Connection>,
    root_uri: String,
    pub info: ServerInfo,
}

impl PspClient {
    /// Perform the `preview/initialize` / `preview/initialized` handshake over `conn`. Diagnostics,
    /// logs, autonomous renders and state changes arrive on `events`.
    pub async fn start(mut conn: Connection, root: &Path, events: mpsc::UnboundedSender<PspEvent>) -> Result<Arc<PspClient>, PspError> {
        let root_uri = path_to_uri(root).ok_or_else(|| PspError::BadPath(root.to_path_buf()))?.as_str().to_string();
        let shared = Arc::new(Shared {
            tx: conn.outgoing.clone(),
            pending: Mutex::new(HashMap::new()),
            state: Mutex::new(ClientState::Initializing),
            events: events.clone(),
            next_id: AtomicI64::new(1),
            inflight: Mutex::new(HashMap::new()),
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
                let _ = log_events.send(PspEvent::Log { level: LogLevel::Log, message: line });
            }
        });

        let params = json!({
            "processId": std::process::id(),
            "pspVersion": PSP_VERSION,
            "rootUri": root_uri,
            "clientCapabilities": {
                "formats": CLIENT_FORMATS.iter().map(|f| f.as_str()).collect::<Vec<_>>(),
                "transports": ["inline-html", "inline-svg", "inline-base64", "file-uri", "shared-memory"],
                "html": {"allowScripts": false, "allowExternalUrls": false, "supportsStyleSheets": true, "supportsFragments": true, "supportsPatches": true},
                "supportsIncrementalRegions": true,
                "supportsHitTesting": false,
                "maxInlineBytes": MAX_INLINE_BYTES,
            },
        });
        let init = match shared.request("preview/initialize", params, INIT_TIMEOUT).await {
            Ok(v) => v,
            Err(e) => {
                conn.kill();
                return Err(e);
            }
        };
        let text = |v: &Value, ptr: &str| v.pointer(ptr).and_then(Value::as_str).unwrap_or("").to_string();
        let info = ServerInfo {
            name: text(&init, "/serverInfo/name"),
            version: text(&init, "/serverInfo/version"),
            psp_version: text(&init, "/pspVersion"),
            formats: init.pointer("/capabilities/formats").and_then(Value::as_array).map(|a| a.iter().filter_map(|f| f.as_str().and_then(Format::parse)).collect()).unwrap_or_default(),
            debounce_ms: init.pointer("/capabilities/debounceMs").and_then(Value::as_u64).unwrap_or(0),
        };
        shared.notify("preview/initialized", json!({}))?;
        shared.set_state(ClientState::Ready);
        Ok(Arc::new(PspClient { shared, conn: Mutex::new(conn), root_uri, info }))
    }

    pub fn state(&self) -> ClientState {
        self.shared.state()
    }

    /// `preview/targets`: everything the server can preview in the workspace.
    pub async fn targets(&self) -> Result<Vec<PreviewTarget>, PspError> {
        let v = self.shared.request("preview/targets", json!({"rootUri": self.root_uri}), QUICK_TIMEOUT).await?;
        Ok(parse_targets(&v))
    }

    /// `preview/targetsForDocument`: the targets that show `path`.
    pub async fn targets_for_document(&self, path: &Path) -> Result<Vec<PreviewTarget>, PspError> {
        let uri = path_to_uri(path).ok_or_else(|| PspError::BadPath(path.to_path_buf()))?;
        let v = self.shared.request("preview/targetsForDocument", json!({"uri": uri.as_str()}), QUICK_TIMEOUT).await?;
        Ok(parse_targets(&v))
    }

    /// `preview/didChange`: the document's new full text (`None` for an asset or viewport change).
    pub fn did_change(&self, target_id: &str, path: &Path, revision: u64, text: Option<&str>, viewport: Option<&Viewport>) -> Result<(), PspError> {
        let uri = path_to_uri(path).ok_or_else(|| PspError::BadPath(path.to_path_buf()))?;
        let mut params = json!({"targetId": target_id, "uri": uri.as_str(), "revision": revision});
        if let Some(text) = text {
            params["text"] = json!(text);
        }
        if let Some(v) = viewport {
            params["viewport"] = v.to_json();
        }
        self.shared.notify("preview/didChange", params)
    }

    /// `preview/didChange` for related files (images, style sheets...) that changed on disk: no text, but
    /// their URIs in `changedUris`, so the server can render again with the new assets.
    pub fn assets_changed(&self, target_id: &str, path: &Path, revision: u64, changed: &[PathBuf], viewport: Option<&Viewport>) -> Result<(), PspError> {
        let uri = path_to_uri(path).ok_or_else(|| PspError::BadPath(path.to_path_buf()))?;
        let uris: Vec<String> = changed.iter().filter_map(|p| path_to_uri(p).map(|u| u.as_str().to_string())).collect();
        let mut params = json!({"targetId": target_id, "uri": uri.as_str(), "revision": revision, "changedUris": uris});
        if let Some(v) = viewport {
            params["viewport"] = v.to_json();
        }
        self.shared.notify("preview/didChange", params)
    }

    /// `preview/render` for `target_id` at `revision`. A render still running for the same target is
    /// cancelled first (`$/cancelRequest`), and its caller gets [`PspError::Cancelled`].
    pub async fn render(&self, target_id: &str, revision: u64, format: Format, viewport: &Viewport) -> Result<Frame, PspError> {
        let id = self.shared.next_id();
        let previous = self.shared.inflight.lock().unwrap_or_else(|e| e.into_inner()).insert(target_id.to_string(), id);
        if let Some(previous) = previous {
            let _ = self.shared.notify("$/cancelRequest", json!({"id": previous}));
        }
        let params = json!({
            "targetId": target_id,
            "revision": revision,
            "preferredFormat": format.as_str(),
            "allowedTransports": ["inline-html", "inline-svg", "inline-base64", "file-uri", "shared-memory"],
            "viewport": viewport.to_json(),
        });
        let result = self.shared.request_with_id(id, "preview/render", params, RENDER_TIMEOUT).await;
        {
            let mut inflight = self.shared.inflight.lock().unwrap_or_else(|e| e.into_inner());
            if inflight.get(target_id) == Some(&id) {
                inflight.remove(target_id);
            }
        }
        decode_frame(&result?)
    }

    /// Orderly shutdown: `preview/shutdown` request, `preview/exit` notification, then end the process.
    pub async fn shutdown(&self) {
        if self.state() == ClientState::Stopped {
            return;
        }
        self.shared.set_state(ClientState::ShuttingDown);
        let _ = self.shared.request("preview/shutdown", Value::Null, Duration::from_secs(5)).await;
        let _ = self.shared.notify("preview/exit", Value::Null);
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.conn.lock().unwrap_or_else(|e| e.into_inner()).kill();
        self.shared.fail_all_pending();
        self.shared.set_state(ClientState::Stopped);
    }
}

fn parse_targets(v: &Value) -> Vec<PreviewTarget> {
    v.get("targets").and_then(Value::as_array).map(|a| a.iter().filter_map(PreviewTarget::from_value).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    /// A scripted in-memory preview server. The first render of a target is held until the client
    /// cancels it; later renders answer at once.
    fn fake_server(mut server: Connection) {
        tokio::spawn(async move {
            let send = |server: &Connection, v: Value| {
                let _ = server.outgoing.send(serde_json::to_vec(&v).unwrap());
            };
            let mut held: Option<Value> = None;
            let mut renders = 0;
            let doc = if cfg!(windows) { "file:///C:/proj/main.dsl" } else { "file:///proj/main.dsl" };
            while let Some(raw) = server.incoming.recv().await {
                let msg: Value = serde_json::from_slice(&raw).unwrap();
                let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_string();
                let id = msg.get("id").cloned();
                match (method.as_str(), id) {
                    ("preview/initialize", Some(id)) => send(&server, json!({"jsonrpc":"2.0","id":id,"result":{
                        "pspVersion":"0.1.0","serverInfo":{"name":"fake-preview","version":"0.2"},
                        "capabilities":{"formats":["html","svg"],"transports":["inline-html","inline-svg"],"debounceMs":50}}})),
                    ("preview/targets", Some(id)) => send(&server, json!({"jsonrpc":"2.0","id":id,"result":{"targets":[
                        {"id":"psp://target/doc-1","displayName":"Main Preview","sourceUri":doc,"supportedFormats":["html","svg","tiff"],"viewport":{"width":800,"height":600,"scale":1.0}},
                        {"id":"psp://target/other"}]}})),
                    ("preview/targetsForDocument", Some(id)) => {
                        let uri = msg["params"]["uri"].clone();
                        send(&server, json!({"jsonrpc":"2.0","id":id,"result":{"targets":[{"id":"psp://target/doc-1","sourceUri":uri}]}}));
                    }
                    ("preview/didChange", None) => {
                        send(&server, json!({"jsonrpc":"2.0","method":"preview/publishDiagnostics","params":{
                            "uri":doc,"targetId":"psp://target/doc-1","revision":msg["params"]["revision"],
                            "diagnostics":[{"range":{"start":{"line":0,"character":1},"end":{"line":0,"character":4}},"severity":2,"code":"W9","source":"fake","message":"suspicious"}]}}));
                        send(&server, json!({"jsonrpc":"2.0","method":"preview/logMessage","params":{"type":3,"message":"changed to the text"}}));
                    }
                    ("preview/render", Some(id)) => {
                        renders += 1;
                        let p = msg["params"].clone();
                        let reply = json!({"jsonrpc":"2.0","id":id,"result":{"targetId":p["targetId"],"revision":p["revision"],"format":"html","width":800,"height":600,"renderTimeMs":4,
                            "html":{"transport":"inline-html","mode":"full","content":"<h1>ok</h1>"}}});
                        if renders == 1 {
                            held = Some(json!({"id": id}));
                        } else {
                            send(&server, reply);
                        }
                    }
                    ("$/cancelRequest", None) => {
                        if let Some(h) = held.take() {
                            assert_eq!(h["id"], msg["params"]["id"], "the cancelled request is the held one");
                            send(&server, json!({"jsonrpc":"2.0","id":h["id"],"error":{"code":-32800,"message":"cancelled"}}));
                        }
                    }
                    ("preview/shutdown", Some(id)) => send(&server, json!({"jsonrpc":"2.0","id":id,"result":null})),
                    ("preview/exit", None) => return,
                    ("preview/initialized", None) => {
                        // Unprompted render and a request the client cannot serve.
                        send(&server, json!({"jsonrpc":"2.0","method":"preview/didRender","params":{"targetId":"psp://target/doc-1","revision":0,"format":"svg","width":10,"height":10,
                            "svg":{"transport":"inline-svg","content":"<svg/>"}}}));
                        send(&server, json!({"jsonrpc":"2.0","id":"s1","method":"client/unknown","params":{}}));
                    }
                    _ => {}
                }
            }
        });
    }

    async fn connect() -> (Arc<PspClient>, mpsc::UnboundedReceiver<PspEvent>) {
        let (c2s_w, c2s_r) = duplex(1 << 16);
        let (s2c_w, s2c_r) = duplex(1 << 16);
        fake_server(Connection::new(c2s_r, s2c_w));
        let (tx, rx) = mpsc::unbounded_channel();
        let root = Path::new(if cfg!(windows) { "C:/proj" } else { "/proj" });
        let client = PspClient::start(Connection::new(s2c_r, c2s_w), root, tx).await.unwrap();
        (client, rx)
    }

    fn viewport() -> Viewport {
        Viewport { width: 800, height: 600, scale: 1.0, dpi: None, theme: Some("dark".into()) }
    }

    #[tokio::test]
    async fn handshake_reports_the_server_and_targets_are_listed() {
        let (client, mut rx) = connect().await;
        assert_eq!((client.info.name.as_str(), client.info.version.as_str(), client.info.psp_version.as_str(), client.info.debounce_ms), ("fake-preview", "0.2", "0.1.0", 50));
        assert_eq!(client.info.formats, [Format::Html, Format::Svg]);
        assert_eq!(client.state(), ClientState::Ready);
        let targets = client.targets().await.unwrap();
        assert_eq!(targets.len(), 2);
        assert_eq!((targets[0].id.as_str(), targets[0].name.as_str()), ("psp://target/doc-1", "Main Preview"));
        assert_eq!(targets[0].formats, [Format::Html, Format::Svg], "unknown formats are dropped");
        assert_eq!(targets[0].viewport.as_ref().map(|v| v.width), Some(800));
        assert_eq!(targets[1].name, "psp://target/other", "the id stands in for a missing display name");
        let doc = Path::new(if cfg!(windows) { "C:/proj/main.dsl" } else { "/proj/main.dsl" });
        let for_doc = client.targets_for_document(doc).await.unwrap();
        assert_eq!(for_doc.len(), 1);
        assert!(for_doc[0].source.as_ref().is_some_and(|p| p.ends_with("main.dsl")));
        // The server's unprompted render arrives as an event; the request it sent was refused.
        let mut got = false;
        while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
            got |= matches!(e, PspEvent::Rendered(f) if f.format == Format::Svg);
        }
        assert!(got);
    }

    #[tokio::test]
    async fn changes_produce_diagnostics_and_a_render_returns_the_frame() {
        let (client, mut rx) = connect().await;
        let doc = Path::new(if cfg!(windows) { "C:/proj/main.dsl" } else { "/proj/main.dsl" });
        client.did_change("psp://target/doc-1", doc, 7, Some("hello"), Some(&viewport())).unwrap();
        let mut diag = None;
        let mut logged = false;
        while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
            match e {
                PspEvent::Diagnostics { revision, diagnostics, path, .. } => diag = Some((revision, diagnostics, path)),
                PspEvent::Log { level: LogLevel::Info, message } => logged |= message == "changed to the text",
                _ => {}
            }
        }
        let (revision, diagnostics, path) = diag.expect("diagnostics");
        assert_eq!((revision, diagnostics[0].severity, diagnostics[0].code.as_deref()), (Some(7), Severity::Warning, Some("W9")));
        assert!(path.is_some_and(|p| p.ends_with("main.dsl")) && logged);

        // The first render is held by the fake server, so a second one cancels it.
        let first = tokio::spawn({
            let client = client.clone();
            async move { client.render("psp://target/doc-1", 7, Format::Html, &viewport()).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let second = client.render("psp://target/doc-1", 8, Format::Html, &viewport()).await.unwrap();
        assert!(matches!(first.await.unwrap(), Err(PspError::Cancelled)));
        assert_eq!((second.revision, second.format, second.render_time_ms), (8, Format::Html, Some(4)));
        assert!(matches!(&second.content, crate::frame::FrameContent::Html { content, .. } if content == "<h1>ok</h1>"));
    }

    #[tokio::test]
    async fn shutdown_stops_the_client_and_later_requests_fail() {
        let (client, _rx) = connect().await;
        client.shutdown().await;
        assert_eq!(client.state(), ClientState::Stopped);
        assert!(matches!(client.targets().await, Err(PspError::Disconnected)));
    }
}
