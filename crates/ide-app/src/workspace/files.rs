//! Right-click menus (tabs and explorer), the "new file / new folder" name prompt, closing several
//! tabs at once, and noticing files that changed on disk.
use std::time::SystemTime;

use super::*;
use crate::text_field::TextField;

const MENU_WIDTH: f32 = 200.;
const MENU_ITEM_HEIGHT: f32 = 28.;

#[derive(Clone)]
pub(super) enum MenuAction {
    /// Run a keyboard action in the editor, as if its shortcut had been pressed.
    Dispatch(std::rc::Rc<dyn gpui::Action>),
    CloseTab(EntityId),
    CloseOthers(EntityId),
    CloseAll,
    NewFile(PathBuf),
    NewFolder(PathBuf),
    OpenPath(PathBuf),
    OpenFileDialog,
    OpenFolderDialog,
    CopyPath(PathBuf),
    /// Delete a file or a folder with everything in it (after a confirmation); `true`: a folder.
    Delete(PathBuf, bool),
    /// Rename a file or folder of the explorer.
    Rename(PathBuf),
    Refresh,
    Git(GitFileCmd),
}

/// Source-control operations offered on an explorer entry.
#[derive(Clone)]
pub(super) enum GitFileCmd {
    Stage(PathBuf),
    Unstage(PathBuf),
    Discard(PathBuf),
    /// Open the diff of a file (`true`: the staged changes).
    Diff(PathBuf, bool),
}

/// A context menu at a window position; an empty label is a separator.
pub(super) struct ContextMenu {
    at: gpui::Point<gpui::Pixels>,
    items: Vec<(String, MenuAction)>,
}

/// The modal asking for the name of a new file or folder.
pub(super) struct NamePrompt {
    field: Entity<TextField>,
    dir: PathBuf,
    folder: bool,
    error: Option<String>,
    /// Set when the prompt asks for the new name of a symbol (file, line, UTF-16 column).
    rename: Option<(PathBuf, u32, u32)>,
    /// The prompt asks for the name of a new git branch.
    branch: bool,
    /// The prompt asks for a commit message.
    commit: bool,
    /// Set when the prompt asks for the new name of this explorer entry.
    rename_path: Option<PathBuf>,
}

impl NamePrompt {
    pub(super) fn branch(field: Entity<TextField>) -> Self {
        Self { field, dir: PathBuf::new(), folder: false, error: None, rename: None, branch: true, commit: false, rename_path: None }
    }

    pub(super) fn commit(field: Entity<TextField>) -> Self {
        Self { field, dir: PathBuf::new(), folder: false, error: None, rename: None, branch: false, commit: true, rename_path: None }
    }
}

const SEPARATOR: &str = "";

impl Workspace {
    // ---- menus ----

    pub(super) fn open_tab_menu(&mut self, id: EntityId, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let mut items = vec![("Close".to_string(), MenuAction::CloseTab(id))];
        if self.tabs.len() > 1 {
            items.push(("Close Other Tabs".to_string(), MenuAction::CloseOthers(id)));
        }
        items.push(("Close All Tabs".to_string(), MenuAction::CloseAll));
        let path = self.tabs.iter().find(|t| t.id() == id).and_then(|t| match t {
            Tab::Editor(e) => e.read(cx).buffer.path().map(Path::to_path_buf),
            Tab::Preview(p) => Some(p.read(cx).path.clone()),
            Tab::Settings(_) => None,
        });
        if let Some(p) = path {
            items.push((SEPARATOR.to_string(), MenuAction::Refresh));
            items.push(("Copy Path".to_string(), MenuAction::CopyPath(p)));
        }
        self.context_menu = Some(ContextMenu { at, items });
        cx.notify();
    }

    /// Menu for the explorer. `target` is the entry that was clicked (`None` for empty space).
    pub(super) fn open_explorer_menu(&mut self, target: Option<(PathBuf, bool)>, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let root = self.tree.root().to_path_buf();
        let dir = match &target {
            Some((p, true)) => p.clone(),
            Some((p, false)) => p.parent().map(Path::to_path_buf).unwrap_or_else(|| root.clone()),
            None => root,
        };
        let mut items = Vec::new();
        if let Some((p, false)) = &target {
            items.push(("Open".to_string(), MenuAction::OpenPath(p.clone())));
            items.push((SEPARATOR.to_string(), MenuAction::Refresh));
        }
        items.push(("New File...".to_string(), MenuAction::NewFile(dir.clone())));
        items.push(("New Folder...".to_string(), MenuAction::NewFolder(dir)));
        items.push((SEPARATOR.to_string(), MenuAction::Refresh));
        items.push(("Open File...".to_string(), MenuAction::OpenFileDialog));
        items.push(("Open Folder...".to_string(), MenuAction::OpenFolderDialog));
        if let Some((p, is_dir)) = &target {
            let git_items = self.git_menu_items(p, *is_dir);
            if !git_items.is_empty() {
                items.push((SEPARATOR.to_string(), MenuAction::Refresh));
                items.extend(git_items);
                items.push((SEPARATOR.to_string(), MenuAction::Refresh));
            }
        }
        if let Some((p, is_dir)) = target {
            items.push(("Copy Path".to_string(), MenuAction::CopyPath(p.clone())));
            items.push((SEPARATOR.to_string(), MenuAction::Refresh));
            items.push(("Rename...".to_string(), MenuAction::Rename(p.clone())));
            items.push((if is_dir { "Delete Folder..." } else { "Delete..." }.to_string(), MenuAction::Delete(p, is_dir)));
        }
        items.push((SEPARATOR.to_string(), MenuAction::Refresh));
        items.push(("Refresh".to_string(), MenuAction::Refresh));
        self.context_menu = Some(ContextMenu { at, items });
        cx.notify();
    }

    /// Source-control entries for a file or folder of the explorer (empty outside a repository or
    /// when there is nothing to do).
    fn git_menu_items(&self, path: &Path, is_dir: bool) -> Vec<(String, MenuAction)> {
        use ide_git::Change;
        let g = |label: &str, cmd: GitFileCmd| (label.to_string(), MenuAction::Git(cmd));
        let mut items = Vec::new();
        if is_dir {
            let under = self.git_entries_under(path);
            if under.iter().any(|e| e.is_unstaged() || e.conflicted()) {
                items.push(g("Stage Changes in Folder", GitFileCmd::Stage(path.to_path_buf())));
            }
            if under.iter().any(|e| e.is_staged()) {
                items.push(g("Unstage Changes in Folder", GitFileCmd::Unstage(path.to_path_buf())));
            }
            return items;
        }
        let Some(entry) = self.git_entry_for(path) else { return items };
        let untracked = entry.worktree == Change::Untracked;
        if entry.is_unstaged() || entry.conflicted() {
            items.push(g("Stage Changes", GitFileCmd::Stage(path.to_path_buf())));
        }
        if entry.is_staged() {
            items.push(g("Unstage Changes", GitFileCmd::Unstage(path.to_path_buf())));
        }
        if !untracked {
            if entry.worktree != Change::None {
                items.push(g("Open Changes", GitFileCmd::Diff(path.to_path_buf(), false)));
            }
            if entry.is_staged() {
                items.push(g("Open Staged Changes", GitFileCmd::Diff(path.to_path_buf(), true)));
            }
        }
        if entry.worktree != Change::None {
            items.push(g(if untracked { "Delete Untracked File..." } else { "Discard Changes..." }, GitFileCmd::Discard(path.to_path_buf())));
        }
        items
    }

    /// Right-click menu of the code window.
    pub(super) fn open_editor_menu(&mut self, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        use crate::actions::*;
        let d = |label: &str, action: std::rc::Rc<dyn gpui::Action>| (label.to_string(), MenuAction::Dispatch(action));
        let mut items = Vec::new();
        if self.lsp_running_for_active(cx) {
            items.push(d("Go to Definition", std::rc::Rc::new(GotoDefinition)));
            items.push(d("Go to Declaration", std::rc::Rc::new(GotoDeclaration)));
            items.push(d("Go to Type Definition", std::rc::Rc::new(GotoTypeDefinition)));
            items.push(d("Go to Implementations", std::rc::Rc::new(GotoImplementation)));
            items.push(d("Find All References", std::rc::Rc::new(FindReferences)));
            items.push((SEPARATOR.to_string(), MenuAction::Refresh));
            items.push(d("Rename Symbol...", std::rc::Rc::new(RenameSymbol)));
            items.push((SEPARATOR.to_string(), MenuAction::Refresh));
        }
        if let Some((document, selection)) = self.format_support(cx) {
            let selected = self.active_editor().is_some_and(|e| e.read(cx).selection_lsp_range().is_some());
            if document {
                items.push(d("Format Document", std::rc::Rc::new(FormatDocument)));
            }
            if selection && selected {
                items.push(d("Format Selection", std::rc::Rc::new(FormatSelection)));
            }
            if document || (selection && selected) {
                items.push((SEPARATOR.to_string(), MenuAction::Refresh));
            }
        }
        if self.active_editor().is_some_and(|e| e.read(cx).has_folds()) {
            items.push(d("Fold", std::rc::Rc::new(Fold)));
            items.push(d("Unfold", std::rc::Rc::new(Unfold)));
            items.push(d("Fold All", std::rc::Rc::new(FoldAll)));
            items.push(d("Unfold All", std::rc::Rc::new(UnfoldAll)));
            items.push((SEPARATOR.to_string(), MenuAction::Refresh));
        }
        items.push(d("Cut", std::rc::Rc::new(Cut)));
        items.push(d("Copy", std::rc::Rc::new(Copy)));
        items.push(d("Paste", std::rc::Rc::new(Paste)));
        items.push(d("Select All", std::rc::Rc::new(SelectAll)));
        self.context_menu = Some(ContextMenu { at, items });
        cx.notify();
    }

    pub(super) fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn run_menu_action(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            MenuAction::Dispatch(action) => {
                self.focus_active(window, cx);
                window.defer(cx, move |window, cx| window.dispatch_action(action.boxed_clone(), cx));
            }
            MenuAction::CloseTab(id) => self.close_tab(id, window, cx),
            MenuAction::CloseOthers(keep) => {
                let ids = self.tabs.iter().map(Tab::id).filter(|id| *id != keep).collect();
                self.close_tabs(ids, window, cx);
            }
            MenuAction::CloseAll => {
                let ids = self.tabs.iter().map(Tab::id).collect();
                self.close_tabs(ids, window, cx);
            }
            MenuAction::NewFile(dir) => self.begin_name_prompt(dir, false, window, cx),
            MenuAction::NewFolder(dir) => self.begin_name_prompt(dir, true, window, cx),
            MenuAction::OpenPath(p) => self.open_path(p, window, cx),
            MenuAction::OpenFileDialog => self.open_file_dialog(window, cx),
            MenuAction::OpenFolderDialog => self.open_folder_dialog(window, cx),
            MenuAction::CopyPath(p) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(p.display().to_string()));
                self.set_status("Path copied to the clipboard", false, cx);
            }
            MenuAction::Delete(path, is_dir) => self.delete_path(path, is_dir, window, cx),
            MenuAction::Rename(path) => self.begin_rename_path(path, window, cx),
            MenuAction::Git(cmd) => match cmd {
                GitFileCmd::Stage(p) => self.git_stage(p, cx),
                GitFileCmd::Unstage(p) => self.git_unstage(p, cx),
                GitFileCmd::Discard(p) => self.git_discard_path(p, window, cx),
                GitFileCmd::Diff(p, staged) => self.git_open_diff(p, staged, window, cx),
            },
            MenuAction::Refresh => {
                self.refresh_tree();
                cx.notify();
            }
        }
    }

    /// Delete a file or folder of the explorer after asking. Tabs of the deleted files are closed without
    /// asking to save them (the files are gone).
    fn delete_path(&mut self, path: PathBuf, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        if path == self.tree.root() || !path.starts_with(self.tree.root()) {
            self.set_status("The workspace folder itself cannot be deleted here", true, cx);
            return;
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
        let (title, detail) = if is_dir {
            (format!("Delete the folder {name}?"), "The folder and everything in it will be deleted. This cannot be undone.")
        } else {
            (format!("Delete {name}?"), "The file will be deleted. This cannot be undone.")
        };
        let rx = window.prompt(PromptLevel::Warning, &title, Some(detail), &["Delete", "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if !matches!(rx.await, Ok(0)) {
                return;
            }
            let Ok(task) = this.update_in(cx, |this, window, cx| {
                let open: Vec<EntityId> = this
                    .tabs
                    .iter()
                    .filter_map(|t| match t {
                        Tab::Editor(e) if e.read(cx).buffer.path().is_some_and(|p| p.starts_with(&path)) => Some(t.id()),
                        _ => None,
                    })
                    .collect();
                for id in open {
                    this.remove_tab(id, window, cx);
                }
                let target = path.clone();
                runtime::spawn(cx, async move {
                    if is_dir {
                        tokio::fs::remove_dir_all(&target).await
                    } else {
                        tokio::fs::remove_file(&target).await
                    }
                })
            }) else {
                return;
            };
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string()));
            this.update(cx, |this, cx| {
                this.refresh_tree();
                this.refresh_git(cx);
                match result {
                    Ok(()) => this.set_status(format!("Deleted {name}"), false, cx),
                    Err(e) => this.set_status(format!("Could not delete {name}: {e}"), true, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Close `ids` in order, asking about unsaved changes; stops at the first "Cancel".
    fn close_tabs(&mut self, ids: Vec<EntityId>, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            for id in ids {
                let Ok(pending) = this.update_in(cx, |this, window, cx| {
                    let dirty = this.tabs.iter().find_map(|t| match t {
                        Tab::Editor(e) if e.entity_id() == id && e.read(cx).buffer.is_dirty() => Some(e.clone()),
                        _ => None,
                    });
                    match dirty {
                        None => {
                            this.remove_tab(id, window, cx);
                            None
                        }
                        Some(editor) => {
                            if let Some(ix) = this.tabs.iter().position(|t| t.id() == id) {
                                this.activate(ix, window, cx);
                            }
                            Some(this.confirm_unsaved(editor, window, cx))
                        }
                    }
                }) else {
                    return;
                };
                if let Some(confirm) = pending {
                    if !confirm.await {
                        return;
                    }
                    if this.update_in(cx, |this, window, cx| this.remove_tab(id, window, cx)).is_err() {
                        return;
                    }
                }
            }
        })
        .detach();
    }

    // ---- new file / new folder ----

    fn begin_name_prompt(&mut self, dir: PathBuf, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = if folder { "folder name" } else { "file name, e.g. main.rs" };
        let field = cx.new(|cx| TextField::new("", placeholder, cx));
        window.focus(&field.read(cx).focus_handle(cx));
        self.name_prompt = Some(NamePrompt { field, dir, folder, error: None, rename: None, branch: false, commit: false, rename_path: None });
        cx.notify();
    }

    /// Ask for the new name of a file or folder of the explorer.
    fn begin_rename_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if path == self.tree.root() || !path.starts_with(self.tree.root()) {
            self.set_status("The workspace folder itself cannot be renamed here", true, cx);
            return;
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let folder = path.is_dir();
        let field = cx.new(|cx| TextField::new(&name, "new name", cx));
        window.focus(&field.read(cx).focus_handle(cx));
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        self.name_prompt = Some(NamePrompt { field, dir, folder, error: None, rename: None, branch: false, commit: false, rename_path: Some(path) });
        cx.notify();
    }

    /// Rename `from` to `name` in its folder, then repoint open tabs (also those inside a renamed folder).
    /// Returns an error message to show in the prompt.
    fn rename_path(&mut self, from: &Path, name: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let bad_name = name.is_empty()
            || name == "."
            || name == ".."
            || name.ends_with(['.', ' '])
            || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']);
        if bad_name {
            return Err("Enter a name without slashes or other special characters".to_string());
        }
        let Some(parent) = from.parent() else { return Err("This entry cannot be renamed".to_string()) };
        let to = parent.join(name);
        if to == from {
            return Ok(());
        }
        // A case-only change (a.txt -> A.txt) "exists" on case-insensitive file systems; that is fine.
        if to.exists() && !to.to_string_lossy().eq_ignore_ascii_case(&from.to_string_lossy()) {
            return Err(format!("{name} already exists"));
        }
        std::fs::rename(from, &to).map_err(|e| format!("Could not rename: {e}"))?;
        let editors: Vec<Entity<EditorView>> = self
            .editors()
            .into_iter()
            .filter(|e| e.read(cx).buffer.path().is_some_and(|p| p.starts_with(from)))
            .collect();
        for editor in editors {
            let id = editor.entity_id();
            let Some(old) = editor.read(cx).buffer.path().map(Path::to_path_buf) else { continue };
            let Ok(rest) = old.strip_prefix(from) else { continue };
            let new = if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) };
            if let Some(path) = self.lsp_paths.remove(&id) {
                self.lsp.update(cx, |h, cx| h.close_document(&path, cx));
                self.bsp.update(cx, |h, _| h.close_document(&path));
                self.psp.update(cx, |h, cx| h.close_document(&path, cx));
            }
            self.disk_stamps.remove(&old);
            editor.update(cx, |ed, cx| {
                ed.buffer.set_path(new);
                cx.emit(EditorChanged);
                cx.notify();
            });
            self.lsp_open(&editor, cx);
        }
        self.tree.expand(parent);
        self.refresh_tree();
        self.refresh_git(cx);
        self.decorate_editors(cx);
        self.save_session(cx);
        self.set_status(format!("Renamed to {name}"), false, cx);
        self.focus_active(window, cx);
        Ok(())
    }

    /// F2: ask for the new name of the symbol under the caret.
    pub(super) fn rename_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.require_lsp(cx) {
            return;
        }
        let Some(editor) = self.active_editor() else { return };
        let (path, word, line, col) = {
            let ed = editor.read(cx);
            let (line, col) = ed.lsp_position();
            (ed.buffer.path().map(Path::to_path_buf), ed.word_under_caret(), line, col)
        };
        let Some(path) = path else {
            return self.set_status("Save the file to use language features", true, cx);
        };
        if word.is_empty() {
            return self.set_status("Put the cursor on a symbol to rename it", false, cx);
        }
        let field = cx.new(|cx| TextField::new(&word, "new name", cx));
        field.update(cx, |f, _| f.select_everything());
        window.focus(&field.read(cx).focus_handle(cx));
        self.name_prompt = Some(NamePrompt { field, dir: PathBuf::new(), folder: false, error: None, rename: Some((path, line, col)), branch: false, commit: false, rename_path: None });
        cx.notify();
    }

    /// Format the active file (or, with `selection`, the selected text) with its language server.
    pub(super) fn format_active(&mut self, selection: bool, cx: &mut Context<Self>) {
        if !self.require_lsp(cx) {
            return;
        }
        let Some(editor) = self.active_editor() else { return };
        let (path, range, version) = {
            let ed = editor.read(cx);
            (ed.buffer.path().map(Path::to_path_buf), ed.selection_lsp_range(), ed.buffer.version())
        };
        let Some(path) = path else {
            return self.set_status("Save the file to use language features", true, cx);
        };
        if selection && range.is_none() {
            return self.set_status("Select the text to format first", false, cx);
        }
        self.flush_lsp(&editor, cx);
        let what = if selection { "selection" } else { "document" };
        let Some(task) = self.lsp.read(cx).format(&path, if selection { range } else { None }, cx) else {
            return self.set_status("No running language server for this file", true, cx);
        };
        self.set_status(format!("Formatting {what}..."), false, cx);
        cx.spawn(async move |this, cx| {
            let result = Self::flat(task.await);
            this.update(cx, |this, cx| match result {
                Err(e) => this.set_status(format!("Format failed: {e}"), true, cx),
                Ok(edits) if edits.is_empty() => this.set_status(format!("The {what} is already formatted"), false, cx),
                Ok(edits) => {
                    // The edits describe the text as it was when they were asked for.
                    if editor.read(cx).buffer.version() != version {
                        return this.set_status("The file changed while it was being formatted; run Format again", true, cx);
                    }
                    editor.update(cx, |ed, cx| ed.apply_format_edits(&edits, cx));
                    this.set_status(format!("Formatted the {what}"), false, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn run_rename(&mut self, target: (PathBuf, u32, u32), new_name: String, window: &mut Window, cx: &mut Context<Self>) {
        let (path, line, col) = target;
        if let Some(editor) = self.active_editor() {
            self.flush_lsp(&editor, cx);
        }
        let Some(task) = self.lsp.read(cx).rename(&path, line, col, new_name.clone(), cx) else {
            return self.set_status("No running language server for this file", true, cx);
        };
        self.set_status(format!("Renaming to {new_name}..."), false, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = Self::flat(task.await);
            this.update(cx, |this, cx| match result {
                Ok(files) if files.is_empty() => this.set_status("The language server made no changes", false, cx),
                Ok(files) => this.apply_file_edits(files, cx),
                Err(e) => this.set_status(format!("Rename failed: {e}"), true, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Apply a server's edits: open files change in their editors (undoable, left unsaved), other
    /// files are rewritten on disk.
    fn apply_file_edits(&mut self, files: Vec<ide_lsp::FileEdits>, cx: &mut Context<Self>) {
        let places: usize = files.iter().map(|f| f.edits.len()).sum();
        let count = files.len();
        let mut problems = Vec::new();
        for f in files {
            if let Some(Tab::Editor(e)) = self.find_open(&f.path, cx).and_then(|ix| self.tabs.get(ix)) {
                e.clone().update(cx, |ed, cx| ed.apply_lsp_edits(&f.edits, cx));
                continue;
            }
            let outcome = std::fs::read_to_string(&f.path)
                .and_then(|text| std::fs::write(&f.path, ide_lsp::apply_edits(&text, &f.edits)));
            if let Err(e) = outcome {
                problems.push(format!("{}: {e}", f.path.display()));
            }
        }
        self.refresh_tree();
        if problems.is_empty() {
            self.set_status(format!("Renamed {places} occurrence{} in {count} file{}", if places == 1 { "" } else { "s" }, if count == 1 { "" } else { "s" }), false, cx);
        } else {
            self.set_status(format!("Rename incomplete: {}", problems.join("; ")), true, cx);
        }
    }

    fn cancel_name_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.name_prompt.take().is_some() {
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    fn confirm_name_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.name_prompt.as_mut() else { return };
        let name = prompt.field.read(cx).text().trim().to_string();
        if prompt.commit {
            if name.is_empty() {
                prompt.error = Some("Enter a commit message".to_string());
                cx.notify();
                return;
            }
            self.name_prompt = None;
            self.focus_active(window, cx);
            self.git_commit(name, cx);
            return;
        }
        if prompt.branch {
            if name.is_empty() || name.contains(char::is_whitespace) {
                prompt.error = Some("Enter a branch name without spaces".to_string());
                cx.notify();
                return;
            }
            self.name_prompt = None;
            self.focus_active(window, cx);
            self.create_branch(name, cx);
            return;
        }
        if let Some(from) = prompt.rename_path.clone() {
            match self.rename_path(&from, &name, window, cx) {
                Ok(()) => self.name_prompt = None,
                Err(e) => {
                    if let Some(prompt) = self.name_prompt.as_mut() {
                        prompt.error = Some(e);
                    }
                    cx.notify();
                }
            }
            return;
        }
        if let Some(target) = prompt.rename.clone() {
            if name.is_empty() || name.contains(char::is_whitespace) {
                prompt.error = Some("Enter a name without spaces".to_string());
                cx.notify();
                return;
            }
            self.name_prompt = None;
            self.focus_active(window, cx);
            self.run_rename(target, name, window, cx);
            return;
        }
        let bad_name = name.is_empty()
            || name == "."
            || name == ".."
            || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']);
        let target = prompt.dir.join(&name);
        let result = if bad_name {
            Err("Enter a name without slashes or other special characters".to_string())
        } else if target.exists() {
            Err(format!("{name} already exists"))
        } else if prompt.folder {
            std::fs::create_dir(&target).map_err(|e| format!("Could not create the folder: {e}"))
        } else {
            std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map(|_| ()).map_err(|e| format!("Could not create the file: {e}"))
        };
        match result {
            Err(e) => {
                prompt.error = Some(e);
                cx.notify();
            }
            Ok(()) => {
                let (dir, folder) = (prompt.dir.clone(), prompt.folder);
                self.name_prompt = None;
                self.tree.expand(&dir);
                self.refresh_tree();
                if folder {
                    self.tree.expand(&target);
                    self.refresh_tree();
                    self.set_status(format!("Created folder {}", target.display()), false, cx);
                    self.focus_active(window, cx);
                } else {
                    self.open_path(target, window, cx);
                }
                cx.notify();
            }
        }
    }

    // ---- overlays ----

    pub(super) fn render_context_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.context_menu.as_ref()?;
        let viewport = window.viewport_size();
        let height = menu.items.iter().map(|(l, _)| if l.is_empty() { 9. } else { MENU_ITEM_HEIGHT }).sum::<f32>() + 8.;
        let left = menu.at.x.min(viewport.width - px(MENU_WIDTH + 8.)).max(px(4.));
        let top = menu.at.y.min(viewport.height - px(height + 8.)).max(px(4.));
        let items = menu.items.iter().enumerate().map(|(i, (label, action))| {
            if label.is_empty() {
                return div().h(px(1.)).my(px(4.)).mx(px(6.)).bg(c(theme::BORDER())).into_any_element();
            }
            let action = action.clone();
            div()
                .id(("menu-item", i))
                .h(px(MENU_ITEM_HEIGHT))
                .mx(px(4.))
                .px(px(10.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .text_size(px(12.5))
                .text_color(c(theme::TEXT()))
                .hover(|s| s.bg(c(theme::BG_HOVER())).cursor_pointer())
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.context_menu = None;
                    this.run_menu_action(action.clone(), window, cx);
                    cx.notify();
                }))
                .child(label.clone())
                .into_any_element()
        });
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_context_menu(cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.close_context_menu(cx)))
                .child(
                    div()
                        .absolute()
                        .left(left)
                        .top(top)
                        .w(px(MENU_WIDTH))
                        .py(px(4.))
                        .rounded(px(8.))
                        .bg(c(theme::BG_OVERLAY()))
                        .border_1()
                        .border_color(c(theme::BORDER_STRONG()))
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .children(items),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_name_prompt(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let prompt = self.name_prompt.as_ref()?;
        let dir_name = prompt.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| prompt.dir.display().to_string());
        let title = if prompt.commit {
            "Commit changes".to_string()
        } else if prompt.branch {
            "New branch".to_string()
        } else if let Some(p) = &prompt.rename_path {
            format!("Rename {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
        } else if prompt.rename.is_some() {
            "Rename symbol".to_string()
        } else if prompt.folder {
            format!("New folder in {dir_name}")
        } else {
            format!("New file in {dir_name}")
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(110.))
                .bg(gpui::rgba(0x00000066))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.cancel_name_prompt(window, cx)))
                .child(
                    div()
                        .w(px(400.))
                        .p(px(14.))
                        .rounded(px(10.))
                        .bg(c(theme::BG_OVERLAY()))
                        .border_1()
                        .border_color(c(theme::BORDER_STRONG()))
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| match e.keystroke.key.as_str() {
                            "enter" => {
                                this.confirm_name_prompt(window, cx);
                                cx.stop_propagation();
                            }
                            "escape" => {
                                this.cancel_name_prompt(window, cx);
                                cx.stop_propagation();
                            }
                            _ => {}
                        }))
                        .child(div().text_size(px(13.)).text_color(c(theme::TEXT())).child(title))
                        .child(prompt.field.clone())
                        .children(prompt.error.clone().map(|e| div().text_size(px(12.)).text_color(c(theme::ERROR())).child(e)))
                        .child(div().text_size(px(11.)).text_color(c(theme::TEXT_FAINT())).child(if prompt.rename.is_some() || prompt.rename_path.is_some() { "Enter to rename, Esc to cancel" } else if prompt.commit { "Enter to commit, Esc to cancel" } else if prompt.branch { "Enter to create and switch to it, Esc to cancel" } else { "Enter to create, Esc to cancel" })),
                )
                .into_any_element(),
        )
    }

    // ---- files changed on disk ----

    /// Poll open files (and the explorer) once a second so outside changes show up by themselves.
    pub(super) fn start_disk_watch(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut tick = 0u32;
            loop {
                cx.background_executor().timer(Duration::from_millis(1000)).await;
                tick = tick.wrapping_add(1);
                let check_tree = tick % 2 == 0;
                // What is on disk (file stamps, the explorer's folders) is read on the background executor.
                let Ok((paths, tree)) = this.update(cx, |this, cx| {
                    let paths: Vec<PathBuf> = this.editors().iter().filter_map(|e| e.read(cx).buffer.path().map(Path::to_path_buf)).collect();
                    (paths, (check_tree && this.sidebar_visible).then(|| this.tree.clone()))
                }) else {
                    break;
                };
                let scan = cx
                    .background_executor()
                    .spawn(async move {
                        let stamps: Vec<(PathBuf, Option<(SystemTime, u64)>)> = paths
                            .into_iter()
                            .map(|p| {
                                let stamp = std::fs::metadata(&p).ok().map(|m| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()));
                                (p, stamp)
                            })
                            .collect();
                        (stamps, tree.map(|t| t.visible_entries()))
                    })
                    .await;
                if this
                    .update(cx, |this, cx| {
                        this.apply_disk_scan(scan.0, scan.1, cx);
                        if check_tree && this.git_poll_due() {
                            this.refresh_git(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Act on what the background scan found: reload open files that changed on disk, refresh the explorer.
    fn apply_disk_scan(&mut self, stamps: Vec<(PathBuf, Option<(SystemTime, u64)>)>, entries: Option<Vec<TreeEntry>>, cx: &mut Context<Self>) {
        for (path, stamp) in stamps {
            let Some(stamp) = stamp else { continue };
            match self.disk_stamps.insert(path.clone(), stamp) {
                None => continue, // first sighting: the buffer was just loaded from this file
                Some(old) if old == stamp => continue,
                Some(_) => {}
            }
            let Some(editor) = self.editors().into_iter().find(|e| e.read(cx).buffer.path() == Some(path.as_path())) else { continue };
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let Ok(text) = String::from_utf8(bytes) else { continue };
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string();
            let (same, dirty, name) = {
                let ed = editor.read(cx);
                (ed.buffer.to_disk_string() == text, ed.buffer.is_dirty(), ed.title())
            };
            if same {
                continue; // our own save
            }
            if dirty {
                self.set_status(format!("{name} changed on disk; your unsaved edits were kept"), true, cx);
            } else {
                editor.update(cx, |ed, cx| ed.reload_text(&text, cx));
                self.set_status(format!("Reloaded {name}: it changed on disk"), false, cx);
            }
        }
        let open: HashSet<PathBuf> = self.editors().iter().filter_map(|e| e.read(cx).buffer.path().map(Path::to_path_buf)).collect();
        self.disk_stamps.retain(|p, _| open.contains(p));
        if let Some(entries) = entries {
            if entries != self.tree_entries {
                self.tree_entries = entries;
                cx.notify();
            }
        }
    }
}
