#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
bin_dir="${BIN_DIR:-$HOME/.local/bin}"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
app_dir="${APP_DIR:-$data_dir/applications}"
icon_dir="${ICON_DIR:-$data_dir/icons/hicolor}"
desktop_file="designer1-gui.desktop"
bins=(designer1 designer1-cli designer1-gui designer1-gotek)

cd "$root"

echo "==> Building Designer 1 release binaries..."
cargo build --release --locked

echo "==> Installing binaries to $bin_dir..."
mkdir -p "$bin_dir"
bin_dir="$(cd "$bin_dir" && pwd)"
for bin in "${bins[@]}"; do
    install -m 0755 "$target_dir/release/$bin" "$bin_dir/$bin.tmp.$$"
    mv -f "$bin_dir/$bin.tmp.$$" "$bin_dir/$bin"
done

echo "==> Installing Designer 1 icons to $icon_dir..."
for icon in "$root"/assets/icons/*/designer1-gui.png; do
    size_dir="$(basename "$(dirname "$icon")")"
    install -Dm 0644 "$icon" "$icon_dir/$size_dir/apps/designer1-gui.png"
done
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$icon_dir" >/dev/null 2>&1 || true
fi

echo "==> Installing desktop entry to $app_dir/$desktop_file..."
mkdir -p "$app_dir"
app_dir="$(cd "$app_dir" && pwd)"

# Quote the absolute executable path using the freedesktop Exec field rules.
desktop_exec="$bin_dir/designer1-gui"
desktop_exec=${desktop_exec//\\/\\\\}
desktop_exec=${desktop_exec//\"/\\\"}
desktop_exec=${desktop_exec//&/\\&}
desktop_exec=${desktop_exec//|/\\|}
desktop_tmp="$app_dir/$desktop_file.tmp.$$"
trap 'rm -f "$desktop_tmp"' EXIT
sed "s|@DESIGNER1_GUI_EXEC@|\"$desktop_exec\"|g" "$root/assets/$desktop_file" > "$desktop_tmp"
chmod 0644 "$desktop_tmp"
mv -f "$desktop_tmp" "$app_dir/$desktop_file"
trap - EXIT

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$app_dir" 2>/dev/null || true
fi

echo "✓ Local installation complete:"
echo "   Binaries: ${bins[*]} -> $bin_dir"
echo "   Desktop:  $app_dir/$desktop_file"
echo "   Icons:    $icon_dir"
