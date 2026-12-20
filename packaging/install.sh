#!/bin/sh
# Installs hypr-mirage into ~/.local (no root needed).
# Run it from the unpacked release archive, or from a checkout after `cargo build --release`.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
bin=$root/bin
[ -x "$bin/hypr-mirage" ] || bin=$root/target/release
[ -x "$bin/hypr-mirage" ] && [ -x "$bin/hypr-mirage-ui" ] || { echo "binaries not found: build first (cargo build --release)" >&2; exit 1; }

prefix=${PREFIX:-$HOME/.local}
install -Dm755 "$bin/hypr-mirage" "$bin/hypr-mirage-ui" -t "$prefix/bin"
install -Dm644 "$here/icons/hypr-mirage.svg" "$prefix/share/icons/hicolor/scalable/apps/hypr-mirage.svg"
install -Dm644 "$here/icons/hypr-mirage-symbolic.svg" "$prefix/share/icons/hicolor/symbolic/apps/hypr-mirage-symbolic.svg"
# Absolute Exec so the launcher works even when ~/.local/bin is not in the menu's PATH.
mkdir -p "$prefix/share/applications"
sed "s|^Exec=.*|Exec=$prefix/bin/hypr-mirage-ui|" "$here/hypr-mirage.desktop" > "$prefix/share/applications/hypr-mirage.desktop"
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q "$prefix/share/icons/hicolor" 2>/dev/null || true
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$prefix/share/applications" 2>/dev/null || true

echo "Installed in $prefix. Needs mpv (libmpv), ffmpeg and webkit2gtk-4.1 at run time."
case ":$PATH:" in *":$prefix/bin:"*) ;; *) echo "Add $prefix/bin to your PATH." ;; esac
