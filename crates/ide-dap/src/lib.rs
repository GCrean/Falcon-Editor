//! Debug Adapter Protocol client: session lifecycle, breakpoints, execution control, stack frames,
//! variables and output events. Independent of any GUI code.
mod client;
mod state;
mod types;

pub use client::{DapClient, DapError, DapEvent, SessionRequest, StartConfig};
pub use state::SessionState;
pub use types::{Breakpoint, Scope, StackFrame, Thread, Variable};
