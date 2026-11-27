use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{0} is not valid UTF-8 text")]
    NotUtf8(PathBuf),
    #[error("buffer has no file path")]
    NoPath,
    #[error("settings parse error: {0}")]
    SettingsParse(#[from] toml::de::Error),
    #[error("settings serialize error: {0}")]
    SettingsSerialize(#[from] toml::ser::Error),
    #[error("no user config directory available on this platform")]
    NoConfigDir,
}

pub type Result<T> = std::result::Result<T, CoreError>;

impl CoreError {
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        CoreError::Io { path: path.into(), source }
    }
}
