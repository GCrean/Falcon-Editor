use std::path::{Path, PathBuf};
use std::str::FromStr;

use lsp_types::Uri;

pub fn path_to_uri(path: &Path) -> Option<Uri> {
    let url = url::Url::from_file_path(path).ok()?;
    Uri::from_str(url.as_str()).ok()
}

pub fn uri_to_path(uri: &Uri) -> Option<PathBuf> {
    url::Url::parse(uri.as_str()).ok()?.to_file_path().ok()
}

/// The path of a `file://` URI given as text.
pub fn uri_str_to_path(uri: &str) -> Option<PathBuf> {
    url::Url::parse(uri).ok()?.to_file_path().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_paths_with_spaces() {
        let dir = std::env::temp_dir().join("my project dir").join("a b.rs");
        let uri = path_to_uri(&dir).unwrap();
        assert!(uri.as_str().starts_with("file:///"), "{}", uri.as_str());
        assert!(uri.as_str().contains("%20"));
        assert_eq!(uri_to_path(&uri).unwrap(), dir);
    }

    #[test]
    fn relative_paths_have_no_uri() {
        assert!(path_to_uri(Path::new("relative/x.rs")).is_none());
    }
}
