//! Per-file-type actions: TOML config files (one per file type), `{placeholder}` templating and a
//! non-blocking process runner. GPUI-independent so it can be unit-tested.
mod config;
mod edit;
mod runner;
mod template;

pub use config::{file_name_for, rename_legacy_files};
pub use config::{action_dirs, BspSpec, PspSpec, ActionDef, ActionSet, DapSpec, FileTypeActions, LspSpec, ServerDef};
pub use edit::{remove_table, set_table_enabled, upsert_table};
pub use runner::{spawn, RunEvent, RunHandle, RunSpec, Stream};
pub use template::{expand, project_root, TemplateContext, TemplateError};
