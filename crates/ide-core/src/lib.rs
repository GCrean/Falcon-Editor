//! GPUI-independent core of the IDE: text buffers, settings, workspace file tree.
pub mod buffer;
pub mod error;
pub mod filetree;
pub mod fold;
pub mod sandbox;
pub mod search;
pub mod settings;
pub mod text;
pub mod uitheme;

pub use buffer::{Buffer, Selection};
pub use error::{CoreError, Result};
pub use filetree::{FileTree, TreeEntry};
pub use settings::Settings;
