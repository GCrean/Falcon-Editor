use std::path::PathBuf;

use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Thread {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub name: Option<String>,
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub source_reference: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackFrame {
    pub id: i64,
    pub name: String,
    pub source: Option<Source>,
    /// 1-based, as sent by the adapter (we advertise `linesStartAt1`).
    #[serde(default)]
    pub line: u32,
    #[serde(default)]
    pub column: u32,
}

impl StackFrame {
    pub fn path(&self) -> Option<&std::path::Path> {
        self.source.as_ref()?.path.as_deref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
    pub name: String,
    pub variables_reference: i64,
    #[serde(default)]
    pub expensive: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Variable {
    pub name: String,
    pub value: String,
    #[serde(default, rename = "type")]
    pub type_name: Option<String>,
    /// Non-zero when the variable has children that can be fetched.
    #[serde(default)]
    pub variables_reference: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Breakpoint {
    #[serde(default)]
    pub verified: bool,
    pub line: Option<u32>,
    pub message: Option<String>,
}
