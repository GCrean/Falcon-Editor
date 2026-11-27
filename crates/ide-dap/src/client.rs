use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ide_transport::{Connection, TransportError};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

use crate::state::SessionState;
use crate::types::{Breakpoint, Scope, StackFrame, Thread, Variable};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, thiserror::Error)]
pub enum DapError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error("debug adapter disconnected")]
    Disconnected,
    #[error("request '{0}' timed out")]
    Timeout(String),
    #[error("adapter rejected '{command}': {message}")]
    Rejected { command: String, message: String },
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("the adapter never sent its 'initialized' event")]
    NoInitialized,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DapEvent {
    State(SessionState),
    /// Program or adapter output (`category` is e.g. "stdout", "stderr", "console").
    Output { category: String, text: String },
    ThreadStarted(i64),
    Exited(i64),
    Log(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionRequest {
    Launch,
    Attach,
}

pub struct StartConfig {
    pub request: SessionRequest,
    /// Sent as `adapterID` in `initialize` (usually the adapter type, e.g. "python", "lldb").
    pub adapter_id: String,
    /// Body of the `launch` / `attach` request.
    pub arguments: Value,
    /// Breakpoints to install before the program runs (1-based lines).
    pub breakpoints: HashMap<PathBuf, Vec<u32>>,
}

type Pending = HashMap<i64, oneshot::Sender<Result<Value, DapError>>>;

struct Shared {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    pending: Mutex<Pending>,
    state: Mutex<SessionState>,
    events: mpsc::UnboundedSender<DapEvent>,
    seq: AtomicI64,
    initialized: Mutex<Option<oneshot::Sender<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    fn send(&self, v: Value) -> Result<(), DapError> {
        let bytes = serde_json::to_vec(&v).map_err(|e| DapError::Protocol(e.to_string()))?;
        self.tx.send(bytes).map_err(|_| DapError::Disconnected)
    }

    fn set_state(&self, new: SessionState) {
        let mut cur = lock(&self.state);
        if *cur != new {
            *cur = new.clone();
            let _ = self.events.send(DapEvent::State(new));
        }
    }

    /// Queue a request and return the channel its response will arrive on.
    fn begin(&self, command: &str, arguments: Value) -> Result<(i64, oneshot::Receiver<Result<Value, DapError>>), DapError> {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.pending).insert(seq, tx);
        let mut msg = json!({"seq": seq, "type": "request", "command": command});
        if !arguments.is_null() {
            msg["arguments"] = arguments;
        }
        if let Err(e) = self.send(msg) {
            lock(&self.pending).remove(&seq);
            return Err(e);
        }
        Ok((seq, rx))
    }

    async fn wait(&self, command: &str, seq: i64, rx: oneshot::Receiver<Result<Value, DapError>>, timeout: Duration) -> Result<Value, DapError> {
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(DapError::Disconnected),
            Err(_) => {
                lock(&self.pending).remove(&seq);
                Err(DapError::Timeout(command.to_string()))
            }
        }
    }

    async fn request(&self, command: &str, arguments: Value) -> Result<Value, DapError> {
        if !lock(&self.state).is_active() {
            return Err(DapError::Disconnected);
        }
        let (seq, rx) = self.begin(command, arguments)?;
        self.wait(command, seq, rx, REQUEST_TIMEOUT).await
    }

    fn fail_all_pending(&self) {
        let drained: Vec<_> = lock(&self.pending).drain().collect();
        for (_, tx) in drained {
            let _ = tx.send(Err(DapError::Disconnected));
        }
    }

    fn dispatch(&self, raw: &[u8]) {
        let Ok(mut msg) = serde_json::from_slice::<Value>(raw) else {
            tracing::warn!("ignoring non-JSON message from debug adapter");
            return;
        };
        match msg.get("type").and_then(Value::as_str) {
            Some("response") => {
                let Some(seq) = msg.get("request_seq").and_then(Value::as_i64) else { return };
                let Some(tx) = lock(&self.pending).remove(&seq) else { return };
                let result = if msg.get("success").and_then(Value::as_bool).unwrap_or(false) {
                    Ok(msg.get_mut("body").map(Value::take).unwrap_or(Value::Null))
                } else {
                    Err(DapError::Rejected {
                        command: msg.get("command").and_then(Value::as_str).unwrap_or("?").to_string(),
                        message: msg.get("message").and_then(Value::as_str).unwrap_or("request failed").to_string(),
                    })
                };
                let _ = tx.send(result);
            }
            Some("event") => {
                let event = msg.get("event").and_then(Value::as_str).unwrap_or("").to_string();
                let body = msg.get_mut("body").map(Value::take).unwrap_or(Value::Null);
                self.handle_event(&event, &body);
            }
            Some("request") => {
                // Reverse requests (runInTerminal, startDebugging) are not supported; say so
                // instead of leaving the adapter waiting.
                let command = msg.get("command").and_then(Value::as_str).unwrap_or("?").to_string();
                let seq = msg.get("seq").and_then(Value::as_i64).unwrap_or(0);
                let _ = self.send(json!({
                    "seq": self.seq.fetch_add(1, Ordering::Relaxed), "type": "response", "request_seq": seq,
                    "success": false, "command": command, "message": "not supported by this client"
                }));
            }
            _ => {}
        }
    }

    fn handle_event(&self, event: &str, body: &Value) {
        match event {
            "output" => {
                let category = body.get("category").and_then(Value::as_str).unwrap_or("console").to_string();
                if let Some(text) = body.get("output").and_then(Value::as_str) {
                    let _ = self.events.send(DapEvent::Output { category, text: text.to_string() });
                }
            }
            "thread" => {
                if body.get("reason").and_then(Value::as_str) == Some("started") {
                    if let Some(id) = body.get("threadId").and_then(Value::as_i64) {
                        let _ = self.events.send(DapEvent::ThreadStarted(id));
                    }
                }
            }
            "exited" => {
                let _ = self.events.send(DapEvent::Exited(body.get("exitCode").and_then(Value::as_i64).unwrap_or(0)));
            }
            _ => {}
        }
        if event == "initialized" {
            if let Some(tx) = lock(&self.initialized).take() {
                let _ = tx.send(());
            }
        }
        let next = lock(&self.state).after_event(event, body);
        if let Some(next) = next {
            self.set_state(next);
        }
    }
}

pub struct DapClient {
    shared: Arc<Shared>,
    supports_configuration_done: bool,
    conn: Mutex<Connection>,
}

impl DapClient {
    /// Run the full start-up sequence: `initialize`, `launch`/`attach`, wait for `initialized`,
    /// install breakpoints, `configurationDone`, then wait for the launch response. (Adapters such
    /// as debugpy only answer `launch` after `configurationDone`, so it cannot be awaited earlier.)
    pub async fn start(mut conn: Connection, config: StartConfig, events: mpsc::UnboundedSender<DapEvent>) -> Result<Arc<DapClient>, DapError> {
        let (init_tx, init_rx) = oneshot::channel();
        let shared = Arc::new(Shared {
            tx: conn.outgoing.clone(),
            pending: Mutex::new(HashMap::new()),
            state: Mutex::new(SessionState::Initializing),
            events: events.clone(),
            seq: AtomicI64::new(1),
            initialized: Mutex::new(Some(init_tx)),
        });

        let mut incoming = conn.take_incoming();
        let reader = shared.clone();
        tokio::spawn(async move {
            while let Some(raw) = incoming.recv().await {
                reader.dispatch(&raw);
            }
            reader.fail_all_pending();
            reader.set_state(SessionState::Terminated);
        });
        let mut stderr = conn.take_stderr();
        let log = events.clone();
        tokio::spawn(async move {
            while let Some(line) = stderr.recv().await {
                let _ = log.send(DapEvent::Log(line));
            }
        });

        let result = Self::handshake(&shared, &config, init_rx).await;
        match result {
            Ok(supports_configuration_done) => {
                if matches!(*lock(&shared.state), SessionState::Configuring) {
                    shared.set_state(SessionState::Running);
                }
                Ok(Arc::new(DapClient { shared, supports_configuration_done, conn: Mutex::new(conn) }))
            }
            Err(e) => {
                conn.kill();
                shared.set_state(SessionState::Terminated);
                Err(e)
            }
        }
    }

    async fn handshake(shared: &Arc<Shared>, config: &StartConfig, init_rx: oneshot::Receiver<()>) -> Result<bool, DapError> {
        let caps = shared
            .request(
                "initialize",
                json!({
                    "clientID": "falcon-editor", "clientName": "Falcon Editor", "adapterID": config.adapter_id,
                    "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path",
                    "supportsVariableType": true, "supportsRunInTerminalRequest": false
                }),
            )
            .await?;
        let supports_done = caps.get("supportsConfigurationDoneRequest").and_then(Value::as_bool).unwrap_or(false);

        let command = match config.request {
            SessionRequest::Launch => "launch",
            SessionRequest::Attach => "attach",
        };
        let (seq, launch_rx) = shared.begin(command, config.arguments.clone())?;
        let mut launch_rx = Some(launch_rx);

        // Wait for `initialized`, but notice early if the launch request is rejected.
        let mut init_rx = init_rx;
        let initialized = tokio::select! {
            r = &mut init_rx => r.is_ok(),
            r = launch_rx.as_mut().expect("present") => {
                // The launch response arrived before `initialized`: fail fast on error,
                // otherwise keep waiting for the event.
                launch_rx = None;
                r.map_err(|_| DapError::Disconnected)??;
                tokio::time::timeout(REQUEST_TIMEOUT, init_rx).await.map(|r| r.is_ok()).unwrap_or(false)
            }
            _ = tokio::time::sleep(REQUEST_TIMEOUT) => false,
        };
        if !initialized {
            return Err(DapError::NoInitialized);
        }

        for (path, lines) in &config.breakpoints {
            if !lines.is_empty() {
                shared
                    .request(
                        "setBreakpoints",
                        json!({"source": {"path": path}, "breakpoints": lines.iter().map(|l| json!({"line": l})).collect::<Vec<_>>()}),
                    )
                    .await?;
            }
        }
        if supports_done {
            shared.request("configurationDone", Value::Null).await?;
        }
        if let Some(rx) = launch_rx {
            shared.wait(command, seq, rx, LAUNCH_TIMEOUT).await?;
        }
        Ok(supports_done)
    }

    pub fn state(&self) -> SessionState {
        lock(&self.shared.state).clone()
    }

    async fn typed<T: DeserializeOwned>(&self, command: &str, args: Value, key: &str) -> Result<Vec<T>, DapError> {
        let body = self.shared.request(command, args).await?;
        match body.get(key) {
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| DapError::Protocol(format!("bad {command} body: {e}"))),
            None => Ok(Vec::new()),
        }
    }

    /// Replace all breakpoints in `path` (1-based lines).
    pub async fn set_breakpoints(&self, path: &Path, lines: &[u32]) -> Result<Vec<Breakpoint>, DapError> {
        self.typed(
            "setBreakpoints",
            json!({"source": {"path": path}, "breakpoints": lines.iter().map(|l| json!({"line": l})).collect::<Vec<_>>()}),
            "breakpoints",
        )
        .await
    }

    async fn step(&self, command: &str, thread_id: i64) -> Result<(), DapError> {
        self.shared.request(command, json!({"threadId": thread_id})).await.map(drop)
    }

    pub async fn resume(&self, thread_id: i64) -> Result<(), DapError> {
        self.step("continue", thread_id).await
    }
    pub async fn step_over(&self, thread_id: i64) -> Result<(), DapError> {
        self.step("next", thread_id).await
    }
    pub async fn step_in(&self, thread_id: i64) -> Result<(), DapError> {
        self.step("stepIn", thread_id).await
    }
    pub async fn step_out(&self, thread_id: i64) -> Result<(), DapError> {
        self.step("stepOut", thread_id).await
    }
    pub async fn pause(&self, thread_id: i64) -> Result<(), DapError> {
        self.step("pause", thread_id).await
    }

    pub async fn threads(&self) -> Result<Vec<Thread>, DapError> {
        self.typed("threads", Value::Null, "threads").await
    }

    pub async fn stack_trace(&self, thread_id: i64) -> Result<Vec<StackFrame>, DapError> {
        self.typed("stackTrace", json!({"threadId": thread_id, "levels": 50}), "stackFrames").await
    }

    pub async fn scopes(&self, frame_id: i64) -> Result<Vec<Scope>, DapError> {
        self.typed("scopes", json!({"frameId": frame_id}), "scopes").await
    }

    pub async fn variables(&self, reference: i64) -> Result<Vec<Variable>, DapError> {
        self.typed("variables", json!({"variablesReference": reference}), "variables").await
    }

    pub fn supports_configuration_done(&self) -> bool {
        self.supports_configuration_done
    }

    /// End the session: `disconnect` (terminating a launched program), then close the adapter.
    pub async fn stop(&self) {
        if lock(&self.shared.state).is_active() {
            let _ = tokio::time::timeout(
                Duration::from_secs(5),
                self.shared.request("disconnect", json!({"terminateDebuggee": true})),
            )
            .await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        lock(&self.conn).kill();
        self.shared.fail_all_pending();
        self.shared.set_state(SessionState::Terminated);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    /// Scripted adapter mimicking debugpy: `launch` is answered only after `configurationDone`.
    fn fake_adapter(mut server: Connection, reject_launch: bool) {
        tokio::spawn(async move {
            let seq = AtomicI64::new(100);
            let send = |server: &Connection, v: Value| {
                let mut v = v;
                v["seq"] = json!(seq.fetch_add(1, Ordering::Relaxed));
                let _ = server.outgoing.send(serde_json::to_vec(&v).unwrap());
            };
            let respond = |server: &Connection, req: &Value, body: Value| {
                send(server, json!({"type":"response","request_seq":req["seq"],"success":true,"command":req["command"],"body":body}));
            };
            let mut launch_req: Option<Value> = None;
            while let Some(raw) = server.incoming.recv().await {
                let req: Value = serde_json::from_slice(&raw).unwrap();
                match req["command"].as_str().unwrap_or("") {
                    "initialize" => {
                        respond(&server, &req, json!({"supportsConfigurationDoneRequest": true}));
                        send(&server, json!({"type":"event","event":"initialized"}));
                        // A reverse request that must be answered, not ignored.
                        send(&server, json!({"type":"request","command":"runInTerminal","arguments":{}}));
                    }
                    "launch" => {
                        if reject_launch {
                            send(&server, json!({"type":"response","request_seq":req["seq"],"success":false,"command":"launch","message":"no such program"}));
                        } else {
                            launch_req = Some(req);
                        }
                    }
                    "setBreakpoints" => {
                        let lines = req["arguments"]["breakpoints"].as_array().unwrap().clone();
                        let bps: Vec<Value> = lines.iter().map(|b| json!({"verified": true, "line": b["line"]})).collect();
                        respond(&server, &req, json!({"breakpoints": bps}));
                    }
                    "configurationDone" => {
                        respond(&server, &req, Value::Null);
                        if let Some(l) = launch_req.take() {
                            respond(&server, &l, Value::Null);
                        }
                        send(&server, json!({"type":"event","event":"output","body":{"category":"stdout","output":"hello\n"}}));
                        send(&server, json!({"type":"event","event":"stopped","body":{"reason":"breakpoint","threadId":1}}));
                    }
                    "threads" => respond(&server, &req, json!({"threads":[{"id":1,"name":"main"}]})),
                    "stackTrace" => respond(&server, &req, json!({"stackFrames":[
                        {"id":7,"name":"main","source":{"name":"m.py","path":"/p/m.py"},"line":3,"column":1}]})),
                    "scopes" => respond(&server, &req, json!({"scopes":[{"name":"Locals","variablesReference":11}]})),
                    "variables" => respond(&server, &req, json!({"variables":[
                        {"name":"x","value":"1","type":"int","variablesReference":0},
                        {"name":"d","value":"{...}","variablesReference":12}]})),
                    "continue" => {
                        respond(&server, &req, json!({"allThreadsContinued": true}));
                        send(&server, json!({"type":"event","event":"continued","body":{"threadId":1}}));
                        send(&server, json!({"type":"event","event":"exited","body":{"exitCode":0}}));
                        send(&server, json!({"type":"event","event":"terminated"}));
                    }
                    "disconnect" => {
                        respond(&server, &req, Value::Null);
                        return;
                    }
                    _ => {}
                }
            }
        });
    }

    async fn start(reject: bool, bps: HashMap<PathBuf, Vec<u32>>) -> Result<(Arc<DapClient>, mpsc::UnboundedReceiver<DapEvent>), DapError> {
        let (c2s_w, c2s_r) = duplex(1 << 16);
        let (s2c_w, s2c_r) = duplex(1 << 16);
        fake_adapter(Connection::new(c2s_r, s2c_w), reject);
        let (tx, rx) = mpsc::unbounded_channel();
        let cfg = StartConfig { request: SessionRequest::Launch, adapter_id: "python".into(), arguments: json!({"program": "m.py"}), breakpoints: bps };
        DapClient::start(Connection::new(s2c_r, c2s_w), cfg, tx).await.map(|c| (c, rx))
    }

    async fn wait_for_state(rx: &mut mpsc::UnboundedReceiver<DapEvent>, want: impl Fn(&SessionState) -> bool) -> bool {
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            if matches!(&ev, DapEvent::State(s) if want(s)) {
                return true;
            }
        }
        false
    }

    #[tokio::test]
    async fn full_session_breakpoint_inspect_and_continue() {
        let bps = HashMap::from([(PathBuf::from("/p/m.py"), vec![3])]);
        let (client, mut events) = start(false, bps).await.unwrap();
        assert!(client.supports_configuration_done());
        assert!(wait_for_state(&mut events, SessionState::is_stopped).await, "stopped at breakpoint");

        let threads = client.threads().await.unwrap();
        assert_eq!(threads[0].name, "main");
        let frames = client.stack_trace(1).await.unwrap();
        assert_eq!((frames[0].line, frames[0].path()), (3, Some(Path::new("/p/m.py"))));
        let scopes = client.scopes(frames[0].id).await.unwrap();
        let vars = client.variables(scopes[0].variables_reference).await.unwrap();
        assert_eq!(vars.len(), 2);
        assert_eq!(vars[0].type_name.as_deref(), Some("int"));
        assert_eq!(vars[1].variables_reference, 12);

        let bp = client.set_breakpoints(Path::new("/p/m.py"), &[4, 9]).await.unwrap();
        assert_eq!(bp.iter().filter_map(|b| b.line).collect::<Vec<_>>(), vec![4, 9]);

        client.resume(1).await.unwrap();
        assert!(wait_for_state(&mut events, |s| *s == SessionState::Terminated).await);
        assert!(matches!(client.threads().await, Err(DapError::Disconnected)), "no requests after termination");
    }

    #[tokio::test]
    async fn captures_program_output() {
        let (_client, mut events) = start(false, HashMap::new()).await.unwrap();
        let mut got = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
            if ev == (DapEvent::Output { category: "stdout".into(), text: "hello\n".into() }) {
                got = true;
                break;
            }
        }
        assert!(got);
    }

    #[tokio::test]
    async fn rejected_launch_fails_the_start() {
        let err = start(true, HashMap::new()).await.err().expect("must fail");
        assert!(matches!(err, DapError::Rejected { ref message, .. } if message == "no such program"), "{err:?}");
    }

    #[tokio::test]
    async fn stop_disconnects_cleanly() {
        let (client, _events) = start(false, HashMap::new()).await.unwrap();
        client.stop().await;
        assert_eq!(client.state(), SessionState::Terminated);
    }
}
