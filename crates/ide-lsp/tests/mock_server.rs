//! Drives `mock-server/lsp_mock_server.py` end to end. Skipped (passes) when Python is missing.
use std::path::PathBuf;
use std::time::Duration;

use ide_lsp::{apply_edits, LanguageService, LspClient, LspEvent, Severity};
use ide_transport::{Connection, ProcessSpec};
use tokio::sync::mpsc;

fn python() -> Option<&'static str> {
    ["python", "python3"].into_iter().find(|p| std::process::Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()))
}

fn script() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mock-server/lsp_mock_server.py").to_string_lossy().into_owned()
}

const TEXT: &str = "fn greet() {}\ngreet()\n// TODO tidy\n// FIXME broken\ngr\n";

#[tokio::test(flavor = "multi_thread")]
async fn mock_lsp_diagnostics_navigation_rename_completion() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let root = std::env::temp_dir().join(format!("ide-mock-lsp-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("a.mock");
    std::fs::write(&file, TEXT).unwrap();

    let conn = Connection::spawn_process(&ProcessSpec { command: py.into(), args: vec![script()], cwd: Some(root.clone()), ..Default::default() }).unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let client = LspClient::start(conn, &root, tx).await.expect("initialize handshake");
    client.did_open(&file, "mock", TEXT).unwrap();

    let mut diags = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(LspEvent::Diagnostics { diagnostics, .. })) = tokio::time::timeout(Duration::from_secs(2), events.recv()).await {
            diags = diagnostics;
            break;
        }
    }
    assert_eq!(diags.len(), 2, "{diags:?}");
    assert!(diags.iter().any(|d| d.severity == Severity::Warning && d.start_line == 2 && d.source.as_deref() == Some("mock-lsp")));
    assert!(diags.iter().any(|d| d.severity == Severity::Error && d.start_line == 3));

    let hover = client.hover(&file, 1, 2).await.unwrap();
    assert!(hover.as_deref().is_some_and(|h| h.contains("greet")), "{hover:?}");

    let defs = client.definition(&file, 1, 2).await.unwrap();
    assert_eq!(defs.first().map(|l| (l.line, l.col)), Some((0, 3)), "{defs:?}");

    let refs = client.references(&file, 1, 2).await.unwrap();
    assert_eq!(refs.len(), 2, "{refs:?}");

    let edits = client.rename(&file, 1, 2, "hello").await.unwrap();
    assert_eq!(edits.len(), 1);
    let renamed = apply_edits(TEXT, &edits[0].edits);
    assert!(renamed.starts_with("fn hello() {}\nhello()\n"), "{renamed:?}");

    // `gr` on the last line completes to `greet`.
    let items = client.completion(&file, 4, 2).await.unwrap();
    assert!(items.iter().any(|i| i.label == "greet"), "{items:?}");

    client.shutdown().await;
    std::fs::remove_dir_all(&root).ok();
}
