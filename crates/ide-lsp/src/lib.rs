//! Language Server Protocol client: lifecycle, document sync, diagnostics, hover, definition and
//! completion. Transport and protocol state live here, independent of any GUI code.
mod client;
mod edits;
mod sync;
mod uri;

pub use client::{
    decode_semantic_tokens, ColorInfo, Completion, Diagnostic, FoldingRange, FormatOptions, SemanticToken, SemanticTokens, LanguageService, LspClient, LspError, LspEvent, Location, Severity,
};
pub use edits::{apply_edits, FileEdits, LspTextEdit};
pub use sync::DocumentSync;
pub use uri::{path_to_uri, uri_str_to_path, uri_to_path};

/// Client lifecycle as seen by the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientState {
    Initializing,
    Ready,
    ShuttingDown,
    Stopped,
}
