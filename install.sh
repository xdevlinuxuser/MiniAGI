#!/usr/bin/env bash
# MiniAGI Installer
# Usage: curl -sSf https://raw.githubusercontent.com/xdevlinuxuser/MiniAGI/master/install.sh | bash
# Or:    wget -qO- https://raw.githubusercontent.com/xdevlinuxuser/MiniAGI/master/install.sh | bash

set -e

REPO="xdevlinuxuser/MiniAGI"
INSTALL_DIR="${MINIAGI_INSTALL_DIR:-$HOME/.local/bin}"

echo "🤖 Installing MiniAGI..."

# Check prerequisites
if ! command -v cargo &> /dev/null; then
    echo "❌ Error: Rust & Cargo are required but not installed."
    echo "Install Rust from https://rustup.rs/ and try again."
    exit 1
fi

if ! command -v git &> /dev/null; then
    echo "❌ Error: git is required but not installed."
    exit 1
fi

# Clone or update temp repo
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "📥 Cloning repository..."
git clone --quiet "https://github.com/${REPO}.git" "$TMP_DIR/MiniAGI"
cd "$TMP_DIR/MiniAGI"

# Handle aerynOS / llvm-ar quirk if needed
if command -v llvm-ar &> /dev/null && ! command -v ar &> /dev/null; then
    if [ -f "scripts/ar.sh" ]; then
        chmod +x scripts/ar.sh
    fi
fi

echo "🔨 Building release binary (this may take a minute)..."
cargo build --release --quiet

echo "📂 Installing binary to $INSTALL_DIR..."
mkdir -p "$INSTALL_DIR"
cp target/release/miniagi "$INSTALL_DIR/miniagi"
chmod +x "$INSTALL_DIR/miniagi"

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
