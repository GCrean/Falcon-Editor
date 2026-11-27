//! A Model Context Protocol client: connects to an MCP server and lists and calls its tools. The coding
//! agent uses it to reach external tools. GUI-independent.
//!
//! Transports: a program speaking newline-delimited JSON-RPC on stdin / stdout, a TCP address, and HTTP
//! (both "Streamable HTTP", where every message is a POST answered with JSON or an event stream, and the
//! older "HTTP + SSE", where an event stream announces the URL to POST to and carries the answers).
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ide_transport::ProcessSpec;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use crate::SUPPORTED_VERSIONS;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const LIST_TIMEOUT: Duration = Duration::from_secs(30);
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const ENDPOINT_TIMEOUT: Duration = Duration::from_secs(15);

/// One tool a server offers.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    /// The JSON Schema of the arguments.
    pub input_schema: Value,
}

impl ToolInfo {
    /// The parameters in one line, e.g. `path: string (required), depth: integer`.
    pub fn params_summary(&self) -> String {
        let required: Vec<&str> = self.input_schema.get("required").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let Some(props) = self.input_schema.get("properties").and_then(Value::as_object) else { return String::new() };
        let mut parts: Vec<String> = props
            .iter()
            .map(|(name, spec)| {
                let ty = spec.get("type").and_then(Value::as_str).unwrap_or("any");
                let req = if required.contains(&name.as_str()) { " (required)" } else { "" };
                format!("{name}: {ty}{req}")
            })
            .collect();
        parts.sort();
        parts.join(", ")
    }
}

/// What a tool call produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallResult {
    pub text: String,
    pub is_error: bool,
}

type Waiter = oneshot::Sender<Result<Value, String>>;
type Pending = Arc<Mutex<HashMap<i64, Waiter>>>;

/// Routes what the server sends: answers to the waiting requests, and replies to the server's own requests.
#[derive(Clone)]
struct Dispatcher {
    pending: Pending,
    out: mpsc::UnboundedSender<String>,
}

impl Dispatcher {
    fn handle(&self, msg: Value) {
        // A batch is an array of messages.
        if let Value::Array(items) = msg {
            for m in items {
                self.handle(m);
            }
            return;
        }
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str);
        match (method, id) {
            // A request from the server (ping, roots, sampling...): answer that it is not supported, except ping.
            (Some(m), Some(id)) => {
                let reply = if m == "ping" {
                    json!({"jsonrpc": "2.0", "id": id, "result": {}})
                } else {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {m}")}})
                };
                let _ = self.out.send(reply.to_string());
            }
            (Some(_), None) => {} // notifications (logging, list changed...) are not needed
            (None, Some(id)) => {
                let Some(id) = id.as_i64() else { return };
                if let Some(waiter) = self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                    let outcome = match msg.get("error") {
                        Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("server error").to_string()),
                        None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = waiter.send(outcome);
                }
            }
            (None, None) => {}
        }
    }

    /// Fail the request `id` (if it still waits).
    fn fail(&self, id: i64, why: impl Into<String>) {
        if let Some(waiter) = self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
            let _ = waiter.send(Err(why.into()));
        }
    }

    fn fail_all(&self, why: &str) {
        let waiting: Vec<_> = self.pending.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
        for (_, w) in waiting {
            let _ = w.send(Err(why.to_string()));
        }
    }
}

pub struct McpClient {
    out: mpsc::UnboundedSender<String>,
    pending: Pending,
    next_id: AtomicI64,
    /// The protocol revision the server picked; HTTP requests carry it.
    protocol: Arc<Mutex<Option<String>>>,
    /// Ends the server process or the connection (when there is something to end).
    kill: Mutex<Option<oneshot::Sender<()>>>,
}

fn text_of_content(result: &Value) -> String {
    let Some(items) = result.get("content").and_then(Value::as_array) else {
        return result.get("structuredContent").map(|v| v.to_string()).unwrap_or_default();
    };
    let mut parts = Vec::new();
    for item in items {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => parts.push(item.get("text").and_then(Value::as_str).unwrap_or("").to_string()),
            Some("image") => parts.push("[image]".to_string()),
            Some("resource") => {
                let r = item.get("resource").cloned().unwrap_or(Value::Null);
                match r.get("text").and_then(Value::as_str) {
                    Some(t) => parts.push(t.to_string()),
                    None => parts.push(format!("[resource {}]", r.get("uri").and_then(Value::as_str).unwrap_or(""))),
                }
            }
            Some(other) => parts.push(format!("[{other}]")),
            None => {}
        }
    }
    parts.join("\n")
}

// ---- server-sent events ----

/// Incremental parser of a `text/event-stream`: feed it bytes, get complete events.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    event: String,
    data: Vec<String>,
}

impl SseParser {
    /// `(event name, data)` of every event completed by `chunk`; the name is `message` when none was given.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<(String, String)> {
        self.buf.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(nl) = self.buf.iter().position(|b| *b == b'\n') {
            let raw: Vec<u8> = self.buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    let name = if self.event.is_empty() { "message".to_string() } else { std::mem::take(&mut self.event) };
                    events.push((name, self.data.join("\n")));
                }
                self.event.clear();
                self.data.clear();
            } else if line.starts_with(':') {
                // a comment (keep-alive)
            } else {
                let (field, value) = line.split_once(':').unwrap_or((line, ""));
                let value = value.strip_prefix(' ').unwrap_or(value);
                match field {
                    "event" => self.event = value.to_string(),
                    "data" => self.data.push(value.to_string()),
                    _ => {}
                }
            }
        }
        events
    }
}

// ---- HTTP ----

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).build().map_err(|e| format!("could not create an HTTP client: {e}"))
}

fn with_headers(mut req: reqwest::RequestBuilder, headers: &BTreeMap<String, String>) -> reqwest::RequestBuilder {
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    req
}

fn http_failure(status: reqwest::StatusCode, body: &str) -> String {
    // A web page (an HTML error page) says nothing useful about an MCP server.
    let shown: String = if body.trim_start().starts_with('<') { String::new() } else { body.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect() };
    let hint = match status.as_u16() {
        401 | 403 => " (the server wants credentials: add an Authorization header)",
        _ => "",
    };
    if shown.is_empty() {
        format!("HTTP {}{hint}", status.as_u16())
    } else {
        format!("HTTP {}{hint}: {shown}", status.as_u16())
    }
}

/// Whether the id of an outgoing message is that of a request (not a notification or a reply).
fn request_id(body: &str) -> Option<i64> {
    let v: Value = serde_json::from_str(body).ok()?;
    v.get("method")?;
    v.get("id")?.as_i64()
}

/// One message of the Streamable HTTP transport: POST it; the answer is JSON or an event stream.
async fn post_streamable(client: reqwest::Client, url: String, headers: BTreeMap<String, String>, session: Arc<Mutex<Option<String>>>, protocol: Arc<Mutex<Option<String>>>, d: Dispatcher, body: String) {
    let id = request_id(&body);
    let mut req = client
        .post(&url)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .body(body);
    req = with_headers(req, &headers);
    if let Some(s) = session.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        req = req.header("Mcp-Session-Id", s);
    }
    if let Some(v) = protocol.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        req = req.header("MCP-Protocol-Version", v);
    }
    let fail = |why: String| {
        if let Some(id) = id {
            d.fail(id, why);
        }
    };
    let mut resp = match req.send().await {
        Ok(r) => r,
        Err(e) => return fail(format!("cannot reach the server: {e}")),
    };
    if let Some(s) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
        *session.lock().unwrap_or_else(|e| e.into_inner()) = Some(s.to_string());
    }
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return fail(http_failure(status, &body));
    }
    let content_type = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    if content_type.starts_with("text/event-stream") {
        let mut parser = SseParser::default();
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    for (_, data) in parser.feed(&chunk) {
                        if let Ok(v) = serde_json::from_str::<Value>(&data) {
                            d.handle(v);
                        }
                    }
                }
                Ok(None) => break,
                Err(e) => return fail(format!("the event stream broke: {e}")),
            }
        }
    } else if let Ok(text) = resp.text().await {
        // 202 Accepted (notifications and replies) has no body.
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            d.handle(v);
        }
    }
    // Whatever is still waiting for this request got no answer.
    fail("the server answered without a result".to_string());
}

/// Everything after the first event of the legacy "HTTP + SSE" transport: the stream carries the answers,
/// the messages go out by POST to the URL the `endpoint` event announced.
async fn run_sse_reader(mut resp: reqwest::Response, base: reqwest::Url, d: Dispatcher, endpoint_tx: oneshot::Sender<Result<String, String>>) {
    let mut endpoint_tx = Some(endpoint_tx);
    let mut parser = SseParser::default();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                for (event, data) in parser.feed(&chunk) {
                    if event == "endpoint" {
                        if let Some(tx) = endpoint_tx.take() {
                            let _ = tx.send(base.join(data.trim()).map(|u| u.to_string()).map_err(|e| format!("bad endpoint '{data}': {e}")));
                        }
                    } else if let Ok(v) = serde_json::from_str::<Value>(&data) {
                        d.handle(v);
                    }
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    if let Some(tx) = endpoint_tx.take() {
        let _ = tx.send(Err("the event stream ended before it announced an endpoint".into()));
    }
    d.fail_all("the MCP server closed the connection");
}

impl McpClient {
    fn build(kill: Option<oneshot::Sender<()>>) -> (Arc<McpClient>, mpsc::UnboundedReceiver<String>, Dispatcher) {
        let (out, out_rx) = mpsc::unbounded_channel::<String>();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let client = Arc::new(McpClient { out: out.clone(), pending: pending.clone(), next_id: AtomicI64::new(1), protocol: Arc::new(Mutex::new(None)), kill: Mutex::new(kill) });
        (client, out_rx, Dispatcher { pending, out })
    }

    /// Start `spec` and talk to it over stdin / stdout.
    pub async fn connect_stdio(spec: &ProcessSpec) -> Result<Arc<McpClient>, String> {
        let (mut cmd, command) = ide_transport::build_command(spec).map_err(|e| e.to_string())?;
        let mut child = cmd.spawn().map_err(|e| format!("cannot start '{command}': {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        if let Some(stderr) = child.stderr.take() {
            // Servers log to stderr; draining it keeps them from blocking on a full pipe.
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!("mcp server: {line}");
                }
            });
        }
        let (kill_tx, kill_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            tokio::select! {
                _ = kill_rx => { let _ = child.kill().await; }
                _ = child.wait() => {}
            }
        });
        let client = Self::from_io(stdout, stdin, Some(kill_tx));
        client.handshake().await.map_err(|e| {
            client.shutdown();
            e
        })?;
        Ok(client)
    }

    /// Connect to a server listening on `host:port`.
    pub async fn connect_tcp(address: &str) -> Result<Arc<McpClient>, String> {
        let stream = tokio::time::timeout(Duration::from_secs(10), tokio::net::TcpStream::connect(address))
            .await
            .map_err(|_| format!("connecting to {address} timed out"))?
            .map_err(|e| format!("cannot connect to {address}: {e}"))?;
        let (r, w) = stream.into_split();
        let client = Self::from_io(r, w, None);
        client.handshake().await?;
        Ok(client)
    }

    /// Connect to an MCP server over HTTP. Streamable HTTP is tried first; a server that answers the first
    /// POST with a client error (404, 405...) is then tried as an older HTTP + SSE server. `headers` are sent
    /// with every request (e.g. `Authorization: Bearer ...`).
    pub async fn connect_http(url: &str, headers: &BTreeMap<String, String>) -> Result<Arc<McpClient>, String> {
        match Self::connect_streamable(url, headers).await {
            Ok(c) => Ok(c),
            Err(first) if first.starts_with("HTTP 4") && !first.starts_with("HTTP 401") && !first.starts_with("HTTP 403") => {
                Self::connect_sse(url, headers).await.map_err(|second| format!("{first}; as an SSE server: {second}"))
            }
            Err(e) => Err(e),
        }
    }

    /// Connect over the Streamable HTTP transport.
    pub async fn connect_streamable(url: &str, headers: &BTreeMap<String, String>) -> Result<Arc<McpClient>, String> {
        let client_http = http_client()?;
        let (client, mut out_rx, d) = Self::build(None);
        let session: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let (url, headers, protocol) = (url.to_string(), headers.clone(), client.protocol.clone());
        let task = tokio::spawn(async move {
            while let Some(body) = out_rx.recv().await {
                tokio::spawn(post_streamable(client_http.clone(), url.clone(), headers.clone(), session.clone(), protocol.clone(), d.clone(), body));
            }
        });
        let (kill_tx, kill_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = kill_rx.await;
            task.abort();
        });
        *client.kill.lock().unwrap_or_else(|e| e.into_inner()) = Some(kill_tx);
        client.handshake().await.map_err(|e| {
            client.shutdown();
            e
        })?;
        Ok(client)
    }

    /// Connect over the older HTTP + SSE transport.
    pub async fn connect_sse(url: &str, headers: &BTreeMap<String, String>) -> Result<Arc<McpClient>, String> {
        let client_http = http_client()?;
        let base = reqwest::Url::parse(url).map_err(|e| format!("bad URL '{url}': {e}"))?;
        let resp = with_headers(client_http.get(url).header("Accept", "text/event-stream"), headers)
            .send()
            .await
            .map_err(|e| format!("cannot reach the server: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            return Err(http_failure(status, &resp.text().await.unwrap_or_default()));
        }
        let (client, mut out_rx, d) = Self::build(None);
        let (endpoint_tx, endpoint_rx) = oneshot::channel();
        let reader = tokio::spawn(run_sse_reader(resp, base, d, endpoint_tx));
        let endpoint = match tokio::time::timeout(ENDPOINT_TIMEOUT, endpoint_rx).await {
            Ok(Ok(Ok(e))) => e,
            Ok(Ok(Err(e))) => {
                reader.abort();
                return Err(e);
            }
            _ => {
                reader.abort();
                return Err("the server did not announce an endpoint (is it an MCP server?)".into());
            }
        };
        let headers = headers.clone();
        let writer = tokio::spawn(async move {
            while let Some(body) = out_rx.recv().await {
                let req = with_headers(client_http.post(&endpoint).header("Content-Type", "application/json").body(body), &headers);
                let _ = req.send().await;
            }
        });
        let (kill_tx, kill_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = kill_rx.await;
            reader.abort();
            writer.abort();
        });
        *client.kill.lock().unwrap_or_else(|e| e.into_inner()) = Some(kill_tx);
        client.handshake().await.map_err(|e| {
            client.shutdown();
            e
        })?;
        Ok(client)
    }

    /// A client over any pair of streams carrying newline-delimited JSON-RPC.
    pub fn from_io<R, W>(reader: R, mut writer: W, kill: Option<oneshot::Sender<()>>) -> Arc<McpClient>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (client, mut out_rx, d) = Self::build(kill);
        tokio::spawn(async move {
            while let Some(line) = out_rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() || writer.write_all(b"\n").await.is_err() || writer.flush().await.is_err() {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(msg) = serde_json::from_str::<Value>(&line) {
                    d.handle(msg);
                }
            }
            // The server is gone: fail everything still waiting.
            d.fail_all("the MCP server closed the connection");
        });
        client
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if self.out.send(msg.to_string()).is_err() {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err("the MCP server closed the connection".into());
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("the MCP server closed the connection".into()),
            Err(_) => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(format!("'{method}' timed out"))
            }
        }
    }

    fn notify(&self, method: &str) {
        let _ = self.out.send(json!({"jsonrpc": "2.0", "method": method}).to_string());
    }

    async fn handshake(&self) -> Result<(), String> {
        let params = json!({
            "protocolVersion": SUPPORTED_VERSIONS[0],
            "capabilities": {},
            "clientInfo": {"name": "falcon-editor", "version": env!("CARGO_PKG_VERSION")},
        });
        let result = self.request("initialize", params, HANDSHAKE_TIMEOUT).await?;
        let version = result.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
        if !SUPPORTED_VERSIONS.contains(&version) {
            return Err(format!("the server speaks protocol version '{version}', which this client does not"));
        }
        *self.protocol.lock().unwrap_or_else(|e| e.into_inner()) = Some(version.to_string());
        self.notify("notifications/initialized");
        Ok(())
    }

    /// All tools of the server.
    pub async fn list_tools(&self) -> Result<Vec<ToolInfo>, String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let result = self.request("tools/list", params, LIST_TIMEOUT).await?;
            for t in result.get("tools").and_then(Value::as_array).cloned().unwrap_or_default() {
                let Some(name) = t.get("name").and_then(Value::as_str) else { continue };
                tools.push(ToolInfo {
                    name: name.to_string(),
                    description: t.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
                    input_schema: t.get("inputSchema").cloned().unwrap_or(Value::Null),
                });
            }
            cursor = result.get("nextCursor").and_then(Value::as_str).map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    /// Call a tool. `Err` is a protocol failure; a tool that ran and failed is `Ok` with `is_error`.
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<CallResult, String> {
        let result = self.request("tools/call", json!({"name": name, "arguments": arguments}), CALL_TIMEOUT).await?;
        Ok(CallResult { text: text_of_content(&result), is_error: result.get("isError").and_then(Value::as_bool).unwrap_or(false) })
    }

    /// Stop the server process or close the connection (if this client has one to close).
    pub fn shutdown(&self) {
        if let Some(k) = self.kill.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = k.send(());
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    /// A scripted server on the other end of in-memory pipes.
    async fn fake_server(server_io: tokio::io::DuplexStream) {
        let (r, mut w) = tokio::io::split(server_io);
        let mut lines = BufReader::new(r).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&line).unwrap();
            let (Some(id), Some(method)) = (msg.get("id").cloned(), msg.get("method").and_then(Value::as_str)) else { continue };
            let result = match method {
                "initialize" => json!({"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "1"}}),
                "tools/list" => json!({"tools": [{"name": "add", "description": "Add numbers", "inputSchema": {"type": "object", "properties": {"a": {"type": "number"}, "b": {"type": "number"}}, "required": ["a"]}}]}),
                "tools/call" => {
                    let args = &msg["params"]["arguments"];
                    if msg["params"]["name"] == "add" {
                        let sum = args["a"].as_f64().unwrap_or(0.0) + args["b"].as_f64().unwrap_or(0.0);
                        json!({"content": [{"type": "text", "text": format!("sum={sum}")}]})
                    } else {
                        json!({"isError": true, "content": [{"type": "text", "text": "unknown tool"}]})
                    }
                }
                _ => {
                    let e = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "nope"}});
                    w.write_all(format!("{e}\n").as_bytes()).await.unwrap();
                    continue;
                }
            };
            let r = json!({"jsonrpc": "2.0", "id": id, "result": result});
            w.write_all(format!("{r}\n").as_bytes()).await.unwrap();
        }
    }

    #[tokio::test]
    async fn handshake_lists_and_calls_tools() {
        let (client_io, server_io) = duplex(8192);
        tokio::spawn(fake_server(server_io));
        let (r, w) = tokio::io::split(client_io);
        let client = McpClient::from_io(r, w, None);
        client.handshake().await.unwrap();

        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "add");
        assert_eq!(tools[0].params_summary(), "a: number (required), b: number");

        let ok = client.call_tool("add", json!({"a": 2, "b": 3})).await.unwrap();
        assert_eq!(ok, CallResult { text: "sum=5".into(), is_error: false });
        let bad = client.call_tool("missing", json!({})).await.unwrap();
        assert!(bad.is_error && bad.text == "unknown tool");
        assert!(client.request("nothing/here", json!({}), Duration::from_secs(5)).await.is_err());
    }

    #[tokio::test]
    async fn a_closed_connection_fails_requests() {
        let (client_io, server_io) = duplex(1024);
        drop(server_io);
        let (r, w) = tokio::io::split(client_io);
        let client = McpClient::from_io(r, w, None);
        assert!(client.handshake().await.is_err());
    }

    #[test]
    fn content_blocks_become_text() {
        let r = json!({"content": [{"type": "text", "text": "a"}, {"type": "image", "data": "x", "mimeType": "image/png"}, {"type": "resource", "resource": {"uri": "file:///x", "text": "body"}}]});
        assert_eq!(text_of_content(&r), "a\n[image]\nbody");
    }

    #[test]
    fn event_streams_are_parsed_across_chunks() {
        let mut p = SseParser::default();
        assert!(p.feed(b"event: endpoint\r\ndata: /messages?s=1\r\n").is_empty());
        let a = p.feed(b"\r\n: keep-alive\nda");
        assert_eq!(a, vec![("endpoint".to_string(), "/messages?s=1".to_string())]);
        let b = p.feed(b"ta: {\"a\":1}\ndata: more\n\nevent: x\n\n");
        assert_eq!(b, vec![("message".to_string(), "{\"a\":1}\nmore".to_string())]);
        // Multi-byte characters split between chunks survive.
        let bytes = "data: h\u{e9}llo\n\n".as_bytes();
        let mut p = SseParser::default();
        assert!(p.feed(&bytes[..9]).is_empty());
        assert_eq!(p.feed(&bytes[9..]), vec![("message".to_string(), "h\u{e9}llo".to_string())]);
    }

    #[test]
    fn requests_are_told_from_notifications_and_replies() {
        assert_eq!(request_id(r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#), Some(3));
        assert_eq!(request_id(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#), None);
        assert_eq!(request_id(r#"{"jsonrpc":"2.0","id":3,"result":{}}"#), None);
    }
}

#[cfg(test)]
mod failure_text_tests {
    use super::*;

    #[test]
    fn http_failures_are_short_and_never_dump_a_web_page() {
        let s = reqwest::StatusCode::METHOD_NOT_ALLOWED;
        assert_eq!(http_failure(s, "<!doctype html><html>..."), "HTTP 405");
        assert_eq!(http_failure(s, "  not\nallowed  "), "HTTP 405: not allowed");
        assert!(http_failure(reqwest::StatusCode::UNAUTHORIZED, "").contains("Authorization"));
    }
}
