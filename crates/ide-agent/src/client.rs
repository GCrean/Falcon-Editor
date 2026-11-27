use std::time::Duration;

use serde_json::{json, Value};
use tokio::runtime::Handle;
use tokio::sync::mpsc::UnboundedSender;

use crate::stream::{parse_ollama_line, parse_sse_line, LineBuffer, Piece};
use crate::types::{AgentError, ApiKind, ChatEvent, ChatRequest, Endpoint};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Large models can take a long time to load before the first token.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

/// Handle to an in-flight chat; cancelling stops the request and its connection.
pub struct ChatHandle {
    abort: tokio::task::AbortHandle,
}

impl ChatHandle {
    pub fn cancel(&self) {
        self.abort.abort();
    }
}

/// Stream a chat completion. Events arrive on `tx`; the stream always ends with `Done` or `Error`
/// unless cancelled (then the channel simply closes).
pub fn spawn_chat(rt: &Handle, req: ChatRequest, tx: UnboundedSender<ChatEvent>) -> ChatHandle {
    let join = rt.spawn(async move {
        let end = match run_chat(&req, &tx).await {
            Ok(()) => ChatEvent::Done,
            Err(e) => ChatEvent::Error(e),
        };
        let _ = tx.send(end);
    });
    ChatHandle { abort: join.abort_handle() }
}

fn http_client(timeout: Option<Duration>) -> Result<reqwest::Client, AgentError> {
    let mut b = reqwest::Client::builder().connect_timeout(CONNECT_TIMEOUT);
    if let Some(t) = timeout {
        b = b.timeout(t);
    }
    b.build().map_err(|e| AgentError::Protocol(format!("could not create HTTP client: {e}")))
}

fn map_send_error(e: reqwest::Error, endpoint: &Endpoint) -> AgentError {
    if e.is_timeout() {
        AgentError::Timeout { url: endpoint.base_url.clone() }
    } else if e.is_connect() || e.is_request() {
        AgentError::Offline { url: endpoint.base_url.clone() }
    } else {
        AgentError::Protocol(e.to_string())
    }
}

fn request_body(req: &ChatRequest) -> Value {
    // Round via text so 0.2f32 is sent as 0.2, not 0.20000000298...
    let temperature: f64 = format!("{:.2}", req.temperature).parse().unwrap_or(0.2);
    match req.endpoint.kind {
        ApiKind::Ollama => json!({
            "model": req.model,
            "messages": req.messages,
            "stream": true,
            "options": {"temperature": temperature, "num_ctx": req.context_window},
        }),
        ApiKind::OpenAi => json!({
            "model": req.model,
            "messages": req.messages,
            "stream": true,
            "temperature": temperature,
        }),
    }
}

async fn error_for_status(resp: reqwest::Response, model: &str) -> AgentError {
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    let shown: String = body.chars().take(300).collect();
    if status.as_u16() == 404 && body.to_ascii_lowercase().contains("model") {
        AgentError::ModelNotFound { model: model.to_string() }
    } else {
        AgentError::Http { status: status.as_u16(), body: shown }
    }
}

async fn run_chat(req: &ChatRequest, tx: &UnboundedSender<ChatEvent>) -> Result<(), AgentError> {
    let client = http_client(None)?;
    let mut builder = client.post(req.endpoint.url("chat")).json(&request_body(req));
    if let Some(key) = &req.endpoint.api_key {
        builder = builder.bearer_auth(key);
    }
    let mut resp = builder.send().await.map_err(|e| map_send_error(e, &req.endpoint))?;
    if !resp.status().is_success() {
        return Err(error_for_status(resp, &req.model).await);
    }

    let mut lines = LineBuffer::default();
    let mut got_text = false;
    let parse = |line: &str| match req.endpoint.kind {
        ApiKind::Ollama => parse_ollama_line(line),
        ApiKind::OpenAi => parse_sse_line(line),
    };
    loop {
        let chunk = match tokio::time::timeout(IDLE_TIMEOUT, resp.chunk()).await {
            Err(_) => return Err(AgentError::Timeout { url: req.endpoint.base_url.clone() }),
            Ok(Err(e)) => return Err(AgentError::Interrupted(e.to_string())),
            Ok(Ok(c)) => c,
        };
        let ended = chunk.is_none();
        let complete: Vec<String> = match chunk {
            Some(bytes) => lines.feed(&bytes),
            None => lines.finish().into_iter().collect(),
        };
        for line in complete {
            match parse(&line)? {
                Piece::Text(t) => {
                    got_text = true;
                    if tx.send(ChatEvent::Delta(t)).is_err() {
                        return Ok(());
                    }
                }
                Piece::Thinking => {
                    let _ = tx.send(ChatEvent::Thinking);
                }
                Piece::Done => return Ok(()),
                Piece::Skip => {}
            }
        }
        if ended {
            break;
        }
    }
    if got_text {
        Ok(())
    } else {
        Err(AgentError::Protocol("the server closed the connection without sending a response".into()))
    }
}

/// Models the server offers (Ollama `/api/tags` or OpenAI `/v1/models`), sorted by name.
pub async fn list_models(endpoint: &Endpoint) -> Result<Vec<String>, AgentError> {
    let client = http_client(Some(PROBE_TIMEOUT))?;
    let mut builder = client.get(endpoint.url("models"));
    if let Some(key) = &endpoint.api_key {
        builder = builder.bearer_auth(key);
    }
    let resp = builder.send().await.map_err(|e| map_send_error(e, endpoint))?;
    if !resp.status().is_success() {
        return Err(error_for_status(resp, "").await);
    }
    let v: Value = resp.json().await.map_err(|e| AgentError::Protocol(format!("bad model list: {e}")))?;
    let (list, key) = match endpoint.kind {
        ApiKind::Ollama => (v.get("models"), "name"),
        ApiKind::OpenAi => (v.get("data"), "id"),
    };
    let mut names: Vec<String> = list
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|m| m.get(key).and_then(Value::as_str).map(str::to_string)).collect())
        .unwrap_or_default();
    names.sort();
    Ok(names)
}

/// Quick reachability probe used by the status indicator.
pub async fn check_server(endpoint: &Endpoint) -> Result<usize, AgentError> {
    list_models(endpoint).await.map(|m| m.len())
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
