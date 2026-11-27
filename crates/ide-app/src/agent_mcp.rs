//! The MCP servers of the coding agent: starts the ones configured in Settings > Coding Agent, lists their
//! tools and keeps the connections. The agent panel reads the tool list (for its system prompt) and the
//! settings screen the status of every server through the [`AgentMcp`] global; the workspace calls tools
//! through [`McpHub::client`].
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Context, Global};
use ide_core::settings::McpServerConfig;
use ide_mcp::{McpClient, ToolInfo};
use ide_transport::ProcessSpec;

use crate::runtime;
use crate::settings_store::SettingsStore;

/// What the rest of the program may know about the agent's MCP servers.
#[derive(Clone, Default)]
pub struct AgentMcp {
    /// Status per configured server name: a line of text and whether it is a failure.
    pub status: HashMap<String, (String, bool)>,
    /// Tools of the servers that are connected.
    pub tools: Vec<McpTool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct McpTool {
    /// The server's name as the agent writes it.
    pub server: String,
    pub info: ToolInfo,
}

impl Global for AgentMcp {}

impl AgentMcp {
    pub fn get(cx: &App) -> AgentMcp {
        cx.try_global::<AgentMcp>().cloned().unwrap_or_default()
    }
}

/// The name the agent uses for a server: letters, digits, `_` and `-` only (a `.` separates the tool).
pub fn agent_name(configured: &str) -> String {
    let n: String = configured.trim().chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    if n.is_empty() { "server".into() } else { n }
}

/// Split a command line into program and arguments; quotes group words (`"a b"`, `'a b'`).
pub fn split_command_line(line: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for ch in line.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(ch);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started || !cur.is_empty() {
                    parts.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if started || !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

enum SlotState {
    Starting,
    Ready { client: Arc<McpClient>, tools: Vec<ToolInfo> },
    Failed(String),
}

struct Slot {
    config: McpServerConfig,
    state: SlotState,
}

#[derive(Default)]
pub struct McpHub {
    /// By the agent's name of the server.
    slots: HashMap<String, Slot>,
}

impl McpHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// The connection to call tools of server `name` (the agent's spelling), with its configuration.
    pub fn client(&self, name: &str) -> Option<(Arc<McpClient>, McpServerConfig)> {
        match self.slots.get(name) {
            Some(Slot { config, state: SlotState::Ready { client, .. } }) => Some((client.clone(), config.clone())),
            _ => None,
        }
    }

    /// Make the running servers match the settings: start the new and changed ones, stop the removed,
    /// changed and disabled ones.
    pub fn reconcile(&mut self, cx: &mut Context<Self>) {
        let configs: Vec<McpServerConfig> = SettingsStore::get(cx).agent.mcp_servers.iter().filter(|c| c.enabled).cloned().collect();
        let mut wanted: Vec<(String, McpServerConfig)> = Vec::new();
        for c in configs {
            if c.command.trim().is_empty() && c.address.trim().is_empty() && c.url.trim().is_empty() {
                continue;
            }
            let mut key = agent_name(&c.name);
            let mut n = 2;
            while wanted.iter().any(|(k, _)| *k == key) {
                key = format!("{}_{n}", agent_name(&c.name));
                n += 1;
            }
            wanted.push((key, c));
        }
        let stale: Vec<String> = self.slots.iter().filter(|(k, s)| !wanted.iter().any(|(wk, wc)| wk == *k && *wc == s.config)).map(|(k, _)| k.clone()).collect();
        for key in stale {
            if let Some(slot) = self.slots.remove(&key) {
                if let SlotState::Ready { client, .. } = slot.state {
                    client.shutdown();
                }
            }
        }
        for (key, config) in wanted {
            if !self.slots.contains_key(&key) {
                self.start(key, config, cx);
            }
        }
        self.publish(cx);
    }

    fn start(&mut self, key: String, config: McpServerConfig, cx: &mut Context<Self>) {
        self.slots.insert(key.clone(), Slot { config: config.clone(), state: SlotState::Starting });
        let waiting_key = key.clone();
        let root = std::env::current_dir().ok();
        let task = runtime::spawn(cx, async move {
            let client = if !config.url.trim().is_empty() {
                McpClient::connect_http(config.url.trim(), &config.headers).await?
            } else if !config.address.trim().is_empty() {
                McpClient::connect_tcp(config.address.trim()).await?
            } else {
                let spec = ProcessSpec { command: config.command.clone(), args: config.args.clone(), env: config.env.clone(), cwd: root };
                McpClient::connect_stdio(&spec).await?
            };
            match client.list_tools().await {
                Ok(tools) => Ok((client, tools)),
                Err(e) => {
                    client.shutdown();
                    Err(e)
                }
            }
        });
        cx.spawn(async move |this, cx| {
            // A server that never answers must not stay "starting" for ever.
            let result = match task.await {
                Ok(r) => r,
                Err(e) => Err(e.to_string()),
            };
            this.update(cx, |hub, cx| {
                let Some(slot) = hub.slots.get_mut(&key) else {
                    if let Ok((client, _)) = result {
                        client.shutdown();
                    }
                    return;
                };
                slot.state = match result {
                    Ok((client, tools)) => SlotState::Ready { client, tools },
                    Err(e) => SlotState::Failed(e),
                };
                hub.publish(cx);
            })
            .ok();
        })
        .detach();
        // Give up waiting after a while so the settings screen shows why nothing happens.
        let key2 = waiting_key;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(90)).await;
            this.update(cx, |hub, cx| {
                if let Some(slot) = hub.slots.get_mut(&key2) {
                    if matches!(slot.state, SlotState::Starting) {
                        slot.state = SlotState::Failed("the server did not answer in time".into());
                        hub.publish(cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Hand status and tools to the rest of the program.
    fn publish(&self, cx: &mut Context<Self>) {
        let mut data = AgentMcp::default();
        let mut keys: Vec<&String> = self.slots.keys().collect();
        keys.sort();
        for key in keys {
            let slot = &self.slots[key];
            let status = match &slot.state {
                SlotState::Starting => ("connecting...".to_string(), false),
                SlotState::Ready { tools, .. } => (format!("connected, {} tool{}", tools.len(), if tools.len() == 1 { "" } else { "s" }), false),
                SlotState::Failed(e) => (e.clone(), true),
            };
            data.status.insert(slot.config.name.clone(), status);
            if let SlotState::Ready { tools, .. } = &slot.state {
                data.tools.extend(tools.iter().map(|t| McpTool { server: key.clone(), info: t.clone() }));
            }
        }
        cx.set_global(data);
    }

    /// Stop every server and wait (bounded) so no child process outlives the IDE.
    pub fn shutdown(&mut self) {
        for (_, slot) in self.slots.drain() {
            if let SlotState::Ready { client, .. } = slot.state {
                client.shutdown();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_command_lines() {
        assert_eq!(agent_name("My Git.Server"), "My_Git_Server");
        assert_eq!(agent_name("  "), "server");
        assert_eq!(split_command_line(r#"npx -y @modelcontextprotocol/server-filesystem "C:\My Files" 'a b'"#), vec!["npx", "-y", "@modelcontextprotocol/server-filesystem", r"C:\My Files", "a b"]);
        assert_eq!(split_command_line("  python   server.py  "), vec!["python", "server.py"]);
        assert!(split_command_line("   ").is_empty());
        assert_eq!(split_command_line(r#"a "" b"#), vec!["a", "", "b"]);
    }
}
