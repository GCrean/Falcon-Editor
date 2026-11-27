//! Message transport shared by the LSP and DAP clients: `Content-Length` framing over stdio of a
//! child process, TCP, or any async byte stream (used for in-memory tests).
//!
//! A [`Connection`] hides the I/O behind two channels of raw JSON bodies, so protocol code never
//! touches a socket and can be driven by a fake peer in unit tests.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("malformed message header: {0}")]
    BadHeader(String),
    #[error("message of {0} bytes exceeds the limit")]
    TooLarge(usize),
    #[error("could not start '{command}': {source}")]
    Spawn {
        command: String,
        #[source]
        source: std::io::Error,
    },
    #[error("could not connect to {addr}: {reason}")]
    Connect { addr: String, reason: String },
}

/// Read one framed message. `Ok(None)` means a clean end of stream.
pub async fn read_message<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<Option<Vec<u8>>, TransportError> {
    let mut content_length: Option<usize> = None;
    let mut saw_header = false;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            return if saw_header {
                Err(TransportError::BadHeader("stream ended inside a header".into()))
            } else {
                Ok(None)
            };
        }
        saw_header = true;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = Some(
                    value
                        .trim()
                        .parse()
                        .map_err(|_| TransportError::BadHeader(format!("bad Content-Length {value:?}")))?,
                );
            }
        } else {
            return Err(TransportError::BadHeader(line.to_string()));
        }
    }
    let len = content_length.ok_or_else(|| TransportError::BadHeader("missing Content-Length".into()))?;
    if len > MAX_MESSAGE_BYTES {
        return Err(TransportError::TooLarge(len));
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).await?;
    Ok(Some(body))
}

pub async fn write_message<W: AsyncWrite + Unpin>(writer: &mut W, body: &[u8]) -> Result<(), TransportError> {
    writer.write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes()).await?;
    writer.write_all(body).await?;
    writer.flush().await?;
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub struct ProcessSpec {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
}

/// A bidirectional message channel plus lifetime control of the peer process (if any).
pub struct Connection {
    /// Raw JSON bodies from the peer. Closes when the peer disconnects.
    pub incoming: mpsc::UnboundedReceiver<Vec<u8>>,
    pub outgoing: mpsc::UnboundedSender<Vec<u8>>,
    /// Lines the peer process wrote to stderr (empty for non-process transports).
    pub stderr: mpsc::UnboundedReceiver<String>,
    kill: Option<oneshot::Sender<()>>,
}

impl Connection {
    /// Wrap any async reader/writer pair. Must be called inside a Tokio runtime.
    pub fn new(reader: impl AsyncRead + Send + Unpin + 'static, writer: impl AsyncWrite + Send + Unpin + 'static) -> Self {
        let (in_tx, incoming) = mpsc::unbounded_channel();
        let (outgoing, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            let mut reader = BufReader::new(reader);
            loop {
                match read_message(&mut reader).await {
                    Ok(Some(body)) => {
                        if in_tx.send(body).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        tracing::warn!("transport read failed: {e}");
                        break;
                    }
                }
            }
        });
        tokio::spawn(async move {
            let mut writer = writer;
            while let Some(body) = out_rx.recv().await {
                if let Err(e) = write_message(&mut writer, &body).await {
                    tracing::warn!("transport write failed: {e}");
                    break;
                }
            }
            let _ = writer.shutdown().await;
        });
        let (_, stderr) = mpsc::unbounded_channel();
        Connection { incoming, outgoing, stderr, kill: None }
    }

    /// Launch `spec` and talk to it over stdin/stdout.
    pub fn spawn_process(spec: &ProcessSpec) -> Result<Self, TransportError> {
        let (mut child, command) = build_command(spec)?;
        let mut child_io = child.spawn().map_err(|source| TransportError::Spawn { command, source })?;
        let stdin = child_io.stdin.take().ok_or_else(|| TransportError::BadHeader("no stdin".into()))?;
        let stdout = child_io.stdout.take().ok_or_else(|| TransportError::BadHeader("no stdout".into()))?;
        let stderr_pipe = child_io.stderr.take();
        let mut conn = Self::new(stdout, stdin);
        let (err_tx, err_rx) = mpsc::unbounded_channel();
        conn.stderr = err_rx;
        if let Some(stderr_pipe) = stderr_pipe {
            tokio::spawn(forward_lines(stderr_pipe, err_tx));
        }
        conn.kill = Some(watch_child(child_io));
        Ok(conn)
    }

    /// Launch `spec` (stdout/stderr are forwarded as log lines) and then connect to
    /// `127.0.0.1:port`, retrying while the process starts listening.
    pub async fn spawn_and_connect(spec: Option<&ProcessSpec>, host: &str, port: u16, timeout: Duration) -> Result<Self, TransportError> {
        let mut child_kill = None;
        let (log_tx, log_rx) = mpsc::unbounded_channel();
        if let Some(spec) = spec.filter(|s| !s.command.trim().is_empty()) {
            let (mut cmd, command) = build_command(spec)?;
            let mut child = cmd.spawn().map_err(|source| TransportError::Spawn { command, source })?;
            if let Some(out) = child.stdout.take() {
                tokio::spawn(forward_lines(out, log_tx.clone()));
            }
            if let Some(err) = child.stderr.take() {
                tokio::spawn(forward_lines(err, log_tx.clone()));
            }
            child_kill = Some(watch_child(child));
        }
        let addr = format!("{host}:{port}");
        let deadline = tokio::time::Instant::now() + timeout;
        let stream = loop {
            match tokio::net::TcpStream::connect(&addr).await {
                Ok(s) => break s,
                Err(e) if tokio::time::Instant::now() >= deadline => {
                    if let Some(k) = child_kill {
                        let _ = k.send(());
                    }
                    return Err(TransportError::Connect { addr, reason: e.to_string() });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(150)).await,
            }
        };
        let (r, w) = stream.into_split();
        let mut conn = Self::new(r, w);
        conn.stderr = log_rx;
        conn.kill = child_kill;
        Ok(conn)
    }

    /// Launch `spec` (when given; its output is forwarded as log lines) and then connect to a Unix
    /// domain socket (Unix) or a named pipe (Windows, `\\.\pipe\name`) at `path`, retrying while the
    /// process starts listening.
    pub async fn spawn_and_connect_pipe(spec: Option<&ProcessSpec>, path: &str, timeout: Duration) -> Result<Self, TransportError> {
        let mut child_kill = None;
        let (log_tx, log_rx) = mpsc::unbounded_channel();
        if let Some(spec) = spec.filter(|s| !s.command.trim().is_empty()) {
            let (mut cmd, command) = build_command(spec)?;
            let mut child = cmd.spawn().map_err(|source| TransportError::Spawn { command, source })?;
            if let Some(out) = child.stdout.take() {
                tokio::spawn(forward_lines(out, log_tx.clone()));
            }
            if let Some(err) = child.stderr.take() {
                tokio::spawn(forward_lines(err, log_tx.clone()));
            }
            child_kill = Some(watch_child(child));
        }
        let deadline = tokio::time::Instant::now() + timeout;
        let mut conn = loop {
            match connect_pipe_once(path).await {
                Ok(conn) => break conn,
                Err(e) if tokio::time::Instant::now() >= deadline => {
                    if let Some(k) = child_kill {
                        let _ = k.send(());
                    }
                    return Err(TransportError::Connect { addr: path.to_string(), reason: e.to_string() });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(150)).await,
            }
        };
        conn.stderr = log_rx;
        conn.kill = child_kill;
        Ok(conn)
    }

    /// Move the receiving side out (leaving a closed channel behind) so a reader task can own it.
    pub fn take_incoming(&mut self) -> mpsc::UnboundedReceiver<Vec<u8>> {
        std::mem::replace(&mut self.incoming, mpsc::unbounded_channel().1)
    }

    pub fn take_stderr(&mut self) -> mpsc::UnboundedReceiver<String> {
        std::mem::replace(&mut self.stderr, mpsc::unbounded_channel().1)
    }

    /// Terminate the peer process (no-op for connections without one).
    pub fn kill(&mut self) {
        if let Some(k) = self.kill.take() {
            let _ = k.send(());
        }
    }
}

#[cfg(unix)]
async fn connect_pipe_once(path: &str) -> std::io::Result<Connection> {
    let stream = tokio::net::UnixStream::connect(path).await?;
    let (r, w) = stream.into_split();
    Ok(Connection::new(r, w))
}

#[cfg(windows)]
async fn connect_pipe_once(path: &str) -> std::io::Result<Connection> {
    let client = tokio::net::windows::named_pipe::ClientOptions::new().open(path)?;
    let (r, w) = tokio::io::split(client);
    Ok(Connection::new(r, w))
}

#[cfg(not(any(unix, windows)))]
async fn connect_pipe_once(_path: &str) -> std::io::Result<Connection> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "pipes are not supported on this platform"))
}

async fn forward_lines(reader: impl AsyncRead + Unpin, tx: mpsc::UnboundedSender<String>) {
    let mut lines = BufReader::new(reader);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match lines.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string();
                if tx.send(line).is_err() {
                    break;
                }
            }
        }
    }
}

/// Own the child; kill it when asked or when the returned sender is dropped.
fn watch_child(mut child: tokio::process::Child) -> oneshot::Sender<()> {
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        tokio::select! {
            _ = child.wait() => {}
            _ = rx => {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
    });
    tx
}

pub fn build_command(spec: &ProcessSpec) -> Result<(Command, String), TransportError> {
    let (program, mut args) = resolve_program(&spec.command);
    args.extend(spec.args.iter().cloned());
    let mut cmd = Command::new(&program);
    cmd.args(&args)
        .envs(&spec.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(cwd);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    Ok((cmd, spec.command.clone()))
}

/// Whether `command` can be found: an existing file when it contains a path separator, otherwise a
/// match on `PATH` (honouring `PATHEXT` on Windows). Used to hide features whose tool is not installed.
pub fn program_available(command: &str) -> bool {
    let command = command.trim();
    if command.is_empty() {
        return false;
    }
    #[cfg(windows)]
    {
        find_on_path_windows(command).is_some()
    }
    #[cfg(not(windows))]
    {
        let direct = Path::new(command);
        if command.contains('/') {
            return direct.is_file();
        }
        std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(command).is_file()))
    }
}

/// On Windows, npm-style tools are `.cmd` shims that `CreateProcess` cannot launch directly;
/// route those through `cmd /C`. Elsewhere the command is used as given.
fn resolve_program(command: &str) -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        if let Some(found) = find_on_path_windows(command) {
            let lower = found.to_string_lossy().to_ascii_lowercase();
            if lower.ends_with(".cmd") || lower.ends_with(".bat") {
                return ("cmd".into(), vec!["/C".into(), found.to_string_lossy().into_owned()]);
            }
            return (found.to_string_lossy().into_owned(), Vec::new());
        }
    }
    (command.to_string(), Vec::new())
}

#[cfg(windows)]
fn find_on_path_windows(command: &str) -> Option<PathBuf> {
    let path = Path::new(command);
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .map(|e| e.to_ascii_lowercase())
        .collect();
    let candidates = |base: PathBuf| -> Option<PathBuf> {
        if base.extension().is_some() && base.is_file() {
            return Some(base);
        }
        exts.iter().map(|e| PathBuf::from(format!("{}{e}", base.display()))).find(|p| p.is_file())
    };
    if path.components().count() > 1 {
        return candidates(path.to_path_buf());
    }
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).find_map(|dir| candidates(dir.join(command))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn frames_round_trip_even_when_split() {
        let (mut a, b) = duplex(64);
        let body = br#"{"jsonrpc":"2.0","method":"x"}"#.to_vec();
        let expected = body.clone();
        tokio::spawn(async move {
            // Dribble the bytes out to exercise partial reads.
            let framed = [format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes(), body].concat();
            for chunk in framed.chunks(5) {
                a.write_all(chunk).await.unwrap();
                tokio::task::yield_now().await;
            }
        });
        let mut reader = BufReader::new(b);
        assert_eq!(read_message(&mut reader).await.unwrap().unwrap(), expected);
        assert!(read_message(&mut reader).await.unwrap().is_none(), "clean EOF");
    }

    #[tokio::test]
    async fn rejects_bad_headers() {
        for raw in ["Content-Length: nope\r\n\r\n", "Content-Type: x\r\n\r\n{}", "garbage\r\n\r\n"] {
            let mut r = BufReader::new(raw.as_bytes());
            assert!(matches!(read_message(&mut r).await, Err(TransportError::BadHeader(_))), "{raw:?}");
        }
        let mut r = BufReader::new("Content-Length: 99999999999\r\n\r\n".as_bytes());
        assert!(matches!(read_message(&mut r).await, Err(TransportError::TooLarge(_))));
    }

    #[tokio::test]
    async fn connection_exchanges_messages() {
        let (c_to_s, s_from_c) = duplex(1024);
        let (s_to_c, c_from_s) = duplex(1024);
        let mut client = Connection::new(c_from_s, c_to_s);
        let mut server = Connection::new(s_from_c, s_to_c);
        client.outgoing.send(b"ping".to_vec()).unwrap();
        assert_eq!(server.incoming.recv().await.unwrap(), b"ping");
        server.outgoing.send(b"pong".to_vec()).unwrap();
        assert_eq!(client.incoming.recv().await.unwrap(), b"pong");
        drop(server);
        assert!(client.incoming.recv().await.is_none(), "peer drop closes the channel");
    }

    #[test]
    fn program_availability() {
        let present = if cfg!(windows) { "cmd" } else { "sh" };
        assert!(program_available(present), "{present} is on PATH");
        assert!(program_available(&format!("  {present}  ")), "whitespace is ignored");
        assert!(!program_available("definitely-not-a-real-tool-xyz"));
        assert!(!program_available(""));
        assert!(!program_available("/no/such/dir/tool"));
    }

    #[tokio::test]
    async fn missing_command_is_a_clear_error() {
        let spec = ProcessSpec { command: "definitely-not-a-real-tool-xyz".into(), ..Default::default() };
        assert!(matches!(Connection::spawn_process(&spec), Err(TransportError::Spawn { .. })));
    }

    #[tokio::test]
    async fn connect_gives_up_after_timeout() {
        let err = Connection::spawn_and_connect(None, "127.0.0.1", 1, Duration::from_millis(300)).await;
        assert!(matches!(err, Err(TransportError::Connect { .. })));
    }
}
