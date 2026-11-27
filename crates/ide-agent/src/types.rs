use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
}

impl Message {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self { role, content: content.into() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ApiKind {
    /// Ollama's native `/api/chat` (newline-delimited JSON).
    #[default]
    Ollama,
    /// OpenAI-compatible `/v1/chat/completions` (server-sent events). Also served by Ollama, LM Studio, llama.cpp...
    OpenAi,
}

impl ApiKind {
    /// Parse the settings value; anything unknown falls back to Ollama.
    pub fn from_setting(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "openai" | "openai-compatible" => ApiKind::OpenAi,
            _ => ApiKind::Ollama,
        }
    }

    pub fn as_setting(self) -> &'static str {
        match self {
            ApiKind::Ollama => "ollama",
            ApiKind::OpenAi => "openai",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub base_url: String,
    pub kind: ApiKind,
    pub api_key: Option<String>,
}

/// Trim the address and add a scheme when none was typed: `http` for this machine and private
/// networks, `https` for everything else. `http://` and `https://` addresses are kept as typed.
fn with_scheme(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    if url.is_empty() || url.contains("://") {
        return url.to_string();
    }
    let host = url.split(['/', ':']).next().unwrap_or("");
    let local = host == "localhost"
        || host.starts_with("127.")
        || host.starts_with("10.")
        || host.starts_with("192.168.")
        || host.ends_with(".local")
        || host.strip_prefix("172.").and_then(|r| r.split('.').next()?.parse::<u8>().ok()).is_some_and(|n| (16..=31).contains(&n));
    format!("{}://{url}", if local { "http" } else { "https" })
}

impl Endpoint {
    pub fn new(base_url: &str, kind: ApiKind, api_key: &str) -> Self {
        let key = api_key.trim();
        Self { base_url: with_scheme(base_url), kind, api_key: (!key.is_empty()).then(|| key.to_string()) }
    }

    /// Full URL for `path` (`chat` or `models`) under this endpoint's API style.
    pub fn url(&self, path: &str) -> String {
        match (self.kind, path) {
            (ApiKind::Ollama, "chat") => format!("{}/api/chat", self.base_url),
            (ApiKind::Ollama, _) => format!("{}/api/tags", self.base_url),
            (ApiKind::OpenAi, p) => {
                let p = if p == "chat" { "chat/completions" } else { p };
                if self.base_url.ends_with("/v1") {
                    format!("{}/{p}", self.base_url)
                } else {
                    format!("{}/v1/{p}", self.base_url)
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChatRequest {
    pub endpoint: Endpoint,
    pub model: String,
    pub messages: Vec<Message>,
    pub temperature: f32,
    /// Context window to request (Ollama `num_ctx`).
    pub context_window: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AgentError {
    #[error("Cannot reach the model server at {url}. Is it running? (for Ollama, start it with `ollama serve`)")]
    Offline { url: String },
    #[error("The model server at {url} did not respond in time")]
    Timeout { url: String },
    #[error("Model '{model}' was not found on the server. Pull it (for Ollama: `ollama pull {model}`) or choose another model.")]
    ModelNotFound { model: String },
    #[error("The server returned HTTP {status}: {body}")]
    Http { status: u16, body: String },
    #[error("Unexpected response from the server: {0}")]
    Protocol(String),
    #[error("The connection was lost mid-response: {0}")]
    Interrupted(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatEvent {
    /// Part of the visible answer.
    Delta(String),
    /// The model is emitting hidden reasoning (not part of the answer).
    Thinking,
    Done,
    Error(AgentError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_follow_the_api_style() {
        let o = Endpoint::new(" http://localhost:11434/ ", ApiKind::Ollama, "");
        assert_eq!(o.url("chat"), "http://localhost:11434/api/chat");
        assert_eq!(o.url("models"), "http://localhost:11434/api/tags");
        let a = Endpoint::new("http://localhost:1234", ApiKind::OpenAi, "  ");
        assert_eq!(a.url("chat"), "http://localhost:1234/v1/chat/completions");
        assert_eq!(Endpoint::new("api.example.com/v1/", ApiKind::OpenAi, "").base_url, "https://api.example.com/v1");
        assert_eq!(Endpoint::new("https://x.io:8443", ApiKind::OpenAi, "").base_url, "https://x.io:8443");
        assert_eq!(Endpoint::new("192.168.1.5:11434", ApiKind::Ollama, "").base_url, "http://192.168.1.5:11434");
        assert!(a.api_key.is_none());
        let b = Endpoint::new("http://h/v1/", ApiKind::OpenAi, "k");
        assert_eq!(b.url("models"), "http://h/v1/models");
        assert_eq!(b.api_key.as_deref(), Some("k"));
        assert_eq!(ApiKind::from_setting("OpenAI"), ApiKind::OpenAi);
        assert_eq!(ApiKind::from_setting("whatever"), ApiKind::Ollama);
    }
}
