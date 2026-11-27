# Debug Adapter Protocol (DAP) Reference (LLM Reference)

Condensed reference of the parts of DAP that Falcon Editor (`crates/ide-dap`) uses. Full specification: https://microsoft.github.io/debug-adapter-protocol/specification

## 1. Purpose & Design Goals
DAP standardizes communication between an editor and a debug adapter that controls a debuggee. It is **not** JSON-RPC: it has its own message envelope with a `seq` counter.

Key invariants:
- Every message has `seq` (unique, increasing per sender) and `type`: `request`, `response` or `event`.
- A `response` carries `request_seq`, `success`, `command`, optional `message` (on failure) and `body`.
- Order matters: the adapter sends the `initialized` event when it can accept configuration; the client then sends breakpoints and finally `configurationDone`.
- Some adapters (debugpy) answer `launch`/`attach` only **after** `configurationDone`, so a client must not wait for the launch response before sending configuration.

## 2. Wire Framing & Transport
Same `Content-Length` framing as LSP:
```http
Content-Length: <byte-length>\r\n
\r\n
<json-object>
```
Transports: stdio, or TCP (e.g. `dlv dap --listen=127.0.0.1:PORT`).

Falcon configuration: a `[dap]` table in an action file with `command`, `args`, `adapter_type`, optional `port` (TCP, `{port}` substituted in args), `extensions`, `launch_defaults` (JSON; `{file}`, `{workspace}` placeholders). See `examples/`.

## 3. Message Shapes
```json
{ "seq": 1, "type": "request",  "command": "initialize", "arguments": { "adapterID": "go", "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path" } }
{ "seq": 1, "type": "response", "request_seq": 1, "success": true, "command": "initialize", "body": { "supportsConfigurationDoneRequest": true } }
{ "seq": 2, "type": "event",    "event": "stopped", "body": { "reason": "breakpoint", "threadId": 1, "allThreadsStopped": true } }
```

## 4. Core Types
- `Source` `{name?, path?, sourceReference?}`
- `SourceBreakpoint` `{line, column?, condition?, hitCondition?, logMessage?}`; `Breakpoint` `{verified, line?, message?}`
- `Thread` `{id, name}`
- `StackFrame` `{id, name, source?, line, column, endLine?, endColumn?}`
- `Scope` `{name, variablesReference, expensive}`
- `Variable` `{name, value, type?, variablesReference, namedVariables?, indexedVariables?}` (`variablesReference > 0` means children can be fetched)

## 5. Session Flow
1. `initialize` request -> response with capabilities.
2. `launch` (or `attach`) request with adapter-specific arguments (e.g. `program`, `cwd`, `mode`).
3. Adapter sends the `initialized` event.
4. Client sends `setBreakpoints` (one request per source, full list of lines), optionally `setExceptionBreakpoints`, then `configurationDone`.
5. Debuggee runs; adapter sends `stopped`, `output`, `thread`, `continued`, `exited`, `terminated` events.
6. Client drives: `threads`, `stackTrace`, `scopes`, `variables`, `continue`, `next`, `stepIn`, `stepOut`, `pause`.
7. `disconnect` (optionally `terminateDebuggee`) ends the session.

## 6. Requests (Client -> Adapter)
| Command | Arguments | Body |
|---|---|---|
| `initialize` | `adapterID, clientID, linesStartAt1, columnsStartAt1, pathFormat` | capabilities |
| `launch` / `attach` | adapter specific | — |
| `setBreakpoints` | `source, breakpoints[]` | `breakpoints: Breakpoint[]` |
| `configurationDone` | — | — |
| `threads` | — | `threads` |
| `stackTrace` | `threadId, startFrame?, levels?` | `stackFrames, totalFrames?` |
| `scopes` | `frameId` | `scopes` |
| `variables` | `variablesReference` | `variables` |
| `continue` | `threadId` | `allThreadsContinued?` |
| `next`, `stepIn`, `stepOut` | `threadId` | — |
| `pause` | `threadId` | — |
| `disconnect` | `terminateDebuggee?` | — |

Unsupported commands are answered with `success: false` and a `message`.

## 7. Events (Adapter -> Client)
- `initialized` — configuration may begin.
- `stopped` `{reason: "breakpoint"|"step"|"pause"|"exception"|..., threadId?, allThreadsStopped?, text?}`
- `continued` `{threadId, allThreadsContinued?}`
- `output` `{category?: "console"|"stdout"|"stderr"|"telemetry", output}`
- `thread` `{reason: "started"|"exited", threadId}`
- `exited` `{exitCode}` — the debuggee ended; `terminated` — the session ended.
- `breakpoint`, `module`, `loadedSource` — informational.

## 8. Reverse Requests (Adapter -> Client)
`runInTerminal` and `startDebugging`. Falcon answers `success: false` (unsupported); adapters fall back to launching the program themselves.

## 9. Falcon Editor Support
Supported: launch and attach, line breakpoints (set before `configurationDone`, updated live), continue, step over/in/out, pause, threads, call stack, locals/scopes/variables tree, output and adapter log lines, terminate/disconnect, TCP and stdio adapters.
Not supported: conditional/function/data breakpoints, exception breakpoint filters, `evaluate`/watch, `runInTerminal`, disassembly, memory, multi-session (`startDebugging`).

## 10. Implementation Checklist for LLMs Generating Code
1. Number every outgoing message with an increasing `seq`; echo `request_seq` in responses.
2. Send `initialized` only after `launch`/`attach` is accepted; finish configuration on `configurationDone`.
3. Send `stopped` with a `reason` and `threadId`; send `exited` then `terminated` when the debuggee ends.
4. Keep line numbers 1-based (unless the client said otherwise).
5. Answer unknown commands with `success: false`.

A runnable reference adapter is in `mock-server/dap_mock_server.py` (debugs the lines of a text file).
