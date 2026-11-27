//! Path sandbox shared by the coding agent and the MCP server: tool-supplied relative paths must
//! stay inside the workspace root.
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the path '{0}' is not allowed (it must be relative and stay inside the workspace)")]
pub struct BadPath(pub String);

/// Resolve `rel` inside `root`. Absolute paths, `..`, drive prefixes and symlinks leading outside
/// the workspace are rejected. With `allow_root`, `""` / `"."` resolve to the root itself (for
/// directory listings); otherwise the root is not a valid target.
pub fn resolve_in_workspace(root: &Path, rel: &str, allow_root: bool) -> Result<PathBuf, BadPath> {
    let bad = || BadPath(rel.to_string());
    let rel = rel.trim();
    // Reject drive-letter and rooted forms on every platform, not only where `Path` would.
    let drive = rel.as_bytes().get(1) == Some(&b':') && rel.as_bytes()[0].is_ascii_alphabetic();
    if rel.starts_with('/') || rel.starts_with('\\') || drive || Path::new(rel).is_absolute() {
        return Err(bad());
    }
    let mut joined = root.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(part) => joined.push(part),
            Component::CurDir => {}
            _ => return Err(bad()),
        }
    }
    if joined == root && !allow_root {
        return Err(bad());
    }
    // A symlink inside the workspace must not lead outside it: check the deepest existing ancestor.
    if let Ok(canon_root) = root.canonicalize() {
        let mut probe = joined.as_path();
        while !probe.exists() {
            match probe.parent() {
                Some(p) => probe = p,
                None => return Err(bad()),
            }
        }
        match probe.canonicalize() {
            Ok(real) if real.starts_with(&canon_root) => {}
            _ => return Err(bad()),
        }
    }
    Ok(joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_escapes_and_allows_inside() {
        let root = std::env::temp_dir().join(format!("ide-core-sandbox-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        assert_eq!(resolve_in_workspace(&root, "src/a.rs", false).unwrap(), root.join("src").join("a.rs"));
        assert_eq!(resolve_in_workspace(&root, "./n/f.txt", false).unwrap(), root.join("n").join("f.txt"));
        assert_eq!(resolve_in_workspace(&root, ".", true).unwrap(), root);
        assert_eq!(resolve_in_workspace(&root, "", true).unwrap(), root);
        assert!(resolve_in_workspace(&root, ".", false).is_err());
        assert!(resolve_in_workspace(&root, "", false).is_err());
        for bad in ["../x", "src/../../x", "/etc/passwd", "\\windows\\x", "C:\\Windows\\x", "a/../.."] {
            assert!(resolve_in_workspace(&root, bad, true).is_err(), "{bad:?} must be rejected");
        }
        std::fs::remove_dir_all(&root).ok();
    }
}
