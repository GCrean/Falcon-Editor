use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ide_transport::{Connection, TransportError};
use lsp_types::{
    CompletionResponse, CompletionTextEdit, GotoDefinitionResponse, Hover, HoverContents,
    InitializeResult, MarkedString, PublishDiagnosticsParams, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextDocumentSyncSaveOptions,
};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

use crate::sync::DocumentSync;
use crate::uri::{path_to_uri, uri_to_path};
use crate::{ClientState, LspTextEdit};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const INIT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum LspError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error("language server disconnected")]
    Disconnected,
    #[error("request '{0}' timed out")]
    Timeout(String),
    #[error("server error {code}: {message}")]
    Server { code: i64, message: String },
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("{0} cannot be sent to a language server (needs an absolute path)")]
    BadPath(PathBuf),
    #[error("the language server does not support {0}")]
    Unsupported(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

/// A diagnostic with LSP-native (0-based, UTF-16) positions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub start_line: u32,
    pub start_col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub severity: Severity,
    pub message: String,
    pub source: Option<String>,
    pub code: Option<String>,
    /// Tagged `Unnecessary` (unused or unreachable code): the editor fades it.
    pub unnecessary: bool,
}

impl Diagnostic {
    /// Unnecessary code that is not also an error: shown only as faded text, not as a problem.
    pub fn is_fade_only(&self) -> bool {
        self.unnecessary && self.severity != Severity::Error
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub path: PathBuf,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub label: String,
    pub detail: Option<String>,
    pub insert_text: String,
    /// Range to replace (start_line, start_col, end_line, end_col), UTF-16, when the server gave one.
    pub replace: Option<(u32, u32, u32, u32)>,
}

/// A foldable region: `start_line..=end_line` (0-based). With whole-line folding the first line stays
/// visible and the rest collapses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldingRange {
    pub start_line: u32,
    pub end_line: u32,
    /// `comment`, `imports`, `region` or nothing.
    pub kind: Option<String>,
}

/// A colour literal found in a document, with LSP-native (0-based, UTF-16) positions and channels in `0.0..=1.0`.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorInfo {
    pub start_line: u32,
    pub start_col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub alpha: f32,
}

/// One semantic token with LSP-native positions: 0-based line, UTF-16 start column and length. `token_type`
/// indexes [`SemanticTokens::types`]; `modifiers` is a bit set over [`SemanticTokens::modifiers`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SemanticToken {
    pub line: u32,
    pub start: u32,
    pub length: u32,
    pub token_type: u32,
    pub modifiers: u32,
}

/// The semantic tokens of a document, ordered by position, with the server's legend.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SemanticTokens {
    pub types: Vec<String>,
    pub modifiers: Vec<String>,
    pub tokens: Vec<SemanticToken>,
}

/// Decode the `relative` token encoding: five integers per token (line delta, start delta - relative to the
/// previous token when on the same line - length, type, modifiers). A trailing partial group is ignored.
pub fn decode_semantic_tokens(data: &[u32]) -> Vec<SemanticToken> {
    let (mut line, mut start) = (0u32, 0u32);
    data.chunks_exact(5)
        .map(|c| {
            line = line.saturating_add(c[0]);
            start = if c[0] == 0 { start.saturating_add(c[1]) } else { c[1] };
            SemanticToken { line, start, length: c[2], token_type: c[3], modifiers: c[4] }
        })
        .collect()
}

/// How the server should lay text out when formatting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatOptions {
    pub tab_size: u32,
    pub insert_spaces: bool,
}

impl FormatOptions {
    fn to_json(self) -> Value {
        json!({"tabSize": self.tab_size, "insertSpaces": self.insert_spaces})
    }
}

/// What the server offers for `textDocument/semanticTokens`.
#[derive(Clone, Debug)]
struct SemanticSupport {
    types: Vec<String>,
    modifiers: Vec<String>,
    full: bool,
    delta: bool,
    range: bool,
}

/// One edit of the flat token array in a `full/delta` answer: replace `delete_count` integers at `start`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SemanticEdit {
    start: usize,
    delete_count: usize,
    data: Vec<u32>,
}

fn parse_semantic_edits(edits: &[Value]) -> Vec<SemanticEdit> {
    edits
        .iter()
        .map(|e| SemanticEdit {
            start: e.get("start").and_then(Value::as_u64).unwrap_or(0) as usize,
            delete_count: e.get("deleteCount").and_then(Value::as_u64).unwrap_or(0) as usize,
            data: e.get("data").and_then(Value::as_array).map(|a| a.iter().filter_map(|n| n.as_u64().map(|n| n as u32)).collect()).unwrap_or_default(),
        })
        .collect()
}

/// Apply a delta to the previous token array. The edits all refer to the array as it was, so they are
/// applied from the back. `false` (nothing changed) when an edit does not fit.
fn apply_semantic_edits(data: &mut Vec<u32>, mut edits: Vec<SemanticEdit>) -> bool {
    if edits.iter().any(|e| e.start.saturating_add(e.delete_count) > data.len()) {
        return false;
    }
    edits.sort_by(|a, b| b.start.cmp(&a.start));
    for e in edits {
        data.splice(e.start..e.start + e.delete_count, e.data);
    }
    true
}

/// The `data` of a `SemanticTokens` answer (`null` and a missing field are no tokens).
fn token_data(answer: &Value) -> Result<Vec<u32>, LspError> {
    match answer.get("data") {
        Some(d) => serde_json::from_value(d.clone()).map_err(|e| LspError::Protocol(e.to_string())),
        None => Ok(Vec::new()),
    }
}

fn text_edits(answer: Value) -> Result<Vec<LspTextEdit>, LspError> {
    let list: Option<Vec<lsp_types::TextEdit>> = serde_json::from_value(answer).map_err(|e| LspError::Protocol(e.to_string()))?;
    Ok(list
        .unwrap_or_default()
        .into_iter()
        .map(|e| LspTextEdit {
            start_line: e.range.start.line,
            start_col: e.range.start.character,
            end_line: e.range.end.line,
            end_col: e.range.end.character,
            new_text: e.new_text,
        })
        .collect())
}

#[derive(Clone, Debug, PartialEq)]
pub enum LspEvent {
    Diagnostics { path: PathBuf, diagnostics: Vec<Diagnostic> },
    /// The server's semantic tokens changed (`workspace/semanticTokens/refresh`): ask for them again.
    RefreshSemanticTokens,
    Log(String),
    State(ClientState),
}

/// Language features behind a trait so UI code and tests can substitute implementations.
#[allow(async_fn_in_trait)]
pub trait LanguageService {
    async fn hover(&self, path: &Path, line: u32, col: u32) -> Result<Option<String>, LspError>;
    async fn definition(&self, path: &Path, line: u32, col: u32) -> Result<Vec<Location>, LspError>;
    async fn completion(&self, path: &Path, line: u32, col: u32) -> Result<Vec<Completion>, LspError>;
}

type Pending = HashMap<i64, oneshot::Sender<Result<Value, LspError>>>;

struct Shared {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    pending: Mutex<Pending>,
    state: Mutex<ClientState>,
    events: mpsc::UnboundedSender<LspEvent>,
    next_id: AtomicI64,
    root_uri: String,
    root_name: String,
    /// The server's `init_options`, also what it gets when it asks for `workspace/configuration`.
    settings: Option<Value>,
}

impl Shared {
    /// The part of the configured options a `workspace/configuration` item asks for (`a.b` walks into objects).
    fn configuration_for(&self, section: Option<&str>) -> Value {
        let Some(settings) = &self.settings else { return Value::Null };
        match section.filter(|s| !s.is_empty()) {
            None => settings.clone(),
            Some(path) => path.split('.').try_fold(settings, |v, key| v.get(key)).cloned().unwrap_or(Value::Null),
        }
    }

    fn send(&self, v: Value) -> Result<(), LspError> {
        let bytes = serde_json::to_vec(&v).map_err(|e| LspError::Protocol(e.to_string()))?;
        self.tx.send(bytes).map_err(|_| LspError::Disconnected)
    }

    fn set_state(&self, state: ClientState) {
        let mut cur = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *cur != state {
            *cur = state;
            let _ = self.events.send(LspEvent::State(state));
        }
    }

    fn state(&self) -> ClientState {
        *self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fail_all_pending(&self) {
        let drained: Vec<_> = self.pending.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
        for (_, tx) in drained {
            let _ = tx.send(Err(LspError::Disconnected));
        }
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, LspError> {
        if self.state() == ClientState::Stopped {
            return Err(LspError::Disconnected);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        if let Err(e) = self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})) {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(LspError::Disconnected),
            Err(_) => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(LspError::Timeout(method.to_string()))
            }
        }
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), LspError> {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    fn reply(&self, id: Value, result: Result<Value, (i64, String)>) {
        let msg = match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err((code, message)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
        };
        let _ = self.send(msg);
    }

    /// Requests the server initiates; answering them keeps real servers from stalling.
    fn handle_server_request(&self, id: Value, method: &str, params: Value) {
        let result = match method {
            "workspace/configuration" => {
                let items = params.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
                Ok(Value::Array(items.iter().map(|i| self.configuration_for(i.get("section").and_then(Value::as_str))).collect()))
            }
            "workspace/workspaceFolders" => Ok(json!([{"uri": self.root_uri, "name": self.root_name}])),
            "client/registerCapability" | "client/unregisterCapability" | "window/workDoneProgress/create"
            | "window/showMessageRequest" | "window/showDocument" => {
                if method == "window/showDocument" {
                    Ok(json!({"success": false}))
                } else {
                    Ok(Value::Null)
                }
            }
            "workspace/semanticTokens/refresh" => {
                let _ = self.events.send(LspEvent::RefreshSemanticTokens);
                Ok(Value::Null)
            }
            "workspace/applyEdit" => Ok(json!({"applied": false, "failureReason": "not supported by this client"})),
            other => Err((-32601, format!("method not found: {other}"))),
        };
        self.reply(id, result);
    }

    fn handle_notification(&self, method: &str, params: Value) {
        match method {
            "textDocument/publishDiagnostics" => match serde_json::from_value::<PublishDiagnosticsParams>(params) {
                Ok(p) => {
                    if let Some(path) = uri_to_path(&p.uri) {
                        let diagnostics = p.diagnostics.into_iter().map(convert_diagnostic).collect();
                        let _ = self.events.send(LspEvent::Diagnostics { path, diagnostics });
                    }
                }
                Err(e) => tracing::warn!("bad publishDiagnostics: {e}"),
            },
            "window/logMessage" | "window/showMessage" => {
                if let Some(text) = params.get("message").and_then(Value::as_str) {
                    let _ = self.events.send(LspEvent::Log(text.to_string()));
                }
            }
            _ => {}
        }
    }

    fn dispatch(&self, raw: &[u8]) {
        let Ok(mut msg) = serde_json::from_slice::<Value>(raw) else {
            tracing::warn!("ignoring non-JSON message from language server");
            return;
        };
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).map(str::to_string);
        let params = msg.get_mut("params").map(Value::take).unwrap_or(Value::Null);
        match (id, method) {
            (Some(id), Some(method)) => self.handle_server_request(id, &method, params),
            (None, Some(method)) => self.handle_notification(&method, params),
            (Some(id), None) => {
                let Some(id) = id.as_i64() else { return };
                let Some(tx) = self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) else { return };
                let result = match msg.get("error") {
                    Some(err) => Err(LspError::Server {
                        code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
                        message: err.get("message").and_then(Value::as_str).unwrap_or("").to_string(),
                    }),
                    None => Ok(msg.get_mut("result").map(Value::take).unwrap_or(Value::Null)),
                };
                let _ = tx.send(result);
            }
            (None, None) => {}
        }
    }
}

fn convert_diagnostic(d: lsp_types::Diagnostic) -> Diagnostic {
    use lsp_types::DiagnosticSeverity as S;
    Diagnostic {
        start_line: d.range.start.line,
        start_col: d.range.start.character,
        end_line: d.range.end.line,
        end_col: d.range.end.character,
        severity: match d.severity {
            Some(S::WARNING) => Severity::Warning,
            Some(S::INFORMATION) => Severity::Info,
            Some(S::HINT) => Severity::Hint,
            _ => Severity::Error,
        },
        message: d.message,
        source: d.source,
        unnecessary: d.tags.is_some_and(|t| t.contains(&lsp_types::DiagnosticTag::UNNECESSARY)),
        code: d.code.map(|c| match c {
            lsp_types::NumberOrString::Number(n) => n.to_string(),
            lsp_types::NumberOrString::String(s) => s,
        }),
    }
}

pub struct LspClient {
    shared: Arc<Shared>,
    docs: Mutex<DocumentSync>,
    sync_kind: TextDocumentSyncKind,
    save_includes_text: bool,
    folding: bool,
    colors: bool,
    semantic: Option<SemanticSupport>,
    formatting: bool,
    range_formatting: bool,
    /// Per document: the result id and flat token array of the last answer, for `full/delta`.
    token_cache: Mutex<HashMap<String, (String, Vec<u32>)>>,
    conn: Mutex<Connection>,
}

impl LspClient {
    /// Perform the `initialize` / `initialized` handshake over `conn`. Events (diagnostics, logs,
    /// state changes) are delivered on `events`.
    pub async fn start(conn: Connection, root: &Path, events: mpsc::UnboundedSender<LspEvent>) -> Result<Arc<LspClient>, LspError> {
        Self::start_with_options(conn, root, events, None).await
    }

    /// Like [`LspClient::start`], handing the server `init_options` as `initializationOptions` (and as the answer
    /// to its `workspace/configuration` requests).
    pub async fn start_with_options(
        mut conn: Connection,
        root: &Path,
        events: mpsc::UnboundedSender<LspEvent>,
        init_options: Option<Value>,
    ) -> Result<Arc<LspClient>, LspError> {
        let root_uri = path_to_uri(root).ok_or_else(|| LspError::BadPath(root.to_path_buf()))?;
        let root_name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "workspace".into());
        let shared = Arc::new(Shared {
            tx: conn.outgoing.clone(),
            pending: Mutex::new(HashMap::new()),
            state: Mutex::new(ClientState::Initializing),
            events: events.clone(),
            next_id: AtomicI64::new(1),
            root_uri: root_uri.as_str().to_string(),
            root_name: root_name.clone(),
            settings: init_options.clone(),
        });

        let mut incoming = conn.take_incoming();
        let reader = shared.clone();
        tokio::spawn(async move {
            while let Some(raw) = incoming.recv().await {
                reader.dispatch(&raw);
            }
            reader.fail_all_pending();
            reader.set_state(ClientState::Stopped);
        });
        let mut stderr = conn.take_stderr();
        let log_events = events.clone();
        tokio::spawn(async move {
            while let Some(line) = stderr.recv().await {
                let _ = log_events.send(LspEvent::Log(line));
            }
        });

        let mut params = json!({
            "processId": std::process::id(),
            "clientInfo": {"name": "falcon-editor", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": shared.root_uri,
            "workspaceFolders": [{"uri": shared.root_uri, "name": root_name}],
            "capabilities": {
                "workspace": {"workspaceFolders": true, "configuration": true, "semanticTokens": {"refreshSupport": true}},
                "textDocument": {
                    "synchronization": {"didSave": true, "dynamicRegistration": false},
                    "publishDiagnostics": {"relatedInformation": false, "tagSupport": {"valueSet": [1]}},
                    "hover": {"contentFormat": ["markdown", "plaintext"]},
                    "definition": {"linkSupport": true},
                    "declaration": {"linkSupport": true},
                    "typeDefinition": {"linkSupport": true},
                    "implementation": {"linkSupport": true},
                    "references": {},
                    "formatting": {"dynamicRegistration": false},
                    "rangeFormatting": {"dynamicRegistration": false},
                    "foldingRange": {"dynamicRegistration": false, "lineFoldingOnly": true, "rangeLimit": 5000},
                    "colorProvider": {"dynamicRegistration": false},
                    "semanticTokens": {
                        "dynamicRegistration": false,
                        "requests": {"range": true, "full": {"delta": true}},
                        "tokenTypes": [
                            "namespace", "type", "class", "enum", "interface", "struct", "typeParameter", "parameter", "variable",
                            "property", "enumMember", "event", "function", "method", "macro", "keyword", "modifier", "comment",
                            "string", "number", "regexp", "operator", "decorator"
                        ],
                        "tokenModifiers": [
                            "declaration", "definition", "readonly", "static", "deprecated", "abstract", "async", "modification",
                            "documentation", "defaultLibrary"
                        ],
                        "formats": ["relative"],
                        "overlappingTokenSupport": false,
                        "multilineTokenSupport": false
                    },
                    "rename": {"prepareSupport": false},
                    "completion": {"completionItem": {"snippetSupport": false, "documentationFormat": ["plaintext"]}}
                },
                "general": {"positionEncodings": ["utf-16"]}
            }
        });
        if let Some(options) = init_options {
            params["initializationOptions"] = options;
        }
        let init = match shared.request("initialize", params, INIT_TIMEOUT).await {
            Ok(v) => v,
            Err(e) => {
                conn.kill();
                return Err(e);
            }
        };
        // A provider is on when it is `true` or an options/registration object.
        let provides = |name: &str| init.pointer(&format!("/capabilities/{name}")).is_some_and(|v| !v.is_null() && v != &Value::Bool(false));
        let (folding, colors) = (provides("foldingRangeProvider"), provides("colorProvider"));
        let names = |path: &str| -> Vec<String> {
            init.pointer(path).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
        };
        let on = |v: Option<&Value>| v.is_some_and(|v| !v.is_null() && v != &Value::Bool(false));
        let tokens = |path: &str| init.pointer(&format!("/capabilities/semanticTokensProvider{path}"));
        let semantic = tokens("").filter(|v| v.is_object()).map(|_| SemanticSupport {
            types: names("/capabilities/semanticTokensProvider/legend/tokenTypes"),
            modifiers: names("/capabilities/semanticTokensProvider/legend/tokenModifiers"),
            full: on(tokens("/full")),
            delta: tokens("/full/delta") == Some(&Value::Bool(true)),
            range: on(tokens("/range")),
        });
        let semantic = semantic.filter(|s| s.full || s.range);
        let (formatting, range_formatting) = (provides("documentFormattingProvider"), provides("documentRangeFormattingProvider"));
        let result: InitializeResult = serde_json::from_value(init).map_err(|e| {
            conn.kill();
            LspError::Protocol(format!("bad initialize result: {e}"))
        })?;
        shared.notify("initialized", json!({}))?;
        shared.set_state(ClientState::Ready);

        let (sync_kind, save_includes_text) = match result.capabilities.text_document_sync {
            Some(TextDocumentSyncCapability::Kind(k)) => (k, false),
            Some(TextDocumentSyncCapability::Options(o)) => (
                o.change.unwrap_or(TextDocumentSyncKind::NONE),
                matches!(o.save, Some(TextDocumentSyncSaveOptions::SaveOptions(s)) if s.include_text == Some(true)),
            ),
            None => (TextDocumentSyncKind::NONE, false),
        };
        Ok(Arc::new(LspClient { shared, docs: Mutex::new(DocumentSync::default()), sync_kind, save_includes_text,
            folding,
            colors,
            semantic,
            formatting,
            range_formatting,
            token_cache: Mutex::new(HashMap::new()),
            conn: Mutex::new(conn),
        }))
    }

    pub fn state(&self) -> ClientState {
        self.shared.state()
    }

    /// Whether the server answers `textDocument/foldingRange`.
    pub fn supports_folding(&self) -> bool {
        self.folding
    }

    /// Whether the server answers `textDocument/documentColor`.
    pub fn supports_colors(&self) -> bool {
        self.colors
    }

    /// Whether the server answers `textDocument/semanticTokens/full`.
    pub fn supports_semantic_tokens(&self) -> bool {
        self.semantic.is_some()
    }

    /// Whether the server answers `textDocument/semanticTokens/range`.
    pub fn supports_semantic_range(&self) -> bool {
        self.semantic.as_ref().is_some_and(|s| s.range)
    }

    /// Whether the server answers `textDocument/formatting`.
    pub fn supports_formatting(&self) -> bool {
        self.formatting
    }

    /// Whether the server answers `textDocument/rangeFormatting`.
    pub fn supports_range_formatting(&self) -> bool {
        self.range_formatting
    }

    fn docs(&self) -> std::sync::MutexGuard<'_, DocumentSync> {
        self.docs.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn doc_uri(path: &Path) -> Result<lsp_types::Uri, LspError> {
        path_to_uri(path).ok_or_else(|| LspError::BadPath(path.to_path_buf()))
    }

    pub fn did_open(&self, path: &Path, language_id: &str, text: &str) -> Result<(), LspError> {
        let uri = Self::doc_uri(path)?;
        let Some(version) = self.docs().open(uri.as_str()) else {
            return self.did_change(path, text); // already open: treat as a content update
        };
        self.token_cache().remove(uri.as_str());
        self.docs().set_text(uri.as_str(), text);
        self.shared.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri.as_str(), "languageId": language_id, "version": version, "text": text}}),
        )
    }

    /// Tell the server about the new text: only the edited range when the server takes incremental changes,
    /// else the full text. Ignored when the document is not open or the server wants no changes.
    pub fn did_change(&self, path: &Path, text: &str) -> Result<(), LspError> {
        let uri = Self::doc_uri(path)?;
        if self.sync_kind == TextDocumentSyncKind::NONE {
            return Ok(());
        }
        let (version, change) = {
            let mut docs = self.docs();
            if !docs.is_open(uri.as_str()) {
                return Ok(());
            }
            let old = docs.set_text(uri.as_str(), text);
            let change = match (self.sync_kind == TextDocumentSyncKind::INCREMENTAL, old) {
                (true, Some(old)) => match crate::sync::text_change(&old, text) {
                    Some(c) => Some(json!({
                        "range": {"start": {"line": c.start.0, "character": c.start.1}, "end": {"line": c.end.0, "character": c.end.1}},
                        "text": c.text,
                    })),
                    None => return Ok(()), // nothing changed
                },
                _ => None,
            };
            (docs.change(uri.as_str()).unwrap_or(1), change)
        };
        self.shared.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri.as_str(), "version": version}, "contentChanges": [change.unwrap_or_else(|| json!({"text": text}))]}),
        )
    }

    pub fn did_save(&self, path: &Path, text: &str) -> Result<(), LspError> {
        let uri = Self::doc_uri(path)?;
        if !self.docs().is_open(uri.as_str()) {
            return Ok(());
        }
        let mut params = json!({"textDocument": {"uri": uri.as_str()}});
        if self.save_includes_text {
            params["text"] = json!(text);
        }
        self.shared.notify("textDocument/didSave", params)
    }

    pub fn did_close(&self, path: &Path) -> Result<(), LspError> {
        let uri = Self::doc_uri(path)?;
        if !self.docs().close(uri.as_str()) {
            return Ok(());
        }
        self.token_cache().remove(uri.as_str());
        self.shared.notify("textDocument/didClose", json!({"textDocument": {"uri": uri.as_str()}}))
    }

    pub fn is_open(&self, path: &Path) -> bool {
        path_to_uri(path).is_some_and(|u| self.docs().is_open(u.as_str()))
    }

    fn position_params(path: &Path, line: u32, col: u32) -> Result<Value, LspError> {
        let uri = Self::doc_uri(path)?;
        Ok(json!({"textDocument": {"uri": uri.as_str()}, "position": {"line": line, "character": col}}))
    }

    /// Orderly shutdown: `shutdown` request, `exit` notification, then terminate the process.
    pub async fn shutdown(&self) {
        if self.state() == ClientState::Stopped {
            return;
        }
        self.shared.set_state(ClientState::ShuttingDown);
        let _ = self.shared.request("shutdown", Value::Null, Duration::from_secs(5)).await;
        let _ = self.shared.notify("exit", Value::Null);
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.conn.lock().unwrap_or_else(|e| e.into_inner()).kill();
        self.shared.fail_all_pending();
        self.docs().clear();
        self.shared.set_state(ClientState::Stopped);
    }
}

impl LanguageService for LspClient {
    async fn hover(&self, path: &Path, line: u32, col: u32) -> Result<Option<String>, LspError> {
        let v = self.shared.request("textDocument/hover", Self::position_params(path, line, col)?, REQUEST_TIMEOUT).await?;
        let hover: Option<Hover> = serde_json::from_value(v).map_err(|e| LspError::Protocol(e.to_string()))?;
        Ok(hover.map(|h| hover_text(h.contents)).filter(|t| !t.trim().is_empty()))
    }

    async fn definition(&self, path: &Path, line: u32, col: u32) -> Result<Vec<Location>, LspError> {
        let v = self.shared.request("textDocument/definition", Self::position_params(path, line, col)?, REQUEST_TIMEOUT).await?;
        let resp: Option<GotoDefinitionResponse> = serde_json::from_value(v).map_err(|e| LspError::Protocol(e.to_string()))?;
        let loc = |uri: &lsp_types::Uri, pos: lsp_types::Position| {
            uri_to_path(uri).map(|path| Location { path, line: pos.line, col: pos.character })
        };
        Ok(match resp {
            None => Vec::new(),
            Some(GotoDefinitionResponse::Scalar(l)) => loc(&l.uri, l.range.start).into_iter().collect(),
            Some(GotoDefinitionResponse::Array(ls)) => ls.iter().filter_map(|l| loc(&l.uri, l.range.start)).collect(),
            Some(GotoDefinitionResponse::Link(ls)) => {
                ls.iter().filter_map(|l| loc(&l.target_uri, l.target_selection_range.start)).collect()
            }
        })
    }

    async fn completion(&self, path: &Path, line: u32, col: u32) -> Result<Vec<Completion>, LspError> {
        let v = self.shared.request("textDocument/completion", Self::position_params(path, line, col)?, REQUEST_TIMEOUT).await?;
        let resp: Option<CompletionResponse> = serde_json::from_value(v).map_err(|e| LspError::Protocol(e.to_string()))?;
        let items = match resp {
            None => Vec::new(),
            Some(CompletionResponse::Array(items)) => items,
            Some(CompletionResponse::List(list)) => list.items,
        };
        Ok(items
            .into_iter()
            .map(|item| {
                let (replace, text) = match item.text_edit {
                    Some(CompletionTextEdit::Edit(e)) => (Some(range_tuple(e.range)), e.new_text),
                    Some(CompletionTextEdit::InsertAndReplace(e)) => (Some(range_tuple(e.replace)), e.new_text),
                    None => (None, item.insert_text.unwrap_or_else(|| item.label.clone())),
                };
                Completion { label: item.label, detail: item.detail, insert_text: text, replace }
            })
            .collect())
    }
}

impl LspClient {
    /// `textDocument/declaration`, `typeDefinition` or `implementation`: same shape as definition.
    async fn goto_like(&self, method: &str, path: &Path, line: u32, col: u32) -> Result<Vec<Location>, LspError> {
        let v = self.shared.request(method, Self::position_params(path, line, col)?, REQUEST_TIMEOUT).await?;
        let resp: Option<GotoDefinitionResponse> = serde_json::from_value(v).map_err(|e| LspError::Protocol(e.to_string()))?;
        let loc = |uri: &lsp_types::Uri, pos: lsp_types::Position| {
            uri_to_path(uri).map(|path| Location { path, line: pos.line, col: pos.character })
        };
        Ok(match resp {
            None => Vec::new(),
            Some(GotoDefinitionResponse::Scalar(l)) => loc(&l.uri, l.range.start).into_iter().collect(),
            Some(GotoDefinitionResponse::Array(ls)) => ls.iter().filter_map(|l| loc(&l.uri, l.range.start)).collect(),
            Some(GotoDefinitionResponse::Link(ls)) => {
                ls.iter().filter_map(|l| loc(&l.target_uri, l.target_selection_range.start)).collect()
            }
        })
    }

    pub async fn declaration(&self, path: &Path, line: u32, col: u32) -> Result<Vec<Location>, LspError> {
        self.goto_like("textDocument/declaration", path, line, col).await
    }

    pub async fn type_definition(&self, path: &Path, line: u32, col: u32) -> Result<Vec<Location>, LspError> {
        self.goto_like("textDocument/typeDefinition", path, line, col).await
    }

    pub async fn implementation(&self, path: &Path, line: u32, col: u32) -> Result<Vec<Location>, LspError> {
        self.goto_like("textDocument/implementation", path, line, col).await
    }

    /// `textDocument/foldingRange`. Ranges that do not span at least two lines are dropped.
    pub async fn folding_ranges(&self, path: &Path) -> Result<Vec<FoldingRange>, LspError> {
        let params = json!({"textDocument": {"uri": Self::doc_uri(path)?.as_str()}});
        let v = self.shared.request("textDocument/foldingRange", params, REQUEST_TIMEOUT).await?;
        let list: Option<Vec<lsp_types::FoldingRange>> = serde_json::from_value(v).map_err(|e| LspError::Protocol(e.to_string()))?;
        Ok(list
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.end_line > r.start_line)
            .map(|r| FoldingRange {
                start_line: r.start_line,
                end_line: r.end_line,
                kind: r.kind.map(|k| match k {
                    lsp_types::FoldingRangeKind::Comment => "comment".to_string(),
                    lsp_types::FoldingRangeKind::Imports => "imports".to_string(),
                    lsp_types::FoldingRangeKind::Region => "region".to_string(),
                }),
            })
            .collect())
    }

    /// The semantic tokens of the whole document: `full/delta` against the previous answer when the server
    /// supports it, else `full`, else (a range-only server) one `range` request over the entire document.
    pub async fn semantic_tokens(&self, path: &Path) -> Result<SemanticTokens, LspError> {
        let Some(support) = self.semantic.clone() else { return Ok(SemanticTokens::default()) };
        let uri = Self::doc_uri(path)?.as_str().to_string();
        if !support.full {
            let lines = self.docs().line_count(&uri).unwrap_or(0) as u32;
            return self.semantic_tokens_range(path, 0, lines.saturating_add(1)).await;
        }
        let previous = if support.delta { self.token_cache().get(&uri).cloned() } else { None };
        let data = match previous {
            Some((result_id, mut old)) => {
                let params = json!({"textDocument": {"uri": uri}, "previousResultId": result_id});
                match self.shared.request("textDocument/semanticTokens/full/delta", params, REQUEST_TIMEOUT).await {
                    Ok(v) => match v.get("edits").and_then(Value::as_array) {
                        // A delta: edits to the previous flat array.
                        Some(edits) if apply_semantic_edits(&mut old, parse_semantic_edits(edits)) => {
                            self.remember_tokens(&uri, v.get("resultId"), &old);
                            old
                        }
                        // The server sent whole tokens instead (allowed), or a delta that does not fit: start over.
                        Some(_) => self.fetch_full_tokens(&uri).await?,
                        None => self.store_tokens(&uri, &v)?,
                    },
                    // The server no longer knows the result id: ask for everything.
                    Err(LspError::Server { .. }) => self.fetch_full_tokens(&uri).await?,
                    Err(e) => return Err(e),
                }
            }
            None => self.fetch_full_tokens(&uri).await?,
        };
        Ok(SemanticTokens { types: support.types.clone(), modifiers: support.modifiers.clone(), tokens: decode_semantic_tokens(&data) })
    }

    /// `textDocument/semanticTokens/range` for lines `start_line..end_line`: quick colours for a window of a big file.
    pub async fn semantic_tokens_range(&self, path: &Path, start_line: u32, end_line: u32) -> Result<SemanticTokens, LspError> {
        let Some(support) = self.semantic.clone().filter(|s| s.range) else { return Ok(SemanticTokens::default()) };
        let params = json!({
            "textDocument": {"uri": Self::doc_uri(path)?.as_str()},
            "range": {"start": {"line": start_line, "character": 0}, "end": {"line": end_line, "character": 0}},
        });
        let v = self.shared.request("textDocument/semanticTokens/range", params, REQUEST_TIMEOUT).await?;
        Ok(SemanticTokens { types: support.types.clone(), modifiers: support.modifiers.clone(), tokens: decode_semantic_tokens(&token_data(&v)?) })
    }

    fn token_cache(&self) -> std::sync::MutexGuard<'_, HashMap<String, (String, Vec<u32>)>> {
        self.token_cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keep the answer for the next `full/delta` request (only when the server gave a result id).
    fn remember_tokens(&self, uri: &str, result_id: Option<&Value>, data: &[u32]) {
        match result_id.and_then(Value::as_str) {
            Some(id) => self.token_cache().insert(uri.to_string(), (id.to_string(), data.to_vec())),
            None => self.token_cache().remove(uri),
        };
    }

    fn store_tokens(&self, uri: &str, answer: &Value) -> Result<Vec<u32>, LspError> {
        let data = token_data(answer)?;
        self.remember_tokens(uri, answer.get("resultId"), &data);
        Ok(data)
    }

    async fn fetch_full_tokens(&self, uri: &str) -> Result<Vec<u32>, LspError> {
        let v = self.shared.request("textDocument/semanticTokens/full", json!({"textDocument": {"uri": uri}}), REQUEST_TIMEOUT).await?;
        self.store_tokens(uri, &v)
    }

    /// `textDocument/formatting`: the edits that format the whole document.
    pub async fn format_document(&self, path: &Path, options: FormatOptions) -> Result<Vec<LspTextEdit>, LspError> {
        if !self.formatting {
            return Err(LspError::Unsupported("formatting"));
        }
        let params = json!({"textDocument": {"uri": Self::doc_uri(path)?.as_str()}, "options": options.to_json()});
        let v = self.shared.request("textDocument/formatting", params, REQUEST_TIMEOUT).await?;
        text_edits(v)
    }

    /// `textDocument/rangeFormatting`: the edits that format `range` = (start line, start column, end line, end column).
    pub async fn format_range(&self, path: &Path, range: (u32, u32, u32, u32), options: FormatOptions) -> Result<Vec<LspTextEdit>, LspError> {
        if !self.range_formatting {
            return Err(LspError::Unsupported("formatting a selection"));
        }
        let (sl, sc, el, ec) = range;
        let params = json!({
            "textDocument": {"uri": Self::doc_uri(path)?.as_str()},
            "range": {"start": {"line": sl, "character": sc}, "end": {"line": el, "character": ec}},
            "options": options.to_json(),
        });
        let v = self.shared.request("textDocument/rangeFormatting", params, REQUEST_TIMEOUT).await?;
        text_edits(v)
    }

    /// `textDocument/documentColor`: the colour literals of the document.
    pub async fn document_colors(&self, path: &Path) -> Result<Vec<ColorInfo>, LspError> {
        let params = json!({"textDocument": {"uri": Self::doc_uri(path)?.as_str()}});
        let v = self.shared.request("textDocument/documentColor", params, REQUEST_TIMEOUT).await?;
        let list: Option<Vec<lsp_types::ColorInformation>> = serde_json::from_value(v).map_err(|e| LspError::Protocol(e.to_string()))?;
        Ok(list
            .unwrap_or_default()
            .into_iter()
            .map(|c| ColorInfo {
                start_line: c.range.start.line,
                start_col: c.range.start.character,
                end_line: c.range.end.line,
                end_col: c.range.end.character,
                red: c.color.red,
                green: c.color.green,
                blue: c.color.blue,
                alpha: c.color.alpha,
            })
            .collect())
    }

    pub async fn references(&self, path: &Path, line: u32, col: u32) -> Result<Vec<Location>, LspError> {
        let mut params = Self::position_params(path, line, col)?;
        params["context"] = json!({"includeDeclaration": true});
        let v = self.shared.request("textDocument/references", params, REQUEST_TIMEOUT).await?;
        let list: Option<Vec<lsp_types::Location>> = serde_json::from_value(v).map_err(|e| LspError::Protocol(e.to_string()))?;
        Ok(list
            .unwrap_or_default()
            .into_iter()
            .filter_map(|l| uri_to_path(&l.uri).map(|path| Location { path, line: l.range.start.line, col: l.range.start.character }))
            .collect())
    }

    /// `textDocument/rename`: the edits to apply, grouped by file. File create/rename/delete
    /// operations in the response are not supported and are ignored.
    pub async fn rename(&self, path: &Path, line: u32, col: u32, new_name: &str) -> Result<Vec<crate::FileEdits>, LspError> {
        let mut params = Self::position_params(path, line, col)?;
        params["newName"] = json!(new_name);
        let v = self.shared.request("textDocument/rename", params, REQUEST_TIMEOUT).await?;
        let edit: Option<lsp_types::WorkspaceEdit> = serde_json::from_value(v).map_err(|e| LspError::Protocol(e.to_string()))?;
        let Some(edit) = edit else { return Ok(Vec::new()) };
        let convert = |e: lsp_types::TextEdit| crate::LspTextEdit {
            start_line: e.range.start.line,
            start_col: e.range.start.character,
            end_line: e.range.end.line,
            end_col: e.range.end.character,
            new_text: e.new_text,
        };
        let mut files: Vec<crate::FileEdits> = Vec::new();
        let mut add = |uri: &lsp_types::Uri, edits: Vec<crate::LspTextEdit>| {
            if let Some(path) = uri_to_path(uri) {
                match files.iter_mut().find(|f| f.path == path) {
                    Some(f) => f.edits.extend(edits),
                    None => files.push(crate::FileEdits { path, edits }),
                }
            }
        };
        if let Some(changes) = edit.changes {
            for (uri, edits) in changes {
                add(&uri, edits.into_iter().map(convert).collect());
            }
        }
        match edit.document_changes {
            Some(lsp_types::DocumentChanges::Edits(list)) => {
                for doc in list {
                    let edits = doc
                        .edits
                        .into_iter()
                        .map(|e| match e {
                            lsp_types::OneOf::Left(t) => convert(t),
                            lsp_types::OneOf::Right(a) => convert(a.text_edit),
                        })
                        .collect();
                    add(&doc.text_document.uri, edits);
                }
            }
            Some(lsp_types::DocumentChanges::Operations(ops)) => {
                for op in ops {
                    if let lsp_types::DocumentChangeOperation::Edit(doc) = op {
                        let edits = doc
                            .edits
                            .into_iter()
                            .map(|e| match e {
                                lsp_types::OneOf::Left(t) => convert(t),
                                lsp_types::OneOf::Right(a) => convert(a.text_edit),
                            })
                            .collect();
                        add(&doc.text_document.uri, edits);
                    }
                }
            }
            None => {}
        }
        Ok(files)
    }
}

fn range_tuple(r: lsp_types::Range) -> (u32, u32, u32, u32) {
    (r.start.line, r.start.character, r.end.line, r.end.character)
}

fn hover_text(contents: HoverContents) -> String {
    let marked = |m: MarkedString| match m {
        MarkedString::String(s) => s,
        MarkedString::LanguageString(l) => format!("```{}\n{}\n```", l.language, l.value),
    };
    match contents {
        HoverContents::Scalar(m) => marked(m),
        HoverContents::Array(ms) => ms.into_iter().map(marked).collect::<Vec<_>>().join("\n\n"),
        HoverContents::Markup(m) => m.value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_transport::Connection;
    use tokio::io::duplex;

    /// A scripted in-memory language server.
    fn fake_server(mut server: Connection, crash_on_hover: bool) {
        tokio::spawn(async move {
            let send = |server: &Connection, v: Value| {
                let _ = server.outgoing.send(serde_json::to_vec(&v).unwrap());
            };
            while let Some(raw) = server.incoming.recv().await {
                let msg: Value = serde_json::from_slice(&raw).unwrap();
                let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_string();
                let id = msg.get("id").cloned();
                match (method.as_str(), id) {
                    ("initialize", Some(id)) => {
                        // Server-initiated request before the response: the client must answer it.
                        send(&server, json!({"jsonrpc":"2.0","id":"s1","method":"window/workDoneProgress/create","params":{"token":1}}));
                        send(&server, json!({"jsonrpc":"2.0","id":id,"result":{"capabilities":{
                            "textDocumentSync":{"openClose":true,"change":1,"save":{"includeText":true}},
                            "hoverProvider":true}}}));
                    }
                    ("textDocument/didOpen", None) => {
                        let uri = msg["params"]["textDocument"]["uri"].clone();
                        send(&server, json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{
                            "uri":uri,"diagnostics":[{"range":{"start":{"line":0,"character":1},"end":{"line":0,"character":4}},
                            "severity":2,"message":"watch out","source":"fake","code":"W1","tags":[1]}]}}));
                    }
                    ("textDocument/hover", Some(id)) => {
                        if crash_on_hover {
                            return; // drop the connection with the request in flight
                        }
                        send(&server, json!({"jsonrpc":"2.0","id":id,"result":{"contents":{"kind":"markdown","value":"**fn** foo"}}}));
                    }
                    ("textDocument/definition", Some(id)) => {
                        let uri = msg["params"]["textDocument"]["uri"].clone();
                        send(&server, json!({"jsonrpc":"2.0","id":id,"result":[{"targetUri":uri,
                            "targetRange":{"start":{"line":9,"character":0},"end":{"line":9,"character":5}},
                            "targetSelectionRange":{"start":{"line":9,"character":2},"end":{"line":9,"character":5}}}]}));
                    }
                    ("textDocument/completion", Some(id)) => {
                        send(&server, json!({"jsonrpc":"2.0","id":id,"result":{"isIncomplete":false,"items":[
                            {"label":"println!","detail":"macro","textEdit":{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":3}},"newText":"println!"}},
                            {"label":"plain"}]}}));
                    }
                    ("textDocument/foo", Some(id)) => {
                        send(&server, json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"nope"}}));
                    }
                    ("shutdown", Some(id)) => send(&server, json!({"jsonrpc":"2.0","id":id,"result":null})),
                    ("exit", None) => return,
                    _ => {}
                }
            }
        });
    }

    async fn connect(crash: bool) -> (Arc<LspClient>, mpsc::UnboundedReceiver<LspEvent>) {
        let (c2s_w, c2s_r) = duplex(1 << 16);
        let (s2c_w, s2c_r) = duplex(1 << 16);
        fake_server(Connection::new(c2s_r, s2c_w), crash);
        let client_conn = Connection::new(s2c_r, c2s_w);
        let (tx, rx) = mpsc::unbounded_channel();
        let root = std::env::temp_dir();
        (LspClient::start(client_conn, &root, tx).await.unwrap(), rx)
    }

    fn file() -> PathBuf {
        std::env::temp_dir().join("lsp-test-file.rs")
    }

    #[tokio::test]
    async fn handshake_sync_and_diagnostics() {
        let (client, mut events) = connect(false).await;
        assert_eq!(client.state(), ClientState::Ready);
        client.did_open(&file(), "rust", "let x = 1;").unwrap();
        assert!(client.is_open(&file()));
        loop {
            match tokio::time::timeout(Duration::from_secs(5), events.recv()).await.unwrap().unwrap() {
                LspEvent::Diagnostics { path, diagnostics } => {
                    assert_eq!(path, file());
                    assert_eq!(diagnostics.len(), 1);
                    let d = &diagnostics[0];
                    assert_eq!((d.start_col, d.end_col, d.severity), (1, 4, Severity::Warning));
                    assert_eq!(d.code.as_deref(), Some("W1"));
                    assert!(d.unnecessary);
                    break;
                }
                _ => continue,
            }
        }
        client.did_change(&file(), "let y = 2;").unwrap();
        client.did_save(&file(), "let y = 2;").unwrap();
        client.did_close(&file()).unwrap();
        assert!(!client.is_open(&file()));
        client.did_change(&file(), "ignored: closed").unwrap();
    }

    #[tokio::test]
    async fn features_hover_definition_completion() {
        let (client, _events) = connect(false).await;
        assert_eq!(client.hover(&file(), 0, 0).await.unwrap().as_deref(), Some("**fn** foo"));
        let defs = client.definition(&file(), 0, 0).await.unwrap();
        assert_eq!(defs, vec![Location { path: file(), line: 9, col: 2 }]);
        let items = client.completion(&file(), 0, 3).await.unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].replace, Some((0, 0, 0, 3)));
        assert_eq!(items[1].insert_text, "plain");
    }

    #[tokio::test]
    async fn server_errors_and_disconnects_are_reported() {
        let (client, mut events) = connect(true).await;
        let err = client.hover(&file(), 0, 0).await.unwrap_err();
        assert!(matches!(err, LspError::Disconnected), "{err:?}");
        let mut saw_stopped = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), events.recv()).await {
            saw_stopped |= ev == LspEvent::State(ClientState::Stopped);
            if saw_stopped {
                break;
            }
        }
        assert!(saw_stopped);
        assert!(matches!(client.hover(&file(), 0, 0).await, Err(LspError::Disconnected)));

        let (client, _e) = connect(false).await;
        let raw = client.shared.request("textDocument/foo", Value::Null, Duration::from_secs(5)).await;
        assert!(matches!(raw, Err(LspError::Server { code: -32601, .. })), "{raw:?}");
    }

    #[tokio::test]
    async fn shutdown_stops_the_client() {
        let (client, _events) = connect(false).await;
        client.shutdown().await;
        assert_eq!(client.state(), ClientState::Stopped);
        client.shutdown().await; // idempotent
    }

    #[test]
    fn semantic_tokens_decode_relative_positions() {
        // line 0: tokens at 2 and 2+5; line 3: a token at 4 (absolute, the previous start is not added); trailing junk ignored
        let data = [0, 2, 3, 1, 0, 0, 5, 4, 2, 3, 3, 4, 1, 0, 1, 7, 7];
        let t = decode_semantic_tokens(&data);
        assert_eq!(
            t,
            [
                SemanticToken { line: 0, start: 2, length: 3, token_type: 1, modifiers: 0 },
                SemanticToken { line: 0, start: 7, length: 4, token_type: 2, modifiers: 3 },
                SemanticToken { line: 3, start: 4, length: 1, token_type: 0, modifiers: 1 },
            ]
        );
        assert!(decode_semantic_tokens(&[]).is_empty());
    }

    #[test]
    fn semantic_deltas_apply_from_the_back_and_bad_ones_are_refused() {
        let mut data = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        // Both edits refer to the original array: replace [1,2) and delete [5,8) while inserting nothing.
        let edits = vec![
            SemanticEdit { start: 5, delete_count: 3, data: vec![] },
            SemanticEdit { start: 1, delete_count: 1, data: vec![20, 21] },
        ];
        assert!(apply_semantic_edits(&mut data, edits));
        assert_eq!(data, [1, 20, 21, 3, 4, 5, 9, 10]);
        // An insertion at the end, and an edit past the end that must leave the data alone.
        assert!(apply_semantic_edits(&mut data, vec![SemanticEdit { start: 8, delete_count: 0, data: vec![0, 0, 0, 0, 0] }]));
        assert_eq!(data.len(), 13);
        let before = data.clone();
        assert!(!apply_semantic_edits(&mut data, vec![SemanticEdit { start: 12, delete_count: 5, data: vec![] }]));
        assert_eq!(data, before);
        let parsed = parse_semantic_edits(&[json!({"start": 2, "deleteCount": 1, "data": [7, 8]}), json!({"start": 0, "deleteCount": 0})]);
        assert_eq!(parsed, [SemanticEdit { start: 2, delete_count: 1, data: vec![7, 8] }, SemanticEdit { start: 0, delete_count: 0, data: vec![] }]);
    }

    #[test]
    fn configuration_sections_walk_into_the_init_options() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let (out, _out_rx) = mpsc::unbounded_channel();
        let shared = Shared {
            tx: out,
            pending: Mutex::new(HashMap::new()),
            state: Mutex::new(ClientState::Ready),
            events: tx,
            next_id: AtomicI64::new(1),
            root_uri: String::new(),
            root_name: String::new(),
            settings: Some(json!({"gopls": {"semanticTokens": true}, "flat": 1})),
        };
        assert_eq!(shared.configuration_for(Some("gopls.semanticTokens")), json!(true));
        assert_eq!(shared.configuration_for(Some("gopls")), json!({"semanticTokens": true}));
        assert_eq!(shared.configuration_for(Some("nope.deeper")), Value::Null);
        assert_eq!(shared.configuration_for(None), json!({"gopls": {"semanticTokens": true}, "flat": 1}));
    }

    #[test]
    fn relative_paths_are_rejected() {
        assert!(matches!(LspClient::doc_uri(Path::new("x.rs")), Err(LspError::BadPath(_))));
    }
}
