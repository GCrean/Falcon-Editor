//! Connection files: a build server announces itself by writing `<workspace>/.bsp/<name>.json`.
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// `{"name": "bloop", "version": "1.5.0", "bspVersion": "2.1.0", "languages": ["scala"], "argv": ["bloop", "bsp"]}`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionFile {
    pub name: String,
    pub version: String,
    pub languages: Vec<String>,
    /// The command and its arguments, as the server asked to be started.
    pub argv: Vec<String>,
    pub source: PathBuf,
}

#[derive(Deserialize)]
struct Raw {
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    languages: Vec<String>,
    argv: Vec<String>,
}

/// The valid connection files in `<root>/.bsp`, sorted by name. Unreadable or malformed files are
/// skipped (the second value says why, for the log).
pub fn discover(root: &Path) -> (Vec<ConnectionFile>, Vec<String>) {
    let mut found = Vec::new();
    let mut problems = Vec::new();
    let Ok(read) = std::fs::read_dir(root.join(".bsp")) else { return (found, problems) };
    let mut files: Vec<PathBuf> = read
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")))
        .collect();
    files.sort();
    for path in files {
        let parsed = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<Raw>(&t).map_err(|e| e.to_string()));
        match parsed {
            Ok(raw) if !raw.argv.is_empty() && !raw.argv[0].trim().is_empty() => {
                found.push(ConnectionFile { name: raw.name, version: raw.version, languages: raw.languages, argv: raw.argv, source: path });
            }
            Ok(_) => problems.push(format!("{}: argv is empty", path.display())),
            Err(e) => problems.push(format!("{}: {e}", path.display())),
        }
    }
    found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    (found, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_files_are_read_and_bad_ones_reported() {
        let root = std::env::temp_dir().join(format!("ide-bsp-discover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".bsp")).unwrap();
        std::fs::write(root.join(".bsp/sbt.json"), r#"{"name":"sbt","version":"1.9","bspVersion":"2.1.0","languages":["scala","java"],"argv":["java","-jar","sbt-launch.jar","-bsp"]}"#).unwrap();
        std::fs::write(root.join(".bsp/bloop.json"), r#"{"name":"Bloop","argv":["bloop","bsp"]}"#).unwrap();
        std::fs::write(root.join(".bsp/empty.json"), r#"{"name":"x","argv":[]}"#).unwrap();
        std::fs::write(root.join(".bsp/broken.json"), "{not json").unwrap();
        std::fs::write(root.join(".bsp/readme.txt"), "ignored").unwrap();
        let (found, problems) = discover(&root);
        assert_eq!(found.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Bloop", "sbt"]);
        assert_eq!(found[1].languages, ["scala", "java"]);
        assert_eq!(found[1].argv[0], "java");
        assert_eq!(problems.len(), 2);
        assert!(discover(&root.join("missing")).0.is_empty());
        std::fs::remove_dir_all(&root).ok();
    }
}
