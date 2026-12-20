pub mod backend;
pub mod meter;
pub mod render;

use crate::core::plugin_bridge::BridgeConfigRow;
use crate::native_sdk::plugin::{
    make_row, ActionContext, BallistaAction, ConfigChange, ConfigContext, HostCommand, SlotSurface,
};
use backend::{
    is_wavecontroller_virtual_node, AudioGraphSnapshot, AudioTargetStatus, PipeWireAudioService,
    TargetKind, DEFAULT_SINK_TOKEN, DEFAULT_SOURCE_TOKEN,
};
use meter::{DialVuAnim, MeterLease, MeterTargetKey, PeakMeterService};
use render::{
    render_dial, render_key_standalone, render_key_vertical_slider, DialStyle, DialVisualParams,
    KeyMode, StandaloneKeyVisualParams, VerticalSliderVisualParams,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const STEP_OPTIONS: &[&str] = &["1%", "2%", "5%", "10%"];
const STEP_VALUES: &[i32] = &[1, 2, 5, 10];
const MAX_VOL_OPTIONS: &[&str] = &["100% (Standard)", "150% (Over-Amplify)"];
const COMMON_APPS: &[&str] = &["Spotify", "Discord", "Google Chrome", "Firefox", "VLC", "Steam"];

const ROW_MEMBER_BANNER: usize = 0;
const ROW_KEY_MODE: usize = 1;
const ROW_DIAL_STYLE: usize = 2;
const ROW_TARGET_KIND: usize = 3;
const ROW_DEVICE_1: usize = 4;
const ROW_APP_1: usize = 5;
const ROW_CUSTOM_APP_1: usize = 6;
const ROW_REFRESH: usize = 7;
const ROW_PRESET_VOL: usize = 8;
const ROW_DUAL_ENABLE: usize = 9;
const ROW_DUAL_BEHAVIOR: usize = 10;
const ROW_TARGET_KIND_2: usize = 11;
const ROW_DEVICE_2: usize = 12;
const ROW_APP_2: usize = 13;
const ROW_CUSTOM_APP_2: usize = 14;
const ROW_STEP_SIZE: usize = 15;
const ROW_MAX_VOL: usize = 16;
const ROW_DISPLAY_FORMAT: usize = 17;
const ROW_HOLD_BEHAVIOR: usize = 18;
const ROW_LIVE_METER: usize = 19;
const ROW_SLIDER_COLOR: usize = 20;
const ROW_SHOW_SLIDER_LABEL: usize = 21;
const ROW_CUSTOM_NAME_1: usize = 22;
const ROW_CUSTOM_NAME_2: usize = 23;
const ROW_CUSTOM_ICON_1: usize = 24;
const ROW_CLEAR_ICON_1: usize = 25;
const ROW_CUSTOM_ICON_2: usize = 26;
const ROW_CLEAR_ICON_2: usize = 27;
const ROW_MOVE_STREAMS: usize = 28;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldBehavior {
    HoldToRepeat,
    LongPressMute,
    Disabled,
}

impl HoldBehavior {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "mute" | "long_press_mute" => Self::LongPressMute,
            "disabled" | "off" | "none" => Self::Disabled,
            _ => Self::HoldToRepeat,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::HoldToRepeat => "repeat",
            Self::LongPressMute => "long_press_mute",
            Self::Disabled => "disabled",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::HoldToRepeat => 0,
            Self::LongPressMute => 1,
            Self::Disabled => 2,
        }
    }

    pub fn from_index(i: usize) -> Self {
        match i {
            1 => Self::LongPressMute,
            2 => Self::Disabled,
            _ => Self::HoldToRepeat,
        }
    }
}

// ============================================================================
// Automatic 1×2 Vertical Volume Slider Registry (mirrors WaveController v1.1.0)
// ============================================================================

static NEXT_VOL_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);
/// Minimum neighbor age (ms) required before a freshly dropped Volume Control key
/// inherits its neighbor's PipeWire target (prevents startup / page-switch bursts).
const LIVE_DROP_INHERIT_MIN_AGE_MS: u128 = 500;

fn normalize_target_sig(kind: TargetKind, target_id: &str) -> (TargetKind, String) {
    let trimmed = target_id.trim();
    match kind {
        TargetKind::Sink => {
            if trimmed.is_empty()
                || trimmed == DEFAULT_SINK_TOKEN
                || trimmed == "@DEFAULT_SINK@"
            {
                (TargetKind::Sink, DEFAULT_SINK_TOKEN.to_string())
            } else {
                (TargetKind::Sink, trimmed.to_string())
            }
        }
        TargetKind::Source => {
            if trimmed.is_empty()
                || trimmed == DEFAULT_SOURCE_TOKEN
                || trimmed == "@DEFAULT_SOURCE@"
            {
                (TargetKind::Source, DEFAULT_SOURCE_TOKEN.to_string())
            } else {
                (TargetKind::Source, trimmed.to_string())
            }
        }
        TargetKind::App => (TargetKind::App, trimmed.to_ascii_lowercase()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliderMasterConfig {
    pub target_kind: TargetKind,
    pub target_id: String,
    pub custom_name: String,
    pub step_pct: i32,
    pub max_pct: i32,
    pub use_db: bool,
    pub live_meter: bool,
    pub slider_color: String,
    pub has_custom_color: bool,
    pub show_label: bool,
    pub hold_behavior: HoldBehavior,
}

impl SliderMasterConfig {
    pub fn target_signature(&self) -> (TargetKind, String) {
        normalize_target_sig(self.target_kind, &self.target_id)
    }
}

#[derive(Debug, Clone)]
struct SliderTileEntry {
    instance_id: u64,
    created_at: Instant,
    config: SliderMasterConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StitchedSliderInfo {
    pub master_key: usize,
    pub member_key: usize,
    pub is_top: bool,
    pub master_config: SliderMasterConfig,
}

#[derive(Default)]
struct DeviceSliderState {
    grid_rows: usize,
    grid_cols: usize,
    tiles: HashMap<usize, SliderTileEntry>,
    computed: HashMap<usize, StitchedSliderInfo>,
    version: u64,
}

impl DeviceSliderState {
    /// Strict column-isolated top-down greedy `1×2` vertical auto-stitching.
    /// Two vertically adjacent eligible Volume Control keys in the same column stitch
    /// automatically when targeting the same PipeWire output, input, or application stream.
    /// Four stacked same-target keys cleanly form two independent `1×2` sliders (0–1 and 2–3).
    fn recompute(&mut self) {
        let mut next: HashMap<usize, StitchedSliderInfo> = HashMap::new();
        if self.grid_rows >= 2 && self.grid_cols >= 1 && self.tiles.len() >= 2 {
            let mut claimed: HashSet<usize> = HashSet::new();
            for c in 0..self.grid_cols {
                let mut r = 0usize;
                while r + 1 < self.grid_rows {
                    let top_idx = r * self.grid_cols + c;
                    let bot_idx = (r + 1) * self.grid_cols + c;
                    if let (Some(top_e), Some(bot_e)) =
                        (self.tiles.get(&top_idx), self.tiles.get(&bot_idx))
                    {
                        if !claimed.contains(&top_idx)
                            && !claimed.contains(&bot_idx)
                            && top_e.config.target_signature() == bot_e.config.target_signature()
                        {
                            claimed.insert(top_idx);
                            claimed.insert(bot_idx);
                            let master_cfg = top_e.config.clone();
                            next.insert(
                                top_idx,
                                StitchedSliderInfo {
                                    master_key: top_idx,
                                    member_key: bot_idx,
                                    is_top: true,
                                    master_config: master_cfg.clone(),
                                },
                            );
                            next.insert(
                                bot_idx,
                                StitchedSliderInfo {
                                    master_key: top_idx,
                                    member_key: bot_idx,
                                    is_top: false,
                                    master_config: master_cfg,
                                },
                            );
                            r += 2;
                            continue;
                        }
                    }
                    r += 1;
                }
            }
        }
        if self.computed != next {
            self.computed = next;
            self.version = self.version.wrapping_add(1);
        }
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Process-wide per-device registry for auto-stitch-eligible Volume Control keys
/// (`MuteToggle` / legacy `VolumeSlider`). Explicit `SetVolume` and `SwitchDevice`
/// standalone keys never register here.
struct VolumeSliderRegistry {
    devices: Mutex<HashMap<String, DeviceSliderState>>,
    last_activity_ms: AtomicU64,
}

static SLIDER_REGISTRY: OnceLock<VolumeSliderRegistry> = OnceLock::new();

fn slider_registry() -> &'static VolumeSliderRegistry {
    SLIDER_REGISTRY.get_or_init(|| VolumeSliderRegistry {
        devices: Mutex::new(HashMap::new()),
        last_activity_ms: AtomicU64::new(0),
    })
}

impl VolumeSliderRegistry {
    fn touch(&self) {
        self.last_activity_ms.store(now_epoch_ms(), Ordering::Relaxed);
    }

    fn recently_active(&self, window: Duration) -> bool {
        let last = self.last_activity_ms.load(Ordering::Relaxed);
        if last == 0 {
            return false;
        }
        now_epoch_ms().saturating_sub(last) < window.as_millis() as u64
    }

    fn upsert(
        &self,
        device_key: &str,
        key_idx: usize,
        grid_rows: usize,
        grid_cols: usize,
        instance_id: u64,
        config: SliderMasterConfig,
        created_at: Instant,
    ) {
        if device_key.is_empty() {
            return;
        }
        let mut guard = self.devices.lock().unwrap();
        let dev = guard.entry(device_key.to_string()).or_default();
        let dims_changed = dev.grid_rows != grid_rows || dev.grid_cols != grid_cols;
        let prev = dev.tiles.get(&key_idx);
        let preserved_created_at = prev
            .filter(|e| e.instance_id == instance_id)
            .map(|e| e.created_at)
            .unwrap_or(created_at);
        let entry_changed = prev
            .map(|e| e.instance_id != instance_id || e.config != config)
            .unwrap_or(true);
        if dims_changed || entry_changed {
            dev.grid_rows = grid_rows;
            dev.grid_cols = grid_cols;
            dev.tiles.insert(
                key_idx,
                SliderTileEntry {
                    instance_id,
                    created_at: preserved_created_at,
                    config,
                },
            );
            dev.recompute();
            dev.version = dev.version.wrapping_add(1);
            self.touch();
        }
    }

    /// Atomically updates a paired Bottom partner's registry config alongside the Top Master
    /// so editing the Master's target or slider style never momentarily breaks pairing.
    fn mirror_partner_config(
        &self,
        device_key: &str,
        partner_key: usize,
        config: SliderMasterConfig,
    ) {
        if device_key.is_empty() {
            return;
        }
        let mut guard = self.devices.lock().unwrap();
        let Some(dev) = guard.get_mut(device_key) else {
            return;
        };
        if let Some(entry) = dev.tiles.get_mut(&partner_key) {
            if entry.config != config {
                entry.config = config;
                dev.recompute();
                dev.version = dev.version.wrapping_add(1);
                self.touch();
            }
        }
    }

    /// Live-drop inheritance: when a fresh, unconfigured Volume Control key is dropped
    /// directly above or below an unpaired neighbor older than `LIVE_DROP_INHERIT_MIN_AGE_MS`,
    /// returns that neighbor's target & slider config so they pair instantaneously.
    fn find_live_drop_neighbor(
        &self,
        device_key: &str,
        key_idx: usize,
        grid_rows: usize,
        grid_cols: usize,
        now: Instant,
    ) -> Option<SliderMasterConfig> {
        if device_key.is_empty() || grid_rows < 2 || grid_cols == 0 {
            return None;
        }
        let r = key_idx / grid_cols;
        let c = key_idx % grid_cols;
        let mut candidates = Vec::with_capacity(2);
        if r > 0 {
            candidates.push((r - 1) * grid_cols + c);
        }
        if r + 1 < grid_rows {
            candidates.push((r + 1) * grid_cols + c);
        }

        let guard = self.devices.lock().unwrap();
        let dev = guard.get(device_key)?;
        for cand_idx in candidates {
            if dev.computed.contains_key(&cand_idx) {
                continue;
            }
            if let Some(cand) = dev.tiles.get(&cand_idx) {
                if now.duration_since(cand.created_at).as_millis() >= LIVE_DROP_INHERIT_MIN_AGE_MS {
                    return Some(cand.config.clone());
                }
            }
        }
        None
    }

    fn remove(&self, device_key: &str, key_idx: usize, instance_id: u64) {
        if device_key.is_empty() {
            return;
        }
        let mut guard = self.devices.lock().unwrap();
        let Some(dev) = guard.get_mut(device_key) else {
            return;
        };
        if dev.tiles.get(&key_idx).map(|e| e.instance_id) == Some(instance_id) {
            dev.tiles.remove(&key_idx);
            dev.recompute();
            dev.version = dev.version.wrapping_add(1);
            self.touch();
            if dev.tiles.is_empty() {
                guard.remove(device_key);
            }
        }
    }

    fn lookup(&self, device_key: &str, key_idx: usize) -> (Option<StitchedSliderInfo>, u64) {
        if device_key.is_empty() {
            return (None, 0);
        }
        let guard = self.devices.lock().unwrap();
        match guard.get(device_key) {
            Some(dev) => (dev.computed.get(&key_idx).cloned(), dev.version),
            None => (None, 0),
        }
    }

    fn version(&self, device_key: &str) -> u64 {
        if device_key.is_empty() {
            return 0;
        }
        let guard = self.devices.lock().unwrap();
        guard.get(device_key).map(|d| d.version).unwrap_or(0)
    }
}

fn parse_key_slot_idx(slot: &str) -> Option<usize> {
    slot.strip_prefix("key_")?.parse::<usize>().ok()
}

fn build_device_options(snap: &AudioGraphSnapshot, kind: TargetKind) -> Vec<(String, String)> {
    let mut list = Vec::new();
    match kind {
        TargetKind::Sink => {
            let def_label = if snap.default_is_wavecontroller(TargetKind::Sink) {
                "System Default Output (Managed by WaveController)"
            } else {
                "System Default Output"
            };
            list.push((DEFAULT_SINK_TOKEN.to_string(), def_label.to_string()));
            for d in &snap.sinks {
                if is_wavecontroller_virtual_node(&d.node_name, &d.display_name) {
                    continue;
                }
                let label = if d.is_default {
                    format!("★ {}", d.display_name)
                } else {
                    d.display_name.clone()
                };
                list.push((d.node_name.clone(), label));
            }
        }
        TargetKind::Source => {
            let def_label = if snap.default_is_wavecontroller(TargetKind::Source) {
                "System Default Input (Managed by WaveController)"
            } else {
                "System Default Input"
            };
            list.push((DEFAULT_SOURCE_TOKEN.to_string(), def_label.to_string()));
            for d in &snap.sources {
                if is_wavecontroller_virtual_node(&d.node_name, &d.display_name) {
                    continue;
                }
                let label = if d.is_default {
                    format!("★ {}", d.display_name)
                } else {
                    d.display_name.clone()
                };
                list.push((d.node_name.clone(), label));
            }
        }
        TargetKind::App => {}
    }
    list
}

fn build_app_options(snap: &AudioGraphSnapshot) -> Vec<String> {
    let mut apps = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for a in &snap.apps {
        if is_wavecontroller_virtual_node(&a.binary, &a.name) {
            continue;
        }
        let low = a.name.to_ascii_lowercase();
        if seen.insert(low) {
            apps.push(a.name.clone());
        }
    }
    for common in COMMON_APPS {
        let low = common.to_ascii_lowercase();
        if seen.insert(low) {
            apps.push((*common).to_string());
        }
    }
    apps.push("Custom Application...".to_string());
    apps
}

fn default_slider_color(surface: SlotSurface, is_stitched_slider: bool) -> &'static str {
    if surface == SlotSurface::Key && is_stitched_slider {
        "#ffffff"
    } else {
        "#00a8ff"
    }
}

// ============================================================================
// VolumeControlAction
// ============================================================================

pub struct VolumeControlAction {
    instance_id: u64,
    created_at: Instant,
    initial_load_done: bool,
    service: Arc<PipeWireAudioService>,
    service_acquired: bool,
    surface: SlotSurface,
    device_key: String,
    slot_key: Option<usize>,
    registered_device: String,
    registered_key: Option<usize>,

    // Primary config
    key_mode: KeyMode,
    dial_style: DialStyle,
    target_kind: TargetKind,
    target_id: String,
    app_name: String,
    custom_name: String,
    custom_icon: String,

    // Secondary (Dual-Device Switch) config
    dual_enabled: bool,
    dual_set_default: bool,
    move_active_streams: bool,
    active_slot: u8, // 1 or 2
    target_kind_2: TargetKind,
    target_id_2: String,
    app_name_2: String,
    custom_name_2: String,
    custom_icon_2: String,

    // Shared control & appearance settings
    step_pct: i32,
    max_pct: i32,
    preset_pct: i32,
    use_db: bool,
    live_meter: bool,
    slider_color: String,
    has_custom_color: bool,
    show_slider_label: bool,
    hold_behavior: HoldBehavior,

    // Runtime & animation state
    stitched: Option<StitchedSliderInfo>,
    last_slider_ver: u64,
    last_audio_ver: u64,
    cached_status: AudioTargetStatus,
    vu: DialVuAnim,
    meter_lease: Option<MeterLease>,
    flash_text: Option<(String, Instant)>,

    // Key hold state (1x2 vertical slider)
    key_held_since: Option<Instant>,
    last_repeat_at: Option<Instant>,
    long_press_fired: bool,
    /// Guarantees a trailing hardware frame flush (~40ms after a rapid edit) so fast double-taps
    /// while Live Peak Meter is OFF are never left behind by the host's 32ms USB HID throttle.
    pending_settle_flush_at: Option<Instant>,
}

impl Drop for VolumeControlAction {
    fn drop(&mut self) {
        self.meter_lease = None;
        if let Some(k) = self.registered_key.take() {
            slider_registry().remove(&self.registered_device, k, self.instance_id);
        }
        if self.service_acquired {
            self.service.release();
            self.service_acquired = false;
        }
    }
}

impl VolumeControlAction {
    pub fn new() -> Self {
        Self {
            instance_id: NEXT_VOL_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            created_at: Instant::now(),
            initial_load_done: false,
            service: PipeWireAudioService::global(),
            service_acquired: false,
            surface: SlotSurface::Key,
            device_key: String::new(),
            slot_key: None,
            registered_device: String::new(),
            registered_key: None,

            key_mode: KeyMode::MuteToggle,
            dial_style: DialStyle::Dx,
            target_kind: TargetKind::Sink,
            target_id: DEFAULT_SINK_TOKEN.to_string(),
            app_name: "Spotify".to_string(),
            custom_name: String::new(),
            custom_icon: String::new(),

            dual_enabled: false,
            dual_set_default: false,
            move_active_streams: true,
            active_slot: 1,
            target_kind_2: TargetKind::Sink,
            target_id_2: DEFAULT_SINK_TOKEN.to_string(),
            app_name_2: "Discord".to_string(),
            custom_name_2: String::new(),
            custom_icon_2: String::new(),

            step_pct: 5,
            max_pct: 100,
            preset_pct: 50,
            use_db: false,
            live_meter: true,
            slider_color: "#00a8ff".to_string(),
            has_custom_color: false,
            show_slider_label: false,
            hold_behavior: HoldBehavior::HoldToRepeat,

            stitched: None,
            last_slider_ver: 0,
            last_audio_ver: 0,
            cached_status: AudioTargetStatus::default(),
            vu: DialVuAnim::default(),
            meter_lease: None,
            flash_text: None,

            key_held_since: None,
            last_repeat_at: None,
            long_press_fired: false,
            pending_settle_flush_at: None,
        }
    }

    fn effective_target(&self) -> (TargetKind, String, String, String) {
        if let Some(ref st) = self.stitched {
            let cfg = &st.master_config;
            return (
                cfg.target_kind,
                cfg.target_id.clone(),
                cfg.custom_name.clone(),
                String::new(),
            );
        }
        let use_second = self.active_slot == 2
            && (self.dual_enabled
                || (self.surface == SlotSurface::Key && self.key_mode == KeyMode::SwitchDevice));
        if use_second {
            let tid = if self.target_kind_2 == TargetKind::App {
                self.app_name_2.clone()
            } else {
                self.target_id_2.clone()
            };
            (
                self.target_kind_2,
                tid,
                self.custom_name_2.clone(),
                self.custom_icon_2.clone(),
            )
        } else {
            let tid = if self.target_kind == TargetKind::App {
                self.app_name.clone()
            } else {
                self.target_id.clone()
            };
            (
                self.target_kind,
                tid,
                self.custom_name.clone(),
                self.custom_icon.clone(),
            )
        }
    }

    fn effective_step(&self) -> i32 {
        self.stitched
            .as_ref()
            .map(|s| s.master_config.step_pct)
            .unwrap_or(self.step_pct)
    }

    fn effective_max_pct(&self) -> i32 {
        self.stitched
            .as_ref()
            .map(|s| s.master_config.max_pct)
            .unwrap_or(self.max_pct)
    }

    fn effective_use_db(&self) -> bool {
        self.stitched
            .as_ref()
            .map(|s| s.master_config.use_db)
            .unwrap_or(self.use_db)
    }

    fn effective_live_meter(&self) -> bool {
        if self.surface == SlotSurface::Key
            && self.stitched.is_none()
            && matches!(self.key_mode, KeyMode::SetVolume | KeyMode::SwitchDevice)
        {
            return false;
        }
        let base = self
            .stitched
            .as_ref()
            .map(|s| s.master_config.live_meter)
            .unwrap_or(self.live_meter);
        let (kind, _, _, _) = self.effective_target();
        base && kind != TargetKind::App
    }

    fn effective_slider_color(&self) -> &str {
        if let Some(ref st) = self.stitched {
            &st.master_config.slider_color
        } else if self.has_custom_color {
            &self.slider_color
        } else {
            default_slider_color(self.surface, false)
        }
    }

    fn effective_show_label(&self) -> bool {
        self.stitched
            .as_ref()
            .map(|s| s.master_config.show_label)
            .unwrap_or(self.show_slider_label)
    }

    fn effective_hold_behavior(&self) -> HoldBehavior {
        self.stitched
            .as_ref()
            .map(|s| s.master_config.hold_behavior)
            .unwrap_or(self.hold_behavior)
    }

    fn own_slider_master_config(&self) -> SliderMasterConfig {
        let tid = if self.target_kind == TargetKind::App {
            self.app_name.clone()
        } else {
            self.target_id.clone()
        };
        let color = if self.has_custom_color {
            self.slider_color.clone()
        } else {
            default_slider_color(SlotSurface::Key, true).to_string()
        };
        SliderMasterConfig {
            target_kind: self.target_kind,
            target_id: tid,
            custom_name: self.custom_name.clone(),
            step_pct: self.step_pct,
            max_pct: self.max_pct,
            use_db: self.use_db,
            live_meter: self.live_meter,
            slider_color: color,
            has_custom_color: self.has_custom_color,
            show_label: self.show_slider_label,
            hold_behavior: self.hold_behavior,
        }
    }

    fn build_mirror_updates(&self) -> HashMap<String, serde_json::Value> {
        let mut updates = HashMap::new();
        updates.insert("target_kind".into(), json!(self.target_kind.as_str()));
        updates.insert("target_id".into(), json!(self.target_id));
        updates.insert("app_name".into(), json!(self.app_name));
        updates.insert("custom_name".into(), json!(self.custom_name));
        updates.insert("step_pct".into(), json!(self.step_pct));
        updates.insert("max_pct".into(), json!(self.max_pct));
        updates.insert(
            "volume_format".into(),
            json!(if self.use_db { "db" } else { "percent" }),
        );
        updates.insert("live_meter".into(), json!(self.live_meter));
        updates.insert(
            "slider_color".into(),
            json!(if self.has_custom_color {
                self.slider_color.as_str()
            } else {
                ""
            }),
        );
        updates.insert("show_slider_label".into(), json!(self.show_slider_label));
        updates.insert("hold_behavior".into(), json!(self.hold_behavior.as_str()));
        updates
    }

    fn apply_inherited_config(ctx: &mut ActionContext, cfg: &SliderMasterConfig) {
        ctx.set_setting("target_kind", json!(cfg.target_kind.as_str()));
        match cfg.target_kind {
            TargetKind::App => {
                ctx.set_setting("app_name", json!(cfg.target_id));
            }
            _ => {
                ctx.set_setting("target_id", json!(cfg.target_id));
            }
        }
        if !cfg.custom_name.is_empty() {
            ctx.set_setting("custom_name", json!(cfg.custom_name));
        }
        ctx.set_setting("step_pct", json!(cfg.step_pct));
        ctx.set_setting("max_pct", json!(cfg.max_pct));
        ctx.set_setting(
            "volume_format",
            json!(if cfg.use_db { "db" } else { "percent" }),
        );
        ctx.set_setting("live_meter", json!(cfg.live_meter));
        if cfg.has_custom_color {
            ctx.set_setting("slider_color", json!(cfg.slider_color));
        }
        ctx.set_setting("show_slider_label", json!(cfg.show_label));
        ctx.set_setting("hold_behavior", json!(cfg.hold_behavior.as_str()));
    }

    fn sync_from_settings(&mut self, ctx: &ActionContext) {
        self.surface = ctx.surface;
        self.device_key = ctx.device_key.to_string();
        self.slot_key = parse_key_slot_idx(ctx.slot);

        self.key_mode = KeyMode::from_str(&ctx.get_str("key_mode", "mute"));
        self.dial_style = DialStyle::from_str(&ctx.get_str("dial_style", "dx"));
        self.target_kind = TargetKind::from_str(&ctx.get_str("target_kind", "sink"));
        let def_tid = if self.target_kind == TargetKind::Source {
            DEFAULT_SOURCE_TOKEN
        } else {
            DEFAULT_SINK_TOKEN
        };
        self.target_id = ctx.get_str("target_id", def_tid);
        self.app_name = ctx.get_str("app_name", "Spotify");
        self.custom_name = ctx.get_str("custom_name", "");
        self.custom_icon = ctx.get_str("custom_icon", "");

        self.dual_enabled = ctx.get_bool("dual_enabled", false);
        self.dual_set_default = ctx.get_bool("dual_set_default", false);
        self.move_active_streams = ctx.get_bool("move_active_streams", true);
        self.target_kind_2 = TargetKind::from_str(&ctx.get_str("target_kind_2", "sink"));
        let def_tid_2 = if self.target_kind_2 == TargetKind::Source {
            DEFAULT_SOURCE_TOKEN
        } else {
            DEFAULT_SINK_TOKEN
        };
        self.target_id_2 = ctx.get_str("target_id_2", def_tid_2);
        self.app_name_2 = ctx.get_str("app_name_2", "Discord");
        self.custom_name_2 = ctx.get_str("custom_name_2", "");
        self.custom_icon_2 = ctx.get_str("custom_icon_2", "");

        self.step_pct = (ctx.get_usize("step_pct", 5) as i32).clamp(1, 25);
        self.max_pct = if ctx.get_usize("max_pct", 100) >= 150 {
            150
        } else {
            100
        };
        self.preset_pct = (ctx.get_usize("preset_pct", 50) as i32).clamp(0, self.max_pct);
        self.use_db = ctx.get_str("volume_format", "percent").eq_ignore_ascii_case("db");
        self.live_meter = ctx.get_bool("live_meter", true);

        let raw_col = ctx.get_str("slider_color", "");
        if raw_col.trim().is_empty() {
            self.has_custom_color = false;
            self.slider_color = default_slider_color(self.surface, self.stitched.is_some()).to_string();
        } else {
            self.has_custom_color = true;
            self.slider_color = raw_col;
        }

        self.show_slider_label = ctx.get_bool("show_slider_label", false);
        self.hold_behavior = HoldBehavior::from_str(&ctx.get_str("hold_behavior", "repeat"));

        if !self.dual_enabled
            && !(self.surface == SlotSurface::Key && self.key_mode == KeyMode::SwitchDevice)
        {
            self.active_slot = 1;
        }

        self.sync_slider_registration(ctx);
        if !self.has_custom_color {
            self.slider_color = default_slider_color(self.surface, self.stitched.is_some()).to_string();
        }
        if !self.effective_live_meter() {
            self.vu.last_adjust_at = None;
        }
        self.refresh_status_and_meter();
    }

    fn sync_slider_registration(&mut self, ctx: &ActionContext) {
        let (grid_rows, grid_cols) = ctx
            .available_decks
            .iter()
            .find(|d| d.device_key == ctx.device_key)
            .map(|d| (d.grid_rows, d.grid_cols))
            .unwrap_or((0, 0));

        // Automatic 1x2 stitching: eligible on all default `MuteToggle` (and legacy `VolumeSlider`)
        // LCD keys. Explicit `SetVolume` & `SwitchDevice` keys remain 1x1 standalone.
        let eligible = self.surface == SlotSurface::Key
            && self.key_mode == KeyMode::MuteToggle
            && grid_rows >= 2
            && grid_cols >= 1
            && self.slot_key.is_some()
            && !self.device_key.is_empty();

        if eligible {
            let key_idx = self.slot_key.unwrap();
            if self.registered_key != Some(key_idx) || self.registered_device != self.device_key {
                if let Some(old_k) = self.registered_key.take() {
                    slider_registry().remove(&self.registered_device, old_k, self.instance_id);
                }
            }
            slider_registry().upsert(
                &self.device_key,
                key_idx,
                grid_rows,
                grid_cols,
                self.instance_id,
                self.own_slider_master_config(),
                self.created_at,
            );
            self.registered_device = self.device_key.clone();
            self.registered_key = Some(key_idx);
            let (st, ver) = slider_registry().lookup(&self.device_key, key_idx);
            self.stitched = st;
            self.last_slider_ver = ver;
        } else {
            if let Some(old_k) = self.registered_key.take() {
                slider_registry().remove(&self.registered_device, old_k, self.instance_id);
            }
            self.stitched = None;
            self.last_slider_ver = 0;
        }
    }

    fn refresh_status_and_meter(&mut self) {
        let (kind, tid, _, _) = self.effective_target();
        self.last_audio_ver = self.service.version();
        self.cached_status = self.service.resolve_target(kind, &tid);

        let want_meter = self.effective_live_meter()
            && self.cached_status.available
            && !self.cached_status.node_name.is_empty()
            && !(self.surface == SlotSurface::Key
                && matches!(self.key_mode, KeyMode::SetVolume | KeyMode::SwitchDevice));

        if want_meter {
            let key = MeterTargetKey {
                node_name: self.cached_status.node_name.clone(),
                is_sink: kind == TargetKind::Sink,
            };
            let need_new = self
                .meter_lease
                .as_ref()
                .map(|l| l.key() != &key)
                .unwrap_or(true);
            if need_new {
                self.meter_lease = Some(PeakMeterService::acquire(key));
            }
        } else {
            self.meter_lease = None;
        }
    }

    fn adjust_volume_by(&mut self, delta: i32, ctx: &mut ActionContext) {
        let (kind, tid, _, _) = self.effective_target();
        if self.service.is_target_excluded(kind, &tid) {
            return;
        }
        let max_pct = self.effective_max_pct();
        let current = self.service.resolve_target(kind, &tid).volume_pct.max(0);
        let next = (current + delta).clamp(0, max_pct);
        let now = Instant::now();
        self.cached_status.volume_pct = next;
        if self.effective_live_meter() {
            self.vu.mark_adjusted(now);
        } else {
            self.vu.last_adjust_at = None;
        }
        self.pending_settle_flush_at = Some(now + Duration::from_millis(45));
        if self.registered_key.is_some() {
            slider_registry().touch();
        }
        self.service.set_volume(kind, &tid, next, max_pct);
        self.last_audio_ver = self.service.version();
        ctx.mark_dirty();
    }

    fn toggle_active_mute(&mut self, ctx: &mut ActionContext) {
        let (kind, tid, _, _) = self.effective_target();
        if self.service.is_target_excluded(kind, &tid) {
            return;
        }
        let now = Instant::now();
        self.pending_settle_flush_at = Some(now + Duration::from_millis(45));
        if self.registered_key.is_some() {
            slider_registry().touch();
        }
        self.service.toggle_mute(kind, &tid);
        self.cached_status = self.service.resolve_target(kind, &tid);
        self.last_audio_ver = self.service.version();
        ctx.mark_dirty();
    }

    fn switch_dual_device(&mut self, ctx: &mut ActionContext) {
        self.active_slot = if self.active_slot == 1 { 2 } else { 1 };
        let (kind, tid, _, _) = self.effective_target();
        let should_set_default = self.dual_set_default
            || (self.surface == SlotSurface::Key && self.key_mode == KeyMode::SwitchDevice);
        if should_set_default && kind != TargetKind::App && !self.service.is_target_excluded(kind, &tid) {
            self.service
                .set_default_device(kind, &tid, self.move_active_streams);
            self.flash_text = Some((
                format!("Default · Dev {}", self.active_slot),
                Instant::now(),
            ));
        } else {
            self.flash_text = Some((format!("Device {}", self.active_slot), Instant::now()));
        }
        self.refresh_status_and_meter();
        ctx.mark_dirty();
    }

    fn slider_step_dir(&self) -> i32 {
        let step = self.effective_step();
        match self.stitched {
            Some(ref st) if !st.is_top => -step,
            _ => step,
        }
    }
}

impl BallistaAction for VolumeControlAction {
    fn on_load(&mut self, ctx: &mut ActionContext) {
        if !self.service_acquired {
            self.service.acquire();
            self.service_acquired = true;
        }
        // Live-drop target inheritance: when a fresh, unconfigured Volume Control key is dropped
        // directly above or below an existing unpaired Volume Control key (>500ms old),
        // automatically inherit its target and slider settings so they stitch immediately!
        if !self.initial_load_done {
            self.initial_load_done = true;
            if ctx.surface == SlotSurface::Key && ctx.settings.is_empty() {
                if let Some(key_idx) = parse_key_slot_idx(ctx.slot) {
                    let (grid_rows, grid_cols) = ctx
                        .available_decks
                        .iter()
                        .find(|d| d.device_key == ctx.device_key)
                        .map(|d| (d.grid_rows, d.grid_cols))
                        .unwrap_or((0, 0));
                    if let Some(inherited) = slider_registry().find_live_drop_neighbor(
                        ctx.device_key,
                        key_idx,
                        grid_rows,
                        grid_cols,
                        Instant::now(),
                    ) {
                        Self::apply_inherited_config(ctx, &inherited);
                    }
                }
            }
        }
        self.sync_from_settings(ctx);
        ctx.mark_dirty();
    }

    fn on_dial_rotate(&mut self, ctx: &mut ActionContext, delta: i32) {
        let step = self.effective_step();
        self.adjust_volume_by(delta * step, ctx);
    }

    fn on_dial_press(&mut self, ctx: &mut ActionContext) {
        self.toggle_active_mute(ctx);
    }

    fn on_touch_tap(&mut self, ctx: &mut ActionContext, _norm_x: f64, _norm_y: f64) {
        if self.dual_enabled {
            self.switch_dual_device(ctx);
        } else {
            self.toggle_active_mute(ctx);
        }
    }

    fn on_key_down(&mut self, ctx: &mut ActionContext) {
        if self.surface != SlotSurface::Key {
            self.toggle_active_mute(ctx);
            return;
        }
        if self.stitched.is_some() {
            let now = Instant::now();
            match self.effective_hold_behavior() {
                HoldBehavior::HoldToRepeat => {
                    let delta = self.slider_step_dir();
                    self.adjust_volume_by(delta, ctx);
                    self.key_held_since = Some(now);
                    self.last_repeat_at = Some(now);
                    self.long_press_fired = false;
                }
                HoldBehavior::LongPressMute => {
                    self.key_held_since = Some(now);
                    self.last_repeat_at = None;
                    self.long_press_fired = false;
                }
                HoldBehavior::Disabled => {
                    let delta = self.slider_step_dir();
                    self.adjust_volume_by(delta, ctx);
                    self.key_held_since = None;
                }
            }
            return;
        }
        match self.key_mode {
            KeyMode::MuteToggle => self.toggle_active_mute(ctx),
            KeyMode::SetVolume => {
                let (kind, tid, _, _) = self.effective_target();
                if self.service.is_target_excluded(kind, &tid) {
                    return;
                }
                let max_pct = self.effective_max_pct();
                let target_v = self.preset_pct.clamp(0, max_pct);
                self.cached_status.volume_pct = target_v;
                if self.effective_live_meter() {
                    self.vu.mark_adjusted(Instant::now());
                }
                self.service.set_volume(kind, &tid, target_v, max_pct);
                self.last_audio_ver = self.service.version();
                ctx.mark_dirty();
            }
            KeyMode::SwitchDevice => {
                if self.dual_enabled {
                    self.switch_dual_device(ctx);
                } else {
                    let (kind, tid, _, _) = self.effective_target();
                    if self.service.is_target_excluded(kind, &tid) {
                        return;
                    }
                    self.service
                        .set_default_device(kind, &tid, self.move_active_streams);
                    self.refresh_status_and_meter();
                    ctx.mark_dirty();
                }
            }
        }
    }

    fn on_key_up(&mut self, ctx: &mut ActionContext) {
        if self.surface == SlotSurface::Key && self.stitched.is_some() {
            if self.effective_hold_behavior() == HoldBehavior::LongPressMute
                && self.key_held_since.is_some()
                && !self.long_press_fired
            {
                let delta = self.slider_step_dir();
                self.adjust_volume_by(delta, ctx);
            }
        }
        self.key_held_since = None;
        self.last_repeat_at = None;
        self.long_press_fired = false;
    }

    fn tick_interval(&self) -> Option<Duration> {
        let now = Instant::now();
        let holding = self.key_held_since.is_some();
        let live_peak_nonzero = self
            .meter_lease
            .as_ref()
            .map(|l| l.peak().max_ch() > 0.005)
            .unwrap_or(false);
        let flashing = self.flash_text.is_some();

        // Keep partner 1x2 slider halves & same-target dials in instant lockstep (~16ms)
        // during volume adjustments, mutes, and color edits even when Live Peak Meter is OFF.
        let pending_audio = self.last_audio_ver != self.service.version();
        let recent_audio = self.service.recently_changed(Duration::from_millis(1500));
        let slider_sync_due = self.registered_key.is_some()
            && (self.last_slider_ver != slider_registry().version(&self.registered_device)
                || slider_registry().recently_active(Duration::from_millis(1500)));

        if holding
            || pending_audio
            || recent_audio
            || slider_sync_due
            || flashing
            || self.pending_settle_flush_at.is_some()
            || (self.effective_live_meter() && self.vu.last_adjust_at.is_some())
        {
            Some(Duration::from_millis(16))
        } else if live_peak_nonzero || self.vu.is_active(now) {
            Some(Duration::from_millis(33))
        } else {
            // Lightweight idle sync tick to pick up external PipeWire/registry changes with ~0% CPU
            Some(Duration::from_millis(250))
        }
    }

    fn on_tick(&mut self, ctx: &mut ActionContext) {
        let now = Instant::now();
        let mut dirty = false;

        // 1. Check 1x2 vertical slider registry updates
        if let Some(key_idx) = self.registered_key {
            let cur_sver = slider_registry().version(&self.registered_device);
            if cur_sver != self.last_slider_ver {
                let (st, ver) = slider_registry().lookup(&self.registered_device, key_idx);
                let prev = self.stitched.clone();
                self.stitched = st;
                self.last_slider_ver = ver;
                if self.stitched != prev {
                    if !self.has_custom_color {
                        self.slider_color =
                            default_slider_color(self.surface, self.stitched.is_some()).to_string();
                    }
                    self.refresh_status_and_meter();
                    ctx.push(HostCommand::RefreshConfigRows);
                    dirty = true;
                }
            }
        }

        // 2. Check PipeWire audio graph snapshot changes
        let cur_aver = self.service.version();
        if cur_aver != self.last_audio_ver {
            let prev = self.cached_status.clone();
            self.refresh_status_and_meter();
            if self.cached_status != prev {
                self.pending_settle_flush_at = Some(now + Duration::from_millis(45));
                dirty = true;
            }
        }

        // 2b. Trailing hardware settle flush so rapid presses never drop their final USB frame
        if let Some(flush_at) = self.pending_settle_flush_at {
            if now >= flush_at {
                self.pending_settle_flush_at = None;
                dirty = true;
            }
        }

        // 3. Handle Volume Slider key hold behavior (Hold-to-Repeat / Long-Press Mute)
        if let Some(held_at) = self.key_held_since {
            if self.surface == SlotSurface::Key && self.stitched.is_some() {
                match self.effective_hold_behavior() {
                    HoldBehavior::HoldToRepeat => {
                        if now.duration_since(held_at) >= Duration::from_millis(350) {
                            let due = self
                                .last_repeat_at
                                .map(|t| now.duration_since(t) >= Duration::from_millis(110))
                                .unwrap_or(true);
                            if due {
                                self.last_repeat_at = Some(now);
                                let delta = self.slider_step_dir();
                                self.adjust_volume_by(delta, ctx);
                                dirty = true;
                            }
                        }
                    }
                    HoldBehavior::LongPressMute => {
                        if !self.long_press_fired
                            && now.duration_since(held_at) >= Duration::from_millis(500)
                        {
                            self.long_press_fired = true;
                            self.toggle_active_mute(ctx);
                            dirty = true;
                        }
                    }
                    HoldBehavior::Disabled => {}
                }
            }
        }

        // 4. Expire brief device-switch flash
        if let Some((_, t0)) = &self.flash_text {
            if now.duration_since(*t0) >= Duration::from_millis(1400) {
                self.flash_text = None;
                dirty = true;
            }
        }

        // 5. Step critically damped VU ballistics
        let raw_peak = self
            .meter_lease
            .as_ref()
            .map(|l| l.peak())
            .unwrap_or_default();
        let prev_l = self.vu.peak_l;
        let prev_r = self.vu.peak_r;
        let prev_h = self.vu.peak_hold;
        let had_adjust_peek = self.vu.last_adjust_at.is_some();

        self.vu.step(
            raw_peak,
            self.effective_live_meter(),
            self.cached_status.muted,
            now,
        );

        let has_adjust_peek = self.vu.last_adjust_at.is_some();
        if (self.vu.peak_l - prev_l).abs() > 0.008
            || (self.vu.peak_r - prev_r).abs() > 0.008
            || (self.vu.peak_hold - prev_h).abs() > 0.008
            || (self.vu.peak_l == 0.0 && prev_l > 0.0)
            || (self.vu.peak_r == 0.0 && prev_r > 0.0)
            || (self.vu.peak_hold == 0.0 && prev_h > 0.0)
            || had_adjust_peek != has_adjust_peek
        {
            dirty = true;
        }

        if dirty {
            ctx.mark_dirty();
        }
    }

    fn config_rows(&self, ctx: &ConfigContext) -> Vec<BridgeConfigRow> {
        let is_key = ctx.surface == SlotSurface::Key;
        let is_dial = ctx.surface == SlotSurface::Dial;
        let key_mode = KeyMode::from_str(&ctx.get_str("key_mode", "mute"));
        let dial_style = DialStyle::from_str(&ctx.get_str("dial_style", "dx"));
        let kind_1 = TargetKind::from_str(&ctx.get_str("target_kind", "sink"));
        let kind_2 = TargetKind::from_str(&ctx.get_str("target_kind_2", "sink"));
        let dual_on = ctx.get_bool("dual_enabled", false);
        let dual_set_def = ctx.get_bool("dual_set_default", false);
        let move_streams = ctx.get_bool("move_active_streams", true);
        let live_meter = ctx.get_bool("live_meter", true);
        let step_pct = ctx.get_usize("step_pct", 5) as i32;
        let max_pct = ctx.get_usize("max_pct", 100);
        let use_db = ctx.get_str("volume_format", "percent").eq_ignore_ascii_case("db");
        let hold_beh = HoldBehavior::from_str(&ctx.get_str("hold_behavior", "repeat"));
        let show_lbl = ctx.get_bool("show_slider_label", false);
        let icon_1 = ctx.get_str("custom_icon", "");
        let icon_2 = ctx.get_str("custom_icon_2", "");

        let stitched = if is_key && key_mode == KeyMode::MuteToggle {
            parse_key_slot_idx(ctx.slot)
                .and_then(|k| slider_registry().lookup(ctx.device_key, k).0)
                .or_else(|| self.stitched.clone())
        } else {
            None
        };
        let is_stitched = stitched.is_some();
        let is_stitched_bottom = stitched.as_ref().is_some_and(|s| !s.is_top);
        let is_slider_master = is_stitched && !is_stitched_bottom;
        let show_dual_rows = !is_stitched
            && ((is_dial && dual_on) || (is_key && key_mode == KeyMode::SwitchDevice && dual_on));

        let snap = self.service.snapshot_for_volume_control();

        // Row 0: Callout banner for auto-stitched 1x2 Volume Slider pairs
        let mut r0 = make_row(ROW_MEMBER_BANNER, "CalloutRow", "1×2 Volume Slider");
        r0.button_icon = "audio-volume-high-symbolic".into();
        if let Some(ref st) = stitched {
            r0.visible = true;
            if st.is_top {
                r0.title = "1×2 Volume Slider · Top Key (+)".into();
                r0.subtitle = "Auto-stitched master — controls target, step, color & live VU for both keys.".into();
            } else {
                r0.title = "1×2 Volume Slider · Bottom Key (-)".into();
                r0.subtitle = format!(
                    "Paired with Key {} above. Change target below to unpair, or configure on Master.",
                    st.master_key + 1
                );
                r0.button_label = "Select Master Key".into();
            }
        } else {
            r0.visible = false;
        }

        // Row 1: Key Mode (Standalone 1x1 keys only; hidden while auto-stitched into 1x2 slider)
        let mut r1 = make_row(ROW_KEY_MODE, "ComboRow", "Key Mode");
        r1.options = vec![
            "Mute Toggle".into(),
            "Set Volume".into(),
            "Switch Default Device".into(),
        ];
        r1.selected = key_mode.index();
        r1.visible = is_key && !is_stitched;

        // Row 2: Dial Style (Dials only)
        let mut r2 = make_row(ROW_DIAL_STYLE, "ComboRow", "Dial Style");
        r2.options = vec!["DX Radial".into(), "Slider".into()];
        r2.selected = if dial_style == DialStyle::Slider { 1 } else { 0 };
        r2.visible = is_dial;

        // Row 3: Target Type (visible on standalone keys, Top Master, AND Bottom Member to allow unpairing)
        let mut r3 = make_row(ROW_TARGET_KIND, "ComboRow", "Target Type");
        r3.options = vec![
            "Output (Sink)".into(),
            "Input (Source)".into(),
            "Application Stream".into(),
        ];
        r3.selected = match kind_1 {
            TargetKind::Sink => 0,
            TargetKind::Source => 1,
            TargetKind::App => 2,
        };
        r3.visible = true;

        // Row 4: PipeWire Device 1
        let dev_opts_1 = build_device_options(&snap, kind_1);
        let cur_tid_1 = ctx.get_str(
            "target_id",
            if kind_1 == TargetKind::Source {
                DEFAULT_SOURCE_TOKEN
            } else {
                DEFAULT_SINK_TOKEN
            },
        );
        let mut r4 = make_row(ROW_DEVICE_1, "ComboRow", "PipeWire Device");
        r4.options = dev_opts_1.iter().map(|(_, lbl)| lbl.clone()).collect();
        r4.selected = dev_opts_1
            .iter()
            .position(|(id, _)| id == &cur_tid_1)
            .unwrap_or(0);
        r4.visible = kind_1 != TargetKind::App;

        // Row 5 & 6: Application 1
        let app_opts_1 = build_app_options(&snap);
        let cur_app_1 = ctx.get_str("app_name", "Spotify");
        let mut r5 = make_row(ROW_APP_1, "ComboRow", "Application");
        r5.options = app_opts_1.clone();
        r5.selected = app_opts_1
            .iter()
            .position(|a| a.eq_ignore_ascii_case(&cur_app_1))
            .unwrap_or(app_opts_1.len().saturating_sub(1));
        r5.visible = kind_1 == TargetKind::App;

        let mut r6 = make_row(ROW_CUSTOM_APP_1, "EntryRow", "App Process / Name");
        r6.text = cur_app_1;
        r6.visible = kind_1 == TargetKind::App;

        // Row 7: Refresh Audio Devices
        let mut r7 = make_row(ROW_REFRESH, "ButtonRow", "PipeWire Audio Graph");
        r7.subtitle = format!(
            "{} output(s), {} input(s), {} stream(s)",
            snap.sinks.len(),
            snap.sources.len(),
            snap.apps.len()
        );
        r7.button_label = "Refresh".into();
        r7.button_icon = "view-refresh-symbolic".into();
        r7.visible = true;

        // Row 8: Preset Volume (Set Volume key mode only)
        let mut r8 = make_row(ROW_PRESET_VOL, "SpinRow", "Target Volume (%)");
        r8.min = 0.0;
        r8.max = if max_pct >= 150 { 150.0 } else { 100.0 };
        r8.step = 5.0;
        r8.value = ctx.get_f64("preset_pct", 50.0).clamp(0.0, r8.max);
        r8.visible = is_key && !is_stitched && key_mode == KeyMode::SetVolume;

        // Row 9: Dual-Device Switch
        let mut r9 = make_row(ROW_DUAL_ENABLE, "SwitchRow", "Dual-Device Switch");
        r9.subtitle = if is_dial {
            "Tap touchscreen to toggle between Device 1 and Device 2".into()
        } else {
            "Toggle between two devices on each press".into()
        };
        r9.active = dual_on;
        r9.visible = is_dial || (is_key && !is_stitched && key_mode == KeyMode::SwitchDevice);

        // Row 10: Switch Behavior (only relevant on dials; Switch Default Device keys always switch OS default)
        let mut r10 = make_row(ROW_DUAL_BEHAVIOR, "ComboRow", "Switch Behavior");
        r10.options = vec![
            "Switch Controlled Device Only".into(),
            "Also Set System Default (wpctl)".into(),
        ];
        r10.selected = if dual_set_def { 1 } else { 0 };
        r10.visible = is_dial && dual_on;

        // Row 28: Move Active Audio Streams on Default Switch
        let mut r28 = make_row(ROW_MOVE_STREAMS, "SwitchRow", "Move Active Streams");
        r28.subtitle = "Move currently playing audio to the selected device".into();
        r28.active = move_streams;
        r28.visible = (is_key && !is_stitched && key_mode == KeyMode::SwitchDevice)
            || (is_dial && dual_on && dual_set_def);

        // Row 11..14: Device 2 Target
        let mut r11 = make_row(ROW_TARGET_KIND_2, "ComboRow", "Device 2 Type");
        r11.options = vec![
            "Output (Sink)".into(),
            "Input (Source)".into(),
            "Application Stream".into(),
        ];
        r11.selected = match kind_2 {
            TargetKind::Sink => 0,
            TargetKind::Source => 1,
            TargetKind::App => 2,
        };
        r11.visible = show_dual_rows;

        let dev_opts_2 = build_device_options(&snap, kind_2);
        let cur_tid_2 = ctx.get_str(
            "target_id_2",
            if kind_2 == TargetKind::Source {
                DEFAULT_SOURCE_TOKEN
            } else {
                DEFAULT_SINK_TOKEN
            },
        );
        let mut r12 = make_row(ROW_DEVICE_2, "ComboRow", "PipeWire Device 2");
        r12.options = dev_opts_2.iter().map(|(_, lbl)| lbl.clone()).collect();
        r12.selected = dev_opts_2
            .iter()
            .position(|(id, _)| id == &cur_tid_2)
            .unwrap_or(0);
        r12.visible = show_dual_rows && kind_2 != TargetKind::App;

        let cur_app_2 = ctx.get_str("app_name_2", "Discord");
        let mut r13 = make_row(ROW_APP_2, "ComboRow", "Application 2");
        r13.options = app_opts_1.clone();
        r13.selected = app_opts_1
            .iter()
            .position(|a| a.eq_ignore_ascii_case(&cur_app_2))
            .unwrap_or(app_opts_1.len().saturating_sub(1));
        r13.visible = show_dual_rows && kind_2 == TargetKind::App;

        let mut r14 = make_row(ROW_CUSTOM_APP_2, "EntryRow", "App 2 Process / Name");
        r14.text = cur_app_2;
        r14.visible = show_dual_rows && kind_2 == TargetKind::App;

        // Row 15: Step Size
        let mut r15 = make_row(ROW_STEP_SIZE, "ComboRow", "Volume Step Size");
        r15.options = STEP_OPTIONS.iter().map(|s| (*s).to_string()).collect();
        r15.selected = STEP_VALUES.iter().position(|&v| v == step_pct).unwrap_or(2);
        r15.visible = is_dial || is_slider_master;

        // Row 16: Max Volume
        let mut r16 = make_row(ROW_MAX_VOL, "ComboRow", "Max Volume Cap");
        r16.options = MAX_VOL_OPTIONS.iter().map(|s| (*s).to_string()).collect();
        r16.selected = if max_pct >= 150 { 1 } else { 0 };
        r16.visible = !is_stitched_bottom && !(is_key && key_mode == KeyMode::SwitchDevice);

        // Row 17: Display Format
        let mut r17 = make_row(ROW_DISPLAY_FORMAT, "ComboRow", "Volume Format");
        r17.options = vec!["Percentage (%)".into(), "Decibels (dB)".into()];
        r17.selected = if use_db { 1 } else { 0 };
        r17.visible = !is_stitched_bottom && !(is_key && key_mode == KeyMode::SwitchDevice);

        // Row 18: Hold Behavior (1x2 Volume Slider master only)
        let mut r18 = make_row(ROW_HOLD_BEHAVIOR, "ComboRow", "Hold Behavior");
        r18.options = vec![
            "Hold-to-Repeat".into(),
            "Long-Press Mute".into(),
            "Disabled".into(),
        ];
        r18.selected = hold_beh.index();
        r18.visible = is_slider_master;

        // Row 19: Live Peak Meter
        let supports_vu = kind_1 != TargetKind::App
            && !is_stitched_bottom
            && !(is_key && matches!(key_mode, KeyMode::SetVolume | KeyMode::SwitchDevice));
        let mut r19 = make_row(ROW_LIVE_METER, "SwitchRow", "Live Peak Meter");
        r19.subtitle = "Passive PipeWire VU meter (hides GNOME mic indicator)".into();
        r19.active = live_meter;
        r19.visible = supports_vu;

        // Row 20: Custom Slider Color (ONLY visible when Live Peak Meter is OFF!)
        let effective_live_on = supports_vu && live_meter;
        let raw_col = ctx.get_str("slider_color", "");
        let display_col = if raw_col.trim().is_empty() {
            default_slider_color(ctx.surface, is_stitched).to_string()
        } else {
            raw_col
        };
        let mut r20 = make_row(ROW_SLIDER_COLOR, "ColorRow", "Slider Color");
        r20.subtitle = "Custom arc / fader color when Live Peak Meter is off".into();
        r20.color = display_col;
        r20.visible = !is_stitched_bottom && !effective_live_on;

        // Row 21: Show Slider Label / % (Volume Slider master only)
        let mut r21 = make_row(ROW_SHOW_SLIDER_LABEL, "SwitchRow", "Show Label & %");
        r21.subtitle = "Display device name and volume readout on the 1×2 slider".into();
        r21.active = show_lbl;
        r21.visible = is_slider_master;

        // Row 22 & 23: Display Names
        let mut r22 = make_row(
            ROW_CUSTOM_NAME_1,
            "EntryRow",
            if show_dual_rows {
                "Display Name 1"
            } else {
                "Display Name"
            },
        );
        r22.text = ctx.get_str("custom_name", "");
        r22.visible = !is_stitched_bottom;

        let mut r23 = make_row(ROW_CUSTOM_NAME_2, "EntryRow", "Display Name 2");
        r23.text = ctx.get_str("custom_name_2", "");
        r23.visible = show_dual_rows;

        // Row 24..27: Custom Icons (hidden on minimalist 1x2 Volume Slider keys)
        let show_icon_1 = !is_stitched;
        let mut r24 = make_row(
            ROW_CUSTOM_ICON_1,
            "ButtonRow",
            if show_dual_rows {
                "Custom Icon 1"
            } else {
                "Custom Icon"
            },
        );
        r24.subtitle = Path::new(&icon_1)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Auto (Device / App Icon)")
            .to_string();
        r24.button_label = "Choose".into();
        r24.button_icon = "document-open-symbolic".into();
        r24.visible = show_icon_1;

        let mut r25 = make_row(ROW_CLEAR_ICON_1, "ButtonRow", "Reset Custom Icon");
        r25.button_label = "Clear".into();
        r25.button_icon = "edit-clear-symbolic".into();
        r25.visible = show_icon_1 && !icon_1.trim().is_empty();

        let mut r26 = make_row(ROW_CUSTOM_ICON_2, "ButtonRow", "Custom Icon 2");
        r26.subtitle = Path::new(&icon_2)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Auto (Device / App Icon)")
            .to_string();
        r26.button_label = "Choose".into();
        r26.button_icon = "document-open-symbolic".into();
        r26.visible = show_dual_rows && !is_stitched;

        let mut r27 = make_row(ROW_CLEAR_ICON_2, "ButtonRow", "Reset Custom Icon 2");
        r27.button_label = "Clear".into();
        r27.button_icon = "edit-clear-symbolic".into();
        r27.visible = show_dual_rows && !is_stitched && !icon_2.trim().is_empty();

        vec![
            r0, r1, r2, r3, r4, r5, r6, r7, r8, r9, r10, r28, r11, r12, r13, r14, r15, r16, r17,
            r18, r19, r20, r21, r22, r23, r24, r25, r26, r27,
        ]
    }

    fn on_config_changed(&mut self, ctx: &mut ActionContext, row_idx: usize, change: ConfigChange) {
        let snap = self.service.snapshot_for_volume_control();
        let mut refresh_rows = false;
        let prev_stitched = self.stitched.clone();
        let was_master_of = prev_stitched.as_ref().filter(|s| s.is_top).map(|s| s.member_key);

        match row_idx {
            ROW_KEY_MODE => {
                if let Some(sel) = change.selected {
                    let km = KeyMode::from_index(sel);
                    ctx.set_setting("key_mode", json!(km.as_str()));
                    refresh_rows = true;
                }
            }
            ROW_DIAL_STYLE => {
                if let Some(sel) = change.selected {
                    let st = if sel == 1 { DialStyle::Slider } else { DialStyle::Dx };
                    ctx.set_setting("dial_style", json!(st.as_str()));
                }
            }
            ROW_TARGET_KIND => {
                if let Some(sel) = change.selected {
                    let kind = match sel {
                        1 => TargetKind::Source,
                        2 => TargetKind::App,
                        _ => TargetKind::Sink,
                    };
                    ctx.set_setting("target_kind", json!(kind.as_str()));
                    match kind {
                        TargetKind::Sink => {
                            ctx.set_setting("target_id", json!(DEFAULT_SINK_TOKEN));
                        }
                        TargetKind::Source => {
                            ctx.set_setting("target_id", json!(DEFAULT_SOURCE_TOKEN));
                        }
                        TargetKind::App => {
                            if ctx.get_str("app_name", "").is_empty() {
                                ctx.set_setting("app_name", json!("Spotify"));
                            }
                        }
                    }
                    refresh_rows = true;
                }
            }
            ROW_DEVICE_1 => {
                if let Some(sel) = change.selected {
                    let kind = TargetKind::from_str(&ctx.get_str("target_kind", "sink"));
                    let opts = build_device_options(&snap, kind);
                    if let Some((id, _)) = opts.get(sel) {
                        ctx.set_setting("target_id", json!(id));
                    }
                }
            }
            ROW_APP_1 => {
                if let Some(sel) = change.selected {
                    let opts = build_app_options(&snap);
                    if let Some(chosen) = opts.get(sel) {
                        if chosen != "Custom Application..." {
                            ctx.set_setting("app_name", json!(chosen));
                            refresh_rows = true;
                        }
                    }
                }
            }
            ROW_CUSTOM_APP_1 => {
                if let Some(txt) = change.text {
                    ctx.set_setting("app_name", json!(txt.trim()));
                }
            }
            ROW_PRESET_VOL => {
                if let Some(val) = change.value {
                    ctx.set_setting("preset_pct", json!(val.round().clamp(0.0, 150.0) as u64));
                }
            }
            ROW_DUAL_ENABLE => {
                if let Some(active) = change.active {
                    ctx.set_setting("dual_enabled", json!(active));
                    if !active {
                        self.active_slot = 1;
                    }
                    refresh_rows = true;
                }
            }
            ROW_DUAL_BEHAVIOR => {
                if let Some(sel) = change.selected {
                    ctx.set_setting("dual_set_default", json!(sel == 1));
                    refresh_rows = true;
                }
            }
            ROW_MOVE_STREAMS => {
                if let Some(active) = change.active {
                    ctx.set_setting("move_active_streams", json!(active));
                }
            }
            ROW_TARGET_KIND_2 => {
                if let Some(sel) = change.selected {
                    let kind = match sel {
                        1 => TargetKind::Source,
                        2 => TargetKind::App,
                        _ => TargetKind::Sink,
                    };
                    ctx.set_setting("target_kind_2", json!(kind.as_str()));
                    match kind {
                        TargetKind::Sink => {
                            ctx.set_setting("target_id_2", json!(DEFAULT_SINK_TOKEN));
                        }
                        TargetKind::Source => {
                            ctx.set_setting("target_id_2", json!(DEFAULT_SOURCE_TOKEN));
                        }
                        TargetKind::App => {
                            if ctx.get_str("app_name_2", "").is_empty() {
                                ctx.set_setting("app_name_2", json!("Discord"));
                            }
                        }
                    }
                    refresh_rows = true;
                }
            }
            ROW_DEVICE_2 => {
                if let Some(sel) = change.selected {
                    let kind = TargetKind::from_str(&ctx.get_str("target_kind_2", "sink"));
                    let opts = build_device_options(&snap, kind);
                    if let Some((id, _)) = opts.get(sel) {
                        ctx.set_setting("target_id_2", json!(id));
                    }
                }
            }
            ROW_APP_2 => {
                if let Some(sel) = change.selected {
                    let opts = build_app_options(&snap);
                    if let Some(chosen) = opts.get(sel) {
                        if chosen != "Custom Application..." {
                            ctx.set_setting("app_name_2", json!(chosen));
                            refresh_rows = true;
                        }
                    }
                }
            }
            ROW_CUSTOM_APP_2 => {
                if let Some(txt) = change.text {
                    ctx.set_setting("app_name_2", json!(txt.trim()));
                }
            }
            ROW_STEP_SIZE => {
                if let Some(sel) = change.selected {
                    let v = STEP_VALUES.get(sel).copied().unwrap_or(5);
                    ctx.set_setting("step_pct", json!(v));
                }
            }
            ROW_MAX_VOL => {
                if let Some(sel) = change.selected {
                    let cap = if sel == 1 { 150 } else { 100 };
                    ctx.set_setting("max_pct", json!(cap));
                    refresh_rows = true;
                }
            }
            ROW_DISPLAY_FORMAT => {
                if let Some(sel) = change.selected {
                    ctx.set_setting("volume_format", json!(if sel == 1 { "db" } else { "percent" }));
                }
            }
            ROW_HOLD_BEHAVIOR => {
                if let Some(sel) = change.selected {
                    ctx.set_setting("hold_behavior", json!(HoldBehavior::from_index(sel).as_str()));
                }
            }
            ROW_LIVE_METER => {
                if let Some(active) = change.active {
                    ctx.set_setting("live_meter", json!(active));
                    refresh_rows = true;
                }
            }
            ROW_SLIDER_COLOR => {
                if let Some(col) = change.color {
                    ctx.set_setting("slider_color", json!(col));
                }
            }
            ROW_SHOW_SLIDER_LABEL => {
                if let Some(active) = change.active {
                    ctx.set_setting("show_slider_label", json!(active));
                }
            }
            ROW_CUSTOM_NAME_1 => {
                if let Some(txt) = change.text {
                    ctx.set_setting("custom_name", json!(txt));
                }
            }
            ROW_CUSTOM_NAME_2 => {
                if let Some(txt) = change.text {
                    ctx.set_setting("custom_name_2", json!(txt));
                }
            }
            _ => {}
        }

        let mirror_row = matches!(
            row_idx,
            ROW_TARGET_KIND
                | ROW_DEVICE_1
                | ROW_APP_1
                | ROW_CUSTOM_APP_1
                | ROW_STEP_SIZE
                | ROW_MAX_VOL
                | ROW_DISPLAY_FORMAT
                | ROW_HOLD_BEHAVIOR
                | ROW_LIVE_METER
                | ROW_SLIDER_COLOR
                | ROW_SHOW_SLIDER_LABEL
                | ROW_CUSTOM_NAME_1
        );

        // When editing Top Master of a stitched 1x2 pair, atomically pre-mirror the new target &
        // slider config onto the Bottom partner in the registry + profile so they never flicker/unpair.
        if let Some(bot_key) = was_master_of.filter(|_| mirror_row) {
            // Sync local fields first (without unpairing), then mirror to Bottom partner
            let next_kind = TargetKind::from_str(&ctx.get_str("target_kind", "sink"));
            let def_tid = if next_kind == TargetKind::Source {
                DEFAULT_SOURCE_TOKEN
            } else {
                DEFAULT_SINK_TOKEN
            };
            let next_tid = if next_kind == TargetKind::App {
                ctx.get_str("app_name", "Spotify")
            } else {
                ctx.get_str("target_id", def_tid)
            };
            let raw_col = ctx.get_str("slider_color", "");
            let has_col = !raw_col.trim().is_empty();
            let next_cfg = SliderMasterConfig {
                target_kind: next_kind,
                target_id: next_tid,
                custom_name: ctx.get_str("custom_name", ""),
                step_pct: (ctx.get_usize("step_pct", 5) as i32).clamp(1, 25),
                max_pct: if ctx.get_usize("max_pct", 100) >= 150 { 150 } else { 100 },
                use_db: ctx.get_str("volume_format", "percent").eq_ignore_ascii_case("db"),
                live_meter: ctx.get_bool("live_meter", true),
                slider_color: if has_col {
                    raw_col
                } else {
                    default_slider_color(SlotSurface::Key, true).to_string()
                },
                has_custom_color: has_col,
                show_label: ctx.get_bool("show_slider_label", false),
                hold_behavior: HoldBehavior::from_str(&ctx.get_str("hold_behavior", "repeat")),
            };
            slider_registry().mirror_partner_config(ctx.device_key, bot_key, next_cfg);
        }

        self.sync_from_settings(ctx);

        if let Some(bot_key) = was_master_of.filter(|_| mirror_row) {
            ctx.push(HostCommand::MirrorSlotSettings {
                target_slot: format!("key_{bot_key}"),
                updates: self.build_mirror_updates(),
            });
        }

        if self.stitched != prev_stitched {
            refresh_rows = true;
        }
        if refresh_rows {
            ctx.push(HostCommand::RefreshConfigRows);
        }
        ctx.mark_dirty();
    }

    fn on_button_clicked(&mut self, ctx: &mut ActionContext, row_idx: usize) {
        match row_idx {
            ROW_MEMBER_BANNER => {
                if let Some(ref st) = self.stitched {
                    if !st.is_top {
                        ctx.push(HostCommand::SelectSlot(format!("key_{}", st.master_key)));
                    }
                }
            }
            ROW_REFRESH => {
                self.service.request_refresh();
                self.refresh_status_and_meter();
                ctx.push(HostCommand::RefreshConfigRows);
                ctx.mark_dirty();
            }
            ROW_CUSTOM_ICON_1 => {
                ctx.push(HostCommand::OpenIconPicker {
                    setting_key: "custom_icon".into(),
                });
            }
            ROW_CLEAR_ICON_1 => {
                ctx.set_setting("custom_icon", json!(""));
                self.sync_from_settings(ctx);
                ctx.push(HostCommand::RefreshConfigRows);
                ctx.mark_dirty();
            }
            ROW_CUSTOM_ICON_2 => {
                ctx.push(HostCommand::OpenIconPicker {
                    setting_key: "custom_icon_2".into(),
                });
            }
            ROW_CLEAR_ICON_2 => {
                ctx.set_setting("custom_icon_2", json!(""));
                self.sync_from_settings(ctx);
                ctx.push(HostCommand::RefreshConfigRows);
                ctx.mark_dirty();
            }
            _ => {}
        }
    }

    fn render_visual_for_surface(
        &self,
        cr: &cairo::Context,
        w: f64,
        h: f64,
        surface: SlotSurface,
    ) -> bool {
        let (kind, _, custom_name, custom_icon) = self.effective_target();
        let title = if !custom_name.trim().is_empty() {
            custom_name.trim()
        } else if !self.cached_status.display_name.is_empty() {
            self.cached_status.display_name.as_str()
        } else {
            kind.default_label()
        };
        let max_pct = self.effective_max_pct();
        let use_db = self.effective_use_db();
        let live_meter = self.effective_live_meter();
        let slider_color = self.effective_slider_color();
        let now = Instant::now();

        match surface {
            SlotSurface::Dial => {
                let flash = self.flash_text.as_ref().map(|(t, _)| t.as_str());
                let params = DialVisualParams {
                    style: self.dial_style,
                    target_kind: kind,
                    title,
                    subtitle: kind.default_label(),
                    node_name: &self.cached_status.node_name,
                    custom_icon_path: &custom_icon,
                    desktop_icon_name: self.cached_status.icon_name.as_deref(),
                    volume_pct: self.cached_status.volume_pct,
                    max_pct,
                    muted: self.cached_status.muted,
                    use_db,
                    live_meter,
                    peak_l: self.vu.peak_l,
                    peak_r: self.vu.peak_r,
                    peak_hold: self.vu.peak_hold,
                    is_adjusting: live_meter && self.vu.is_adjusting(now),
                    slider_color_hex: slider_color,
                    is_default: self.cached_status.is_default,
                    dual_enabled: self.dual_enabled,
                    active_slot: self.active_slot,
                    flash_text: flash,
                };
                render_dial(cr, w, h, &params);
                true
            }
            SlotSurface::Key => {
                if let Some(ref st) = self.stitched {
                    let params = VerticalSliderVisualParams {
                        is_top: st.is_top,
                        title,
                        volume_pct: self.cached_status.volume_pct,
                        max_pct,
                        muted: self.cached_status.muted,
                        use_db,
                        live_meter,
                        peak: self.vu.peak_l.max(self.vu.peak_r),
                        peak_hold: self.vu.peak_hold,
                        slider_color_hex: slider_color,
                        show_label: self.effective_show_label(),
                    };
                    render_key_vertical_slider(cr, w, h, &params);
                    true
                } else {
                    let params = StandaloneKeyVisualParams {
                        key_mode: self.key_mode,
                        target_kind: kind,
                        title,
                        node_name: &self.cached_status.node_name,
                        custom_icon_path: &custom_icon,
                        desktop_icon_name: self.cached_status.icon_name.as_deref(),
                        volume_pct: self.cached_status.volume_pct,
                        preset_pct: self.preset_pct,
                        max_pct,
                        muted: self.cached_status.muted,
                        use_db,
                        live_meter,
                        peak: self.vu.peak_l.max(self.vu.peak_r),
                        slider_color_hex: slider_color,
                        dual_enabled: self.dual_enabled,
                        active_slot: self.active_slot,
                    };
                    render_key_standalone(cr, w, h, &params);
                    true
                }
            }
            SlotSurface::Touchscreen => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_sdk::DeckDeviceInfo;
    use backend::{format_volume_text, linear_to_pct, resolve_target_in_snapshot, PwGraphParser};
    use meter::StereoPeak;

    #[test]
    fn pw_dump_parser_handles_sinks_routes_streams_defaults_and_cubic_volume() {
        let mut parser = PwGraphParser::default();
        let batch: Vec<serde_json::Value> = serde_json::from_value(json!([
            {
                "id": 35,
                "type": "PipeWire:Interface:Metadata",
                "props": { "metadata.name": "default" },
                "metadata": [
                    { "subject": 0, "key": "default.audio.sink", "value": { "name": "alsa_output.headphones" } },
                    { "subject": 0, "key": "default.audio.source", "value": { "name": "alsa_input.wave_xlr" } }
                ]
            },
            {
                "id": 54,
                "type": "PipeWire:Interface:Device",
                "info": {
                    "params": {
                        "Route": [
                            { "device": 3, "direction": "Output", "props": { "mute": false, "channelVolumes": [0.125, 0.125] } }
                        ]
                    }
                }
            },
            {
                "id": 63,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Sink",
                        "node.name": "alsa_output.headphones",
                        "node.description": "Studio Headphones",
                        "device.id": 54,
                        "card.profile.device": 3
                    },
                    "params": { "Props": [{ "volume": 1.0, "mute": false, "channelVolumes": [1.0, 1.0] }] }
                }
            },
            {
                "id": 64,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Source",
                        "node.name": "alsa_input.wave_xlr",
                        "node.description": "Elgato Wave XLR"
                    },
                    "params": { "Props": [{ "mute": true, "channelVolumes": [0.512] }] }
                }
            },
            {
                "id": 91,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Stream/Output/Audio",
                        "node.name": "Spotify",
                        "application.name": "Spotify",
                        "application.process.binary": "spotify",
                        "application.icon-name": "spotify-client"
                    },
                    "params": { "Props": [{ "mute": false, "channelVolumes": [0.421875, 0.421875] }] }
                }
            },
            {
                "id": 99,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Stream/Output/Audio",
                        "node.name": "output.WaveController_submix_spotify_personal",
                        "node.description": "WaveController_submix_spotify_personal"
                    }
                }
            }
        ]))
        .unwrap();

        assert!(parser.apply_batch(&batch));
        let snap = parser.snapshot(1);

        // Hardware sink picks up Device Route cubic volume (cbrt(0.125) = 0.50 -> 50%)
        assert_eq!(snap.sinks.len(), 1);
        assert_eq!(snap.sinks[0].volume_pct, 50);
        assert!(snap.sinks[0].is_default);

        // Source picks up Node Props cubic volume (cbrt(0.512) = 0.80 -> 80%, muted)
        assert_eq!(snap.sources.len(), 1);
        assert_eq!(snap.sources[0].volume_pct, 80);
        assert!(snap.sources[0].muted);

        // App stream present (cbrt(0.421875) = 0.75 -> 75%); WaveController internal submix filtered out
        assert_eq!(snap.apps.len(), 1);
        assert_eq!(snap.apps[0].name, "Spotify");
        assert_eq!(snap.apps[0].volume_pct, 75);

        let st_def = resolve_target_in_snapshot(&snap, TargetKind::Sink, DEFAULT_SINK_TOKEN);
        assert_eq!(st_def.display_name, "Studio Headphones");
        assert_eq!(st_def.volume_pct, 50);

        // Incremental removal clears node cleanly
        assert!(parser.apply_batch(&[json!({ "id": 91, "info": null })]));
        assert!(parser.snapshot(2).apps.is_empty());

        assert_eq!(linear_to_pct(0.0), 0);
        assert_eq!(linear_to_pct(1.0), 100);
        assert_eq!(linear_to_pct(3.375), 150);
        assert_eq!(format_volume_text(100, false, true), "0.0 dB");
        assert_eq!(format_volume_text(150, false, true), "+3.5 dB");
        assert_eq!(format_volume_text(50, true, false), "MUTE");
        assert_eq!(format_volume_text(-1, false, false), "--");
        assert_eq!(format_volume_text(-1, false, true), "--");
    }

    #[test]
    fn wavecontroller_nodes_excluded_from_volume_control_but_preserved_for_soundboard() {
        let mut parser = PwGraphParser::default();
        let batch: Vec<serde_json::Value> = serde_json::from_value(json!([
            {
                "id": 35,
                "type": "PipeWire:Interface:Metadata",
                "props": { "metadata.name": "default" },
                "metadata": [
                    { "subject": 0, "key": "default.audio.sink", "value": { "name": "WaveController_Channel_desktop_audio" } },
                    { "subject": 0, "key": "default.audio.source", "value": { "name": "WaveController_chat_mix_Source" } }
                ]
            },
            {
                "id": 37,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Sink",
                        "node.name": "alsa_output.usb-Elgato_Systems_Elgato_Wave_XLR_DS16M2A01160-00.iec958-stereo",
                        "node.description": "Elgato Wave XLR Digital Stereo (IEC958)"
                    },
                    "params": { "Props": [{ "mute": false, "channelVolumes": [0.125, 0.125] }] }
                }
            },
            {
                "id": 47,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Source",
                        "node.name": "alsa_input.usb-Elgato_Systems_Elgato_Wave_XLR_DS16M2A01160-00.mono-fallback",
                        "node.description": "Elgato Wave XLR Mono"
                    },
                    "params": { "Props": [{ "mute": false, "channelVolumes": [0.512] }] }
                }
            },
            {
                "id": 76,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Sink",
                        "node.name": "WaveController_personal_Sink",
                        "node.description": "WaveController Personal Mix (Sink)"
                    },
                    "params": { "Props": [{ "mute": false, "channelVolumes": [1.0, 1.0] }] }
                }
            },
            {
                "id": 86,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Sink",
                        "node.name": "WaveController_Channel_desktop_audio",
                        "node.description": "WaveController Desktop Audio (Sink)"
                    },
                    "params": { "Props": [{ "mute": false, "channelVolumes": [0.729, 0.729] }] }
                }
            },
            {
                "id": 77,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Source/Virtual",
                        "node.name": "WaveController_chat_mix_Source",
                        "node.description": "WaveController Chat Mix"
                    },
                    "params": { "Props": [{ "mute": false, "channelVolumes": [1.0, 1.0] }] }
                }
            },
            {
                "id": 110,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Stream/Output/Audio",
                        "node.name": "output.WaveController_fx_mic",
                        "node.description": "WaveController FX Out [mic]"
                    }
                }
            },
            {
                "id": 111,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Stream/Output/Audio",
                        "node.name": "wave_mic_monitor",
                        "node.description": "wave_mic_monitor"
                    }
                }
            },
            {
                "id": 45,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Stream/Output/Audio",
                        "node.name": "spotify",
                        "application.name": "Spotify",
                        "application.process.binary": "spotify"
                    },
                    "params": { "Props": [{ "mute": false, "channelVolumes": [1.0, 1.0] }] }
                }
            }
        ]))
        .unwrap();

        assert!(parser.apply_batch(&batch));
        let raw_snap = parser.snapshot(1);

        // 1. Raw snapshot preserves user-facing WaveController sinks for Soundboard routing,
        //    while filtering internal FX/monitor plumbing out globally.
        assert_eq!(raw_snap.sinks.len(), 3);
        assert!(raw_snap.sinks.iter().any(|s| s.node_name == "WaveController_personal_Sink"));
        assert!(raw_snap.sinks.iter().any(|s| s.node_name == "WaveController_Channel_desktop_audio"));
        assert_eq!(raw_snap.apps.len(), 1);
        assert_eq!(raw_snap.apps[0].name, "Spotify");

        // 2. Volume Control filtered snapshot excludes ALL WaveController virtual nodes while
        //    preserving real Elgato Wave XLR hardware and app streams!
        let vc_snap = raw_snap.without_wavecontroller();
        assert_eq!(vc_snap.sinks.len(), 1);
        assert_eq!(
            vc_snap.sinks[0].display_name,
            "Elgato Wave XLR Digital Stereo (IEC958)"
        );
        assert_eq!(vc_snap.sources.len(), 1);
        assert_eq!(vc_snap.sources[0].display_name, "Elgato Wave XLR Mono");
        assert_eq!(vc_snap.apps.len(), 1);
        assert!(vc_snap.default_is_wavecontroller(TargetKind::Sink));
        assert!(vc_snap.default_is_wavecontroller(TargetKind::Source));

        // 3. Dropdown options label System Default clearly & list zero WaveController nodes
        let sink_opts = build_device_options(&vc_snap, TargetKind::Sink);
        assert_eq!(sink_opts.len(), 2);
        assert_eq!(sink_opts[0].0, DEFAULT_SINK_TOKEN);
        assert_eq!(
            sink_opts[0].1,
            "System Default Output (Managed by WaveController)"
        );
        assert_eq!(sink_opts[1].1, "Elgato Wave XLR Digital Stereo (IEC958)");

        let src_opts = build_device_options(&vc_snap, TargetKind::Source);
        assert_eq!(src_opts.len(), 2);
        assert_eq!(src_opts[0].0, DEFAULT_SOURCE_TOKEN);
        assert_eq!(
            src_opts[0].1,
            "System Default Input (Managed by WaveController)"
        );
        assert_eq!(src_opts[1].1, "Elgato Wave XLR Mono");

        // 4. Option A strict target resolution: OS default & explicit WaveController nodes
        //    resolve unavailable ("Select Device" / "--") with empty node_ids!
        let st_def_sink = resolve_target_in_snapshot(&raw_snap, TargetKind::Sink, DEFAULT_SINK_TOKEN);
        assert!(!st_def_sink.available);
        assert!(st_def_sink.node_ids.is_empty());
        assert_eq!(st_def_sink.display_name, "Select Device");
        assert_eq!(format_volume_text(st_def_sink.volume_pct, st_def_sink.muted, false), "--");

        let st_def_src = resolve_target_in_snapshot(&raw_snap, TargetKind::Source, DEFAULT_SOURCE_TOKEN);
        assert!(!st_def_src.available);
        assert!(st_def_src.node_ids.is_empty());
        assert_eq!(st_def_src.display_name, "Select Device");

        let st_legacy_wc = resolve_target_in_snapshot(
            &raw_snap,
            TargetKind::Sink,
            "WaveController_personal_Sink",
        );
        assert!(!st_legacy_wc.available);
        assert!(st_legacy_wc.node_ids.is_empty());

        // 5. Explicit real Elgato Wave XLR hardware resolves cleanly with volume + node ID!
        let st_xlr_out = resolve_target_in_snapshot(
            &raw_snap,
            TargetKind::Sink,
            "alsa_output.usb-Elgato_Systems_Elgato_Wave_XLR_DS16M2A01160-00.iec958-stereo",
        );
        assert!(st_xlr_out.available);
        assert_eq!(st_xlr_out.node_ids, vec![37]);
        assert_eq!(st_xlr_out.volume_pct, 50);

        let st_xlr_in = resolve_target_in_snapshot(
            &raw_snap,
            TargetKind::Source,
            "alsa_input.usb-Elgato_Systems_Elgato_Wave_XLR_DS16M2A01160-00.mono-fallback",
        );
        assert!(st_xlr_in.available);
        assert_eq!(st_xlr_in.node_ids, vec![47]);
        assert_eq!(st_xlr_in.volume_pct, 80);

        // 6. When OS default returns to physical hardware (WaveController not owning default),
        //    System Default Output works normally again!
        assert!(parser.apply_batch(&[json!({
            "id": 35,
            "type": "PipeWire:Interface:Metadata",
            "props": { "metadata.name": "default" },
            "metadata": [
                {
                    "subject": 0,
                    "key": "default.audio.sink",
                    "value": { "name": "alsa_output.usb-Elgato_Systems_Elgato_Wave_XLR_DS16M2A01160-00.iec958-stereo" }
                }
            ]
        })]));
        let hw_default_snap = parser.snapshot(2).without_wavecontroller();
        assert!(!hw_default_snap.default_is_wavecontroller(TargetKind::Sink));
        let sink_opts_hw = build_device_options(&hw_default_snap, TargetKind::Sink);
        assert_eq!(sink_opts_hw[0].1, "System Default Output");
        assert_eq!(sink_opts_hw[1].1, "★ Elgato Wave XLR Digital Stereo (IEC958)");
        let st_def_hw = resolve_target_in_snapshot(&hw_default_snap, TargetKind::Sink, DEFAULT_SINK_TOKEN);
        assert!(st_def_hw.available);
        assert_eq!(st_def_hw.node_ids, vec![37]);
        assert_eq!(st_def_hw.volume_pct, 50);
    }

    #[test]
    fn auto_1x2_vertical_slider_stitches_same_target_inherits_live_drop_and_respects_different_targets() {
        let dev = DeckDeviceInfo {
            device_key: "test-xl-slider".into(),
            display_name: "Test XL".into(),
            page_names: vec!["Page 1".into()],
            has_touchscreen: false,
            grid_rows: 4,
            grid_cols: 8,
        };
        let decks = vec![dev];

        // 1. Two vertically stacked Mute Toggle keys with DIFFERENT targets stay 1x1 standalone
        let mut diff_top = VolumeControlAction::new();
        let mut diff_bot = VolumeControlAction::new();
        let mut s_dt = HashMap::from([
            ("target_kind".into(), json!("sink")),
            ("target_id".into(), json!("alsa_output.headphones")),
        ]);
        let mut s_db = HashMap::from([
            ("target_kind".into(), json!("source")),
            ("target_id".into(), json!("alsa_input.wave_xlr")),
        ]);
        {
            let ctx_dt = ActionContext::with_decks("key_0", &mut s_dt, &[], "Default", 0, 1, 80, "test-xl-slider", &decks);
            let ctx_db = ActionContext::with_decks("key_8", &mut s_db, &[], "Default", 0, 1, 80, "test-xl-slider", &decks);
            diff_top.sync_from_settings(&ctx_dt);
            diff_bot.sync_from_settings(&ctx_db);
        }
        assert!(slider_registry().lookup("test-xl-slider", 0).0.is_none());
        assert!(slider_registry().lookup("test-xl-slider", 8).0.is_none());

        // 2. Explicit SetVolume / SwitchDevice keys never stitch even with matching targets
        let mut set_top = VolumeControlAction::new();
        let mut set_bot = VolumeControlAction::new();
        let mut s_st = HashMap::from([("key_mode".into(), json!("set_volume"))]);
        let mut s_sb = HashMap::from([("key_mode".into(), json!("set_volume"))]);
        {
            let ctx_st = ActionContext::with_decks("key_2", &mut s_st, &[], "Default", 0, 1, 80, "test-xl-slider", &decks);
            let ctx_sb = ActionContext::with_decks("key_10", &mut s_sb, &[], "Default", 0, 1, 80, "test-xl-slider", &decks);
            set_top.sync_from_settings(&ctx_st);
            set_bot.sync_from_settings(&ctx_sb);
        }
        assert!(slider_registry().lookup("test-xl-slider", 2).0.is_none());
        assert!(slider_registry().lookup("test-xl-slider", 10).0.is_none());

        // 3. Four vertically stacked default Volume Control keys in col 1 (keys 1, 9, 17, 25)
        //    auto-stitch WITHOUT selecting "Volume Slider (1x2)" into two 1x2 pairs!
        //    (Also verifies legacy "volume_slider" keys normalize cleanly.)
        let mut k1 = VolumeControlAction::new();
        let mut k9 = VolumeControlAction::new();
        let mut k17 = VolumeControlAction::new();
        let mut k25 = VolumeControlAction::new();
        let mut s1 = HashMap::from([
            ("slider_color".into(), json!("#ff6600")),
            ("live_meter".into(), json!(false)),
        ]);
        let mut s9 = HashMap::new();
        let mut s17 = HashMap::from([("key_mode".into(), json!("volume_slider"))]);
        let mut s25 = HashMap::from([("key_mode".into(), json!("volume_slider"))]);

        for (act, slot, settings) in [
            (&mut k1, "key_1", &mut s1),
            (&mut k9, "key_9", &mut s9),
            (&mut k17, "key_17", &mut s17),
            (&mut k25, "key_25", &mut s25),
        ] {
            let ctx = ActionContext::with_decks(slot, settings, &[], "Default", 0, 1, 80, "test-xl-slider", &decks);
            act.sync_from_settings(&ctx);
        }

        let st1 = slider_registry().lookup("test-xl-slider", 1).0.expect("key 1 paired");
        let st9 = slider_registry().lookup("test-xl-slider", 9).0.expect("key 9 paired");
        let st17 = slider_registry().lookup("test-xl-slider", 17).0.expect("key 17 paired");
        let st25 = slider_registry().lookup("test-xl-slider", 25).0.expect("key 25 paired");

        assert!(st1.is_top && st1.master_key == 1 && st1.member_key == 9);
        assert!(!st9.is_top && st9.master_key == 1 && st9.master_config.slider_color == "#ff6600");
        assert!(st17.is_top && st17.master_key == 17 && st17.member_key == 25);
        assert!(!st25.is_top && st25.master_key == 17);

        // Inspector on bottom member hides Key Mode & color, shows Select Master Key + Target rows
        k9.stitched = Some(st9);
        let cctx_bot = ConfigContext {
            slot: "key_9",
            surface: SlotSurface::Key,
            settings: &s9,
            available_profiles: &[],
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 1,
            current_brightness: 80,
            device_key: "test-xl-slider",
            available_decks: &decks,
        };
        let rows_bot = k9.config_rows(&cctx_bot);
        assert!(rows_bot[ROW_MEMBER_BANNER].visible);
        assert_eq!(rows_bot[ROW_MEMBER_BANNER].row_type, "CalloutRow");
        assert_eq!(rows_bot[ROW_MEMBER_BANNER].button_label, "Select Master Key");
        assert!(!rows_bot[ROW_KEY_MODE].visible);
        assert!(rows_bot[ROW_TARGET_KIND].visible);
        assert!(!rows_bot[ROW_SLIDER_COLOR].visible);

        // Pressing Bottom key while Live VU is OFF immediately puts BOTH Top & Bottom in 16ms fast tick!
        k1.stitched = Some(st1.clone());
        let mut s9_press = s9.clone();
        let mut ctx_press = ActionContext::with_decks(
            "key_9",
            &mut s9_press,
            &[],
            "Default",
            0,
            1,
            80,
            "test-xl-slider",
            &decks,
        );
        k9.adjust_volume_by(-5, &mut ctx_press);
        assert_eq!(k9.tick_interval(), Some(Duration::from_millis(16)));
        assert_eq!(k1.tick_interval(), Some(Duration::from_millis(16)));
        assert!(k9.pending_settle_flush_at.is_some());

        // Inspector on master hides Key Mode while stitched & shows Slider Color ONLY when Live VU is OFF
        k1.stitched = Some(st1);
        let cctx_top_off = ConfigContext {
            slot: "key_1",
            surface: SlotSurface::Key,
            settings: &s1,
            available_profiles: &[],
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 1,
            current_brightness: 80,
            device_key: "test-xl-slider",
            available_decks: &decks,
        };
        let top_rows_off = k1.config_rows(&cctx_top_off);
        assert!(!top_rows_off[ROW_KEY_MODE].visible);
        assert!(top_rows_off[ROW_SLIDER_COLOR].visible);

        // Changing Target Type on Top Master atomically keeps pair stitched & emits MirrorSlotSettings!
        {
            let mut ctx_top_edit = ActionContext::with_decks(
                "key_1",
                &mut s1,
                &[],
                "Default",
                0,
                1,
                80,
                "test-xl-slider",
                &decks,
            );
            k1.on_config_changed(
                &mut ctx_top_edit,
                ROW_TARGET_KIND,
                ConfigChange {
                    selected: Some(1), // Input (Source)
                    ..Default::default()
                },
            );
            assert!(k1.stitched.is_some(), "Master edit must keep pair stitched");
            assert!(ctx_top_edit.commands.iter().any(|c| matches!(
                c,
                HostCommand::MirrorSlotSettings { target_slot, .. } if target_slot == "key_9"
            )));
        }

        // Changing Target Type on Bottom Member to a DIFFERENT target intentionally unpairs!
        {
            let mut ctx_bot_unpair = ActionContext::with_decks(
                "key_9",
                &mut s9,
                &[],
                "Default",
                0,
                1,
                80,
                "test-xl-slider",
                &decks,
            );
            k9.on_config_changed(
                &mut ctx_bot_unpair,
                ROW_TARGET_KIND,
                ConfigChange {
                    selected: Some(2), // Application Stream != Source
                    ..Default::default()
                },
            );
            assert!(k9.stitched.is_none(), "Different target on Bottom must unpair");
            assert!(slider_registry().lookup("test-xl-slider", 1).0.is_none());
        }

        // 4. Live-drop inheritance: dropping a fresh empty key below an existing (>500ms) unpaired key
        //    automatically inherits its PipeWire target & slider settings and stitches immediately!
        let mut existing = VolumeControlAction::new();
        existing.created_at = Instant::now() - Duration::from_millis(800);
        let mut s_ex = HashMap::from([
            ("target_kind".into(), json!("source")),
            ("target_id".into(), json!("alsa_input.wave_xlr")),
            ("slider_color".into(), json!("#a855f7")),
            ("live_meter".into(), json!(false)),
        ]);
        {
            let mut ctx_ex = ActionContext::with_decks(
                "key_3",
                &mut s_ex,
                &[],
                "Default",
                0,
                1,
                80,
                "test-xl-slider",
                &decks,
            );
            existing.on_load(&mut ctx_ex);
        }

        let mut fresh = VolumeControlAction::new();
        let mut s_fresh = HashMap::new();
        {
            let mut ctx_fr = ActionContext::with_decks(
                "key_11",
                &mut s_fresh,
                &[],
                "Default",
                0,
                1,
                80,
                "test-xl-slider",
                &decks,
            );
            fresh.on_load(&mut ctx_fr);
        }
        assert_eq!(s_fresh.get("target_kind"), Some(&json!("source")));
        assert_eq!(s_fresh.get("target_id"), Some(&json!("alsa_input.wave_xlr")));
        assert_eq!(s_fresh.get("slider_color"), Some(&json!("#a855f7")));
        let st_top = slider_registry().lookup("test-xl-slider", 3).0.expect("key 3 auto-stitched");
        let st_bot = slider_registry().lookup("test-xl-slider", 11).0.expect("key 11 auto-stitched");
        assert!(st_top.is_top && !st_bot.is_top && st_bot.master_key == 3);
    }

    #[test]
    fn vu_ballistics_and_all_cairo_surfaces_render_cleanly_with_transparency() {
        let mut vu = DialVuAnim::default();
        let t0 = Instant::now();
        vu.step(StereoPeak { left: 0.8, right: 0.6 }, true, false, t0);
        assert!(vu.peak_l > 0.3 && vu.peak_hold >= vu.peak_l);
        vu.step(StereoPeak::default(), true, true, t0 + Duration::from_millis(50));
        assert!(vu.peak_l < 0.8);

        // Render DX dial & Slider dial
        let dial_surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 100).unwrap();
        let dcr = cairo::Context::new(&dial_surf).unwrap();
        for style in [DialStyle::Dx, DialStyle::Slider] {
            render_dial(
                &dcr,
                200.0,
                100.0,
                &DialVisualParams {
                    style,
                    target_kind: TargetKind::Sink,
                    title: "Elgato Wave XLR",
                    subtitle: "Output",
                    node_name: "alsa_output.wave_xlr",
                    custom_icon_path: "",
                    desktop_icon_name: None,
                    volume_pct: 75,
                    max_pct: 150,
                    muted: false,
                    use_db: false,
                    live_meter: true,
                    peak_l: 0.72,
                    peak_r: 0.68,
                    peak_hold: 0.85,
                    is_adjusting: false,
                    slider_color_hex: "#00a8ff",
                    is_default: true,
                    dual_enabled: true,
                    active_slot: 1,
                    flash_text: None,
                },
            );
        }

        // Verify 1x2 Vertical Slider has strictly transparent corners AND hollow thumb interior!
        let mut slider_surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 112, 112).unwrap();
        {
            let kcr = cairo::Context::new(&slider_surf).unwrap();
            render_key_vertical_slider(
                &kcr,
                112.0,
                112.0,
                &VerticalSliderVisualParams {
                    is_top: true,
                    title: "Speakers",
                    volume_pct: 75,
                    max_pct: 100,
                    muted: false,
                    use_db: false,
                    live_meter: false,
                    peak: 0.0,
                    peak_hold: 0.0,
                    slider_color_hex: "#ffffff",
                    show_label: false,
                },
            );
        }
        {
            let stride = slider_surf.stride() as usize;
            let data = slider_surf.data().unwrap();
            let alpha_at = |x: usize, y: usize| data[y * stride + x * 4 + 3];
            assert_eq!(alpha_at(0, 0), 0, "1x2 slider top-left corner must be transparent");
            assert_eq!(alpha_at(111, 0), 0, "1x2 slider top-right corner must be transparent");
            assert_eq!(alpha_at(0, 111), 0, "1x2 slider bottom-left corner must be transparent");
            assert_eq!(alpha_at(111, 111), 0, "1x2 slider bottom-right corner must be transparent");

            // Compute exact thumb center for vol=75%, show_label=false, w=h=112 -> must be alpha==0!
            let vh = 2.0 * 112.0 + 112.0 * 0.13;
            let thumb_outer = 112.0 * 0.132 + (112.0 * 0.042f64).max(2.1) * 0.5;
            let pad = 112.0 * 0.06 + thumb_outer;
            let thumb_y = ((vh - pad) - (vh - 2.0 * pad) * 0.75).round() as usize;
            assert_eq!(
                alpha_at(56, thumb_y),
                0,
                "1x2 slider hollow thumb interior at (56, {thumb_y}) must be strictly transparent"
            );
        }

        // Verify hardware wallpaper preservation: pre-painted green wallpaper must shine cleanly
        // right through the hollow thumb interior (proving push_group isolates Operator::Clear!)
        let mut hw_surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 112, 112).unwrap();
        {
            let hcr = cairo::Context::new(&hw_surf).unwrap();
            hcr.set_source_rgb(0.0, 1.0, 0.0);
            let _ = hcr.paint();
            render_key_vertical_slider(
                &hcr,
                112.0,
                112.0,
                &VerticalSliderVisualParams {
                    is_top: true,
                    title: "Speakers",
                    volume_pct: 75,
                    max_pct: 100,
                    muted: false,
                    use_db: false,
                    live_meter: false,
                    peak: 0.0,
                    peak_hold: 0.0,
                    slider_color_hex: "#ffffff",
                    show_label: false,
                },
            );
        }
        {
            let stride = hw_surf.stride() as usize;
            let data = hw_surf.data().unwrap();
            let vh = 2.0 * 112.0 + 112.0 * 0.13;
            let thumb_outer = 112.0 * 0.132 + (112.0 * 0.042f64).max(2.1) * 0.5;
            let pad = 112.0 * 0.06 + thumb_outer;
            let thumb_y = ((vh - pad) - (vh - 2.0 * pad) * 0.75).round() as usize;
            let off = thumb_y * stride + 56 * 4;
            // ARgb32 on little-endian = BGRA -> green pixel is [0, 255, 0, 255]
            assert_eq!(data[off + 1], 255, "pre-painted wallpaper must remain intact inside hollow thumb");
            assert_eq!(data[off + 3], 255);
        }

        // Verify 1x1 standalone Mute Toggle key has strictly transparent corners when unmuted!
        let mut solo_surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 112, 112).unwrap();
        {
            let scr = cairo::Context::new(&solo_surf).unwrap();
            render_key_standalone(
                &scr,
                112.0,
                112.0,
                &StandaloneKeyVisualParams {
                    key_mode: KeyMode::MuteToggle,
                    target_kind: TargetKind::Sink,
                    title: "Speakers",
                    node_name: "alsa_output.speakers",
                    custom_icon_path: "",
                    desktop_icon_name: None,
                    volume_pct: 45,
                    preset_pct: 50,
                    max_pct: 100,
                    muted: false,
                    use_db: false,
                    live_meter: true,
                    peak: 0.4,
                    slider_color_hex: "#00a8ff",
                    dual_enabled: false,
                    active_slot: 1,
                },
            );
        }
        {
            let stride = solo_surf.stride() as usize;
            let data = solo_surf.data().unwrap();
            let alpha_at = |x: usize, y: usize| data[y * stride + x * 4 + 3];
            assert_eq!(alpha_at(0, 0), 0, "1x1 standalone top-left corner must be transparent");
            assert_eq!(alpha_at(111, 0), 0, "1x1 standalone top-right corner must be transparent");
            assert_eq!(alpha_at(0, 111), 0, "1x1 standalone bottom-left corner must be transparent");
            assert_eq!(alpha_at(111, 111), 0, "1x1 standalone bottom-right corner must be transparent");
        }

        // Optional visual preview sheet export when BALLISTA_VOL_PREVIEW_OUT is set
        if let Ok(out_path) = std::env::var("BALLISTA_VOL_PREVIEW_OUT") {
            let sw = 880i32;
            let sh = 660i32;
            let sheet = cairo::ImageSurface::create(cairo::Format::ARgb32, sw, sh).unwrap();
            let cr = cairo::Context::new(&sheet).unwrap();
            cr.set_source_rgb(14.0 / 255.0, 15.0 / 255.0, 20.0 / 255.0);
            let _ = cr.paint();

            let draw_grid_bg = |cr: &cairo::Context, x: f64, y: f64, size: f64| {
                let _ = cr.save();
                cr.rectangle(x, y, size, size);
                cr.clip();
                cr.set_source_rgb(16.0 / 255.0, 17.0 / 255.0, 24.0 / 255.0);
                cr.rectangle(x, y, size, size);
                let _ = cr.fill();
                cr.set_source_rgba(72.0 / 255.0, 78.0 / 255.0, 96.0 / 255.0, 0.55);
                cr.set_line_width(1.5);
                for step in 1..6 {
                    let o = step as f64 * (size / 6.0);
                    cr.move_to(x + o, y);
                    cr.line_to(x + o, y + size);
                    cr.move_to(x, y + o);
                    cr.line_to(x + size, y + o);
                }
                let _ = cr.stroke();
                let _ = cr.restore();
            };

            // Row 1 & 2: Dials
            let dx_cases = [
                ("Elgato Wave XLR", "Output", TargetKind::Sink, 82, 100, false, false, true, 0.78, 0.72, 0.88, false, "#00a8ff", true, false, 1),
                ("Studio Headphones", "Output", TargetKind::Sink, 65, 100, false, true, true, 0.4, 0.4, 0.5, true, "#00a8ff", false, true, 1),
                ("Wave Mic", "Input", TargetKind::Source, 75, 100, true, false, true, 0.0, 0.0, 0.0, false, "#00a8ff", true, false, 1),
                ("Speakers Boost", "Output", TargetKind::Sink, 130, 150, false, false, false, 0.0, 0.0, 0.0, false, "#a855f7", false, true, 2),
            ];
            for (i, c) in dx_cases.iter().enumerate() {
                let _ = cr.save();
                cr.translate(20.0 + i as f64 * 212.0, 20.0);
                cr.rectangle(0.0, 0.0, 200.0, 100.0);
                cr.clip();
                render_dial(&cr, 200.0, 100.0, &DialVisualParams {
                    style: DialStyle::Dx, target_kind: c.2, title: c.0, subtitle: c.1,
                    node_name: c.0, custom_icon_path: "", desktop_icon_name: None,
                    volume_pct: c.3, max_pct: c.4, muted: c.5, use_db: c.6, live_meter: c.7,
                    peak_l: c.8, peak_r: c.9, peak_hold: c.10, is_adjusting: c.11,
                    slider_color_hex: c.12, is_default: c.13, dual_enabled: c.14,
                    active_slot: c.15, flash_text: None,
                });
                let _ = cr.restore();
            }

            for (i, c) in dx_cases.iter().enumerate() {
                let _ = cr.save();
                cr.translate(20.0 + i as f64 * 212.0, 140.0);
                cr.rectangle(0.0, 0.0, 200.0, 100.0);
                cr.clip();
                render_dial(&cr, 200.0, 100.0, &DialVisualParams {
                    style: DialStyle::Slider, target_kind: c.2, title: c.0, subtitle: c.1,
                    node_name: c.0, custom_icon_path: "", desktop_icon_name: None,
                    volume_pct: c.3, max_pct: c.4, muted: c.5, use_db: c.6, live_meter: c.7,
                    peak_l: c.8, peak_r: c.9, peak_hold: c.10, is_adjusting: c.11,
                    slider_color_hex: c.12, is_default: c.13, dual_enabled: c.14,
                    active_slot: c.15, flash_text: None,
                });
                let _ = cr.restore();
            }

            // Row 3 & 4: Six 1x2 Vertical Volume Sliders over simulated custom grid wallpaper
            let v_cases = [
                (100, 100, false, false, 0.0f32, 0.0f32, "#ffffff", true, "Test"),
                (0, 100, false, false, 0.0, 0.0, "#ffffff", true, "Zero"),
                (50, 100, false, false, 0.0, 0.0, "#ffffff", false, "Mid Seam"),
                (125, 150, false, false, 0.0, 0.0, "#00d4ff", true, "Boost"),
                (85, 100, false, true, 0.76, 0.84, "#ffffff", false, "Live VU"),
                (75, 100, true, false, 0.0, 0.0, "#ffffff", true, "Muted"),
            ];
            let gap = 14.0;
            for (i, c) in v_cases.iter().enumerate() {
                let x = 20.0 + i as f64 * 138.0;
                for (is_top, y) in [(true, 265.0), (false, 265.0 + 112.0 + gap)] {
                    draw_grid_bg(&cr, x, y, 112.0);
                    let _ = cr.save();
                    cr.translate(x, y);
                    cr.rectangle(0.0, 0.0, 112.0, 112.0);
                    cr.clip();
                    render_key_vertical_slider(&cr, 112.0, 112.0, &VerticalSliderVisualParams {
                        is_top, title: c.8, volume_pct: c.0, max_pct: c.1,
                        muted: c.2, use_db: false, live_meter: c.3, peak: c.4, peak_hold: c.5,
                        slider_color_hex: c.6, show_label: c.7,
                    });
                    let _ = cr.restore();
                }
            }

            // Row 5: Standalone 1x1 Keys over simulated custom grid wallpaper
            let sk_cases = [
                (KeyMode::MuteToggle, TargetKind::Sink, "Speakers", 45, 50, 100, false, true, 0.45, "#00a8ff", false, 1),
                (KeyMode::MuteToggle, TargetKind::Source, "Wave Mic", 70, 50, 100, true, false, 0.0, "#00a8ff", false, 1),
                (KeyMode::SetVolume, TargetKind::Sink, "Desk Mix", 80, 50, 100, false, false, 0.0, "#a855f7", false, 1),
                (KeyMode::SwitchDevice, TargetKind::Sink, "Headphones", 60, 50, 100, false, false, 0.0, "#00d4ff", true, 2),
            ];
            for (i, c) in sk_cases.iter().enumerate() {
                let x = 20.0 + i as f64 * 138.0;
                draw_grid_bg(&cr, x, 525.0, 112.0);
                let _ = cr.save();
                cr.translate(x, 525.0);
                cr.rectangle(0.0, 0.0, 112.0, 112.0);
                cr.clip();
                render_key_standalone(&cr, 112.0, 112.0, &StandaloneKeyVisualParams {
                    key_mode: c.0, target_kind: c.1, title: c.2, node_name: c.2,
                    custom_icon_path: "", desktop_icon_name: None, volume_pct: c.3,
                    preset_pct: c.4, max_pct: c.5, muted: c.6, use_db: false, live_meter: c.7,
                    peak: c.8, slider_color_hex: c.9, dual_enabled: c.10, active_slot: c.11,
                });
                let _ = cr.restore();
            }

            drop(cr);
            let mut sheet = sheet;
            let stride = sheet.stride() as usize;
            let data = sheet.data().unwrap();
            let mut rgba = vec![0u8; (sw as usize) * (sh as usize) * 4];
            for y in 0..(sh as usize) {
                for x in 0..(sw as usize) {
                    let si = y * stride + x * 4;
                    let di = (y * (sw as usize) + x) * 4;
                    rgba[di] = data[si + 2];
                    rgba[di + 1] = data[si + 1];
                    rgba[di + 2] = data[si];
                    rgba[di + 3] = 255;
                }
            }
            let img = image::RgbaImage::from_raw(sw as u32, sh as u32, rgba).unwrap();
            img.save(&out_path).unwrap();
        }
    }

    #[test]
    fn dx_dial_custom_color_is_consistent_when_live_vu_off_and_peek_expires_cleanly_when_on() {
        // 1. DX Radial with Live VU OFF must ALWAYS paint the custom Slider Color — even if
        //    `is_adjusting` is true (never flashing white or hiding custom colors).
        let sample_arc_rgb = |live_meter: bool, is_adjusting: bool, hex: &str| -> (u8, u8, u8) {
            let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 100).unwrap();
            {
                let cr = cairo::Context::new(&surf).unwrap();
                render_dial(
                    &cr,
                    200.0,
                    100.0,
                    &DialVisualParams {
                        style: DialStyle::Dx,
                        target_kind: TargetKind::Sink,
                        title: "Speakers",
                        subtitle: "Output",
                        node_name: "alsa_output.speakers",
                        custom_icon_path: "",
                        desktop_icon_name: None,
                        volume_pct: 80,
                        max_pct: 100,
                        muted: false,
                        use_db: false,
                        live_meter,
                        peak_l: 0.0,
                        peak_r: 0.0,
                        peak_hold: 0.0,
                        is_adjusting,
                        slider_color_hex: hex,
                        is_default: false,
                        dual_enabled: false,
                        active_slot: 1,
                        flash_text: None,
                    },
                );
            }
            let stride = surf.stride() as usize;
            let data = surf.data().unwrap();
            // Sample midpoint along the 210°..306° (80%) arc at 250° (cx=70, cy=104, r_arc=47.5)
            let rad = 250.0f64.to_radians();
            let x = (70.0 + 47.5 * rad.cos()).round() as usize;
            let y = (104.0 + 47.5 * rad.sin()).round() as usize;
            let off = y * stride + x * 4;
            // ARgb32 little-endian = BGRA
            (data[off + 2], data[off + 1], data[off])
        };

        // Live VU OFF + adjusting -> must still render custom #dc8add (220, 138, 221), NOT white!
        let (r, g, b) = sample_arc_rgb(false, true, "#dc8add");
        assert!(
            (r as i16 - 220).abs() <= 2 && (g as i16 - 138).abs() <= 2 && (b as i16 - 221).abs() <= 2,
            "DX Radial with live_meter=false must keep custom color #dc8add during adjust, got ({r}, {g}, {b})"
        );

        // Live VU ON + adjusting -> must render crisp white volume-peek arc (255, 255, 255)
        let (wr, wg, wb) = sample_arc_rgb(true, true, "#dc8add");
        assert!(
            wr >= 250 && wg >= 250 && wb >= 250,
            "DX Radial with live_meter=true & is_adjusting=true must render white peek, got ({wr}, {wg}, {wb})"
        );

        // 2. Live VU OFF dial rotation must not arm `last_adjust_at` at all
        let mut dial = VolumeControlAction::new();
        let mut settings = HashMap::from([
            ("target_kind".into(), json!("sink")),
            ("target_id".into(), json!("alsa_output.test_sink")),
            ("live_meter".into(), json!(false)),
            ("slider_color".into(), json!("#dc8add")),
        ]);
        {
            let ctx = ActionContext::with_decks("dial_3", &mut settings, &[], "Default", 0, 1, 80, "dev-plus", &[]);
            dial.sync_from_settings(&ctx);
        }
        {
            let mut ctx = ActionContext::with_decks("dial_3", &mut settings, &[], "Default", 0, 1, 80, "dev-plus", &[]);
            dial.adjust_volume_by(-5, &mut ctx);
        }
        assert!(
            dial.vu.last_adjust_at.is_none(),
            "adjust_volume_by must not arm white peek when live_meter is OFF"
        );

        // 3. Live VU ON on a silent target: once 2.0s elapse, `on_tick()` must clear
        //    `last_adjust_at` and emit `HostCommand::DirtyVisual` exactly once.
        settings.insert("live_meter".into(), json!(true));
        {
            let ctx = ActionContext::with_decks("dial_3", &mut settings, &[], "Default", 0, 1, 80, "dev-plus", &[]);
            dial.sync_from_settings(&ctx);
        }
        dial.pending_settle_flush_at = None;
        dial.vu.last_adjust_at = Some(Instant::now() - Duration::from_millis(2100));
        assert_eq!(
            dial.tick_interval(),
            Some(Duration::from_millis(16)),
            "fast tick must stay armed until on_tick() flushes the expired 2.0s peek"
        );
        {
            let mut ctx = ActionContext::with_decks("dial_3", &mut settings, &[], "Default", 0, 1, 80, "dev-plus", &[]);
            dial.on_tick(&mut ctx);
            assert!(dial.vu.last_adjust_at.is_none(), "expired peek must clear last_adjust_at");
            assert!(
                ctx.commands.iter().any(|c| matches!(c, HostCommand::DirtyVisual)),
                "expiring 2.0s peek on silent Live VU target must emit DirtyVisual"
            );
        }
        // Subsequent idle tick must not re-emit DirtyVisual
        {
            let mut ctx = ActionContext::with_decks("dial_3", &mut settings, &[], "Default", 0, 1, 80, "dev-plus", &[]);
            dial.on_tick(&mut ctx);
            assert!(
                !ctx.commands.iter().any(|c| matches!(c, HostCommand::DirtyVisual)),
                "post-expiration idle tick must not emit redundant DirtyVisual"
            );
        }
    }

    #[test]
    fn pw_parser_honors_soft_mute_and_preserves_fields_on_partial_props_updates() {
        let mut parser = PwGraphParser::default();
        // Initial node with volume=80% (0.512 cubic), mute=false, softMute=true (common on Easy Effects / software sinks)
        assert!(parser.apply_batch(&[json!({
            "id": 77,
            "type": "PipeWire:Interface:Node",
            "info": {
                "props": {
                    "media.class": "Audio/Source/Virtual",
                    "node.name": "easyeffects_source",
                    "node.description": "Easy Effects Source"
                },
                "params": {
                    "Props": [{ "mute": false, "softMute": true, "channelVolumes": [0.512, 0.512] }]
                }
            }
        })]));
        let s1 = parser.snapshot(1);
        assert_eq!(s1.sources.len(), 1);
        assert_eq!(s1.sources[0].volume_pct, 80);
        assert!(
            s1.sources[0].muted,
            "mute=false paired with softMute=true must resolve as muted"
        );

        // Partial Props update containing only `softMute: false` must unmute WITHOUT clobbering volume back to 100%
        assert!(parser.apply_batch(&[json!({
            "id": 77,
            "info": {
                "params": {
                    "Props": [{ "softMute": false }]
                }
            }
        })]));
        let s2 = parser.snapshot(2);
        assert_eq!(s2.sources[0].volume_pct, 80);
        assert!(!s2.sources[0].muted);

        // Partial Props update containing only `channelVolumes` while muted must preserve `muted = true`
        assert!(parser.apply_batch(&[json!({
            "id": 77,
            "info": {
                "params": {
                    "Props": [{ "mute": true }]
                }
            }
        })]));
        assert!(parser.apply_batch(&[json!({
            "id": 77,
            "info": {
                "params": {
                    "Props": [{ "channelVolumes": [0.125, 0.125] }]
                }
            }
        })]));
        let s3 = parser.snapshot(3);
        assert_eq!(s3.sources[0].volume_pct, 50);
        assert!(
            s3.sources[0].muted,
            "volume-only partial Props update must preserve muted=true"
        );
    }

    #[test]
    fn cmd_queue_coalesces_rapid_mute_toggles_per_target_latest_wins() {
        use backend::{CmdQueueState, PendingCmd};

        let mut q = CmdQueueState::default();
        assert!(q.is_empty());

        // Simulate 3 rapid taps on Sink A (true -> false -> true) + 1 tap on Source B (false)
        for m in [true, false, true] {
            q.push_mute(
                TargetKind::Sink,
                "sink_a".into(),
                PendingCmd::SetMute {
                    kind: TargetKind::Sink,
                    target_id: "sink_a".into(),
                    node_ids: vec![42],
                    mute: Some(m),
                    allow_default_fallback: false,
                },
            );
        }
        q.push_mute(
            TargetKind::Source,
            "source_b".into(),
            PendingCmd::SetMute {
                kind: TargetKind::Source,
                target_id: "source_b".into(),
                node_ids: vec![84],
                mute: Some(false),
                allow_default_fallback: false,
            },
        );
        assert!(!q.is_empty());

        let drained = q.drain_batch();
        assert!(q.is_empty());
        assert_eq!(drained.len(), 2, "rapid taps on same target must coalesce to 1 latest command");
        assert!(drained.iter().any(|c| matches!(
            c,
            PendingCmd::SetMute {
                kind: TargetKind::Sink,
                target_id,
                mute: Some(true),
                ..
            } if target_id == "sink_a"
        )));
        assert!(drained.iter().any(|c| matches!(
            c,
            PendingCmd::SetMute {
                kind: TargetKind::Source,
                target_id,
                mute: Some(false),
                ..
            } if target_id == "source_b"
        )));
    }

    #[test]
    fn standalone_switch_device_and_set_volume_keys_honor_custom_slider_color_when_live_meter_default_on() {
        // 1. Default-initialized key (live_meter omitted -> defaults to true) switched directly to
        //    SwitchDevice or SetVolume must report effective_live_meter() == false.
        let mut key = VolumeControlAction::new();
        let mut settings = HashMap::from([
            ("target_kind".into(), json!("sink")),
            ("target_id".into(), json!("alsa_output.wave_xlr")),
            ("slider_color".into(), json!("#e66100")),
        ]);
        {
            let ctx = ActionContext::with_decks("key_7", &mut settings, &[], "Default", 0, 1, 80, "dev-plus", &[]);
            key.sync_from_settings(&ctx);
        }
        assert!(key.live_meter, "fresh key defaults live_meter=true");
        assert!(key.effective_live_meter(), "MuteToggle key supports Live VU");

        for mode_str in ["switch_device", "set_volume"] {
            settings.insert("key_mode".into(), json!(mode_str));
            let ctx = ActionContext::with_decks("key_7", &mut settings, &[], "Default", 0, 1, 80, "dev-plus", &[]);
            key.sync_from_settings(&ctx);
            assert!(
                !key.effective_live_meter(),
                "standalone key in mode '{mode_str}' must not use Live VU even when live_meter=true"
            );
        }

        // 2. render_key_standalone must paint custom Slider Color (#e66100 -> 230, 97, 0) for
        //    SwitchDevice & SetVolume even if live_meter=true is passed, while MuteToggle keeps VU green.
        let sample_key_arc_rgb = |mode: KeyMode, live_meter: bool, hex: &str| -> (u8, u8, u8) {
            let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 112, 112).unwrap();
            {
                let cr = cairo::Context::new(&surf).unwrap();
                render_key_standalone(
                    &cr,
                    112.0,
                    112.0,
                    &StandaloneKeyVisualParams {
                        key_mode: mode,
                        target_kind: TargetKind::Sink,
                        title: "Elgato Wave XLR",
                        node_name: "alsa_output.wave_xlr",
                        custom_icon_path: "",
                        desktop_icon_name: None,
                        volume_pct: 100,
                        preset_pct: 50,
                        max_pct: 100,
                        muted: false,
                        use_db: false,
                        live_meter,
                        peak: 0.0,
                        slider_color_hex: hex,
                        dual_enabled: false,
                        active_slot: 1,
                    },
                );
            }
            let stride = surf.stride() as usize;
            let data = surf.data().unwrap();
            // Sample midpoint along the 145°..270° section of the arc at 200° (cx=56, cy=59.36, r=28)
            let rad = 200.0f64.to_radians();
            let x = (56.0 + 28.0 * rad.cos()).round() as usize;
            let y = (59.36 + 28.0 * rad.sin()).round() as usize;
            let off = y * stride + x * 4;
            (data[off + 2], data[off + 1], data[off])
        };

        for mode in [KeyMode::SwitchDevice, KeyMode::SetVolume] {
            let (r, g, b) = sample_key_arc_rgb(mode, true, "#e66100");
            assert!(
                (r as i16 - 230).abs() <= 2 && (g as i16 - 97).abs() <= 2 && (b as i16).abs() <= 2,
                "{mode:?} must render custom Slider Color #e66100 even with live_meter=true, got ({r}, {g}, {b})"
            );
        }

        let (mr, mg, mb) = sample_key_arc_rgb(KeyMode::MuteToggle, true, "#e66100");
        assert!(
            (mr as i16 - 61).abs() <= 2 && (mg as i16 - 179).abs() <= 2 && (mb as i16 - 86).abs() <= 2,
            "MuteToggle with live_meter=true must preserve VU green accent, got ({mr}, {mg}, {mb})"
        );
    }

    #[test]
    fn pw_graph_parser_uses_configured_default_sink_fallback_and_prefers_live_default() {
        let mut parser = PwGraphParser::default();
        let batch = vec![
            json!({
                "id": 10,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Sink",
                        "node.name": "alsa_output.pci-monitor",
                        "node.description": "Main Monitor"
                    }
                }
            }),
            json!({
                "id": 11,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Sink",
                        "node.name": "alsa_output.usb-thinksmart",
                        "node.description": "ThinkSmart Bar XL Pro"
                    }
                }
            }),
            json!({
                "id": 30,
                "type": "PipeWire:Interface:Metadata",
                "props": { "metadata.name": "default" },
                "metadata": [
                    {
                        "key": "default.configured.audio.sink",
                        "value": { "name": "alsa_output.usb-thinksmart" }
                    }
                ]
            }),
        ];
        assert!(parser.apply_batch(&batch));
        let snap = parser.snapshot(1);
        assert_eq!(
            snap.default_sink.as_deref(),
            Some("alsa_output.usb-thinksmart")
        );
        assert!(snap
            .sinks
            .iter()
            .any(|s| s.node_name == "alsa_output.usb-thinksmart" && s.is_default));

        // When live `default.audio.sink` is emitted, it takes precedence over configured default
        let live_update = vec![json!({
            "id": 30,
            "metadata": [
                {
                    "key": "default.audio.sink",
                    "value": { "name": "alsa_output.pci-monitor" }
                }
            ]
        })];
        assert!(parser.apply_batch(&live_update));
        let snap2 = parser.snapshot(2);
        assert_eq!(snap2.default_sink.as_deref(), Some("alsa_output.pci-monitor"));
        assert!(snap2
            .sinks
            .iter()
            .any(|s| s.node_name == "alsa_output.pci-monitor" && s.is_default));
    }

    #[test]
    fn pactl_stream_migration_moves_hardware_streams_and_protects_wavecontroller_and_plumbing() {
        let short_sinks = "\
56\talsa_output.pci-0000_01_00.1.hdmi-stereo\tPipeWire\ts32le 2ch 48000Hz\tRUNNING
53\talsa_output.pci-0000_00_1f.3.analog-stereo\tPipeWire\ts32le 2ch 48000Hz\tSUSPENDED
109\talsa_output.usb-XMOS_ThinkSmart_Bar_XL_0093-00.pro-output-0\tPipeWire\tfloat32le 2ch 48000Hz\tIDLE
200\tWaveController_personal_mix_Sink\tPipeWire\tfloat32le 2ch 48000Hz\tRUNNING
";
        let (target_idx, excluded) = backend::parse_pactl_short_devices(
            short_sinks,
            "alsa_output.pci-0000_00_1f.3.analog-stereo",
        );
        assert_eq!(target_idx, Some(53));
        assert!(excluded.contains(&200));
        assert!(!excluded.contains(&56));
        assert!(!excluded.contains(&53));

        let sink_inputs = "\
Sink Input #101
\tSink: 56
\tProperties:
\t\tapplication.name = \"Videos\"
\t\tnode.name = \"Videos\"
\t\tmedia.name = \"Playback\"
Sink Input #102
\tSink: 53
\tProperties:
\t\tapplication.name = \"AlreadyOnTarget\"
\t\tnode.name = \"AlreadyOnTarget\"
Sink Input #103
\tSink: 200
\tProperties:
\t\tapplication.name = \"Spotify\"
\t\tnode.name = \"spotify\"
Sink Input #104
\tSink: 56
\tProperties:
\t\tapplication.name = \"wave_sink_monitor\"
\t\tnode.name = \"output.wave_sink_monitor\"
Sink Input #105
\tSink: 56
\tProperties:
\t\tapplication.name = \"ballista_vu_56\"
\t\tnode.name = \"ballista_vu_56\"
Sink Input #106
\tSink: 109
\tProperties:
\t\tapplication.name = \"Firefox\"
\t\tnode.name = \"Firefox\"
";
        let movable = backend::parse_pactl_movable_stream_ids(sink_inputs, &excluded, false);
        // Hardware playback streams (#101 Videos, #102 transiently reporting target sink
        // on WirePlumber 0.4.x, and #106 Firefox) receive idempotent move-sink-input;
        // #103 (routed into WaveController sink), #104 (wave_sink_monitor), and
        // #105 (ballista_vu) are strictly untouched.
        assert_eq!(movable, vec![101, 102, 106]);
    }
}
