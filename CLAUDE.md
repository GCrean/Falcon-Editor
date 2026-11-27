# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Falcon Editor: a cross-platform code editor in Rust on GPUI 0.2.2 (binary `Falcon-Editor`, crate `ide-app`). Windows is the
development and test platform; Linux and macOS code paths exist but are only ever built through WSL / CI.

## Commands

```sh
cargo run --release -p ide-app                 # run the editor (args: folders / files, file:line:col, --mcp-stdio, --mcp-tcp, --gui)
cargo test --workspace                         # all tests
cargo test -p ide-psp --test mock_server       # one integration test file
cargo test -p ide-agent proposals::            # tests by name filter
cargo build --release -p ide-app               # fails with "Access is denied" while a Falcon-Editor.exe from target/ is running
powershell -File packaging\build.ps1           # Windows installers (NSIS + MSI) into dist/packager (cargo-packager, Packager.toml)
packaging/build.sh                             # Linux .deb/.AppImage (or macOS .dmg); I build it inside WSL from a copy of the repo
```

- No lint config; `cargo check -p ide-app` is the quick compile check (the `proc-macro-error2` future-incompat warning is expected).
- `FALCON_EDITOR_CONFIG_DIR=<dir>` redirects the user config (`settings.toml`, `actions/`, ...) — use it for any manual run so the
  real `~/.falcon-editor` is untouched.
- Integration tests in `crates/*/tests/mock_server.rs` start the Python servers in `mock-server/` and pass (skip) when
  `python`/`python3` is missing. `crates/ide-lsp/tests/gopls.rs` and `ide-dap/tests/delve.rs` use real tools and skip likewise.
- `examples/` is a ready workspace for trying every protocol by hand; see `examples/README.md`.
- Working-copy files use CRLF on Windows (git warns about LF→CRLF); preserve the existing line endings when editing programmatically.
- `vendor/xattr` is a patched copy (`[patch.crates-io]`): xattr 0.2.3, pulled in by gpui, fails to compile on Linux with current libc.

## Architecture

Workspace crates under `crates/`; the GUI is only `ide-app`, everything else is GUI-independent and unit-testable:

- `ide-core` settings (`settings.toml`, incl. `AgentSettings`, `McpServerConfig`), buffers, file tree, `sandbox::resolve_in_workspace`
  (the path jail shared by the agent and MCP server). `ide-syntax` grammar highlighting. `ide-git` wraps the `git` CLI.
- `ide-transport` `Content-Length` framed JSON over stdio / TCP / Unix socket / Windows named pipe (`Connection`, `ProcessSpec`).
  Used by the four protocol clients `ide-lsp`, `ide-dap`, `ide-bsp`, `ide-psp`. They all share one shape: `Client::start(conn, ..., events_tx)`
  does the handshake, requests are awaited via a pending-id map, server pushes arrive as events on an mpsc channel.
- `ide-actions` parses per-file-type `*.actions` TOML files (`actions/` in the repo ships defaults; users' copies in
  `~/.falcon-editor/actions` win) and edits them textually (`upsert_table`, `remove_table`, `set_table_enabled`).
- `ide-agent` local-LLM engine (Ollama / OpenAI-compatible streaming) plus the agent's text protocol; `ide-openui` generative UI;
  `ide-mcp` is both the MCP **server** (`--mcp-*`) and an MCP **client** (`client.rs`: stdio, TCP, Streamable HTTP, legacy HTTP+SSE).

### How servers get configured and started

LSP/DAP/BSP/PSP servers are defined by `[lsp]`/`[dap]`/`[bsp]`/`[psp]` tables inside action files, one server of each kind per file type.
`ide-app/src/servers.rs` derives `LspServerConfig` etc. from `ActionSet` into `SettingsStore` (these are *not* persisted in
`settings.toml`) and also adds/removes/enables servers by editing the action files. Each protocol has a hub entity in `ide-app`
(`lsp_hub`, `debug_hub`, `bsp_hub`, `psp_hub`; plus `agent_mcp::McpHub` for the agent's MCP servers) that starts servers lazily when a
matching file opens, and `reconcile()`s on settings change (debounced in `workspace.rs`). BSP/PSP servers can also be announced in
`<workspace>/.bsp/*.json` / `.psp/*.json`. MCP servers for the agent are the exception: they live in `settings.toml` under
`[[agent.mcp_servers]]`.

### The coding agent

The model talks to the IDE through fenced blocks in its reply, parsed by `ide-agent/src/proposals.rs` (`parse_response`):
`<<<<<<< SEARCH/REPLACE` and `<<<<<<< NEW` blocks and ```` ```run ```` are *proposals* (shown as cards, applied only on click);
```` ```read/list/search/time/mcp ```` are *tool calls* the IDE answers itself and feeds back as the next user message
(`workspace.rs::run_agent_tools`, bounded to 8 rounds). MCP tool calls ask for authorization in the agent panel
(`AuthChoice::Allow/Always/Deny`; "Always" sets `auto_approve`). System prompt text lives in `ide-agent/src/context.rs`; the panel is
`ide-app/src/agent_panel.rs`. To test the loop without a model, point `agent.base_url` at a small fake Ollama (`/api/tags`,
streaming `/api/chat`).

### Preview (PSP)

`ide-psp` decodes frames (html/svg/png/rgba; transports inline, file-uri, shared-memory) and composes HTML (`compose_html`, `apply_patches`).
`ide-app/src/psp_hub.rs` keeps monotonic revisions and drops stale frames; HTML is shown in a `wry` web view (`webview_host.rs`) that,
on Windows, lives in its own owned popup window on its own thread. The Preview option is only offered while the active file has a target.

### GPUI notes learned the hard way

- UI is `Workspace` (`workspace.rs` + `workspace/{ui,menubar,files,git,...}.rs`): a left activity bar (replaces the old View menu),
  explorer, tabs, bottom panels, right-docked agent/preview. Settings live in `settings_view.rs` (one page per server kind + Editor,
  Coding Agent, MCP Servers).
- Layout bugs show up only at some window sizes: a bare text `div` as a child of an un-sized flex column can collapse to one
  character wide in wide windows — put text in a flex row or use `Self::row`/`.w_full()` patterns that already work. Verify UI changes by
  screenshot at both a small and a full-screen window.
- Never create a WebView2 or call `window.prompt` re-entrantly inside a GPUI update; `insert_hitbox` only works in prepaint; GPUI draws
  through DirectComposition so child HWNDs are invisible.

## Docs

`docs/` holds protocol reference summaries (LSP, DAP, BSP, PSP spec) and `docs/psp_support.md` (what of PSP is implemented);
`mock-server/README.md` describes the Python mock servers (LSP, DAP, BSP, PSP, MCP incl. HTTP modes) used by tests and `examples/`.
