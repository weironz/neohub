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
#   NEOHUB_NO_MODIFY_PATH Set to 1 to skip automatic PATH setup in shell profiles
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

CONFIGURED_FILES=""
PATH_MARKER="# >>> neohub installer PATH >>>"
PATH_END_MARKER="# <<< neohub installer PATH <<<"

record_configured_file() {
    case ",${CONFIGURED_FILES}," in
        *",$1,"*) ;;
        *) CONFIGURED_FILES="${CONFIGURED_FILES:+${CONFIGURED_FILES}, }$1" ;;
    esac
}

add_path_to_file() {
    file="$1"
    line="$2"
    if [ -f "$file" ] && grep -Fq "$PATH_MARKER" "$file" 2>/dev/null; then
        record_configured_file "$file"
        return 0
    fi
    [ -e "$file" ] || : >"$file" 2>/dev/null || return 1
    if printf '\n%s\n# Managed by NeoHub installer; remove this block to undo.\n%s\n%s\n' \
        "$PATH_MARKER" "$line" "$PATH_END_MARKER" >>"$file" 2>/dev/null; then
        record_configured_file "$file"
        return 0
    fi
    return 1
}

detect_login_shell() {
    shell_path="${SHELL:-}"
    if [ -z "$shell_path" ]; then
        shell_path="$(getent passwd "$(id -un)" 2>/dev/null | awk -F: '{ print $7 }')"
    fi
    printf '%s' "${shell_path##*/}"
}

configure_path() {
    if [ "${NEOHUB_NO_MODIFY_PATH:-0}" = "1" ]; then
        info "Skipping PATH configuration (NEOHUB_NO_MODIFY_PATH=1); add ${INSTALL_DIR} to PATH manually"
        return 0
    fi

    shell_name="$(detect_login_shell)"
    export_line="$(printf 'case ":$PATH:" in *":%s:"*) ;; *) export PATH="%s:$PATH" ;; esac' \
        "$INSTALL_DIR" "$INSTALL_DIR")"

    case "$shell_name" in
        bash)
            add_path_to_file "${HOME}/.bashrc" "$export_line" || true
            if [ -f "${HOME}/.bash_profile" ]; then
                add_path_to_file "${HOME}/.bash_profile" "$export_line" || true
            else
                add_path_to_file "${HOME}/.profile" "$export_line" || true
            fi
            ;;
        zsh)
            add_path_to_file "${HOME}/.zshrc" "$export_line" || true
            add_path_to_file "${HOME}/.zprofile" "$export_line" || true
            ;;
        fish)
            mkdir -p "${HOME}/.config/fish" 2>/dev/null || true
            add_path_to_file "${HOME}/.config/fish/config.fish" "fish_add_path -g \"${INSTALL_DIR}\"" || true
            ;;
        *)
            add_path_to_file "${HOME}/.profile" "$export_line" || true
            ;;
    esac

    if [ -n "$CONFIGURED_FILES" ]; then
        info "Added ${INSTALL_DIR} to PATH in ${CONFIGURED_FILES}"
        if [ "$shell_name" = "fish" ]; then
            info "Open a new fish shell, or apply it now: source \"${HOME}/.config/fish/config.fish\""
        else
            info "Open a new shell, or apply it now: export PATH=\"${INSTALL_DIR}:\$PATH\""
        fi
    else
        info "Note: could not update shell profile automatically. Add ${INSTALL_DIR} to PATH manually."
    fi
}

case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *) configure_path ;;
esac
