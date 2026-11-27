//! Dockable coding-agent panel: chat with a local LLM (Ollama or any OpenAI-compatible server),
//! streaming answers, attachable editor context, and reviewable edit / command proposals.
//!
//! The panel owns the conversation and the network stream. Anything that touches the workspace
//! (building context, applying edits, running commands) is requested through [`AgentEvent`]s and
//! carried out by the workspace, so every action stays behind an explicit user click.
use gpui::{
    div, prelude::*, px, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable, ScrollHandle, SharedString, Window,
};
use ide_agent::{
    parse_response, system_prompt, trim_history, ApiKind, ChatEvent, ChatHandle, ChatRequest, DiffKind,
    DiffLine, Endpoint, Message, Proposal, Role, Segment, ToolCall,
};
use ide_core::settings::AgentSettings;

mod openui;

use crate::actions::SendMessage;
use crate::editor::EditorView;
use crate::runtime;
use crate::settings_store::SettingsStore;
use crate::icons::{icon_sized, Icon};
use crate::theme::{self, c};
use crate::widgets::icon_button;

pub enum AgentEvent {
    Send { text: String, file: bool, selection: bool, diagnostics: bool },
    /// A response finished streaming and contains proposals the workspace should analyse.
    Prepare { message: u64 },
    Apply { message: u64, index: usize },
    Run { message: u64, index: usize },
    /// A response asks to read, list or search project files; the workspace answers with `tool_results`.
    Tools { message: u64 },
    ToggleDock,
    Close,
    OpenSettings,
}

impl EventEmitter<AgentEvent> for AgentPanel {}

/// The user's answer to "may the agent call this tool?".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthChoice {
    Allow,
    /// Allow this call and every later one of the same server without asking.
    Always,
    Deny,
}

/// A tool call waiting for the user's authorization, shown in the conversation.
struct AuthRequest {
    server: String,
    tool: String,
    args: String,
    reply: Option<tokio::sync::oneshot::Sender<AuthChoice>>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CardState {
    Pending,
    Applied,
    Rejected,
    Running,
    Finished(Option<i32>),
    Failed(String),
}

/// A proposal after the workspace has analysed it against the current files.
#[derive(Clone)]
pub enum Prepared {
    Edit { path: String, diff: Vec<DiffLine>, new_file: bool, error: Option<String> },
    Run { command: String, allowed: bool },
}

#[derive(Clone)]
pub struct Card {
    pub prepared: Prepared,
    pub state: CardState,
}

struct ChatMessage {
    id: u64,
    role: Role,
    text: String,
    /// Markdown context sent along with this user message (not shown, only summarised).
    context: Option<String>,
    labels: Vec<String>,
    streaming: bool,
    thinking: bool,
    stopped: bool,
    error: Option<String>,
    /// Index-aligned with the proposals parsed from `text`.
    cards: Vec<Option<Card>>,
    /// For the IDE's own follow-up messages (file contents sent back to the model): what the
    /// conversation shows instead of the text.
    summary: Option<String>,
}

/// Download state of one picture.
#[derive(Clone)]
enum ImageState {
    Loading,
    Ready(std::sync::Arc<gpui::Image>),
    Failed(String),
}

#[derive(Clone, PartialEq, Eq)]
enum Link {
    Unknown,
    Checking,
    Online,
    Offline(String),
}

pub struct AgentPanel {
    messages: Vec<ChatMessage>,
    input: Entity<EditorView>,
    attach_file: bool,
    attach_selection: bool,
    attach_diagnostics: bool,
    link: Link,
    models: Vec<String>,
    handle: Option<ChatHandle>,
    scroll: ScrollHandle,
    /// State of the interactive generative-UI components (tabs, form fields, ...).
    ui: std::cell::RefCell<openui::UiState>,
    /// Pictures that generative UI refers to, by address.
    images: std::cell::RefCell<std::collections::HashMap<String, ImageState>>,
    next_id: u64,
    /// A call of an MCP tool the user has to allow or deny.
    pending_auth: Option<AuthRequest>,
    /// Rounds of file reading since the user's last message; bounded so a model cannot loop forever.
    tool_rounds: usize,
    pub dock: crate::output_panel::Dock,
}

/// How many times in a row the agent may ask for files before the user has to send another message.
const MAX_TOOL_ROUNDS: usize = 8;

pub fn endpoint(s: &AgentSettings) -> Endpoint {
    Endpoint::new(&s.base_url, ApiKind::from_setting(&s.api_kind), &s.api_key)
}

impl AgentPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            messages: Vec::new(),
            input: cx.new(EditorView::new_compact),
            attach_file: true,
            attach_selection: true,
            attach_diagnostics: true,
            link: Link::Unknown,
            models: Vec::new(),
            handle: None,
            scroll: ScrollHandle::new(),
            ui: Default::default(),
            images: Default::default(),
            next_id: 1,
            pending_auth: None,
            tool_rounds: 0,
            dock: crate::output_panel::Dock::Right,
        }
    }

    pub fn focus_input(&self, window: &mut Window, cx: &gpui::App) {
        window.focus(&self.input.focus_handle(cx));
    }

    /// Probe the server and refresh the model list.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.link = Link::Checking;
        let endpoint = endpoint(&SettingsStore::get(cx).agent);
        let task = runtime::spawn(cx, async move { ide_agent::list_models(&endpoint).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(models)) => {
                        this.models = models;
                        this.link = Link::Online;
                    }
                    Ok(Err(e)) => this.link = Link::Offline(e.to_string()),
                    Err(e) => this.link = Link::Offline(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    // ---- conversation ----

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_string();
        if text.is_empty() || self.handle.is_some() {
            return;
        }
        self.input.update(cx, |e, cx| e.clear(cx));
        self.tool_rounds = 0;
        cx.emit(AgentEvent::Send {
            text,
            file: self.attach_file,
            selection: self.attach_selection,
            diagnostics: self.attach_diagnostics,
        });
    }

    /// Start a model turn. `context` is the markdown built by the workspace plus short labels.
    pub fn begin_turn(&mut self, text: String, context: Option<(String, Vec<String>)>, cx: &mut Context<Self>) {
        self.push_turn(text, context, None, cx);
    }

    /// The result of the agent's `read` / `list` / `search` requests, sent back to the model as the next
    /// message (the conversation shows only `summary`).
    pub fn tool_results(&mut self, text: String, summary: String, cx: &mut Context<Self>) {
        if self.handle.is_some() {
            return;
        }
        self.tool_rounds += 1;
        self.push_turn(text, None, Some(summary), cx);
    }

    fn push_turn(&mut self, text: String, context: Option<(String, Vec<String>)>, summary: Option<String>, cx: &mut Context<Self>) {
        if self.handle.is_some() {
            return;
        }
        let (context, labels) = match context {
            Some((c, l)) => (Some(c), l),
            None => (None, Vec::new()),
        };
        let mut id = self.next_id;
        self.messages.push(ChatMessage {
            id,
            role: Role::User,
            text,
            context,
            labels,
            streaming: false,
            thinking: false,
            stopped: false,
            error: None,
            cards: Vec::new(),
            summary,
        });
        id += 1;
        self.messages.push(ChatMessage {
            id,
            role: Role::Assistant,
            text: String::new(),
            context: None,
            labels: Vec::new(),
            streaming: true,
            thinking: false,
            stopped: false,
            error: None,
            cards: Vec::new(),
            summary: None,
        });
        self.next_id = id + 1;
        self.start_stream(id, cx);
        cx.notify();
    }

    fn start_stream(&mut self, assistant_id: u64, cx: &mut Context<Self>) {
        let settings = SettingsStore::get(cx).agent.clone();
        let request = ChatRequest {
            endpoint: endpoint(&settings),
            model: settings.model.clone(),
            messages: self.model_messages(&settings, cx),
            temperature: settings.temperature,
            context_window: settings.context_window,
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        self.handle = Some(ide_agent::spawn_chat(&runtime::handle(cx), request, tx));
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
                if this.update(cx, |p, cx| p.on_chat_event(assistant_id, event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        self.scroll.scroll_to_bottom();
    }

    /// History as the model should see it: stale context from older turns is dropped, only the
    /// newest user message carries its attachments, and the whole thing is trimmed to the window.
    fn model_messages(&self, s: &AgentSettings, cx: &gpui::App) -> Vec<Message> {
        let mut system = system_prompt(&s.system_prompt, s.allow_file_edits, s.allow_run_commands, s.allow_file_reads);
        let tools: Vec<ide_agent::McpToolDesc> = crate::agent_mcp::AgentMcp::get(cx)
            .tools
            .iter()
            .map(|t| ide_agent::McpToolDesc { server: t.server.clone(), name: t.info.name.clone(), description: t.info.description.clone(), params: t.info.params_summary() })
            .collect();
        let mcp = ide_agent::mcp_prompt(&tools);
        if !mcp.is_empty() {
            system.push_str("\n\n");
            system.push_str(&mcp);
        }
        if s.openui_enabled {
            system.push_str("

");
            system.push_str(&ide_openui::system_prompt());
        }
        let mut msgs = vec![Message::new(Role::System, system)];
        // The attachments belong to the user's newest own message, not to the IDE's follow-ups (file
        // contents, command output) that come after it.
        let followup = |m: &ChatMessage| m.summary.is_some() || m.labels.iter().any(|l| l == "command result");
        let last_user = self.messages.iter().rposition(|m| m.role == Role::User && !followup(m));
        for (i, m) in self.messages.iter().enumerate() {
            match m.role {
                Role::User => {
                    let content = match (&m.context, Some(i) == last_user) {
                        (Some(ctx), true) => format!("{ctx}\n\n## Request\n{}", m.text),
                        _ => m.text.clone(),
                    };
                    msgs.push(Message::new(Role::User, content));
                }
                Role::Assistant if !m.text.is_empty() => msgs.push(Message::new(Role::Assistant, m.text.clone())),
                _ => {}
            }
        }
        trim_history(&msgs, s.context_window as usize * 3 / 4)
    }

    fn on_chat_event(&mut self, id: u64, event: ChatEvent, cx: &mut Context<Self>) {
        let Some(ix) = self.messages.iter().position(|m| m.id == id) else { return };
        if !self.messages[ix].streaming {
            return; // stopped or already finished
        }
        let near_bottom = {
            let max = self.scroll.max_offset().height;
            max <= px(0.) || self.scroll.offset().y.abs() >= max - px(60.)
        };
        let msg = &mut self.messages[ix];
        let mut finished = false;
        match event {
            ChatEvent::Delta(t) => {
                msg.text.push_str(&t);
                msg.thinking = false;
            }
            ChatEvent::Thinking => msg.thinking = true,
            ChatEvent::Done => finished = true,
            ChatEvent::Error(e) => {
                if matches!(e, ide_agent::AgentError::Offline { .. }) {
                    self.link = Link::Offline(e.to_string());
                }
                self.messages[ix].error = Some(e.to_string());
                finished = true;
            }
        }
        if finished {
            let msg = &mut self.messages[ix];
            msg.streaming = false;
            msg.thinking = false;
            self.handle = None;
            if self.messages[ix].error.is_none() {
                let parsed = parse_response(&self.messages[ix].text);
                if !parsed.proposals.is_empty() {
                    cx.emit(AgentEvent::Prepare { message: id });
                }
                let wants_files = parsed.tools.iter().any(|t| matches!(t, ToolCall::Read { .. } | ToolCall::List { .. } | ToolCall::Search { .. })) && SettingsStore::get(cx).agent.allow_file_reads;
                let wants_other = parsed.tools.iter().any(|t| matches!(t, ToolCall::Mcp { .. } | ToolCall::Time));
                if wants_files || wants_other {
                    if self.tool_rounds < MAX_TOOL_ROUNDS {
                        cx.emit(AgentEvent::Tools { message: id });
                    } else {
                        self.messages[ix].error = Some(format!("The agent asked for more files after {MAX_TOOL_ROUNDS} rounds of reading; send another message to let it continue."));
                    }
                }
            }
        }
        if near_bottom {
            self.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    /// Ask the user (in the conversation) whether the agent may call `server.tool`; the answer arrives on
    /// the returned channel. A request still open is denied.
    pub fn request_authorization(&mut self, server: &str, tool: &str, args: &str, cx: &mut Context<Self>) -> tokio::sync::oneshot::Receiver<AuthChoice> {
        self.deny_pending(cx);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.pending_auth = Some(AuthRequest { server: server.to_string(), tool: tool.to_string(), args: args.to_string(), reply: Some(tx) });
        self.scroll.scroll_to_bottom();
        cx.notify();
        rx
    }

    fn deny_pending(&mut self, cx: &mut Context<Self>) {
        if let Some(mut req) = self.pending_auth.take() {
            if let Some(tx) = req.reply.take() {
                let _ = tx.send(AuthChoice::Deny);
            }
            cx.notify();
        }
    }

    fn answer_authorization(&mut self, choice: AuthChoice, cx: &mut Context<Self>) {
        let Some(mut req) = self.pending_auth.take() else { return };
        if choice == AuthChoice::Always {
            // "Don't ask again": the server runs its tools without asking from now on.
            let key = req.server.clone();
            SettingsStore::update(cx, |s| {
                if let Some(c) = s.agent.mcp_servers.iter_mut().find(|c| crate::agent_mcp::agent_name(&c.name) == key) {
                    c.auto_approve = true;
                }
            });
        }
        if let Some(tx) = req.reply.take() {
            let _ = tx.send(choice);
        }
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.deny_pending(cx);
        if let Some(handle) = self.handle.take() {
            handle.cancel();
        }
        for m in &mut self.messages {
            if m.streaming {
                m.streaming = false;
                m.thinking = false;
                m.stopped = true;
            }
        }
        cx.notify();
    }

    fn clear_chat(&mut self, cx: &mut Context<Self>) {
        self.stop(cx);
        self.messages.clear();
        cx.notify();
    }

    // ---- called by the workspace ----

    pub fn message_text(&self, id: u64) -> Option<&str> {
        self.messages.iter().find(|m| m.id == id).map(|m| m.text.as_str())
    }

    pub fn tools_of(&self, id: u64) -> Vec<ToolCall> {
        self.message_text(id).map(|t| parse_response(t).tools).unwrap_or_default()
    }

    pub fn proposals_of(&self, id: u64) -> Vec<Proposal> {
        self.message_text(id).map(|t| parse_response(t).proposals).unwrap_or_default()
    }

    pub fn set_prepared(&mut self, id: u64, cards: Vec<Option<Card>>, cx: &mut Context<Self>) {
        if let Some(m) = self.messages.iter_mut().find(|m| m.id == id) {
            m.cards = cards;
            cx.notify();
        }
    }

    pub fn mark(&mut self, id: u64, index: usize, state: CardState, cx: &mut Context<Self>) {
        if let Some(Some(card)) = self.messages.iter_mut().find(|m| m.id == id).and_then(|m| m.cards.get_mut(index)) {
            card.state = state;
            cx.notify();
        }
    }

    /// Add a finished command's output to the conversation so the next request includes it.
    pub fn append_result(&mut self, command: &str, code: Option<i32>, tail: &str, cx: &mut Context<Self>) {
        let status = match code {
            Some(0) => "succeeded (exit code 0)".to_string(),
            Some(c) => format!("failed (exit code {c})"),
            None => "was terminated".to_string(),
        };
        let id = self.next_id;
        self.next_id += 1;
        self.messages.push(ChatMessage {
            id,
            role: Role::User,
            text: format!("The command `{command}` {status}. Output:\n```\n{}\n```", tail.trim_end()),
            context: None,
            labels: vec!["command result".into()],
            streaming: false,
            thinking: false,
            stopped: false,
            error: None,
            cards: Vec::new(),
            summary: None,
        });
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    // ---- rendering ----

    fn button(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .px_2()
            .h(px(22.))
            .flex()
            .items_center()
            .rounded(px(3.))
            .text_size(px(12.))
            .text_color(c(theme::TEXT_MUTED()))
            .hover(|s| s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT())).cursor_pointer())
            .child(label.into())
    }

    fn primary(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .px_3()
            .h(px(24.))
            .flex()
            .items_center()
            .rounded(px(3.))
            .text_size(px(12.))
            .bg(c(theme::ACCENT()))
            .text_color(c(0xffffff))
            .hover(|s| s.opacity(0.85).cursor_pointer())
            .child(label.into())
    }

    fn chip(id: &'static str, label: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .px_2()
            .h(px(20.))
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(10.))
            .text_size(px(11.))
            .border_1()
            .border_color(c(if on { theme::TEXT_ACCENT() } else { theme::BORDER() }))
            .text_color(c(if on { theme::TEXT_ACCENT() } else { theme::TEXT_MUTED() }))
            .hover(|s| s.cursor_pointer())
            .child(format!("{} {label}", if on { "\u{2713}" } else { "+" }))
    }

    fn render_code(&self, key: usize, lang: &str, body: &str, mono: &SharedString, cx: &mut Context<Self>) -> impl IntoElement {
        let copy_text = body.to_string();
        div()
            .my_1()
            .rounded(px(4.))
            .bg(c(theme::BG_SIDEBAR()))
            .border_1()
            .border_color(c(theme::BORDER()))
            .child(
                div()
                    .px_2()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .text_size(px(10.))
                    .text_color(c(theme::TEXT_MUTED()))
                    .child(if lang.is_empty() { "code".to_string() } else { lang.to_string() })
                    .child(Self::button(("agent-copy", key), "Copy").on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                    }))),
            )
            .child(
                div()
                    .id(("agent-code", key))
                    .px_2()
                    .pb_2()
                    .max_h(px(260.))
                    .overflow_scroll()
                    .font_family(mono.clone())
                    .text_size(px(12.))
                    .whitespace_nowrap()
                    .child(body.to_string()),
            )
    }

    fn render_card(&self, msg_id: u64, index: usize, card: &Card, mono: &SharedString, cx: &mut Context<Self>) -> impl IntoElement {
        let key = msg_id as usize * 64 + index;
        let (badge, badge_color) = match &card.state {
            CardState::Pending => ("pending review".to_string(), theme::TEXT_MUTED()),
            CardState::Applied => ("applied".to_string(), 0x89d185),
            CardState::Rejected => ("rejected".to_string(), theme::TEXT_MUTED()),
            CardState::Running => ("running...".to_string(), theme::TEXT_ACCENT()),
            CardState::Finished(Some(0)) => ("finished (exit 0)".to_string(), 0x89d185),
            CardState::Finished(Some(c)) => (format!("finished (exit {c})"), theme::ERROR()),
            CardState::Finished(None) => ("terminated".to_string(), theme::ERROR()),
            CardState::Failed(e) => (format!("failed: {e}"), theme::ERROR()),
        };
        let pending = card.state == CardState::Pending;
        let shell = div().my_1().p_2().rounded(px(4.)).border_1().border_color(c(theme::TEXT_ACCENT())).bg(c(theme::BG_SIDEBAR())).flex().flex_col().gap_1();

        match &card.prepared {
            Prepared::Edit { path, diff, new_file, error } => {
                let added = diff.iter().filter(|l| l.kind == DiffKind::Added).count();
                let removed = diff.iter().filter(|l| l.kind == DiffKind::Removed).count();
                let rows = diff.iter().take(400).enumerate().map(|(i, l)| {
                    let (prefix, bg, fg) = match l.kind {
                        DiffKind::Added => ("+", Some(0x1f4d2a), theme::TEXT()),
                        DiffKind::Removed => ("-", Some(0x5a1d1d), theme::TEXT()),
                        DiffKind::Hunk => ("", None, theme::TEXT_MUTED()),
                        DiffKind::Context => (" ", None, theme::TEXT_MUTED()),
                    };
                    div()
                        .id(("diff-line", key * 1000 + i))
                        .px_1()
                        .whitespace_nowrap()
                        .text_color(c(fg))
                        .when_some(bg, |d, b| d.bg(c(b)))
                        .child(format!("{prefix}{}", l.text))
                });
                let path_owned = path.clone();
                shell
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .items_center()
                            .child(div().text_size(px(12.)).text_color(c(theme::TEXT_ACCENT())).child(format!(
                                "{}{path_owned}",
                                if *new_file { "new file: " } else { "" }
                            )))
                            .child(div().text_size(px(11.)).text_color(c(badge_color)).child(badge)),
                    )
                    .child(div().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child(format!("+{added} -{removed}")))
                    .children(error.as_ref().map(|e| div().text_size(px(12.)).text_color(c(theme::ERROR())).child(e.clone())))
                    .when(error.is_none(), |d| {
                        d.child(
                            div()
                                .id(("diff", key))
                                .max_h(px(240.))
                                .overflow_scroll()
                                .font_family(mono.clone())
                                .text_size(px(11.))
                                .rounded(px(3.))
                                .bg(c(theme::BG()))
                                .children(rows),
                        )
                    })
                    .when(pending && error.is_none(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .child(Self::primary(("card-apply", key), "Apply").on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                    cx.emit(AgentEvent::Apply { message: msg_id, index });
                                })))
                                .child(Self::button(("card-reject", key), "Reject").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.mark(msg_id, index, CardState::Rejected, cx);
                                }))),
                        )
                    })
                    .into_any_element()
            }
            Prepared::Run { command, allowed } => shell
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .items_center()
                        .child(div().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child("Run command"))
                        .child(div().text_size(px(11.)).text_color(c(badge_color)).child(badge)),
                )
                .child(
                    div()
                        .p_2()
                        .rounded(px(3.))
                        .bg(c(theme::BG()))
                        .font_family(mono.clone())
                        .text_size(px(12.))
                        .child(format!("$ {command}")),
                )
                .when(!*allowed, |d| {
                    d.child(div().text_size(px(12.)).text_color(c(theme::ERROR())).child("Running commands is disabled (Settings > Coding Agent)."))
                })
                .when(pending && *allowed, |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(Self::primary(("card-run", key), "Run").on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                cx.emit(AgentEvent::Run { message: msg_id, index });
                            })))
                            .child(Self::button(("card-reject", key), "Reject").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.mark(msg_id, index, CardState::Rejected, cx);
                            }))),
                    )
                })
                .into_any_element(),
        }
    }

    /// The question whether the agent may call a tool, with its buttons.
    fn render_authorization(&self, req: &AuthRequest, mono: &SharedString, cx: &mut Context<Self>) -> impl IntoElement {
        let shown: String = req.args.chars().take(600).collect();
        div()
            .m_2()
            .p_3()
            .rounded(px(6.))
            .border_1()
            .border_color(c(theme::ACCENT()))
            .bg(c(theme::BG_RAISED()))
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_size(px(13.)).text_color(c(theme::TEXT())).child(format!("The agent wants to call {}.{}", req.server, req.tool)))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .bg(c(theme::BG_INPUT()))
                    .font_family(mono.clone())
                    .text_size(px(12.))
                    .text_color(c(theme::TEXT_MUTED()))
                    .child(if shown.trim().is_empty() || shown.trim() == "{}" { "(no arguments)".to_string() } else { shown }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(Self::primary("auth-allow", "Allow").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.answer_authorization(AuthChoice::Allow, cx))))
                    .child(Self::button("auth-always", "Allow, don't ask again").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.answer_authorization(AuthChoice::Always, cx))))
                    .child(Self::button("auth-deny", "Deny").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.answer_authorization(AuthChoice::Deny, cx)))),
            )
            .child(div().text_size(px(11.)).text_color(c(theme::TEXT_FAINT())).child(format!("\"Don't ask again\" lets {} run its tools without asking (Settings > Coding Agent > MCP servers).", req.server)))
    }

    fn render_message(&self, m: &ChatMessage, mono: &SharedString, cx: &mut Context<Self>) -> impl IntoElement {
        let is_user = m.role == Role::User;
        let label = if m.summary.is_some() { "Project" } else if is_user { "You" } else { "Agent" };
        let openui_on = SettingsStore::get(cx).agent.openui_enabled;

        let body: gpui::AnyElement = if let Some(summary) = &m.summary {
            div().text_size(px(12.)).text_color(c(theme::TEXT_MUTED())).child(summary.clone()).into_any_element()
        } else if is_user {
            div().text_size(px(13.)).child(m.text.clone()).into_any_element()
        } else {
            let parsed = parse_response(&m.text);
            let mut col = div().flex().flex_col().text_size(px(13.));
            for (si, seg) in parsed.segments.iter().enumerate() {
                let key = m.id as usize * 256 + si;
                col = match seg {
                    Segment::Text(t) => col.child(div().py(px(2.)).child(crate::markdown::render_chat(t, mono.clone()))),
                    Segment::Code { lang, body } if openui_on && ide_openui::is_openui_tag(lang) => {
                        col.child(self.render_openui(&format!("{}:{si}", m.id), body, m.streaming, mono, cx))
                    }
                    Segment::Code { lang, body } => col.child(self.render_code(key, lang, body, mono, cx)),
                    Segment::Tool(i) => col.child(
                        div()
                            .py(px(2.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(c(theme::TEXT_MUTED()))
                            .child(icon_sized(Icon::FileText, px(13.)))
                            .child(parsed.tools.get(*i).map(ToolCall::describe).unwrap_or_default()),
                    ),
                    Segment::Proposal(i) => match m.cards.get(*i).and_then(Option::as_ref) {
                        Some(card) => col.child(self.render_card(m.id, *i, card, mono, cx)),
                        None => {
                            let what = match parsed.proposals.get(*i) {
                                Some(Proposal::Edit { path, .. }) => format!("Proposed edit to {path}"),
                                Some(Proposal::Run { command }) => format!("Proposed command: {command}"),
                                None => "Proposal".to_string(),
                            };
                            let note = if m.streaming { "" } else { " (analysing...)" };
                            col.child(div().py(px(2.)).text_color(c(theme::TEXT_MUTED())).child(format!("{what}{note}")))
                        }
                    },
                };
            }
            col.into_any_element()
        };

        div()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(c(theme::BORDER()))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .text_size(px(11.))
                    .text_color(c(if is_user { theme::TEXT_ACCENT() } else { 0x89d185 }))
                    .child(label)
                    .children((!m.labels.is_empty()).then(|| {
                        div().text_color(c(theme::TEXT_MUTED())).child(format!("attached: {}", m.labels.join(", ")))
                    })),
            )
            .child(body)
            .when(m.thinking, |d| d.child(div().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child("thinking...")))
            .when(m.streaming && !m.thinking, |d| d.child(div().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child("\u{258D}")))
            .when(m.stopped, |d| d.child(div().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child("(stopped)")))
            .children(m.error.as_ref().map(|e| {
                div()
                    .mt_1()
                    .p_2()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(c(theme::ERROR()))
                    .text_size(px(12.))
                    .text_color(c(theme::ERROR()))
                    .child(e.clone())
            }))
    }
}

impl Focusable for AgentPanel {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for AgentPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = SettingsStore::get(cx).clone();
        let mono: SharedString = settings.editor.font_family.clone().into();
        let busy = self.handle.is_some();
        let (dot, status_text) = match &self.link {
            Link::Unknown => (theme::TEXT_MUTED(), "not checked".to_string()),
            Link::Checking => (theme::TEXT_MUTED(), "checking...".to_string()),
            Link::Online => (0x89d185, format!("online, {} models", self.models.len())),
            Link::Offline(_) => (theme::ERROR(), "offline".to_string()),
        };
        let offline_detail = if let Link::Offline(why) = &self.link { Some(why.clone()) } else { None };
        let model_missing = matches!(self.link, Link::Online) && !self.models.is_empty() && !self.models.contains(&settings.agent.model);

        let messages: Vec<_> = self.messages.iter().map(|m| self.render_message(m, &mono, cx)).collect();
        let (attach_file, attach_selection, attach_diag) = (self.attach_file, self.attach_selection, self.attach_diagnostics);

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(theme::BG()))
            .border_l_1()
            .border_t_1()
            .border_color(c(theme::BORDER()))
            .on_action(cx.listener(|this, _: &SendMessage, _, cx| this.send(cx)))
            .child(
                div()
                    .flex_shrink_0()
                    .px_2()
                    .py(px(4.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .bg(c(theme::BG_TAB_BAR()))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(icon_sized(Icon::Sparkles, px(15.)).text_color(c(theme::ACCENT())))
                                    .child(div().text_size(px(13.)).text_color(c(theme::TEXT())).child("Coding Agent"))
                                    .child(div().w(px(7.)).h(px(7.)).rounded(px(4.)).bg(c(dot)))
                                    .child(div().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child(status_text)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .child(icon_button("agent-refresh", Icon::Refresh, "Refresh models").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx))))
                                    .child(icon_button("agent-clear", Icon::Trash, "Clear conversation").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.clear_chat(cx))))
                                    .child(icon_button("agent-settings", Icon::Sliders, "Agent settings").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(AgentEvent::OpenSettings))))
                                    .child(
                                        icon_button(
                                            "agent-dock",
                                            if self.dock == crate::output_panel::Dock::Right { Icon::PanelBottom } else { Icon::PanelRight },
                                            if self.dock == crate::output_panel::Dock::Right { "Dock at bottom" } else { "Dock at right" },
                                        )
                                        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(AgentEvent::ToggleDock))),
                                    )
                                    .child(icon_button("agent-close", Icon::Close, "Close").on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(AgentEvent::Close)))),
                            ),
                    )
                    .children(model_missing.then(|| {
                        div().text_size(px(11.)).text_color(c(theme::ERROR())).child("The configured model is not installed on the server (Settings > Coding Agent).")
                    }))
                    .children(offline_detail.map(|d| div().text_size(px(11.)).text_color(c(theme::ERROR())).child(d))),
            )
            .child(
                div()
                    .id("agent-messages")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(messages)
                    .children(self.pending_auth.as_ref().map(|req| self.render_authorization(req, &mono, cx)))
                    .when(self.messages.is_empty() && self.pending_auth.is_none(), |d| {
                        d.child(
                            div()
                                .p_4()
                                .text_size(px(12.))
                                .text_color(c(theme::TEXT_MUTED()))
                                .child("Ask about the open file, a selection or its diagnostics. Edits and commands are shown as proposals and only happen after you click Apply or Run."),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .border_t_1()
                    .border_color(c(theme::BORDER()))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_1()
                            .child(Self::chip("attach-file", "File", attach_file).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.attach_file = !this.attach_file;
                                cx.notify();
                            })))
                            .child(Self::chip("attach-selection", "Selection", attach_selection).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.attach_selection = !this.attach_selection;
                                cx.notify();
                            })))
                            .child(Self::chip("attach-diagnostics", "Diagnostics", attach_diag).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.attach_diagnostics = !this.attach_diagnostics;
                                cx.notify();
                            })))
                    )
                    .child(
                        div()
                            .h(px(92.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(c(theme::BORDER()))
                            .overflow_hidden()
                            .child(self.input.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(div().text_size(px(10.)).text_color(c(theme::TEXT_MUTED())).child("Enter to send, Shift+Enter for a new line"))
                            .child(if busy {
                                Self::primary("agent-stop", "Stop").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.stop(cx)))
                            } else {
                                Self::primary("agent-send", "Send").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.send(cx)))
                            }),
                    ),
            )
    }
}
