//! File > Print: renders the active file as syntax-highlighted HTML and opens it in the default
//! browser, which shows the print dialog (it can also save a PDF). GPUI has no printing API.
use std::path::Path;
use std::sync::Arc;

use ide_syntax::GrammarSet;

use super::*;
use crate::syntax_store::SyntaxStore;

use crate::widgets::file_url;

impl Workspace {
    pub(super) fn print_active(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return self.set_status("Open a file to print it", true, cx);
        };
        let (text, path, title) = {
            let ed = editor.read(cx);
            (ed.text(), ed.buffer.path().map(Path::to_path_buf), ed.title())
        };
        let set: Arc<GrammarSet> = SyntaxStore::get(cx).map(|(s, _)| s).unwrap_or_else(|| Arc::new(GrammarSet::empty()));
        let page = std::env::temp_dir().join(format!("falcon-print-{}.html", std::process::id()));
        self.set_status(format!("Preparing {title} for printing..."), false, cx);
        let work = {
            let (page, title) = (page.clone(), title.clone());
            cx.background_executor().spawn(async move {
                let html = ide_syntax::highlighted_html(&set, path.as_deref(), &title, &text, true);
                std::fs::write(&page, html)
            })
        };
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            this.update(cx, |this, cx| match outcome {
                Ok(()) => {
                    cx.open_url(&file_url(&page));
                    this.set_status(format!("Opened {title} in your browser: use its print dialog (or Save as PDF)"), false, cx);
                }
                Err(e) => this.set_status(format!("Could not prepare {title} for printing: {e}"), true, cx),
            })
            .ok();
        })
        .detach();
    }
}
