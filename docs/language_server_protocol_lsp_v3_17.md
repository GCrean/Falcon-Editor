# Language Server Protocol (LSP) Reference v3.17 (LLM Reference)

Condensed reference of the parts of LSP that Falcon Editor (`crates/ide-lsp`) uses. Full specification: https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/

## 1. Purpose & Design Goals
LSP is a JSON-RPC 2.0 protocol between an editor (client) and a language server that provides diagnostics, hover, navigation, completion and refactoring for one language, decoupled from the editor UI.

Key invariants:
- **Requests vs notifications:** requests carry an `id` and get exactly one response (`result` or `error`); notifications carry no `id` and get none.
- **Cancellation:** `$/cancelRequest` with `{"id": <request-id>}`; a cancelled request is answered with error `-32800` (RequestCancelled).
- **Document sync:** the client owns document text. After `textDocument/didOpen`, every edit is sent as `didChange` with a strictly increasing `version`.
- **Clean stdio:** on stdio, `stdout` carries ONLY framed messages; logs go to `stderr` or `window/logMessage`.
- **Positions** are 0-based; `character` counts UTF-16 code units by default.

## 2. Wire Framing & Transport
```http
Content-Length: <byte-length>\r\n
\r\n
<json-rpc-2.0-object>
```
Transports: `stdio` (default child process), TCP, Unix domain socket / Windows named pipe.

Falcon configuration: a `[lsp]` table in an action file (`~/.falcon-editor/actions/*.actions`) with `command`, `args`, `language_id`, `root_markers`, `env`, optional `port` (TCP instead of stdio). See `examples/`.

## 3. Core Types
- `Position` `{line, character}`; `Range` `{start, end}`; `Location` `{uri, range}`; `LocationLink` `{targetUri, targetRange, targetSelectionRange, originSelectionRange?}`
- `TextDocumentIdentifier` `{uri}`; `VersionedTextDocumentIdentifier` `{uri, version}`; `TextDocumentItem` `{uri, languageId, version, text}`
- `TextEdit` `{range, newText}`; `WorkspaceEdit` `{changes?: {uri: TextEdit[]}, documentChanges?: [...]}`
- `Diagnostic` `{range, severity?, code?, source?, message, relatedInformation?, tags?}`; severity `1` Error, `2` Warning, `3` Information, `4` Hint
- `MarkupContent` `{kind: "plaintext"|"markdown", value}`
- `CompletionItem` `{label, kind?, detail?, documentation?, insertText?, textEdit?, sortText?, filterText?}`

## 4. Lifecycle
### `initialize` (Client -> Server Request)
```json
{ "processId": 1234, "rootUri": "file:///workspace", "workspaceFolders": [{"uri": "file:///workspace", "name": "workspace"}],
  "capabilities": { "textDocument": { "hover": {"contentFormat": ["markdown", "plaintext"]}, "completion": {}, "publishDiagnostics": {} } } }
```
### `initialize` (Server -> Client Response)
```json
{ "capabilities": {
    "textDocumentSync": { "openClose": true, "change": 1, "save": { "includeText": true } },
    "hoverProvider": true, "definitionProvider": true, "declarationProvider": true,
    "typeDefinitionProvider": true, "implementationProvider": true, "referencesProvider": true,
    "renameProvider": true, "completionProvider": { "triggerCharacters": ["."] } },
  "serverInfo": { "name": "example-ls", "version": "1.0" } }
```
`change`: `0` none, `1` full text, `2` incremental. Capability values may be `true` or an options object.
### `initialized` (Client -> Server Notification) — sent after the response; params `{}`.
### `shutdown` (Request, result `null`) then `exit` (Notification) — the server process ends after `exit`.

## 5. Text Document Synchronization (Notifications, Client -> Server)
- `textDocument/didOpen` `{textDocument: TextDocumentItem}`
- `textDocument/didChange` `{textDocument: {uri, version}, contentChanges: [{text}] | [{range, text}]}`
- `textDocument/didSave` `{textDocument, text?}`
- `textDocument/didClose` `{textDocument}`

## 6. Language Features (Requests, Client -> Server)
All take `{textDocument: {uri}, position}` unless noted.
| Method | Result |
|---|---|
| `textDocument/hover` | `Hover {contents: MarkupContent \| MarkedString \| MarkedString[], range?}` or `null` |
| `textDocument/definition`, `declaration`, `typeDefinition`, `implementation` | `Location \| Location[] \| LocationLink[] \| null` |
| `textDocument/references` (+ `context: {includeDeclaration}`) | `Location[] \| null` |
| `textDocument/rename` (+ `newName`) | `WorkspaceEdit \| null` |
| `textDocument/completion` (+ optional `context`) | `CompletionItem[] \| {isIncomplete, items}` |

Method-not-supported answers use error `-32601`; a server must only be asked for features its capabilities announce.

## 7. Server-to-Client Messages
### `textDocument/publishDiagnostics` (Notification)
`{uri, version?, diagnostics: Diagnostic[]}` — replaces **all** diagnostics previously published for `uri`; an empty array clears them.
### `window/logMessage`, `window/showMessage` (Notifications) `{type: 1..4, message}`
### `window/workDoneProgress/create` (Request) and `$/progress` (Notification) — progress reporting; the client replies `null` to `create`.
### `client/registerCapability` (Request) — dynamic capabilities; Falcon replies `null`.
### `workspace/configuration` (Request) — Falcon replies with an array of `null`s.

## 8. Error Codes
`-32700` parse error, `-32600` invalid request, `-32601` method not found, `-32602` invalid params, `-32603` internal error, `-32002` ServerNotInitialized, `-32800` RequestCancelled, `-32801` ContentModified.

## 9. Falcon Editor Support
Supported: initialize/initialized/shutdown/exit, full-text sync (open/change/save/close), diagnostics (squiggles, status counts), hover, definition, declaration, type definition, implementation, references, rename (`changes` and `documentChanges`), completion, folding ranges (`textDocument/foldingRange`, line folding only: the first line stays, the rest collapses; Fold / Unfold / Fold All / Unfold All in the editor context menu, gutter chevrons, `...` marker) and document colours (`textDocument/documentColor`, a swatch after the line's text; `colorPresentation` / the colour picker is not implemented), semantic tokens (`full`, `full/delta` against the previous answer, and `range`: a big file's first colours come from a `range` request for its top, a range-only server gets one `range` request over the whole file; relative encoding, painted over the grammar's colours using the active theme's colour for each token type; token modifiers are not used; `workspace/semanticTokens/refresh` re-requests the tokens), formatting (`textDocument/formatting` and `rangeFormatting`: Edit > Format Document `Shift+Alt+F`, Format Selection `Ctrl+Shift+Alt+F`, also in the editor context menu; one undo step, the caret stays put; `tabSize` / `insertSpaces` come from the editor settings), server settings (`init_options` in the `[lsp]` table, a JSON object sent as `initializationOptions` and as the answer to `workspace/configuration`; e.g. `init_options = '{"semanticTokens": true}'` makes gopls send semantic tokens), `window/logMessage`, dynamic registration replies.
Not supported: code actions, formatting, signature help, document/workspace symbols, inlay hints, incremental sync.

## 10. Implementation Checklist for LLMs Generating Code
1. Read framed messages; answer every request exactly once; never write non-protocol bytes to stdout.
2. Return capabilities only for features you implement.
3. Track document text by `uri` from `didOpen`/`didChange`; republish diagnostics after each change.
4. Use 0-based positions; keep `Range.end` >= `start`.
5. Reply to `shutdown` with `null`, exit on `exit`.

A runnable reference server is in `mock-server/lsp_mock_server.py`.
