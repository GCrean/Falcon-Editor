//! Model Context Protocol server: JSON-RPC 2.0 engine, newline-delimited stdio/TCP transports, tool
//! definitions and the pure filesystem tools. The IDE-specific tools are supplied by a [`ToolHost`],
//! so this crate has no GUI dependency and is unit-tested against fake hosts.
mod client;
mod fs_tools;
mod protocol;
mod tools;
mod transport;

pub use client::{CallResult, McpClient, ToolInfo};
pub use fs_tools::{list_files, read_file, search_text, slice_lines, write_file, SearchOptions};
pub use protocol::{Server, ToolHost, ToolOutput, SUPPORTED_VERSIONS};
pub use tools::{definitions, is_known, ToolDef};
pub use transport::{listen_tcp, serve_stdio, serve_stream, TransportEvent};
