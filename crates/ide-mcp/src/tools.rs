use serde_json::{json, Value};

pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: Value,
    /// Advertised as `annotations.readOnlyHint`.
    pub read_only: bool,
}

impl ToolDef {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.schema,
            "annotations": {"readOnlyHint": self.read_only, "destructiveHint": !self.read_only},
        })
    }
}

fn obj(props: Value, required: &[&str]) -> Value {
    let mut schema = json!({"type": "object", "properties": props});
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    schema
}

pub fn definitions() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "list_files",
            description: "List files and folders in the workspace. Paths are relative to the workspace root; .git, target and node_modules are skipped.",
            schema: obj(
                json!({
                    "path": {"type": "string", "description": "Directory to list, relative to the workspace root (default \".\")"},
                    "recursive": {"type": "boolean", "description": "Descend into subdirectories (default false)"},
                    "max_entries": {"type": "integer", "description": "Maximum entries to return (default 500)"}
                }),
                &[],
            ),
            read_only: true,
        },
        ToolDef {
            name: "read_file",
            description: "Read a text file from the workspace. If the file is open in the editor with unsaved changes, the editor's content is returned.",
            schema: obj(
                json!({
                    "path": {"type": "string", "description": "File path relative to the workspace root"},
                    "start_line": {"type": "integer", "description": "First line to return (1-based)"},
                    "end_line": {"type": "integer", "description": "Last line to return (1-based, inclusive)"}
                }),
                &["path"],
            ),
            read_only: true,
        },
        ToolDef {
            name: "write_file",
            description: "Create or overwrite a text file in the workspace. Requires the write permission (start the server with --mcp-allow-write). Refuses to overwrite a file that has unsaved changes in the editor.",
            schema: obj(
                json!({
                    "path": {"type": "string", "description": "File path relative to the workspace root"},
                    "content": {"type": "string", "description": "Complete new content of the file"}
                }),
                &["path", "content"],
            ),
            read_only: false,
        },
        ToolDef {
            name: "search_text",
            description: "Search file contents in the workspace. Returns matching lines as path:line: text.",
            schema: obj(
                json!({
                    "query": {"type": "string", "description": "Text (or regular expression when regex is true) to find"},
                    "path": {"type": "string", "description": "Limit the search to this file or directory"},
                    "regex": {"type": "boolean", "description": "Treat query as a regular expression (default false)"},
                    "case_sensitive": {"type": "boolean", "description": "Match case (default false)"},
                    "max_results": {"type": "integer", "description": "Maximum matches to return (default 100)"}
                }),
                &["query"],
            ),
            read_only: true,
        },
        ToolDef {
            name: "get_open_buffers",
            description: "List the files open in the IDE: path, unsaved-changes flag, line count, cursor position, and which one is active.",
            schema: obj(json!({}), &[]),
            read_only: true,
        },
        ToolDef {
            name: "get_diagnostics",
            description: "Errors and warnings reported by language servers, for one file or for every open file.",
            schema: obj(json!({"path": {"type": "string", "description": "File path relative to the workspace root (default: all files)"}}), &[]),
            read_only: true,
        },
        ToolDef {
            name: "list_actions",
            description: "List the file-type actions (build, run, test...) configured for a file's type.",
            schema: obj(json!({"path": {"type": "string", "description": "File whose type to use (default: the active file)"}}), &[]),
            read_only: true,
        },
        ToolDef {
            name: "run_action",
            description: "Run a configured file-type action and return its output and exit code. Requires the actions permission (start the server with --mcp-allow-actions).",
            schema: obj(
                json!({
                    "id": {"type": "string", "description": "Action id from list_actions"},
                    "path": {"type": "string", "description": "File to run it for (default: the active file)"}
                }),
                &["id"],
            ),
            read_only: false,
        },
    ]
}

pub fn is_known(name: &str) -> bool {
    definitions().iter().any(|t| t.name == name)
}
