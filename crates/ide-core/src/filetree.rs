use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: PathBuf,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub expanded: bool,
}

/// Lazily-expanded directory tree. Directories are read only when expanded.
#[derive(Clone)]
pub struct FileTree {
    root: PathBuf,
    expanded: HashSet<PathBuf>,
}

impl FileTree {
    pub fn new(root: PathBuf) -> Self {
        let mut expanded = HashSet::new();
        expanded.insert(root.clone());
        Self { root, expanded }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Make sure `dir` is shown expanded.
    pub fn expand(&mut self, dir: &Path) {
        self.expanded.insert(dir.to_path_buf());
    }

    pub fn toggle(&mut self, dir: &Path) {
        if !self.expanded.remove(dir) {
            self.expanded.insert(dir.to_path_buf());
        }
    }

    /// Flattened list of visible entries (excluding the root itself).
    pub fn visible_entries(&self) -> Vec<TreeEntry> {
        let mut out = Vec::new();
        self.walk(&self.root, 0, &mut out);
        out
    }

    fn walk(&self, dir: &Path, depth: usize, out: &mut Vec<TreeEntry>) {
        // Unreadable directories simply show as empty; the tree is a convenience view.
        let Ok(read) = std::fs::read_dir(dir) else { return };
        let mut children: Vec<(String, PathBuf, bool)> = read
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if name == ".git" {
                    return None;
                }
                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                Some((name, e.path(), is_dir))
            })
            .collect();
        children.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        for (name, path, is_dir) in children {
            let expanded = is_dir && self.expanded.contains(&path);
            out.push(TreeEntry { path: path.clone(), name, depth, is_dir, expanded });
            if expanded {
                self.walk(&path, depth + 1, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirs_first_and_lazy_expand() {
        let root = std::env::temp_dir().join(format!("ide-tree-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.txt"), "").unwrap();
        std::fs::write(root.join("sub").join("b.txt"), "").unwrap();

        let mut tree = FileTree::new(root.clone());
        let names: Vec<_> = tree.visible_entries().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["sub", "a.txt"]);

        tree.toggle(&root.join("sub"));
        let entries = tree.visible_entries();
        assert_eq!(entries.len(), 3);
        assert_eq!((entries[1].name.as_str(), entries[1].depth), ("b.txt", 1));
        std::fs::remove_dir_all(&root).ok();
    }
}
