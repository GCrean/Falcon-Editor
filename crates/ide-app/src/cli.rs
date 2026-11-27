//! Command-line interface. A plain launch opens the window; the MCP flags run the embedded MCP
//! server instead (headless), unless `--gui` asks for the window as well. The MCP server is
//! configured *only* here: there are no MCP settings in the settings file or the settings screen.
use std::path::PathBuf;

use clap::{Parser, ValueEnum};
use gpui::{App, Global};

/// Where a bare `--mcp-tcp` (no address) listens.
pub const DEFAULT_TCP_BIND: &str = "127.0.0.1:7878";

const AFTER_HELP: &str = "\
MCP SERVER:
  Started with --mcp-stdio and/or --mcp-tcp, the IDE runs HEADLESS: no window, no GPU or UI startup,
  just an MCP server for the workspace folder. Messages are newline-delimited JSON-RPC 2.0. stdio and
  TCP can be enabled together; with stdio the process exits when the client closes the connection.
  Add --gui to open the window as well (it then also serves the editor's open buffers/diagnostics).

  --mcp-stdio             for clients that launch the IDE as a subprocess; stdout carries only protocol
                          messages. Example client config:
                            { \"command\": \"Falcon-Editor\", \"args\": [\"--mcp-stdio\", \"/path/to/project\"] }
  --mcp-tcp=127.0.0.1:7878  listen on a local port. Without an address, 127.0.0.1:7878 is used.
                          Put folders before this flag, or write --mcp-tcp=HOST:PORT.

  The MCP server has no settings screen or settings-file options: everything is set by these flags.

  Tools are read-only by default (list/read/search files, list actions; with --gui also open buffers
  and diagnostics). Add --mcp-allow-write and --mcp-allow-actions to let clients write files and run
  actions. Anything that can connect to the TCP port can use the enabled tools; keep it on 127.0.0.1.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum McpMode {
    Stdio,
    Tcp,
}

#[derive(Parser, Debug)]
#[command(name = "Falcon-Editor", version, about = "A GPUI-based code editor with LSP, DAP, a local coding agent and an embedded MCP server", after_help = AFTER_HELP)]
pub struct Cli {
    /// Files to open, or a folder to use as the workspace root
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Serve MCP over stdin/stdout (newline-delimited JSON-RPC) while the window runs
    #[arg(long = "mcp-stdio")]
    pub mcp_stdio: bool,

    /// Serve MCP over TCP; HOST:PORT is optional (default: the address in Settings, 127.0.0.1:7878)
    #[arg(long = "mcp-tcp", value_name = "HOST:PORT", num_args = 0..=1, default_missing_value = "", value_parser = parse_bind)]
    pub mcp_tcp: Option<String>,

    /// Alternative spelling of the two flags above: --mcp stdio, --mcp tcp (repeatable, or stdio,tcp)
    #[arg(long = "mcp", value_name = "MODE", value_enum, value_delimiter = ',')]
    pub mcp: Vec<McpMode>,

    /// Open the window even when serving MCP (MCP flags otherwise run the IDE headless)
    #[arg(long = "gui", alias = "window")]
    pub gui: bool,

    /// Let MCP clients write files inside the workspace
    #[arg(long = "mcp-allow-write")]
    pub mcp_allow_write: bool,

    /// Let MCP clients run the configured file-type actions
    #[arg(long = "mcp-allow-actions")]
    pub mcp_allow_actions: bool,
}

/// Accepts `host:port` (IPv6 as `[::1]:7878`) or an empty value meaning "use the default".
fn parse_bind(s: &str) -> Result<String, String> {
    if s.is_empty() {
        return Ok(String::new());
    }
    let (host, port) = s
        .rsplit_once(':')
        .ok_or_else(|| format!("'{s}' is not HOST:PORT. If you meant to open a folder, put it before --mcp-tcp or write --mcp-tcp=HOST:PORT"))?;
    if host.is_empty() {
        return Err(format!("'{s}' has no host (try 127.0.0.1:{port})"));
    }
    port.parse::<u16>().map_err(|_| format!("'{port}' is not a valid port number (0-65535)"))?;
    Ok(s.to_string())
}

/// A path from the command line: what to open and, for `file:line[:column]`, where to put the caret
/// (0-based line and column).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub goto: Option<(usize, usize)>,
}

/// Turn a command-line argument into a [`Target`]. Quotes left over from a shell that mangled a path
/// ending in a backslash (`"C:\my dir\"` arrives as `C:\my dir"`) are dropped, and a trailing
/// `:line` or `:line:column` is split off when the path without it exists.
pub fn parse_target(arg: &std::path::Path) -> Target {
    let text = arg.to_string_lossy();
    let trimmed = text.trim().trim_matches('"');
    let plain = PathBuf::from(trimmed);
    if plain.exists() {
        return Target { path: plain, goto: None };
    }
    let mut base = trimmed;
    let mut numbers: Vec<usize> = Vec::new();
    while numbers.len() < 2 {
        match base.rsplit_once(':') {
            // `head.len() > 1` keeps the drive letter of `C:\file` from being taken for a position.
            Some((head, tail)) if head.len() > 1 && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => {
                numbers.push(tail.parse().unwrap_or(1));
                base = head;
            }
            _ => break,
        }
    }
    if !numbers.is_empty() && PathBuf::from(base).exists() {
        let column = if numbers.len() == 2 { numbers[0] } else { 1 };
        let line = *numbers.last().unwrap_or(&1);
        return Target { path: PathBuf::from(base), goto: Some((line.saturating_sub(1), column.saturating_sub(1))) };
    }
    Target { path: plain, goto: None }
}

/// What the command line asked for; kept as a global so Settings can show who is in control.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliOverrides {
    pub stdio: bool,
    /// `Some("")` = TCP requested without an address.
    pub tcp: Option<String>,
    pub allow_write: bool,
    pub allow_actions: bool,
}

impl Global for CliOverrides {}

impl Cli {
    /// MCP flags on the command line mean "run as a server": no window unless `--gui` is given.
    pub fn headless(&self) -> bool {
        let o = self.overrides();
        (o.stdio || o.tcp.is_some()) && !self.gui
    }

    pub fn overrides(&self) -> CliOverrides {
        CliOverrides {
            stdio: self.mcp_stdio || self.mcp.contains(&McpMode::Stdio),
            // An explicit address wins over the bare `--mcp tcp` spelling.
            tcp: match (&self.mcp_tcp, self.mcp.contains(&McpMode::Tcp)) {
                (Some(addr), _) => Some(addr.clone()),
                (None, true) => Some(String::new()),
                (None, false) => None,
            },
            allow_write: self.mcp_allow_write,
            allow_actions: self.mcp_allow_actions,
        }
    }
}

/// The MCP configuration in force, derived from the command line alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpConfig {
    pub stdio: bool,
    /// Resolved `host:port` to listen on, if TCP was requested.
    pub tcp: Option<String>,
    pub allow_write: bool,
    pub allow_actions: bool,
}

pub fn resolve(cli: &CliOverrides) -> McpConfig {
    McpConfig {
        stdio: cli.stdio,
        tcp: cli.tcp.as_ref().map(|addr| if addr.is_empty() { DEFAULT_TCP_BIND.to_string() } else { addr.clone() }),
        allow_write: cli.allow_write,
        allow_actions: cli.allow_actions,
    }
}

pub fn effective(cx: &App) -> McpConfig {
    resolve(&cx.try_global::<CliOverrides>().cloned().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn paths_from_the_command_line_are_cleaned_and_positions_split_off() {
        use super::{parse_target, Target};
        let dir = std::env::temp_dir().join(format!("falcon-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("my dir")).unwrap();
        std::fs::write(dir.join("a.rs"), "x").unwrap();
        let file = dir.join("a.rs");
        let target = |s: &str| parse_target(Path::new(s));
        assert_eq!(target(&format!("{}:12", file.display())), Target { path: file.clone(), goto: Some((11, 0)) });
        assert_eq!(target(&format!("{}:12:5", file.display())), Target { path: file.clone(), goto: Some((11, 4)) });
        assert_eq!(target(&format!("{}", file.display())), Target { path: file.clone(), goto: None });
        // A folder whose closing quote swallowed the backslash.
        let folder = dir.join("my dir");
        assert_eq!(target(&format!("{}\"", folder.display())).path, folder);
        assert_eq!(target(&format!("\"{}\"", file.display())).path, file);
        // A file that does not exist yet keeps its name, digits and all.
        let missing = format!("{}:7", dir.join("new.txt").display());
        assert_eq!(target(&missing), Target { path: PathBuf::from(&missing), goto: None });
        std::fs::remove_dir_all(&dir).ok();
    }

    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("Falcon-Editor").chain(args.iter().copied()))
    }

    #[test]
    fn plain_launch_enables_nothing() {
        let cli = parse(&["src/main.rs", "."]).unwrap();
        assert_eq!(cli.paths.len(), 2);
        assert_eq!(cli.overrides(), CliOverrides::default());
    }

    #[test]
    fn flags_and_alternative_spellings() {
        assert!(parse(&["--mcp-stdio"]).unwrap().overrides().stdio);
        assert_eq!(parse(&["--mcp-tcp", "127.0.0.1:9000"]).unwrap().overrides().tcp.as_deref(), Some("127.0.0.1:9000"));
        assert_eq!(parse(&["--mcp-tcp=0.0.0.0:1"]).unwrap().overrides().tcp.as_deref(), Some("0.0.0.0:1"));
        assert_eq!(parse(&["--mcp-tcp"]).unwrap().overrides().tcp.as_deref(), Some(""), "bare flag = default address");
        assert_eq!(parse(&["--mcp-tcp=[::1]:7878"]).unwrap().overrides().tcp.as_deref(), Some("[::1]:7878"));

        let both = parse(&["--mcp", "stdio", "--mcp", "tcp"]).unwrap().overrides();
        assert!(both.stdio && both.tcp.as_deref() == Some(""));
        let csv = parse(&["--mcp", "stdio,tcp"]).unwrap().overrides();
        assert!(csv.stdio && csv.tcp.is_some());
        let mixed = parse(&["--mcp", "tcp", "--mcp-tcp=127.0.0.1:5"]).unwrap().overrides();
        assert_eq!(mixed.tcp.as_deref(), Some("127.0.0.1:5"), "an explicit address wins");

        let perms = parse(&["--mcp-allow-write", "--mcp-allow-actions"]).unwrap().overrides();
        assert!(perms.allow_write && perms.allow_actions);
        let all = parse(&["proj", "--mcp-stdio", "--mcp-tcp=127.0.0.1:7"]).unwrap().overrides();
        assert!(all.stdio && all.tcp.is_some(), "stdio and tcp can run together with the window");
    }

    #[test]
    fn mcp_flags_mean_headless_unless_gui_is_requested() {
        assert!(!parse(&[]).unwrap().headless(), "a plain launch opens the window");
        assert!(!parse(&["file.rs", "--mcp-allow-write"]).unwrap().headless(), "permissions alone do not start a server");
        for args in [&["--mcp-stdio"][..], &["--mcp-tcp"], &["--mcp-tcp=127.0.0.1:1"], &["--mcp", "tcp"], &["--mcp-stdio", "--mcp-tcp"]] {
            assert!(parse(args).unwrap().headless(), "{args:?}");
        }
        assert!(!parse(&["--mcp-stdio", "--gui"]).unwrap().headless(), "--gui keeps the window");
        assert!(!parse(&["--mcp-tcp", "--window"]).unwrap().headless(), "--window is an alias");
    }

    #[test]
    fn bad_values_are_rejected_with_help() {
        for bad in ["--mcp-tcp=localhost", "--mcp-tcp=:80", "--mcp-tcp=h:99999", "--mcp-tcp=h:abc"] {
            assert!(parse(&[bad]).is_err(), "{bad}");
        }
        let swallowed = parse(&["--mcp-tcp", "my-folder"]).unwrap_err().to_string();
        assert!(swallowed.contains("put it before --mcp-tcp"), "{swallowed}");
        assert!(parse(&["--mcp", "udp"]).is_err());
        assert!(parse(&["--help"]).is_err() && parse(&["--version"]).is_err(), "clap reports these as early exits");
    }

    #[test]
    fn config_comes_from_the_command_line_only() {
        let nothing = resolve(&CliOverrides::default());
        assert_eq!(nothing, McpConfig { stdio: false, tcp: None, allow_write: false, allow_actions: false });

        let bare = resolve(&CliOverrides { tcp: Some(String::new()), ..Default::default() });
        assert_eq!(bare.tcp.as_deref(), Some(DEFAULT_TCP_BIND), "bare --mcp-tcp uses the built-in address");
        let explicit = resolve(&CliOverrides { tcp: Some("127.0.0.1:1".into()), ..Default::default() });
        assert_eq!(explicit.tcp.as_deref(), Some("127.0.0.1:1"));

        let all = resolve(&CliOverrides { stdio: true, tcp: Some("[::1]:9".into()), allow_write: true, allow_actions: true });
        assert_eq!(all, McpConfig { stdio: true, tcp: Some("[::1]:9".into()), allow_write: true, allow_actions: true });

        // Permissions are independent flags; each defaults to off.
        let only_actions = resolve(&CliOverrides { allow_actions: true, ..Default::default() });
        assert!(only_actions.allow_actions && !only_actions.allow_write);
    }
}
