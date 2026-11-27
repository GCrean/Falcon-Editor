//! Drives a real Delve (`dlv dap`) over TCP end to end. Skipped (passes) when dlv/go is missing.
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use ide_dap::{DapClient, DapEvent, SessionRequest, SessionState, StartConfig};
use ide_transport::{Connection, ProcessSpec};
use serde_json::json;
use tokio::sync::mpsc;

fn ok(cmd: &str, arg: &str) -> bool {
    std::process::Command::new(cmd).arg(arg).output().is_ok()
}

const MAIN_GO: &str = "package main\n\nimport \"fmt\"\n\nfunc main() {\n\tx := 41\n\tx++\n\tfmt.Println(\"answer\", x)\n}\n";

#[tokio::test(flavor = "multi_thread")]
async fn delve_breakpoint_inspect_continue() {
    if !ok("go", "version") || !ok("dlv", "version") {
        eprintln!("skipping: go/dlv not installed");
        return;
    }
    let dir: PathBuf = std::env::temp_dir().join(format!("ide-dlv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("go.mod"), "module example.com/probe\n\ngo 1.21\n").unwrap();
    let file = dir.join("main.go");
    std::fs::write(&file, MAIN_GO).unwrap();

    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let spec = ProcessSpec { command: "dlv".into(), args: vec!["dap".into(), "--check-go-version=false".into(), format!("--listen=127.0.0.1:{port}")], cwd: Some(dir.clone()), ..Default::default() };
    let conn = Connection::spawn_and_connect(Some(&spec), "127.0.0.1", port, Duration::from_secs(20)).await.expect("connect to dlv");

    let (tx, mut events) = mpsc::unbounded_channel();
    let cfg = StartConfig {
        request: SessionRequest::Launch,
        adapter_id: "go".into(),
        arguments: json!({"mode": "debug", "program": dir.to_string_lossy(), "cwd": dir.to_string_lossy()}),
        breakpoints: HashMap::from([(file.clone(), vec![7u32])]),
    };
    let client = match DapClient::start(conn, cfg, tx).await {
        Ok(c) => c,
        Err(e) => {
            let mut log = Vec::new();
            while let Ok(ev) = events.try_recv() {
                log.push(format!("{ev:?}"));
            }
            panic!("session start failed: {e}
adapter events:
{}", log.join("
"));
        }
    };

    // Wait for the breakpoint hit.
    let mut thread_id = None;
    let mut output = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while tokio::time::Instant::now() < deadline && thread_id.is_none() {
        match tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
            Ok(Some(DapEvent::State(SessionState::Stopped { thread_id: t, reason }))) => {
                assert_eq!(reason, "breakpoint");
                thread_id = Some(t.expect("thread id"));
            }
            Ok(Some(DapEvent::Output { text, .. })) => output.push_str(&text),
            _ => {}
        }
    }
    let thread_id = thread_id.expect("stopped at breakpoint");

    let frames = client.stack_trace(thread_id).await.unwrap();
    assert_eq!(frames[0].line, 7, "{frames:?}");
    assert!(frames[0].name.contains("main"), "{frames:?}");
    assert_eq!(frames[0].path().and_then(|p| p.file_name()), file.file_name());

    let scopes = client.scopes(frames[0].id).await.unwrap();
    let locals = scopes.iter().find(|s| s.name.to_lowercase().contains("local")).expect("locals scope");
    let vars = client.variables(locals.variables_reference).await.unwrap();
    let x = vars.iter().find(|v| v.name == "x").unwrap_or_else(|| panic!("no x in {vars:?}"));
    assert_eq!(x.value, "41");

    // Step over `x++`, then x should be 42.
    client.step_over(thread_id).await.unwrap();
    let mut stepped = false;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
        if matches!(ev, DapEvent::State(SessionState::Stopped { ref reason, .. }) if reason == "step") {
            stepped = true;
            break;
        }
    }
    assert!(stepped, "step event");
    let frames = client.stack_trace(thread_id).await.unwrap();
    assert_eq!(frames[0].line, 8);
    let scopes = client.scopes(frames[0].id).await.unwrap();
    let locals = scopes.iter().find(|s| s.name.to_lowercase().contains("local")).unwrap();
    let vars = client.variables(locals.variables_reference).await.unwrap();
    assert_eq!(vars.iter().find(|v| v.name == "x").unwrap().value, "42");

    client.resume(thread_id).await.unwrap();
    let mut terminated = false;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(20), events.recv()).await {
        match ev {
            // Delve writes the debuggee's stdout to its own stdout, which arrives as Log lines.
            DapEvent::Output { text, .. } | DapEvent::Log(text) => {
                output.push_str(&text);
                output.push('\n');
            }
            DapEvent::State(SessionState::Terminated) => {
                terminated = true;
                break;
            }
            _ => {}
        }
    }
    assert!(terminated, "program should terminate");
    assert!(output.contains("answer 42"), "program output captured: {output:?}");

    client.stop().await;
    std::fs::remove_dir_all(&dir).ok();
}
