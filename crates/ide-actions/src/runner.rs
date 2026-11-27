use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub capture: bool,
    pub detach: bool,
}

impl RunSpec {
    /// Human-readable command line for the output panel.
    pub fn display(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .map(|p| if p.contains(' ') { format!("\"{p}\"") } else { p.to_string() })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunEvent {
    Started { pid: Option<u32> },
    Output { stream: Stream, line: String },
    /// The program was launched and is no longer tracked.
    Detached,
    /// `code` is `None` when the process was killed or ended by a signal.
    Exited { code: Option<i32> },
    Failed(String),
}

/// Handle to a running process; dropping it does not kill the process.
pub struct RunHandle {
    kill: Option<oneshot::Sender<()>>,
}

impl RunHandle {
    pub fn kill(&mut self) {
        if let Some(tx) = self.kill.take() {
            let _ = tx.send(());
        }
    }
}

/// Kill `pid` and all of its descendants.
async fn kill_tree(pid: u32) {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("taskkill");
        c.args(["/PID", &pid.to_string(), "/T", "/F"]).creation_flags(0x0800_0000);
        c
    };
    #[cfg(unix)]
    let mut cmd = {
        let mut c = Command::new("kill");
        c.args(["-KILL", "--", &format!("-{pid}")]);
        c
    };
    let _ = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status().await;
}

async fn pump(reader: impl AsyncRead + Unpin, stream: Stream, tx: mpsc::UnboundedSender<RunEvent>) {
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf).trim_end_matches(['\n', '\r']).to_string();
                if tx.send(RunEvent::Output { stream, line }).is_err() {
                    break;
                }
            }
        }
    }
}

/// Start `spec` on the Tokio runtime. Progress is reported through `tx`; the UI thread is never
/// blocked. A final `Exited`, `Failed` or `Detached` event always ends the stream.
pub fn spawn(rt: &Handle, spec: RunSpec, tx: mpsc::UnboundedSender<RunEvent>) -> RunHandle {
    let (kill_tx, kill_rx) = oneshot::channel();
    rt.spawn(async move {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args).current_dir(&spec.cwd).envs(&spec.env).stdin(Stdio::null());
        if spec.capture {
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash for captured tools
            #[cfg(unix)]
            cmd.process_group(0); // own group, so the whole tree can be killed
        } else {
            cmd.stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(!spec.detach);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(RunEvent::Failed(format!("could not start '{}': {e}", spec.program)));
                return;
            }
        };
        let _ = tx.send(RunEvent::Started { pid: child.id() });

        if spec.detach {
            let _ = tx.send(RunEvent::Detached);
            tokio::spawn(async move {
                let _ = child.wait().await; // reap, so no zombie on Unix
            });
            return;
        }

        let pumps: Vec<_> = [
            child.stdout.take().map(|o| tokio::spawn(pump(o, Stream::Stdout, tx.clone()))),
            child.stderr.take().map(|e| tokio::spawn(pump(e, Stream::Stderr, tx.clone()))),
        ]
        .into_iter()
        .flatten()
        .collect();

        let mut killed = false;
        let status = tokio::select! {
            status = child.wait() => status,
            _ = kill_rx => {
                killed = true;
                if let Some(pid) = child.id() {
                    kill_tree(pid).await;
                }
                let _ = child.kill().await;
                child.wait().await
            }
        };
        for p in pumps {
            if killed {
                // Orphaned grandchildren may keep the pipes open; do not wait for them forever.
                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), p).await;
            } else {
                let _ = p.await;
            }
        }
        let _ = match status {
            Ok(s) => tx.send(RunEvent::Exited { code: s.code() }),
            Err(e) => tx.send(RunEvent::Failed(format!("wait failed: {e}"))),
        };
    });
    RunHandle { kill: Some(kill_tx) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn shell(script_win: &str, script_unix: &str) -> RunSpec {
        let (program, args) = if cfg!(windows) {
            ("cmd".to_string(), vec!["/C".to_string(), script_win.to_string()])
        } else {
            ("sh".to_string(), vec!["-c".to_string(), script_unix.to_string()])
        };
        RunSpec { program, args, cwd: std::env::temp_dir(), env: BTreeMap::new(), capture: true, detach: false }
    }

    async fn collect(mut rx: mpsc::UnboundedReceiver<RunEvent>) -> Vec<RunEvent> {
        let mut out = Vec::new();
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await {
            let end = matches!(ev, RunEvent::Exited { .. } | RunEvent::Failed(_) | RunEvent::Detached);
            out.push(ev);
            if end {
                break;
            }
        }
        out
    }

    #[tokio::test]
    async fn captures_output_and_exit_code() {
        let (tx, rx) = mpsc::unbounded_channel();
        let spec = shell("echo hello& echo oops>&2& exit 3", "echo hello; echo oops >&2; exit 3");
        let _h = spawn(&Handle::current(), spec, tx);
        let events = collect(rx).await;
        assert!(matches!(events[0], RunEvent::Started { .. }));
        assert!(events.contains(&RunEvent::Output { stream: Stream::Stdout, line: "hello".into() }), "{events:?}");
        assert!(events.contains(&RunEvent::Output { stream: Stream::Stderr, line: "oops".into() }), "{events:?}");
        assert_eq!(events.last(), Some(&RunEvent::Exited { code: Some(3) }));
    }

    #[tokio::test]
    async fn missing_program_fails_cleanly() {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut spec = shell("", "");
        spec.program = "definitely-not-a-real-program-xyz".into();
        let _h = spawn(&Handle::current(), spec, tx);
        let events = collect(rx).await;
        assert!(matches!(events.last(), Some(RunEvent::Failed(m)) if m.contains("could not start")), "{events:?}");
    }

    #[tokio::test]
    async fn kill_stops_a_long_process() {
        let (tx, rx) = mpsc::unbounded_channel();
        let spec = shell("ping -n 60 127.0.0.1 >nul", "sleep 60");
        let mut h = spawn(&Handle::current(), spec, tx);
        tokio::time::sleep(Duration::from_millis(300)).await;
        h.kill();
        let events = collect(rx).await;
        assert!(matches!(events.last(), Some(RunEvent::Exited { .. })), "{events:?}");
    }

    #[tokio::test]
    async fn detach_reports_and_returns() {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut spec = shell("exit 0", "exit 0");
        spec.detach = true;
        spec.capture = false;
        let _h = spawn(&Handle::current(), spec, tx);
        let events = collect(rx).await;
        assert_eq!(events.last(), Some(&RunEvent::Detached));
    }
}
