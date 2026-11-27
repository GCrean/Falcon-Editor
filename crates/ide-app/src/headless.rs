//! Headless MCP server: no window and no GPUI at all. Started when the command line asks for an MCP
//! transport (and not `--gui`); serves the workspace folder over stdio and/or TCP.
//!
//! There is no editor here, so editor-bound tools (`get_open_buffers`, `get_diagnostics`) are not
//! advertised; the file tools and the file-type actions work against the folder directly.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ide_actions::{project_root, ActionSet, RunEvent, TemplateContext};
use ide_core::Settings;
use ide_mcp::{SearchOptions, Server, ToolHost, ToolOutput};
use serde_json::Value;

use crate::cli::{self, CliOverrides};

const TOOLS: &[&str] = &["list_files", "read_file", "search_text", "write_file", "list_actions", "run_action"];
const ACTION_TIMEOUT: Duration = Duration::from_secs(120);

struct HeadlessHost {
    root: PathBuf,
    allow_write: bool,
    allow_actions: bool,
    actions: ActionSet,
}

fn text(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

fn flag(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn number(args: &Value, key: &str) -> Option<usize> {
    args.get(key).and_then(Value::as_u64).map(|v| v as usize)
}

async fn blocking(work: impl FnOnce() -> Result<String, String> + Send + 'static) -> ToolOutput {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(t)) => ToolOutput::ok(t),
        Ok(Err(e)) => ToolOutput::err(e),
        Err(e) => ToolOutput::err(format!("internal error: {e}")),
    }
}

impl HeadlessHost {
    /// Resolve a required file argument inside the workspace.
    fn file_arg(&self, args: &Value, key: &str) -> Result<PathBuf, String> {
        let rel = text(args, key).ok_or_else(|| format!("missing required argument '{key}' (headless mode has no active file)"))?;
        ide_core::sandbox::resolve_in_workspace(&self.root, &rel, false).map_err(|e| e.to_string())
    }

    fn actions_for(&self, file: &Path) -> (String, Option<Arc<ide_actions::FileTypeActions>>) {
        let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let found = self.actions.for_extension(&ext).cloned();
        (ext, found)
    }

    fn list_actions(&self, args: &Value) -> ToolOutput {
        let file = match self.file_arg(args, "path") {
            Ok(f) => f,
            Err(e) => return ToolOutput::err(e),
        };
        let (ext, found) = self.actions_for(&file);
        match found {
            Some(fta) if !fta.actions.is_empty() => ToolOutput::ok(
                fta.actions
                    .iter()
                    .map(|a| format!("{}: {} - {} {}", a.id, a.label, a.command, a.args.join(" ")).trim_end().to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => ToolOutput::ok(format!("No actions configured for .{ext} files.")),
        }
    }

    async fn run_action(&self, args: &Value) -> ToolOutput {
        if !self.allow_actions {
            return ToolOutput::err("Running actions is disabled. Start the server with --mcp-allow-actions.");
        }
        let Some(id) = text(args, "id") else { return ToolOutput::err("missing required argument 'id'") };
        let file = match self.file_arg(args, "path") {
            Ok(f) => f,
            Err(e) => return ToolOutput::err(e),
        };
        if !file.is_file() {
            return ToolOutput::err(format!("'{}' does not exist", file.display()));
        }
        let (ext, found) = self.actions_for(&file);
        let Some(def) = found.and_then(|fta| fta.actions.iter().find(|a| a.id == id).cloned()) else {
            return ToolOutput::err(format!("no action '{id}' for .{ext} files; use list_actions"));
        };
        let ctx = TemplateContext { file: Some(file.clone()), line: 1, col: 1, project_root: project_root(&file, &self.root) };
        let spec = match def.resolve(&ctx) {
            Ok(s) => s,
            Err(e) => return ToolOutput::err(format!("cannot run '{}': {e}", def.label)),
        };

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut handle = ide_actions::spawn(&tokio::runtime::Handle::current(), spec, tx);
        let mut lines: Vec<String> = Vec::new();
        let outcome = tokio::time::timeout(ACTION_TIMEOUT, async {
            while let Some(event) = rx.recv().await {
                match event {
                    RunEvent::Output { line, .. } => lines.push(line),
                    RunEvent::Exited { code } => return Ok(code),
                    RunEvent::Failed(msg) => return Err(msg),
                    RunEvent::Detached => return Ok(Some(0)),
                    RunEvent::Started { .. } => {}
                }
            }
            Err("the process ended without reporting an exit status".to_string())
        })
        .await;
        let tail = {
            let start = lines.len().saturating_sub(60);
            let joined = lines[start..].join("\n");
            if joined.chars().count() > 4000 {
                joined.chars().rev().take(4000).collect::<Vec<_>>().into_iter().rev().collect()
            } else {
                joined
            }
        };
        match outcome {
            Ok(Ok(code)) => {
                let status = code.map(|c| format!("exit code {c}")).unwrap_or_else(|| "terminated".into());
                ToolOutput { text: format!("{status}\n{tail}"), is_error: code != Some(0) }
            }
            Ok(Err(msg)) => ToolOutput::err(msg),
            Err(_) => {
                handle.kill();
                ToolOutput::err(format!("the action did not finish within {} seconds and was stopped\n{tail}", ACTION_TIMEOUT.as_secs()))
            }
        }
    }
}

impl ToolHost for HeadlessHost {
    async fn call(&self, name: String, args: Value) -> ToolOutput {
        let root = self.root.clone();
        match name.as_str() {
            "list_files" => {
                let (path, recursive, max) = (text(&args, "path"), flag(&args, "recursive").unwrap_or(false), number(&args, "max_entries").unwrap_or(500));
                blocking(move || ide_mcp::list_files(&root, path.as_deref(), recursive, max)).await
            }
            "read_file" => {
                let Some(path) = text(&args, "path") else { return ToolOutput::err("missing required argument 'path'") };
                let (start, end) = (number(&args, "start_line"), number(&args, "end_line"));
                blocking(move || ide_mcp::read_file(&root, &path, start, end)).await
            }
            "search_text" => {
                let Some(query) = text(&args, "query") else { return ToolOutput::err("missing required argument 'query'") };
                let path = text(&args, "path");
                let opts = SearchOptions {
                    regex: flag(&args, "regex").unwrap_or(false),
                    case_sensitive: flag(&args, "case_sensitive").unwrap_or(false),
                    max_results: number(&args, "max_results").unwrap_or(100),
                };
                blocking(move || ide_mcp::search_text(&root, &query, path.as_deref(), &opts)).await
            }
            "write_file" => {
                if !self.allow_write {
                    return ToolOutput::err("Writing files is disabled. Start the server with --mcp-allow-write.");
                }
                let (Some(path), Some(content)) = (text(&args, "path"), text(&args, "content")) else {
                    return ToolOutput::err("missing required arguments 'path' and 'content'");
                };
                blocking(move || ide_mcp::write_file(&root, &path, &content)).await
            }
            "list_actions" => self.list_actions(&args),
            "run_action" => self.run_action(&args).await,
            other => ToolOutput::err(format!("unknown tool: {other}")),
        }
    }

    fn available_tools(&self) -> Vec<&'static str> {
        TOOLS.to_vec()
    }
}

/// Run the MCP server without any UI. Returns when the stdio client disconnects; a TCP-only server
/// runs until the process is stopped.
pub fn run(overrides: CliOverrides, root: PathBuf) -> anyhow::Result<()> {
    let settings = match Settings::default_path().and_then(|p| Settings::load_from(&p)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("warning: settings not loaded ({e}); using defaults");
            Settings::default()
        }
    };
    // Everything about the server comes from the command line.
    let resolved = cli::resolve(&overrides);
    let tcp = resolved.tcp.clone();
    let actions = settings.actions_dir().map(|d| ActionSet::load_dirs(&ide_actions::action_dirs(d))).unwrap_or_default();
    let host = Arc::new(HeadlessHost { root: root.clone(), allow_write: resolved.allow_write, allow_actions: resolved.allow_actions, actions });
    let server = Arc::new(Server::new(host));

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    rt.block_on(async move {
        let mut listener = None;
        if let Some(bind) = &tcp {
            let (addr, handle) = ide_mcp::listen_tcp(server.clone(), bind, Arc::new(|_| {}))
                .await
                .map_err(|e| anyhow::anyhow!("could not listen on {bind}: {e}"))?;
            eprintln!("MCP server listening on {addr} (headless, workspace: {})", root.display());
            if !addr.ip().is_loopback() {
                eprintln!("warning: this address is not loopback; anyone who can reach it can use the enabled tools");
            }
            listener = Some(handle);
        }
        if overrides.stdio {
            eprintln!("MCP server on stdio (headless, workspace: {})", root.display());
            ide_mcp::serve_stdio(server).await?;
            return Ok(());
        }
        if let Some(handle) = listener {
            let _ = handle.await; // TCP only: serve until the process is stopped
        }
        Ok(())
    })
}
