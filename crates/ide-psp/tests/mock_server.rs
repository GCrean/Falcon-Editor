//! Drives `mock-server/psp_mock_server.py` end to end: every format and transport the client supports,
//! cancellation and diagnostics. Skipped (passes) when Python is missing.
use std::path::PathBuf;
use std::time::Duration;

use ide_psp::{Format, FrameContent, HtmlMode, PspClient, PspError, PspEvent, Viewport};
use ide_transport::{Connection, ProcessSpec};
use tokio::sync::mpsc;

fn python() -> Option<&'static str> {
    ["python", "python3"].into_iter().find(|p| std::process::Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()))
}

fn script() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mock-server/psp_mock_server.py").to_string_lossy().into_owned()
}

fn viewport() -> Viewport {
    Viewport { width: 640, height: 480, scale: 1.0, dpi: None, theme: Some("dark".into()) }
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_psp_formats_transports_cancel_diagnostics() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let root = std::env::temp_dir().join(format!("ide-mock-psp-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("a.psp");
    std::fs::write(&file, "# Title\nhello !red\n").unwrap();

    let conn = Connection::spawn_process(&ProcessSpec { command: py.into(), args: vec![script()], cwd: Some(root.clone()), ..Default::default() }).unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let client = PspClient::start(conn, &root, tx).await.expect("initialize handshake");
    assert_eq!(client.info.formats.len(), 4);

    assert!(client.targets_for_document(&root.join("a.txt")).await.unwrap().is_empty());
    let targets = client.targets_for_document(&file).await.unwrap();
    assert_eq!(targets.len(), 1);
    let id = targets[0].id.clone();

    let mut revision = 0u64;
    let mut render = |text: &'static str, fmt: Format| {
        revision += 1;
        let (client, id, file, rev) = (client.clone(), id.clone(), file.clone(), revision);
        async move {
            client.did_change(&id, &file, rev, Some(text), None).unwrap();
            client.render(&id, rev, fmt, &viewport()).await
        }
    };

    // html: full inline, fragment with styles, file-uri.
    let f = render("# Title\n", Format::Html).await.unwrap();
    assert!(matches!(&f.content, FrameContent::Html { mode: HtmlMode::Full, content, .. } if content.contains("<h1>Title</h1>")));
    let f = render("@format html-styled\n# Title\n", Format::Html).await.unwrap();
    assert!(matches!(&f.content, FrameContent::Html { mode: HtmlMode::Fragment, styles, .. } if styles.len() == 1));
    let f = render("@format html-file\n# Title\n", Format::Html).await.unwrap();
    assert!(matches!(&f.content, FrameContent::Html { content, file: Some(_), .. } if content.contains("<h1>Title</h1>")));

    // svg: inline and file-uri.
    let f = render("hello\n", Format::Svg).await.unwrap();
    assert!(matches!(&f.content, FrameContent::Svg { content } if content.contains("<svg")));
    let f = render("@format svg-file\nhello\n", Format::Svg).await.unwrap();
    assert!(matches!(&f.content, FrameContent::Svg { content } if content.contains("<svg")));

    // png: inline-base64 and file-uri.
    for text in ["@format png\n@size 32x16\n", "@format png-file\n@size 32x16\n"] {
        let f = render(text, Format::Png).await.unwrap();
        assert_eq!((f.width, f.height), (32, 16));
        assert!(matches!(&f.content, FrameContent::Png { bytes } if bytes.starts_with(b"\x89PNG")));
    }

    // rgba: inline-base64, tightly packed pixels.
    let f = render("@format rgba\n@size 8x4\n", Format::Rgba).await.unwrap();
    assert!(matches!(&f.content, FrameContent::Rgba { width: 8, height: 4, pixels } if pixels.len() == 8 * 4 * 4));

    // rgba over shared memory (read from the server's named mapping / shm object), with its damaged rect.
    let f = render("@format rgba-shm
@size 8x4
", Format::Rgba).await.unwrap();
    assert!(matches!(&f.content, FrameContent::Rgba { width: 8, height: 4, pixels } if pixels.len() == 8 * 4 * 4 && pixels[..4] == [255, 255, 255, 255]), "{:?}", f.content);
    assert_eq!(f.damaged.len(), 1);

    // html patches: the first frame is the whole page, later ones patch it.
    let f = render("@format html-patch
first
", Format::Html).await.unwrap();
    let FrameContent::Html { mode: HtmlMode::Full, content: page, .. } = &f.content else { panic!("{:?}", f.content) };
    let f = render("@format html-patch
second
", Format::Html).await.unwrap();
    let FrameContent::Html { mode: HtmlMode::Patch, patches, .. } = &f.content else { panic!("{:?}", f.content) };
    let patched = ide_psp::apply_patches(page, patches).unwrap();
    assert!(patched.contains("<div id=\"content\"><p>second</p></div>") && !patched.contains("first"), "{patched}");

    // Diagnostics for TODO lines arrive tagged with the revision.
    render("fine\nTODO later\n", Format::Html).await.unwrap();
    let mut warned = false;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), events.recv()).await {
        if let PspEvent::Diagnostics { diagnostics, .. } = ev {
            if diagnostics.iter().any(|d| d.start_line == 1) {
                warned = true;
                break;
            }
        }
    }
    assert!(warned, "expected a TODO diagnostic");

    // A slow render is cancelled by the next render of the same target.
    revision += 1;
    client.did_change(&id, &file, revision, Some("@slow\nx\n"), None).unwrap();
    let slow = {
        let (client, id) = (client.clone(), id.clone());
        let rev = revision;
        tokio::spawn(async move { client.render(&id, rev, Format::Html, &viewport()).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    revision += 1;
    client.did_change(&id, &file, revision, Some("quick\n"), None).unwrap();
    let quick = client.render(&id, revision, Format::Html, &viewport()).await.unwrap();
    assert_eq!(quick.revision, revision);
    assert!(matches!(slow.await.unwrap(), Err(PspError::Cancelled)));

    client.shutdown().await;
    std::fs::remove_dir_all(&root).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_psp_related_files_and_changed_uris() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let root = std::env::temp_dir().join(format!("ide-mock-psp-assets-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("a.psp");
    std::fs::write(&file, "@asset logo.png
# Title
").unwrap();
    let conn = Connection::spawn_process(&ProcessSpec { command: py.into(), args: vec![script()], cwd: Some(root.clone()), ..Default::default() }).unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let client = PspClient::start(conn, &root, tx).await.unwrap();

    let targets = client.targets_for_document(&file).await.unwrap();
    assert_eq!(targets[0].related.len(), 1, "{:?}", targets[0].related);
    assert!(targets[0].related[0].ends_with("/logo.png"));
    let id = targets[0].id.clone();
    client.did_change(&id, &file, 1, Some("@asset logo.png
# Title
"), None).unwrap();

    // Saving the asset makes the server render on its own.
    client.assets_changed(&id, &file, 1, &[root.join("logo.png")], Some(&viewport())).unwrap();
    let mut rendered = false;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
        if let PspEvent::Rendered(frame) = ev {
            assert_eq!(frame.target_id, id);
            rendered = true;
            break;
        }
    }
    assert!(rendered, "expected a preview/didRender after changedUris");
    client.shutdown().await;
    std::fs::remove_dir_all(&root).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_psp_over_tcp() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let root = std::env::temp_dir();
    let spec = ProcessSpec { command: py.into(), args: vec![script(), "--tcp".into(), port.to_string()], cwd: Some(root.clone()), ..Default::default() };
    let conn = Connection::spawn_and_connect(Some(&spec), "127.0.0.1", port, Duration::from_secs(20)).await.expect("connect over TCP");
    let (tx, _events) = mpsc::unbounded_channel();
    let client = PspClient::start(conn, &root, tx).await.unwrap();
    let file = root.join("tcp-a.psp");
    let targets = client.targets_for_document(&file).await.unwrap();
    client.did_change(&targets[0].id, &file, 1, Some("# Over TCP
"), None).unwrap();
    let frame = client.render(&targets[0].id, 1, Format::Html, &viewport()).await.unwrap();
    assert!(matches!(&frame.content, FrameContent::Html { content, .. } if content.contains("Over TCP")));
    client.shutdown().await;
}

/// A socket / named-pipe front for the stdio mock server: accepts one connection and bridges it to the
/// server's stdin and stdout, so the pipe transport of the client can be exercised end to end.
#[cfg(any(unix, windows))]
async fn serve_pipe(path: String, py: &'static str) {
    use tokio::io::{AsyncRead, AsyncWrite};
    use tokio::process::Command;

    async fn bridge<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(stream: S, py: &'static str) {
        let mut child = Command::new(py)
            .arg(script())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let (mut cin, mut cout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let (mut r, mut w) = tokio::io::split(stream);
        let up = tokio::spawn(async move {
            let _ = tokio::io::copy(&mut r, &mut cin).await;
        });
        let _ = tokio::io::copy(&mut cout, &mut w).await;
        up.abort();
        let _ = child.kill().await;
    }

    #[cfg(windows)]
    {
        let server = tokio::net::windows::named_pipe::ServerOptions::new().first_pipe_instance(true).create(&path).unwrap();
        server.connect().await.unwrap();
        bridge(server, py).await;
    }
    #[cfg(unix)]
    {
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        bridge(stream, py).await;
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(any(unix, windows))]
#[tokio::test(flavor = "multi_thread")]
async fn mock_psp_over_a_socket_or_named_pipe() {
    let Some(py) = python() else {
        eprintln!("skipping: python not installed");
        return;
    };
    let name = format!("psp-test-{}", std::process::id());
    let path = if cfg!(windows) { format!(r"\\.\pipe\{name}") } else { std::env::temp_dir().join(format!("{name}.sock")).to_string_lossy().into_owned() };
    let server = tokio::spawn(serve_pipe(path.clone(), py));
    let conn = Connection::spawn_and_connect_pipe(None, &path, Duration::from_secs(10)).await.expect("connect to the pipe");
    let root = std::env::temp_dir();
    let (tx, _events) = mpsc::unbounded_channel();
    let client = PspClient::start(conn, &root, tx).await.unwrap();
    let file = root.join("pipe-a.psp");
    let targets = client.targets_for_document(&file).await.unwrap();
    client.did_change(&targets[0].id, &file, 1, Some("# Over a pipe
"), None).unwrap();
    let frame = client.render(&targets[0].id, 1, Format::Svg, &viewport()).await.unwrap();
    assert!(matches!(&frame.content, FrameContent::Svg { content } if content.contains("Over a pipe")));
    client.shutdown().await;
    server.abort();
}
