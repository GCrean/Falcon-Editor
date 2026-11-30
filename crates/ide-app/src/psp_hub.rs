//! Owns preview-server (PSP) processes: starts the ones configured in the action files when a
//! matching file opens and the ones the workspace announces in `.psp/`, asks which preview targets
//! show a document, tells the servers about edits (with a rising revision for every change) and
//! renders the active document's target, dropping answers that are already out of date.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, Image, ImageFormat};
use ide_core::settings::PspServerConfig;
use ide_psp::{ClientState, ConnectionFile, Diagnostic, Format, Frame, FrameContent, LogLevel, PreviewTarget, PspClient, PspError, PspEvent, Viewport};
use ide_transport::{Connection, ProcessSpec};
use tokio::sync::mpsc;

use crate::html_view;
use crate::runtime;
use crate::settings_store::SettingsStore;

const MAX_LOG_LINES: usize = 500;
/// The shortest pause after an edit before a render is requested.
const MIN_DEBOUNCE: Duration = Duration::from_millis(60);
const CLIENT_FORMATS: [Format; 4] = [Format::Html, Format::Svg, Format::Png, Format::Rgba];

#[derive(Clone, PartialEq)]
enum Source {
    /// A `[psp]` table in an action file.
    Configured(PspServerConfig),
    /// A connection file in the workspace's `.psp` folder.
    Announced(ConnectionFile),
}

impl Source {
    fn name(&self) -> String {
        match self {
            Source::Configured(c) => c.name.clone(),
            Source::Announced(f) => f.name.clone(),
        }
    }

    /// How to reach the server: its stdio, a TCP port or a socket / named pipe.
    fn endpoint(&self) -> Endpoint {
        match self {
            Source::Configured(c) if c.port.is_some() => Endpoint::Tcp(c.port.unwrap_or_default()),
            Source::Configured(c) if !c.pipe.is_empty() => Endpoint::Pipe(c.pipe.clone()),
            _ => Endpoint::Stdio,
        }
    }

    fn process(&self, root: &Path) -> ProcessSpec {
        match self {
            Source::Configured(c) => {
                let port = c.port.map(|p| p.to_string()).unwrap_or_default();
                let args = c.args.iter().map(|a| a.replace("{port}", &port).replace("{pipe}", &c.pipe)).collect();
                ProcessSpec { command: c.command.clone(), args, env: c.env.clone(), cwd: Some(root.to_path_buf()) }
            }
            Source::Announced(f) => ProcessSpec { command: f.argv[0].clone(), args: f.argv[1..].to_vec(), env: Default::default(), cwd: Some(root.to_path_buf()) },
        }
    }

    fn preferred_format(&self) -> Option<Format> {
        match self {
            Source::Configured(c) => Format::parse(&c.format),
            Source::Announced(_) => None,
        }
    }
}

enum Endpoint {
    Stdio,
    Tcp(u16),
    Pipe(String),
}

enum SlotState {
    Starting,
    Ready(Arc<PspClient>),
    Failed(String),
}

struct Slot {
    source: Source,
    state: SlotState,
}

/// A preview target of a document and the server that owns it.
#[derive(Clone)]
struct DocTarget {
    slot: String,
    target: PreviewTarget,
}

struct Doc {
    text: String,
    /// Rises with every edit; renders carry it so late answers can be told from current ones.
    revision: u64,
    targets: Vec<DocTarget>,
}

/// What the preview shows.
pub enum Body {
    Image(Arc<Image>),
    Html(Arc<html_view::Doc>),
    /// A frame this client cannot show.
    Unsupported(String),
}

pub struct Shown {
    pub body: Body,
    pub width: u32,
    pub height: u32,
    /// The page's HTML, kept so it can be opened in a browser, and the file the server wrote it to.
    pub html_source: Option<String>,
    pub html_file: Option<PathBuf>,
    /// Identifies the page (source and file) so the web view only reloads when it changed.
    pub html_key: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RenderStatus {
    Idle,
    Rendering,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct LogLine {
    pub level: LogLevel,
    pub text: String,
}

pub struct PspHub {
    slots: HashMap<String, Slot>,
    docs: HashMap<PathBuf, Doc>,
    workspace_root: PathBuf,
    /// Diagnostics published by preview servers, by file.
    pub diagnostics: HashMap<PathBuf, Vec<Diagnostic>>,
    pub log: Vec<LogLine>,
    /// The file the preview shows, and which of its targets.
    pub active: Option<PathBuf>,
    pub selected: usize,
    pub visible: bool,
    pub status: RenderStatus,
    pub shown: Option<Shown>,
    /// Revision of the newest frame accepted for the shown target.
    accepted: u64,
    shown_target: Option<String>,
    viewport: (u32, u32),
    /// The window's scale factor (device pixels per logical pixel).
    scale: f32,
    render_gen: u64,
    /// Target queries sent to servers and not answered yet.
    pending_queries: usize,
}

/// The slot name and target id of the editor's own renderer (no server behind it).
const BUILTIN_SLOT: &str = "(built-in)";
const BUILTIN_ID: &str = "built-in";

/// What the embedded web view can show by itself.
#[derive(Clone, Copy, PartialEq, Debug)]
enum BuiltinKind {
    Html,
    Svg,
    Raster(ImageFormat),
}

fn builtin_kind(ext: &str) -> Option<BuiltinKind> {
    Some(match ext {
        "html" | "htm" | "xhtml" => BuiltinKind::Html,
        "svg" => BuiltinKind::Svg,
        "png" => BuiltinKind::Raster(ImageFormat::Png),
        "jpg" | "jpeg" => BuiltinKind::Raster(ImageFormat::Jpeg),
        "gif" => BuiltinKind::Raster(ImageFormat::Gif),
        "webp" => BuiltinKind::Raster(ImageFormat::Webp),
        "bmp" => BuiltinKind::Raster(ImageFormat::Bmp),
        "tif" | "tiff" => BuiltinKind::Raster(ImageFormat::Tiff),
        _ => return None,
    })
}

/// Whether the editor's own renderer can show `path` (HTML, SVG, common picture formats).
pub fn builtin_supports(path: &Path) -> bool {
    builtin_kind(&ext_of(path)).is_some()
}

fn ext_of(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn slot_key(name: &str) -> String {
    name.to_string()
}

/// `light` or `dark`, from the brightness of the interface background.
fn theme_name() -> &'static str {
    let bg = crate::theme::BG();
    let (r, g, b) = ((bg >> 16) & 0xff, (bg >> 8) & 0xff, bg & 0xff);
    if (r * 299 + g * 587 + b * 114) / 1000 > 128 { "light" } else { "dark" }
}

/// The picture or page a frame turns into. `previous` is the page shown before, which an HTML patch changes.
fn prepare(frame: &Frame, previous: Option<&str>) -> (Body, Option<String>) {
    match &frame.content {
        FrameContent::Svg { content } => {
            let bytes = crate::icon_theme::fix_svg_colors(content.clone().into_bytes());
            (Body::Image(Arc::new(Image::from_bytes(ImageFormat::Svg, bytes))), None)
        }
        FrameContent::Png { bytes } => (Body::Image(Arc::new(Image::from_bytes(ImageFormat::Png, bytes.clone()))), None),
        FrameContent::Rgba { width, height, pixels } => {
            let png = ide_psp::rgba_to_png(*width, *height, pixels);
            (Body::Image(Arc::new(Image::from_bytes(ImageFormat::Png, png))), None)
        }
        FrameContent::Html { mode, content, styles, patches, file } => {
            let page = match mode {
                ide_psp::HtmlMode::Patch => match previous {
                    Some(base) => ide_psp::apply_patches(&ide_psp::compose_html(ide_psp::HtmlMode::Full, base, styles), patches),
                    None => Err("there is no page to patch yet".to_string()),
                },
                mode => Ok(ide_psp::compose_html(*mode, content, styles)),
            };
            match page {
                Ok(page) => {
                    let base = file.as_ref().and_then(|f| f.parent().map(Path::to_path_buf));
                    (Body::Html(Arc::new(html_view::Doc::new(&page, base))), Some(page))
                }
                Err(e) => (Body::Unsupported(format!("The server sent an HTML patch that cannot be applied: {e}")), None),
            }
        }
    }
}

impl PspHub {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            slots: HashMap::new(),
            docs: HashMap::new(),
            workspace_root,
            diagnostics: HashMap::new(),
            log: Vec::new(),
            active: None,
            selected: 0,
            visible: false,
            status: RenderStatus::Idle,
            shown: None,
            accepted: 0,
            shown_target: None,
            viewport: (480, 700),
            scale: 1.0,
            render_gen: 0,
            pending_queries: 0,
        }
    }

    pub fn set_workspace_root(&mut self, root: PathBuf) {
        self.workspace_root = root;
    }

    fn push_log(&mut self, level: LogLevel, text: impl Into<String>) {
        self.log.push(LogLine { level, text: text.into() });
        if self.log.len() > MAX_LOG_LINES {
            let excess = self.log.len() - MAX_LOG_LINES;
            self.log.drain(..excess);
        }
    }

    pub fn has_servers(&self) -> bool {
        !self.slots.is_empty()
    }

    /// A server announced by the project (`.psp/`) is running; it may preview any file.
    pub fn has_announced(&self) -> bool {
        self.slots.values().any(|s| matches!(s.source, Source::Announced(_)))
    }

    /// Whether some preview server shows the active file.
    pub fn can_preview_active(&self) -> bool {
        !self.active_targets().is_empty()
    }

    /// Whether the answer of `can_preview_active` is final: no server is starting and no target query is
    /// still on its way.
    pub fn settled(&self) -> bool {
        self.pending_queries == 0 && !self.starting()
    }

    /// Whether the active file has at least one preview target.
    pub fn active_targets(&self) -> Vec<PreviewTarget> {
        self.active.as_ref().and_then(|p| self.docs.get(p)).map(|d| d.targets.iter().map(|t| t.target.clone()).collect()).unwrap_or_default()
    }

    /// Statuses of servers that failed, for the preview's message.
    pub fn failure(&self) -> Option<String> {
        self.slots.values().find_map(|s| if let SlotState::Failed(e) = &s.state { Some(format!("{}: {e}", s.source.name())) } else { None })
    }

    pub fn starting(&self) -> bool {
        self.slots.values().any(|s| matches!(s.state, SlotState::Starting))
    }

    // ---- finding servers ----

    pub fn discover_workspace(&mut self, cx: &mut Context<Self>) {
        let (files, problems) = ide_psp::discover(&self.workspace_root);
        for p in problems {
            self.push_log(LogLevel::Warning, p);
        }
        for file in files {
            let key = slot_key(&file.name);
            self.ensure_server(key, Source::Announced(file), cx);
        }
        cx.notify();
    }

    /// Servers that may preview `path`: the configured one for its extension, and every announced one.
    fn start_for(&mut self, path: &Path, cx: &mut Context<Self>) {
        let ext = ext_of(path);
        let for_ext = |c: &&PspServerConfig| c.enabled && c.extensions.iter().any(|e| e.trim().trim_start_matches('.').eq_ignore_ascii_case(&ext));
        // `internal = true`: the editor's own renderer is a target of the file, with no server behind it.
        let builtin = builtin_kind(&ext).is_some() && SettingsStore::get(cx).psp.iter().filter(for_ext).any(|c| c.internal);
        if let Some(doc) = self.docs.get_mut(path) {
            let has = doc.targets.iter().any(|t| t.slot == BUILTIN_SLOT);
            if builtin && !has {
                let target = PreviewTarget { id: BUILTIN_ID.into(), name: "Built-in".into(), source: Some(path.to_path_buf()), related: Vec::new(), formats: Vec::new(), viewport: None };
                doc.targets.insert(0, DocTarget { slot: BUILTIN_SLOT.into(), target });
                if self.active.as_deref() == Some(path) {
                    self.schedule_render(cx);
                }
            } else if !builtin && has {
                doc.targets.retain(|t| t.slot != BUILTIN_SLOT);
            }
        }
        let config = SettingsStore::get(cx).psp.iter().filter(for_ext).find(|c| !c.command.trim().is_empty()).cloned();
        if let Some(config) = config {
            let key = slot_key(&config.name);
            self.ensure_server(key, Source::Configured(config), cx);
        }
    }

    // ---- documents ----

    pub fn open_document(&mut self, path: &Path, text: String, cx: &mut Context<Self>) {
        self.docs.insert(path.to_path_buf(), Doc { text, revision: 1, targets: Vec::new() });
        self.start_for(path, cx);
        let keys: Vec<String> = self.slots.keys().cloned().collect();
        for key in keys {
            self.query_targets(path, &key, cx);
        }
    }

    pub fn update_document(&mut self, path: &Path, text: String, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get_mut(path) else { return };
        if doc.text == text {
            return;
        }
        doc.text = text;
        doc.revision += 1;
        let revision = doc.revision;
        let sends: Vec<(String, String)> = doc.targets.iter().map(|t| (t.slot.clone(), t.target.id.clone())).collect();
        let text = doc.text.clone();
        let viewport = self.viewport_value();
        for (slot, target) in sends {
            if let Some(SlotState::Ready(client)) = self.slots.get(&slot).map(|s| &s.state) {
                if let Err(e) = client.did_change(&target, path, revision, Some(&text), Some(&viewport)) {
                    tracing::warn!("preview/didChange failed: {e}");
                }
            }
        }
        if self.active.as_deref() == Some(path) {
            self.schedule_render(cx);
        }
    }

    /// A file was saved: documents whose preview targets list it as a related file (an image, a style
    /// sheet...) are told with `changedUris` so the server renders them again.
    pub fn asset_saved(&mut self, saved: &Path, cx: &mut Context<Self>) {
        let mut notified = Vec::new();
        let viewport = self.viewport_value();
        for (path, doc) in &self.docs {
            if path == saved {
                continue;
            }
            for t in &doc.targets {
                let related = t.target.related.iter().any(|u| ide_lsp::uri_str_to_path(u).is_some_and(|p| p == saved));
                if !related {
                    continue;
                }
                if let Some(SlotState::Ready(client)) = self.slots.get(&t.slot).map(|s| &s.state) {
                    if let Err(e) = client.assets_changed(&t.target.id, path, doc.revision, &[saved.to_path_buf()], Some(&viewport)) {
                        tracing::warn!("preview/didChange failed: {e}");
                    } else {
                        notified.push(path.clone());
                    }
                }
            }
        }
        if self.active.as_ref().is_some_and(|a| notified.contains(a)) {
            self.schedule_render(cx);
        }
    }

    pub fn close_document(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.docs.remove(path);
        if self.diagnostics.remove(path).is_some() {
            cx.notify();
        }
        if self.active.as_deref() == Some(path) {
            self.set_active(None, cx);
        }
    }

    // ---- what is previewed ----

    /// The file the preview follows (the active editor).
    pub fn set_active(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.active == path {
            return;
        }
        self.active = path;
        self.selected = 0;
        self.shown = None;
        self.shown_target = None;
        self.accepted = 0;
        self.status = RenderStatus::Idle;
        self.schedule_render(cx);
        cx.notify();
    }

    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.visible = visible;
        if visible {
            self.schedule_render(cx);
        }
        cx.notify();
    }

    /// The size the preview has on screen; a render is repeated when it changed noticeably.
    pub fn set_viewport(&mut self, width: u32, height: u32, cx: &mut Context<Self>) {
        let (w, h) = self.viewport;
        if w.abs_diff(width) >= 24 || h.abs_diff(height) >= 24 {
            self.viewport = (width, height);
            if self.visible {
                self.schedule_render(cx);
            }
        }
    }

    /// The window's scale factor; a render is repeated when it changed.
    pub fn set_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        if (self.scale - scale).abs() > 0.01 {
            self.scale = scale;
            if self.visible {
                self.schedule_render(cx);
            }
        }
    }

    fn viewport_value(&self) -> Viewport {
        Viewport { width: self.viewport.0, height: self.viewport.1, scale: self.scale, dpi: Some((96.0 * self.scale).round() as u32), theme: Some(theme_name().to_string()) }
    }

    // ---- rendering ----

    fn selected_target(&self) -> Option<(DocTarget, u64)> {
        let path = self.active.as_ref()?;
        let doc = self.docs.get(path)?;
        let t = doc.targets.get(self.selected.min(doc.targets.len().saturating_sub(1)))?.clone();
        Some((t, doc.revision))
    }

    /// Ask for a render once edits have settled (the server's `debounceMs`, at least a moment).
    fn schedule_render(&mut self, cx: &mut Context<Self>) {
        if !self.visible || self.active.is_none() {
            return;
        }
        self.render_gen += 1;
        let generation = self.render_gen;
        let debounce = self
            .selected_target()
            .and_then(|(t, _)| self.slots.get(&t.slot).and_then(|s| if let SlotState::Ready(c) = &s.state { Some(Duration::from_millis(c.info.debounce_ms)) } else { None }))
            .unwrap_or_default()
            .max(MIN_DEBOUNCE);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(debounce).await;
            this.update(cx, |hub, cx| {
                if hub.render_gen == generation {
                    hub.render_now(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn render_now(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let Some((target, revision)) = self.selected_target() else {
            return;
        };
        if target.slot == BUILTIN_SLOT {
            // Only the built-in renderer needs the text itself.
            let text = self.active.as_ref().and_then(|p| self.docs.get(p)).map(|d| d.text.clone()).unwrap_or_default();
            return self.render_builtin(revision, text, cx);
        }
        let Some(slot) = self.slots.get(&target.slot) else { return };
        let SlotState::Ready(client) = &slot.state else { return };
        let Some(format) = ide_psp::choose_format(slot.source.preferred_format(), &target.target.formats, &client.info.formats, &CLIENT_FORMATS) else {
            self.status = RenderStatus::Failed("The server offers no format this editor can show (html, svg, png, rgba).".into());
            cx.notify();
            return;
        };
        let client = client.clone();
        let viewport = target.target.viewport.clone().map(|v| Viewport { width: self.viewport.0, height: self.viewport.1, scale: self.scale, dpi: Some((96.0 * self.scale).round() as u32), ..v }).unwrap_or_else(|| self.viewport_value());
        let viewport = Viewport { theme: Some(theme_name().to_string()), ..viewport };
        let id = target.target.id.clone();
        let task_id = id.clone();
        self.status = RenderStatus::Rendering;
        let task = runtime::spawn(cx, async move { client.render(&task_id, revision, format, &viewport).await });
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(r) => r,
                Err(e) => Err(PspError::Protocol(e.to_string())),
            };
            this.update(cx, |hub, cx| hub.on_rendered(&id, revision, result, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// Show the active file with the editor's own renderer: pages and SVG from the editor text, pictures
    /// from the file.
    fn render_builtin(&mut self, revision: u64, text: String, cx: &mut Context<Self>) {
        let Some(path) = self.active.clone() else { return };
        let Some(kind) = builtin_kind(&ext_of(&path)) else { return };
        let frame = |content: FrameContent, format: Format| Frame { target_id: BUILTIN_ID.into(), revision, format, width: 0, height: 0, render_time_ms: None, damaged: Vec::new(), content };
        match kind {
            BuiltinKind::Html => {
                let content = FrameContent::Html { mode: ide_psp::HtmlMode::Full, content: text, styles: Vec::new(), patches: Vec::new(), file: Some(path) };
                self.accept(frame(content, Format::Html));
                cx.notify();
            }
            BuiltinKind::Svg => {
                self.accept(frame(FrameContent::Svg { content: text }, Format::Svg));
                cx.notify();
            }
            BuiltinKind::Raster(format) => {
                self.status = RenderStatus::Rendering;
                let file = path.clone();
                let read = runtime::spawn(cx, async move { tokio::fs::read(&file).await });
                cx.spawn(async move |this, cx| {
                    let result = match read.await {
                        Ok(Ok(bytes)) => Ok(bytes),
                        Ok(Err(e)) => Err(e.to_string()),
                        Err(e) => Err(e.to_string()),
                    };
                    this.update(cx, |hub, cx| {
                        // A newer file or revision took over meanwhile.
                        if hub.active.as_deref() != Some(path.as_path()) || hub.selected_target().is_none_or(|(t, r)| t.slot != BUILTIN_SLOT || r != revision) {
                            return;
                        }
                        match result {
                            Ok(bytes) => {
                                hub.shown = Some(Shown { body: Body::Image(Arc::new(Image::from_bytes(format, bytes))), width: 0, height: 0, html_source: None, html_file: None, html_key: 0 });
                                hub.shown_target = Some(BUILTIN_ID.into());
                                hub.accepted = revision;
                                hub.status = RenderStatus::Idle;
                            }
                            Err(e) => hub.status = RenderStatus::Failed(format!("Could not read the file: {e}")),
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
                cx.notify();
            }
        }
    }

    fn on_rendered(&mut self, target_id: &str, revision: u64, result: Result<Frame, PspError>, cx: &mut Context<Self>) {
        let still_current = self.selected_target().is_some_and(|(t, _)| t.target.id == target_id);
        match result {
            Ok(frame) => {
                if still_current {
                    self.accept(frame);
                }
            }
            // A newer render took over.
            Err(PspError::Cancelled) => return,
            Err(e) => {
                if still_current {
                    self.push_log(LogLevel::Error, format!("Render of revision {revision} failed: {e}"));
                    self.status = RenderStatus::Failed(e.to_string());
                }
            }
        }
        cx.notify();
    }

    /// Show `frame` unless a newer revision of the same target is already shown.
    fn accept(&mut self, frame: Frame) {
        if self.shown_target.as_deref() == Some(frame.target_id.as_str()) && frame.revision < self.accepted {
            return;
        }
        let previous = if self.shown_target.as_deref() == Some(frame.target_id.as_str()) { self.shown.as_ref().and_then(|s| s.html_source.clone()) } else { None };
        let (body, html_source) = prepare(&frame, previous.as_deref());
        self.accepted = frame.revision;
        self.shown_target = Some(frame.target_id.clone());
        let html_file = match &frame.content {
            FrameContent::Html { file, .. } => file.clone(),
            _ => None,
        };
        let html_key = html_source
            .as_ref()
            .map(|html| {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                (html_file.as_ref(), html).hash(&mut hasher);
                hasher.finish()
            })
            .unwrap_or(0);
        self.shown = Some(Shown { body, width: frame.width, height: frame.height, html_source, html_file, html_key });
        self.status = RenderStatus::Idle;
    }

    // ---- lifecycle ----

    fn ensure_server(&mut self, key: String, source: Source, cx: &mut Context<Self>) {
        if self.slots.get(&key).is_some_and(|s| s.source == source) {
            return;
        }
        if let Some(old) = self.slots.remove(&key) {
            Self::shutdown_slot(old, cx);
        }
        self.slots.insert(key.clone(), Slot { source: source.clone(), state: SlotState::Starting });
        self.push_log(LogLevel::Info, format!("Starting preview server {}", source.name()));

        let (tx, mut rx) = mpsc::unbounded_channel();
        let spec = source.process(&self.workspace_root);
        let endpoint = source.endpoint();
        let root = self.workspace_root.clone();
        let start = runtime::spawn(cx, async move {
            let conn = match endpoint {
                Endpoint::Stdio => Connection::spawn_process(&spec),
                Endpoint::Tcp(port) => Connection::spawn_and_connect(Some(&spec), "127.0.0.1", port, Duration::from_secs(20)).await,
                Endpoint::Pipe(path) => Connection::spawn_and_connect_pipe(Some(&spec), &path, Duration::from_secs(20)).await,
            }
            .map_err(|e| e.to_string())?;
            PspClient::start(conn, &root, tx).await.map_err(|e| e.to_string())
        });
        let event_key = key.clone();
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
                if this.update(cx, |hub, cx| hub.on_event(&event_key, event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = match start.await {
                Ok(r) => r,
                Err(e) => Err(e.to_string()),
            };
            this.update(cx, |hub, cx| hub.on_started(&key, result, cx)).ok();
        })
        .detach();
    }

    fn on_started(&mut self, key: &str, result: Result<Arc<PspClient>, String>, cx: &mut Context<Self>) {
        let Some(slot) = self.slots.get_mut(key) else {
            if let Ok(client) = result {
                runtime::spawn(cx, async move { client.shutdown().await }).detach();
            }
            return;
        };
        let name = slot.source.name();
        match result {
            Ok(client) => {
                slot.state = SlotState::Ready(client);
                self.push_log(LogLevel::Info, format!("{name} is ready"));
                let paths: Vec<PathBuf> = self.docs.keys().cloned().collect();
                for p in paths {
                    self.query_targets(&p, key, cx);
                }
            }
            Err(e) => {
                slot.state = SlotState::Failed(e.clone());
                self.push_log(LogLevel::Error, format!("{name}: {e}"));
            }
        }
        cx.notify();
    }

    /// Ask a ready server which targets show `path`.
    fn query_targets(&mut self, path: &Path, key: &str, cx: &mut Context<Self>) {
        let Some(SlotState::Ready(client)) = self.slots.get(key).map(|s| &s.state) else { return };
        let client = client.clone();
        let (path_buf, key) = (path.to_path_buf(), key.to_string());
        let ask = path_buf.clone();
        self.pending_queries += 1;
        let task = runtime::spawn(cx, async move { client.targets_for_document(&ask).await.map_err(|e| e.to_string()) });
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(r) => r,
                Err(e) => Err(e.to_string()),
            };
            this.update(cx, |hub, cx| hub.on_targets(&path_buf, &key, result, cx)).ok();
        })
        .detach();
    }

    fn on_targets(&mut self, path: &Path, key: &str, result: Result<Vec<PreviewTarget>, String>, cx: &mut Context<Self>) {
        self.pending_queries = self.pending_queries.saturating_sub(1);
        match result {
            Ok(targets) => {
                let Some(doc) = self.docs.get_mut(path) else {
                    cx.notify();
                    return;
                };
                doc.targets.retain(|t| t.slot != key);
                doc.targets.extend(targets.into_iter().map(|target| DocTarget { slot: key.to_string(), target }));
                // The server learns the current text so its first render shows the editor's version.
                let (revision, text) = (doc.revision, doc.text.clone());
                let ids: Vec<String> = doc.targets.iter().filter(|t| t.slot == key).map(|t| t.target.id.clone()).collect();
                if let Some(SlotState::Ready(client)) = self.slots.get(key).map(|s| &s.state) {
                    let viewport = self.viewport_value();
                    for id in ids {
                        let _ = client.did_change(&id, path, revision, Some(&text), Some(&viewport));
                    }
                }
                if self.active.as_deref() == Some(path) {
                    self.schedule_render(cx);
                }
            }
            Err(e) => self.push_log(LogLevel::Warning, format!("Could not list preview targets for {}: {e}", path.display())),
        }
        cx.notify();
    }

    fn shutdown_slot(slot: Slot, cx: &mut Context<Self>) {
        if let SlotState::Ready(client) = slot.state {
            runtime::spawn(cx, async move { client.shutdown().await }).detach();
        }
    }

    /// Shut every server down and wait (bounded) so no child process outlives the IDE.
    pub fn shutdown_blocking(&mut self, rt: &tokio::runtime::Handle) {
        let clients: Vec<_> = self.slots.drain().filter_map(|(_, s)| if let SlotState::Ready(c) = s.state { Some(c) } else { None }).collect();
        if clients.is_empty() {
            return;
        }
        rt.block_on(async move {
            let tasks: Vec<_> = clients.into_iter().map(|c| tokio::spawn(async move { c.shutdown().await })).collect();
            for t in tasks {
                let _ = tokio::time::timeout(Duration::from_millis(1500), t).await;
            }
        });
    }

    /// Stop every server and start the announced ones again; open documents are offered to them.
    pub fn restart_all(&mut self, cx: &mut Context<Self>) {
        for (_, slot) in self.slots.drain() {
            Self::shutdown_slot(slot, cx);
        }
        self.diagnostics.clear();
        for doc in self.docs.values_mut() {
            doc.targets.clear();
        }
        self.shown = None;
        self.shown_target = None;
        self.discover_workspace(cx);
        let docs: Vec<PathBuf> = self.docs.keys().cloned().collect();
        for path in docs {
            self.start_for(&path, cx);
        }
        cx.notify();
    }

    /// Settings changed: stop servers whose definition changed or was disabled, start the ones that now
    /// apply to open documents.
    pub fn reconcile(&mut self, cx: &mut Context<Self>) {
        let configs = SettingsStore::get(cx).psp.clone();
        let stale: Vec<String> = self
            .slots
            .iter()
            .filter(|(_, slot)| match &slot.source {
                Source::Configured(c) => !configs.iter().any(|x| x.enabled && x == c),
                Source::Announced(_) => false,
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale {
            if let Some(slot) = self.slots.remove(&key) {
                Self::shutdown_slot(slot, cx);
            }
            for doc in self.docs.values_mut() {
                doc.targets.retain(|t| t.slot != key);
            }
        }
        let docs: Vec<PathBuf> = self.docs.keys().cloned().collect();
        for path in docs {
            self.start_for(&path, cx);
        }
        cx.notify();
    }

    // ---- events ----

    fn on_event(&mut self, key: &str, event: PspEvent, cx: &mut Context<Self>) {
        if !self.slots.contains_key(key) {
            return;
        }
        match event {
            PspEvent::Diagnostics { path, diagnostics, .. } => {
                if let Some(path) = path {
                    if diagnostics.is_empty() {
                        self.diagnostics.remove(&path);
                    } else {
                        self.diagnostics.insert(path, diagnostics);
                    }
                }
            }
            PspEvent::Log { level, message } => self.push_log(level, message),
            PspEvent::Rendered(frame) => {
                if self.visible && self.selected_target().is_some_and(|(t, _)| t.target.id == frame.target_id) {
                    self.accept(frame);
                }
            }
            PspEvent::State(ClientState::Stopped) => {
                if let Some(slot) = self.slots.get_mut(key) {
                    if matches!(slot.state, SlotState::Ready(_)) {
                        slot.state = SlotState::Failed("server exited unexpectedly".into());
                    }
                }
            }
            PspEvent::State(_) => {}
        }
        cx.notify();
    }

    /// (errors, warnings) across all files.
    pub fn counts(&self) -> (usize, usize) {
        let all = self.diagnostics.values().flatten();
        let errors = all.clone().filter(|d| d.severity == ide_psp::Severity::Error).count();
        let warnings = all.filter(|d| d.severity == ide_psp::Severity::Warning).count();
        (errors, warnings)
    }
}
