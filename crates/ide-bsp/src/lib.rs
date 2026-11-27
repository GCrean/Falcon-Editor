//! Build Server Protocol client: lifecycle, build targets, compile / test / run, diagnostics and task
//! progress. Like the LSP and DAP clients it speaks JSON-RPC with `Content-Length` framing over a
//! [`ide_transport::Connection`] and knows nothing about the GUI.
//!
//! Servers are found in two ways: configured in an action file (`[bsp]`), or announced by a
//! connection file in the workspace's `.bsp` folder ([`discover`]).
mod client;
mod discover;

pub use client::{BspClient, BspError, BspEvent, BuildTarget, LogLevel, ServerInfo, StatusCode, TaskEvent};
pub use discover::{discover, ConnectionFile};
pub use ide_lsp::{ClientState, Diagnostic, Severity};
