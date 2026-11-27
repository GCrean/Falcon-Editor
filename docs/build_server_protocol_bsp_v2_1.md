# Build Server Protocol (BSP) Reference v2.1.0 (LLM Reference)

Condensed reference of the parts of BSP that Falcon Editor (`crates/ide-bsp`) uses. Full specification: https://build-server-protocol.github.io/docs/specification

## 1. Purpose & Design Goals
BSP is a JSON-RPC 2.0 protocol (modeled on LSP) between an IDE and a build tool (sbt, Bloop, Gradle/Maven bridges, ...). The server exposes **build targets** and runs compile, test and run on them, reporting progress, logs and diagnostics.

Key invariants:
- Method names use `build/` for lifecycle, `workspace/` for the target list, `buildTarget/` for actions.
- Long-running requests (`compile`, `test`, `run`) emit `build/taskStart` / `build/taskProgress` / `build/taskFinish` notifications while running, and respond when done with a `statusCode`.
- Diagnostics are pushed as `build/publishDiagnostics`; `reset: true` replaces earlier diagnostics for that document and target.
- `originId` (client-chosen) is echoed so the client can match results to its requests.

## 2. Wire Framing & Transport
`Content-Length` framing as in LSP. Transports: stdio (default), TCP, Unix socket / named pipe.

**Connection files:** `<workspace>/.bsp/<server>.json`
```json
{ "name": "sbt", "version": "1.9.0", "bspVersion": "2.1.0", "languages": ["scala", "java"], "argv": ["sbt", "-bsp"] }
```
Falcon also accepts a `[bsp]` table in an action file (`command`, `args`, `languages`, ...).

## 3. Core Types
- `BuildTargetIdentifier` `{uri}`
- `BuildTarget` `{id, displayName?, baseDirectory?, tags[], languageIds[], dependencies[], capabilities: {canCompile, canTest, canRun, canDebug?}}`
- Tags: `application`, `library`, `test`, `integration-test`, `benchmark`, `no-ide`
- `StatusCode`: `1` OK, `2` Error, `3` Cancelled
- `TaskId` `{id, parents?}`
- `Diagnostic` (LSP shape; severity 1 Error, 2 Warning, 3 Info, 4 Hint)
- `MessageType` `1` Error, `2` Warning, `3` Info, `4` Log

## 4. Lifecycle
### `build/initialize` (Request)
```json
{ "displayName": "Falcon Editor", "version": "0.1.0", "bspVersion": "2.1.0", "rootUri": "file:///workspace",
  "capabilities": { "languageIds": ["scala", "java"] } }
```
### Response
```json
{ "displayName": "sbt", "version": "1.9.0", "bspVersion": "2.1.0",
  "capabilities": { "compileProvider": {"languageIds": ["scala"]}, "testProvider": {"languageIds": ["scala"]},
                    "runProvider": {"languageIds": ["scala"]}, "canReload": true } }
```
### `build/initialized` (Notification, `{}`), `build/shutdown` (Request, result `null`), `build/exit` (Notification).

## 5. Requests (Client -> Server)
| Method | Params | Result |
|---|---|---|
| `workspace/buildTargets` | — | `{targets: BuildTarget[]}` |
| `workspace/reload` | — | `null` (server may then send `buildTarget/didChange`) |
| `buildTarget/compile` | `{targets, originId?, arguments?}` | `{originId?, statusCode}` |
| `buildTarget/test` | `{targets, originId?, arguments?}` | `{originId?, statusCode}` |
| `buildTarget/run` | `{target, originId?, arguments?}` | `{originId?, statusCode}` |
| `buildTarget/sources`, `dependencySources`, `resources`, `cleanCache` | `{targets}` | (not used by Falcon) |

## 6. Notifications (Server -> Client)
- `build/taskStart` `{taskId, message?, dataKind?, data?}`; `build/taskProgress` `{taskId, message?, total?, progress?, unit?}`; `build/taskFinish` `{taskId, status, message?}`
- `build/publishDiagnostics` `{textDocument: {uri}, buildTarget: {uri}, originId?, diagnostics, reset}`
- `build/logMessage` `{type, message, task?, originId?}`; `build/showMessage`
- `buildTarget/didChange` `{changes: [{target, kind: 1 created | 2 changed | 3 deleted}]}` — the client should re-fetch targets.

## 7. Falcon Editor Support
Supported: initialize/initialized/shutdown/exit, build targets (Build panel), compile, test, run, reload, task progress, diagnostics (editor squiggles and status counts), log messages, `.bsp/*.json` discovery and `[bsp]` action tables, `Build > Compile All`.
Not supported: sources/resources/dependency requests, debug sessions (`debugSession/start`), `workspace/waitForBuildTargetChanges`, test-result data (`dataKind` payloads are shown as text only).

## 8. Implementation Checklist for LLMs Generating Code
1. Respond to `build/initialize` with `bspVersion` and the providers you implement.
2. Bracket each task with `taskStart` / `taskFinish` using the same `taskId`.
3. Send `publishDiagnostics` with `reset: true` after each compile so stale errors clear.
4. Return `statusCode` 1 only when nothing failed.
5. Answer unknown requests with `-32601`.

A runnable reference server is in `mock-server/bsp_mock_server.py` (targets `app` and `lib`).
