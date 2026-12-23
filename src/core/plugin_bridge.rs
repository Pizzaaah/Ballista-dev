use std::process::{Command, Stdio, Child, ChildStdin};
use std::io::{BufReader, BufRead, Write};
use std::sync::{Arc, Mutex};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use serde::{Serialize, Deserialize};

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq)]
pub struct BridgeConfigRow {
    pub index: usize,
    #[serde(rename = "type")]
    pub row_type: String, // "ComboRow", "SwitchRow", "EntryRow", "PasswordRow", "SpinRow", "ScaleRow", "ColorRow", "ButtonRow", "ActionRow"
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_true")]
    pub sensitive: bool,
    #[serde(default = "default_true")]
    pub editable: bool,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub selected: usize,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub value: f64,
    #[serde(default)]
    pub min: f64,
    #[serde(default)]
    pub max: f64,
    #[serde(default)]
    pub step: f64,
    #[serde(default)]
    pub digits: u32,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub button_icon: String,
    #[serde(default)]
    pub button_label: String,
    #[serde(default)]
    pub suggested: bool,
    /// Used by `ExpanderRow` to indicate expanded/collapsed state.
    #[serde(default)]
    pub expanded: bool,
    /// Optional nesting depth (0 = top-level, 1+ = nested inside an `ExpanderRow`).
    #[serde(default)]
    pub depth: u32,
    /// Place this control inline to the right of the previous row (capped at 1 inline companion per row).
    #[serde(default)]
    pub inline: bool,
}

/// Formats an inspector left-column caption label without leaving a stray `":"` for empty titles.
pub fn format_inspector_caption(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.ends_with(':') {
        trimmed.to_string()
    } else {
        format!("{trimmed}:")
    }
}

/// Computes which visible rows attach inline to the right of the previous standard row.
/// Hard-capped at 1 inline companion per row; structural rows (`CalloutRow`, `ExpanderRow`,
/// `SectionHeader`) neither host nor attach inline.
pub fn compute_inline_attachments(rows: &[BridgeConfigRow]) -> Vec<bool> {
    let mut attached = Vec::with_capacity(rows.len());
    let mut host_available = false;
    for row in rows {
        let is_structural = matches!(
            row.row_type.as_str(),
            "CalloutRow" | "ExpanderRow" | "SectionHeader"
        );
        if is_structural {
            attached.push(false);
            host_available = false;
        } else if row.inline && host_available {
            attached.push(true);
            host_available = false;
        } else {
            attached.push(false);
            host_available = true;
        }
    }
    attached
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
pub struct BridgeActionStateMeta {
    pub label: String,
    #[serde(default)]
    pub default_icon: String,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct BridgeActionMeta {
    pub action_id: String,
    pub action_name: String,
    #[serde(default)]
    pub icon_path: String,
    #[serde(default)]
    pub icon_name: String,
    #[serde(default = "default_true")]
    pub supports_key: bool,
    #[serde(default = "default_true")]
    pub supports_dial: bool,
    #[serde(default = "default_true")]
    pub supports_touchscreen: bool,
    /// Explicit panoramic Touch Strip support (800x100 on Stream Deck +, 1200x100 on Stream Deck + XL).
    /// Separate from legacy `supports_touchscreen` so existing dial-card plugins do not match full-strip drops.
    #[serde(default)]
    pub supports_touch_strip: bool,
    #[serde(default)]
    pub states: Vec<BridgeActionStateMeta>,
    /// Whether Ballista shows labels by default for this action (default `true`).
    /// Setting `false` suppresses default titles on drop and (when `editable_labels` is omitted)
    /// hides Inspector Appearance Label & Font controls just like built-in self-rendered widgets.
    #[serde(default = "default_true")]
    pub show_labels: bool,
    /// Optional override for whether Inspector Appearance Label & Font controls are exposed.
    /// When omitted (`None`), inherits `show_labels`:
    /// - `show_labels: false` alone -> no default label & Inspector controls hidden.
    /// - `show_labels: false, editable_labels: true` -> no default label on drop, user can still add/edit.
    /// - `show_labels: true, editable_labels: false` -> plugin-driven read-only labels via `set_label`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable_labels: Option<bool>,
}

impl BridgeActionMeta {
    pub fn resolved_editable_labels(&self) -> bool {
        self.editable_labels.unwrap_or(self.show_labels)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CreateActionDeviceInfo {
    pub rows: Option<usize>,
    pub cols: Option<usize>,
    pub key_width: Option<u32>,
    pub key_height: Option<u32>,
    pub strip_width: Option<u32>,
    pub strip_height: Option<u32>,
    pub dial_count: Option<usize>,
}

impl CreateActionDeviceInfo {
    pub fn from_kind(kind: crate::models::DeviceKind) -> Self {
        let (rows, cols) = kind.grid_dimensions();
        let (key_width, key_height) = kind
            .key_image_size()
            .map(|(w, h)| (Some(w), Some(h)))
            .unwrap_or((None, None));
        let (strip_width, strip_height) = kind
            .touchscreen_size()
            .map(|(w, h)| (Some(w), Some(h)))
            .unwrap_or((None, None));
        Self {
            rows: Some(rows),
            cols: Some(cols),
            key_width,
            key_height,
            strip_width,
            strip_height,
            dial_count: Some(kind.dial_count()),
        }
    }
}

/// Optional host-driven transition applied when a new `set_frame` or `set_media` visual arrives.
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
pub struct BridgeTransition {
    /// Transition kind:
    /// - Basic: `crossfade`, `slide_left`, `slide_right`, `slide_up`, `slide_down`,
    ///   `pop`, `flip_x`, `flip_y`, `wipe_up`, `wipe_right`
    /// - Carousel (gap + rounded cards + subtle scale dip):
    ///   `carousel_left`, `carousel_right`, `carousel_up`, `carousel_down`
    /// - Deep Z-Rise Peel (top card peels away with shadow, deep rear card surges forward):
    ///   `deck_left`, `deck_right`, `deck_up`, `deck_down`
    /// - 3D Deck Shuffle (cards separate, flip Z-order, rear card sweeps in front):
    ///   `shuffle_left`, `shuffle_right`, `shuffle_up`, `shuffle_down`
    pub kind: String,
    /// Duration in milliseconds (clamped by the host to `60..=1500` ms;
    /// defaults to `300` ms for `deck_*`, `320` ms for `shuffle_*`, and `220` ms for others).
    #[serde(default)]
    pub duration_ms: Option<u32>,
}

#[derive(Debug, Serialize, Default)]
pub struct BridgeCommand {
    pub cmd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<HashMap<String, serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_button: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub norm_x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub norm_y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dial_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_long: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cols: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_config: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_packs: Option<Vec<serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strip_width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strip_height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dial_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sleeping: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
}

#[allow(dead_code)] // JSON wire protocol fields retained for serde compatibility
#[derive(Debug, Deserialize, Clone)]
#[serde(tag = "event")]
pub enum BridgeEvent {
    #[serde(rename = "ready")]
    Ready { version: String },
    #[serde(rename = "plugin_initialized")]
    PluginInitialized {
        plugin_id: String,
        plugin_name: String,
        #[serde(default)]
        has_settings: bool,
        #[serde(default)]
        selector_icon_path: String,
        #[serde(default)]
        selector_icon_name: String,
        #[serde(default)]
        actions: Vec<BridgeActionMeta>,
    },
    #[serde(rename = "plugin_init_error")]
    PluginInitError {
        plugin_id: String,
        error: String,
        #[serde(default)]
        traceback: String,
    },
    #[serde(rename = "set_media")]
    SetMedia {
        slot: String,
        media_path: String,
        #[serde(default)]
        size: Option<f64>,
        #[serde(default)]
        valign: Option<f64>,
        #[serde(default)]
        halign: Option<f64>,
        #[serde(default)]
        state: Option<usize>,
        #[serde(default)]
        transition: Option<BridgeTransition>,
    },
    /// High-frequency volatile live frame (e.g. 20-30 FPS VU meters, waveforms, live stats).
    /// Decoded off the GTK main thread into `DecodedFrame` and rendered directly to the target
    /// slot + hardware without disk writes, profile persistence, or full-page redraws.
    #[serde(rename = "set_frame")]
    SetFrame {
        slot: String,
        data: String,
        #[serde(default)]
        format: Option<String>,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        /// Optional horizontal origin on the Touch Strip for fast partial/dirty-rect updates (default 0).
        #[serde(default)]
        x: Option<u16>,
        /// Optional vertical origin on the Touch Strip for fast partial/dirty-rect updates (default 0).
        #[serde(default)]
        y: Option<u16>,
        /// Optional host-driven animation transition from the slot's previous frame into this frame.
        #[serde(default)]
        transition: Option<BridgeTransition>,
    },
    #[serde(skip)]
    DecodedFrame {
        slot: String,
        width: u32,
        height: u32,
        /// `None` = full slot/strip frame (scaled if needed for SD+ XL);
        /// `Some((x, y))` = explicit partial dirty-rect origin on the Touch Strip.
        region: Option<(u16, u16)>,
        rgba: Arc<Vec<u8>>,
        transition: Option<BridgeTransition>,
    },
    #[serde(rename = "set_label")]
    SetLabel {
        slot: String,
        text: String,
        position: Option<String>,
        #[serde(default)]
        color: Option<serde_json::Value>,
        #[serde(default)]
        font_size: Option<u32>,
        #[serde(default)]
        font_family: Option<String>,
        /// Optional state index (`0` | `1`) for multi-state keys; `None` targets the active state.
        #[serde(default)]
        state: Option<usize>,
        /// When `true`, applies this label update across every state of a multi-state key
        /// (skipping individual states that have a user custom override on that slot).
        #[serde(default)]
        all_states: bool,
    },
    #[serde(rename = "set_state")]
    SetState { slot: String, state: usize },
    #[serde(rename = "set_settings")]
    SetSettings { slot: String, settings: HashMap<String, serde_json::Value> },
    #[serde(rename = "set_background_color")]
    SetBackgroundColor { slot: String, color: serde_json::Value },
    #[serde(rename = "action_config_rows")]
    ActionConfigRows { slot: String, rows: Vec<BridgeConfigRow> },
    #[serde(rename = "plugin_settings_rows")]
    PluginSettingsRows { plugin_id: String, rows: Vec<BridgeConfigRow> },
    #[serde(rename = "show_error")]
    ShowError { slot: String, #[serde(default)] duration: i32 },
    #[serde(rename = "hide_error")]
    HideError { slot: String },
    #[serde(rename = "notification")]
    Notification {
        #[serde(default)]
        icon: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        body: String,
    },
    #[serde(rename = "set_brightness")]
    SetBrightness {
        #[serde(default)]
        slot: Option<String>,
        #[serde(default)]
        brightness: Option<u8>,
        #[serde(default)]
        delta: Option<i16>,
    },
    #[serde(rename = "highlight_dials")]
    HighlightDials {
        #[serde(default)]
        slot: Option<String>,
        #[serde(default)]
        dials: Vec<usize>,
    },
    #[serde(rename = "request_file_picker")]
    RequestFilePicker {
        slot: String,
        #[serde(default)]
        current_path: String,
        #[serde(default)]
        title: String,
    },
    #[serde(rename = "select_icon_theme")]
    SelectIconTheme {
        plugin_id: String,
        #[serde(default)]
        pack_id: String,
    },
    #[serde(rename = "cmd_result")]
    CmdResult { status: String },
    #[serde(other)]
    Unknown,
}

pub type BridgeEventCallback = Arc<dyn Fn(BridgeEvent) + Send + Sync + 'static>;

/// Fast zero-dependency RFC 4648 base64 decoder for `BridgeEvent::SetFrame` payloads.
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    const TABLE: [i8; 256] = {
        let mut t = [-1i8; 256];
        let mut i = 0u8;
        while i < 26 {
            t[(b'A' + i) as usize] = i as i8;
            t[(b'a' + i) as usize] = (i + 26) as i8;
            i += 1;
        }
        let mut d = 0u8;
        while d < 10 {
            t[(b'0' + d) as usize] = (d + 52) as i8;
            d += 1;
        }
        t[b'+' as usize] = 62;
        t[b'/' as usize] = 63;
        t[b'-' as usize] = 62;
        t[b'_' as usize] = 63;
        t
    };

    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;

    for &b in bytes {
        if b == b'=' || b == b'\n' || b == b'\r' || b == b' ' || b == b'\t' {
            continue;
        }
        let val = TABLE[b as usize];
        if val < 0 {
            return None;
        }
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn bridge_event_slot(event: &BridgeEvent) -> Option<&str> {
    match event {
        BridgeEvent::SetMedia { slot, .. }
        | BridgeEvent::SetFrame { slot, .. }
        | BridgeEvent::DecodedFrame { slot, .. }
        | BridgeEvent::SetLabel { slot, .. }
        | BridgeEvent::SetState { slot, .. }
        | BridgeEvent::SetSettings { slot, .. }
        | BridgeEvent::SetBackgroundColor { slot, .. }
        | BridgeEvent::ActionConfigRows { slot, .. }
        | BridgeEvent::ShowError { slot, .. }
        | BridgeEvent::HideError { slot, .. } => Some(slot.as_str()),
        _ => None,
    }
}

fn is_slot_owned_by(
    owners: &Mutex<HashMap<String, String>>,
    slot: &str,
    plugin_id: &str,
) -> bool {
    let Ok(map) = owners.lock() else {
        return true;
    };
    if let Some(owner) = map.get(slot) {
        return owner == plugin_id;
    }
    if !slot.contains("::") {
        let suffix = format!("::{slot}");
        return map
            .iter()
            .any(|(k, owner)| k.ends_with(&suffix) && owner == plugin_id);
    }
    false
}

/// Decodes a `BridgeEvent::SetFrame` off the GTK main thread into `BridgeEvent::DecodedFrame`.
/// Other events pass through untouched.
fn normalize_bridge_event(event: BridgeEvent) -> Option<BridgeEvent> {
    match event {
        BridgeEvent::SetFrame {
            slot,
            data,
            format,
            width,
            height,
            x,
            y,
            transition,
        } => {
            let raw = decode_base64(&data)?;
            let fmt = format
                .as_deref()
                .unwrap_or("jpeg")
                .trim()
                .to_ascii_lowercase();
            let (w, h, rgba) = if fmt == "rgba" {
                let w = width?;
                let h = height?;
                let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
                if w == 0 || h == 0 || raw.len() != expected {
                    return None;
                }
                (w, h, raw)
            } else {
                let img = image::load_from_memory(&raw).ok()?.to_rgba8();
                let (w, h) = img.dimensions();
                if w == 0 || h == 0 {
                    return None;
                }
                (w, h, img.into_raw())
            };
            let region = if x.is_some() || y.is_some() {
                Some((x.unwrap_or(0), y.unwrap_or(0)))
            } else {
                None
            };
            Some(BridgeEvent::DecodedFrame {
                slot,
                width: w,
                height: h,
                region,
                rgba: Arc::new(rgba),
                transition,
            })
        }
        other => Some(other),
    }
}

/// Computes a lightweight content/identity stamp for a native plugin executable so in-place
/// marketplace updates (`inode`, `size`, or `mtime` changes) trigger an automatic hot-restart.
pub fn binary_file_stamp(path: &Path) -> Option<(u64, u64, u128)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    };
    #[cfg(not(unix))]
    let ino = 0u64;
    Some((ino, meta.len(), mtime_ns))
}

const KEY_HOLD_THRESHOLD: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Debug, Default, Clone, Copy)]
struct KeyHoldState {
    generation: u64,
    pressed: bool,
    hold_fired: bool,
}

struct NativeProcessHandle {
    stdin: ChildStdin,
    child: Child,
    binary_path: PathBuf,
    binary_stamp: Option<(u64, u64, u128)>,
}

struct HoldTimerQueue {
    state: Mutex<Vec<(std::time::Instant, String, u64)>>,
    cv: std::sync::Condvar,
}

#[derive(Clone)]
pub struct PluginBridge {
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Arc<Mutex<Option<Child>>>,
    native_plugins: Arc<Mutex<HashMap<String, NativeProcessHandle>>>,
    restarted_plugins: Arc<Mutex<HashSet<String>>>,
    slot_owners: Arc<Mutex<HashMap<String, String>>>,
    key_hold_states: Arc<Mutex<HashMap<String, KeyHoldState>>>,
    hold_timer_queue: Arc<HoldTimerQueue>,
    hold_worker_started: Arc<std::sync::atomic::AtomicBool>,
    event_callback: Arc<Mutex<Option<BridgeEventCallback>>>,
    pending_events: Arc<Mutex<Vec<BridgeEvent>>>,
}

impl PluginBridge {
    pub fn new() -> Self {
        Self {
            stdin: Arc::new(Mutex::new(None)),
            child: Arc::new(Mutex::new(None)),
            native_plugins: Arc::new(Mutex::new(HashMap::new())),
            restarted_plugins: Arc::new(Mutex::new(HashSet::new())),
            slot_owners: Arc::new(Mutex::new(HashMap::new())),
            key_hold_states: Arc::new(Mutex::new(HashMap::new())),
            hold_timer_queue: Arc::new(HoldTimerQueue {
                state: Mutex::new(Vec::new()),
                cv: std::sync::Condvar::new(),
            }),
            hold_worker_started: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            event_callback: Arc::new(Mutex::new(None)),
            pending_events: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Lazily starts the Python compatibility bridge only when a non-native StreamController plugin is present.
    pub fn ensure_started(&self) {
        let already_running = self
            .child
            .lock()
            .ok()
            .map(|mut c| {
                if let Some(ref mut ch) = *c {
                    ch.try_wait().ok().flatten().is_none()
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if already_running {
            return;
        }
        if let Err(e) = self.start() {
            tracing::warn!("Failed to start Python plugin bridge: {e}");
        }
    }

    /// Gives a child process up to `grace_ms` to exit cleanly after receiving `"shutdown"` + EOF,
    /// then force-kills and reaps it to prevent zombie or orphaned background processes.
    fn finish_child_gracefully(mut child: Child, grace_ms: u64) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(grace_ms);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Consumes and returns `true` if `plugin_id` was hot-restarted (e.g. after an in-app Store
    /// update replaced its binary on disk) and its active slots need to be re-synced.
    pub fn take_restarted_plugin(&self, plugin_id: &str) -> bool {
        self.restarted_plugins
            .lock()
            .map(|mut set| set.remove(plugin_id))
            .unwrap_or(false)
    }

    pub fn set_event_callback<F>(&self, cb: F)
    where
        F: Fn(BridgeEvent) + Send + Sync + 'static,
    {
        let cb_arc: BridgeEventCallback = Arc::new(cb);
        let drained = {
            let mut cb_guard = self.event_callback.lock().unwrap();
            *cb_guard = Some(cb_arc.clone());
            let mut pend = self.pending_events.lock().unwrap();
            std::mem::take(&mut *pend)
        };
        for ev in drained {
            cb_arc(ev);
        }
    }

    pub fn start(&self) -> Result<(), String> {
        let runner_script = Self::locate_runner_script()?;
        let python_bin = Self::locate_python_executable();
        tracing::info!(
            "Starting Ballista StreamController Python Bridge: {} (python={})",
            runner_script.display(),
            python_bin.display()
        );

        let mut child = Command::new(&python_bin)
            .arg(&runner_script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to spawn Python bridge with {}: {e}", python_bin.display()))?;

        let stdout = child.stdout.take().ok_or_else(|| "Failed to capture bridge stdout".to_string())?;
        let stdin = child.stdin.take().ok_or_else(|| "Failed to capture bridge stdin".to_string())?;
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    crate::core::logging::append_child_stderr_line("bridge", &line);
                }
            });
        }

        *self.stdin.lock().unwrap() = Some(stdin);
        *self.child.lock().unwrap() = Some(child);

        let cb_lock = self.event_callback.clone();
        let pending_lock = self.pending_events.clone();

        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line_buf = String::with_capacity(4096);
            loop {
                line_buf.clear();
                match reader.read_line(&mut line_buf) {
                    Ok(0) => break,
                    Ok(_) => {
                        let l_trimmed = line_buf.trim();
                        if l_trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(raw_event) = serde_json::from_str::<BridgeEvent>(l_trimmed) {
                            if let Some(event) = normalize_bridge_event(raw_event) {
                                let cb_opt = cb_lock.lock().unwrap().clone();
                                if let Some(cb) = cb_opt {
                                    cb(event);
                                } else {
                                    pending_lock.lock().unwrap().push(event);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!("Python bridge stdout read error: {e}");
                        break;
                    }
                }
            }
            tracing::info!("Python bridge stdout reader thread terminated");
        });

        Ok(())
    }

    fn write_cmd_to_stdin(stdin: &mut ChildStdin, cmd: &BridgeCommand) {
        if let Ok(json_str) = serde_json::to_string(cmd) {
            let _ = stdin.write_all(json_str.as_bytes());
            let _ = stdin.write_all(b"\n");
            let _ = stdin.flush();
        }
    }

    pub fn send_command(&self, cmd: BridgeCommand) {
        if let Ok(mut lock) = self.stdin.lock() {
            if let Some(ref mut stdin) = *lock {
                Self::write_cmd_to_stdin(stdin, &cmd);
            }
        }
    }

    fn send_to_plugin_or_python(&self, plugin_id: &str, cmd: BridgeCommand) {
        if let Ok(mut natives) = self.native_plugins.lock() {
            if let Some(handle) = natives.get_mut(plugin_id) {
                Self::write_cmd_to_stdin(&mut handle.stdin, &cmd);
                return;
            }
        }
        self.send_command(cmd);
    }

    fn send_to_slot_owner_or_python(&self, slot: &str, mut cmd: BridgeCommand) {
        let resolved = self.slot_owners.lock().ok().and_then(|m| {
            if let Some(pid) = m.get(slot) {
                return Some((slot.to_string(), pid.clone()));
            }
            let suffix = format!("::{slot}");
            m.iter()
                .find(|(k, _)| k.ends_with(&suffix))
                .map(|(k, pid)| (k.clone(), pid.clone()))
        });
        if let Some((canonical_slot, pid)) = resolved {
            if cmd.slot.as_deref() == Some(slot) && canonical_slot != slot {
                cmd.slot = Some(canonical_slot);
            }
            self.send_to_plugin_or_python(&pid, cmd);
        } else {
            self.send_command(cmd);
        }
    }

    fn broadcast_to_all_natives(&self, cmd: &BridgeCommand) {
        if let Ok(mut natives) = self.native_plugins.lock() {
            for handle in natives.values_mut() {
                Self::write_cmd_to_stdin(&mut handle.stdin, cmd);
            }
        }
    }

    /// Broadcasts the current Ballista/system accent color (`#RRGGBB`) to all running native plugins
    /// so active keys and gauges automatically match the user's accent color in real time.
    pub fn broadcast_accent_color(&self, hex: &str) {
        let cmd = BridgeCommand {
            cmd: "theme_changed".into(),
            color: Some(hex.to_string()),
            ..Default::default()
        };
        self.broadcast_to_all_natives(&cmd);
    }

    /// Sends the active plugin-exclusive Icon Theme binding + full list of installed exclusive
    /// packs for `plugin_id` to that running native plugin so its live keys & Plugin Settings
    /// dropdown update immediately.
    pub fn sync_plugin_icon_theme(&self, plugin_id: &str) {
        use crate::core::asset_packs::AssetPackManager;
        let packs = AssetPackManager::list_plugin_icon_packs(plugin_id);
        let active = AssetPackManager::active_theme_for_plugin(plugin_id);
        let avail: Vec<serde_json::Value> = packs
            .iter()
            .map(|p| {
                serde_json::json!({
                    "id": p.id,
                    "name": p.name,
                    "version": p.version,
                    "dir": p.dir.to_string_lossy().to_string(),
                    "animated": p.animated,
                })
            })
            .collect();
        let cmd = BridgeCommand {
            cmd: "set_icon_theme".into(),
            plugin_id: Some(plugin_id.to_string()),
            pack_id: Some(active.as_ref().map(|p| p.id.clone()).unwrap_or_default()),
            pack_dir: Some(
                active
                    .as_ref()
                    .map(|p| p.dir.to_string_lossy().to_string())
                    .unwrap_or_default(),
            ),
            available_packs: Some(avail),
            ..Default::default()
        };
        self.send_to_plugin_or_python(plugin_id, cmd);
    }

    /// Syncs active icon theme bindings to all currently running native plugins
    /// (called after Store pack installs/uninstalls).
    pub fn sync_all_plugin_icon_themes(&self) {
        let ids: Vec<String> = self
            .native_plugins
            .lock()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        for pid in ids {
            self.sync_plugin_icon_theme(&pid);
        }
    }

    /// Spawns (or restarts if updated) an out-of-process Native Ballista Rust plugin binary
    /// speaking Ballista's newline-delimited JSONL IPC protocol.
    pub fn init_native_plugin(
        &self,
        plugin_id: &str,
        plugin_path: &Path,
        binary_path: &Path,
    ) -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = std::fs::metadata(binary_path) {
                let mode = meta.permissions().mode();
                if (mode & 0o111) == 0 {
                    let _ = std::fs::set_permissions(
                        binary_path,
                        std::fs::Permissions::from_mode(mode | 0o755),
                    );
                }
            }
        }

        let current_stamp = binary_file_stamp(binary_path);

        // If already running from the exact same unmodified binary and alive, just re-send init_plugin.
        // If the binary on disk changed (e.g. Market update), terminate the stale child and hot-restart.
        let mut was_restarted = false;
        if let Ok(mut natives) = self.native_plugins.lock() {
            if let Some(existing) = natives.get_mut(plugin_id) {
                let alive = existing.child.try_wait().ok().flatten().is_none();
                let same_binary = existing.binary_path == binary_path
                    && existing.binary_stamp.is_some()
                    && existing.binary_stamp == current_stamp;
                if alive && same_binary {
                    Self::write_cmd_to_stdin(
                        &mut existing.stdin,
                        &BridgeCommand {
                            cmd: "init_plugin".into(),
                            plugin_id: Some(plugin_id.into()),
                            plugin_path: Some(plugin_path.to_string_lossy().to_string()),
                            ..Default::default()
                        },
                    );
                    return Ok(());
                }
                tracing::info!(
                    "Restarting updated/exited Native Ballista plugin '{}' ({})",
                    plugin_id,
                    binary_path.display()
                );
                if let Some(mut old_handle) = natives.remove(plugin_id) {
                    if alive {
                        Self::write_cmd_to_stdin(
                            &mut old_handle.stdin,
                            &BridgeCommand {
                                cmd: "shutdown".into(),
                                plugin_id: Some(plugin_id.into()),
                                ..Default::default()
                            },
                        );
                    }
                    drop(old_handle.stdin);
                    Self::finish_child_gracefully(old_handle.child, 150);
                }
                was_restarted = true;
            }
        }

        let data_dir = glib::user_data_dir()
            .join("ballista")
            .join("plugin_data")
            .join(plugin_id);
        let cache_dir = glib::user_cache_dir()
            .join("ballista")
            .join("plugins")
            .join(plugin_id);
        let _ = std::fs::create_dir_all(&data_dir);
        let _ = std::fs::create_dir_all(&cache_dir);

        tracing::info!(
            "Starting Native Ballista plugin '{}' ({})",
            plugin_id,
            binary_path.display()
        );

        let mut child = Command::new(binary_path)
            .current_dir(plugin_path)
            .env("BALLISTA_PLUGIN_ID", plugin_id)
            .env("BALLISTA_PLUGIN_DIR", plugin_path)
            .env("BALLISTA_DATA_DIR", &data_dir)
            .env("BALLISTA_CACHE_DIR", &cache_dir)
            .env("BALLISTA_ACCENT_COLOR", crate::ui::theme::accent_hex())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                format!(
                    "Failed to spawn native plugin '{}' ({}): {e}",
                    plugin_id,
                    binary_path.display()
                )
            })?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("Failed to capture stdout for native plugin '{plugin_id}'"))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("Failed to capture stdin for native plugin '{plugin_id}'"))?;
        if let Some(stderr) = child.stderr.take() {
            let tag = format!("plugin:{plugin_id}");
            std::thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    crate::core::logging::append_child_stderr_line(&tag, &line);
                }
            });
        }

        Self::write_cmd_to_stdin(
            &mut stdin,
            &BridgeCommand {
                cmd: "init_plugin".into(),
                plugin_id: Some(plugin_id.into()),
                plugin_path: Some(plugin_path.to_string_lossy().to_string()),
                ..Default::default()
            },
        );

        if let Ok(mut natives) = self.native_plugins.lock() {
            natives.insert(
                plugin_id.to_string(),
                NativeProcessHandle {
                    stdin,
                    child,
                    binary_path: binary_path.to_path_buf(),
                    binary_stamp: current_stamp,
                },
            );
        }
        if was_restarted {
            if let Ok(mut restarted) = self.restarted_plugins.lock() {
                restarted.insert(plugin_id.to_string());
            }
        }

        let cb_lock = self.event_callback.clone();
        let pending_lock = self.pending_events.clone();
        let owners_lock = self.slot_owners.clone();
        let pid_log = plugin_id.to_string();

        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            // Reuse line buffer across 30 FPS SetFrame events instead of allocating ~77 KB per frame
            let mut line_buf = String::with_capacity(8192);
            loop {
                line_buf.clear();
                match reader.read_line(&mut line_buf) {
                    Ok(0) => break,
                    Ok(_) => {
                        let l_trimmed = line_buf.trim();
                        if l_trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(raw_event) = serde_json::from_str::<BridgeEvent>(l_trimmed) {
                            // Drop stale in-flight slot events emitted by a plugin right after
                            // clear_device_actions / page switch / destroy_action before decoding!
                            if let Some(slot) = bridge_event_slot(&raw_event) {
                                if !is_slot_owned_by(&owners_lock, slot, &pid_log) {
                                    continue;
                                }
                            }
                            if let Some(event) = normalize_bridge_event(raw_event) {
                                let cb_opt = cb_lock.lock().unwrap().clone();
                                if let Some(cb) = cb_opt {
                                    cb(event);
                                } else {
                                    pending_lock.lock().unwrap().push(event);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!("Native plugin '{}' stdout read error: {e}", pid_log);
                        break;
                    }
                }
            }
            tracing::info!("Native plugin '{}' stdout reader terminated", pid_log);
        });

        Ok(())
    }

    pub fn init_plugin(&self, plugin_id: &str, plugin_path: &Path) {
        self.ensure_started();
        self.send_command(BridgeCommand {
            cmd: "init_plugin".into(),
            plugin_id: Some(plugin_id.into()),
            plugin_path: Some(plugin_path.to_string_lossy().to_string()),
            ..Default::default()
        });
    }

    pub fn uninstall_plugin_with_options(&self, plugin_id: &str, delete_config: bool) {
        if let Ok(mut owners) = self.slot_owners.lock() {
            owners.retain(|_, owner| owner != plugin_id);
        }
        if let Ok(mut natives) = self.native_plugins.lock() {
            if let Some(mut handle) = natives.remove(plugin_id) {
                Self::write_cmd_to_stdin(
                    &mut handle.stdin,
                    &BridgeCommand {
                        cmd: "shutdown".into(),
                        plugin_id: Some(plugin_id.into()),
                        ..Default::default()
                    },
                );
                drop(handle.stdin);
                Self::finish_child_gracefully(handle.child, 150);
                return;
            }
        }
        self.send_command(BridgeCommand {
            cmd: "uninstall_plugin".into(),
            plugin_id: Some(plugin_id.into()),
            delete_config: if delete_config { Some(true) } else { None },
            ..Default::default()
        });
    }

    pub fn create_action_for_device(
        &self,
        slot: &str,
        plugin_id: &str,
        action_id: &str,
        settings: HashMap<String, serde_json::Value>,
        device: CreateActionDeviceInfo,
    ) {
        if let Ok(mut owners) = self.slot_owners.lock() {
            owners.insert(slot.to_string(), plugin_id.to_string());
        }
        self.send_to_plugin_or_python(
            plugin_id,
            BridgeCommand {
                cmd: "create_action".into(),
                plugin_id: Some(plugin_id.into()),
                slot: Some(slot.into()),
                action_id: Some(action_id.into()),
                settings: Some(settings),
                rows: device.rows,
                cols: device.cols,
                key_width: device.key_width,
                key_height: device.key_height,
                strip_width: device.strip_width,
                strip_height: device.strip_height,
                dial_count: device.dial_count,
                ..Default::default()
            },
        );
    }

    pub fn send_device_sleep(&self, device_key: &str, sleeping: bool) {
        let cmd = BridgeCommand {
            cmd: "device_sleep".into(),
            slot: Some(device_key.into()),
            sleeping: Some(sleeping),
            ..Default::default()
        };
        self.broadcast_to_all_natives(&cmd);
        self.send_command(cmd);
    }

    pub fn destroy_action(&self, slot: &str) {
        if let Ok(mut holds) = self.key_hold_states.lock() {
            holds.remove(slot);
        }
        let cmd = BridgeCommand {
            cmd: "destroy_action".into(),
            slot: Some(slot.into()),
            ..Default::default()
        };
        let owner = self.slot_owners.lock().ok().and_then(|mut m| m.remove(slot));
        if let Some(pid) = owner {
            self.send_to_plugin_or_python(&pid, cmd);
        } else {
            self.send_command(cmd);
        }
    }

    pub fn clear_device_actions(&self, device_key: &str) {
        let prefix = format!("{device_key}::");
        if let Ok(mut owners) = self.slot_owners.lock() {
            owners.retain(|slot, _| !slot.starts_with(&prefix));
        }
        if let Ok(mut holds) = self.key_hold_states.lock() {
            holds.retain(|slot, _| !slot.starts_with(&prefix));
        }
        let cmd = BridgeCommand {
            cmd: "clear_device_actions".into(),
            slot: Some(device_key.into()),
            ..Default::default()
        };
        self.broadcast_to_all_natives(&cmd);
        self.send_command(cmd);
    }

    pub fn update_action_settings(&self, slot: &str, settings: HashMap<String, serde_json::Value>) {
        self.send_to_slot_owner_or_python(
            slot,
            BridgeCommand {
                cmd: "update_action_settings".into(),
                slot: Some(slot.into()),
                settings: Some(settings),
                ..Default::default()
            },
        );
    }

    pub fn get_action_config_rows(&self, slot: &str) {
        self.send_to_slot_owner_or_python(
            slot,
            BridgeCommand {
                cmd: "get_action_config_rows".into(),
                slot: Some(slot.into()),
                ..Default::default()
            },
        );
    }

    pub fn set_action_config_row(
        &self,
        slot: &str,
        index: usize,
        selected: Option<usize>,
        active: Option<bool>,
        text: Option<String>,
        color: Option<String>,
        value: Option<f64>,
    ) {
        self.send_to_slot_owner_or_python(
            slot,
            BridgeCommand {
                cmd: "set_action_config_row".into(),
                slot: Some(slot.into()),
                index: Some(index),
                selected,
                active,
                text,
                color,
                value,
                ..Default::default()
            },
        );
    }

    pub fn trigger_action_config_button(&self, slot: &str, index: usize) {
        self.send_to_slot_owner_or_python(
            slot,
            BridgeCommand {
                cmd: "trigger_action_config_button".into(),
                slot: Some(slot.into()),
                index: Some(index),
                trigger_button: Some(true),
                ..Default::default()
            },
        );
    }

    pub fn get_plugin_settings_rows(&self, plugin_id: &str) {
        self.send_to_plugin_or_python(
            plugin_id,
            BridgeCommand {
                cmd: "get_plugin_settings_rows".into(),
                plugin_id: Some(plugin_id.into()),
                ..Default::default()
            },
        );
    }

    pub fn set_plugin_settings_row(
        &self,
        plugin_id: &str,
        index: usize,
        selected: Option<usize>,
        active: Option<bool>,
        text: Option<String>,
        color: Option<String>,
        value: Option<f64>,
    ) {
        self.send_to_plugin_or_python(
            plugin_id,
            BridgeCommand {
                cmd: "set_plugin_settings_row".into(),
                plugin_id: Some(plugin_id.into()),
                index: Some(index),
                selected,
                active,
                text,
                color,
                value,
                ..Default::default()
            },
        );
    }

    pub fn trigger_plugin_settings_button(&self, plugin_id: &str, index: usize) {
        self.send_to_plugin_or_python(
            plugin_id,
            BridgeCommand {
                cmd: "trigger_plugin_settings_button".into(),
                plugin_id: Some(plugin_id.into()),
                index: Some(index),
                trigger_button: Some(true),
                ..Default::default()
            },
        );
    }

    pub fn send_key_event_kind(&self, slot: &str, event_kind: &str) {
        self.send_to_slot_owner_or_python(
            slot,
            BridgeCommand {
                cmd: "key_event".into(),
                slot: Some(slot.into()),
                event: Some(event_kind.into()),
                ..Default::default()
            },
        );
    }

    /// Dispatches a physical key press/release with StreamController-compatible hold detection:
    /// - Press: immediately sends `"down"` and arms a 500ms hold timer (`"hold_start"`).
    /// - Release (< 500ms): cancels hold timer and sends `"up"` followed by `"short_up"`.
    /// - Release (>= 500ms after `"hold_start"`): sends `"up"` followed by `"hold_stop"` (suppresses `"short_up"`).
    pub fn send_key_event(&self, slot: &str, is_down: bool) {
        if is_down {
            let press_gen = {
                let mut map = self.key_hold_states.lock().unwrap();
                let st = map.entry(slot.to_string()).or_default();
                st.generation = st.generation.wrapping_add(1);
                st.pressed = true;
                st.hold_fired = false;
                st.generation
            };
            self.send_key_event_kind(slot, "down");
            self.schedule_hold_check(slot.to_string(), press_gen);
        } else {
            let was_held = {
                let mut map = self.key_hold_states.lock().unwrap();
                let st = map.entry(slot.to_string()).or_default();
                st.generation = st.generation.wrapping_add(1);
                let held = st.hold_fired;
                st.pressed = false;
                st.hold_fired = false;
                held
            };
            self.send_key_event_kind(slot, "up");
            if was_held {
                self.send_key_event_kind(slot, "hold_stop");
            } else {
                self.send_key_event_kind(slot, "short_up");
            }
        }
    }

    pub fn send_dial_event(&self, slot: &str, event_type: &str, delta: i32) {
        self.send_to_slot_owner_or_python(
            slot,
            BridgeCommand {
                cmd: "dial_event".into(),
                slot: Some(slot.into()),
                event: Some(event_type.into()),
                delta: Some(delta),
                ..Default::default()
            },
        );
    }

    pub fn send_dial_tap(&self, slot: &str, norm_x: f64, norm_y: f64) {
        self.send_to_slot_owner_or_python(
            slot,
            BridgeCommand {
                cmd: "dial_event".into(),
                slot: Some(slot.into()),
                event: Some("tap".into()),
                delta: Some(0),
                norm_x: Some(norm_x.clamp(0.0, 1.0)),
                norm_y: Some(norm_y.clamp(0.0, 1.0)),
                ..Default::default()
            },
        );
    }

    /// Sends a full-strip touchscreen gesture or exclusive dial event to a Touch Strip action.
    #[allow(clippy::too_many_arguments)]
    pub fn send_touch_strip_event(
        &self,
        slot: &str,
        event_type: &str,
        dial_index: Option<usize>,
        delta: Option<i32>,
        x: Option<u16>,
        y: Option<u16>,
        norm_x: Option<f64>,
        norm_y: Option<f64>,
        is_long: Option<bool>,
    ) {
        self.send_to_slot_owner_or_python(
            slot,
            BridgeCommand {
                cmd: "touch_strip_event".into(),
                slot: Some(slot.into()),
                event: Some(event_type.into()),
                dial_index,
                delta,
                x,
                y,
                norm_x: norm_x.map(|v| v.clamp(0.0, 1.0)),
                norm_y: norm_y.map(|v| v.clamp(0.0, 1.0)),
                is_long,
                ..Default::default()
            },
        );
    }

    pub fn send_file_picked(&self, slot: &str, file_path: Option<String>) {
        self.send_to_slot_owner_or_python(
            slot,
            BridgeCommand {
                cmd: "file_picked".into(),
                slot: Some(slot.into()),
                file_path,
                ..Default::default()
            },
        );
    }

    pub fn refresh_slot(&self, slot: &str) {
        self.send_to_slot_owner_or_python(
            slot,
            BridgeCommand {
                cmd: "refresh_slot".into(),
                slot: Some(slot.into()),
                ..Default::default()
            },
        );
    }

    fn schedule_hold_check(&self, slot: String, press_gen: u64) {
        if !self
            .hold_worker_started
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            let bridge_worker = self.clone();
            std::thread::Builder::new()
                .name("ballista-hold-timer".into())
                .spawn(move || {
                    let q = &bridge_worker.hold_timer_queue;
                    loop {
                        let mut due_items: Vec<(String, u64)> = Vec::new();
                        {
                            let mut list = q.state.lock().unwrap();
                            loop {
                                let now = std::time::Instant::now();
                                let mut next_deadline: Option<std::time::Instant> = None;
                                list.retain(|(dl, slot_s, press_gen)| {
                                    if *dl <= now {
                                        due_items.push((slot_s.clone(), *press_gen));
                                        false
                                    } else {
                                        next_deadline = Some(match next_deadline {
                                            Some(cur) => cur.min(*dl),
                                            None => *dl,
                                        });
                                        true
                                    }
                                });
                                if !due_items.is_empty() {
                                    break;
                                }
                                if let Some(dl) = next_deadline {
                                    let wait = dl.saturating_duration_since(now);
                                    let (guard, _) = q.cv.wait_timeout(list, wait).unwrap();
                                    list = guard;
                                } else {
                                    list = q.cv.wait(list).unwrap();
                                }
                            }
                        }
                        for (slot_owned, press_gen) in due_items {
                            let should_fire = {
                                let mut map = bridge_worker.key_hold_states.lock().unwrap();
                                match map.get_mut(&slot_owned) {
                                    Some(st) if st.generation == press_gen && st.pressed && !st.hold_fired => {
                                        st.hold_fired = true;
                                        true
                                    }
                                    _ => false,
                                }
                            };
                            if should_fire {
                                bridge_worker.send_key_event_kind(&slot_owned, "hold_start");
                            }
                        }
                    }
                })
                .ok();
        }
        let deadline = std::time::Instant::now() + KEY_HOLD_THRESHOLD;
        let mut list = self.hold_timer_queue.state.lock().unwrap();
        list.push((deadline, slot, press_gen));
        self.hold_timer_queue.cv.notify_one();
    }

    pub fn shutdown(&self) {
        let cmd = BridgeCommand {
            cmd: "shutdown".into(),
            ..Default::default()
        };
        let mut children_to_reap: Vec<Child> = Vec::new();

        // 1. Signal all native plugins to flush state and drop their stdin (EOF)
        if let Ok(mut natives) = self.native_plugins.lock() {
            for (_, mut handle) in natives.drain() {
                Self::write_cmd_to_stdin(&mut handle.stdin, &cmd);
                drop(handle.stdin);
                children_to_reap.push(handle.child);
            }
        }

        // 2. Signal Python compatibility bridge (if running) and drop its stdin (EOF)
        if let Ok(mut lock) = self.stdin.lock() {
            if let Some(mut stdin) = lock.take() {
                Self::write_cmd_to_stdin(&mut stdin, &cmd);
                drop(stdin);
            }
        }
        if let Ok(mut lock) = self.child.lock() {
            if let Some(ch) = lock.take() {
                children_to_reap.push(ch);
            }
        }

        // 3. Give all plugin child processes a shared 200ms graceful window in parallel, then kill+reap stragglers
        if !children_to_reap.is_empty() {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
            loop {
                children_to_reap.retain_mut(|ch| !matches!(ch.try_wait(), Ok(Some(_))));
                if children_to_reap.is_empty() || std::time::Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            for mut ch in children_to_reap {
                let _ = ch.kill();
                let _ = ch.wait();
            }
        }
    }

    pub fn locate_bridge_dir() -> Option<PathBuf> {
        Self::locate_runner_script().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()))
    }

    /// Resolves the best Python 3 interpreter for running StreamController plugins:
    /// prefers Ballista's dedicated `--system-site-packages` venv if installed, falling back to `python3`.
    pub fn locate_python_executable() -> PathBuf {
        if let Ok(custom) = std::env::var("BALLISTA_PYTHON") {
            let p = PathBuf::from(custom);
            if p.exists() {
                return p;
            }
        }

        let mut candidates = vec![
            glib::user_data_dir().join("ballista").join("venv").join("bin").join("python3"),
            PathBuf::from("/usr/local/share/ballista/venv/bin/python3"),
            PathBuf::from("/usr/share/ballista/venv/bin/python3"),
        ];

        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                candidates.push(parent.join("venv").join("bin").join("python3"));
                candidates.push(parent.join("..").join("share").join("ballista").join("venv").join("bin").join("python3"));
            }
        }

        for cand in candidates {
            if cand.exists() {
                return cand;
            }
        }

        PathBuf::from("python3")
    }

    fn locate_runner_script() -> Result<PathBuf, String> {
        if let Ok(custom_dir) = std::env::var("BALLISTA_BRIDGE_DIR") {
            let p = PathBuf::from(custom_dir).join("runner.py");
            if p.exists() {
                return Ok(p);
            }
        }

        let mut candidates: Vec<PathBuf> = Vec::new();

        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                // Installed binary next to bridge/ or ../share/ballista/bridge/
                candidates.push(parent.join("bridge").join("runner.py"));
                candidates.push(parent.join("..").join("share").join("ballista").join("bridge").join("runner.py"));
                // Dev build paths (target/release/ballista or target/debug/ballista -> ../../bridge/runner.py)
                candidates.push(parent.join("..").join("bridge").join("runner.py"));
                candidates.push(parent.join("..").join("..").join("bridge").join("runner.py"));
            }
        }

        candidates.push(PathBuf::from("bridge/runner.py"));
        candidates.push(glib::user_data_dir().join("ballista").join("bridge").join("runner.py"));
        candidates.push(PathBuf::from("/usr/local/share/ballista/bridge/runner.py"));
        candidates.push(PathBuf::from("/usr/share/ballista/bridge/runner.py"));

        for cand in candidates {
            if cand.exists() {
                return Ok(cand.canonicalize().unwrap_or(cand));
            }
        }

        Err("Could not locate Ballista bridge runner.py in known installation or source paths".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_base64_and_set_frame_rgba_roundtrip() {
        // 2x1 RGBA = [255, 0, 128, 255, 10, 20, 30, 255] -> base64 "/wCA/woUHv8="
        let decoded = decode_base64("/wCA/woUHv8=").expect("valid base64");
        assert_eq!(decoded, vec![255, 0, 128, 255, 10, 20, 30, 255]);

        let ev = BridgeEvent::SetFrame {
            slot: "dev::key_0".into(),
            data: "/wCA/woUHv8=".into(),
            format: Some("rgba".into()),
            width: Some(2),
            height: Some(1),
            x: None,
            y: None,
            transition: None,
        };
        match normalize_bridge_event(ev) {
            Some(BridgeEvent::DecodedFrame { slot, width, height, region, rgba, transition }) => {
                assert_eq!(slot, "dev::key_0");
                assert_eq!((width, height, region), (2, 1, None));
                assert_eq!(transition, None);
                assert_eq!(&*rgba, &[255, 0, 128, 255, 10, 20, 30, 255]);
            }
            other => panic!("Expected DecodedFrame, got {:?}", other),
        }
    }

    #[test]
    fn action_meta_states_and_custom_icon_override_defaults() {
        let json = r#"{
            "action_id": "com_oparada_BallistaOBS::SceneAction",
            "action_name": "Scene",
            "states": [
                {"label": "Inactive"},
                {"label": "Active"}
            ]
        }"#;
        let meta: BridgeActionMeta = serde_json::from_str(json).expect("valid action meta");
        assert_eq!(meta.states.len(), 2);
        assert_eq!(meta.states[0].label, "Inactive");
        assert_eq!(meta.states[1].label, "Active");
        assert!(meta.states[0].default_icon.is_empty());

        let app: crate::models::KeyAppearance =
            serde_json::from_str(r##"{"title":"","font_family":"Cantarell","font_size":11,"text_color":"#ffffff","bg_color":null,"vertical_align":"Bottom","icon_path":null}"##)
                .expect("legacy appearance without custom_icon_override");
        assert!(!app.custom_icon_override);
    }

    #[test]
    fn action_meta_label_policy_combinations_deserialize_cleanly() {
        // 1. Default (both omitted): show_labels=true, editable_labels inherits true
        let default_meta: BridgeActionMeta = serde_json::from_str(
            r#"{"action_id":"com_dev_HA::Light","action_name":"Light"}"#,
        )
        .unwrap();
        assert!(default_meta.show_labels);
        assert_eq!(default_meta.editable_labels, None);
        assert!(default_meta.resolved_editable_labels());

        // 2. Option 1 (self-rendered): show_labels=false alone -> editable_labels inherits false
        let hidden_meta: BridgeActionMeta = serde_json::from_str(
            r#"{"action_id":"com_dev_HA::Sensor","action_name":"Sensor","show_labels":false}"#,
        )
        .unwrap();
        assert!(!hidden_meta.show_labels);
        assert_eq!(hidden_meta.editable_labels, None);
        assert!(!hidden_meta.resolved_editable_labels());

        // 3. Option 3 (clean default, user-editable): show_labels=false, editable_labels=true
        let editable_meta: BridgeActionMeta = serde_json::from_str(
            r#"{"action_id":"com_dev_HA::LightIcon","action_name":"Light","show_labels":false,"editable_labels":true}"#,
        )
        .unwrap();
        assert!(!editable_meta.show_labels);
        assert_eq!(editable_meta.editable_labels, Some(true));
        assert!(editable_meta.resolved_editable_labels());

        // 4. Read-only plugin label: show_labels=true, editable_labels=false
        let readonly_meta: BridgeActionMeta = serde_json::from_str(
            r#"{"action_id":"com_dev_HA::Badge","action_name":"Badge","show_labels":true,"editable_labels":false}"#,
        )
        .unwrap();
        assert!(readonly_meta.show_labels);
        assert_eq!(readonly_meta.editable_labels, Some(false));
        assert!(!readonly_meta.resolved_editable_labels());
    }

    #[test]
    fn set_label_event_deserializes_legacy_per_state_and_all_states_forms() {
        // Legacy payload (omits state & all_states)
        let ev_legacy: BridgeEvent = serde_json::from_str(
            r##"{"event":"set_label","slot":"dev::key_0","text":"ON","position":"bottom","color":"#4ade80","font_size":12}"##,
        )
        .unwrap();
        match ev_legacy {
            BridgeEvent::SetLabel { state, all_states, position, text, .. } => {
                assert_eq!(state, None);
                assert!(!all_states);
                assert_eq!(position.as_deref(), Some("bottom"));
                assert_eq!(text, "ON");
            }
            other => panic!("unexpected variant: {other:?}"),
        }

        // Explicit per-state payload
        let ev_state: BridgeEvent = serde_json::from_str(
            r##"{"event":"set_label","slot":"dev::key_0","text":"OFF","position":"bottom","state":0}"##,
        )
        .unwrap();
        match ev_state {
            BridgeEvent::SetLabel { state, all_states, .. } => {
                assert_eq!(state, Some(0));
                assert!(!all_states);
            }
            other => panic!("unexpected variant: {other:?}"),
        }

        // Shared all-states payload
        let ev_all: BridgeEvent = serde_json::from_str(
            r##"{"event":"set_label","slot":"dev::key_0","text":"Living Room","position":"top","all_states":true}"##,
        )
        .unwrap();
        match ev_all {
            BridgeEvent::SetLabel { state, all_states, .. } => {
                assert_eq!(state, None);
                assert!(all_states);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn binary_file_stamp_detects_in_place_replacement() {
        let dir = std::env::temp_dir().join(format!(
            "ballista_stamp_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("plugin-bin");

        std::fs::write(&bin, b"v1.0.0-binary").unwrap();
        let s1 = binary_file_stamp(&bin).expect("stamp v1");

        // Replacing the file via remove+write (matching download_and_extract_plugin) changes stamp
        std::fs::remove_file(&bin).unwrap();
        std::fs::write(&bin, b"v1.0.2-updated-binary-payload").unwrap();
        let s2 = binary_file_stamp(&bin).expect("stamp v2");
        assert_ne!(s1, s2);

        let bridge = PluginBridge::new();
        assert!(!bridge.take_restarted_plugin("com_example_Test"));
        bridge
            .restarted_plugins
            .lock()
            .unwrap()
            .insert("com_example_Test".into());
        assert!(bridge.take_restarted_plugin("com_example_Test"));
        assert!(!bridge.take_restarted_plugin("com_example_Test"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugin_init_error_event_deserializes() {
        let json = r#"{"event":"plugin_init_error","plugin_id":"com_example_Broken","error":"ModuleNotFoundError: No module named 'foo'","traceback":"Traceback..."}"#;
        let ev: BridgeEvent = serde_json::from_str(json).expect("deserialize plugin_init_error");
        match ev {
            BridgeEvent::PluginInitError { plugin_id, error, traceback } => {
                assert_eq!(plugin_id, "com_example_Broken");
                assert!(error.contains("ModuleNotFoundError"));
                assert_eq!(traceback, "Traceback...");
            }
            other => panic!("unexpected event variant: {other:?}"),
        }
    }

    #[test]
    fn key_hold_state_tracks_short_press_and_hold_cleanly() {
        let bridge = PluginBridge::new();
        // Short press: press then immediate release clears pressed & never fires hold
        bridge.send_key_event("deck::key_0", true);
        {
            let map = bridge.key_hold_states.lock().unwrap();
            let st = map.get("deck::key_0").unwrap();
            assert!(st.pressed);
            assert!(!st.hold_fired);
        }
        bridge.send_key_event("deck::key_0", false);
        {
            let map = bridge.key_hold_states.lock().unwrap();
            let st = map.get("deck::key_0").unwrap();
            assert!(!st.pressed);
            assert!(!st.hold_fired);
        }
        // Destroy clears hold state so stale timers never fire on a new page
        bridge.send_key_event("deck::key_1", true);
        bridge.destroy_action("deck::key_1");
        assert!(!bridge.key_hold_states.lock().unwrap().contains_key("deck::key_1"));
    }

    #[test]
    fn inspector_caption_omits_colon_when_title_empty() {
        assert_eq!(format_inspector_caption(""), "");
        assert_eq!(format_inspector_caption("   "), "");
        assert_eq!(format_inspector_caption("Available Devices"), "Available Devices:");
        assert_eq!(format_inspector_caption("Available Devices:"), "Available Devices:");
    }

    #[test]
    fn inline_config_rows_cap_at_single_companion_and_skip_structural_rows() {
        let mk = |index: usize, row_type: &str, inline: bool| BridgeConfigRow {
            index,
            row_type: row_type.to_string(),
            title: String::new(),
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
            color: String::new(),
            button_icon: String::new(),
            button_label: String::new(),
            suggested: false,
            expanded: false,
            depth: 0,
            inline,
        };

        // ComboRow + inline Enable button + extra inline button (3rd item capped onto new row)
        let rows = vec![
            mk(0, "ComboRow", false),
            mk(1, "ButtonRow", true),
            mk(2, "ButtonRow", true),
        ];
        assert_eq!(compute_inline_attachments(&rows), vec![false, true, false]);

        // Structural rows never host or attach inline; first row with inline=true falls back to standalone
        let rows2 = vec![
            mk(0, "ButtonRow", true),
            mk(1, "ButtonRow", true),
            mk(2, "SectionHeader", false),
            mk(3, "ButtonRow", true),
            mk(4, "ExpanderRow", true),
            mk(5, "ButtonRow", true),
        ];
        assert_eq!(
            compute_inline_attachments(&rows2),
            vec![false, true, false, false, false, false]
        );

        // Serde backwards-compatibility: missing "inline" defaults to false, explicit true deserializes
        let legacy_json = r#"{"index":0,"type":"ButtonRow","title":""}"#;
        let legacy: BridgeConfigRow = serde_json::from_str(legacy_json).expect("legacy row");
        assert!(!legacy.inline);

        let inline_json = r#"{"index":1,"type":"ButtonRow","title":"","button_label":"Enable","inline":true}"#;
        let inline_row: BridgeConfigRow = serde_json::from_str(inline_json).expect("inline row");
        assert!(inline_row.inline);
        assert_eq!(inline_row.button_label, "Enable");
    }

    #[test]
    fn create_action_device_info_and_device_sleep_serialize_cleanly() {
        let info = CreateActionDeviceInfo::from_kind(crate::models::DeviceKind::StreamDeckPlus);
        assert_eq!(info.rows, Some(2));
        assert_eq!(info.cols, Some(4));
        assert_eq!(info.key_width, Some(120));
        assert_eq!(info.key_height, Some(120));
        assert_eq!(info.strip_width, Some(800));
        assert_eq!(info.strip_height, Some(100));
        assert_eq!(info.dial_count, Some(4));

        let create_cmd = BridgeCommand {
            cmd: "create_action".into(),
            slot: Some("deck1::key_0".into()),
            rows: info.rows,
            cols: info.cols,
            key_width: info.key_width,
            key_height: info.key_height,
            strip_width: info.strip_width,
            strip_height: info.strip_height,
            dial_count: info.dial_count,
            ..Default::default()
        };
        let v = serde_json::to_value(&create_cmd).expect("serialize create_action");
        assert_eq!(v["rows"], 2);
        assert_eq!(v["cols"], 4);
        assert_eq!(v["key_width"], 120);
        assert_eq!(v["key_height"], 120);
        assert_eq!(v["strip_width"], 800);
        assert_eq!(v["strip_height"], 100);
        assert_eq!(v["dial_count"], 4);
        assert!(v.get("sleeping").is_none());

        let sleep_cmd = BridgeCommand {
            cmd: "device_sleep".into(),
            slot: Some("deck1".into()),
            sleeping: Some(true),
            ..Default::default()
        };
        let sv = serde_json::to_value(&sleep_cmd).expect("serialize device_sleep");
        assert_eq!(sv["cmd"], "device_sleep");
        assert_eq!(sv["slot"], "deck1");
        assert_eq!(sv["sleeping"], true);
    }

    #[test]
    fn set_frame_and_set_media_transitions_deserialize_and_normalize() {
        // 1x1 RGBA pixel (base64 for [255, 0, 128, 255])
        let frame_json = r#"{"event":"set_frame","slot":"deck::key_0","data":"/wCA/w==","format":"rgba","width":1,"height":1,"transition":{"kind":"slide_left","duration_ms":240}}"#;
        let ev: BridgeEvent = serde_json::from_str(frame_json).expect("deserialize set_frame");
        let norm = normalize_bridge_event(ev).expect("normalize set_frame");
        match norm {
            BridgeEvent::DecodedFrame { slot, width, height, transition, rgba, .. } => {
                assert_eq!(slot, "deck::key_0");
                assert_eq!((width, height), (1, 1));
                assert_eq!(&*rgba, &[255, 0, 128, 255]);
                let tr = transition.expect("transition preserved");
                assert_eq!(tr.kind, "slide_left");
                assert_eq!(tr.duration_ms, Some(240));
            }
            other => panic!("unexpected normalized event: {other:?}"),
        }

        let media_json = r#"{"event":"set_media","slot":"deck::key_1","media_path":"/tmp/a.png","transition":{"kind":"pop"}}"#;
        let mev: BridgeEvent = serde_json::from_str(media_json).expect("deserialize set_media");
        match mev {
            BridgeEvent::SetMedia { slot, media_path, transition, .. } => {
                assert_eq!(slot, "deck::key_1");
                assert_eq!(media_path, "/tmp/a.png");
                let tr = transition.expect("media transition");
                assert_eq!(tr.kind, "pop");
                assert_eq!(tr.duration_ms, None);
            }
            other => panic!("unexpected media event: {other:?}"),
        }
    }

    #[test]
    fn slot_ownership_drops_stale_cross_page_native_events_and_allows_global_events() {
        let owners = Mutex::new(HashMap::new());
        owners
            .lock()
            .unwrap()
            .insert("DECK_A::key_0".into(), "com_oparada_BallistaOBS".into());
        owners
            .lock()
            .unwrap()
            .insert("DECK_A::ma_key_4_s1".into(), "com_oparada_BallistaOBS".into());

        // Active owner passes for both physical and virtual slots
        assert!(is_slot_owned_by(&owners, "DECK_A::key_0", "com_oparada_BallistaOBS"));
        assert!(is_slot_owned_by(&owners, "DECK_A::ma_key_4_s1", "com_oparada_BallistaOBS"));
        assert!(!is_slot_owned_by(&owners, "DECK_A::key_0", "com_oparada_MusicAssistant"));

        // Simulating page swipe: slot_owners cleared & reassigned to Page 1 MusicAssistant
        owners.lock().unwrap().retain(|k, _| !k.starts_with("DECK_A::"));
        assert!(!is_slot_owned_by(&owners, "DECK_A::key_0", "com_oparada_BallistaOBS"));

        owners
            .lock()
            .unwrap()
            .insert("DECK_A::key_0".into(), "com_oparada_MusicAssistant".into());
        assert!(!is_slot_owned_by(&owners, "DECK_A::key_0", "com_oparada_BallistaOBS"));
        assert!(is_slot_owned_by(&owners, "DECK_A::key_0", "com_oparada_MusicAssistant"));

        // Global plugin events have no slot target so they always pass through
        let global_ev = BridgeEvent::PluginSettingsRows {
            plugin_id: "com_oparada_BallistaOBS".into(),
            rows: vec![],
        };
        assert_eq!(bridge_event_slot(&global_ev), None);
        let slot_ev = BridgeEvent::SetMedia {
            slot: "DECK_A::key_0".into(),
            media_path: "/tmp/obs.png".into(),
            size: None,
            valign: None,
            halign: None,
            state: None,
            transition: None,
        };
        assert_eq!(bridge_event_slot(&slot_ev), Some("DECK_A::key_0"));
    }
}
