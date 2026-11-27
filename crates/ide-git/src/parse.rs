//! Parser for `git status --porcelain=v2 --branch -z`.
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    None,
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflicted,
}

impl Change {
    fn from_code(c: char) -> Change {
        match c {
            'M' => Change::Modified,
            'A' => Change::Added,
            'D' => Change::Deleted,
            'R' => Change::Renamed,
            'C' => Change::Copied,
            'T' => Change::TypeChanged,
            'U' => Change::Conflicted,
            _ => Change::None,
        }
    }

    /// One-letter badge.
    pub fn letter(self) -> &'static str {
        match self {
            Change::None => "",
            Change::Modified | Change::TypeChanged => "M",
            Change::Added => "A",
            Change::Deleted => "D",
            Change::Renamed => "R",
            Change::Copied => "C",
            Change::Untracked => "U",
            Change::Conflicted => "!",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusEntry {
    /// Relative to the repository root.
    pub path: PathBuf,
    /// Change recorded in the index (staged).
    pub index: Change,
    /// Change in the working tree (not staged).
    pub worktree: Change,
    pub original: Option<PathBuf>,
}

impl StatusEntry {
    pub fn is_staged(&self) -> bool {
        !matches!(self.index, Change::None | Change::Untracked | Change::Conflicted)
    }

    pub fn is_unstaged(&self) -> bool {
        self.worktree != Change::None
    }

    pub fn conflicted(&self) -> bool {
        self.index == Change::Conflicted || self.worktree == Change::Conflicted
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// Branch name, or `HEAD (detached)`.
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Commit id of HEAD (`None` before the first commit); changes whenever HEAD moves.
    pub head: Option<String>,
    pub entries: Vec<StatusEntry>,
    /// Ignored files and folders (relative to the repository root; a folder keeps its trailing `/`).
    pub ignored: Vec<PathBuf>,
}

pub fn parse_status(text: &str) -> Status {
    let mut status = Status::default();
    let mut records = text.split('\0').filter(|r| !r.is_empty());
    while let Some(record) = records.next() {
        if let Some(rest) = record.strip_prefix("# ") {
            let (key, value) = rest.split_once(' ').unwrap_or((rest, ""));
            match key {
                "branch.head" => status.branch = if value == "(detached)" { "HEAD (detached)".into() } else { value.to_string() },
                "branch.upstream" => status.upstream = Some(value.to_string()),
                "branch.oid" => status.head = (value != "(initial)").then(|| value.to_string()),
                "branch.ab" => {
                    for part in value.split_whitespace() {
                        if let Some(n) = part.strip_prefix('+') {
                            status.ahead = n.parse().unwrap_or(0);
                        } else if let Some(n) = part.strip_prefix('-') {
                            status.behind = n.parse().unwrap_or(0);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        let mut chars = record.chars();
        match chars.next() {
            // 1 XY sub mH mI mW hH hI path
            Some('1') => {
                let fields: Vec<&str> = record.splitn(9, ' ').collect();
                if let [_, xy, .., path] = fields[..] {
                    status.entries.push(entry(xy, path, None));
                }
            }
            // 2 XY sub mH mI mW hH hI Xscore path \0 origPath
            Some('2') => {
                let fields: Vec<&str> = record.splitn(10, ' ').collect();
                let original = records.next().map(PathBuf::from);
                if let [_, xy, .., path] = fields[..] {
                    status.entries.push(entry(xy, path, original));
                }
            }
            // u XY sub m1 m2 m3 mW h1 h2 h3 path
            Some('u') => {
                let fields: Vec<&str> = record.splitn(11, ' ').collect();
                if let [_, _, .., path] = fields[..] {
                    status.entries.push(StatusEntry { path: PathBuf::from(path), index: Change::Conflicted, worktree: Change::Conflicted, original: None });
                }
            }
            Some('?') => {
                if let Some(path) = record.strip_prefix("? ") {
                    status.entries.push(StatusEntry { path: PathBuf::from(path), index: Change::None, worktree: Change::Untracked, original: None });
                }
            }
            Some('!') => {
                if let Some(path) = record.strip_prefix("! ") {
                    status.ignored.push(PathBuf::from(path));
                }
            }
            _ => {}
        }
    }
    status.entries.sort_by(|a, b| a.path.cmp(&b.path));
    status
}

fn entry(xy: &str, path: &str, original: Option<PathBuf>) -> StatusEntry {
    let mut codes = xy.chars();
    let index = Change::from_code(codes.next().unwrap_or('.'));
    let worktree = Change::from_code(codes.next().unwrap_or('.'));
    StatusEntry { path: PathBuf::from(path), index, worktree, original }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_branch_headers_and_every_entry_kind() {
        let text = "# branch.oid abc123\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
                    1 .M N... 100644 100644 100644 aaa bbb src/a b.rs\0\
                    1 A. N... 000000 100644 100644 000 ccc new.txt\0\
                    1 MD N... 100644 100644 000000 aaa bbb both.txt\0\
                    2 R. N... 100644 100644 100644 aaa bbb R100 moved.txt\0old.txt\0\
                    u UU N... 100644 100644 100644 100644 a b c conflict.txt\0\
                    ? untracked/file.txt\0\
                    ! target/\0! notes.log\0";
        let s = parse_status(text);
        assert_eq!((s.branch.as_str(), s.upstream.as_deref(), s.ahead, s.behind, s.head.as_deref()), ("main", Some("origin/main"), 2, 1, Some("abc123")));
        let by = |p: &str| s.entries.iter().find(|e| e.path == PathBuf::from(p)).unwrap_or_else(|| panic!("{p}"));
        assert_eq!((by("src/a b.rs").index, by("src/a b.rs").worktree), (Change::None, Change::Modified));
        assert_eq!(by("new.txt").index, Change::Added);
        assert!(by("both.txt").is_staged() && by("both.txt").is_unstaged());
        assert_eq!(by("moved.txt").original.as_deref(), Some(std::path::Path::new("old.txt")));
        assert!(by("conflict.txt").conflicted());
        assert_eq!(by("untracked/file.txt").worktree, Change::Untracked);
        assert!(!by("untracked/file.txt").is_staged());
        assert_eq!(s.ignored, [PathBuf::from("target/"), PathBuf::from("notes.log")]);
    }

    #[test]
    fn initial_commit_and_detached_head() {
        let s = parse_status("# branch.oid (initial)\0# branch.head master\0");
        assert_eq!((s.head, s.branch.as_str()), (None, "master"));
        assert_eq!(parse_status("# branch.oid x\0# branch.head (detached)\0").branch, "HEAD (detached)");
    }
}
