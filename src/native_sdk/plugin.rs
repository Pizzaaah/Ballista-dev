#![allow(dead_code)]

use crate::core::plugin_bridge::BridgeConfigRow;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

pub const BALLISTA_CORE_PLUGIN_ID: &str = "com.ballista.core";
pub const BALLISTA_CORE_PLUGIN_NAME: &str = "Ballista";
/// First-party Market plugin ID for the hot-reloadable Ballista Core actions pack.
pub const BALLISTA_CORE_MARKET_ID: &str = "com_oparada_BallistaCore";
/// Baseline core action pack version bundled inside this Ballista binary.
pub const BALLISTA_CORE_BASELINE_VERSION: &str = "1.0.0";

/// Identifies which hardware surface an action slot lives on, allowing a single
/// Ballista-native action to adapt its inspector UI, Cairo rendering, and gesture bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SlotSurface {
    Key,
    Dial,
    Touchscreen,
}

impl SlotSurface {
    pub fn from_slot(slot: &str) -> Self {
        let effective = MultiActionStep::parse_virtual_multi_slot(slot)
            .map(|(parent, _)| parent)
            .unwrap_or(slot);
        if effective.starts_with("dial_") {
            Self::Dial
        } else if effective == "touchscreen" {
            Self::Touchscreen
        } else {
            Self::Key
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetCaps {
    pub keys: bool,
    pub dials: bool,
    pub touchscreen: bool,
    /// Full-width panoramic Touch Strip action capability (800x100 on Stream Deck +,
    /// 1200x100 on Stream Deck + XL). Kept distinct from legacy `touchscreen` (which existing
    /// dial-card plugins set to denote per-dial touchscreen segments) for 100% backwards compatibility.
    #[serde(default)]
    pub touch_strip: bool,
}

impl Default for TargetCaps {
    fn default() -> Self {
        Self::KEYS_AND_DIALS
    }
}

impl TargetCaps {
    pub const NONE: Self = Self {
        keys: false,
        dials: false,
        touchscreen: false,
        touch_strip: false,
    };
    pub const KEYS_ONLY: Self = Self {
        keys: true,
        dials: false,
        touchscreen: false,
        touch_strip: false,
    };
    pub const DIALS_ONLY: Self = Self {
        keys: false,
        dials: true,
        touchscreen: false,
        touch_strip: false,
    };
    pub const KEYS_AND_DIALS: Self = Self {
        keys: true,
        dials: true,
        touchscreen: false,
        touch_strip: false,
    };
    pub const TOUCHSCREEN_ONLY: Self = Self {
        keys: false,
        dials: false,
        touchscreen: true,
        touch_strip: false,
    };
    pub const TOUCH_STRIP_ONLY: Self = Self {
        keys: false,
        dials: false,
        touchscreen: false,
        touch_strip: true,
    };
    pub const ALL: Self = Self {
        keys: true,
        dials: true,
        touchscreen: true,
        touch_strip: true,
    };

    pub fn supports(&self, surface: SlotSurface) -> bool {
        match surface {
            SlotSurface::Key => self.keys,
            SlotSurface::Dial => self.dials,
            SlotSurface::Touchscreen => self.touch_strip,
        }
    }

    pub fn badge_label(&self) -> &'static str {
        match (self.keys, self.dials, self.touch_strip) {
            (false, false, true) => "TOUCH STRIP",
            (true, true, true) => "ALL",
            (true, true, false) => "KEY · DIAL",
            (true, false, false) => "KEY",
            (false, true, false) => "DIAL",
            (true, false, true) => "KEY · STRIP",
            (false, true, true) => "DIAL · STRIP",
            (false, false, false) => {
                if self.touchscreen {
                    "TOUCH"
                } else {
                    "ALL"
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionDescriptor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon_name: String,
    pub caps: TargetCaps,
    pub default_title: String,
    /// Declares which hardware surfaces expose editable Appearance title controls for this action.
    /// Live self-rendered widgets (System Metrics, Clock, Media, Timer, native Dial cards) set `TargetCaps::NONE`
    /// or `TargetCaps::KEYS_ONLY` so dead or colliding title inputs are cleanly hidden.
    pub title_editable: TargetCaps,
    /// If true, the action appears in the sidebar catalog; internal actions (like folder Back) set false.
    pub show_in_sidebar: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LabelPos {
    Top,
    Center,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageNav {
    Next { wrap: bool },
    Prev { wrap: bool },
    Index(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrightnessOp {
    Set(u8),
    Delta(i16),
}

fn default_sound_volume() -> u8 {
    100
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MultiActionStep {
    Delay { ms: u64 },
    RunCommand { command: String },
    Hotkey { keys: String },
    TypeText { text: String, press_enter: bool },
    LaunchApp { desktop_id: String, app_name: String },
    OpenUrl { url: String },
    Media { action: String },
    PlaySound {
        file_path: String,
        #[serde(default = "default_sound_volume")]
        volume: u8,
        #[serde(default)]
        output_device: String,
    },
    SwitchPage { target: String },
    Brightness { percent: u8 },
    TriggerKey { key_index: usize },
    PluginAction {
        #[serde(default)]
        step_id: String,
        plugin_id: String,
        #[serde(default)]
        plugin_name: String,
        action_id: String,
        #[serde(default)]
        action_name: String,
        #[serde(default)]
        icon_name: String,
        #[serde(default)]
        settings: HashMap<String, Value>,
    },
}

impl MultiActionStep {
    /// Generates a collision-free stable identifier for a plugin step inside a Multi-Action.
    pub fn generate_step_id() -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        format!("s{ms:x}_{n}")
    }

    /// Computes the unscoped virtual base slot for a Multi-Action step inside `NativePluginHost`.
    /// Format: `"ma_{parent_slot}_{step_id}"`.
    pub fn virtual_multi_base_slot(parent_slot: &str, step_id: &str) -> String {
        format!("ma_{parent_slot}_{step_id}")
    }

    /// Computes the device-scoped virtual bridge slot for a Multi-Action plugin step.
    /// Format: `"{device_key}::ma_{parent_slot}_{step_id}"`.
    pub fn virtual_bridge_slot(device_key: &str, parent_slot: &str, step_id: &str) -> String {
        format!("{device_key}::{}", Self::virtual_multi_base_slot(parent_slot, step_id))
    }

    /// Returns `true` when `base_slot` (the part after `"{device_key}::"`) is a virtual
    /// Multi-Action sub-slot whose visual outputs must not overwrite any physical deck slot.
    pub fn is_virtual_multi_slot(base_slot: &str) -> bool {
        base_slot.starts_with("ma_")
    }

    /// Parses a virtual Multi-Action bridge base slot (`"ma_{parent_slot}_{step_id}"`,
    /// e.g. `"ma_key_3_s193a_1"`) back into `(parent_slot, step_id)`.
    pub fn parse_virtual_multi_slot(base_slot: &str) -> Option<(&str, &str)> {
        let rest = base_slot.strip_prefix("ma_")?;
        if let Some(after_key) = rest.strip_prefix("key_") {
            let sep = after_key.find('_')?;
            let parent_end = 4 + sep;
            let parent = &rest[..parent_end];
            let step_id = &rest[parent_end + 1..];
            if !step_id.is_empty() {
                return Some((parent, step_id));
            }
        } else if let Some(after_dial) = rest.strip_prefix("dial_") {
            let sep = after_dial.find('_')?;
            let parent_end = 5 + sep;
            let parent = &rest[..parent_end];
            let step_id = &rest[parent_end + 1..];
            if !step_id.is_empty() {
                return Some((parent, step_id));
            }
        } else if let Some(step_id) = rest.strip_prefix("touchscreen_") {
            if !step_id.is_empty() {
                return Some(("touchscreen", step_id));
            }
        }
        None
    }

    #[cfg(test)]
    pub fn summary(&self) -> String {
        match self {
            Self::Delay { ms } => format!("Delay {} ms", ms),
            Self::RunCommand { command } => {
                let c = if command.is_empty() { "(empty)" } else { command.as_str() };
                format!("Run: {}", c)
            }
            Self::Hotkey { keys } => {
                let k = if keys.is_empty() { "(unset)" } else { keys.as_str() };
                format!("Hotkey: {}", k)
            }
            Self::TypeText { text, .. } => {
                let t = if text.is_empty() { "(empty)" } else { text.as_str() };
                format!("Type: \"{}\"", t)
            }
            Self::LaunchApp { app_name, desktop_id } => {
                let label = if !app_name.is_empty() { app_name.as_str() } else { desktop_id.as_str() };
                format!("Launch: {}", if label.is_empty() { "(choose app)" } else { label })
            }
            Self::OpenUrl { url } => {
                format!("Open URL: {}", if url.is_empty() { "(empty)" } else { url.as_str() })
            }
            Self::Media { action } => format!("Media: {}", action),
            Self::PlaySound { file_path, .. } => {
                let name = std::path::Path::new(file_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("(choose audio)");
                format!("Soundboard: {}", name)
            }
            Self::SwitchPage { target } => format!("Switch Page: {}", target),
            Self::Brightness { percent } => format!("Brightness: {}%", percent),
            Self::TriggerKey { key_index } => format!("Trigger Key {}", key_index + 1),
            Self::PluginAction {
                plugin_name,
                action_name,
                action_id,
                ..
            } => {
                let act = if !action_name.is_empty() {
                    action_name.as_str()
                } else {
                    action_id.as_str()
                };
                if plugin_name.is_empty() {
                    act.to_string()
                } else {
                    format!("{plugin_name}: {act}")
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckDeviceInfo {
    pub device_key: String,
    pub display_name: String,
    pub page_names: Vec<String>,
    pub has_touchscreen: bool,
    pub grid_rows: usize,
    pub grid_cols: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HostCommand {
    SetLabel {
        position: LabelPos,
        text: String,
        font_size: Option<u32>,
        color: Option<String>,
    },
    SetMedia {
        path: Option<String>,
        icon_name: Option<String>,
    },
    SetTitle(String),
    /// Updates the action's default title only when the user has not manually customized it.
    SetAutoTitle(String),
    /// Updates dual top/bottom automatic labels (e.g. Device Name + Page #) only when the user
    /// has not manually customized the key title.
    SetAutoLabels {
        top: Option<String>,
        bottom: Option<String>,
        title: String,
    },
    SetBackgroundColor(Option<String>),
    EnterFolder {
        folder_id: String,
        folder_name: String,
        slide_to_exit: bool,
    },
    SetFolderSwipeExit {
        folder_id: String,
        enabled: bool,
    },
    ExitFolder,
    SwitchPage {
        nav: PageNav,
        /// Optional target deck `stable_key()`. When `None`, switches pages on the deck that fired the action.
        target_device_key: Option<String>,
    },
    SwitchProfile(String),
    SetBrightness(BrightnessOp),
    ToggleSleep,
    ExecuteMultiAction {
        steps: Vec<MultiActionStep>,
    },
    OpenAppPicker,
    OpenFilePicker {
        directories_only: bool,
    },
    /// Opens an image file dialog (PNG/SVG/JPG/WebP) and stores the chosen path in `setting_key`
    /// without altering the slot's appearance title.
    OpenIconPicker {
        setting_key: String,
    },
    /// Opens an audio file dialog (WAV, FLAC, MP3, M4A) and stores the chosen path in `setting_key`,
    /// auto-titling the key from the file stem when the user has not set a custom title.
    OpenAudioPicker {
        setting_key: String,
    },
    /// Programmatically moves GUI selection & Inspector focus to another slot on the same deck
    /// (e.g. `"key_0"` when jumping from an auto-stitched Media grid member to its top-left master key).
    SelectSlot(String),
    /// Atomically mirrors setting updates onto a sibling slot on the same deck (e.g. Top Master
    /// syncing PipeWire target & slider style to its Bottom `1×2` Volume Slider partner),
    /// persisting to the profile and redrawing that sibling slot immediately.
    MirrorSlotSettings {
        target_slot: String,
        updates: HashMap<String, Value>,
    },
    RefreshConfigRows,
    DirtyVisual,
    PersistSettings,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConfigChange {
    pub selected: Option<usize>,
    pub active: Option<bool>,
    pub text: Option<String>,
    pub value: Option<f64>,
    pub color: Option<String>,
}

pub struct ConfigContext<'a> {
    pub slot: &'a str,
    pub surface: SlotSurface,
    pub settings: &'a HashMap<String, Value>,
    pub available_profiles: &'a [String],
    pub active_profile_name: &'a str,
    pub current_page_idx: usize,
    pub total_pages: usize,
    pub current_brightness: u8,
    pub device_key: &'a str,
    pub available_decks: &'a [DeckDeviceInfo],
}

impl<'a> ConfigContext<'a> {
    pub fn get_str(&self, key: &str, default: &str) -> String {
        self.settings
            .get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| default.to_string())
    }

    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.settings
            .get(key)
            .and_then(|v| v.as_bool().or_else(|| v.as_str().map(|s| s == "true")))
            .unwrap_or(default)
    }

    pub fn get_f64(&self, key: &str, default: f64) -> f64 {
        self.settings
            .get(key)
            .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .unwrap_or(default)
    }

    pub fn get_usize(&self, key: &str, default: usize) -> usize {
        self.settings
            .get(key)
            .and_then(|v| {
                v.as_u64()
                    .map(|n| n as usize)
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(default)
    }
}

pub struct ActionContext<'a> {
    pub slot: &'a str,
    pub surface: SlotSurface,
    pub settings: &'a mut HashMap<String, Value>,
    pub available_profiles: &'a [String],
    pub active_profile_name: &'a str,
    pub current_page_idx: usize,
    pub total_pages: usize,
    pub current_brightness: u8,
    pub device_key: &'a str,
    pub available_decks: &'a [DeckDeviceInfo],
    pub commands: Vec<HostCommand>,
}

impl<'a> ActionContext<'a> {
    pub fn new(
        slot: &'a str,
        settings: &'a mut HashMap<String, Value>,
        available_profiles: &'a [String],
        active_profile_name: &'a str,
        current_page_idx: usize,
        total_pages: usize,
        current_brightness: u8,
    ) -> Self {
        Self::with_decks(
            slot,
            settings,
            available_profiles,
            active_profile_name,
            current_page_idx,
            total_pages,
            current_brightness,
            "",
            &[],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_decks(
        slot: &'a str,
        settings: &'a mut HashMap<String, Value>,
        available_profiles: &'a [String],
        active_profile_name: &'a str,
        current_page_idx: usize,
        total_pages: usize,
        current_brightness: u8,
        device_key: &'a str,
        available_decks: &'a [DeckDeviceInfo],
    ) -> Self {
        Self {
            slot,
            surface: SlotSurface::from_slot(slot),
            settings,
            available_profiles,
            active_profile_name,
            current_page_idx,
            total_pages: total_pages.max(1),
            current_brightness,
            device_key,
            available_decks,
            commands: Vec::new(),
        }
    }

    pub fn get_str(&self, key: &str, default: &str) -> String {
        self.settings
            .get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| default.to_string())
    }

    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.settings
            .get(key)
            .and_then(|v| v.as_bool().or_else(|| v.as_str().map(|s| s == "true")))
            .unwrap_or(default)
    }

    pub fn get_f64(&self, key: &str, default: f64) -> f64 {
        self.settings
            .get(key)
            .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .unwrap_or(default)
    }

    pub fn get_usize(&self, key: &str, default: usize) -> usize {
        self.settings
            .get(key)
            .and_then(|v| {
                v.as_u64()
                    .map(|n| n as usize)
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(default)
    }

    pub fn set_setting(&mut self, key: impl Into<String>, value: Value) {
        self.settings.insert(key.into(), value);
        self.push(HostCommand::PersistSettings);
    }

    pub fn push(&mut self, cmd: HostCommand) {
        self.commands.push(cmd);
    }

    pub fn mark_dirty(&mut self) {
        self.commands.push(HostCommand::DirtyVisual);
    }
}

/// Helper builder for declarative inspector configuration rows shared with Ballista's PropertyInspector.
pub fn make_row(index: usize, row_type: &str, title: &str) -> BridgeConfigRow {
    BridgeConfigRow {
        index,
        row_type: row_type.to_string(),
        title: title.to_string(),
        subtitle: String::new(),
        visible: true,
        sensitive: true,
        editable: true,
        options: Vec::new(),
        selected: 0,
        active: false,
        text: String::new(),
        value: 0.0,
        min: 0.0,
        max: 100.0,
        step: 1.0,
        digits: 0,
        color: "#9146ff".to_string(),
        button_icon: String::new(),
        button_label: String::new(),
        suggested: false,
        expanded: false,
        depth: 0,
        inline: false,
    }
}

/// Core trait implemented by every Ballista-native Rust action.
pub trait BallistaAction: Send {
    fn on_load(&mut self, _ctx: &mut ActionContext) {}
    fn on_key_down(&mut self, _ctx: &mut ActionContext) {}
    fn on_key_up(&mut self, _ctx: &mut ActionContext) {}
    fn on_dial_rotate(&mut self, _ctx: &mut ActionContext, _delta: i32) {}
    fn on_dial_press(&mut self, _ctx: &mut ActionContext) {}
    fn on_dial_release(&mut self, _ctx: &mut ActionContext) {}

    /// Invoked when the user taps directly on a Stream Deck + / + XL touchscreen dial segment
    /// or panoramic Touch Strip (`norm_x` and `norm_y` are normalized `0.0..=1.0`).
    /// Defaults to `on_dial_press` for actions that do not define custom touch hit-zones.
    fn on_touch_tap(&mut self, ctx: &mut ActionContext, _norm_x: f64, _norm_y: f64) {
        self.on_dial_press(ctx);
    }

    /// Invoked on a panoramic Touch Strip action when an exclusive hardware dial is rotated.
    fn on_touch_strip_dial_rotate(&mut self, ctx: &mut ActionContext, _dial_index: usize, delta: i32) {
        self.on_dial_rotate(ctx, delta);
    }

    /// Invoked on a panoramic Touch Strip action when an exclusive hardware dial is pressed or released.
    fn on_touch_strip_dial_press(&mut self, ctx: &mut ActionContext, _dial_index: usize, is_down: bool) {
        if is_down {
            self.on_dial_press(ctx);
        } else {
            self.on_dial_release(ctx);
        }
    }

    /// Invoked on a panoramic Touch Strip action when the Touch Strip receives a swipe gesture
    /// (when swipe mode is set to `SendToAction`).
    fn on_touch_strip_swipe(&mut self, _ctx: &mut ActionContext, _is_right: bool) {}

    /// Optional periodic tick interval. Returning a sub-150ms interval (e.g. `16ms`) automatically
    /// activates Ballista's on-demand 60 FPS Studio Canvas / ~30 FPS hardware animation burst loop
    /// and returns to idle when `tick_interval()` goes back to `None` or `>= 150ms`.
    /// Tip: cache static card pixels between animation frames so `render_visual_for_surface` only blits.
    fn tick_interval(&self) -> Option<Duration> {
        None
    }
    fn on_tick(&mut self, _ctx: &mut ActionContext) {}

    fn config_rows(&self, _ctx: &ConfigContext) -> Vec<BridgeConfigRow> {
        Vec::new()
    }
    fn on_config_changed(
        &mut self,
        _ctx: &mut ActionContext,
        _row_idx: usize,
        _change: ConfigChange,
    ) {
    }
    fn on_button_clicked(&mut self, _ctx: &mut ActionContext, _row_idx: usize) {}

    /// Direct vector/pixel renderer onto Cairo. Returns `true` if the action painted custom artwork
    /// (allowing crisp live graphs, analog clocks, album art cards on both UI and hardware without temp PNGs).
    fn render_visual(&self, _cr: &cairo::Context, _w: f64, _h: f64) -> bool {
        false
    }

    /// Surface-aware Cairo renderer (`Key`, `Dial`, or `Touchscreen`).
    /// Dual-surface actions can override this to paint distinct 1:1 key vs 2:1 dial-card layouts.
    fn render_visual_for_surface(
        &self,
        cr: &cairo::Context,
        w: f64,
        h: f64,
        _surface: SlotSurface,
    ) -> bool {
        self.render_visual(cr, w, h)
    }
}

/// Core trait implemented by every Ballista-native Rust plugin package.
pub trait BallistaPlugin: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn version(&self) -> &'static str;
    fn actions(&self) -> Vec<ActionDescriptor>;
    fn create_action(&self, action_id: &str) -> Option<Box<dyn BallistaAction>>;
}
