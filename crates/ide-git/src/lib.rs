//! Git integration through the `git` command line: repository detection, status, staging,
//! committing, branches, pull / push / fetch, diffs, and a line diff for editor gutter marks.
//! All calls block, so callers run them off the UI thread. GUI-independent.
mod lines;
mod parse;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub use lines::{line_changes, LineChange, LineChangeKind};
pub use parse::{parse_status, Change, Status, StatusEntry};

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("git is not installed or could not be started: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("{0}")]
    Failed(String),
}

pub type Result<T> = std::result::Result<T, GitError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub current: bool,
}

/// An opened repository (its top-level folder).
#[derive(Clone, Debug)]
pub struct Repo {
    root: PathBuf,
}

fn command(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root);
    // Never wait for a terminal prompt (credentials, editors): fail with a message instead.
    cmd.env("GIT_TERMINAL_PROMPT", "0").env("GIT_EDITOR", "true").env("LC_ALL", "C");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

fn run_raw(mut cmd: Command, stdin: Option<&str>) -> Result<std::process::Output> {
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(text.as_bytes())?;
    }
    Ok(child.wait_with_output()?)
}

fn failure_text(out: &std::process::Output) -> String {
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let text = if err.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { err };
    if text.is_empty() { format!("git exited with {}", out.status) } else { text }
}

impl Repo {
    /// The repository containing `dir`, or `None` when it is not inside one (or git is missing).
    pub fn discover(dir: &Path) -> Option<Repo> {
        let out = run_raw({
            let mut c = command(dir);
            c.args(["rev-parse", "--show-toplevel"]);
            c
        }, None)
        .ok()?;
        if !out.status.success() {
            return None;
        }
        let top = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!top.is_empty()).then(|| Repo { root: PathBuf::from(top) })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Run git with `args`, returning stdout on success and git's own message on failure.
    fn git(&self, args: &[&str]) -> Result<String> {
        let mut c = command(&self.root);
        c.args(args);
        let out = run_raw(c, None)?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(GitError::Failed(failure_text(&out)))
        }
    }

    fn git_paths(&self, args: &[&str], paths: &[PathBuf]) -> Result<String> {
        let mut c = command(&self.root);
        c.args(args).arg("--");
        for p in paths {
            c.arg(p);
        }
        let out = run_raw(c, None)?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(GitError::Failed(failure_text(&out)))
        }
    }

    pub fn status(&self) -> Result<Status> {
        let out = self.git(&["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=normal", "--ignored=matching"])?;
        Ok(parse_status(&out))
    }

    /// The committed text of `rel` (a path relative to the repository root), or `None` for files
    /// that are not in HEAD (new files, empty repositories, binary data).
    pub fn head_text(&self, rel: &Path) -> Option<String> {
        let spec = format!("HEAD:{}", rel.to_string_lossy().replace('\\', "/"));
        let mut c = command(&self.root);
        c.args(["show", &spec]);
        let out = run_raw(c, None).ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn stage(&self, paths: &[PathBuf]) -> Result<()> {
        self.git_paths(&["add"], paths).map(drop)
    }

    pub fn stage_all(&self) -> Result<()> {
        self.git(&["add", "-A"]).map(drop)
    }

    pub fn unstage(&self, paths: &[PathBuf]) -> Result<()> {
        // `restore --staged` fails in a repository without commits; `rm --cached` covers that case.
        match self.git_paths(&["restore", "--staged"], paths) {
            Ok(_) => Ok(()),
            Err(_) => self.git_paths(&["rm", "--cached", "-r", "-q"], paths).map(drop),
        }
    }

    pub fn unstage_all(&self) -> Result<()> {
        self.git(&["reset", "-q"]).map(drop)
    }

    /// Throw away working-tree changes of a tracked file.
    pub fn discard(&self, rel: &Path) -> Result<()> {
        self.git_paths(&["checkout", "HEAD"], &[rel.to_path_buf()]).map(drop)
    }

    /// Commit what is staged; returns git's one-line summary.
    pub fn commit(&self, message: &str) -> Result<String> {
        let mut c = command(&self.root);
        c.args(["commit", "-F", "-"]);
        let out = run_raw(c, Some(message))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("Committed").trim().to_string())
        } else {
            Err(GitError::Failed(failure_text(&out)))
        }
    }

    pub fn branches(&self) -> Result<Vec<Branch>> {
        let out = self.git(&["branch", "--format=%(HEAD)|%(refname:short)"])?;
        Ok(out
            .lines()
            .filter_map(|l| l.split_once('|'))
            .filter(|(_, name)| !name.starts_with('('))
            .map(|(head, name)| Branch { name: name.trim().to_string(), current: head.trim() == "*" })
            .collect())
    }

    pub fn checkout(&self, branch: &str) -> Result<()> {
        self.git(&["checkout", branch]).map(drop)
    }

    pub fn create_branch(&self, name: &str) -> Result<()> {
        self.git(&["checkout", "-b", name]).map(drop)
    }

    pub fn pull(&self) -> Result<String> {
        self.git(&["pull", "--ff-only"]).map(|o| summary(&o, "Already up to date"))
    }

    pub fn push(&self) -> Result<String> {
        // Publish a new branch automatically; plain `push` fails when there is no upstream yet.
        match self.git(&["push"]) {
            Ok(o) => Ok(summary(&o, "Pushed")),
            Err(GitError::Failed(m)) if m.contains("no upstream") || m.contains("--set-upstream") => {
                self.git(&["push", "-u", "origin", "HEAD"]).map(|o| summary(&o, "Pushed"))
            }
            Err(e) => Err(e),
        }
    }

    pub fn fetch(&self) -> Result<String> {
        self.git(&["fetch", "--all", "--prune"]).map(|o| summary(&o, "Fetched"))
    }

    /// Unified diff of one file against HEAD (`staged = false` compares the working tree, `true` the index).
    pub fn diff(&self, rel: &Path, staged: bool) -> Result<String> {
        let mut args = vec!["diff", "--no-color"];
        if staged {
            args.push("--cached");
        }
        self.git_paths(&args, &[rel.to_path_buf()])
    }
}

fn summary(output: &str, fallback: &str) -> String {
    output.lines().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_string()).unwrap_or_else(|| fallback.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ide-git-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn init(dir: &Path) -> Repo {
        for args in [&["init", "-q"][..], &["config", "user.name", "Test"], &["config", "user.email", "t@example.com"], &["config", "commit.gpgsign", "false"]] {
            let mut c = command(dir);
            c.args(args);
            assert!(run_raw(c, None).unwrap().status.success());
        }
        Repo::discover(dir).expect("repo")
    }

    #[test]
    fn not_a_repository() {
        let dir = temp("none");
        // Walk up could find a repository around the temp dir; only assert when there is none.
        if let Some(r) = Repo::discover(&dir) {
            assert!(!r.root().starts_with(&dir));
        }
    }

    #[test]
    fn status_stage_commit_and_diff() {
        let dir = temp("flow");
        let repo = init(&dir);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        let s = repo.status().unwrap();
        assert_eq!(s.entries.len(), 1);
        assert_eq!(s.entries[0].worktree, Change::Untracked);

        repo.stage(&[PathBuf::from("a.txt")]).unwrap();
        let s = repo.status().unwrap();
        assert_eq!(s.entries[0].index, Change::Added);
        repo.commit("first").unwrap();
        assert!(repo.status().unwrap().entries.is_empty());
        assert_eq!(repo.head_text(Path::new("a.txt")).as_deref(), Some("one\ntwo\n"));
        assert_eq!(repo.head_text(Path::new("missing.txt")), None);

        std::fs::write(dir.join("a.txt"), "one\nTWO\n").unwrap();
        let s = repo.status().unwrap();
        assert_eq!((s.entries[0].index, s.entries[0].worktree), (Change::None, Change::Modified));
        assert!(repo.diff(Path::new("a.txt"), false).unwrap().contains("+TWO"));

        repo.discard(Path::new("a.txt")).unwrap();
        // Git may check the file out with CRLF line endings (core.autocrlf on Windows).
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap().replace("\r\n", "\n"), "one\ntwo\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unstage_works_before_the_first_commit_and_commit_needs_staged_files() {
        let dir = temp("unstage");
        let repo = init(&dir);
        std::fs::write(dir.join("b.txt"), "x\n").unwrap();
        repo.stage_all().unwrap();
        repo.unstage(&[PathBuf::from("b.txt")]).unwrap();
        assert_eq!(repo.status().unwrap().entries[0].worktree, Change::Untracked);
        assert!(repo.commit("nothing staged").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn branches_can_be_created_and_switched() {
        let dir = temp("branches");
        let repo = init(&dir);
        std::fs::write(dir.join("c.txt"), "x\n").unwrap();
        repo.stage_all().unwrap();
        repo.commit("init").unwrap();
        let first = repo.status().unwrap().branch;
        repo.create_branch("feature").unwrap();
        let branches = repo.branches().unwrap();
        assert!(branches.iter().any(|b| b.name == "feature" && b.current));
        repo.checkout(&first).unwrap();
        assert_eq!(repo.status().unwrap().branch, first);
        std::fs::remove_dir_all(&dir).ok();
    }
}
