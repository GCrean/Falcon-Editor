//! The menu bar: File, Edit, Run and Help drop-down menus, the activity bar that replaces a View menu, and the About box.
//! Entries for language servers, debugging and the agent only appear while those exist.
use gpui::{deferred, Action};
use ide_actions::ActionDef;

use super::*;
use crate::command_palette::GitCmd;
use crate::features::Features;
use crate::icons::{icon_sized, Icon};
use crate::widgets::tip;

const BAR_HEIGHT: f32 = 38.;
const DROPDOWN_WIDTH: f32 = 290.;

pub(super) enum MenuCmd {
    /// Run a keyboard action as if its shortcut had been pressed (in the editor).
    Act(Box<dyn Action>),
    ToggleExplorer,
    Run(ActionDef),
    About,
    Git(GitCmd),
    /// Opens the Recent Files flyout (never run as a command).
    Recent,
}

/// Which drop-down a title of the menu bar opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MenuKind {
    File,
    Edit,
    Git,
    Run,
    /// The n-th menu named by file-type actions (index into `action_menus().0`).
    Custom(usize),
    Help,
}

/// The built-in menu (other than Run) an action's `menu` name refers to, if there is one. Git only exists
/// inside a repository.
fn builtin_menu(name: &str, has_repo: bool) -> Option<MenuKind> {
    match name.trim().to_ascii_lowercase().as_str() {
        "file" => Some(MenuKind::File),
        "edit" => Some(MenuKind::Edit),
        "git" if has_repo => Some(MenuKind::Git),
        "help" => Some(MenuKind::Help),
        _ => None,
    }
}

/// The menu bar: File, Edit, (Git,) Run, then a menu for every action menu name that is not a built-in
/// one, and Help last. A menu an action file names that does not exist yet is created immediately before
/// Help; actions naming an existing menu are added to it instead.
fn layout_menus(has_repo: bool, show_run: bool, action_menu_names: &[String]) -> Vec<(String, MenuKind)> {
    let mut menus = vec![("File".to_string(), MenuKind::File), ("Edit".to_string(), MenuKind::Edit)];
    if has_repo {
        menus.push(("Git".into(), MenuKind::Git));
    }
    // A Run menu with nothing that applies to the active file is left out, not greyed.
    if show_run {
        menus.push(("Run".into(), MenuKind::Run));
    }
    for (i, name) in action_menu_names.iter().enumerate() {
        if builtin_menu(name, has_repo).is_none() {
            menus.push((name.clone(), MenuKind::Custom(i)));
        }
    }
    menus.push(("Help".into(), MenuKind::Help));
    menus
}

/// One row of a drop-down; `cmd: None` is a separator.
pub(super) struct MenuItem {
    label: String,
    shortcut: String,
    cmd: Option<MenuCmd>,
    enabled: bool,
    checked: bool,
}

fn sep() -> MenuItem {
    MenuItem { label: String::new(), shortcut: String::new(), cmd: None, enabled: true, checked: false }
}

fn act(label: &str, shortcut: &str, action: impl Action) -> MenuItem {
    MenuItem { label: label.to_string(), shortcut: shortcut.to_string(), cmd: Some(MenuCmd::Act(Box::new(action))), enabled: true, checked: false }
}

/// A menu entry that runs a file-type action.
fn action_item(def: ActionDef) -> MenuItem {
    MenuItem {
        label: def.label.clone(),
        shortcut: def.shortcut.as_deref().map(shortcut_label).unwrap_or_default(),
        cmd: Some(MenuCmd::Run(def)),
        enabled: true,
        checked: false,
    }
}

impl Workspace {
    /// The installed-tool actions of the current file type, split into the menus their `menu` field
    /// names (in order of first appearance) and those without one (listed under Run).
    fn action_menus(&self, cx: &App) -> (Vec<(String, Vec<ActionDef>)>, Vec<ActionDef>) {
        let mut groups: Vec<(String, Vec<ActionDef>)> = Vec::new();
        let mut loose = Vec::new();
        let Some(file_type) = self.current_type(cx) else { return (groups, loose) };
        // Only the installed tools' actions are copied.
        for def in file_type.actions.iter().filter(|a| Features::tool_available(cx, &a.command)).cloned() {
            // An action menu called "Run" joins the built-in Run menu instead of repeating its name.
            match def.menu.clone().filter(|m| !m.trim().is_empty() && !m.trim().eq_ignore_ascii_case("run")) {
                Some(name) => match groups.iter_mut().find(|(n, _)| *n == name) {
                    Some((_, list)) => list.push(def),
                    None => groups.push((name, vec![def])),
                },
                None => loose.push(def),
            }
        }
        (groups, loose)
    }

    /// The top-level menus in order: File, Edit, (Git,) Run, one per new action-file menu, Help.
    fn menu_layout(&self, cx: &App) -> Vec<(String, MenuKind)> {
        let (groups, loose) = self.action_menus(cx);
        // Run is only offered while a debug adapter handles the active file, or something else (a file-type
        // action, the build server) would be listed in it.
        let show_run = self.dap_available_for_active(cx) || !loose.is_empty() || self.bsp_available(cx);
        let names: Vec<String> = groups.into_iter().map(|(name, _)| name).collect();
        layout_menus(self.has_repo(), show_run, &names)
    }

    fn menu_items(&self, menu: usize, cx: &App) -> Vec<MenuItem> {
        let Some((_, kind)) = self.menu_layout(cx).into_iter().nth(menu) else { return Vec::new() };
        let (groups, loose) = self.action_menus(cx);
        let has_repo = self.has_repo();
        let extra: Vec<ActionDef> = groups.iter().filter(|(name, _)| builtin_menu(name, has_repo) == Some(kind)).flat_map(|(_, list)| list.clone()).collect();
        let key = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
        let k = |rest: &str| format!("{key}+{rest}");
        let dap = self.dap_available_for_active(cx);
        let mut items = match kind {
            MenuKind::File => vec![
                act("New File", &k("N"), NewFile),
                act("Open File...", &k("O"), OpenFile),
                act("Open Folder...", &k("Shift+O"), OpenFolder),
                MenuItem { label: "Recent Files".into(), shortcut: "\u{25B8}".into(), cmd: Some(MenuCmd::Recent), enabled: true, checked: false },
                sep(),
                act("Save", &k("S"), Save),
                act("Save As...", &k("Shift+S"), SaveAs),
                sep(),
                act("Print...", &k("P"), Print),
                sep(),
                act("Close Tab", &k("W"), CloseTab),
                sep(),
                act("Settings", &k(","), OpenSettings),
                sep(),
                act("Exit", &k("Q"), Quit),
            ],
            MenuKind::Edit => {
                let mut items = vec![
                    act("Undo", &k("Z"), Undo),
                    act("Redo", &if cfg!(target_os = "macos") { k("Shift+Z") } else { k("Y") }, Redo),
                    sep(),
                    act("Cut", &k("X"), Cut),
                    act("Copy", &k("C"), Copy),
                    act("Paste", &k("V"), Paste),
                    sep(),
                    act("Select All", &k("A"), SelectAll),
                    sep(),
                ];
                // Only while a language server runs for this file, and only what it can do.
                if let Some((document, selection)) = self.format_support(cx) {
                    let before = items.len();
                    if document {
                        items.push(act("Format Document", "Shift+Alt+F", FormatDocument));
                    }
                    if selection {
                        items.push(act("Format Selection", &k("Shift+Alt+F"), FormatSelection));
                    }
                    if items.len() > before {
                        items.push(sep());
                    }
                }
                items.extend([
                    act("Find...", &k("F"), Find),
                    act("Find and Replace...", &k("H"), FindReplace),
                    act("Find Next", "F3", FindNext),
                    act("Find Previous", "Shift+F3", FindPrevious),
                    sep(),
                    act("Find in Files...", &k("Shift+F"), FindInFiles),
                    act("Replace in Files...", &k("Shift+H"), ReplaceInFiles),
                ]);
                items
            }
            MenuKind::Git => {
                let g = |label: &str, cmd: GitCmd| MenuItem { label: label.to_string(), shortcut: String::new(), cmd: Some(MenuCmd::Git(cmd)), enabled: true, checked: false };
                vec![
                    g("Commit...", GitCmd::Commit),
                    sep(),
                    g("Stage All Changes", GitCmd::StageAll),
                    g("Unstage All Changes", GitCmd::UnstageAll),
                    sep(),
                    g("Pull", GitCmd::Pull),
                    g("Push", GitCmd::Push),
                    g("Fetch", GitCmd::Fetch),
                    sep(),
                    g("Switch Branch...", GitCmd::SwitchBranch),
                    g("New Branch...", GitCmd::NewBranch),
                    sep(),
                    g("Open Changes in Current File", GitCmd::DiffCurrent),
                    g("Refresh", GitCmd::Refresh),
                ]
            }
            MenuKind::Custom(i) => groups.into_iter().nth(i).map(|(_, list)| list.into_iter().map(action_item).collect()).unwrap_or_default(),
            MenuKind::Run => {
                let mut items: Vec<MenuItem> = loose.into_iter().map(action_item).collect();
                if dap {
                    if !items.is_empty() {
                        items.push(sep());
                    }
                    items.push(act("Start / Continue Debugging", "F5", DebugStart));
                    items.push(act("Stop Debugging", "Shift+F5", DebugStop));
                    items.push(act("Pause", "F6", DebugPause));
                    items.push(sep());
                    items.push(act("Step Over", "F10", DebugStepOver));
                    items.push(act("Step Into", "F11", DebugStepIn));
                    items.push(act("Step Out", "Shift+F11", DebugStepOut));
                    items.push(sep());
                    items.push(act("Toggle Breakpoint", "F9", ToggleBreakpoint));
                }
                if self.bsp_available(cx) {
                    if !items.is_empty() {
                        items.push(sep());
                    }
                    items.push(act("Compile All (Build Server)", "", CompileAll));
                }
                if items.is_empty() {
                    items.push(MenuItem { label: "Nothing to run for this file".into(), shortcut: String::new(), cmd: Some(MenuCmd::About), enabled: false, checked: false });
                }
                items
            }
            MenuKind::Help => vec![MenuItem { label: "About Falcon Editor".into(), shortcut: String::new(), cmd: Some(MenuCmd::About), enabled: true, checked: false }],
        };
        // Actions naming a built-in menu (`menu = "Edit"`) join its entries.
        if !extra.is_empty() {
            items.push(sep());
            items.extend(extra.into_iter().map(action_item));
        }
        items
    }

    /// The File / Edit / Run / Help titles; the open one shows its drop-down.
    pub(super) fn render_menu_titles(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let titles: Vec<String> = self.menu_layout(cx).into_iter().map(|(title, _)| title).collect();
        div().flex().flex_row().items_center().gap(px(2.)).children(titles.into_iter().enumerate().map(|(ix, title)| {
            let open = self.menu_open == Some(ix);
            let button = div()
                .id(("menu-title", ix))
                .h(px(28.))
                .px(px(11.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .text_size(px(12.5))
                .when(open, |d| d.bg(c(theme::BG_ACTIVE())).text_color(c(theme::TEXT())))
                .when(!open, |d| d.text_color(c(theme::TEXT_MUTED())).hover(|s| s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT()))))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.menu_open = if this.menu_open == Some(ix) { None } else { Some(ix) };
                    this.recent_open = false;
                    cx.notify();
                }))
                // With a menu open, moving to another title switches to it, like a desktop menu bar.
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && this.menu_open.is_some() && this.menu_open != Some(ix) {
                        this.menu_open = Some(ix);
                        cx.notify();
                    }
                }))
                .child(title);
            div()
                .relative()
                .child(button)
                .children(open.then(|| deferred(self.render_dropdown(ix, cx)).with_priority(10)))
        }))
    }

    fn render_dropdown(&self, menu: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let items = self.menu_items(menu, cx);
        let rows = items.into_iter().enumerate().map(|(i, item)| {
            let Some(cmd) = item.cmd else {
                return div().h(px(1.)).my(px(4.)).mx(px(8.)).bg(c(theme::BORDER())).into_any_element();
            };
            let enabled = item.enabled;
            let is_recent = matches!(cmd, MenuCmd::Recent);
            let cmd = std::cell::RefCell::new(Some(cmd));
            div()
                .id(("menu-row", i))
                .relative()
                .h(px(28.))
                .mx(px(4.))
                .px(px(8.))
                .rounded(px(5.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .text_size(px(12.5))
                .text_color(c(if enabled { theme::TEXT() } else { theme::TEXT_FAINT() }))
                .when(enabled, |d| d.hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer()))
                .child(div().w(px(14.)).flex_shrink_0().text_color(c(theme::TEXT_ACCENT())).child(if item.checked { "\u{2713}" } else { "" }))
                .child(div().flex_1().min_w_0().child(item.label))
                .child(div().text_size(px(11.5)).text_color(c(theme::TEXT_FAINT())).child(item.shortcut))
                // Hovering the Recent Files row opens its flyout; any other row closes it.
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && this.recent_open != is_recent {
                        this.recent_open = is_recent;
                        cx.notify();
                    }
                }))
                .when(enabled && !is_recent, |d| {
                    d.on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.menu_open = None;
                        if let Some(cmd) = cmd.borrow_mut().take() {
                            this.run_menu_command(cmd, window, cx);
                        }
                        cx.notify();
                    }))
                })
                .when(is_recent, |d| {
                    d.on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.recent_open = true;
                        cx.notify();
                    }))
                })
                .children((is_recent && self.recent_open).then(|| self.render_recent_flyout(cx)))
                .into_any_element()
        });
        div()
            .absolute()
            .top(px(30.))
            .left_0()
            .w(px(DROPDOWN_WIDTH))
            .py(px(4.))
            .rounded(px(8.))
            .bg(c(theme::BG_OVERLAY()))
            .border_1()
            .border_color(c(theme::BORDER_STRONG()))
            .shadow_lg()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(rows)
            .into_any_element()
    }

    /// The side menu beside File > Recent Files: the files opened most recently, newest first.
    fn render_recent_flyout(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let recent: Vec<PathBuf> = SettingsStore::get(cx).recent_files.iter().filter(|p| p.is_file()).cloned().collect();
        let rows: Vec<gpui::AnyElement> = if recent.is_empty() {
            vec![div().h(px(28.)).px(px(12.)).flex().items_center().text_size(px(12.5)).text_color(c(theme::TEXT_FAINT())).child("No recent files").into_any_element()]
        } else {
            let mut rows: Vec<gpui::AnyElement> = recent
                .into_iter()
                .enumerate()
                .map(|(i, path)| {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
                    let dir = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                    div()
                        .id(("recent-file", i))
                        .h(px(28.))
                        .mx(px(4.))
                        .px(px(8.))
                        .rounded(px(5.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .text_size(px(12.5))
                        .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.menu_open = None;
                            this.recent_open = false;
                            this.open_path(path.clone(), window, cx);
                            cx.notify();
                        }))
                        .child(div().flex_shrink_0().text_color(c(theme::TEXT())).child(name))
                        .child(div().flex_1().min_w_0().truncate().text_size(px(11.)).text_color(c(theme::TEXT_FAINT())).child(dir))
                        .into_any_element()
                })
                .collect();
            rows.push(div().h(px(1.)).my(px(4.)).mx(px(8.)).bg(c(theme::BORDER())).into_any_element());
            rows.push(
                div()
                    .id("recent-clear")
                    .h(px(28.))
                    .mx(px(4.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .text_size(px(12.5))
                    .text_color(c(theme::TEXT_MUTED()))
                    .hover(|s| s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT())).cursor_pointer())
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        SettingsStore::update(cx, |s| s.recent_files.clear());
                        this.recent_open = false;
                        cx.notify();
                    }))
                    .child("Clear Recent Files")
                    .into_any_element(),
            );
            rows
        };
        div()
            .absolute()
            .top(px(-5.))
            .left(px(DROPDOWN_WIDTH - 8.))
            .w(px(440.))
            .py(px(4.))
            .rounded(px(8.))
            .bg(c(theme::BG_OVERLAY()))
            .border_1()
            .border_color(c(theme::BORDER_STRONG()))
            .shadow_lg()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(rows)
            .into_any_element()
    }

    /// The vertical activity bar at the left edge: one button per panel (what the View menu used to list).
    /// Panels of features that do not exist (no language server, debug adapter...) have no button.
    pub(super) fn render_activity_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let key = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
        let open = |p: BottomPanel| self.output_visible && self.panel == p;
        type Make = fn() -> MenuCmd;
        let mut items: Vec<(&'static str, Icon, String, bool, Make)> = vec![
            ("act-explorer", Icon::Files, "Explorer".into(), self.sidebar_visible, || MenuCmd::ToggleExplorer),
            ("act-output", Icon::Terminal, format!("Output  ({key}+J)"), open(BottomPanel::Output), || MenuCmd::Act(Box::new(ToggleOutput))),
        ];
        if self.lsp_available_for_active(cx) {
            items.push(("act-problems", Icon::Alert, format!("Problems  ({key}+Shift+M)"), open(BottomPanel::Problems), || MenuCmd::Act(Box::new(ShowProblems))));
        }
        if self.dap_available_for_active(cx) {
            items.push(("act-debug", Icon::Bug, format!("Debug Panel  ({key}+Shift+D)"), open(BottomPanel::Debug), || MenuCmd::Act(Box::new(ShowDebug))));
        }
        if self.bsp_available(cx) {
            items.push(("act-build", Icon::Wrench, "Build".into(), open(BottomPanel::Build), || MenuCmd::Act(Box::new(ShowBuild))));
        }
        // A tab that is itself a preview (a picture...) needs no button for it.
        if self.psp_available(cx) && self.can_preview_active(cx) && self.active_preview_path(cx).is_none() {
            items.push(("act-preview", Icon::PanelRight, format!("Preview  ({key}+Shift+V)"), self.preview_visible, || MenuCmd::Act(Box::new(TogglePreview))));
        }
        if Features::agent(cx) {
            items.push(("act-agent", Icon::Sparkles, format!("Coding Agent  ({key}+Shift+A)"), self.agent_visible, || MenuCmd::Act(Box::new(ToggleAgent))));
        }
        let button = |id: &'static str, icon: Icon, label: String, active: bool, make: Make, cx: &mut Context<Self>| {
            div()
                .id(id)
                .relative()
                .w(px(36.))
                .h(px(36.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .when(active, |d| d.bg(c(theme::BG_ACTIVE())))
                .when(!active, |d| d.hover(|s| s.bg(c(theme::BG_HOVER()))))
                .cursor_pointer()
                .tooltip(tip(label))
                .child(icon_sized(icon, px(18.)).text_color(c(if active { theme::TEXT() } else { theme::TEXT_MUTED() })))
                .children(active.then(|| div().absolute().left(px(-4.)).top(px(8.)).w(px(2.)).h(px(20.)).rounded(px(1.)).bg(c(theme::TEXT_ACCENT()))))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.menu_open = None;
                    this.run_menu_command(make(), window, cx);
                    cx.notify();
                }))
        };
        let top = div().flex().flex_col().items_center().gap(px(4.)).children(items.into_iter().map(|(id, icon, label, active, make)| button(id, icon, label, active, make, cx)));
        let settings_open = matches!(self.tabs.get(self.active), Some(Tab::Settings(_)));
        let bottom = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .child(button("act-palette", Icon::Search, format!("Command Palette  ({key}+Shift+P)"), false, || MenuCmd::Act(Box::new(ToggleCommandPalette)), cx))
            .child(button("act-settings", Icon::Sliders, format!("Settings  ({key}+,)"), settings_open, || MenuCmd::Act(Box::new(OpenSettings)), cx));
        div()
            .w(px(46.))
            .h_full()
            .flex_shrink_0()
            .py(px(6.))
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .bg(c(theme::BG_CHROME()))
            .border_r_1()
            .border_color(c(theme::BORDER()))
            .child(top)
            .child(bottom)
    }

    fn run_menu_command(&mut self, cmd: MenuCmd, window: &mut Window, cx: &mut Context<Self>) {
        match cmd {
            MenuCmd::ToggleExplorer => {
                self.sidebar_visible = !self.sidebar_visible;
            }
            MenuCmd::Run(def) => self.run_action(def, window, cx),
            MenuCmd::About => self.about_open = true,
            MenuCmd::Recent => {}
            MenuCmd::Git(cmd) => self.run_git_cmd(cmd, window, cx),
            MenuCmd::Act(action) => {
                // Editing actions act on the focused editor, so hand the focus back before dispatching.
                self.focus_active(window, cx);
                window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
            }
        }
    }

    /// Transparent layer under the open menu: clicking anywhere else closes it.
    pub(super) fn render_menu_backdrop(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        self.menu_open?;
        Some(
            div()
                .absolute()
                .top(px(BAR_HEIGHT))
                .left_0()
                .right_0()
                .bottom_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.menu_open = None;
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| {
                    this.menu_open = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    pub(super) fn render_about(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.about_open {
            return None;
        }
        let line = |text: String, color: u32, size: f32| div().text_size(px(size)).text_color(c(color)).child(text);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(120.))
                .bg(gpui::rgba(0x00000066))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.about_open = false;
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(380.))
                        .p(px(22.))
                        .rounded(px(10.))
                        .bg(c(theme::BG_OVERLAY()))
                        .border_1()
                        .border_color(c(theme::BORDER_STRONG()))
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(8.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(crate::icons::icon_sized(Icon::Sparkles, px(30.)).text_color(c(theme::ACCENT())))
                        .child(line("Falcon Editor".into(), theme::TEXT(), 18.))
                        .child(line(format!("Version {}", env!("CARGO_PKG_VERSION")), theme::TEXT_MUTED(), 12.5))
                        .child(line("A code editor with language servers, a debugger,".into(), theme::TEXT_MUTED(), 12.5))
                        .child(line("a local coding agent and an MCP server.".into(), theme::TEXT_MUTED(), 12.5))
                        .child(line("Built with Rust and GPUI.".into(), theme::TEXT_FAINT(), 12.))
                        .child(div().h(px(6.)))
                        .child(line("Programmed by Gary Crean".into(), theme::TEXT(), 13.))
                        .child(line("Copyright © 2026 Thunderlight Software".into(), theme::TEXT_MUTED(), 12.))
                        .child(
                            div()
                                .id("about-close")
                                .mt(px(10.))
                                .h(px(30.))
                                .px(px(18.))
                                .rounded(px(6.))
                                .bg(c(theme::BG_RAISED()))
                                .flex()
                                .items_center()
                                .text_size(px(12.5))
                                .text_color(c(theme::TEXT()))
                                .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.about_open = false;
                                    cx.notify();
                                }))
                                .child("Close"),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(layout: &[(String, MenuKind)]) -> Vec<&str> {
        layout.iter().map(|(n, _)| n.as_str()).collect()
    }

    #[test]
    fn unknown_menus_are_created_just_before_help() {
        let layout = layout_menus(false, true, &["Tools".into(), "Build".into()]);
        assert_eq!(names(&layout), ["File", "Edit", "Run", "Tools", "Build", "Help"]);
        assert_eq!(layout[3].1, MenuKind::Custom(0));
        assert_eq!(layout[4].1, MenuKind::Custom(1));
    }

    #[test]
    fn existing_menus_are_reused() {
        // `Edit` and `help` exist; `Git` only does inside a repository.
        let layout = layout_menus(false, true, &["Edit".into(), "help".into(), "Git".into()]);
        assert_eq!(names(&layout), ["File", "Edit", "Run", "Git", "Help"]);
        assert_eq!(layout[3].1, MenuKind::Custom(2), "no repository: Git is a new menu");
        let layout = layout_menus(true, true, &["Git".into()]);
        assert_eq!(names(&layout), ["File", "Edit", "Git", "Run", "Help"]);
    }

    #[test]
    fn run_is_left_out_when_nothing_applies() {
        let layout = layout_menus(false, false, &["Tools".into()]);
        assert_eq!(names(&layout), ["File", "Edit", "Tools", "Help"]);
    }

    #[test]
    fn builtin_names_ignore_case_and_spaces() {
        assert_eq!(builtin_menu(" FILE ", false), Some(MenuKind::File));
        assert_eq!(builtin_menu("Tools", true), None);
        assert_eq!(builtin_menu("git", false), None);
    }
}
