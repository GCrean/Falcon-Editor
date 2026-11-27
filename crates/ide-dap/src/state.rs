/// Where a debug session is in its lifecycle. Updated purely from protocol events, so it can be
/// unit-tested without a transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// `initialize` sent; waiting for the adapter's `initialized` event.
    Initializing,
    /// Breakpoints are being sent and `configurationDone` is pending.
    Configuring,
    Running,
    Stopped { thread_id: Option<i64>, reason: String },
    Terminated,
}

impl SessionState {
    pub fn is_active(&self) -> bool {
        !matches!(self, SessionState::Terminated)
    }

    pub fn is_stopped(&self) -> bool {
        matches!(self, SessionState::Stopped { .. })
    }

    /// State after an adapter event, or `None` if the event does not change it.
    pub fn after_event(&self, event: &str, body: &serde_json::Value) -> Option<SessionState> {
        if *self == SessionState::Terminated {
            return None;
        }
        match event {
            "initialized" => Some(SessionState::Configuring),
            "stopped" => Some(SessionState::Stopped {
                thread_id: body.get("threadId").and_then(|v| v.as_i64()),
                reason: body.get("reason").and_then(|v| v.as_str()).unwrap_or("pause").to_string(),
            }),
            "continued" => Some(SessionState::Running),
            "terminated" | "exited" => Some(SessionState::Terminated),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn follows_the_event_sequence() {
        let s = SessionState::Initializing;
        let s = s.after_event("initialized", &json!({})).unwrap();
        assert_eq!(s, SessionState::Configuring);
        let s = s.after_event("stopped", &json!({"reason":"breakpoint","threadId":3})).unwrap();
        assert_eq!(s, SessionState::Stopped { thread_id: Some(3), reason: "breakpoint".into() });
        assert!(s.is_stopped());
        let s = s.after_event("continued", &json!({})).unwrap();
        assert_eq!(s, SessionState::Running);
        assert_eq!(s.after_event("output", &json!({})), None);
        let s = s.after_event("terminated", &json!({})).unwrap();
        assert!(!s.is_active());
        assert_eq!(s.after_event("stopped", &json!({})), None, "terminated is final");
    }
}
