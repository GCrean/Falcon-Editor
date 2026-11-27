# Falcon Editor installers

Programmed by Gary Crean. Copyright © 2026 Thunderlight Software.

The installers are made by [cargo-packager](https://github.com/crabnebula-dev/cargo-packager). Everything it
needs is in `Packager.toml` in the repository root: name, publisher, copyright, icons, and the `grammars`,
`icons`, `themes` and `actions` folders that go into every installer.

A program can only be built for the system it runs on, so run the script on each platform:

| System  | Command (from the repository root)          | Output in `dist/packager/`                          |
|---------|---------------------------------------------|-----------------------------------------------------|
| Windows | `powershell -File packaging\build.ps1`      | the NSIS setup `.exe` and an `.msi` (WiX)           |
| Linux   | `packaging/build.sh`                        | a `.deb` and an `.AppImage`                         |
| macOS   | `packaging/build.sh`                        | a `.dmg` (and the `.app`)                           |

Pass the formats to build fewer, e.g. `packaging\build.ps1 -Formats nsis` or `packaging/build.sh deb`. Or run
cargo-packager yourself: `cargo install cargo-packager --locked`, then
`cargo packager --release --formats nsis`.

* The first run installs cargo-packager with `cargo install`; it fetches NSIS and WiX by itself.
* **Windows**: the setup is per machine (it asks for administrator rights) and installs to
  `C:\Program Files\Falcon Editor`. `/S` installs silently.
* **Linux**: see the top of `build.sh` for the `apt` packages needed to build. The `.deb` puts the program in
  `/usr/bin` and the shipped folders in `/usr/lib/Falcon-Editor`.
* **macOS**: set `signing-identity` under `[macos]` in `Packager.toml` (and notarise) to hand the app to other
  people; without it Gatekeeper warns on other Macs.
* The program finds the shipped folders next to itself (Windows), in `Contents/Resources` (macOS) and in
  `../lib/Falcon-Editor` (deb, AppImage); see `ide_core::settings::bundled_dirs`. Your own copies in
  `~/.falcon-editor/<folder>` win over them, and uninstalling never touches `~/.falcon-editor`.

**The preview's web view** needs a web engine on the target system: the WebView2 runtime on Windows (part of
Windows 11 and of current Windows 10; Microsoft's Evergreen installer otherwise), WebKit on macOS (built in) and
`libwebkit2gtk-4.1` with GTK 3 on Linux (the `.deb` depends on them). On a Linux Wayland session the web view is not
available and previews fall back to a simplified built-in HTML view.

`.github/workflows/installers.yml` runs the same commands on GitHub's runners when the repository is mirrored there.

## Icon

`assets/icon/` holds the application icon: `icon.svg`, the PNG sizes, `icon.ico` (Windows) and `icon.icns`
(macOS). `generate_icon.py` draws all of them from one design.
