#!/bin/sh
# NeoHub CLI (neohub) installer for Linux x86_64.
#
# One-click install:
#   curl -fsSL https://raw.githubusercontent.com/weironz/neohub/main/scripts/install.sh | sh
#
# Pin a version:
#   curl -fsSL https://raw.githubusercontent.com/weironz/neohub/main/scripts/install.sh | sh -s -- v0.0.4
#
# Environment overrides:
#   NEOHUB_VERSION        Release tag to install (default: latest GitHub release)
#   NEOHUB_INSTALL_DIR    Target directory (default: /usr/local/bin if writable, else ~/.local/bin)
#   NEOHUB_REPO           GitHub repo slug (default: weironz/neohub; override for forks/mirrors)
set -eu

REPO="${NEOHUB_REPO:-weironz/neohub}"
VERSION="${NEOHUB_VERSION:-${1:-}}"

info() { printf '==> %s\n' "$*"; }
fail() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

OS="$(uname -s 2>/dev/null || echo unknown)"
ARCH="$(uname -m 2>/dev/null || echo unknown)"

case "$OS" in
    Linux) ;;
    *) fail "unsupported OS: ${OS} (prebuilt binaries are Linux only)" ;;
esac
case "$ARCH" in
    x86_64 | amd64) ;;
    *) fail "unsupported architecture: ${ARCH} (only linux-x86_64 is published)" ;;
esac

command -v curl >/dev/null 2>&1 || fail "curl is required"

if [ -z "$VERSION" ] || [ "$VERSION" = "latest" ]; then
    info "Resolving latest NeoHub release..."
    VERSION="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest" \
        | sed -n 's#.*/releases/tag/##p')"
    [ -n "$VERSION" ] || fail "failed to resolve latest release tag"
fi
case "$VERSION" in
    v*) ;;
    *) VERSION="v${VERSION}" ;;
esac

if [ -n "${NEOHUB_INSTALL_DIR:-}" ]; then
    INSTALL_DIR="$NEOHUB_INSTALL_DIR"
elif [ "$(id -u)" = "0" ] || [ -w /usr/local/bin ]; then
    INSTALL_DIR="/usr/local/bin"
else
    INSTALL_DIR="${HOME:-/tmp}/.local/bin"
fi

BASE="https://github.com/${REPO}/releases/download/${VERSION}"
# Current release asset name; releases <= v0.0.3 shipped the CLI as neohub-cli-<tag>-linux-x86_64.
ASSET="neohub-${VERSION}-linux-x86_64"
LEGACY_ASSET="neohub-cli-${VERSION}-linux-x86_64"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT HUP INT TERM

download() {
    curl -fsSL --retry 3 --retry-delay 1 --connect-timeout 15 -o "$2" "$1"
}

info "Downloading neohub ${VERSION} (linux-x86_64)..."
if ! download "${BASE}/${ASSET}" "${TMP_DIR}/neohub" 2>/dev/null; then
    info "Asset ${ASSET} not found, trying legacy asset ${LEGACY_ASSET}..."
    ASSET="$LEGACY_ASSET"
    download "${BASE}/${ASSET}" "${TMP_DIR}/neohub" \
        || fail "failed to download ${BASE}/${ASSET}"
fi

if download "${BASE}/SHA256SUMS" "${TMP_DIR}/SHA256SUMS" 2>/dev/null; then
    EXPECTED="$(awk -v f="$ASSET" '$2 == f { print $1; exit }' "${TMP_DIR}/SHA256SUMS" | tr -d '\r')"
    if [ -n "$EXPECTED" ]; then
        if command -v sha256sum >/dev/null 2>&1; then
            ACTUAL="$(sha256sum "${TMP_DIR}/neohub" | awk '{ print $1 }')"
        elif command -v shasum >/dev/null 2>&1; then
            ACTUAL="$(shasum -a 256 "${TMP_DIR}/neohub" | awk '{ print $1 }')"
        else
            ACTUAL=""
            info "sha256sum/shasum not found; skipping checksum verification"
        fi
        if [ -n "$ACTUAL" ]; then
            [ "$ACTUAL" = "$EXPECTED" ] || fail "SHA-256 checksum mismatch for ${ASSET}"
            info "SHA-256 checksum verified"
        fi
    else
        info "Checksum entry for ${ASSET} not found in SHA256SUMS; skipping verification"
    fi
else
    info "SHA256SUMS not available for ${VERSION}; skipping checksum verification"
fi

mkdir -p "$INSTALL_DIR" || fail "cannot create install directory: ${INSTALL_DIR}"
cp "${TMP_DIR}/neohub" "${INSTALL_DIR}/neohub"
chmod 0755 "${INSTALL_DIR}/neohub"
info "Installed neohub (${VERSION}) to ${INSTALL_DIR}/neohub"

"${INSTALL_DIR}/neohub" --version || true
case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *) info "Note: ${INSTALL_DIR} is not in PATH. Add it with: export PATH=\"${INSTALL_DIR}:\$PATH\"" ;;
esac
