//! Drives `mock-server/bsp_mock_server.py` end to end. Skipped (passes) when Python is missing.
use std::path::PathBuf;
use std::time::Duration;

use ide_bsp::{BspClient, BspEvent, Severity, StatusCode, TaskEvent};
use ide_transport::{Connection, ProcessSpec};
use tokio::sync::mpsc;

fn python() -> Option<&'static str> {
    ["python", "python3"].into_iter().find(|p| std::process::Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()))
}

fn script() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mock-server/bsp_mock_server.py").to_string_lossy().into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_bsp_targets_compile_test_run_reload() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let root = std::env::temp_dir().join(format!("ide-mock-bsp-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();

    let conn = Connection::spawn_process(&ProcessSpec { command: py.into(), args: vec![script()], cwd: Some(root.clone()), ..Default::default() }).unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let client = BspClient::start(conn, &root, &["mock".to_string()], tx).await.expect("initialize handshake");

    let targets = client.build_targets().await.unwrap();
    assert_eq!(targets.len(), 2, "{targets:?}");
    let app = targets.iter().find(|t| t.name == "app").unwrap();
    let lib = targets.iter().find(|t| t.name == "lib").unwrap();
    assert!(app.can_compile && app.can_run && !app.can_test);
    assert!(lib.can_compile && lib.can_test && !lib.can_run);
    assert!(app.tags.contains(&"application".to_string()));

    // Compiling `app` fails with an error diagnostic and a task bracket.
    assert_eq!(client.compile(&[app.id.clone()], "o1").await.unwrap(), StatusCode::Error);
    // Compiling `lib` succeeds with a warning.
    assert_eq!(client.compile(&[lib.id.clone()], "o2").await.unwrap(), StatusCode::Ok);
    assert_eq!(client.test(&[lib.id.clone()], "o3").await.unwrap(), StatusCode::Ok);
    assert_eq!(client.run(&app.id, "o4").await.unwrap(), StatusCode::Ok);
    client.reload().await.unwrap();

    let (mut errors, mut warnings, mut started, mut finished_err, mut hello, mut changed) = (0, 0, 0, false, false, false);
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), events.recv()).await {
        match ev {
            BspEvent::Diagnostics { diagnostics, .. } => {
                for d in diagnostics {
                    match d.severity {
                        Severity::Error => errors += 1,
                        Severity::Warning => warnings += 1,
                        _ => {}
                    }
                }
            }
            BspEvent::Task { event: TaskEvent::Start { .. }, .. } => started += 1,
            BspEvent::Task { event: TaskEvent::Finish { status: StatusCode::Error, .. }, .. } => finished_err = true,
            BspEvent::Log { message, .. } if message.contains("Hello from the mock application") => hello = true,
            BspEvent::TargetsChanged => changed = true,
            _ => {}
        }
    }
    assert_eq!(errors, 1);
    assert!(warnings >= 1);
    assert!(started >= 3, "task starts: {started}");
    assert!(finished_err && hello && changed);

    client.shutdown().await;
    std::fs::remove_dir_all(&root).ok();
}
