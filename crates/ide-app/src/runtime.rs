//! Bridge between GPUI's executor and a Tokio runtime used for I/O, LSP, DAP, MCP and LLM work.
use std::future::Future;
use std::sync::Arc;

use anyhow::Context as _;
use gpui::{App, Global, Task};

pub struct Tokio(Arc<tokio::runtime::Runtime>);

impl Global for Tokio {}

pub fn init(cx: &mut App) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("ide-tokio")
        .build()
        .context("failed to start the Tokio runtime")?;
    cx.set_global(Tokio(Arc::new(rt)));
    Ok(())
}

pub fn handle(cx: &App) -> tokio::runtime::Handle {
    cx.global::<Tokio>().0.handle().clone()
}

/// Run `fut` on the Tokio runtime; the returned task can be awaited from GPUI contexts.
pub fn spawn<R: Send + 'static>(
    cx: &App,
    fut: impl Future<Output = R> + Send + 'static,
) -> Task<anyhow::Result<R>> {
    let join = handle(cx).spawn(fut);
    cx.background_executor().spawn(async move { join.await.context("background task failed") })
}
