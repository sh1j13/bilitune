#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

BIN_DIR="${HOME}/.local/bin"
APP_DIR="${HOME}/.local/share/applications"
ICON_BASE_DIR="${HOME}/.local/share/icons/hicolor"
ICON_DIR="${ICON_BASE_DIR}/scalable/apps"
SYSTEMD_USER_DIR="${HOME}/.config/systemd/user"

if [[ -n "${CARGO_HOME:-}" ]]; then
    export CARGO_HOME
fi

echo "==> Building release workspace..."
cargo build --release --workspace

echo "==> Installing binaries to ${BIN_DIR}..."
install -d "$BIN_DIR"
install -m 0755 target/release/bilimusic "${BIN_DIR}/bilimusic"
install -m 0755 target/release/bilimusicd "${BIN_DIR}/bilimusicd"

echo "==> Installing desktop entry and icon..."
install -d "$APP_DIR" "$ICON_DIR"
sed "s|^Exec=ptyxis --new-window -- bilimusic$|Exec=ptyxis --new-window -- ${BIN_DIR}/bilimusic|" \
    packaging/desktop/bilimusic.desktop > "${APP_DIR}/bilimusic.desktop"
chmod 0644 "${APP_DIR}/bilimusic.desktop"
install -m 0644 packaging/icons/bilimusic.svg "${ICON_DIR}/bilimusic.svg"

echo "==> Installing systemd user unit..."
install -d "$SYSTEMD_USER_DIR"
install -m 0644 packaging/systemd/bilimusic.service "${SYSTEMD_USER_DIR}/bilimusic.service"

if command -v update-desktop-database >/dev/null 2>&1; then
    echo "==> Updating desktop database..."
    update-desktop-database "$APP_DIR" || true
fi

if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    echo "==> Updating GTK4 icon cache..."
    gtk4-update-icon-cache -f -t "$ICON_BASE_DIR" || true
elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    echo "==> Updating GTK icon cache..."
    gtk-update-icon-cache -f -t "$ICON_BASE_DIR" || true
fi

if command -v systemctl >/dev/null 2>&1; then
    echo "==> Reloading systemd user daemon..."
    systemctl --user daemon-reload
fi

echo "==> Installation complete."
echo "Start/enable daemon: systemctl --user enable --now bilimusic.service"
echo "Launch player:       bilimusic"
