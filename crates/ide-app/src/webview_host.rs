//! The embedded web view (wry: WebView2 on Windows, WebKit on macOS and Linux) that shows the HTML
//! frames of preview servers, as a child of the application window. PSP's HTML rules are enforced
//! here: scripts and external URLs are off (a Content-Security-Policy is put into every page, and
//! navigation away from the page is blocked), while images, styles and fonts that are inline or
//! next to the page work. Links to the web open in the default browser.
//!
//! On Windows the web view lives on a thread of its own with its own message loop: creating a
//! WebView2 pumps Windows messages, which would run GPUI's tasks inside GPUI's own update and
//! panic. The other platforms create it directly on the UI thread.
use std::path::Path;
use std::sync::OnceLock;

use gpui::{Bounds, Pixels, Window};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{NewWindowResponse, Rect, WebViewBuilder};

/// No scripts, no network: only inline content and files.
const CSP: &str = "default-src 'none'; img-src data: file: blob:; style-src 'unsafe-inline' file:; font-src data: file:; media-src data: file:";

/// Where the page reports Ctrl + wheel zoom steps (+1 / -1).
static ZOOM_TX: OnceLock<tokio::sync::mpsc::UnboundedSender<i32>> = OnceLock::new();

/// The stream of zoom steps made with Ctrl + wheel over the page. There is one consumer (the preview):
/// the first call gets the receiver, later calls get `None`.
pub fn zoom_events() -> Option<tokio::sync::mpsc::UnboundedReceiver<i32>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    ZOOM_TX.set(tx).ok().map(|_| rx)
}

/// Mouse handling inside the page, since the web view is a native window GPUI never sees the mouse of:
/// dragging with the left button pans the page, Ctrl + wheel asks the editor to zoom (the plain wheel scrolls).
const PAGE_SCRIPT: &str = r#"
(function () {
  var drag = null;
  var style = document.createElement('style');
  style.textContent = 'html{cursor:grab} html.falcon-panning{cursor:grabbing;user-select:none}';
  document.addEventListener('DOMContentLoaded', function () { document.head.appendChild(style); });
  addEventListener('mousedown', function (e) {
    if (e.button !== 0) return;
    if (e.target.closest && e.target.closest('a,input,textarea,select,button,[contenteditable]')) return;
    drag = { x: e.clientX, y: e.clientY, sx: scrollX, sy: scrollY };
    document.documentElement.classList.add('falcon-panning');
    e.preventDefault();
  }, true);
  addEventListener('mousemove', function (e) {
    if (!drag) return;
    if (e.buttons !== 1) { drag = null; document.documentElement.classList.remove('falcon-panning'); return; }
    scrollTo(drag.sx - (e.clientX - drag.x), drag.sy - (e.clientY - drag.y));
  }, true);
  addEventListener('mouseup', function () { drag = null; document.documentElement.classList.remove('falcon-panning'); }, true);
  addEventListener('wheel', function (e) {
    if (!(e.ctrlKey || e.metaKey)) return;
    e.preventDefault();
    window.ipc.postMessage('zoom:' + (e.deltaY < 0 ? 1 : -1));
  }, { passive: false, capture: true });
})();
"#;

/// URLs the page itself may use; everything else is handed to the browser or blocked.
fn allowed_navigation(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    ["about:", "data:", "file:", "blob:"].iter().any(|p| lower.starts_with(p))
}

fn openable_externally(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

fn open_external(url: &str) {
    if !openable_externally(url) {
        return;
    }
    #[cfg(target_os = "windows")]
    let result = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).creation_flags(0x0800_0000).spawn()
    };
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = result {
        tracing::warn!("could not open {url}: {e}");
    }
}

/// `html` with the security policy (and, for pages next to their assets, a `<base>`) put into its head.
pub fn prepare_html(html: &str, base: Option<&Path>, dark: bool) -> String {
    let mut head = format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\">");
    // A page without colours of its own follows the editor's theme (light text on a dark canvas).
    head.push_str(&format!("<meta name=\"color-scheme\" content=\"{}\">", if dark { "dark" } else { "light" }));
    if let Some(dir) = base.and_then(|d| ide_lsp::path_to_uri(d)) {
        let href = dir.as_str().trim_end_matches('/');
        head.push_str(&format!("<base href=\"{href}/\">"));
    }
    let lower = html.to_ascii_lowercase();
    let after_tag = |tag: &str| lower.find(tag).and_then(|i| lower[i..].find('>').map(|g| i + g + 1));
    if let Some(at) = after_tag("<head") {
        format!("{}{head}{}", &html[..at], &html[at..])
    } else if let Some(at) = after_tag("<html") {
        format!("{}<head>{head}</head>{}", &html[..at], &html[at..])
    } else if let Some(at) = lower.find("<!doctype").and_then(|i| lower[i..].find('>').map(|g| i + g + 1)) {
        format!("{}<head>{head}</head>{}", &html[..at], &html[at..])
    } else {
        format!("<!doctype html><head>{head}</head>{html}")
    }
}

/// A builder with the page rules every platform shares.
fn builder(background: u32) -> WebViewBuilder<'static> {
    let (r, g, b) = (((background >> 16) & 0xff) as u8, ((background >> 8) & 0xff) as u8, (background & 0xff) as u8);
    WebViewBuilder::new()
        .with_background_color((r, g, b, 255))
        .with_bounds(Rect { position: LogicalPosition::new(0.0, 0.0).into(), size: LogicalSize::new(1.0, 1.0).into() })
        .with_visible(false)
        .with_initialization_script(PAGE_SCRIPT)
        .with_ipc_handler(|request| match request.body().strip_prefix("zoom:").and_then(|n| n.parse::<i32>().ok()) {
            Some(step) => {
                if let Some(tx) = ZOOM_TX.get() {
                    let _ = tx.send(step.signum());
                }
            }
            None => {}
        })
        .with_navigation_handler(|url| {
            if allowed_navigation(&url) {
                true
            } else {
                open_external(&url);
                false
            }
        })
        .with_new_window_req_handler(|url, _| {
            open_external(&url);
            NewWindowResponse::Deny
        })
}

#[cfg(not(windows))]
fn logical_rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { position: LogicalPosition::new(x as f64, y as f64).into(), size: LogicalSize::new(w as f64, h as f64).into() }
}

#[cfg(windows)]
mod backend {
    use std::ffi::c_void;
    use std::num::NonZeroIsize;
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use gpui::Window;
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, IsIconic, IsWindowVisible, PeekMessageW, RegisterClassW, SetWindowPos, ShowWindow,
        TranslateMessage, MSG, PM_REMOVE, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
        HWND_TOP,
    };
    use wry::raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};

    use super::builder;

    enum Cmd {
        Load(String),
        /// Where the preview is, in logical pixels of the application window's client area.
        Place(i32, i32, i32, i32),
        Visible(bool),
        /// The page's zoom factor (1.0 = 100 %).
        Zoom(f64),
        Stop,
    }

    /// A window handle usable from the web view's thread.
    struct Hwnd(NonZeroIsize);

    impl HasWindowHandle for Hwnd {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            // SAFETY: the window outlives the web view; both end with the application.
            Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(self.0))) })
        }
    }

    unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        DefWindowProcW(hwnd, msg, wp, lp)
    }

    fn to_hwnd(h: NonZeroIsize) -> HWND {
        HWND(h.get() as *mut c_void)
    }

    /// GPUI draws through DirectComposition, which paints over child windows of its window. The web
    /// view therefore lives in a borderless window of its own that is *owned* by the application window
    /// (so it stays above it and is hidden with it) and is laid over the preview.
    fn create_popup(owner: HWND) -> Result<NonZeroIsize, String> {
        // SAFETY: plain Win32 window creation on this thread.
        unsafe {
            let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let class = w!("FalconPreviewHost");
            let wc = WNDCLASSW { lpfnWndProc: Some(host_proc), hInstance: instance.into(), lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc); // already registered the second time: fine
            let popup = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class,
                w!(""),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                16,
                16,
                Some(owner),
                None,
                Some(instance.into()),
                None,
            )
            .map_err(|e| e.to_string())?;
            NonZeroIsize::new(popup.0 as isize).ok_or_else(|| "no window".to_string())
        }
    }

    pub struct Backend {
        tx: Sender<Cmd>,
        error: Arc<Mutex<Option<String>>>,
    }

    impl Backend {
        pub fn create(window: &Window, background: u32) -> Result<Backend, String> {
            let owner = match HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?.as_raw() {
                RawWindowHandle::Win32(h) => h.hwnd,
                _ => return Err("this is not a Windows window".into()),
            };
            let (tx, rx) = channel::<Cmd>();
            let error = Arc::new(Mutex::new(None));
            let thread_error = error.clone();
            std::thread::Builder::new()
                .name("preview-webview".into())
                .spawn(move || {
                    let fail = |e: String| *thread_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                    let owner_hwnd = to_hwnd(owner);
                    let popup = match create_popup(owner_hwnd) {
                        Ok(p) => p,
                        Err(e) => return fail(e),
                    };
                    let popup_hwnd = to_hwnd(popup);
                    let view = match builder(background).build_as_child(&Hwnd(popup)) {
                        Ok(v) => v,
                        Err(e) => {
                            // SAFETY: the window was created above on this thread.
                            unsafe {
                                let _ = DestroyWindow(popup_hwnd);
                            }
                            return fail(e.to_string());
                        }
                    };
                    // Logical placement requested by the UI, and what was applied to the popup.
                    let mut want: Option<(i32, i32, i32, i32)> = None;
                    let mut visible = false;
                    let mut zoom = 1.0f64;
                    let mut applied: Option<(i32, i32, i32, i32, bool)> = None;
                    'run: loop {
                        while let Ok(cmd) = rx.try_recv() {
                            match cmd {
                                Cmd::Load(html) => {
                                    if let Err(e) = view.load_html(&html) {
                                        tracing::warn!("web view could not load the preview: {e}");
                                    }
                                    // A new page may come up at the default zoom.
                                    let _ = view.zoom(zoom);
                                }
                                Cmd::Zoom(z) => {
                                    zoom = z;
                                    let _ = view.zoom(z);
                                }
                                Cmd::Place(x, y, w, h) => want = Some((x, y, w, h)),
                                Cmd::Visible(v) => visible = v,
                                Cmd::Stop => break 'run,
                            }
                        }
                        // SAFETY: Win32 calls on windows this thread created or that exist for the process.
                        unsafe {
                            // Follow the application window: it moves, resizes, hides and minimises.
                            let owner_shown = IsWindowVisible(owner_hwnd).as_bool() && !IsIconic(owner_hwnd).as_bool();
                            let show = visible && owner_shown && want.is_some();
                            let state = match want {
                                Some((x, y, w, h)) if show => {
                                    let scale = GetDpiForWindow(owner_hwnd).max(96) as f64 / 96.0;
                                    let mut origin = POINT { x: (x as f64 * scale).round() as i32, y: (y as f64 * scale).round() as i32 };
                                    let _ = ClientToScreen(owner_hwnd, &mut origin);
                                    (origin.x, origin.y, (w as f64 * scale).round() as i32, (h as f64 * scale).round() as i32, true)
                                }
                                _ => (0, 0, 0, 0, false),
                            };
                            if applied != Some(state) {
                                if state.4 {
                                    let _ = SetWindowPos(popup_hwnd, Some(HWND_TOP), state.0, state.1, state.2, state.3, SWP_NOACTIVATE);
                                    let _ = view.set_bounds(wry::Rect {
                                        position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                                        size: wry::dpi::PhysicalSize::new(state.2.max(1) as u32, state.3.max(1) as u32).into(),
                                    });
                                    let _ = view.set_visible(true);
                                    let _ = ShowWindow(popup_hwnd, SW_SHOWNOACTIVATE);
                                } else {
                                    let _ = ShowWindow(popup_hwnd, SW_HIDE);
                                    let _ = view.set_visible(false);
                                }
                                applied = Some(state);
                            }
                            // The web view needs its thread's messages handled.
                            let mut msg = MSG::default();
                            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            }
                        }
                        std::thread::sleep(Duration::from_millis(8));
                    }
                    drop(view);
                    // SAFETY: the popup belongs to this thread.
                    unsafe {
                        let _ = DestroyWindow(popup_hwnd);
                    }
                })
                .map_err(|e| e.to_string())?;
            Ok(Backend { tx, error })
        }

        /// Why the web view could not be made (known a moment after `create`).
        pub fn failure(&self) -> Option<String> {
            self.error.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }

        pub fn load_html(&self, html: &str) {
            let _ = self.tx.send(Cmd::Load(html.to_string()));
        }

        pub fn set_bounds(&self, x: i32, y: i32, w: i32, h: i32) {
            let _ = self.tx.send(Cmd::Place(x, y, w, h));
        }

        pub fn set_visible(&self, visible: bool) {
            let _ = self.tx.send(Cmd::Visible(visible));
        }

        pub fn set_zoom(&self, zoom: f64) {
            let _ = self.tx.send(Cmd::Zoom(zoom));
        }
    }

    impl Drop for Backend {
        fn drop(&mut self) {
            let _ = self.tx.send(Cmd::Stop);
        }
    }
}

#[cfg(not(windows))]
mod backend {
    use gpui::Window;

    use super::{builder, logical_rect};

    pub struct Backend {
        view: wry::WebView,
    }

    impl Backend {
        pub fn create(window: &Window, background: u32) -> Result<Backend, String> {
            #[cfg(target_os = "linux")]
            gtk::init().map_err(|e| format!("GTK could not start: {e}"))?;
            let view = builder(background).build_as_child(window).map_err(|e| e.to_string())?;
            Ok(Backend { view })
        }

        pub fn failure(&self) -> Option<String> {
            None
        }

        pub fn load_html(&self, html: &str) {
            if let Err(e) = self.view.load_html(html) {
                tracing::warn!("web view could not load the preview: {e}");
            }
        }

        pub fn set_bounds(&self, x: i32, y: i32, w: i32, h: i32) {
            let _ = self.view.set_bounds(logical_rect(x, y, w, h));
        }

        pub fn set_visible(&self, visible: bool) {
            let _ = self.view.set_visible(visible);
        }

        pub fn set_zoom(&self, zoom: f64) {
            let _ = self.view.zoom(zoom);
        }
    }
}

pub struct WebViewHost {
    backend: backend::Backend,
    /// What was loaded last, so an unchanged frame is not loaded again.
    loaded: Option<u64>,
    visible: bool,
    placed: Option<(i32, i32, i32, i32)>,
    zoom: f64,
}

impl WebViewHost {
    /// Create the web view as a child of `window`. `Err` says why that is not possible here (a
    /// Wayland session on Linux...); the caller then draws the page itself. On Windows the web view
    /// is made in the background, so a missing WebView2 runtime shows up later in [`Self::failure`].
    pub fn create(window: &Window, background: u32) -> Result<WebViewHost, String> {
        Ok(WebViewHost { backend: backend::Backend::create(window, background)?, loaded: None, visible: false, placed: None, zoom: 1.0 })
    }

    pub fn failure(&self) -> Option<String> {
        self.backend.failure()
    }

    /// Show `html` (with the policy added) unless this very content is already showing.
    pub fn load(&mut self, key: u64, html: &str, base: Option<&Path>, dark: bool) {
        if self.loaded != Some(key) {
            self.backend.load_html(&prepare_html(html, base, dark));
            self.backend.set_zoom(self.zoom);
            self.loaded = Some(key);
        }
    }

    /// Zoom the page (1.0 = 100 %).
    pub fn set_zoom(&mut self, zoom: f64) {
        if (self.zoom - zoom).abs() > f64::EPSILON {
            self.zoom = zoom;
            self.backend.set_zoom(zoom);
        }
    }

    /// Put the view over `bounds` (window coordinates) and show or hide it.
    pub fn place(&mut self, bounds: Bounds<Pixels>, visible: bool) {
        let rect = (f32::from(bounds.origin.x) as i32, f32::from(bounds.origin.y) as i32, f32::from(bounds.size.width) as i32, f32::from(bounds.size.height) as i32);
        if self.placed != Some(rect) && rect.2 > 0 && rect.3 > 0 {
            self.backend.set_bounds(rect.0, rect.1, rect.2, rect.3);
            self.placed = Some(rect);
        }
        self.set_visible(visible);
    }

    pub fn set_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.backend.set_visible(visible);
            self.visible = visible;
        }
    }
}

/// Let GTK handle the web view's events (GPUI does not run a GTK main loop).
#[cfg(target_os = "linux")]
pub fn pump_gtk() {
    while gtk::events_pending() {
        gtk::main_iteration_do(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_policy_goes_into_the_head_of_any_page() {
        let policy = "Content-Security-Policy";
        let full = prepare_html("<!DOCTYPE html><html lang=en><head><title>t</title></head><body>x</body></html>", None, true);
        assert!(full.starts_with("<!DOCTYPE html><html lang=en><head><meta http-equiv=") && full.contains(policy) && full.ends_with("</body></html>"));
        assert_eq!(full.matches("<head").count(), 1);
        let no_head = prepare_html("<html><body>x</body></html>", None, false);
        assert!(no_head.starts_with("<html><head><meta") && no_head.contains("</head><body>"));
        let fragment = prepare_html("<p>just a fragment</p>", None, false);
        assert!(fragment.starts_with("<!doctype html><head><meta") && fragment.ends_with("<p>just a fragment</p>"));
        let doctype_only = prepare_html("<!doctype html><p>x</p>", None, false);
        assert!(doctype_only.starts_with("<!doctype html><head><meta") && doctype_only.ends_with("<p>x</p>"));
        // Scripts and the network are off.
        assert!(full.contains("default-src 'none'") && !full.contains("script-src"));
        assert!(full.contains("content=\"dark\"") && no_head.contains("content=\"light\""));
    }

    #[test]
    fn a_page_next_to_its_assets_gets_a_base() {
        let dir = std::env::temp_dir().join("my preview");
        let page = prepare_html("<html><head></head><body><img src=a.png></body></html>", Some(&dir), false);
        assert!(page.contains("<base href=\"file:///") && page.contains("my%20preview/\">"), "{page}");
    }

    #[test]
    fn navigation_stays_in_the_page_and_web_links_leave_it() {
        for ok in ["about:blank", "data:text/html,x", "file:///C:/p/page.html", "BLOB:abc"] {
            assert!(allowed_navigation(ok), "{ok}");
        }
        for blocked in ["https://example.com", "http://x", "javascript:alert(1)", "ftp://x"] {
            assert!(!allowed_navigation(blocked), "{blocked}");
        }
        assert!(openable_externally("https://example.com") && openable_externally("MAILTO:a@b.c"));
        assert!(!openable_externally("javascript:alert(1)") && !openable_externally("file:///etc/passwd"));
    }
}
