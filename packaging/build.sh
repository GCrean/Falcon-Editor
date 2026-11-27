#!/usr/bin/env bash
# Builds the installers of this system with cargo-packager (configuration: Packager.toml in the
# repository root). Output in dist/packager/:
#   Linux: falcon-editor_<version>_<arch>.deb and Falcon Editor_<version>_<arch>.AppImage
#   macOS: Falcon Editor_<version>_<arch>.dmg (and the .app)
# All of them include the program with the grammars, icons, themes and actions folders.
#
#   packaging/build.sh [formats]     e.g. packaging/build.sh deb
#
# Linux build dependencies (Debian / Ubuntu):
#   sudo apt install build-essential pkg-config libssl-dev libfontconfig-dev libxkbcommon-dev \
#        libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev libxcb1-dev libvulkan-dev libasound2-dev \
#        libgtk-3-dev libwebkit2gtk-4.1-dev
# Installs cargo-packager with `cargo install` the first time.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
command -v cargo-packager >/dev/null 2>&1 || cargo install cargo-packager --locked
case "$(uname -s)" in
  Linux)  default=deb,appimage ;;
  Darwin) default=dmg,app ;;
  *) echo "run packaging/build.ps1 on Windows" >&2; exit 1 ;;
esac
cargo packager --release --formats "${1:-$default}"
ls -1 dist/packager
