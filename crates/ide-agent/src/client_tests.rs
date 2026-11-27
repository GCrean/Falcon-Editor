use super::*;
use crate::types::{Message, Role};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

type Captured = (String, Vec<u8>);

/// One-shot HTTP server: captures the request, then lets `respond` write the reply.
async fn serve<F, Fut>(respond: F) -> (String, oneshot::Receiver<Captured>)
where
    F: FnOnce(TcpStream) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    let (cap_tx, cap_rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let head_end = loop {
            let n = sock.read(&mut tmp).await.unwrap();
            buf.extend_from_slice(&tmp[..n]);
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let len: usize = head
            .lines()
            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap()))
            .unwrap_or(0);
        while buf.len() < head_end + len {
            let n = sock.read(&mut tmp).await.unwrap();
            buf.extend_from_slice(&tmp[..n]);
        }
        let _ = cap_tx.send((head, buf[head_end..head_end + len].to_vec()));
        respond(sock).await;
    });
    (addr, cap_rx)
}

async fn write_chunk(sock: &mut TcpStream, data: &[u8]) {
    sock.write_all(format!("{:x}\r\n", data.len()).as_bytes()).await.unwrap();
    sock.write_all(data).await.unwrap();
    sock.write_all(b"\r\n").await.unwrap();
    sock.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
}

const STREAM_HEAD: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\n\r\n";

fn json_response(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn request(base: &str, kind: ApiKind, key: &str) -> ChatRequest {
    ChatRequest {
        endpoint: Endpoint::new(base, kind, key),
        model: "qwen3-coder:30b".into(),
        messages: vec![Message::new(Role::System, "sys"), Message::new(Role::User, "hi")],
        temperature: 0.3,
        context_window: 8192,
    }
}

async fn collect(mut rx: mpsc::UnboundedReceiver<ChatEvent>) -> Vec<ChatEvent> {
    let mut out = Vec::new();
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
        out.push(ev);
    }
    out
}

fn text_of(events: &[ChatEvent]) -> String {
    events
        .iter()
        .filter_map(|e| if let ChatEvent::Delta(t) = e { Some(t.as_str()) } else { None })
        .collect()
}

#[tokio::test]
async fn ollama_streams_deltas_across_split_utf8() {
    let (base, captured) = serve(|mut sock| async move {
        sock.write_all(STREAM_HEAD).await.unwrap();
        let l1 = "{\"message\":{\"role\":\"assistant\",\"content\":\"Hello w\u{f6}rld\"},\"done\":false}\n";
        // Split inside the two-byte 'o with umlaut' so a naive decoder would corrupt it.
        let split = l1.as_bytes().iter().position(|b| *b == 0xc3).unwrap() + 1;
        write_chunk(&mut sock, &l1.as_bytes()[..split]).await;
        write_chunk(&mut sock, &l1.as_bytes()[split..]).await;
        write_chunk(&mut sock, b"{\"message\":{\"content\":\"!\"},\"done\":false}\n{\"done\":true}\n").await;
        sock.write_all(b"0\r\n\r\n").await.unwrap();
    })
    .await;
    let (tx, rx) = mpsc::unbounded_channel();
    let _h = spawn_chat(&Handle::current(), request(&base, ApiKind::Ollama, ""), tx);
    let events = collect(rx).await;
    assert_eq!(text_of(&events), "Hello w\u{f6}rld!");
    assert_eq!(events.last(), Some(&ChatEvent::Done));

    let (head, body) = captured.await.unwrap();
    assert!(head.starts_with("POST /api/chat "), "{head}");
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["model"], "qwen3-coder:30b");
    assert_eq!(body["stream"], true);
    assert_eq!(body["options"]["num_ctx"], 8192);
    assert_eq!(body["options"]["temperature"], 0.3, "no f32 noise in the JSON");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][1]["content"], "hi");
}

#[tokio::test]
async fn openai_sse_with_bearer_key() {
    let (base, captured) = serve(|mut sock| async move {
        sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n")
            .await
            .unwrap();
        write_chunk(
            &mut sock,
            b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"fn \"}}]}\n\n",
        )
        .await;
        write_chunk(
            &mut sock,
            b"data: {\"choices\":[{\"delta\":{\"content\":\"main\"}}]}\n\ndata: [DONE]\n\n",
        )
        .await;
        sock.write_all(b"0\r\n\r\n").await.unwrap();
    })
    .await;
    let (tx, rx) = mpsc::unbounded_channel();
    let _h = spawn_chat(&Handle::current(), request(&base, ApiKind::OpenAi, "sk-test"), tx);
    let events = collect(rx).await;
    assert_eq!(text_of(&events), "fn main");
    assert_eq!(events.last(), Some(&ChatEvent::Done));
    let (head, body) = captured.await.unwrap();
    assert!(head.starts_with("POST /v1/chat/completions "), "{head}");
    assert!(head.to_ascii_lowercase().contains("authorization: bearer sk-test"), "{head}");
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert!(body.get("options").is_none() && body["temperature"].as_f64().is_some());
}

#[tokio::test]
async fn offline_server_gives_a_friendly_error() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let base = format!("http://127.0.0.1:{port}");
    let (tx, rx) = mpsc::unbounded_channel();
    let _h = spawn_chat(&Handle::current(), request(&base, ApiKind::Ollama, ""), tx);
    let events = collect(rx).await;
    assert_eq!(events, vec![ChatEvent::Error(AgentError::Offline { url: base.clone() })]);
    let msg = AgentError::Offline { url: base.clone() }.to_string();
    assert!(msg.contains(&base) && msg.contains("ollama serve"), "{msg}");
    assert!(list_models(&Endpoint::new(&base, ApiKind::Ollama, "")).await.is_err());
}

#[tokio::test]
async fn unknown_model_is_reported_as_such() {
    let (base, _c) = serve(|mut sock| async move {
        let resp = json_response("404 Not Found", r#"{"error":"model 'qwen3-coder:30b' not found"}"#);
        sock.write_all(resp.as_bytes()).await.unwrap();
    })
    .await;
    let (tx, rx) = mpsc::unbounded_channel();
    let _h = spawn_chat(&Handle::current(), request(&base, ApiKind::Ollama, ""), tx);
    let events = collect(rx).await;
    assert_eq!(events, vec![ChatEvent::Error(AgentError::ModelNotFound { model: "qwen3-coder:30b".into() })]);
}

#[tokio::test]
async fn other_http_errors_and_mid_stream_errors() {
    let (base, _c) = serve(|mut sock| async move {
        let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nboom";
        sock.write_all(resp.as_bytes()).await.unwrap();
    })
    .await;
    let (tx, rx) = mpsc::unbounded_channel();
    let _h = spawn_chat(&Handle::current(), request(&base, ApiKind::Ollama, ""), tx);
    assert_eq!(collect(rx).await, vec![ChatEvent::Error(AgentError::Http { status: 500, body: "boom".into() })]);

    let (base, _c) = serve(|mut sock| async move {
        sock.write_all(STREAM_HEAD).await.unwrap();
        write_chunk(
            &mut sock,
            b"{\"message\":{\"content\":\"partial\"},\"done\":false}\n{\"error\":\"out of memory\"}\n",
        )
        .await;
        sock.write_all(b"0\r\n\r\n").await.unwrap();
    })
    .await;
    let (tx, rx) = mpsc::unbounded_channel();
    let _h = spawn_chat(&Handle::current(), request(&base, ApiKind::Ollama, ""), tx);
    let events = collect(rx).await;
    assert_eq!(text_of(&events), "partial", "partial output is delivered before the error");
    assert_eq!(events.last(), Some(&ChatEvent::Error(AgentError::Interrupted("out of memory".into()))));
}

#[tokio::test]
async fn cancel_stops_the_stream() {
    let (base, _c) = serve(|mut sock| async move {
        sock.write_all(STREAM_HEAD).await.unwrap();
        write_chunk(&mut sock, b"{\"message\":{\"content\":\"one\"},\"done\":false}\n").await;
        tokio::time::sleep(Duration::from_secs(30)).await; // stalls
    })
    .await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let handle = spawn_chat(&Handle::current(), request(&base, ApiKind::Ollama, ""), tx);
    assert_eq!(rx.recv().await, Some(ChatEvent::Delta("one".into())));
    handle.cancel();
    let end = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("channel closes after cancel");
    assert_eq!(end, None, "no Done/Error after a cancel");
}

#[tokio::test]
async fn lists_models_for_both_api_styles() {
    let (base, _c) = serve(|mut sock| async move {
        let resp = json_response("200 OK", r#"{"models":[{"name":"qwen3-coder:30b"},{"name":"llama3:8b"}]}"#);
        sock.write_all(resp.as_bytes()).await.unwrap();
    })
    .await;
    let models = list_models(&Endpoint::new(&base, ApiKind::Ollama, "")).await.unwrap();
    assert_eq!(models, ["llama3:8b", "qwen3-coder:30b"]);

    let (base, captured) = serve(|mut sock| async move {
        let resp = json_response("200 OK", r#"{"data":[{"id":"local-model"}]}"#);
        sock.write_all(resp.as_bytes()).await.unwrap();
    })
    .await;
    assert_eq!(check_server(&Endpoint::new(&base, ApiKind::OpenAi, "")).await.unwrap(), 1);
    assert!(captured.await.unwrap().0.starts_with("GET /v1/models "));
}
