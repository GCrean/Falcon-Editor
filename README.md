<p align="center">
  <img src="assets/icon/icon-256.png" alt="Falcon Editor icon" width="128" height="128">
</p>

<h1 align="center">Falcon Editor</h1>

A fast, cross-platform code editor written in Rust on [GPUI](https://www.gpui.rs/), with language servers, a
debugger, build and preview servers, a local AI coding agent and an embedded MCP server. Nothing about a language
is built in: file types, servers and actions are described by small text files you can edit.

Programmed by Gary Crean. Copyright © 2026 Thunderlight Software.

## Features

**Editing**
- Tabs, file explorer, find / replace and search across the workspace, undo / redo, zoom, printing
- Syntax highlighting from TextMate-style grammars (`.sublime-syntax`, dozens of languages included)
- Themes and icon themes (Falcon Light, Midnight, Solarized, Catppuccin, Material, ...) that are plain files
- Command palette (`Ctrl+Shift+P`) and a menu bar for everything

**Protocol clients** — the same configuration style for all four
- **LSP** (Language Server Protocol): diagnostics, hover, go to definition / declaration / type / implementation,
  find references, rename, completion, code folding (chevrons in the gutter, `Ctrl+Shift+[` / `]`), colour swatches, semantic highlighting and formatting (document and selection)
- **DAP** (Debug Adapter Protocol): breakpoints, step over / in / out, pause, call stack, variables, debug console
- **BSP** (Build Server Protocol): build targets, compile / test / run, task progress, build diagnostics
  (View > Build)
- **PSP** (Preview Server Protocol v0.1.0): live preview beside the editor in HTML (embedded web view), SVG, PNG
  and RGBA, over stdio, TCP or a socket / named pipe; diagnostics show as editor squiggles. The preview is
  offered only for files that a preview server can show

**Git**: status marks in the explorer, gutter diff marks, stage / unstage, commit, branches, pull / push / fetch

**Coding agent**: a chat panel that talks to a local model through [Ollama](https://ollama.com) or any
OpenAI-compatible server. It sees the workspace's directory structure and can read, list and search project
files by itself (read-only, inside the workspace; switch it off in Settings > Coding Agent). It can also ask the IDE for the local date, time and time zone. It proposes new files and edits
as reviewable diffs and shell commands you approve.

**MCP servers for the agent**: add [MCP](https://modelcontextprotocol.io) servers under Settings > Coding Agent > MCP
servers: a command line such as `npx -y @modelcontextprotocol/server-filesystem C:\projects`, an HTTP URL
(Streamable HTTP or the older HTTP + SSE, with optional headers such as `Authorization`) or a `host:port`. Their
tools are offered to the agent, which calls them with `mcp` blocks. Each call is asked for in the agent panel with
Allow, Allow and don't ask again, and Deny buttons.

**MCP server**: Falcon Editor can run as a [Model Context Protocol](https://modelcontextprotocol.io) server
(stdio or TCP, read-only by default) so other tools can read files, search and see open buffers and diagnostics.

## Install

Download an installer from the Releases page:

| System | Package |
|---|---|
| Windows | `Falcon-Editor_<version>_x64-setup.exe` (NSIS) or `Falcon-Editor_<version>_x64_en-US.msi` |
| Linux | `Falcon-Editor_<version>_amd64.deb` or the `.AppImage` |
| macOS | `.dmg` (build it on a Mac, see below) |

The preview's web view needs a web engine: WebView2 on Windows (included in current Windows 10 / 11), WebKit on
macOS, and `libwebkit2gtk-4.1` with GTK 3 on Linux (the `.deb` depends on them).

## Build from source

Requires a current stable Rust toolchain.

```sh
cargo run --release -p ide-app          # run
cargo test --workspace                  # tests
```

Linux build dependencies (Debian / Ubuntu):

```sh
sudo apt install build-essential pkg-config libssl-dev libfontconfig-dev libxkbcommon-dev \
     libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev libxcb1-dev libvulkan-dev libasound2-dev \
     libgtk-3-dev libwebkit2gtk-4.1-dev
```

### Installers

Installers are made with [cargo-packager](https://github.com/crabnebula-dev/cargo-packager), configured in
`Packager.toml`. A program can only be packaged for the system it is built on:

| System | Command | Output in `dist/packager/` |
|---|---|---|
| Windows | `powershell -File packaging\build.ps1` | NSIS `.exe` and `.msi` |
| Linux | `packaging/build.sh` | `.deb` and `.AppImage` |
| macOS | `packaging/build.sh` | `.dmg` and `.app` |

See [`packaging/README.md`](packaging/README.md).

## Configuration

Settings live in `~/.falcon-editor` (on Windows `%USERPROFILE%\.falcon-editor`): `settings.toml` plus your own
`actions/`, `grammars/`, `themes/` and `icons/` folders, which win over the ones shipped with the program.

**Action files** (`actions/<File type>.actions`, TOML) define everything for one file type: the extensions, menu
actions with shortcuts, and the servers.

```toml
name = "Python"
extensions = ["py"]

[lsp]                      # language server
command = "pyright-langserver"
args = ["--stdio"]
language_id = "python"

[dap]                      # debug adapter
command = "python"
args = ["-m", "debugpy.adapter"]
adapter_type = "python"
launch_defaults = '{"program":"{file}","cwd":"{dir}"}'

[[action]]                 # menu item and shortcut
id = "run"
label = "Run File"
menu = "Run"
shortcut = "secondary-shift-r"
command = "python"
args = ["{file}"]
```

`[bsp]` (build server) and `[psp]` (preview server) tables work the same way. Servers can also announce
themselves to a project with `.bsp/*.json` and `.psp/*.json` connection files. See [`actions/`](actions) for the
shipped examples and [`actions/README.txt`](actions/README.txt) for every field.

## Command line

```sh
Falcon-Editor [FOLDER_OR_FILE ...]              # open a folder and / or files (file:line:col also works)
Falcon-Editor --mcp-stdio /path/to/project      # headless MCP server on stdio
Falcon-Editor --mcp-tcp=127.0.0.1:7878 --gui    # MCP server on a port, with the window
Falcon-Editor --help
```

MCP tools are read-only unless you pass `--mcp-allow-write` and `--mcp-allow-actions`.

## Documentation, mock servers and examples

- [`docs/`](docs) — reference documents for LSP, DAP, BSP and PSP, and [`docs/psp_support.md`](docs/psp_support.md),
  which lists what of the PSP specification is supported
- [`mock-server/`](mock-server) — small Python implementations of all four protocols, used by the integration tests
- [`examples/`](examples) — sample `.lsp`, `.dap`, `.bsp` and `.psp` files with the configuration to try each client
  against the mock servers

## Project layout

| Crate | Purpose |
|---|---|
| `ide-app` | the GPUI application: windows, panels, menus |
| `ide-core` | text buffers, settings, file tree, search |
| `ide-syntax` | grammar-based highlighting |
| `ide-actions` | action file parsing |
| `ide-transport` | `Content-Length` framed JSON over stdio, TCP and pipes |
| `ide-lsp`, `ide-dap`, `ide-bsp`, `ide-psp` | protocol clients |
| `ide-git` | Git integration through the `git` command line |
| `ide-agent`, `ide-openui` | the local coding agent and its UI language |
| `ide-mcp` | the MCP server |

## License

MIT, see [`LICENSE`](LICENSE). The bundled grammars are from [sublimehq/Packages](https://github.com/sublimehq/Packages);
their license is in `grammars/LICENSE-sublimehq-Packages.txt`.
