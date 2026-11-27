//! Local coding-agent engine: streaming chat against Ollama or any OpenAI-compatible server,
//! prompt/context construction, and a small text protocol for bounded agent actions (file edits as
//! SEARCH/REPLACE blocks, shell commands as fenced `run` blocks). GPUI-independent.
mod client;
mod context;
mod images;
mod proposals;
mod stream;
mod timeinfo;
mod types;

pub use images::{decode_data_uri, fetch_image, sniff, FetchedImage, ImageKind, MAX_IMAGE_BYTES};
pub use client::{check_server, list_models, spawn_chat, ChatHandle};
pub use context::{mcp_prompt, McpToolDesc, build_context, estimate_tokens, system_prompt, trim_history, ContextInput, DiagLine, SelectionInfo};
pub use proposals::{
    apply_edit, locate_edit, parse_response, resolve_in_workspace, unified_diff, DiffKind, DiffLine, Parsed,
    Proposal, ProposalError, Segment, ToolCall,
};
pub use stream::{parse_ollama_line, parse_sse_line, LineBuffer, Piece};
pub use timeinfo::time_report;
pub use types::{AgentError, ApiKind, ChatEvent, ChatRequest, Endpoint, Message, Role};
