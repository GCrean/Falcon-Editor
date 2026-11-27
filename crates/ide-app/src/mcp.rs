//! Glue between the embedded MCP server (running on Tokio) and the IDE (UI thread).
//!
//! Tool calls arrive on Tokio tasks; the host forwards each one to the workspace over a channel
//! and waits for its reply, so all IDE state is only ever touched from the UI thread.
use std::sync::Arc;
use std::time::Duration;

use gpui::Global;
use ide_mcp::{Server, ToolHost, ToolOutput, TransportEvent};
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// How long a call may wait for the IDE (covers `run_action`, which waits for the process).
const CALL_TIMEOUT: Duration = Duration::from_secs(150);

pub struct McpRequest {
    pub name: String,
    pub args: Value,
    pub reply: oneshot::Sender<ToolOutput>,
}

pub enum McpEvent {
    StdioStarted,
    StdioEnded(Option<String>),
    TcpListening { addr: String, warning: Option<String> },
    TcpStopped,
    TcpFailed { bind: String, error: String },
    ClientConnected,
    ClientDisconnected,
}

pub enum McpMessage {
    Call(McpRequest),
    Event(McpEvent),
}

pub struct ChannelHost {
    tx: mpsc::UnboundedSender<McpMessage>,
}

impl ToolHost for ChannelHost {
    async fn call(&self, name: String, args: Value) -> ToolOutput {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(McpMessage::Call(McpRequest { name, args, reply })).is_err() {
            return ToolOutput::err("the IDE is shutting down");
        }
        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(out)) => out,
            Ok(Err(_)) => ToolOutput::err("the IDE dropped the request"),
            Err(_) => ToolOutput::err("timed out waiting for the IDE"),
        }
    }
}

/// Starts and stops the transports. Lives on the UI thread; the servers run on the Tokio runtime.
pub struct McpController {
    rt: Handle,
    server: Arc<Server<ChannelHost>>,
    tx: mpsc::UnboundedSender<McpMessage>,
    tcp: Option<(String, JoinHandle<()>)>,
    stdio_started: bool,
}

impl McpController {
    pub fn new(rt: Handle, tx: mpsc::UnboundedSender<McpMessage>) -> Self {
        let server = Arc::new(Server::new(Arc::new(ChannelHost { tx: tx.clone() })));
        Self { rt, server, tx, tcp: None, stdio_started: false }
    }

    fn emit(tx: &mpsc::UnboundedSender<McpMessage>, e: McpEvent) {
        let _ = tx.send(McpMessage::Event(e));
    }

    /// Serve stdin/stdout. Stdio is a launch-time choice: stdin cannot be un-read once taken.
    pub fn start_stdio(&mut self) {
        if self.stdio_started {
            return;
        }
        self.stdio_started = true;
        let (server, tx) = (self.server.clone(), self.tx.clone());
        Self::emit(&tx, McpEvent::StdioStarted);
        self.rt.spawn(async move {
            let result = ide_mcp::serve_stdio(server).await;
            Self::emit(&tx, McpEvent::StdioEnded(result.err().map(|e| e.to_string())));
        });
    }

    /// Make the TCP listener match `want` (`None` = off). Restarts only when the address changed.
    pub fn set_tcp(&mut self, want: Option<String>) {
        if self.tcp.as_ref().map(|(b, _)| b) == want.as_ref() {
            return;
        }
        if let Some((_, handle)) = self.tcp.take() {
            handle.abort(); // also drops every client connection
            Self::emit(&self.tx, McpEvent::TcpStopped);
        }
        let Some(bind) = want else { return };
        let tx = self.tx.clone();
        let events_tx = tx.clone();
        let on_event: Arc<dyn Fn(TransportEvent) + Send + Sync> = Arc::new(move |e| {
            Self::emit(
                &events_tx,
                match e {
                    TransportEvent::ClientConnected(_) => McpEvent::ClientConnected,
                    TransportEvent::ClientDisconnected(_) => McpEvent::ClientDisconnected,
                },
            );
        });
        // Binding is quick and reports port-in-use / bad-address errors right away.
        match self.rt.block_on(ide_mcp::listen_tcp(self.server.clone(), &bind, on_event)) {
            Ok((addr, handle)) => {
                let warning = (!addr.ip().is_loopback()).then(|| {
                    "Listening on a non-loopback address: anyone who can reach this port can use the enabled tools.".to_string()
                });
                Self::emit(&tx, McpEvent::TcpListening { addr: addr.to_string(), warning });
                self.tcp = Some((bind, handle));
            }
            Err(e) => Self::emit(&tx, McpEvent::TcpFailed { bind, error: e.to_string() }),
        }
    }
}

impl Drop for McpController {
    fn drop(&mut self) {
        if let Some((_, handle)) = self.tcp.take() {
            handle.abort();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum StdioState {
    #[default]
    Off,
    Active,
    Ended(Option<String>),
}

/// What the window shows about the MCP server (the rail indicator). The server itself is configured
/// on the command line only.
#[derive(Default)]
pub struct McpState {
    pub stdio: StdioState,
    pub tcp_addr: Option<String>,
    pub clients: usize,
}

impl Global for McpState {}

impl McpState {
    pub fn is_active(&self) -> bool {
        self.tcp_addr.is_some() || self.stdio == StdioState::Active
    }

    pub fn apply(&mut self, event: &McpEvent) {
        match event {
            McpEvent::StdioStarted => self.stdio = StdioState::Active,
            McpEvent::StdioEnded(err) => self.stdio = StdioState::Ended(err.clone()),
            McpEvent::TcpListening { addr, .. } => self.tcp_addr = Some(addr.clone()),
            McpEvent::TcpStopped => {
                self.tcp_addr = None;
                self.clients = 0;
            }
            McpEvent::TcpFailed { .. } => self.tcp_addr = None,
            McpEvent::ClientConnected => self.clients += 1,
            McpEvent::ClientDisconnected => self.clients = self.clients.saturating_sub(1),
        }
    }
}

/// A status-bar message for events the user should hear about, as (text, is_error).
pub fn notice(event: &McpEvent) -> Option<(String, bool)> {
    match event {
        McpEvent::TcpFailed { bind, error } => Some((format!("MCP: could not listen on {bind}: {error}"), true)),
        McpEvent::TcpListening { addr, warning: Some(w) } => Some((format!("MCP listening on {addr}. {w}"), true)),
        McpEvent::TcpListening { addr, warning: None } => Some((format!("MCP server listening on {addr}"), false)),
        McpEvent::StdioEnded(Some(e)) => Some((format!("MCP stdio stopped: {e}"), true)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_tracks_events() {
        let mut s = McpState::default();
        assert!(!s.is_active());
        s.apply(&McpEvent::TcpListening { addr: "127.0.0.1:7878".into(), warning: None });
        s.apply(&McpEvent::ClientConnected);
        s.apply(&McpEvent::ClientConnected);
        s.apply(&McpEvent::ClientDisconnected);
        assert!(s.is_active());
        assert_eq!(s.clients, 1);
        s.apply(&McpEvent::TcpStopped);
        assert_eq!((s.is_active(), s.clients), (false, 0));
        s.apply(&McpEvent::TcpFailed { bind: "x:1".into(), error: "in use".into() });
        assert!(!s.is_active());
        s.apply(&McpEvent::StdioStarted);
        assert!(s.is_active());
        s.apply(&McpEvent::StdioEnded(None));
        assert_eq!(s.stdio, StdioState::Ended(None));
    }

    #[test]
    fn problems_are_reported_to_the_user() {
        let failed = notice(&McpEvent::TcpFailed { bind: "127.0.0.1:7878".into(), error: "address in use".into() }).unwrap();
        assert!(failed.1 && failed.0.contains("127.0.0.1:7878") && failed.0.contains("address in use"));
        let exposed = notice(&McpEvent::TcpListening { addr: "0.0.0.0:7878".into(), warning: Some("not loopback".into()) }).unwrap();
        assert!(exposed.1 && exposed.0.contains("not loopback"));
        assert_eq!(notice(&McpEvent::TcpListening { addr: "127.0.0.1:1".into(), warning: None }).map(|n| n.1), Some(false));
        assert!(notice(&McpEvent::ClientConnected).is_none());
        assert!(notice(&McpEvent::StdioEnded(None)).is_none(), "a normal client disconnect is not news");
    }
}
