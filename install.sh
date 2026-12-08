#!/usr/bin/env bash
# MiniAGI Installer (Precompiled Binary)
# Usage: curl -sSf https://raw.githubusercontent.com/xdevlinuxuser/MiniAGI/master/install.sh | bash

set -e

REPO="xdevlinuxuser/MiniAGI"
INSTALL_DIR="${MINIAGI_INSTALL_DIR:-$HOME/.local/bin}"

echo "🤖 Installing MiniAGI (Precompiled Binary)..."

# Detect OS and architecture
OS="$(uname -s)"
ARCH="$(uname -m)"

if [ "$OS" != "Linux" ]; then
    echo "❌ Error: This precompiled installer currently supports Linux x86_64."
    echo "For other platforms, please build from source using cargo."
    exit 1
fi

if [ "$ARCH" != "x86_64" ]; then
    echo "❌ Error: Unsupported architecture: $ARCH (expected x86_64)."
    exit 1
fi

# Fetch latest release download URL
echo "📥 Fetching latest release binary..."
DOWNLOAD_URL="https://github.com/${REPO}/releases/latest/download/miniagi"

TMP_BIN="$(mktemp)"
trap 'rm -f "$TMP_BIN"' EXIT

if command -v curl &> /dev/null; then
    curl -sSfL "$DOWNLOAD_URL" -o "$TMP_BIN"
elif command -v wget &> /dev/null; then
    wget -qO "$TMP_BIN" "$DOWNLOAD_URL"
else
    echo "❌ Error: curl or wget is required."
    exit 1
fi

chmod +x "$TMP_BIN"

echo "📂 Installing binary to $INSTALL_DIR..."
mkdir -p "$INSTALL_DIR"
mv "$TMP_BIN" "$INSTALL_DIR/miniagi"

# Ensure install dir is in PATH warning/check
if ! echo "$PATH" | grep -q "$INSTALL_DIR"; then
    echo "⚠️ Note: $INSTALL_DIR is not currently in your \$PATH."
    echo "Add this to your shell profile (~/.bashrc or ~/.zshrc):"
    echo "    export PATH=\"\$PATH:$INSTALL_DIR\""
fi

echo "✨ MiniAGI installed successfully!"
echo ""
echo "Get started by running:"
echo "    miniagi init"
echo "    miniagi setup"
