#!/usr/bin/env bash
# MiniAGI Installer (precompiled release binary)
# Usage:
#   command curl -fsSL https://raw.githubusercontent.com/xdevlinuxuser/MiniAGI/master/install.sh | bash
#   MINIAGI_VERSION=v5.3.0 bash install.sh
#   MINIAGI_INSTALL_DIR="$HOME/bin" bash install.sh
#
# Optional:
#   MINIAGI_NO_PROFILE=1 bash install.sh   # do not touch shell rc files

set -euo pipefail

REPO="${MINIAGI_REPO:-xdevlinuxuser/MiniAGI}"
INSTALL_DIR="${MINIAGI_INSTALL_DIR:-$HOME/.local/bin}"
API="https://api.github.com/repos/${REPO}/releases/latest"

# ── styling ──────────────────────────────────────────────────────────────
bold()   { printf '\033[1m%s\033[0m' "$*"; }
dim()    { printf '\033[2m%s\033[0m' "$*"; }
green()  { printf '\033[32m%s\033[0m' "$*"; }
yellow() { printf '\033[33m%s\033[0m' "$*"; }
red()    { printf '\033[31m%s\033[0m' "$*"; }

say()   { printf '  %s\n' "$*"; }
step()  { printf '\n%s %s\n' "$(bold '==>')" "$(bold "$*")"; }
ok()    { printf '    %s %s\n' "$(green '✓')" "$*"; }
warn()  { printf '    %s %s\n' "$(yellow '⚠')" "$*"; }
fail()  { printf '\n%s %s\n' "$(red '❌ Error:')" "$*" >&2; exit 1; }

start_timer() { TIMER_START="$(date +%s)"; }
elapsed() {
    local now
    now="$(date +%s)"
    printf '%d' "$((now - TIMER_START))"
}

if command -v curl >/dev/null 2>&1; then
    FETCH="curl"
elif command -v wget >/dev/null 2>&1; then
    FETCH="wget"
else
    fail "curl or wget is required."
fi

fetch_stdout() {
    if [ "$FETCH" = "curl" ]; then
        command curl -sSfL --retry 3 --connect-timeout 15 "$1"
    else
        wget -qO- --tries=3 --timeout=15 "$1"
    fi
}

fetch_file() {
    if [ "$FETCH" = "curl" ]; then
        command curl -sSfL --retry 3 --connect-timeout 15 "$1" -o "$2"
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
        say "$(dim "trying:") ${URL}"
        if fetch_file "$URL" "$TMP_BIN" 2>/dev/null && [ -s "$TMP_BIN" ] && validate_binary "$TMP_BIN"; then
            ASSET_NAME="$name"
            ok "downloaded ${name}${TAG:+ (${TAG})}"
            return 0
        fi
    done < <(asset_candidates)
    rm -f "$TMP_BIN"
    return 1
}

# Never install an HTML error page or a binary for the wrong platform.
validate_binary() {
    local file="$1"
    local magic
    magic="$(od -An -tx1 -N4 "$file" | tr -d ' \n')"
    case "$PLATFORM" in
        Linux)
            [ "$magic" = "7f454c46" ] || return 1
            ;;
        Darwin)
            case "$magic" in
                cffaedfe|feedfacf|feedcffa|cafebabe) ;;
                *) return 1 ;;
            esac
            ;;
    esac
    chmod +x "$file"
    INSTALLED_VERSION="$("$file" --version 2>/dev/null || true)"
    [ -n "$INSTALLED_VERSION" ]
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
        warn "sha256sum not found; skipping checksum verification."
        rm -f "$SUMS"
        return 0
    fi
    rm -f "$SUMS"
    if [ "$EXPECTED" != "$ACTUAL" ]; then
        fail "checksum mismatch for ${ASSET_NAME} (expected ${EXPECTED}, got ${ACTUAL})."
    fi
    ok "checksum verified."
}

# A piped `bash` cannot change the parent shell's PATH, so persist the install
# directory in the user's shell rc (unless opted out) and show the exact command
# that works immediately in the current session.
ensure_path() {
    if printf '%s' ":$PATH:" | grep -q ":${INSTALL_DIR}:"; then
        return 0
    fi
    if [ "${MINIAGI_NO_PROFILE:-0}" = "1" ]; then
        return 0
    fi
    local rc line
    case "${SHELL:-}" in
        *zsh) rc="$HOME/.zshrc" ;;
        *)    rc="$HOME/.bashrc" ;;
    esac
    if [ ! -f "$rc" ] && [ ! -f "$HOME/.profile" ]; then
        touch "$rc" 2>/dev/null || true
    elif [ ! -f "$rc" ]; then
        rc="$HOME/.profile"
    fi
    line="export PATH=\"${INSTALL_DIR}:\$PATH\""
    if [ -f "$rc" ] && grep -Fq "$line" "$rc"; then
        return 0
    fi
    if printf '\n# Added by MiniAGI installer\n%s\n' "$line" >> "$rc" 2>/dev/null; then
        ok "added ${INSTALL_DIR} to PATH in ${rc} (run: source ${rc})"
    else
        warn "could not update ${rc}; add ${INSTALL_DIR} to your PATH manually."
    fi
}

# ── main ─────────────────────────────────────────────────────────────────
start_timer

step "MiniAGI Installer"
say "repository: $(bold "${REPO}")"
say "install dir: $(bold "${INSTALL_DIR}")"

step "Detecting platform"
detect_target
ok "${PLATFORM}/${CPU} ($(elapsed)s)"

step "Resolving release"
resolve_tag
if [ -n "$TAG" ]; then
    ok "release ${TAG} ($(elapsed)s)"
else
    ok "latest release (resolved by GitHub redirect) ($(elapsed)s)"
fi

step "Downloading binary"
download_asset || fail "no working precompiled MiniAGI binary found for ${PLATFORM}/${CPU}. Build from source with cargo instead."
ok "binary ready ($(elapsed)s)"

step "Verifying checksum"
verify_checksum

step "Validating binary"
ok "${INSTALLED_VERSION} ($(elapsed)s)"

step "Installing binary"
mkdir -p "$INSTALL_DIR"
TMP_INSTALL="${INSTALL_DIR}/.miniagi.tmp.$$"
trap 'rm -f "${TMP_INSTALL:-}"' EXIT
cp "$TMP_BIN" "$TMP_INSTALL"
chmod 755 "$TMP_INSTALL"
mv -f "$TMP_INSTALL" "${INSTALL_DIR}/miniagi"
rm -f "$TMP_BIN"
trap - EXIT
ok "installed to ${INSTALL_DIR}/miniagi ($(elapsed)s)"

BIN_CMD="miniagi"
if command -v miniagi >/dev/null 2>&1 && [ "$(command -v miniagi)" = "${INSTALL_DIR}/miniagi" ]; then
    :
else
    BIN_CMD="${INSTALL_DIR}/miniagi"
    ensure_path
fi

step "Done"
ok "MiniAGI installed successfully in $(elapsed)s"
say ""
say "Verify right now:"
say "    $(bold "${BIN_CMD} --version")"
say "Get started:"
say "    $(bold "${BIN_CMD} init")"
say "    $(bold "${BIN_CMD} setup")"
say "    $(bold "${BIN_CMD} chat")"
