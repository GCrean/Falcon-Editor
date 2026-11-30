//! Top-level window content: tab bar, sidebar, active pane and status bar, plus the
//! open / save / close / quit flows (including unsaved-change confirmation).
use std::path::{Path, PathBuf};

use std::time::Duration;

use gpui::{
    div, prelude::*, px, App, ClickEvent, Context, Entity, EntityId, FocusHandle, Focusable,
    KeyDownEvent, Keystroke, MouseButton, PathPromptOptions, PromptLevel, SharedString, Subscription, Task, Window,
};
use ide_actions::{project_root, ActionDef, FileTypeActions, RunSpec, TemplateContext};
use ide_agent::{build_context, resolve_in_workspace, unified_diff, ContextInput, DiagLine, Proposal, SelectionInfo};
use ide_core::settings::EditorSettings;
use std::collections::{BTreeSet, HashMap, HashSet};
use ide_core::{Buffer, CoreError, FileTree, TreeEntry};

use crate::actions::*;
use crate::agent_panel::{AgentEvent, AgentPanel, Card, CardState, Prepared};
use crate::features::Features;
use crate::find_bar::{FindBar, FindEvent};
use crate::search_panel::{SearchEvent, SearchPanel};
use crate::actions_store::ActionsStore;
use crate::bsp_hub::BspHub;
use crate::preview_panel::PreviewPanel;
use crate::psp_hub::PspHub;
use crate::agent_mcp::McpHub;
use crate::build_panel::{BuildEvent, BuildPanel};
use crate::command_palette::{Command, CommandPalette, Entry, GitCmd, PaletteEvent};
use crate::debug_hub::{DebugHub, DebugHubEvent};
use crate::debug_panel::DebugPanel;
use crate::lsp_hub::{LspHub, NavKind};
use crate::mcp::{McpController, McpMessage, McpRequest, McpState};
use ide_mcp::{SearchOptions, ToolOutput};
use crate::output_panel::{Dock, OutputEvent, OutputPanel};
use crate::problems_panel::{ProblemsEvent, ProblemsPanel};
use crate::editor::{CompletionRequested, ContextMenuRequested, EditorChanged, MarkHovered, EditorView, GutterClicked, HoverCancelled, HoverRequested};
use crate::runtime;
use crate::settings_store::SettingsStore;
use crate::settings_view::SettingsView;
use crate::theme::{self, c};

mod files;
mod find;
mod git;
mod menubar;
mod printing;
mod ui;

/// Narrowest the agent panel can be dragged.
const AGENT_MIN_WIDTH: f32 = 320.;

/// A file that is not text (a picture, a model...) shown by the preview in its own tab.
struct PreviewDoc {
    path: PathBuf,
}

enum Tab {
    Editor(Entity<EditorView>),
    Settings(Entity<SettingsView>),
    Preview(Entity<PreviewDoc>),
}

impl Tab {
    fn id(&self) -> EntityId {
        match self {
            Tab::Editor(e) => e.entity_id(),
            Tab::Settings(s) => s.entity_id(),
            Tab::Preview(p) => p.entity_id(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BottomPanel {
    Output,
    Problems,
    Debug,
    Search,
    Build,
}

pub struct Workspace {
    tabs: Vec<Tab>,
    active: usize,
    tree: FileTree,
    tree_entries: Vec<TreeEntry>,
    status: Option<(SharedString, bool)>,
    focus_handle: FocusHandle,
    next_untitled: u32,
    window_title: String,
    output: Entity<OutputPanel>,
    output_visible: bool,
    panel: BottomPanel,
    lsp: Entity<LspHub>,
    bsp: Entity<BspHub>,
    psp: Entity<PspHub>,
    /// The MCP servers of the coding agent.
    agent_mcp: Entity<McpHub>,
    preview_panel: Entity<PreviewPanel>,
    preview_visible: bool,
    /// Tells the preview that something is drawn over it, so the native web view must hide.
    preview_suppress: std::rc::Rc<std::cell::Cell<bool>>,
    preview_width: f32,
    /// The window's scale factor, passed to preview servers in the viewport.
    window_scale: f32,
    preview_resize: Option<(f32, f32)>,
    build_panel: Entity<BuildPanel>,
    debug: Entity<DebugHub>,
    problems: Entity<ProblemsPanel>,
    debug_panel: Entity<DebugPanel>,
    hover: Option<(SharedString, Option<gpui::Point<gpui::Pixels>>)>,
    /// Bumped per hover request so a slow answer for an old word is discarded.
    hover_gen: u64,
    /// Bumped to cancel a pending "hide the popup" timer.
    hover_hide_gen: u64,
    hover_card_hovered: bool,
    lsp_paths: HashMap<EntityId, PathBuf>,
    synced: HashMap<EntityId, u64>,
    pending_sync: HashSet<EntityId>,
    reconcile_gen: u64,
    agent: Entity<AgentPanel>,
    agent_visible: bool,
    /// Width of the right-docked agent panel, and the drag in progress (pointer x, width at the start).
    agent_width: f32,
    agent_resize: Option<(f32, f32)>,
    sidebar_visible: bool,
    find_bar: Entity<FindBar>,
    find_visible: bool,
    find_cache: Option<find::FindCache>,
    search: Entity<SearchPanel>,
    search_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pending_select: Option<find::PendingSelect>,
    /// Output-panel run id -> (agent message, proposal index, command) for results fed back to the agent.
    run_links: HashMap<u64, (u64, usize, String)>,
    mcp: McpController,
    /// Output-panel run id -> the MCP `run_action` call waiting for that process to finish.
    mcp_waiters: HashMap<u64, tokio::sync::oneshot::Sender<ToolOutput>>,
    palette: Option<Entity<CommandPalette>>,
    repo: Option<ide_git::Repo>,
    git_status: Option<ide_git::Status>,
    /// Committed text of open files (`None`: not in HEAD), by absolute path.
    git_bases: HashMap<PathBuf, Option<std::sync::Arc<String>>>,
    git_head: Option<String>,
    git_busy: bool,
    /// Bumped per repository search so the answer for a folder that is no longer open is dropped.
    git_search: u64,
    git_pending: bool,
    git_truncated: bool,
    git_next_poll: Option<std::time::Instant>,
    /// Label of the git operation that is running, if any.
    git_op: Option<String>,
    menu_open: Option<usize>,
    /// The Recent Files flyout of the File menu is showing.
    recent_open: bool,
    about_open: bool,
    context_menu: Option<files::ContextMenu>,
    name_prompt: Option<files::NamePrompt>,
    /// Last seen (modified time, size) of each open file, to notice changes made outside the IDE.
    disk_stamps: HashMap<PathBuf, (std::time::SystemTime, u64)>,
    tabs_scroll: gpui::ScrollHandle,
    /// Tabs of the previous run are still being reopened; the session must not be saved half-restored.
    restoring_session: bool,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(root: PathBuf, files: Vec<crate::cli::Target>, blank_tab: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (mcp_tx, mut mcp_rx) = tokio::sync::mpsc::unbounded_channel::<McpMessage>();
        let lsp = cx.new(|_| LspHub::new(root.clone()));
        let debug = cx.new(|_| DebugHub::new());
        let psp = cx.new(|_| PspHub::new(root.clone()));
        let agent_mcp = cx.new(|_| McpHub::new());
        let preview_panel = cx.new(|cx| PreviewPanel::new(psp.clone(), cx));
        let bsp = cx.new(|_| BspHub::new(root.clone()));
        let build_panel = cx.new(|cx| BuildPanel::new(bsp.clone(), cx));
        let problems = cx.new(|cx| ProblemsPanel::new(lsp.clone(), cx));
        let debug_panel = cx.new(|cx| DebugPanel::new(debug.clone(), cx));
        let search_root = root.clone();
        let tree = FileTree::new(root);
        let tree_entries = tree.visible_entries();
        let mut this = Self {
            tabs: Vec::new(),
            active: 0,
            tree,
            tree_entries,
            status: cx.global::<SettingsStore>().load_error.clone().map(|e| (e.into(), true)),
            focus_handle: cx.focus_handle(),
            next_untitled: 1,
            window_title: String::new(),
            output: cx.new(|_| OutputPanel::new()),
            output_visible: false,
            panel: BottomPanel::Output,
            lsp: lsp.clone(),
            debug: debug.clone(),
            problems: problems.clone(),
            bsp: bsp.clone(),
            psp: psp.clone(),
            agent_mcp: agent_mcp.clone(),
            preview_panel: preview_panel.clone(),
            preview_visible: false,
            preview_suppress: preview_panel.read(cx).suppress_flag(),
            preview_width: 460.,
            window_scale: 1.,
            preview_resize: None,
            build_panel: build_panel.clone(),
            debug_panel: debug_panel.clone(),
            hover: None,
            hover_gen: 0,
            hover_hide_gen: 0,
            hover_card_hovered: false,
            lsp_paths: HashMap::new(),
            synced: HashMap::new(),
            pending_sync: HashSet::new(),
            reconcile_gen: 0,
            agent: cx.new(AgentPanel::new),
            agent_visible: false,
            agent_width: SettingsStore::get(cx).agent.panel_width.clamp(AGENT_MIN_WIDTH, 2000.),
            agent_resize: None,
            sidebar_visible: true,
            find_bar: cx.new(FindBar::new),
            find_visible: false,
            find_cache: None,
            search: cx.new(|cx| SearchPanel::new(search_root, cx)),
            search_cancel: Default::default(),
            pending_select: None,
            run_links: HashMap::new(),
            mcp: McpController::new(runtime::handle(cx), mcp_tx),
            mcp_waiters: HashMap::new(),
            palette: None,
            repo: None,
            git_status: None,
            git_bases: HashMap::new(),
            git_head: None,
            git_busy: false,
            git_search: 0,
            git_pending: false,
            git_truncated: false,
            git_next_poll: None,
            git_op: None,
            menu_open: None,
            recent_open: false,
            about_open: false,
            context_menu: None,
            name_prompt: None,
            disk_stamps: HashMap::new(),
            tabs_scroll: gpui::ScrollHandle::new(),
            restoring_session: false,
            _subscriptions: Vec::new(),
        };
        Self::start_disk_watch(cx);
        cx.spawn(async move |this, cx| {
            while let Some(message) = mcp_rx.recv().await {
                if this.update(cx, |this, cx| this.on_mcp_message(message, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        this.start_mcp(cx);
        this.init_git(cx);
        // Shortcuts (F5, F10, ...) are handled by this view, so something inside it must hold the focus.
        this._subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() && window.focused(cx).is_none() {
                this.focus_active(window, cx);
            }
            if window.is_window_active() {
                this.refresh_git(cx);
            }
        }));
        let output = this.output.clone();
        this._subscriptions.push(cx.observe(&output, |_, _, cx| cx.notify()));
        this._subscriptions.push(cx.subscribe(&output, |this, panel, ev: &OutputEvent, cx| match ev {
            OutputEvent::Finished { id, code, tail } => this.on_run_finished(*id, *code, tail, cx),
            OutputEvent::Close => {
                this.output_visible = false;
                cx.notify();
            }
            OutputEvent::ToggleDock => {
                panel.update(cx, |p, _| {
                    p.dock = if p.dock == Dock::Bottom { Dock::Right } else { Dock::Bottom };
                });
                cx.notify();
            }
        }));
        // Settings edits restart only the language servers whose config changed, after typing pauses.
        this._subscriptions.push(cx.observe_global::<SettingsStore>(|this, cx| {
            this.reconcile_gen += 1;
            let generation = this.reconcile_gen;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(700)).await;
                this.update(cx, |this, cx| {
                    if this.reconcile_gen == generation {
                        this.lsp.update(cx, |h, cx| h.reconcile(cx));
                        this.bsp.update(cx, |h, cx| h.reconcile(cx));
                        this.psp.update(cx, |h, cx| h.reconcile(cx));
                        this.agent_mcp.update(cx, |h, cx| h.reconcile(cx));
                    }
                })
                .ok();
            })
            .detach();
        }));
        this._subscriptions.push(cx.observe(&bsp, |this, _, cx| {
            this.decorate_editors(cx);
            cx.notify();
        }));
        this._subscriptions.push(cx.subscribe(&build_panel, |this, _, ev: &BuildEvent, cx| match ev {
            BuildEvent::Close => {
                this.output_visible = false;
                cx.notify();
            }
        }));
        this.bsp.update(cx, |h, cx| h.discover_workspace(cx));
        this._subscriptions.push(cx.observe(&psp, |this, _, cx| {
            this.decorate_editors(cx);
            this.close_preview_if_unavailable(cx);
            cx.notify();
        }));
        this.agent_mcp.update(cx, |h, cx| h.reconcile(cx));
        this._subscriptions.push(cx.observe(&lsp, |this, _, cx| {
            this.decorate_editors(cx);
            cx.notify();
        }));
        this._subscriptions.push(cx.observe(&debug, |this, _, cx| {
            this.decorate_editors(cx);
            cx.notify();
        }));
        let (find_bar, search) = (this.find_bar.clone(), this.search.clone());
        this._subscriptions.push(cx.subscribe_in(&find_bar, window, |this, _, ev: &FindEvent, window, cx| this.on_find_event(ev, window, cx)));
        this._subscriptions.push(cx.subscribe_in(&search, window, |this, _, ev: &SearchEvent, window, cx| this.on_search_event(ev, window, cx)));
        this._subscriptions.push(cx.subscribe_in(&problems, window, |this, _, ev: &ProblemsEvent, window, cx| match ev {
            ProblemsEvent::Open { path, line, col } => this.open_path_at(path.clone(), Some((*line, *col)), window, cx),
            ProblemsEvent::Restart => this.lsp.update(cx, |h, cx| h.restart_all(cx)),
        }));
        this._subscriptions.push(cx.subscribe_in(&debug, window, |this, _, ev: &DebugHubEvent, window, cx| match ev {
            DebugHubEvent::Navigate { path, line } => this.open_path_at(path.clone(), Some((*line, 0)), window, cx),
        }));
        let agent = this.agent.clone();
        this._subscriptions.push(cx.subscribe_in(&agent, window, |this, _, ev: &AgentEvent, window, cx| {
            this.on_agent_event(ev, window, cx)
        }));
        // A plain launch starts with an empty file; one given only a folder shows the welcome page instead.
        if files.is_empty() && blank_tab {
            let saved = SettingsStore::get(cx).open_tabs.clone();
            if saved.is_empty() {
                this.new_file(window, cx);
            } else {
                let active = SettingsStore::get(cx).active_tab.clone();
                this.restore_tabs(saved, active, window, cx);
            }
        }
        for f in files {
            if f.path.exists() {
                this.open_path_at(f.path, f.goto, window, cx);
            } else {
                // A name that does not exist yet opens as an empty file with that name (saving creates it).
                let buffer = Buffer::from_bytes(f.path.clone(), Vec::new());
                match buffer {
                    Ok(buffer) => this.add_editor(buffer, window, cx),
                    Err(e) => this.set_status(format!("Could not open {}: {e}", f.path.display()), true, cx),
                }
            }
        }
        this
    }

    /// The widest the agent panel may be: the editor keeps at least ~420 px beside the explorer.
    fn agent_max_width(&self, viewport: f32) -> f32 {
        (viewport - 466. - if self.sidebar_visible { 252. } else { 0. }).max(AGENT_MIN_WIDTH)
    }

    /// End a drag of the agent panel's edge and remember the width.
    fn finish_agent_resize(&mut self, cx: &mut Context<Self>) {
        if self.agent_resize.take().is_some() {
            let width = self.agent_width;
            SettingsStore::update(cx, |s| s.agent.panel_width = width);
            cx.notify();
        }
    }

    fn set_status(&mut self, msg: impl Into<SharedString>, is_error: bool, cx: &mut Context<Self>) {
        self.status = Some((msg.into(), is_error));
        cx.notify();
    }

    fn refresh_tree(&mut self) {
        self.tree_entries = self.tree.visible_entries();
    }

    fn active_editor(&self) -> Option<Entity<EditorView>> {
        match self.tabs.get(self.active) {
            Some(Tab::Editor(e)) => Some(e.clone()),
            _ => None,
        }
    }

    fn editors(&self) -> Vec<Entity<EditorView>> {
        self.tabs.iter().filter_map(|t| if let Tab::Editor(e) = t { Some(e.clone()) } else { None }).collect()
    }

    fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.tabs.get(self.active) {
            Some(Tab::Editor(e)) => window.focus(&e.focus_handle(cx)),
            _ => window.focus(&self.focus_handle),
        }
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.active = ix;
            // The menu bar changes with the active file (Run may disappear): never leave one open across it.
            self.menu_open = None;
            self.tabs_scroll.scroll_to_item(ix);
            self.focus_active(window, cx);
            self.find_cache = None;
            self.refresh_find(false, cx);
            self.sync_preview_active(cx);
            self.fix_panel_for_active(cx);
            self.save_session(cx);
            cx.notify();
        }
    }

    /// Remember the folder, the open files and the active one for the next launch.
    fn save_session(&self, cx: &mut Context<Self>) {
        if self.restoring_session {
            return;
        }
        let path_of = |t: &Tab, cx: &App| match t {
            Tab::Editor(e) => e.read(cx).buffer.path().map(Path::to_path_buf),
            Tab::Preview(p) => Some(p.read(cx).path.clone()),
            Tab::Settings(_) => None,
        };
        let tabs: Vec<PathBuf> = self.tabs.iter().filter_map(|t| path_of(t, cx)).collect();
        let active = self.tabs.get(self.active).filter(|t| !matches!(t, Tab::Settings(_))).map(|t| path_of(t, cx));
        let folder = self.tree.root().to_path_buf();
        // Settings::update copies and compares everything: skip it on the many calls that change nothing.
        let saved = SettingsStore::get(cx);
        if saved.open_tabs == tabs && saved.last_folder.as_ref() == Some(&folder) && active.as_ref().is_none_or(|a| saved.active_tab == *a) {
            return;
        }
        SettingsStore::update(cx, |s| {
            s.open_tabs = tabs;
            if let Some(active) = active {
                s.active_tab = active;
            }
            s.last_folder = Some(folder);
        });
    }

    /// Reopen the files of the previous run in their old order. Files that are gone or unreadable are
    /// skipped (and counted in the status bar).
    fn restore_tabs(&mut self, paths: Vec<PathBuf>, active: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.restoring_session = true;
        // Every file is read at the same time; the tabs are still made in the old order.
        let reads: Vec<_> = paths
            .into_iter()
            .map(|p| {
                let file = p.clone();
                (p, runtime::spawn(cx, async move { tokio::fs::read(&file).await }))
            })
            .collect();
        cx.spawn_in(window, async move |this, cx| {
            let mut loaded = Vec::new();
            for (path, read) in reads {
                let bytes = match read.await {
                    Ok(r) => r,
                    Err(e) => Err(std::io::Error::other(e.to_string())),
                };
                loaded.push((path, bytes));
            }
            // Whether a non-text file has a preview depends on the action files.
            Self::actions_loaded(&this, cx).await;
            this.update_in(cx, |this, window, cx| {
                let mut skipped = 0;
                for (path, bytes) in loaded {
                    match bytes {
                        Ok(b) => match Buffer::from_bytes(path.clone(), b) {
                            Ok(buffer) => this.add_editor(buffer, window, cx),
                            Err(_) if this.can_preview_path(&path, cx) => this.open_preview_tab(path, window, cx),
                            Err(_) => skipped += 1,
                        },
                        Err(_) => skipped += 1,
                    }
                }
                this.restoring_session = false;
                if this.tabs.is_empty() {
                    this.new_file(window, cx);
                } else if let Some(ix) = active.and_then(|a| this.find_open(&a, cx)) {
                    this.activate(ix, window, cx);
                }
                this.save_session(cx);
                if skipped > 0 {
                    this.set_status(format!("{skipped} file{} from the last session could not be reopened", if skipped == 1 { "" } else { "s" }), true, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn add_editor(&mut self, buffer: Buffer, window: &mut Window, cx: &mut Context<Self>) {
        let untitled = self.next_untitled;
        if buffer.path().is_none() {
            self.next_untitled += 1;
        }
        let editor = cx.new(|cx| EditorView::new(buffer, untitled, cx));
        self._subscriptions.push(cx.observe(&editor, |_, _, cx| cx.notify()));
        let changed_editor = editor.clone();
        self._subscriptions.push(cx.subscribe(&editor, move |this, _, _: &EditorChanged, cx| {
            this.on_editor_changed(&changed_editor, cx);
            cx.notify();
        }));
        self._subscriptions.push(cx.subscribe(&editor, |this, editor, ev: &GutterClicked, cx| {
            this.toggle_breakpoint_at(&editor, ev.0, cx);
        }));
        self._subscriptions.push(cx.subscribe(&editor, |this, editor, ev: &HoverRequested, cx| {
            this.on_hover_requested(&editor, ev, cx);
        }));
        self._subscriptions.push(cx.subscribe(&editor, |this, _, ev: &MarkHovered, cx| {
            this.hover_gen += 1;
            this.hover_hide_gen += 1;
            this.hover = Some((ev.text.clone().into(), Some(ev.anchor)));
            cx.notify();
        }));
        self._subscriptions.push(cx.subscribe(&editor, |this, _, ev: &ContextMenuRequested, cx| {
            this.open_editor_menu(ev.position, cx);
        }));
        self._subscriptions.push(cx.subscribe(&editor, |this, editor, ev: &CompletionRequested, cx| {
            this.on_completion_requested(&editor, ev, cx);
        }));
        self._subscriptions.push(cx.subscribe(&editor, |this, _, _: &HoverCancelled, cx| {
            this.schedule_hover_hide(cx);
        }));
        self.lsp_open(&editor, cx);
        let opened = editor.read(cx).buffer.path().map(Path::to_path_buf);
        if let Some(p) = opened {
            SettingsStore::update(cx, |s| s.note_recent(&p));
        }
        self.tabs.push(Tab::Editor(editor));
        self.refresh_git(cx);
        self.decorate_editors(cx);
        let ix = self.tabs.len() - 1;
        self.activate(ix, window, cx);
    }

    // ---- commands ----

    fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_editor(Buffer::default(), window, cx);
    }

    fn find_open(&self, path: &Path, cx: &App) -> Option<usize> {
        self.tabs.iter().position(|t| match t {
            Tab::Editor(e) => e.read(cx).buffer.path() == Some(path),
            Tab::Preview(p) => p.read(cx).path == path,
            Tab::Settings(_) => false,
        })
    }

    /// Whether a preview server or the built-in renderer is set up to show `path`.
    fn can_preview_path(&self, path: &Path, cx: &App) -> bool {
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        // Read the action files directly: the derived settings are filled in a moment after startup.
        let defs = crate::actions_store::ActionsStore::get(cx).map(|s| s.psp_servers()).unwrap_or_default();
        let configured = defs.iter().any(|d| {
            let c = &d.spec;
            c.enabled
                && d.extensions.iter().any(|e| e.trim().trim_start_matches('.').eq_ignore_ascii_case(&ext))
                && ((c.internal && crate::psp_hub::builtin_supports(path))
                    // The installed-tools cache when it knows the program, else look on the PATH.
                    || (!c.command.trim().is_empty() && Features::command_installed(cx, &c.command).unwrap_or_else(|| ide_transport::program_available(&c.command)))
                    || (c.command.trim().is_empty() && (c.port.is_some() || !c.pipe.is_empty())))
        });
        configured || self.psp.read(cx).has_announced()
    }

    /// Open a tab that shows `path` with the preview, for files that cannot be edited as text.
    fn open_preview_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.find_open(&path, cx) {
            return self.activate(ix, window, cx);
        }
        let blank_only = self.tabs.len() == 1 && matches!(&self.tabs[0], Tab::Editor(e) if {
            let b = &e.read(cx).buffer;
            b.path().is_none() && !b.is_dirty() && b.len_chars() == 0
        });
        if blank_only {
            self.tabs.clear();
            self.next_untitled = 1;
        }
        self.psp.update(cx, |h, cx| h.open_document(&path, String::new(), cx));
        SettingsStore::update(cx, |s| s.note_recent(&path));
        let doc = cx.new(|_| PreviewDoc { path });
        self.tabs.push(Tab::Preview(doc));
        let ix = self.tabs.len() - 1;
        self.activate(ix, window, cx);
    }

    /// The action files are loaded in the background after startup; the preview servers they define are
    /// not known before that.
    async fn actions_loaded(this: &gpui::WeakEntity<Self>, cx: &mut gpui::AsyncWindowContext) {
        for _ in 0..100 {
            if this.update(cx, |_, cx| crate::actions_store::ActionsStore::get(cx).is_some()).unwrap_or(true) {
                return;
            }
            cx.background_executor().timer(Duration::from_millis(50)).await;
        }
    }

    /// `path` is not text: show it in a preview tab if some preview can, else say why it did not open.
    fn open_preview_or_report(&mut self, path: PathBuf, why_not: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            Self::actions_loaded(&this, cx).await;
            this.update_in(cx, |this, window, cx| {
                if this.can_preview_path(&path, cx) {
                    this.open_preview_tab(path, window, cx);
                } else {
                    this.set_status(why_not, true, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The file of the active tab when that tab is a preview tab.
    fn active_preview_path(&self, cx: &App) -> Option<PathBuf> {
        match self.tabs.get(self.active) {
            Some(Tab::Preview(p)) => Some(p.read(cx).path.clone()),
            _ => None,
        }
    }

    fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_path_at(path, None, window, cx);
    }

    /// Open `path` (or switch to it) and optionally move the caret to a 0-based line / UTF-16 column.
    fn open_path_at(&mut self, path: PathBuf, goto: Option<(usize, usize)>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.find_open(&path, cx) {
            self.activate(ix, window, cx);
            self.goto_in(&path, goto, cx);
            return;
        }
        let read = {
            let p = path.clone();
            runtime::spawn(cx, async move { tokio::fs::read(&p).await })
        };
        cx.spawn_in(window, async move |this, cx| {
            let outcome: anyhow::Result<Buffer> = match read.await {
                Ok(Ok(bytes)) => Buffer::from_bytes(path.clone(), bytes).map_err(Into::into),
                Ok(Err(e)) => Err(CoreError::io(&path, e).into()),
                Err(e) => Err(e),
            };
            this.update_in(cx, |this, window, cx| match outcome {
                Ok(buffer) => {
                    // The first untitled, untouched buffer is replaced by the opened file.
                    let replace_blank = this.tabs.len() == 1
                        && matches!(&this.tabs[0], Tab::Editor(e) if {
                            let b = &e.read(cx).buffer;
                            b.path().is_none() && !b.is_dirty() && b.len_chars() == 0
                        });
                    if replace_blank {
                        this.tabs.clear();
                        this.next_untitled = 1;
                    }
                    let opened = buffer.path().map(Path::to_path_buf);
                    this.add_editor(buffer, window, cx);
                    if let Some(p) = opened {
                        this.goto_in(&p, goto, cx);
                    }
                }
                // Not text, but a preview can show it: open it as a preview tab.
                Err(e) if matches!(e.downcast_ref::<CoreError>(), Some(CoreError::NotUtf8(_))) => {
                    this.open_preview_or_report(path, format!("Could not open file: {e}"), window, cx)
                }
                Err(e) => this.set_status(format!("Could not open file: {e}"), true, cx),
            })
            .ok();
        })
        .detach();
    }

    fn open_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            match rx.await {
                Ok(Ok(Some(paths))) => {
                    this.update_in(cx, |this, window, cx| {
                        for p in paths {
                            this.open_path(p, window, cx);
                        }
                    })
                    .ok();
                }
                Ok(Err(e)) => {
                    this.update(cx, |this, cx| this.set_status(format!("File dialog failed: {e}"), true, cx)).ok();
                }
                _ => {}
            }
        })
        .detach();
    }

    fn open_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(dir) = paths.into_iter().next() {
                    this.update(cx, |this, cx| {
                        this.lsp.update(cx, |h, _| h.set_workspace_root(dir.clone()));
                        this.bsp.update(cx, |h, cx| {
                            h.set_workspace_root(dir.clone());
                            h.restart_all(cx);
                        });
                        this.psp.update(cx, |h, cx| {
                            h.set_workspace_root(dir.clone());
                            h.restart_all(cx);
                        });
                        this.tree = FileTree::new(dir);
                        this.refresh_tree();
                        this.init_git(cx);
                        this.save_session(cx);
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// Save `editor`, asking for a path when it has none (or `force_dialog`). Resolves to
    /// `true` only if the content reached disk.
    fn save(&mut self, editor: Entity<EditorView>, force_dialog: bool, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let existing = if force_dialog { None } else { editor.read(cx).buffer.path().map(Path::to_path_buf) };
        cx.spawn_in(window, async move |this, cx| {
            let path = match existing {
                Some(p) => p,
                None => {
                    let Ok((dir, name)) = this.update(cx, |this, cx| {
                        let current = editor.read(cx).buffer.path().and_then(|p| p.parent().map(Path::to_path_buf));
                        (current.unwrap_or_else(|| this.tree.root().to_path_buf()), editor.read(cx).title())
                    }) else {
                        return false;
                    };
                    let Ok(rx) = cx.update(|_, cx| cx.prompt_for_new_path(&dir, Some(&name))) else { return false };
                    match rx.await {
                        Ok(Ok(Some(p))) => p,
                        Ok(Err(e)) => {
                            this.update(cx, |this, cx| this.set_status(format!("Save dialog failed: {e}"), true, cx)).ok();
                            return false;
                        }
                        _ => return false,
                    }
                }
            };
            let Ok((text, version)) = editor.read_with(cx, |ed, _| (ed.buffer.to_disk_string(), ed.buffer.version())) else {
                return false;
            };
            let write = {
                let p = path.clone();
                cx.update(|_, cx| runtime::spawn(cx, async move { tokio::fs::write(&p, text).await }))
            };
            let Ok(write) = write else { return false };
            match write.await {
                Ok(Ok(())) => {
                    editor
                        .update(cx, |ed, cx| {
                            // If the user kept typing while we wrote, the buffer stays dirty.
                            if ed.buffer.version() == version {
                                ed.buffer.mark_saved(Some(path.clone()));
                            } else {
                                ed.buffer.set_path(path.clone());
                            }
                            cx.emit(EditorChanged);
                            cx.notify();
                        })
                        .ok();
                    this.update(cx, |this, cx| {
                        this.refresh_tree();
                        this.after_save(&editor, cx);
                        let saved = path.clone();
                        SettingsStore::update(cx, |s| s.note_recent(&saved));
                        this.save_session(cx);
                        this.set_status(format!("Saved {}", path.display()), false, cx);
                    })
                    .ok();
                    true
                }
                Ok(Err(e)) => {
                    let err = CoreError::io(&path, e);
                    this.update(cx, |this, cx| this.set_status(format!("Save failed: {err}"), true, cx)).ok();
                    false
                }
                Err(e) => {
                    this.update(cx, |this, cx| this.set_status(format!("Save failed: {e}"), true, cx)).ok();
                    false
                }
            }
        })
    }

    fn remove_tab(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.tabs.iter().position(|t| t.id() == id) else { return };
        if let Some(path) = self.lsp_paths.remove(&id) {
            self.lsp.update(cx, |h, cx| h.close_document(&path, cx));
            self.bsp.update(cx, |h, _| h.close_document(&path));
            self.psp.update(cx, |h, cx| h.close_document(&path, cx));
        }
        self.synced.remove(&id);
        self.pending_sync.remove(&id);
        if let Tab::Preview(p) = &self.tabs[ix] {
            let path = p.read(cx).path.clone();
            self.psp.update(cx, |h, cx| h.close_document(&path, cx));
        }
        self.tabs.remove(ix);
        if ix < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1).min(self.tabs.len().saturating_sub(1));
        }
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    /// Ask what to do with unsaved changes. Resolves to `Some(saved_or_discarded)`; `None` = cancelled.
    fn confirm_unsaved(&mut self, editor: Entity<EditorView>, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let title = editor.read(cx).title();
        let rx = window.prompt(
            PromptLevel::Warning,
            &format!("Do you want to save the changes you made to {title}?"),
            Some("Your changes will be lost if you don't save them."),
            &["Save", "Don't Save", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| match rx.await {
            Ok(0) => match this.update_in(cx, |this, window, cx| this.save(editor, false, window, cx)) {
                Ok(task) => task.await,
                Err(_) => false,
            },
            Ok(1) => true,
            _ => false,
        })
    }

    fn close_tab(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.tabs.iter().find_map(|t| match t {
            Tab::Editor(e) if e.entity_id() == id && e.read(cx).buffer.is_dirty() => Some(e.clone()),
            _ => None,
        });
        match editor {
            None => self.remove_tab(id, window, cx),
            Some(editor) => {
                if let Some(ix) = self.tabs.iter().position(|t| t.id() == id) {
                    self.activate(ix, window, cx);
                }
                let confirm = self.confirm_unsaved(editor, window, cx);
                cx.spawn_in(window, async move |this, cx| {
                    if confirm.await {
                        this.update_in(cx, |this, window, cx| this.remove_tab(id, window, cx)).ok();
                    }
                })
                .detach();
            }
        }
    }

    /// Returns `true` when the window can close immediately; otherwise runs the confirmation
    /// flow and quits afterwards if the user does not cancel.
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let dirty: Vec<_> = self.editors().into_iter().filter(|e| e.read(cx).buffer.is_dirty()).collect();
        if dirty.is_empty() {
            self.shutdown_services(cx);
            return true;
        }
        cx.spawn_in(window, async move |this, cx| {
            for editor in dirty {
                let Ok(confirm) = this.update_in(cx, |this, window, cx| {
                    if let Some(ix) = this.tabs.iter().position(|t| t.id() == editor.entity_id()) {
                        this.activate(ix, window, cx);
                    }
                    this.confirm_unsaved(editor.clone(), window, cx)
                }) else {
                    return;
                };
                if !confirm.await {
                    return;
                }
            }
            this.update(cx, |this, cx| this.shutdown_services(cx)).ok();
            cx.update(|_, cx| cx.quit()).ok();
        })
        .detach();
        false
    }

    // ---- file-type actions ----

    /// Actions configured for the active editor's file extension.
    fn current_type(&self, cx: &App) -> Option<std::sync::Arc<FileTypeActions>> {
        let editor = self.active_editor()?;
        let ext = editor.read(cx).buffer.path()?.extension()?.to_string_lossy().to_ascii_lowercase();
        ActionsStore::get(cx)?.for_extension(&ext).cloned()
    }

    fn run_action(&mut self, def: ActionDef, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return self.set_status("Open a file to run an action", true, cx);
        };
        let save = (def.save_first && editor.read(cx).buffer.is_dirty()).then(|| self.save(editor.clone(), false, window, cx));
        cx.spawn_in(window, async move |this, cx| {
            if let Some(save) = save {
                if !save.await {
                    return; // cancelled or failed; the status bar already says why
                }
            }
            this.update(cx, |this, cx| this.start_action(def, editor, cx)).ok();
        })
        .detach();
    }

    /// Start an action for `editor`'s file; returns the output-panel run id when it started.
    fn start_action(&mut self, def: ActionDef, editor: Entity<EditorView>, cx: &mut Context<Self>) -> Option<u64> {
        let ed = editor.read(cx);
        let file = ed.buffer.path().map(Path::to_path_buf);
        let (line, col) = ed.buffer.char_to_line_col(ed.buffer.cursor());
        let root = match &file {
            Some(f) => project_root(f, self.tree.root()),
            None => self.tree.root().to_path_buf(),
        };
        let ctx = TemplateContext { file, line: line + 1, col: col + 1, project_root: root };
        match def.resolve(&ctx) {
            Ok(spec) => {
                let rt = runtime::handle(cx);
                let id = self.output.update(cx, |panel, cx| panel.start(def.label.clone(), spec, rt, cx));
                self.output_visible = true;
                self.set_status(format!("Running {}", def.label), false, cx);
                Some(id)
            }
            Err(e) => {
                self.set_status(format!("Cannot run '{}': {e}", def.label), true, cx);
                None
            }
        }
    }

    /// Fire a file-type action whose configured shortcut matches the key press.
    fn handle_action_shortcut(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.key == "escape" && (self.menu_open.take().is_some() || std::mem::take(&mut self.about_open)) {
            cx.notify();
            return;
        }
        if e.keystroke.key == "escape" && self.find_visible {
            self.close_find(window, cx);
            return;
        }
        if e.keystroke.key == "escape" && self.hover.take().is_some() {
            cx.notify();
            return;
        }
        let Some(fta) = self.current_type(cx) else { return };
        let pressed = &e.keystroke;
        let hit = fta.actions.iter().find(|a| {
            Features::tool_available(cx, &a.command)
                && a.shortcut
                .as_deref()
                .and_then(|s| Keystroke::parse(s).ok())
                .is_some_and(|k| k.modifiers == pressed.modifiers && k.key == pressed.key)
        });
        if let Some(def) = hit.cloned() {
            cx.stop_propagation();
            self.run_action(def, window, cx);
        }
    }

    fn toggle_output(&mut self, cx: &mut Context<Self>) {
        self.output_visible = !self.output_visible;
        cx.notify();
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
        let builtin = |label: &str, shortcut: &str, command| Entry {
            label: label.to_string(),
            detail: if shortcut.is_empty() { String::new() } else { format!("{key}+{shortcut}") },
            command,
        };
        let mut entries = vec![
            builtin("New File", "N", Command::NewFile),
            builtin("Open File...", "O", Command::OpenFile),
            builtin("Open Folder...", "Shift+O", Command::OpenFolder),
            builtin("Save", "S", Command::Save),
            builtin("Save As...", "Shift+S", Command::SaveAs),
            builtin("Close Tab", "W", Command::CloseTab),
            builtin("Open Settings", ",", Command::OpenSettings),
            builtin("Toggle Output Panel", "J", Command::ToggleOutput),
            builtin("Zoom In", "+", Command::ZoomIn),
            builtin("Zoom Out", "-", Command::ZoomOut),
            builtin("Show Output Panel", "", Command::ShowOutput),
        ];
        if self.has_repo() {
            entries.extend([
                builtin("Git: Commit...", "", Command::Git(GitCmd::Commit)),
                builtin("Git: Stage All Changes", "", Command::Git(GitCmd::StageAll)),
                builtin("Git: Unstage All Changes", "", Command::Git(GitCmd::UnstageAll)),
                builtin("Git: Pull", "", Command::Git(GitCmd::Pull)),
                builtin("Git: Push", "", Command::Git(GitCmd::Push)),
                builtin("Git: Fetch", "", Command::Git(GitCmd::Fetch)),
                builtin("Git: Switch Branch...", "", Command::Git(GitCmd::SwitchBranch)),
                builtin("Git: New Branch...", "", Command::Git(GitCmd::NewBranch)),
                builtin("Git: Open Changes in Current File", "", Command::Git(GitCmd::DiffCurrent)),
            ]);
        }
        // Commands for optional features exist only while the feature does.
        if self.psp_available(cx) {
            if self.can_preview_active(cx) {
                entries.push(builtin("Toggle Preview", "Shift+V", Command::TogglePreview));
            }
            entries.push(builtin("Preview: Restart Preview Servers", "", Command::RestartPsp));
        }
        if self.bsp_available(cx) {
            entries.extend([
                builtin("Show Build Panel", "", Command::ShowBuild),
                builtin("Build: Compile All Targets", "", Command::CompileAll),
                builtin("Build: Restart Build Servers", "", Command::RestartBsp),
            ]);
        }
        if Features::lsp(cx) {
            entries.extend([
                builtin("Go to Definition", "", Command::GotoDefinition),
                builtin("Show Hover Information", "K", Command::ShowHover),
                builtin("Trigger Completion", "", Command::TriggerCompletion),
                builtin("Restart Language Servers", "", Command::RestartLsp),
                builtin("Show Problems", "Shift+M", Command::ShowProblems),
            ]);
        }
        if Features::dap(cx) {
            entries.extend([
                builtin("Start / Continue Debugging", "F5", Command::DebugStart),
                builtin("Stop Debugging", "", Command::DebugStop),
                builtin("Toggle Breakpoint", "F9", Command::ToggleBreakpoint),
                builtin("Show Debug Panel", "Shift+D", Command::ShowDebug),
            ]);
        }
        if Features::agent(cx) {
            entries.extend([
                builtin("Toggle Coding Agent", "Shift+A", Command::ToggleAgent),
                builtin("Ask Agent About Selection", "Shift+E", Command::AskAgent),
            ]);
        }
        if let Some(fta) = self.current_type(cx) {
            // File-type actions go first so they are the default selection; only installed tools.
            let actions: Vec<Entry> = fta
                .actions
                .iter()
                .filter(|a| Features::tool_available(cx, &a.command))
                .map(|a| {
                    let group = a.menu.clone().unwrap_or_else(|| fta.name.clone());
                    let shortcut = a.shortcut.as_deref().map(shortcut_label).map(|s| format!("  {s}")).unwrap_or_default();
                    Entry {
                        label: a.label.clone(),
                        detail: format!("{} / {group}{shortcut}", fta.name),
                        command: Command::Run(a.clone()),
                    }
                })
                .collect();
            entries.splice(0..0, actions);
        }
        self.show_palette(entries, window, cx);
    }

    fn show_palette(&mut self, entries: Vec<Entry>, window: &mut Window, cx: &mut Context<Self>) {
        let palette = cx.new(|cx| CommandPalette::new(entries, cx));
        self._subscriptions.push(cx.subscribe_in(&palette, window, |this, _, ev: &PaletteEvent, window, cx| {
            this.close_palette(window, cx);
            if let PaletteEvent::Run(cmd) = ev {
                this.run_command(cmd.clone(), window, cx);
            }
        }));
        palette.read(cx).focus(window, cx);
        self.palette = Some(palette);
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    fn run_command(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        match cmd {
            Command::Git(cmd) => self.run_git_cmd(cmd, window, cx),
            Command::GitCheckout(branch) => self.git_checkout(branch, cx),
            Command::NewFile => self.new_file(window, cx),
            Command::OpenFile => self.open_file_dialog(window, cx),
            Command::OpenFolder => self.open_folder_dialog(window, cx),
            Command::Save | Command::SaveAs => {
                if let Some(e) = self.active_editor() {
                    self.save(e, matches!(cmd, Command::SaveAs), window, cx).detach();
                }
            }
            Command::CloseTab => {
                if let Some(id) = self.tabs.get(self.active).map(Tab::id) {
                    self.close_tab(id, window, cx);
                }
            }
            Command::OpenSettings => self.open_settings(window, cx),
            Command::ToggleOutput => self.toggle_output(cx),
            Command::ZoomIn => self.zoom(1., cx),
            Command::ZoomOut => self.zoom(-1., cx),
            Command::Run(def) => self.run_action(def, window, cx),
            Command::Goto(l) => self.open_path_at(l.path, Some((l.line as usize, l.col as usize)), window, cx),
            Command::RestartLsp => self.lsp.update(cx, |h, cx| h.restart_all(cx)),
            Command::ShowBuild => self.show_panel(BottomPanel::Build, cx),
            Command::CompileAll => self.compile_all(cx),
            Command::RestartBsp => self.bsp.update(cx, |h, cx| h.restart_all(cx)),
            Command::TogglePreview => self.toggle_preview(cx),
            Command::RestartPsp => self.psp.update(cx, |h, cx| h.restart_all(cx)),
            Command::GotoDefinition => self.goto_definition(window, cx),
            Command::ShowHover => self.show_hover(window, cx),
            Command::TriggerCompletion => self.trigger_completion(window, cx),
            Command::DebugStart => self.debug_start_or_continue(window, cx),
            Command::DebugStop => self.debug.update(cx, |h, cx| h.stop(cx)),
            Command::ToggleBreakpoint => self.toggle_breakpoint_here(cx),
            Command::ShowProblems => self.show_panel(BottomPanel::Problems, cx),
            Command::ShowDebug => self.show_panel(BottomPanel::Debug, cx),
            Command::ShowOutput => self.show_panel(BottomPanel::Output, cx),
            Command::ToggleAgent => self.toggle_agent(window, cx),
            Command::AskAgent => self.show_agent(window, cx),
        }
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|t| matches!(t, Tab::Settings(_))) {
            return self.activate(ix, window, cx);
        }
        let view = cx.new(SettingsView::new);
        self._subscriptions.push(cx.subscribe_in(&view, window, |this, _, ev: &crate::settings_view::SettingsEvent, window, cx| match ev {
            crate::settings_view::SettingsEvent::OpenFile(path) => this.open_path(path.clone(), window, cx),
        }));
        self.tabs.push(Tab::Settings(view));
        let ix = self.tabs.len() - 1;
        self.activate(ix, window, cx);
    }

    fn zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        SettingsStore::update(cx, |s| {
            s.editor.font_size = (s.editor.font_size + delta).clamp(EditorSettings::MIN_FONT, EditorSettings::MAX_FONT);
        });
    }

    fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n > 0 {
            self.activate(((self.active as isize + step).rem_euclid(n)) as usize, window, cx);
        }
    }

    // ---- rendering helpers ----

    // ---- language servers ----

    fn lsp_open(&mut self, editor: &Entity<EditorView>, cx: &mut Context<Self>) {
        let ed = editor.read(cx);
        let Some(path) = ed.buffer.path().map(Path::to_path_buf) else { return };
        let (text, version) = (ed.buffer.text(), ed.buffer.version());
        self.synced.insert(editor.entity_id(), version);
        self.lsp_paths.insert(editor.entity_id(), path.clone());
        self.lsp.update(cx, |h, cx| h.open_document(&path, text, cx));
        self.bsp.update(cx, |h, cx| h.open_document(&path, cx));
        let preview_text = editor.read(cx).buffer.text();
        self.psp.update(cx, |h, cx| h.open_document(&path, preview_text, cx));
        self.sync_preview_active(cx);
    }

    /// Debounced full-text sync of edits to the language server.
    fn on_editor_changed(&mut self, editor: &Entity<EditorView>, cx: &mut Context<Self>) {
        if self.find_visible && self.active_editor().is_some_and(|a| a.entity_id() == editor.entity_id()) {
            self.refresh_find(false, cx);
        }
        let id = editor.entity_id();
        let ed = editor.read(cx);
        if ed.buffer.path().is_none() || self.synced.get(&id) == Some(&ed.buffer.version()) {
            return; // untitled, or only the selection moved
        }
        self.hover = None;
        if !self.pending_sync.insert(id) {
            return;
        }
        let editor = editor.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(200)).await;
            this.update(cx, |this, cx| {
                this.pending_sync.remove(&id);
                this.sync_lsp(&editor, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Send pending edits to the server now, so a request made right after typing sees the new text.
    fn flush_lsp(&mut self, editor: &Entity<EditorView>, cx: &mut Context<Self>) {
        let version = editor.read(cx).buffer.version();
        if self.synced.get(&editor.entity_id()) != Some(&version) {
            self.sync_lsp(editor, cx);
        }
    }

    fn sync_lsp(&mut self, editor: &Entity<EditorView>, cx: &mut Context<Self>) {
        let ed = editor.read(cx);
        let Some(path) = ed.buffer.path().map(Path::to_path_buf) else { return };
        let (text, version) = (ed.buffer.text(), ed.buffer.version());
        self.synced.insert(editor.entity_id(), version);
        let preview_text = text.clone();
        self.lsp.update(cx, |h, cx| h.update_document(&path, text, cx));
        self.psp.update(cx, |h, cx| h.update_document(&path, preview_text, cx));
    }

    /// After a successful save: notify `didSave`, or re-register the document if Save As moved it.
    fn after_save(&mut self, editor: &Entity<EditorView>, cx: &mut Context<Self>) {
        let id = editor.entity_id();
        let ed = editor.read(cx);
        let Some(path) = ed.buffer.path().map(Path::to_path_buf) else { return };
        let text = ed.buffer.text();
        self.psp.update(cx, |h, cx| h.asset_saved(&path, cx));
        match self.lsp_paths.get(&id).cloned() {
            Some(old) if old == path => {
                self.synced.insert(id, editor.read(cx).buffer.version());
                self.lsp.update(cx, |h, cx| h.save_document(&path, text, cx));
            }
            old => {
                if let Some(old) = old {
                    self.lsp.update(cx, |h, cx| h.close_document(&old, cx));
                }
                self.lsp_open(editor, cx);
            }
        }
        self.decorate_editors(cx);
        self.refresh_git(cx);
    }

    /// Push diagnostics, breakpoints, the execution marker, fold ranges and colour swatches into the editors.
    fn decorate_editors(&mut self, cx: &mut Context<Self>) {
        let exec = self.debug.read(cx).exec_location();
        let updates: Vec<_> = self
            .editors()
            .into_iter()
            .map(|e| {
                let path = e.read(cx).buffer.path().map(Path::to_path_buf);
                let (diags, bps, exec_line) = match &path {
                    Some(p) => (
                        {
                            // Problems from the language server plus those of the build.
                            let mut all = self.lsp.read(cx).diagnostics.get(p).cloned().unwrap_or_default();
                            all.extend(self.bsp.read(cx).diagnostics.get(p).cloned().unwrap_or_default());
                            all.extend(self.psp.read(cx).diagnostics.get(p).cloned().unwrap_or_default());
                            all
                        },
                        self.debug.read(cx).breakpoint_lines(p),
                        exec.as_ref().filter(|(ep, _)| ep == p).map(|(_, l)| *l),
                    ),
                    None => (Vec::new(), BTreeSet::new(), None),
                };
                let (fold_rev, folds, colors, semantic) = path
                    .as_ref()
                    .map(|p| {
                        let hub = self.lsp.read(cx);
                        (
                            hub.fold_rev.get(p).copied().unwrap_or(0),
                            hub.folds.get(p).cloned().unwrap_or_default(),
                            hub.colors.get(p).cloned().unwrap_or_default(),
                            hub.semantic.get(p).cloned(),
                        )
                    })
                    .unwrap_or_default();
                (e, diags, bps, exec_line, fold_rev, folds, colors, semantic)
            })
            .collect();
        for (editor, diags, bps, exec_line, fold_rev, folds, colors, semantic) in updates {
            editor.update(cx, |ed, cx| {
                let (sem_rev, sem) = semantic.map_or((0, None), |(rev, t)| (rev, Some(t)));
                ed.set_semantic_tokens(sem_rev, sem, cx);
                ed.set_fold_ranges(fold_rev, &folds, cx);
                ed.set_colors(colors, cx);
                ed.set_diagnostics(diags, cx);
                ed.set_breakpoints(bps, cx);
                ed.set_exec_line(exec_line, cx);
            });
        }
    }

    fn goto_in(&mut self, path: &Path, goto: Option<(usize, usize)>, cx: &mut Context<Self>) {
        let Some((line, col)) = goto else { return };
        if let Some(Tab::Editor(e)) = self.find_open(path, cx).and_then(|ix| self.tabs.get(ix)) {
            e.update(cx, |ed, cx| ed.goto(line, col, cx));
        }
        self.apply_pending_select(path, cx);
    }

    fn shutdown_services(&mut self, cx: &mut Context<Self>) {
        let rt = runtime::handle(cx);
        self.debug.update(cx, |h, _| h.stop_blocking(&rt));
        self.lsp.update(cx, |h, _| h.shutdown_blocking(&rt));
        self.bsp.update(cx, |h, _| h.shutdown_blocking(&rt));
        self.psp.update(cx, |h, _| h.shutdown_blocking(&rt));
        self.agent_mcp.update(cx, |h, _| h.shutdown());
        self.save_session(cx);
        SettingsStore::flush(cx);
    }

    /// Flatten a task result whose error side is already a message.
    fn flat<T>(r: anyhow::Result<Result<T, String>>) -> Result<T, String> {
        r.map_err(|e| e.to_string()).and_then(|x| x)
    }

    fn cursor_target(&self, cx: &App) -> Option<(PathBuf, u32, u32)> {
        let ed = self.active_editor()?;
        let ed = ed.read(cx);
        let path = ed.buffer.path()?.to_path_buf();
        let (line, col) = ed.lsp_position();
        Some((path, line, col))
    }

    /// The pointer rested on a word: ask the language server and show its answer under the word.
    fn on_hover_requested(&mut self, editor: &Entity<EditorView>, ev: &HoverRequested, cx: &mut Context<Self>) {
        if !Features::lsp(cx) {
            return; // no language features without a working server: no hover
        }
        self.flush_lsp(editor, cx);
        let Some(path) = editor.read(cx).buffer.path().map(Path::to_path_buf) else { return };
        let task = self.lsp.read(cx).hover(&path, ev.line, ev.col, cx);
        let diagnostic = ev.diagnostic.clone();
        self.hover_gen += 1;
        self.hover_hide_gen += 1;
        let (generation, anchor) = (self.hover_gen, ev.anchor);
        // The reason for an error or warning is known already: show it at once, then add the server's hover text.
        if let Some(d) = &diagnostic {
            self.hover = Some((d.clone().into(), Some(anchor)));
            cx.notify();
        }
        let Some(task) = task else { return };
        cx.spawn(async move |this, cx| {
            let result = Self::flat(task.await);
            this.update(cx, |this, cx| {
                // Ignore answers for a word the pointer has already left.
                if this.hover_gen != generation {
                    return;
                }
                if let Ok(Some(text)) = result {
                    let text: String = text.chars().take(2500).collect();
                    let full = match &diagnostic {
                        Some(d) => format!("{d}

---

{text}"),
                        None => text,
                    };
                    this.hover = Some((full.into(), Some(anchor)));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Hide the hover popup shortly after the pointer leaves the word, unless it moves onto the popup.
    fn schedule_hover_hide(&mut self, cx: &mut Context<Self>) {
        self.hover_hide_gen += 1;
        let generation = self.hover_hide_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            this.update(cx, |this, cx| {
                if this.hover_hide_gen == generation && !this.hover_card_hovered && this.hover.take().is_some() {
                    this.hover_gen += 1; // an answer still in flight is now stale
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Explain, in the status bar, why a keyboard shortcut did nothing.
    fn unavailable(&mut self, what: &str, hint: &str, cx: &mut Context<Self>) {
        self.set_status(format!("{what} is not available: {hint}"), false, cx);
    }

    fn require_lsp(&mut self, cx: &mut Context<Self>) -> bool {
        let ok = Features::lsp(cx);
        if !ok {
            self.unavailable("Language features", "no enabled language server is installed (Settings > Language Servers)", cx);
        }
        ok
    }

    /// A language server is running for the active file (language features are only offered then).
    fn lsp_running_for_active(&self, cx: &App) -> bool {
        self.active_path(cx).is_some_and(|p| self.lsp.read(cx).client_for(&p).is_some())
    }

    /// What the language server running for the active file can format (whole document, selection); `None` when
    /// no server runs for it, so the Format commands are not offered.
    fn format_support(&self, cx: &App) -> Option<(bool, bool)> {
        let path = self.active_path(cx)?;
        self.lsp.read(cx).format_support(&path)
    }

    /// Path of the file in the active tab (none for untitled buffers and the settings tab).
    fn active_path(&self, cx: &App) -> Option<PathBuf> {
        self.active_editor().and_then(|e| e.read(cx).buffer.path().map(Path::to_path_buf))
    }

    /// A language server serves the active file's type (or is already running for it): offer Problems.
    fn lsp_available_for_active(&self, cx: &App) -> bool {
        let path = self.active_path(cx);
        Features::lsp_for(cx, path.as_deref()) || path.as_deref().is_some_and(|p| self.lsp.read(cx).client_for(p).is_some())
    }

    /// A debug adapter serves the active file's type (or a session is running): offer the debugger.
    fn dap_available_for_active(&self, cx: &App) -> bool {
        self.debug.read(cx).is_active() || Features::dap_for(cx, self.active_path(cx).as_deref())
    }

    /// Switch away from a bottom panel whose feature does not apply to the active file.
    fn fix_panel_for_active(&mut self, cx: &App) {
        let unavailable = match self.panel {
            BottomPanel::Problems => !self.lsp_available_for_active(cx),
            BottomPanel::Debug => !self.dap_available_for_active(cx),
            _ => false,
        };
        if unavailable {
            self.panel = BottomPanel::Output;
        }
    }

    fn require_dap(&mut self, cx: &mut Context<Self>) -> bool {
        let ok = Features::dap(cx);
        if !ok {
            self.unavailable("Debugging", "no enabled debug adapter is installed (Settings > Debug Adapters)", cx);
        }
        ok
    }

    /// The Preview is offered while a preview server is installed or running.
    fn psp_available(&self, cx: &App) -> bool {
        Features::psp(cx) || self.psp.read(cx).has_servers()
    }

    /// Whether a preview server shows the active file; the preview is offered only then.
    fn can_preview_active(&self, cx: &App) -> bool {
        self.psp.read(cx).can_preview_active()
    }

    /// Close the preview (and its web view) when the active file cannot be previewed.
    fn close_preview_if_unavailable(&mut self, cx: &mut Context<Self>) {
        if self.preview_visible && self.psp.read(cx).settled() && !self.can_preview_active(cx) {
            self.set_preview_visible(false, cx);
        }
    }

    /// Show or hide the preview beside the editor.
    fn set_preview_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.preview_visible = visible;
        let shown = visible || self.active_preview_path(cx).is_some();
        if !shown {
            self.preview_panel.update(cx, |p, _| p.hide_webview());
        }
        self.psp.update(cx, |h, cx| h.set_visible(shown, cx));
        self.sync_preview_active(cx);
        cx.notify();
    }

    fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview_visible {
            return self.set_preview_visible(false, cx);
        }
        if !self.psp_available(cx) {
            return self.unavailable("The preview", "no enabled preview server is installed (Settings > Preview Servers)", cx);
        }
        if !self.can_preview_active(cx) {
            return self.unavailable("The preview", "no preview server shows this file", cx);
        }
        self.set_preview_visible(true, cx);
    }

    /// The preview follows the active editor's file and the size of its pane.
    fn sync_preview_active(&mut self, cx: &mut Context<Self>) {
        let tab_path = self.active_preview_path(cx);
        let on_tab = tab_path.is_some();
        let path = tab_path.or_else(|| self.active_editor().and_then(|e| e.read(cx).buffer.path().map(Path::to_path_buf)));
        let width = if on_tab { 900 } else { (self.preview_width - 28.).max(120.) as u32 };
        let scale = self.window_scale;
        let shown = self.preview_visible || on_tab;
        if !shown {
            self.preview_panel.update(cx, |p, _| p.hide_webview());
        }
        self.psp.update(cx, |h, cx| {
            h.set_scale(scale, cx);
            h.set_viewport(width, 700, cx);
            h.set_active(path, cx);
            h.set_visible(shown, cx);
        });
        self.close_preview_if_unavailable(cx);
    }

    /// The Build panel is offered while a build server is installed or running.
    fn bsp_available(&self, cx: &App) -> bool {
        Features::bsp(cx) || self.bsp.read(cx).has_servers()
    }

    fn require_bsp(&mut self, cx: &mut Context<Self>) -> bool {
        let ok = self.bsp_available(cx);
        if !ok {
            self.unavailable("Building", "no enabled build server is installed (Settings > Build Servers)", cx);
        }
        ok
    }

    /// Compile every target that every ready build server can compile.
    fn compile_all(&mut self, cx: &mut Context<Self>) {
        if !self.require_bsp(cx) {
            return;
        }
        self.panel = BottomPanel::Build;
        self.output_visible = true;
        self.bsp.update(cx, |h, cx| h.compile_all(cx));
        cx.notify();
    }

    fn require_agent(&mut self, cx: &mut Context<Self>) -> bool {
        let ok = Features::agent(cx);
        if !ok {
            self.unavailable("The coding agent", "the model server is not reachable (Settings > Coding Agent)", cx);
        }
        ok
    }

    fn show_hover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.require_lsp(cx) {
            return;
        }
        let Some((path, line, col)) = self.cursor_target(cx) else {
            return self.set_status("Save the file to use language features", true, cx);
        };
        if let Some(e) = self.active_editor() {
            self.flush_lsp(&e, cx);
        }
        let anchor = self.active_editor().and_then(|e| e.read(cx).caret_window_position(window));
        let Some(task) = self.lsp.read(cx).hover(&path, line, col, cx) else {
            return self.set_status("No running language server for this file", true, cx);
        };
        cx.spawn(async move |this, cx| {
            let result = Self::flat(task.await);
            this.update(cx, |this, cx| match result {
                Ok(Some(text)) => {
                    let text: String = text.chars().take(2000).collect();
                    this.hover = Some((text.into(), anchor));
                    cx.notify();
                }
                Ok(None) => this.set_status("No hover information here", false, cx),
                Err(e) => this.set_status(format!("Hover failed: {e}"), true, cx),
            })
            .ok();
        })
        .detach();
    }

    fn goto_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.goto_nav(NavKind::Definition, window, cx);
    }

    fn goto_nav(&mut self, kind: NavKind, window: &mut Window, cx: &mut Context<Self>) {
        if !self.require_lsp(cx) {
            return;
        }
        let Some((path, line, col)) = self.cursor_target(cx) else {
            return self.set_status("Save the file to use language features", true, cx);
        };
        if let Some(e) = self.active_editor() {
            self.flush_lsp(&e, cx);
        }
        let Some(task) = self.lsp.read(cx).navigate(kind, &path, line, col, cx) else {
            return self.set_status("No running language server for this file", true, cx);
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = Self::flat(task.await);
            this.update_in(cx, |this, window, cx| match result {
                Ok(locs) if locs.len() == 1 && kind != NavKind::References => {
                    let l = &locs[0];
                    this.open_path_at(l.path.clone(), Some((l.line as usize, l.col as usize)), window, cx);
                }
                Ok(locs) if locs.is_empty() => this.set_status(format!("No {} found", kind.label()), false, cx),
                Ok(locs) => {
                    let mut sources: HashMap<PathBuf, Vec<String>> = HashMap::new();
                    let entries = locs
                        .into_iter()
                        .take(300)
                        .map(|l| {
                            let lines = sources
                                .entry(l.path.clone())
                                .or_insert_with(|| std::fs::read_to_string(&l.path).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default());
                            let source = lines.get(l.line as usize).map(|s| s.trim().to_string()).unwrap_or_default();
                            let name = l.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            Entry {
                                label: format!("{name}:{}", l.line + 1),
                                detail: if source.is_empty() { l.path.display().to_string() } else { source },
                                command: Command::Goto(l),
                            }
                        })
                        .collect();
                    this.show_palette(entries, window, cx);
                }
                Err(e) => this.set_status(format!("Go to {} failed: {e}", kind.label()), true, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Ctrl+Space: open the completion popup at the caret.
    fn trigger_completion(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(e) = self.active_editor() {
            e.update(cx, |ed, cx| ed.request_completion(true, cx));
        }
    }

    /// Fill the editor's completion popup from the language server, or from words in the file when no
    /// server answers.
    fn on_completion_requested(&mut self, editor: &Entity<EditorView>, ev: &CompletionRequested, cx: &mut Context<Self>) {
        self.flush_lsp(editor, cx);
        let path = editor.read(cx).buffer.path().map(Path::to_path_buf);
        let task = path.filter(|_| Features::lsp(cx)).and_then(|p| self.lsp.read(cx).completion(&p, ev.line, ev.col, cx));
        let req = ev.req;
        let editor = editor.clone();
        let explicit = ev.explicit;
        let Some(task) = task else {
            // Without a language server, words from the file are only offered when asked for.
            editor.update(cx, |ed, cx| {
                let words = if explicit { ed.word_completions() } else { Vec::new() };
                ed.set_completions(req, words, false, cx);
            });
            return;
        };
        cx.spawn(async move |_this, cx| {
            let result = Self::flat(task.await);
            editor
                .update(cx, |ed, cx| {
                    match result {
                        Ok(items) if !items.is_empty() => ed.set_completions(req, items, true, cx),
                        _ => {
                            let words = if explicit { ed.word_completions() } else { Vec::new() };
                            ed.set_completions(req, words, false, cx);
                        }
                    }
                })
                .ok();
        })
        .detach();
    }

    fn render_completion(&self, window: &Window, mono: SharedString, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        const ROWS: usize = 10;
        let editor = self.active_editor()?;
        let (rows, first, anchor) = {
            let ed = editor.read(cx);
            (ed.completion_rows(ROWS), ed.completion_first_row(ROWS), ed.completion_anchor(window)?)
        };
        if rows.is_empty() {
            return None;
        }
        let viewport = window.viewport_size();
        let left = anchor.x.min(viewport.width - px(400.)).max(px(8.));
        let card = div()
            .id("completion-card")
            .absolute()
            .left(left)
            .w(px(380.))
            .py(px(4.))
            .rounded(px(8.))
            .bg(c(theme::BG_OVERLAY()))
            .border_1()
            .border_color(c(theme::BORDER_STRONG()))
            .shadow_lg()
            .flex()
            .flex_col()
            .children(rows.into_iter().enumerate().map(|(i, row)| {
                let editor = editor.clone();
                div()
                    .id(("completion-row", i))
                    .px(px(10.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .when(row.selected, |d| d.bg(c(theme::BG_HOVER())))
                    .hover(|s| s.bg(c(theme::BG_HOVER())))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        editor.update(cx, |ed, cx| ed.accept_completion_at(first + i, cx));
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(px(12.5))
                            .text_color(c(theme::TEXT()))
                            .whitespace_nowrap()
                            .child(row.label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(px(11.5))
                            .text_color(c(theme::TEXT_MUTED()))
                            .whitespace_nowrap()
                            .child(row.detail),
                    )
            }));
        // Open above the line when there is no room below.
        let card = if anchor.y > viewport.height - px(300.) {
            card.bottom(viewport.height - anchor.y + px(26.))
        } else {
            card.top(anchor.y)
        };
        Some(card.into_any_element())
    }

    // ---- debugging ----

    fn toggle_breakpoint_at(&mut self, editor: &Entity<EditorView>, line: usize, cx: &mut Context<Self>) {
        // Without a debug adapter there is nothing to set a breakpoint for: the margin does nothing.
        if !Features::dap(cx) {
            return;
        }
        let Some(path) = editor.read(cx).buffer.path().map(Path::to_path_buf) else {
            return self.set_status("Save the file before setting breakpoints", true, cx);
        };
        self.debug.update(cx, |h, cx| h.toggle_breakpoint(&path, line as u32 + 1, cx));
    }

    fn toggle_breakpoint_here(&mut self, cx: &mut Context<Self>) {
        if !self.require_dap(cx) {
            return;
        }
        if let Some(editor) = self.active_editor() {
            let (line, _) = editor.read(cx).buffer.char_to_line_col(editor.read(cx).buffer.cursor());
            self.toggle_breakpoint_at(&editor, line, cx);
        }
    }

    /// F5: continue when paused, otherwise start debugging the active file.
    fn debug_start_or_continue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.require_dap(cx) {
            return;
        }
        if self.debug.read(cx).is_stopped() {
            self.debug.update(cx, |h, cx| h.resume(cx));
        } else if !self.debug.read(cx).is_active() {
            self.start_debugging(window, cx);
        }
    }

    fn start_debugging(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return self.set_status("Open a file to debug", true, cx);
        };
        if editor.read(cx).buffer.path().is_none() && !editor.read(cx).buffer.is_dirty() {
            return self.set_status("Save the file before debugging", true, cx);
        }
        let save = (editor.read(cx).buffer.path().is_none() || editor.read(cx).buffer.is_dirty())
            .then(|| self.save(editor.clone(), false, window, cx));
        self.panel = BottomPanel::Debug;
        self.output_visible = true;
        cx.spawn(async move |this, cx| {
            if let Some(save) = save {
                if !save.await {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                let Some(path) = editor.read(cx).buffer.path().map(Path::to_path_buf) else { return };
                let root = project_root(&path, this.tree.root());
                this.debug.update(cx, |h, cx| h.start(path, root, cx));
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    // ---- coding agent ----

    fn show_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.require_agent(cx) {
            return;
        }
        self.agent_visible = true;
        self.agent.update(cx, |a, cx| a.refresh(cx));
        self.agent.read(cx).focus_input(window, cx);
        cx.notify();
    }

    fn toggle_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An already-open panel can always be closed; opening needs a reachable model server.
        if !self.agent_visible && !self.require_agent(cx) {
            return;
        }
        if self.agent_visible {
            self.agent_visible = false;
            self.focus_active(window, cx);
            cx.notify();
        } else {
            self.show_agent(window, cx);
        }
    }

    fn on_agent_event(&mut self, ev: &AgentEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            AgentEvent::Send { text, file, selection, diagnostics } => {
                let context = self.build_agent_context(*file, *selection, *diagnostics, cx);
                self.agent.update(cx, |a, cx| a.begin_turn(text.clone(), context, cx));
            }
            AgentEvent::Prepare { message } => self.prepare_proposals(*message, cx),
            AgentEvent::Tools { message } => self.run_agent_tools(*message, window, cx),
            AgentEvent::Apply { message, index } => self.apply_proposal(*message, *index, window, cx),
            AgentEvent::Run { message, index } => self.run_proposal(*message, *index, cx),
            AgentEvent::ToggleDock => {
                self.agent.update(cx, |a, _| {
                    a.dock = if a.dock == Dock::Right { Dock::Bottom } else { Dock::Right };
                });
                cx.notify();
            }
            AgentEvent::Close => {
                self.agent_visible = false;
                self.focus_active(window, cx);
                cx.notify();
            }
            AgentEvent::OpenSettings => {
                self.open_settings(window, cx);
                if let Some(Tab::Settings(view)) = self.tabs.get(self.active) {
                    view.update(cx, |v, cx| v.show_agent(cx));
                }
            }
        }
    }

    fn relative_to_root(&self, p: &Path) -> String {
        p.strip_prefix(self.tree.root()).unwrap_or(p).display().to_string().replace('\\', "/")
    }

    /// Markdown context for the agent: the workspace (with its directory structure) and, according to the
    /// attach toggles, what the active editor shows.
    fn build_agent_context(&self, file: bool, selection: bool, diagnostics: bool, cx: &App) -> Option<(String, Vec<String>)> {
        let settings = SettingsStore::get(cx).agent.clone();
        let mut input = ContextInput {
            root: Some(self.tree.root().display().to_string()),
            open_files: self
                .editors()
                .iter()
                .filter_map(|e| e.read(cx).buffer.path().map(|p| self.relative_to_root(p)))
                .collect(),
            ..Default::default()
        };
        let mut labels = Vec::new();
        if settings.allow_file_reads {
            if let Ok(tree) = ide_mcp::list_files(self.tree.root(), None, true, AGENT_TREE_ENTRIES) {
                input.tree = Some(tree);
                labels.push("project files".to_string());
            }
        }
        if let Some(editor) = self.active_editor() {
            let ed = editor.read(cx);
            let rel = ed
                .buffer
                .path()
                .map(|p| self.relative_to_root(p))
                .unwrap_or_else(|| format!("Untitled-{}", ed.untitled));
            let (cursor_line, _) = ed.buffer.char_to_line_col(ed.buffer.cursor());
            if file {
                input.file_path = Some(rel.clone());
                input.file_text = Some(ed.buffer.text());
                input.cursor_line = Some(cursor_line + 1);
                labels.push(rel.clone());
            }
            if selection {
                if let Some(text) = ed.buffer.selected_text() {
                    let range = ed.buffer.selection().range();
                    let (start, _) = ed.buffer.char_to_line_col(range.start);
                    let (end, _) = ed.buffer.char_to_line_col(range.end);
                    labels.push(format!("selection ({} chars)", text.chars().count()));
                    input.file_path.get_or_insert(rel.clone());
                    input.selection = Some(SelectionInfo { text, start_line: start + 1, end_line: end + 1 });
                }
            }
            if diagnostics {
                if let Some(path) = ed.buffer.path() {
                    if let Some(list) = self.lsp.read(cx).diagnostics.get(path) {
                        input.diagnostics = list
                            .iter()
                            .map(|d| DiagLine {
                                line: d.start_line as usize + 1,
                                severity: match d.severity {
                                    ide_lsp::Severity::Error => "error",
                                    ide_lsp::Severity::Warning => "warning",
                                    ide_lsp::Severity::Info => "info",
                                    ide_lsp::Severity::Hint => "hint",
                                }
                                .to_string(),
                                message: d.message.clone(),
                            })
                            .collect();
                        if !input.diagnostics.is_empty() {
                            labels.push(format!("{} diagnostics", input.diagnostics.len()));
                        }
                    }
                }
            }
        }
        if labels.is_empty() {
            return None;
        }
        let budget = settings.context_window as usize * 4 * 2 / 5;
        Some((build_context(&input, budget), labels))
    }

    /// Carry out the agent's requests of a response and send the results back to the model: reading, listing
    /// and searching files (read-only, inside the workspace; unsaved editor content wins over the disk) and
    /// calls of MCP tools (which ask first unless the server is set to run without asking).
    fn run_agent_tools(&mut self, message: u64, window: &mut Window, cx: &mut Context<Self>) {
        let calls = self.agent.read(cx).tools_of(message);
        if calls.is_empty() {
            return;
        }
        let root = self.tree.root().to_path_buf();
        // Open buffers with changes the disk does not have yet, by workspace-relative path.
        let unsaved: std::collections::HashMap<String, String> = self
            .editors()
            .iter()
            .filter_map(|e| {
                let ed = e.read(cx);
                let path = ed.buffer.path()?;
                ed.buffer.is_dirty().then(|| (self.relative_to_root(path), ed.buffer.text()))
            })
            .collect();
        let settings = SettingsStore::get(cx).agent.clone();
        let budget = settings.context_window as usize * 4 / 2;
        let allow_reads = settings.allow_file_reads;
        let hub = self.agent_mcp.clone();
        cx.spawn_in(window, async move |this, cx| {
            let per_call = (budget / calls.len().clamp(1, MAX_AGENT_TOOL_CALLS)).max(2_000);
            let mut text = String::from("Results of your requests:\n\n");
            let mut done = Vec::new();
            for call in calls.iter().take(MAX_AGENT_TOOL_CALLS) {
                done.push(call.describe());
                let (heading, result) = match call {
                    ide_agent::ToolCall::Mcp { server, tool, args } => {
                        let result = run_mcp_call(&this, &hub, server, tool, args, cx).await;
                        (format!("mcp {server}.{tool}"), result)
                    }
                    ide_agent::ToolCall::Time => ("time".to_string(), Ok(ide_agent::time_report())),
                    other if !allow_reads => (agent_tool_heading(other), Err("reading project files is disabled in the settings".to_string())),
                    other => {
                        let (root, call, unsaved) = (root.clone(), other.clone(), unsaved.clone());
                        let task = cx.update(|_, cx| runtime::spawn(cx, async move { tokio::task::spawn_blocking(move || execute_agent_tool(&root, &call, &unsaved)).await }));
                        match task {
                            Ok(task) => match task.await {
                                Ok(Ok(r)) => r,
                                _ => (agent_tool_heading(other), Err("the request failed".to_string())),
                            },
                            Err(_) => return,
                        }
                    }
                };
                format_tool_result(&mut text, &heading, result, per_call);
            }
            if calls.len() > MAX_AGENT_TOOL_CALLS {
                text.push_str(&format!("({} further requests were not carried out; ask again for what you still need.)\n", calls.len() - MAX_AGENT_TOOL_CALLS));
            }
            this.update(cx, |this, cx| this.agent.update(cx, |a, cx| a.tool_results(text, done.join("; "), cx))).ok();
        })
        .detach();
    }

    /// Turn a finished response's proposals into reviewable cards (diffs against current content).
    fn prepare_proposals(&mut self, message: u64, cx: &mut Context<Self>) {
        enum Source {
            Open(String),
            Disk(PathBuf),
        }
        struct Pending {
            index: usize,
            path: String,
            search: String,
            replace: String,
            source: Source,
        }

        let proposals = self.agent.read(cx).proposals_of(message);
        let settings = SettingsStore::get(cx).agent.clone();
        let root = self.tree.root().to_path_buf();
        let mut cards: Vec<Option<Card>> = vec![None; proposals.len()];
        let mut pending = Vec::new();
        let edit_card = |path: &str, error: String| Card {
            prepared: Prepared::Edit { path: path.to_string(), diff: Vec::new(), new_file: false, error: Some(error) },
            state: CardState::Pending,
        };

        for (index, proposal) in proposals.iter().enumerate() {
            match proposal {
                Proposal::Run { command } => {
                    cards[index] = Some(Card {
                        prepared: Prepared::Run { command: command.clone(), allowed: settings.allow_run_commands },
                        state: CardState::Pending,
                    });
                }
                Proposal::Edit { path, search, replace } => {
                    if !settings.allow_file_edits {
                        cards[index] = Some(edit_card(path, "File edits are disabled (Settings > Coding Agent).".into()));
                        continue;
                    }
                    let abs = match resolve_in_workspace(&root, path) {
                        Ok(p) => p,
                        Err(e) => {
                            cards[index] = Some(edit_card(path, e.to_string()));
                            continue;
                        }
                    };
                    let source = match self.find_open(&abs, cx).and_then(|ix| self.tabs.get(ix)) {
                        Some(Tab::Editor(e)) => Source::Open(e.read(cx).buffer.text()),
                        _ => Source::Disk(abs),
                    };
                    pending.push(Pending { index, path: path.clone(), search: search.clone(), replace: replace.clone(), source });
                }
            }
        }

        // Read the files that are not open, off the UI thread.
        let reads: Vec<(usize, PathBuf)> = pending
            .iter()
            .filter_map(|p| if let Source::Disk(path) = &p.source { Some((p.index, path.clone())) } else { None })
            .collect();
        let task = runtime::spawn(cx, async move {
            let mut out = Vec::new();
            for (index, path) in reads {
                let result: Result<Option<String>, String> = match tokio::fs::read(&path).await {
                    Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| "the file is not UTF-8 text".to_string()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(e) => Err(e.to_string()),
                };
                out.push((index, result));
            }
            out
        });
        cx.spawn(async move |this, cx| {
            let disk: std::collections::HashMap<usize, Result<Option<String>, String>> =
                task.await.unwrap_or_default().into_iter().collect();
            for p in pending {
                let original: Result<Option<String>, String> = match &p.source {
                    Source::Open(text) => Ok(Some(text.clone())),
                    Source::Disk(_) => disk.get(&p.index).cloned().unwrap_or(Ok(None)),
                };
                cards[p.index] = Some(match original {
                    Err(e) => edit_card(&p.path, e),
                    Ok(orig) => match ide_agent::apply_edit(orig.as_deref(), &p.search, &p.replace) {
                        Ok(new) => Card {
                            prepared: Prepared::Edit {
                                path: p.path.clone(),
                                diff: unified_diff(orig.as_deref().unwrap_or("").replace("\r\n", "\n").as_str(), &new.replace("\r\n", "\n")),
                                new_file: orig.is_none(),
                                error: None,
                            },
                            state: CardState::Pending,
                        },
                        Err(e) => edit_card(&p.path, e.to_string()),
                    },
                });
            }
            this.update(cx, |this, cx| this.agent.update(cx, |a, cx| a.set_prepared(message, cards, cx))).ok();
        })
        .detach();
    }

    fn apply_proposal(&mut self, message: u64, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let settings = SettingsStore::get(cx).agent.clone();
        let Some(Proposal::Edit { path, search, replace }) = self.agent.read(cx).proposals_of(message).get(index).cloned() else {
            return;
        };
        let fail = move |this: &mut Self, msg: String, cx: &mut Context<Self>| {
            this.agent.update(cx, |a, cx| a.mark(message, index, CardState::Failed(msg), cx));
        };
        if !settings.allow_file_edits {
            return fail(self, "file edits are disabled".into(), cx);
        }
        let abs = match resolve_in_workspace(self.tree.root(), &path) {
            Ok(p) => p,
            Err(e) => return fail(self, e.to_string(), cx),
        };
        let replace_lf = replace.replace("\r\n", "\n");

        // Open file: edit the buffer so the change is undoable and nothing is written behind the user's back.
        if let Some(ix) = self.find_open(&abs, cx) {
            let Some(Tab::Editor(editor)) = self.tabs.get(ix).map(|t| match t {
                Tab::Editor(e) => Tab::Editor(e.clone()),
                Tab::Settings(s) => Tab::Settings(s.clone()),
                Tab::Preview(p) => Tab::Preview(p.clone()),
            }) else {
                return;
            };
            let text = editor.read(cx).buffer.text();
            let range = if search.trim().is_empty() {
                if text.trim().is_empty() { Ok(0..text.len()) } else { Err(ide_agent::ProposalError::WouldOverwrite) }
            } else {
                ide_agent::locate_edit(&text, &search)
            };
            match range {
                Ok(range) => {
                    let start = text[..range.start].chars().count();
                    let end = start + text[range.start..range.end].chars().count();
                    editor.update(cx, |ed, cx| ed.edit(cx, |b| b.replace(start..end, &replace_lf)));
                    self.agent.update(cx, |a, cx| a.mark(message, index, CardState::Applied, cx));
                    self.activate(ix, window, cx);
                    self.set_status(format!("Applied edit to {path} (not saved yet; Ctrl+Z undoes it)"), false, cx);
                }
                Err(e) => fail(self, e.to_string(), cx),
            }
            return;
        }

        // File on disk: re-read it now, apply, write, then open it so the result is visible.
        let task = runtime::spawn(cx, async move {
            let original = match tokio::fs::read(&abs).await {
                Ok(bytes) => Some(String::from_utf8(bytes).map_err(|_| "the file is not UTF-8 text".to_string())?),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.to_string()),
            };
            let new = ide_agent::apply_edit(original.as_deref(), &search, &replace).map_err(|e| e.to_string())?;
            if let Some(parent) = abs.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| e.to_string())?;
            }
            tokio::fs::write(&abs, new).await.map_err(|e| e.to_string())?;
            Ok::<PathBuf, String>(abs)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            this.update_in(cx, |this, window, cx| match result {
                Ok(written) => {
                    this.agent.update(cx, |a, cx| a.mark(message, index, CardState::Applied, cx));
                    this.refresh_tree();
                    this.open_path(written, window, cx);
                    this.set_status(format!("Wrote {path}"), false, cx);
                }
                Err(e) => fail(this, e, cx),
            })
            .ok();
        })
        .detach();
    }

    fn run_proposal(&mut self, message: u64, index: usize, cx: &mut Context<Self>) {
        let Some(Proposal::Run { command }) = self.agent.read(cx).proposals_of(message).get(index).cloned() else {
            return;
        };
        if !SettingsStore::get(cx).agent.allow_run_commands {
            self.agent.update(cx, |a, cx| a.mark(message, index, CardState::Failed("running commands is disabled".into()), cx));
            return;
        }
        let (program, args) = if cfg!(windows) {
            ("cmd".to_string(), vec!["/C".to_string(), command.clone()])
        } else {
            ("sh".to_string(), vec!["-c".to_string(), command.clone()])
        };
        let spec = RunSpec {
            program,
            args,
            cwd: self.tree.root().to_path_buf(),
            env: std::collections::BTreeMap::new(),
            capture: true,
            detach: false,
        };
        let rt = runtime::handle(cx);
        let title: String = format!("agent: {command}").chars().take(40).collect();
        let id = self.output.update(cx, |p, cx| p.start(title, spec, rt, cx));
        self.run_links.insert(id, (message, index, command));
        self.panel = BottomPanel::Output;
        self.output_visible = true;
        self.agent.update(cx, |a, cx| a.mark(message, index, CardState::Running, cx));
        cx.notify();
    }

    fn on_run_finished(&mut self, id: u64, code: Option<i32>, tail: &str, cx: &mut Context<Self>) {
        if let Some(waiter) = self.mcp_waiters.remove(&id) {
            let status = match code {
                Some(c) => format!("exit code {c}"),
                None => "terminated".to_string(),
            };
            let _ = waiter.send(ToolOutput { text: format!("{status}\n{tail}"), is_error: code != Some(0) });
        }
        if let Some((message, index, command)) = self.run_links.remove(&id) {
            self.agent.update(cx, |a, cx| {
                a.mark(message, index, CardState::Finished(code), cx);
                a.append_result(&command, code, tail, cx);
            });
        }
    }

    // ---- MCP server ----

    /// Start what the command line and Settings ask for (called once at launch).
    fn start_mcp(&mut self, cx: &mut Context<Self>) {
        let cfg = crate::cli::effective(cx);
        if cfg.stdio {
            self.mcp.start_stdio();
        }
        self.mcp.set_tcp(cfg.tcp);
    }

    fn on_mcp_message(&mut self, message: McpMessage, cx: &mut Context<Self>) {
        match message {
            McpMessage::Event(event) => {
                cx.global_mut::<McpState>().apply(&event);
                // Bind failures (port in use, bad address) must not go unnoticed in the window.
                if let Some((text, is_error)) = crate::mcp::notice(&event) {
                    self.set_status(text, is_error, cx);
                }
                cx.refresh_windows();
            }
            McpMessage::Call(request) => {
                self.handle_mcp_call(request, cx);
                cx.notify();
            }
        }
    }

    /// Run a blocking filesystem tool off the UI thread and send its result to the MCP client.
    fn mcp_blocking(
        &mut self,
        cx: &mut Context<Self>,
        reply: tokio::sync::oneshot::Sender<ToolOutput>,
        work: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        let task = runtime::spawn(cx, async move { tokio::task::spawn_blocking(work).await.unwrap_or_else(|e| Err(e.to_string())) });
        cx.spawn(async move |_, _| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = reply.send(match result {
                Ok(text) => ToolOutput::ok(text),
                Err(e) => ToolOutput::err(e),
            });
        })
        .detach();
    }

    /// Unsaved editor content for `rel` if that file is open and modified.
    fn dirty_buffer_text(&self, rel: &str, cx: &App) -> Result<Option<String>, String> {
        let abs = ide_core::sandbox::resolve_in_workspace(self.tree.root(), rel, false).map_err(|e| e.to_string())?;
        Ok(self.find_open(&abs, cx).and_then(|ix| match self.tabs.get(ix) {
            Some(Tab::Editor(e)) if e.read(cx).buffer.is_dirty() => Some(e.read(cx).buffer.text()),
            _ => None,
        }))
    }

    fn handle_mcp_call(&mut self, request: McpRequest, cx: &mut Context<Self>) {
        let McpRequest { name, args, reply } = request;
        let cfg = crate::cli::effective(cx);
        let root = self.tree.root().to_path_buf();
        let text = |k: &str| args.get(k).and_then(serde_json::Value::as_str).map(str::to_string);
        let flag = |k: &str| args.get(k).and_then(serde_json::Value::as_bool);
        let number = |k: &str| args.get(k).and_then(serde_json::Value::as_u64).map(|v| v as usize);
        let fail = |reply: tokio::sync::oneshot::Sender<ToolOutput>, msg: String| {
            let _ = reply.send(ToolOutput::err(msg));
        };

        match name.as_str() {
            "list_files" => {
                let (path, recursive, max) = (text("path"), flag("recursive").unwrap_or(false), number("max_entries").unwrap_or(500));
                self.mcp_blocking(cx, reply, move || ide_mcp::list_files(&root, path.as_deref(), recursive, max));
            }
            "read_file" => {
                let Some(path) = text("path") else { return fail(reply, "missing required argument 'path'".into()) };
                let (start, end) = (number("start_line"), number("end_line"));
                match self.dirty_buffer_text(&path, cx) {
                    Ok(Some(unsaved)) => {
                        let body = ide_mcp::slice_lines(&unsaved, start, end);
                        let _ = reply.send(ToolOutput::ok(format!("(unsaved editor content)\n{body}")));
                    }
                    Ok(None) => self.mcp_blocking(cx, reply, move || ide_mcp::read_file(&root, &path, start, end)),
                    Err(e) => fail(reply, e),
                }
            }
            "search_text" => {
                let Some(query) = text("query") else { return fail(reply, "missing required argument 'query'".into()) };
                let path = text("path");
                let opts = SearchOptions {
                    regex: flag("regex").unwrap_or(false),
                    case_sensitive: flag("case_sensitive").unwrap_or(false),
                    max_results: number("max_results").unwrap_or(100),
                };
                self.mcp_blocking(cx, reply, move || ide_mcp::search_text(&root, &query, path.as_deref(), &opts));
            }
            "write_file" => {
                if !cfg.allow_write {
                    return fail(reply, "Writing files is disabled. Start the IDE with --mcp-allow-write.".into());
                }
                let (Some(path), Some(content)) = (text("path"), text("content")) else {
                    return fail(reply, "missing required arguments 'path' and 'content'".into());
                };
                let abs = match ide_core::sandbox::resolve_in_workspace(&root, &path, false) {
                    Ok(p) => p,
                    Err(e) => return fail(reply, e.to_string()),
                };
                if let Some(Tab::Editor(e)) = self.find_open(&abs, cx).and_then(|ix| self.tabs.get(ix)) {
                    if e.read(cx).buffer.is_dirty() {
                        return fail(reply, format!("'{path}' has unsaved changes in the editor; save or close it first"));
                    }
                }
                let (w_root, w_path, w_content) = (root.clone(), path.clone(), content.clone());
                let task = runtime::spawn(cx, async move {
                    tokio::task::spawn_blocking(move || ide_mcp::write_file(&w_root, &w_path, &w_content))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()))
                });
                cx.spawn(async move |this, cx| {
                    match task.await.map_err(|e| e.to_string()).and_then(|r| r) {
                        Ok(message) => {
                            this.update(cx, |this, cx| this.after_mcp_write(&abs, &content, cx)).ok();
                            let _ = reply.send(ToolOutput::ok(message));
                        }
                        Err(e) => {
                            let _ = reply.send(ToolOutput::err(e));
                        }
                    }
                })
                .detach();
            }
            "get_open_buffers" => {
                let rows: Vec<String> = self
                    .tabs
                    .iter()
                    .enumerate()
                    .filter_map(|(ix, tab)| match tab {
                        Tab::Editor(e) => {
                            let ed = e.read(cx);
                            let name = ed.buffer.path().map(|p| self.relative_to_root(p)).unwrap_or_else(|| format!("Untitled-{}", ed.untitled));
                            let (line, col) = ed.buffer.char_to_line_col(ed.buffer.cursor());
                            Some(format!(
                                "{}{}  {}  lines={}  cursor={}:{}",
                                if ix == self.active { "* " } else { "  " },
                                name,
                                if ed.buffer.is_dirty() { "[modified]" } else { "[saved]" },
                                ed.buffer.line_count(),
                                line + 1,
                                col + 1
                            ))
                        }
                        Tab::Settings(_) | Tab::Preview(_) => None,
                    })
                    .collect();
                let out = if rows.is_empty() { "No files are open.".to_string() } else { format!("(* = active)\n{}", rows.join("\n")) };
                let _ = reply.send(ToolOutput::ok(out));
            }
            "get_diagnostics" => {
                let filter = match text("path") {
                    Some(p) => match ide_core::sandbox::resolve_in_workspace(&root, &p, false) {
                        Ok(abs) => Some(abs),
                        Err(e) => return fail(reply, e.to_string()),
                    },
                    None => None,
                };
                let mut rows: Vec<(String, u32, u32, &str, String, Option<String>)> = Vec::new();
                for (path, list) in &self.lsp.read(cx).diagnostics {
                    if filter.as_ref().is_some_and(|f| f != path) {
                        continue;
                    }
                    for d in list {
                        let severity = match d.severity {
                            ide_lsp::Severity::Error => "error",
                            ide_lsp::Severity::Warning => "warning",
                            ide_lsp::Severity::Info => "info",
                            ide_lsp::Severity::Hint => "hint",
                        };
                        rows.push((self.relative_to_root(path), d.start_line + 1, d.start_col + 1, severity, d.message.lines().next().unwrap_or("").to_string(), d.source.clone()));
                    }
                }
                rows.sort_by(|a, b| (&a.0, a.1, a.2).cmp(&(&b.0, b.1, b.2)));
                let out = if rows.is_empty() {
                    "No diagnostics reported. (Language servers must be configured and running for the files.)".to_string()
                } else {
                    rows.iter()
                        .map(|(p, l, c, s, m, src)| format!("{p}:{l}:{c}: {s}: {m}{}", src.as_ref().map(|s| format!(" [{s}]")).unwrap_or_default()))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                let _ = reply.send(ToolOutput::ok(out));
            }
            "list_actions" => {
                let file = match text("path") {
                    Some(p) => match ide_core::sandbox::resolve_in_workspace(&root, &p, false) {
                        Ok(abs) => abs,
                        Err(e) => return fail(reply, e.to_string()),
                    },
                    None => match self.active_editor().and_then(|e| e.read(cx).buffer.path().map(Path::to_path_buf)) {
                        Some(p) => p,
                        None => return fail(reply, "there is no active saved file; pass 'path'".into()),
                    },
                };
                let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                let found = ActionsStore::get(cx).and_then(|set| set.for_extension(&ext).cloned());
                let out = match found {
                    Some(fta) if !fta.actions.is_empty() => fta
                        .actions
                        .iter()
                        .map(|a| format!("{}: {} - {} {}", a.id, a.label, a.command, a.args.join(" ")).trim_end().to_string())
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => format!("No actions configured for .{ext} files."),
                };
                let _ = reply.send(ToolOutput::ok(out));
            }
            "run_action" => {
                if !cfg.allow_actions {
                    return fail(reply, "Running actions is disabled. Start the IDE with --mcp-allow-actions.".into());
                }
                let Some(id) = text("id") else { return fail(reply, "missing required argument 'id'".into()) };
                let editor = match text("path") {
                    Some(p) => {
                        let abs = match ide_core::sandbox::resolve_in_workspace(&root, &p, false) {
                            Ok(abs) => abs,
                            Err(e) => return fail(reply, e.to_string()),
                        };
                        match self.find_open(&abs, cx).and_then(|ix| self.tabs.get(ix)) {
                            Some(Tab::Editor(e)) => e.clone(),
                            _ => return fail(reply, format!("'{p}' is not open in the IDE; open it first")),
                        }
                    }
                    None => match self.active_editor() {
                        Some(e) => e,
                        None => return fail(reply, "there is no active file; pass 'path'".into()),
                    },
                };
                if editor.read(cx).buffer.is_dirty() {
                    return fail(reply, "the file has unsaved changes in the editor; save it first".into());
                }
                let ext = editor
                    .read(cx)
                    .buffer
                    .path()
                    .and_then(|p| p.extension())
                    .map(|e| e.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                let Some(def) = ActionsStore::get(cx)
                    .and_then(|set| set.for_extension(&ext).cloned())
                    .and_then(|fta| fta.actions.iter().find(|a| a.id == id).cloned())
                else {
                    return fail(reply, format!("no action '{id}' for .{ext} files; use list_actions"));
                };
                match self.start_action(def, editor, cx) {
                    Some(run_id) => {
                        self.mcp_waiters.insert(run_id, reply);
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(Duration::from_secs(120)).await;
                            this.update(cx, |this, _| {
                                if let Some(waiter) = this.mcp_waiters.remove(&run_id) {
                                    let _ = waiter.send(ToolOutput::ok("Still running after 120 seconds; see the Output panel in the IDE."));
                                }
                            })
                            .ok();
                        })
                        .detach();
                    }
                    None => fail(reply, "the action could not be started (see the IDE status bar)".into()),
                }
            }
            other => fail(reply, format!("unknown tool: {other}")),
        }
    }

    /// A tool wrote `abs` on disk: show it in the explorer and refresh an open, unmodified tab.
    fn after_mcp_write(&mut self, abs: &Path, content: &str, cx: &mut Context<Self>) {
        self.refresh_tree();
        if let Some(Tab::Editor(e)) = self.find_open(abs, cx).and_then(|ix| self.tabs.get(ix)) {
            let editor = e.clone();
            editor.update(cx, |ed, cx| ed.reload_text(content, cx));
        }
        cx.notify();
    }

    fn show_panel(&mut self, panel: BottomPanel, cx: &mut Context<Self>) {
        match panel {
            BottomPanel::Problems if !self.lsp_available_for_active(cx) => {
                return self.unavailable("Problems", "no language server handles the active file (Settings > Language Servers)", cx);
            }
            BottomPanel::Debug if !self.dap_available_for_active(cx) => {
                return self.unavailable("Debugging", "no debug adapter handles the active file (Settings > Debug Adapters)", cx);
            }
            BottomPanel::Build if !self.require_bsp(cx) => return,
            _ => {}
        }
        if self.output_visible && self.panel == panel {
            self.output_visible = false;
        } else {
            self.panel = panel;
            self.output_visible = true;
        }
        cx.notify();
    }

}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = window.scale_factor();
        if (scale - self.window_scale).abs() > 0.01 {
            self.window_scale = scale;
            cx.spawn(async move |this, cx| {
                this.update(cx, |this, cx| this.sync_preview_active(cx)).ok();
            })
            .detach();
        }
        let title = match self.active_editor() {
            Some(e) => {
                let e = e.read(cx);
                format!("{}{} - Falcon Editor", if e.buffer.is_dirty() { "* " } else { "" }, e.title())
            }
            None => "Falcon Editor".to_string(),
        };
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }

        let pane = match self.tabs.get(self.active) {
            Some(Tab::Editor(e)) => div().size_full().child(e.clone()).into_any_element(),
            Some(Tab::Settings(s)) => div().size_full().child(s.clone()).into_any_element(),
            Some(Tab::Preview(_)) => div().size_full().child(self.preview_panel.clone()).into_any_element(),
            None => Self::render_welcome(cx).into_any_element(),
        };

        let (bottom_panel, right_panel): (Option<gpui::AnyView>, Option<gpui::AnyView>) = if !self.output_visible {
            (None, None)
        } else {
            match self.panel {
                BottomPanel::Output if self.output.read(cx).dock == Dock::Right => (None, Some(self.output.clone().into())),
                BottomPanel::Output => (Some(self.output.clone().into()), None),
                BottomPanel::Problems if self.lsp_available_for_active(cx) => (Some(self.problems.clone().into()), None),
                BottomPanel::Debug if self.dap_available_for_active(cx) => (Some(self.debug_panel.clone().into()), None),
                BottomPanel::Search => (Some(self.search.clone().into()), None),
                BottomPanel::Build => (Some(self.build_panel.clone().into()), None),
                // The feature went away while its panel was open (e.g. the server was uninstalled).
                BottomPanel::Problems | BottomPanel::Debug => (None, None),
            }
        };
        let agent_view: Option<gpui::AnyView> = self.agent_visible.then(|| self.agent.clone().into());
        let agent_dock = self.agent.read(cx).dock;
        let has_bottom = bottom_panel.is_some();
        let agent_right = agent_view.clone().filter(|_| agent_dock == Dock::Right);
        let agent_bottom = agent_view.filter(|_| agent_dock == Dock::Bottom);
        let bottom_row = (has_bottom || agent_bottom.is_some()).then(|| {
            div()
                .h(px(260.))
                .w_full()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .children(bottom_panel.map(|p| div().flex_1().min_w_0().h_full().child(p)))
                .children(agent_bottom.map(|v| {
                    let d = div().h_full().min_w_0().child(v);
                    if has_bottom { d.w(px(520.)).flex_shrink_0() } else { d.flex_1() }
                }))
        });
        let mono: SharedString = SettingsStore::get(cx).editor.font_family.clone().into();
        let viewport = window.viewport_size();
        let hover_overlay = self.hover.clone().map(|(text, anchor)| {
            let at = anchor.unwrap_or_else(|| gpui::point(px(320.), px(140.)));
            let left = at.x.min(viewport.width - px(590.)).max(px(8.));
            let card = div()
                .id("hover-card")
                .absolute()
                .left(left)
                .w(px(560.))
                .max_h(px(300.))
                .overflow_y_scroll()
                .px(px(12.))
                .py(px(10.))
                .rounded(px(8.))
                .bg(c(theme::BG_OVERLAY()))
                .border_1()
                .border_color(c(theme::BORDER_STRONG()))
                .shadow_lg()
                // The popup stays while the pointer is over it, so its text can be read and scrolled.
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.hover_card_hovered = *hovered;
                    if *hovered {
                        this.hover_hide_gen += 1;
                    } else {
                        this.schedule_hover_hide(cx);
                    }
                }))
                .child(Self::render_hover_content(&text, mono.clone()));
            // Open above the word when there is no room below.
            if at.y > viewport.height - px(330.) {
                card.bottom(viewport.height - at.y + px(34.))
            } else {
                card.top(at.y)
            }
        });
        let completion_overlay = self.render_completion(window, mono.clone(), cx);
        // The preview's web view is a native window above everything GPUI draws, so it steps aside
        // while a menu, the palette, a prompt or a popup might overlap it.
        self.preview_suppress.set(
            self.menu_open.is_some() || self.palette.is_some() || self.context_menu.is_some() || self.name_prompt.is_some() || self.about_open || self.hover.is_some() || completion_overlay.is_some(),
        );
        let menu_overlay = self.render_context_menu(window, cx);
        let menubar_backdrop = self.render_menu_backdrop(cx);
        let about_overlay = self.render_about(cx);
        let name_prompt_overlay = self.render_name_prompt(cx);
        let palette_overlay = self.palette.clone().map(|palette| {
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(70.))
                .bg(gpui::rgba(0x00000066))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
                .child(div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(palette))
        });

        div()
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| this.handle_action_shortcut(e, window, cx)))
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, window, cx| {
                if let Some((start_x, start_width)) = this.preview_resize {
                    if e.pressed_button != Some(MouseButton::Left) {
                        this.preview_resize = None;
                        return this.sync_preview_active(cx);
                    }
                    let max = (f32::from(window.viewport_size().width) - 466. - if this.sidebar_visible { 252. } else { 0. }).max(240.);
                    this.preview_width = (start_width + (start_x - f32::from(e.position.x))).clamp(240., max);
                    return cx.notify();
                }
                let Some((start_x, start_width)) = this.agent_resize else { return };
                if e.pressed_button != Some(MouseButton::Left) {
                    return this.finish_agent_resize(cx);
                }
                let max = this.agent_max_width(f32::from(window.viewport_size().width));
                this.agent_width = (start_width + (start_x - f32::from(e.position.x))).clamp(AGENT_MIN_WIDTH, max);
                cx.notify();
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                if this.preview_resize.take().is_some() {
                    this.sync_preview_active(cx);
                }
                this.finish_agent_resize(cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, window, cx| this.open_palette(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleOutput, _, cx| this.toggle_output(cx)))
            .on_action(cx.listener(|this, _: &GotoDefinition, w, cx| this.goto_definition(w, cx)))
            .on_action(cx.listener(|this, _: &ShowHover, w, cx| this.show_hover(w, cx)))
            .on_action(cx.listener(|this, _: &GotoDeclaration, w, cx| this.goto_nav(NavKind::Declaration, w, cx)))
            .on_action(cx.listener(|this, _: &GotoTypeDefinition, w, cx| this.goto_nav(NavKind::TypeDefinition, w, cx)))
            .on_action(cx.listener(|this, _: &GotoImplementation, w, cx| this.goto_nav(NavKind::Implementation, w, cx)))
            .on_action(cx.listener(|this, _: &FindReferences, w, cx| this.goto_nav(NavKind::References, w, cx)))
            .on_action(cx.listener(|this, _: &RenameSymbol, w, cx| this.rename_symbol(w, cx)))
            .on_action(cx.listener(|this, _: &FormatDocument, _, cx| this.format_active(false, cx)))
            .on_action(cx.listener(|this, _: &FormatSelection, _, cx| this.format_active(true, cx)))
            .on_action(cx.listener(|this, _: &Print, w, cx| this.print_active(w, cx)))
            .on_action(cx.listener(|this, _: &TriggerCompletion, w, cx| this.trigger_completion(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleBreakpoint, _, cx| this.toggle_breakpoint_here(cx)))
            .on_action(cx.listener(|this, _: &DebugStart, w, cx| this.debug_start_or_continue(w, cx)))
            .on_action(cx.listener(|this, _: &DebugStop, _, cx| this.debug.update(cx, |h, cx| h.stop(cx))))
            .on_action(cx.listener(|this, _: &DebugStepOver, _, cx| this.debug.update(cx, |h, cx| h.step_over(cx))))
            .on_action(cx.listener(|this, _: &DebugStepIn, _, cx| this.debug.update(cx, |h, cx| h.step_in(cx))))
            .on_action(cx.listener(|this, _: &DebugStepOut, _, cx| this.debug.update(cx, |h, cx| h.step_out(cx))))
            .on_action(cx.listener(|this, _: &DebugPause, _, cx| this.debug.update(cx, |h, cx| h.pause(cx))))
            .on_action(cx.listener(|this, _: &ShowProblems, _, cx| this.show_panel(BottomPanel::Problems, cx)))
            .on_action(cx.listener(|this, _: &ShowDebug, _, cx| this.show_panel(BottomPanel::Debug, cx)))
            .on_action(cx.listener(|this, _: &ShowBuild, _, cx| this.show_panel(BottomPanel::Build, cx)))
            .on_action(cx.listener(|this, _: &CompileAll, _, cx| this.compile_all(cx)))
            .on_action(cx.listener(|this, _: &TogglePreview, _, cx| this.toggle_preview(cx)))
            .on_action(cx.listener(|this, _: &ToggleAgent, w, cx| this.toggle_agent(w, cx)))
            .on_action(cx.listener(|this, _: &AskAgent, w, cx| this.show_agent(w, cx)))
            .on_action(cx.listener(|this, _: &Find, w, cx| this.open_find(false, w, cx)))
            .on_action(cx.listener(|this, _: &FindReplace, w, cx| this.open_find(true, w, cx)))
            .on_action(cx.listener(|this, _: &FindNext, w, cx| this.find_step(true, w, cx)))
            .on_action(cx.listener(|this, _: &FindPrevious, w, cx| this.find_step(false, w, cx)))
            .on_action(cx.listener(|this, _: &FindInFiles, w, cx| this.open_search(None, false, w, cx)))
            .on_action(cx.listener(|this, _: &ReplaceInFiles, w, cx| this.open_search(None, true, w, cx)))
            .flex()
            .flex_col()
            .bg(c(theme::BG()))
            .text_color(c(theme::TEXT()))
            .on_action(cx.listener(|this, _: &NewFile, w, cx| this.new_file(w, cx)))
            .on_action(cx.listener(|this, _: &OpenFile, w, cx| this.open_file_dialog(w, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, w, cx| this.open_folder_dialog(w, cx)))
            .on_action(cx.listener(|this, _: &Save, w, cx| {
                if let Some(e) = this.active_editor() {
                    this.save(e, false, w, cx).detach();
                }
            }))
            .on_action(cx.listener(|this, _: &SaveAs, w, cx| {
                if let Some(e) = this.active_editor() {
                    this.save(e, true, w, cx).detach();
                }
            }))
            .on_action(cx.listener(|this, _: &CloseTab, w, cx| {
                if let Some(id) = this.tabs.get(this.active).map(Tab::id) {
                    this.close_tab(id, w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextTab, w, cx| this.cycle_tab(1, w, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, w, cx| this.cycle_tab(-1, w, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, w, cx| this.open_settings(w, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(1., cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(-1., cx)))
            .on_action(cx.listener(|this, _: &Quit, w, cx| {
                if this.request_quit(w, cx) {
                    cx.quit();
                }
            }))
            .child(self.render_rail(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(self.render_activity_bar(cx))
                    .children(self.sidebar_visible.then(|| self.render_sidebar(cx).into_any_element()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(self.render_tab_bar(cx))
                            .children(self.render_action_bar(cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .flex_row()
                                    .child(
                                        div()
                                            .relative()
                                            .flex_1()
                                            .min_w_0()
                                            .h_full()
                                            .child(pane)
                                            .children(self.find_visible.then(|| {
                                                div().absolute().top(px(8.)).right(px(22.)).child(self.find_bar.clone())
                                            })),
                                    )
                                    .children((self.preview_visible && self.active_preview_path(cx).is_none()).then(|| {
                                        div()
                                            .relative()
                                            .w(px(self.preview_width))
                                            .h_full()
                                            .flex_shrink_0()
                                            .child(self.preview_panel.clone())
                                            // Drag the left edge to resize.
                                            .child(
                                                div()
                                                    .id("preview-resize")
                                                    .absolute()
                                                    .left(px(-1.))
                                                    .top_0()
                                                    .bottom_0()
                                                    .w(px(3.))
                                                    .cursor(gpui::CursorStyle::ResizeLeftRight)
                                                    .hover(|s| s.bg(c(theme::ACCENT())))
                                                    .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                                                        this.preview_resize = Some((f32::from(e.position.x), this.preview_width));
                                                        cx.stop_propagation();
                                                        cx.notify();
                                                    })),
                                            )
                                    }))
                                    .children(right_panel.map(|p| div().w(px(420.)).h_full().flex_shrink_0().child(p)))
                                    .children(agent_right.map(|v| {
                                        let max = self.agent_max_width(f32::from(viewport.width));
                                        div()
                                            .relative()
                                            .w(px(self.agent_width.clamp(AGENT_MIN_WIDTH, max)))
                                            .h_full()
                                            .flex_shrink_0()
                                            .child(v)
                                            // Drag the left edge to resize.
                                            .child(
                                                div()
                                                    .id("agent-resize")
                                                    .absolute()
                                                    .left(px(-1.))
                                                    .top_0()
                                                    .bottom_0()
                                                    .w(px(3.))
                                                    .cursor(gpui::CursorStyle::ResizeLeftRight)
                                                    .hover(|s| s.bg(c(theme::ACCENT())))
                                                    .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                                                        this.agent_resize = Some((f32::from(e.position.x), this.agent_width));
                                                        cx.stop_propagation();
                                                        cx.notify();
                                                    })),
                                            )
                                    })),
                            )
                            .children(bottom_row),
                    ),
            )
            .child(self.render_status_bar(cx))
            .children(hover_overlay)
            .children(completion_overlay)
            .children(menubar_backdrop)
            .children(palette_overlay)
            .children(menu_overlay)
            .children(about_overlay)
            .children(name_prompt_overlay)
    }
}

/// `secondary-shift-b` -> `Ctrl+Shift+B` (`Cmd+Shift+B` on macOS).
fn shortcut_label(shortcut: &str) -> String {
    shortcut
        .split('-')
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "secondary" => if cfg!(target_os = "macos") { "Cmd".to_string() } else { "Ctrl".to_string() },
            "cmd" => "Cmd".to_string(),
            "ctrl" => "Ctrl".to_string(),
            "alt" => "Alt".to_string(),
            "shift" => "Shift".to_string(),
            other => other.to_uppercase(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// How many entries of the directory structure go into the agent's context.
const AGENT_TREE_ENTRIES: usize = 300;
/// Calls per response that are carried out.
const MAX_AGENT_TOOL_CALLS: usize = 12;

/// The heading a request gets in the results sent to the model.
fn agent_tool_heading(call: &ide_agent::ToolCall) -> String {
    use ide_agent::ToolCall;
    match call {
        ToolCall::Read { .. } => format!("read {}", call.describe().trim_start_matches("Reading ")),
        ToolCall::List { path } => format!("list {}", if path.is_empty() { "." } else { path }),
        ToolCall::Search { query } => format!("search {query}"),
        ToolCall::Mcp { server, tool, .. } => format!("mcp {server}.{tool}"),
        ToolCall::Time => "time".to_string(),
    }
}

/// Carry out one file request (read, list or search) inside the workspace.
fn execute_agent_tool(root: &Path, call: &ide_agent::ToolCall, unsaved: &std::collections::HashMap<String, String>) -> (String, Result<String, String>) {
    use ide_agent::ToolCall;
    let result = match call {
        ToolCall::Read { path, start, end } => {
            let key = path.trim_start_matches("./").replace('\\', "/");
            match unsaved.get(&key) {
                Some(buffer) if ide_core::sandbox::resolve_in_workspace(root, path, false).is_ok() => Ok(ide_mcp::slice_lines(buffer, *start, *end)),
                _ => ide_mcp::read_file(root, path, *start, *end),
            }
        }
        ToolCall::List { path } => ide_mcp::list_files(root, Some(path.as_str()).filter(|p| !p.is_empty()), true, 400),
        ToolCall::Search { query } => ide_mcp::search_text(root, query, None, &ide_mcp::SearchOptions::default()),
        ToolCall::Mcp { .. } => Err("an MCP call cannot be run here".to_string()),
        ToolCall::Time => Ok(ide_agent::time_report()),
    };
    (agent_tool_heading(call), result)
}

/// Append one result to the text sent to the model, cut to `per_call` characters.
fn format_tool_result(text: &mut String, heading: &str, result: Result<String, String>, per_call: usize) {
    match result {
        Ok(body) => {
            let shown: String = body.chars().take(per_call).collect();
            let cut = if body.chars().count() > per_call { "\n... (cut; ask for a narrower request)" } else { "" };
            text.push_str(&format!("### {heading}\n```\n{shown}{cut}\n```\n\n"));
        }
        Err(e) => text.push_str(&format!("### {heading}\nError: {e}\n\n")),
    }
}

/// Call an MCP tool for the agent: ask the user first unless the server runs without asking, then call it.
async fn run_mcp_call(
    this: &gpui::WeakEntity<Workspace>,
    hub: &Entity<McpHub>,
    server: &str,
    tool: &str,
    args: &str,
    cx: &mut gpui::AsyncWindowContext,
) -> Result<String, String> {
    let arguments: serde_json::Value = serde_json::from_str(args).map_err(|e| format!("the arguments are not valid JSON ({e})"))?;
    if !arguments.is_object() {
        return Err("the arguments must be a JSON object".into());
    }
    let (client, ask) = this
        .update(cx, |this, cx| {
            let (client, config) = hub.read(cx).client(server).ok_or_else(|| format!("the MCP server '{server}' is not connected"))?;
            // The question is asked in the agent panel, which must be on screen for it.
            let ask = (!config.auto_approve).then(|| {
                this.agent_visible = true;
                cx.notify();
                this.agent.update(cx, |a, cx| a.request_authorization(server, tool, args, cx))
            });
            Ok::<_, String>((client, ask))
        })
        .map_err(|_| "the window closed".to_string())??;
    if let Some(ask) = ask {
        if !matches!(ask.await, Ok(crate::agent_panel::AuthChoice::Allow | crate::agent_panel::AuthChoice::Always)) {
            return Err("The user denied this call.".into());
        }
    }
    let tool = tool.to_string();
    let task = cx.update(|_, cx| runtime::spawn(cx, async move { client.call_tool(&tool, arguments).await })).map_err(|_| "the window closed".to_string())?;
    match task.await {
        Ok(Ok(r)) if r.is_error => Err(format!("the tool reported an error: {}", r.text)),
        Ok(Ok(r)) => Ok(if r.text.is_empty() { "(no output)".to_string() } else { r.text }),
        Ok(Err(e)) => Err(e),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod agent_tools_tests {
    use super::*;
    use ide_agent::ToolCall;

    #[test]
    fn requests_read_list_and_search_inside_the_workspace() {
        let root = std::env::temp_dir().join(format!("ide-agent-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {\n    helper();\n}\nfn helper() {}\n").unwrap();
        let unsaved = std::collections::HashMap::from([("src/main.rs".to_string(), "fn changed() {}\n".to_string())]);
        let calls = vec![
            ToolCall::List { path: String::new() },
            ToolCall::Read { path: "src/main.rs".into(), start: Some(1), end: Some(2) },
            ToolCall::Search { query: "helper".into() },
            ToolCall::Read { path: "../outside.txt".into(), start: None, end: None },
            ToolCall::Read { path: "missing.rs".into(), start: None, end: None },
        ];
        let run = |calls: &[ToolCall], unsaved: &std::collections::HashMap<String, String>| {
            let mut text = String::new();
            for c in calls {
                let (heading, result) = execute_agent_tool(&root, c, unsaved);
                format_tool_result(&mut text, &heading, result, 20_000);
            }
            text
        };
        let text = run(&calls, &std::collections::HashMap::new());
        assert!(text.contains("src/main.rs") && text.contains("fn main()"), "{text}");
        assert!(text.contains("src/main.rs:2:") || text.contains("helper"), "{text}");
        assert!(text.contains("Error:"), "bad paths are reported to the model: {text}");
        assert!(text.contains("### list .") && text.contains("### read src/main.rs:1-2"), "{text}");
        // An open buffer with unsaved changes is read instead of the file on disk.
        let text = run(&calls[1..2], &unsaved);
        assert!(text.contains("fn changed()") && !text.contains("fn main()"), "{text}");
        std::fs::remove_dir_all(&root).ok();
    }
}
