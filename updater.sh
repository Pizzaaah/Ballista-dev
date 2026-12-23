#!/usr/bin/env bash
# ==============================================================================
# Ballista CLI Self-Updater (Standalone Fallback)
#
# Checks GitHub for a newer version, downloads pre-built binary (with source.zip
# fallback), verifies via SHA256, installs atomically, and restarts Ballista.
#
# Usage:
#   ./updater.sh           # normal automatic check
#   ./updater.sh -v 0.1.0  # force a fake local version (for testing)
# ==============================================================================
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/ballista"
BUILD_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/ballista/updater-src"

find_file() {
    local name="$1"
    local candidates=(
        "$SCRIPT_DIR/$name"
        "$PWD/$name"
        "$DATA_DIR/$name"
    )
    for f in "${candidates[@]}"; do
        if [[ -f "$f" ]]; then
            echo "$f"
            return 0
        fi
    done
    return 1
}

REPO_PATH="$(find_file "repo" || true)"
VERSION_PATH="$(find_file "version" || true)"

REPO="$(cat "$REPO_PATH" 2>/dev/null | tr -d '[:space:]' || true)"
if [[ -z "$REPO" ]]; then
    REPO="oparada1988/Ballista"
fi

FAKE_VERSION=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        -v) FAKE_VERSION="$2"; shift 2 ;;
        *) shift ;;
    esac
done

info() { echo "[Ballista Updater] $*"; }
err()  { echo "[Ballista Updater] $*" >&2; }
warn() { echo "[Ballista Updater] WARNING: $*" >&2; }

# stage_source_package: Download, SHA256-verify, extract, and stage source.zip into BUILD_DIR
# Args: $1 = tmp_dir, $2 = build_dir
stage_source_package() {
    local tmp_dir="$1"
    local build_dir="$2"
    local zip_path="$tmp_dir/source.zip"
    local extract_dir="$tmp_dir/extract"

    info "Downloading source package..."
    curl -sSL --fail --max-time 300 -H "User-Agent: Ballista-Updater" -H "Cache-Control: no-cache" -o "$zip_path" "$SOURCE_ZIP_URL"
    if [[ ! -s "$zip_path" ]]; then
        err "Downloaded source.zip is empty. Aborting."
        exit 1
    fi

    info "Verifying SHA256 checksum..."
    local remote_sha
    remote_sha="$(curl -sSL --fail --max-time 15 -H "User-Agent: Ballista-Updater" -H "Cache-Control: no-cache" "$SHA256_URL" 2>/dev/null | awk '{print $1}' | tr '[:upper:]' '[:lower:]' || true)"
    if [[ ! "$remote_sha" =~ ^[0-9a-f]{64}$ ]]; then
        err "SHA256 hash is empty or invalid — aborting to protect installation."
        exit 1
    fi

    local local_sha
    local_sha="$(sha256sum "$zip_path" | awk '{print $1}' | tr '[:upper:]' '[:lower:]')"
    if [[ "$local_sha" != "$remote_sha" ]]; then
        err "SHA256 mismatch! Expected $remote_sha, got $local_sha"
        exit 1
    fi
    info "SHA256 verified."

    mkdir -p "$extract_dir" "$build_dir"
    unzip -o -q "$zip_path" -d "$extract_dir"

    local content_root="$extract_dir"
    local top_entries=("$extract_dir"/*)
    if [[ ${#top_entries[@]} -eq 1 && -d "${top_entries[0]}" ]]; then
        content_root="${top_entries[0]}"
    fi

    if [[ ! -f "$content_root/Cargo.toml" ]]; then
        err "Extracted source archive is missing Cargo.toml. Aborting."
        exit 1
    fi

    local packaged_ver
    packaged_ver="$(cat "$content_root/version" 2>/dev/null | tr -d '[:space:]' || true)"
    if [[ "${packaged_ver#v}" != "${REMOTE_VERSION#v}" ]]; then
        err "Update package version mismatch (expected $REMOTE_VERSION, got ${packaged_ver:-<empty>}). Please retry in a moment."
        exit 1
    fi

    # Preserve incremental target cache across updates in ~/.cache/ballista/updater-src
    if [[ ! -d "$build_dir/target" && -d "$DATA_DIR/target" ]]; then
        mv "$DATA_DIR/target" "$build_dir/target" 2>/dev/null || true
    fi

    info "Staging source into $build_dir..."
    if command -v rsync >/dev/null 2>&1; then
        rsync -a --delete --exclude='target' --exclude='.git' "$content_root/" "$build_dir/"
    else
        find "$build_dir" -mindepth 1 -maxdepth 1 ! -name 'target' ! -name '.git' -exec rm -rf {} +
        cp -a "$content_root"/. "$build_dir/"
    fi
}

# check_binary_compat: Verify pre-built ELF resolves all shared libs and symbols via `ldd -r`
check_binary_compat() {
    local bin="$1"
    chmod +x "$bin" 2>/dev/null || true
    local ldd_out
    if ! ldd_out="$(LC_ALL=C ldd -r "$bin" 2>&1)"; then
        warn "ldd -r failed for pre-built binary: $(printf '%s\n' "$ldd_out" | head -n 3 | tr '\n' ' ')"
        return 1
    fi
    if printf '%s\n' "$ldd_out" | grep -Eqi "not found|undefined symbol|not a dynamic executable"; then
        warn "Pre-built binary incompatible with system libraries: $(printf '%s\n' "$ldd_out" | grep -Ei "not found|undefined symbol|not a dynamic executable" | head -n 3 | tr '\n' ' ')"
        return 1
    fi
    return 0
}

REMOTE_VERSION_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/version"

TMP_DIR=""
cleanup() {
    [[ -n "$TMP_DIR" ]] && rm -rf "$TMP_DIR" 2>/dev/null || true
}
trap cleanup EXIT

if [[ -n "$FAKE_VERSION" ]]; then
    LOCAL_VERSION="$FAKE_VERSION"
else
    LOCAL_VERSION="$(cat "$VERSION_PATH" 2>/dev/null | tr -d '[:space:]' || true)"
fi

info "Local version: ${LOCAL_VERSION:-<none>}"
REMOTE_VERSION="$(curl -sSL --fail --max-time 15 -H "User-Agent: Ballista-Updater" -H "Cache-Control: no-cache" "$REMOTE_VERSION_URL" 2>/dev/null | tr -d '[:space:]' || true)"
if [[ -z "$REMOTE_VERSION" ]]; then
    info "Offline or cannot reach the update server. Skipping update check."
    exit 0
fi

is_remote_newer() {
    local r="${1#v}"
    local l="${2#v}"
    [[ -n "$r" && "$r" != "$l" ]] || return 1
    [[ "$(printf '%s\n%s\n' "$l" "$r" | sort -V | tail -n1)" == "$r" ]]
}

if [[ -n "$LOCAL_VERSION" ]] && ! is_remote_newer "$REMOTE_VERSION" "$LOCAL_VERSION"; then
    info "Already up to date (local=$LOCAL_VERSION, remote=$REMOTE_VERSION)."
    exit 0
fi

info "Update available: ${LOCAL_VERSION:-<none>} -> $REMOTE_VERSION"

# Source fallback URLs (cache-busted by release version)
SOURCE_ZIP_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/source.zip?v=${REMOTE_VERSION}"
SHA256_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/source.zip.sha256?v=${REMOTE_VERSION}"

# Detect architecture and libc to select appropriate pre-built binary
ARCH="$(uname -m)"
case "$ARCH" in
    x86_64|amd64)
        RUST_ARCH="x86_64"
        ;;
    aarch64|arm64)
        RUST_ARCH="aarch64"
        ;;
    *)
        warn "Unsupported architecture: $ARCH. Will build from source."
        RUST_ARCH=""
        ;;
esac

# Detect libc (glibc vs musl) - relevant for both x86_64 and aarch64
LIBC="gnu"
if [[ -n "$RUST_ARCH" ]]; then
    # Capture output first because musl's `ldd --version` exits non-zero (would fail under pipefail)
    LDD_VER_OUT="$(LC_ALL=C ldd --version 2>&1 || true)"
    if printf '%s\n' "$LDD_VER_OUT" | grep -qi "musl"; then
        LIBC="musl"
    fi
fi

# Construct short target name for binary artifacts (e.g., x86_64-gnu, aarch64-gnu, x86_64-musl, aarch64-musl)
if [[ -n "$RUST_ARCH" ]]; then
    RUST_TARGET="${RUST_ARCH}-${LIBC}"
else
    RUST_TARGET=""
fi

info "Detected target: $RUST_TARGET"

TMP_DIR="$(mktemp -d)"
BINARY_PATH="$TMP_DIR/ballista-${RUST_TARGET}.tar.gz"
BINARY_EXTRACT_DIR="$TMP_DIR/binary-extract"
BINARY_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/ballista-${RUST_TARGET}.tar.gz?v=${REMOTE_VERSION}"
BINARY_SHA256_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/ballista-${RUST_TARGET}.tar.gz.sha256?v=${REMOTE_VERSION}"

# --- Try downloading pre-built binary first ---
if [[ -n "$RUST_TARGET" ]]; then
    info "Attempting to download pre-built binary for $RUST_TARGET..."
    if curl -sSL --fail --max-time 120 -H "User-Agent: Ballista-Updater" -H "Cache-Control: no-cache" -o "$BINARY_PATH" "$BINARY_URL" 2>/dev/null && [[ -s "$BINARY_PATH" ]]; then
        info "Pre-built binary downloaded. Verifying SHA256..."
        REMOTE_BIN_SHA="$(curl -sSL --fail --max-time 15 -H "User-Agent: Ballista-Updater" -H "Cache-Control: no-cache" "$BINARY_SHA256_URL" 2>/dev/null | awk '{print $1}' | tr '[:upper:]' '[:lower:]' || true)"
        if [[ "$REMOTE_BIN_SHA" =~ ^[0-9a-f]{64}$ ]]; then
            LOCAL_BIN_SHA="$(sha256sum "$BINARY_PATH" | awk '{print $1}' | tr '[:upper:]' '[:lower:]')"
            if [[ "$LOCAL_BIN_SHA" == "$REMOTE_BIN_SHA" ]]; then
                info "Pre-built binary SHA256 verified. Checking compatibility..."

                # Extract to temp for ldd -r compatibility check
                mkdir -p "$BINARY_EXTRACT_DIR"
                if tar -xzf "$BINARY_PATH" -C "$BINARY_EXTRACT_DIR" 2>/dev/null; then
                    if [[ -f "$BINARY_EXTRACT_DIR/ballista" ]]; then
                        if check_binary_compat "$BINARY_EXTRACT_DIR/ballista"; then
                            info "Binary compatibility check passed."

                            # Stage source.zip into cache dir (same as GUI updater)
                            info "Staging source package for bridge, icons, and metadata..."
                            stage_source_package "$TMP_DIR" "$BUILD_DIR"

                            # Copy verified pre-built binary into build dir
                            chmod +x "$BINARY_EXTRACT_DIR/ballista"
                            DEST_BIN="$BUILD_DIR/target/release/ballista"
                            mkdir -p "$(dirname "$DEST_BIN")"
                            cp "$BINARY_EXTRACT_DIR/ballista" "$DEST_BIN"
                            chmod +x "$DEST_BIN"

                            info "Installing Ballista $REMOTE_VERSION using pre-built binary..."
                            chmod +x "$BUILD_DIR/install.sh"
                            (cd "$BUILD_DIR" && ./install.sh --skip-deps --skip-udev --skip-boot-splash --skip-build)

                            info "Update complete (Ballista $REMOTE_VERSION) using pre-built binary for $RUST_TARGET."
                            exit 0
                        else
                            warn "Binary compatibility check failed. Falling back to source build."
                        fi
                    else
                        warn "Pre-built binary archive missing ballista executable. Falling back to source build."
                    fi
                else
                    warn "Failed to extract pre-built binary archive. Falling back to source build."
                fi
            else
                warn "Pre-built binary SHA256 mismatch (expected $REMOTE_BIN_SHA, got $LOCAL_BIN_SHA). Falling back to source build."
            fi
        else
            warn "Could not fetch valid pre-built binary SHA256 for $RUST_TARGET. Falling back to source build."
        fi
    else
        info "Pre-built binary for $RUST_TARGET not available on server. Falling back to source build."
    fi
else
    info "No pre-built binary available for this architecture ($ARCH). Falling back to source build."
fi

# --- Fallback: Source build ---
info "Falling back to source build..."

# Download and stage source.zip for fallback build
stage_source_package "$TMP_DIR" "$BUILD_DIR"

# Ensure cargo is discoverable even under minimal systemd/desktop PATH
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"

info "Building and installing Ballista $REMOTE_VERSION from source..."
chmod +x "$BUILD_DIR/install.sh"
(cd "$BUILD_DIR" && ./install.sh --skip-deps --skip-udev --skip-boot-splash)

info "Update complete (Ballista $REMOTE_VERSION) from source."
exit 0
