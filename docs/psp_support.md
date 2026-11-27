# PSP v0.1.0 support in Falcon Editor

Checked against `preview_server_protocol_psp_v0_1_0.md`. Exercised by `crates/ide-psp/tests/mock_server.rs`
(against `mock-server/psp_mock_server.py`) and the unit tests in `crates/ide-psp/src/frame.rs`.

| Area | Status |
|---|---|
| Lifecycle (initialize / initialized / shutdown / exit) | supported |
| Monotonic revisions, stale-frame dropping | supported |
| `$/cancelRequest` for superseded renders | supported |
| Formats `html`, `svg`, `png`, `rgba` | supported (rgba is wrapped as PNG for display; honours `stride`; `pixelFormat` must be `rgba8`) |
| Transports `inline-html`, `inline-svg`, `inline-base64`, `file-uri` | supported |
| Transport `shared-memory` (rgba) | supported: POSIX `shm_open` + `mmap` (Linux, macOS), a named file mapping on Windows (the handle's leading `/` is dropped); the size is checked against `offset + byteLength` |
| HTML `mode: full` / `fragment` | supported (a fragment is wrapped into a page) |
| HTML `styles` | supported: inserted as a `<style>` element into the page's head (`supportsStyleSheets: true`) |
| HTML `mode: patch` | supported: `patches` replace the inner HTML of the first element matching the selector in the page shown before. Selectors: `tag`, `#id`, `.class`, `tag#id`, `tag.class`; complex selectors or no match show an error |
| `dirtyRects` / `damagedRects` (incremental regions) | `supportsIncrementalRegions: true` is advertised because every frame is shown whole, so a server may add `damagedRects` as a hint; the editor sends no `dirtyRects` (it has no pixel-level change information) and never needs partial frames |
| HTML safety: no scripts, no external URLs, links open in the browser | enforced (CSP + navigation filter in the web view) |
| `preview/targets`, `targetsForDocument`, `didChange` (text, viewport) | supported |
| `didChange.changedUris` | supported: when a file is saved that a target lists in `relatedUris`, the document's targets get `didChange` with `changedUris` and the preview re-renders |
| `preview/publishDiagnostics` | supported (editor squiggles) |
| `preview/didRender`, `preview/logMessage` | supported |
| `.psp/*.json` discovery, `[psp]` action tables | supported |
| Transport stdio | supported |
| Transport TCP loopback | supported: `port = N` in `[psp]` (`{port}` in `args` is replaced); the command, if any, is started first |
| Transport Unix domain socket / Windows named pipe | supported: `pipe = "path"` in `[psp]` (`{pipe}` in `args` is replaced) |
| Viewport `scale` / `dpi` | the window's scale factor and `96 * scale` dpi; a render is repeated when the scale changes (e.g. moving to another monitor) |
| Hit testing (`supportsHitTesting`) | not supported, advertised as `false` (the spec defines no request for it in v0.1.0) |

Server announcements in `.psp/*.json` are always started over stdio; use a `[psp]` table for TCP or pipe servers.
