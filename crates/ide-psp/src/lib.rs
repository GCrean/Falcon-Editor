//! Preview Server Protocol (PSP) client, per `docs/preview_server_protocol_psp_v0_1_0.md`: lifecycle,
//! preview targets, change tracking and incremental rendering with monotonic revisions and
//! cancellation. Like the LSP, DAP and BSP clients it speaks JSON-RPC with `Content-Length` framing
//! over a [`ide_transport::Connection`] and knows nothing about the GUI.
//!
//! Servers are found in two ways: configured in an action file (`[psp]`), or announced by a
//! connection file in the workspace's `.psp` folder ([`discover`]).
mod client;
mod discover;
mod frame;

pub use client::{LogLevel, PspClient, PspError, PspEvent, ServerInfo};
pub use discover::{discover, ConnectionFile};
pub use frame::{apply_patches, choose_format, compose_html, decode_frame, read_shared_memory, rgba_to_png, Format, Frame, FrameContent, HtmlMode, PreviewTarget, Rect, Viewport};
pub use ide_lsp::{ClientState, Diagnostic, Severity};
