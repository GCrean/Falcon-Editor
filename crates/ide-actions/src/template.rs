use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TemplateError {
    #[error("unknown placeholder {{{0}}}")]
    Unknown(String),
    #[error("{{{0}}} needs a saved file")]
    NoFile(String),
    #[error("unclosed '{{' in template")]
    Unclosed,
}

/// Values available to `{placeholders}` in commands, arguments, cwd and env values.
#[derive(Clone, Debug, Default)]
pub struct TemplateContext {
    pub file: Option<PathBuf>,
    /// 1-based caret position.
    pub line: usize,
    pub col: usize,
    pub project_root: PathBuf,
}

const MARKERS: &[&str] = &[
    ".git", "Cargo.toml", "package.json", "pyproject.toml", "go.mod", "pom.xml", "build.gradle", ".hg", "Makefile",
];

/// Nearest ancestor of `file` that looks like a project root. The search never climbs above
/// `fallback` (the workspace root), which is returned when nothing closer matches.
pub fn project_root(file: &Path, fallback: &Path) -> PathBuf {
    for dir in file.ancestors().skip(1) {
        if MARKERS.iter().any(|m| dir.join(m).exists()) {
            return dir.to_path_buf();
        }
        if dir == fallback {
            break;
        }
    }
    fallback.to_path_buf()
}

/// Expand `{file}`, `{dir}`, `{file_name}`, `{file_stem}`, `{ext}`, `{line}`, `{col}` and
/// `{project_root}`. `{{` and `}}` produce literal braces.
pub fn expand(template: &str, ctx: &TemplateContext) -> Result<String, TemplateError> {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => name.push(c),
                        None => return Err(TemplateError::Unclosed),
                    }
                }
                out.push_str(&value(name.trim(), ctx)?);
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

fn value(name: &str, ctx: &TemplateContext) -> Result<String, TemplateError> {
    let file = || ctx.file.as_deref().ok_or_else(|| TemplateError::NoFile(name.to_string()));
    let text = |s: Option<&std::ffi::OsStr>| s.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(match name {
        "file" => file()?.display().to_string(),
        "dir" => file()?.parent().map(|p| p.display().to_string()).unwrap_or_default(),
        "file_name" => text(file()?.file_name()),
        "file_stem" => text(file()?.file_stem()),
        "ext" => text(file()?.extension()),
        "line" => ctx.line.to_string(),
        "col" => ctx.col.to_string(),
        "project_root" => ctx.project_root.display().to_string(),
        other => return Err(TemplateError::Unknown(other.to_string())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> TemplateContext {
        TemplateContext {
            file: Some(PathBuf::from("/p/src/main.rs")),
            line: 7,
            col: 3,
            project_root: PathBuf::from("/p"),
        }
    }

    #[test]
    fn expands_placeholders_and_escapes() {
        let c = ctx();
        assert_eq!(expand("{file_stem}.{ext}:{line}:{col}", &c).unwrap(), "main.rs:7:3");
        assert_eq!(expand("{{literal}} {project_root}", &c).unwrap(), format!("{{literal}} {}", Path::new("/p").display()));
    }

    #[test]
    fn reports_errors() {
        let c = ctx();
        assert_eq!(expand("{nope}", &c), Err(TemplateError::Unknown("nope".into())));
        assert_eq!(expand("{file", &c), Err(TemplateError::Unclosed));
        let unsaved = TemplateContext { file: None, ..c };
        assert_eq!(expand("{file}", &unsaved), Err(TemplateError::NoFile("file".into())));
        assert_eq!(expand("{line}", &unsaved).unwrap(), "7");
    }

    #[test]
    fn finds_project_root() {
        let root = std::env::temp_dir().join(format!("ide-root-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/Cargo.toml"), "").unwrap();
        let found = project_root(&root.join("a/b/x.rs"), &root);
        assert_eq!(found, root.join("a"));
        assert_eq!(project_root(&root.join("zzz.rs"), &root), root);
        std::fs::remove_dir_all(&root).ok();
    }
}
