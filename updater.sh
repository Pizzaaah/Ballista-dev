#!/usr/bin/env bash
# ==============================================================================
# Ballista Self-Updater
#
# Checks GitHub for a new version, verifies the source ZIP via SHA256,
# backs up current source, overwrites existing files only (never deletes),
# shows a progress GUI, runs install.sh to build & install, and restarts.
#
# Usage:
#   ./updater.sh           # normal automatic check
#   ./updater.sh -v 0.9.9  # force a fake local version (for testing)
# ==============================================================================
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

REPO_FILE="repo"
VERSION_FILE="version"

find_file() {
    local name="$1"
    local candidates=(
        # Installed data directory (where the running Ballista app reads from) — checked first
        "${XDG_DATA_HOME:-$HOME/.local/share}/ballista/$name"
        "$(dirname "$(command -v ballista 2>/dev/null || echo "$HOME/.local/bin/ballista")")/../share/ballista/$name"
        "$HOME/.local/share/ballista/$name"
        # Current working directory
        "$PWD/$name"
        # Directory where this script itself lives — source dir during dev
        "$SCRIPT_DIR/$name"
    )
    for f in "${candidates[@]}"; do
        if [[ -f "$f" ]]; then
            echo "$f"
            return 0
        fi
    done
    return 1
}

REPO_PATH="/usr/share/ballista/repo"
VERSION_PATH="/usr/share/ballista/version"

REPO="$(cat "$REPO_PATH" 2>/dev/null | tr -d '[:space:]')"
if [[ -z "$REPO" ]]; then
    REPO="Pizzaaah/Ballista-dev"
fi

SOURCE_ROOT=""
for candidate in "$SCRIPT_DIR" "$PWD" "$(dirname "${REPO_PATH:-$SCRIPT_DIR/repo}")"; do
    if [[ -f "$candidate/Cargo.toml" ]]; then
        SOURCE_ROOT="$candidate"
        break
    fi
done
if [[ -z "$SOURCE_ROOT" ]]; then
    SOURCE_ROOT="$(dirname "${REPO_PATH:-$SCRIPT_DIR/repo}")"
fi

FAKE_VERSION=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        -v) FAKE_VERSION="$2"; shift 2 ;;
        *) shift ;;
    esac
done

info()  { echo -e "[Ballista Updater] $*"; }
err()   { echo -e "[Ballista Updater] $*" >&2; }

notify_user() {
    if command -v notify-send >/dev/null 2>&1; then
        notify-send "Ballista" "$1" 2>/dev/null || true
    fi
}

REMOTE_VERSION_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/main/version"
SOURCE_ZIP_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/source.zip"
SHA256_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/dist/source.zip.sha256"
CHANGELOGS_URL="https://raw.githubusercontent.com/${REPO}/refs/heads/main/changelogs.md"
# --- Progress GUI (zenity preferred, kdialog fallback) ---------------------
PROGRESS_TOOL=""
PROGRESS_PIPE=""

progress_start() {
    if command -v zenity >/dev/null 2>&1; then
        PROGRESS_TOOL="zenity"
        PROGRESS_PIPE="$(mktemp -u)"
        mkfifo "$PROGRESS_PIPE" 2>/dev/null || true
        zenity --progress \
            --title="Ballista Update" \
            --text="Initializing..." \
            --percentage=0 \
            --auto-close \
            --auto-kill \
            --width=420 \
            < "$PROGRESS_PIPE" 2>/dev/null &
        sleep 0.3
        exec 3>"$PROGRESS_PIPE"
        progress_update 0 "Initializing..."
    elif command -v kdialog >/dev/null 2>&1; then
        PROGRESS_TOOL="kdialog"
        kdialog --progressbar "Ballista Update" 100 >"$PROGRESS_PIPE" 2>/dev/null &
        sleep 0.3
        progress_update 0 "Initializing..."
    fi
}

progress_update() {
    local pct="$1"
    local text="$2"
    echo -e "[Ballista Updater] $text"
    if [[ "$PROGRESS_TOOL" == "zenity" ]] && [[ -n "$PROGRESS_PIPE" ]]; then
        echo "# $text" >&3 2>/dev/null || true
        echo "$pct" >&3 2>/dev/null || true
    elif [[ "$PROGRESS_TOOL" == "kdialog" ]] && [[ -n "$PROGRESS_PID" ]]; then
        qdbus "$PROGRESS_PID" setLabelText "$text" 2>/dev/null || true
        qdbus "$PROGRESS_PID" setValue "$pct" 2>/dev/null || true
    fi
    if command -v notify-send >/dev/null 2>&1; then
        notify-send "Ballista Update" "$text" 2>/dev/null || true
    fi
}

progress_stop() {
    if [[ "$PROGRESS_TOOL" == "zenity" ]] && [[ -n "$PROGRESS_PIPE" ]]; then
        exec 3>&- 2>/dev/null || true
        rm -f "$PROGRESS_PIPE" 2>/dev/null || true
    elif [[ "$PROGRESS_TOOL" == "kdialog" ]] && [[ -n "$PROGRESS_PID" ]]; then
        qdbus "$PROGRESS_PID" close 2>/dev/null || true
    fi
    PROGRESS_TOOL=""
    PROGRESS_PIPE=""
}

# --- Backup / restore ------------------------------------------------------
BACKUP_DIR=""
TMP_DIR=""

cleanup() {
    progress_stop
    rm -rf "$TMP_DIR" 2>/dev/null || true
    rm -rf "$BACKUP_DIR" 2>/dev/null || true
}
trap cleanup EXIT

trap 'restore_backup' ERR

restore_backup() {
    if [[ -n "$BACKUP_DIR" ]] && [[ -d "$BACKUP_DIR" ]] && [[ -n "$SOURCE_ROOT" ]]; then
        err "Update failed — restoring source code from backup..."
        progress_update 95 "Restoring from backup..."
        find "$SOURCE_ROOT" -mindepth 1 -maxdepth 1 ! -name '.git' ! -name '.gitignore' -exec rm -rf {} + 2>/dev/null || true
        cp -a "$BACKUP_DIR"/* "$SOURCE_ROOT/" 2>/dev/null || true
        info "Source code restored from backup."
        progress_update 100 "Restore complete."
        sleep 1
        progress_stop
    fi
}

if [[ -n "$FAKE_VERSION" ]]; then
    LOCAL_VERSION="$FAKE_VERSION"
else
    LOCAL_VERSION="$(cat "$VERSION_PATH" 2>/dev/null | tr -d '[:space:]')"
fi
progress_start
progress_update 5 "Local version: ${LOCAL_VERSION:-<none>}"

REMOTE_VERSION="$(curl -sSL --max-time 15 -H "User-Agent: Ballista-Updater" "$REMOTE_VERSION_URL" 2>/dev/null | tr -d '[:space:]' || true)"

if [[ -z "$REMOTE_VERSION" ]]; then
    progress_update 100 "Offline or cannot reach update server."
    progress_stop
    info "Offline or cannot reach the update server. Skipping update check."
    exit 0
fi

progress_update 10 "Remote version: $REMOTE_VERSION"

is_remote_newer() {
    local r="${1#v}"
    local l="${2#v}"
    [[ -n "$r" && "$r" != "$l" ]] || return 1
    [[ "$(printf '%s\n%s\n' "$l" "$r" | sort -V | tail -n1)" == "$r" ]]
}

if [[ -n "$LOCAL_VERSION" ]] && ! is_remote_newer "$REMOTE_VERSION" "$LOCAL_VERSION"; then
    progress_update 100 "Already up to date ($LOCAL_VERSION)."
    progress_stop
    info "Already up to date (local=$LOCAL_VERSION, remote=$REMOTE_VERSION)."
    exit 0
fi

progress_update 15 "Update available: $LOCAL_VERSION -> $REMOTE_VERSION"
TMP_DIR="$(mktemp -d)"
ZIP_PATH="$TMP_DIR/source.zip"
EXTRACT_DIR="$TMP_DIR/extract"

progress_update 20 "Downloading source code..."
if ! curl -sSL --max-time 300 -H "User-Agent: Ballista-Updater" -o "$ZIP_PATH" "$SOURCE_ZIP_URL"; then
    err "Failed to download source.zip from $SOURCE_ZIP_URL"
    progress_stop
    exit 1
fi

if [[ ! -s "$ZIP_PATH" ]]; then
    err "Downloaded source.zip is empty. Aborting."
    progress_stop
    exit 1
fi

progress_update 30 "Verifying SHA256 hash..."
REMOTE_SHA="$(curl -sSL --max-time 15 -H "User-Agent: Ballista-Updater" "${SHA256_URL}" 2>/dev/null | tr -d '[:space:]' || true)"

if [[ -z "$REMOTE_SHA" ]]; then
    err "ERROR: SHA256 hash is empty — you appear to be offline or cannot access the hash file."
    err "Aborting to avoid installing corrupted or unauthorisedly modified code."
    notify_user "Ballista Update Aborted: cannot verify update integrity (empty SHA256 hash)."
    progress_stop
    exit 1
fi

LOCAL_SHA="$(sha256sum "$ZIP_PATH" | awk '{print $1}')"

if [[ "$LOCAL_SHA" != "$REMOTE_SHA" ]]; then
    err "SHA256 mismatch!"
    err "  Expected: $REMOTE_SHA"
    err "  Got:      $LOCAL_SHA"
    err "Aborting to avoid installing corrupted or tampered code."
    notify_user "Ballista Update Aborted: SHA256 hash mismatch."
    progress_stop
    exit 1
fi

progress_update 40 "SHA256 verified successfully."

progress_update 45 "Backing up current source code..."
BACKUP_DIR="$TMP_DIR/backup"
mkdir -p "$BACKUP_DIR"
cp -a "$SOURCE_ROOT"/* "$BACKUP_DIR/" 2>/dev/null || true

progress_update 50 "Extracting update package..."
mkdir -p "$EXTRACT_DIR"
if ! unzip -o -q "$ZIP_PATH" -d "$EXTRACT_DIR"; then
    err "Failed to extract source.zip"
    progress_stop
    exit 1
fi

CONTENT_ROOT="$EXTRACT_DIR"
TOP_ENTRIES=("$EXTRACT_DIR"/*)
if [[ ${#TOP_ENTRIES[@]} -eq 1 && -d "${TOP_ENTRIES[0]}" ]]; then
    CONTENT_ROOT="${TOP_ENTRIES[0]}"
fi

progress_update 55 "Applying update..."

if command -v rsync >/dev/null 2>&1; then
    # Sync updated & newly added source files without deleting local-only files or build cache
    rsync -a --exclude='updater.sh' --exclude='.git' --exclude='.gitignore' --exclude='target' \
        "$CONTENT_ROOT/" "$SOURCE_ROOT/"
else
    shopt -s dotglob nullglob
    for item in "$CONTENT_ROOT"/*; do
        base="$(basename "$item")"
        [[ "$base" == "updater.sh" || "$base" == ".git" || "$base" == ".gitignore" ]] && continue
        if [[ -d "$item" ]]; then
            rm -rf "$SOURCE_ROOT/$base"
            cp -r "$item" "$SOURCE_ROOT/$base"
        else
            cp -f "$item" "$SOURCE_ROOT/$base"
        fi
    done
    shopt -u dotglob nullglob
fi

progress_update 65 "Updating version file..."
if [[ -f "$CONTENT_ROOT/version" ]]; then
    cp -f "$CONTENT_ROOT/version" "$SOURCE_ROOT/version"
    info "Local version file updated to $(cat "$SOURCE_ROOT/version" | tr -d '[:space:]')."
fi

if [[ -f "$CONTENT_ROOT/updater.sh" ]]; then
    cp "$CONTENT_ROOT/updater.sh" "$SOURCE_ROOT/updater.sh"
    chmod +x "$SOURCE_ROOT/updater.sh"
    info "updater.sh update staged."
fi

progress_update 75 "Running install.sh to build and install..."
if [[ -x "$SOURCE_ROOT/install.sh" ]]; then
    if (cd "$SOURCE_ROOT" && ./install.sh 2>&1); then
        info "Install succeeded."
        # Sync the new version file to the installed data directory so the
        # running app reports the correct version on next startup.
        DATA_VERSION="${XDG_DATA_HOME:-$HOME/.local/share}/ballista/version"
        if [[ -f "$SOURCE_ROOT/version" ]]; then
            mkdir -p "$(dirname "$DATA_VERSION")"
            cp -f "$SOURCE_ROOT/version" "$DATA_VERSION"
            info "Installed data version synced to $(cat "$SOURCE_ROOT/version" | tr -d '[:space:]')."
        fi
    else
        err "install.sh failed. The source was updated but not installed."
        progress_stop
        exit 1
    fi
else
    err "install.sh not found in $SOURCE_ROOT. Cannot build and install."
    progress_stop
    exit 1
fi

progress_update 90 "Restarting Ballista..."

BIN_CANDIDATES=(
    "$HOME/.local/bin/ballista"
    "/usr/local/bin/ballista"
    "$SOURCE_ROOT/target/release/ballista"
)

LAUNCHED=false
for bin in "${BIN_CANDIDATES[@]}"; do
    if [[ -x "$bin" ]]; then
        nohup "$bin" >/dev/null 2>&1 &
        LAUNCHED=true
        info "Launched: $bin"
        break
    fi
done

if [[ "$LAUNCHED" == false ]]; then
    err "Could not find an executable Ballista binary to restart."
    err "Tried: ${BIN_CANDIDATES[*]}"
    progress_stop
    exit 1
fi

progress_update 100 "Update complete. Ballista has been restarted."
sleep 1
progress_stop
info "Update complete. Ballista has been restarted."
exit 0
