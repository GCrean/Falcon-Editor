//! Git integration for a folder that is a repository: change marks in the explorer and the editor
//! gutter, per-file stage / unstage / discard / diff from the explorer's right-click menu, commit,
//! pull, push, fetch, branch switching and diffs. Everything runs the `git` command line on the background executor.
use std::sync::Arc;

use ide_git::{Change, Repo, Status, StatusEntry};

use super::*;
use crate::command_palette::GitCmd;
use crate::text_field::TextField;

/// Longer change lists are cut (a repository around a huge folder, e.g. a home directory, can report
/// hundreds of thousands of entries).
const MAX_ENTRIES: usize = 3000;

/// Git state of the explorer's entries.
#[derive(Default)]
pub(super) struct GitDecor {
    root: Option<PathBuf>,
    /// Changed files and every folder that holds a change (absolute paths).
    changed: HashSet<PathBuf>,
    /// Wholly untracked folders (git lists them as one entry).
    untracked_dirs: Vec<PathBuf>,
    ignored: HashSet<PathBuf>,
}

impl GitDecor {
    /// The circle for a file or folder: green when it is in the repository and up to date, yellow when
    /// it holds changes (modified, staged, deleted or not yet added), nothing outside the repository
    /// or when git ignores it.
    pub(super) fn indicator(&self, path: &Path) -> Option<u32> {
        let root = self.root.as_deref()?;
        let rel = path.strip_prefix(root).ok()?;
        if rel.as_os_str().is_empty() || rel.components().next().is_some_and(|c| c.as_os_str() == ".git") {
            return None;
        }
        if path.ancestors().take_while(|a| *a != root).any(|a| self.ignored.contains(a)) {
            return None;
        }
        if self.changed.contains(path) || self.untracked_dirs.iter().any(|d| path.starts_with(d)) {
            Some(theme::WARNING())
        } else {
            Some(theme::SUCCESS())
        }
    }
}

impl Workspace {
    // ---- state ----

    pub(super) fn has_repo(&self) -> bool {
        self.repo.is_some()
    }

    /// Look for a repository around the workspace folder (again whenever the folder changes).
    pub(super) fn init_git(&mut self, cx: &mut Context<Self>) {
        self.repo = None;
        self.git_status = None;
        self.git_bases.clear();
        self.git_head = None;
        self.git_next_poll = None;
        self.git_truncated = false;
        for editor in self.editors() {
            editor.update(cx, |ed, cx| ed.set_git_base(None, cx));
        }
        let root = self.tree.root().to_path_buf();
        self.git_search += 1;
        let search = self.git_search;
        // Only a folder that is itself a repository (its top level) has Git features; a folder that merely
        // lies inside some parent repository does not.
        let found = cx.background_executor().spawn(async move {
            let repo = Repo::discover(&root)?;
            let same = match (std::fs::canonicalize(repo.root()), std::fs::canonicalize(&root)) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            };
            same.then_some(repo)
        });
        cx.spawn(async move |this, cx| {
            let repo = found.await;
            this.update(cx, |this, cx| {
                if this.git_search != search {
                    return;
                }
                this.repo = repo;
                this.refresh_git(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Re-read the status (and the committed text of newly opened files) in the background.
    pub(super) fn refresh_git(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else { return };
        if self.git_busy {
            self.git_pending = true;
            return;
        }
        self.git_busy = true;
        let wanted: Vec<PathBuf> = self
            .editors()
            .iter()
            .filter_map(|e| e.read(cx).buffer.path().map(Path::to_path_buf))
            .filter(|p| p.starts_with(repo.root()) && !self.git_bases.contains_key(p))
            .collect();
        let job = cx.background_executor().spawn(async move {
            let started = std::time::Instant::now();
            let status = repo.status();
            let bases: Vec<(PathBuf, Option<String>)> = wanted
                .into_iter()
                .map(|abs| {
                    let text = abs.strip_prefix(repo.root()).ok().and_then(|rel| repo.head_text(rel));
                    (abs, text)
                })
                .collect();
            (status, bases, started.elapsed())
        });
        cx.spawn(async move |this, cx| {
            let (status, bases, cost) = job.await;
            this.update(cx, |this, cx| {
                this.git_busy = false;
                // Slow repositories are polled less often: never spend more than ~1/8 of the time in git.
                this.git_next_poll = Some(std::time::Instant::now() + (cost * 8).max(std::time::Duration::from_secs(4)));
                match status {
                    Ok(mut status) => {
                        this.git_truncated = status.entries.len() > MAX_ENTRIES;
                        status.entries.truncate(MAX_ENTRIES);
                        // A new HEAD (commit, checkout, pull) makes every cached committed text stale.
                        if status.head != this.git_head {
                            this.git_head = status.head.clone();
                            this.git_bases.clear();
                            this.git_pending = true;
                        }
                        for (path, text) in bases {
                            this.git_bases.insert(path, text.map(Arc::new));
                        }
                        if this.git_status.as_ref() != Some(&status) {
                            this.git_status = Some(status);
                            cx.notify();
                        }
                        this.apply_git_bases(cx);
                    }
                    Err(e) => {
                        this.git_status = None;
                        tracing::warn!("git status failed: {e}");
                    }
                }
                if std::mem::take(&mut this.git_pending) {
                    this.refresh_git(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether the periodic refresh is due (slow repositories back off).
    pub(super) fn git_poll_due(&self) -> bool {
        self.repo.is_some() && self.git_next_poll.map_or(true, |t| std::time::Instant::now() >= t)
    }

    /// Whether `path` is inside a folder git reports as entirely untracked.
    fn in_untracked_dir(status: &Status, root: &Path, path: &Path) -> bool {
        status.entries.iter().any(|e| e.worktree == Change::Untracked && e.path.to_string_lossy().ends_with('/') && path.starts_with(root.join(&e.path)))
    }

    /// Hand every open editor the committed text it should be compared with.
    fn apply_git_bases(&mut self, cx: &mut Context<Self>) {
        let (Some(repo), Some(status)) = (self.repo.clone(), self.git_status.clone()) else { return };
        for editor in self.editors() {
            let Some(path) = editor.read(cx).buffer.path().map(Path::to_path_buf) else { continue };
            let entry = status.entries.iter().find(|e| repo.root().join(&e.path) == path);
            let new_file = entry.is_some_and(|e| e.worktree == Change::Untracked || e.index == Change::Added)
                || (entry.is_none() && Self::in_untracked_dir(&status, repo.root(), &path));
            let base = match self.git_bases.get(&path) {
                Some(Some(text)) => Some(text.clone()),
                _ if new_file => Some(Arc::new(String::new())),
                _ => None,
            };
            editor.update(cx, |ed, cx| ed.set_git_base(base, cx));
        }
    }

    /// Run a git operation in the background and report its outcome in the status bar.
    fn git_op(&mut self, label: &str, cx: &mut Context<Self>, work: impl FnOnce(Repo) -> Result<String, String> + Send + 'static) {
        let Some(repo) = self.repo.clone() else { return };
        if self.git_op.is_some() {
            return self.set_status("Another git operation is still running", true, cx);
        }
        self.git_op = Some(label.to_string());
        self.set_status(format!("{label}..."), false, cx);
        let job = cx.background_executor().spawn(async move { work(repo) });
        let label = label.to_string();
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                this.git_op = None;
                this.git_bases.clear();
                match result {
                    Ok(msg) => this.set_status(if msg.is_empty() { format!("{label}: done") } else { format!("{label}: {msg}") }, false, cx),
                    Err(e) => this.set_status(format!("{label} failed: {e}"), true, cx),
                }
                this.refresh_git(cx);
            })
            .ok();
        })
        .detach();
    }

    // ---- operations ----

    pub(super) fn run_git_cmd(&mut self, cmd: GitCmd, window: &mut Window, cx: &mut Context<Self>) {
        match cmd {
            GitCmd::Commit => self.begin_commit_prompt(window, cx),
            GitCmd::StageAll => self.git_op("Stage all", cx, |r| r.stage_all().map(|_| String::new()).map_err(|e| e.to_string())),
            GitCmd::UnstageAll => self.git_op("Unstage all", cx, |r| r.unstage_all().map(|_| String::new()).map_err(|e| e.to_string())),
            GitCmd::Pull => self.git_op("Pull", cx, |r| r.pull().map_err(|e| e.to_string())),
            GitCmd::Push => self.git_op("Push", cx, |r| r.push().map_err(|e| e.to_string())),
            GitCmd::Fetch => self.git_op("Fetch", cx, |r| r.fetch().map_err(|e| e.to_string())),
            GitCmd::SwitchBranch => self.git_switch_branch(window, cx),
            GitCmd::NewBranch => self.begin_branch_prompt(window, cx),
            GitCmd::DiffCurrent => {
                let Some(path) = self.active_editor().and_then(|e| e.read(cx).buffer.path().map(Path::to_path_buf)) else {
                    return self.set_status("Open a file to see its changes", true, cx);
                };
                self.git_open_diff(path, false, window, cx);
            }
            GitCmd::Refresh => {
                self.git_bases.clear();
                self.refresh_git(cx);
            }
        }
    }

    fn rel(&self, entry_path: &Path) -> PathBuf {
        entry_path.to_path_buf()
    }

    pub(super) fn git_stage(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let rel = self.rel(&path);
        self.git_op("Stage", cx, move |r| r.stage(&[rel]).map(|_| String::new()).map_err(|e| e.to_string()));
    }

    pub(super) fn git_unstage(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let rel = self.rel(&path);
        self.git_op("Unstage", cx, move |r| r.unstage(&[rel]).map(|_| String::new()).map_err(|e| e.to_string()));
    }

    /// Discard the changes of the file or folder at `abs` (asks first).
    pub(super) fn git_discard_path(&mut self, abs: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.git_entry_for(&abs) else { return };
        self.git_discard(entry, window, cx);
    }

    /// The status entry for `abs` (a file inside a wholly untracked folder counts as untracked).
    pub(super) fn git_entry_for(&self, abs: &Path) -> Option<StatusEntry> {
        let (repo, status) = (self.repo.as_ref()?, self.git_status.as_ref()?);
        let rel = abs.strip_prefix(repo.root()).ok()?;
        status
            .entries
            .iter()
            .find(|e| e.path == rel)
            .cloned()
            .or_else(|| {
                let covered = status.entries.iter().any(|e| e.worktree == Change::Untracked && abs.starts_with(repo.root().join(&e.path)) && repo.root().join(&e.path) != abs);
                covered.then(|| StatusEntry { path: rel.to_path_buf(), index: Change::None, worktree: Change::Untracked, original: None })
            })
    }

    /// Entries that are below the folder `abs`.
    pub(super) fn git_entries_under(&self, abs: &Path) -> Vec<StatusEntry> {
        let (Some(repo), Some(status)) = (self.repo.as_ref(), self.git_status.as_ref()) else { return Vec::new() };
        status.entries.iter().filter(|e| repo.root().join(&e.path).starts_with(abs)).cloned().collect()
    }

    fn git_discard(&mut self, entry: StatusEntry, window: &mut Window, cx: &mut Context<Self>) {
        let untracked = entry.worktree == Change::Untracked;
        let name = entry.path.display().to_string();
        let detail = if untracked { "The new file will be deleted. This cannot be undone." } else { "Your changes to this file will be lost. This cannot be undone." };
        let rx = window.prompt(PromptLevel::Warning, &format!("Discard changes to {name}?"), Some(detail), &["Discard", "Cancel"], cx);
        cx.spawn(async move |this, cx| {
            if !matches!(rx.await, Ok(0)) {
                return;
            }
            this.update(cx, |this, cx| {
                let rel = entry.path.clone();
                this.git_op("Discard", cx, move |r| {
                    if untracked {
                        std::fs::remove_file(r.root().join(&rel)).map(|_| String::new()).map_err(|e| e.to_string())
                    } else {
                        r.discard(&rel).map(|_| String::new()).map_err(|e| e.to_string())
                    }
                });
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn git_commit(&mut self, message: String, cx: &mut Context<Self>) {
        let message = message.trim().to_string();
        let Some(status) = self.git_status.clone() else { return };
        if message.is_empty() {
            return self.set_status("Enter a commit message first", true, cx);
        }
        let staged = status.entries.iter().filter(|e| e.is_staged()).count();
        if staged == 0 && status.entries.is_empty() {
            return self.set_status("Nothing to commit", false, cx);
        }
        let stage_everything = staged == 0;
        self.git_op("Commit", cx, move |r| {
            if stage_everything {
                r.stage_all().map_err(|e| e.to_string())?;
            }
            r.commit(&message).map_err(|e| e.to_string())
        });
    }

    pub(super) fn git_checkout(&mut self, branch: String, cx: &mut Context<Self>) {
        let name = branch.clone();
        self.git_op("Switch branch", cx, move |r| r.checkout(&branch).map(|_| format!("now on {name}")).map_err(|e| e.to_string()));
    }

    fn git_switch_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else { return };
        let job = cx.background_executor().spawn(async move { repo.branches() });
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(branches) if branches.is_empty() => this.set_status("This repository has no branches yet", false, cx),
                Ok(branches) => {
                    let entries = branches
                        .into_iter()
                        .map(|b| Entry {
                            detail: if b.current { "current branch".into() } else { String::new() },
                            label: b.name.clone(),
                            command: Command::GitCheckout(b.name),
                        })
                        .collect();
                    this.show_palette(entries, window, cx);
                }
                Err(e) => this.set_status(format!("Could not list branches: {e}"), true, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Show the changes of a file as a diff in a new tab (a temporary `.diff` file).
    pub(super) fn git_open_diff(&mut self, path: PathBuf, staged: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else { return };
        let Ok(rel) = path.strip_prefix(repo.root()).map(Path::to_path_buf) else {
            return self.set_status("That file is not in the repository", true, cx);
        };
        let name = rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "changes".into());
        let target = std::env::temp_dir().join(format!("falcon-diff-{}-{}.diff", std::process::id(), name));
        let job = {
            let target = target.clone();
            cx.background_executor().spawn(async move {
                let text = repo.diff(&rel, staged).map_err(|e| e.to_string())?;
                if text.trim().is_empty() {
                    return Ok(false);
                }
                std::fs::write(&target, text).map_err(|e| e.to_string())?;
                Ok::<bool, String>(true)
            })
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(true) => this.open_path(target, window, cx),
                Ok(false) => this.set_status(format!("No changes in {name} (a new file has no diff to show)"), false, cx),
                Err(e) => this.set_status(format!("Could not read the diff: {e}"), true, cx),
            })
            .ok();
        })
        .detach();
    }

    // ---- rendering ----

    /// What the explorer needs to draw the status circles.
    pub(super) fn git_decorations(&self) -> GitDecor {
        let (Some(repo), Some(status)) = (&self.repo, &self.git_status) else { return GitDecor::default() };
        let root = repo.root().to_path_buf();
        let mut changed = HashSet::new();
        let mut untracked_dirs = Vec::new();
        for e in &status.entries {
            let abs = root.join(&e.path);
            for parent in abs.ancestors().skip(1).take_while(|p| p.starts_with(&root) && *p != root) {
                changed.insert(parent.to_path_buf());
            }
            if e.worktree == Change::Untracked && e.path.to_string_lossy().ends_with('/') {
                untracked_dirs.push(abs.clone());
            }
            changed.insert(abs);
        }
        let ignored = status.ignored.iter().map(|p| root.join(p.to_string_lossy().trim_end_matches('/'))).collect();
        GitDecor { root: Some(root), changed, untracked_dirs, ignored }
    }

    /// Branch name (with ahead / behind counts) for the status bar.
    pub(super) fn git_status_label(&self) -> Option<String> {
        let s = self.git_status.as_ref()?;
        let mut text = if s.branch.is_empty() { "(no branch)".to_string() } else { s.branch.clone() };
        if s.ahead > 0 || s.behind > 0 {
            text.push_str(&format!("  \u{2191}{} \u{2193}{}", s.ahead, s.behind));
        }
        if !s.entries.is_empty() {
            text.push_str(&format!("  \u{25cf}{}", s.entries.len()));
        }
        Some(text)
    }

    // ---- prompts ----

    fn begin_commit_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let staged = self.git_status.as_ref().map_or(0, |s| s.entries.iter().filter(|e| e.is_staged()).count());
        let total = self.git_status.as_ref().map_or(0, |s| s.entries.len());
        if total == 0 {
            return self.set_status("Nothing to commit", false, cx);
        }
        let hint = if staged > 0 { format!("Commit message ({staged} staged)") } else { format!("Commit message (stages all {total} changes)") };
        let field = cx.new(|cx| TextField::new("", &hint, cx));
        window.focus(&field.read(cx).focus_handle(cx));
        self.name_prompt = Some(files::NamePrompt::commit(field));
        cx.notify();
    }

    fn begin_branch_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| TextField::new("", "new branch name", cx));
        window.focus(&field.read(cx).focus_handle(cx));
        self.name_prompt = Some(files::NamePrompt::branch(field));
        cx.notify();
    }

    pub(super) fn create_branch(&mut self, name: String, cx: &mut Context<Self>) {
        self.git_op("New branch", cx, move |r| r.create_branch(&name).map(|_| format!("now on {name}")).map_err(|e| e.to_string()));
    }
}
