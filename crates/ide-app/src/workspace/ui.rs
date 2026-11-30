//! Window chrome: activity rail, tabs, explorer, action bar, status bar and the welcome screen.
//! Entries for LSP, debugging, the agent and CLI-tool actions only appear while those features are
//! actually available (see `features.rs`).
use super::*;
use crate::features::Features;
use crate::icons::{icon, icon_sized, Icon};

const SIDEBAR_WIDTH: f32 = 252.;

use crate::widgets::{kbd, tip};

fn modifier() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    }
}

fn language_name(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "rs" => "Rust",
        "py" => "Python",
        "js" | "mjs" | "jsx" => "JavaScript",
        "ts" | "tsx" => "TypeScript",
        "go" => "Go",
        "c" | "h" => "C",
        "cpp" | "cc" | "hpp" => "C++",
        "java" => "Java",
        "md" => "Markdown",
        "json" => "JSON",
        "toml" => "TOML",
        "yaml" | "yml" => "YAML",
        "html" => "HTML",
        "css" => "CSS",
        "sh" => "Shell",
        _ => "Plain Text",
    }
}

/// Small coloured badge on a rail button.
enum Badge {
    Dot(u32),
}

impl Workspace {
    /// One entry of the top menu bar: icon, short name (except for the icon-only ones) and an optional badge.
    fn rail_button(&self, id: &'static str, glyph: Icon, label: String, active: bool, badge: Option<Badge>) -> gpui::Stateful<gpui::Div> {
        let name = label.split("  (").next().unwrap_or("").to_string();
        let icon_only = matches!(id, "rail-palette" | "rail-settings" | "rail-mcp");
        div()
            .id(id)
            .relative()
            .h(px(28.))
            .px(px(if icon_only { 7. } else { 10. }))
            .rounded(px(6.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(7.))
            .text_size(px(12.5))
            .when(active, |d| d.bg(c(theme::BG_ACTIVE())).text_color(c(theme::TEXT())))
            .when(!active, |d| d.text_color(c(theme::TEXT_MUTED())))
            .hover(move |s| if active { s.cursor_pointer() } else { s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT())).cursor_pointer() })
            .tooltip(tip(label))
            .child(icon_sized(glyph, px(16.)).text_color(c(if active { theme::TEXT() } else { theme::TEXT_MUTED() })))
            .when(!icon_only, |d| d.child(name))
            .children(badge.map(|b| match b {
                Badge::Dot(color) => div().w(px(7.)).h(px(7.)).rounded(px(4.)).bg(c(color)),
            }))
    }

    /// The top bar: the drop-down menus on the left, quick buttons on the right.
    pub(super) fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mcp = cx.try_global::<McpState>().filter(|s| s.is_active()).map(|s| {
            let mut parts = Vec::new();
            if let Some(a) = &s.tcp_addr {
                parts.push(format!("TCP {a}"));
            }
            if s.stdio == crate::mcp::StdioState::Active {
                parts.push("stdio".to_string());
            }
            format!("MCP server: {} ({} client{})", parts.join(" + "), s.clients, if s.clients == 1 { "" } else { "s" })
        });

        let mut right = div().flex().flex_row().items_center().gap(px(2.));
        if let Some(label) = mcp {
            // A status indicator only: the MCP server is configured on the command line.
            right = right.child(self.rail_button("rail-mcp", Icon::Plug, label, false, Some(Badge::Dot(theme::SUCCESS()))));
        }

        div()
            .w_full()
            .h(px(38.))
            .flex_shrink_0()
            .px(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .bg(c(theme::BG_CHROME()))
            .border_b_1()
            .border_color(c(theme::BORDER()))
            .child(self.render_menu_titles(cx))
            .child(right)
    }

    pub(super) fn render_tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.tabs.iter().enumerate().map(|(ix, tab)| {
            let id = tab.id();
            let (title, dirty, glyph, glyph_color) = match tab {
                Tab::Editor(e) => {
                    let e = e.read(cx);
                    let ext = e.buffer.path().and_then(|p| p.extension()).map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                    (e.title(), e.buffer.is_dirty(), Icon::FileText, theme::file_color(&ext))
                }
                Tab::Settings(_) => ("Settings".to_string(), false, Icon::Sliders, theme::TEXT_MUTED()),
                Tab::Preview(p) => {
                    let path = &p.read(cx).path;
                    let ext = path.extension().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                    (path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), false, Icon::PanelRight, theme::file_color(&ext))
                }
            };
            let themed = match tab {
                Tab::Editor(_) | Tab::Preview(_) => crate::icon_theme::IconStore::icon(cx, &title, false, false),
                Tab::Settings(_) => None,
            };
            let active = ix == self.active;
            let group = format!("tab-{ix}");
            div()
                .id(("tab", ix))
                .group(group.clone())
                .relative()
                .h_full()
                .max_w(px(220.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(7.))
                .pl(px(12.))
                .pr(px(6.))
                .text_size(px(12.5))
                .border_r_1()
                .border_color(c(theme::BORDER()))
                .when(active, |d| d.bg(c(theme::BG())).text_color(c(theme::TEXT())))
                .when(!active, |d| d.text_color(c(theme::TEXT_MUTED())))
                .hover(move |s| if active { s.cursor_pointer() } else { s.bg(c(theme::BG_SIDEBAR())).text_color(c(theme::TEXT())).cursor_pointer() })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.activate(ix, window, cx)))
                .on_mouse_down(MouseButton::Middle, cx.listener(move |this, _, window, cx| this.close_tab(id, window, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_tab_menu(id, e.position, cx);
                }))
                .when(active, |d| d.child(div().absolute().top_0().left_0().right_0().h(px(2.)).bg(c(theme::ACCENT()))))
                .child(match themed.clone() {
                    Some(image) => gpui::img(image).w(px(14.)).h(px(14.)).flex_shrink_0().object_fit(gpui::ObjectFit::Contain).into_any_element(),
                    None => icon_sized(glyph, px(14.)).text_color(c(glyph_color)).into_any_element(),
                })
                .child(div().min_w_0().truncate().child(title))
                .child(
                    div()
                        .id(("tab-close", ix))
                        .relative()
                        .w(px(20.))
                        .h(px(20.))
                        .flex_shrink_0()
                        .rounded(px(5.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(c(theme::BG_HOVER())))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(id, window, cx);
                        }))
                        // A modified file shows a dot that turns into a close button on hover.
                        .when(dirty, |d| {
                            d.child(
                                div()
                                    .w(px(8.))
                                    .h(px(8.))
                                    .rounded(px(4.))
                                    .bg(c(theme::DIRTY()))
                                    .group_hover(group.clone(), |s| s.opacity(0.)),
                            )
                        })
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(if active && !dirty { 0.65 } else { 0. })
                                .group_hover(group, |s| s.opacity(1.))
                                .child(icon_sized(Icon::Close, px(12.)).text_color(c(theme::TEXT_MUTED()))),
                        ),
                )
        });

        div()
            .h(px(38.))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .bg(c(theme::BG_CHROME()))
            .border_b_1()
            .border_color(c(theme::BORDER()))
            .child(
                div()
                    .id("tabs")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_row()
                    .overflow_x_scroll()
                    .track_scroll(&self.tabs_scroll)
                    // The mouse wheel scrolls the strip sideways when there are more tabs than fit.
                    .on_scroll_wheel(cx.listener(|this, e: &gpui::ScrollWheelEvent, _, cx| {
                        let delta = e.delta.pixel_delta(px(24.));
                        if delta.x == px(0.) && delta.y != px(0.) {
                            let max = this.tabs_scroll.max_offset().width;
                            let mut offset = this.tabs_scroll.offset();
                            offset.x = (offset.x + delta.y).clamp(-max, px(0.));
                            this.tabs_scroll.set_offset(offset);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .children(tabs),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .h_full()
                    .px(px(4.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .border_l_1()
                    .border_color(c(theme::BORDER()))
                    .child(Self::tab_scroll_button("tabs-back", Icon::ChevronLeft, "Scroll tabs back", -1., &self.tabs_scroll, cx))
                    .child(Self::tab_scroll_button("tabs-forward", Icon::ChevronRight, "Scroll tabs forward", 1., &self.tabs_scroll, cx)),
            )
    }

    /// An arrow that moves the tab strip sideways; dimmed when it cannot go further.
    fn tab_scroll_button(id: &'static str, glyph: Icon, label: &'static str, direction: f32, handle: &gpui::ScrollHandle, cx: &mut Context<Self>) -> impl IntoElement {
        let (offset, max) = (f32::from(handle.offset().x), f32::from(handle.max_offset().width));
        let can_go = if direction < 0. { offset < -0.5 } else { offset > -max + 0.5 };
        div()
            .id(id)
            .w(px(24.))
            .h(px(24.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .when(can_go, |d| d.cursor_pointer().hover(|s| s.bg(c(theme::BG_HOVER()))))
            .tooltip(tip(label))
            .child(icon_sized(glyph, px(14.)).text_color(c(theme::TEXT_MUTED())).opacity(if can_go { 1. } else { 0.35 }))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let max = this.tabs_scroll.max_offset().width;
                let mut offset = this.tabs_scroll.offset();
                offset.x = (offset.x - px(220.) * direction).clamp(-max, px(0.));
                this.tabs_scroll.set_offset(offset);
                cx.notify();
            }))
    }

    /// Buttons for the active file type's actions whose program is installed.
    pub(super) fn render_action_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let fta = self.current_type(cx)?;
        let available: Vec<(usize, ide_actions::ActionDef)> = fta
            .actions
            .iter()
            .enumerate()
            .filter(|(_, a)| Features::tool_available(cx, &a.command))
            .map(|(i, a)| (i, a.clone()))
            .collect();
        if available.is_empty() {
            return None;
        }
        let mut bar = div()
            .h(px(36.))
            .flex_shrink_0()
            .px(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(c(theme::BORDER()))
            .child(
                div()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .bg(c(theme::BG_SIDEBAR()))
                    .text_size(px(11.))
                    .text_color(c(theme::TEXT_MUTED()))
                    .child(fta.name.clone()),
            );
        let mut last_group: Option<String> = None;
        for (ix, action) in available {
            if action.menu != last_group {
                if let Some(group) = &action.menu {
                    bar = bar.child(div().pl(px(4.)).text_size(px(11.)).text_color(c(theme::TEXT_FAINT())).child(group.clone()));
                }
                last_group = action.menu.clone();
            }
            let def = action.clone();
            let hint = action.shortcut.as_deref().map(shortcut_label);
            bar = bar.child(
                div()
                    .id(("file-action", ix))
                    .h(px(26.))
                    .pl(px(8.))
                    .pr(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .bg(c(theme::BG_RAISED()))
                    .border_1()
                    .border_color(c(theme::BORDER()))
                    .hover(|s| s.bg(c(theme::BG_HOVER())).border_color(c(theme::BORDER_STRONG())).cursor_pointer())
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.run_action(def.clone(), window, cx)))
                    .child(icon_sized(Icon::Play, px(11.)).text_color(c(theme::SUCCESS())))
                    .child(action.label.clone())
                    .children(hint.map(|h| div().pl(px(4.)).text_size(px(10.5)).text_color(c(theme::TEXT_FAINT())).child(h))),
            );
        }
        Some(bar)
    }

    fn section_header(label: &'static str) -> gpui::Div {
        div().px(px(14.)).pt(px(12.)).pb(px(6.)).text_size(px(10.5)).text_color(c(theme::TEXT_FAINT())).child(label)
    }

    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active_path = self.active_editor().and_then(|e| e.read(cx).buffer.path().map(Path::to_path_buf));

        let git = self.git_decorations();
        let entries = self.tree_entries.iter().enumerate().map(|(ix, entry)| {
            let path = entry.path.clone();
            // Green: in the repository and up to date. Yellow: changed. None: not in the repository.
            let dot_color = git.indicator(&entry.path);
            let is_dir = entry.is_dir;
            let selected = !entry.is_dir && active_path.as_deref() == Some(entry.path.as_path());
            let ext = entry.path.extension().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
            div()
                .id(("tree-entry", ix))
                .h(px(24.))
                .mx(px(6.))
                .pl(px(4.))
                .pr(px(8.))
                .rounded(px(5.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .text_size(px(12.5))
                .when(selected, |d| d.bg(c(theme::BG_ACTIVE())).text_color(c(theme::TEXT())))
                .when(!selected, |d| d.text_color(c(theme::TEXT_MUTED())))
                .hover(move |s| if selected { s.cursor_pointer() } else { s.bg(c(theme::BG_HOVER())).text_color(c(theme::TEXT())).cursor_pointer() })
                .on_mouse_down(MouseButton::Right, {
                    let target = (entry.path.clone(), entry.is_dir);
                    cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_explorer_menu(Some(target.clone()), e.position, cx);
                    })
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if is_dir {
                        this.tree.toggle(&path);
                        this.refresh_tree();
                        cx.notify();
                    } else {
                        this.open_path(path.clone(), window, cx);
                    }
                }))
                .child(div().flex_shrink_0().w(px(8.)).flex().items_center().justify_center().children(dot_color.map(|col| div().w(px(6.)).h(px(6.)).rounded(px(3.)).bg(c(col)))))
                .child(div().flex_shrink_0().w(px(entry.depth as f32 * 14.)))
                .child(if entry.is_dir {
                    icon_sized(if entry.expanded { Icon::ChevronDown } else { Icon::ChevronRight }, px(12.)).text_color(c(theme::TEXT_FAINT()))
                } else {
                    icon_sized(Icon::ChevronRight, px(12.)).opacity(0.)
                })
                .child(match crate::icon_theme::IconStore::icon(cx, &entry.name, entry.is_dir, entry.expanded) {
                    Some(image) => gpui::img(image).w(px(14.)).h(px(14.)).flex_shrink_0().object_fit(gpui::ObjectFit::Contain).into_any_element(),
                    None if entry.is_dir => icon_sized(Icon::Folder, px(14.)).text_color(c(0x8fa3c4)).into_any_element(),
                    None => icon_sized(Icon::FileText, px(14.)).text_color(c(theme::file_color(&ext))).into_any_element(),
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(entry.name.clone()),
                )
        });

        let root_name = self.tree.root().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.tree.root().display().to_string());
        div()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(c(theme::BG_SIDEBAR()))
            .border_r_1()
            .border_color(c(theme::BORDER()))
            .child(
                div()
                    .h(px(38.))
                    .flex_shrink_0()
                    .pl(px(14.))
                    .pr(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(c(theme::BORDER()))
                    .child(div().text_size(px(10.5)).text_color(c(theme::TEXT_MUTED())).child("EXPLORER"))
            )
            .child(Self::section_header("FILES"))
            .child(
                div()
                    .px(px(14.))
                    .pb(px(4.))
                    .text_size(px(12.))
                    .text_color(c(theme::TEXT()))
                    .child(root_name),
            )
            .child(
                div()
                    .id("file-tree")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(px(8.))
                    .on_mouse_down(MouseButton::Right, cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                        this.open_explorer_menu(None, e.position, cx);
                    }))
                    .children(entries),
            )
    }

    pub(super) fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (message, is_error) = match &self.status {
            Some((msg, err)) => (msg.clone(), *err),
            None => ("Ready".into(), false),
        };
        let (mut errors, mut warnings) = ProblemsPanel::counts(self.lsp.read(cx));
        let (build_errors, build_warnings) = self.bsp.read(cx).counts();
        errors += build_errors;
        warnings += build_warnings;
        let (preview_errors, preview_warnings) = self.psp.read(cx).counts();
        errors += preview_errors;
        warnings += preview_warnings;
        let bsp_on = self.bsp_available(cx);
        let lsp = Features::lsp(cx);
        let running = self.output.read(cx).running_count();

        let (position, lang) = match self.active_editor() {
            Some(e) => {
                let ed = e.read(cx);
                let (line, col) = ed.buffer.char_to_line_col(ed.buffer.cursor());
                let sel = ed.buffer.selection().range();
                let selected = if sel.is_empty() { String::new() } else { format!("({} selected)  ", sel.len()) };
                let ext = ed.buffer.path().and_then(|p| p.extension()).map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                (Some(format!("{selected}Ln {}, Col {}", line + 1, col + 1)), Some(language_name(&ext)))
            }
            None => (None, None),
        };
        let editor = SettingsStore::get(cx).editor.clone();
        let item = |text: String| div().px(px(8.)).text_size(px(11.5)).text_color(c(theme::TEXT_MUTED())).child(text);

        div()
            .h(px(26.))
            .flex_shrink_0()
            .px(px(6.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .bg(c(theme::BG_CHROME()))
            .border_t_1()
            .border_color(c(theme::BORDER()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    // Problem counts only mean something when a language server is running.
                    .when(lsp || bsp_on, |d| {
                        d.child(
                            div()
                                .id("status-problems")
                                .h(px(20.))
                                .px(px(8.))
                                .rounded(px(5.))
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .text_size(px(11.5))
                                .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.show_panel(if this.lsp_available_for_active(cx) { BottomPanel::Problems } else { BottomPanel::Build }, cx)))
                                .child(
                                    div().flex().items_center().gap(px(4.))
                                        .child(icon_sized(Icon::Alert, px(12.)).text_color(c(if errors > 0 { theme::ERROR() } else { theme::TEXT_FAINT() })))
                                        .child(div().text_color(c(theme::TEXT_MUTED())).child(errors.to_string())),
                                )
                                .child(
                                    div().flex().items_center().gap(px(4.))
                                        .child(icon_sized(Icon::Alert, px(12.)).text_color(c(if warnings > 0 { theme::WARNING() } else { theme::TEXT_FAINT() })))
                                        .child(div().text_color(c(theme::TEXT_MUTED())).child(warnings.to_string())),
                                ),
                        )
                    })
                    .child(
                        div()
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(11.5))
                            .text_color(c(if is_error { theme::ERROR() } else { theme::TEXT_MUTED() }))
                            .when(is_error, |d| d.child(icon_sized(Icon::Alert, px(12.)).text_color(c(theme::ERROR()))))
                            .child(message),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .children(self.git_status_label().map(|label| {
                        div()
                            .id("status-git")
                            .px(px(8.))
                            .h_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.))
                            .text_size(px(11.5))
                            .text_color(c(theme::TEXT_MUTED()))
                            .hover(|s| s.text_color(c(theme::TEXT())).cursor_pointer())
                            .tooltip(tip("Switch branch"))
                            .on_click(cx.listener(|this, _: &ClickEvent, w, cx| this.run_git_cmd(GitCmd::SwitchBranch, w, cx)))
                            .child(icon_sized(Icon::GitBranch, px(13.)).text_color(c(theme::TEXT_MUTED())))
                            .child(label)
                    }))
                    .children((running > 0).then(|| item(format!("{running} running"))))
                    .children(position.map(&item))
                    .child(item(format!("{}: {}", if editor.insert_spaces { "Spaces" } else { "Tab" }, editor.tab_width)))
                    .children(lang.map(|l| item(l.to_string())))
                    .child(item("UTF-8".into())),
            )
    }

    /// Hover text from a language server, rendered as Markdown.
    pub(super) fn render_hover_content(text: &str, mono: SharedString) -> gpui::Div {
        crate::markdown::render(text, mono)
    }

    pub(super) fn render_welcome(cx: &App) -> impl IntoElement {
        let m = modifier();
        let row = |glyph: Icon, label: &'static str, keys: Vec<String>| {
            div()
                .h(px(36.))
                .px(px(12.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .rounded(px(8.))
                .hover(|s| s.bg(c(theme::BG_SIDEBAR())))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_size(px(13.))
                        .text_color(c(theme::TEXT()))
                        .child(icon(glyph).text_color(c(theme::TEXT_MUTED())))
                        .child(label),
                )
                .child(div().flex().gap(px(4.)).children(keys.into_iter().map(kbd)))
        };
        let _ = cx;
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(400.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .pb(px(18.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_size(px(22.)).text_color(c(theme::TEXT())).child("Falcon Editor"))
                            .child(div().text_size(px(13.)).text_color(c(theme::TEXT_MUTED())).child("Open something to get started")),
                    )
                    .child(row(Icon::Plus, "New file", vec![m.into(), "N".into()]))
                    .child(row(Icon::FileText, "Open file", vec![m.into(), "O".into()]))
                    .child(row(Icon::Folder, "Open folder", vec![m.into(), "Shift".into(), "O".into()]))
                    .child(row(Icon::Search, "Command palette", vec![m.into(), "Shift".into(), "P".into()]))
                    .child(row(Icon::Sliders, "Settings", vec![m.into(), ",".into()])),
            )
    }
}
