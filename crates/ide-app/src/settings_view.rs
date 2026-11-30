//! Settings screen. Every control applies immediately and persists via `SettingsStore`.
use std::path::PathBuf;

use gpui::{div, prelude::*, px, App, ClickEvent, Context, Entity, IntoElement, Render, SharedString, Window};
use ide_core::settings::EditorSettings;
use ide_core::Settings;

use crate::form_text::{format_env, join_args};


use crate::actions_store::ActionsStore;
use crate::features::Features;
use crate::icons::{icon_sized, Icon};
use crate::widgets::status_dot;
use crate::settings_store::SettingsStore;
use crate::syntax_store::SyntaxStore;
use crate::icon_theme::IconStore;
use crate::theme_store::ThemeStore;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::{self, c};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Editor,
    Lsp,
    Dap,
    Bsp,
    Psp,
    Agent,
    Mcp,
}

impl Section {
    const ALL: [Section; 7] = [Section::Editor, Section::Agent, Section::Lsp, Section::Dap, Section::Bsp, Section::Psp, Section::Mcp];

    fn label(self) -> &'static str {
        match self {
            Section::Editor => "Editor",
            Section::Lsp => "Language Servers (LSP)",
            Section::Dap => "Debug Adapters (DAP)",
            Section::Bsp => "Build Servers (BSP)",
            Section::Psp => "Preview Servers (PSP)",
            Section::Agent => "Coding Agent",
            Section::Mcp => "MCP Servers",
        }
    }

    fn short_label(self) -> &'static str {
        match self {
            Section::Lsp => "Language Servers",
            Section::Dap => "Debug Adapters",
            Section::Bsp => "Build Servers",
            Section::Psp => "Preview Servers",
            other => other.label(),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Section::Editor => Icon::FileText,
            Section::Lsp => Icon::Wrench,
            Section::Dap => Icon::Bug,
            Section::Bsp => Icon::Terminal,
            Section::Psp => Icon::Sparkles,
            Section::Agent => Icon::Sparkles,
            Section::Mcp => Icon::Plug,
        }
    }

    fn description(self) -> &'static str {
        match self {
            Section::Editor => "Fonts, indentation, syntax highlighting and where grammars and file-type actions are loaded from. Both folders are watched, so changes there apply automatically.",
            Section::Lsp => "Language servers add diagnostics, hover, go-to-definition and completion. The Problems panel and these shortcuts only appear while one is installed.",
            Section::Dap => "Debug adapters power breakpoints and stepping. The Debug panel and breakpoint margin only appear while one is installed.",
            Section::Bsp => "Build servers speak the Build Server Protocol: they list the build targets of a project and compile, test and run them, reporting diagnostics and progress. The Build panel only appears while one is installed or the project announces one in its .bsp folder.",
            Section::Psp => "Preview servers speak the Preview Server Protocol: they render a live preview (HTML, SVG or images) of the file you edit. The Preview window only appears while one is installed or the project announces one in its .psp folder.",
            Section::Agent => "A local model (Ollama or any OpenAI-compatible server) that can read your code and propose edits. The agent button only appears while the server is reachable.",
            Section::Mcp => "MCP servers (Model Context Protocol) give the coding agent more tools. A server is a program started with a command line, an HTTP server (Streamable HTTP or HTTP + SSE) at a URL, or one already listening on host:port. Each call is asked for in the agent panel unless you switch that off for a server. Environment variables can be added in settings.toml.",
        }
    }

    /// `Some(usable)` for optional features, `None` for always-present sections.
    fn available(self, cx: &App) -> Option<bool> {
        match self {
            Section::Editor => None,
            Section::Lsp => Some(Features::lsp(cx)),
            Section::Dap => Some(Features::dap(cx)),
            Section::Bsp => Some(Features::bsp(cx)),
            Section::Psp => Some(Features::psp(cx)),
            Section::Agent => Some(Features::agent(cx)),
            Section::Mcp => Some(crate::agent_mcp::AgentMcp::get(cx).tools.len() > 0),
        }
    }

    /// One-line status explaining whether the feature's UI is currently shown.
    fn banner(self, cx: &App) -> Option<gpui::Div> {
        let (ok, text): (bool, String) = match self {
            Section::Lsp => {
                if Features::lsp(cx) {
                    (true, "Active: at least one enabled language server is installed.".into())
                } else {
                    (false, "Inactive: no enabled language server is installed, so language features are hidden. Add one below and make sure its program is on your PATH.".into())
                }
            }
            Section::Dap => {
                if Features::dap(cx) {
                    (true, "Active: at least one enabled debug adapter is installed.".into())
                } else {
                    (false, "Inactive: no enabled debug adapter is installed, so debugging is hidden. Add one below and make sure its program is on your PATH.".into())
                }
            }
            Section::Bsp => {
                if Features::bsp(cx) {
                    (true, "Active: at least one enabled build server is installed.".into())
                } else {
                    (false, "Inactive: no enabled build server is installed. Add a [bsp] table to an action file and make sure its program is on your PATH, or let your build tool write a connection file into the project's .bsp folder.".into())
                }
            }
            Section::Psp => {
                if Features::psp(cx) {
                    (true, "Active: at least one enabled preview server is installed.".into())
                } else {
                    (false, "Inactive: no enabled preview server is installed. Add a [psp] table to an action file and make sure its program is on your PATH, or let the project announce one with a connection file in its .psp folder.".into())
                }
            }
            Section::Agent => {
                if Features::agent(cx) {
                    (true, "Available: the model server answered.".into())
                } else {
                    let why = Features::agent_detail(cx).unwrap_or_else(|| "the server has not been checked yet".into());
                    (false, format!("Unavailable, so the agent is hidden. {why}"))
                }
            }
            Section::Mcp => {
                if crate::agent_mcp::AgentMcp::get(cx).tools.is_empty() {
                    (false, "No MCP server is connected, so the agent has no extra tools. Add one below, or check the status of the ones listed.".into())
                } else {
                    (true, "Active: the agent can use the tools of the connected servers.".into())
                }
            }
            Section::Editor => return None,
        };
        Some(
            div()
                .mb(px(14.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(c(if ok { 0x2d5a41 } else { theme::BORDER_STRONG() }))
                .bg(c(if ok { 0x182a22 } else { theme::BG_SIDEBAR() }))
                .flex()
                .flex_row()
                .items_start()
                .gap(px(10.))
                .text_size(px(12.5))
                .text_color(c(if ok { theme::SUCCESS() } else { theme::TEXT_MUTED() }))
                .child(div().pt(px(4.)).child(status_dot(if ok { theme::SUCCESS() } else { theme::WARNING() })))
                .child(div().flex_1().min_w_0().child(text)),
        )
    }

    fn milestone(self) -> u8 {
        match self {
            Section::Editor => 1,
            Section::Lsp | Section::Dap | Section::Bsp | Section::Psp => 4,
            Section::Agent | Section::Mcp => 5,
        }
    }
}

/// Things the settings screen asks the window to do.
pub enum SettingsEvent {
    /// Open this file (an action file) in the editor.
    OpenFile(PathBuf),
}

impl gpui::EventEmitter<SettingsEvent> for SettingsView {}

/// The "add a server" form of one server kind.
struct AddForm {
    name: Entity<TextField>,
    extensions: Entity<TextField>,
    command: Entity<TextField>,
    extra: Entity<TextField>,
    /// Language servers only: the files that mark a project's root.
    markers: Entity<TextField>,
    /// Language servers only: a JSON object for the server's `initializationOptions`.
    init_options: Entity<TextField>,
    /// The server is reached over TCP (otherwise through the program's stdin / stdout).
    tcp: bool,
    /// Preview servers: the editor renders the files itself.
    internal: bool,
    /// The TCP port; only shown (and used) while `tcp` is on.
    port: Entity<TextField>,
    error: Option<String>,
    notice: Option<String>,
}

impl AddForm {
    fn new(extra_placeholder: &str, cx: &mut Context<SettingsView>) -> Self {
        Self {
            name: cx.new(|cx| TextField::new("", "optional, defaults to the command", cx)),
            extensions: cx.new(|cx| TextField::new("", "e.g. rs   or   py, pyi", cx)),
            command: cx.new(|cx| TextField::new("", "the program and its arguments", cx)),
            extra: cx.new(|cx| TextField::new("", extra_placeholder, cx)),
            markers: cx.new(|cx| TextField::new("", "optional, e.g. Cargo.toml, go.mod", cx)),
            init_options: cx.new(|cx| TextField::new("", "optional JSON object, e.g. {\"semanticTokens\": true}", cx)),
            tcp: false,
            internal: false,
            port: cx.new(|cx| TextField::new("", "1 - 65535, e.g. 38697", cx)),
            error: None,
            notice: None,
        }
    }
}

fn form_index(kind: crate::servers::Kind) -> usize {
    match kind {
        crate::servers::Kind::Lsp => 0,
        crate::servers::Kind::Dap => 1,
        crate::servers::Kind::Bsp => 2,
        crate::servers::Kind::Psp => 3,
    }
}

pub struct SettingsView {
    /// The add forms of the language server, debug adapter, build server and preview server pages.
    forms: Vec<AddForm>,
    /// A single server / adapter picked in the nav (index into the active section's list).
    selected_server: Option<usize>,
    agent_base_url: Entity<TextField>,
    agent_model: Entity<TextField>,
    agent_api_key: Entity<TextField>,
    agent_prompt: Entity<crate::editor::EditorView>,
    /// The "add an MCP server" form.
    mcp_name: Entity<TextField>,
    mcp_command: Entity<TextField>,
    mcp_url: Entity<TextField>,
    mcp_header: Entity<TextField>,
    /// The form adds a server reached by URL (otherwise one started by a command).
    mcp_use_url: bool,
    mcp_error: Option<String>,
    agent_test: Option<(String, bool)>,
    /// Models the server reported for the drop-down (`Err`: why they could not be listed).
    agent_models: Option<Result<Vec<String>, String>>,
    agent_models_loading: bool,
    model_menu_open: bool,
    /// Fonts the platform provides (loaded when the drop-down is first opened).
    font_names: Vec<String>,
    font_menu_open: bool,
    /// Which of the theme / icon-theme drop-downs is open.
    choice_open: Option<&'static str>,
    /// Why switching a server on or off failed.
    server_error: Option<String>,
    section: Section,
    font_family: Entity<TextField>,
}

impl SettingsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let editor = SettingsStore::get(cx).editor.clone();
        let font_family = cx.new(|cx| TextField::new(&editor.font_family, "Font family", cx));

        cx.subscribe(&font_family, |_, _, ev: &TextFieldEvent, cx| {
            let TextFieldEvent::Changed(text) = ev;
            if !text.trim().is_empty() {
                let family = text.trim().to_string();
                SettingsStore::update(cx, |s| s.editor.font_family = family);
            }
        })
        .detach();
        let agent = SettingsStore::get(cx).agent.clone();
        let agent_base_url = cx.new(|cx| TextField::new(&agent.base_url, "http://localhost:11434", cx));
        let agent_model = cx.new(|cx| TextField::new(&agent.model, "qwen3-coder:30b", cx));
        let agent_api_key = cx.new(|cx| TextField::new(&agent.api_key, "Optional API key (stored in plain text)", cx));
        let agent_prompt = cx.new(|cx| crate::editor::EditorView::new_text_box(&agent.system_prompt, cx));
        let mcp_name = cx.new(|cx| TextField::new("", "e.g. files", cx));
        let mcp_command = cx.new(|cx| TextField::new("", "npx -y @modelcontextprotocol/server-filesystem C:\\projects", cx));
        let mcp_url = cx.new(|cx| TextField::new("", "https://example.com/mcp", cx));
        let mcp_header = cx.new(|cx| TextField::new("", "Authorization: Bearer TOKEN", cx));
        // The status of the servers changes while they connect.
        cx.observe_global::<crate::agent_mcp::AgentMcp>(|_, cx| cx.notify()).detach();
        cx.subscribe(&agent_base_url, |_, _, ev: &TextFieldEvent, cx| {
            let TextFieldEvent::Changed(t) = ev;
            let v = t.trim().to_string();
            SettingsStore::update(cx, |s| s.agent.base_url = v);
        })
        .detach();
        cx.subscribe(&agent_model, |_, _, ev: &TextFieldEvent, cx| {
            let TextFieldEvent::Changed(t) = ev;
            let v = t.trim().to_string();
            SettingsStore::update(cx, |s| s.agent.model = v);
        })
        .detach();
        cx.subscribe(&agent_api_key, |_, _, ev: &TextFieldEvent, cx| {
            let TextFieldEvent::Changed(t) = ev;
            let v = t.trim().to_string();
            SettingsStore::update(cx, |s| s.agent.api_key = v);
        })
        .detach();
        cx.subscribe(&agent_prompt, |_, editor, _: &crate::editor::EditorChanged, cx| {
            let v = editor.read(cx).text();
            SettingsStore::update(cx, |s| s.agent.system_prompt = v);
        })
        .detach();

        let forms = vec![AddForm::new("optional, defaults to the first extension", cx), AddForm::new("optional, e.g. go or python", cx), AddForm::new("optional, e.g. build.sbt, pom.xml", cx), AddForm::new("optional: html, svg, png or rgba", cx)];
        let this = Self {
            forms,
            selected_server: None,
            agent_base_url,
            agent_model,
            agent_api_key,
            agent_prompt,
            mcp_name,
            mcp_command,
            mcp_url,
            mcp_header,
            mcp_use_url: false,
            mcp_error: None,
            agent_test: None,
            agent_models: None,
            agent_models_loading: false,
            model_menu_open: false,
            font_names: Vec::new(),
            font_menu_open: false,
            choice_open: None,
            server_error: None,
            section: Section::Editor,
            font_family,
        };
        this
    }

    pub(crate) fn row(label: &str, hint: Option<SharedString>, control: impl IntoElement) -> impl IntoElement {
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            // In a narrow window the control moves under its label instead of being clipped.
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap_x_4()
            .gap_y_2()
            .py_3()
            .border_b_1()
            .border_color(c(theme::BORDER()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(240.))
                    .flex_shrink_0()
                    .child(div().text_size(px(13.)).child(label.to_string()))
                    .children(hint.map(|h| div().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child(h))),
            )
            // Every control gets the same sensible width range, whatever section it is in.
            .child(div().w(px(440.)).flex_shrink().min_w(px(260.)).max_w(px(440.)).child(control))
    }

    fn button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .w(px(28.))
            .h(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .bg(c(theme::BG_INPUT()))
            .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
            .child(label)
    }

    fn stepper(
        ids: (&'static str, &'static str),
        value: String,
        on_minus: impl Fn(&mut Settings) + 'static,
        on_plus: impl Fn(&mut Settings) + 'static,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(Self::button(ids.0, "-").on_click(move |_: &ClickEvent, _, cx| SettingsStore::update(cx, |s| on_minus(s))))
            .child(div().w(px(48.)).flex().justify_center().child(value))
            .child(Self::button(ids.1, "+").on_click(move |_: &ClickEvent, _, cx| SettingsStore::update(cx, |s| on_plus(s))))
    }

    pub(crate) fn toggle(id: impl Into<gpui::ElementId>, on: bool, set: impl Fn(&mut Settings, bool) + 'static) -> impl IntoElement {
        div()
            .id(id)
            .w(px(40.))
            .h(px(22.))
            .rounded(px(11.))
            .bg(c(if on { theme::ACCENT() } else { theme::BG_INPUT() }))
            .flex()
            .items_center()
            .px(px(3.))
            .when(on, |d| d.justify_end())
            .hover(|s| s.cursor_pointer())
            .on_click(move |_: &ClickEvent, _, cx| SettingsStore::update(cx, |s| set(s, !on)))
            .child(div().w(px(16.)).h(px(16.)).rounded(px(8.)).bg(c(0xffffff)))
    }

    fn editor_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let e = SettingsStore::get(cx).editor.clone();

        div()
            .flex()
            .flex_col()
            .child(Self::row("Font family", Some("Pick one of the fonts installed on this computer, or type a name. Monospace fonts look best".into()), self.font_picker(e.font_family.clone(), cx)))
            .child(Self::row(
                "Font size",
                Some(format!("{}-{} px", EditorSettings::MIN_FONT, EditorSettings::MAX_FONT).into()),
                Self::stepper(
                    ("font-size-dec", "font-size-inc"),
                    format!("{}", e.font_size),
                    |s| s.editor.font_size = (s.editor.font_size - 1.).max(EditorSettings::MIN_FONT),
                    |s| s.editor.font_size = (s.editor.font_size + 1.).min(EditorSettings::MAX_FONT),
                ),
            ))
            .child(Self::row(
                "Tab width",
                None,
                Self::stepper(
                    ("tab-width-dec", "tab-width-inc"),
                    e.tab_width.to_string(),
                    |s| s.editor.tab_width = s.editor.tab_width.saturating_sub(1).max(1),
                    |s| s.editor.tab_width = (s.editor.tab_width + 1).min(16),
                ),
            ))
            .child(Self::row("Insert spaces for Tab", None, Self::toggle("insert-spaces", e.insert_spaces, |s, v| s.editor.insert_spaces = v)))
            .child(Self::row("Line numbers", None, Self::toggle("line-numbers", e.line_numbers, |s, v| s.editor.line_numbers = v)))
            .child(Self::row(
                "Word wrap",
                Some("Saved, but soft wrapping is not rendered yet".into()),
                Self::toggle("wrap", e.wrap, |s, v| s.editor.wrap = v),
            ))
            .child(Self::row(
                "Theme",
                Some("Interface colours: the *.theme files in the themes folder".into()),
                self.choice_picker(
                    "ui-theme",
                    &e.ui_theme,
                    "Falcon Dark (built-in)",
                    ThemeStore::names(cx),
                    |cx, name| {
                        let name = name.to_string();
                        SettingsStore::update(cx, |s| s.editor.ui_theme = name);
                        ThemeStore::apply(cx);
                    },
                    cx,
                ),
            ))
            .child(Self::row(
                "Icon theme",
                Some("A folder under icons: files named after types, like rs.svg, folder.svg, default.svg".into()),
                self.choice_picker(
                    "icon-theme",
                    &e.icon_theme,
                    "Built-in icons",
                    IconStore::names(cx),
                    |cx, name| {
                        let name = name.to_string();
                        SettingsStore::update(cx, |s| s.editor.icon_theme = name);
                        IconStore::reload(cx);
                    },
                    cx,
                ),
            ))
            .child(Self::row("Code colours", Some("Syntax highlighting: built-in themes plus any .tmTheme in the grammars folder. A theme may choose its own".into()), Self::theme_picker(&e.theme)))
    }

    /// A drop-down of names (the first entry, with an empty value, is the built-in choice).
    fn choice_picker(
        &self,
        id: &'static str,
        current: &str,
        builtin_label: &'static str,
        names: Vec<String>,
        pick: fn(&mut App, &str),
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let open = self.choice_open == Some(id);
        let label = if current.is_empty() {
            builtin_label.to_string()
        } else if names.iter().any(|n| n.eq_ignore_ascii_case(current)) {
            current.to_string()
        } else {
            format!("{current} (not found)")
        };
        let mut options: Vec<(String, String)> = vec![(String::new(), builtin_label.to_string())];
        options.extend(names.into_iter().map(|n| (n.clone(), n)));
        let list = open.then(|| {
            let rows = options.into_iter().enumerate().map(|(i, (value, text))| {
                let selected = value.eq_ignore_ascii_case(current);
                div()
                    .id((id, i))
                    .h(px(28.))
                    .mx_1()
                    .px_2()
                    .rounded(px(5.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .text_size(px(12.5))
                    .text_color(c(if selected { theme::TEXT() } else { theme::TEXT_MUTED() }))
                    .when(selected, |d| d.bg(c(theme::BG_ACTIVE())))
                    .hover(|s| s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT())).cursor_pointer())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        pick(cx, &value);
                        this.choice_open = None;
                        cx.notify();
                    }))
                    .child(div().w(px(14.)).flex_shrink_0().text_color(c(theme::TEXT_ACCENT())).child(if selected { "\u{2713}" } else { "" }))
                    .child(div().min_w_0().truncate().child(text))
            });
            gpui::deferred(
                div()
                    .absolute()
                    .top(px(36.))
                    .left_0()
                    .right_0()
                    .rounded(px(8.))
                    .bg(c(theme::BG_OVERLAY()))
                    .border_1()
                    .border_color(c(theme::BORDER_STRONG()))
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                        if this.choice_open == Some(id) {
                            this.choice_open = None;
                            cx.notify();
                        }
                    }))
                    .child(div().id((id, 9999usize)).max_h(px(280.)).overflow_y_scroll().py_1().children(rows)),
            )
            .with_priority(20)
        });
        div()
            .relative()
            .child(
                div()
                    .id(id)
                    .h(px(32.))
                    .px(px(10.))
                    .rounded(px(7.))
                    .bg(c(theme::BG_INPUT()))
                    .border_1()
                    .border_color(c(if open { theme::ACCENT() } else { theme::BORDER() }))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(px(13.))
                    .hover(|s| s.cursor_pointer())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.choice_open = if this.choice_open == Some(id) { None } else { Some(id) };
                        cx.notify();
                    }))
                    .child(div().min_w_0().truncate().child(label))
                    .child(icon_sized(Icon::ChevronDown, px(14.)).text_color(c(theme::TEXT_MUTED()))),
            )
            .children(list)
            .into_any_element()
    }

    fn theme_picker(current: &str) -> impl IntoElement {
        fn step(cx: &mut App, delta: isize) {
            let Some((set, _)) = SyntaxStore::get(cx) else { return };
            let names: Vec<String> = set.themes.keys().cloned().collect();
            if names.is_empty() {
                return;
            }
            let current = SettingsStore::get(cx).editor.theme.clone();
            let ix = names.iter().position(|n| *n == current).unwrap_or(0) as isize;
            let next = names[(ix + delta).rem_euclid(names.len() as isize) as usize].clone();
            SettingsStore::update(cx, |s| s.editor.theme = next);
        }
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(Self::button("theme-prev", "<").on_click(|_: &ClickEvent, _, cx| step(cx, -1)))
            .child(div().flex_1().flex().justify_center().text_size(px(13.)).child(current.to_string()))
            .child(Self::button("theme-next", ">").on_click(|_: &ClickEvent, _, cx| step(cx, 1)))
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let section = self.section;
        let selected_server = self.selected_server;
        let settings_snapshot = SettingsStore::get(cx).clone();
        // (name, enabled, installed) for the servers / adapters listed under their menu.
        let server_rows = |section: Section, cx: &App| -> Vec<(String, bool, Option<bool>)> {
            match section {
                Section::Lsp => settings_snapshot
                    .lsp
                    .iter()
                    .map(|c| (c.name.clone(), c.enabled, Features::command_installed(cx, &c.command)))
                    .collect(),
                Section::Dap => settings_snapshot
                    .dap
                    .iter()
                    .map(|c| (c.name.clone(), c.enabled, Features::command_installed(cx, &c.command)))
                    .collect(),
                Section::Bsp => settings_snapshot
                    .bsp
                    .iter()
                    .map(|c| (c.name.clone(), c.enabled, Features::command_installed(cx, &c.command)))
                    .collect(),
                Section::Psp => settings_snapshot
                    .psp
                    .iter()
                    .map(|c| (c.name.clone(), c.enabled, Features::command_installed(cx, &c.command)))
                    .collect(),
                Section::Mcp => {
                    let status = crate::agent_mcp::AgentMcp::get(cx).status;
                    settings_snapshot
                        .agent
                        .mcp_servers
                        .iter()
                        .map(|c| {
                            let state = match status.get(&c.name) {
                                Some((_, true)) => Some(false),
                                Some((_, false)) => Some(true),
                                None => None,
                            };
                            (c.name.clone(), c.enabled, state)
                        })
                        .collect()
                }
                _ => Vec::new(),
            }
        };
        let mut nav: Vec<gpui::AnyElement> = Vec::new();
        for (ix, s) in Section::ALL.into_iter().enumerate() {
            let active = s == section && selected_server.is_none();
            let available = s.available(cx);
            let parent = {
                div()
                    .id(("settings-section", ix))
                    .relative()
                    .h(px(36.))
                    .px(px(12.))
                    .rounded(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .when(active, |d| {
                        d.bg(c(theme::BG_ACTIVE()))
                            .text_color(c(theme::TEXT()))
                            .child(div().absolute().left_0().top(px(9.)).bottom(px(9.)).w(px(2.)).rounded(px(2.)).bg(c(theme::ACCENT())))
                    })
                    .when(!active, |d| d.text_color(c(theme::TEXT_MUTED())))
                    .hover(move |d| if active { d.cursor_pointer() } else { d.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT())).cursor_pointer() })
                    .child(icon_sized(s.icon(), px(16.)).text_color(c(if active { theme::TEXT() } else { theme::TEXT_MUTED() })))
                    .child(div().flex_1().child(s.short_label()))
                    // Optional features show whether they are currently usable.
                    .children(available.map(|ok| status_dot(if ok { theme::SUCCESS() } else { theme::TEXT_FAINT() })))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.section = s;
                        this.selected_server = None;
                        cx.notify();
                    }))
            };
            nav.push(parent.into_any_element());

            // Each configured server / adapter is listed under its menu.
            for (server_ix, (name, enabled, installed)) in server_rows(s, cx).into_iter().enumerate() {
                let item_active = s == section && selected_server == Some(server_ix);
                let dot = match (enabled, installed) {
                    (false, _) => theme::TEXT_FAINT(),
                    (true, Some(true)) => theme::SUCCESS(),
                    (true, Some(false)) => theme::ERROR(),
                    (true, None) => theme::TEXT_FAINT(),
                };
                let id = match s {
                    Section::Lsp => "settings-lsp-server",
                    Section::Bsp => "settings-bsp-server",
                    Section::Psp => "settings-psp-server",
                    Section::Mcp => "settings-mcp-server",
                    _ => "settings-dap-server",
                };
                nav.push(
                    div()
                        .id((id, server_ix))
                        .relative()
                        .h(px(30.))
                        .pl(px(38.))
                        .pr(px(12.))
                        .rounded(px(8.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.5))
                        .when(item_active, |d| {
                            d.bg(c(theme::BG_ACTIVE()))
                                .text_color(c(theme::TEXT()))
                                .child(div().absolute().left(px(22.)).top(px(8.)).bottom(px(8.)).w(px(2.)).rounded(px(2.)).bg(c(theme::ACCENT())))
                        })
                        .when(!item_active, |d| d.text_color(c(theme::TEXT_MUTED())))
                        .hover(move |d| if item_active { d.cursor_pointer() } else { d.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT())).cursor_pointer() })
                        .child(status_dot(dot))
                        .child(div().flex_1().min_w_0().truncate().child(if name.is_empty() { "(unnamed)".to_string() } else { name }))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.section = s;
                            this.selected_server = Some(server_ix);
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
        }
        let banner = section.banner(cx);

        let body = if section == Section::Editor {
            self.editor_section(cx).into_any_element()
        } else if section == Section::Lsp {
            self.lsp_section(cx).into_any_element()
        } else if section == Section::Dap {
            self.dap_section(cx).into_any_element()
        } else if section == Section::Bsp {
            self.bsp_section(cx).into_any_element()
        } else if section == Section::Psp {
            self.psp_section(cx).into_any_element()
        } else if section == Section::Agent {
            self.agent_section(cx).into_any_element()
        } else if section == Section::Mcp {
            self.mcp_section(cx).into_any_element()
        } else {
            div()
                .py_6()
                .text_color(c(theme::TEXT_MUTED()))
                .child(format!(
                    "{} settings arrive in Milestone {}. The schema is already part of settings.toml and is preserved on save.",
                    section.label(),
                    section.milestone()
                ))
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_row()
            .bg(c(theme::BG()))
            .text_color(c(theme::TEXT()))
            .child(
                div()
                    .id("settings-nav")
                    .w(px(236.))
                    .flex_shrink_0()
                    .h_full()
                    // The list grows with the servers; it scrolls instead of running off the window.
                    .overflow_y_scroll()
                    .px(px(10.))
                    .py(px(18.))
                    .gap(px(2.))
                    .flex()
                    .flex_col()
                    .bg(c(theme::BG_SIDEBAR()))
                    .border_r_1()
                    .border_color(c(theme::BORDER()))
                    .child(div().px(px(12.)).pb(px(10.)).text_size(px(11.)).text_color(c(theme::TEXT_FAINT())).child("SETTINGS"))
                    .children(nav),
            )
            .child(
                div()
                    .id("settings-body")
                    .flex_1()
                    // Without this the column cannot shrink below its content's natural width, and
                    // wide text pushes the whole page (and its text boxes) out of shape.
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .px(px(48.))
                    .py(px(32.))
                    // A wide window centres the page instead of leaving it against the left edge. (A column, so
                    // the page is as tall as its content and the container scrolls.)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(860.))
                            .mx_auto()
                            .flex_shrink()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(22.)).text_color(c(theme::TEXT())).child(section.label()))
                            .child(div().pt(px(4.)).pb(px(14.)).text_size(px(12.5)).text_color(c(theme::TEXT_MUTED())).child(section.description()))
                            .children(banner)
                            .child(body),
                    ),
            )
    }
}


impl SettingsView {
    pub(crate) fn pill(id: impl Into<gpui::ElementId>, label: String) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .px_3()
            .h(px(24.))
            .flex()
            .items_center()
            .rounded(px(3.))
            .text_size(px(12.))
            .bg(c(theme::BG_INPUT()))
            .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
            .child(label)
    }

    /// One of several mutually exclusive choices; the selected one is highlighted.
    fn choice_pill(id: impl Into<gpui::ElementId>, label: &'static str, selected: bool) -> gpui::Stateful<gpui::Div> {
        Self::pill(id, label.into()).when(selected, |d| d.bg(c(theme::BG_ACTIVE())).text_color(c(theme::TEXT())))
    }

    fn card(header: impl IntoElement, rows: impl IntoElement) -> gpui::Div {
        div()
            .w_full()
            .min_w_0()
            .mb_4()
            .px(px(16.))
            .py(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(c(theme::BORDER()))
            .bg(c(theme::BG_SIDEBAR()))
            .flex()
            .flex_col()
            .child(header)
            .child(rows)
    }

    /// Whether a server's / adapter's program can be found, as a small coloured badge.
    fn command_badge(command: &str, has_port: bool, cx: &App) -> Option<(String, u32)> {
        if command.trim().is_empty() {
            return Some(if has_port { ("connects to a port".into(), theme::TEXT_MUTED()) } else { ("no command set".into(), theme::WARNING()) });
        }
        Some(match Features::command_installed(cx, command) {
            Some(true) => ("installed".into(), theme::SUCCESS()),
            Some(false) => ("not found on PATH".into(), theme::ERROR()),
            None => ("checking...".into(), theme::TEXT_FAINT()),
        })
    }

    fn card_header(
        title: String,
        badge: Option<(String, u32)>,
        enabled_toggle: impl IntoElement,
        remove: impl IntoElement,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap_y(px(6.))
            .pb(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(div().text_size(px(14.)).child(if title.is_empty() { "(unnamed)".to_string() } else { title }))
                    .children(badge.map(|(text, color)| {
                        div()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .bg(c(theme::BG_RAISED()))
                            .text_size(px(11.))
                            .text_color(c(color))
                            .child(status_dot(color))
                            .child(text)
                    })),
            )
            .child(div().flex().flex_row().items_center().gap_3().child(enabled_toggle).child(remove))
    }

    /// A read-only line of a server card.
    fn fact(label: &str, value: String) -> impl IntoElement {
        Self::row(label, None, div().text_size(px(12.5)).text_color(c(theme::TEXT())).child(value))
    }

    /// The on/off switch of a server; it edits `enabled` in the action file that defines it.
    fn server_switch(id: impl Into<gpui::ElementId>, on: bool, kind: crate::servers::Kind, source: PathBuf, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id(id)
            .w(px(40.))
            .h(px(22.))
            .rounded(px(11.))
            .bg(c(if on { theme::ACCENT() } else { theme::BG_INPUT() }))
            .flex()
            .items_center()
            .px(px(3.))
            .when(on, |d| d.justify_end())
            .hover(|s| s.cursor_pointer())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.server_error = crate::servers::set_enabled(cx, kind, &source, !on).err();
                cx.notify();
            }))
            .child(div().w(px(16.)).h(px(16.)).rounded(px(8.)).bg(c(0xffffff)))
    }

    fn edit_file_pill(id: impl Into<gpui::ElementId>, source: PathBuf, cx: &mut Context<Self>) -> impl IntoElement {
        Self::pill(id, "Edit file".into()).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(SettingsEvent::OpenFile(source.clone()))))
    }

    /// Edit file and Remove buttons of a server's details.
    fn file_actions(id: (&'static str, usize), kind: crate::servers::Kind, source: PathBuf, cx: &mut Context<Self>) -> impl IntoElement {
        let removed = source.clone();
        div()
            .flex()
            .flex_row()
            .gap_2()
            .child(Self::edit_file_pill(id, source, cx))
            .child(Self::pill((id.0, id.1 + 100_000), "Remove".into()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.server_error = crate::servers::remove_server(cx, kind, &removed).err();
                if this.server_error.is_none() {
                    this.selected_server = None;
                }
                cx.notify();
            })))
    }

    /// The page of a server kind: the details of the server picked in the left-hand list, or, with none
    /// picked, the form to add one (the servers themselves are listed on the left).
    fn servers_page(&self, kind: crate::servers::Kind, cards: Vec<gpui::AnyElement>, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .py_2()
            .children(self.server_error.clone().map(|e| div().pb_2().text_size(px(12.)).text_color(c(theme::ERROR())).child(e)))
            .when(cards.is_empty(), |d| d.child(self.add_server_form(kind, cx)))
            .children(cards)
            .into_any_element()
    }

    /// The form that defines a new server of `kind` in an action file.
    fn add_server_form(&self, kind: crate::servers::Kind, cx: &mut Context<Self>) -> gpui::AnyElement {
        use crate::servers::Kind;
        let form = &self.forms[form_index(kind)];
        let (title, extra_label, extra_hint) = match kind {
            Kind::Lsp => ("ADD A LANGUAGE SERVER", "Language ID", "Sent to the server with each opened file"),
            Kind::Dap => ("ADD A DEBUG ADAPTER", "Adapter type", "Sent to the adapter as adapterID"),
            Kind::Bsp => ("ADD A BUILD SERVER", "Project files", "Files that mark a project's root, separated by commas"),
            Kind::Psp => ("ADD A PREVIEW SERVER", "Preferred format", "The format asked for first; empty lets the server choose"),
        };
        let dir = SettingsStore::get(cx).actions_dir().ok();
        div()
            .flex()
            .flex_col()
            .child(Self::group_title(title))
            .child(Self::row("Name", Some("How the server is listed".into()), form.name.clone()))
            .child(Self::row("File extensions", Some("The file types it serves. A file type has one server of each kind".into()), form.extensions.clone()))
            .child(Self::row("Command", Some((if form.tcp { "The program to launch first, with its arguments ({port} is replaced by the port); leave empty if the server is already running" } else { "The program that starts the server, with its arguments" }).into()), form.command.clone()))
            .child(Self::row("Transport", Some("How the editor talks to the server".into()), div().flex().flex_row().gap(px(6.))
                .child(Self::choice_pill(("transport-stdio", form_index(kind)), "Standard I/O", !form.tcp).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.forms[form_index(kind)].tcp = false;
                    cx.notify();
                })))
                .child(Self::choice_pill(("transport-tcp", form_index(kind)), "TCP / IP", form.tcp).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.forms[form_index(kind)].tcp = true;
                    cx.notify();
                })))))
            .when(kind == Kind::Psp, |d| {
                d.child(Self::row("Rendering", Some("HTML, SVG and image files can be shown by the embedded web view without any server program".into()), div().flex().flex_row().gap(px(6.))
                    .child(Self::choice_pill(("render-server", 0usize), "Server program", !form.internal).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.forms[form_index(Kind::Psp)].internal = false;
                        cx.notify();
                    })))
                    .child(Self::choice_pill(("render-internal", 0usize), "Built-in", form.internal).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.forms[form_index(Kind::Psp)].internal = true;
                        cx.notify();
                    })))))
            })
            .when(form.tcp, |d| d.child(Self::row("TCP port", Some("The port on 127.0.0.1 the server listens on".into()), form.port.clone())))
            .child(Self::row(extra_label, Some(extra_hint.into()), form.extra.clone()))
            .when(kind == Kind::Lsp, |d| {
                d.child(Self::row("Root markers", Some("Files that mark a project's root (the folder the server starts in), separated by commas".into()), form.markers.clone()))
                    .child(Self::row("Initialization options", Some("A JSON object sent to the server when it starts (its initializationOptions), for server settings such as gopls' semanticTokens".into()), form.init_options.clone()))
            })
            .child(div().pt(px(8.)).flex().flex_row().child(Self::pill(("server-add", form_index(kind)), "Add server".into()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.add_server(kind, cx)))))
            .children(form.error.clone().map(|e| div().pt(px(8.)).text_size(px(12.)).text_color(c(theme::ERROR())).child(e)))
            .children(form.notice.clone().map(|n| div().pt(px(8.)).text_size(px(12.)).text_color(c(0x89d185)).child(n)))
            .children(dir.map(|d| div().pt(px(12.)).text_size(px(11.)).text_color(c(theme::TEXT_FAINT())).child(format!("The server is saved in an action file in {} (the folder is watched, so it starts being used right away).", d.display()))))
            .into_any_element()
    }

    /// Define the server typed into the form of `kind`.
    fn add_server(&mut self, kind: crate::servers::Kind, cx: &mut Context<Self>) {
        let ix = form_index(kind);
        let read = |f: &Entity<TextField>, cx: &App| f.read(cx).text().trim().to_string();
        let internal = kind == crate::servers::Kind::Psp && self.forms[ix].internal;
        let (name, extensions, command_line, extra, markers, port_text, init_options) = {
            let f = &self.forms[ix];
            (read(&f.name, cx), read(&f.extensions, cx), read(&f.command, cx), read(&f.extra, cx), read(&f.markers, cx), if f.tcp { Some(read(&f.port, cx)) } else { None }, read(&f.init_options, cx))
        };
        // The port is only taken in TCP mode; an unreadable one is an error rather than silently dropped.
        let port = match port_text.as_deref() {
            None => None,
            Some(text) => match text.parse::<u16>() {
                Ok(p) if p > 0 => Some(p),
                _ => {
                    let f = &mut self.forms[ix];
                    f.error = Some("Enter a TCP port between 1 and 65535.".into());
                    f.notice = None;
                    cx.notify();
                    return;
                }
            },
        };
        let mut parts = crate::agent_mcp::split_command_line(&command_line).into_iter();
        let new = crate::servers::NewServer {
            name,
            extensions: extensions.split([',', ' ', ';']).filter(|e| !e.trim().is_empty()).map(str::to_string).collect(),
            command: parts.next().unwrap_or_default(),
            args: parts.collect(),
            extra,
            root_markers: markers.split(',').map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).collect(),
            init_options,
            port,
            internal,
        };
        match crate::servers::add_server(cx, kind, new) {
            Ok(name) => {
                let f = &mut self.forms[ix];
                f.error = None;
                f.notice = Some(format!("Added {name}. It is listed on the left."));
                for field in [f.name.clone(), f.extensions.clone(), f.command.clone(), f.extra.clone(), f.markers.clone(), f.init_options.clone(), f.port.clone()] {
                    field.update(cx, |t, cx| t.set_text("", cx));
                }
            }
            Err(e) => {
                let f = &mut self.forms[ix];
                f.error = Some(e);
                f.notice = None;
            }
        }
        cx.notify();
    }

    fn lsp_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let defs = ActionsStore::get(cx).map(|s| s.lsp_servers()).unwrap_or_default();
        let selected = self.selected_server.filter(|i| *i < defs.len());
        let cards: Vec<gpui::AnyElement> = defs
            .iter()
            .enumerate()
            .filter(|(ix, _)| selected == Some(*ix))
            .map(|(ix, d)| {
                let c = crate::servers::lsp_config(d);
                let header = Self::card_header(
                    c.name.clone(),
                    Self::command_badge(&c.command, c.port.is_some(), cx),
                    Self::server_switch(("lsp-enabled", ix), c.enabled, crate::servers::Kind::Lsp, d.source.clone(), cx),
                    Self::file_actions(("lsp-edit", ix), crate::servers::Kind::Lsp, d.source.clone(), cx),
                );
                let mut rows = div()
                    .flex()
                    .flex_col()
                    .child(Self::fact("File type", format!("{} (.{})", d.file_type, d.extensions.join(", ."))))
                    .child(Self::fact("Command", [c.command.clone(), join_args(&c.args)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")))
                    .child(Self::fact("Language ID", c.language_id.clone()));
                if !c.root_markers.is_empty() {
                    rows = rows.child(Self::fact("Root markers", c.root_markers.join(", ")));
                }
                if !c.init_options.trim().is_empty() {
                    rows = rows.child(Self::fact("Initialization options", c.init_options.trim().to_string()));
                }
                if !c.env.is_empty() {
                    rows = rows.child(Self::fact("Environment", format_env(&c.env)));
                }
                if let Some(port) = c.port {
                    rows = rows.child(Self::fact("TCP port", port.to_string()));
                }
                Self::card(header, rows).into_any_element()
            })
            .collect();
        self.servers_page(crate::servers::Kind::Lsp, cards, cx)
    }

    fn psp_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let defs = ActionsStore::get(cx).map(|s| s.psp_servers()).unwrap_or_default();
        let selected = self.selected_server.filter(|i| *i < defs.len());
        let cards: Vec<gpui::AnyElement> = defs
            .iter()
            .enumerate()
            .filter(|(ix, _)| selected == Some(*ix))
            .map(|(ix, d)| {
                let c = crate::servers::psp_config(d);
                let header = Self::card_header(
                    c.name.clone(),
                    Self::command_badge(&c.command, false, cx),
                    Self::server_switch(("psp-enabled", ix), c.enabled, crate::servers::Kind::Psp, d.source.clone(), cx),
                    Self::file_actions(("psp-edit", ix), crate::servers::Kind::Psp, d.source.clone(), cx),
                );
                let mut rows = div()
                    .flex()
                    .flex_col()
                    .child(Self::fact("File type", format!("{} (.{})", d.file_type, d.extensions.join(", ."))))
                    .child(Self::fact("Command", [c.command.clone(), join_args(&c.args)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")));
                if !c.format.is_empty() {
                    rows = rows.child(Self::fact("Preferred format", c.format.clone()));
                }
                if c.internal {
                    rows = rows.child(Self::fact("Rendering", "built-in (the embedded web view shows the file itself)".into()));
                }
                if let Some(port) = c.port {
                    rows = rows.child(Self::fact("TCP port", port.to_string()));
                }
                if !c.pipe.is_empty() {
                    rows = rows.child(Self::fact("Socket / pipe", c.pipe.clone()));
                }
                if !c.root_markers.is_empty() {
                    rows = rows.child(Self::fact("Root markers", c.root_markers.join(", ")));
                }
                if !c.env.is_empty() {
                    rows = rows.child(Self::fact("Environment", format_env(&c.env)));
                }
                Self::card(header, rows).into_any_element()
            })
            .collect();
        self.servers_page(crate::servers::Kind::Psp, cards, cx)
    }

    fn bsp_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let defs = ActionsStore::get(cx).map(|s| s.bsp_servers()).unwrap_or_default();
        let selected = self.selected_server.filter(|i| *i < defs.len());
        let cards: Vec<gpui::AnyElement> = defs
            .iter()
            .enumerate()
            .filter(|(ix, _)| selected == Some(*ix))
            .map(|(ix, d)| {
                let c = crate::servers::bsp_config(d);
                let header = Self::card_header(
                    c.name.clone(),
                    Self::command_badge(&c.command, c.port.is_some(), cx),
                    Self::server_switch(("bsp-enabled", ix), c.enabled, crate::servers::Kind::Bsp, d.source.clone(), cx),
                    Self::file_actions(("bsp-edit", ix), crate::servers::Kind::Bsp, d.source.clone(), cx),
                );
                let mut rows = div()
                    .flex()
                    .flex_col()
                    .child(Self::fact("File type", format!("{} (.{})", d.file_type, d.extensions.join(", ."))))
                    .child(Self::fact("Command", [c.command.clone(), join_args(&c.args)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")));
                if let Some(port) = c.port {
                    rows = rows.child(Self::fact("TCP port", port.to_string()));
                }
                if !c.root_markers.is_empty() {
                    rows = rows.child(Self::fact("Root markers", c.root_markers.join(", ")));
                }
                if !c.env.is_empty() {
                    rows = rows.child(Self::fact("Environment", format_env(&c.env)));
                }
                Self::card(header, rows).into_any_element()
            })
            .collect();
        self.servers_page(crate::servers::Kind::Bsp, cards, cx)
    }

    fn dap_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let defs = ActionsStore::get(cx).map(|s| s.dap_adapters()).unwrap_or_default();
        let selected = self.selected_server.filter(|i| *i < defs.len());
        let cards: Vec<gpui::AnyElement> = defs
            .iter()
            .enumerate()
            .filter(|(ix, _)| selected == Some(*ix))
            .map(|(ix, d)| {
                let c = crate::servers::dap_config(d);
                let header = Self::card_header(
                    c.name.clone(),
                    Self::command_badge(&c.command, c.port.is_some(), cx),
                    Self::server_switch(("dap-enabled", ix), c.enabled, crate::servers::Kind::Dap, d.source.clone(), cx),
                    Self::file_actions(("dap-edit", ix), crate::servers::Kind::Dap, d.source.clone(), cx),
                );
                let mut rows = div()
                    .flex()
                    .flex_col()
                    .child(Self::fact("File type", format!("{} (.{})", d.file_type, d.extensions.join(", ."))))
                    .child(Self::fact("Command", [c.command.clone(), join_args(&c.args)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")))
                    .child(Self::fact("Adapter type", c.adapter_type.clone()));
                if let Some(port) = c.port {
                    rows = rows.child(Self::fact("TCP port", port.to_string()));
                }
                if !c.launch_defaults.trim().is_empty() {
                    rows = rows.child(Self::fact("Launch defaults", c.launch_defaults.clone()));
                }
                Self::card(header, rows).into_any_element()
            })
            .collect();
        self.servers_page(crate::servers::Kind::Dap, cards, cx)
    }
}


impl SettingsView {
    /// Ask the configured server which models it has (for the drop-down).
    fn load_models(&mut self, cx: &mut Context<Self>) {
        let settings = SettingsStore::get(cx).agent.clone();
        let endpoint = crate::agent_panel::endpoint(&settings);
        self.agent_models_loading = true;
        cx.notify();
        let task = crate::runtime::spawn(cx, async move { ide_agent::list_models(&endpoint).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.agent_models_loading = false;
                this.agent_models = Some(match result {
                    Ok(Ok(mut models)) => {
                        models.sort();
                        models.dedup();
                        Ok(models)
                    }
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(e) => Err(e.to_string()),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The font row: a text box with a drop-down of the installed fonts, narrowed by what is typed.
    fn font_picker(&self, current: String, cx: &mut Context<Self>) -> gpui::AnyElement {
        let open = self.font_menu_open;
        let list = open.then(|| {
            let typed = self.font_family.read(cx).text().trim().to_lowercase();
            let exact = self.font_names.iter().any(|f| f.to_lowercase() == typed);
            let shown: Vec<&String> = self.font_names.iter().filter(|f| typed.is_empty() || exact || f.to_lowercase().contains(&typed)).collect();
            let body = if shown.is_empty() {
                div().px_3().py_2().text_size(px(12.)).text_color(c(theme::TEXT_MUTED())).child("No installed font matches. The name you typed is used as is.").into_any_element()
            } else {
                div()
                    .id("font-list")
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .py_1()
                    .children(shown.into_iter().enumerate().map(|(i, name)| {
                        let selected = *name == current;
                        let pick = name.clone();
                        div()
                            .id(("font-option", i))
                            .h(px(28.))
                            .mx_1()
                            .px_2()
                            .rounded(px(5.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .text_size(px(12.5))
                            .text_color(c(if selected { theme::TEXT() } else { theme::TEXT_MUTED() }))
                            .when(selected, |d| d.bg(c(theme::BG_ACTIVE())))
                            .hover(|s| s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT())).cursor_pointer())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.font_family.update(cx, |f, cx| f.set_text(&pick, cx));
                                this.font_menu_open = false;
                                cx.notify();
                            }))
                            .child(div().w(px(14.)).flex_shrink_0().text_color(c(theme::TEXT_ACCENT())).child(if selected { "\u{2713}" } else { "" }))
                            .child(div().min_w_0().truncate().child(name.clone()))
                    }))
                    .into_any_element()
            };
            gpui::deferred(
                div()
                    .absolute()
                    .top(px(36.))
                    .left_0()
                    .right_0()
                    .rounded(px(8.))
                    .bg(c(theme::BG_OVERLAY()))
                    .border_1()
                    .border_color(c(theme::BORDER_STRONG()))
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.font_menu_open = false;
                        cx.notify();
                    }))
                    .child(body),
            )
            .with_priority(20)
        });
        div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().child(self.font_family.clone()))
            .child(
                div()
                    .id("font-dropdown")
                    .h(px(32.))
                    .w(px(32.))
                    .flex_shrink_0()
                    .rounded(px(7.))
                    .bg(c(theme::BG_INPUT()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
                    .tooltip(crate::widgets::tip("Choose from the installed fonts"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.font_menu_open = !this.font_menu_open;
                        if this.font_menu_open && this.font_names.is_empty() {
                            let mut names = cx.text_system().all_font_names();
                            names.retain(|n| !n.starts_with('.') && !n.starts_with('@'));
                            names.sort_by_key(|n| n.to_lowercase());
                            names.dedup();
                            this.font_names = names;
                        }
                        cx.notify();
                    }))
                    .child(icon_sized(Icon::ChevronDown, px(14.)).text_color(c(theme::TEXT_MUTED()))),
            )
            .children(list)
            .into_any_element()
    }

    /// The model row: a text box (any name can be typed) with a drop-down of the server's models.
    fn model_picker(&self, current: String, cx: &mut Context<Self>) -> gpui::AnyElement {
        let open = self.model_menu_open;
        let list = open.then(|| {
            let body = match (&self.agent_models, self.agent_models_loading) {
                (_, true) => div().px_3().py_2().text_size(px(12.)).text_color(c(theme::TEXT_MUTED())).child("Loading models...").into_any_element(),
                (Some(Err(e)), _) => div()
                    .px_3()
                    .py_2()
                    .text_size(px(12.))
                    .text_color(c(theme::ERROR()))
                    .child(format!("Could not list models: {e}. Type the model name instead."))
                    .into_any_element(),
                (Some(Ok(models)), _) if models.is_empty() => {
                    div().px_3().py_2().text_size(px(12.)).text_color(c(theme::TEXT_MUTED())).child("The server reported no models.").into_any_element()
                }
                (Some(Ok(models)), _) => div()
                    .id("model-list")
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .py_1()
                    .children(models.iter().enumerate().map(|(i, name)| {
                        let selected = *name == current;
                        let pick = name.clone();
                        div()
                            .id(("model-option", i))
                            .h(px(28.))
                            .mx_1()
                            .px_2()
                            .rounded(px(5.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .text_size(px(12.5))
                            .text_color(c(if selected { theme::TEXT() } else { theme::TEXT_MUTED() }))
                            .when(selected, |d| d.bg(c(theme::BG_ACTIVE())))
                            .hover(|s| s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT())).cursor_pointer())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.agent_model.update(cx, |f, cx| f.set_text(&pick, cx));
                                this.model_menu_open = false;
                                cx.notify();
                            }))
                            .child(div().w(px(14.)).flex_shrink_0().text_color(c(theme::TEXT_ACCENT())).child(if selected { "\u{2713}" } else { "" }))
                            .child(div().min_w_0().truncate().child(name.clone()))
                    }))
                    .into_any_element(),
                (None, false) => div().px_3().py_2().into_any_element(),
            };
            gpui::deferred(
                div()
                    .absolute()
                    .top(px(36.))
                    .left_0()
                    .right_0()
                    .rounded(px(8.))
                    .bg(c(theme::BG_OVERLAY()))
                    .border_1()
                    .border_color(c(theme::BORDER_STRONG()))
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.model_menu_open = false;
                        cx.notify();
                    }))
                    .child(body),
            )
            .with_priority(20)
        });
        div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().child(self.agent_model.clone()))
            .child(
                div()
                    .id("model-dropdown")
                    .h(px(32.))
                    .w(px(32.))
                    .flex_shrink_0()
                    .rounded(px(7.))
                    .bg(c(theme::BG_INPUT()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
                    .tooltip(crate::widgets::tip("Choose from the models on the server"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.model_menu_open = !this.model_menu_open;
                        if this.model_menu_open {
                            this.load_models(cx);
                        }
                        cx.notify();
                    }))
                    .child(icon_sized(Icon::ChevronDown, px(14.)).text_color(c(theme::TEXT_MUTED()))),
            )
            .children(list)
            .into_any_element()
    }

    fn test_connection(&mut self, cx: &mut Context<Self>) {
        let settings = SettingsStore::get(cx).agent.clone();
        let endpoint = crate::agent_panel::endpoint(&settings);
        self.agent_test = Some(("Testing...".into(), false));
        cx.notify();
        let task = crate::runtime::spawn(cx, async move { ide_agent::list_models(&endpoint).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.agent_test = Some(match result {
                    Ok(Ok(models)) if models.contains(&settings.model) => {
                        (format!("Connected. {} models available, including '{}'.", models.len(), settings.model), false)
                    }
                    Ok(Ok(models)) => (
                        format!("Connected, but model '{}' is not installed. Available: {}", settings.model, models.iter().take(8).cloned().collect::<Vec<_>>().join(", ")),
                        true,
                    ),
                    Ok(Err(e)) => (e.to_string(), true),
                    Err(e) => (e.to_string(), true),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Switch to the Coding Agent page.
    pub fn show_agent(&mut self, cx: &mut Context<Self>) {
        self.section = Section::Agent;
        self.selected_server = None;
        cx.notify();
    }

    fn group_title(text: &'static str) -> gpui::Div {
        div().pt(px(18.)).pb(px(2.)).text_size(px(10.5)).text_color(c(theme::TEXT_FAINT())).child(text)
    }

    /// Add the server typed into the form to the settings.
    fn add_mcp_server(&mut self, cx: &mut Context<Self>) {
        let name = self.mcp_name.read(cx).text().trim().to_string();
        let use_url = self.mcp_use_url;
        let line = if use_url { self.mcp_url.read(cx).text() } else { self.mcp_command.read(cx).text() }.trim().to_string();
        let fail = |this: &mut Self, msg: String, cx: &mut Context<Self>| {
            this.mcp_error = Some(msg);
            cx.notify();
        };
        if name.is_empty() {
            return fail(self, "Give the server a name.".into(), cx);
        }
        if line.is_empty() {
            return fail(self, if use_url { "Enter the URL of the server.".into() } else { "Enter the command that starts the server.".into() }, cx);
        }
        let agent_name = crate::agent_mcp::agent_name(&name);
        if SettingsStore::get(cx).agent.mcp_servers.iter().any(|s| crate::agent_mcp::agent_name(&s.name) == agent_name) {
            return fail(self, format!("There is already a server called '{name}'."), cx);
        }
        let mut server = ide_core::settings::McpServerConfig { name, ..Default::default() };
        if use_url {
            let is_http = line.starts_with("http://") || line.starts_with("https://");
            let is_address = !line.contains(char::is_whitespace)
                && !line.contains(['\\', '/'])
                && line.rsplit_once(':').is_some_and(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok());
            if is_http {
                server.url = line;
                let header = self.mcp_header.read(cx).text().trim().to_string();
                if !header.is_empty() {
                    match header.split_once(':') {
                        Some((k, v)) if !k.trim().is_empty() && !v.trim().is_empty() => {
                            server.headers.insert(k.trim().to_string(), v.trim().to_string());
                        }
                        _ => return fail(self, "A header is written as 'Name: value'.".into(), cx),
                    }
                }
            } else if is_address {
                server.address = line;
            } else {
                return fail(self, "Enter an http:// or https:// URL, or host:port of a server that is already listening.".into(), cx);
            }
        } else {
            let mut parts = crate::agent_mcp::split_command_line(&line).into_iter();
            server.command = parts.next().unwrap_or_default();
            server.args = parts.collect();
        }
        SettingsStore::update(cx, |s| s.agent.mcp_servers.push(server));
        // Show the details of the new server.
        self.selected_server = Some(SettingsStore::get(cx).agent.mcp_servers.len() - 1);
        self.mcp_error = None;
        for field in [&self.mcp_name, &self.mcp_command, &self.mcp_url, &self.mcp_header] {
            field.update(cx, |f, cx| f.set_text("", cx));
        }
        cx.notify();
    }

    /// The Command / URL switch of the add form.
    fn mcp_kind_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let option = |id: &'static str, label: &'static str, url: bool, cx: &mut Context<Self>| {
            let on = self.mcp_use_url == url;
            div()
                .id(id)
                .px_3()
                .h(px(26.))
                .flex()
                .items_center()
                .text_size(px(12.))
                .when(on, |d| d.bg(c(theme::ACCENT())).text_color(c(0xffffff)))
                .when(!on, |d| d.bg(c(theme::BG_INPUT())).text_color(c(theme::TEXT_MUTED())).hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer()))
                .child(label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mcp_use_url = url;
                    this.mcp_error = None;
                    cx.notify();
                }))
        };
        div()
            .flex()
            .flex_row()
            .rounded(px(5.))
            .overflow_hidden()
            .child(option("mcp-kind-command", "Command", false, cx))
            .child(option("mcp-kind-url", "URL", true, cx))
    }

    /// The MCP Servers page: the form to add a server, or the details of the server picked in the left-hand
    /// list (the configured servers are listed there, not here).
    fn mcp_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let a = SettingsStore::get(cx).agent.clone();
        let selected = self.selected_server.filter(|i| *i < a.mcp_servers.len());
        let live = crate::agent_mcp::AgentMcp::get(cx);
        let status = live.status.clone();
        let cards: Vec<gpui::AnyElement> = a
            .mcp_servers
            .iter()
            .enumerate()
            .filter(|(ix, _)| selected == Some(*ix))
            .map(|(ix, server)| {
                let badge = if !server.enabled {
                    ("off".to_string(), theme::TEXT_FAINT())
                } else {
                    match status.get(&server.name) {
                        Some((text, true)) => {
                            let short: String = text.chars().take(80).collect();
                            (if text.chars().count() > 80 { format!("{short}...") } else { short }, theme::ERROR())
                        }
                        Some((text, false)) => (text.clone(), 0x89d185),
                        None => ("starting...".to_string(), theme::TEXT_MUTED()),
                    }
                };
                let header = Self::card_header(
                    server.name.clone(),
                    Some(badge),
                    Self::toggle(("mcp-enabled", ix), server.enabled, move |s, v| {
                        if let Some(c) = s.agent.mcp_servers.get_mut(ix) {
                            c.enabled = v;
                        }
                    }),
                    Self::pill(("mcp-remove", ix), "Remove".into()).on_click(move |_: &ClickEvent, _, cx| {
                        SettingsStore::update(cx, |s| {
                            if ix < s.agent.mcp_servers.len() {
                                s.agent.mcp_servers.remove(ix);
                            }
                        })
                    }),
                );
                let what = if !server.url.trim().is_empty() {
                    ("URL", server.url.clone())
                } else if !server.address.trim().is_empty() {
                    ("Address", server.address.clone())
                } else {
                    ("Command", [server.command.clone(), join_args(&server.args)].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" "))
                };
                let mut rows = div().flex().flex_col().child(Self::fact(what.0, what.1)).child(Self::row(
                    "Run its tools without asking",
                    Some("Off: every call the agent makes is asked for in the agent panel (with a button to stop asking). Turn it on only for servers you trust".into()),
                    Self::toggle(("mcp-auto", ix), server.auto_approve, move |s, v| {
                        if let Some(c) = s.agent.mcp_servers.get_mut(ix) {
                            c.auto_approve = v;
                        }
                    }),
                ));
                if !server.env.is_empty() {
                    rows = rows.child(Self::fact("Environment", format_env(&server.env)));
                }
                if !server.headers.is_empty() {
                    // Values stay hidden: they are usually credentials.
                    rows = rows.child(Self::fact("Headers", server.headers.keys().cloned().collect::<Vec<_>>().join(", ")));
                }
                let key = crate::agent_mcp::agent_name(&server.name);
                let tools: Vec<&crate::agent_mcp::McpTool> = live.tools.iter().filter(|t| t.server == key).collect();
                // The tools are rows like the settings above them (a row is known to lay out at any window size).
                // (Text goes into a row: a bare text block in this column collapses to one character wide in wide windows.)
                rows = rows.child(div().w_full().pt(px(12.)).flex().flex_row().child(div().text_size(px(10.5)).text_color(c(theme::TEXT_FAINT())).child(format!("TOOLS ({})", tools.len()))));
                if tools.is_empty() {
                    rows = rows.child(div().w_full().py(px(6.)).flex().flex_row().child(div().text_size(px(12.)).text_color(c(theme::TEXT_MUTED())).child(if server.enabled {
                        "No tools yet: they are listed once the server is connected."
                    } else {
                        "The server is switched off."
                    })));
                }
                for t in &tools {
                    let description: String = t.info.description.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(240).collect();
                    let params = t.info.params_summary();
                    let mut text = description;
                    if !params.is_empty() {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(&format!("Arguments: {params}"));
                    }
                    rows = rows.child(Self::row(&t.info.name, None, div().text_size(px(12.)).text_color(c(theme::TEXT_MUTED())).child(text)));
                }
                Self::card(header, rows).into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .py_2()
            .children(cards)
            .children(selected.is_none().then(|| Self::group_title("ADD A SERVER")))
            .children(selected.is_none().then(|| {
                let url = self.mcp_use_url;
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(Self::row("Name", Some("How the agent refers to the server".into()), self.mcp_name.clone()))
                    .child(Self::row("Type", Some("A program the editor starts, or a server reached by URL".into()), self.mcp_kind_switch(cx)))
                    .when(!url, |d| {
                        d.child(Self::row("Command", Some("The program and its arguments".into()), self.mcp_command.clone()))
                    })
                    .when(url, |d| {
                        d.child(Self::row("URL", Some("http:// or https:// (Streamable HTTP or HTTP + SSE), or host:port of a server that is already listening".into()), self.mcp_url.clone()))
                            .child(Self::row("Header", Some("Optional, sent with every request (kept in plain text)".into()), self.mcp_header.clone()))
                    })
                    .child(div().pt(px(8.)).flex().flex_row().child(Self::pill("mcp-add", "Add server".into()).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.add_mcp_server(cx)))))
                    .children(self.mcp_error.clone().map(|e| div().pt(px(8.)).text_size(px(12.)).text_color(c(theme::ERROR())).child(e)))
            }))
    }

    fn agent_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let a = SettingsStore::get(cx).agent.clone();
        let test = self.agent_test.clone();
        div()
            .flex()
            .flex_col()
            .child(div().pt(px(4.)).text_size(px(10.5)).text_color(c(theme::TEXT_FAINT())).child("CONNECTION"))
            .child(Self::row("Server URL", Some("Ollama is http://localhost:11434. Both http and https work".into()), self.agent_base_url.clone()))
            .child(Self::row(
                "OpenAI-compatible API",
                Some("Off: Ollama's /api/chat. On: /v1/chat/completions (LM Studio, llama.cpp, vLLM...)".into()),
                Self::toggle("agent-openai", a.api_kind == "openai", |s, v| {
                    s.agent.api_kind = if v { "openai".into() } else { "ollama".into() }
                }),
            ))
            .child(Self::row("Model", Some("Pick one from the server, or type a name".into()), self.model_picker(a.model.clone(), cx)))
            .child(Self::row("API key", Some("Sent as a Bearer token; empty for local servers".into()), self.agent_api_key.clone()))
            .child(Self::row(
                "Test connection",
                Some("Checks the server and the selected model".into()),
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().flex().flex_row().child(
                        Self::pill("agent-test", "Test connection".into()).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.test_connection(cx))),
                    ))
                    .children(test.map(|(msg, bad)| div().text_size(px(12.)).text_color(c(if bad { theme::ERROR() } else { 0x89d185 })).child(msg))),
            ))
            .child(Self::group_title("GENERATION"))
            .child(Self::row(
                "Temperature",
                Some("Lower is more deterministic".into()),
                Self::stepper(
                    ("agent-temp-dec", "agent-temp-inc"),
                    format!("{:.1}", a.temperature),
                    |s| s.agent.temperature = (((s.agent.temperature * 10.0).round() - 1.0) / 10.0).max(0.0),
                    |s| s.agent.temperature = (((s.agent.temperature * 10.0).round() + 1.0) / 10.0).min(2.0),
                ),
            ))
            .child(Self::row(
                "Context window (tokens)",
                Some("Sent to Ollama as num_ctx; history is trimmed to fit".into()),
                Self::stepper(
                    ("agent-ctx-dec", "agent-ctx-inc"),
                    a.context_window.to_string(),
                    |s| s.agent.context_window = s.agent.context_window.saturating_sub(4096).max(2048),
                    |s| s.agent.context_window = (s.agent.context_window + 4096).min(262_144),
                ),
            ))
            .child(Self::group_title("PERMISSIONS"))
            .child(Self::row(
                "Allow file edit proposals",
                Some("Edits are shown as a diff and need your click to apply".into()),
                Self::toggle("agent-edits", a.allow_file_edits, |s, v| s.agent.allow_file_edits = v),
            ))
            .child(Self::row(
                "Let the agent read the project",
                Some("It sees the directory structure and can read, list and search files by itself (read-only, inside the workspace)".into()),
                Self::toggle("agent-reads", a.allow_file_reads, |s, v| s.agent.allow_file_reads = v),
            ))
            .child(Self::row(
                "Allow command proposals",
                Some("Each command needs your explicit Run click".into()),
                Self::toggle("agent-run", a.allow_run_commands, |s, v| s.agent.allow_run_commands = v),
            ))
            .child(Self::group_title("RESPONSES"))
            .child(Self::row(
                "Generative UI (OpenUI)",
                Some("Cards, tables, charts, forms and buttons drawn in the agent panel. Uses the same model and server".into()),
                Self::toggle("agent-openui", a.openui_enabled, |s, v| s.agent.openui_enabled = v),
            ))
            .child(Self::group_title("INSTRUCTIONS"))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .py_3()
                    .child(div().text_size(px(13.)).child("Extra instructions"))
                    .child(div().text_size(px(11.)).text_color(c(theme::TEXT_MUTED())).child("Appended to the agent's system prompt. Long prompts are fine: the box scrolls."))
                    .child(
                        div()
                            .w_full()
                            .h(px(300.))
                            .rounded(px(7.))
                            .bg(c(theme::BG_INPUT()))
                            .border_1()
                            .border_color(c(theme::BORDER()))
                            .overflow_hidden()
                            .child(self.agent_prompt.clone()),
                    ),
            )
    }
}
