#!/usr/bin/env bash
# MiniAGI Installer (precompiled release binary)
# Usage:
#   curl -sSf https://raw.githubusercontent.com/xdevlinuxuser/MiniAGI/master/install.sh | bash
#   MINIAGI_VERSION=v3.0.0 bash install.sh
#   MINIAGI_INSTALL_DIR="$HOME/bin" bash install.sh

set -euo pipefail

REPO="${MINIAGI_REPO:-xdevlinuxuser/MiniAGI}"
INSTALL_DIR="${MINIAGI_INSTALL_DIR:-$HOME/.local/bin}"
API="https://api.github.com/repos/${REPO}/releases/latest"

say() { printf '%s\n' "$*"; }
fail() { printf '❌ Error: %s\n' "$*" >&2; exit 1; }

if command -v curl >/dev/null 2>&1; then
    FETCH="curl"
elif command -v wget >/dev/null 2>&1; then
    FETCH="wget"
else
    fail "curl or wget is required."
fi

fetch_stdout() {
    if [ "$FETCH" = "curl" ]; then
        curl -sSfL --retry 3 --connect-timeout 15 "$1"
    else
        wget -qO- --tries=3 --timeout=15 "$1"
    fi
}

fetch_file() {
    if [ "$FETCH" = "curl" ]; then
        curl -sSfL --retry 3 --connect-timeout 15 "$1" -o "$2"
    else
        wget -qO "$2" --tries=3 --timeout=15 "$1"
    fi
}

detect_target() {
    OS="$(uname -s)"
    ARCH="$(uname -m)"
    case "$OS" in
        Linux)  PLATFORM="linux" ;;
        Darwin) PLATFORM="darwin" ;;
        *) fail "Unsupported OS: $OS. Build from source with cargo instead." ;;
    esac
    case "$ARCH" in
        x86_64|amd64)  CPU="x86_64" ;;
        aarch64|arm64) CPU="aarch64" ;;
        *) fail "Unsupported architecture: $ARCH. Build from source with cargo instead." ;;
    esac
}

resolve_tag() {
    TAG="${MINIAGI_VERSION:-}"
    if [ -n "$TAG" ]; then
        case "$TAG" in v*) ;; *) TAG="v${TAG}" ;; esac
        return
    fi
    # Ask the GitHub API which release is latest. Fall back to the
    # releases/latest redirect when the API is rate-limited or offline.
    TAG=""
    if BODY="$(fetch_stdout "$API" 2>/dev/null)"; then
        TAG="$(printf '%s' "$BODY" \
            | tr ',' '\n' \
            | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
            | head -n1)"
    fi
}

# Candidate asset names, most specific first. Keep `miniagi` last so older
# releases that shipped a single bare binary still install.
asset_candidates() {
    printf '%s\n' \
        "miniagi-${PLATFORM}-${CPU}" \
        "miniagi-${CPU}" \
        "miniagi"
}

download_asset() {
    ASSET_NAME=""
    TMP_BIN="$(mktemp)"
    trap 'rm -f "${TMP_BIN:-}"' EXIT

    while IFS= read -r name; do
        [ -n "$name" ] || continue
        if [ -n "$TAG" ]; then
            URL="https://github.com/${REPO}/releases/download/${TAG}/${name}"
        else
            URL="https://github.com/${REPO}/releases/latest/download/${name}"
        fi
        say "📥 Trying ${URL}"
        if fetch_file "$URL" "$TMP_BIN" 2>/dev/null && [ -s "$TMP_BIN" ]; then
            ASSET_NAME="$name"
            say "✓ Downloaded ${name}${TAG:+ (${TAG})}"
            return 0
        fi
    done < <(asset_candidates)
    rm -f "$TMP_BIN"
    return 1
}

verify_checksum() {
    [ -n "${ASSET_NAME:-}" ] || return 0
    local base
    base="${TAG:+https://github.com/${REPO}/releases/download/${TAG}}"
    if [ -z "$base" ]; then
        base="https://github.com/${REPO}/releases/latest/download"
    fi
    SUMS="$(mktemp)"
    trap 'rm -f "${TMP_BIN:-}" "${SUMS:-}"' EXIT
    if ! fetch_file "${base}/${ASSET_NAME}.sha256" "$SUMS" 2>/dev/null; then
        rm -f "$SUMS"
        return 0
    fi
    EXPECTED="$(awk '{print $1}' "$SUMS" | head -n1)"
    if [ -z "$EXPECTED" ]; then
        rm -f "$SUMS"
        return 0
    fi
    if command -v sha256sum >/dev/null 2>&1; then
        ACTUAL="$(sha256sum "$TMP_BIN" | awk '{print $1}')"
    elif command -v shasum >/dev/null 2>&1; then
        ACTUAL="$(shasum -a 256 "$TMP_BIN" | awk '{print $1}')"
    else
        say "⚠️  sha256sum not found; skipping checksum verification."
        rm -f "$SUMS"
        return 0
    fi
    rm -f "$SUMS"
    if [ "$EXPECTED" != "$ACTUAL" ]; then
        fail "checksum mismatch for ${ASSET_NAME} (expected ${EXPECTED}, got ${ACTUAL})."
    fi
    say "🔒 Checksum verified."
}

say "🤖 Installing MiniAGI (latest release)..."
detect_target
say "   platform: ${PLATFORM}/${CPU}"
resolve_tag
if [ -n "$TAG" ]; then
    say "   release:  ${TAG}"
else
    say "   release:  latest (resolved by GitHub redirect)"
fi

download_asset || fail "no precompiled MiniAGI binary found for ${PLATFORM}/${CPU}. Build from source with cargo."
verify_checksum
chmod +x "$TMP_BIN"

say "📂 Installing binary to ${INSTALL_DIR}..."
mkdir -p "$INSTALL_DIR"
mv "$TMP_BIN" "${INSTALL_DIR}/miniagi"
trap - EXIT

if [ -x "${INSTALL_DIR}/miniagi" ]; then
    say "✓ $("${INSTALL_DIR}/miniagi" --version 2>/dev/null || echo 'miniagi installed')"
fi

if ! printf '%s' ":$PATH:" | grep -q ":${INSTALL_DIR}:"; then
    say "⚠️  ${INSTALL_DIR} is not in your \$PATH."
    say "   Add this to ~/.bashrc or ~/.zshrc:"
    say "       export PATH=\"\$PATH:${INSTALL_DIR}\""
fi

say ""
say "✨ MiniAGI installed successfully!"
say ""
say "Get started:"
say "    miniagi init"
say "    miniagi setup"
say "    miniagi chat"
