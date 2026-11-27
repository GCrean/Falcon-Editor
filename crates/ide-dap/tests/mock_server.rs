//! Drives `mock-server/dap_mock_server.py` end to end. Skipped (passes) when Python is missing.
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use ide_dap::{DapClient, DapEvent, SessionRequest, SessionState, StartConfig};
use ide_transport::{Connection, ProcessSpec};
use serde_json::json;
use tokio::sync::mpsc;

fn python() -> Option<&'static str> {
    ["python", "python3"].into_iter().find(|p| std::process::Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()))
}

fn script() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mock-server/dap_mock_server.py").to_string_lossy().into_owned()
}

// Line 1 sets x, line 2 is the breakpoint, line 3 increments, line 4 prints.
const PROGRAM: &str = "x = 41\nprint start {x}\nx++\nprint answer {x}\n";

async fn next_stop(events: &mut mpsc::UnboundedReceiver<DapEvent>, out: &mut String) -> Option<(Option<i64>, String)> {
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
        match ev {
            DapEvent::State(SessionState::Stopped { thread_id, reason }) => return Some((thread_id.map(|t| t as i64), reason)),
            DapEvent::Output { text, .. } => out.push_str(&text),
            _ => {}
        }
    }
    None
}

async fn locals(client: &DapClient, thread: i64) -> (i64, HashMap<String, String>) {
    let frames = client.stack_trace(thread as _).await.unwrap();
    let scopes = client.scopes(frames[0].id).await.unwrap();
    let vars = client.variables(scopes[0].variables_reference).await.unwrap();
    (frames[0].line as i64, vars.into_iter().map(|v| (v.name, v.value)).collect())
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_dap_breakpoint_step_continue() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let dir = std::env::temp_dir().join(format!("ide-mock-dap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("prog.mock");
    std::fs::write(&program, PROGRAM).unwrap();

    let conn = Connection::spawn_process(&ProcessSpec { command: py.into(), args: vec![script()], cwd: Some(dir.clone()), ..Default::default() }).unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let cfg = StartConfig {
        request: SessionRequest::Launch,
        adapter_id: "mock".into(),
        arguments: json!({"program": program.to_string_lossy()}),
        breakpoints: HashMap::from([(program.clone(), vec![3u32])]),
    };
    let client = DapClient::start(conn, cfg, tx).await.expect("session start");

    let mut out = String::new();
    let (thread, reason) = next_stop(&mut events, &mut out).await.expect("stopped at breakpoint");
    assert_eq!(reason, "breakpoint");
    let thread = thread.expect("thread id");
    let (line, vars) = locals(&client, thread).await;
    assert_eq!(line, 3);
    assert_eq!(vars.get("x").map(String::as_str), Some("41"));
    assert!(out.contains("start 41"), "{out:?}");

    client.step_over(thread as _).await.unwrap();
    let (_, reason) = next_stop(&mut events, &mut out).await.expect("step event");
    assert_eq!(reason, "step");
    let (line, vars) = locals(&client, thread).await;
    assert_eq!(line, 4);
    assert_eq!(vars.get("x").map(String::as_str), Some("42"));

    client.resume(thread as _).await.unwrap();
    let mut terminated = false;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
        match ev {
            DapEvent::Output { text, .. } => out.push_str(&text),
            DapEvent::State(SessionState::Terminated) => {
                terminated = true;
                break;
            }
            _ => {}
        }
    }
    assert!(terminated, "program should terminate");
    assert!(out.contains("answer 42"), "{out:?}");

    client.stop().await;
    std::fs::remove_dir_all(&dir).ok();
}
