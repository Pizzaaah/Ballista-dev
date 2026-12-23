use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetPackKind {
    IconPack,
    WallpaperPack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconPackScope {
    Global,
    Plugin,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IconPackEntry {
    pub id: String,
    pub name: String,
    pub file: String,
    #[serde(default)]
    pub slot: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub animated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WallpaperPackEntry {
    pub id: String,
    pub name: String,
    pub file: String,
    #[serde(default)]
    pub thumbnail: Option<String>,
    #[serde(default = "default_wallpaper_target")]
    pub target: String,
    #[serde(default)]
    pub animated: bool,
    #[serde(default)]
    pub recommended_devices: Vec<String>,
}

fn default_wallpaper_target() -> String {
    "full_deck".to_string()
}

#[derive(Debug, Clone, Deserialize)]
struct RawPackManifest {
    pub id: String,
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(rename = "type", default)]
    pub pack_type: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub target_plugin: Option<String>,
    #[serde(default)]
    pub target_plugin_name: Option<String>,
    #[serde(default)]
    pub animated: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub icons: Vec<IconPackEntry>,
    #[serde(default)]
    pub wallpapers: Vec<WallpaperPackEntry>,
}

fn default_version() -> String {
    "1.0.0".to_string()
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct InstalledIconPack {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub scope: IconPackScope,
    pub target_plugin: Option<String>,
    pub target_plugin_name: Option<String>,
    pub animated: bool,
    pub description: String,
    pub preview_path: Option<PathBuf>,
    pub dir: PathBuf,
    pub icons: Vec<IconPackEntry>,
}

impl InstalledIconPack {
    pub fn resolve_icon_path(&self, entry: &IconPackEntry) -> PathBuf {
        self.dir.join(&entry.file)
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct InstalledWallpaperPack {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub animated: bool,
    pub description: String,
    pub preview_path: Option<PathBuf>,
    pub dir: PathBuf,
    pub wallpapers: Vec<WallpaperPackEntry>,
}

impl InstalledWallpaperPack {
    pub fn resolve_wallpaper_path(&self, entry: &WallpaperPackEntry) -> PathBuf {
        self.dir.join(&entry.file)
    }

    pub fn resolve_thumbnail_path(&self, entry: &WallpaperPackEntry) -> PathBuf {
        if let Some(ref thumb) = entry.thumbnail {
            let p = self.dir.join(thumb);
            if p.is_file() {
                return p;
            }
        }
        self.dir.join(&entry.file)
    }
}

/// Manages installed Global/Plugin-Exclusive Icon Packs, Wallpaper Packs, and
/// active per-plugin Icon Theme bindings under `~/.local/share/ballista/`.
pub struct AssetPackManager;

impl AssetPackManager {
    pub fn base_data_dir() -> PathBuf {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join("ballista");
            }
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(home).join(".local/share/ballista")
    }

    pub fn icon_packs_dir() -> PathBuf {
        Self::base_data_dir().join("icon_packs")
    }

    pub fn wallpapers_dir() -> PathBuf {
        Self::base_data_dir().join("wallpapers")
    }

    fn theme_bindings_path() -> PathBuf {
        Self::base_data_dir().join("settings/icon_themes.json")
    }

    fn is_safe_pack_id(id: &str) -> bool {
        !id.is_empty()
            && !id.contains('/')
            && !id.contains('\\')
            && !id.contains("..")
            && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    }

    fn parse_icon_pack_in_dir(dir: &Path) -> Option<InstalledIconPack> {
        let manifest_path = dir.join("pack.json");
        let text = fs::read_to_string(&manifest_path).ok()?;
        let raw: RawPackManifest = serde_json::from_str(&text).ok()?;
        if !raw.pack_type.is_empty() && raw.pack_type != "icon_pack" {
            return None;
        }
        let scope = match raw.scope.as_deref() {
            Some("plugin") => IconPackScope::Plugin,
            _ => IconPackScope::Global,
        };
        let preview_path = raw
            .preview
            .as_deref()
            .map(|rel| dir.join(rel))
            .filter(|p| p.is_file())
            .or_else(|| {
                let fallback = dir.join("assets/icon.png");
                fallback.is_file().then_some(fallback)
            });
        let any_anim = raw.animated || raw.icons.iter().any(|i| i.animated);
        Some(InstalledIconPack {
            id: raw.id,
            name: raw.name,
            version: raw.version,
            author: raw.author,
            scope,
            target_plugin: raw.target_plugin.filter(|s| !s.trim().is_empty()),
            target_plugin_name: raw.target_plugin_name.filter(|s| !s.trim().is_empty()),
            animated: any_anim,
            description: raw.description,
            preview_path,
            dir: dir.to_path_buf(),
            icons: raw.icons,
        })
    }

    fn parse_wallpaper_pack_in_dir(dir: &Path) -> Option<InstalledWallpaperPack> {
        let manifest_path = dir.join("pack.json");
        let text = fs::read_to_string(&manifest_path).ok()?;
        let raw: RawPackManifest = serde_json::from_str(&text).ok()?;
        if !raw.pack_type.is_empty() && raw.pack_type != "wallpaper_pack" {
            return None;
        }
        let preview_path = raw
            .preview
            .as_deref()
            .map(|rel| dir.join(rel))
            .filter(|p| p.is_file())
            .or_else(|| {
                let fallback = dir.join("assets/icon.png");
                fallback.is_file().then_some(fallback)
            });
        let any_anim = raw.animated || raw.wallpapers.iter().any(|w| w.animated);
        Some(InstalledWallpaperPack {
            id: raw.id,
            name: raw.name,
            version: raw.version,
            author: raw.author,
            animated: any_anim,
            description: raw.description,
            preview_path,
            dir: dir.to_path_buf(),
            wallpapers: raw.wallpapers,
        })
    }

    pub fn list_icon_packs_in(root: &Path) -> Vec<InstalledIconPack> {
        let Ok(entries) = fs::read_dir(root) else {
            return Vec::new();
        };
        let mut out: Vec<InstalledIconPack> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .filter_map(|dir| Self::parse_icon_pack_in_dir(&dir))
            .collect();
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        out
    }

    pub fn list_wallpaper_packs_in(root: &Path) -> Vec<InstalledWallpaperPack> {
        let Ok(entries) = fs::read_dir(root) else {
            return Vec::new();
        };
        let mut out: Vec<InstalledWallpaperPack> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .filter_map(|dir| Self::parse_wallpaper_pack_in_dir(&dir))
            .collect();
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        out
    }

    pub fn list_icon_packs() -> Vec<InstalledIconPack> {
        Self::list_icon_packs_in(&Self::icon_packs_dir())
    }

    pub fn list_global_icon_packs() -> Vec<InstalledIconPack> {
        Self::list_icon_packs()
            .into_iter()
            .filter(|p| p.scope == IconPackScope::Global)
            .collect()
    }

    pub fn list_plugin_icon_packs(plugin_id: &str) -> Vec<InstalledIconPack> {
        if plugin_id.trim().is_empty() {
            return Vec::new();
        }
        Self::list_icon_packs()
            .into_iter()
            .filter(|p| {
                p.scope == IconPackScope::Plugin
                    && p.target_plugin.as_deref() == Some(plugin_id)
            })
            .collect()
    }

    pub fn list_wallpaper_packs() -> Vec<InstalledWallpaperPack> {
        Self::list_wallpaper_packs_in(&Self::wallpapers_dir())
    }

    pub fn installed_pack_version(pack_id: &str) -> Option<String> {
        if !Self::is_safe_pack_id(pack_id) {
            return None;
        }
        let icon_dir = Self::icon_packs_dir().join(pack_id);
        if let Some(p) = Self::parse_icon_pack_in_dir(&icon_dir) {
            return Some(p.version);
        }
        let wp_dir = Self::wallpapers_dir().join(pack_id);
        if let Some(p) = Self::parse_wallpaper_pack_in_dir(&wp_dir) {
            return Some(p.version);
        }
        None
    }

    pub fn is_pack_installed(pack_id: &str) -> bool {
        Self::installed_pack_version(pack_id).is_some()
    }

    /// Loads `plugin_id -> active_pack_id` bindings from `settings/icon_themes.json`.
    pub fn load_theme_bindings_from(path: &Path) -> HashMap<String, String> {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_theme_bindings_to(path: &Path, map: &HashMap<String, String>) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Create settings dir failed: {e}"))?;
        }
        let body = serde_json::to_string_pretty(map)
            .map_err(|e| format!("Serialize icon_themes.json failed: {e}"))?;
        fs::write(path, body).map_err(|e| format!("Write icon_themes.json failed: {e}"))
    }

    pub fn active_theme_for_plugin(plugin_id: &str) -> Option<InstalledIconPack> {
        let bindings = Self::load_theme_bindings_from(&Self::theme_bindings_path());
        let pack_id = bindings.get(plugin_id)?;
        Self::list_plugin_icon_packs(plugin_id)
            .into_iter()
            .find(|p| &p.id == pack_id)
    }

    pub fn set_active_theme_for_plugin(
        plugin_id: &str,
        pack_id: Option<&str>,
    ) -> Result<(), String> {
        let path = Self::theme_bindings_path();
        let mut bindings = Self::load_theme_bindings_from(&path);
        match pack_id.filter(|s| !s.trim().is_empty()) {
            Some(pid) => {
                bindings.insert(plugin_id.to_string(), pid.to_string());
            }
            None => {
                bindings.remove(plugin_id);
            }
        }
        Self::save_theme_bindings_to(&path, &bindings)
    }

    /// Downloads an asset pack ZIP from `url` and installs it cleanly into
    /// `icon_packs/<pack_id>` or `wallpapers/<pack_id>`.
    pub fn install_pack_from_url(
        kind: AssetPackKind,
        pack_id: &str,
        url: &str,
    ) -> Result<PathBuf, String> {
        if !Self::is_safe_pack_id(pack_id) {
            return Err(format!("Invalid asset pack id: '{pack_id}'"));
        }
        if !url.starts_with("https://") {
            return Err(format!("Asset pack URL must use HTTPS: '{url}'"));
        }

        let target_root = match kind {
            AssetPackKind::IconPack => Self::icon_packs_dir(),
            AssetPackKind::WallpaperPack => Self::wallpapers_dir(),
        };
        fs::create_dir_all(&target_root)
            .map_err(|e| format!("Failed to create asset pack directory: {e}"))?;

        let tmp_base = std::env::temp_dir().join(format!(
            "ballista_pack_{}_{}",
            pack_id,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        ));
        let zip_path = tmp_base.with_extension("zip");
        let extract_dir = tmp_base.join("extract");
        fs::create_dir_all(&extract_dir)
            .map_err(|e| format!("Failed to create staging directory: {e}"))?;

        let dl_status = Command::new("curl")
            .args([
                "-fsSL",
                "--connect-timeout",
                "15",
                "--max-time",
                "120",
                "-o",
            ])
            .arg(&zip_path)
            .arg(url)
            .status()
            .map_err(|e| format!("Failed to invoke curl for '{pack_id}': {e}"))?;

        if !dl_status.success() {
            let _ = fs::remove_file(&zip_path);
            let _ = fs::remove_dir_all(&tmp_base);
            return Err(format!("Failed to download asset pack '{pack_id}' from {url}"));
        }

        let unzip_status = Command::new("unzip")
            .args(["-qq", "-o"])
            .arg(&zip_path)
            .arg("-d")
            .arg(&extract_dir)
            .status()
            .map_err(|e| format!("Failed to invoke unzip for '{pack_id}': {e}"))?;

        let _ = fs::remove_file(&zip_path);
        if !unzip_status.success() {
            let _ = fs::remove_dir_all(&tmp_base);
            return Err(format!("Failed to extract ZIP archive for '{pack_id}'"));
        }

        // Unwrap single nested directory if ZIP packaged a top-level folder
        let content_root = if extract_dir.join("pack.json").is_file() {
            extract_dir.clone()
        } else {
            let subdirs: Vec<PathBuf> = fs::read_dir(&extract_dir)
                .ok()
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.is_dir())
                .collect();
            if subdirs.len() == 1 && subdirs[0].join("pack.json").is_file() {
                subdirs[0].clone()
            } else {
                let _ = fs::remove_dir_all(&tmp_base);
                return Err(format!("Asset pack archive for '{pack_id}' is missing pack.json"));
            }
        };

        // Validate manifest parses for expected pack kind before replacing target
        let valid = match kind {
            AssetPackKind::IconPack => Self::parse_icon_pack_in_dir(&content_root).is_some(),
            AssetPackKind::WallpaperPack => Self::parse_wallpaper_pack_in_dir(&content_root).is_some(),
        };
        if !valid {
            let _ = fs::remove_dir_all(&tmp_base);
            return Err(format!("Invalid pack.json manifest inside '{pack_id}'"));
        }

        let final_dir = target_root.join(pack_id);
        if final_dir.exists() {
            fs::remove_dir_all(&final_dir)
                .map_err(|e| format!("Failed to replace existing pack '{pack_id}': {e}"))?;
        }
        Self::copy_dir_recursive(&content_root, &final_dir)
            .map_err(|e| format!("Failed to install pack '{pack_id}': {e}"))?;
        let _ = fs::remove_dir_all(&tmp_base);

        tracing::info!(
            "Installed asset pack '{}' into {}",
            pack_id,
            final_dir.display()
        );
        Ok(final_dir)
    }

    pub fn uninstall_pack(pack_id: &str) -> Result<Option<String>, String> {
        if !Self::is_safe_pack_id(pack_id) {
            return Err(format!("Invalid asset pack id: '{pack_id}'"));
        }
        let mut affected_plugin: Option<String> = None;
        let icon_dir = Self::icon_packs_dir().join(pack_id);
        if icon_dir.exists() {
            if let Some(pack) = Self::parse_icon_pack_in_dir(&icon_dir) {
                affected_plugin = pack.target_plugin;
            }
            fs::remove_dir_all(&icon_dir)
                .map_err(|e| format!("Failed to remove icon pack '{pack_id}': {e}"))?;
        }
        let wp_dir = Self::wallpapers_dir().join(pack_id);
        if wp_dir.exists() {
            fs::remove_dir_all(&wp_dir)
                .map_err(|e| format!("Failed to remove wallpaper pack '{pack_id}': {e}"))?;
        }

        // Clear any theme binding referencing this uninstalled pack
        let bind_path = Self::theme_bindings_path();
        let mut bindings = Self::load_theme_bindings_from(&bind_path);
        let before = bindings.len();
        bindings.retain(|_, v| v != pack_id);
        if bindings.len() != before {
            let _ = Self::save_theme_bindings_to(&bind_path, &bindings);
        }
        Ok(affected_plugin)
    }

    fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            let to = dst.join(entry.file_name());
            if ty.is_dir() {
                Self::copy_dir_recursive(&entry.path(), &to)?;
            } else {
                fs::copy(entry.path(), to)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_global_and_plugin_exclusive_icon_packs_and_filters_cleanly() {
        let root = std::env::temp_dir().join(format!(
            "ballista_asset_pack_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let global_dir = root.join("com_test_GlobalIcons");
        let obs_dir = root.join("com_test_ObsCyber");
        fs::create_dir_all(global_dir.join("icons")).unwrap();
        fs::create_dir_all(obs_dir.join("icons")).unwrap();

        fs::write(
            global_dir.join("pack.json"),
            r#"{
              "id": "com_test_GlobalIcons",
              "name": "Global Starter",
              "version": "1.0.0",
              "author": "tester",
              "type": "icon_pack",
              "scope": "global",
              "icons": [
                {"id": "play", "name": "Play", "file": "icons/play.png", "tags": ["media"]}
              ]
            }"#,
        )
        .unwrap();

        fs::write(
            obs_dir.join("pack.json"),
            r#"{
              "id": "com_test_ObsCyber",
              "name": "OBS Night City",
              "version": "1.0.0",
              "author": "tester",
              "type": "icon_pack",
              "scope": "plugin",
              "target_plugin": "com_oparada_BallistaOBS",
              "target_plugin_name": "OBS Studio",
              "animated": true,
              "icons": [
                {"id": "stream_live", "name": "Stream Live", "file": "icons/stream.webp", "slot": "stream.live", "animated": true}
              ]
            }"#,
        )
        .unwrap();

        let all = AssetPackManager::list_icon_packs_in(&root);
        assert_eq!(all.len(), 2);
        let globals: Vec<_> = all.iter().filter(|p| p.scope == IconPackScope::Global).collect();
        let obs: Vec<_> = all
            .iter()
            .filter(|p| p.target_plugin.as_deref() == Some("com_oparada_BallistaOBS"))
            .collect();
        assert_eq!(globals.len(), 1);
        assert_eq!(globals[0].id, "com_test_GlobalIcons");
        assert_eq!(obs.len(), 1);
        assert_eq!(obs[0].icons[0].slot.as_deref(), Some("stream.live"));
        assert!(obs[0].animated);

        // Theme binding roundtrip
        let bind_file = root.join("icon_themes.json");
        let mut map = HashMap::new();
        map.insert("com_oparada_BallistaOBS".to_string(), "com_test_ObsCyber".to_string());
        AssetPackManager::save_theme_bindings_to(&bind_file, &map).unwrap();
        let loaded = AssetPackManager::load_theme_bindings_from(&bind_file);
        assert_eq!(
            loaded.get("com_oparada_BallistaOBS").map(String::as_str),
            Some("com_test_ObsCyber")
        );

        let _ = fs::remove_dir_all(&root);
    }
}
