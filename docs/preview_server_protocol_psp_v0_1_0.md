# Preview Server Protocol (PSP) Specification v0.1.0 (LLM Reference)

## 1. Purpose & Design Goals
The **Preview Server Protocol (PSP)** is a JSON-RPC 2.0 protocol modeled on the Language Server Protocol (LSP) and Build Server Protocol (BSP). It standardizes communication between an IDE/editor client and a preview renderer server so visual previews (`png`, `svg`, `rgba`, `html`) can be rendered incrementally and decoupled from editor UI code.

Key invariants for any PSP client or server implementation:
- **Monotonic Revisions:** Every document/target state change and render request uses a non-negative integer `revision` (or `version`). Servers must ignore or drop stale renders when a newer `revision` arrives, and clients must never overwrite newer frames with older responses.
- **Cancellation:** Clients may cancel in-flight work using JSON-RPC 2.0 notification `$/cancelRequest` with `{"id": <request-id>}`.
- **Clean Stdio Channel:** When using `stdio` transport, `stdout` carries ONLY framed JSON-RPC messages. All human/debug logs go to `stderr` or `preview/logMessage`.
- **Atomic File Outputs:** When using `file-uri` transport, servers must write to a temporary file and atomically rename (or use revision-scoped paths) before returning the URI so clients never read partial files.

---

## 2. Wire Framing & Transport
- **Framing:** LSP/BSP-style header block followed by a UTF-8 JSON-RPC 2.0 payload:
  ```http
  Content-Length: <byte-length>\r\n
  \r\n
  <json-rpc-2.0-object>
  ```
- **Transports:** `stdio` (default child process), Unix domain socket / Windows named pipe, or TCP loopback.
- **Workspace Discovery (Optional):** `<workspace>/.psp/<renderer>.json` may declare:
  ```json
  {
    "name": "example-preview-server",
    "version": "0.1.0",
    "pspVersion": "0.1.0",
    "formats": ["html", "svg", "png", "rgba"],
    "argv": ["example-preview-server", "--stdio"]
  }
  ```

---

## 3. Core Types

### `Format`
`"png" | "svg" | "rgba" | "html"`

### `Transport`
`"inline-base64" | "inline-svg" | "inline-html" | "file-uri" | "shared-memory"`

### `Rect`
```json
{ "x": 0, "y": 0, "width": 100, "height": 50 }
```

### `Viewport`
```json
{
  "width": 800,
  "height": 1200,
  "dpi": 203,
  "scale": 1.0,
  "theme": "light"
}
```
- `theme` (optional): `"light" | "dark" | "high-contrast"`

### `PreviewTarget`
```json
{
  "id": "psp://target/doc-1",
  "displayName": "Main Preview",
  "sourceUri": "file:///workspace/src/main.dsl",
  "relatedUris": ["file:///workspace/assets/logo.png"],
  "supportedFormats": ["html", "svg", "png", "rgba"],
  "viewport": { "width": 800, "height": 600, "scale": 1.0 }
}
```

### `Position`, `Range`, `Diagnostic` (LSP-Compatible)
- `Position`: `{"line": <0-based int>, "character": <0-based int>}`
- `Range`: `{"start": Position, "end": Position}`
- `Diagnostic`:
  ```json
  {
    "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 5 } },
    "severity": 1,
    "code": "E001",
    "source": "psp-renderer",
    "message": "Invalid dimension"
  }
  ```
  - `severity`: `1` = Error, `2` = Warning, `3` = Information, `4` = Hint.

---

## 4. Lifecycle Methods

### `preview/initialize` (Client -> Server Request)
Exchanges version and static capabilities. Must be the first request sent.
```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "preview/initialize",
  "params": {
    "processId": 1234,
    "pspVersion": "0.1.0",
    "rootUri": "file:///workspace",
    "clientCapabilities": {
      "formats": ["html", "svg", "png", "rgba"],
      "transports": ["inline-html", "inline-svg", "inline-base64", "file-uri", "shared-memory"],
      "html": {
        "allowScripts": false,
        "allowExternalUrls": false,
        "supportsStyleSheets": true,
        "supportsFragments": true,
        "supportsPatches": false
      },
      "supportsIncrementalRegions": true,
      "supportsHitTesting": false,
      "maxInlineBytes": 262144
    }
  }
}
```

### `preview/initialize` (Server -> Client Response)
```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "pspVersion": "0.1.0",
    "serverInfo": { "name": "example-preview-server", "version": "0.1.0" },
    "capabilities": {
      "formats": ["html", "png"],
      "transports": ["inline-html", "inline-base64", "file-uri"],
      "html": {
        "allowScripts": false,
        "allowExternalUrls": false,
        "supportsStyleSheets": true,
        "supportsFragments": true,
        "supportsPatches": false
      },
      "supportsIncrementalRegions": true,
      "supportsHitTesting": false,
      "debounceMs": 50
    }
  }
}
```

### `preview/initialized` (Client -> Server Notification)
Sent after receiving `preview/initialize` response:
```json
{ "jsonrpc": "2.0", "method": "preview/initialized", "params": {} }
```

### `preview/shutdown` (Client -> Server Request) & `preview/exit` (Client -> Server Notification)
- `preview/shutdown`: Request `{"jsonrpc": "2.0", "id": 99, "method": "preview/shutdown", "params": null}` -> Result `null`.
- `preview/exit`: Notification `{"jsonrpc": "2.0", "method": "preview/exit"}` -> Server exits process (code `0` if shutdown was requested, non-zero otherwise).

---

## 5. Target Discovery, Change Tracking & Rendering

### `preview/targets` (Client -> Server Request)
Returns available `PreviewTarget` items for the workspace.
- Params: `{"rootUri": "file:///workspace"}` (optional)
- Result: `{"targets": [PreviewTarget, ...]}`

### `preview/targetsForDocument` (Client -> Server Request)
Maps a document URI to matching `PreviewTarget`s.
- Params: `{"uri": "file:///workspace/src/main.dsl"}`
- Result: `{"targets": [PreviewTarget, ...]}`

### `preview/didChange` (Client -> Server Notification)
Notifies the server of source text, asset, or viewport updates.
```json
{
  "jsonrpc": "2.0",
  "method": "preview/didChange",
  "params": {
    "targetId": "psp://target/doc-1",
    "uri": "file:///workspace/src/main.dsl",
    "revision": 10,
    "text": "<updated full text or omit if asset/viewport-only>",
    "changedUris": ["file:///workspace/assets/logo.png"],
    "viewport": { "width": 800, "height": 600, "scale": 1.0 },
    "dirtyRects": [{ "x": 0, "y": 0, "width": 200, "height": 100 }]
  }
}
```

### `preview/render` (Client -> Server Request)
Requests a rendered preview frame for `targetId` at `revision`.
```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "method": "preview/render",
  "params": {
    "targetId": "psp://target/doc-1",
    "revision": 10,
    "preferredFormat": "html",
    "allowedTransports": ["inline-html", "file-uri"],
    "viewport": { "width": 800, "height": 600, "scale": 1.0 },
    "dirtyRects": [{ "x": 0, "y": 0, "width": 200, "height": 100 }]
  }
}
```

---

## 6. Format & Transport Payloads (`preview/render` Result)

A `preview/render` result object has this base shape:
```json
{
  "targetId": "psp://target/doc-1",
  "revision": 10,
  "format": "html",
  "width": 800,
  "height": 600,
  "renderTimeMs": 6,
  "damagedRects": [{ "x": 0, "y": 0, "width": 200, "height": 100 }]
}
```
Plus **one** format-specific payload field matching `format`:

1. **`format: "html"` -> `result.html`**
   - `transport`: `"inline-html" | "file-uri"`
   - `mode`: `"full" | "fragment" | "patch"`
   - `mimeType`: `"text/html"` (default)
   - `charset`: `"utf-8"` (default)
   - `content`: HTML string (for `inline-html` full/fragment)
   - `uri`: `file://...` URI (for `file-uri`)
   - `styles`: optional array of CSS strings
   - `patches`: optional array of `{"selector": "<css-selector>", "html": "<html-snippet>"}` (for `mode: "patch"`)
   - *Security rule:* Clients should sandbox HTML (e.g., restricted `<iframe>` / webview CSP) and honor negotiated `html` capabilities (`allowScripts`, `allowExternalUrls`).

2. **`format: "svg"` -> `result.svg`**
   - `transport`: `"inline-svg" | "file-uri"`
   - `content`: `<svg ...>...</svg>` string (when `transport` is `"inline-svg"`)
   - `uri`: `file://...` URI (when `transport` is `"file-uri"`)

3. **`format: "png"` -> `result.image`**
   - `transport`: `"inline-base64" | "file-uri"`
   - `mimeType`: `"image/png"`
   - `data`: Base64-encoded PNG bytes (when `transport` is `"inline-base64"`)
   - `uri`: `file://...` URI (when `transport` is `"file-uri"`)

4. **`format: "rgba"` -> `result.image`**
   - `transport`: `"shared-memory" | "inline-base64"`
   - For `"shared-memory"`:
     ```json
     {
       "transport": "shared-memory",
       "handle": "/psp_shm_1234_1",
       "offset": 0,
       "byteLength": 1920000,
       "stride": 3200,
       "pixelFormat": "rgba8"
     }
     ```
   - For `"inline-base64"`:
     ```json
     {
       "transport": "inline-base64",
       "mimeType": "application/vnd.psp.rgba8",
       "data": "<base64-pixels>"
     }
     ```

---

## 7. Server-to-Client Notifications

### `preview/publishDiagnostics`
Pushes source/layout/render diagnostics for a URI or target:
```json
{
  "jsonrpc": "2.0",
  "method": "preview/publishDiagnostics",
  "params": {
    "uri": "file:///workspace/src/main.dsl",
    "targetId": "psp://target/doc-1",
    "revision": 10,
    "diagnostics": []
  }
}
```

### `preview/didRender`
Optional autonomous render push (e.g., external asset file changed on disk). `params` matches the `preview/render` `result` object.

### `preview/logMessage`
```json
{
  "jsonrpc": "2.0",
  "method": "preview/logMessage",
  "params": {
    "type": 3,
    "message": "Rendered revision 10 in 6ms"
  }
}
```
- `type`: `1` = Error, `2` = Warning, `3` = Info, `4` = Log.

---

## 8. Implementation Checklist for LLMs Generating Code
When generating a PSP client or server from this spec:
1. Frame all messages with `Content-Length: <byte-length>\r\n\r\n` over `stdio` unless another transport is specified.
2. Enforce `preview/initialize` -> `preview/initialized` handshake before rendering.
3. Negotiate format and transport intersection between `clientCapabilities` and server capabilities, falling back gracefully if a preferred format/transport is unsupported.
4. Track `revision` numbers and discard stale render responses or out-of-order updates.
5. Emit `preview/publishDiagnostics` whenever parsing, layout, or asset resolution produces warnings or errors.