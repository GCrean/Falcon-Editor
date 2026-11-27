//! Drives a real `gopls` end to end. Skipped (passes) when gopls or go is not installed.
use std::path::PathBuf;
use std::time::Duration;

use ide_lsp::{LanguageService, LspClient, LspEvent};
use ide_transport::{Connection, ProcessSpec};
use tokio::sync::mpsc;

fn tool_exists(name: &str) -> bool {
    std::process::Command::new(name).arg("version").output().is_ok()
}

const MAIN_GO: &str = "package main\n\nimport \"fmt\"\n\nfunc helper() int {\n\treturn 1\n}\n\nfunc main() {\n\tfmt.Println(helper())\n\tvar unused int\n\tfmt.Prin\n}\n";

#[tokio::test(flavor = "multi_thread")]
async fn gopls_diagnostics_hover_definition_completion() {
    if !tool_exists("go") || std::process::Command::new("gopls").arg("version").output().is_err() {
        eprintln!("skipping: go/gopls not installed");
        return;
    }
    let root: PathBuf = std::env::temp_dir().join(format!("ide-gopls-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("go.mod"), "module example.com/probe\n\ngo 1.21\n").unwrap();
    let file = root.join("main.go");
    std::fs::write(&file, MAIN_GO).unwrap();

    let conn = Connection::spawn_process(&ProcessSpec { command: "gopls".into(), cwd: Some(root.clone()), ..Default::default() }).unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let client = LspClient::start(conn, &root, tx).await.expect("initialize handshake");
    client.did_open(&file, "go", MAIN_GO).unwrap();

    // gopls reports the incomplete `fmt.Prin` selector and the unused variable.
    let mut messages = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(LspEvent::Diagnostics { path, diagnostics })) = tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
            if path.file_name() == file.file_name() && !diagnostics.is_empty() {
                messages = diagnostics.into_iter().map(|d| d.message).collect();
                break;
            }
        }
    }
    assert!(!messages.is_empty(), "expected diagnostics from gopls");
    assert!(messages.iter().any(|m| m.contains("unused") || m.contains("Prin") || m.contains("undefined")), "{messages:?}");

    // Hover on `helper` in `fmt.Println(helper())` (line 9, col 14).
    let hover = client.hover(&file, 9, 14).await.expect("hover request");
    assert!(hover.as_deref().is_some_and(|h| h.contains("helper")), "{hover:?}");

    // Definition of `helper` jumps to its declaration on line 4.
    let defs = client.definition(&file, 9, 14).await.expect("definition request");
    assert_eq!(defs.first().map(|l| l.line), Some(4), "{defs:?}");

    // Completion after `fmt.Prin` offers Println/Printf/...
    let items = client.completion(&file, 11, 9).await.expect("completion request");
    assert!(items.iter().any(|i| i.label.starts_with("Print")), "{:?}", items.iter().map(|i| &i.label).take(10).collect::<Vec<_>>());

    client.shutdown().await;
    std::fs::remove_dir_all(&root).ok();
}
