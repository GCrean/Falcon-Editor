//! Drives `mock-server/lsp_mock_server.py` end to end. Skipped (passes) when Python is missing.
use std::path::PathBuf;
use std::time::Duration;

use ide_lsp::{apply_edits, FormatOptions, LanguageService, LspClient, LspEvent, Severity};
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

#[tokio::test(flavor = "multi_thread")]
async fn mock_lsp_semantic_tokens_and_refresh() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let root = std::env::temp_dir().join(format!("ide-mock-lsp-sem-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("a.mock");
    let text = "fn greet() {}\ngreet(42) // note\n";
    std::fs::write(&file, text).unwrap();

    let conn = Connection::spawn_process(&ProcessSpec { command: py.into(), args: vec![script()], cwd: Some(root.clone()), ..Default::default() }).unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let client = LspClient::start(conn, &root, tx).await.expect("initialize handshake");
    assert!(client.supports_semantic_tokens(), "the legend is read from the initialize result");
    client.did_open(&file, "mock", text).unwrap();

    let t = client.semantic_tokens(&file).await.unwrap();
    assert_eq!(t.types, ["keyword", "function", "number", "comment"]);
    assert_eq!(t.modifiers, ["declaration"]);
    let kinds: Vec<_> = t.tokens.iter().map(|k| (k.line, k.start, k.length, t.types[k.token_type as usize].as_str(), k.modifiers)).collect();
    assert_eq!(
        kinds,
        [(0, 0, 2, "keyword", 0), (0, 3, 5, "function", 1), (1, 0, 5, "function", 0), (1, 6, 2, "number", 0), (1, 10, 7, "comment", 0)],
        "relative data is decoded to absolute positions"
    );

    // The server asks for a refresh (here: after a save); the client answers it and tells the app.
    client.did_save(&file, text).unwrap();
    let mut refreshed = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !refreshed && tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await {
            refreshed = ev == LspEvent::RefreshSemanticTokens;
        }
    }
    assert!(refreshed, "workspace/semanticTokens/refresh becomes an event");
    client.shutdown().await;
    std::fs::remove_dir_all(&root).ok();
}

/// Start the mock server for `text` in a fresh folder; returns the client, its events and the file.
async fn start_mock(
    tag: &str,
    text: &str,
    init_options: Option<serde_json::Value>,
) -> Option<(std::sync::Arc<LspClient>, mpsc::UnboundedReceiver<LspEvent>, PathBuf, PathBuf)> {
    let py = python()?;
    let root = std::env::temp_dir().join(format!("ide-mock-lsp-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("a.mock");
    std::fs::write(&file, text).unwrap();
    let conn = Connection::spawn_process(&ProcessSpec { command: py.into(), args: vec![script()], cwd: Some(root.clone()), ..Default::default() }).unwrap();
    let (tx, events) = mpsc::unbounded_channel();
    let client = LspClient::start_with_options(conn, &root, tx, init_options).await.expect("initialize handshake");
    client.did_open(&file, "mock", text).unwrap();
    Some((client, events, root, file))
}

/// Did the server log `needle` (it does so when it answers a request we want to know the kind of)?
async fn saw_log(events: &mut mpsc::UnboundedReceiver<LspEvent>, needle: &str) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(LspEvent::Log(line))) = tokio::time::timeout(Duration::from_millis(300), events.recv()).await {
            if line.contains(needle) {
                return true;
            }
        }
    }
    false
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_lsp_semantic_tokens_delta_and_range() {
    let text = "fn greet() {}\ngreet(42) // note\nfn other 7\n";
    let Some((client, mut events, root, file)) = start_mock("delta", text, None).await else {
        eprintln!("skipping: python not installed");
        return;
    };
    assert!(client.supports_semantic_range());
    let first = client.semantic_tokens(&file).await.unwrap();
    assert!(!saw_log(&mut events, "full/delta").await, "the first request is a plain full request");

    // After an edit the next request is a delta against the previous answer, and gives the same tokens a full one would.
    let edited = "fn greet() {}\ngreet(42) // note\nfn other 7 8\n";
    client.did_change(&file, edited).unwrap();
    let second = client.semantic_tokens(&file).await.unwrap();
    assert!(saw_log(&mut events, "full/delta").await, "the second request asks for a delta");
    assert_eq!(second.tokens.len(), first.tokens.len() + 1, "the new number is there");
    let last = second.tokens.last().unwrap();
    assert_eq!((last.line, last.start, last.length, second.types[last.token_type as usize].as_str()), (2, 11, 1, "number"));
    assert_eq!(&second.tokens[..first.tokens.len()], &first.tokens[..], "unchanged tokens are untouched");

    // A third request after a bigger change keeps working (the cache follows each answer).
    client.did_change(&file, "42\n").unwrap();
    let third = client.semantic_tokens(&file).await.unwrap();
    assert_eq!(third.tokens.iter().map(|k| (k.line, k.start, k.length)).collect::<Vec<_>>(), [(0, 0, 2)]);

    // Range: only the lines asked for.
    client.did_change(&file, edited).unwrap();
    let ranged = client.semantic_tokens_range(&file, 1, 2).await.unwrap();
    assert!(!ranged.tokens.is_empty() && ranged.tokens.iter().all(|k| k.line == 1), "{ranged:?}");
    assert_eq!(ranged.types, second.types);

    client.shutdown().await;
    std::fs::remove_dir_all(&root).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_lsp_init_options_reach_the_server() {
    let text = "fn greet() {}\ngreet(42)\n";
    let Some((client, _events, root, file)) = start_mock("noopts", text, None).await else {
        eprintln!("skipping: python not installed");
        return;
    };
    assert!(!client.semantic_tokens(&file).await.unwrap().tokens.is_empty(), "tokens are on by default");
    client.shutdown().await;
    std::fs::remove_dir_all(&root).ok();

    let (client, _events, root, file) = start_mock("opts", text, Some(serde_json::json!({"semanticTokens": false}))).await.unwrap();
    assert!(client.semantic_tokens(&file).await.unwrap().tokens.is_empty(), "initializationOptions switched them off");
    client.shutdown().await;
    std::fs::remove_dir_all(&root).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_lsp_formatting_and_range_formatting() {
    let text = "fn a() {   \n\tx   \n\t\ty\nz\t \n";
    let Some((client, _events, root, file)) = start_mock("format", text, None).await else {
        eprintln!("skipping: python not installed");
        return;
    };
    assert!(client.supports_formatting() && client.supports_range_formatting());
    let opts = FormatOptions { tab_size: 2, insert_spaces: true };

    let edits = client.format_document(&file, opts).await.unwrap();
    assert_eq!(apply_edits(text, &edits), "fn a() {\n  x\n    y\nz\n");

    // Only lines 1..=2 are in the range, so lines 0 and 3 keep their trailing whitespace.
    let edits = client.format_range(&file, (1, 0, 2, 0), opts).await.unwrap();
    assert_eq!(apply_edits(text, &edits), "fn a() {   \n  x\n    y\nz\t \n");

    // Tabs stay when the editor indents with tabs.
    let edits = client.format_document(&file, FormatOptions { tab_size: 4, insert_spaces: false }).await.unwrap();
    assert_eq!(apply_edits(text, &edits), "fn a() {\n\tx\n\t\ty\nz\n");

    client.shutdown().await;
    std::fs::remove_dir_all(&root).ok();
}

const STYLE: &str = "// one\n// two\n// three\nbody {\n  color: #ff8000;\n  border: 1px solid #00ff0080;\n}\nx {}\n.a { background: #123456; }\n";

#[tokio::test(flavor = "multi_thread")]
async fn mock_lsp_folding_ranges_and_document_colors() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let root = std::env::temp_dir().join(format!("ide-mock-lsp-fold-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("style.mock");
    std::fs::write(&file, STYLE).unwrap();

    let conn = Connection::spawn_process(&ProcessSpec { command: py.into(), args: vec![script()], cwd: Some(root.clone()), ..Default::default() }).unwrap();
    let (tx, _events) = mpsc::unbounded_channel();
    let client = LspClient::start(conn, &root, tx).await.expect("initialize handshake");
    assert!(client.supports_folding() && client.supports_colors(), "capabilities are read from the initialize result");
    client.did_open(&file, "mock", STYLE).unwrap();

    let folds = client.folding_ranges(&file).await.unwrap();
    let spans: Vec<_> = folds.iter().map(|f| (f.start_line, f.end_line, f.kind.as_deref())).collect();
    assert_eq!(spans, [(0, 2, Some("comment")), (3, 5, None)], "one-line blocks are not foldable");

    let colors = client.document_colors(&file).await.unwrap();
    assert_eq!(colors.len(), 3, "{colors:?}");
    let orange = &colors[0];
    assert_eq!((orange.start_line, orange.start_col, orange.end_col), (4, 9, 16));
    assert_eq!((orange.red, orange.blue), (1.0, 0.0));
    assert!((orange.green - 128.0 / 255.0).abs() < 1e-6, "{orange:?}");
    assert_eq!((colors[1].start_line, colors[1].green, colors[1].blue), (5, 1.0, 0.0));
    assert!((colors[1].alpha - 128.0 / 255.0).abs() < 1e-6, "eight digits carry alpha: {colors:?}");
    assert_eq!((colors[2].start_line, colors[2].alpha), (8, 1.0));
    client.shutdown().await;
    std::fs::remove_dir_all(&root).ok();
}
