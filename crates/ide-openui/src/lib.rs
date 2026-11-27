//! OpenUI Lang for the coding agent: a parser for the language models write, the component library
//! that defines what they may use, the system prompt that teaches it, and the resolver that turns a
//! (possibly half-streamed) answer into a tree a GUI can render. GUI-independent.
mod lang;
mod spec;
mod tree;

pub use lang::{parse, Expr, Parsed, Statement};
pub use spec::{lookup, system_prompt, Component, COMPONENTS};
pub use tree::{build, format_number, parse_tree, Node, Tree, Value};

/// Code-fence tags that mark a block as OpenUI Lang.
pub const FENCE_TAGS: [&str; 3] = ["openui", "openui-lang", "oui"];

/// Whether a fenced block's language tag is OpenUI Lang.
pub fn is_openui_tag(lang: &str) -> bool {
    FENCE_TAGS.iter().any(|t| lang.trim().eq_ignore_ascii_case(t))
}
