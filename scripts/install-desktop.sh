#!/usr/bin/env bash
# Build Teachflow's native desktop app and install a launcher (GNOME app grid + Desktop).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

cargo build --release -p teachflow-desktop

BIN_DIR="$HOME/.local/bin"
APP_DIR="$HOME/.local/share/applications"
ICON_ROOT="$HOME/.local/share/icons/hicolor"

mkdir -p "$BIN_DIR" "$APP_DIR"
install -m 755 target/release/teachflow-desktop "$BIN_DIR/teachflow-desktop"

for size in 32 64 128 256 512; do
  mkdir -p "$ICON_ROOT/${size}x${size}/apps"
  install -m 644 "crates/teachflow-desktop/icons/icon-${size}.png" \
    "$ICON_ROOT/${size}x${size}/apps/teachflow.png"
done

DESKTOP="$APP_DIR/teachflow.desktop"
cat > "$DESKTOP" <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=Teachflow
Name[ar]=تيتش فلو
GenericName=Computer-Use Agent
GenericName[ar]=وكيل استخدام حاسوب
Comment=General-purpose computer-use agent
Comment[ar]=وكيل استخدام حاسوب عام
Exec="$BIN_DIR/teachflow-desktop"
Icon=teachflow
Terminal=false
Categories=Utility;Development;
Keywords=agent;automation;browser;AI;
StartupNotify=true
StartupWMClass=teachflow-desktop
EOF
chmod 644 "$DESKTOP"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "$ICON_ROOT" >/dev/null 2>&1 || true
fi

if [ -d "$HOME/Desktop" ]; then
  cp "$DESKTOP" "$HOME/Desktop/teachflow.desktop"
  chmod +x "$HOME/Desktop/teachflow.desktop"
  gio set "$HOME/Desktop/teachflow.desktop" metadata::trusted true >/dev/null 2>&1 || true
fi

echo "Teachflow desktop app installed:"
echo "  binary:   $BIN_DIR/teachflow-desktop"
echo "  launcher: $DESKTOP"
if [ -f "$HOME/Desktop/teachflow.desktop" ]; then
  echo "  desktop:  $HOME/Desktop/teachflow.desktop"
fi
echo "Launch it from the app grid / dock (Teachflow) or double-click the Desktop icon."
