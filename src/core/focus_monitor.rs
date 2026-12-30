// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Oscar Parada

use gio::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const GNOME_EXT_UUID: &str = "ballista@oparada1988.github.io";
pub const GNOME_EXT_GITHUB_ZIP_URL: &str = "https://github.com/oparada1988/Ballista-GNOME-Extension/releases/latest/download/ballista@oparada1988.github.io.shell-extension.zip";

const GNOME_SHELL_BUS: &str = "org.gnome.Shell";
const GNOME_EXT_BUS: &str = "org.gnome.Shell.Extensions";
const GNOME_EXT_PATH: &str = "/org/gnome/Shell/Extensions";
const GNOME_EXT_IFACE: &str = "org.gnome.Shell.Extensions";
const DBUS_PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

const BALLISTA_FOCUS_PATH: &str = "/io/github/oparada1988/Ballista/WindowFocus";
const BALLISTA_FOCUS_IFACE: &str = "io.github.oparada1988.Ballista.WindowFocus";

const KWIN_BUS: &str = "org.kde.KWin";
const KWIN_SCRIPTING_PATH: &str = "/Scripting";
const KWIN_SCRIPTING_IFACE: &str = "org.kde.kwin.Scripting";
const KWIN_SCRIPT_IFACE: &str = "org.kde.kwin.Script";
const DBUS_BUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_BUS_PATH: &str = "/org/freedesktop/DBus";
const DBUS_BUS_IFACE: &str = "org.freedesktop.DBus";
const KWIN_BRIDGE_NAME: &str = "io.github.oparada1988.Ballista.KWinBridge";
const KWIN_BRIDGE_PATH: &str = "/io/github/oparada1988/Ballista/KWinBridge";
const KWIN_BRIDGE_IFACE: &str = "io.github.oparada1988.Ballista.KWinBridge";
const KWIN_SCRIPT_PLUGIN_NAME: &str = "ballista_focus_bridge";

const I3_IPC_MAGIC: &[u8; 6] = b"i3-ipc";
const I3_IPC_SUBSCRIBE: u32 = 2;
const I3_IPC_GET_TREE: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FocusedWindow {
    pub wm_class: String,
    pub title: String,
    pub app_id: String,
}

impl FocusedWindow {
    pub fn is_empty(&self) -> bool {
        self.wm_class.trim().is_empty() && self.app_id.trim().is_empty()
    }

    /// Preferred canonical application identifier to store on a Smart Profile.
    pub fn preferred_link_id(&self) -> String {
        let aid = self.app_id.trim();
        if !aid.is_empty() {
            let base = aid.rsplit('/').next().unwrap_or(aid);
            return base.strip_suffix(".desktop").unwrap_or(base).to_string();
        }
        self.wm_class.trim().to_string()
    }

    /// Friendly display label for "Pick Open Window" lists.
    pub fn display_name(&self) -> String {
        let cls = self.wm_class.trim();
        let aid = self.preferred_link_id();
        let base = if !cls.is_empty() {
            cls.to_string()
        } else if !aid.is_empty() {
            aid.rsplit('.').next().unwrap_or(&aid).to_string()
        } else {
            self.title.trim().to_string()
        };
        if base.is_empty() {
            "Unknown Window".to_string()
        } else {
            base
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopBackend {
    GnomeWayland,
    KdeWayland,
    Hyprland,
    Sway,
    I3,
    X11,
    Unsupported(String),
}

impl DesktopBackend {
    pub fn detect() -> Self {
        let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
        let current_desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let hypr = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
        let sway = std::env::var("SWAYSOCK").ok();
        let i3 = std::env::var("I3SOCK").ok();
        let display = std::env::var("DISPLAY").ok();
        Self::detect_from_env(
            &session_type,
            &current_desktop,
            hypr.as_deref(),
            sway.as_deref(),
            i3.as_deref(),
            display.as_deref(),
        )
    }

    pub fn detect_from_env(
        session_type: &str,
        current_desktop: &str,
        hyprland_sig: Option<&str>,
        sway_sock: Option<&str>,
        i3_sock: Option<&str>,
        display: Option<&str>,
    ) -> Self {
        let sess = session_type.trim().to_ascii_lowercase();
        let desk = current_desktop.trim().to_ascii_lowercase();
        let has_nonempty = |opt: Option<&str>| opt.map(str::trim).is_some_and(|s| !s.is_empty());

        if has_nonempty(hyprland_sig) || desk.contains("hyprland") {
            return Self::Hyprland;
        }
        if has_nonempty(sway_sock) || desk.contains("sway") {
            return Self::Sway;
        }
        if has_nonempty(i3_sock) || desk.split(':').any(|p| p == "i3") {
            return Self::I3;
        }

        let is_wayland = sess == "wayland";
        if is_wayland {
            if desk.contains("gnome") || desk.contains("ubuntu") {
                return Self::GnomeWayland;
            }
            if desk.contains("kde") || desk.contains("plasma") {
                return Self::KdeWayland;
            }
            let label = if current_desktop.trim().is_empty() {
                "Wayland".to_string()
            } else {
                format!("{} (Wayland)", current_desktop.trim())
            };
            return Self::Unsupported(label);
        }

        if sess == "x11" || has_nonempty(display) {
            return Self::X11;
        }

        let label = if current_desktop.trim().is_empty() {
            "Unknown Desktop".to_string()
        } else {
            current_desktop.trim().to_string()
        };
        Self::Unsupported(label)
    }

    pub fn label(&self) -> String {
        match self {
            Self::GnomeWayland => "GNOME Wayland".to_string(),
            Self::KdeWayland => "KDE Plasma Wayland".to_string(),
            Self::Hyprland => "Hyprland".to_string(),
            Self::Sway => "Sway".to_string(),
            Self::I3 => "i3".to_string(),
            Self::X11 => "X11".to_string(),
            Self::Unsupported(name) => name.clone(),
        }
    }

    pub fn requires_gnome_extension(&self) -> bool {
        matches!(self, Self::GnomeWayland)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusMonitorStatus {
    Active {
        backend_label: String,
        detail: String,
    },
    ReadyToEnable {
        backend_label: String,
        detail: String,
    },
    GnomeNotInstalled,
    GnomeInstalledPendingLogout,
    GnomeUserExtensionsDisabled,
    GnomeInstalledDisabled,
    GnomeUpdateRequired(String),
    Unsupported(String),
}

impl FocusMonitorStatus {
    pub fn is_operational(&self) -> bool {
        matches!(self, Self::Active { .. } | Self::ReadyToEnable { .. })
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusEvent {
    WindowFocused(FocusedWindow),
    StatusChanged(FocusMonitorStatus),
    QuickToggleToggled(bool),
    ShowQuickToggleChanged(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionInstallOutcome {
    ActivatedLive,
    InstalledNeedsLogout,
    Cancelled,
    Failed(String),
}

/// Pure GNOME extension state classifier (easily unit-testable without D-Bus).
/// GNOME Shell `ExtensionState` constants:
/// `1 = ACTIVE`, `2 = INITIALIZED/DISABLED`, `3 = ERROR`, `4 = OUT_OF_DATE`, `6 = INITIALIZED`.
pub(crate) fn classify_gnome_extension_state(
    user_extensions_enabled: bool,
    shell_knows_extension: bool,
    folder_exists_on_disk: bool,
    state_code: Option<i32>,
    enabled_flag: Option<bool>,
    errors: &[String],
) -> FocusMonitorStatus {
    if !shell_knows_extension {
        return if folder_exists_on_disk {
            FocusMonitorStatus::GnomeInstalledPendingLogout
        } else {
            FocusMonitorStatus::GnomeNotInstalled
        };
    }

    if !errors.is_empty() || matches!(state_code, Some(3 | 4)) {
        let msg = if !errors.is_empty() {
            errors.join("; ")
        } else if state_code == Some(4) {
            "Extension is incompatible with this GNOME Shell version".to_string()
        } else {
            "Extension reported a startup error in GNOME Shell".to_string()
        };
        return FocusMonitorStatus::GnomeUpdateRequired(msg);
    }

    if !user_extensions_enabled {
        return FocusMonitorStatus::GnomeUserExtensionsDisabled;
    }

    let is_active = state_code == Some(1) || (state_code.is_none() && enabled_flag == Some(true));
    if is_active {
        FocusMonitorStatus::Active {
            backend_label: "GNOME Wayland".to_string(),
            detail: "Connected via Shell Extension".to_string(),
        }
    } else {
        FocusMonitorStatus::GnomeInstalledDisabled
    }
}

fn gnome_extension_dir() -> PathBuf {
    glib::user_data_dir()
        .join("gnome-shell")
        .join("extensions")
        .join(GNOME_EXT_UUID)
}

fn gnome_extension_metadata_exists_on_disk() -> bool {
    gnome_extension_dir().join("metadata.json").is_file()
}

pub fn query_gnome_extension_status(session_bus: Option<&gio::DBusConnection>) -> FocusMonitorStatus {
    let owned_bus;
    let bus = match session_bus {
        Some(b) => b,
        None => match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
            Ok(b) => {
                owned_bus = b;
                &owned_bus
            }
            Err(_) => {
                return if gnome_extension_metadata_exists_on_disk() {
                    FocusMonitorStatus::GnomeInstalledPendingLogout
                } else {
                    FocusMonitorStatus::GnomeNotInstalled
                };
            }
        },
    };

    let user_ext_enabled = bus
        .call_sync(
            Some(GNOME_EXT_BUS),
            GNOME_EXT_PATH,
            DBUS_PROPS_IFACE,
            "Get",
            Some(&(GNOME_EXT_IFACE, "UserExtensionsEnabled").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            500,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|v| v.try_get::<(glib::Variant,)>().ok())
        .and_then(|(inner,)| inner.get::<bool>())
        .unwrap_or(true);

    let info_dict = bus
        .call_sync(
            Some(GNOME_EXT_BUS),
            GNOME_EXT_PATH,
            GNOME_EXT_IFACE,
            "GetExtensionInfo",
            Some(&(GNOME_EXT_UUID,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            500,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|v| v.try_get::<(glib::VariantDict,)>().ok())
        .map(|(d,)| d);

    let mut shell_knows = false;
    let mut state_code: Option<i32> = None;
    let mut enabled_flag: Option<bool> = None;
    let mut errors: Vec<String> = Vec::new();

    if let Some(ref dict) = info_dict {
        if dict.contains("uuid") {
            shell_knows = true;
            if let Some(s) = dict.lookup_value("state", None) {
                state_code = s
                    .get::<f64>()
                    .map(|n| n.round() as i32)
                    .or_else(|| s.get::<i32>())
                    .or_else(|| s.get::<u32>().map(|n| n as i32));
            }
            if let Some(en) = dict.lookup_value("enabled", None) {
                enabled_flag = en.get::<bool>();
            }
            if let Some(err_v) = dict.lookup_value("error", None) {
                if let Some(es) = err_v.get::<String>() {
                    if !es.trim().is_empty() {
                        errors.push(es);
                    }
                }
            }
        }
    }

    if shell_knows {
        if let Ok(err_reply) = bus.call_sync(
            Some(GNOME_EXT_BUS),
            GNOME_EXT_PATH,
            GNOME_EXT_IFACE,
            "GetExtensionErrors",
            Some(&(GNOME_EXT_UUID,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            500,
            gio::Cancellable::NONE,
        ) {
            if let Ok((err_list,)) = err_reply.try_get::<(Vec<String>,)>() {
                for e in err_list {
                    if !e.trim().is_empty() && !errors.contains(&e) {
                        errors.push(e);
                    }
                }
            }
        }
    }

    classify_gnome_extension_state(
        user_ext_enabled,
        shell_knows,
        gnome_extension_metadata_exists_on_disk(),
        state_code,
        enabled_flag,
        &errors,
    )
}

pub fn enable_gnome_user_extensions() -> Result<(), String> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| format!("Session D-Bus unavailable: {e}"))?;
    let val = true.to_variant();
    bus.call_sync(
        Some(GNOME_EXT_BUS),
        GNOME_EXT_PATH,
        DBUS_PROPS_IFACE,
        "Set",
        Some(&(GNOME_EXT_IFACE, "UserExtensionsEnabled", val).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
    )
    .map_err(|e| format!("Failed to enable GNOME user extensions: {e}"))?;
    Ok(())
}

pub fn enable_gnome_extension() -> Result<bool, String> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| format!("Session D-Bus unavailable: {e}"))?;
    let reply = bus
        .call_sync(
            Some(GNOME_EXT_BUS),
            GNOME_EXT_PATH,
            GNOME_EXT_IFACE,
            "EnableExtension",
            Some(&(GNOME_EXT_UUID,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
        )
        .map_err(|e| format!("EnableExtension D-Bus call failed: {e}"))?;
    Ok(reply.try_get::<(bool,)>().map(|(ok,)| ok).unwrap_or(false))
}

/// Hybrid GNOME Shell extension installer (blocking — call from a background thread):
/// 1. Tries GNOME's official `InstallRemoteExtension` (extensions.gnome.org) for zero-logout live activation.
/// 2. Falls back to `BALLISTA_GNOME_EXT_ZIP` (local dev override) or GitHub Releases `.zip`,
///    installing via `gnome-extensions install --force` with `TMPDIR` on the same filesystem
///    as `$XDG_DATA_HOME` (avoiding cross-mount `tmpfs -> ext4` recursive-copy failures).
pub fn install_gnome_extension_hybrid() -> ExtensionInstallOutcome {
    // 1. Optional explicit local dev ZIP override (lets developers test the full install button
    //    before publishing on EGO or creating a public GitHub release).
    if let Ok(local_override) = std::env::var("BALLISTA_GNOME_EXT_ZIP") {
        let p = PathBuf::from(local_override.trim());
        if p.is_file() {
            tracing::info!(
                "Installing GNOME extension from BALLISTA_GNOME_EXT_ZIP ({})",
                p.display()
            );
            return install_gnome_extension_from_local_zip(&p);
        }
    }

    // 2. Primary production path: extensions.gnome.org (hot-loads with zero logout)
    if let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        match bus.call_sync(
            Some(GNOME_EXT_BUS),
            GNOME_EXT_PATH,
            GNOME_EXT_IFACE,
            "InstallRemoteExtension",
            Some(&(GNOME_EXT_UUID,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            60_000,
            gio::Cancellable::NONE,
        ) {
            Ok(reply) => {
                let res = reply
                    .try_get::<(String,)>()
                    .map(|(s,)| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if res == "successful" {
                    tracing::info!(
                        "GNOME Shell installed '{}' live from extensions.gnome.org",
                        GNOME_EXT_UUID
                    );
                    return ExtensionInstallOutcome::ActivatedLive;
                }
                if res == "cancelled" {
                    return ExtensionInstallOutcome::Cancelled;
                }
                tracing::info!(
                    "EGO InstallRemoteExtension returned '{res}'; falling back to GitHub Release ZIP"
                );
            }
            Err(e) => {
                tracing::info!(
                    "EGO InstallRemoteExtension unavailable ({e}); falling back to GitHub Release ZIP"
                );
            }
        }
    }

    // 3. Hybrid fallback: download latest release bundle from GitHub into ~/.cache/ballista
    let tmp_dir = glib::user_cache_dir().join("ballista").join("gnome-ext-tmp");
    if let Err(e) = std::fs::create_dir_all(&tmp_dir) {
        return ExtensionInstallOutcome::Failed(format!("Failed to prepare cache dir: {e}"));
    }
    let zip_dest = tmp_dir.join(format!("{GNOME_EXT_UUID}.shell-extension.zip"));
    let _ = std::fs::remove_file(&zip_dest);

    let dl = Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "10",
            "--max-time",
            "30",
            "-o",
            &zip_dest.to_string_lossy(),
            GNOME_EXT_GITHUB_ZIP_URL,
        ])
        .output();

    match dl {
        Ok(out) if out.status.success() && zip_dest.is_file() => {
            let outcome = install_gnome_extension_from_local_zip(&zip_dest);
            let _ = std::fs::remove_file(&zip_dest);
            outcome
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            ExtensionInstallOutcome::Failed(format!(
                "Could not download Ballista GNOME extension (EGO unavailable & GitHub download failed: {stderr})"
            ))
        }
        Err(e) => ExtensionInstallOutcome::Failed(format!(
            "Failed to launch curl for GNOME extension download: {e}"
        )),
    }
}

pub fn install_gnome_extension_from_local_zip(zip_path: &Path) -> ExtensionInstallOutcome {
    // Keep TMPDIR on the same filesystem as ~/.local/share/gnome-shell/extensions so GNOME 50's
    // `gnome-extensions install` never hits `Can't recursively copy directory` across tmpfs -> ext4.
    let same_fs_tmp = glib::user_cache_dir().join("ballista").join("gnome-ext-tmp");
    let _ = std::fs::create_dir_all(&same_fs_tmp);
    let _ = std::fs::create_dir_all(
        glib::user_data_dir()
            .join("gnome-shell")
            .join("extensions"),
    );

    let out = Command::new("gnome-extensions")
        .args(["install", "--force", &zip_path.to_string_lossy()])
        .env("TMPDIR", &same_fs_tmp)
        .output();

    match out {
        Ok(res) if res.status.success() => {
            // Pre-register UUID in enabled-extensions so it activates automatically on next login
            pre_enable_gnome_extension_gsettings();
            // If the running shell already knew about this UUID (reinstall/upgrade), try enabling live
            let status = query_gnome_extension_status(None);
            if matches!(status, FocusMonitorStatus::GnomeInstalledDisabled)
                && enable_gnome_extension().unwrap_or(false)
            {
                return ExtensionInstallOutcome::ActivatedLive;
            }
            if status.is_active() {
                ExtensionInstallOutcome::ActivatedLive
            } else {
                ExtensionInstallOutcome::InstalledNeedsLogout
            }
        }
        Ok(res) => {
            let err = String::from_utf8_lossy(&res.stderr).trim().to_string();
            ExtensionInstallOutcome::Failed(format!("gnome-extensions install failed: {err}"))
        }
        Err(e) => ExtensionInstallOutcome::Failed(format!(
            "gnome-extensions CLI not found or failed to run: {e}"
        )),
    }
}

fn pre_enable_gnome_extension_gsettings() {
    let settings = gio::Settings::new("org.gnome.shell");
    let mut list: Vec<String> = settings.strv("enabled-extensions").iter().map(|s| s.to_string()).collect();
    if !list.iter().any(|u| u == GNOME_EXT_UUID) {
        list.push(GNOME_EXT_UUID.to_string());
        let refs: Vec<&str> = list.iter().map(String::as_str).collect();
        let _ = settings.set_strv("enabled-extensions", refs);
    }
}

/// Pure parsers for compositor IPC streams (unit-tested below).
pub(crate) fn parse_hyprland_event_line(line: &str) -> Option<FocusedWindow> {
    let rest = line.strip_prefix("activewindow>>")?;
    let (cls, title) = rest.split_once(',').unwrap_or((rest, ""));
    let cls = cls.trim().to_string();
    let title = title.trim().to_string();
    Some(FocusedWindow {
        app_id: cls.clone(),
        wm_class: cls,
        title,
    })
}

pub(crate) fn parse_sway_window_event(payload: &str) -> Option<FocusedWindow> {
    let v: serde_json::Value = serde_json::from_str(payload).ok()?;
    if v.get("change").and_then(|c| c.as_str()) != Some("focus") {
        return None;
    }
    let container = v.get("container")?;
    let title = container
        .get("name")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    let app_id = container
        .get("app_id")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    let wm_class = container
        .get("window_properties")
        .and_then(|p| p.get("class").or_else(|| p.get("instance")))
        .and_then(|s| s.as_str())
        .unwrap_or(&app_id)
        .to_string();
    Some(FocusedWindow {
        wm_class,
        title,
        app_id,
    })
}

pub(crate) fn kwin_script_object_paths(script_id: i32) -> [String; 2] {
    [format!("/Scripting/Script{script_id}"), format!("/{script_id}")]
}

pub(crate) fn parse_kwin_window_list_json(raw: &str) -> Vec<FocusedWindow> {
    let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(raw) else {
        return Vec::new();
    };
    arr.into_iter()
        .filter_map(|item| {
            let wm_class = item
                .get("wm_class")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let app_id = item
                .get("app_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if wm_class.is_empty() && app_id.is_empty() && title.is_empty() {
                None
            } else {
                Some(FocusedWindow {
                    wm_class,
                    title,
                    app_id,
                })
            }
        })
        .collect()
}

pub(crate) fn parse_x11_active_window_id(line: &str) -> Option<String> {
    // Example: `_NET_ACTIVE_WINDOW(WINDOW): window id # 0x3a00004`
    let after = line.split('#').nth(1)?;
    let first = after
        .split(|c: char| c == ',' || c.is_whitespace())
        .find(|s| !s.is_empty())?;
    if first == "0x0" {
        return Some(String::new());
    }
    Some(first.to_string())
}

pub(crate) fn parse_x11_xprop_window_info(output: &str) -> FocusedWindow {
    let mut wm_class = String::new();
    let mut title = String::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("WM_CLASS(STRING) =") {
            let quoted: Vec<&str> = rest
                .split('"')
                .enumerate()
                .filter_map(|(i, s)| (i % 2 == 1).then_some(s))
                .collect();
            if let Some(cls) = quoted.last().or_else(|| quoted.first()) {
                wm_class = cls.trim().to_string();
            }
        } else if let Some(rest) = trimmed
            .strip_prefix("_NET_WM_NAME(UTF8_STRING) =")
            .or_else(|| trimmed.strip_prefix("WM_NAME(STRING) ="))
        {
            if title.is_empty() {
                if let Some(val) = rest.split('"').nth(1) {
                    title = val.trim().to_string();
                }
            }
        }
    }
    FocusedWindow {
        app_id: wm_class.clone(),
        wm_class,
        title,
    }
}

fn collect_sway_tree_windows(node: &serde_json::Value, out: &mut Vec<FocusedWindow>) {
    let has_app = node
        .get("app_id")
        .and_then(|s| s.as_str())
        .is_some_and(|s| !s.is_empty());
    let has_props = node
        .get("window_properties")
        .and_then(|p| p.get("class"))
        .and_then(|s| s.as_str())
        .is_some_and(|s| !s.is_empty());
    if has_app || has_props {
        let title = node
            .get("name")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string();
        let app_id = node
            .get("app_id")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string();
        let wm_class = node
            .get("window_properties")
            .and_then(|p| p.get("class").or_else(|| p.get("instance")))
            .and_then(|s| s.as_str())
            .unwrap_or(&app_id)
            .to_string();
        out.push(FocusedWindow {
            wm_class,
            title,
            app_id,
        });
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(arr) = node.get(key).and_then(|v| v.as_array()) {
            for child in arr {
                collect_sway_tree_windows(child, out);
            }
        }
    }
}

fn write_i3_ipc_message(stream: &mut UnixStream, msg_type: u32, payload: &[u8]) -> std::io::Result<()> {
    let mut header = [0u8; 14];
    header[..6].copy_from_slice(I3_IPC_MAGIC);
    header[6..10].copy_from_slice(&(payload.len() as u32).to_ne_bytes());
    header[10..14].copy_from_slice(&msg_type.to_ne_bytes());
    stream.write_all(&header)?;
    if !payload.is_empty() {
        stream.write_all(payload)?;
    }
    stream.flush()
}

fn read_i3_ipc_message(stream: &mut UnixStream) -> std::io::Result<(u32, String)> {
    let mut header = [0u8; 14];
    stream.read_exact(&mut header)?;
    if &header[..6] != I3_IPC_MAGIC {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Invalid i3/Sway IPC header",
        ));
    }
    let len = u32::from_ne_bytes([header[6], header[7], header[8], header[9]]) as usize;
    let msg_type = u32::from_ne_bytes([header[10], header[11], header[12], header[13]]);
    if len > 8 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Oversized i3/Sway IPC frame",
        ));
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    Ok((msg_type, String::from_utf8_lossy(&buf).into_owned()))
}

struct WorkerHandle {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl WorkerHandle {
    fn terminate(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

/// Multi-desktop window focus monitor powering Ballista Smart Profiles.
/// Lives on the GTK main thread; heavy IPC reads run on cancellable worker threads
/// and deliver events back via `async-channel` + `glib::spawn_future_local`.
pub struct FocusMonitor {
    backend: DesktopBackend,
    session_bus: Option<gio::DBusConnection>,
    subscriptions: RefCell<Vec<gio::SignalSubscription>>,
    kwin_reg_id: RefCell<Option<gio::RegistrationId>>,
    kwin_name_owned: Cell<bool>,
    kwin_script_id: Cell<Option<i32>>,
    kwin_script_loaded: Cell<bool>,
    kwin_last_focused: Rc<RefCell<Option<FocusedWindow>>>,
    kwin_open_windows: Rc<RefCell<Vec<FocusedWindow>>>,
    kwin_logged_first_event: Rc<Cell<bool>>,
    worker: RefCell<Option<WorkerHandle>>,
    monitoring_active: Cell<bool>,
    last_status: Rc<RefCell<FocusMonitorStatus>>,
    callback: Rc<dyn Fn(FocusEvent)>,
}

impl FocusMonitor {
    pub fn start<F>(callback: F) -> Rc<Self>
    where
        F: Fn(FocusEvent) + 'static,
    {
        let backend = DesktopBackend::detect();
        let session_bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();

        let initial_status = match &backend {
            DesktopBackend::GnomeWayland => query_gnome_extension_status(session_bus.as_ref()),
            DesktopBackend::KdeWayland => FocusMonitorStatus::ReadyToEnable {
                backend_label: backend.label(),
                detail: "On-demand KWin scripting bridge (no extension needed)".to_string(),
            },
            DesktopBackend::Hyprland => FocusMonitorStatus::ReadyToEnable {
                backend_label: backend.label(),
                detail: "Native Hyprland IPC socket".to_string(),
            },
            DesktopBackend::Sway => FocusMonitorStatus::ReadyToEnable {
                backend_label: backend.label(),
                detail: "Native Sway IPC socket".to_string(),
            },
            DesktopBackend::I3 => FocusMonitorStatus::ReadyToEnable {
                backend_label: backend.label(),
                detail: "Native i3 IPC socket".to_string(),
            },
            DesktopBackend::X11 => FocusMonitorStatus::ReadyToEnable {
                backend_label: backend.label(),
                detail: "Native X11 window focus tracking".to_string(),
            },
            DesktopBackend::Unsupported(name) => FocusMonitorStatus::Unsupported(name.clone()),
        };

        tracing::info!(
            "Smart Profiles FocusMonitor initialized: backend={:?}, status={:?}",
            backend,
            initial_status
        );

        let monitor = Rc::new(Self {
            backend,
            session_bus,
            subscriptions: RefCell::new(Vec::new()),
            kwin_reg_id: RefCell::new(None),
            kwin_name_owned: Cell::new(false),
            kwin_script_id: Cell::new(None),
            kwin_script_loaded: Cell::new(false),
            kwin_last_focused: Rc::new(RefCell::new(None)),
            kwin_open_windows: Rc::new(RefCell::new(Vec::new())),
            kwin_logged_first_event: Rc::new(Cell::new(false)),
            worker: RefCell::new(None),
            monitoring_active: Cell::new(false),
            last_status: Rc::new(RefCell::new(initial_status)),
            callback: Rc::new(callback),
        });

        // On GNOME Wayland, always watch extension status & Quick Settings signals even before
        // Smart Profiles is toggled on so the Preferences UI transitions to "Active" live.
        if monitor.backend == DesktopBackend::GnomeWayland {
            monitor.subscribe_gnome_signals();
        }

        monitor
    }

    pub fn backend(&self) -> &DesktopBackend {
        &self.backend
    }

    pub fn status(&self) -> FocusMonitorStatus {
        self.last_status.borrow().clone()
    }

    /// Re-queries GNOME Shell extension state (or non-GNOME active/ready state) and notifies
    /// listeners if the status changed.
    pub fn refresh_status(&self) -> FocusMonitorStatus {
        let next = match &self.backend {
            DesktopBackend::GnomeWayland => query_gnome_extension_status(self.session_bus.as_ref()),
            DesktopBackend::Unsupported(name) => FocusMonitorStatus::Unsupported(name.clone()),
            other => {
                let detail = match other {
                    DesktopBackend::KdeWayland => "Connected via KWin Scripting",
                    DesktopBackend::Hyprland => "Connected via Hyprland IPC",
                    DesktopBackend::Sway => "Connected via Sway IPC",
                    DesktopBackend::I3 => "Connected via i3 IPC",
                    DesktopBackend::X11 => "Connected via X11 Focus Monitor",
                    _ => "Connected",
                };
                if self.monitoring_active.get() {
                    FocusMonitorStatus::Active {
                        backend_label: other.label(),
                        detail: detail.to_string(),
                    }
                } else {
                    FocusMonitorStatus::ReadyToEnable {
                        backend_label: other.label(),
                        detail: "Toggle Automatic Profile Switching to activate".to_string(),
                    }
                }
            }
        };

        let changed = *self.last_status.borrow() != next;
        if changed {
            *self.last_status.borrow_mut() = next.clone();
            (self.callback)(FocusEvent::StatusChanged(next.clone()));
        }
        next
    }

    /// Starts or stops active window-focus monitoring on demand (zero background wakeups when OFF).
    pub fn set_monitoring_active(self: &Rc<Self>, active: bool) {
        if self.monitoring_active.get() == active {
            return;
        }
        self.monitoring_active.set(active);

        match &self.backend {
            DesktopBackend::GnomeWayland => {
                // Signals are already subscribed; emit current focused window immediately when turning ON.
                if active {
                    if let Some(win) = self.query_focused_window() {
                        (self.callback)(FocusEvent::WindowFocused(win));
                    }
                }
            }
            DesktopBackend::KdeWayland => {
                if active {
                    self.start_kde_kwin_bridge();
                } else {
                    self.stop_kde_kwin_bridge();
                }
            }
            DesktopBackend::Hyprland => {
                if active {
                    self.start_hyprland_worker();
                } else {
                    self.stop_worker();
                }
            }
            DesktopBackend::Sway | DesktopBackend::I3 => {
                if active {
                    self.start_sway_i3_worker();
                } else {
                    self.stop_worker();
                }
            }
            DesktopBackend::X11 => {
                if active {
                    self.start_x11_worker();
                } else {
                    self.stop_worker();
                }
            }
            DesktopBackend::Unsupported(_) => {}
        }

        self.refresh_status();
    }

    /// Synchronously queries the currently focused window (best-effort across all backends).
    pub fn query_focused_window(&self) -> Option<FocusedWindow> {
        match &self.backend {
            DesktopBackend::GnomeWayland => {
                let bus = self.session_bus.as_ref()?;
                let reply = bus
                    .call_sync(
                        Some(GNOME_SHELL_BUS),
                        BALLISTA_FOCUS_PATH,
                        BALLISTA_FOCUS_IFACE,
                        "GetFocusedWindow",
                        None,
                        None,
                        gio::DBusCallFlags::NO_AUTO_START,
                        400,
                        gio::Cancellable::NONE,
                    )
                    .ok()?;
                let (wm_class, title, app_id) = reply.try_get::<(String, String, String)>().ok()?;
                Some(FocusedWindow {
                    wm_class,
                    title,
                    app_id,
                })
            }
            DesktopBackend::KdeWayland => self.kwin_last_focused.borrow().clone(),
            DesktopBackend::Hyprland => {
                let out = Command::new("hyprctl")
                    .args(["-j", "activewindow"])
                    .output()
                    .ok()?;
                if !out.status.success() {
                    return None;
                }
                let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
                let cls = v
                    .get("class")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string();
                let title = v
                    .get("title")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string();
                Some(FocusedWindow {
                    app_id: cls.clone(),
                    wm_class: cls,
                    title,
                })
            }
            DesktopBackend::X11 => {
                let root = Command::new("xprop")
                    .args(["-root", "_NET_ACTIVE_WINDOW"])
                    .output()
                    .ok()?;
                let wid = parse_x11_active_window_id(&String::from_utf8_lossy(&root.stdout))?;
                if wid.is_empty() {
                    return Some(FocusedWindow::default());
                }
                let info = Command::new("xprop")
                    .args(["-id", &wid, "WM_CLASS", "_NET_WM_NAME", "WM_NAME"])
                    .output()
                    .ok()?;
                Some(parse_x11_xprop_window_info(&String::from_utf8_lossy(
                    &info.stdout,
                )))
            }
            _ => None,
        }
    }

    /// Lists currently open normal desktop windows to populate "Pick Open Window" in Preferences.
    pub fn list_open_windows(&self) -> Vec<FocusedWindow> {
        let mut raw = match &self.backend {
            DesktopBackend::GnomeWayland => self.list_gnome_open_windows(),
            DesktopBackend::KdeWayland => self.kwin_open_windows.borrow().clone(),
            DesktopBackend::Hyprland => self.list_hyprland_open_windows(),
            DesktopBackend::Sway | DesktopBackend::I3 => self.list_sway_i3_open_windows(),
            DesktopBackend::X11 => self.list_x11_open_windows(),
            _ => Vec::new(),
        };

        // Filter out Ballista itself and deduplicate by normalized link ID
        let mut seen = HashSet::new();
        raw.retain(|w| {
            if w.is_empty() || crate::models::is_self_ballista_window(&w.wm_class, &w.app_id) {
                return false;
            }
            let key = crate::models::normalize_app_token(&w.preferred_link_id());
            !key.is_empty() && seen.insert(key)
        });
        raw.sort_by(|a, b| {
            a.display_name()
                .to_lowercase()
                .cmp(&b.display_name().to_lowercase())
        });
        raw
    }

    // ---- GNOME Quick Settings D-Bus Sync ----

    /// Returns `(visible, checked)` from the GNOME Shell extension.
    pub fn get_gnome_quick_toggle_state(&self) -> Option<(bool, bool)> {
        if self.backend != DesktopBackend::GnomeWayland {
            return None;
        }
        let bus = self.session_bus.as_ref()?;
        let reply = bus
            .call_sync(
                Some(GNOME_SHELL_BUS),
                BALLISTA_FOCUS_PATH,
                BALLISTA_FOCUS_IFACE,
                "GetQuickToggleState",
                None,
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                400,
                gio::Cancellable::NONE,
            )
            .ok()?;
        reply.try_get::<(bool, bool)>().ok()
    }

    pub fn set_gnome_quick_toggle_state(&self, active: bool, subtitle: &str) {
        if self.backend != DesktopBackend::GnomeWayland {
            return;
        }
        if let Some(ref bus) = self.session_bus {
            let _ = bus.call_sync(
                Some(GNOME_SHELL_BUS),
                BALLISTA_FOCUS_PATH,
                BALLISTA_FOCUS_IFACE,
                "SetQuickToggleState",
                Some(&(active, subtitle).to_variant()),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                400,
                gio::Cancellable::NONE,
            );
        }
    }

    pub fn set_gnome_show_quick_toggle(&self, visible: bool) {
        if self.backend != DesktopBackend::GnomeWayland {
            return;
        }
        if let Some(ref bus) = self.session_bus {
            let _ = bus.call_sync(
                Some(GNOME_SHELL_BUS),
                BALLISTA_FOCUS_PATH,
                BALLISTA_FOCUS_IFACE,
                "SetShowQuickToggle",
                Some(&(visible,).to_variant()),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                400,
                gio::Cancellable::NONE,
            );
        }
    }

    // ---- Internal GNOME Signal Wiring ----

    fn subscribe_gnome_signals(self: &Rc<Self>) {
        let Some(ref bus) = self.session_bus else {
            return;
        };
        let mut subs = self.subscriptions.borrow_mut();

        // 1. FocusChanged from our GNOME Shell extension
        {
            let cb = self.callback.clone();
            let mon = Rc::downgrade(self);
            subs.push(bus.subscribe_to_signal(
                Some(GNOME_SHELL_BUS),
                Some(BALLISTA_FOCUS_IFACE),
                Some("FocusChanged"),
                Some(BALLISTA_FOCUS_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |sig| {
                    if let Some(m) = mon.upgrade() {
                        if !m.monitoring_active.get() {
                            return;
                        }
                    }
                    if let Ok((wm_class, title, app_id)) =
                        sig.parameters.try_get::<(String, String, String)>()
                    {
                        cb(FocusEvent::WindowFocused(FocusedWindow {
                            wm_class,
                            title,
                            app_id,
                        }));
                    }
                },
            ));
        }

        // 2. QuickToggleToggled from GNOME Quick Settings "Ballista" pill
        {
            let cb = self.callback.clone();
            subs.push(bus.subscribe_to_signal(
                Some(GNOME_SHELL_BUS),
                Some(BALLISTA_FOCUS_IFACE),
                Some("QuickToggleToggled"),
                Some(BALLISTA_FOCUS_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |sig| {
                    if let Ok((enabled,)) = sig.parameters.try_get::<(bool,)>() {
                        cb(FocusEvent::QuickToggleToggled(enabled));
                    }
                },
            ));
        }

        // 3. ShowQuickToggleChanged from GNOME Extensions prefs.js
        {
            let cb = self.callback.clone();
            subs.push(bus.subscribe_to_signal(
                Some(GNOME_SHELL_BUS),
                Some(BALLISTA_FOCUS_IFACE),
                Some("ShowQuickToggleChanged"),
                Some(BALLISTA_FOCUS_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |sig| {
                    if let Ok((visible,)) = sig.parameters.try_get::<(bool,)>() {
                        cb(FocusEvent::ShowQuickToggleChanged(visible));
                    }
                },
            ));
        }

        // 4. ExtensionStateChanged & UserExtensionsEnabled property updates (live Preferences updates)
        {
            let mon = Rc::downgrade(self);
            subs.push(bus.subscribe_to_signal(
                Some(GNOME_EXT_BUS),
                Some(GNOME_EXT_IFACE),
                Some("ExtensionStateChanged"),
                Some(GNOME_EXT_PATH),
                Some(GNOME_EXT_UUID),
                gio::DBusSignalFlags::NONE,
                move |_| {
                    if let Some(m) = mon.upgrade() {
                        m.refresh_status();
                    }
                },
            ));
        }
        {
            let mon = Rc::downgrade(self);
            subs.push(bus.subscribe_to_signal(
                Some(GNOME_EXT_BUS),
                Some(DBUS_PROPS_IFACE),
                Some("PropertiesChanged"),
                Some(GNOME_EXT_PATH),
                Some(GNOME_EXT_IFACE),
                gio::DBusSignalFlags::NONE,
                move |_| {
                    if let Some(m) = mon.upgrade() {
                        m.refresh_status();
                    }
                },
            ));
        }
    }

    fn list_gnome_open_windows(&self) -> Vec<FocusedWindow> {
        let Some(ref bus) = self.session_bus else {
            return Vec::new();
        };
        let Ok(reply) = bus.call_sync(
            Some(GNOME_SHELL_BUS),
            BALLISTA_FOCUS_PATH,
            BALLISTA_FOCUS_IFACE,
            "ListOpenWindows",
            None,
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            600,
            gio::Cancellable::NONE,
        ) else {
            return Vec::new();
        };
        let Ok((rows,)) = reply.try_get::<(Vec<(String, String, String)>,)>() else {
            return Vec::new();
        };
        rows.into_iter()
            .map(|(wm_class, title, app_id)| FocusedWindow {
                wm_class,
                title,
                app_id,
            })
            .collect()
    }

    // ---- KDE Plasma Wayland On-Demand KWin Scripting Bridge ----

    fn start_kde_kwin_bridge(&self) {
        let Some(ref bus) = self.session_bus else {
            tracing::warn!("KDE KWin Smart Profiles bridge unavailable: no session D-Bus");
            return;
        };
        if self.kwin_script_loaded.get() {
            return;
        }

        const BRIDGE_XML: &str = r#"
<node>
  <interface name="io.github.oparada1988.Ballista.KWinBridge">
    <method name="NotifyFocus">
      <arg type="s" direction="in" name="wm_class"/>
      <arg type="s" direction="in" name="title"/>
      <arg type="s" direction="in" name="app_id"/>
    </method>
    <method name="NotifyWindows">
      <arg type="s" direction="in" name="windows_json"/>
    </method>
  </interface>
</node>"#;

        if self.kwin_reg_id.borrow().is_none() {
            match gio::DBusNodeInfo::for_xml(BRIDGE_XML) {
                Ok(node) => {
                    if let Some(iface) = node.lookup_interface(KWIN_BRIDGE_IFACE) {
                        let cb = self.callback.clone();
                        let last_foc = self.kwin_last_focused.clone();
                        let open_wins = self.kwin_open_windows.clone();
                        let logged_first = self.kwin_logged_first_event.clone();
                        match bus
                            .register_object(KWIN_BRIDGE_PATH, &iface)
                            .method_call(move |_conn, _sender, _path, _iface, method, params, inv| {
                                if method == "NotifyFocus" {
                                    if let Ok((wm_class, title, app_id)) =
                                        params.try_get::<(String, String, String)>()
                                    {
                                        let win = FocusedWindow {
                                            wm_class,
                                            title,
                                            app_id,
                                        };
                                        if !logged_first.replace(true) {
                                            tracing::info!(
                                                "Received first KDE KWin focus event (wm_class='{}', app_id='{}')",
                                                win.wm_class,
                                                win.app_id
                                            );
                                        }
                                        *last_foc.borrow_mut() = Some(win.clone());
                                        cb(FocusEvent::WindowFocused(win));
                                    }
                                } else if method == "NotifyWindows" {
                                    if let Ok((json,)) = params.try_get::<(String,)>() {
                                        *open_wins.borrow_mut() = parse_kwin_window_list_json(&json);
                                    }
                                }
                                inv.return_value(None);
                            })
                            .build()
                        {
                            Ok(reg) => {
                                *self.kwin_reg_id.borrow_mut() = Some(reg);
                            }
                            Err(e) => {
                                tracing::warn!("Failed to register KDE KWin bridge object: {e}");
                                return;
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!("Failed to parse KDE KWin bridge introspection XML: {e}");
                    return;
                }
            }
        }

        // Acquire the well-known D-Bus name synchronously BEFORE starting the KWin script so the
        // script's initial `callDBus` fires against an already-owned service name (no race).
        if !self.kwin_name_owned.get() {
            const DBUS_NAME_FLAGS: u32 = 0x1 | 0x2; // ALLOW_REPLACEMENT | REPLACE_EXISTING
            match bus.call_sync(
                Some(DBUS_BUS_NAME),
                DBUS_BUS_PATH,
                DBUS_BUS_IFACE,
                "RequestName",
                Some(&(KWIN_BRIDGE_NAME, DBUS_NAME_FLAGS).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                1000,
                gio::Cancellable::NONE,
            ) {
                Ok(_) => self.kwin_name_owned.set(true),
                Err(e) => {
                    tracing::warn!(
                        "Failed to acquire KDE KWin bridge D-Bus name '{}': {}",
                        KWIN_BRIDGE_NAME,
                        e
                    );
                    return;
                }
            }
        }

        let script_dir = glib::user_cache_dir().join("ballista");
        let _ = std::fs::create_dir_all(&script_dir);
        let script_path = script_dir.join("kwin_focus_bridge.js");
        let js = format!(
            r#"function extractWindow(w) {{
    if (!w) {{
        return {{ wm_class: "", title: "", app_id: "" }};
    }}
    var cls = String(w.resourceClass || w.resourceName || "");
    var title = String(w.caption || "");
    var desk = String(w.desktopFileName || cls || "");
    return {{ wm_class: cls, title: title, app_id: desk }};
}}
function notifyBallista(w) {{
    try {{
        var info = extractWindow(w);
        callDBus("{KWIN_BRIDGE_NAME}", "{KWIN_BRIDGE_PATH}", "{KWIN_BRIDGE_IFACE}", "NotifyFocus", info.wm_class, info.title, info.app_id);
    }} catch (e) {{}}
}}
function notifyWindowList() {{
    try {{
        var raw = (typeof workspace.windowList === "function")
            ? workspace.windowList()
            : ((typeof workspace.clientList === "function") ? workspace.clientList() : []);
        var out = [];
        for (var i = 0; i < raw.length; i++) {{
            var w = raw[i];
            if (!w) continue;
            if (w.skipTaskbar || w.desktopWindow || w.dock || w.specialWindow) continue;
            if (w.normalWindow === false) continue;
            var info = extractWindow(w);
            if (!info.wm_class && !info.app_id && !info.title) continue;
            out.push(info);
        }}
        callDBus("{KWIN_BRIDGE_NAME}", "{KWIN_BRIDGE_PATH}", "{KWIN_BRIDGE_IFACE}", "NotifyWindows", JSON.stringify(out));
    }} catch (e) {{}}
}}
if (workspace.windowActivated && workspace.windowActivated.connect) {{
    workspace.windowActivated.connect(function(w) {{
        notifyBallista(w);
        notifyWindowList();
    }});
    if (workspace.windowAdded && workspace.windowAdded.connect) {{
        workspace.windowAdded.connect(function() {{ notifyWindowList(); }});
    }}
    if (workspace.windowRemoved && workspace.windowRemoved.connect) {{
        workspace.windowRemoved.connect(function() {{ notifyWindowList(); }});
    }}
    notifyWindowList();
    if (workspace.activeWindow) notifyBallista(workspace.activeWindow);
}} else if (workspace.clientActivated && workspace.clientActivated.connect) {{
    workspace.clientActivated.connect(function(w) {{
        notifyBallista(w);
        notifyWindowList();
    }});
    if (workspace.clientAdded && workspace.clientAdded.connect) {{
        workspace.clientAdded.connect(function() {{ notifyWindowList(); }});
    }}
    if (workspace.clientRemoved && workspace.clientRemoved.connect) {{
        workspace.clientRemoved.connect(function() {{ notifyWindowList(); }});
    }}
    notifyWindowList();
    if (workspace.activeClient) notifyBallista(workspace.activeClient);
}}
"#
        );
        if let Err(e) = std::fs::write(&script_path, js) {
            tracing::warn!(
                "Failed to write KDE KWin focus bridge script '{}': {}",
                script_path.display(),
                e
            );
            return;
        }

        // Unload any stale copy first
        let _ = bus.call_sync(
            Some(KWIN_BUS),
            KWIN_SCRIPTING_PATH,
            KWIN_SCRIPTING_IFACE,
            "unloadScript",
            Some(&(KWIN_SCRIPT_PLUGIN_NAME,).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            400,
            gio::Cancellable::NONE,
        );

        let path_str = script_path.to_string_lossy().into_owned();
        let load_reply = bus.call_sync(
            Some(KWIN_BUS),
            KWIN_SCRIPTING_PATH,
            KWIN_SCRIPTING_IFACE,
            "loadScript",
            Some(&(&path_str, KWIN_SCRIPT_PLUGIN_NAME).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            600,
            gio::Cancellable::NONE,
        );

        let script_id = match load_reply {
            Ok(reply) => reply.try_get::<(i32,)>().map(|(id,)| id).unwrap_or(-1),
            Err(e) => {
                tracing::warn!("KDE KWin Scripting.loadScript D-Bus call failed: {e}");
                return;
            }
        };

        if script_id < 0 {
            tracing::warn!(
                "KDE KWin Scripting.loadScript returned invalid script id {} for '{}'",
                script_id,
                path_str
            );
            return;
        }

        // KDE Plasma 6 exposes loaded scripts at `/Scripting/Script<id>` (Plasma 5 at `/<id>`)
        // and requires calling `org.kde.kwin.Script.run` on that object to start execution.
        let mut started_via: Option<String> = None;
        for obj_path in kwin_script_object_paths(script_id) {
            if bus
                .call_sync(
                    Some(KWIN_BUS),
                    &obj_path,
                    KWIN_SCRIPT_IFACE,
                    "run",
                    None,
                    None,
                    gio::DBusCallFlags::NO_AUTO_START,
                    600,
                    gio::Cancellable::NONE,
                )
                .is_ok()
            {
                started_via = Some(obj_path);
                break;
            }
        }

        if started_via.is_none() {
            // Final fallback for older KWin builds that only start via Scripting.start()
            if bus
                .call_sync(
                    Some(KWIN_BUS),
                    KWIN_SCRIPTING_PATH,
                    KWIN_SCRIPTING_IFACE,
                    "start",
                    None,
                    None,
                    gio::DBusCallFlags::NO_AUTO_START,
                    600,
                    gio::Cancellable::NONE,
                )
                .is_ok()
            {
                started_via = Some(format!("{KWIN_SCRIPTING_PATH}.start"));
            }
        }

        if let Some(via) = started_via {
            self.kwin_script_id.set(Some(script_id));
            self.kwin_script_loaded.set(true);
            tracing::info!(
                "Loaded and started KDE KWin Smart Profiles focus bridge (script_id={}, via={})",
                script_id,
                via
            );
        } else {
            tracing::warn!(
                "Loaded KDE KWin script_id={} but failed to start it via Script.run or Scripting.start",
                script_id
            );
        }
    }

    fn stop_kde_kwin_bridge(&self) {
        if let Some(script_id) = self.kwin_script_id.take() {
            if let Some(ref bus) = self.session_bus {
                for obj_path in kwin_script_object_paths(script_id) {
                    if bus
                        .call_sync(
                            Some(KWIN_BUS),
                            &obj_path,
                            KWIN_SCRIPT_IFACE,
                            "stop",
                            None,
                            None,
                            gio::DBusCallFlags::NO_AUTO_START,
                            400,
                            gio::Cancellable::NONE,
                        )
                        .is_ok()
                    {
                        break;
                    }
                }
            }
        }
        if self.kwin_script_loaded.replace(false) {
            if let Some(ref bus) = self.session_bus {
                let _ = bus.call_sync(
                    Some(KWIN_BUS),
                    KWIN_SCRIPTING_PATH,
                    KWIN_SCRIPTING_IFACE,
                    "unloadScript",
                    Some(&(KWIN_SCRIPT_PLUGIN_NAME,).to_variant()),
                    None,
                    gio::DBusCallFlags::NO_AUTO_START,
                    400,
                    gio::Cancellable::NONE,
                );
            }
        }
        *self.kwin_last_focused.borrow_mut() = None;
        self.kwin_open_windows.borrow_mut().clear();
        self.kwin_logged_first_event.set(false);
        if let Some(reg) = self.kwin_reg_id.borrow_mut().take() {
            if let Some(ref bus) = self.session_bus {
                let _ = bus.unregister_object(reg);
            }
        }
        if self.kwin_name_owned.replace(false) {
            if let Some(ref bus) = self.session_bus {
                let _ = bus.call_sync(
                    Some(DBUS_BUS_NAME),
                    DBUS_BUS_PATH,
                    DBUS_BUS_IFACE,
                    "ReleaseName",
                    Some(&(KWIN_BRIDGE_NAME,).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    400,
                    gio::Cancellable::NONE,
                );
            }
        }
    }

    // ---- Hyprland / Sway / i3 / X11 Worker Threads ----

    fn stop_worker(&self) {
        if let Some(handle) = self.worker.borrow_mut().take() {
            handle.terminate();
        }
    }

    fn attach_channel_receiver(&self, rx: async_channel::Receiver<FocusEvent>) {
        let cb = self.callback.clone();
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx.recv().await {
                cb(ev);
            }
        });
    }

    fn start_hyprland_worker(&self) {
        self.stop_worker();
        let Ok(sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") else {
            return;
        };
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
        let sock_path = PathBuf::from(&runtime)
            .join("hypr")
            .join(&sig)
            .join(".socket2.sock");
        let (tx, rx) = async_channel::bounded::<FocusEvent>(64);
        self.attach_channel_receiver(rx);

        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let child = Arc::new(Mutex::new(None));
        *self.worker.borrow_mut() = Some(WorkerHandle { stop, child });

        std::thread::spawn(move || {
            while !stop_t.load(Ordering::SeqCst) {
                match UnixStream::connect(&sock_path) {
                    Ok(stream) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let mut reader = BufReader::new(stream);
                        let mut line = String::new();
                        while !stop_t.load(Ordering::SeqCst) {
                            line.clear();
                            match reader.read_line(&mut line) {
                                Ok(0) => break,
                                Ok(_) => {
                                    if let Some(win) = parse_hyprland_event_line(line.trim_end()) {
                                        if tx.send_blocking(FocusEvent::WindowFocused(win)).is_err()
                                        {
                                            return;
                                        }
                                    }
                                }
                                Err(e)
                                    if matches!(
                                        e.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) =>
                                {
                                    continue;
                                }
                                Err(_) => break,
                            }
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_secs(2)),
                }
            }
        });
    }

    fn list_hyprland_open_windows(&self) -> Vec<FocusedWindow> {
        let Ok(out) = Command::new("hyprctl").args(["-j", "clients"]).output() else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        let Ok(arr) = serde_json::from_slice::<Vec<serde_json::Value>>(&out.stdout) else {
            return Vec::new();
        };
        arr.into_iter()
            .filter_map(|c| {
                let cls = c.get("class")?.as_str()?.trim().to_string();
                let title = c
                    .get("title")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string();
                Some(FocusedWindow {
                    app_id: cls.clone(),
                    wm_class: cls,
                    title,
                })
            })
            .collect()
    }

    fn sway_or_i3_sock_path(&self) -> Option<PathBuf> {
        let key = if self.backend == DesktopBackend::Sway {
            "SWAYSOCK"
        } else {
            "I3SOCK"
        };
        std::env::var(key)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
    }

    fn start_sway_i3_worker(&self) {
        self.stop_worker();
        let Some(sock_path) = self.sway_or_i3_sock_path() else {
            return;
        };
        let (tx, rx) = async_channel::bounded::<FocusEvent>(64);
        self.attach_channel_receiver(rx);

        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let child = Arc::new(Mutex::new(None));
        *self.worker.borrow_mut() = Some(WorkerHandle { stop, child });

        std::thread::spawn(move || {
            while !stop_t.load(Ordering::SeqCst) {
                match UnixStream::connect(&sock_path) {
                    Ok(mut stream) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        if write_i3_ipc_message(&mut stream, I3_IPC_SUBSCRIBE, br#"["window"]"#)
                            .is_err()
                        {
                            std::thread::sleep(Duration::from_secs(2));
                            continue;
                        }
                        let _ = read_i3_ipc_message(&mut stream); // subscribe ack
                        while !stop_t.load(Ordering::SeqCst) {
                            match read_i3_ipc_message(&mut stream) {
                                Ok((_, payload)) => {
                                    if let Some(win) = parse_sway_window_event(&payload) {
                                        if tx.send_blocking(FocusEvent::WindowFocused(win)).is_err()
                                        {
                                            return;
                                        }
                                    }
                                }
                                Err(e)
                                    if matches!(
                                        e.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) =>
                                {
                                    continue;
                                }
                                Err(_) => break,
                            }
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_secs(2)),
                }
            }
        });
    }

    fn list_sway_i3_open_windows(&self) -> Vec<FocusedWindow> {
        let Some(sock_path) = self.sway_or_i3_sock_path() else {
            return Vec::new();
        };
        let Ok(mut stream) = UnixStream::connect(&sock_path) else {
            return Vec::new();
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
        if write_i3_ipc_message(&mut stream, I3_IPC_GET_TREE, b"").is_err() {
            return Vec::new();
        }
        let Ok((_, payload)) = read_i3_ipc_message(&mut stream) else {
            return Vec::new();
        };
        let Ok(tree) = serde_json::from_str::<serde_json::Value>(&payload) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        collect_sway_tree_windows(&tree, &mut out);
        out
    }

    fn start_x11_worker(&self) {
        self.stop_worker();
        let (tx, rx) = async_channel::bounded::<FocusEvent>(64);
        self.attach_channel_receiver(rx);

        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let child_arc: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let child_t = child_arc.clone();
        *self.worker.borrow_mut() = Some(WorkerHandle {
            stop,
            child: child_arc,
        });

        std::thread::spawn(move || {
            let Ok(mut child) = Command::new("xprop")
                .args(["-spy", "-root", "_NET_ACTIVE_WINDOW"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            else {
                return;
            };
            let Some(stdout) = child.stdout.take() else {
                let _ = child.kill();
                return;
            };
            if let Ok(mut g) = child_t.lock() {
                *g = Some(child);
            }
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if stop_t.load(Ordering::SeqCst) {
                    break;
                }
                if let Some(wid) = parse_x11_active_window_id(&line) {
                    let win = if wid.is_empty() {
                        FocusedWindow::default()
                    } else if let Ok(out) = Command::new("xprop")
                        .args(["-id", &wid, "WM_CLASS", "_NET_WM_NAME", "WM_NAME"])
                        .output()
                    {
                        parse_x11_xprop_window_info(&String::from_utf8_lossy(&out.stdout))
                    } else {
                        continue;
                    };
                    if tx.send_blocking(FocusEvent::WindowFocused(win)).is_err() {
                        break;
                    }
                }
            }
            if let Ok(mut g) = child_t.lock() {
                if let Some(mut c) = g.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
        });
    }

    fn list_x11_open_windows(&self) -> Vec<FocusedWindow> {
        let Ok(out) = Command::new("xprop")
            .args(["-root", "_NET_CLIENT_LIST"])
            .output()
        else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&out.stdout);
        let Some(after) = text.split('#').nth(1) else {
            return Vec::new();
        };
        let mut wins = Vec::new();
        for tok in after.split(',') {
            let wid = tok.trim();
            if !wid.starts_with("0x") {
                continue;
            }
            if let Ok(info) = Command::new("xprop")
                .args(["-id", wid, "WM_CLASS", "_NET_WM_NAME", "WM_NAME"])
                .output()
            {
                let fw = parse_x11_xprop_window_info(&String::from_utf8_lossy(&info.stdout));
                if !fw.is_empty() {
                    wins.push(fw);
                }
            }
        }
        wins
    }
}

impl Drop for FocusMonitor {
    fn drop(&mut self) {
        self.stop_worker();
        self.stop_kde_kwin_bridge();
        if self.backend == DesktopBackend::GnomeWayland {
            self.set_gnome_quick_toggle_state(false, "Offline");
        }
        self.subscriptions.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_backend_detection_covers_gnome_kde_hyprland_sway_i3_x11_and_unknown() {
        assert_eq!(
            DesktopBackend::detect_from_env("wayland", "GNOME", None, None, None, Some(":0")),
            DesktopBackend::GnomeWayland
        );
        assert_eq!(
            DesktopBackend::detect_from_env("wayland", "ubuntu:GNOME", None, None, None, None),
            DesktopBackend::GnomeWayland
        );
        assert_eq!(
            DesktopBackend::detect_from_env("wayland", "KDE", None, None, None, Some(":0")),
            DesktopBackend::KdeWayland
        );
        assert_eq!(
            DesktopBackend::detect_from_env("wayland", "Hyprland", Some("abc123"), None, None, None),
            DesktopBackend::Hyprland
        );
        assert_eq!(
            DesktopBackend::detect_from_env("wayland", "sway", None, Some("/run/user/1000/sway.sock"), None, None),
            DesktopBackend::Sway
        );
        assert_eq!(
            DesktopBackend::detect_from_env("x11", "i3", None, None, Some("/run/user/1000/i3.sock"), Some(":0")),
            DesktopBackend::I3
        );
        assert_eq!(
            DesktopBackend::detect_from_env("x11", "GNOME", None, None, None, Some(":0")),
            DesktopBackend::X11
        );
        assert_eq!(
            DesktopBackend::detect_from_env("x11", "XFCE", None, None, None, Some(":0")),
            DesktopBackend::X11
        );
        assert!(matches!(
            DesktopBackend::detect_from_env("wayland", "COSMIC", None, None, None, None),
            DesktopBackend::Unsupported(_)
        ));
    }

    #[test]
    fn gnome_extension_state_classifier_covers_all_lifecycle_transitions() {
        assert_eq!(
            classify_gnome_extension_state(true, false, false, None, None, &[]),
            FocusMonitorStatus::GnomeNotInstalled
        );
        assert_eq!(
            classify_gnome_extension_state(true, false, true, None, None, &[]),
            FocusMonitorStatus::GnomeInstalledPendingLogout
        );
        assert_eq!(
            classify_gnome_extension_state(false, true, true, Some(6), Some(false), &[]),
            FocusMonitorStatus::GnomeUserExtensionsDisabled
        );
        assert_eq!(
            classify_gnome_extension_state(true, true, true, Some(6), Some(false), &[]),
            FocusMonitorStatus::GnomeInstalledDisabled
        );
        assert_eq!(
            classify_gnome_extension_state(true, true, true, Some(1), Some(true), &[]),
            FocusMonitorStatus::Active {
                backend_label: "GNOME Wayland".to_string(),
                detail: "Connected via Shell Extension".to_string(),
            }
        );
        assert!(matches!(
            classify_gnome_extension_state(true, true, true, Some(4), Some(false), &[]),
            FocusMonitorStatus::GnomeUpdateRequired(_)
        ));
        assert!(matches!(
            classify_gnome_extension_state(
                true,
                true,
                true,
                Some(3),
                Some(false),
                &["TypeError: foo".to_string()]
            ),
            FocusMonitorStatus::GnomeUpdateRequired(msg) if msg.contains("TypeError")
        ));
    }

    #[test]
    fn compositor_ipc_parsers_extract_window_class_app_id_and_title() {
        // Hyprland
        let h = parse_hyprland_event_line("activewindow>>com.obsproject.Studio,OBS 31.0 - Profile")
            .expect("hyprland activewindow");
        assert_eq!(h.wm_class, "com.obsproject.Studio");
        assert_eq!(h.title, "OBS 31.0 - Profile");
        assert!(parse_hyprland_event_line("workspace>>2").is_none());

        // Sway / i3
        let sway_json = r#"{"change":"focus","container":{"name":"main.rs - VS Code","app_id":"code","window_properties":{"class":"Code"}}}"#;
        let sw = parse_sway_window_event(sway_json).expect("sway focus event");
        assert_eq!(sw.app_id, "code");
        assert_eq!(sw.wm_class, "Code");
        assert_eq!(sw.title, "main.rs - VS Code");
        assert!(parse_sway_window_event(r#"{"change":"title","container":{}}"#).is_none());

        // X11 xprop
        assert_eq!(
            parse_x11_active_window_id("_NET_ACTIVE_WINDOW(WINDOW): window id # 0x3a00004").as_deref(),
            Some("0x3a00004")
        );
        assert_eq!(
            parse_x11_active_window_id("_NET_ACTIVE_WINDOW(WINDOW): window id # 0x0").as_deref(),
            Some("")
        );
        let x11 = parse_x11_xprop_window_info(
            "WM_CLASS(STRING) = \"obs\", \"obs\"\n_NET_WM_NAME(UTF8_STRING) = \"OBS 31.0\"\n",
        );
        assert_eq!(x11.wm_class, "obs");
        assert_eq!(x11.title, "OBS 31.0");

        // KDE KWin Plasma 6 & Plasma 5 script object paths + NotifyWindows JSON
        assert_eq!(
            kwin_script_object_paths(7),
            ["/Scripting/Script7".to_string(), "/7".to_string()]
        );
        let kwin_wins = parse_kwin_window_list_json(
            r#"[{"wm_class":"org.kde.dolphin","title":"Home — Dolphin","app_id":"/usr/share/applications/org.kde.dolphin.desktop"},{"wm_class":"","title":"","app_id":""}]"#,
        );
        assert_eq!(kwin_wins.len(), 1);
        assert_eq!(kwin_wins[0].preferred_link_id(), "org.kde.dolphin");
    }
}
