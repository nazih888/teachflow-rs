#!/usr/bin/env bash
# Install the downloaded Teachflow binaries: app grid launcher + commands.
# Run from the unpacked folder (where teachflow-desktop and teachflow sit).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
for bin in teachflow-desktop teachflow; do
  if [ ! -f "$HERE/$bin" ]; then
    echo "teachflow-desktop and teachflow must sit next to this script (in $HERE)" >&2
    exit 1
  fi
done

BIN_DIR="$HOME/.local/bin"
APP_DIR="$HOME/.local/share/applications"
ICON_ROOT="$HOME/.local/share/icons/hicolor"

mkdir -p "$BIN_DIR" "$APP_DIR"
install -m 755 "$HERE/teachflow-desktop" "$BIN_DIR/teachflow-desktop"
install -m 755 "$HERE/teachflow" "$BIN_DIR/teachflow"

for size in 32 64 128 256 512; do
  icon="$HERE/icons/icon-${size}.png"
  if [ -f "$icon" ]; then
    mkdir -p "$ICON_ROOT/${size}x${size}/apps"
    install -m 644 "$icon" "$ICON_ROOT/${size}x${size}/apps/teachflow.png"
  fi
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

if [ -d "$HERE/skills" ]; then
  mkdir -p "$HOME/.teachflow/skills"
  cp -rn "$HERE/skills/" "$HOME/.teachflow/skills/" 2>/dev/null || true
  echo "skills: $HOME/.teachflow/skills (edit them, or add your own SKILL.md folders)"
fi

echo "Teachflow installed:"
echo "  app:      $BIN_DIR/teachflow-desktop"
echo "  command:  teachflow (in $BIN_DIR — make sure it is on your PATH)"
echo "  launcher: $DESKTOP"
"$BIN_DIR/teachflow" --version 2>/dev/null | sed 's/^Teachflow //; s/^/  version:  /' || true
echo "Launch Teachflow from the app grid / dock, or run: teachflow-desktop"
