#!/usr/bin/env bash
set -euo pipefail

# ==============================================================================
# Ballista — Standalone Pre-Built Installer for Immutable Linux Distros
#
# Designed for Bazzite, Fedora Silverblue / Kinoite, Universal Blue (Bluefin /
# Aurora), openSUSE Aeon / Kalpa / MicroOS, SteamOS, and any Linux system where
# you want a fast user-space install without dnf/apt/pacman, gcc, or Rust.
#
# One-line install:
#   curl -fsSL https://raw.githubusercontent.com/oparada1988/Ballista/main/install-immutable.sh | bash
#
# Pass options via curl:
#   curl -fsSL https://raw.githubusercontent.com/oparada1988/Ballista/main/install-immutable.sh | bash -s -- --skip-udev
# ==============================================================================

APP_ID="io.github.oparada1988.Ballista"
DEFAULT_REPO="oparada1988/Ballista"

BOLD="\033[1m"
CYAN="\033[1;36m"
GREEN="\033[1;32m"
YELLOW="\033[1;33m"
RED="\033[1;31m"
RESET="\033[0m"

info()    { echo -e "${CYAN}[Ballista]${RESET} $*"; }
success() { echo -e "${GREEN}[  OK  ]${RESET} $*"; }
warn()    { echo -e "${YELLOW}[ WARN ]${RESET} $*" >&2; }
error()   { echo -e "${RED}[ FAIL ]${RESET} $*" >&2; }

TMP_DIR=""
cleanup() {
    if [[ -n "$TMP_DIR" && -d "$TMP_DIR" ]]; then
        rm -rf "$TMP_DIR" 2>/dev/null || true
    fi
}
trap cleanup EXIT

usage() {
    cat <<EOF
Usage: install-immutable.sh [OPTIONS]

Installs the verified pre-built Ballista release binary into ~/.local without
requiring dnf/apt/pacman, C compilers, *-devel headers, or a Rust toolchain.
Future updates run automatically through Ballista's built-in in-app updater.

Options:
  --skip-udev     Skip installing /etc/udev/rules.d/70-ballista-streamdeck.rules
  --no-autostart  Do not enable automatic login background startup service
  --repo REPO     GitHub owner/repo override (default: $DEFAULT_REPO)
  --uninstall     Uninstall Ballista (preserves plugins & settings)
  --purge         With --uninstall, also delete ~/.local/share/ballista/{plugins,settings}
  -h, --help      Show this help message
EOF
}

detect_immutable_kind() {
    if command -v rpm-ostree >/dev/null 2>&1 || [[ -f /run/ostree-booted ]]; then
        echo "rpm-ostree"
    elif command -v transactional-update >/dev/null 2>&1; then
        echo "transactional-update"
    elif [[ -f /etc/steamos-release ]]; then
        echo "steamos"
    elif [[ -d /nix/store && -f /etc/NIXOS ]]; then
        echo "nixos"
    else
        echo "generic"
    fi
}

map_soname_to_pkg() {
    local kind="$1"
    local soname="$2"
    case "$kind" in
        rpm-ostree)
            case "$soname" in
                libgtk-4.so.*)           echo "gtk4" ;;
                libadwaita-1.so.*)       echo "libadwaita" ;;
                libusb-1.0.so.*)         echo "libusb1" ;;
                libcairo.so.*|libcairo-gobject.so.*) echo "cairo" ;;
                libpango-1.0.so.*|libpangocairo-1.0.so.*) echo "pango" ;;
                libgdk_pixbuf-2.0.so.*)  echo "gdk-pixbuf2" ;;
                libgraphene-1.0.so.*)    echo "graphene" ;;
                libglib-2.0.so.*|libgio-2.0.so.*|libgobject-2.0.so.*) echo "glib2" ;;
                *)                       echo "" ;;
            esac
            ;;
        transactional-update)
            case "$soname" in
                libgtk-4.so.*)           echo "libgtk-4-1" ;;
                libadwaita-1.so.*)       echo "libadwaita-1-0" ;;
                libusb-1.0.so.*)         echo "libusb-1_0-0" ;;
                libcairo.so.*|libcairo-gobject.so.*) echo "libcairo2" ;;
                libpango-1.0.so.*|libpangocairo-1.0.so.*) echo "libpango-1_0-0" ;;
                libgdk_pixbuf-2.0.so.*)  echo "libgdk_pixbuf-2_0-0" ;;
                libgraphene-1.0.so.*)    echo "libgraphene-1_0-0" ;;
                libglib-2.0.so.*|libgio-2.0.so.*|libgobject-2.0.so.*) echo "libglib-2_0-0" ;;
                *)                       echo "" ;;
            esac
            ;;
        steamos)
            case "$soname" in
                libgtk-4.so.*)           echo "gtk4" ;;
                libadwaita-1.so.*)       echo "libadwaita" ;;
                libusb-1.0.so.*)         echo "libusb" ;;
                libcairo.so.*|libcairo-gobject.so.*) echo "cairo" ;;
                libpango-1.0.so.*|libpangocairo-1.0.so.*) echo "pango" ;;
                libgdk_pixbuf-2.0.so.*)  echo "gdk-pixbuf2" ;;
                libgraphene-1.0.so.*)    echo "graphene" ;;
                libglib-2.0.so.*|libgio-2.0.so.*|libgobject-2.0.so.*) echo "glib2" ;;
                *)                       echo "" ;;
            esac
            ;;
        *)
            echo ""
            ;;
    esac
}

print_missing_libs_guidance() {
    local kind="$1"
    local repo="$2"
    shift 2
    local missing_libs=("$@")

    echo "" >&2
    error "Missing required runtime libraries on this system:"
    for lib in "${missing_libs[@]}"; do
        echo "  - $lib" >&2
    done
    echo "" >&2

    local pkgs=()
    local p seen
    for lib in "${missing_libs[@]}"; do
        p="$(map_soname_to_pkg "$kind" "$lib")"
        if [[ -n "$p" ]]; then
            seen=false
            for existing in "${pkgs[@]:-}"; do
                if [[ "$existing" == "$p" ]]; then
                    seen=true
                    break
                fi
            done
            if [[ "$seen" == false ]]; then
                pkgs+=("$p")
            fi
        fi
    done

    case "$kind" in
        rpm-ostree)
            echo -e "${BOLD}To install Ballista on Bazzite / Fedora Atomic, layer the missing runtime package(s) and reboot:${RESET}" >&2
            if [[ ${#pkgs[@]} -gt 0 ]]; then
                echo "  rpm-ostree install ${pkgs[*]}" >&2
            else
                echo "  rpm-ostree install gtk4 libadwaita libusb1" >&2
            fi
            echo "  systemctl reboot" >&2
            ;;
        transactional-update)
            echo -e "${BOLD}To install Ballista on openSUSE Aeon / Kalpa / MicroOS, layer the missing runtime package(s) and reboot:${RESET}" >&2
            if [[ ${#pkgs[@]} -gt 0 ]]; then
                echo "  sudo transactional-update pkg install ${pkgs[*]}" >&2
            else
                echo "  sudo transactional-update pkg install libgtk-4-1 libadwaita-1-0 libusb-1_0-0" >&2
            fi
            echo "  systemctl reboot" >&2
            ;;
        steamos)
            echo -e "${BOLD}SteamOS does not include all required GTK4/Libadwaita runtime libraries in its base read-only image.${RESET}" >&2
            if [[ ${#pkgs[@]} -gt 0 ]]; then
                echo "  Missing Arch/SteamOS packages: ${pkgs[*]}" >&2
            fi
            echo "  Note: unlocking SteamOS read-only root with pacman is reset on SteamOS updates." >&2
            ;;
        nixos)
            echo -e "${BOLD}NixOS requires exposing the missing shared libraries via nix-ld or a Nix shell/package:${RESET}" >&2
            echo "  Ensure gtk4, libadwaita, libusb1, cairo, pango, gdk-pixbuf, and graphene are provided." >&2
            ;;
        *)
            echo -e "${BOLD}Install the missing GTK4 / Libadwaita / libusb runtime packages for your distribution, then retry.${RESET}" >&2
            ;;
    esac

    echo "" >&2
    echo "After the libraries are available, re-run this installer:" >&2
    echo "  curl -fsSL https://raw.githubusercontent.com/${repo}/main/install-immutable.sh | bash" >&2
    echo "" >&2
}

find_ldconfig() {
    if command -v ldconfig >/dev/null 2>&1; then
        command -v ldconfig
    elif [[ -x /sbin/ldconfig ]]; then
        echo "/sbin/ldconfig"
    elif [[ -x /usr/sbin/ldconfig ]]; then
        echo "/usr/sbin/ldconfig"
    else
        echo ""
    fi
}

host_has_soname() {
    local soname="$1"
    local ldcache="$2"
    if [[ -n "$ldcache" ]]; then
        if printf '%s\n' "$ldcache" | grep -Fq "$soname"; then
            return 0
        fi
    fi
    local dir
    for dir in /usr/lib64 /usr/lib /lib64 /lib /usr/lib/x86_64-linux-gnu /usr/lib/aarch64-linux-gnu; do
        if [[ -e "$dir/$soname" ]]; then
            return 0
        fi
    done
    return 1
}

check_host_runtime_libs() {
    local kind="$1"
    local repo="$2"

    local ldconfig_bin ldcache=""
    ldconfig_bin="$(find_ldconfig)"
    if [[ -n "$ldconfig_bin" ]]; then
        ldcache="$("$ldconfig_bin" -p 2>/dev/null || true)"
    fi

    local required_libs=(
        "libgtk-4.so.1"
        "libadwaita-1.so.0"
        "libusb-1.0.so.0"
        "libcairo.so.2"
        "libpango-1.0.so.0"
        "libgdk_pixbuf-2.0.so.0"
        "libgraphene-1.0.so.0"
    )

    local missing=()
    local lib
    for lib in "${required_libs[@]}"; do
        if ! host_has_soname "$lib" "$ldcache"; then
            missing+=("$lib")
        fi
    done

    if [[ ${#missing[@]} -gt 0 ]]; then
        print_missing_libs_guidance "$kind" "$repo" "${missing[@]}"
        return 1
    fi
    return 0
}

verify_sha256() {
    local file_path="$1"
    local sha_url="$2"
    local label="$3"

    local remote_sha
    remote_sha="$(curl -fsSL --max-time 20 -H "User-Agent: Ballista-Installer" -H "Cache-Control: no-cache" "$sha_url" 2>/dev/null | awk '{print $1}' | tr '[:upper:]' '[:lower:]' || true)"
    if [[ ! "$remote_sha" =~ ^[0-9a-f]{64}$ ]]; then
        error "Could not fetch a valid SHA256 checksum for $label ($sha_url)."
        return 1
    fi

    local local_sha
    local_sha="$(sha256sum "$file_path" | awk '{print $1}' | tr '[:upper:]' '[:lower:]')"
    if [[ "$local_sha" != "$remote_sha" ]]; then
        error "SHA256 mismatch for $label! Expected $remote_sha, got $local_sha."
        return 1
    fi
    success "SHA256 verified for $label."
    return 0
}

check_binary_compat() {
    local bin="$1"
    local kind="$2"
    local repo="$3"

    chmod +x "$bin" 2>/dev/null || true
    local ldd_out ldd_rc=0
    ldd_out="$(LC_ALL=C ldd -r "$bin" 2>&1)" || ldd_rc=$?

    local missing_from_ldd=()
    local line lib
    while IFS= read -r line; do
        if [[ "$line" == *"=> not found"* ]]; then
            lib="$(printf '%s' "$line" | awk '{print $1}')"
            if [[ -n "$lib" ]]; then
                missing_from_ldd+=("$lib")
            fi
        fi
    done <<< "$ldd_out"

    if [[ ${#missing_from_ldd[@]} -gt 0 ]]; then
        print_missing_libs_guidance "$kind" "$repo" "${missing_from_ldd[@]}"
        return 1
    fi

    if [[ $ldd_rc -ne 0 ]] || printf '%s\n' "$ldd_out" | grep -Eqi "not found|undefined symbol|not a dynamic executable"; then
        error "Pre-built binary is incompatible with this system's shared libraries:"
        printf '%s\n' "$ldd_out" | grep -Ei "not found|undefined symbol|not a dynamic executable|GLIBC" | head -n 8 >&2 || true
        echo "" >&2
        warn "Ballista pre-built binaries require GLIBC >= 2.39, GTK4 >= 4.10, and Libadwaita >= 1.5."
        return 1
    fi
    return 0
}

run_sudo_interactive() {
    if [[ $EUID -eq 0 ]]; then
        "$@"
        return $?
    fi
    if ! command -v sudo >/dev/null 2>&1; then
        return 1
    fi
    if [[ -t 0 ]]; then
        sudo "$@"
    elif [[ -r /dev/tty ]]; then
        sudo "$@" </dev/tty
    else
        sudo -n "$@"
    fi
}

main() {
    local SKIP_UDEV=false
    local NO_AUTOSTART=false
    local UNINSTALL=false
    local PURGE=false
    local REPO="$DEFAULT_REPO"

    while [[ $# -gt 0 ]]; do
        case "$1" in
            --skip-udev)    SKIP_UDEV=true; shift ;;
            --no-autostart) NO_AUTOSTART=true; shift ;;
            --repo)
                if [[ $# -lt 2 ]]; then
                    error "--repo requires an owner/repo argument."
                    exit 1
                fi
                REPO="$2"; shift 2
                ;;
            --uninstall)    UNINSTALL=true; shift ;;
            --purge)        PURGE=true; shift ;;
            -h|--help)      usage; exit 0 ;;
            *)
                error "Unknown option: $1"
                usage
                exit 1
                ;;
        esac
    done

    local PREFIX="${XDG_DATA_HOME:-$HOME/.local/share}"
    local BIN_DIR="$HOME/.local/bin"
    local DATA_DIR="$PREFIX/ballista"
    local APPS_DIR="$PREFIX/applications"
    local ICONS_DIR="$PREFIX/icons/hicolor"

    # --------------------------------------------------------------------------
    # Uninstall Flow
    # --------------------------------------------------------------------------
    if [[ "$UNINSTALL" == true ]]; then
        info "Uninstalling Ballista from ${BIN_DIR} and ${DATA_DIR}..."
        if command -v systemctl >/dev/null 2>&1; then
            systemctl --user disable --now ballista.service >/dev/null 2>&1 || true
        fi
        rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/ballista.service"
        rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/${APP_ID}.desktop"
        if command -v systemctl >/dev/null 2>&1; then
            systemctl --user daemon-reload >/dev/null 2>&1 || true
        fi
        rm -f "$BIN_DIR/ballista"
        rm -rf "$DATA_DIR/bridge" "$DATA_DIR/icons" "$DATA_DIR/venv"
        rm -f "$DATA_DIR/updater.sh" "$DATA_DIR/version" "$DATA_DIR/repo" "$DATA_DIR/70-ballista-streamdeck.rules"
        rm -f "$APPS_DIR/${APP_ID}.desktop"
        rm -f "$ICONS_DIR/scalable/apps/${APP_ID}.svg"
        rm -f "$ICONS_DIR/scalable/apps/ballista-tray-symbolic.svg"
        rm -f "$ICONS_DIR/scalable/apps/store-badge-symbolic.svg"
        rm -f "$ICONS_DIR/scalable/apps/media-grid-2x2-symbolic.svg"
        rm -f "$ICONS_DIR/scalable/apps/media-grid-3x3-symbolic.svg"
        rm -f "$ICONS_DIR/scalable/apps/ballista-soundboard-symbolic.svg"

        if [[ "$PURGE" == true ]]; then
            warn "Purging Ballista plugins, settings, and cache..."
            rm -rf "$DATA_DIR"
            rm -rf "${XDG_CACHE_HOME:-$HOME/.cache}/ballista"
            rm -rf "${XDG_CONFIG_HOME:-$HOME/.config}/ballista"
        else
            info "Preserved your plugins and settings in ${DATA_DIR}/{plugins,settings}."
        fi

        if [[ -f /etc/udev/rules.d/70-ballista-streamdeck.rules && "$SKIP_UDEV" == false ]]; then
            info "Removing /etc/udev/rules.d/70-ballista-streamdeck.rules..."
            if run_sudo_interactive rm -f /etc/udev/rules.d/70-ballista-streamdeck.rules; then
                run_sudo_interactive udevadm control --reload-rules >/dev/null 2>&1 || true
            else
                warn "Could not remove /etc/udev/rules.d/70-ballista-streamdeck.rules automatically."
            fi
        fi

        success "Ballista has been uninstalled."
        exit 0
    fi

    local IMMUTABLE_KIND
    IMMUTABLE_KIND="$(detect_immutable_kind)"
    info "Starting Ballista immutable/pre-built installer (environment: ${IMMUTABLE_KIND}, repo: ${REPO})..."

    # --------------------------------------------------------------------------
    # 1. Pre-flight CLI tools, Architecture & Host Runtime Libraries
    # --------------------------------------------------------------------------
    local missing_tools=()
    local tool
    for tool in curl tar unzip sha256sum ldd; do
        if ! command -v "$tool" >/dev/null 2>&1; then
            missing_tools+=("$tool")
        fi
    done
    if [[ ${#missing_tools[@]} -gt 0 ]]; then
        error "Missing required base tools: ${missing_tools[*]}"
        exit 1
    fi

    local ARCH RUST_ARCH LIBC RUST_TARGET LDD_VER_OUT
    ARCH="$(uname -m)"
    case "$ARCH" in
        x86_64|amd64)   RUST_ARCH="x86_64" ;;
        aarch64|arm64)  RUST_ARCH="aarch64" ;;
        *)
            error "Unsupported CPU architecture: $ARCH. Pre-built binaries are currently published for x86_64 and aarch64."
            exit 1
            ;;
    esac

    LIBC="gnu"
    LDD_VER_OUT="$(LC_ALL=C ldd --version 2>&1 || true)"
    if printf '%s\n' "$LDD_VER_OUT" | grep -qi "musl"; then
        LIBC="musl"
    fi
    if [[ "$LIBC" != "gnu" ]]; then
        error "Pre-built Ballista binaries currently target glibc (-gnu) Linux systems (detected: musl)."
        exit 1
    fi
    RUST_TARGET="${RUST_ARCH}-${LIBC}"
    info "Detected target: ${RUST_TARGET}"

    info "Checking required desktop & USB runtime libraries..."
    check_host_runtime_libs "$IMMUTABLE_KIND" "$REPO"
    success "Core runtime libraries detected (GTK4, Libadwaita, libusb-1.0)."

    # --------------------------------------------------------------------------
    # 2. Fetch Atomic Release Version & Download Pre-Built Binary + Source Bundle
    # --------------------------------------------------------------------------
    local REMOTE_VERSION_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/version"
    local REMOTE_VERSION
    REMOTE_VERSION="$(curl -fsSL --max-time 15 -H "User-Agent: Ballista-Installer" -H "Cache-Control: no-cache" "$REMOTE_VERSION_URL" 2>/dev/null | tr -d '[:space:]' || true)"
    if [[ -z "$REMOTE_VERSION" ]]; then
        error "Could not fetch the published Ballista release version from ${REMOTE_VERSION_URL}."
        exit 1
    fi
    info "Latest published release: Ballista ${REMOTE_VERSION}"

    TMP_DIR="$(mktemp -d)"
    local BINARY_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/ballista-${RUST_TARGET}.tar.gz?v=${REMOTE_VERSION}"
    local BINARY_SHA_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/ballista-${RUST_TARGET}.tar.gz.sha256?v=${REMOTE_VERSION}"
    local SOURCE_ZIP_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/source.zip?v=${REMOTE_VERSION}"
    local SOURCE_SHA_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/source.zip.sha256?v=${REMOTE_VERSION}"

    local BINARY_ARCHIVE="$TMP_DIR/ballista-${RUST_TARGET}.tar.gz"
    local BINARY_EXTRACT_DIR="$TMP_DIR/binary-extract"
    local SOURCE_ZIP="$TMP_DIR/source.zip"
    local SOURCE_EXTRACT_DIR="$TMP_DIR/source-extract"

    info "Downloading pre-built binary for ${RUST_TARGET}..."
    curl -fsSL --max-time 120 -H "User-Agent: Ballista-Installer" -H "Cache-Control: no-cache" -o "$BINARY_ARCHIVE" "$BINARY_URL"
    if [[ ! -s "$BINARY_ARCHIVE" ]]; then
        error "Downloaded pre-built binary archive is empty."
        exit 1
    fi
    verify_sha256 "$BINARY_ARCHIVE" "$BINARY_SHA_URL" "ballista-${RUST_TARGET}.tar.gz"

    mkdir -p "$BINARY_EXTRACT_DIR"
    tar -xzf "$BINARY_ARCHIVE" -C "$BINARY_EXTRACT_DIR"
    local EXTRACTED_BIN="$BINARY_EXTRACT_DIR/ballista"
    if [[ ! -f "$EXTRACTED_BIN" ]]; then
        error "Pre-built binary archive is missing the 'ballista' executable."
        exit 1
    fi

    info "Verifying binary compatibility against host shared libraries (ldd -r)..."
    check_binary_compat "$EXTRACTED_BIN" "$IMMUTABLE_KIND" "$REPO"
    success "Pre-built binary is fully compatible with this system."

    info "Downloading icons, desktop metadata, udev rules, and compatibility bridge..."
    curl -fsSL --max-time 180 -H "User-Agent: Ballista-Installer" -H "Cache-Control: no-cache" -o "$SOURCE_ZIP" "$SOURCE_ZIP_URL"
    if [[ ! -s "$SOURCE_ZIP" ]]; then
        error "Downloaded source.zip metadata bundle is empty."
        exit 1
    fi
    verify_sha256 "$SOURCE_ZIP" "$SOURCE_SHA_URL" "source.zip"

    mkdir -p "$SOURCE_EXTRACT_DIR"
    unzip -o -q "$SOURCE_ZIP" -d "$SOURCE_EXTRACT_DIR"

    local CONTENT_ROOT="$SOURCE_EXTRACT_DIR"
    local top_entries=("$SOURCE_EXTRACT_DIR"/*)
    if [[ ${#top_entries[@]} -eq 1 && -d "${top_entries[0]}" ]]; then
        CONTENT_ROOT="${top_entries[0]}"
    fi

    local PACKAGED_VER
    PACKAGED_VER="$(cat "$CONTENT_ROOT/version" 2>/dev/null | tr -d '[:space:]' || true)"
    if [[ "${PACKAGED_VER#v}" != "${REMOTE_VERSION#v}" ]]; then
        error "Downloaded package version mismatch (expected ${REMOTE_VERSION}, got ${PACKAGED_VER:-<empty>}). Please retry in a moment."
        exit 1
    fi

    # --------------------------------------------------------------------------
    # 3. Install Binary, Metadata, Compatibility Bridge, Icons & Desktop Entry
    # --------------------------------------------------------------------------
    info "Installing binary to ${BIN_DIR}/ballista..."
    mkdir -p "$BIN_DIR" "$DATA_DIR" "$DATA_DIR/plugins" "$DATA_DIR/settings/plugins"
    install -Dm755 "$EXTRACTED_BIN" "$BIN_DIR/.ballista.new.$$"
    mv -f "$BIN_DIR/.ballista.new.$$" "$BIN_DIR/ballista"

    printf '%s\n' "$REPO" > "$DATA_DIR/repo"
    printf '%s\n' "$REMOTE_VERSION" > "$DATA_DIR/version"
    if [[ -f "$CONTENT_ROOT/updater.sh" ]]; then
        install -Dm755 "$CONTENT_ROOT/updater.sh" "$DATA_DIR/updater.sh"
    fi
    if [[ -f "$CONTENT_ROOT/resources/70-ballista-streamdeck.rules" ]]; then
        install -Dm644 "$CONTENT_ROOT/resources/70-ballista-streamdeck.rules" "$DATA_DIR/70-ballista-streamdeck.rules"
    fi

    if [[ -d "$CONTENT_ROOT/bridge" ]]; then
        info "Installing StreamController compatibility bridge to ${DATA_DIR}/bridge..."
        rm -rf "$DATA_DIR/.bridge.new.$$" "$DATA_DIR/.bridge.old.$$"
        mkdir -p "$DATA_DIR/.bridge.new.$$"
        cp -r "$CONTENT_ROOT/bridge/." "$DATA_DIR/.bridge.new.$$/"
        find "$DATA_DIR/.bridge.new.$$" -type d -name "__pycache__" -exec rm -rf {} + 2>/dev/null || true
        [[ -f "$DATA_DIR/.bridge.new.$$/runner.py" ]] && chmod +x "$DATA_DIR/.bridge.new.$$/runner.py"
        if [[ -d "$DATA_DIR/bridge" ]]; then
            mv "$DATA_DIR/bridge" "$DATA_DIR/.bridge.old.$$"
        fi
        mv "$DATA_DIR/.bridge.new.$$" "$DATA_DIR/bridge"
        rm -rf "$DATA_DIR/.bridge.old.$$"
    fi

    info "Installing icons & desktop entry..."
    mkdir -p "$DATA_DIR/icons" "$ICONS_DIR/scalable/apps" "$APPS_DIR"
    cp -r "$CONTENT_ROOT/resources/icons/." "$DATA_DIR/icons/"
    install -Dm644 \
        "$CONTENT_ROOT/resources/icons/hicolor/scalable/apps/${APP_ID}.svg" \
        "$ICONS_DIR/scalable/apps/${APP_ID}.svg"
    install -Dm644 \
        "$CONTENT_ROOT/resources/icons/hicolor/scalable/apps/ballista-tray-symbolic.svg" \
        "$ICONS_DIR/scalable/apps/ballista-tray-symbolic.svg"
    install -Dm644 \
        "$CONTENT_ROOT/resources/icons/store-badge-symbolic.svg" \
        "$ICONS_DIR/scalable/apps/store-badge-symbolic.svg"
    install -Dm644 \
        "$CONTENT_ROOT/resources/icons/hicolor/scalable/apps/media-grid-2x2-symbolic.svg" \
        "$ICONS_DIR/scalable/apps/media-grid-2x2-symbolic.svg"
    install -Dm644 \
        "$CONTENT_ROOT/resources/icons/hicolor/scalable/apps/media-grid-3x3-symbolic.svg" \
        "$ICONS_DIR/scalable/apps/media-grid-3x3-symbolic.svg"
    install -Dm644 \
        "$CONTENT_ROOT/resources/icons/hicolor/scalable/apps/ballista-soundboard-symbolic.svg" \
        "$ICONS_DIR/scalable/apps/ballista-soundboard-symbolic.svg"

    local DESKTOP_TMP="$TMP_DIR/${APP_ID}.desktop"
    sed "s|^Exec=ballista$|Exec=${BIN_DIR}/ballista|" \
        "$CONTENT_ROOT/resources/${APP_ID}.desktop" > "$DESKTOP_TMP"
    install -Dm644 "$DESKTOP_TMP" "$APPS_DIR/${APP_ID}.desktop"

    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -f -t "$ICONS_DIR" >/dev/null 2>&1 || true
    fi
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
    fi

    # --------------------------------------------------------------------------
    # 4. Optional Python Bridge Venv (Best-Effort / Non-Fatal on Immutable OS)
    # --------------------------------------------------------------------------
    local VENV_DIR="$DATA_DIR/venv"
    local PYTHON_BRIDGE_DESC="skipped (native Rust plugins require no Python)"
    if command -v python3 >/dev/null 2>&1; then
        info "Configuring optional StreamController Python bridge venv at ${VENV_DIR}..."
        local VENV_OK=false
        if [[ -x "$VENV_DIR/bin/python3" && -f "$VENV_DIR/pyvenv.cfg" ]]; then
            VENV_OK=true
        else
            rm -rf "$VENV_DIR"
            if python3 -m venv --system-site-packages "$VENV_DIR" >/dev/null 2>&1; then
                VENV_OK=true
            else
                rm -rf "$VENV_DIR"
                if python3 -m venv --without-pip --system-site-packages "$VENV_DIR" >/dev/null 2>&1; then
                    VENV_OK=true
                fi
            fi
        fi

        if [[ "$VENV_OK" == true && -f "$CONTENT_ROOT/resources/requirements-bridge.txt" ]]; then
            local PIP_OK=false
            if [[ -x "$VENV_DIR/bin/pip" ]]; then
                "$VENV_DIR/bin/pip" install --upgrade --quiet pip >/dev/null 2>&1 || true
                if "$VENV_DIR/bin/pip" install --quiet --only-binary=:all: -r "$CONTENT_ROOT/resources/requirements-bridge.txt" >/dev/null 2>&1 \
                    || "$VENV_DIR/bin/pip" install --quiet -r "$CONTENT_ROOT/resources/requirements-bridge.txt" >/dev/null 2>&1; then
                    PIP_OK=true
                fi
            elif command -v pip3 >/dev/null 2>&1; then
                if pip3 --python "$VENV_DIR/bin/python3" install --quiet --only-binary=:all: -r "$CONTENT_ROOT/resources/requirements-bridge.txt" >/dev/null 2>&1 \
                    || pip3 --python "$VENV_DIR/bin/python3" install --quiet -r "$CONTENT_ROOT/resources/requirements-bridge.txt" >/dev/null 2>&1; then
                    PIP_OK=true
                fi
            fi

            if [[ "$PIP_OK" == false ]]; then
                warn "Some optional Python bridge packages could not install without a C compiler. Ballista and all native Rust plugins will still work normally."
            fi
        fi

        local PYTHON_CHECK="$VENV_DIR/bin/python3"
        [[ -x "$PYTHON_CHECK" ]] || PYTHON_CHECK="python3"
        if "$PYTHON_CHECK" -c "import gi; gi.require_version('Gtk', '4.0'); gi.require_version('Adw', '1'); from gi.repository import Gtk, Adw; import loguru, PIL, requests" 2>/dev/null; then
            PYTHON_BRIDGE_DESC="ready ($VENV_DIR/bin/python3)"
            success "Optional StreamController Python bridge runtime verified."
        else
            PYTHON_BRIDGE_DESC="partial (native Rust plugins fully ready; legacy Python plugins need python3-gobject)"
            if [[ "$IMMUTABLE_KIND" == "rpm-ostree" ]]; then
                warn "Optional StreamController Python bridge is missing PyGObject (gi). Ballista & all native Rust plugins work as-is; if you also want legacy StreamController Python plugins, run: rpm-ostree install python3-gobject"
            else
                warn "Optional StreamController Python bridge is incomplete (missing PyGObject or pip wheels). Ballista & all native Rust plugins work normally."
            fi
        fi
    fi

    # --------------------------------------------------------------------------
    # 5. Elgato Stream Deck udev Rules (All 17 PIDs — Non-Fatal on Read-Only /etc)
    # --------------------------------------------------------------------------
    local UDEV_DESC="skipped (--skip-udev)"
    local UDEV_SAVED="$DATA_DIR/70-ballista-streamdeck.rules"
    local UDEV_DEST="/etc/udev/rules.d/70-ballista-streamdeck.rules"
    if [[ "$SKIP_UDEV" == false && -f "$UDEV_SAVED" ]]; then
        if [[ -f "$UDEV_DEST" ]] && cmp -s "$UDEV_SAVED" "$UDEV_DEST"; then
            UDEV_DESC="already up to date ($UDEV_DEST)"
            success "Elgato Stream Deck udev rules are already up to date."
        else
            info "Installing udev rules for all 17 Elgato Stream Deck models to ${UDEV_DEST}..."
            if run_sudo_interactive install -Dm644 "$UDEV_SAVED" "$UDEV_DEST"; then
                run_sudo_interactive udevadm control --reload-rules >/dev/null 2>&1 || true
                run_sudo_interactive udevadm trigger --subsystem-match=usb --attr-match=idVendor=0fd9 >/dev/null 2>&1 || true
                run_sudo_interactive udevadm trigger --subsystem-match=hidraw >/dev/null 2>&1 || true
                UDEV_DESC="installed ($UDEV_DEST)"
                success "udev rules installed and reloaded."
            else
                UDEV_DESC="manual setup required (saved at $UDEV_SAVED)"
                warn "Could not install udev rules automatically. If your Stream Deck is not detected, run:"
                echo "  sudo install -Dm644 \"$UDEV_SAVED\" \"$UDEV_DEST\" && sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=usb --attr-match=idVendor=0fd9 && sudo udevadm trigger --subsystem-match=hidraw" >&2
            fi
        fi
    fi

    # --------------------------------------------------------------------------
    # 6. Enable Fast User Login Background Service (systemd --user / XDG)
    # --------------------------------------------------------------------------
    local AUTOSTART_DESC="disabled (--no-autostart)"
    if [[ "$NO_AUTOSTART" == false ]]; then
        local SYSTEMD_USER_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
        local XDG_AUTOSTART_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
        if command -v systemctl >/dev/null 2>&1 && systemctl --user is-active --quiet graphical-session.target 2>/dev/null; then
            info "Enabling systemd user background service (${SYSTEMD_USER_DIR}/ballista.service)..."
            mkdir -p "$SYSTEMD_USER_DIR"
            rm -f "$XDG_AUTOSTART_DIR/${APP_ID}.desktop"
            cat > "$SYSTEMD_USER_DIR/ballista.service" <<EOF
[Unit]
Description=Ballista - Elgato Stream Deck Background Service
PartOf=graphical-session.target
After=graphical-session.target

[Service]
Type=simple
ExecStart="${BIN_DIR}/ballista" --background
Restart=on-failure
RestartSec=2

[Install]
WantedBy=graphical-session.target
EOF
            systemctl --user daemon-reload
            systemctl --user enable ballista.service >/dev/null 2>&1 || true
            if systemctl --user is-active --quiet ballista.service 2>/dev/null; then
                systemctl --user restart ballista.service
                AUTOSTART_DESC="enabled & restarted (systemd --user: ballista.service)"
                success "Restarted systemd user service with Ballista ${REMOTE_VERSION}."
            else
                systemctl --user start ballista.service >/dev/null 2>&1 || true
                AUTOSTART_DESC="enabled & started (systemd --user: ballista.service)"
                success "Enabled systemd user login service."
            fi
        else
            info "Enabling XDG autostart entry (${XDG_AUTOSTART_DIR}/${APP_ID}.desktop)..."
            mkdir -p "$XDG_AUTOSTART_DIR"
            cat > "$XDG_AUTOSTART_DIR/${APP_ID}.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Ballista
Comment=Elgato Stream Deck background service
Exec="${BIN_DIR}/ballista" --background
Icon=${APP_ID}
Terminal=false
X-GNOME-Autostart-enabled=true
X-GNOME-Autostart-Delay=0
EOF
            AUTOSTART_DESC="enabled (XDG autostart)"
            success "Enabled XDG autostart login service."
        fi
    elif command -v systemctl >/dev/null 2>&1 && systemctl --user is-active --quiet ballista.service 2>/dev/null; then
        systemctl --user restart ballista.service
        success "Restarted running ballista.service."
    fi

    # --------------------------------------------------------------------------
    # Done!
    # --------------------------------------------------------------------------
    echo ""
    success "${BOLD}Ballista ${REMOTE_VERSION} installation complete!${RESET}"
    echo "  Binary:        ${BIN_DIR}/ballista"
    echo "  Data & Logs:   ${DATA_DIR}"
    echo "  Launcher:      ${APPS_DIR}/${APP_ID}.desktop"
    echo "  udev rules:    ${UDEV_DESC}"
    echo "  Autostart:     ${AUTOSTART_DESC}"
    echo "  Python bridge: ${PYTHON_BRIDGE_DESC}"
    echo "  Updates:       Automatic via Ballista's built-in in-app updater"
    if [[ ":$PATH:" != *":$BIN_DIR:"* ]]; then
        echo ""
        warn "${BIN_DIR} is not currently in your PATH. Add this to ~/.bashrc or ~/.zshrc:"
        echo "  export PATH=\"\$HOME/.local/bin:\$PATH\""
    fi
    echo ""
    echo "Launch Ballista from your application menu or run: ${BIN_DIR}/ballista"
}

main "$@"
