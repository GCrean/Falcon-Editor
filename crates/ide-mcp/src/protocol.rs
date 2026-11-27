use std::future::Future;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::tools;

/// Protocol revisions this server can speak, newest first.
pub const SUPPORTED_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// What a tool call produced. `is_error` marks a failure the model should see and react to
/// (as opposed to a protocol error).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolOutput {
    pub text: String,
    pub is_error: bool,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self { text: text.into(), is_error: false }
    }
    pub fn err(text: impl Into<String>) -> Self {
        Self { text: text.into(), is_error: true }
    }
}

/// Executes tools. The IDE implements this by forwarding to its UI thread.
pub trait ToolHost: Send + Sync + 'static {
    fn call(&self, name: String, args: Value) -> impl Future<Output = ToolOutput> + Send;

    /// Names of the tools this host can actually serve. `tools/list` only advertises these and
    /// `tools/call` rejects the rest, so a headless server never offers editor-only tools.
    fn available_tools(&self) -> Vec<&'static str> {
        tools::definitions().iter().map(|t| t.name).collect()
    }
}

pub struct Server<H> {
    host: Arc<H>,
}

type RpcResult = Result<Value, (i64, String)>;

fn error_response(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

impl<H: ToolHost> Server<H> {
    pub fn new(host: Arc<H>) -> Self {
        Self { host }
    }

    /// Handle one framed message (a request, notification or batch). Returns the serialized
    /// response, or `None` when nothing needs to be sent (notifications).
    pub async fn handle_message(&self, raw: &str) -> Option<String> {
        let value: Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(e) => return Some(error_response(Value::Null, PARSE_ERROR, format!("parse error: {e}")).to_string()),
        };
        let response = match value {
            Value::Array(items) if items.is_empty() => {
                Some(error_response(Value::Null, INVALID_REQUEST, "empty batch"))
            }
            Value::Array(items) => {
                let mut out = Vec::new();
                for item in items {
                    if let Some(r) = self.handle_value(item).await {
                        out.push(r);
                    }
                }
                (!out.is_empty()).then(|| Value::Array(out))
            }
            other => self.handle_value(other).await,
        };
        response.map(|v| v.to_string())
    }

    async fn handle_value(&self, v: Value) -> Option<Value> {
        let id = v.get("id").cloned();
        let Some(method) = v.get("method").and_then(Value::as_str).map(str::to_string) else {
            // A response to a request we never send, or garbage.
            if v.get("result").is_some() || v.get("error").is_some() {
                return None;
            }
            return Some(error_response(id.unwrap_or(Value::Null), INVALID_REQUEST, "missing 'method'"));
        };
        if v.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Some(error_response(id.unwrap_or(Value::Null), INVALID_REQUEST, "'jsonrpc' must be \"2.0\""));
        }
        // No id: a notification (e.g. notifications/initialized); never answered.
        let id = id?;
        let params = v.get("params").cloned().unwrap_or(Value::Null);

        let result: RpcResult = match method.as_str() {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => {
                let allowed = self.host.available_tools();
                let list: Vec<Value> =
                    tools::definitions().iter().filter(|t| allowed.contains(&t.name)).map(tools::ToolDef::to_json).collect();
                Ok(json!({ "tools": list }))
            }
            "tools/call" => self.call_tool(&params).await,
            other => Err((METHOD_NOT_FOUND, format!("method not found: {other}"))),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err((code, message)) => error_response(id, code, message),
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        // Echo the client's revision when we speak it, otherwise offer our newest.
        let requested = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
        let version = SUPPORTED_VERSIONS.iter().find(|v| **v == requested).copied().unwrap_or(SUPPORTED_VERSIONS[0]);
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "falcon-editor", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Tools operate on the folder open in the Falcon Editor. Paths are relative to that workspace root. \
                             Writing files and running actions are disabled unless the IDE was started with the matching permission."
        })
    }

    async fn call_tool(&self, params: &Value) -> RpcResult {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or((INVALID_PARAMS, "tools/call needs a string 'name'".to_string()))?;
        if !tools::is_known(name) || !self.host.available_tools().iter().any(|n| *n == name) {
            return Err((INVALID_PARAMS, format!("unknown tool: {name}")));
        }
        let args = match params.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(a @ Value::Object(_)) => a.clone(),
            Some(_) => return Err((INVALID_PARAMS, "'arguments' must be an object".to_string())),
        };
        let out = self.host.call(name.to_string(), args).await;
        Ok(json!({"content": [{"type": "text", "text": out.text}], "isError": out.is_error}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;
    impl ToolHost for Echo {
        async fn call(&self, name: String, args: Value) -> ToolOutput {
            if args.get("fail").and_then(Value::as_bool) == Some(true) {
                ToolOutput::err(format!("{name} failed"))
            } else {
                ToolOutput::ok(format!("{name}:{args}"))
            }
        }
    }

    async fn rpc(msg: Value) -> Value {
        let server = Server::new(Arc::new(Echo));
        let out = server.handle_message(&msg.to_string()).await.expect("a response");
        serde_json::from_str(&out).unwrap()
    }

    #[tokio::test]
    async fn initialize_negotiates_versions() {
        for (asked, want) in [("2024-11-05", "2024-11-05"), ("2025-03-26", "2025-03-26"), ("1999-01-01", SUPPORTED_VERSIONS[0])] {
            let r = rpc(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":asked,"capabilities":{},"clientInfo":{"name":"t","version":"0"}}})).await;
            assert_eq!(r["id"], 1);
            assert_eq!(r["result"]["protocolVersion"], want);
            assert_eq!(r["result"]["serverInfo"]["name"], "falcon-editor");
            assert!(r["result"]["capabilities"]["tools"].is_object());
        }
    }

    #[tokio::test]
    async fn notifications_get_no_reply_and_ping_works() {
        let server = Server::new(Arc::new(Echo));
        assert!(server.handle_message(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).await.is_none());
        let r = rpc(json!({"jsonrpc":"2.0","id":"abc","method":"ping"})).await;
        assert_eq!((r["id"].as_str(), r["result"].clone()), (Some("abc"), json!({})), "string ids are echoed");
    }

    #[tokio::test]
    async fn lists_tools_with_schemas() {
        let r = rpc(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).await;
        let tools = r["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        for expected in ["list_files", "read_file", "write_file", "search_text", "get_open_buffers", "get_diagnostics", "list_actions", "run_action"] {
            assert!(names.contains(&expected), "{expected} missing from {names:?}");
        }
        for t in tools {
            assert_eq!(t["inputSchema"]["type"], "object", "{t}");
            assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()));
        }
        let read = tools.iter().find(|t| t["name"] == "read_file").unwrap();
        assert_eq!(read["annotations"]["readOnlyHint"], true);
        assert_eq!(read["inputSchema"]["required"], json!(["path"]));
    }

    #[tokio::test]
    async fn tool_calls_succeed_fail_and_validate() {
        let ok = rpc(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"read_file","arguments":{"path":"a"}}})).await;
        assert_eq!(ok["result"]["isError"], false);
        assert_eq!(ok["result"]["content"][0]["type"], "text");
        assert!(ok["result"]["content"][0]["text"].as_str().unwrap().starts_with("read_file:"));

        let failed = rpc(json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"read_file","arguments":{"fail":true}}})).await;
        assert_eq!(failed["result"]["isError"], true, "tool failures are results, not protocol errors");

        let no_args = rpc(json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_open_buffers"}})).await;
        assert_eq!(no_args["result"]["isError"], false);

        let unknown = rpc(json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"rm_rf"}})).await;
        assert_eq!(unknown["error"]["code"], INVALID_PARAMS);
        let bad_args = rpc(json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"read_file","arguments":[1]}})).await;
        assert_eq!(bad_args["error"]["code"], INVALID_PARAMS);
        let no_name = rpc(json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{}})).await;
        assert_eq!(no_name["error"]["code"], INVALID_PARAMS);
    }

    struct Headless;
    impl ToolHost for Headless {
        async fn call(&self, name: String, _args: Value) -> ToolOutput {
            ToolOutput::ok(name)
        }
        fn available_tools(&self) -> Vec<&'static str> {
            vec!["read_file", "list_files"]
        }
    }

    #[tokio::test]
    async fn hosts_limit_which_tools_are_advertised_and_callable() {
        let server = Server::new(Arc::new(Headless));
        let listed: Value = serde_json::from_str(&server.handle_message(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string()).await.unwrap()).unwrap();
        let names: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["list_files", "read_file"], "definition order, filtered");

        let call = |n: &str| json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":n}}).to_string();
        let ok: Value = serde_json::from_str(&server.handle_message(&call("read_file")).await.unwrap()).unwrap();
        assert_eq!(ok["result"]["isError"], false);
        let hidden: Value = serde_json::from_str(&server.handle_message(&call("get_open_buffers")).await.unwrap()).unwrap();
        assert_eq!(hidden["error"]["code"], INVALID_PARAMS, "a known tool the host does not offer is rejected");
    }

    #[tokio::test]
    async fn protocol_errors() {
        let unknown = rpc(json!({"jsonrpc":"2.0","id":9,"method":"resources/list"})).await;
        assert_eq!(unknown["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(unknown["id"], 9);

        let server = Server::new(Arc::new(Echo));
        let bad: Value = serde_json::from_str(&server.handle_message("{not json").await.unwrap()).unwrap();
        assert_eq!((bad["error"]["code"].clone(), bad["id"].clone()), (json!(PARSE_ERROR), Value::Null));
        let wrong_version = rpc(json!({"jsonrpc":"1.0","id":10,"method":"ping"})).await;
        assert_eq!(wrong_version["error"]["code"], INVALID_REQUEST);
        let no_method = rpc(json!({"jsonrpc":"2.0","id":11})).await;
        assert_eq!(no_method["error"]["code"], INVALID_REQUEST);
        let empty_batch: Value = serde_json::from_str(&server.handle_message("[]").await.unwrap()).unwrap();
        assert_eq!(empty_batch["error"]["code"], INVALID_REQUEST);
        assert!(server.handle_message(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).await.is_none(), "client responses are ignored");
    }

    #[tokio::test]
    async fn batches_answer_only_requests() {
        let server = Server::new(Arc::new(Echo));
        let batch = json!([
            {"jsonrpc":"2.0","id":1,"method":"ping"},
            {"jsonrpc":"2.0","method":"notifications/initialized"},
            {"jsonrpc":"2.0","id":2,"method":"nope"}
        ]);
        let out: Value = serde_json::from_str(&server.handle_message(&batch.to_string()).await.unwrap()).unwrap();
        let arr = out.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["id"], 1);
        assert_eq!(arr[1]["error"]["code"], METHOD_NOT_FOUND);
        assert!(server.handle_message(r#"[{"jsonrpc":"2.0","method":"notifications/initialized"}]"#).await.is_none());
    }
}
