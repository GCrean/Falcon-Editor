//! Incremental parsing of the two streaming wire formats.
use serde_json::Value;

use crate::types::AgentError;

/// One decoded unit of a streamed response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    Thinking,
    Done,
    /// Keep-alive, comment, role-only chunk...
    Skip,
}

/// Splits a byte stream into lines. Bytes are buffered until `\n`, so a multi-byte UTF-8 character
/// split across network chunks is never corrupted.
#[derive(Default)]
pub struct LineBuffer {
    buf: Vec<u8>,
}

impl LineBuffer {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            lines.push(String::from_utf8_lossy(&line).trim_end_matches(['\n', '\r']).to_string());
        }
        lines
    }

    /// A final line that had no trailing newline.
    pub fn finish(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            return None;
        }
        let line = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).trim().to_string();
        (!line.is_empty()).then_some(line)
    }
}

fn error_text(v: &Value) -> Option<String> {
    let e = v.get("error")?;
    Some(match e {
        Value::String(s) => s.clone(),
        other => other.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| other.to_string()),
    })
}

/// Ollama `/api/chat` streams one JSON object per line.
pub fn parse_ollama_line(line: &str) -> Result<Piece, AgentError> {
    let line = line.trim();
    if line.is_empty() {
        return Ok(Piece::Skip);
    }
    let v: Value = serde_json::from_str(line).map_err(|e| AgentError::Protocol(format!("bad JSON line: {e}")))?;
    if let Some(e) = error_text(&v) {
        return Err(AgentError::Interrupted(e));
    }
    if v.get("done").and_then(Value::as_bool) == Some(true) {
        return Ok(Piece::Done);
    }
    let message = v.get("message");
    let content = message.and_then(|m| m.get("content")).and_then(Value::as_str).unwrap_or("");
    if !content.is_empty() {
        return Ok(Piece::Text(content.to_string()));
    }
    if message.and_then(|m| m.get("thinking")).and_then(Value::as_str).is_some_and(|t| !t.is_empty()) {
        return Ok(Piece::Thinking);
    }
    Ok(Piece::Skip)
}

/// OpenAI-style server-sent events: `data: {json}` lines and a final `data: [DONE]`.
pub fn parse_sse_line(line: &str) -> Result<Piece, AgentError> {
    let line = line.trim();
    let Some(data) = line.strip_prefix("data:") else { return Ok(Piece::Skip) };
    let data = data.trim();
    if data == "[DONE]" {
        return Ok(Piece::Done);
    }
    let v: Value = serde_json::from_str(data).map_err(|e| AgentError::Protocol(format!("bad SSE data: {e}")))?;
    if let Some(e) = error_text(&v) {
        return Err(AgentError::Interrupted(e));
    }
    let choice = v.get("choices").and_then(|c| c.get(0));
    let delta = choice.and_then(|c| c.get("delta"));
    let content = delta.and_then(|d| d.get("content")).and_then(Value::as_str).unwrap_or("");
    if !content.is_empty() {
        return Ok(Piece::Text(content.to_string()));
    }
    let reasoning = delta
        .and_then(|d| d.get("reasoning_content").or_else(|| d.get("reasoning")))
        .and_then(Value::as_str)
        .is_some_and(|t| !t.is_empty());
    if reasoning {
        return Ok(Piece::Thinking);
    }
    if choice.and_then(|c| c.get("finish_reason")).is_some_and(|f| !f.is_null()) {
        return Ok(Piece::Done);
    }
    Ok(Piece::Skip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_buffer_handles_split_utf8_and_missing_newline() {
        let mut lb = LineBuffer::default();
        let line = "{\"a\":\"h\u{e9}llo\"}\n".as_bytes();
        let split = line.iter().position(|b| *b == 0xc3).unwrap() + 1; // inside the 2-byte 'é'
        assert!(lb.feed(&line[..split]).is_empty());
        let out = lb.feed(&line[split..]);
        assert_eq!(out, vec!["{\"a\":\"h\u{e9}llo\"}".to_string()]);
        assert!(lb.feed(b"tail").is_empty());
        assert_eq!(lb.finish().as_deref(), Some("tail"));
        assert_eq!(lb.feed(b"a\r\nb\n"), vec!["a", "b"]);
    }

    #[test]
    fn ollama_lines() {
        assert_eq!(parse_ollama_line(r#"{"message":{"role":"assistant","content":"Hi"},"done":false}"#), Ok(Piece::Text("Hi".into())));
        assert_eq!(parse_ollama_line(r#"{"message":{"content":"","thinking":"hmm"},"done":false}"#), Ok(Piece::Thinking));
        assert_eq!(parse_ollama_line(r#"{"done":true,"done_reason":"stop"}"#), Ok(Piece::Done));
        assert_eq!(parse_ollama_line("  "), Ok(Piece::Skip));
        assert!(matches!(parse_ollama_line(r#"{"error":"model requires more memory"}"#), Err(AgentError::Interrupted(m)) if m.contains("memory")));
        assert!(matches!(parse_ollama_line("not json"), Err(AgentError::Protocol(_))));
    }

    #[test]
    fn sse_lines() {
        assert_eq!(parse_sse_line(r#"data: {"choices":[{"delta":{"content":"ab"}}]}"#), Ok(Piece::Text("ab".into())));
        assert_eq!(parse_sse_line(r#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#), Ok(Piece::Skip));
        assert_eq!(parse_sse_line(r#"data: {"choices":[{"delta":{"reasoning_content":"x"}}]}"#), Ok(Piece::Thinking));
        assert_eq!(parse_sse_line(r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#), Ok(Piece::Done));
        assert_eq!(parse_sse_line("data: [DONE]"), Ok(Piece::Done));
        assert_eq!(parse_sse_line(": keep-alive"), Ok(Piece::Skip));
        assert_eq!(parse_sse_line(""), Ok(Piece::Skip));
        assert!(matches!(parse_sse_line(r#"data: {"error":{"message":"overloaded"}}"#), Err(AgentError::Interrupted(m)) if m == "overloaded"));
    }
}
