use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

thread_local! {
    static CACHED_WINDOW_STATE: RefCell<Option<WindowState>> = const { RefCell::new(None) };
    static PENDING_SAVE_TIMER: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CloseBehavior {
    #[default]
    Ask,
    MinimizeToTray,
    Quit,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppTheme {
    #[default]
    MidnightDark,
    System,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockPlacement {
    Left,
    Right,
    Top,
    Bottom,
    Floating,
}

impl DockPlacement {
    pub fn is_vertical_edge(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct WindowState {
    pub window_width: i32,
    pub window_height: i32,
    pub sidebar_position: i32,
    /// Persisted width (in pixels) of the right-hand Actions sidebar.
    /// When 0 (legacy configs), derived from `window_width - sidebar_position`.
    #[serde(default)]
    pub sidebar_width: i32,
    /// Whether the right-hand Actions sidebar is currently collapsed/hidden
    #[serde(default)]
    pub sidebar_hidden: bool,
    pub work_paned_position: i32,
    /// Persisted height (in pixels) of the bottom Appearance / Action Settings inspector.
    /// When 0 (legacy configs), derived from `window_height - work_paned_position`.
    #[serde(default)]
    pub inspector_height: i32,
    /// Whether the bottom Appearance / Action Settings inspector is currently collapsed/hidden
    #[serde(default)]
    pub inspector_hidden: bool,
    #[serde(default)]
    pub close_behavior: CloseBehavior,
    /// Application visual theme (Midnight Dark vs Follow System)
    #[serde(default)]
    pub app_theme: AppTheme,
    /// Per-device brightness (keyed by device serial or fallback path), 0..=100
    #[serde(default)]
    pub device_brightness: HashMap<String, u8>,
    /// Custom user device display names (keyed by device stable_key)
    #[serde(default)]
    pub device_names: HashMap<String, String>,
    /// Plugin IDs whose category group is collapsed in the Actions sidebar
    #[serde(default)]
    pub collapsed_sidebar_plugins: HashSet<String>,
    /// Paired Network Deck endpoints (e.g. ["192.168.50.223:5343"])
    #[serde(default)]
    pub paired_network_decks: Vec<String>,
    /// Whether to show automatic update-check popups on startup
    #[serde(default = "default_auto_update_check")]
    pub auto_update_check: bool,
    /// When true (default), dock panels cannot be dragged/moved/popped out; resizing & hiding still work.
    #[serde(default = "default_docks_locked")]
    pub docks_locked: bool,
    /// When true (default), Left/Right docks span full window height and Top/Bottom docks sit between them.
    #[serde(default = "default_full_height_docks")]
    pub full_height_docks: bool,
    /// Dock placement of the Actions sidebar (defaults to Right).
    #[serde(default = "default_sidebar_dock")]
    pub sidebar_dock: DockPlacement,
    /// Dock placement of the Button Settings / Property Inspector (defaults to Bottom).
    #[serde(default = "default_inspector_dock")]
    pub inspector_dock: DockPlacement,
    /// Last non-floating dock edge for Actions sidebar (used when re-docking from Floating).
    #[serde(default = "default_sidebar_dock")]
    pub sidebar_last_dock: DockPlacement,
    /// Last non-floating dock edge for Button Settings (used when re-docking from Floating).
    #[serde(default = "default_inspector_dock")]
    pub inspector_last_dock: DockPlacement,
    /// Persisted height (in pixels) when the Actions sidebar is docked Top or Bottom.
    #[serde(default = "default_sidebar_height")]
    pub sidebar_height: i32,
    /// Persisted width (in pixels) when Button Settings is docked Left or Right.
    #[serde(default = "default_inspector_width")]
    pub inspector_width: i32,
    /// Floating window dimensions for popped-out Actions sidebar.
    #[serde(default = "default_sidebar_floating_width")]
    pub sidebar_floating_width: i32,
    #[serde(default = "default_sidebar_floating_height")]
    pub sidebar_floating_height: i32,
    /// Floating window dimensions for popped-out Button Settings inspector.
    #[serde(default = "default_inspector_floating_width")]
    pub inspector_floating_width: i32,
    #[serde(default = "default_inspector_floating_height")]
    pub inspector_floating_height: i32,
    /// Per-device Smart Profiles master enable toggle (keyed by `device.stable_key()`, defaults to `false`).
    #[serde(default)]
    pub smart_profiles_enabled: HashMap<String, bool>,
    /// Per-device "Return to Default Profile" toggle for unlinked apps (defaults to `true`).
    #[serde(default)]
    pub smart_profiles_return_to_default: HashMap<String, bool>,
    /// Global pause gate controlled by the GNOME Quick Settings "Ballista" toggle pill (defaults to `false`).
    #[serde(default)]
    pub smart_profiles_global_paused: bool,
}

fn default_auto_update_check() -> bool {
    true
}

fn default_docks_locked() -> bool {
    true
}

fn default_full_height_docks() -> bool {
    true
}

fn default_sidebar_dock() -> DockPlacement {
    DockPlacement::Right
}

fn default_inspector_dock() -> DockPlacement {
    DockPlacement::Bottom
}

fn default_sidebar_height() -> i32 {
    240
}

fn default_inspector_width() -> i32 {
    400
}

fn default_sidebar_floating_width() -> i32 {
    340
}

fn default_sidebar_floating_height() -> i32 {
    640
}

fn default_inspector_floating_width() -> i32 {
    620
}

fn default_inspector_floating_height() -> i32 {
    440
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            window_width: 1160,
            window_height: 780,
            sidebar_position: 820,
            sidebar_width: 320,
            sidebar_hidden: false,
            work_paned_position: 440,
            inspector_height: 300,
            inspector_hidden: false,
            close_behavior: CloseBehavior::Ask,
            app_theme: AppTheme::MidnightDark,
            device_brightness: HashMap::new(),
            device_names: HashMap::new(),
            collapsed_sidebar_plugins: HashSet::new(),
            paired_network_decks: Vec::new(),
            auto_update_check: true,
            docks_locked: true,
            full_height_docks: true,
            sidebar_dock: DockPlacement::Right,
            inspector_dock: DockPlacement::Bottom,
            sidebar_last_dock: DockPlacement::Right,
            inspector_last_dock: DockPlacement::Bottom,
            sidebar_height: 240,
            inspector_width: 400,
            sidebar_floating_width: 340,
            sidebar_floating_height: 640,
            inspector_floating_width: 620,
            inspector_floating_height: 440,
            smart_profiles_enabled: HashMap::new(),
            smart_profiles_return_to_default: HashMap::new(),
            smart_profiles_global_paused: false,
        }
    }
}

impl WindowState {
    pub fn config_path() -> PathBuf {
        glib::user_config_dir()
            .join("ballista")
            .join("window_state.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if path.exists() {
            if let Ok(data) = fs::read_to_string(&path) {
                if let Ok(state) = serde_json::from_str::<Self>(&data) {
                    return state;
                }
            }
        }
        Self::default()
    }

    /// Returns a fast in-memory cached snapshot on the GTK main thread, loading from disk once.
    pub fn load_cached() -> Self {
        CACHED_WINDOW_STATE.with(|cell| {
            let mut slot = cell.borrow_mut();
            if let Some(ref st) = *slot {
                return st.clone();
            }
            let loaded = Self::load();
            *slot = Some(loaded.clone());
            loaded
        })
    }

    /// Mutates the cached `WindowState` in memory and coalesces disk writes (~200ms debounce)
    /// so dragging splitters, brightness sliders, or rotating dials never stalls the UI thread.
    pub fn mutate_debounced(f: impl FnOnce(&mut Self)) {
        CACHED_WINDOW_STATE.with(|cell| {
            let mut slot = cell.borrow_mut();
            let st = slot.get_or_insert_with(Self::load);
            f(st);
        });
        if !gtk::is_initialized_main_thread() {
            Self::flush_pending_save();
            return;
        }
        PENDING_SAVE_TIMER.with(|timer| {
            if let Some(old) = timer.borrow_mut().take() {
                old.remove();
            }
            let id = glib::timeout_add_local_once(std::time::Duration::from_millis(200), || {
                PENDING_SAVE_TIMER.with(|t| {
                    *t.borrow_mut() = None;
                });
                CACHED_WINDOW_STATE.with(|cell| {
                    if let Some(ref st) = *cell.borrow() {
                        st.write_to_disk();
                    }
                });
            });
            *timer.borrow_mut() = Some(id);
        });
    }

    /// Immediately writes any pending debounced `WindowState` mutations to disk (safe on shutdown).
    pub fn flush_pending_save() {
        let had_pending = PENDING_SAVE_TIMER.with(|timer| {
            if let Some(id) = timer.borrow_mut().take() {
                id.remove();
                true
            } else {
                false
            }
        });
        if had_pending {
            CACHED_WINDOW_STATE.with(|cell| {
                if let Some(ref st) = *cell.borrow() {
                    st.write_to_disk();
                }
            });
        }
    }

    fn write_to_disk(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(data) = serde_json::to_string_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, &data).is_ok() {
                let _ = fs::rename(&tmp, &path);
            } else {
                let _ = fs::write(&path, &data);
            }
        }
    }

    pub fn save(&self) {
        // Cancel any queued debounced write and keep the in-memory cache coherent
        PENDING_SAVE_TIMER.with(|timer| {
            if let Some(id) = timer.borrow_mut().take() {
                id.remove();
            }
        });
        CACHED_WINDOW_STATE.with(|cell| {
            *cell.borrow_mut() = Some(self.clone());
        });
        self.write_to_disk();
    }

    pub fn brightness_for(&self, device_key: &str) -> u8 {
        self.device_brightness
            .get(device_key)
            .copied()
            .unwrap_or(80)
            .min(100)
    }

    pub fn set_brightness_for(&mut self, device_key: &str, pct: u8) {
        self.device_brightness
            .insert(device_key.to_string(), pct.min(100));
    }

    pub fn name_for(&self, device_key: &str, default_name: &str) -> String {
        self.device_names
            .get(device_key)
            .cloned()
            .unwrap_or_else(|| default_name.to_string())
    }

    pub fn set_name_for(&mut self, device_key: &str, name: &str) {
        let clean = name.trim();
        if clean.is_empty() {
            self.device_names.remove(device_key);
        } else {
            self.device_names.insert(device_key.to_string(), clean.to_string());
        }
    }

    pub fn is_sidebar_plugin_collapsed(&self, plugin_id: &str) -> bool {
        self.collapsed_sidebar_plugins.contains(plugin_id)
    }

    pub fn set_sidebar_plugin_collapsed(&mut self, plugin_id: &str, collapsed: bool) {
        if collapsed {
            self.collapsed_sidebar_plugins.insert(plugin_id.to_string());
        } else {
            self.collapsed_sidebar_plugins.remove(plugin_id);
        }
    }

    pub fn smart_profiles_enabled_for(&self, device_key: &str) -> bool {
        self.smart_profiles_enabled
            .get(device_key)
            .copied()
            .unwrap_or(false)
    }

    pub fn set_smart_profiles_enabled_for(&mut self, device_key: &str, enabled: bool) {
        self.smart_profiles_enabled
            .insert(device_key.to_string(), enabled);
    }

    pub fn smart_profiles_return_to_default_for(&self, device_key: &str) -> bool {
        self.smart_profiles_return_to_default
            .get(device_key)
            .copied()
            .unwrap_or(true)
    }

    pub fn set_smart_profiles_return_to_default_for(&mut self, device_key: &str, enabled: bool) {
        self.smart_profiles_return_to_default
            .insert(device_key.to_string(), enabled);
    }

    pub fn any_smart_profiles_enabled(&self) -> bool {
        self.smart_profiles_enabled.values().any(|&v| v)
    }

    /// Returns the persisted sidebar width clamped to safe bounds, gracefully deriving
    /// from legacy `window_width - sidebar_position` when migrating older `window_state.json`.
    pub fn resolved_sidebar_width(&self) -> i32 {
        if self.sidebar_width >= 220 {
            self.sidebar_width.clamp(220, 560)
        } else {
            let derived = self.window_width - self.sidebar_position;
            if (220..=560).contains(&derived) {
                derived
            } else {
                320
            }
        }
    }

    /// Returns the persisted bottom inspector height clamped to safe bounds, gracefully deriving
    /// from legacy `window_height - work_paned_position` when migrating older `window_state.json`.
    pub fn resolved_inspector_height(&self) -> i32 {
        if self.inspector_height >= 160 {
            self.inspector_height.clamp(160, 620)
        } else {
            let derived = self.window_height - self.work_paned_position - 48;
            if (160..=620).contains(&derived) {
                derived
            } else {
                300
            }
        }
    }

    pub fn resolved_sidebar_height(&self) -> i32 {
        if self.sidebar_height >= 150 {
            self.sidebar_height.clamp(150, 520)
        } else {
            240
        }
    }

    pub fn resolved_inspector_width(&self) -> i32 {
        if self.inspector_width >= 280 {
            self.inspector_width.clamp(280, 660)
        } else {
            400
        }
    }

    pub fn resolved_sidebar_last_dock(&self) -> DockPlacement {
        if self.sidebar_last_dock == DockPlacement::Floating {
            DockPlacement::Right
        } else {
            self.sidebar_last_dock
        }
    }

    pub fn resolved_inspector_last_dock(&self) -> DockPlacement {
        if self.inspector_last_dock == DockPlacement::Floating {
            DockPlacement::Bottom
        } else {
            self.inspector_last_dock
        }
    }

    pub fn reset_dock_layout(&mut self) {
        self.docks_locked = true;
        self.full_height_docks = true;
        self.sidebar_dock = DockPlacement::Right;
        self.inspector_dock = DockPlacement::Bottom;
        self.sidebar_last_dock = DockPlacement::Right;
        self.inspector_last_dock = DockPlacement::Bottom;
        self.sidebar_hidden = false;
        self.inspector_hidden = false;
        self.sidebar_width = 320;
        self.sidebar_height = 240;
        self.inspector_height = 300;
        self.inspector_width = 400;
        self.sidebar_floating_width = 340;
        self.sidebar_floating_height = 640;
        self.inspector_floating_width = 620;
        self.inspector_floating_height = 440;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_collapsed_state_persists_through_serde() {
        let mut st = WindowState::default();
        assert!(!st.is_sidebar_plugin_collapsed("com_oparada_MusicAssistant"));
        st.set_sidebar_plugin_collapsed("com_oparada_MusicAssistant", true);
        assert!(st.is_sidebar_plugin_collapsed("com_oparada_MusicAssistant"));

        let json = serde_json::to_string(&st).unwrap();
        let restored: WindowState = serde_json::from_str(&json).unwrap();
        assert!(restored.is_sidebar_plugin_collapsed("com_oparada_MusicAssistant"));
        assert!(!restored.is_sidebar_plugin_collapsed("com.ballista.core"));

        let mut restored = restored;
        restored.set_sidebar_plugin_collapsed("com_oparada_MusicAssistant", false);
        assert!(!restored.is_sidebar_plugin_collapsed("com_oparada_MusicAssistant"));
    }

    #[test]
    fn app_theme_defaults_to_midnight_and_persists_through_serde() {
        let mut st = WindowState::default();
        assert_eq!(st.app_theme, AppTheme::MidnightDark);

        st.app_theme = AppTheme::System;
        let json = serde_json::to_string(&st).unwrap();
        let restored: WindowState = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.app_theme, AppTheme::System);

        // Legacy window_state.json without app_theme field defaults to MidnightDark
        let legacy = r#"{"window_width":1160,"window_height":780,"sidebar_position":820,"work_paned_position":440}"#;
        let parsed: WindowState = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.app_theme, AppTheme::MidnightDark);
        assert!(!parsed.sidebar_hidden);
        assert_eq!(parsed.resolved_sidebar_width(), 340);
    }

    #[test]
    fn sidebar_hidden_persists_through_serde() {
        let mut st = WindowState::default();
        assert!(!st.sidebar_hidden);
        st.sidebar_hidden = true;
        st.sidebar_width = 290;

        let json = serde_json::to_string(&st).unwrap();
        let restored: WindowState = serde_json::from_str(&json).unwrap();
        assert!(restored.sidebar_hidden);
        assert_eq!(restored.resolved_sidebar_width(), 290);
    }

    #[test]
    fn inspector_hidden_and_height_persist_and_migrate_legacy() {
        let mut st = WindowState::default();
        assert!(!st.inspector_hidden);
        assert_eq!(st.resolved_inspector_height(), 300);

        st.inspector_hidden = true;
        st.inspector_height = 240;
        let json = serde_json::to_string(&st).unwrap();
        let restored: WindowState = serde_json::from_str(&json).unwrap();
        assert!(restored.inspector_hidden);
        assert_eq!(restored.resolved_inspector_height(), 240);

        // Legacy window_state.json without inspector fields derives height from window_height - work_paned_position - 48
        let legacy = r#"{"window_width":1160,"window_height":780,"sidebar_position":820,"work_paned_position":440}"#;
        let parsed: WindowState = serde_json::from_str(legacy).unwrap();
        assert!(!parsed.inspector_hidden);
        assert_eq!(parsed.resolved_inspector_height(), 292);
        assert!(parsed.docks_locked);
        assert!(parsed.full_height_docks);
        assert_eq!(parsed.sidebar_dock, DockPlacement::Right);
        assert_eq!(parsed.inspector_dock, DockPlacement::Bottom);
    }

    #[test]
    fn dock_layout_persists_and_resets_cleanly() {
        let mut st = WindowState::default();
        assert!(st.docks_locked);
        assert!(st.full_height_docks);
        assert_eq!(st.sidebar_dock, DockPlacement::Right);
        assert_eq!(st.inspector_dock, DockPlacement::Bottom);

        st.docks_locked = false;
        st.full_height_docks = false;
        st.sidebar_dock = DockPlacement::Floating;
        st.sidebar_last_dock = DockPlacement::Left;
        st.inspector_dock = DockPlacement::Left;
        st.inspector_width = 420;
        st.sidebar_floating_width = 380;
        st.sidebar_floating_height = 700;

        let json = serde_json::to_string(&st).unwrap();
        let mut restored: WindowState = serde_json::from_str(&json).unwrap();
        assert!(!restored.docks_locked);
        assert!(!restored.full_height_docks);
        assert_eq!(restored.sidebar_dock, DockPlacement::Floating);
        assert_eq!(restored.resolved_sidebar_last_dock(), DockPlacement::Left);
        assert_eq!(restored.inspector_dock, DockPlacement::Left);
        assert_eq!(restored.resolved_inspector_width(), 420);
        assert_eq!(restored.sidebar_floating_width, 380);
        assert_eq!(restored.sidebar_floating_height, 700);

        restored.reset_dock_layout();
        assert!(restored.docks_locked);
        assert!(restored.full_height_docks);
        assert_eq!(restored.sidebar_dock, DockPlacement::Right);
        assert_eq!(restored.inspector_dock, DockPlacement::Bottom);
        assert!(!restored.sidebar_hidden);
        assert!(!restored.inspector_hidden);
    }

    #[test]
    fn smart_profile_window_state_defaults_and_persists_per_device() {
        let mut st = WindowState::default();
        assert!(!st.smart_profiles_enabled_for("DECK_A"));
        assert!(st.smart_profiles_return_to_default_for("DECK_A"));
        assert!(!st.any_smart_profiles_enabled());
        assert!(!st.smart_profiles_global_paused);

        st.set_smart_profiles_enabled_for("DECK_A", true);
        st.set_smart_profiles_return_to_default_for("DECK_A", false);
        st.smart_profiles_global_paused = true;

        assert!(st.smart_profiles_enabled_for("DECK_A"));
        assert!(!st.smart_profiles_enabled_for("DECK_B"));
        assert!(!st.smart_profiles_return_to_default_for("DECK_A"));
        assert!(st.smart_profiles_return_to_default_for("DECK_B"));
        assert!(st.any_smart_profiles_enabled());

        let json = serde_json::to_string(&st).unwrap();
        let restored: WindowState = serde_json::from_str(&json).unwrap();
        assert!(restored.smart_profiles_enabled_for("DECK_A"));
        assert!(!restored.smart_profiles_return_to_default_for("DECK_A"));
        assert!(restored.smart_profiles_global_paused);
    }
}
