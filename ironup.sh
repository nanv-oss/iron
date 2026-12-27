#!/usr/bin/env bash
# ironup.sh - install, update, or uninstall the latest Iron compiler and Ferrite.
set -euo pipefail

REPO="${IRON_REPO:-nanv-oss/iron}"
ASSET="ironc-linux-x86_64.tar.gz"
INSTALL_DIR="${IRON_INSTALL_DIR:-$HOME/.iron}"
BIN_DIR="$INSTALL_DIR/bin"
RUNTIME_DIR="$INSTALL_DIR/runtime"
TOOLS=(ironc ironlint ironfmt ironlsp ferrite)

# When piped through `curl | bash`, stdin holds the script itself. Prompt from
# the controlling terminal when one is available.
if [ ! -t 0 ] && (exec < /dev/tty) 2>/dev/null; then
    exec < /dev/tty || true
fi

TMPDIR_RUN=""

cleanup() {
    if [ -n "$TMPDIR_RUN" ]; then
        rm -rf "$TMPDIR_RUN"
    fi
}
trap cleanup EXIT

log() {
    printf '[ironup] %s\n' "$*"
}

fail() {
    printf '[ironup] error: %s\n' "$*" >&2
    exit 1
}

print_banner() {
    if [ -t 1 ]; then
        printf '\033[1;36m'
    fi
    cat <<'BANNER'
   ___                 _____          _ _ _
  |_ _|_ __ ___  _ __ |  ___|__ _ __ (_) | |_ ___
   | || '__/ _ \| '_ \| |_ / _ \ '__|| | | __/ _ \
   | || | | (_) | | | |  _|  __/ |   | | | ||  __/
  |___|_|  \___/|_| |_||_|  \___|_|   |_|_|\__\___|
BANNER
    if [ -t 1 ]; then
        printf '\033[0m'
    fi
    if [ -t 1 ]; then
        printf '\033[1;35m'
    fi
    printf '             Iron compiler + Ferrite build system\n'
    if [ -t 1 ]; then
        printf '\033[0m'
    fi
    printf '\n'
}

choose_action() {
    if [ -n "${IRONUP_ACTION:-}" ]; then
        case "$(printf '%s' "$IRONUP_ACTION" | tr '[:upper:]' '[:lower:]')" in
            install|update|i)
                ACTION="install"
                return 0
                ;;
            uninstall|remove|u)
                ACTION="uninstall"
                return 0
                ;;
            quit|exit|q)
                ACTION="quit"
                return 0
                ;;
            *)
                fail "invalid IRONUP_ACTION '$IRONUP_ACTION' (use install, uninstall, or quit)"
                ;;
        esac
    fi
    printf 'What would you like to do?\n'
    printf '  1) Install or update Iron and Ferrite\n'
    printf '  2) Uninstall Iron and Ferrite\n'
    printf '  3) Quit\n'
    while true; do
        printf 'Select [1-3]: '
        IFS= read -r choice || choice=""
        case "$choice" in
            1|install|update)
                ACTION="install"
                return 0
                ;;
            2|uninstall|remove)
                ACTION="uninstall"
                return 0
                ;;
            3|quit|exit|q)
                ACTION="quit"
                return 0
                ;;
            '')
                printf '\n'
                ;;
            *)
                printf 'Invalid selection. Please enter 1, 2, or 3.\n' >&2
                ;;
        esac
    done
}

choose_channel() {
    local preset="${IRONUP_CHANNEL:-}"
    if [ -n "$preset" ]; then
        case "$(printf '%s' "$preset" | tr '[:upper:]' '[:lower:]')" in
            release|stable|latest|1)
                CHANNEL="release"
                return 0
                ;;
            prerelease|pre|beta|2)
                CHANNEL="prerelease"
                return 0
                ;;
            *)
                fail "invalid IRONUP_CHANNEL '$preset' (use release or prerelease)"
                ;;
        esac
    fi
    printf '\nWhich release channel would you like?\n'
    printf '  1) Latest release (stable)\n'
    printf '  2) Latest prerelease\n'
    while true; do
        printf 'Select [1-2]: '
        IFS= read -r choice || choice=""
        case "$choice" in
            1|release|stable|latest)
                CHANNEL="release"
                return 0
                ;;
            2|prerelease|pre|beta)
                CHANNEL="prerelease"
                return 0
                ;;
            '')
                printf '\n'
                ;;
            *)
                printf 'Invalid selection. Please enter 1 or 2.\n' >&2
                ;;
        esac
    done
}

resolve_download_url() {
    local channel="$1"
    DOWNLOAD_URL=""
    if [ -n "${IRON_DOWNLOAD_URL:-}" ]; then
        DOWNLOAD_URL="$IRON_DOWNLOAD_URL"
        return 0
    fi
    if [ -n "${IRON_VERSION:-}" ]; then
        DOWNLOAD_URL="https://github.com/${REPO}/releases/download/${IRON_VERSION}/${ASSET}"
        return 0
    fi
    if [ "$channel" = "prerelease" ]; then
        local api_base="${IRON_API_BASE_URL:-https://api.github.com}"
        api_base="${api_base%/}"
        local api_url="${api_base}/repos/${REPO}/releases?per_page=30"
        local json
        json="$(curl -fsSL -H 'Accept: application/vnd.github+json' -H 'User-Agent: ironup' "$api_url" || true)"
        if [ -z "$json" ]; then
            fail "could not query GitHub releases at ${api_url}"
        fi
        local url
        url="$(printf '%s\n' "$json" | awk -v asset="$ASSET" '
            /^  [{]$/ { in_release = 1; prerelease = 0; url = "" }
            in_release && /"prerelease": true/ { prerelease = 1 }
            in_release && /"browser_download_url":/ && index($0, "/" asset "\"") {
                line = $0
                sub(/^.*"browser_download_url": *"/, "", line)
                sub(/".*$/, "", line)
                url = line
            }
            in_release && /^  [}],?$/ {
                if (prerelease && url != "") { print url; in_release = 0; exit }
                in_release = 0
            }
            END {
                if (in_release && prerelease && url != "") print url
            }
        ')"
        if [ -z "$url" ]; then
            fail "no prerelease release with the Linux artifact was found"
        fi
        DOWNLOAD_URL="$url"
        return 0
    fi
    DOWNLOAD_URL="https://github.com/${REPO}/releases/latest/download/${ASSET}"
}

add_to_profile() {
    local file="$1"
    if [ ! -f "$file" ]; then
        ( : > "$file" ) 2>/dev/null || return 0
    fi
    if grep -Fq "$BIN_DIR" "$file"; then
        return 0
    fi
    local escaped
    escaped="$(printf '%s' "$BIN_DIR" | sed "s/'/'\\\\''/g")"
    printf "\n# Added by ironup\nexport PATH='%s':\"\$PATH\"\n" "$escaped" >> "$file"
}

remove_from_profile() {
    local file="$1"
    [ -f "$file" ] || return 0
    if ! grep -Fq "# Added by ironup" "$file"; then
        return 0
    fi
    local tmp="${file}.ironup.$$"
    if awk -v p="$BIN_DIR" '
        $0 == "# Added by ironup" { pending = 1; next }
        pending {
            pending = 0
            if (index($0, p) > 0) next
            print "# Added by ironup"
        }
        { print }
    ' "$file" > "$tmp"; then
        mv "$tmp" "$file"
    else
        rm -f "$tmp"
    fi
}

install_release() {
    local channel="$1"
    resolve_download_url "$channel"

    local is_update=0
    if [ -x "$BIN_DIR/ironc" ]; then
        is_update=1
    fi

    if [ "$is_update" = "1" ]; then
        log "Updating Iron and Ferrite (${channel})"
    else
        log "Installing Iron and Ferrite (${channel})"
    fi

    command -v curl >/dev/null 2>&1 || fail "curl is required to download Iron"
    command -v tar >/dev/null 2>&1 || fail "tar is required to extract Iron"

    TMPDIR_RUN="$(mktemp -d)"

    log "Downloading ${DOWNLOAD_URL}"
    curl -fsSL "$DOWNLOAD_URL" -o "$TMPDIR_RUN/$ASSET" || fail "failed to download the release archive"
    tar -xzf "$TMPDIR_RUN/$ASSET" -C "$TMPDIR_RUN" || fail "failed to extract the release archive"

    local stage="$TMPDIR_RUN/ironc-linux-x86_64"
    [ -d "$stage" ] || fail "release archive has an unexpected layout"
    [ -d "$stage/runtime" ] || fail "release archive does not contain the Iron runtime"

    mkdir -p "$BIN_DIR"
    for tool in "${TOOLS[@]}"; do
        [ -f "$stage/$tool" ] || fail "release archive is missing $tool"
        cp "$stage/$tool" "$BIN_DIR/$tool"
        chmod 755 "$BIN_DIR/$tool"
    done

    rm -rf "$RUNTIME_DIR"
    cp -R "$stage/runtime" "$RUNTIME_DIR"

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
    if [ "$is_update" = "1" ]; then
        log "Updated ironc and ferrite in ${BIN_DIR}"
    else
        log "Installed ironc and ferrite into ${BIN_DIR}"
    fi
    log "Added ${BIN_DIR} to PATH in your shell startup files"
    log "Restart your shell or run: export PATH=\"${BIN_DIR}:\$PATH\""
}

uninstall_release() {
    local removed=0
    if [ -d "$BIN_DIR" ]; then
        for tool in "${TOOLS[@]}"; do
            if [ -e "$BIN_DIR/$tool" ]; then
                rm -f "$BIN_DIR/$tool"
                removed=1
            fi
        done
    fi
    if [ -d "$RUNTIME_DIR" ]; then
        rm -rf "$RUNTIME_DIR"
        removed=1
    fi
    rmdir "$BIN_DIR" 2>/dev/null || true
    rmdir "$INSTALL_DIR" 2>/dev/null || true

    for rc in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.bash_profile" "$HOME/.zshrc" "$HOME/.zprofile"; do
        remove_from_profile "$rc"
    done

    if [ "$removed" = "1" ]; then
        log "Uninstalled Iron and Ferrite from ${INSTALL_DIR}"
    else
        log "No Iron or Ferrite installation was found in ${INSTALL_DIR}"
    fi
}

print_banner
choose_action

case "$ACTION" in
    install)
        choose_channel
        install_release "$CHANNEL"
        ;;
    uninstall)
        uninstall_release
        ;;
    quit)
        log "Bye!"
        ;;
esac
