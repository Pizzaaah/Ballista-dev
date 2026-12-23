#![allow(deprecated)]

use crate::core::asset_packs::{AssetPackKind, AssetPackManager, IconPackScope};
use crate::core::PluginManager;
use adw::prelude::*;
use adw::{ActionRow, Carousel, CarouselIndicatorDots, Clamp, HeaderBar, ToolbarView, Window};
use gtk::{
    Box, Button, FileDialog, GestureClick, Grid, Image, Label, Orientation, Picture,
    ScrolledWindow, SearchEntry, Stack, StackTransitionType,
};
use std::cell::{Cell, RefCell};
#[allow(unused_imports)]
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginRuntime {
    Ballista,
    StreamController,
    IconPack,
    WallpaperPack,
}

impl PluginRuntime {
    pub fn is_asset_pack(&self) -> bool {
        matches!(self, Self::IconPack | Self::WallpaperPack)
    }
}

fn download_and_install_catalog_item(
    runtime: &PluginRuntime,
    plugins_dir: &Path,
    id: &str,
    url: &str,
) -> Result<(), String> {
    match runtime {
        PluginRuntime::IconPack => {
            AssetPackManager::install_pack_from_url(AssetPackKind::IconPack, id, url).map(|_| ())
        }
        PluginRuntime::WallpaperPack => {
            AssetPackManager::install_pack_from_url(AssetPackKind::WallpaperPack, id, url)
                .map(|_| ())
        }
        PluginRuntime::Ballista | PluginRuntime::StreamController => {
            PluginManager::download_and_extract_plugin(plugins_dir, id, url)
        }
    }
}

#[derive(Clone, Debug)]
pub struct PluginActionPreview {
    pub name: String,
    pub description: String,
    pub surfaces: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub category: String,
    pub author: String,
    pub license: String,
    pub version: String,
    pub runtime: PluginRuntime,
    pub icon: String,
    pub thumbnail: Option<String>,
    pub is_file_icon: bool,
    pub fallback_grad: String,
    pub short_description: String,
    pub description: String,
    pub tags: Vec<String>,
    pub github_url: Option<String>,
    pub download_url: Option<String>,
    pub screenshots: Vec<String>,
    pub surfaces: Vec<String>,
    pub compatible_devices: Vec<String>,
    pub actions: Vec<PluginActionPreview>,
    pub rating: Option<f64>,
    pub rating_count: u32,
    pub icon_scope: Option<String>,
    pub target_plugin: Option<String>,
    pub target_plugin_name: Option<String>,
    pub animated: bool,
    pub wallpaper_targets: Vec<String>,
}

struct MarketplaceCatalog {
    plugins: Vec<PluginInfo>,
    spotlight_ids: Vec<String>,
}

fn resolve_spotlight_plugins<'a>(
    plugins: &'a [PluginInfo],
    spotlight_ids: &[String],
) -> Vec<&'a PluginInfo> {
    let mut resolved: Vec<&'a PluginInfo> = Vec::new();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();

    for sid in spotlight_ids {
        if let Some(plugin) = plugins.iter().find(|p| p.id == *sid) {
            if seen.insert(plugin.id.as_str()) {
                resolved.push(plugin);
            }
        }
    }

    if !resolved.is_empty() {
        resolved
    } else {
        plugins.iter().take(6).collect()
    }
}

/// Groups spotlight plugins into 3-card slides. When more than 3 plugins exist and the
/// final slide would be partial (e.g., 4 plugins -> 1 leftover), uses a sliding window
/// of the last 3 plugins so every slide displays 3 full, aspect-locked banners.
fn build_spotlight_slides<'a>(plugins: &[&'a PluginInfo]) -> Vec<Vec<&'a PluginInfo>> {
    if plugins.is_empty() {
        return Vec::new();
    }
    if plugins.len() <= 3 {
        return vec![plugins.to_vec()];
    }

    let mut slides: Vec<Vec<&'a PluginInfo>> = Vec::new();
    let mut start = 0;
    while start < plugins.len() {
        let remaining = plugins.len() - start;
        if remaining < 3 {
            slides.push(plugins[plugins.len() - 3..].to_vec());
            break;
        }
        slides.push(plugins[start..start + 3].to_vec());
        start += 3;
    }
    slides
}

fn is_newer_version(candidate: &str, installed: &str) -> bool {
    let parse = |s: &str| -> Vec<u32> {
        s.trim()
            .trim_start_matches('v')
            .split(|c: char| c == '.' || c == '-')
            .filter_map(|part| part.parse::<u32>().ok())
            .collect()
    };
    let a = parse(candidate);
    let b = parse(installed);
    if a.is_empty() || b.is_empty() {
        return candidate.trim_start_matches('v') > installed.trim_start_matches('v');
    }
    let len = a.len().max(b.len());
    for i in 0..len {
        let av = *a.get(i).unwrap_or(&0);
        let bv = *b.get(i).unwrap_or(&0);
        if av != bv {
            return av > bv;
        }
    }
    false
}

fn format_version_tag(ver: &str) -> String {
    let trimmed = ver.trim();
    if trimmed.is_empty() {
        "v0.1.1".to_string()
    } else if trimmed.starts_with('v') {
        trimmed.to_string()
    } else {
        format!("v{trimmed}")
    }
}

fn format_device_summary(devices: &[String]) -> String {
    if devices.is_empty() {
        return String::new();
    }
    let short_names: Vec<&str> = devices
        .iter()
        .map(|d| match d.as_str() {
            "StreamDeckPlus" => "+",
            "StreamDeckPlusXL" => "+ XL",
            "StreamDeckXL" => "XL",
            "StreamDeckMK2" => "MK.2",
            "StreamDeckMini" => "Mini",
            "StreamDeckNeo" => "Neo",
            "StreamDeckOriginal" => "Original",
            "StreamDeckPedal" => "Pedal",
            "StreamDeckStudio" => "Studio",
            other => other,
        })
        .collect();
    format!("• Stream Deck {}", short_names.join(", "))
}

const MARKET_CATALOG_URL: &str =
    "https://raw.githubusercontent.com/oparada1988/Ballista-Market/main/catalog.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginUpdateSummary {
    pub id: String,
    pub name: String,
    pub installed_version: String,
    pub latest_version: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingCatalogUpdate {
    id: String,
    name: String,
    installed_version: String,
    latest_version: String,
    runtime: PluginRuntime,
    download_url: String,
}

enum BatchUpdateEvent {
    Starting {
        index: usize,
        total: usize,
        name: String,
        installed_version: String,
        latest_version: String,
    },
    ItemFinished {
        index: usize,
        total: usize,
        id: String,
        name: String,
        result: Result<(), String>,
    },
    AllDone {
        succeeded: usize,
        failures: Vec<(String, String)>,
    },
}

fn collect_pending_catalog_updates(
    catalog: &[PluginInfo],
    installed_version: impl Fn(&str) -> Option<String>,
) -> Vec<PendingCatalogUpdate> {
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut updates = Vec::new();
    for item in catalog {
        if item.id.trim().is_empty() {
            continue;
        }
        let Some(url) = item
            .download_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
        else {
            continue;
        };
        let Some(inst_ver) = installed_version(&item.id) else {
            continue;
        };
        if is_newer_version(&item.version, &inst_ver) && seen.insert(item.id.as_str()) {
            updates.push(PendingCatalogUpdate {
                id: item.id.clone(),
                name: item.name.clone(),
                installed_version: inst_ver,
                latest_version: item.version.clone(),
                runtime: item.runtime.clone(),
                download_url: url.to_string(),
            });
        }
    }
    updates.sort_by(|a, b| {
        is_protected_core_pack(&b.id)
            .cmp(&is_protected_core_pack(&a.id))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
    updates
}

fn should_show_update_all(pending_count: usize) -> bool {
    pending_count >= 2
}

fn format_update_all_label(pending_count: usize) -> String {
    format!("Update All ({pending_count})")
}

fn format_header_updates_label(pending_count: usize) -> String {
    match pending_count {
        0 => "My Plugins".to_string(),
        1 => "Updates Available".to_string(),
        n => format!("Updates Available ({n})"),
    }
}

fn format_batch_update_error_summary(succeeded: usize, failures: &[(String, String)]) -> String {
    let fail_count = failures.len();
    let fail_noun = if fail_count == 1 { "update" } else { "updates" };
    let header = if succeeded > 0 {
        let ok_noun = if succeeded == 1 { "plugin" } else { "plugins" };
        format!("Updated {succeeded} {ok_noun}, but {fail_count} {fail_noun} failed:")
    } else {
        let noun = if fail_count == 1 { "plugin" } else { "plugins" };
        format!("Failed to update {fail_count} {noun}:")
    };
    let mut lines = Vec::with_capacity(failures.len() + 2);
    lines.push(header);
    lines.push(String::new());
    for (name, err) in failures {
        lines.push(format!("• {name}: {err}"));
    }
    lines.join("\n")
}

pub fn format_store_updates_tooltip(updates: &[PluginUpdateSummary]) -> String {
    if updates.is_empty() {
        return "Plugin Store / Marketplace".to_string();
    }
    let header_line = if updates.len() == 1 {
        "Plugin Store — 1 plugin update available".to_string()
    } else {
        format!(
            "Plugin Store — {} plugin updates available",
            updates.len()
        )
    };
    let mut lines = Vec::with_capacity(updates.len() + 1);
    lines.push(header_line);
    for u in updates {
        lines.push(format!(
            "• {} ({} → {})",
            u.name,
            format_version_tag(&u.installed_version),
            format_version_tag(&u.latest_version),
        ));
    }
    lines.join("\n")
}

pub fn find_plugin_updates_from_catalog_json(
    catalog_json: &str,
    installed: &[(String, String, String)],
) -> Vec<PluginUpdateSummary> {
    if installed.is_empty() {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(catalog_json) else {
        return Vec::new();
    };
    let Some(arr) = val.get("plugins").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    let installed_map: std::collections::HashMap<&str, (&str, &str)> = installed
        .iter()
        .map(|(id, name, ver)| (id.as_str(), (name.as_str(), ver.as_str())))
        .collect();

    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut updates = Vec::new();
    for p in arr {
        let Some(id) = p.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(&(inst_name, inst_ver)) = installed_map.get(id) else {
            continue;
        };
        let Some(latest_ver) = p.get("version").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
            continue;
        };
        if is_newer_version(latest_ver, inst_ver) && seen.insert(id.to_string()) {
            let display_name = p
                .get("name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(inst_name)
                .to_string();
            updates.push(PluginUpdateSummary {
                id: id.to_string(),
                name: display_name,
                installed_version: inst_ver.to_string(),
                latest_version: latest_ver.to_string(),
            });
        }
    }

    updates.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    updates
}

fn market_catalog_cache_path() -> PathBuf {
    glib::user_cache_dir()
        .join("ballista")
        .join("market_catalog.json")
}

fn market_catalog_etag_path() -> PathBuf {
    glib::user_cache_dir()
        .join("ballista")
        .join("market_catalog.etag")
}

fn extract_etag_from_headers(headers: &str) -> Option<String> {
    for line in headers.lines() {
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("etag") {
                let clean = val.trim();
                if !clean.is_empty() {
                    return Some(clean.to_string());
                }
            }
        }
    }
    None
}

/// Fetches the latest Ballista Market catalog JSON atomically with a short timeout
/// and HTTP `ETag` (`If-None-Match` -> `304 Not Modified`), preserving any existing
/// cache file if offline, unchanged, or if the payload is invalid.
pub fn refresh_market_catalog_json(timeout_secs: u64) -> Option<String> {
    let cache_file = market_catalog_cache_path();
    let etag_file = market_catalog_etag_path();
    if let Some(cache_dir) = cache_file.parent() {
        let _ = std::fs::create_dir_all(cache_dir);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_cache = cache_dir.join(format!(
            "market_catalog.{}.{}.tmp",
            std::process::id(),
            nonce
        ));
        let tmp_headers = cache_dir.join(format!(
            "market_catalog.{}.{}.hdr",
            std::process::id(),
            nonce
        ));

        let mut cmd = std::process::Command::new("curl");
        cmd.arg("-sSL")
            .arg("-m")
            .arg(timeout_secs.max(1).to_string())
            .arg("-H")
            .arg("Cache-Control: no-cache")
            .arg("-D")
            .arg(&tmp_headers)
            .arg("-o")
            .arg(&tmp_cache)
            .arg("-w")
            .arg("%{http_code}");

        if cache_file.exists() {
            if let Ok(etag) = std::fs::read_to_string(&etag_file) {
                let clean_etag = etag.trim();
                if !clean_etag.is_empty() {
                    cmd.arg("-H").arg(format!("If-None-Match: {clean_etag}"));
                }
            }
        }
        cmd.arg(MARKET_CATALOG_URL);

        let http_code = cmd
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u16>().ok());

        match http_code {
            Some(304) => {
                // Unchanged on server — keep existing cached catalog.json without rewriting
                let _ = std::fs::remove_file(&tmp_cache);
                let _ = std::fs::remove_file(&tmp_headers);
            }
            Some(200) if tmp_cache.exists() => {
                let valid_json = std::fs::read_to_string(&tmp_cache)
                    .ok()
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                    .and_then(|v| v.get("plugins").and_then(|p| p.as_array()).map(|_| ()))
                    .is_some();
                if valid_json {
                    let _ = std::fs::rename(&tmp_cache, &cache_file);
                    if let Ok(hdr_text) = std::fs::read_to_string(&tmp_headers) {
                        if let Some(new_etag) = extract_etag_from_headers(&hdr_text) {
                            let _ = std::fs::write(&etag_file, new_etag);
                        }
                    }
                } else {
                    let _ = std::fs::remove_file(&tmp_cache);
                }
                let _ = std::fs::remove_file(&tmp_headers);
            }
            _ => {
                let _ = std::fs::remove_file(&tmp_cache);
                let _ = std::fs::remove_file(&tmp_headers);
            }
        }
    }
    std::fs::read_to_string(&cache_file).ok()
}

fn is_protected_core_pack(plugin_id: &str) -> bool {
    plugin_id == crate::native_sdk::BALLISTA_CORE_MARKET_ID
}

fn effective_installed_version(pm: &PluginManager, plugin_id: &str) -> Option<String> {
    if let Some(inst) = pm.plugins.get(plugin_id) {
        return Some(inst.version.clone());
    }
    if let Some(pack_ver) = AssetPackManager::installed_pack_version(plugin_id) {
        return Some(pack_ver);
    }
    if is_protected_core_pack(plugin_id) {
        return Some(crate::native_sdk::BALLISTA_CORE_BASELINE_VERSION.to_string());
    }
    None
}

fn snapshot_installed_plugins(pm: &PluginManager) -> Vec<(String, String, String)> {
    let mut list: Vec<(String, String, String)> = pm
        .plugins
        .values()
        .map(|p| (p.id.clone(), p.name.clone(), p.version.clone()))
        .collect();
    if !pm.plugins.contains_key(crate::native_sdk::BALLISTA_CORE_MARKET_ID) {
        list.push((
            crate::native_sdk::BALLISTA_CORE_MARKET_ID.to_string(),
            "Ballista Core".to_string(),
            crate::native_sdk::BALLISTA_CORE_BASELINE_VERSION.to_string(),
        ));
    }
    for pack in AssetPackManager::list_icon_packs() {
        list.push((pack.id, pack.name, pack.version));
    }
    for pack in AssetPackManager::list_wallpaper_packs() {
        list.push((pack.id, pack.name, pack.version));
    }
    list
}

/// Computes available plugin updates immediately from the locally cached catalog JSON (zero network I/O).
pub fn check_cached_plugin_updates(pm: &PluginManager) -> Vec<PluginUpdateSummary> {
    let Ok(data) = std::fs::read_to_string(market_catalog_cache_path()) else {
        return Vec::new();
    };
    let installed = snapshot_installed_plugins(pm);
    find_plugin_updates_from_catalog_json(&data, &installed)
}

/// Fetches the latest marketplace catalog on a background thread and compares against the
/// live `PluginManager` state on the GTK main loop without blocking UI responsiveness.
pub fn refresh_plugin_updates_async(
    pm: Rc<RefCell<PluginManager>>,
    on_updates: impl Fn(Vec<PluginUpdateSummary>) + 'static,
) {
    let (tx, rx) = async_channel::bounded::<Option<String>>(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(refresh_market_catalog_json(5));
    });
    glib::spawn_future_local(async move {
        match rx.recv().await {
            Ok(Some(data)) => {
                let installed = snapshot_installed_plugins(&pm.borrow());
                let updates = find_plugin_updates_from_catalog_json(&data, &installed);
                if !updates.is_empty() {
                    tracing::info!(
                        "Ballista Market check: {} plugin update(s) available ({})",
                        updates.len(),
                        updates
                            .iter()
                            .map(|u| format!("{} {}->{}", u.id, u.installed_version, u.latest_version))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                on_updates(updates);
            }
            _ => {
                on_updates(Vec::new());
            }
        }
    });
}

fn market_plugin_cache_dir(plugin_id: &str) -> PathBuf {
    let dir = glib::user_cache_dir()
        .join("ballista")
        .join("market_images")
        .join(plugin_id);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn download_file_atomic(url: &str, dest: &Path, timeout_secs: u64) -> bool {
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dest.with_extension(format!("tmp.{}.{}", std::process::id(), nonce));
    let ok = std::process::Command::new("curl")
        .arg("-fsSL")
        .arg("-m")
        .arg(timeout_secs.max(1).to_string())
        .arg("-o")
        .arg(&tmp)
        .arg(url)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok && std::fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false) {
        if std::fs::rename(&tmp, dest).is_ok() {
            return true;
        }
    }
    let _ = std::fs::remove_file(&tmp);
    false
}

fn parse_marketplace_catalog_json(
    data: &str,
    img_cache_dir: &Path,
    download_missing_images: bool,
) -> Option<MarketplaceCatalog> {
    let val = serde_json::from_str::<serde_json::Value>(data).ok()?;
    let arr = val.get("plugins").and_then(|v| v.as_array())?;
    let spotlight_ids: Vec<String> = val
        .get("spotlight")
        .and_then(|v| v.as_array())
        .map(|sarr| {
            sarr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .filter(|s| !s.trim().is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut list = Vec::new();
    for p in arr {
        let id = p.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let author = p.get("author").and_then(|v| v.as_str()).unwrap_or("Unknown").to_string();
        let license = p.get("license").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let version = p.get("version").and_then(|v| v.as_str()).unwrap_or("0.1.1").to_string();
        let runtime = match p
            .get("runtime")
            .or_else(|| p.get("plugin_type"))
            .and_then(|v| v.as_str())
            .unwrap_or("streamcontroller")
            .to_lowercase()
            .as_str()
        {
            "ballista" | "native" => PluginRuntime::Ballista,
            "icon_pack" => PluginRuntime::IconPack,
            "wallpaper_pack" => PluginRuntime::WallpaperPack,
            _ => PluginRuntime::StreamController,
        };
        let icon_scope = p
            .get("icon_scope")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_lowercase());
        let target_plugin = p
            .get("target_plugin")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string());
        let target_plugin_name = p
            .get("target_plugin_name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string());
        let animated = p
            .get("animated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let wallpaper_targets: Vec<String> = p
            .get("wallpaper_targets")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_lowercase()))
                    .collect()
            })
            .unwrap_or_default();
        let category = p.get("category").and_then(|v| v.as_str()).unwrap_or("Utility").to_string();
        let description = p.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let short_description = p
            .get("short_description")
            .or_else(|| p.get("short-description"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                description
                    .split('\n')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string()
            });
        let tags: Vec<String> = p
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let github_url = p
            .get("github_url")
            .or_else(|| p.get("repository_url"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string());
        let download_url = p.get("download_url").and_then(|v| v.as_str()).map(|s| s.to_string());
        let screenshots: Vec<String> = p
            .get("screenshots")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .filter(|s| !s.trim().is_empty())
                    .take(6)
                    .collect()
            })
            .unwrap_or_default();
        let surfaces: Vec<String> = p
            .get("surfaces")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_lowercase()))
                    .collect()
            })
            .unwrap_or_else(|| vec!["keys".to_string(), "dials".to_string()]);
        let compatible_devices: Vec<String> = p
            .get("compatible_devices")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let actions: Vec<PluginActionPreview> = p
            .get("actions")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| {
                        let a_name = a.get("name")?.as_str()?.to_string();
                        let a_desc = a
                            .get("description")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let a_surfs = a
                            .get("surfaces")
                            .and_then(|v| v.as_array())
                            .map(|sa| {
                                sa.iter()
                                    .filter_map(|x| x.as_str().map(|s| s.to_lowercase()))
                                    .collect()
                            })
                            .unwrap_or_else(|| vec!["keys".to_string()]);
                        Some(PluginActionPreview {
                            name: a_name,
                            description: a_desc,
                            surfaces: a_surfs,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let rating = p.get("rating").and_then(|v| v.as_f64());
        let rating_count = p.get("rating_count").and_then(|v| v.as_u64()).unwrap_or(0) as u32;

        let per_plugin_cache = market_plugin_cache_dir(&id);

        // Cache and resolve thumbnail using URL + version hashed filenames so updates auto-bust cache
        let thumb_url = p.get("thumbnail").and_then(|v| v.as_str());
        let thumbnail = if let Some(t_url) = thumb_url {
            if t_url.starts_with("http") {
                let legacy_thumb = img_cache_dir.join(format!("{id}_thumb.png"));
                resolve_cached_market_asset(
                    &per_plugin_cache,
                    &legacy_thumb,
                    "thumb",
                    t_url,
                    &version,
                    download_missing_images,
                )
                .map(|p| p.to_string_lossy().to_string())
            } else {
                Some(t_url.to_string())
            }
        } else {
            None
        };

        // Cache and resolve icon using URL + version hashed filenames so updated icons refresh automatically
        let icon_url = p.get("icon").and_then(|v| v.as_str()).unwrap_or("system-run-symbolic");
        let (icon, is_file_icon) = if icon_url.starts_with("http") {
            let legacy_icon = img_cache_dir.join(format!("{id}_icon.png"));
            if let Some(icon_file) = resolve_cached_market_asset(
                &per_plugin_cache,
                &legacy_icon,
                "icon",
                icon_url,
                &version,
                download_missing_images,
            ) {
                (icon_file.to_string_lossy().to_string(), true)
            } else {
                ("system-run-symbolic".to_string(), false)
            }
        } else if icon_url.ends_with(".png") || icon_url.ends_with(".svg") {
            (icon_url.to_string(), true)
        } else {
            (icon_url.to_string(), false)
        };

        let fallback_grad = match category.as_str() {
            "Streaming" => "thumb-grad-streaming".to_string(),
            "System" => "thumb-grad-system".to_string(),
            "Audio" => "thumb-grad-audio".to_string(),
            "Developer" => "thumb-grad-developer".to_string(),
            "Productivity" => "thumb-grad-productivity".to_string(),
            _ => "thumb-grad-utility".to_string(),
        };

        list.push(PluginInfo {
            id,
            name,
            category,
            author,
            license,
            version,
            runtime,
            icon,
            thumbnail,
            is_file_icon,
            fallback_grad,
            short_description,
            description,
            tags,
            github_url,
            download_url,
            screenshots,
            surfaces,
            compatible_devices,
            actions,
            rating,
            rating_count,
            icon_scope,
            target_plugin,
            target_plugin_name,
            animated,
            wallpaper_targets,
        });
    }
    Some(MarketplaceCatalog {
        plugins: list,
        spotlight_ids,
    })
}

/// Instant non-blocking catalog load from local cache (zero network I/O on GTK main thread).
fn load_cached_marketplace_catalog() -> MarketplaceCatalog {
    let cache_dir = glib::user_cache_dir().join("ballista");
    let img_cache_dir = cache_dir.join("market_images");
    if let Ok(data) = std::fs::read_to_string(market_catalog_cache_path()) {
        if let Some(cat) = parse_marketplace_catalog_json(&data, &img_cache_dir, false) {
            return cat;
        }
    }
    bundled_fallback_catalog(&img_cache_dir)
}

/// Background worker catalog refresh: fetches latest catalog JSON and caches missing icons/thumbnails.
fn fetch_fresh_marketplace_catalog() -> Option<MarketplaceCatalog> {
    let cache_dir = glib::user_cache_dir().join("ballista");
    let _ = std::fs::create_dir_all(&cache_dir);
    let img_cache_dir = cache_dir.join("market_images");
    let _ = std::fs::create_dir_all(&img_cache_dir);
    let data = refresh_market_catalog_json(4)?;
    parse_marketplace_catalog_json(&data, &img_cache_dir, true)
}

fn bundled_fallback_catalog(img_cache_dir: &Path) -> MarketplaceCatalog {
    // Bundled offline fallback (100% portable using XDG cache dirs and remote GitHub URLs)
    MarketplaceCatalog {
        plugins: vec![
        PluginInfo {
            id: "com_oparada_AppLauncher".into(),
            name: "App Launcher".into(),
            category: "Utility".into(),
            author: "oparada1988".into(),
            license: "GPL-3.0-or-later".into(),
            version: "0.1.1".into(),
            runtime: PluginRuntime::StreamController,
            icon: "action_launch.png".into(),
            thumbnail: {
                let p = img_cache_dir.join("com_oparada_AppLauncher_thumb.png");
                p.exists().then(|| p.to_string_lossy().to_string())
            },
            is_file_icon: true,
            fallback_grad: "thumb-grad-utility".into(),
            short_description: "Launch any installed Linux desktop app, Flatpak, or Snap with automatic icon setup.".into(),
            description: "Easily launch any installed host desktop application from your Stream Deck keys with automatic freedesktop icon and label setup.".into(),
            tags: vec!["Utility".into(), "System".into(), "Launcher".into()],
            github_url: Some("https://github.com/oparada1988/AppLauncher".into()),
            download_url: Some("https://github.com/oparada1988/AppLauncher/archive/refs/heads/main.zip".into()),
            screenshots: Vec::new(),
            surfaces: vec!["keys".into()],
            compatible_devices: vec!["StreamDeckPlus".into(), "StreamDeckXL".into(), "StreamDeckMK2".into(), "StreamDeckMini".into()],
            actions: vec![PluginActionPreview {
                name: "Launch App".into(),
                description: "Pick any system, Flatpak, or Snap app with automatic icon setup".into(),
                surfaces: vec!["keys".into()],
            }],
            rating: None,
            rating_count: 0,
            icon_scope: None,
            target_plugin: None,
            target_plugin_name: None,
            animated: false,
            wallpaper_targets: Vec::new(),
        },
        PluginInfo {
            id: "com_oparada_DiscordSC".into(),
            name: "DiscordSC".into(),
            category: "Streaming".into(),
            author: "oparada1988".into(),
            license: "GPL-3.0-or-later".into(),
            version: "1.2.4".into(),
            runtime: PluginRuntime::StreamController,
            icon: "user-available-symbolic".into(),
            thumbnail: {
                let p = img_cache_dir.join("com_oparada_DiscordSC_thumb.png");
                p.exists().then(|| p.to_string_lossy().to_string())
            },
            is_file_icon: false,
            fallback_grad: "thumb-grad-streaming".into(),
            short_description: "Full Discord voice, soundboard, channel, call mixer & notification control over local IPC.".into(),
            description: "Control your Discord client's mute, deafen, notifications, server status, call mixer, and input modes directly from your Stream Deck.".into(),
            tags: vec!["Streaming".into(), "Communication".into(), "Discord".into()],
            github_url: Some("https://github.com/oparada1988/DiscordSC".into()),
            download_url: Some("https://github.com/oparada1988/DiscordSC/archive/refs/heads/main.zip".into()),
            screenshots: Vec::new(),
            surfaces: vec!["keys".into(), "dials".into(), "touchscreen".into()],
            compatible_devices: vec!["StreamDeckPlus".into(), "StreamDeckXL".into(), "StreamDeckMK2".into(), "StreamDeckMini".into()],
            actions: vec![
                PluginActionPreview { name: "Mute Toggle".into(), description: "Toggle Discord microphone mute with live state".into(), surfaces: vec!["keys".into()] },
                PluginActionPreview { name: "Deafen Toggle".into(), description: "Instantly deafen and mute active Discord voice".into(), surfaces: vec!["keys".into()] },
                PluginActionPreview { name: "Call Mixer".into(), description: "Adjust per-participant volume & mute on dials and LCD".into(), surfaces: vec!["dials".into(), "touchscreen".into()] },
                PluginActionPreview { name: "Soundboard".into(), description: "Play server soundboard clips in active voice".into(), surfaces: vec!["keys".into()] },
            ],
            rating: None,
            rating_count: 0,
            icon_scope: None,
            target_plugin: None,
            target_plugin_name: None,
            animated: false,
            wallpaper_targets: Vec::new(),
        },
        PluginInfo {
            id: "com_oparada_GoveeStreamController".into(),
            name: "Govee Controller".into(),
            category: "Utility".into(),
            author: "oparada1988".into(),
            license: "GPL-3.0-or-later".into(),
            version: "1.0.1".into(),
            runtime: PluginRuntime::StreamController,
            icon: "lightbulb-symbolic".into(),
            thumbnail: {
                let p = img_cache_dir.join("com_oparada_GoveeStreamController_thumb.png");
                p.exists().then(|| p.to_string_lossy().to_string())
            },
            is_file_icon: false,
            fallback_grad: "thumb-grad-utility".into(),
            short_description: "Control Govee smart lights, LED strips, scenes, and home appliances.".into(),
            description: "Control Govee smart lights, LED strips, and home appliances directly from your Stream Deck.".into(),
            tags: vec!["Smart Home".into(), "Lighting".into(), "Utility".into()],
            github_url: Some("https://github.com/oparada1988/Govee-Streamcontroller".into()),
            download_url: Some("https://github.com/oparada1988/Govee-Streamcontroller/archive/refs/heads/main.zip".into()),
            screenshots: Vec::new(),
            surfaces: vec!["keys".into(), "dials".into()],
            compatible_devices: vec!["StreamDeckPlus".into(), "StreamDeckXL".into(), "StreamDeckMK2".into(), "StreamDeckMini".into()],
            actions: vec![
                PluginActionPreview { name: "Power Toggle".into(), description: "Turn Govee lights and smart appliances on or off".into(), surfaces: vec!["keys".into()] },
                PluginActionPreview { name: "Brightness Control".into(), description: "Set or step light brightness percentages".into(), surfaces: vec!["keys".into(), "dials".into()] },
                PluginActionPreview { name: "Color Picker".into(), description: "Apply custom RGB color presets".into(), surfaces: vec!["keys".into()] },
                PluginActionPreview { name: "Scene Trigger".into(), description: "Activate built-in Govee lighting scenes".into(), surfaces: vec!["keys".into()] },
            ],
            rating: None,
            rating_count: 0,
            icon_scope: None,
            target_plugin: None,
            target_plugin_name: None,
            animated: false,
            wallpaper_targets: Vec::new(),
        },
        ],
        spotlight_ids: Vec::new(),
    }
}

fn build_uninstall_popover(on_uninstall_clicked: impl Fn() + 'static) -> gtk::Popover {
    let popover = gtk::Popover::new();
    let menu_box = Box::new(Orientation::Vertical, 2);
    menu_box.set_margin_top(4);
    menu_box.set_margin_bottom(4);
    menu_box.set_margin_start(4);
    menu_box.set_margin_end(4);

    let uninst_btn = Button::new();
    uninst_btn.add_css_class("flat");
    uninst_btn.add_css_class("store-menu-destructive");
    let row_box = Box::new(Orientation::Horizontal, 8);
    let trash_ico = Image::from_icon_name("user-trash-symbolic");
    trash_ico.set_pixel_size(14);
    let trash_lbl = Label::new(Some("Uninstall"));
    row_box.append(&trash_ico);
    row_box.append(&trash_lbl);
    uninst_btn.set_child(Some(&row_box));

    let pop_close = popover.clone();
    uninst_btn.connect_clicked(move |_| {
        pop_close.popdown();
        on_uninstall_clicked();
    });

    menu_box.append(&uninst_btn);
    popover.set_child(Some(&menu_box));
    popover
}

fn build_installed_menu_button(on_uninstall_clicked: impl Fn() + 'static) -> gtk::MenuButton {
    let popover = build_uninstall_popover(on_uninstall_clicked);

    let content = Box::new(Orientation::Horizontal, 7);
    content.set_halign(gtk::Align::Center);
    content.set_valign(gtk::Align::Center);

    let lbl = Label::new(Some("✓ Installed"));
    let sep = Box::new(Orientation::Vertical, 0);
    sep.add_css_class("store-installed-sep");
    sep.set_valign(gtk::Align::Center);
    let arrow = Image::from_icon_name("pan-down-symbolic");
    arrow.set_pixel_size(13);

    content.append(&lbl);
    content.append(&sep);
    content.append(&arrow);

    let menu_btn = gtk::MenuButton::builder()
        .popover(&popover)
        .tooltip_text("Installed — open menu to uninstall")
        .build();
    menu_btn.set_child(Some(&content));
    menu_btn.add_css_class("store-installed-menu");
    menu_btn.set_valign(gtk::Align::Center);
    menu_btn
}

fn build_update_split_button(
    label: &str,
    on_uninstall_clicked: impl Fn() + 'static,
) -> adw::SplitButton {
    let popover = build_uninstall_popover(on_uninstall_clicked);
    let split = adw::SplitButton::builder()
        .label(label)
        .popover(&popover)
        .dropdown_tooltip("Plugin options")
        .build();
    split.add_css_class("store-update-split-btn");
    split.set_valign(gtk::Align::Center);
    split
}

fn prompt_uninstall_plugin_dialog(
    parent_win: &Window,
    plugin_name: &str,
    on_confirmed: impl Fn(bool) + 'static,
) {
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Uninstall {plugin_name}?"))
        .body("Do you want to keep your saved plugin configuration in case you reinstall later, or permanently delete all plugin configuration?")
        .build();
    dialog.add_responses(&[
        ("cancel", "Cancel"),
        ("keep", "Keep Configuration"),
        ("delete", "Delete Configuration"),
    ]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("keep"));
    dialog.set_close_response("cancel");

    dialog.choose(Some(parent_win), gio::Cancellable::NONE, move |resp| {
        match resp.as_str() {
            "keep" => on_confirmed(false),
            "delete" => on_confirmed(true),
            _ => {}
        }
    });
}

pub fn create_store_window_at_category(
    parent: &impl IsA<gtk::Window>,
    plugin_manager: Rc<RefCell<PluginManager>>,
    on_plugin_installed: Rc<dyn Fn()>,
    on_open_plugin_settings: Rc<dyn Fn(String, String)>,
    on_updates_changed: Option<Rc<dyn Fn(Vec<PluginUpdateSummary>)>>,
    initial_category: Option<&'static str>,
) -> Window {
    let window = Window::builder()
        .title("Plugin Store")
        .transient_for(parent)
        .modal(true)
        .default_width(940)
        .default_height(840)
        .resizable(false)
        .build();

    window.set_size_request(940, 840);
    window.add_css_class("ballista-modal");
    window.add_css_class("ballista-midnight-window");

    let toolbar_view = ToolbarView::new();

    // ===================== Header Bar =====================
    let header_bar = HeaderBar::new();
    header_bar.add_css_class("ballista-headerbar");

    let install_local_popover = gtk::Popover::new();
    let install_menu_box = Box::new(Orientation::Vertical, 4);
    install_menu_box.set_margin_top(6);
    install_menu_box.set_margin_bottom(6);
    install_menu_box.set_margin_start(6);
    install_menu_box.set_margin_end(6);

    let install_zip_btn = Button::new();
    install_zip_btn.add_css_class("flat");
    let zip_btn_box = Box::new(Orientation::Horizontal, 8);
    zip_btn_box.append(&Image::from_icon_name("package-x-generic-symbolic"));
    zip_btn_box.append(&Label::new(Some("Install from ZIP (.zip)...")));
    install_zip_btn.set_child(Some(&zip_btn_box));

    let install_folder_btn = Button::new();
    install_folder_btn.add_css_class("flat");
    let folder_btn_box = Box::new(Orientation::Horizontal, 8);
    folder_btn_box.append(&Image::from_icon_name("folder-open-symbolic"));
    folder_btn_box.append(&Label::new(Some("Install from Folder...")));
    install_folder_btn.set_child(Some(&folder_btn_box));

    install_menu_box.append(&install_zip_btn);
    install_menu_box.append(&install_folder_btn);
    install_local_popover.set_child(Some(&install_menu_box));

    let install_local_btn = gtk::MenuButton::builder()
        .label("Install Local")
        .popover(&install_local_popover)
        .tooltip_text("Install a plugin from a .zip archive or extracted folder")
        .build();
    install_local_btn.add_css_class("flat");
    header_bar.pack_start(&install_local_btn);

    let back_btn = Button::from_icon_name("go-previous-symbolic");
    back_btn.add_css_class("flat");
    back_btn.set_tooltip_text(Some("Back to Store"));
    back_btn.set_visible(false);
    header_bar.pack_start(&back_btn);

    // "My Plugins" header button with purple badge
    let my_plugins_btn = Button::with_label("My Plugins");
    my_plugins_btn.add_css_class("store-updates-btn");
    my_plugins_btn.set_tooltip_text(Some("Manage installed plugins and check for updates"));
    header_bar.pack_end(&my_plugins_btn);

    toolbar_view.add_top_bar(&header_bar);

    // Navigation Stack between Main Store view, Plugin Detail view, Installed Plugins view, and Category view
    let stack = Stack::new();
    stack.set_transition_type(StackTransitionType::SlideLeftRight);
    let last_page: Rc<RefCell<&'static str>> = Rc::new(RefCell::new("main"));

    // =========================================================================
    // Page 1: Main Store Browse View
    // =========================================================================
    let main_content_box = Box::new(Orientation::Vertical, 16);
    main_content_box.set_margin_top(16);
    main_content_box.set_margin_bottom(16);
    main_content_box.set_margin_start(20);
    main_content_box.set_margin_end(20);

    // 1. Compact Search Bar (Centered, restrained width)
    let search_entry = SearchEntry::new();
    search_entry.set_placeholder_text(Some("Search plugins..."));
    search_entry.add_css_class("store-search-entry");
    search_entry.set_size_request(340, -1);
    search_entry.set_halign(gtk::Align::Center);
    search_entry.set_hexpand(false);
    main_content_box.append(&search_entry);

    // Keyboard ergonomics: Escape navigates back -> clears search -> closes Store; Ctrl+F focuses search
    {
        let key_ctrl = gtk::EventControllerKey::new();
        let win_k = window.clone();
        let back_k = back_btn.clone();
        let search_k = search_entry.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            if key == gtk::gdk::Key::Escape {
                if back_k.is_visible() {
                    back_k.emit_clicked();
                    return glib::Propagation::Stop;
                }
                if !search_k.text().is_empty() {
                    search_k.set_text("");
                    return glib::Propagation::Stop;
                }
                win_k.close();
                return glib::Propagation::Stop;
            }
            if mods.contains(gtk::gdk::ModifierType::CONTROL_MASK)
                && matches!(key, gtk::gdk::Key::f | gtk::gdk::Key::F)
            {
                if back_k.is_visible() {
                    back_k.emit_clicked();
                }
                search_k.grab_focus();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key_ctrl);
    }

    let scrolled = ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .build();

    let scroll_content = Box::new(Orientation::Vertical, 20);
    scroll_content.set_margin_end(4);

    // Spotlight Header
    let spotlight_header = Box::new(Orientation::Horizontal, 8);
    let spotlight_title = Label::new(Some("Spotlight"));
    spotlight_title.add_css_class("store-section-title");
    spotlight_title.set_hexpand(true);
    spotlight_title.set_xalign(0.0);

    let prev_btn = Button::from_icon_name("go-previous-symbolic");
    prev_btn.add_css_class("flat");
    prev_btn.add_css_class("circular");
    prev_btn.set_tooltip_text(Some("Previous Spotlight slide"));

    let next_btn = Button::from_icon_name("go-next-symbolic");
    next_btn.add_css_class("flat");
    next_btn.add_css_class("circular");
    next_btn.set_tooltip_text(Some("Next Spotlight slide"));

    spotlight_header.append(&spotlight_title);
    spotlight_header.append(&prev_btn);
    spotlight_header.append(&next_btn);
    scroll_content.append(&spotlight_header);

    // Load cached/fallback catalog immediately (zero network blocking on open),
    // then refresh live catalog + missing artwork asynchronously below.
    let initial_catalog = load_cached_marketplace_catalog();
    let plugins_catalog: Rc<RefCell<Vec<PluginInfo>>> = Rc::new(RefCell::new(initial_catalog.plugins));
    let spotlight_ids: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(initial_catalog.spotlight_ids));
    let current_category_name: Rc<RefCell<Option<&'static str>>> = Rc::new(RefCell::new(None));

    // =========================================================================
    // Page 2: Plugin Detail Subview (Two-Column Hero + 16:9 Gallery + Actions)
    // =========================================================================
    let detail_page_box = Box::new(Orientation::Vertical, 0);

    let detail_scrolled = ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .build();

    let detail_scroll_content = Box::new(Orientation::Vertical, 20);
    detail_scroll_content.set_margin_top(22);
    detail_scroll_content.set_margin_bottom(22);
    detail_scroll_content.set_margin_start(26);
    detail_scroll_content.set_margin_end(26);

    // --- Two-Column Hero ---
    let detail_hero_box = Box::new(Orientation::Horizontal, 24);
    detail_hero_box.set_valign(gtk::Align::Start);

    // Left Metadata Column (156px)
    let detail_left_col = Box::new(Orientation::Vertical, 10);
    detail_left_col.set_size_request(156, -1);
    detail_left_col.set_valign(gtk::Align::Start);

    let detail_icon_frame = Box::new(Orientation::Vertical, 0);
    detail_icon_frame.add_css_class("store-detail-icon-frame");
    detail_icon_frame.set_size_request(148, 148);
    detail_icon_frame.set_halign(gtk::Align::Center);
    detail_icon_frame.set_valign(gtk::Align::Center);
    detail_icon_frame.set_overflow(gtk::Overflow::Hidden);

    let detail_icon_pic = Picture::new();
    detail_icon_pic.set_can_shrink(true);
    detail_icon_pic.set_content_fit(gtk::ContentFit::Contain);
    detail_icon_pic.set_size_request(128, 128);
    detail_icon_pic.set_margin_top(10);
    detail_icon_pic.set_margin_bottom(10);
    detail_icon_pic.set_margin_start(10);
    detail_icon_pic.set_margin_end(10);
    detail_icon_pic.set_visible(false);

    let detail_icon_sym = Image::from_icon_name("system-run-symbolic");
    detail_icon_sym.set_pixel_size(76);
    detail_icon_sym.set_halign(gtk::Align::Center);
    detail_icon_sym.set_valign(gtk::Align::Center);
    detail_icon_sym.set_vexpand(true);

    detail_icon_frame.append(&detail_icon_pic);
    detail_icon_frame.append(&detail_icon_sym);
    detail_left_col.append(&detail_icon_frame);

    // Runtime Type Badge (Ballista Native vs StreamController)
    let detail_runtime_wrap = Box::new(Orientation::Vertical, 4);
    let detail_runtime_badge = Box::new(Orientation::Horizontal, 6);
    detail_runtime_badge.add_css_class("store-runtime-badge");
    detail_runtime_badge.set_halign(gtk::Align::Fill);
    let detail_runtime_inner = Box::new(Orientation::Horizontal, 6);
    detail_runtime_inner.set_halign(gtk::Align::Center);
    detail_runtime_inner.set_hexpand(true);
    let detail_runtime_ico = Image::from_icon_name("emblem-system-symbolic");
    detail_runtime_ico.set_pixel_size(13);
    let detail_runtime_lbl = Label::new(Some("StreamController"));
    detail_runtime_inner.append(&detail_runtime_ico);
    detail_runtime_inner.append(&detail_runtime_lbl);
    detail_runtime_badge.append(&detail_runtime_inner);

    let detail_runtime_sub = Label::new(Some("Runs via Built-in Bridge"));
    detail_runtime_sub.add_css_class("store-runtime-sub");
    detail_runtime_sub.set_halign(gtk::Align::Center);

    detail_runtime_wrap.append(&detail_runtime_badge);
    detail_runtime_wrap.append(&detail_runtime_sub);
    detail_left_col.append(&detail_runtime_wrap);

    let meta_div = Box::new(Orientation::Horizontal, 0);
    meta_div.add_css_class("store-meta-divider");
    detail_left_col.append(&meta_div);

    // Structured Metadata Stack (Author, License, Version, Source & Issues)
    let detail_meta_list = Box::new(Orientation::Vertical, 7);

    let make_meta_row = |icon_name: &str| -> (Box, Label) {
        let row = Box::new(Orientation::Horizontal, 8);
        let ico = Image::from_icon_name(icon_name);
        ico.set_pixel_size(14);
        ico.add_css_class("store-meta-icon");
        let lbl = Label::new(None);
        lbl.add_css_class("store-meta-row");
        lbl.set_xalign(0.0);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        row.append(&ico);
        row.append(&lbl);
        (row, lbl)
    };

    let (meta_author_row, detail_author_lbl) = make_meta_row("avatar-default-symbolic");
    let (meta_license_row, detail_license_lbl) = make_meta_row("text-x-generic-symbolic");
    let (meta_version_row, detail_version_lbl) = make_meta_row("software-update-available-symbolic");
    let detail_version_arrow = Label::new(None);
    detail_version_arrow.add_css_class("store-meta-update-arrow");
    detail_version_arrow.set_visible(false);
    meta_version_row.append(&detail_version_arrow);

    let detail_source_btn = Button::new();
    detail_source_btn.add_css_class("store-source-link");
    detail_source_btn.set_halign(gtk::Align::Start);
    detail_source_btn.set_cursor_from_name(Some("pointer"));
    let src_btn_box = Box::new(Orientation::Horizontal, 8);
    let src_ico = Image::from_icon_name("web-browser-symbolic");
    src_ico.set_pixel_size(14);
    let src_lbl = Label::new(Some("Source & Issues"));
    src_btn_box.append(&src_ico);
    src_btn_box.append(&src_lbl);
    detail_source_btn.set_child(Some(&src_btn_box));

    detail_meta_list.append(&meta_author_row);
    detail_meta_list.append(&meta_license_row);
    detail_meta_list.append(&meta_version_row);
    detail_meta_list.append(&detail_source_btn);
    detail_left_col.append(&detail_meta_list);

    detail_hero_box.append(&detail_left_col);

    // Right Content Column (Title + CTA + Rating + Description Card)
    let detail_right_col = Box::new(Orientation::Vertical, 14);
    detail_right_col.set_hexpand(true);
    detail_right_col.set_valign(gtk::Align::Start);

    let detail_top_row = Box::new(Orientation::Horizontal, 16);
    detail_top_row.set_valign(gtk::Align::Start);

    let detail_title_stack = Box::new(Orientation::Vertical, 5);
    detail_title_stack.set_hexpand(true);

    let detail_name_lbl = Label::new(Some("Plugin Name"));
    detail_name_lbl.add_css_class("store-detail-title");
    detail_name_lbl.set_xalign(0.0);
    detail_name_lbl.set_wrap(true);

    let detail_caps_row = Box::new(Orientation::Horizontal, 6);
    detail_caps_row.set_margin_top(6);

    detail_title_stack.append(&detail_name_lbl);
    detail_title_stack.append(&detail_caps_row);
    detail_top_row.append(&detail_title_stack);

    // Top-Right CTA Buttons + Rating Stack
    let detail_cta_col = Box::new(Orientation::Vertical, 8);
    detail_cta_col.set_halign(gtk::Align::End);
    detail_cta_col.set_valign(gtk::Align::Start);

    let detail_cta_row = Box::new(Orientation::Horizontal, 7);
    detail_cta_row.set_halign(gtk::Align::End);

    let detail_action_btn = Button::with_label("Install");
    detail_action_btn.add_css_class("btn-install");

    let detail_uninstall_trigger_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> =
        Rc::new(RefCell::new(None));

    let detail_update_split = {
        let trig = detail_uninstall_trigger_cell.clone();
        let split = build_update_split_button("Update", move || {
            if let Some(ref f) = *trig.borrow() {
                f();
            }
        });
        split.set_visible(false);
        split
    };

    let detail_installed_menu = {
        let trig = detail_uninstall_trigger_cell.clone();
        let menu = build_installed_menu_button(move || {
            if let Some(ref f) = *trig.borrow() {
                f();
            }
        });
        menu.set_visible(false);
        menu
    };

    let detail_settings_btn = Button::from_icon_name("preferences-system-symbolic");
    detail_settings_btn.add_css_class("btn-gear-detail");
    detail_settings_btn.set_tooltip_text(Some("Plugin Settings"));
    detail_settings_btn.set_visible(false);

    detail_cta_row.append(&detail_action_btn);
    detail_cta_row.append(&detail_update_split);
    detail_cta_row.append(&detail_installed_menu);
    detail_cta_row.append(&detail_settings_btn);

    let detail_pbar = gtk::ProgressBar::new();
    detail_pbar.add_css_class("store-pbar");
    detail_pbar.set_size_request(140, 4);
    detail_pbar.set_halign(gtk::Align::End);
    detail_pbar.set_visible(false);

    let detail_rating_row = Box::new(Orientation::Horizontal, 5);
    detail_rating_row.set_halign(gtk::Align::End);
    detail_rating_row.set_visible(false);

    detail_cta_col.append(&detail_cta_row);
    detail_cta_col.append(&detail_pbar);
    detail_cta_col.append(&detail_rating_row);
    detail_top_row.append(&detail_cta_col);

    detail_right_col.append(&detail_top_row);

    // Description Card + Highlight Tags
    let desc_card = Box::new(Orientation::Vertical, 12);
    desc_card.add_css_class("store-detail-desc-card");
    let desc_lbl = Label::new(None);
    desc_lbl.set_wrap(true);
    desc_lbl.set_xalign(0.0);
    desc_lbl.set_selectable(true);
    let detail_tags_row = Box::new(Orientation::Horizontal, 7);
    desc_card.append(&desc_lbl);
    desc_card.append(&detail_tags_row);
    detail_right_col.append(&desc_card);

    detail_hero_box.append(&detail_right_col);
    detail_scroll_content.append(&detail_hero_box);

    // --- Screenshots Section (16:9 Gallery + Clickable Lightbox) ---
    let detail_shots_section = Box::new(Orientation::Vertical, 10);
    let shots_hdr = Box::new(Orientation::Horizontal, 8);
    let shots_title_wrap = Box::new(Orientation::Horizontal, 8);
    let shots_title = Label::new(Some("Screenshots"));
    shots_title.add_css_class("store-section-title");
    shots_title.set_xalign(0.0);
    let shots_count_pill = Label::new(Some("0"));
    shots_count_pill.add_css_class("store-count-pill");
    shots_count_pill.set_valign(gtk::Align::Center);
    shots_title_wrap.append(&shots_title);
    shots_title_wrap.append(&shots_count_pill);
    shots_title_wrap.set_hexpand(true);

    let shots_hint = Label::new(Some("Click any screenshot to inspect full size"));
    shots_hint.add_css_class("store-section-hint");
    shots_hint.set_valign(gtk::Align::Center);

    shots_hdr.append(&shots_title_wrap);
    shots_hdr.append(&shots_hint);
    detail_shots_section.append(&shots_hdr);

    let shots_grid = Grid::new();
    shots_grid.set_column_spacing(12);
    shots_grid.set_row_spacing(12);
    shots_grid.set_hexpand(true);
    shots_grid.set_vexpand(false);
    detail_shots_section.append(&shots_grid);

    detail_scroll_content.append(&detail_shots_section);

    // --- Included Actions Section (2-Column Grid) ---
    let detail_actions_section = Box::new(Orientation::Vertical, 10);
    let actions_hdr = Box::new(Orientation::Horizontal, 8);
    let actions_title_wrap = Box::new(Orientation::Horizontal, 8);
    let actions_title = Label::new(Some("Included Actions"));
    actions_title.add_css_class("store-section-title");
    actions_title.set_xalign(0.0);
    let actions_count_pill = Label::new(Some("0"));
    actions_count_pill.add_css_class("store-count-pill");
    actions_count_pill.set_valign(gtk::Align::Center);
    actions_title_wrap.append(&actions_title);
    actions_title_wrap.append(&actions_count_pill);
    actions_title_wrap.set_hexpand(true);

    let actions_hint_lbl = Label::new(None);
    actions_hint_lbl.add_css_class("store-section-hint");
    actions_hint_lbl.set_valign(gtk::Align::Center);

    let actions_toggle_btn = Button::with_label("Show all");
    actions_toggle_btn.add_css_class("store-toggle-actions-btn");
    actions_toggle_btn.set_visible(false);

    actions_hdr.append(&actions_title_wrap);
    actions_hdr.append(&actions_hint_lbl);
    actions_hdr.append(&actions_toggle_btn);
    detail_actions_section.append(&actions_hdr);

    let detail_actions_grid = Grid::new();
    detail_actions_grid.set_column_spacing(10);
    detail_actions_grid.set_row_spacing(10);
    detail_actions_grid.set_column_homogeneous(true);
    detail_actions_grid.set_hexpand(true);
    detail_actions_section.append(&detail_actions_grid);

    detail_scroll_content.append(&detail_actions_section);

    detail_scrolled.set_child(Some(&detail_scroll_content));
    detail_page_box.append(&detail_scrolled);

    // =========================================================================
    // Page 3: "My Plugins" (Installed Plugins Management)
    // =========================================================================
    let installed_page_box = Box::new(Orientation::Vertical, 16);
    installed_page_box.set_margin_top(16);
    installed_page_box.set_margin_bottom(16);
    installed_page_box.set_margin_start(20);
    installed_page_box.set_margin_end(20);

    let installed_scrolled = ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .build();

    let installed_content = Box::new(Orientation::Vertical, 14);

    let installed_header_row = Box::new(Orientation::Horizontal, 12);
    installed_header_row.set_hexpand(true);

    let installed_header_box = Box::new(Orientation::Vertical, 2);
    installed_header_box.set_hexpand(true);
    let inst_title = Label::new(Some("Installed Plugins"));
    inst_title.add_css_class("store-section-title");
    inst_title.set_xalign(0.0);

    let inst_sub = Label::new(Some("Manage active plugins, check for updates, or uninstall extensions"));
    inst_sub.add_css_class("store-section-subtitle");
    inst_sub.set_xalign(0.0);

    installed_header_box.append(&inst_title);
    installed_header_box.append(&inst_sub);

    let update_all_btn = Button::new();
    update_all_btn.add_css_class("store-updates-amber-btn");
    update_all_btn.set_valign(gtk::Align::Center);
    update_all_btn.set_halign(gtk::Align::End);
    update_all_btn.set_visible(false);

    let update_all_btn_box = Box::new(Orientation::Horizontal, 6);
    update_all_btn_box.set_halign(gtk::Align::Center);
    update_all_btn_box.set_valign(gtk::Align::Center);
    let update_all_ico = Image::from_icon_name("software-update-available-symbolic");
    update_all_ico.set_pixel_size(14);
    let update_all_btn_lbl = Label::new(Some("Update All"));
    update_all_btn_box.append(&update_all_ico);
    update_all_btn_box.append(&update_all_btn_lbl);
    update_all_btn.set_child(Some(&update_all_btn_box));

    installed_header_row.append(&installed_header_box);
    installed_header_row.append(&update_all_btn);
    installed_content.append(&installed_header_row);

    let batch_progress_box = Box::new(Orientation::Vertical, 6);
    batch_progress_box.add_css_class("store-batch-update-card");
    batch_progress_box.set_visible(false);

    let batch_status_row = Box::new(Orientation::Horizontal, 8);
    let batch_status_ico = Image::from_icon_name("software-update-available-symbolic");
    batch_status_ico.set_pixel_size(14);
    let batch_status_lbl = Label::new(Some("Preparing plugin updates..."));
    batch_status_lbl.add_css_class("store-batch-update-status");
    batch_status_lbl.set_xalign(0.0);
    batch_status_lbl.set_hexpand(true);
    batch_status_lbl.set_ellipsize(pango::EllipsizeMode::End);
    let batch_counter_lbl = Label::new(None);
    batch_counter_lbl.add_css_class("dim-label");
    batch_status_row.append(&batch_status_ico);
    batch_status_row.append(&batch_status_lbl);
    batch_status_row.append(&batch_counter_lbl);

    let batch_pbar = gtk::ProgressBar::new();
    batch_pbar.add_css_class("store-pbar");
    batch_pbar.set_hexpand(true);

    batch_progress_box.append(&batch_status_row);
    batch_progress_box.append(&batch_pbar);
    installed_content.append(&batch_progress_box);

    let installed_list_box = Box::new(Orientation::Vertical, 10);
    installed_content.append(&installed_list_box);

    installed_scrolled.set_child(Some(&installed_content));
    installed_page_box.append(&installed_scrolled);

    // Concurrency guards so single-row and batch updates never overlap
    let batch_updating: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let active_single_updates: Rc<Cell<usize>> = Rc::new(Cell::new(0));

    // Helper to refresh the Installed Plugins view
    let pm_inst_refresh = plugin_manager.clone();
    let on_inst_refresh_cb = on_plugin_installed.clone();
    let list_box_ref = installed_list_box.clone();

    // Helper to refresh header status ("My Plugins" vs "Updates Available" in amber) and "Update All" CTA
    let my_plugins_btn_ref = my_plugins_btn.clone();
    let update_all_btn_hdr = update_all_btn.clone();
    let update_all_lbl_hdr = update_all_btn_lbl.clone();
    let batch_updating_hdr = batch_updating.clone();
    let active_single_hdr = active_single_updates.clone();
    let pm_hdr = plugin_manager.clone();
    let cat_hdr = plugins_catalog.clone();
    let on_updates_hdr = on_updates_changed.clone();
    let refresh_header_status = Rc::new(move || {
        let (all_update_summaries, pending_downloadable_count) = {
            let pm_b = pm_hdr.borrow();
            let cat_b = cat_hdr.borrow();
            let mut summaries: Vec<PluginUpdateSummary> = Vec::new();
            let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
            for c in cat_b.iter() {
                if let Some(inst_ver) = effective_installed_version(&pm_b, &c.id) {
                    if is_newer_version(&c.version, &inst_ver) && seen.insert(c.id.as_str()) {
                        summaries.push(PluginUpdateSummary {
                            id: c.id.clone(),
                            name: c.name.clone(),
                            installed_version: inst_ver,
                            latest_version: c.version.clone(),
                        });
                    }
                }
            }
            summaries.sort_by(|a, b| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then_with(|| a.id.cmp(&b.id))
            });
            let downloadable =
                collect_pending_catalog_updates(&cat_b, |id| effective_installed_version(&pm_b, id))
                    .len();
            (summaries, downloadable)
        };

        let update_count = all_update_summaries.len();
        my_plugins_btn_ref.set_label(&format_header_updates_label(update_count));
        if update_count > 0 {
            my_plugins_btn_ref.remove_css_class("store-updates-btn");
            my_plugins_btn_ref.add_css_class("store-updates-amber-btn");
            let tip = if update_count == 1 {
                "1 plugin update available. Click to review.".to_string()
            } else {
                format!("{update_count} plugin updates available. Click to review or Update All.")
            };
            my_plugins_btn_ref.set_tooltip_text(Some(&tip));
        } else {
            my_plugins_btn_ref.remove_css_class("store-updates-amber-btn");
            my_plugins_btn_ref.add_css_class("store-updates-btn");
            my_plugins_btn_ref.set_tooltip_text(Some("Manage installed plugins"));
        }

        if batch_updating_hdr.get() {
            update_all_btn_hdr.set_visible(true);
            update_all_btn_hdr.set_sensitive(false);
        } else if should_show_update_all(pending_downloadable_count) {
            update_all_lbl_hdr.set_text(&format_update_all_label(pending_downloadable_count));
            update_all_btn_hdr.remove_css_class("btn-downloading");
            update_all_btn_hdr.add_css_class("store-updates-amber-btn");
            update_all_btn_hdr.set_sensitive(active_single_hdr.get() == 0);
            update_all_btn_hdr.set_tooltip_text(Some(&format!(
                "Download and install all {pending_downloadable_count} available plugin updates"
            )));
            update_all_btn_hdr.set_visible(true);
        } else {
            update_all_btn_hdr.set_visible(false);
        }

        if let Some(ref cb) = on_updates_hdr {
            cb(all_update_summaries);
        }
    });

    // Run initial header check on open
    refresh_header_status();

    // Shared hooks so installing/updating/uninstalling from ANY page syncs all store views
    let refresh_main_catalog_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let refresh_detail_cta_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

    let render_installed_list_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let render_installed_list = {
        let list_box_inner = list_box_ref.clone();
        let pm_inner = pm_inst_refresh.clone();
        let on_cb_inner = on_inst_refresh_cb.clone();
        let refresh_hdr = refresh_header_status.clone();
        let refresh_main_cat = refresh_main_catalog_cell.clone();
        let refresh_det_cta = refresh_detail_cta_cell.clone();
        let catalog_copy = plugins_catalog.clone();
        let self_cell = render_installed_list_cell.clone();
        let on_settings_inner = on_open_plugin_settings.clone();
        let win_inst = window.clone();
        let batch_updating_list = batch_updating.clone();
        let active_single_list = active_single_updates.clone();
        let update_all_btn_list = update_all_btn.clone();

        Rc::new(move || {
            while let Some(child) = list_box_inner.first_child() {
                list_box_inner.remove(&child);
            }

            let is_batch_running = batch_updating_list.get();

            let pm = pm_inner.borrow();
            let cat_b = catalog_copy.borrow();
            let mut entries: Vec<(String, crate::core::plugin_manager::DiscoveredPlugin)> = pm
                .plugins
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if !pm.plugins.contains_key(crate::native_sdk::BALLISTA_CORE_MARKET_ID) {
                entries.push((
                    crate::native_sdk::BALLISTA_CORE_MARKET_ID.to_string(),
                    crate::core::plugin_manager::DiscoveredPlugin {
                        id: crate::native_sdk::BALLISTA_CORE_MARKET_ID.to_string(),
                        name: "Ballista Core".to_string(),
                        author: "oparada1988".to_string(),
                        version: crate::native_sdk::BALLISTA_CORE_BASELINE_VERSION.to_string(),
                        description: "Built-in Ballista core actions pack (Clock, System Metrics, Media, Volume, Key Lights, and more).".to_string(),
                        path: pm.plugins_dir.join(crate::native_sdk::BALLISTA_CORE_MARKET_ID),
                        actions: Vec::new(),
                        is_native: true,
                    },
                ));
            }
            for pack in AssetPackManager::list_icon_packs() {
                let scope_lbl = match pack.scope {
                    IconPackScope::Global => "Global Icon Pack".to_string(),
                    IconPackScope::Plugin => format!(
                        "Icon Theme for {}",
                        pack.target_plugin_name
                            .as_deref()
                            .or(pack.target_plugin.as_deref())
                            .unwrap_or("Plugin")
                    ),
                };
                entries.push((
                    pack.id.clone(),
                    crate::core::plugin_manager::DiscoveredPlugin {
                        id: pack.id,
                        name: pack.name,
                        author: pack.author,
                        version: pack.version,
                        description: format!("{scope_lbl} • {} icons", pack.icons.len()),
                        path: pack.dir,
                        actions: Vec::new(),
                        is_native: false,
                    },
                ));
            }
            for pack in AssetPackManager::list_wallpaper_packs() {
                entries.push((
                    pack.id.clone(),
                    crate::core::plugin_manager::DiscoveredPlugin {
                        id: pack.id,
                        name: pack.name,
                        author: pack.author,
                        version: pack.version,
                        description: format!("Wallpaper Pack • {} wallpapers", pack.wallpapers.len()),
                        path: pack.dir,
                        actions: Vec::new(),
                        is_native: false,
                    },
                ));
            }

            if entries.is_empty() {
                let empty_lbl = Label::new(Some("No custom plugins installed yet. Explore the store to install plugins."));
                empty_lbl.add_css_class("dim-label");
                empty_lbl.set_margin_top(24);
                empty_lbl.set_xalign(0.5);
                list_box_inner.append(&empty_lbl);
            } else {
                entries.sort_by(|(id_a, a), (id_b, b)| {
                    let upd_a = cat_b
                        .iter()
                        .find(|c| c.id == *id_a)
                        .map(|c| is_newer_version(&c.version, &a.version))
                        .unwrap_or(false);
                    let upd_b = cat_b
                        .iter()
                        .find(|c| c.id == *id_b)
                        .map(|c| is_newer_version(&c.version, &b.version))
                        .unwrap_or(false);
                    upd_b
                        .cmp(&upd_a)
                        .then_with(|| is_protected_core_pack(id_b).cmp(&is_protected_core_pack(id_a)))
                        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                });

                for (p_id_owned, p_obj_owned) in &entries {
                    let p_id = p_id_owned;
                    let p_obj = p_obj_owned;
                    let is_core_pack = is_protected_core_pack(p_id);
                    let card = Box::new(Orientation::Vertical, 6);
                    card.add_css_class("card");
                    card.add_css_class("store-card");

                    let escaped_name = glib::markup_escape_text(&p_obj.name);
                    let escaped_desc = glib::markup_escape_text(&p_obj.description);
                    let row = ActionRow::builder()
                        .title(escaped_name.as_str())
                        .subtitle(escaped_desc.as_str())
                        .build();

                    // Resolve best icon from catalog cache or plugin assets directory
                    let cat_match = cat_b.iter().find(|c| c.id == *p_id);
                    let resolved_icon_file = cat_match
                        .filter(|c| c.is_file_icon && std::path::Path::new(&c.icon).exists())
                        .map(|c| std::path::PathBuf::from(&c.icon))
                        .or_else(|| {
                            for cand in ["icon.png", "action_launch.png", "govee.png", "store.png"] {
                                let p = p_obj.path.join("assets").join(cand);
                                if p.exists() {
                                    return Some(p);
                                }
                            }
                            None
                        });
                    if let Some(icon_path) = resolved_icon_file {
                        let img = Image::from_file(&icon_path);
                        img.set_pixel_size(36);
                        row.add_prefix(&img);
                    } else {
                        let img = Image::from_icon_name("system-run-symbolic");
                        img.set_pixel_size(36);
                        row.add_prefix(&img);
                    }

                    let btn_box = Box::new(Orientation::Horizontal, 8);
                    btn_box.set_valign(gtk::Align::Center);
                    btn_box.set_halign(gtk::Align::End);

                    let make_uninstall_handler = {
                        let pid_clone = p_id.clone();
                        let pname_clone = p_obj.name.clone();
                        let pm_uninst = pm_inner.clone();
                        let on_uninst_cb = on_cb_inner.clone();
                        let refresh_hdr_uninst = refresh_hdr.clone();
                        let refresh_cat_uninst = refresh_main_cat.clone();
                        let refresh_cta_uninst = refresh_det_cta.clone();
                        let self_uninst = self_cell.clone();
                        let win_dlg = win_inst.clone();

                        move || {
                            let pid_do = pid_clone.clone();
                            let pm_do = pm_uninst.clone();
                            let on_cb = on_uninst_cb.clone();
                            let ref_hdr = refresh_hdr_uninst.clone();
                            let ref_cat = refresh_cat_uninst.clone();
                            let ref_cta = refresh_cta_uninst.clone();
                            let self_ref = self_uninst.clone();

                            prompt_uninstall_plugin_dialog(
                                &win_dlg,
                                &pname_clone,
                                move |delete_config| {
                                    {
                                        if AssetPackManager::is_pack_installed(&pid_do) {
                                            if let Err(e) = AssetPackManager::uninstall_pack(&pid_do) {
                                                tracing::error!(
                                                    "Failed to uninstall asset pack '{}': {e}",
                                                    pid_do
                                                );
                                            }
                                        } else {
                                            let mut pm_mut = pm_do.borrow_mut();
                                            if let Err(e) = pm_mut
                                                .uninstall_plugin_with_options(&pid_do, delete_config)
                                            {
                                                tracing::error!(
                                                    "Failed to uninstall plugin '{}': {e}",
                                                    pid_do
                                                );
                                            }
                                        }
                                    }

                                    // Defer widget removal until after GTK finishes handling the dialog response
                                    let on_cb2 = on_cb.clone();
                                    let ref_hdr2 = ref_hdr.clone();
                                    let ref_cat2 = ref_cat.clone();
                                    let ref_cta2 = ref_cta.clone();
                                    let self_ref2 = self_ref.clone();
                                    glib::idle_add_local_once(move || {
                                        on_cb2();
                                        ref_hdr2();
                                        if let Some(ref rc) = *ref_cat2.borrow() {
                                            rc();
                                        }
                                        if let Some(ref cta) = *ref_cta2.borrow() {
                                            cta();
                                        }
                                        if let Some(ref r) = *self_ref2.borrow() {
                                            r();
                                        }
                                    });
                                },
                            );
                        }
                    };

                    // Unified CTA: Built-in Core pack cannot be uninstalled (plain Update / Built-in buttons);
                    // other plugins expose Uninstall in the split/installed dropdown.
                    let pending_update = cat_match.filter(|c| is_newer_version(&c.version, &p_obj.version));
                    if let Some(cat_item) = pending_update {
                        let update_lbl = format!("Update {}", format_version_tag(&cat_item.version));
                        let d_url_up = cat_item.download_url.clone().unwrap_or_default();
                        let pid_up = p_id.clone();

                        if is_core_pack {
                            let update_btn = Button::with_label(&update_lbl);
                            update_btn.add_css_class("store-updates-amber-btn");
                            update_btn.set_valign(gtk::Align::Center);
                            update_btn.set_sensitive(!is_batch_running);

                            let btn_up_clone = update_btn.clone();
                            let pm_up = pm_inner.clone();
                            let on_up_cb = on_cb_inner.clone();
                            let refresh_hdr_click = refresh_hdr.clone();
                            let refresh_cat_click = refresh_main_cat.clone();
                            let refresh_cta_click = refresh_det_cta.clone();
                            let self_cell_clone = self_cell.clone();
                            let rt_up = cat_item.runtime.clone();
                            let batch_guard = batch_updating_list.clone();
                            let single_guard = active_single_list.clone();
                            let upd_all_btn_guard = update_all_btn_list.clone();

                            update_btn.connect_clicked(move |_| {
                                if batch_guard.get() {
                                    return;
                                }
                                single_guard.set(single_guard.get() + 1);
                                upd_all_btn_guard.set_sensitive(false);
                                btn_up_clone.set_label("Updating...");
                                btn_up_clone.set_sensitive(false);

                                let (tx, rx) = async_channel::bounded::<Result<(), String>>(1);
                                let d_url = d_url_up.clone();
                                let pid_dl = pid_up.clone();
                                let rt_dl = rt_up.clone();
                                let p_dir = pm_up.borrow().plugins_dir.clone();

                                std::thread::spawn(move || {
                                    let res = download_and_install_catalog_item(&rt_dl, &p_dir, &pid_dl, &d_url);
                                    let _ = tx.send_blocking(res);
                                });

                                let btn_done = btn_up_clone.clone();
                                let pm_done = pm_up.clone();
                                let on_done = on_up_cb.clone();
                                let ref_hdr = refresh_hdr_click.clone();
                                let ref_cat = refresh_cat_click.clone();
                                let ref_cta = refresh_cta_click.clone();
                                let self_done = self_cell_clone.clone();
                                let single_done = single_guard.clone();

                                glib::spawn_future_local(async move {
                                    if let Ok(res) = rx.recv().await {
                                        single_done.set(single_done.get().saturating_sub(1));
                                        match res {
                                            Ok(()) => {
                                                pm_done.borrow_mut().rescan_plugins();
                                                on_done();
                                                ref_hdr();
                                                if let Some(ref rc) = *ref_cat.borrow() {
                                                    rc();
                                                }
                                                if let Some(ref cta) = *ref_cta.borrow() {
                                                    cta();
                                                }
                                                if let Some(ref r) = *self_done.borrow() {
                                                    r();
                                                }
                                            }
                                            Err(e) => {
                                                tracing::error!("Failed to update Ballista Core: {e}");
                                                btn_done.set_label("Retry Update");
                                                btn_done.set_sensitive(true);
                                                ref_hdr();
                                            }
                                        }
                                    }
                                });
                            });
                            btn_box.append(&update_btn);
                        } else {
                            let update_split = build_update_split_button(&update_lbl, make_uninstall_handler);
                            update_split.set_sensitive(!is_batch_running);

                            let split_up_clone = update_split.clone();
                            let pm_up = pm_inner.clone();
                            let on_up_cb = on_cb_inner.clone();
                            let refresh_hdr_click = refresh_hdr.clone();
                            let refresh_cat_click = refresh_main_cat.clone();
                            let refresh_cta_click = refresh_det_cta.clone();
                            let self_cell_clone = self_cell.clone();
                            let rt_up = cat_item.runtime.clone();
                            let batch_guard = batch_updating_list.clone();
                            let single_guard = active_single_list.clone();
                            let upd_all_btn_guard = update_all_btn_list.clone();

                            update_split.connect_clicked(move |_| {
                                if batch_guard.get() {
                                    return;
                                }
                                single_guard.set(single_guard.get() + 1);
                                upd_all_btn_guard.set_sensitive(false);
                                split_up_clone.set_label("Updating...");
                                split_up_clone.set_sensitive(false);

                                let (tx, rx) = async_channel::bounded::<Result<(), String>>(1);
                                let d_url = d_url_up.clone();
                                let pid_dl = pid_up.clone();
                                let rt_dl = rt_up.clone();
                                let p_dir = pm_up.borrow().plugins_dir.clone();

                                std::thread::spawn(move || {
                                    let res = download_and_install_catalog_item(&rt_dl, &p_dir, &pid_dl, &d_url);
                                    let _ = tx.send_blocking(res);
                                });

                                let split_done = split_up_clone.clone();
                                let pm_done = pm_up.clone();
                                let on_done = on_up_cb.clone();
                                let ref_hdr = refresh_hdr_click.clone();
                                let ref_cat = refresh_cat_click.clone();
                                let ref_cta = refresh_cta_click.clone();
                                let self_done = self_cell_clone.clone();
                                let single_done = single_guard.clone();

                                glib::spawn_future_local(async move {
                                    if let Ok(res) = rx.recv().await {
                                        single_done.set(single_done.get().saturating_sub(1));
                                        match res {
                                            Ok(()) => {
                                                pm_done.borrow_mut().rescan_plugins();
                                                on_done();
                                                ref_hdr();
                                                if let Some(ref rc) = *ref_cat.borrow() {
                                                    rc();
                                                }
                                                if let Some(ref cta) = *ref_cta.borrow() {
                                                    cta();
                                                }
                                                if let Some(ref r) = *self_done.borrow() {
                                                    r();
                                                }
                                            }
                                            Err(e) => {
                                                tracing::error!("Failed to update plugin: {e}");
                                                split_done.set_label("Retry Update");
                                                split_done.set_sensitive(true);
                                                ref_hdr();
                                            }
                                        }
                                    }
                                });
                            });
                            btn_box.append(&update_split);
                        }
                    } else if is_core_pack {
                        let core_badge = Button::with_label("✓ Built-in");
                        core_badge.add_css_class("btn-installed");
                        core_badge.set_sensitive(false);
                        core_badge.set_valign(gtk::Align::Center);
                        core_badge.set_tooltip_text(Some("Built-in Ballista core actions pack (updated via Market)"));
                        btn_box.append(&core_badge);
                    } else {
                        let installed_menu = build_installed_menu_button(make_uninstall_handler);
                        installed_menu.set_sensitive(!is_batch_running);
                        btn_box.append(&installed_menu);
                    }

                    let has_settings = !is_core_pack
                        && pm
                            .plugin_has_settings
                            .lock()
                            .ok()
                            .and_then(|m| m.get(p_id).copied())
                            .unwrap_or(true);
                    if has_settings {
                        let settings_btn = Button::from_icon_name("preferences-system-symbolic");
                        settings_btn.add_css_class("btn-gear-detail");
                        settings_btn.set_tooltip_text(Some(&format!("{} Settings", p_obj.name)));
                        settings_btn.set_valign(gtk::Align::Center);
                        let pid_set = p_id.clone();
                        let pname_set = p_obj.name.clone();
                        let on_set_cb = on_settings_inner.clone();
                        settings_btn.connect_clicked(move |_| {
                            on_set_cb(pid_set.clone(), pname_set.clone());
                        });
                        btn_box.append(&settings_btn);
                    }

                    row.add_suffix(&btn_box);
                    card.append(&row);

                    let author_line = format!("by {} • {} • ID: {}", p_obj.author, p_obj.version, p_id);
                    let meta = Label::new(Some(&author_line));
                    meta.add_css_class("dim-label");
                    meta.set_xalign(0.0);
                    meta.set_margin_start(16);
                    meta.set_margin_bottom(10);
                    card.append(&meta);

                    list_box_inner.append(&card);
                }
            }
        })
    };
    *render_installed_list_cell.borrow_mut() = Some(render_installed_list.clone());

    // Wire "Update All" sequential batch updater (shown only when >= 2 plugin updates are pending)
    {
        let btn_click = update_all_btn.clone();
        let lbl_click = update_all_btn_lbl.clone();
        let prog_box_click = batch_progress_box.clone();
        let status_lbl_click = batch_status_lbl.clone();
        let counter_lbl_click = batch_counter_lbl.clone();
        let pbar_click = batch_pbar.clone();
        let batch_flag_click = batch_updating.clone();
        let single_flag_click = active_single_updates.clone();
        let pm_batch = plugin_manager.clone();
        let cat_batch = plugins_catalog.clone();
        let on_done_batch = on_plugin_installed.clone();
        let on_updates_batch = on_updates_changed.clone();
        let ref_hdr_batch = refresh_header_status.clone();
        let ref_cat_batch = refresh_main_catalog_cell.clone();
        let ref_cta_batch = refresh_detail_cta_cell.clone();
        let ref_inst_batch = render_installed_list_cell.clone();
        let win_weak_batch = window.downgrade();

        update_all_btn.connect_clicked(move |_| {
            if batch_flag_click.get() || single_flag_click.get() > 0 {
                return;
            }
            let (targets, p_dir) = {
                let pm_b = pm_batch.borrow();
                let cat_b = cat_batch.borrow();
                let list = collect_pending_catalog_updates(&cat_b, |id| {
                    effective_installed_version(&pm_b, id)
                });
                (list, pm_b.plugins_dir.clone())
            };
            if targets.is_empty() {
                ref_hdr_batch();
                return;
            }

            let total = targets.len();
            batch_flag_click.set(true);
            btn_click.set_sensitive(false);
            btn_click.remove_css_class("store-updates-amber-btn");
            btn_click.add_css_class("btn-downloading");
            lbl_click.set_text(&format!("Updating 1/{total}..."));
            status_lbl_click.set_text("Preparing plugin updates...");
            counter_lbl_click.set_text(&format!("0 / {total}"));
            pbar_click.set_fraction(0.0);
            prog_box_click.set_visible(true);

            // Re-render installed rows so individual Update / Uninstall buttons disable while batch runs
            if let Some(ref r) = *ref_inst_batch.borrow() {
                r();
            }
            if let Some(ref cta) = *ref_cta_batch.borrow() {
                cta();
            }

            let (tx, rx) = async_channel::unbounded::<BatchUpdateEvent>();
            std::thread::spawn(move || {
                let mut succeeded = 0usize;
                let mut failures: Vec<(String, String)> = Vec::new();
                for (index, item) in targets.iter().enumerate() {
                    tracing::info!(
                        "Update All ({}/{}): updating '{}' ({} -> {})",
                        index + 1,
                        total,
                        item.id,
                        item.installed_version,
                        item.latest_version,
                    );
                    let _ = tx.send_blocking(BatchUpdateEvent::Starting {
                        index,
                        total,
                        name: item.name.clone(),
                        installed_version: item.installed_version.clone(),
                        latest_version: item.latest_version.clone(),
                    });
                    let result = download_and_install_catalog_item(
                        &item.runtime,
                        &p_dir,
                        &item.id,
                        &item.download_url,
                    );
                    match &result {
                        Ok(()) => succeeded += 1,
                        Err(e) => failures.push((item.name.clone(), e.clone())),
                    }
                    let _ = tx.send_blocking(BatchUpdateEvent::ItemFinished {
                        index,
                        total,
                        id: item.id.clone(),
                        name: item.name.clone(),
                        result,
                    });
                }
                let _ = tx.send_blocking(BatchUpdateEvent::AllDone {
                    succeeded,
                    failures,
                });
            });

            let lbl_rx = lbl_click.clone();
            let prog_box_rx = prog_box_click.clone();
            let status_lbl_rx = status_lbl_click.clone();
            let counter_lbl_rx = counter_lbl_click.clone();
            let pbar_rx = pbar_click.clone();
            let batch_flag_rx = batch_flag_click.clone();
            let pm_rx = pm_batch.clone();
            let on_done_rx = on_done_batch.clone();
            let on_updates_rx = on_updates_batch.clone();
            let ref_hdr_rx = ref_hdr_batch.clone();
            let ref_cat_rx = ref_cat_batch.clone();
            let ref_cta_rx = ref_cta_batch.clone();
            let ref_inst_rx = ref_inst_batch.clone();
            let win_weak_rx = win_weak_batch.clone();

            glib::spawn_future_local(async move {
                while let Ok(evt) = rx.recv().await {
                    match evt {
                        BatchUpdateEvent::Starting {
                            index,
                            total,
                            name,
                            installed_version,
                            latest_version,
                        } => {
                            if win_weak_rx.upgrade().is_some() {
                                let step = index + 1;
                                lbl_rx.set_text(&format!("Updating {step}/{total}..."));
                                status_lbl_rx.set_text(&format!(
                                    "Updating {name} ({} → {})...",
                                    format_version_tag(&installed_version),
                                    format_version_tag(&latest_version)
                                ));
                                counter_lbl_rx.set_text(&format!("{step} / {total}"));
                                let frac = ((index as f64) + 0.1) / (total.max(1) as f64);
                                pbar_rx.set_fraction(frac.clamp(0.0, 0.98));
                            }
                        }
                        BatchUpdateEvent::ItemFinished {
                            index,
                            total,
                            id,
                            name,
                            result,
                        } => {
                            if let Err(e) = result {
                                tracing::error!(
                                    "Failed to update plugin '{}' ({}) during Update All: {e}",
                                    name,
                                    id
                                );
                            }
                            if win_weak_rx.upgrade().is_some() {
                                let frac = ((index + 1) as f64) / (total.max(1) as f64);
                                pbar_rx.set_fraction(frac.clamp(0.0, 1.0));
                            }
                        }
                        BatchUpdateEvent::AllDone {
                            succeeded,
                            failures,
                        } => {
                            batch_flag_rx.set(false);
                            if succeeded > 0 {
                                pm_rx.borrow_mut().rescan_plugins();
                                on_done_rx();
                            }
                            if let Some(win) = win_weak_rx.upgrade() {
                                prog_box_rx.set_visible(false);
                                ref_hdr_rx();
                                if let Some(ref rc) = *ref_cat_rx.borrow() {
                                    rc();
                                }
                                if let Some(ref cta) = *ref_cta_rx.borrow() {
                                    cta();
                                }
                                if let Some(ref r) = *ref_inst_rx.borrow() {
                                    r();
                                }
                                if !failures.is_empty() {
                                    let title = if succeeded > 0 {
                                        "Some Updates Failed"
                                    } else {
                                        "Updates Failed"
                                    };
                                    let summary =
                                        format_batch_update_error_summary(succeeded, &failures);
                                    show_plugin_install_error_dialog(&win, title, &summary);
                                }
                            } else if let Some(ref cb) = on_updates_rx {
                                cb(check_cached_plugin_updates(&pm_rx.borrow()));
                            }
                            break;
                        }
                    }
                }
            });
        });
    }

    // =========================================================================
    // Connect Navigation & Transitions
    // =========================================================================
    let stack_ref = stack.clone();
    let back_btn_ref = back_btn.clone();
    let install_local_btn_ref = install_local_btn.clone();
    let window_title_ref = window.clone();
    let pm_detail = plugin_manager.clone();
    let on_installed_detail = on_plugin_installed.clone();

    // Single persistent state + handlers for Detail Page (prevents stacked duplicate downloads!)
    let current_detail_plugin: Rc<RefCell<Option<PluginInfo>>> = Rc::new(RefCell::new(None));
    let detail_actions_expanded: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
    let detail_shots_gen: Rc<std::cell::Cell<u64>> = Rc::new(std::cell::Cell::new(0));
    let render_detail_actions_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

    // Source & Issues link click handler
    {
        let cur_plugin_src = current_detail_plugin.clone();
        let win_src = window.clone();
        detail_source_btn.connect_clicked(move |_| {
            if let Some(ref plugin) = *cur_plugin_src.borrow() {
                if let Some(ref url) = plugin.github_url {
                    gtk::UriLauncher::new(url).launch(Some(&win_src), gio::Cancellable::NONE, |_| {});
                }
            }
        });
    }

    // Plugin Settings gear button on Detail Page
    {
        let cur_plugin_set = current_detail_plugin.clone();
        let on_settings_detail = on_open_plugin_settings.clone();
        detail_settings_btn.connect_clicked(move |_| {
            if let Some(ref plugin) = *cur_plugin_set.borrow() {
                on_settings_detail(plugin.id.clone(), plugin.name.clone());
            }
        });
    }

    // CTA state updater (Install / Update vX.Y.Z | ▾ / ✓ Installed | ▾ + Settings + Version arrow)
    let refresh_detail_cta: Rc<dyn Fn()> = {
        let cur_plugin = current_detail_plugin.clone();
        let pm_cta = pm_detail.clone();
        let action_btn = detail_action_btn.clone();
        let update_split = detail_update_split.clone();
        let installed_menu = detail_installed_menu.clone();
        let settings_btn = detail_settings_btn.clone();
        let pbar = detail_pbar.clone();
        let ver_lbl = detail_version_lbl.clone();
        let ver_arrow = detail_version_arrow.clone();
        let batch_cta = batch_updating.clone();

        Rc::new(move || {
            let Some(plugin) = cur_plugin.borrow().clone() else {
                return;
            };
            let is_batch_running = batch_cta.get();
            let pm_b = pm_cta.borrow();
            let is_core_pack = is_protected_core_pack(&plugin.id);
            let installed_ver = effective_installed_version(&pm_b, &plugin.id);
            let is_installed = installed_ver.is_some();
            let has_update = installed_ver
                .as_deref()
                .map(|v| is_newer_version(&plugin.version, v))
                .unwrap_or(false);

            if let Some(ref inst_v) = installed_ver {
                ver_lbl.set_text(&format_version_tag(inst_v));
                if has_update {
                    ver_arrow.set_text(&format!("→ {}", format_version_tag(&plugin.version)));
                    ver_arrow.set_visible(true);
                } else {
                    ver_arrow.set_visible(false);
                }
            } else {
                ver_lbl.set_text(&format_version_tag(&plugin.version));
                ver_arrow.set_visible(false);
            }

            let has_settings = !is_core_pack
                && pm_b
                    .plugin_has_settings
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&plugin.id).copied())
                    .unwrap_or(true);
            drop(pm_b);

            action_btn.remove_css_class("btn-install");
            action_btn.remove_css_class("btn-downloading");
            action_btn.remove_css_class("btn-installed");
            action_btn.remove_css_class("store-updates-amber-btn");
            pbar.set_visible(false);

            if is_core_pack {
                update_split.set_visible(false);
                installed_menu.set_visible(false);
                settings_btn.set_visible(false);
                if has_update {
                    action_btn.set_label(&format!("Update {}", format_version_tag(&plugin.version)));
                    action_btn.add_css_class("store-updates-amber-btn");
                    action_btn.set_sensitive(!is_batch_running);
                } else {
                    action_btn.set_label("✓ Built-in");
                    action_btn.add_css_class("btn-installed");
                    action_btn.set_sensitive(false);
                }
                action_btn.set_visible(true);
            } else if is_installed && has_update {
                action_btn.set_visible(false);
                update_split.set_label(&format!("Update {}", format_version_tag(&plugin.version)));
                update_split.set_sensitive(!is_batch_running);
                update_split.set_visible(true);
                installed_menu.set_visible(false);
                settings_btn.set_visible(has_settings);
            } else if is_installed {
                action_btn.set_visible(false);
                update_split.set_visible(false);
                installed_menu.set_sensitive(!is_batch_running);
                installed_menu.set_visible(true);
                settings_btn.set_visible(has_settings);
            } else {
                action_btn.set_label("Install");
                action_btn.add_css_class("btn-install");
                action_btn.set_sensitive(!is_batch_running);
                action_btn.set_visible(true);
                update_split.set_visible(false);
                installed_menu.set_visible(false);
                settings_btn.set_visible(false);
            }
        })
    };
    *refresh_detail_cta_cell.borrow_mut() = Some(refresh_detail_cta.clone());

    // Render Included Actions 2-column grid (catalog metadata with local fallback)
    let render_detail_actions: Rc<dyn Fn()> = {
        let cur_plugin = current_detail_plugin.clone();
        let expanded_ref = detail_actions_expanded.clone();
        let pm_act = pm_detail.clone();
        let section = detail_actions_section.clone();
        let count_pill = actions_count_pill.clone();
        let hint_lbl = actions_hint_lbl.clone();
        let toggle_btn = actions_toggle_btn.clone();
        let grid = detail_actions_grid.clone();

        Rc::new(move || {
            while let Some(child) = grid.first_child() {
                grid.remove(&child);
            }
            let Some(plugin) = cur_plugin.borrow().clone() else {
                section.set_visible(false);
                return;
            };

            let mut previews = plugin.actions.clone();
            if previews.is_empty() {
                if let Some(inst) = pm_act.borrow().plugins.get(&plugin.id) {
                    for a in &inst.actions {
                        previews.push(PluginActionPreview {
                            name: a.name.clone(),
                            description: format!("{} action", plugin.name),
                            surfaces: vec!["keys".to_string(), "dials".to_string()],
                        });
                    }
                }
            }

            if previews.is_empty() {
                section.set_visible(false);
                return;
            }
            section.set_visible(true);

            let total = previews.len();
            let is_expanded = *expanded_ref.borrow();
            let visible_limit = if is_expanded || total <= 4 { total } else { 4 };
            count_pill.set_text(&total.to_string());

            if total > 4 {
                if is_expanded {
                    hint_lbl.set_text(&format!("Showing all {total} actions"));
                    toggle_btn.set_label("Show less");
                } else {
                    hint_lbl.set_text(&format!("Showing 4 of {total}"));
                    toggle_btn.set_label(&format!("Show all {total}"));
                }
                toggle_btn.set_visible(true);
            } else {
                let runtime_hint = match plugin.runtime {
                    PluginRuntime::Ballista => "Native Ballista surface-aware actions",
                    PluginRuntime::StreamController => "StreamController compatibility actions",
                    PluginRuntime::IconPack => "Visual icon pack assets for keys & dials",
                    PluginRuntime::WallpaperPack => "Static & animated Stream Deck wallpapers",
                };
                hint_lbl.set_text(runtime_hint);
                toggle_btn.set_visible(false);
            }

            let installed_plugin_dir = pm_act
                .borrow()
                .plugins
                .get(&plugin.id)
                .map(|p| p.path.clone());
            let installed_actions_map: std::collections::HashMap<String, String> = pm_act
                .borrow()
                .plugins
                .get(&plugin.id)
                .map(|p| {
                    p.actions
                        .iter()
                        .map(|a| (a.name.to_lowercase(), a.icon_name_or_file.clone()))
                        .collect()
                })
                .unwrap_or_default();

            for (idx, act) in previews.iter().take(visible_limit).enumerate() {
                let card = Box::new(Orientation::Horizontal, 11);
                card.add_css_class("store-action-preview-card");

                let ico_box = Box::new(Orientation::Horizontal, 0);
                ico_box.add_css_class("store-action-ico-box");
                ico_box.set_valign(gtk::Align::Center);
                ico_box.set_size_request(34, 34);

                let local_icon = installed_actions_map
                    .get(&act.name.to_lowercase())
                    .filter(|p| std::path::Path::new(p).exists())
                    .cloned()
                    .or_else(|| {
                        installed_plugin_dir.as_ref().and_then(|dir| {
                            let slug = act.name.to_lowercase().replace(' ', "_");
                            for cand in [
                                format!("{slug}.png"),
                                format!("action-{}.png", act.name.to_lowercase().replace(' ', "-")),
                            ] {
                                let p = dir.join("assets").join(cand);
                                if p.exists() {
                                    return Some(p.to_string_lossy().to_string());
                                }
                            }
                            None
                        })
                    });

                let ico = if let Some(path) = local_icon {
                    let img = Image::from_file(path);
                    img.set_pixel_size(22);
                    img
                } else {
                    let sym = match plugin.category.as_str() {
                        "Streaming" => "audio-input-microphone-symbolic",
                        "Audio" => "audio-volume-high-symbolic",
                        "System" => "preferences-system-symbolic",
                        "Developer" => "utilities-terminal-symbolic",
                        "Productivity" => "x-office-document-symbolic",
                        _ => "applications-system-symbolic",
                    };
                    let img = Image::from_icon_name(sym);
                    img.set_pixel_size(18);
                    img
                };
                ico.set_halign(gtk::Align::Center);
                ico.set_valign(gtk::Align::Center);
                ico.set_hexpand(true);
                ico.set_vexpand(true);
                ico_box.append(&ico);
                card.append(&ico_box);

                let body = Box::new(Orientation::Vertical, 2);
                body.set_hexpand(true);
                body.set_valign(gtk::Align::Center);

                let top = Box::new(Orientation::Horizontal, 8);
                let name_l = Label::new(Some(&act.name));
                name_l.add_css_class("store-action-name");
                name_l.set_xalign(0.0);
                name_l.set_hexpand(true);
                name_l.set_ellipsize(pango::EllipsizeMode::End);
                top.append(&name_l);

                let has_key = act.surfaces.iter().any(|s| s == "keys" || s == "key");
                let has_dial = act.surfaces.iter().any(|s| s == "dials" || s == "dial");
                let has_touch = act.surfaces.iter().any(|s| s == "touchscreen" || s == "touch");
                let has_strip = act
                    .surfaces
                    .iter()
                    .any(|s| s == "touch_strip" || s == "touchstrip" || s == "touch-strip");
                let (badge_text, badge_css) = match (has_key, has_dial, has_strip, has_touch) {
                    (false, false, true, _) => ("TOUCH STRIP", "cap-badge-touch"),
                    (true, true, _, _) => ("KEY · DIAL", "cap-badge-both"),
                    (false, true, _, true) => ("DIAL · TOUCH", "cap-badge-dial"),
                    (false, true, _, false) => ("DIAL", "cap-badge-dial"),
                    (false, false, false, true) => ("TOUCH", "cap-badge-both"),
                    _ => ("KEY", "cap-badge-key"),
                };
                let cap_lbl = Label::new(Some(badge_text));
                cap_lbl.add_css_class("cap-badge");
                cap_lbl.add_css_class(badge_css);
                cap_lbl.set_valign(gtk::Align::Center);
                top.append(&cap_lbl);
                body.append(&top);

                if !act.description.is_empty() {
                    let desc_l = Label::new(Some(&act.description));
                    desc_l.add_css_class("store-action-desc");
                    desc_l.set_xalign(0.0);
                    desc_l.set_ellipsize(pango::EllipsizeMode::End);
                    body.append(&desc_l);
                }

                card.append(&body);

                let col = (idx % 2) as i32;
                let row = (idx / 2) as i32;
                grid.attach(&card, col, row, 1, 1);
            }
        })
    };
    *render_detail_actions_cell.borrow_mut() = Some(render_detail_actions.clone());

    // Toggle expanded Included Actions list
    {
        let expanded_click = detail_actions_expanded.clone();
        let render_act = render_detail_actions.clone();
        actions_toggle_btn.connect_clicked(move |_| {
            let cur = *expanded_click.borrow();
            *expanded_click.borrow_mut() = !cur;
            render_act();
        });
    }

    // Shared Install / Update runner for Detail Page (`Install` button & `Update vX.Y.Z | ▾` split button)
    let trigger_detail_install_or_update: Rc<dyn Fn()> = {
        let cur_plugin_click = current_detail_plugin.clone();
        let btn_clone = detail_action_btn.clone();
        let split_clone = detail_update_split.clone();
        let pbar_clone = detail_pbar.clone();
        let pm_action = pm_detail.clone();
        let on_inst_action = on_installed_detail.clone();
        let ref_hdr_action = refresh_header_status.clone();
        let ref_cat_action = refresh_main_catalog_cell.clone();
        let ref_cta_action = refresh_detail_cta_cell.clone();
        let ref_act_action = render_detail_actions_cell.clone();
        let ref_inst_list_action = render_installed_list_cell.clone();
        let batch_detail_guard = batch_updating.clone();

        Rc::new(move || {
            if batch_detail_guard.get() {
                return;
            }
            let Some(plugin) = cur_plugin_click.borrow().clone() else {
                return;
            };
            let is_core_pack = is_protected_core_pack(&plugin.id);
            let is_update = !is_core_pack
                && effective_installed_version(&pm_action.borrow(), &plugin.id).is_some();
            if is_update {
                split_clone.set_label("Updating...");
                split_clone.set_sensitive(false);
            } else {
                btn_clone.set_label(if is_core_pack { "Updating..." } else { "Downloading..." });
                btn_clone.remove_css_class("btn-install");
                btn_clone.remove_css_class("store-updates-amber-btn");
                btn_clone.add_css_class("btn-downloading");
                btn_clone.set_sensitive(false);
            }
            pbar_clone.set_visible(true);
            pbar_clone.pulse();

            let pbar_pulse = pbar_clone.clone();
            let pulse_source = glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
                pbar_pulse.pulse();
                glib::ControlFlow::Continue
            });
            let pulse_cell = std::rc::Rc::new(std::cell::Cell::new(Some(pulse_source)));

            let (tx, rx) = async_channel::bounded::<Result<(), String>>(1);
            let d_url = plugin.download_url.clone().unwrap_or_default();
            let p_id = plugin.id.clone();
            let rt_dl = plugin.runtime.clone();
            let p_dir = pm_action.borrow().plugins_dir.clone();

            std::thread::spawn(move || {
                let res = download_and_install_catalog_item(&rt_dl, &p_dir, &p_id, &d_url);
                let _ = tx.send_blocking(res);
            });

            let pbar_done = pbar_clone.clone();
            let on_inst_done = on_inst_action.clone();
            let ref_hdr_done = ref_hdr_action.clone();
            let ref_cat_done = ref_cat_action.clone();
            let ref_cta_done = ref_cta_action.clone();
            let ref_act_done = ref_act_action.clone();
            let ref_inst_done = ref_inst_list_action.clone();
            let pm_done = pm_action.clone();
            let pulse_done = pulse_cell.clone();

            glib::spawn_future_local(async move {
                if let Ok(res) = rx.recv().await {
                    if let Some(src) = pulse_done.take() {
                        src.remove();
                    }
                    pbar_done.set_visible(false);
                    match res {
                        Ok(()) => {
                            pm_done.borrow_mut().rescan_plugins();
                            on_inst_done();
                            ref_hdr_done();
                            if let Some(ref rc) = *ref_cat_done.borrow() {
                                rc();
                            }
                            if let Some(ref cta) = *ref_cta_done.borrow() {
                                cta();
                            }
                            if let Some(ref act) = *ref_act_done.borrow() {
                                act();
                            }
                            if let Some(ref inst) = *ref_inst_done.borrow() {
                                inst();
                            }
                        }
                        Err(e) => {
                            tracing::error!("Failed to install/update plugin: {e}");
                            if let Some(ref cta) = *ref_cta_done.borrow() {
                                cta();
                            }
                        }
                    }
                }
            });
        })
    };

    {
        let run_install = trigger_detail_install_or_update.clone();
        detail_action_btn.connect_clicked(move |_| {
            run_install();
        });
    }
    {
        let run_update = trigger_detail_install_or_update.clone();
        detail_update_split.connect_clicked(move |_| {
            run_update();
        });
    }

    // Uninstall dropdown handler on Detail Page (prompts user to keep or delete plugin configuration)
    {
        let cur_plugin_uninst = current_detail_plugin.clone();
        let pm_uninst = pm_detail.clone();
        let on_inst_uninst = on_installed_detail.clone();
        let ref_hdr_uninst = refresh_header_status.clone();
        let ref_cat_uninst = refresh_main_catalog_cell.clone();
        let ref_cta_uninst = refresh_detail_cta_cell.clone();
        let ref_act_uninst = render_detail_actions_cell.clone();
        let ref_list_uninst = render_installed_list_cell.clone();
        let win_uninst = window.clone();

        *detail_uninstall_trigger_cell.borrow_mut() = Some(Rc::new(move || {
            let Some(plugin) = cur_plugin_uninst.borrow().clone() else {
                return;
            };
            if is_protected_core_pack(&plugin.id) {
                return;
            }
            let pm_do = pm_uninst.clone();
            let on_cb = on_inst_uninst.clone();
            let ref_hdr = ref_hdr_uninst.clone();
            let ref_cat = ref_cat_uninst.clone();
            let ref_cta = ref_cta_uninst.clone();
            let ref_act = ref_act_uninst.clone();
            let ref_list = ref_list_uninst.clone();
            let pid = plugin.id.clone();

            let is_asset_pack = plugin.runtime.is_asset_pack();
            prompt_uninstall_plugin_dialog(&win_uninst, &plugin.name, move |delete_config| {
                if is_asset_pack || AssetPackManager::is_pack_installed(&pid) {
                    if let Err(e) = AssetPackManager::uninstall_pack(&pid) {
                        tracing::error!("Failed to uninstall asset pack '{}': {e}", pid);
                    }
                } else if let Err(e) = pm_do
                    .borrow_mut()
                    .uninstall_plugin_with_options(&pid, delete_config)
                {
                    tracing::error!("Failed to uninstall plugin '{}': {e}", pid);
                }

                let on_cb2 = on_cb.clone();
                let ref_hdr2 = ref_hdr.clone();
                let ref_cat2 = ref_cat.clone();
                let ref_cta2 = ref_cta.clone();
                let ref_act2 = ref_act.clone();
                let ref_list2 = ref_list.clone();
                glib::idle_add_local_once(move || {
                    on_cb2();
                    ref_hdr2();
                    if let Some(ref rc) = *ref_cat2.borrow() {
                        rc();
                    }
                    if let Some(ref cta) = *ref_cta2.borrow() {
                        cta();
                    }
                    if let Some(ref act) = *ref_act2.borrow() {
                        act();
                    }
                    if let Some(ref list) = *ref_list2.borrow() {
                        list();
                    }
                });
            });
        }));
    }

    let open_plugin_detail = Rc::new({
        let stack_inner = stack_ref.clone();
        let back_btn_inner = back_btn_ref.clone();
        let install_local_inner = install_local_btn_ref.clone();
        let win_title_inner = window_title_ref.clone();
        let name_lbl = detail_name_lbl.clone();
        let caps_row = detail_caps_row.clone();
        let desc_lbl = desc_lbl.clone();
        let tags_row = detail_tags_row.clone();
        let icon_pic = detail_icon_pic.clone();
        let icon_sym = detail_icon_sym.clone();
        let runtime_badge = detail_runtime_badge.clone();
        let runtime_ico = detail_runtime_ico.clone();
        let runtime_lbl = detail_runtime_lbl.clone();
        let runtime_sub = detail_runtime_sub.clone();
        let author_lbl = detail_author_lbl.clone();
        let license_row = meta_license_row.clone();
        let license_lbl = detail_license_lbl.clone();
        let source_btn = detail_source_btn.clone();
        let rating_row = detail_rating_row.clone();
        let shots_section = detail_shots_section.clone();
        let shots_count = shots_count_pill.clone();
        let shots_container = shots_grid.clone();
        let shots_gen = detail_shots_gen.clone();
        let cur_plugin_set = current_detail_plugin.clone();
        let expanded_reset = detail_actions_expanded.clone();
        let ref_cta = refresh_detail_cta.clone();
        let ref_actions = render_detail_actions.clone();
        let detail_vscroll = detail_scrolled.clone();

        move |plugin: PluginInfo| {
            *cur_plugin_set.borrow_mut() = Some(plugin.clone());
            *expanded_reset.borrow_mut() = false;
            let gen_id = shots_gen.get().wrapping_add(1);
            shots_gen.set(gen_id);

            win_title_inner.set_title(Some(&plugin.name));
            name_lbl.set_text(&plugin.name);

            let body_desc = if !plugin.description.trim().is_empty() {
                plugin.description.as_str()
            } else {
                plugin.short_description.as_str()
            };
            desc_lbl.set_text(body_desc);

            // Runtime Badge (Ballista Native vs StreamController)
            runtime_badge.remove_css_class("store-runtime-ballista");
            runtime_badge.remove_css_class("store-runtime-sc");
            match plugin.runtime {
                PluginRuntime::Ballista => {
                    runtime_badge.add_css_class("store-runtime-ballista");
                    runtime_ico.set_icon_name(Some("starred-symbolic"));
                    runtime_lbl.set_text("Ballista Native");
                    runtime_sub.set_text("Native Rust · Zero Overhead");
                    runtime_badge.set_tooltip_text(Some(
                        "Native Ballista plugin running directly in Rust & Cairo with zero bridge overhead",
                    ));
                }
                PluginRuntime::StreamController => {
                    runtime_badge.add_css_class("store-runtime-sc");
                    runtime_ico.set_icon_name(Some("insert-link-symbolic"));
                    runtime_lbl.set_text("StreamController");
                    runtime_sub.set_text("Runs via Built-in Bridge");
                    runtime_badge.set_tooltip_text(Some(
                        "StreamController plugin running seamlessly via Ballista's built-in compatibility bridge",
                    ));
                }
                PluginRuntime::IconPack => {
                    runtime_badge.add_css_class("store-runtime-ballista");
                    if plugin.icon_scope.as_deref() == Some("plugin") {
                        if plugin.target_plugin.as_deref() == Some("com_oparada_BallistaOBS") {
                            let obs_sym_path = std::env::temp_dir().join("ballista-obs-symbolic.svg");
                            let _ = std::fs::write(
                                &obs_sym_path,
                                include_bytes!("../../assets/icons/obs-symbolic.svg"),
                            );
                            let paintable = gtk::IconPaintable::for_file(
                                &gio::File::for_path(&obs_sym_path),
                                14,
                                1,
                            );
                            runtime_ico.set_paintable(Some(&paintable));
                        } else {
                            runtime_ico.set_icon_name(Some("view-app-grid-symbolic"));
                        }
                        let target = plugin
                            .target_plugin_name
                            .as_deref()
                            .or(plugin.target_plugin.as_deref())
                            .unwrap_or("Plugin");
                        runtime_lbl.set_text(&format!("For {target}"));
                        runtime_sub.set_text(if plugin.animated {
                            "Plugin-Exclusive · Animated Icons"
                        } else {
                            "Plugin-Exclusive Icon Theme"
                        });
                    } else {
                        runtime_ico.set_icon_name(Some("view-app-grid-symbolic"));
                        runtime_lbl.set_text("Global Icon Pack");
                        runtime_sub.set_text(if plugin.animated {
                            "Works on All Keys · Animated"
                        } else {
                            "Works on All Keys & Dials"
                        });
                    }
                    runtime_badge.set_tooltip_text(Some(
                        "Installable Ballista Icon Pack — browse in Appearance -> Choose Icon",
                    ));
                }
                PluginRuntime::WallpaperPack => {
                    runtime_badge.add_css_class("store-runtime-ballista");
                    runtime_ico.set_icon_name(Some("image-x-generic-symbolic"));
                    let is_touch_only = !plugin.wallpaper_targets.is_empty()
                        && plugin.wallpaper_targets.iter().all(|t| t == "touch_strip");
                    let is_keys_only = !plugin.wallpaper_targets.is_empty()
                        && plugin.wallpaper_targets.iter().all(|t| t == "keys_only");
                    if is_touch_only {
                        runtime_lbl.set_text("Touch Strip Only");
                        runtime_sub.set_text(if plugin.animated {
                            "Stream Deck + Strip · Static & Animated"
                        } else {
                            "Stream Deck + Touch Strip Wallpaper Pack"
                        });
                    } else if is_keys_only {
                        runtime_lbl.set_text("Key Grid Only");
                        runtime_sub.set_text(if plugin.animated {
                            "Key Grid · Static & Animated"
                        } else {
                            "HD Key Grid Wallpapers"
                        });
                    } else {
                        runtime_lbl.set_text("Wallpaper Pack");
                        runtime_sub.set_text(if plugin.animated {
                            "Static & Animated Wallpapers"
                        } else {
                            "HD Stream Deck Wallpapers"
                        });
                    }
                    runtime_badge.set_tooltip_text(Some(if is_touch_only {
                        "Touch Strip-only Wallpaper Pack — select Touch Strip -> Browse Wallpaper"
                    } else {
                        "Installable Ballista Wallpaper Pack — apply in Page Settings -> Page Wallpaper"
                    }));
                }
            }

            // Left-Column Metadata
            author_lbl.set_text(&plugin.author);
            if !plugin.license.trim().is_empty() {
                license_lbl.set_text(&format!("{} License", plugin.license.trim()));
                license_row.set_visible(true);
            } else {
                license_row.set_visible(false);
            }
            source_btn.set_visible(plugin.github_url.is_some());

            // Hardware Surface Pills + Compatible Devices
            while let Some(c) = caps_row.first_child() {
                caps_row.remove(&c);
            }
            for surf in &plugin.surfaces {
                let (txt, css) = match surf.as_str() {
                    "keys" | "key" => ("KEY", "cap-badge-key"),
                    "dials" | "dial" => ("DIAL", "cap-badge-dial"),
                    "touch_strip" | "touchstrip" | "touch-strip" => ("TOUCH STRIP", "cap-badge-touch"),
                    "touchscreen" | "touch" => ("TOUCHSCREEN", "cap-badge-both"),
                    _ => continue,
                };
                let pill = Label::new(Some(txt));
                pill.add_css_class("cap-badge");
                pill.add_css_class(css);
                caps_row.append(&pill);
            }
            let dev_note = format_device_summary(&plugin.compatible_devices);
            if !dev_note.is_empty() {
                let dev_lbl = Label::new(Some(&dev_note));
                dev_lbl.add_css_class("store-device-note");
                dev_lbl.set_ellipsize(pango::EllipsizeMode::End);
                caps_row.append(&dev_lbl);
            }
            caps_row.set_visible(caps_row.first_child().is_some());

            // Description Highlight Tags
            while let Some(c) = tags_row.first_child() {
                tags_row.remove(&c);
            }
            for tag in plugin.tags.iter().take(4) {
                let t = Label::new(Some(tag));
                t.add_css_class("store-desc-tag");
                tags_row.append(&t);
            }
            let cat_tag = Label::new(Some(&format!("Category: {}", plugin.category)));
            cat_tag.add_css_class("store-desc-tag");
            tags_row.append(&cat_tag);

            // Community Rating Row (cleanly hidden when unrated)
            while let Some(c) = rating_row.first_child() {
                rating_row.remove(&c);
            }
            if let Some(score) = plugin.rating {
                if plugin.rating_count > 0 {
                    let filled = score.round().clamp(0.0, 5.0) as usize;
                    let stars_box = Box::new(Orientation::Horizontal, 1);
                    for i in 0..5 {
                        let s = Label::new(Some(if i < filled { "★" } else { "☆" }));
                        s.add_css_class(if i < filled { "store-star-filled" } else { "store-star-empty" });
                        stars_box.append(&s);
                    }
                    let score_lbl = Label::new(Some(&format!("{score:.1}")));
                    score_lbl.add_css_class("store-rating-score");
                    let cnt_lbl = Label::new(Some(&format!("({})", plugin.rating_count)));
                    cnt_lbl.add_css_class("store-rating-count");
                    rating_row.append(&stars_box);
                    rating_row.append(&score_lbl);
                    rating_row.append(&cnt_lbl);
                    rating_row.set_visible(true);
                } else {
                    rating_row.set_visible(false);
                }
            } else {
                rating_row.set_visible(false);
            }

            // Load Hero Icon
            let resolved_icon = if plugin.is_file_icon {
                let direct = PathBuf::from(&plugin.icon);
                let local_asset = glib::user_data_dir()
                    .join("ballista")
                    .join("plugins")
                    .join(&plugin.id)
                    .join("assets")
                    .join(&plugin.icon);
                if direct.exists() {
                    Some(direct)
                } else if local_asset.exists() {
                    Some(local_asset)
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(icon_path) = resolved_icon {
                let file = gtk::gio::File::for_path(&icon_path);
                icon_pic.set_file(Some(&file));
                icon_pic.set_visible(true);
                icon_sym.set_visible(false);
            } else {
                icon_pic.set_visible(false);
                let sym = if plugin.is_file_icon { "system-run-symbolic" } else { &plugin.icon };
                icon_sym.set_icon_name(Some(sym));
                icon_sym.set_visible(true);
            }

            // Build Screenshots Gallery (16:9 tiles, lazy async fetch, Lightbox click, zero fake placeholders)
            while let Some(c) = shots_container.first_child() {
                shots_container.remove(&c);
            }

            let mut shot_sources: Vec<(String, String, bool)> = Vec::new();
            for (idx, s_url) in plugin.screenshots.iter().enumerate() {
                shot_sources.push((s_url.clone(), format!("Screenshot {}", idx + 1), false));
            }
            if shot_sources.is_empty() {
                if let Some(ref thumb) = plugin.thumbnail {
                    if std::path::Path::new(thumb).exists() {
                        shot_sources.push((thumb.clone(), "Overview Banner".to_string(), true));
                    }
                }
            }

            if shot_sources.is_empty() {
                shots_section.set_visible(false);
            } else {
                let shot_count = shot_sources.len();
                shots_section.set_visible(true);
                shots_count.set_text(&shot_count.to_string());
                let (_, _, homogeneous_cols) = screenshot_grid_layout(shot_count, 0);
                shots_container.set_column_homogeneous(homogeneous_cols);

                let resolved_paths: Rc<RefCell<Vec<Option<PathBuf>>>> =
                    Rc::new(RefCell::new(vec![None; shot_count]));
                let captions_list: Rc<Vec<String>> =
                    Rc::new(shot_sources.iter().map(|(_, cap, _)| cap.clone()).collect());

                for (idx, (src, caption, is_banner)) in shot_sources.into_iter().enumerate() {
                    let tile = gtk::Overlay::new();
                    tile.add_css_class("store-screenshot-tile");
                    tile.set_overflow(gtk::Overflow::Hidden);
                    tile.set_size_request(276, 155);
                    tile.set_hexpand(true);
                    tile.set_vexpand(false);
                    tile.set_cursor_from_name(Some("pointer"));

                    let pic = Picture::new();
                    pic.set_can_shrink(true);
                    pic.set_content_fit(if is_banner {
                        gtk::ContentFit::Contain
                    } else {
                        gtk::ContentFit::Cover
                    });
                    pic.set_size_request(276, 155);
                    pic.set_hexpand(true);
                    pic.set_vexpand(true);
                    tile.set_child(Some(&pic));

                    let cap_lbl = Label::new(Some(&caption));
                    cap_lbl.add_css_class("store-shot-caption");
                    cap_lbl.set_halign(gtk::Align::Start);
                    cap_lbl.set_valign(gtk::Align::End);
                    tile.add_overlay(&cap_lbl);

                    let zoom_box = Box::new(Orientation::Horizontal, 0);
                    zoom_box.add_css_class("store-shot-zoom-badge");
                    zoom_box.set_halign(gtk::Align::End);
                    zoom_box.set_valign(gtk::Align::End);
                    let zoom_ico = Image::from_icon_name("view-fullscreen-symbolic");
                    zoom_ico.set_pixel_size(12);
                    zoom_ico.set_halign(gtk::Align::Center);
                    zoom_ico.set_valign(gtk::Align::Center);
                    zoom_ico.set_hexpand(true);
                    zoom_ico.set_vexpand(true);
                    zoom_box.append(&zoom_ico);
                    tile.add_overlay(&zoom_box);

                    // Click opens full-size Lightbox viewer
                    let click = GestureClick::new();
                    let win_lb = win_title_inner.clone();
                    let paths_lb = resolved_paths.clone();
                    let caps_lb = captions_list.clone();
                    let pname_lb = plugin.name.clone();
                    click.connect_pressed(move |_, _, _, _| {
                        let ready: Vec<(PathBuf, String)> = paths_lb
                            .borrow()
                            .iter()
                            .enumerate()
                            .filter_map(|(i, p)| p.clone().map(|pb| (pb, caps_lb[i].clone())))
                            .collect();
                        if !ready.is_empty() {
                            let start_idx = idx.min(ready.len().saturating_sub(1));
                            show_screenshot_lightbox(&win_lb, &pname_lb, ready, start_idx);
                        }
                    });
                    tile.add_controller(click);

                    if src.starts_with("http://") || src.starts_with("https://") {
                        let cache_path =
                            market_plugin_cache_dir(&plugin.id).join(screenshot_cache_filename(idx, &src));
                        if cache_path.exists() {
                            attach_store_screenshot(
                                &pic,
                                &cache_path,
                                564,
                                316,
                                None,
                                Some((shots_gen.clone(), gen_id)),
                            );
                            resolved_paths.borrow_mut()[idx] = Some(cache_path);
                        } else {
                            let (tx, rx) = async_channel::bounded::<Option<PathBuf>>(1);
                            let dl_url = src.clone();
                            let dl_dest = cache_path.clone();
                            std::thread::spawn(move || {
                                let ok = download_file_atomic(&dl_url, &dl_dest, 12);
                                let _ = tx.send_blocking(if ok && dl_dest.exists() {
                                    Some(dl_dest)
                                } else {
                                    None
                                });
                            });
                            let pic_async = pic.clone();
                            let paths_async = resolved_paths.clone();
                            let gen_check = shots_gen.clone();
                            glib::spawn_future_local(async move {
                                if let Ok(Some(path)) = rx.recv().await {
                                    if gen_check.get() == gen_id {
                                        attach_store_screenshot(
                                            &pic_async,
                                            &path,
                                            564,
                                            316,
                                            None,
                                            Some((gen_check.clone(), gen_id)),
                                        );
                                        paths_async.borrow_mut()[idx] = Some(path);
                                    }
                                }
                            });
                        }
                    } else {
                        let local_p = PathBuf::from(&src);
                        if local_p.exists() {
                            attach_store_screenshot(
                                &pic,
                                &local_p,
                                564,
                                316,
                                None,
                                Some((shots_gen.clone(), gen_id)),
                            );
                            resolved_paths.borrow_mut()[idx] = Some(local_p);
                        }
                    }

                    let (col, row, _) = screenshot_grid_layout(shot_count, idx);
                    shots_container.attach(&tile, col, row, 1, 1);
                }
            }

            // Refresh CTA Buttons, Version status & Included Actions Grid
            ref_cta();
            ref_actions();

            // Reset scroll to top on open
            detail_vscroll.vadjustment().set_value(0.0);

            install_local_inner.set_visible(false);
            back_btn_inner.set_visible(true);
            stack_inner.set_visible_child_name("detail");
        }
    });

    // =========================================================================
    // Page 4: Dedicated Category View (Matching User's Mockup)
    // =========================================================================
    let category_page_box = Box::new(Orientation::Vertical, 16);
    category_page_box.set_margin_top(16);
    category_page_box.set_margin_bottom(16);
    category_page_box.set_margin_start(20);
    category_page_box.set_margin_end(20);

    let cat_scrolled = ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .build();

    let cat_content_box = Box::new(Orientation::Vertical, 16);

    let cat_header_box = Box::new(Orientation::Vertical, 4);
    let cat_page_title = Label::new(Some("Category Plugins"));
    cat_page_title.add_css_class("title-1");
    cat_page_title.set_xalign(0.0);

    let cat_page_sub = Label::new(Some("Browse and install extensions in this category"));
    cat_page_sub.add_css_class("dim-label");
    cat_page_sub.set_xalign(0.0);

    cat_header_box.append(&cat_page_title);
    cat_header_box.append(&cat_page_sub);
    cat_content_box.append(&cat_header_box);

    // Sub-filter pills shown specifically inside "Icons & Wallpapers"
    let asset_filter_row = Box::new(Orientation::Horizontal, 8);
    asset_filter_row.set_visible(false);
    let active_asset_filter: Rc<Cell<&'static str>> = Rc::new(Cell::new("all"));
    let filter_defs = [
        ("all", "All"),
        ("global_icons", "Global Icons"),
        ("plugin_icons", "Plugin Icons"),
        ("wallpapers", "Wallpapers"),
    ];
    let mut filter_btns: Vec<(&'static str, Button)> = Vec::new();
    for (fid, flbl) in filter_defs {
        let fb = Button::with_label(flbl);
        fb.add_css_class("pill");
        if fid == "all" {
            fb.add_css_class("suggested-action");
        }
        asset_filter_row.append(&fb);
        filter_btns.push((fid, fb));
    }
    let filter_btns_rc = Rc::new(filter_btns);
    cat_content_box.append(&asset_filter_row);

    let cat_grid_cards = Grid::new();
    cat_grid_cards.set_column_spacing(12);
    cat_grid_cards.set_row_spacing(12);
    cat_grid_cards.set_column_homogeneous(true);
    cat_grid_cards.set_hexpand(true);
    cat_content_box.append(&cat_grid_cards);

    cat_scrolled.set_child(Some(&cat_content_box));
    category_page_box.append(&cat_scrolled);

    let open_category_page = {
        let stack_cat = stack.clone();
        let back_btn_cat = back_btn.clone();
        let install_local_cat = install_local_btn.clone();
        let win_title_cat = window.clone();
        let page_title_cat = cat_page_title.clone();
        let page_sub_cat = cat_page_sub.clone();
        let grid_cat = cat_grid_cards.clone();
        let catalog_copy = plugins_catalog.clone();
        let pm_cat = plugin_manager.clone();
        let on_inst_cat = on_plugin_installed.clone();
        let on_ref_hdr_cat = refresh_header_status.clone();
        let open_detail_cat = open_plugin_detail.clone();
        let last_page_cat = last_page.clone();
        let cur_cat_name = current_category_name.clone();
        let asset_row_cat = asset_filter_row.clone();
        let asset_filter_cat = active_asset_filter.clone();
        let filter_btns_cat = filter_btns_rc.clone();

        Rc::new(move |selected_category: &'static str| {
            let switched_cat = *cur_cat_name.borrow() != Some(selected_category);
            if switched_cat {
                asset_filter_cat.set("all");
                for (fid, fb) in filter_btns_cat.iter() {
                    if *fid == "all" {
                        fb.add_css_class("suggested-action");
                    } else {
                        fb.remove_css_class("suggested-action");
                    }
                }
            }
            *last_page_cat.borrow_mut() = "category";
            *cur_cat_name.borrow_mut() = Some(selected_category);
            let is_assets_cat = selected_category == "Icons & Wallpapers";
            asset_row_cat.set_visible(is_assets_cat);
            win_title_cat.set_title(Some(selected_category));
            if is_assets_cat {
                page_title_cat.set_text("Icons & Wallpapers");
                page_sub_cat.set_text(
                    "Download Global & Plugin-Exclusive Icon Themes and static or animated Wallpaper Packs",
                );
            } else {
                page_title_cat.set_text(&format!("{} Plugins", selected_category));
                page_sub_cat.set_text(&format!(
                    "Browse and install extensions in the {} category",
                    selected_category
                ));
            }

            // Clear previous grid items
            while let Some(child) = grid_cat.first_child() {
                grid_cat.remove(&child);
            }

            let cur_sub = asset_filter_cat.get();
            // Filter plugins matching this category (+ optional asset sub-filter)
            let cat_b = catalog_copy.borrow();
            let matching: Vec<&PluginInfo> = cat_b
                .iter()
                .filter(|item| {
                    let cat_ok = item
                        .category
                        .to_lowercase()
                        .contains(&selected_category.to_lowercase())
                        || (is_assets_cat && item.runtime.is_asset_pack());
                    if !cat_ok {
                        return false;
                    }
                    if !is_assets_cat {
                        return true;
                    }
                    match cur_sub {
                        "global_icons" => {
                            item.runtime == PluginRuntime::IconPack
                                && item.icon_scope.as_deref() != Some("plugin")
                        }
                        "plugin_icons" => {
                            item.runtime == PluginRuntime::IconPack
                                && item.icon_scope.as_deref() == Some("plugin")
                        }
                        "wallpapers" => item.runtime == PluginRuntime::WallpaperPack,
                        _ => true,
                    }
                })
                .collect();

            if matching.is_empty() {
                let empty_msg = if is_assets_cat {
                    "No packs found matching this filter yet."
                } else {
                    "No plugins found in this category."
                };
                let empty_lbl = Label::new(Some(empty_msg));
                empty_lbl.add_css_class("dim-label");
                empty_lbl.set_margin_top(20);
                grid_cat.attach(&empty_lbl, 0, 0, 2, 1);
            } else {
                for (idx, item) in matching.iter().enumerate() {
                    let is_installed = effective_installed_version(&pm_cat.borrow(), &item.id).is_some();
                    let card = create_catalog_card(
                        item,
                        is_installed,
                        open_detail_cat.clone(),
                        pm_cat.clone(),
                        on_inst_cat.clone(),
                        on_ref_hdr_cat.clone(),
                    );
                    let col = (idx % 2) as i32;
                    let row = (idx / 2) as i32;
                    grid_cat.attach(&card, col, row, 1, 1);
                }
            }

            back_btn_cat.set_visible(true);
            install_local_cat.set_visible(false);
            stack_cat.set_visible_child_name("category");
        })
    };

    for (fid, fb) in filter_btns_rc.iter() {
        let fid_c = *fid;
        let active_f = active_asset_filter.clone();
        let all_btns = filter_btns_rc.clone();
        let open_cat_f = open_category_page.clone();
        fb.connect_clicked(move |_| {
            active_f.set(fid_c);
            for (other_id, other_btn) in all_btns.iter() {
                if *other_id == fid_c {
                    other_btn.add_css_class("suggested-action");
                } else {
                    other_btn.remove_css_class("suggested-action");
                }
            }
            open_cat_f("Icons & Wallpapers");
        });
    }

    // Connect Back Button
    let navigate_back: Rc<dyn Fn()> = {
        let stack_back = stack.clone();
        let back_btn_clone = back_btn.clone();
        let install_local_clone = install_local_btn.clone();
        let window_title_back = window.clone();
        let last_page_back = last_page.clone();
        let cur_cat_back = current_category_name.clone();
        Rc::new(move || {
            let cur = stack_back.visible_child_name();
            let last = *last_page_back.borrow();

            if cur.as_deref() == Some("detail") && last == "category" {
                stack_back.set_visible_child_name("category");
                if let Some(cat) = *cur_cat_back.borrow() {
                    window_title_back.set_title(Some(cat));
                }
                *last_page_back.borrow_mut() = "main";
            } else {
                stack_back.set_visible_child_name("main");
                back_btn_clone.set_visible(false);
                install_local_clone.set_visible(true);
                window_title_back.set_title(Some("Plugin Store"));
                *last_page_back.borrow_mut() = "main";
            }
        })
    };
    {
        let nav_b = navigate_back.clone();
        back_btn.connect_clicked(move |_| {
            nav_b();
        });
    }

    // Connect "My Plugins" button
    let stack_my_plugins = stack.clone();
    let back_btn_my_plugins = back_btn.clone();
    let install_local_my_plugins = install_local_btn.clone();
    let window_title_my_plugins = window.clone();
    let render_inst_clone = render_installed_list.clone();
    let last_page_my_plugins = last_page.clone();

    my_plugins_btn.connect_clicked(move |_| {
        *last_page_my_plugins.borrow_mut() = "main";
        render_inst_clone();
        stack_my_plugins.set_visible_child_name("installed");
        back_btn_my_plugins.set_visible(true);
        install_local_my_plugins.set_visible(false);
        window_title_my_plugins.set_title(Some("Installed Plugins"));
    });

    // =========================================================================
    // Build Spotlight Carousel (Bazaar Style - 100% Full Artwork Banners)
    // =========================================================================
    let carousel = Carousel::new();
    carousel.set_spacing(12);
    carousel.set_allow_mouse_drag(true);
    carousel.set_allow_scroll_wheel(true);
    carousel.set_hexpand(true);
    carousel.set_size_request(-1, 105);

    scroll_content.append(&carousel);

    let dots = CarouselIndicatorDots::new();
    dots.set_carousel(Some(&carousel));
    dots.set_halign(gtk::Align::Center);
    dots.set_margin_top(4);
    dots.set_margin_bottom(6);
    scroll_content.append(&dots);

    let rebuild_spotlight: Rc<dyn Fn()> = {
        let car_r = carousel.clone();
        let prev_r = prev_btn.clone();
        let next_r = next_btn.clone();
        let dots_r = dots.clone();
        let cat_r = plugins_catalog.clone();
        let spot_r = spotlight_ids.clone();
        let open_det_r = open_plugin_detail.clone();
        let search_r = search_entry.clone();
        Rc::new(move || {
            while car_r.n_pages() > 0 {
                let page = car_r.nth_page(0);
                car_r.remove(&page);
            }
            let cat_b = cat_r.borrow();
            let spot_b = spot_r.borrow();
            let spotlight_plugins = resolve_spotlight_plugins(&cat_b, &spot_b);
            let spotlight_slides = build_spotlight_slides(&spotlight_plugins);
            for slide_items in spotlight_slides {
                let slide_box = Box::new(Orientation::Horizontal, 12);
                slide_box.set_hexpand(true);
                slide_box.set_homogeneous(true);
                slide_box.set_size_request(-1, 105);
                let card_count = slide_items.len();
                for item in slide_items {
                    let card = create_spotlight_card(item, open_det_r.clone());
                    slide_box.append(&card);
                }
                for _ in card_count..3 {
                    let spacer = Box::new(Orientation::Vertical, 0);
                    spacer.set_hexpand(true);
                    spacer.set_can_target(false);
                    slide_box.append(&spacer);
                }
                car_r.append(&slide_box);
            }
            let has_multiple_slides = car_r.n_pages() > 1;
            let searching = !search_r.text().trim().is_empty();
            prev_r.set_visible(has_multiple_slides && !searching);
            next_r.set_visible(has_multiple_slides && !searching);
            dots_r.set_visible(has_multiple_slides && !searching);
        })
    };
    rebuild_spotlight();

    // Carousel Navigation chevrons
    let car_clone1 = carousel.clone();
    prev_btn.connect_clicked(move |_| {
        let cur = car_clone1.position().round() as u32;
        if cur > 0 {
            let child = car_clone1.nth_page(cur - 1);
            car_clone1.scroll_to(&child, true);
        }
    });

    let car_clone2 = carousel.clone();
    next_btn.connect_clicked(move |_| {
        let cur = car_clone2.position().round() as u32;
        let total = car_clone2.n_pages();
        if cur + 1 < total {
            let child = car_clone2.nth_page(cur + 1);
            car_clone2.scroll_to(&child, true);
        }
    });

    // Automatic scrolling every 4.5 seconds (weakly bound & cleanly cancelled on window close)
    let car_auto = carousel.downgrade();
    let carousel_timer_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let timer_slot_tick = carousel_timer_id.clone();
    let src_id = glib::timeout_add_local(std::time::Duration::from_millis(4500), move || {
        let Some(car) = car_auto.upgrade() else {
            *timer_slot_tick.borrow_mut() = None;
            return glib::ControlFlow::Break;
        };
        if !car.is_mapped() {
            return glib::ControlFlow::Continue;
        }
        let total = car.n_pages();
        if total > 1 {
            let cur = car.position().round() as u32;
            let next_page = (cur + 1) % total;
            let child = car.nth_page(next_page);
            car.scroll_to(&child, true);
        }
        glib::ControlFlow::Continue
    });
    *carousel_timer_id.borrow_mut() = Some(src_id);

    // Cleanly stop timers & in-flight detail GIF animations when the Store window closes
    {
        let timer_close = carousel_timer_id.clone();
        let shots_gen_close = detail_shots_gen.clone();
        window.connect_close_request(move |_| {
            shots_gen_close.set(shots_gen_close.get().wrapping_add(1));
            if let Some(id) = timer_close.borrow_mut().take() {
                id.remove();
            }
            glib::Propagation::Proceed
        });
    }

    // =========================================================================
    // Centered Content Box for Categories and Popular Plugins (Locked within Red Box, 760px)
    // =========================================================================
    let center_clamp = Clamp::builder()
        .maximum_size(760)
        .tightening_threshold(760)
        .build();

    let center_content_box = Box::new(Orientation::Vertical, 18);
    center_content_box.set_hexpand(true);

    // 3. 3-Column x 2-Row Category Grid
    let cat_title = Label::new(Some("Categories"));
    cat_title.add_css_class("store-section-title");
    cat_title.set_xalign(0.0);
    center_content_box.append(&cat_title);

    let cat_grid = Grid::new();
    cat_grid.set_column_spacing(10);
    cat_grid.set_row_spacing(10);
    cat_grid.set_column_homogeneous(true);
    cat_grid.set_hexpand(true);

    let categories_def = [
        ("Utility", "tools-symbolic", 0, 0, 1),
        ("System", "preferences-system-symbolic", 1, 0, 1),
        ("Audio", "audio-volume-high-symbolic", 2, 0, 1),
        ("Streaming", "video-display-symbolic", 0, 1, 1),
        ("Productivity", "x-office-document-symbolic", 1, 1, 1),
        ("Developer", "utilities-terminal-symbolic", 2, 1, 1),
        ("Icons & Wallpapers", "applications-graphics-symbolic", 0, 2, 3),
    ];

    let mut cat_buttons = Vec::new();
    for (cat_name, icon_name, col, row, span) in categories_def {
        let btn = Button::new();
        btn.add_css_class("store-category-tile");

        let tile_box = Box::new(Orientation::Horizontal, 8);
        tile_box.set_halign(gtk::Align::Center);
        tile_box.set_valign(gtk::Align::Center);

        let icon = Image::from_icon_name(icon_name);
        icon.set_pixel_size(18);
        let label = Label::new(Some(cat_name));
        label.add_css_class("heading");

        tile_box.append(&icon);
        tile_box.append(&label);
        btn.set_child(Some(&tile_box));

        cat_grid.attach(&btn, col, row, span, 1);
        cat_buttons.push((cat_name, btn));
    }
    center_content_box.append(&cat_grid);

    // =========================================================================
    // 4. Popular Plugins Catalog
    // =========================================================================
    let pop_header_box = Box::new(Orientation::Vertical, 2);
    let plugins_title = Label::new(Some("Popular Plugins"));
    plugins_title.add_css_class("store-section-title");
    plugins_title.set_xalign(0.0);

    let plugins_sub = Label::new(Some("Trending and community favorite Stream Deck plugins"));
    plugins_sub.add_css_class("store-section-subtitle");
    plugins_sub.set_xalign(0.0);

    pop_header_box.append(&plugins_title);
    pop_header_box.append(&plugins_sub);
    center_content_box.append(&pop_header_box);

    let list_box = Box::new(Orientation::Vertical, 10);
    let empty_search_lbl = Label::new(None);
    empty_search_lbl.add_css_class("dim-label");
    empty_search_lbl.set_margin_top(18);
    empty_search_lbl.set_xalign(0.5);
    empty_search_lbl.set_visible(false);
    // (card widget, lowercase haystack spanning name, description, author, category, tags, actions)
    let catalog_items_rc: Rc<RefCell<Vec<(Box, String)>>> = Rc::new(RefCell::new(Vec::new()));

    let filter_catalog = {
        let items = catalog_items_rc.clone();
        let search_ent = search_entry.clone();
        let spot_hdr = spotlight_header.clone();
        let car_f = carousel.clone();
        let dots_f = dots.clone();
        let prev_f = prev_btn.clone();
        let next_f = next_btn.clone();
        let cat_t = cat_title.clone();
        let cat_g = cat_grid.clone();
        let pop_t = plugins_title.clone();
        let pop_s = plugins_sub.clone();
        let empty_l = empty_search_lbl.clone();
        Rc::new(move || {
            let raw_q = search_ent.text().to_string();
            let query = raw_q.trim().to_lowercase();
            let searching = !query.is_empty();

            let multi_slides = car_f.n_pages() > 1;
            spot_hdr.set_visible(!searching);
            car_f.set_visible(!searching);
            dots_f.set_visible(!searching && multi_slides);
            prev_f.set_visible(!searching && multi_slides);
            next_f.set_visible(!searching && multi_slides);
            cat_t.set_visible(!searching);
            cat_g.set_visible(!searching);

            let mut matched = 0usize;
            for (card, haystack) in items.borrow().iter() {
                let matches = !searching || haystack.contains(&query);
                card.set_visible(matches);
                if matches {
                    matched += 1;
                }
            }

            if searching {
                pop_t.set_text(&format!("Search Results ({matched})"));
                pop_s.set_text(&format!("Matching plugins for \"{}\"", raw_q.trim()));
                if matched == 0 {
                    empty_l.set_text(&format!("No plugins matched \"{}\".", raw_q.trim()));
                    empty_l.set_visible(true);
                } else {
                    empty_l.set_visible(false);
                }
            } else {
                pop_t.set_text("Popular Plugins");
                pop_s.set_text("Trending and community favorite Stream Deck plugins");
                empty_l.set_visible(false);
            }
        })
    };

    let rebuild_main_catalog: Rc<dyn Fn()> = {
        let lb = list_box.clone();
        let items_store = catalog_items_rc.clone();
        let cat_data = plugins_catalog.clone();
        let pm_cat_main = plugin_manager.clone();
        let open_det = open_plugin_detail.clone();
        let on_inst = on_plugin_installed.clone();
        let ref_hdr = refresh_header_status.clone();
        let filt = filter_catalog.clone();
        Rc::new(move || {
            while let Some(child) = lb.first_child() {
                lb.remove(&child);
            }
            let mut new_items = Vec::new();
            let cat_b = cat_data.borrow();
            for item in cat_b.iter() {
                let is_installed = effective_installed_version(&pm_cat_main.borrow(), &item.id).is_some();
                let card = create_catalog_card(
                    item,
                    is_installed,
                    open_det.clone(),
                    pm_cat_main.clone(),
                    on_inst.clone(),
                    ref_hdr.clone(),
                );
                lb.append(&card);
                let mut hay = String::with_capacity(256);
                hay.push_str(&item.name.to_lowercase());
                hay.push(' ');
                hay.push_str(&item.author.to_lowercase());
                hay.push(' ');
                hay.push_str(&item.category.to_lowercase());
                hay.push(' ');
                hay.push_str(&item.short_description.to_lowercase());
                hay.push(' ');
                hay.push_str(&item.description.to_lowercase());
                for t in &item.tags {
                    hay.push(' ');
                    hay.push_str(&t.to_lowercase());
                }
                for a in &item.actions {
                    hay.push(' ');
                    hay.push_str(&a.name.to_lowercase());
                }
                new_items.push((card, hay));
            }
            *items_store.borrow_mut() = new_items;
            filt();
        })
    };
    *refresh_main_catalog_cell.borrow_mut() = Some(rebuild_main_catalog.clone());
    rebuild_main_catalog();

    center_content_box.append(&list_box);
    center_content_box.append(&empty_search_lbl);
    center_clamp.set_child(Some(&center_content_box));
    scroll_content.append(&center_clamp);

    // Fetch live marketplace catalog + missing icons/thumbnails off-thread so the window opens instantaneously
    {
        let (tx, rx) = async_channel::bounded::<Option<MarketplaceCatalog>>(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(fetch_fresh_marketplace_catalog());
        });
        let win_weak = window.downgrade();
        let cat_async = plugins_catalog.clone();
        let spot_async = spotlight_ids.clone();
        let rebuild_spot_async = rebuild_spotlight.clone();
        let rebuild_main_async = rebuild_main_catalog.clone();
        let ref_hdr_async = refresh_header_status.clone();
        let render_inst_async = render_installed_list.clone();
        let open_cat_async = open_category_page.clone();
        let cur_cat_async = current_category_name.clone();
        let cur_detail_async = current_detail_plugin.clone();
        let open_detail_async = open_plugin_detail.clone();
        let stack_async = stack.clone();
        let pm_updates_async = plugin_manager.clone();
        let on_updates_async = on_updates_changed.clone();
        glib::spawn_future_local(async move {
            if let Ok(Some(fresh)) = rx.recv().await {
                if let Some(ref cb) = on_updates_async {
                    cb(check_cached_plugin_updates(&pm_updates_async.borrow()));
                }
                if win_weak.upgrade().is_none() {
                    return;
                }
                *cat_async.borrow_mut() = fresh.plugins;
                *spot_async.borrow_mut() = fresh.spotlight_ids;
                rebuild_spot_async();
                rebuild_main_async();
                ref_hdr_async();
                match stack_async.visible_child_name().as_deref() {
                    Some("installed") => render_inst_async(),
                    Some("category") => {
                        if let Some(c) = *cur_cat_async.borrow() {
                            open_cat_async(c);
                        }
                    }
                    Some("detail") => {
                        let refresh_target = cur_detail_async.borrow().as_ref().and_then(|cur| {
                            cat_async.borrow().iter().find(|p| p.id == cur.id).and_then(|fresh_p| {
                                let changed = fresh_p.icon != cur.icon
                                    || fresh_p.thumbnail != cur.thumbnail
                                    || fresh_p.version != cur.version
                                    || fresh_p.screenshots != cur.screenshots;
                                if changed {
                                    Some(fresh_p.clone())
                                } else {
                                    None
                                }
                            })
                        });
                        if let Some(updated) = refresh_target {
                            open_detail_async(updated);
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    // Store keyboard shortcuts: Escape / Alt+Left navigates back (or clears search / closes Store)
    {
        let key_ctrl = gtk::EventControllerKey::new();
        let stack_k = stack.clone();
        let nav_k = navigate_back.clone();
        let search_k = search_entry.clone();
        let win_k = window.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            let is_alt_left = key == gtk::gdk::Key::Left && mods.contains(gtk::gdk::ModifierType::ALT_MASK);
            if is_alt_left {
                if stack_k.visible_child_name().as_deref() != Some("main") {
                    nav_k();
                    return glib::Propagation::Stop;
                }
            } else if key == gtk::gdk::Key::Escape {
                if stack_k.visible_child_name().as_deref() != Some("main") {
                    nav_k();
                    return glib::Propagation::Stop;
                } else if !search_k.text().is_empty() {
                    search_k.set_text("");
                    return glib::Propagation::Stop;
                } else {
                    win_k.close();
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key_ctrl);
    }

    for (cat_name, btn) in cat_buttons {
        let open_cat = open_category_page.clone();
        btn.connect_clicked(move |_| {
            open_cat(cat_name);
        });
    }

    let filter_for_search = filter_catalog.clone();
    search_entry.connect_search_changed(move |_| {
        filter_for_search();
    });

    scrolled.set_child(Some(&scroll_content));
    main_content_box.append(&scrolled);

    // Add Main Page, Detail Page, Installed Plugins Page, and Category Page to Stack
    stack.add_named(&main_content_box, Some("main"));
    stack.add_named(&detail_page_box, Some("detail"));
    stack.add_named(&installed_page_box, Some("installed"));
    stack.add_named(&category_page_box, Some("category"));
    if let Some(init_cat) = initial_category {
        open_category_page(init_cat);
    } else {
        stack.set_visible_child_name("main");
    }

    toolbar_view.set_content(Some(&stack));
    window.set_content(Some(&toolbar_view));

    // Handle "Install from ZIP (.zip)..." dialog
    {
        let pm_zip = plugin_manager.clone();
        let on_installed_zip = on_plugin_installed.clone();
        let ref_hdr_zip = refresh_header_status.clone();
        let ref_cat_zip = refresh_main_catalog_cell.clone();
        let window_zip = window.clone();
        let popover_zip = install_local_popover.clone();
        let menu_btn_zip = install_local_btn.clone();
        let my_plugins_zip = my_plugins_btn.clone();

        install_zip_btn.connect_clicked(move |_| {
            popover_zip.popdown();
            let dialog = FileDialog::builder()
                .title("Select Plugin Archive (.zip)")
                .build();

            let filter = gtk::FileFilter::new();
            filter.set_name(Some("Plugin ZIP Archives (*.zip)"));
            filter.add_mime_type("application/zip");
            filter.add_mime_type("application/x-zip-compressed");
            filter.add_pattern("*.zip");
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            dialog.set_filters(Some(&filters));

            let pm_inner = pm_zip.clone();
            let cb_inner = on_installed_zip.clone();
            let ref_hdr_in = ref_hdr_zip.clone();
            let ref_cat_in = ref_cat_zip.clone();
            let win_in = window_zip.clone();
            let btn_in = menu_btn_zip.clone();
            let my_plugins_in = my_plugins_zip.clone();

            dialog.open(Some(&window_zip), Option::<&gio::Cancellable>::None, move |result| {
                if let Ok(file) = result {
                    if let Some(path) = file.path() {
                        btn_in.set_sensitive(false);
                        btn_in.set_label("Installing...");

                        let p_dir = pm_inner.borrow().plugins_dir.clone();
                        let (tx, rx) = async_channel::bounded::<Result<crate::core::plugin_manager::InstalledPluginSummary, String>>(1);
                        std::thread::spawn(move || {
                            let res = PluginManager::extract_plugin_zip(&p_dir, &path);
                            let _ = tx.send_blocking(res);
                        });

                        let pm_done = pm_inner.clone();
                        let cb_done = cb_inner.clone();
                        let ref_hdr_done = ref_hdr_in.clone();
                        let ref_cat_done = ref_cat_in.clone();
                        let win_done = win_in.clone();
                        let btn_done = btn_in.clone();
                        let my_plugins_done = my_plugins_in.clone();

                        glib::spawn_future_local(async move {
                            if let Ok(res) = rx.recv().await {
                                btn_done.set_label("Install Local");
                                btn_done.set_sensitive(true);
                                match res {
                                    Ok(summary) => {
                                        pm_done.borrow_mut().rescan_plugins();
                                        cb_done();
                                        ref_hdr_done();
                                        if let Some(ref rc) = *ref_cat_done.borrow() {
                                            rc();
                                        }
                                        show_plugin_installed_dialog(&win_done, &summary, my_plugins_done.clone());
                                    }
                                    Err(err) => {
                                        tracing::error!("Failed to install plugin from ZIP: {err}");
                                        show_plugin_install_error_dialog(&win_done, "ZIP Installation Failed", &err);
                                    }
                                }
                            }
                        });
                    }
                }
            });
        });
    }

    // Handle "Install from Folder..." dialog (runs copy + install hook off the GTK main thread)
    {
        let pm_local = plugin_manager.clone();
        let on_installed_local = on_plugin_installed.clone();
        let ref_hdr_local = refresh_header_status.clone();
        let ref_cat_local = refresh_main_catalog_cell.clone();
        let window_ref = window.clone();
        let popover_folder = install_local_popover.clone();
        let menu_btn_folder = install_local_btn.clone();
        let my_plugins_folder = my_plugins_btn.clone();

        install_folder_btn.connect_clicked(move |_| {
            popover_folder.popdown();
            let dialog = FileDialog::builder()
                .title("Select Plugin Folder (containing manifest.json)")
                .build();

            let pm_inner = pm_local.clone();
            let cb_inner = on_installed_local.clone();
            let ref_hdr_in = ref_hdr_local.clone();
            let ref_cat_in = ref_cat_local.clone();
            let win_in = window_ref.clone();
            let btn_in = menu_btn_folder.clone();
            let my_plugins_in = my_plugins_folder.clone();
            dialog.select_folder(Some(&window_ref), Option::<&gio::Cancellable>::None, move |result| {
                if let Ok(file) = result {
                    if let Some(path) = file.path() {
                        btn_in.set_sensitive(false);
                        btn_in.set_label("Installing...");

                        let p_dir = pm_inner.borrow().plugins_dir.clone();
                        let (tx, rx) = async_channel::bounded::<Result<crate::core::plugin_manager::InstalledPluginSummary, String>>(1);
                        std::thread::spawn(move || {
                            let res = PluginManager::copy_plugin_from_dir(&p_dir, &path);
                            let _ = tx.send_blocking(res);
                        });

                        let pm_done = pm_inner.clone();
                        let cb_done = cb_inner.clone();
                        let ref_hdr_done = ref_hdr_in.clone();
                        let ref_cat_done = ref_cat_in.clone();
                        let win_done = win_in.clone();
                        let btn_done = btn_in.clone();
                        let my_plugins_done = my_plugins_in.clone();

                        glib::spawn_future_local(async move {
                            if let Ok(res) = rx.recv().await {
                                btn_done.set_label("Install Local");
                                btn_done.set_sensitive(true);
                                match res {
                                    Ok(summary) => {
                                        pm_done.borrow_mut().rescan_plugins();
                                        cb_done();
                                        ref_hdr_done();
                                        if let Some(ref rc) = *ref_cat_done.borrow() {
                                            rc();
                                        }
                                        show_plugin_installed_dialog(&win_done, &summary, my_plugins_done.clone());
                                    }
                                    Err(err) => {
                                        tracing::error!("Failed to install plugin from folder: {err}");
                                        show_plugin_install_error_dialog(&win_done, "Folder Installation Failed", &err);
                                    }
                                }
                            }
                        });
                    }
                }
            });
        });
    }

    window
}

const STORE_SCREENSHOT_MAX_COLS: usize = 3;

/// Computes `(column, row, column_homogeneous)` for the detail screenshots `gtk::Grid`.
/// Caps columns at `STORE_SCREENSHOT_MAX_COLS` (3) so 4-6 screenshots wrap cleanly onto a
/// second row without stretching the fixed 940px Store modal horizontally.
fn screenshot_grid_layout(total: usize, idx: usize) -> (i32, i32, bool) {
    let cols = total.clamp(1, STORE_SCREENSHOT_MAX_COLS);
    ((idx % cols) as i32, (idx / cols) as i32, total >= 2)
}

fn cache_ext_for_url(url: &str) -> &'static str {
    let clean = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    if clean.ends_with(".gif") {
        "gif"
    } else if clean.ends_with(".webp") {
        "webp"
    } else if clean.ends_with(".svg") {
        "svg"
    } else if clean.ends_with(".jpg") || clean.ends_with(".jpeg") {
        "jpg"
    } else {
        "png"
    }
}

/// Generates a deterministic cache filename hashed by both `url` and `version` so Store
/// icons and Spotlight thumbnails automatically refresh whenever either the URL or plugin
/// version changes.
fn market_asset_cache_filename(prefix: &str, url: &str, version: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    0u8.hash(&mut h);
    version.hash(&mut h);
    let hash = h.finish() as u32;
    let ext = cache_ext_for_url(url);
    format!("{prefix}_{hash:08x}.{ext}")
}

fn prune_stale_cached_assets(dir: &Path, prefix: &str, keep_name: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let prefix_underscore = format!("{prefix}_");
    let legacy_prefix = format!("{prefix}.");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str == keep_name {
            continue;
        }
        if name_str.starts_with(&prefix_underscore) || name_str.starts_with(&legacy_prefix) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn resolve_cached_market_asset(
    per_plugin_cache: &Path,
    legacy_file: &Path,
    prefix: &str,
    url: &str,
    version: &str,
    download_missing: bool,
) -> Option<PathBuf> {
    let hashed_name = market_asset_cache_filename(prefix, url, version);
    let hashed_path = per_plugin_cache.join(&hashed_name);
    if download_missing && !hashed_path.exists() {
        let _ = download_file_atomic(url, &hashed_path, 5);
    }
    if hashed_path.exists() {
        if download_missing {
            prune_stale_cached_assets(per_plugin_cache, prefix, &hashed_name);
        }
        return Some(hashed_path);
    }
    // Non-blocking first-paint or offline fallback to any previously cached static asset
    let fallback_static = per_plugin_cache.join(format!("{prefix}.png"));
    if fallback_static.exists() {
        return Some(fallback_static);
    }
    if legacy_file.exists() {
        return Some(legacy_file.to_path_buf());
    }
    None
}

fn screenshot_cache_filename(idx: usize, url: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    let url_hash = h.finish() as u32;
    let ext = cache_ext_for_url(url);
    format!("shot_{idx}_{url_hash:08x}.{ext}")
}

fn is_gif_file(path: &Path) -> bool {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gif"))
        .unwrap_or(false)
    {
        return true;
    }
    if let Ok(mut f) = std::fs::File::open(path) {
        use std::io::Read;
        let mut hdr = [0u8; 6];
        if f.read_exact(&mut hdr).is_ok() {
            return &hdr == b"GIF87a" || &hdr == b"GIF89a";
        }
    }
    false
}

/// Loads a Store screenshot into a GTK4 `Picture`. Static images load directly via `set_file`,
/// while animated `.gif` screenshots decode off-thread and animate smoothly while mapped,
/// automatically stopping and freeing their timer when unparented, replaced, or closed.
fn attach_store_screenshot(
    pic: &Picture,
    path: &Path,
    max_w: u32,
    max_h: u32,
    timer_slot: Option<Rc<RefCell<Option<glib::SourceId>>>>,
    gen_guard: Option<(Rc<Cell<u64>>, u64)>,
) {
    if let Some(ref slot) = timer_slot {
        if let Some(old_id) = slot.borrow_mut().take() {
            old_id.remove();
        }
    }

    let file = gtk::gio::File::for_path(path);
    pic.set_file(Some(&file));

    if !is_gif_file(path) {
        return;
    }

    let path_owned = path.to_path_buf();
    let (tx, rx) = async_channel::bounded::<Vec<(Vec<u8>, u32, u32, u32)>>(1);
    std::thread::spawn(move || {
        use image::AnimationDecoder;
        let Ok(file) = std::fs::File::open(&path_owned) else {
            return;
        };
        let Ok(decoder) = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(file)) else {
            return;
        };
        let mut frames_out = Vec::new();
        for frame_res in decoder.into_frames().take(120) {
            let Ok(frame) = frame_res else {
                break;
            };
            let (num, denom) = frame.delay().numer_denom_ms();
            let delay_ms = if denom == 0 {
                num.max(50)
            } else {
                (num / denom).max(50)
            };
            let rgba = frame.into_buffer();
            let (sw, sh) = rgba.dimensions();
            if sw == 0 || sh == 0 {
                continue;
            }
            let (buf, fw, fh) = if sw > max_w || sh > max_h {
                let scale = (max_w as f32 / sw as f32).min(max_h as f32 / sh as f32);
                let nw = ((sw as f32 * scale).round() as u32).max(1);
                let nh = ((sh as f32 * scale).round() as u32).max(1);
                let resized = image::imageops::resize(
                    &rgba,
                    nw,
                    nh,
                    image::imageops::FilterType::Triangle,
                );
                (resized.into_raw(), nw, nh)
            } else {
                (rgba.into_raw(), sw, sh)
            };
            frames_out.push((buf, fw, fh, delay_ms));
        }
        if frames_out.len() > 1 {
            let _ = tx.send_blocking(frames_out);
        }
    });

    let pic_anim = pic.clone();
    glib::spawn_future_local(async move {
        let Ok(decoded) = rx.recv().await else {
            return;
        };
        if let Some((ref g_cell, expected)) = gen_guard {
            if g_cell.get() != expected {
                return;
            }
        }
        if pic_anim.parent().is_none() || decoded.len() <= 1 {
            return;
        }
        let textures: Vec<(gtk::gdk::Texture, u32)> = decoded
            .into_iter()
            .map(|(buf, w, h, delay)| {
                let bytes = glib::Bytes::from_owned(buf);
                let tex: gtk::gdk::Texture = gtk::gdk::MemoryTexture::new(
                    w as i32,
                    h as i32,
                    gtk::gdk::MemoryFormat::R8g8b8a8,
                    &bytes,
                    (w * 4) as usize,
                )
                .upcast();
                (tex, delay)
            })
            .collect();
        let delay = textures[0].1.max(50);
        let frames_rc = Rc::new(textures);
        let idx_cell = Rc::new(Cell::new(0usize));
        pic_anim.set_paintable(Some(&frames_rc[0].0));

        let timer_slot_tick = timer_slot.clone();
        let gen_tick = gen_guard.clone();
        let src_id = glib::timeout_add_local(
            std::time::Duration::from_millis(delay as u64),
            move || {
                if let Some((ref g_cell, expected)) = gen_tick {
                    if g_cell.get() != expected {
                        if let Some(ref s) = timer_slot_tick {
                            *s.borrow_mut() = None;
                        }
                        return glib::ControlFlow::Break;
                    }
                }
                if pic_anim.parent().is_none() {
                    if let Some(ref s) = timer_slot_tick {
                        *s.borrow_mut() = None;
                    }
                    return glib::ControlFlow::Break;
                }
                if !pic_anim.is_mapped() {
                    return glib::ControlFlow::Continue;
                }
                let next = (idx_cell.get() + 1) % frames_rc.len();
                idx_cell.set(next);
                pic_anim.set_paintable(Some(&frames_rc[next].0));
                glib::ControlFlow::Continue
            },
        );
        if let Some(ref slot) = timer_slot {
            if let Some(old_id) = slot.borrow_mut().replace(src_id) {
                old_id.remove();
            }
        }
    });
}

fn show_screenshot_lightbox(
    parent: &Window,
    plugin_name: &str,
    items: Vec<(PathBuf, String)>,
    start_idx: usize,
) {
    let dialog = adw::Dialog::builder()
        .content_width(820)
        .content_height(560)
        .can_close(true)
        .build();

    let root = Box::new(Orientation::Vertical, 12);
    root.add_css_class("store-lightbox-root");

    let hdr = Box::new(Orientation::Horizontal, 10);
    let title_lbl = Label::new(None);
    title_lbl.add_css_class("heading");
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);

    let counter_lbl = Label::new(None);
    counter_lbl.add_css_class("dim-label");

    let close_btn = Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("flat");
    close_btn.add_css_class("circular");
    let dlg_close = dialog.clone();
    close_btn.connect_clicked(move |_| {
        dlg_close.close();
    });

    hdr.append(&title_lbl);
    hdr.append(&counter_lbl);
    hdr.append(&close_btn);
    root.append(&hdr);

    let frame = Box::new(Orientation::Vertical, 0);
    frame.add_css_class("store-lightbox-frame");
    frame.set_vexpand(true);
    frame.set_hexpand(true);
    frame.set_overflow(gtk::Overflow::Hidden);

    let pic = Picture::new();
    pic.set_can_shrink(true);
    pic.set_content_fit(gtk::ContentFit::Contain);
    pic.set_hexpand(true);
    pic.set_vexpand(true);
    pic.set_margin_top(12);
    pic.set_margin_bottom(12);
    pic.set_margin_start(12);
    pic.set_margin_end(12);
    frame.append(&pic);
    root.append(&frame);

    let nav_row = Box::new(Orientation::Horizontal, 10);
    nav_row.set_halign(gtk::Align::Center);
    let prev_btn = Button::from_icon_name("go-previous-symbolic");
    prev_btn.add_css_class("install-secondary-btn");
    let next_btn = Button::from_icon_name("go-next-symbolic");
    next_btn.add_css_class("install-secondary-btn");
    nav_row.append(&prev_btn);
    nav_row.append(&next_btn);
    nav_row.set_visible(items.len() > 1);
    root.append(&nav_row);

    let cur_idx = Rc::new(std::cell::Cell::new(start_idx));
    let items_rc = Rc::new(items);
    let pname = plugin_name.to_string();
    let active_anim: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let slide_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));

    let render_slide: Rc<dyn Fn()> = {
        let idx_ref = cur_idx.clone();
        let items_ref = items_rc.clone();
        let pic_ref = pic.clone();
        let title_ref = title_lbl.clone();
        let cnt_ref = counter_lbl.clone();
        let prev_ref = prev_btn.clone();
        let next_ref = next_btn.clone();
        let anim_ref = active_anim.clone();
        let gen_ref = slide_gen.clone();
        Rc::new(move || {
            let i = idx_ref.get();
            if let Some((path, cap)) = items_ref.get(i) {
                let g = gen_ref.get().wrapping_add(1);
                gen_ref.set(g);
                attach_store_screenshot(
                    &pic_ref,
                    path,
                    960,
                    540,
                    Some(anim_ref.clone()),
                    Some((gen_ref.clone(), g)),
                );
                title_ref.set_text(&format!("{pname} — {cap}"));
                cnt_ref.set_text(&format!("{} / {}", i + 1, items_ref.len()));
                prev_ref.set_sensitive(i > 0);
                next_ref.set_sensitive(i + 1 < items_ref.len());
            }
        })
    };

    {
        let anim_close = active_anim.clone();
        let gen_close = slide_gen.clone();
        dialog.connect_closed(move |_| {
            gen_close.set(gen_close.get().wrapping_add(1));
            if let Some(src_id) = anim_close.borrow_mut().take() {
                src_id.remove();
            }
        });
    }

    {
        let idx_p = cur_idx.clone();
        let ren_p = render_slide.clone();
        prev_btn.connect_clicked(move |_| {
            let i = idx_p.get();
            if i > 0 {
                idx_p.set(i - 1);
                ren_p();
            }
        });
    }
    {
        let idx_n = cur_idx.clone();
        let total = items_rc.len();
        let ren_n = render_slide.clone();
        next_btn.connect_clicked(move |_| {
            let i = idx_n.get();
            if i + 1 < total {
                idx_n.set(i + 1);
                ren_n();
            }
        });
    }

    // Left / Right keyboard navigation inside screenshot lightbox
    {
        let key_ctrl = gtk::EventControllerKey::new();
        let idx_k = cur_idx.clone();
        let total_k = items_rc.len();
        let ren_k = render_slide.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Left {
                let i = idx_k.get();
                if i > 0 {
                    idx_k.set(i - 1);
                    ren_k();
                }
                return glib::Propagation::Stop;
            } else if key == gtk::gdk::Key::Right {
                let i = idx_k.get();
                if i + 1 < total_k {
                    idx_k.set(i + 1);
                    ren_k();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        root.add_controller(key_ctrl);
    }

    render_slide();
    dialog.set_child(Some(&root));
    dialog.present(Some(parent));
}

fn show_plugin_installed_dialog(
    parent: &Window,
    summary: &crate::core::plugin_manager::InstalledPluginSummary,
    my_plugins_btn: Button,
) {
    let dialog = adw::Dialog::builder()
        .content_width(400)
        .can_close(true)
        .build();

    let root = Box::new(Orientation::Vertical, 14);
    root.add_css_class("install-result-root");
    root.set_halign(gtk::Align::Fill);

    // Top Hero: Plugin thumbnail with green verified checkmark OR green glow checkmark badge
    let hero_has_thumb = summary
        .thumbnail_path
        .as_deref()
        .filter(|p| std::path::Path::new(p).exists())
        .and_then(|p| crate::ui::canvas::create_rounded_texture(p, 168, 78, 12.0, true));

    if let Some(tex) = hero_has_thumb {
        let ov = gtk::Overlay::new();
        ov.set_halign(gtk::Align::Center);
        let pic = Picture::new();
        pic.set_paintable(Some(&tex));
        pic.set_size_request(168, 78);
        pic.set_content_fit(gtk::ContentFit::Contain);
        ov.set_child(Some(&pic));

        let badge = Box::new(Orientation::Horizontal, 0);
        badge.add_css_class("install-thumb-badge");
        badge.set_halign(gtk::Align::End);
        badge.set_valign(gtk::Align::End);
        let chk = Image::from_icon_name("object-select-symbolic");
        chk.set_pixel_size(14);
        chk.set_halign(gtk::Align::Center);
        chk.set_valign(gtk::Align::Center);
        chk.set_hexpand(true);
        chk.set_vexpand(true);
        badge.append(&chk);
        ov.add_overlay(&badge);
        root.append(&ov);
    } else {
        let badge = Box::new(Orientation::Horizontal, 0);
        badge.add_css_class("install-badge-success");
        badge.set_halign(gtk::Align::Center);
        let chk = Image::from_icon_name("object-select-symbolic");
        chk.set_pixel_size(26);
        chk.set_halign(gtk::Align::Center);
        chk.set_valign(gtk::Align::Center);
        chk.set_hexpand(true);
        chk.set_vexpand(true);
        badge.append(&chk);
        root.append(&badge);
    }

    // Title & Subtitle
    let header_box = Box::new(Orientation::Vertical, 4);
    let heading = Label::new(Some("Plugin Installed"));
    heading.add_css_class("title-2");
    heading.set_halign(gtk::Align::Center);

    let subtitle = Label::new(Some("Actions are ready to drag & drop from the sidebar."));
    subtitle.add_css_class("dim-label");
    subtitle.set_halign(gtk::Align::Center);
    subtitle.set_wrap(true);
    subtitle.set_justify(gtk::Justification::Center);

    header_box.append(&heading);
    header_box.append(&subtitle);
    root.append(&header_box);

    // Midnight Summary Card
    let card = Box::new(Orientation::Vertical, 6);
    card.add_css_class("install-plugin-card");

    let top_row = Box::new(Orientation::Horizontal, 8);
    let name_lbl = Label::new(Some(&summary.name));
    name_lbl.add_css_class("heading");
    name_lbl.set_hexpand(true);
    name_lbl.set_xalign(0.0);
    name_lbl.set_wrap(true);

    let ver_str = if summary.version.starts_with('v') {
        summary.version.clone()
    } else {
        format!("v{}", summary.version)
    };
    let ver_pill = Label::new(Some(&ver_str));
    ver_pill.add_css_class("install-version-pill");
    ver_pill.set_valign(gtk::Align::Center);

    top_row.append(&name_lbl);
    top_row.append(&ver_pill);
    card.append(&top_row);

    let meta_text = if !summary.author.is_empty() {
        format!("by {} • {}", summary.author, summary.id)
    } else {
        summary.id.clone()
    };
    let meta_lbl = Label::new(Some(&meta_text));
    meta_lbl.add_css_class("dim-label");
    meta_lbl.set_xalign(0.0);
    meta_lbl.set_ellipsize(pango::EllipsizeMode::End);
    card.append(&meta_lbl);

    root.append(&card);

    // Bottom Action Buttons
    let btn_row = Box::new(Orientation::Horizontal, 10);
    btn_row.set_homogeneous(true);
    btn_row.set_margin_top(4);

    let view_btn = Button::with_label("My Plugins");
    view_btn.add_css_class("install-secondary-btn");

    let done_btn = Button::with_label("Done");
    done_btn.add_css_class("install-primary-btn");

    let dlg_view = dialog.clone();
    view_btn.connect_clicked(move |_| {
        dlg_view.close();
        my_plugins_btn.emit_clicked();
    });

    let dlg_done = dialog.clone();
    done_btn.connect_clicked(move |_| {
        dlg_done.close();
    });

    btn_row.append(&view_btn);
    btn_row.append(&done_btn);
    root.append(&btn_row);

    dialog.set_child(Some(&root));
    dialog.present(Some(parent));
}

fn show_plugin_install_error_dialog(parent: &Window, title: &str, err: &str) {
    let dialog = adw::Dialog::builder()
        .content_width(390)
        .can_close(true)
        .build();

    let root = Box::new(Orientation::Vertical, 14);
    root.add_css_class("install-result-root");

    let badge = Box::new(Orientation::Horizontal, 0);
    badge.add_css_class("install-badge-error");
    badge.set_halign(gtk::Align::Center);
    let icon = Image::from_icon_name("dialog-error-symbolic");
    icon.set_pixel_size(26);
    icon.set_halign(gtk::Align::Center);
    icon.set_valign(gtk::Align::Center);
    icon.set_hexpand(true);
    icon.set_vexpand(true);
    badge.append(&icon);
    root.append(&badge);

    let heading = Label::new(Some(title));
    heading.add_css_class("title-2");
    heading.set_halign(gtk::Align::Center);
    root.append(&heading);

    let card = Box::new(Orientation::Vertical, 4);
    card.add_css_class("install-plugin-card");
    let err_lbl = Label::new(Some(err));
    err_lbl.set_wrap(true);
    err_lbl.set_xalign(0.0);
    card.append(&err_lbl);
    root.append(&card);

    let close_btn = Button::with_label("Close");
    close_btn.add_css_class("install-secondary-btn");
    close_btn.set_margin_top(4);
    let dlg_close = dialog.clone();
    close_btn.connect_clicked(move |_| {
        dlg_close.close();
    });
    root.append(&close_btn);

    dialog.set_child(Some(&root));
    dialog.present(Some(parent));
}

// =========================================================================
// Spotlight Card Builder: 100% Full Artwork Banner (NO Bottom Bar/Name)
// Strictly locked to 1168:420 (~2.78:1) aspect ratio with ContentFit::Cover
// =========================================================================
fn create_spotlight_card(
    item: &PluginInfo,
    on_click_detail: Rc<dyn Fn(PluginInfo)>,
) -> gtk::AspectFrame {
    let frame = gtk::AspectFrame::new(0.5, 0.5, 1168.0 / 420.0, false);
    frame.set_hexpand(true);
    frame.set_vexpand(false);
    frame.set_valign(gtk::Align::Center);

    let card = Box::new(Orientation::Vertical, 0);
    card.add_css_class("store-spotlight-card");
    card.set_hexpand(true);
    card.set_vexpand(true);
    card.set_overflow(gtk::Overflow::Hidden);
    card.set_cursor_from_name(Some("pointer"));

    let mut has_real_thumb = false;
    let thumb_pic = Picture::new();
    thumb_pic.set_can_shrink(true);
    thumb_pic.set_content_fit(gtk::ContentFit::Cover);
    thumb_pic.set_hexpand(true);
    thumb_pic.set_vexpand(true);
    thumb_pic.add_css_class("store-spotlight-thumbnail");

    if let Some(ref path) = item.thumbnail {
        if std::path::Path::new(path).exists() {
            let file = gtk::gio::File::for_path(path);
            thumb_pic.set_file(Some(&file));
            has_real_thumb = true;
        }
    }

    if has_real_thumb {
        card.append(&thumb_pic);
    } else {
        let fallback_box = Box::new(Orientation::Vertical, 0);
        fallback_box.add_css_class("thumb-banner-fallback");
        fallback_box.add_css_class(&item.fallback_grad);
        fallback_box.set_hexpand(true);
        fallback_box.set_vexpand(true);

        let icon_preview = Image::from_icon_name(if item.is_file_icon { "system-run-symbolic" } else { &item.icon });
        icon_preview.set_pixel_size(42);
        icon_preview.set_halign(gtk::Align::Center);
        icon_preview.set_valign(gtk::Align::Center);
        icon_preview.set_vexpand(true);
        fallback_box.append(&icon_preview);

        card.append(&fallback_box);
    }

    // Make entire spotlight banner clickable to navigate to Detail Page
    let click_gesture = GestureClick::new();
    let item_clone = item.clone();
    let on_detail_clone = on_click_detail.clone();
    click_gesture.connect_pressed(move |_, _, _, _| {
        on_detail_clone(item_clone.clone());
    });
    card.add_controller(click_gesture);

    frame.set_child(Some(&card));
    frame
}

fn create_catalog_card(
    item: &PluginInfo,
    is_installed: bool,
    on_click_detail: Rc<dyn Fn(PluginInfo)>,
    plugin_manager: Rc<RefCell<PluginManager>>,
    on_plugin_installed: Rc<dyn Fn()>,
    on_refresh_header: Rc<dyn Fn()>,
) -> Box {
    let card = Box::new(Orientation::Vertical, 6);
    card.add_css_class("card");
    card.add_css_class("store-card");
    card.set_cursor_from_name(Some("pointer"));

    let escaped_name = glib::markup_escape_text(&item.name);
    let card_summary = if !item.short_description.is_empty() {
        &item.short_description
    } else {
        &item.description
    };
    let escaped_desc = glib::markup_escape_text(card_summary);
    let row = ActionRow::builder()
        .title(escaped_name.as_str())
        .subtitle(escaped_desc.as_str())
        .build();

    let img = if item.is_file_icon {
        let direct = std::path::PathBuf::from(&item.icon);
        let asset_path = glib::user_data_dir()
            .join("ballista")
            .join("plugins")
            .join(&item.id)
            .join("assets")
            .join(&item.icon);
        if direct.exists() {
            let img = Image::from_file(&direct);
            img.set_pixel_size(32);
            img
        } else if asset_path.exists() {
            let img = Image::from_file(&asset_path);
            img.set_pixel_size(32);
            img
        } else {
            let img = Image::from_icon_name("system-run-symbolic");
            img.set_pixel_size(32);
            img
        }
    } else {
        let img = Image::from_icon_name(&item.icon);
        img.set_pixel_size(32);
        img
    };
    row.add_prefix(&img);

    let action_box = Box::new(Orientation::Vertical, 4);
    action_box.set_valign(gtk::Align::Center);
    action_box.set_halign(gtk::Align::End);

    let is_core_pack = is_protected_core_pack(&item.id);
    let btn = Button::with_label(if is_installed {
        if is_core_pack { "Built-in" } else { "Installed" }
    } else {
        "Install"
    });
    btn.set_valign(gtk::Align::Center);
    btn.set_halign(gtk::Align::End);

    let pbar = gtk::ProgressBar::new();
    pbar.add_css_class("store-pbar");
    pbar.set_size_request(82, 4);
    pbar.set_visible(false);

    action_box.append(&btn);
    action_box.append(&pbar);

    if is_installed {
        let pm_b = plugin_manager.borrow();
        let has_update = effective_installed_version(&pm_b, &item.id)
            .map(|v| is_newer_version(&item.version, &v))
            .unwrap_or(false);
        drop(pm_b);

        if has_update {
            btn.set_label("Update");
            btn.add_css_class("store-updates-amber-btn");
            btn.set_sensitive(true);

            let pm_update = plugin_manager.clone();
            let on_inst_action = on_plugin_installed.clone();
            let on_ref_hdr = on_refresh_header.clone();
            let btn_clone = btn.clone();
            let pbar_clone = pbar.clone();
            let d_url_up = item.download_url.clone().unwrap_or_default();
            let pid_up = item.id.clone();
            let rt_up = item.runtime.clone();

            btn.connect_clicked(move |_| {
                btn_clone.set_label("Updating...");
                btn_clone.remove_css_class("store-updates-amber-btn");
                btn_clone.add_css_class("btn-downloading");
                btn_clone.set_sensitive(false);
                pbar_clone.set_visible(true);
                pbar_clone.pulse();

                let pbar_pulse = pbar_clone.clone();
                let pulse_source = glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
                    pbar_pulse.pulse();
                    glib::ControlFlow::Continue
                });
                let pulse_cell = std::rc::Rc::new(std::cell::Cell::new(Some(pulse_source)));

                let (tx, rx) = async_channel::bounded::<Result<(), String>>(1);
                let d_url = d_url_up.clone();
                let p_id = pid_up.clone();
                let rt_dl = rt_up.clone();
                let p_dir = pm_update.borrow().plugins_dir.clone();

                std::thread::spawn(move || {
                    let res = download_and_install_catalog_item(&rt_dl, &p_dir, &p_id, &d_url);
                    let _ = tx.send_blocking(res);
                });

                let btn_done = btn_clone.clone();
                let pbar_done = pbar_clone.clone();
                let on_inst_done = on_inst_action.clone();
                let on_ref_done = on_ref_hdr.clone();
                let pm_done = pm_update.clone();
                let pulse_done = pulse_cell.clone();

                glib::spawn_future_local(async move {
                    if let Ok(res) = rx.recv().await {
                        if let Some(src) = pulse_done.take() {
                            src.remove();
                        }
                        pbar_done.set_visible(false);
                        match res {
                            Ok(()) => {
                                pm_done.borrow_mut().rescan_plugins();
                                btn_done.set_label(if is_core_pack { "Built-in" } else { "Installed" });
                                btn_done.remove_css_class("btn-downloading");
                                btn_done.add_css_class("btn-installed");
                                btn_done.set_sensitive(false);
                                on_inst_done();
                                on_ref_done();
                            }
                            Err(e) => {
                                tracing::error!("Failed to update plugin: {e}");
                                btn_done.set_label("Update");
                                btn_done.remove_css_class("btn-downloading");
                                btn_done.add_css_class("store-updates-amber-btn");
                                btn_done.set_sensitive(true);
                            }
                        }
                    }
                });
            });
        } else {
            btn.add_css_class("btn-installed");
            btn.set_sensitive(false);
        }
    } else {
        btn.add_css_class("btn-install");
        let btn_clone = btn.clone();
        let pbar_clone = pbar.clone();
        let pm_inner = plugin_manager.clone();
        let on_inst_inner = on_plugin_installed.clone();
        let on_ref_hdr = on_refresh_header.clone();
        let download_url = item.download_url.clone();
        let plugin_id = item.id.clone();
        let item_runtime = item.runtime.clone();

        btn.connect_clicked(move |_| {
            btn_clone.set_label("Downloading...");
            btn_clone.remove_css_class("btn-install");
            btn_clone.add_css_class("btn-downloading");
            btn_clone.set_sensitive(false);
            pbar_clone.set_visible(true);
            pbar_clone.pulse();

            let pbar_pulse = pbar_clone.clone();
            let pulse_source = glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
                pbar_pulse.pulse();
                glib::ControlFlow::Continue
            });
            let pulse_cell = std::rc::Rc::new(std::cell::Cell::new(Some(pulse_source)));

            let (tx, rx) = async_channel::bounded::<Result<(), String>>(1);
            let d_url = download_url.clone().unwrap_or_default();
            let p_id = plugin_id.clone();
            let rt_dl = item_runtime.clone();
            let p_dir = pm_inner.borrow().plugins_dir.clone();

            std::thread::spawn(move || {
                let res = download_and_install_catalog_item(&rt_dl, &p_dir, &p_id, &d_url);
                let _ = tx.send_blocking(res);
            });

            let btn_done = btn_clone.clone();
            let pbar_done = pbar_clone.clone();
            let on_inst_done = on_inst_inner.clone();
            let on_ref_done = on_ref_hdr.clone();
            let pm_done = pm_inner.clone();
            let pulse_done = pulse_cell.clone();

            glib::spawn_future_local(async move {
                if let Ok(res) = rx.recv().await {
                    if let Some(src) = pulse_done.take() {
                        src.remove();
                    }
                    pbar_done.set_visible(false);
                    match res {
                        Ok(()) => {
                            pm_done.borrow_mut().rescan_plugins();
                            btn_done.set_label("Installed");
                            btn_done.remove_css_class("btn-downloading");
                            btn_done.add_css_class("btn-installed");
                            btn_done.set_sensitive(false);
                            on_inst_done();
                            on_ref_done();
                        }
                        Err(e) => {
                            tracing::error!("Failed to install plugin: {e}");
                            btn_done.set_label("Install");
                            btn_done.remove_css_class("btn-downloading");
                            btn_done.add_css_class("btn-install");
                            btn_done.set_sensitive(true);
                        }
                    }
                }
            });
        });
    }
    row.add_suffix(&action_box);
    card.append(&row);

    let meta_row = Box::new(Orientation::Horizontal, 8);
    meta_row.set_margin_start(16);
    meta_row.set_margin_end(14);
    meta_row.set_margin_bottom(10);

    let (rt_txt, rt_css) = match item.runtime {
        PluginRuntime::Ballista => ("Ballista Native".to_string(), "store-card-runtime-ballista"),
        PluginRuntime::StreamController => ("StreamController".to_string(), "store-card-runtime-sc"),
        PluginRuntime::IconPack => {
            if item.icon_scope.as_deref() == Some("plugin") {
                let target = item
                    .target_plugin_name
                    .as_deref()
                    .or(item.target_plugin.as_deref())
                    .unwrap_or("Plugin");
                (format!("For {target}"), "store-card-runtime-ballista")
            } else {
                ("Global Icons".to_string(), "store-card-runtime-ballista")
            }
        }
        PluginRuntime::WallpaperPack => {
            let lbl = if item.animated {
                "Animated Wallpapers"
            } else {
                "Wallpaper Pack"
            };
            (lbl.to_string(), "store-card-runtime-ballista")
        }
    };
    let rt_badge = Label::new(Some(&rt_txt));
    rt_badge.add_css_class(rt_css);
    rt_badge.set_valign(gtk::Align::Center);
    meta_row.append(&rt_badge);

    let author_line = format!(
        "by {} • {} • {}",
        item.author,
        format_version_tag(&item.version),
        item.category
    );
    let meta = Label::new(Some(&author_line));
    meta.add_css_class("dim-label");
    meta.set_xalign(0.0);
    meta.set_valign(gtk::Align::Center);
    meta_row.append(&meta);
    card.append(&meta_row);

    // Clicking anywhere on the card row opens the detail page
    let click_gesture = GestureClick::new();
    let item_clone = item.clone();
    let on_detail_clone = on_click_detail.clone();
    click_gesture.connect_pressed(move |_, _, _, _| {
        on_detail_clone(item_clone.clone());
    });
    row.add_controller(click_gesture);

    card
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_plugin(id: &str) -> PluginInfo {
        PluginInfo {
            id: id.to_string(),
            name: id.to_string(),
            category: "Utility".to_string(),
            author: "tester".to_string(),
            license: "MIT".to_string(),
            version: "1.0.0".to_string(),
            runtime: PluginRuntime::Ballista,
            icon: "system-run-symbolic".to_string(),
            thumbnail: None,
            is_file_icon: false,
            fallback_grad: "thumb-grad-utility".to_string(),
            short_description: String::new(),
            description: String::new(),
            tags: Vec::new(),
            github_url: None,
            download_url: None,
            screenshots: Vec::new(),
            surfaces: Vec::new(),
            compatible_devices: Vec::new(),
            actions: Vec::new(),
            rating: None,
            rating_count: 0,
            icon_scope: None,
            target_plugin: None,
            target_plugin_name: None,
            animated: false,
            wallpaper_targets: Vec::new(),
        }
    }

    #[test]
    fn resolve_spotlight_preserves_order_and_deduplicates() {
        let plugins = vec![dummy_plugin("a"), dummy_plugin("b"), dummy_plugin("c")];
        let ids = vec![
            "c".to_string(),
            "missing".to_string(),
            "a".to_string(),
            "c".to_string(),
        ];
        let resolved: Vec<&str> = resolve_spotlight_plugins(&plugins, &ids)
            .into_iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(resolved, vec!["c", "a"]);
    }

    #[test]
    fn resolve_spotlight_falls_back_when_empty() {
        let plugins: Vec<PluginInfo> = (0..8).map(|i| dummy_plugin(&format!("p{i}"))).collect();
        let resolved: Vec<&str> = resolve_spotlight_plugins(&plugins, &[])
            .into_iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(resolved, vec!["p0", "p1", "p2", "p3", "p4", "p5"]);
    }

    #[test]
    fn spotlight_slides_use_sliding_window_for_partial_final_slide() {
        let plugins: Vec<PluginInfo> = (0..4).map(|i| dummy_plugin(&format!("p{i}"))).collect();
        let refs: Vec<&PluginInfo> = plugins.iter().collect();
        let slides = build_spotlight_slides(&refs);
        let ids: Vec<Vec<&str>> = slides
            .into_iter()
            .map(|s| s.into_iter().map(|p| p.id.as_str()).collect())
            .collect();
        assert_eq!(ids, vec![vec!["p0", "p1", "p2"], vec!["p1", "p2", "p3"]]);

        // Exact multiple of 3 produces non-overlapping slides
        let six: Vec<PluginInfo> = (0..6).map(|i| dummy_plugin(&format!("p{i}"))).collect();
        let six_refs: Vec<&PluginInfo> = six.iter().collect();
        let six_ids: Vec<Vec<&str>> = build_spotlight_slides(&six_refs)
            .into_iter()
            .map(|s| s.into_iter().map(|p| p.id.as_str()).collect())
            .collect();
        assert_eq!(
            six_ids,
            vec![vec!["p0", "p1", "p2"], vec!["p3", "p4", "p5"]]
        );
    }

    #[test]
    fn screenshot_cache_filename_preserves_gif_ext_and_busts_on_url_change() {
        let a = screenshot_cache_filename(0, "https://example.com/01-voice-animations.gif");
        let b = screenshot_cache_filename(0, "https://example.com/01-keys.png");
        let c = screenshot_cache_filename(0, "https://example.com/02-community-animations.gif?v=2");
        assert!(a.ends_with(".gif"), "expected .gif ext, got {a}");
        assert!(b.ends_with(".png"), "expected .png ext, got {b}");
        assert!(c.ends_with(".gif"), "expected .gif ext with query, got {c}");
        assert_ne!(a, c, "different URLs must produce distinct cache filenames");
    }

    #[test]
    fn market_asset_cache_filename_busts_on_url_or_version_change() {
        let v1 = market_asset_cache_filename(
            "icon",
            "https://raw.githubusercontent.com/org/repo/main/assets/icon.png",
            "2.0.0",
        );
        let v2_same_url = market_asset_cache_filename(
            "icon",
            "https://raw.githubusercontent.com/org/repo/main/assets/icon.png",
            "2.0.2",
        );
        let v2_new_url = market_asset_cache_filename(
            "icon",
            "https://raw.githubusercontent.com/org/repo/v2.0.2/assets/icon.png",
            "2.0.2",
        );
        assert!(v1.starts_with("icon_") && v1.ends_with(".png"));
        assert_ne!(v1, v2_same_url, "version bump must bust cached icon");
        assert_ne!(v2_same_url, v2_new_url, "URL change must bust cached icon");
    }

    #[test]
    fn screenshot_grid_layout_caps_at_three_columns_and_wraps_cleanly() {
        assert_eq!(screenshot_grid_layout(1, 0), (0, 0, false));
        assert_eq!(screenshot_grid_layout(2, 0), (0, 0, true));
        assert_eq!(screenshot_grid_layout(2, 1), (1, 0, true));
        assert_eq!(screenshot_grid_layout(3, 2), (2, 0, true));
        // 4-6 screenshots wrap cleanly onto row 1 so the 940px Store modal never stretches
        assert_eq!(screenshot_grid_layout(4, 3), (0, 1, true));
        assert_eq!(screenshot_grid_layout(5, 3), (0, 1, true));
        assert_eq!(screenshot_grid_layout(5, 4), (1, 1, true));
        assert_eq!(screenshot_grid_layout(6, 5), (2, 1, true));
    }

    #[test]
    fn find_plugin_updates_matches_only_newer_installed_plugins_and_formats_tooltip() {
        let catalog = r#"{
            "plugins": [
                { "id": "com_oparada_BallistaOBS", "name": "OBS Studio", "version": "0.2.3" },
                { "id": "com_oparada_BallistaWeather", "name": "Ballista Weather", "version": "0.1.5" },
                { "id": "com_oparada_MusicAssistant", "name": "Music Assistant", "version": "0.1.2" },
                { "id": "com_uninstalled_Plugin", "name": "Not Installed", "version": "9.9.9" },
                { "id": "com_oparada_BallistaOBS", "name": "OBS Studio", "version": "0.2.3" }
            ]
        }"#;
        let installed = vec![
            ("com_oparada_BallistaOBS".to_string(), "OBS".to_string(), "0.2.2".to_string()),
            ("com_oparada_BallistaWeather".to_string(), "Weather".to_string(), "0.1.4".to_string()),
            ("com_oparada_MusicAssistant".to_string(), "Music".to_string(), "0.1.2".to_string()),
        ];

        let updates = find_plugin_updates_from_catalog_json(catalog, &installed);
        assert_eq!(updates.len(), 2);
        // Sorted alphabetically by catalog display name
        assert_eq!(updates[0].id, "com_oparada_BallistaWeather");
        assert_eq!(updates[0].name, "Ballista Weather");
        assert_eq!(updates[1].id, "com_oparada_BallistaOBS");
        assert_eq!(updates[1].name, "OBS Studio");

        let tooltip = format_store_updates_tooltip(&updates);
        assert!(tooltip.contains("2 plugin updates available"));
        assert!(tooltip.contains("• Ballista Weather (v0.1.4 → v0.1.5)"));
        assert!(tooltip.contains("• OBS Studio (v0.2.2 → v0.2.3)"));

        let single_tip = format_store_updates_tooltip(&updates[..1]);
        assert!(single_tip.contains("1 plugin update available"));
        assert_eq!(format_store_updates_tooltip(&[]), "Plugin Store / Marketplace");
        assert!(find_plugin_updates_from_catalog_json("not json", &installed).is_empty());
    }

    #[test]
    fn extract_etag_from_headers_parses_case_insensitively() {
        let headers = "HTTP/2 200 \r\ncache-control: max-age=300\r\nETag: W/\"abc123\"\r\n";
        assert_eq!(
            extract_etag_from_headers(headers).as_deref(),
            Some("W/\"abc123\"")
        );
        let lower = "HTTP/2 200\netag: \"deadbeef\"\n";
        assert_eq!(
            extract_etag_from_headers(lower).as_deref(),
            Some("\"deadbeef\"")
        );
        assert_eq!(extract_etag_from_headers("HTTP/2 200\n"), None);
    }

    #[test]
    fn ballista_core_pack_is_protected_and_checked_against_baseline_version() {
        assert!(is_protected_core_pack(crate::native_sdk::BALLISTA_CORE_MARKET_ID));
        assert!(!is_protected_core_pack("com_oparada_BallistaOBS"));

        let catalog = r#"{
            "plugins": [
                { "id": "com_oparada_BallistaCore", "name": "Ballista Core", "version": "1.0.1" }
            ]
        }"#;
        let baseline_installed = vec![(
            crate::native_sdk::BALLISTA_CORE_MARKET_ID.to_string(),
            "Ballista Core".to_string(),
            crate::native_sdk::BALLISTA_CORE_BASELINE_VERSION.to_string(),
        )];
        let updates = find_plugin_updates_from_catalog_json(catalog, &baseline_installed);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].id, crate::native_sdk::BALLISTA_CORE_MARKET_ID);
        assert_eq!(updates[0].latest_version, "1.0.1");
    }

    #[test]
    fn collect_pending_catalog_updates_filters_dedups_and_sorts_core_first() {
        let make_item = |id: &str, name: &str, ver: &str, rt: PluginRuntime, url: Option<&str>| {
            let mut p = dummy_plugin(id);
            p.name = name.to_string();
            p.version = ver.to_string();
            p.runtime = rt;
            p.download_url = url.map(|u| u.to_string());
            p
        };

        let catalog = vec![
            make_item(
                "com_oparada_BallistaWeather",
                "Ballista Weather",
                "0.2.0",
                PluginRuntime::Ballista,
                Some("https://example.com/weather.zip"),
            ),
            make_item(
                crate::native_sdk::BALLISTA_CORE_MARKET_ID,
                "Ballista Core",
                "1.0.3",
                PluginRuntime::Ballista,
                Some("https://example.com/core.zip"),
            ),
            make_item(
                "com_oparada_BallistaOBS",
                "OBS Studio",
                "0.3.0",
                PluginRuntime::Ballista,
                Some("https://example.com/obs.zip"),
            ),
            // Duplicate catalog ID must be ignored
            make_item(
                "com_oparada_BallistaOBS",
                "OBS Studio",
                "0.3.0",
                PluginRuntime::Ballista,
                Some("https://example.com/obs-dup.zip"),
            ),
            // Missing download_url cannot be batch-updated
            make_item(
                "com_oparada_NoUrl",
                "No URL Plugin",
                "2.0.0",
                PluginRuntime::Ballista,
                Some("   "),
            ),
            // Already up to date
            make_item(
                "com_oparada_MusicAssistant",
                "Music Assistant",
                "0.1.2",
                PluginRuntime::Ballista,
                Some("https://example.com/ma.zip"),
            ),
            // Not installed
            make_item(
                "com_other_Uninstalled",
                "Uninstalled",
                "5.0.0",
                PluginRuntime::StreamController,
                Some("https://example.com/uninst.zip"),
            ),
            // Asset pack with newer version
            make_item(
                "pack_neon_icons",
                "Neon Icons",
                "1.1.0",
                PluginRuntime::IconPack,
                Some("https://example.com/neon.zip"),
            ),
        ];

        let mut installed = std::collections::HashMap::new();
        installed.insert(
            crate::native_sdk::BALLISTA_CORE_MARKET_ID.to_string(),
            "1.0.2".to_string(),
        );
        installed.insert("com_oparada_BallistaWeather".to_string(), "0.1.9".to_string());
        installed.insert("com_oparada_BallistaOBS".to_string(), "0.2.5".to_string());
        installed.insert("com_oparada_NoUrl".to_string(), "1.0.0".to_string());
        installed.insert("com_oparada_MusicAssistant".to_string(), "0.1.2".to_string());
        installed.insert("pack_neon_icons".to_string(), "1.0.0".to_string());

        let pending = collect_pending_catalog_updates(&catalog, |id| installed.get(id).cloned());
        let ids: Vec<&str> = pending.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                crate::native_sdk::BALLISTA_CORE_MARKET_ID,
                "com_oparada_BallistaWeather",
                "pack_neon_icons",
                "com_oparada_BallistaOBS",
            ]
        );
        assert_eq!(pending[2].runtime, PluginRuntime::IconPack);
        assert_eq!(pending[0].installed_version, "1.0.2");
        assert_eq!(pending[0].latest_version, "1.0.3");
    }

    #[test]
    fn update_all_threshold_and_labels_require_multiple_updates() {
        assert!(!should_show_update_all(0));
        assert!(!should_show_update_all(1));
        assert!(should_show_update_all(2));
        assert!(should_show_update_all(5));

        assert_eq!(format_update_all_label(2), "Update All (2)");
        assert_eq!(format_update_all_label(4), "Update All (4)");

        assert_eq!(format_header_updates_label(0), "My Plugins");
        assert_eq!(format_header_updates_label(1), "Updates Available");
        assert_eq!(format_header_updates_label(3), "Updates Available (3)");
    }

    #[test]
    fn batch_update_error_summary_formats_partial_and_total_failures() {
        let single_fail = vec![("OBS Studio".to_string(), "HTTP 502".to_string())];
        let partial = format_batch_update_error_summary(2, &single_fail);
        assert!(partial.starts_with("Updated 2 plugins, but 1 update failed:"));
        assert!(partial.contains("• OBS Studio: HTTP 502"));

        let multi_fail = vec![
            ("OBS Studio".to_string(), "timeout".to_string()),
            ("Weather".to_string(), "bad zip".to_string()),
        ];
        let total = format_batch_update_error_summary(0, &multi_fail);
        assert!(total.starts_with("Failed to update 2 plugins:"));
        assert!(total.contains("• OBS Studio: timeout"));
        assert!(total.contains("• Weather: bad zip"));
    }
}
