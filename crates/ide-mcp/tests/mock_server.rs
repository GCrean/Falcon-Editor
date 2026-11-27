//! Drives `mock-server/mcp_mock_server.py` with the MCP client, over stdio and TCP. Skipped (passes) when
//! Python is missing.
use std::path::PathBuf;
use std::time::Duration;

use ide_mcp::McpClient;
use ide_transport::ProcessSpec;
use serde_json::json;

fn python() -> Option<&'static str> {
    ["python", "python3"].into_iter().find(|p| std::process::Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()))
}

fn script() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mock-server/mcp_mock_server.py").to_string_lossy().into_owned()
}

async fn exercise(client: &McpClient) {
    let tools = client.list_tools().await.unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["echo", "add", "shout", "fail"]);
    assert_eq!(tools[1].params_summary(), "a: number (required), b: number (required)");
    assert_eq!(client.call_tool("add", json!({"a": 2, "b": 40})).await.unwrap().text, "sum=42");
    assert_eq!(client.call_tool("shout", json!({"text": "hi"})).await.unwrap().text, "HI");
    let failed = client.call_tool("fail", json!({})).await.unwrap();
    assert!(failed.is_error && failed.text.contains("always fails"));
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_mcp_over_stdio() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let spec = ProcessSpec { command: py.into(), args: vec![script()], ..Default::default() };
    let client = McpClient::connect_stdio(&spec).await.expect("connect");
    exercise(&client).await;
    client.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_mcp_over_tcp() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut child = std::process::Command::new(py).arg(script()).args(["--tcp", &port.to_string()]).spawn().unwrap();
    let addr = format!("127.0.0.1:{port}");
    let mut client = None;
    for _ in 0..50 {
        if let Ok(c) = McpClient::connect_tcp(&addr).await {
            client = Some(c);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let client = client.expect("connect over TCP");
    exercise(&client).await;
    client.shutdown();
    let _ = child.kill();
}

/// Start the mock server over HTTP in `mode` and return it with its base address.
fn start_http(py: &str, mode: &str, token: Option<&str>) -> (std::process::Child, String) {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut cmd = std::process::Command::new(py);
    cmd.arg(script()).args(["--http", &port.to_string(), "--mode", mode]);
    if let Some(t) = token {
        cmd.args(["--token", t]);
    }
    (cmd.spawn().unwrap(), format!("http://127.0.0.1:{port}"))
}

async fn wait_for_port(base: &str) {
    let addr = base.trim_start_matches("http://");
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the mock server did not start");
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_mcp_over_streamable_http() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    for mode in ["streamable-json", "streamable-sse"] {
        let (mut child, base) = start_http(py, mode, None);
        wait_for_port(&base).await;
        let client = McpClient::connect_http(&format!("{base}/mcp"), &Default::default()).await.unwrap_or_else(|e| panic!("{mode}: {e}"));
        exercise(&client).await;
        client.shutdown();
        let _ = child.kill();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_mcp_over_http_and_sse() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let (mut child, base) = start_http(py, "legacy", None);
    wait_for_port(&base).await;
    // The URL of an old server: Streamable HTTP fails with a 4xx, so the client falls back to HTTP + SSE.
    let client = McpClient::connect_http(&format!("{base}/sse"), &Default::default()).await.expect("fall back to SSE");
    exercise(&client).await;
    client.shutdown();
    let _ = child.kill();
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_mcp_http_needs_the_configured_headers() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let (mut child, base) = start_http(py, "streamable-json", Some("s3cret"));
    wait_for_port(&base).await;
    let url = format!("{base}/mcp");
    let denied = McpClient::connect_http(&url, &Default::default()).await.err().expect("no token, no access");
    assert!(denied.starts_with("HTTP 401") && denied.contains("Authorization"), "{denied}");
    let headers = std::collections::BTreeMap::from([("Authorization".to_string(), "Bearer s3cret".to_string())]);
    let client = McpClient::connect_http(&url, &headers).await.expect("with the token");
    exercise(&client).await;
    client.shutdown();
    let _ = child.kill();
}
