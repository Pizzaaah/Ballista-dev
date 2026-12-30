use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use crate::models::KeyAppearance;

#[derive(Debug, Clone)]
pub struct InstalledPluginSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub thumbnail_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ActionSettingType {
    Combo {
        title: String,
        subtitle: String,
        options: Vec<String>,
        default_idx: u32,
    },
    Switch {
        title: String,
        subtitle: String,
        default_active: bool,
    },
    Text {
        title: String,
        subtitle: String,
        default_text: String,
    },
    Spin {
        title: String,
        subtitle: String,
        min: f64,
        max: f64,
        step: f64,
        default_val: f64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionConfigRow {
    pub key: String,
    pub setting_type: ActionSettingType,
}

impl ActionConfigRow {
    pub fn title(&self) -> &str {
        match &self.setting_type {
            ActionSettingType::Combo { title, .. } => title,
            ActionSettingType::Switch { title, .. } => title,
            ActionSettingType::Text { title, .. } => title,
            ActionSettingType::Spin { title, .. } => title,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginActionInfo {
    pub id: String,
    pub name: String,
    pub icon_name_or_file: String,
    pub config_rows: Vec<ActionConfigRow>,
    #[serde(default)]
    pub caps: Option<crate::native_sdk::TargetCaps>,
    #[serde(default)]
    pub states: Vec<super::plugin_bridge::BridgeActionStateMeta>,
    #[serde(default = "default_true")]
    pub show_labels: bool,
    #[serde(default = "default_true")]
    pub editable_labels: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredPlugin {
    pub id: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    pub path: PathBuf,
    pub actions: Vec<PluginActionInfo>,
    #[serde(default)]
    pub is_native: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledApp {
    pub desktop_id: String,
    pub name: String,
    pub exec: String,
    pub icon: String,
    #[serde(default)]
    pub desktop_path: String,
    #[serde(default)]
    pub source: String,
    /// Optional `StartupWMClass` parsed from `[Desktop Entry]` for accurate Smart Profile matching.
    #[serde(default)]
    pub startup_wm_class: Option<String>,
}

impl InstalledApp {
    /// Builds a normalized `desktop_id -> startup_wm_class` lookup table for Smart Profile window matching.
    pub fn build_startup_wm_class_map(apps: &[InstalledApp]) -> HashMap<String, String> {
        let mut map = HashMap::new();
        for app in apps {
            if let Some(ref wm) = app.startup_wm_class {
                let key = crate::models::normalize_app_token(&app.desktop_id);
                let val = crate::models::normalize_app_token(wm);
                if !key.is_empty() && !val.is_empty() {
                    map.insert(key, val);
                }
            }
        }
        map
    }
}

#[derive(Clone)]
pub struct PluginManager {
    pub plugins_dir: PathBuf,
    pub plugins: HashMap<String, DiscoveredPlugin>,
    pub installed_apps: Vec<InstalledApp>,
    pub bridge: super::plugin_bridge::PluginBridge,
    pub live_config_rows: Arc<Mutex<HashMap<String, Vec<super::plugin_bridge::BridgeConfigRow>>>>,
    pub cached_uuid_config_rows: Arc<Mutex<HashMap<String, Vec<super::plugin_bridge::BridgeConfigRow>>>>,
    pub live_plugin_settings_rows: Arc<Mutex<HashMap<String, Vec<super::plugin_bridge::BridgeConfigRow>>>>,
    pub plugin_has_settings: Arc<Mutex<HashMap<String, bool>>>,
    pub plugin_init_errors: Arc<Mutex<HashMap<String, String>>>,
}

impl PluginManager {
    pub fn new() -> Self {
        let plugins_dir = glib::user_data_dir().join("ballista").join("plugins");
        let _ = fs::create_dir_all(&plugins_dir);

        // Python compatibility bridge starts lazily inside `rescan_plugins()` only when
        // at least one non-native StreamController plugin is installed (saves ~50-80 MB RAM
        // and ~150-300 ms startup time for native-only setups).
        let bridge = super::plugin_bridge::PluginBridge::new();

        let mut manager = Self {
            plugins_dir,
            plugins: HashMap::new(),
            installed_apps: Vec::new(),
            bridge,
            live_config_rows: Arc::new(Mutex::new(HashMap::new())),
            cached_uuid_config_rows: Arc::new(Mutex::new(HashMap::new())),
            live_plugin_settings_rows: Arc::new(Mutex::new(HashMap::new())),
            plugin_has_settings: Arc::new(Mutex::new(HashMap::new())),
            plugin_init_errors: Arc::new(Mutex::new(HashMap::new())),
        };

        // Defer desktop app scanning off startup critical path for instant login boot
        manager.rescan_plugins();
        manager
    }

    pub fn set_live_config_rows(&self, slot: &str, rows: Vec<super::plugin_bridge::BridgeConfigRow>) {
        if let Ok(mut lock) = self.live_config_rows.lock() {
            lock.insert(slot.to_string(), rows);
        }
    }

    pub fn get_live_config_rows(&self, slot: &str) -> Option<Vec<super::plugin_bridge::BridgeConfigRow>> {
        if let Ok(lock) = self.live_config_rows.lock() {
            lock.get(slot).cloned()
        } else {
            None
        }
    }

    pub fn set_cached_uuid_config_rows(&self, action_uuid: &str, rows: Vec<super::plugin_bridge::BridgeConfigRow>) {
        if action_uuid.is_empty() {
            return;
        }
        if let Ok(mut lock) = self.cached_uuid_config_rows.lock() {
            if lock.len() > 256 {
                lock.clear();
            }
            lock.insert(action_uuid.to_string(), rows);
        }
    }

    pub fn get_cached_uuid_config_rows(&self, action_uuid: &str) -> Option<Vec<super::plugin_bridge::BridgeConfigRow>> {
        if action_uuid.is_empty() {
            return None;
        }
        if let Ok(lock) = self.cached_uuid_config_rows.lock() {
            lock.get(action_uuid).cloned()
        } else {
            None
        }
    }

    pub fn clear_live_config_rows(&self, slot: &str) {
        if let Ok(mut lock) = self.live_config_rows.lock() {
            lock.remove(slot);
        }
    }

    pub fn clear_device_live_config_rows(&self, device_key: &str) {
        let prefix = format!("{device_key}::");
        if let Ok(mut lock) = self.live_config_rows.lock() {
            lock.retain(|k, _| !k.starts_with(&prefix));
        }
    }

    pub fn set_live_plugin_settings_rows(&self, plugin_id: &str, rows: Vec<super::plugin_bridge::BridgeConfigRow>) {
        if let Ok(mut lock) = self.live_plugin_settings_rows.lock() {
            lock.insert(plugin_id.to_string(), rows);
        }
    }

    pub fn get_live_plugin_settings_rows(&self, plugin_id: &str) -> Option<Vec<super::plugin_bridge::BridgeConfigRow>> {
        if let Ok(lock) = self.live_plugin_settings_rows.lock() {
            lock.get(plugin_id).cloned()
        } else {
            None
        }
    }

    pub fn set_plugin_init_error(&self, plugin_id: &str, error: String) {
        if let Ok(mut lock) = self.plugin_init_errors.lock() {
            lock.insert(plugin_id.to_string(), error);
        }
    }

    pub fn get_plugin_init_error(&self, plugin_id: &str) -> Option<String> {
        if let Ok(lock) = self.plugin_init_errors.lock() {
            lock.get(plugin_id).cloned()
        } else {
            None
        }
    }

    pub fn apply_bridge_plugin_metadata(
        &mut self,
        plugin_id: &str,
        plugin_name: &str,
        has_settings: bool,
        actions_meta: &[super::plugin_bridge::BridgeActionMeta],
    ) {
        if let Ok(mut lock) = self.plugin_init_errors.lock() {
            lock.remove(plugin_id);
        }
        if let Ok(mut lock) = self.plugin_has_settings.lock() {
            lock.insert(plugin_id.to_string(), has_settings);
        }
        if let Some(plugin) = self.plugins.get_mut(plugin_id) {
            if !plugin_name.is_empty() && plugin_name != plugin_id {
                plugin.name = plugin_name.to_string();
            }
            if !actions_meta.is_empty() {
                let icon_ctx = PluginAssetContext::load(&plugin.path);
                let mut updated_actions = Vec::new();
                for am in actions_meta {
                    let action_stem = am.action_id.split("::").last().unwrap_or(&am.action_id);
                    let icon = if !am.icon_path.is_empty() && Path::new(&am.icon_path).exists() {
                        am.icon_path.clone()
                    } else if !am.icon_name.is_empty() && am.icon_name != "insert-image-symbolic" {
                        am.icon_name.clone()
                    } else {
                        icon_ctx.find_action_icon(action_stem)
                    };
                    let caps = if plugin.is_native
                        || am.supports_touch_strip
                        || (!am.supports_key && !am.supports_dial)
                    {
                        Some(crate::native_sdk::TargetCaps {
                            keys: am.supports_key,
                            dials: am.supports_dial,
                            touchscreen: am.supports_touchscreen,
                            touch_strip: am.supports_touch_strip,
                        })
                    } else {
                        None
                    };
                    updated_actions.push(PluginActionInfo {
                        id: am.action_id.clone(),
                        name: am.action_name.clone(),
                        icon_name_or_file: icon,
                        config_rows: Vec::new(),
                        caps,
                        states: am.states.clone(),
                        show_labels: am.show_labels,
                        editable_labels: am.resolved_editable_labels(),
                    });
                }
                plugin.actions = updated_actions;
            }
        }
    }

    /// Returns all Freedesktop `.desktop` application directories in precedence order:
    /// User overrides (including AppImages), User Flatpaks, System Flatpaks, Snaps,
    /// custom `XDG_DATA_DIRS` entries, `/usr/local`, and `/usr`.
    pub fn desktop_application_dirs() -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        let mut push_unique = |p: PathBuf| {
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        };

        let home = std::env::var("HOME").ok().map(PathBuf::from);
        // 1. User applications (AppImages via Gear Lever / AppImageLauncher, custom .desktop files, user overrides)
        push_unique(glib::user_data_dir().join("applications"));
        if let Some(ref h) = home {
            push_unique(h.join(".local/share/applications"));
            // 2. User Flatpak exports
            push_unique(h.join(".local/share/flatpak/exports/share/applications"));
        }
        // 3. System Flatpak exports
        push_unique(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
        // 4. Snap desktop applications
        push_unique(PathBuf::from("/var/lib/snapd/desktop/applications"));
        // 5. Any additional XDG_DATA_DIRS (NixOS, Guix, Distrobox, custom prefixes)
        if let Ok(xdg_dirs) = std::env::var("XDG_DATA_DIRS") {
            for entry in xdg_dirs.split(':').filter(|s| !s.trim().is_empty()) {
                push_unique(PathBuf::from(entry).join("applications"));
            }
        }
        // 6. Standard local and system directories
        push_unique(PathBuf::from("/usr/local/share/applications"));
        push_unique(PathBuf::from("/usr/share/applications"));
        dirs
    }

    /// Scans freedesktop `.desktop` entries off the UI/startup thread without creating dummy PluginManager instances
    pub fn collect_installed_apps() -> Vec<InstalledApp> {
        let mut apps: Vec<InstalledApp> = Vec::new();
        let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let user_apps_dir = glib::user_data_dir().join("applications");

        fn collect_desktop_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
            if depth > 3 {
                return;
            }
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        collect_desktop_files(&path, depth + 1, out);
                    } else if path.extension().and_then(|e| e.to_str()) == Some("desktop") {
                        out.push(path);
                    }
                }
            }
        }

        for dir in Self::desktop_application_dirs() {
            if !dir.exists() {
                continue;
            }
            let mut files = Vec::new();
            collect_desktop_files(&dir, 0, &mut files);
            for path in files {
                let Some(desktop_id) = path.file_name().and_then(|n| n.to_str()).map(|s| s.to_string()) else {
                    continue;
                };
                if seen_ids.contains(&desktop_id) {
                    continue;
                }
                let Ok(content) = fs::read_to_string(&path) else {
                    continue;
                };

                // Strictly parse keys inside `[Desktop Entry]` only (never bleed into `[Desktop Action ...]`)
                let mut in_main_entry = false;
                let mut name: Option<String> = None;
                let mut exec: Option<String> = None;
                let mut icon: Option<String> = None;
                let mut entry_type: Option<String> = None;
                let mut startup_wm_class: Option<String> = None;
                let mut no_display = false;
                let mut hidden = false;

                for raw_line in content.lines() {
                    let line = raw_line.trim();
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    if line.starts_with('[') && line.ends_with(']') {
                        if line == "[Desktop Entry]" {
                            in_main_entry = true;
                        } else if in_main_entry {
                            break;
                        }
                        continue;
                    }
                    if !in_main_entry {
                        continue;
                    }
                    if let Some(val) = line.strip_prefix("Name=") {
                        if name.is_none() && !val.trim().is_empty() {
                            name = Some(val.trim().to_string());
                        }
                    } else if let Some(val) = line.strip_prefix("Exec=") {
                        if exec.is_none() && !val.trim().is_empty() {
                            exec = Some(val.trim().to_string());
                        }
                    } else if let Some(val) = line.strip_prefix("Icon=") {
                        if icon.is_none() && !val.trim().is_empty() {
                            icon = Some(val.trim().to_string());
                        }
                    } else if let Some(val) = line.strip_prefix("Type=") {
                        entry_type = Some(val.trim().to_string());
                    } else if let Some(val) = line.strip_prefix("StartupWMClass=") {
                        if startup_wm_class.is_none() && !val.trim().is_empty() {
                            startup_wm_class = Some(val.trim().to_string());
                        }
                    } else if line.eq_ignore_ascii_case("NoDisplay=true") {
                        no_display = true;
                    } else if line.eq_ignore_ascii_case("Hidden=true") {
                        hidden = true;
                    }
                }

                if no_display || hidden {
                    continue;
                }
                if let Some(ref t) = entry_type {
                    if t != "Application" {
                        continue;
                    }
                }

                if let (Some(n), Some(e)) = (name, exec) {
                    let path_str = path.to_string_lossy().to_string();
                    let lower_path = path_str.to_lowercase();
                    let lower_exec = e.to_lowercase();
                    let source = if lower_path.contains("/flatpak/")
                        || lower_exec.contains("flatpak run")
                        || lower_exec.contains("/flatpak ")
                    {
                        "Flatpak"
                    } else if lower_path.contains("/snapd/")
                        || lower_path.contains("/snap/")
                        || lower_exec.contains("/snap/")
                        || lower_exec.starts_with("snap run ")
                    {
                        "Snap"
                    } else if lower_exec.contains(".appimage")
                        || lower_exec.contains("appimagelauncher")
                        || lower_path.contains("appimage")
                    {
                        "AppImage"
                    } else if path.starts_with(&user_apps_dir) {
                        "User"
                    } else {
                        "System"
                    };

                    seen_ids.insert(desktop_id.clone());
                    apps.push(InstalledApp {
                        desktop_id,
                        name: n,
                        exec: e,
                        icon: icon.unwrap_or_else(|| "application-x-executable".into()),
                        desktop_path: path_str,
                        source: source.to_string(),
                        startup_wm_class,
                    });
                }
            }
        }

        apps.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.source.cmp(&b.source))
        });
        apps
    }

    pub fn rescan_plugins(&mut self) {
        self.plugins.clear();

        if let Ok(entries) = fs::read_dir(&self.plugins_dir) {
            for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        let manifest_file = p.join("manifest.json");
                        if manifest_file.exists() {
                            if let Ok(data) = fs::read_to_string(&manifest_file) {
                                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&data) {
                                    let id = json.get("id").and_then(|v| v.as_str()).unwrap_or("unknown_plugin").to_string();
                                    
                                    // Don't overwrite if already scanned
                                    if self.plugins.contains_key(&id) {
                                        continue;
                                    }

                                    let name = json.get("name").and_then(|v| v.as_str()).unwrap_or("Unnamed Plugin").to_string();
                                    let author = json.get("author").and_then(|v| v.as_str()).unwrap_or("Unknown").to_string();
                                    let version = json.get("version").and_then(|v| v.as_str()).unwrap_or("0.1.1").to_string();
                                    let description = json.get("description")
                                        .or_else(|| json.get("short-description"))
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string();

                                    let is_native = matches!(
                                        json.get("runtime")
                                            .or_else(|| json.get("plugin_type"))
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("streamcontroller")
                                            .to_lowercase()
                                            .as_str(),
                                        "ballista" | "native"
                                    );

                                    // Dynamic Discovery of Actions
                                    let mut actions = Vec::new();
                                    if is_native {
                                        if let Some(arr) = json.get("actions").and_then(|v| v.as_array()) {
                                            for a in arr {
                                                let Some(a_id) = a.get("id").and_then(|v| v.as_str()) else {
                                                    continue;
                                                };
                                                let a_name = a
                                                    .get("name")
                                                    .and_then(|v| v.as_str())
                                                    .unwrap_or(a_id)
                                                    .to_string();
                                                let icon_spec = a
                                                    .get("icon")
                                                    .and_then(|v| v.as_str())
                                                    .unwrap_or("");
                                                let icon_str = if !icon_spec.is_empty() {
                                                    let asset_cand = p.join(icon_spec);
                                                    let assets_sub = p.join("assets").join(icon_spec);
                                                    if asset_cand.is_file() {
                                                        asset_cand.to_string_lossy().to_string()
                                                    } else if assets_sub.is_file() {
                                                        assets_sub.to_string_lossy().to_string()
                                                    } else if icon_spec.ends_with("-symbolic") {
                                                        icon_spec.to_string()
                                                    } else {
                                                        "audio-x-generic-symbolic".to_string()
                                                    }
                                                } else {
                                                    let stem = a_id.split("::").last().unwrap_or(a_id);
                                                    PluginAssetContext::load(&p).find_action_icon(stem)
                                                };
                                                let surfs: Vec<String> = a
                                                    .get("surfaces")
                                                    .and_then(|v| v.as_array())
                                                    .map(|sa| {
                                                        sa.iter()
                                                            .filter_map(|x| x.as_str().map(|s| s.to_lowercase()))
                                                            .collect()
                                                    })
                                                    .unwrap_or_else(|| vec!["keys".into()]);
                                                let caps = Some(crate::native_sdk::TargetCaps {
                                                    keys: surfs.iter().any(|s| s == "keys" || s == "key"),
                                                    dials: surfs.iter().any(|s| s == "dials" || s == "dial"),
                                                    touchscreen: surfs.iter().any(|s| s == "touchscreen" || s == "touch"),
                                                    touch_strip: surfs.iter().any(|s| s == "touch_strip" || s == "touchstrip" || s == "touch-strip"),
                                                });
                                                let states_meta: Vec<super::plugin_bridge::BridgeActionStateMeta> = a
                                                    .get("states")
                                                    .and_then(|v| v.as_array())
                                                    .map(|arr| {
                                                        arr.iter()
                                                            .filter_map(|item| {
                                                                if let Some(s) = item.as_str() {
                                                                    Some(super::plugin_bridge::BridgeActionStateMeta {
                                                                        label: s.to_string(),
                                                                        default_icon: String::new(),
                                                                    })
                                                                } else {
                                                                    serde_json::from_value(item.clone()).ok()
                                                                }
                                                            })
                                                            .collect()
                                                    })
                                                    .unwrap_or_default();
                                                let show_labels = a
                                                    .get("show_labels")
                                                    .and_then(|v| v.as_bool())
                                                    .unwrap_or(true);
                                                let editable_labels = a
                                                    .get("editable_labels")
                                                    .and_then(|v| v.as_bool())
                                                    .unwrap_or(show_labels);
                                                actions.push(PluginActionInfo {
                                                    id: a_id.to_string(),
                                                    name: a_name,
                                                    icon_name_or_file: icon_str,
                                                    config_rows: Vec::new(),
                                                    caps,
                                                    states: states_meta,
                                                    show_labels,
                                                    editable_labels,
                                                });
                                            }
                                        }
                                    } else {
                                        let actions_dir = p.join("actions");
                                        let icon_ctx = PluginAssetContext::load(&p);

                                        if actions_dir.exists() && actions_dir.is_dir() {
                                            if let Ok(act_entries) = fs::read_dir(&actions_dir) {
                                                for act_entry in act_entries.flatten() {
                                                    let act_p = act_entry.path();
                                                    let file_name = act_p.file_name().unwrap_or_default().to_string_lossy().to_string();
                                                    
                                                    if file_name.starts_with('_') || file_name == "mixins" {
                                                        continue;
                                                    }

                                                    let action_stem = if act_p.is_dir() {
                                                        file_name
                                                    } else if act_p.extension().and_then(|e| e.to_str()) == Some("py") {
                                                        act_p.file_stem().unwrap_or_default().to_string_lossy().to_string()
                                                    } else {
                                                        continue;
                                                    };

                                                    let action_id = format!("{id}::{action_stem}");
                                                    let display_name = format_action_name(&action_stem);

                                                    // Find candidate action icon in pre-indexed assets/ (zero repeated main.py reads!)
                                                    let icon_str = icon_ctx.find_action_icon(&action_stem);

                                                    // Parse interactive config rows from the action Python file
                                                    let action_py = if act_p.is_dir() {
                                                        act_p.join(format!("{action_stem}.py"))
                                                    } else {
                                                        act_p.clone()
                                                    };
                                                    let config_rows = parse_action_config_rows(&action_py);

                                                    actions.push(PluginActionInfo {
                                                        id: action_id,
                                                        name: display_name,
                                                        icon_name_or_file: icon_str,
                                                        config_rows,
                                                        caps: None,
                                                        states: Vec::new(),
                                                        show_labels: true,
                                                        editable_labels: true,
                                                    });
                                                }
                                            }
                                        }

                                        // Fallback if no sub-actions were parsed
                                        if actions.is_empty() {
                                            if id.contains("AppLauncher") {
                                                let icon_str = icon_ctx.find_action_icon("action_launch");
                                                actions.push(PluginActionInfo {
                                                    id: format!("{id}::LaunchAppAction"),
                                                    name: "Launch App".into(),
                                                    icon_name_or_file: icon_str,
                                                    config_rows: Vec::new(),
                                                    caps: None,
                                                    states: Vec::new(),
                                                    show_labels: true,
                                                    editable_labels: true,
                                                });
                                            } else {
                                                let icon_str = icon_ctx.find_action_icon("action");
                                                actions.push(PluginActionInfo {
                                                    id: format!("{id}::DefaultAction"),
                                                    name: "Execute Action".into(),
                                                    icon_name_or_file: icon_str,
                                                    config_rows: Vec::new(),
                                                    caps: None,
                                                    states: Vec::new(),
                                                    show_labels: true,
                                                    editable_labels: true,
                                                });
                                            }
                                        }
                                    }

                                    if !is_native {
                                        actions.sort_by(|a, b| a.name.cmp(&b.name));
                                    }

                                    self.plugins.insert(id.clone(), DiscoveredPlugin {
                                        id: id.clone(),
                                        name,
                                        author,
                                        version,
                                        description,
                                        path: p.clone(),
                                        actions,
                                        is_native,
                                    });

                                    // Initialize plugin: Ballista Core override is hosted directly by NativePluginHost
                                    // (never via PluginBridge); other native/StreamController plugins launch on the bridge.
                                    if id == crate::native_sdk::BALLISTA_CORE_MARKET_ID {
                                        // Managed by NativePluginHost::register_core_plugin / reload_core_plugin
                                    } else if is_native {
                                        if let Some(bin_path) = resolve_native_entrypoint(&p, &json) {
                                            if let Err(e) = self.bridge.init_native_plugin(&id, &p, &bin_path) {
                                                tracing::error!("Failed to launch native plugin '{}': {e}", id);
                                            }
                                        } else {
                                            tracing::warn!(
                                                "Native plugin '{}' ({}) has no executable entrypoint for linux-{}",
                                                id,
                                                p.display(),
                                                std::env::consts::ARCH
                                            );
                                        }
                                    } else {
                                        self.bridge.init_plugin(&id, &p);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

    /// Copy and install a plugin from a local directory without holding PluginManager locks
    /// (safe to run on a background worker thread).
    pub fn copy_plugin_from_dir(
        plugins_dir: &Path,
        source_dir: &Path,
    ) -> Result<InstalledPluginSummary, String> {
        let manifest = source_dir.join("manifest.json");
        if !manifest.exists() {
            return Err("Selected folder does not contain a valid manifest.json".into());
        }

        let data = fs::read_to_string(&manifest).map_err(|e| e.to_string())?;
        let json: serde_json::Value = serde_json::from_str(&data).map_err(|e| e.to_string())?;
        let fallback_id = source_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("custom_plugin");
        let id = json
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_id)
            .trim()
            .to_string();
        let name = json
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&id)
            .trim()
            .to_string();
        let version = json
            .get("version")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("1.0.0")
            .trim()
            .to_string();
        let author = json
            .get("author")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let thumb_rel = json
            .get("thumbnail")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string());

        let dest = plugins_dir.join(&id);
        let _ = fs::remove_dir_all(&dest);

        // Copy directory recursively
        Self::copy_dir_all(source_dir, &dest).map_err(|e| format!("Failed to copy plugin: {e}"))?;
        Self::run_plugin_install_hook(&dest);
        let thumbnail_path = thumb_rel
            .map(|rel| dest.join(rel))
            .filter(|p| p.is_file())
            .map(|p| p.to_string_lossy().to_string());

        Ok(InstalledPluginSummary {
            id,
            name,
            version,
            author,
            thumbnail_path,
        })
    }

    /// Extract and install a plugin from a local `.zip` archive without holding PluginManager locks
    /// (supports root `manifest.json` as well as GitHub repo wrapper directories like `Plugin-main/manifest.json`)
    pub fn extract_plugin_zip(plugins_dir: &Path, zip_path: &Path) -> Result<InstalledPluginSummary, String> {
        if !zip_path.is_file() {
            return Err(format!("Selected file does not exist: {}", zip_path.display()));
        }

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let temp_extract = std::env::temp_dir().join(format!("ballista_local_zip_{stamp}"));
        let _ = fs::remove_dir_all(&temp_extract);
        fs::create_dir_all(&temp_extract)
            .map_err(|e| format!("Failed to create temporary extraction folder: {e}"))?;

        let unzip_status = std::process::Command::new("unzip")
            .arg("-q")
            .arg("-o")
            .arg(zip_path)
            .arg("-d")
            .arg(&temp_extract)
            .status()
            .map_err(|e| {
                let _ = fs::remove_dir_all(&temp_extract);
                format!("Failed to invoke unzip: {e}")
            })?;

        if !unzip_status.success() {
            let _ = fs::remove_dir_all(&temp_extract);
            return Err(format!("Failed to extract ZIP archive '{}'", zip_path.display()));
        }

        let mut source_folder: Option<PathBuf> = None;
        if temp_extract.join("manifest.json").exists() {
            source_folder = Some(temp_extract.clone());
        } else if let Ok(entries) = fs::read_dir(&temp_extract) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_dir() || entry.file_name() == "__MACOSX" {
                    continue;
                }
                if p.join("manifest.json").exists() {
                    source_folder = Some(p);
                    break;
                }
                if let Ok(sub_entries) = fs::read_dir(&p) {
                    for sub in sub_entries.flatten() {
                        let sp = sub.path();
                        if sp.is_dir() && sp.join("manifest.json").exists() {
                            source_folder = Some(sp);
                            break;
                        }
                    }
                }
                if source_folder.is_some() {
                    break;
                }
            }
        }

        let Some(source_folder) = source_folder else {
            let _ = fs::remove_dir_all(&temp_extract);
            return Err("Selected ZIP archive does not contain a valid manifest.json".into());
        };

        let manifest_data = fs::read_to_string(source_folder.join("manifest.json")).map_err(|e| {
            let _ = fs::remove_dir_all(&temp_extract);
            format!("Failed to read manifest.json: {e}")
        })?;
        let json: serde_json::Value = serde_json::from_str(&manifest_data).map_err(|e| {
            let _ = fs::remove_dir_all(&temp_extract);
            format!("Invalid manifest.json: {e}")
        })?;
        let fallback_id = source_folder
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("custom_plugin");
        let id = json
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_id)
            .trim()
            .to_string();
        let name = json
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&id)
            .trim()
            .to_string();
        let version = json
            .get("version")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("1.0.0")
            .trim()
            .to_string();
        let author = json
            .get("author")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let thumb_rel = json
            .get("thumbnail")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string());

        let dest = plugins_dir.join(&id);
        let _ = fs::remove_dir_all(&dest);
        fs::create_dir_all(&dest).map_err(|e| {
            let _ = fs::remove_dir_all(&temp_extract);
            format!("Failed to prepare plugin directory: {e}")
        })?;

        let copy_res = Self::copy_dir_all(&source_folder, &dest);
        let _ = fs::remove_dir_all(&temp_extract);
        copy_res.map_err(|e| format!("Failed to copy extracted plugin '{id}': {e}"))?;

        Self::run_plugin_install_hook(&dest);
        let thumbnail_path = thumb_rel
            .map(|rel| dest.join(rel))
            .filter(|p| p.is_file())
            .map(|p| p.to_string_lossy().to_string());

        tracing::info!("Installed plugin '{}' ({}) from ZIP into {}", name, id, dest.display());
        Ok(InstalledPluginSummary {
            id,
            name,
            version,
            author,
            thumbnail_path,
        })
    }

    /// Download & Extract a plugin directly from a remote zip archive URL without touching UI or plugin state
    pub fn download_and_extract_plugin(plugins_dir: &Path, id: &str, download_url: &str) -> Result<(), String> {
        let url = download_url.trim();
        if url.is_empty() || (!url.starts_with("https://") && !url.starts_with("http://")) {
            return Err(format!("Invalid remote download URL for plugin '{id}': '{url}'"));
        }

        tracing::info!("Downloading plugin '{}' directly from remote URL: {}", id, url);

        let temp_zip = std::env::temp_dir().join(format!("ballista_{id}.zip"));
        let temp_extract = std::env::temp_dir().join(format!("ballista_{id}_extracted"));
        let _ = fs::remove_file(&temp_zip);
        let _ = fs::remove_dir_all(&temp_extract);

        let status = std::process::Command::new("curl")
            .arg("-fSL")
            .arg("--connect-timeout")
            .arg("10")
            .arg("--max-time")
            .arg("60")
            .arg("-o")
            .arg(&temp_zip)
            .arg(url)
            .status()
            .map_err(|e| format!("Failed to invoke curl for '{id}': {e}"))?;

        if !status.success() {
            let _ = fs::remove_file(&temp_zip);
            return Err(format!("Remote download failed for '{id}' from {url} (exit: {status})"));
        }

        let zip_bytes = fs::metadata(&temp_zip).map(|m| m.len()).unwrap_or(0);
        if zip_bytes == 0 {
            let _ = fs::remove_file(&temp_zip);
            return Err(format!("Downloaded archive for '{id}' from {url} is empty"));
        }
        tracing::info!("Downloaded {} bytes for plugin '{}' from {}", zip_bytes, id, url);

        let unzip_status = std::process::Command::new("unzip")
            .arg("-q")
            .arg("-o")
            .arg(&temp_zip)
            .arg("-d")
            .arg(&temp_extract)
            .status()
            .map_err(|e| format!("Failed to unzip archive for '{id}': {e}"))?;

        if !unzip_status.success() {
            let _ = fs::remove_file(&temp_zip);
            let _ = fs::remove_dir_all(&temp_extract);
            return Err(format!("Failed to extract plugin archive for '{id}'"));
        }

        // GitHub zips contain an inner root folder (e.g. AppLauncher-main)
        // Find folder containing manifest.json
        let mut source_folder = temp_extract.clone();
        if !source_folder.join("manifest.json").exists() {
            if let Ok(entries) = fs::read_dir(&temp_extract) {
                for entry in entries.flatten() {
                    if entry.path().is_dir() && entry.path().join("manifest.json").exists() {
                        source_folder = entry.path();
                        break;
                    }
                }
            }
        }

        if !source_folder.join("manifest.json").exists() {
            let _ = fs::remove_file(&temp_zip);
            let _ = fs::remove_dir_all(&temp_extract);
            return Err(format!("Extracted archive for '{id}' does not contain manifest.json"));
        }

        let dest = plugins_dir.join(id);
        let _ = fs::remove_dir_all(&dest);
        let _ = fs::create_dir_all(&dest);

        Self::copy_dir_all(&source_folder, &dest).map_err(|e| format!("Failed to copy plugin '{id}': {e}"))?;
        let _ = fs::remove_file(&temp_zip);
        let _ = fs::remove_dir_all(&temp_extract);

        // Execute StreamController plugin __install__.py hook if present (e.g. creates backend/.venv)
        Self::run_plugin_install_hook(&dest);

        tracing::info!("Installed plugin '{}' cleanly into {}", id, dest.display());
        Ok(())
    }

    fn run_plugin_install_hook(plugin_dir: &Path) {
        // Ensure any native Ballista entrypoint binaries are marked executable after zip extraction
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let manifest_file = plugin_dir.join("manifest.json");
            if let Ok(data) = fs::read_to_string(&manifest_file) {
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&data) {
                    if let Some(bin_path) = resolve_native_entrypoint(plugin_dir, &json) {
                        if let Ok(meta) = fs::metadata(&bin_path) {
                            let mode = meta.permissions().mode();
                            let _ = fs::set_permissions(
                                &bin_path,
                                fs::Permissions::from_mode(mode | 0o755),
                            );
                        }
                    }
                }
            }
        }

        let install_py = plugin_dir.join("__install__.py");
        if !install_py.exists() {
            return;
        }
        tracing::info!("Running StreamController plugin install hook: {}", install_py.display());
        let python_bin = super::plugin_bridge::PluginBridge::locate_python_executable();
        let mut cmd = std::process::Command::new(&python_bin);
        cmd.arg(&install_py).current_dir(plugin_dir);
        if let Some(bridge_dir) = super::plugin_bridge::PluginBridge::locate_bridge_dir() {
            let existing = std::env::var("PYTHONPATH").unwrap_or_default();
            let combined = if existing.is_empty() {
                bridge_dir.to_string_lossy().to_string()
            } else {
                format!("{}:{}", bridge_dir.display(), existing)
            };
            cmd.env("PYTHONPATH", combined);
        }
        if let Err(e) = cmd.status() {
            tracing::warn!("Plugin install hook failed for {}: {e}", plugin_dir.display());
        }
    }

    fn is_safe_plugin_dir_key(key: &str) -> bool {
        !key.is_empty()
            && key != "."
            && key != ".."
            && !key.contains('/')
            && !key.contains('\\')
    }

    /// Removes all saved configuration, data, and runtime cache directories for a plugin
    /// across both Native Ballista (`plugin_data/<id>`) and StreamController bridge
    /// (`settings/plugins/<id>`) storage roots, plus cache (`<cache_root>/plugins/<id>`).
    pub(crate) fn purge_plugin_config_dirs(
        data_root: &Path,
        cache_root: &Path,
        dir_keys: &[String],
    ) -> Result<Vec<PathBuf>, String> {
        let mut removed = Vec::new();
        for key in dir_keys {
            if !Self::is_safe_plugin_dir_key(key) {
                continue;
            }
            let candidates = [
                data_root.join("plugin_data").join(key),
                data_root.join("settings").join("plugins").join(key),
                cache_root.join("plugins").join(key),
            ];
            for dir in candidates {
                if dir.exists() {
                    fs::remove_dir_all(&dir).map_err(|e| {
                        format!(
                            "Failed to delete plugin configuration directory '{}': {e}",
                            dir.display()
                        )
                    })?;
                    tracing::info!("Deleted plugin configuration directory '{}'", dir.display());
                    removed.push(dir);
                }
            }
        }
        Ok(removed)
    }

    pub fn uninstall_plugin_with_options(
        &mut self,
        plugin_id: &str,
        delete_config: bool,
    ) -> Result<(), String> {
        if plugin_id == crate::native_sdk::BALLISTA_CORE_MARKET_ID {
            return Err("Ballista Core is a built-in pack and cannot be uninstalled.".to_string());
        }
        let discovered_path = self.plugins.get(plugin_id).map(|p| p.path.clone());
        let folder_name = discovered_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(|s| s.to_string());

        self.bridge
            .uninstall_plugin_with_options(plugin_id, delete_config);

        if Self::is_safe_plugin_dir_key(plugin_id) {
            let dest = self.plugins_dir.join(plugin_id);
            if dest.exists() {
                fs::remove_dir_all(&dest)
                    .map_err(|e| format!("Failed to remove plugin directory: {e}"))?;
            }
        }
        if let Some(ref p_path) = discovered_path {
            if p_path.exists() && p_path.starts_with(&self.plugins_dir) {
                fs::remove_dir_all(p_path)
                    .map_err(|e| format!("Failed to remove plugin directory: {e}"))?;
            }
        }

        self.plugins.remove(plugin_id);
        if let Ok(mut lock) = self.live_plugin_settings_rows.lock() {
            lock.remove(plugin_id);
        }
        if let Ok(mut lock) = self.plugin_has_settings.lock() {
            lock.remove(plugin_id);
        }
        if let Ok(mut lock) = self.plugin_init_errors.lock() {
            lock.remove(plugin_id);
        }

        if delete_config {
            let mut dir_keys = vec![plugin_id.to_string()];
            if let Some(fname) = folder_name {
                if !dir_keys.iter().any(|k| k == &fname) {
                    dir_keys.push(fname);
                }
            }
            let data_root = self
                .plugins_dir
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| glib::user_data_dir().join("ballista"));
            let cache_root = glib::user_cache_dir().join("ballista");
            Self::purge_plugin_config_dirs(&data_root, &cache_root, &dir_keys)?;
        }

        Ok(())
    }

    fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            let src_path = entry.path();
            let dst_path = dst.join(entry.file_name());
            if ty.is_dir() {
                if entry.file_name() != ".git" && entry.file_name() != "__pycache__" {
                    Self::copy_dir_all(&src_path, &dst_path)?;
                }
            } else {
                fs::copy(&src_path, &dst_path)?;
            }
        }
        Ok(())
    }

    pub fn launch_app_desktop(&self, desktop_id: &str) -> Result<(), String> {
        crate::plugins::ballista_core::launcher::launch_desktop_app(desktop_id, "");
        Ok(())
    }

    pub fn resolve_action_states(&self, plugin_id: &str, action_stem: &str) -> Vec<KeyAppearance> {
        let mut states = self.resolve_action_states_raw(plugin_id, action_stem);
        let (show_labels, _) = self.get_action_label_policy(plugin_id, action_stem);
        if !show_labels {
            for st in &mut states {
                st.title.clear();
                st.show_title = false;
            }
        }
        states
    }

    fn resolve_action_states_raw(&self, plugin_id: &str, action_stem: &str) -> Vec<KeyAppearance> {
        let display_title = format_action_name(action_stem);
        
        let plugin = match self.plugins.get(plugin_id) {
            Some(p) => p,
            None => {
                let mut app = KeyAppearance::default();
                app.title = display_title;
                app.show_title = true;
                return vec![app];
            }
        };

        // 0. Prefer explicit multi-state metadata declared by native / bridge plugins
        let full_id = format!("{plugin_id}::{action_stem}");
        if let Some(act_meta) = plugin.actions.iter().find(|a| {
            a.id == action_stem
                || a.id == full_id
                || a.id.rsplit("::").next() == Some(action_stem)
        }) {
            if act_meta.states.len() > 1 {
                return act_meta
                    .states
                    .iter()
                    .map(|st| {
                        let icon = if !st.default_icon.is_empty()
                            && Path::new(&st.default_icon).exists()
                        {
                            Some(st.default_icon.clone())
                        } else {
                            None
                        };
                        let mut app = KeyAppearance::default();
                        app.title = String::new();
                        app.show_title = true;
                        app.icon_path = icon;
                        app
                    })
                    .collect();
            }
        }

        let assets = plugin.path.join("assets");
        if !assets.exists() {
            let mut app = KeyAppearance::default();
            app.title = display_title;
            app.show_title = true;
            return vec![app];
        }

        let clean = action_stem.trim_end_matches("Action").trim_end_matches(".py");
        let snake = to_snake_case(clean);
        let kebab = to_kebab_case(clean);
        let raw_lower = clean.to_lowercase();

        // 1. Check specialized toggle pairs (e.g. DiscordSC InputMode)
        if snake == "input_mode" {
            let s0 = assets.join("input_voice_activity.png");
            let s1 = assets.join("input_push_to_talk.png");
            if s0.exists() && s1.exists() {
                return vec![
                    create_state_appearance(&display_title, Some(s0.to_string_lossy().to_string())),
                    create_state_appearance(&display_title, Some(s1.to_string_lossy().to_string())),
                ];
            }
        }

        // 2. Check binary pairs with "un-" prefix (e.g. undeafen.png / deafen.png, unmute.png / mute.png)
        for cand in &[&kebab, &snake, &raw_lower] {
            let s0 = assets.join(format!("un{cand}.png"));
            let s1 = assets.join(format!("{cand}.png"));
            if s0.exists() && s1.exists() {
                return vec![
                    create_state_appearance(&display_title, Some(s0.to_string_lossy().to_string())),
                    create_state_appearance(&display_title, Some(s1.to_string_lossy().to_string())),
                ];
            }
        }

        // 3. Check suffix-based state pairs (_inactive / _active, _off / _on, _talking)
        for cand in &[&kebab, &snake, &raw_lower] {
            let s0 = assets.join(format!("{cand}.png"));
            if s0.exists() {
                for active_suffix in &["_talking.png", "_active.png", "-active.png", "_on.png", "-on.png"] {
                    let s1 = assets.join(format!("{cand}{active_suffix}"));
                    if s1.exists() {
                        return vec![
                            create_state_appearance(&display_title, Some(s0.to_string_lossy().to_string())),
                            create_state_appearance(&display_title, Some(s1.to_string_lossy().to_string())),
                        ];
                    }
                }
            }

            let s0_off = assets.join(format!("{cand}_off.png"));
            let s1_on = assets.join(format!("{cand}_on.png"));
            if s0_off.exists() && s1_on.exists() {
                return vec![
                    create_state_appearance(&display_title, Some(s0_off.to_string_lossy().to_string())),
                    create_state_appearance(&display_title, Some(s1_on.to_string_lossy().to_string())),
                ];
            }
        }

        // 4. Check action source file for set_media(...) references (e.g. PowerToggleAction -> govee.png)
        let action_py = plugin.path.join("actions").join(action_stem).join(format!("{action_stem}.py"));
        let action_py_alt = plugin.path.join("actions").join(format!("{action_stem}.py"));
        let py_file = if action_py.exists() {
            Some(action_py)
        } else if action_py_alt.exists() {
            Some(action_py_alt)
        } else {
            None
        };

        if let Some(py) = py_file {
            if let Ok(content) = fs::read_to_string(&py) {
                if let Some(pos) = content.find("set_media") {
                    let slice = &content[pos..content.len().min(pos + 300)];
                    for ext in &[".png", ".svg", ".jpg", ".jpeg"] {
                        if let Some(end) = slice.find(ext) {
                            let start = slice[..end].rfind(|c: char| c == '/' || c == '"' || c == '\'').map_or(0, |idx| idx + 1);
                            let media_fname = &slice[start..end + ext.len()];
                            let cand = assets.join(media_fname);
                            if cand.exists() {
                                return vec![create_state_appearance(&display_title, Some(cand.to_string_lossy().to_string()))];
                            }
                        }
                    }
                }
            }
        }

        // 5. Check standalone button artwork (excluding sidebar action-* and store banners)
        for cand in &[&snake, &kebab, &raw_lower] {
            let s = assets.join(format!("{cand}.png"));
            if s.exists() {
                return vec![create_state_appearance(&display_title, Some(s.to_string_lossy().to_string()))];
            }
        }

        // 6. Fallback: check PluginAssetContext::find_action_icon
        let icon_path = PluginAssetContext::load(&plugin.path).find_action_icon(action_stem);
        if std::path::Path::new(&icon_path).exists() {
            vec![create_state_appearance(&display_title, Some(icon_path))]
        } else {
            let mut app = KeyAppearance::default();
            app.title = display_title;
            app.show_title = true;
            vec![app]
        }
    }

    pub fn get_action_config_rows(&self, plugin_id: &str, action_id: &str) -> Vec<ActionConfigRow> {
        if let Some(plugin) = self.plugins.get(plugin_id) {
            for act in &plugin.actions {
                if act.id == action_id || act.id.ends_with(action_id) || action_id.ends_with(&act.id) {
                    return act.config_rows.clone();
                }
            }
        }
        for plugin in self.plugins.values() {
            for act in &plugin.actions {
                if act.id == action_id || act.id.ends_with(action_id) || action_id.ends_with(&act.id) {
                    return act.config_rows.clone();
                }
            }
        }
        Vec::new()
    }

    pub fn get_action_states_meta(
        &self,
        plugin_id: &str,
        action_id: &str,
    ) -> Vec<super::plugin_bridge::BridgeActionStateMeta> {
        let stem = action_id.rsplit("::").next().unwrap_or(action_id);
        if let Some(plugin) = self.plugins.get(plugin_id) {
            for act in &plugin.actions {
                if act.id == action_id
                    || act.id.rsplit("::").next() == Some(stem)
                {
                    return act.states.clone();
                }
            }
        }
        Vec::new()
    }

    /// Returns `(show_labels, editable_labels)` for an external plugin action,
    /// defaulting to `(true, true)` when not explicitly declared.
    pub fn get_action_label_policy(&self, plugin_id: &str, action_id: &str) -> (bool, bool) {
        let stem = action_id.rsplit("::").next().unwrap_or(action_id);
        if let Some(plugin) = self.plugins.get(plugin_id) {
            if let Some(act) = plugin.actions.iter().find(|a| a.id == action_id) {
                return (act.show_labels, act.editable_labels);
            }
            if let Some(act) = plugin
                .actions
                .iter()
                .find(|a| a.id.rsplit("::").next() == Some(stem))
            {
                return (act.show_labels, act.editable_labels);
            }
        }
        (true, true)
    }

    /// Snapshot of all external plugin action `editable_labels` policies for `NativePluginHost`.
    pub fn external_editable_labels_snapshot(&self) -> HashMap<String, Vec<(String, bool)>> {
        self.plugins
            .iter()
            .map(|(pid, plugin)| {
                let entries = plugin
                    .actions
                    .iter()
                    .map(|a| (a.id.clone(), a.editable_labels))
                    .collect();
                (pid.clone(), entries)
            })
            .collect()
    }
}

fn resolve_native_entrypoint(plugin_dir: &Path, manifest: &serde_json::Value) -> Option<PathBuf> {
    let arch_key = format!("linux-{}", std::env::consts::ARCH);
    if let Some(ep) = manifest.get("entrypoint") {
        if let Some(rel) = ep.as_str() {
            let p = plugin_dir.join(rel);
            if p.is_file() {
                return Some(p);
            }
        } else if let Some(obj) = ep.as_object() {
            if let Some(rel) = obj.get(&arch_key).and_then(|v| v.as_str()) {
                let p = plugin_dir.join(rel);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    // Fallback: locate first binary inside bin/linux-<arch>/
    let arch_dir = plugin_dir.join("bin").join(&arch_key);
    if let Ok(entries) = fs::read_dir(&arch_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn create_state_appearance(title: &str, icon_path: Option<String>) -> KeyAppearance {
    let mut app = KeyAppearance::default();
    app.title = title.to_string();
    app.show_title = icon_path.is_none();
    app.icon_path = icon_path;
    app.icon_scale = 100;
    app.bg_color = None;
    app
}

fn format_action_name(raw: &str) -> String {
    let clean = raw.trim_end_matches("Action").trim_end_matches(".py");
    if clean.is_empty() {
        return raw.to_string();
    }
    let mut result = String::new();
    for (i, ch) in clean.chars().enumerate() {
        if ch.is_uppercase() && i > 0 {
            result.push(' ');
        }
        result.push(ch);
    }
    result
}

fn to_snake_case(s: &str) -> String {
    let mut result = String::new();
    for (i, ch) in s.chars().enumerate() {
        if ch.is_uppercase() {
            if i > 0 {
                result.push('_');
            }
            for lc in ch.to_lowercase() {
                result.push(lc);
            }
        } else {
            result.push(ch);
        }
    }
    result
}

fn to_kebab_case(s: &str) -> String {
    let mut result = String::new();
    for (i, ch) in s.chars().enumerate() {
        if ch.is_uppercase() {
            if i > 0 {
                result.push('-');
            }
            for lc in ch.to_lowercase() {
                result.push(lc);
            }
        } else {
            result.push(ch);
        }
    }
    result
}

/// Pre-loaded per-plugin asset listing and `main.py` contents so `rescan_plugins()` reads
/// each plugin's files once instead of O(N_actions) repeated reads & stat() probes.
struct PluginAssetContext {
    assets_dir: PathBuf,
    asset_files: std::collections::HashSet<String>,
    main_py_content: Option<String>,
}

impl PluginAssetContext {
    fn load(plugin_dir: &Path) -> Self {
        let assets_dir = plugin_dir.join("assets");
        let mut asset_files = std::collections::HashSet::new();
        if let Ok(entries) = fs::read_dir(&assets_dir) {
            for e in entries.flatten() {
                if let Some(name) = e.file_name().to_str() {
                    asset_files.insert(name.to_string());
                }
            }
        }
        let main_py_content = if !asset_files.is_empty() {
            fs::read_to_string(plugin_dir.join("main.py")).ok()
        } else {
            None
        };
        Self {
            assets_dir,
            asset_files,
            main_py_content,
        }
    }

    fn find_action_icon(&self, action_stem: &str) -> String {
        if self.asset_files.is_empty() {
            return "system-run-symbolic".into();
        }

        // 1. Priority: Extract author-declared ActionHolder icon directly from main.py if present
        if let Some(ref content) = self.main_py_content {
            if let Some(pos) = content.find(action_stem) {
                let slice = &content[pos..content.len().min(pos + 600)];
                for line in slice.lines().take(15) {
                    if line.contains("icon=") || line.contains("assets") {
                        for ext in &[".png", ".svg", ".jpg", ".jpeg"] {
                            if let Some(end) = line.find(ext) {
                                let start = line[..end]
                                    .rfind(|c: char| c == '/' || c == '"' || c == '\'')
                                    .map_or(0, |idx| idx + 1);
                                let icon_filename = &line[start..end + ext.len()];
                                if !icon_filename.is_empty()
                                    && !icon_filename.contains("thumbnail")
                                    && !icon_filename.contains("banner")
                                    && self.asset_files.contains(icon_filename)
                                {
                                    return self.assets_dir.join(icon_filename).to_string_lossy().to_string();
                                }
                            }
                        }
                    }
                }
            }
        }

        let clean = action_stem.trim_end_matches("Action").trim_end_matches(".py");
        let snake = to_snake_case(clean);
        let kebab = to_kebab_case(clean);
        let raw_stem_lower = action_stem.to_lowercase();

        let candidates = [
            format!("action-{kebab}.png"),
            format!("action-{kebab}.svg"),
            format!("action_{snake}.png"),
            format!("action_{snake}.svg"),
            format!("{snake}_action.png"),
            format!("{snake}_action.svg"),
            format!("{snake}.png"),
            format!("{snake}.svg"),
            format!("{kebab}.png"),
            format!("{kebab}.svg"),
            format!("{action_stem}.png"),
            format!("{raw_stem_lower}.png"),
            format!("{clean}.png"),
            format!("{}.png", clean.to_lowercase()),
            "action.png".into(),
            "action_launch.png".into(),
        ];

        for fname in &candidates {
            if fname.contains("thumbnail") || fname.contains("banner") || fname.contains("preview") {
                continue;
            }
            if self.asset_files.contains(fname.as_str()) {
                return self.assets_dir.join(fname).to_string_lossy().to_string();
            }
        }

        for sq in ["icon.png", "plugin_icon.png", "logo.png"] {
            if self.asset_files.contains(sq) {
                return self.assets_dir.join(sq).to_string_lossy().to_string();
            }
        }

        "system-run-symbolic".into()
    }
}

pub fn extract_row_arg(chunk: &str, param: &str) -> Option<String> {
    let needle = format!("{param}=");
    let pos = chunk.find(&needle)?;
    let after = &chunk[pos + needle.len()..];
    let quote_idx = after.find(|c| c == '"' || c == '\'')?;
    let quote_char = after.as_bytes()[quote_idx] as char;
    let rest = &after[quote_idx + 1..];
    let end_quote = rest.find(quote_char)?;
    Some(rest[..end_quote].to_string())
}

pub fn parse_action_config_rows(action_py_path: &Path) -> Vec<ActionConfigRow> {
    if !action_py_path.exists() {
        return Vec::new();
    }
    let content = match fs::read_to_string(action_py_path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };

    let idx = match content.find("def get_config_rows(") {
        Some(i) => i,
        None => return Vec::new(),
    };

    let slice = &content[idx..content.len().min(idx + 3500)];
    let end_idx = slice[20..].find("\n    def ").map(|i| i + 20).unwrap_or(slice.len());
    let body = &slice[..end_idx];

    let mut rows = Vec::new();
    let mut pos = 0;
    while let Some(adw_pos) = body[pos..].find("Adw.") {
        let actual_pos = pos + adw_pos;
        let end_call = match body[actual_pos..].find(')') {
            Some(e) => actual_pos + e,
            None => break,
        };
        let chunk = &body[actual_pos..=end_call];
        pos = end_call + 1;

        let row_type = if chunk.contains("ComboRow") {
            "ComboRow"
        } else if chunk.contains("SwitchRow") {
            "SwitchRow"
        } else if chunk.contains("EntryRow") {
            "EntryRow"
        } else if chunk.contains("SpinRow") {
            "SpinRow"
        } else {
            continue;
        };

        let title = extract_row_arg(chunk, "title").unwrap_or_else(|| "Setting".into());
        let subtitle = extract_row_arg(chunk, "subtitle").unwrap_or_default();

        let clean_key = title
            .chars()
            .map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
            .collect::<String>()
            .split('_')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("_");

        match row_type {
            "ComboRow" => {
                let lt = title.to_lowercase();
                let options = if lt.contains("server") {
                    vec!["Select a Server...".into(), "Current Active Call".into(), "My Discord Server".into()]
                } else if lt.contains("channel") {
                    vec!["Select a Channel...".into(), "General Voice".into(), "Gaming Room".into(), "Lounge".into()]
                } else if lt.contains("volume step") {
                    vec!["1%".into(), "2%".into(), "5%".into(), "10%".into()]
                } else if lt.contains("sound") {
                    vec!["Select Sound...".into(), "Airhorn".into(), "Applause".into(), "Buzzer".into(), "Victory Fanfare".into()]
                } else if lt.contains("device") {
                    vec!["Select Govee Device...".into(), "Living Room Light".into(), "Desk Strip".into()]
                } else if lt.contains("mode") || lt.contains("action type") {
                    vec!["Toggle Power".into(), "Set Brightness".into(), "Set Color".into(), "Apply Scene".into()]
                } else if lt.contains("scene") {
                    vec!["Select Scene...".into(), "Sunrise".into(), "Sunset".into(), "Reading".into(), "Night".into()]
                } else {
                    vec!["Select Option...".into()]
                };

                rows.push(ActionConfigRow {
                    key: clean_key,
                    setting_type: ActionSettingType::Combo {
                        title,
                        subtitle,
                        options,
                        default_idx: 0,
                    },
                });
            }
            "SwitchRow" => {
                let default_active = chunk.contains("True") || body.contains(&format!("{}.set_active(True)", clean_key));
                rows.push(ActionConfigRow {
                    key: clean_key,
                    setting_type: ActionSettingType::Switch {
                        title,
                        subtitle,
                        default_active,
                    },
                });
            }
            "EntryRow" => {
                rows.push(ActionConfigRow {
                    key: clean_key,
                    setting_type: ActionSettingType::Text {
                        title,
                        subtitle,
                        default_text: String::new(),
                    },
                });
            }
            "SpinRow" => {
                rows.push(ActionConfigRow {
                    key: clean_key,
                    setting_type: ActionSettingType::Spin {
                        title,
                        subtitle,
                        min: 0.0,
                        max: 100.0,
                        step: 1.0,
                        default_val: 50.0,
                    },
                });
            }
            _ => {}
        }
    }

    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ballista_pm_test_{tag}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create temp root");
        root
    }

    #[test]
    fn purge_plugin_config_dirs_destroys_native_bridge_and_cache_and_rejects_traversal() {
        let root = make_temp_root("purge");
        let data_root = root.join("data");
        let cache_root = root.join("cache");

        // Native plugin data dir, StreamController bridge settings dir (including alias folder), and cache dir
        let native_cfg = data_root.join("plugin_data").join("com_example_Plug");
        let sc_cfg = data_root.join("settings").join("plugins").join("com_example_Plug");
        let alias_cfg = data_root.join("settings").join("plugins").join("ExampleFolder");
        let cache_dir = cache_root.join("plugins").join("com_example_Plug");
        let unrelated_cfg = data_root.join("plugin_data").join("com_other_Safe");

        for dir in [&native_cfg, &sc_cfg, &alias_cfg, &cache_dir, &unrelated_cfg] {
            fs::create_dir_all(dir).expect("create test dir");
            fs::write(dir.join("config.json"), b"{\"secret\":\"123\"}").expect("write cfg");
        }

        // Unsafe keys must be ignored and never escape the plugin subdirectories
        let sentinel = root.join("sentinel.txt");
        fs::write(&sentinel, b"keep").expect("write sentinel");

        let removed = PluginManager::purge_plugin_config_dirs(
            &data_root,
            &cache_root,
            &[
                "com_example_Plug".to_string(),
                "ExampleFolder".to_string(),
                "..".to_string(),
                "../data".to_string(),
                "".to_string(),
            ],
        )
        .expect("purge succeeds");

        assert_eq!(removed.len(), 4);
        assert!(!native_cfg.exists());
        assert!(!sc_cfg.exists());
        assert!(!alias_cfg.exists());
        assert!(!cache_dir.exists());
        assert!(unrelated_cfg.exists(), "unrelated plugin config must stay intact");
        assert!(sentinel.exists(), "path traversal keys must be rejected");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn uninstall_plugin_with_options_respects_keep_vs_delete_config() {
        let root = make_temp_root("uninstall_opts");
        let data_root = root.join("ballista");
        let plugins_dir = data_root.join("plugins");
        fs::create_dir_all(&plugins_dir).expect("create plugins dir");

        let make_pm = |dir: PathBuf| PluginManager {
            plugins_dir: dir,
            plugins: HashMap::new(),
            installed_apps: Vec::new(),
            bridge: super::super::plugin_bridge::PluginBridge::new(),
            live_config_rows: Arc::new(Mutex::new(HashMap::new())),
            cached_uuid_config_rows: Arc::new(Mutex::new(HashMap::new())),
            live_plugin_settings_rows: Arc::new(Mutex::new(HashMap::new())),
            plugin_has_settings: Arc::new(Mutex::new(HashMap::new())),
            plugin_init_errors: Arc::new(Mutex::new(HashMap::new())),
        };

        // 1. Keep configuration (delete_config = false)
        let pid_keep = "com_test_KeepPlugin";
        let p_keep_dir = plugins_dir.join(pid_keep);
        let p_keep_data = data_root.join("plugin_data").join(pid_keep);
        let p_keep_settings = data_root.join("settings").join("plugins").join(pid_keep);
        for d in [&p_keep_dir, &p_keep_data, &p_keep_settings] {
            fs::create_dir_all(d).expect("mkdir");
            fs::write(d.join("config.json"), b"{}").expect("write");
        }
        let mut pm = make_pm(plugins_dir.clone());
        pm.uninstall_plugin_with_options(pid_keep, false)
            .expect("uninstall keeping config");
        assert!(!p_keep_dir.exists(), "plugin installation dir should be removed");
        assert!(p_keep_data.exists(), "plugin_data should be kept when delete_config=false");
        assert!(p_keep_settings.exists(), "settings/plugins should be kept when delete_config=false");

        // 2. Delete configuration (delete_config = true)
        let pid_del = "com_test_DeletePlugin";
        let p_del_dir = plugins_dir.join(pid_del);
        let p_del_data = data_root.join("plugin_data").join(pid_del);
        let p_del_settings = data_root.join("settings").join("plugins").join(pid_del);
        for d in [&p_del_dir, &p_del_data, &p_del_settings] {
            fs::create_dir_all(d).expect("mkdir");
            fs::write(d.join("config.json"), b"{}").expect("write");
        }
        pm.uninstall_plugin_with_options(pid_del, true)
            .expect("uninstall deleting config");
        assert!(!p_del_dir.exists(), "plugin installation dir should be removed");
        assert!(!p_del_data.exists(), "plugin_data MUST be destroyed when delete_config=true");
        assert!(!p_del_settings.exists(), "settings/plugins MUST be destroyed when delete_config=true");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn external_action_label_policy_suppresses_default_titles_and_exports_editability() {
        let root = make_temp_root("label_policy");
        let plugin_dir = root.join("com_dev_HomeAssistant");
        fs::create_dir_all(&plugin_dir).expect("mkdir plugin");

        let mut pm = PluginManager {
            plugins_dir: root.clone(),
            plugins: HashMap::new(),
            installed_apps: Vec::new(),
            bridge: super::super::plugin_bridge::PluginBridge::new(),
            live_config_rows: Arc::new(Mutex::new(HashMap::new())),
            cached_uuid_config_rows: Arc::new(Mutex::new(HashMap::new())),
            live_plugin_settings_rows: Arc::new(Mutex::new(HashMap::new())),
            plugin_has_settings: Arc::new(Mutex::new(HashMap::new())),
            plugin_init_errors: Arc::new(Mutex::new(HashMap::new())),
        };
        pm.plugins.insert(
            "com_dev_HomeAssistant".into(),
            DiscoveredPlugin {
                id: "com_dev_HomeAssistant".into(),
                name: "Home Assistant".into(),
                author: "dev".into(),
                version: "1.0.0".into(),
                description: String::new(),
                path: plugin_dir,
                actions: Vec::new(),
                is_native: true,
            },
        );

        let metas: Vec<super::super::plugin_bridge::BridgeActionMeta> = serde_json::from_str(
            r#"[
                {"action_id":"com_dev_HomeAssistant::LightAction","action_name":"Light"},
                {"action_id":"com_dev_HomeAssistant::SensorCard","action_name":"Sensor","show_labels":false},
                {"action_id":"com_dev_HomeAssistant::CleanToggle","action_name":"Toggle","show_labels":false,"editable_labels":true,"states":[{"label":"Off"},{"label":"On"}]},
                {"action_id":"com_dev_HomeAssistant::StatusBadge","action_name":"Status","show_labels":true,"editable_labels":false}
            ]"#,
        )
        .unwrap();

        pm.apply_bridge_plugin_metadata("com_dev_HomeAssistant", "Home Assistant", false, &metas);

        assert_eq!(pm.get_action_label_policy("com_dev_HomeAssistant", "LightAction"), (true, true));
        assert_eq!(pm.get_action_label_policy("com_dev_HomeAssistant", "com_dev_HomeAssistant::SensorCard"), (false, false));
        assert_eq!(pm.get_action_label_policy("com_dev_HomeAssistant", "CleanToggle"), (false, true));
        assert_eq!(pm.get_action_label_policy("com_dev_HomeAssistant", "StatusBadge"), (true, false));

        // show_labels=true keeps default display title & show_title=true when no icon asset exists
        let light_states = pm.resolve_action_states("com_dev_HomeAssistant", "LightAction");
        assert_eq!(light_states.len(), 1);
        assert_eq!(light_states[0].title, "Light");
        assert!(light_states[0].show_title);

        // show_labels=false suppresses default title & sets show_title=false on single-state & multi-state
        let sensor_states = pm.resolve_action_states("com_dev_HomeAssistant", "SensorCard");
        assert_eq!(sensor_states.len(), 1);
        assert!(sensor_states[0].title.is_empty());
        assert!(!sensor_states[0].show_title);

        let toggle_states = pm.resolve_action_states("com_dev_HomeAssistant", "CleanToggle");
        assert_eq!(toggle_states.len(), 2);
        for st in &toggle_states {
            assert!(st.title.is_empty());
            assert!(!st.show_title);
        }

        let snap = pm.external_editable_labels_snapshot();
        let entries = snap.get("com_dev_HomeAssistant").expect("plugin snapshot");
        assert_eq!(
            entries,
            &vec![
                ("com_dev_HomeAssistant::LightAction".to_string(), true),
                ("com_dev_HomeAssistant::SensorCard".to_string(), false),
                ("com_dev_HomeAssistant::CleanToggle".to_string(), true),
                ("com_dev_HomeAssistant::StatusBadge".to_string(), false),
            ]
        );

        let _ = fs::remove_dir_all(&root);
    }
}
