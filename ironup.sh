#!/usr/bin/env bash
# ironup.sh - download and install the latest Iron compiler and Ferrite release.
set -euo pipefail

REPO="${IRON_REPO:-nanv-oss/iron}"
ASSET="ironc-linux-x86_64.tar.gz"
INSTALL_DIR="${IRON_INSTALL_DIR:-$HOME/.iron}"
BIN_DIR="$INSTALL_DIR/bin"
RUNTIME_DIR="$INSTALL_DIR/runtime"

log() {
    printf '[ironup] %s\n' "$*"
}

fail() {
    printf '[ironup] error: %s\n' "$*" >&2
    exit 1
}

os="$(uname -s)"
if [ "$os" != "Linux" ]; then
    fail "unsupported operating system '$os' (ironup.sh supports Linux x86_64)"
fi

arch="$(uname -m)"
case "$arch" in
    x86_64|amd64)
        ;;
    *)
        fail "unsupported architecture '$arch' (only x86_64 Linux releases are published)"
        ;;
esac

if [ -n "${IRON_DOWNLOAD_URL:-}" ]; then
    url="$IRON_DOWNLOAD_URL"
elif [ -n "${IRON_VERSION:-}" ]; then
    url="https://github.com/${REPO}/releases/download/${IRON_VERSION}/${ASSET}"
else
    url="https://github.com/${REPO}/releases/latest/download/${ASSET}"
fi

command -v curl >/dev/null 2>&1 || fail "curl is required to download Iron"
command -v tar >/dev/null 2>&1 || fail "tar is required to extract Iron"

tmpdir="$(mktemp -d)"
cleanup() {
    rm -rf "$tmpdir"
}
trap cleanup EXIT

log "Downloading ${url}"
curl -fsSL "$url" -o "$tmpdir/$ASSET" || fail "failed to download the release archive"
tar -xzf "$tmpdir/$ASSET" -C "$tmpdir" || fail "failed to extract the release archive"

stage="$tmpdir/ironc-linux-x86_64"
[ -d "$stage" ] || fail "release archive has an unexpected layout"
[ -d "$stage/runtime" ] || fail "release archive does not contain the Iron runtime"

mkdir -p "$BIN_DIR"
for tool in ironc ironlint ironfmt ironlsp ferrite; do
    [ -f "$stage/$tool" ] || fail "release archive is missing $tool"
    cp "$stage/$tool" "$BIN_DIR/$tool"
    chmod 755 "$BIN_DIR/$tool"
done

rm -rf "$RUNTIME_DIR"
cp -R "$stage/runtime" "$RUNTIME_DIR"

add_to_profile() {
    file="$1"
    if [ ! -f "$file" ]; then
        ( : > "$file" ) 2>/dev/null || return 0
    fi
    if grep -F "$BIN_DIR" "$file" >/dev/null 2>&1; then
        return 0
    fi
    escaped="$(printf '%s' "$BIN_DIR" | sed "s/'/'\\\\''/g")"
    printf "\n# Added by ironup\nexport PATH='%s':\"\$PATH\"\n" "$escaped" >> "$file"
}

add_to_profile "$HOME/.profile"
for rc in "$HOME/.bashrc" "$HOME/.bash_profile" "$HOME/.zshrc" "$HOME/.zprofile"; do
    if [ -f "$rc" ]; then
        add_to_profile "$rc"
    fi
done
case "${SHELL:-}" in
    */bash)
        if [ ! -f "$HOME/.bashrc" ]; then
            add_to_profile "$HOME/.bashrc"
        fi
        ;;
    */zsh)
        if [ ! -f "$HOME/.zshrc" ]; then
            add_to_profile "$HOME/.zshrc"
        fi
        ;;
esac

printf '\n'
log "Installed ironc and ferrite into ${BIN_DIR}"
log "Added ${BIN_DIR} to PATH in your shell startup files"
log "Restart your shell or run: export PATH=\"${BIN_DIR}:\$PATH\""
