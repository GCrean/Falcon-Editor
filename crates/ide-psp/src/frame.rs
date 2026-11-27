//! The data of PSP: formats, targets, viewports and rendered frames, plus decoding of the
//! `preview/render` result (inline payloads and `file://` outputs).
use std::path::PathBuf;

use base64::Engine as _;
use ide_lsp::uri_str_to_path;
use serde_json::{json, Value};

use crate::client::PspError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Html,
    Svg,
    Png,
    Rgba,
}

impl Format {
    pub fn parse(s: &str) -> Option<Format> {
        match s.trim().to_ascii_lowercase().as_str() {
            "html" => Some(Format::Html),
            "svg" => Some(Format::Svg),
            "png" => Some(Format::Png),
            "rgba" => Some(Format::Rgba),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Format::Html => "html",
            Format::Svg => "svg",
            Format::Png => "png",
            Format::Rgba => "rgba",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    fn from_value(v: &Value) -> Option<Rect> {
        let n = |k: &str| v.get(k).and_then(Value::as_f64);
        Some(Rect { x: n("x")?, y: n("y")?, width: n("width")?, height: n("height")? })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub dpi: Option<u32>,
    /// `light`, `dark` or `high-contrast`.
    pub theme: Option<String>,
}

impl Viewport {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"width": self.width, "height": self.height, "scale": self.scale});
        if let Some(dpi) = self.dpi {
            v["dpi"] = json!(dpi);
        }
        if let Some(theme) = &self.theme {
            v["theme"] = json!(theme);
        }
        v
    }

    fn from_value(v: &Value) -> Option<Viewport> {
        Some(Viewport {
            width: v.get("width")?.as_u64()? as u32,
            height: v.get("height")?.as_u64()? as u32,
            scale: v.get("scale").and_then(Value::as_f64).unwrap_or(1.0) as f32,
            dpi: v.get("dpi").and_then(Value::as_u64).map(|d| d as u32),
            theme: v.get("theme").and_then(Value::as_str).map(str::to_string),
        })
    }
}

/// Something the server can preview (a document, a page, a component...).
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewTarget {
    pub id: String,
    pub name: String,
    pub source: Option<PathBuf>,
    pub related: Vec<String>,
    /// Empty: the server's formats apply.
    pub formats: Vec<Format>,
    pub viewport: Option<Viewport>,
}

impl PreviewTarget {
    pub(crate) fn from_value(t: &Value) -> Option<PreviewTarget> {
        let id = t.get("id").and_then(Value::as_str)?.to_string();
        let strings = |key: &str| -> Vec<String> { t.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default() };
        Some(PreviewTarget {
            name: t.get("displayName").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| id.clone()),
            source: t.get("sourceUri").and_then(Value::as_str).and_then(uri_str_to_path),
            related: strings("relatedUris"),
            formats: strings("supportedFormats").iter().filter_map(|f| Format::parse(f)).collect(),
            viewport: t.get("viewport").and_then(Viewport::from_value),
            id,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HtmlMode {
    Full,
    Fragment,
    Patch,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FrameContent {
    Html { mode: HtmlMode, content: String, styles: Vec<String>, patches: Vec<(String, String)>, file: Option<PathBuf> },
    Svg { content: String },
    /// PNG file bytes.
    Png { bytes: Vec<u8> },
    /// Tightly packed 8-bit RGBA pixels.
    Rgba { width: u32, height: u32, pixels: Vec<u8> },
}

/// One rendered preview.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub target_id: String,
    pub revision: u64,
    pub format: Format,
    pub width: u32,
    pub height: u32,
    pub render_time_ms: Option<u64>,
    pub damaged: Vec<Rect>,
    pub content: FrameContent,
}

/// The format to ask for: the preferred one when both the target and the client can do it, else the
/// first format the target (or, without a list, the server) offers that the client can show.
pub fn choose_format(preferred: Option<Format>, target: &[Format], server: &[Format], client: &[Format]) -> Option<Format> {
    let offered: &[Format] = if target.is_empty() { server } else { target };
    let ok = |f: &Format| client.contains(f) && (offered.is_empty() || offered.contains(f));
    preferred.filter(ok).or_else(|| {
        let order = if offered.is_empty() { client } else { offered };
        order.iter().copied().find(ok)
    })
}

fn read_file_uri(uri: &str) -> Result<(PathBuf, Vec<u8>), PspError> {
    let path = uri_str_to_path(uri).ok_or_else(|| PspError::Protocol(format!("not a file URI: {uri}")))?;
    let bytes = std::fs::read(&path).map_err(|e| PspError::Protocol(format!("cannot read {}: {e}", path.display())))?;
    Ok((path, bytes))
}

/// Copy `len` bytes at `offset` out of the shared-memory object `handle` (a POSIX `shm_open` name such as
/// `/psp_shm_1234_1`; on Windows the same name, without the slash, of a named file mapping).
#[cfg(windows)]
pub fn read_shared_memory(handle: &str, offset: usize, len: usize) -> Result<Vec<u8>, PspError> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Memory::{MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery, FILE_MAP_READ, MEMORY_BASIC_INFORMATION};

    let name: Vec<u16> = handle.trim_start_matches('/').encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the mapping is opened read-only, its size is checked with VirtualQuery before copying and the
    // view and the handle are released on every path.
    unsafe {
        let mapping = OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(name.as_ptr())).map_err(|e| PspError::Protocol(format!("cannot open shared memory {handle}: {e}")))?;
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
        if view.Value.is_null() {
            let _ = CloseHandle(mapping);
            return Err(PspError::Protocol(format!("cannot map shared memory {handle}")));
        }
        let mut info = MEMORY_BASIC_INFORMATION::default();
        let queried = VirtualQuery(Some(view.Value), &mut info, std::mem::size_of::<MEMORY_BASIC_INFORMATION>());
        let result = if queried == 0 || offset.checked_add(len).is_none_or(|end| end > info.RegionSize) {
            Err(PspError::Protocol(format!("shared memory {handle} is smaller than offset {offset} + {len} bytes")))
        } else {
            Ok(std::slice::from_raw_parts((view.Value as *const u8).add(offset), len).to_vec())
        };
        let _ = UnmapViewOfFile(view);
        let _ = CloseHandle(mapping);
        result
    }
}

#[cfg(unix)]
pub fn read_shared_memory(handle: &str, offset: usize, len: usize) -> Result<Vec<u8>, PspError> {
    use std::ffi::CString;
    let name = CString::new(if handle.starts_with('/') { handle.to_string() } else { format!("/{handle}") }).map_err(|_| PspError::Protocol("bad shared memory name".into()))?;
    // SAFETY: the object is opened read-only, its size is checked with fstat before mapping and the
    // mapping and descriptor are released on every path.
    unsafe {
        let fd = libc::shm_open(name.as_ptr(), libc::O_RDONLY, 0);
        if fd < 0 {
            return Err(PspError::Protocol(format!("cannot open shared memory {handle}: {}", std::io::Error::last_os_error())));
        }
        let mut st: libc::stat = std::mem::zeroed();
        let size = if libc::fstat(fd, &mut st) == 0 { st.st_size as usize } else { 0 };
        let result = if offset.checked_add(len).is_none_or(|end| end > size) || len == 0 {
            Err(PspError::Protocol(format!("shared memory {handle} has {size} bytes, need offset {offset} + {len}")))
        } else {
            let map = libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ, libc::MAP_SHARED, fd, 0);
            if map == libc::MAP_FAILED {
                Err(PspError::Protocol(format!("cannot map shared memory {handle}: {}", std::io::Error::last_os_error())))
            } else {
                let bytes = std::slice::from_raw_parts((map as *const u8).add(offset), len).to_vec();
                libc::munmap(map, size);
                Ok(bytes)
            }
        };
        libc::close(fd);
        result
    }
}

#[cfg(not(any(unix, windows)))]
pub fn read_shared_memory(_handle: &str, _offset: usize, _len: usize) -> Result<Vec<u8>, PspError> {
    Err(PspError::Unsupported("shared-memory transport".into()))
}

fn base64_data(v: &Value) -> Result<Vec<u8>, PspError> {
    let data = v.get("data").and_then(Value::as_str).ok_or_else(|| PspError::Protocol("inline-base64 payload without data".into()))?;
    base64::engine::general_purpose::STANDARD.decode(data.trim()).map_err(|e| PspError::Protocol(format!("bad base64: {e}")))
}

/// Turn a `preview/render` result (or `preview/didRender` params) into a [`Frame`].
pub fn decode_frame(result: &Value) -> Result<Frame, PspError> {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let target_id = text(result, "targetId").ok_or_else(|| PspError::Protocol("render result without targetId".into()))?;
    let revision = result.get("revision").and_then(Value::as_u64).ok_or_else(|| PspError::Protocol("render result without revision".into()))?;
    let format = text(result, "format").and_then(|f| Format::parse(&f)).ok_or_else(|| PspError::Protocol("render result with an unknown format".into()))?;
    let dim = |k: &str| result.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;
    let (width, height) = (dim("width"), dim("height"));
    let transport = |v: &Value| text(v, "transport").unwrap_or_default();

    let content = match format {
        Format::Html => {
            let h = result.get("html").ok_or_else(|| PspError::Protocol("html result without an html payload".into()))?;
            let mode = match text(h, "mode").as_deref() {
                Some("fragment") => HtmlMode::Fragment,
                Some("patch") => HtmlMode::Patch,
                _ => HtmlMode::Full,
            };
            let styles = h.get("styles").and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default();
            let patches = h
                .get("patches")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|p| Some((text(p, "selector")?, text(p, "html")?))).collect())
                .unwrap_or_default();
            let (content, file) = match transport(h).as_str() {
                "file-uri" => {
                    let (path, bytes) = read_file_uri(&text(h, "uri").unwrap_or_default())?;
                    (String::from_utf8_lossy(&bytes).into_owned(), Some(path))
                }
                _ => (text(h, "content").unwrap_or_default(), None),
            };
            FrameContent::Html { mode, content, styles, patches, file }
        }
        Format::Svg => {
            let s = result.get("svg").ok_or_else(|| PspError::Protocol("svg result without an svg payload".into()))?;
            let content = match transport(s).as_str() {
                "file-uri" => String::from_utf8_lossy(&read_file_uri(&text(s, "uri").unwrap_or_default())?.1).into_owned(),
                _ => text(s, "content").unwrap_or_default(),
            };
            FrameContent::Svg { content }
        }
        Format::Png => {
            let i = result.get("image").ok_or_else(|| PspError::Protocol("png result without an image payload".into()))?;
            let bytes = match transport(i).as_str() {
                "file-uri" => read_file_uri(&text(i, "uri").unwrap_or_default())?.1,
                "inline-base64" => base64_data(i)?,
                other => return Err(PspError::Unsupported(format!("png transport '{other}'"))),
            };
            FrameContent::Png { bytes }
        }
        Format::Rgba => {
            let i = result.get("image").ok_or_else(|| PspError::Protocol("rgba result without an image payload".into()))?;
            if let Some(pf) = text(i, "pixelFormat") {
                if pf != "rgba8" {
                    return Err(PspError::Unsupported(format!("pixel format '{pf}'")));
                }
            }
            let raw = match transport(i).as_str() {
                "inline-base64" => base64_data(i)?,
                "shared-memory" => {
                    let handle = text(i, "handle").ok_or_else(|| PspError::Protocol("shared-memory payload without handle".into()))?;
                    let offset = i.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let len = i.get("byteLength").and_then(Value::as_u64).ok_or_else(|| PspError::Protocol("shared-memory payload without byteLength".into()))? as usize;
                    read_shared_memory(&handle, offset, len)?
                }
                other => return Err(PspError::Unsupported(format!("rgba transport '{other}'"))),
            };
            let stride = i.get("stride").and_then(Value::as_u64).map(|s| s as usize).unwrap_or(width as usize * 4);
            let row = width as usize * 4;
            if width == 0 || height == 0 || stride < row || raw.len() < stride * (height as usize - 1) + row {
                return Err(PspError::Protocol(format!("rgba data of {} bytes does not fit {width}x{height} with stride {stride}", raw.len())));
            }
            let mut pixels = Vec::with_capacity(row * height as usize);
            for y in 0..height as usize {
                pixels.extend_from_slice(&raw[y * stride..y * stride + row]);
            }
            FrameContent::Rgba { width, height, pixels }
        }
    };
    Ok(Frame {
        target_id,
        revision,
        format,
        width,
        height,
        render_time_ms: result.get("renderTimeMs").and_then(Value::as_u64),
        damaged: result.get("damagedRects").and_then(Value::as_array).map(|a| a.iter().filter_map(Rect::from_value).collect()).unwrap_or_default(),
        content,
    })
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// Encode tightly packed RGBA pixels as a PNG (stored, uncompressed deflate blocks) so they can be
/// shown like any other picture.
pub fn rgba_to_png(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let row = width as usize * 4;
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0); // filter: none
        raw.extend_from_slice(&pixels[y * row..(y + 1) * row]);
    }
    let mut zlib = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    if chunks.peek().is_none() {
        zlib.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    while let Some(chunk) = chunks.next() {
        zlib.push(u8::from(chunks.peek().is_none()));
        zlib.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        png.extend_from_slice(&body);
        png.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]); // 8 bits, RGBA
    chunk(b"IHDR", &header);
    chunk(b"IDAT", &zlib);
    chunk(b"IEND", &[]);
    png
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_format_is_negotiated_from_both_sides() {
        use Format::*;
        let client = [Html, Svg, Png, Rgba];
        assert_eq!(choose_format(Some(Svg), &[Html, Svg], &[Html], &client), Some(Svg));
        assert_eq!(choose_format(Some(Png), &[Html, Svg], &[Png], &client), Some(Html), "the target's list wins over the server's");
        assert_eq!(choose_format(None, &[], &[Svg, Png], &client), Some(Svg));
        assert_eq!(choose_format(Some(Rgba), &[], &[Html], &[Html, Svg]), Some(Html), "a format the client cannot show is skipped");
        assert_eq!(choose_format(None, &[Rgba], &[], &[Html]), None);
        assert_eq!(choose_format(None, &[], &[], &client), Some(Html), "nothing declared: the client's own order");
    }

    #[test]
    fn inline_payloads_of_every_format_decode() {
        let html = decode_frame(&json!({"targetId":"t","revision":3,"format":"html","width":800,"height":600,"renderTimeMs":6,
            "damagedRects":[{"x":0,"y":0,"width":10,"height":5}],
            "html":{"transport":"inline-html","mode":"fragment","content":"<p>hi</p>","styles":["p{}"],"patches":[{"selector":"#a","html":"<b>x</b>"}]}})).unwrap();
        assert_eq!((html.revision, html.render_time_ms, html.damaged.len()), (3, Some(6), 1));
        match &html.content {
            FrameContent::Html { mode, content, styles, patches, file } => {
                assert_eq!((*mode, content.as_str(), styles.len(), patches[0].0.as_str(), file.is_none()), (HtmlMode::Fragment, "<p>hi</p>", 1, "#a", true));
            }
            other => panic!("{other:?}"),
        }
        let svg = decode_frame(&json!({"targetId":"t","revision":1,"format":"svg","svg":{"transport":"inline-svg","content":"<svg/>"}})).unwrap();
        assert_eq!(svg.content, FrameContent::Svg { content: "<svg/>".into() });
        let png = decode_frame(&json!({"targetId":"t","revision":1,"format":"png","image":{"transport":"inline-base64","mimeType":"image/png","data":"AQID"}})).unwrap();
        assert_eq!(png.content, FrameContent::Png { bytes: vec![1, 2, 3] });
        // 2x2 pixels with a stride of 12 bytes: the padding after each row is dropped.
        let raw: Vec<u8> = (0..24).collect();
        let data = base64::engine::general_purpose::STANDARD.encode(&raw);
        let rgba = decode_frame(&json!({"targetId":"t","revision":1,"format":"rgba","width":2,"height":2,"image":{"transport":"inline-base64","data":data,"stride":12}})).unwrap();
        assert_eq!(rgba.content, FrameContent::Rgba { width: 2, height: 2, pixels: vec![0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19] });
    }

    #[test]
    fn broken_and_unsupported_results_are_errors() {
        assert!(decode_frame(&json!({"revision":1,"format":"png"})).is_err(), "no target");
        assert!(decode_frame(&json!({"targetId":"t","revision":1,"format":"gif"})).is_err(), "unknown format");
        let shm = decode_frame(&json!({"targetId":"t","revision":1,"format":"rgba","width":1,"height":1,"image":{"transport":"shared-memory","handle":"/x","byteLength":4}}));
        assert!(matches!(shm, Err(PspError::Protocol(_))), "no such shared memory object: {shm:?}");
        let bad_pf = decode_frame(&json!({"targetId":"t","revision":1,"format":"rgba","width":1,"height":1,"image":{"transport":"inline-base64","data":"AAAAAA==","pixelFormat":"bgra8"}}));
        assert!(matches!(bad_pf, Err(PspError::Unsupported(_))));
        let short = decode_frame(&json!({"targetId":"t","revision":1,"format":"rgba","width":4,"height":4,"image":{"transport":"inline-base64","data":"AQID"}}));
        assert!(matches!(short, Err(PspError::Protocol(_))));
    }

    #[test]
    fn file_outputs_are_read_from_disk() {
        let path = std::env::temp_dir().join(format!("ide-psp-frame-{}.svg", std::process::id()));
        std::fs::write(&path, "<svg id='f'/>").unwrap();
        let uri = ide_lsp::path_to_uri(&path).unwrap();
        let frame = decode_frame(&json!({"targetId":"t","revision":2,"format":"svg","svg":{"transport":"file-uri","uri":uri.as_str()}})).unwrap();
        assert_eq!(frame.content, FrameContent::Svg { content: "<svg id='f'/>".into() });
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn rgba_becomes_a_valid_png() {
        let png = rgba_to_png(2, 1, &[255, 0, 0, 255, 0, 255, 0, 128]);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert!(png.windows(4).any(|w| w == b"IHDR") && png.windows(4).any(|w| w == b"IDAT") && png.ends_with(&[0xae, 0x42, 0x60, 0x82]));
        assert_eq!(crc32(b"IEND"), 0xae42_6082, "the CRC of the empty IEND chunk is the well-known constant");
        assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);
        // A large picture needs several stored blocks.
        let big = rgba_to_png(300, 300, &vec![7u8; 300 * 300 * 4]);
        assert!(big.len() > 300 * 300 * 4);
    }
}

/// Put `css` into the page's head (creating the head, or a whole page around a fragment, when missing).
fn insert_into_head(page: &str, css: &str) -> String {
    let style = format!("<style>{css}</style>");
    let lower = page.to_ascii_lowercase();
    if let Some(at) = lower.find("</head>") {
        return format!("{}{}{}", &page[..at], style, &page[at..]);
    }
    if let Some(at) = lower.find("<head") {
        if let Some(end) = lower[at..].find('>') {
            let at = at + end + 1;
            return format!("{}{}{}", &page[..at], style, &page[at..]);
        }
    }
    if let Some(at) = lower.find("<body") {
        return format!("{}<head>{}</head>{}", &page[..at], style, &page[at..]);
    }
    match lower.find("<html").and_then(|a| lower[a..].find('>').map(|e| a + e + 1)) {
        Some(at) => format!("{}<head>{}</head>{}", &page[..at], style, &page[at..]),
        None => format!("<!doctype html><html><head>{style}</head><body>{page}</body></html>"),
    }
}

/// The document a frame's HTML turns into: a fragment becomes a full page, and the frame's `styles` go into
/// its head.
pub fn compose_html(mode: HtmlMode, content: &str, styles: &[String]) -> String {
    let page = match mode {
        HtmlMode::Fragment => format!("<!doctype html><html><head></head><body>{content}</body></html>"),
        _ => content.to_string(),
    };
    if styles.is_empty() {
        page
    } else {
        insert_into_head(&page, &styles.join("\n"))
    }
}

/// Which element a simple selector (`tag`, `#id`, `.class`, `tag#id`, `tag.class`) asks for.
struct Selector {
    tag: Option<String>,
    id: Option<String>,
    class: Option<String>,
}

fn parse_selector(sel: &str) -> Option<Selector> {
    let sel = sel.trim();
    if sel.is_empty() || sel.contains(|c: char| c.is_whitespace() || "[]>+~,:*()".contains(c)) {
        return None;
    }
    let split = |s: &str, ch: char| -> (String, Option<String>) {
        match s.split_once(ch) {
            Some((a, b)) => (a.to_string(), Some(b.to_string())),
            None => (s.to_string(), None),
        }
    };
    let (rest, class) = split(sel, '.');
    let (tag, id) = split(&rest, '#');
    let valid = |s: &str| s.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_');
    if !valid(&tag) || id.as_deref().is_some_and(|i| !valid(i) || i.is_empty()) || class.as_deref().is_some_and(|c| !valid(c) || c.is_empty()) {
        return None;
    }
    Some(Selector { tag: (!tag.is_empty()).then(|| tag.to_ascii_lowercase()), id, class })
}

fn attr_value(tag_text: &str, name: &str) -> Option<String> {
    let lower = tag_text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find(name) {
        let start = from + at;
        let before_ok = start == 0 || lower.as_bytes()[start - 1].is_ascii_whitespace();
        let after = tag_text[start + name.len()..].trim_start();
        if before_ok {
            if let Some(v) = after.strip_prefix('=') {
                let v = v.trim_start();
                return match v.chars().next() {
                    Some(q @ ('"' | '\'')) => v[1..].split_once(q).map(|(a, _)| a.to_string()),
                    _ => Some(v.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or("").to_string()),
                };
            }
        }
        from = start + name.len();
    }
    None
}

const VOID: [&str; 14] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

/// Byte range of the inner HTML of the first element matching `sel`.
fn find_inner(html: &str, sel: &Selector) -> Option<(usize, usize)> {
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(lt) = lower[pos..].find('<') {
        let start = pos + lt;
        let rest = &lower[start + 1..];
        if rest.starts_with('/') || rest.starts_with('!') || rest.starts_with('?') {
            pos = start + 1;
            continue;
        }
        let name_len = rest.find(|c: char| !(c.is_alphanumeric() || c == '-')).unwrap_or(rest.len());
        let name = &rest[..name_len];
        let end_rel = html[start..].find('>')?;
        let open_end = start + end_rel + 1;
        let open_text = &html[start..open_end];
        let matches = !name.is_empty()
            && sel.tag.as_deref().is_none_or(|t| t == name)
            && sel.id.as_deref().is_none_or(|i| attr_value(open_text, "id").as_deref() == Some(i))
            && sel.class.as_deref().is_none_or(|c| attr_value(open_text, "class").is_some_and(|v| v.split_whitespace().any(|x| x == c)));
        if matches {
            if VOID.contains(&name) || open_text.ends_with("/>") {
                return Some((open_end, open_end));
            }
            // Find the matching close tag, counting nested elements of the same name.
            let (open_pat, close_pat) = (format!("<{name}"), format!("</{name}"));
            let mut depth = 1;
            let mut i = open_end;
            while i < lower.len() {
                let next_open = lower[i..].find(&open_pat).map(|x| x + i).filter(|&x| lower[x + open_pat.len()..].starts_with(|c: char| c == '>' || c == '/' || c.is_whitespace()));
                let next_close = lower[i..].find(&close_pat).map(|x| x + i);
                match (next_open, next_close) {
                    (Some(o), Some(c)) if o < c => {
                        depth += 1;
                        i = o + open_pat.len();
                    }
                    (_, Some(c)) => {
                        depth -= 1;
                        if depth == 0 {
                            return Some((open_end, c));
                        }
                        i = c + close_pat.len();
                    }
                    _ => return None,
                }
            }
            return None;
        }
        pos = open_end;
    }
    None
}

/// Apply HTML `patches` (`{selector, html}`: replace the inner HTML of the first element matching the
/// selector) to `base`. Selectors are `tag`, `#id`, `.class`, `tag#id` or `tag.class`.
pub fn apply_patches(base: &str, patches: &[(String, String)]) -> Result<String, String> {
    let mut page = base.to_string();
    for (selector, html) in patches {
        let sel = parse_selector(selector).ok_or_else(|| format!("unsupported selector '{selector}'"))?;
        let (a, b) = find_inner(&page, &sel).ok_or_else(|| format!("no element matches '{selector}'"))?;
        page.replace_range(a..b, html);
    }
    Ok(page)
}

#[cfg(test)]
mod compose_tests {
    use super::*;

    #[test]
    fn styles_go_into_the_head_and_fragments_become_pages() {
        let styles = vec!["p{color:red}".to_string()];
        let full = compose_html(HtmlMode::Full, "<html><head><title>t</title></head><body>x</body></html>", &styles);
        assert!(full.contains("<title>t</title><style>p{color:red}</style></head>"), "{full}");
        let no_head = compose_html(HtmlMode::Full, "<html><body>x</body></html>", &styles);
        assert!(no_head.contains("<html><head><style>p{color:red}</style></head><body>"), "{no_head}");
        let fragment = compose_html(HtmlMode::Fragment, "<p>hi</p>", &styles);
        assert!(fragment.starts_with("<!doctype html><html><head><style>") && fragment.contains("<body><p>hi</p></body>"), "{fragment}");
        assert_eq!(compose_html(HtmlMode::Full, "<p>x</p>", &[]), "<p>x</p>");
        assert!(compose_html(HtmlMode::Full, "<p>x</p>", &styles).starts_with("<!doctype html>"));
    }

    #[test]
    fn patches_replace_the_inner_html_of_matching_elements() {
        let page = "<html><body><div id=\"a\"><div>inner</div></div><p class=\"x y\">old</p><img src=a.png></body></html>";
        let out = apply_patches(page, &[("#a".into(), "new".into()), ("p.y".into(), "<b>bold</b>".into())]).unwrap();
        assert_eq!(out, "<html><body><div id=\"a\">new</div><p class=\"x y\"><b>bold</b></p><img src=a.png></body></html>");
        let nested = apply_patches("<div><div>1</div></div>", &[("div".into(), "x".into())]).unwrap();
        assert_eq!(nested, "<div>x</div>");
        assert!(apply_patches(page, &[("#missing".into(), "x".into())]).is_err());
        assert!(apply_patches(page, &[("div > p".into(), "x".into())]).is_err());
    }
}
