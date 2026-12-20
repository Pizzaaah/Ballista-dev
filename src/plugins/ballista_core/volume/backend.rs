use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt;

pub const DEFAULT_SINK_TOKEN: &str = "@DEFAULT_AUDIO_SINK@";
pub const DEFAULT_SOURCE_TOKEN: &str = "@DEFAULT_AUDIO_SOURCE@";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetKind {
    Sink,
    Source,
    App,
}

impl TargetKind {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "source" | "input" => Self::Source,
            "app" | "application" => Self::App,
            _ => Self::Sink,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sink => "sink",
            Self::Source => "source",
            Self::App => "app",
        }
    }

    pub fn default_label(self) -> &'static str {
        match self {
            Self::Sink => "Output",
            Self::Source => "Input",
            Self::App => "App",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceEntry {
    pub id: u32,
    pub node_name: String,
    pub display_name: String,
    pub icon_name: Option<String>,
    pub volume_pct: i32,
    pub muted: bool,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppStreamEntry {
    pub id: u32,
    pub name: String,
    pub binary: String,
    pub icon_name: Option<String>,
    pub volume_pct: i32,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTargetStatus {
    pub volume_pct: i32,
    pub muted: bool,
    pub display_name: String,
    pub node_name: String,
    pub icon_name: Option<String>,
    pub is_default: bool,
    pub available: bool,
    pub node_ids: Vec<u32>,
}

impl Default for AudioTargetStatus {
    fn default() -> Self {
        Self {
            volume_pct: 50,
            muted: false,
            display_name: "System Output".to_string(),
            node_name: String::new(),
            icon_name: None,
            is_default: true,
            available: false,
            node_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AudioGraphSnapshot {
    pub sinks: Vec<AudioDeviceEntry>,
    pub sources: Vec<AudioDeviceEntry>,
    pub apps: Vec<AppStreamEntry>,
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
    pub version: u64,
}

impl AudioGraphSnapshot {
    /// Returns `true` when PipeWire's current system default for `kind` is a WaveController
    /// virtual node (so core Volume Control must not target `@DEFAULT_AUDIO_SINK@`/`SOURCE@`).
    pub fn default_is_wavecontroller(&self, kind: TargetKind) -> bool {
        match kind {
            TargetKind::Sink => {
                self.default_sink
                    .as_deref()
                    .is_some_and(|n| is_wavecontroller_virtual_node(n, ""))
                    || self.sinks.iter().any(|s| {
                        s.is_default
                            && is_wavecontroller_virtual_node(&s.node_name, &s.display_name)
                    })
            }
            TargetKind::Source => {
                self.default_source
                    .as_deref()
                    .is_some_and(|n| is_wavecontroller_virtual_node(n, ""))
                    || self.sources.iter().any(|s| {
                        s.is_default
                            && is_wavecontroller_virtual_node(&s.node_name, &s.display_name)
                    })
            }
            TargetKind::App => false,
        }
    }

    /// Returns a copy of this snapshot with all WaveController-managed virtual PipeWire nodes
    /// removed from `sinks`, `sources`, and `apps`, while preserving `default_sink`/`default_source`
    /// metadata so callers can tell when WaveController owns the OS default.
    pub fn without_wavecontroller(&self) -> Self {
        Self {
            sinks: self
                .sinks
                .iter()
                .filter(|s| !is_wavecontroller_virtual_node(&s.node_name, &s.display_name))
                .cloned()
                .collect(),
            sources: self
                .sources
                .iter()
                .filter(|s| !is_wavecontroller_virtual_node(&s.node_name, &s.display_name))
                .cloned()
                .collect(),
            apps: self
                .apps
                .iter()
                .filter(|a| !is_wavecontroller_virtual_node(&a.binary, &a.name))
                .cloned()
                .collect(),
            default_sink: self.default_sink.clone(),
            default_source: self.default_source.clone(),
            version: self.version,
        }
    }
}

/// Returns `true` for virtual PipeWire nodes created and managed by WaveController
/// (output mixes, virtual source mixes, group-channel sinks, submix/FX loopbacks, meters).
/// Physical Elgato hardware nodes (e.g. `alsa_output.usb-Elgato_Systems_Elgato_Wave_XLR...`)
/// intentionally return `false`.
pub fn is_wavecontroller_virtual_node(node_name: &str, display_name: &str) -> bool {
    let n = node_name.trim().to_ascii_lowercase();
    let d = display_name.trim().to_ascii_lowercase();
    n.starts_with("wavecontroller_")
        || n.starts_with("output.wavecontroller_")
        || n.starts_with("input.wavecontroller_")
        || n == "wavecontroller"
        || n.starts_with("wave_meter_")
        || n == "wave_mic_monitor"
        || n.starts_with("output.wave_mic_monitor")
        || n.starts_with("input.wave_mic_monitor")
        || n == "wave_sink_monitor"
        || n.starts_with("output.wave_sink_monitor")
        || n.starts_with("input.wave_sink_monitor")
        || d.starts_with("wavecontroller ")
        || d.starts_with("wavecontroller_")
        || d == "wavecontroller"
}

/// Ensures spawned PipeWire helper subprocesses receive `SIGTERM` if Ballista exits unexpectedly.
pub(crate) fn apply_pdeathsig(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cmd;
}

/// Converts PipeWire's linear amplitude channel volume to WirePlumber/GNOME perceptual percent
/// using the standard cubic curve (`pct = cbrt(linear) * 100`).
pub(crate) fn linear_to_pct(linear: f64) -> i32 {
    if !linear.is_finite() || linear <= 0.0 {
        return 0;
    }
    (linear.cbrt() * 100.0).round().clamp(0.0, 200.0) as i32
}

/// Formats volume percentage or decibels cleanly for DX/Slider cards and LCD keys.
/// Negative `vol_pct` represents an unavailable / unassigned target and formats as `"--"`.
pub fn format_volume_text(vol_pct: i32, muted: bool, use_db: bool) -> String {
    if vol_pct < 0 {
        return "--".to_string();
    }
    if muted {
        return "MUTE".to_string();
    }
    let v = vol_pct.clamp(0, 150);
    if !use_db {
        return format!("{v}%");
    }
    if v <= 0 {
        "-inf dB".to_string()
    } else if v == 100 {
        "0.0 dB".to_string()
    } else {
        // PipeWire cubic volume corresponds to 60 * log10(pct / 100) dB;
        // 20 * log10 matches WaveController's familiar dB display scale.
        let db = 20.0 * ((v as f64) / 100.0).log10();
        if db > 0.0 {
            format!("+{db:.1} dB")
        } else {
            format!("{db:.1} dB")
        }
    }
}

#[derive(Debug, Clone)]
struct PwNodeState {
    id: u32,
    media_class: String,
    node_name: String,
    node_description: String,
    node_nick: String,
    app_name: String,
    app_binary: String,
    icon_name: Option<String>,
    device_id: Option<u32>,
    card_profile_device: Option<u32>,
    volume_pct: i32,
    muted: bool,
}

#[derive(Debug, Clone, Copy)]
struct RouteVol {
    volume_pct: i32,
    muted: bool,
}

#[derive(Default)]
pub(crate) struct PwGraphParser {
    nodes: HashMap<u32, PwNodeState>,
    /// Keyed by `(device_id, card_profile_device, is_input)` -> Route volume/mute.
    device_routes: HashMap<(u32, u32, bool), RouteVol>,
    default_metadata_ids: HashSet<u32>,
    default_sink: Option<String>,
    configured_default_sink: Option<String>,
    default_source: Option<String>,
    configured_default_source: Option<String>,
}

fn is_internal_plumbing_node(node_name: &str, app_name: &str) -> bool {
    let lower = node_name.to_ascii_lowercase();
    let app_lower = app_name.to_ascii_lowercase();
    lower.starts_with("ballista_vu_")
        || lower.starts_with("vcp_monitor_")
        || lower.starts_with("wave_meter_")
        || lower == "wave_mic_monitor"
        || lower.starts_with("output.wave_mic_monitor")
        || lower.starts_with("input.wave_mic_monitor")
        || lower == "wave_sink_monitor"
        || lower.starts_with("output.wave_sink_monitor")
        || lower.starts_with("input.wave_sink_monitor")
        || lower.starts_with("output.wavecontroller_submix_")
        || lower.starts_with("input.wavecontroller_submix_")
        || lower.starts_with("wavecontroller_submix_")
        || lower.starts_with("output.wavecontroller_fx_")
        || lower.starts_with("input.wavecontroller_fx_")
        || lower.starts_with("wavecontroller_fx_")
        || lower.ends_with(".monitor")
        || app_lower.starts_with("ballista_vu_")
        || app_lower == "pavucontrol"
        || app_lower == "org.pulseaudio.pavucontrol"
}

fn extract_props_volume(
    props_list: &[Value],
    prev: Option<(i32, bool)>,
) -> Option<(i32, bool)> {
    for entry in props_list {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let has_ch = obj.contains_key("channelVolumes");
        let has_vol = obj.contains_key("volume");
        let has_mute = obj.contains_key("mute");
        let has_soft_mute = obj.contains_key("softMute");
        if !has_ch && !has_vol && !has_mute && !has_soft_mute {
            continue;
        }
        let mute_val = obj.get("mute").and_then(|v| v.as_bool());
        let soft_mute_val = obj.get("softMute").and_then(|v| v.as_bool());
        let muted = if mute_val.is_some() || soft_mute_val.is_some() {
            mute_val.unwrap_or(false) || soft_mute_val.unwrap_or(false)
        } else {
            prev.map(|p| p.1).unwrap_or(false)
        };

        let parsed_vol = obj
            .get("channelVolumes")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                let vals: Vec<f64> = arr.iter().filter_map(|x| x.as_f64()).collect();
                if vals.is_empty() {
                    None
                } else {
                    Some(vals.iter().sum::<f64>() / vals.len() as f64)
                }
            })
            .or_else(|| obj.get("volume").and_then(|v| v.as_f64()))
            .map(linear_to_pct);

        let vol_pct = parsed_vol.unwrap_or_else(|| prev.map(|p| p.0).unwrap_or(100));

        return Some((vol_pct, muted));
    }
    None
}

fn val_to_u32(v: &Value) -> Option<u32> {
    v.as_u64()
        .map(|n| n as u32)
        .or_else(|| v.as_str().and_then(|s| s.parse::<u32>().ok()))
}

impl PwGraphParser {
    pub(crate) fn apply_batch(&mut self, batch: &[Value]) -> bool {
        let mut changed = false;

        for obj in batch {
            let Some(id) = obj.get("id").and_then(val_to_u32) else {
                continue;
            };

            // Object removal: `{ "id": 55, "info": null }`
            if obj.get("info").is_some_and(|v| v.is_null()) && obj.get("metadata").is_none() {
                if self.nodes.remove(&id).is_some() {
                    changed = true;
                }
                let before = self.device_routes.len();
                self.device_routes.retain(|&(dev_id, _, _), _| dev_id != id);
                if self.device_routes.len() != before {
                    changed = true;
                }
                if self.default_metadata_ids.remove(&id) {
                    changed = true;
                }
                continue;
            }

            let obj_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");

            // 1. Default Metadata (default.audio.sink / default.audio.source)
            let is_default_meta = obj_type == "PipeWire:Interface:Metadata"
                && obj
                    .get("props")
                    .and_then(|p| p.get("metadata.name"))
                    .and_then(|v| v.as_str())
                    == Some("default");
            if is_default_meta {
                self.default_metadata_ids.insert(id);
            }
            if is_default_meta || self.default_metadata_ids.contains(&id) {
                if let Some(meta_arr) = obj.get("metadata").and_then(|v| v.as_array()) {
                    for entry in meta_arr {
                        let key = entry.get("key").and_then(|v| v.as_str()).unwrap_or("");
                        let name_val = entry
                            .get("value")
                            .and_then(|v| {
                                v.get("name")
                                    .and_then(|n| n.as_str())
                                    .map(|s| s.to_string())
                                    .or_else(|| {
                                        v.as_str().and_then(|raw| {
                                            serde_json::from_str::<Value>(raw)
                                                .ok()
                                                .and_then(|p| {
                                                    p.get("name")
                                                        .and_then(|n| n.as_str())
                                                        .map(|s| s.to_string())
                                                })
                                                .or_else(|| {
                                                    if raw.is_empty() {
                                                        None
                                                    } else {
                                                        Some(raw.to_string())
                                                    }
                                                })
                                        })
                                    })
                            });
                        if key == "default.audio.sink" && self.default_sink != name_val {
                            self.default_sink = name_val;
                            changed = true;
                        } else if key == "default.configured.audio.sink"
                            && self.configured_default_sink != name_val
                        {
                            self.configured_default_sink = name_val;
                            changed = true;
                        } else if key == "default.audio.source" && self.default_source != name_val {
                            self.default_source = name_val;
                            changed = true;
                        } else if key == "default.configured.audio.source"
                            && self.configured_default_source != name_val
                        {
                            self.configured_default_source = name_val;
                            changed = true;
                        }
                    }
                }
                continue;
            }

            // 2. Device Route volume/mute (ALSA hardware sinks/sources)
            if obj_type == "PipeWire:Interface:Device"
                || (obj_type.is_empty()
                    && obj
                        .get("info")
                        .and_then(|i| i.get("params"))
                        .and_then(|p| p.get("Route"))
                        .is_some())
            {
                if let Some(routes) = obj
                    .get("info")
                    .and_then(|i| i.get("params"))
                    .and_then(|p| p.get("Route"))
                    .and_then(|r| r.as_array())
                {
                    for route in routes {
                        let Some(route_dev) = route.get("device").and_then(val_to_u32) else {
                            continue;
                        };
                        let dir = route
                            .get("direction")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Output");
                        let is_input = dir.eq_ignore_ascii_case("input");
                        if let Some(rprops) = route.get("props") {
                            let key = (id, route_dev, is_input);
                            let prev_tuple =
                                self.device_routes.get(&key).map(|p| (p.volume_pct, p.muted));
                            if let Some((vol_pct, muted)) =
                                extract_props_volume(std::slice::from_ref(rprops), prev_tuple)
                            {
                                if prev_tuple != Some((vol_pct, muted)) {
                                    self.device_routes.insert(key, RouteVol { volume_pct: vol_pct, muted });
                                    changed = true;
                                }
                            }
                        }
                    }
                }
                continue;
            }

            // 3. Nodes (Sinks, Sources, Application Output Streams)
            let is_node = obj_type == "PipeWire:Interface:Node"
                || (obj_type.is_empty() && self.nodes.contains_key(&id));
            if !is_node {
                continue;
            }

            let Some(info) = obj.get("info").and_then(|v| v.as_object()) else {
                continue;
            };
            let props = info.get("props").and_then(|v| v.as_object());
            let media_class = props
                .and_then(|p| p.get("media.class"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| self.nodes.get(&id).map(|n| n.media_class.clone()))
                .unwrap_or_default();

            let interesting = matches!(
                media_class.as_str(),
                "Audio/Sink" | "Audio/Source" | "Audio/Source/Virtual" | "Stream/Output/Audio"
            );
            if !interesting {
                continue;
            }

            let existing = self.nodes.get(&id).cloned();
            let prop_str = |k: &str| -> Option<String> {
                props
                    .and_then(|p| p.get(k))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            };

            let node_name = prop_str("node.name")
                .or_else(|| existing.as_ref().map(|e| e.node_name.clone()))
                .unwrap_or_default();
            let node_description = prop_str("node.description")
                .or_else(|| existing.as_ref().map(|e| e.node_description.clone()))
                .unwrap_or_default();
            let node_nick = prop_str("node.nick")
                .or_else(|| existing.as_ref().map(|e| e.node_nick.clone()))
                .unwrap_or_default();
            let app_name = prop_str("application.name")
                .or_else(|| existing.as_ref().map(|e| e.app_name.clone()))
                .unwrap_or_default();
            let app_binary = prop_str("application.process.binary")
                .or_else(|| existing.as_ref().map(|e| e.app_binary.clone()))
                .unwrap_or_default();
            let icon_name = prop_str("application.icon-name")
                .or_else(|| prop_str("application.icon_name"))
                .or_else(|| prop_str("device.icon-name"))
                .or_else(|| existing.as_ref().and_then(|e| e.icon_name.clone()));

            let device_id = props
                .and_then(|p| p.get("device.id"))
                .and_then(val_to_u32)
                .or_else(|| existing.as_ref().and_then(|e| e.device_id));
            let card_profile_device = props
                .and_then(|p| p.get("card.profile.device"))
                .and_then(val_to_u32)
                .or_else(|| existing.as_ref().and_then(|e| e.card_profile_device));

            let prev_tuple = existing.as_ref().map(|e| (e.volume_pct, e.muted));
            let (volume_pct, muted) = info
                .get("params")
                .and_then(|p| p.get("Props"))
                .and_then(|v| v.as_array())
                .and_then(|arr| extract_props_volume(arr, prev_tuple))
                .or(prev_tuple)
                .unwrap_or((100, false));

            let new_state = PwNodeState {
                id,
                media_class,
                node_name,
                node_description,
                node_nick,
                app_name,
                app_binary,
                icon_name,
                device_id,
                card_profile_device,
                volume_pct,
                muted,
            };

            let updated = match existing {
                Some(prev) => {
                    prev.media_class != new_state.media_class
                        || prev.node_name != new_state.node_name
                        || prev.node_description != new_state.node_description
                        || prev.node_nick != new_state.node_nick
                        || prev.app_name != new_state.app_name
                        || prev.icon_name != new_state.icon_name
                        || prev.volume_pct != new_state.volume_pct
                        || prev.muted != new_state.muted
                        || prev.device_id != new_state.device_id
                        || prev.card_profile_device != new_state.card_profile_device
                }
                None => true,
            };

            if updated {
                self.nodes.insert(id, new_state);
                changed = true;
            }
        }

        changed
    }

    fn effective_node_vol(&self, node: &PwNodeState, is_input: bool) -> (i32, bool) {
        if let (Some(dev_id), Some(cpd)) = (node.device_id, node.card_profile_device) {
            if let Some(rv) = self.device_routes.get(&(dev_id, cpd, is_input)) {
                return (rv.volume_pct, rv.muted);
            }
        }
        (node.volume_pct, node.muted)
    }

    pub(crate) fn snapshot(&self, version: u64) -> AudioGraphSnapshot {
        let mut sinks = Vec::new();
        let mut sources = Vec::new();
        let mut apps = Vec::new();

        let effective_default_sink = self
            .default_sink
            .as_deref()
            .or(self.configured_default_sink.as_deref());
        let effective_default_source = self
            .default_source
            .as_deref()
            .or(self.configured_default_source.as_deref());

        for node in self.nodes.values() {
            if is_internal_plumbing_node(&node.node_name, &node.app_name) {
                continue;
            }

            match node.media_class.as_str() {
                "Audio/Sink" => {
                    let (vol, muted) = self.effective_node_vol(node, false);
                    let display = if !node.node_description.is_empty() {
                        node.node_description.clone()
                    } else if !node.node_nick.is_empty() {
                        node.node_nick.clone()
                    } else {
                        node.node_name.clone()
                    };
                    let is_default = effective_default_sink.is_some_and(|d| d == node.node_name);
                    sinks.push(AudioDeviceEntry {
                        id: node.id,
                        node_name: node.node_name.clone(),
                        display_name: display,
                        icon_name: node.icon_name.clone(),
                        volume_pct: vol,
                        muted,
                        is_default,
                    });
                }
                "Audio/Source" | "Audio/Source/Virtual" => {
                    let (vol, muted) = self.effective_node_vol(node, true);
                    let display = if !node.node_description.is_empty() {
                        node.node_description.clone()
                    } else if !node.node_nick.is_empty() {
                        node.node_nick.clone()
                    } else {
                        node.node_name.clone()
                    };
                    let is_default = effective_default_source.is_some_and(|d| d == node.node_name);
                    sources.push(AudioDeviceEntry {
                        id: node.id,
                        node_name: node.node_name.clone(),
                        display_name: display,
                        icon_name: node.icon_name.clone(),
                        volume_pct: vol,
                        muted,
                        is_default,
                    });
                }
                "Stream/Output/Audio" => {
                    // Require an application name or meaningful node name (skip anonymous loopbacks)
                    let name = if !node.app_name.is_empty() {
                        node.app_name.clone()
                    } else if !node.node_description.is_empty()
                        && !node.node_name.contains("loopback")
                    {
                        node.node_description.clone()
                    } else {
                        continue;
                    };
                    apps.push(AppStreamEntry {
                        id: node.id,
                        name,
                        binary: if !node.app_binary.is_empty() {
                            node.app_binary.clone()
                        } else {
                            node.node_name.clone()
                        },
                        icon_name: node.icon_name.clone(),
                        volume_pct: node.volume_pct,
                        muted: node.muted,
                    });
                }
                _ => {}
            }
        }

        sinks.sort_by(|a, b| {
            b.is_default
                .cmp(&a.is_default)
                .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
        });
        sources.sort_by(|a, b| {
            b.is_default
                .cmp(&a.is_default)
                .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
        });
        apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

        AudioGraphSnapshot {
            sinks,
            sources,
            apps,
            default_sink: effective_default_sink.map(|s| s.to_string()),
            default_source: effective_default_source.map(|s| s.to_string()),
            version,
        }
    }
}

fn is_default_token(kind: TargetKind, target_id: &str) -> bool {
    match kind {
        TargetKind::Sink => {
            target_id.is_empty()
                || target_id == DEFAULT_SINK_TOKEN
                || target_id == "@DEFAULT_SINK@"
        }
        TargetKind::Source => {
            target_id.is_empty()
                || target_id == DEFAULT_SOURCE_TOKEN
                || target_id == "@DEFAULT_SOURCE@"
        }
        TargetKind::App => false,
    }
}

/// Resolves a target device or application stream against an `AudioGraphSnapshot` for
/// core Volume Control, strictly excluding WaveController virtual PipeWire nodes (Option A):
/// - Any explicit `WaveController_*` target resolves as unavailable (`Select Device`).
/// - When PipeWire's OS default sink/source is a WaveController virtual node, `@DEFAULT_AUDIO_*@`
///   also resolves as unavailable (`Select Device`) rather than guessing another output or
///   mutating WaveController's virtual mixer out-of-band.
pub fn resolve_target_in_snapshot(
    snap: &AudioGraphSnapshot,
    kind: TargetKind,
    target_id: &str,
) -> AudioTargetStatus {
    match kind {
        TargetKind::Sink => {
            let want_default = is_default_token(TargetKind::Sink, target_id);
            if (want_default && snap.default_is_wavecontroller(TargetKind::Sink))
                || (!want_default && is_wavecontroller_virtual_node(target_id, ""))
            {
                return AudioTargetStatus {
                    volume_pct: -1,
                    muted: false,
                    display_name: "Select Device".to_string(),
                    node_name: String::new(),
                    icon_name: None,
                    is_default: want_default,
                    available: false,
                    node_ids: Vec::new(),
                };
            }
            let found = if want_default {
                snap.sinks
                    .iter()
                    .filter(|s| !is_wavecontroller_virtual_node(&s.node_name, &s.display_name))
                    .find(|s| s.is_default)
                    .or_else(|| {
                        snap.sinks
                            .iter()
                            .find(|s| !is_wavecontroller_virtual_node(&s.node_name, &s.display_name))
                    })
            } else {
                snap.sinks.iter().find(|s| {
                    !is_wavecontroller_virtual_node(&s.node_name, &s.display_name)
                        && (s.node_name == target_id || s.id.to_string() == target_id)
                })
            };
            if let Some(d) = found {
                AudioTargetStatus {
                    volume_pct: d.volume_pct,
                    muted: d.muted,
                    display_name: d.display_name.clone(),
                    node_name: d.node_name.clone(),
                    icon_name: d.icon_name.clone(),
                    is_default: d.is_default,
                    available: true,
                    node_ids: vec![d.id],
                }
            } else {
                AudioTargetStatus {
                    display_name: if want_default {
                        "System Output".to_string()
                    } else {
                        target_id.to_string()
                    },
                    node_name: target_id.to_string(),
                    is_default: want_default,
                    available: false,
                    ..Default::default()
                }
            }
        }
        TargetKind::Source => {
            let want_default = is_default_token(TargetKind::Source, target_id);
            if (want_default && snap.default_is_wavecontroller(TargetKind::Source))
                || (!want_default && is_wavecontroller_virtual_node(target_id, ""))
            {
                return AudioTargetStatus {
                    volume_pct: -1,
                    muted: false,
                    display_name: "Select Device".to_string(),
                    node_name: String::new(),
                    icon_name: None,
                    is_default: want_default,
                    available: false,
                    node_ids: Vec::new(),
                };
            }
            let found = if want_default {
                snap.sources
                    .iter()
                    .filter(|s| !is_wavecontroller_virtual_node(&s.node_name, &s.display_name))
                    .find(|s| s.is_default)
                    .or_else(|| {
                        snap.sources
                            .iter()
                            .find(|s| !is_wavecontroller_virtual_node(&s.node_name, &s.display_name))
                    })
            } else {
                snap.sources.iter().find(|s| {
                    !is_wavecontroller_virtual_node(&s.node_name, &s.display_name)
                        && (s.node_name == target_id || s.id.to_string() == target_id)
                })
            };
            if let Some(d) = found {
                AudioTargetStatus {
                    volume_pct: d.volume_pct,
                    muted: d.muted,
                    display_name: d.display_name.clone(),
                    node_name: d.node_name.clone(),
                    icon_name: d.icon_name.clone(),
                    is_default: d.is_default,
                    available: true,
                    node_ids: vec![d.id],
                }
            } else {
                AudioTargetStatus {
                    display_name: if want_default {
                        "System Input".to_string()
                    } else {
                        target_id.to_string()
                    },
                    node_name: target_id.to_string(),
                    is_default: want_default,
                    available: false,
                    ..Default::default()
                }
            }
        }
        TargetKind::App => {
            let needle = target_id.trim().to_ascii_lowercase();
            if needle.is_empty() || is_wavecontroller_virtual_node(&needle, "") {
                return AudioTargetStatus {
                    display_name: "App Audio".to_string(),
                    is_default: false,
                    available: false,
                    ..Default::default()
                };
            }
            let matching: Vec<&AppStreamEntry> = snap
                .apps
                .iter()
                .filter(|a| !is_wavecontroller_virtual_node(&a.binary, &a.name))
                .filter(|a| {
                    let nl = a.name.to_ascii_lowercase();
                    let bl = a.binary.to_ascii_lowercase();
                    nl == needle
                        || nl.contains(&needle)
                        || bl == needle
                        || bl.contains(&needle)
                        || a.id.to_string() == needle
                })
                .collect();
            if let Some(first) = matching.first() {
                AudioTargetStatus {
                    volume_pct: first.volume_pct,
                    muted: matching.iter().all(|a| a.muted),
                    display_name: first.name.clone(),
                    node_name: first.binary.clone(),
                    icon_name: first.icon_name.clone(),
                    is_default: false,
                    available: true,
                    node_ids: matching.iter().map(|a| a.id).collect(),
                }
            } else {
                AudioTargetStatus {
                    display_name: target_id.trim().to_string(),
                    node_name: target_id.trim().to_string(),
                    is_default: false,
                    available: false,
                    ..Default::default()
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PendingCmd {
    SetVolume {
        kind: TargetKind,
        target_id: String,
        node_ids: Vec<u32>,
        vol_pct: i32,
        max_pct: i32,
        allow_default_fallback: bool,
    },
    SetMute {
        kind: TargetKind,
        target_id: String,
        node_ids: Vec<u32>,
        mute: Option<bool>, // None = toggle
        allow_default_fallback: bool,
    },
    SetDefault {
        kind: TargetKind,
        target_id: String,
        node_id: Option<u32>,
        move_active_streams: bool,
    },
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

const OPTIMISTIC_GUARD_MS: u64 = 450;

struct SharedState {
    active_refs: usize,
    snapshot: AudioGraphSnapshot,
    version: u64,
    monitor_child: Option<Child>,
    /// Protects rapid taps / hold-to-repeat from stale in-flight `pw-dump` echoes.
    optimistic_vols: HashMap<(TargetKind, u32), (i32, Instant)>,
    optimistic_mutes: HashMap<(TargetKind, u32), (bool, Instant)>,
}

impl SharedState {
    fn apply_optimistic_guards(&mut self, snap: &mut AudioGraphSnapshot) {
        let now = Instant::now();
        let guard_dur = Duration::from_millis(OPTIMISTIC_GUARD_MS);

        self.optimistic_vols
            .retain(|_, (_, ts)| now.duration_since(*ts) < guard_dur);
        self.optimistic_mutes
            .retain(|_, (_, ts)| now.duration_since(*ts) < guard_dur);

        for s in &mut snap.sinks {
            if let Some(&(target_v, _)) = self.optimistic_vols.get(&(TargetKind::Sink, s.id)) {
                if s.volume_pct == target_v {
                    self.optimistic_vols.remove(&(TargetKind::Sink, s.id));
                } else {
                    s.volume_pct = target_v;
                }
            }
            if let Some(&(target_m, _)) = self.optimistic_mutes.get(&(TargetKind::Sink, s.id)) {
                if s.muted == target_m {
                    self.optimistic_mutes.remove(&(TargetKind::Sink, s.id));
                } else {
                    s.muted = target_m;
                }
            }
        }
        for s in &mut snap.sources {
            if let Some(&(target_v, _)) = self.optimistic_vols.get(&(TargetKind::Source, s.id)) {
                if s.volume_pct == target_v {
                    self.optimistic_vols.remove(&(TargetKind::Source, s.id));
                } else {
                    s.volume_pct = target_v;
                }
            }
            if let Some(&(target_m, _)) = self.optimistic_mutes.get(&(TargetKind::Source, s.id)) {
                if s.muted == target_m {
                    self.optimistic_mutes.remove(&(TargetKind::Source, s.id));
                } else {
                    s.muted = target_m;
                }
            }
        }
        for a in &mut snap.apps {
            if let Some(&(target_v, _)) = self.optimistic_vols.get(&(TargetKind::App, a.id)) {
                if a.volume_pct == target_v {
                    self.optimistic_vols.remove(&(TargetKind::App, a.id));
                } else {
                    a.volume_pct = target_v;
                }
            }
            if let Some(&(target_m, _)) = self.optimistic_mutes.get(&(TargetKind::App, a.id)) {
                if a.muted == target_m {
                    self.optimistic_mutes.remove(&(TargetKind::App, a.id));
                } else {
                    a.muted = target_m;
                }
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct CmdQueueState {
    /// Coalesced latest volume command per `(kind, target_id)` so rapid dial spins never backlog.
    volume_coalesced: HashMap<(TargetKind, String), PendingCmd>,
    /// Coalesced latest mute command per `(kind, target_id)` so rapid mute taps never replay stale echoes.
    mute_coalesced: HashMap<(TargetKind, String), PendingCmd>,
    immediate: Vec<PendingCmd>,
}

impl CmdQueueState {
    pub(crate) fn is_empty(&self) -> bool {
        self.immediate.is_empty()
            && self.volume_coalesced.is_empty()
            && self.mute_coalesced.is_empty()
    }

    pub(crate) fn push_mute(&mut self, kind: TargetKind, target_id: String, cmd: PendingCmd) {
        self.mute_coalesced.insert((kind, target_id), cmd);
    }

    pub(crate) fn drain_batch(&mut self) -> Vec<PendingCmd> {
        let mut batch = Vec::new();
        batch.append(&mut self.immediate);
        for (_, mcmd) in self.mute_coalesced.drain() {
            batch.push(mcmd);
        }
        for (_, vcmd) in self.volume_coalesced.drain() {
            batch.push(vcmd);
        }
        batch
    }
}

/// Shared lazy singleton PipeWire/WirePlumber audio monitor & control dispatcher.
/// Zero background subprocesses run when no `Volume Control` action is active on any deck.
pub struct PipeWireAudioService {
    state: Arc<Mutex<SharedState>>,
    cv: Arc<Condvar>,
    cmd_q: Arc<Mutex<CmdQueueState>>,
    cmd_cv: Arc<Condvar>,
    last_activity_ms: Arc<AtomicU64>,
}

static AUDIO_SERVICE_SINGLETON: OnceLock<Arc<PipeWireAudioService>> = OnceLock::new();

impl PipeWireAudioService {
    pub fn global() -> Arc<Self> {
        AUDIO_SERVICE_SINGLETON
            .get_or_init(|| {
                let state = Arc::new(Mutex::new(SharedState {
                    active_refs: 0,
                    snapshot: AudioGraphSnapshot::default(),
                    version: 0,
                    monitor_child: None,
                    optimistic_vols: HashMap::new(),
                    optimistic_mutes: HashMap::new(),
                }));
                let cv = Arc::new(Condvar::new());
                let cmd_q = Arc::new(Mutex::new(CmdQueueState::default()));
                let cmd_cv = Arc::new(Condvar::new());
                let last_activity_ms = Arc::new(AtomicU64::new(0));

                let svc = Arc::new(Self {
                    state: state.clone(),
                    cv: cv.clone(),
                    cmd_q: cmd_q.clone(),
                    cmd_cv: cmd_cv.clone(),
                    last_activity_ms: last_activity_ms.clone(),
                });

                // Background PipeWire monitor thread (lazy-parks whenever active_refs == 0)
                let st_bg = state.clone();
                let cv_bg = cv.clone();
                let act_bg = last_activity_ms.clone();
                std::thread::Builder::new()
                    .name("ballista-pw-monitor".into())
                    .spawn(move || monitor_loop(st_bg, cv_bg, act_bg))
                    .ok();

                // Background coalesced wpctl/pactl command worker
                let cq_bg = cmd_q.clone();
                let ccv_bg = cmd_cv.clone();
                let st_cmd = state.clone();
                std::thread::Builder::new()
                    .name("ballista-pw-ctl".into())
                    .spawn(move || command_worker_loop(cq_bg, ccv_bg, st_cmd))
                    .ok();

                svc
            })
            .clone()
    }

    pub fn recently_changed(&self, window: Duration) -> bool {
        let last = self.last_activity_ms.load(Ordering::Relaxed);
        if last == 0 {
            return false;
        }
        now_epoch_ms().saturating_sub(last) < window.as_millis() as u64
    }

    pub fn mark_activity(&self) {
        self.last_activity_ms.store(now_epoch_ms(), Ordering::Relaxed);
    }

    pub fn acquire(&self) {
        let mut g = self.state.lock().unwrap();
        g.active_refs += 1;
        if g.active_refs == 1 {
            self.cv.notify_all();
        }
    }

    pub fn release(&self) {
        let mut g = self.state.lock().unwrap();
        g.active_refs = g.active_refs.saturating_sub(1);
        if g.active_refs == 0 {
            if let Some(mut child) = g.monitor_child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    pub fn snapshot(&self) -> AudioGraphSnapshot {
        self.state.lock().unwrap().snapshot.clone()
    }

    /// Snapshot filtered for core `Volume Control` (excludes all WaveController virtual nodes,
    /// while `snapshot()` preserves them for `Soundboard` output routing).
    pub fn snapshot_for_volume_control(&self) -> AudioGraphSnapshot {
        self.snapshot().without_wavecontroller()
    }

    /// Returns `true` when `target_id` is excluded from core `Volume Control` because it is
    /// either an explicit WaveController virtual node or `@DEFAULT_AUDIO_*@` while WaveController
    /// holds the PipeWire system default.
    pub fn is_target_excluded(&self, kind: TargetKind, target_id: &str) -> bool {
        if is_wavecontroller_virtual_node(target_id, "") {
            return true;
        }
        if is_default_token(kind, target_id) {
            return self.snapshot().default_is_wavecontroller(kind);
        }
        false
    }

    pub fn version(&self) -> u64 {
        self.state.lock().unwrap().version
    }

    pub fn resolve_target(&self, kind: TargetKind, target_id: &str) -> AudioTargetStatus {
        let snap = self.snapshot();
        resolve_target_in_snapshot(&snap, kind, target_id)
    }

    /// Triggers an immediate one-shot PipeWire dump refresh in the background.
    pub fn request_refresh(&self) {
        let st = self.state.clone();
        std::thread::spawn(move || {
            if let Some(snap) = fetch_one_shot_snapshot() {
                let mut g = st.lock().unwrap();
                g.version = g.version.wrapping_add(1);
                let mut s = snap;
                s.version = g.version;
                g.snapshot = s;
            }
        });
    }

    pub fn set_volume(&self, kind: TargetKind, target_id: &str, vol_pct: i32, max_pct: i32) {
        let snap = self.snapshot();
        let want_default = is_default_token(kind, target_id);
        if is_wavecontroller_virtual_node(target_id, "")
            || (want_default && snap.default_is_wavecontroller(kind))
        {
            return;
        }
        let status = resolve_target_in_snapshot(&snap, kind, target_id);
        let allow_default_fallback = want_default && !snap.default_is_wavecontroller(kind);
        let clamped = vol_pct.clamp(0, max_pct.clamp(100, 150));
        let now = Instant::now();

        // Optimistic snapshot update + guard so paired 1x2 slider keys & dials stay in instant lockstep
        // and stale in-flight pw-dump echoes never fight rapid taps or hold-to-repeat.
        {
            let mut g = self.state.lock().unwrap();
            let mut touched = false;
            for &nid in &status.node_ids {
                g.optimistic_vols.insert((kind, nid), (clamped, now));
            }
            match kind {
                TargetKind::Sink => {
                    for s in &mut g.snapshot.sinks {
                        if status.node_ids.contains(&s.id) {
                            s.volume_pct = clamped;
                            touched = true;
                        }
                    }
                }
                TargetKind::Source => {
                    for s in &mut g.snapshot.sources {
                        if status.node_ids.contains(&s.id) {
                            s.volume_pct = clamped;
                            touched = true;
                        }
                    }
                }
                TargetKind::App => {
                    for a in &mut g.snapshot.apps {
                        if status.node_ids.contains(&a.id) {
                            a.volume_pct = clamped;
                            touched = true;
                        }
                    }
                }
            }
            if touched {
                g.version = g.version.wrapping_add(1);
                g.snapshot.version = g.version;
            }
        }
        self.mark_activity();

        let mut q = self.cmd_q.lock().unwrap();
        q.volume_coalesced.insert(
            (kind, target_id.to_string()),
            PendingCmd::SetVolume {
                kind,
                target_id: target_id.to_string(),
                node_ids: status.node_ids,
                vol_pct: clamped,
                max_pct: max_pct.clamp(100, 150),
                allow_default_fallback,
            },
        );
        self.cmd_cv.notify_one();
    }

    pub fn toggle_mute(&self, kind: TargetKind, target_id: &str) {
        let snap = self.snapshot();
        let want_default = is_default_token(kind, target_id);
        if is_wavecontroller_virtual_node(target_id, "")
            || (want_default && snap.default_is_wavecontroller(kind))
        {
            return;
        }
        let status = resolve_target_in_snapshot(&snap, kind, target_id);
        let allow_default_fallback = want_default && !snap.default_is_wavecontroller(kind);
        let new_mute = !status.muted;
        let now = Instant::now();

        {
            let mut g = self.state.lock().unwrap();
            let mut touched = false;
            for &nid in &status.node_ids {
                g.optimistic_mutes.insert((kind, nid), (new_mute, now));
            }
            match kind {
                TargetKind::Sink => {
                    for s in &mut g.snapshot.sinks {
                        if status.node_ids.contains(&s.id) {
                            s.muted = new_mute;
                            touched = true;
                        }
                    }
                }
                TargetKind::Source => {
                    for s in &mut g.snapshot.sources {
                        if status.node_ids.contains(&s.id) {
                            s.muted = new_mute;
                            touched = true;
                        }
                    }
                }
                TargetKind::App => {
                    for a in &mut g.snapshot.apps {
                        if status.node_ids.contains(&a.id) {
                            a.muted = new_mute;
                            touched = true;
                        }
                    }
                }
            }
            if touched {
                g.version = g.version.wrapping_add(1);
                g.snapshot.version = g.version;
            }
        }
        self.mark_activity();

        let mut q = self.cmd_q.lock().unwrap();
        q.push_mute(
            kind,
            target_id.to_string(),
            PendingCmd::SetMute {
                kind,
                target_id: target_id.to_string(),
                node_ids: status.node_ids,
                mute: Some(new_mute),
                allow_default_fallback,
            },
        );
        self.cmd_cv.notify_one();
    }

    pub fn set_default_device(&self, kind: TargetKind, target_id: &str, move_active_streams: bool) {
        if kind == TargetKind::App {
            return;
        }
        if is_default_token(kind, target_id) {
            tracing::warn!(
                "Volume Control SwitchDevice ignored: target {:?} is System Default token '{}' (select a specific device)",
                kind,
                target_id
            );
            return;
        }
        if self.is_target_excluded(kind, target_id) {
            tracing::warn!(
                "Volume Control SwitchDevice ignored: target {:?} '{}' is excluded (WaveController virtual node)",
                kind,
                target_id
            );
            return;
        }
        let status = self.resolve_target(kind, target_id);
        if !status.available
            || status.node_name.is_empty()
            || is_wavecontroller_virtual_node(&status.node_name, &status.display_name)
        {
            tracing::warn!(
                "Volume Control SwitchDevice skipped: target {:?} '{}' unavailable or virtual (available={}, resolved_name='{}', node_ids={:?})",
                kind,
                target_id,
                status.available,
                status.node_name,
                status.node_ids
            );
            return;
        }
        let node_id = status.node_ids.first().copied();
        tracing::info!(
            "Volume Control SwitchDevice: setting default {:?} -> '{}' ('{}', node_id={:?}, move_streams={})",
            kind,
            status.node_name,
            status.display_name,
            node_id,
            move_active_streams
        );

        {
            let mut g = self.state.lock().unwrap();
            match kind {
                TargetKind::Sink => {
                    g.snapshot.default_sink = Some(status.node_name.clone());
                    for s in &mut g.snapshot.sinks {
                        s.is_default = s.node_name == status.node_name;
                    }
                }
                TargetKind::Source => {
                    g.snapshot.default_source = Some(status.node_name.clone());
                    for s in &mut g.snapshot.sources {
                        s.is_default = s.node_name == status.node_name;
                    }
                }
                TargetKind::App => {}
            }
            g.version = g.version.wrapping_add(1);
            g.snapshot.version = g.version;
        }
        self.mark_activity();

        let mut q = self.cmd_q.lock().unwrap();
        q.immediate.push(PendingCmd::SetDefault {
            kind,
            target_id: status.node_name,
            node_id,
            move_active_streams,
        });
        self.cmd_cv.notify_one();
    }
}

fn fetch_one_shot_snapshot() -> Option<AudioGraphSnapshot> {
    let mut cmd = Command::new("pw-dump");
    cmd.arg("-N").env("LC_ALL", "C");
    apply_pdeathsig(&mut cmd);
    if let Ok(out) = cmd.output() {
        if out.status.success() {
            if let Ok(batch) = serde_json::from_slice::<Vec<Value>>(&out.stdout) {
                let mut parser = PwGraphParser::default();
                parser.apply_batch(&batch);
                return Some(parser.snapshot(1));
            }
        }
    }
    fetch_pactl_fallback_snapshot()
}

fn monitor_loop(
    state: Arc<Mutex<SharedState>>,
    cv: Arc<Condvar>,
    last_activity_ms: Arc<AtomicU64>,
) {
    loop {
        // Park with 0 CPU & 0 subprocesses whenever no Volume actions are loaded
        {
            let mut g = state.lock().unwrap();
            while g.active_refs == 0 {
                g = cv.wait(g).unwrap();
            }
        }

        if run_pw_dump_monitor(&state, &last_activity_ms) {
            continue;
        }

        // Legacy PulseAudio fallback when pw-dump isn't installed
        if run_pactl_fallback_poll(&state, &last_activity_ms) {
            continue;
        }

        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Streams JSON object arrays emitted by `pw-dump -m -N` with zero lookahead blocking.
fn run_pw_dump_monitor(
    state: &Arc<Mutex<SharedState>>,
    last_activity_ms: &Arc<AtomicU64>,
) -> bool {
    let mut cmd = Command::new("pw-dump");
    cmd.args(["-m", "-N"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    apply_pdeathsig(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return false,
    };

    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };

    {
        let mut g = state.lock().unwrap();
        if g.active_refs == 0 {
            let _ = child.kill();
            let _ = child.wait();
            return true;
        }
        g.monitor_child = Some(child);
    }

    let mut parser = PwGraphParser::default();
    let mut reader = BufReader::new(stdout);
    let mut buf = String::new();
    let mut line = String::new();
    let mut depth: i32 = 0;
    let mut in_str = false;
    let mut escaped = false;

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }

        for ch in line.chars() {
            if in_str {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_str = false;
                }
            } else {
                match ch {
                    '"' => in_str = true,
                    '[' | '{' => depth += 1,
                    ']' | '}' => depth = (depth - 1).max(0),
                    _ => {}
                }
            }
        }

        if depth > 0 || !buf.is_empty() || line.trim_start().starts_with('[') {
            buf.push_str(&line);
        }

        if depth == 0 && !buf.is_empty() {
            if let Ok(batch) = serde_json::from_str::<Vec<Value>>(&buf) {
                if parser.apply_batch(&batch) {
                    let mut g = state.lock().unwrap();
                    let next_ver = g.version.wrapping_add(1);
                    let mut snap = parser.snapshot(next_ver);
                    g.apply_optimistic_guards(&mut snap);
                    g.version = next_ver;
                    g.snapshot = snap;
                    last_activity_ms.store(now_epoch_ms(), Ordering::Relaxed);
                }
            }
            buf.clear();
            in_str = false;
            escaped = false;
        }

        if state.lock().unwrap().active_refs == 0 {
            break;
        }
    }

    // Reap child cleanly
    let child_opt = state.lock().unwrap().monitor_child.take();
    if let Some(mut c) = child_opt {
        let _ = c.kill();
        let _ = c.wait();
    }
    true
}

fn fetch_pactl_fallback_snapshot() -> Option<AudioGraphSnapshot> {
    let mut cmd = Command::new("pactl");
    cmd.args(["info"]).env("LC_ALL", "C");
    let info_out = cmd.output().ok()?;
    if !info_out.status.success() {
        return None;
    }
    let info_txt = String::from_utf8_lossy(&info_out.stdout);
    let mut default_sink = None;
    let mut default_source = None;
    for line in info_txt.lines() {
        if let Some(rest) = line.strip_prefix("Default Sink:") {
            default_sink = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("Default Source:") {
            default_source = Some(rest.trim().to_string());
        }
    }

    let parse_devs = |kind: &str, def: Option<&str>| -> Vec<AudioDeviceEntry> {
        let mut c = Command::new("pactl");
        c.args(["list", kind]).env("LC_ALL", "C");
        let Ok(out) = c.output() else {
            return Vec::new();
        };
        let txt = String::from_utf8_lossy(&out.stdout);
        let mut devs = Vec::new();
        let mut id: u32 = 0;
        let mut name = String::new();
        let mut desc = String::new();
        let mut muted = false;
        let mut vol = 100;
        let flush = |devs: &mut Vec<AudioDeviceEntry>,
                     id: u32,
                     name: &str,
                     desc: &str,
                     muted: bool,
                     vol: i32| {
            if !name.is_empty() && !is_internal_plumbing_node(name, "") {
                devs.push(AudioDeviceEntry {
                    id,
                    node_name: name.to_string(),
                    display_name: if desc.is_empty() {
                        name.to_string()
                    } else {
                        desc.to_string()
                    },
                    icon_name: None,
                    volume_pct: vol,
                    muted,
                    is_default: def == Some(name),
                });
            }
        };
        for line in txt.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("Sink #").or_else(|| t.strip_prefix("Source #")) {
                flush(&mut devs, id, &name, &desc, muted, vol);
                id = rest.trim().parse().unwrap_or(0);
                name.clear();
                desc.clear();
                muted = false;
                vol = 100;
            } else if let Some(rest) = t.strip_prefix("Name:") {
                name = rest.trim().to_string();
            } else if let Some(rest) = t.strip_prefix("Description:") {
                desc = rest.trim().to_string();
            } else if let Some(rest) = t.strip_prefix("Mute:") {
                muted = rest.trim().eq_ignore_ascii_case("yes");
            } else if t.starts_with("Volume:") {
                if let Some(pct_pos) = t.find('%') {
                    let prefix = &t[..pct_pos];
                    let digits: String = prefix
                        .chars()
                        .rev()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    if let Ok(v) = digits.parse::<i32>() {
                        vol = v;
                    }
                }
            }
        }
        flush(&mut devs, id, &name, &desc, muted, vol);
        devs
    };

    let sinks = parse_devs("sinks", default_sink.as_deref());
    let sources = parse_devs("sources", default_source.as_deref());
    Some(AudioGraphSnapshot {
        sinks,
        sources,
        apps: Vec::new(),
        default_sink,
        default_source,
        version: 1,
    })
}

fn run_pactl_fallback_poll(
    state: &Arc<Mutex<SharedState>>,
    last_activity_ms: &Arc<AtomicU64>,
) -> bool {
    let Some(mut snap) = fetch_pactl_fallback_snapshot() else {
        return false;
    };
    {
        let mut g = state.lock().unwrap();
        let next_ver = g.version.wrapping_add(1);
        snap.version = next_ver;
        g.apply_optimistic_guards(&mut snap);
        g.version = next_ver;
        g.snapshot = snap;
        last_activity_ms.store(now_epoch_ms(), Ordering::Relaxed);
    }
    std::thread::sleep(Duration::from_millis(750));
    true
}

fn command_worker_loop(
    cmd_q: Arc<Mutex<CmdQueueState>>,
    cmd_cv: Arc<Condvar>,
    _state: Arc<Mutex<SharedState>>,
) {
    loop {
        let cmds: Vec<PendingCmd> = {
            let mut q = cmd_q.lock().unwrap();
            while q.is_empty() {
                q = cmd_cv.wait(q).unwrap();
            }
            q.drain_batch()
        };

        for cmd in cmds {
            execute_pending_cmd(cmd);
        }
    }
}

fn run_quiet(program: &str, args: &[&str]) -> bool {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    match cmd.output() {
        Ok(out) if out.status.success() => true,
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            tracing::debug!(
                "Volume backend command failed: {} {} (status={:?}, stderr={:?})",
                program,
                args.join(" "),
                out.status.code(),
                stderr.trim()
            );
            false
        }
        Err(e) => {
            tracing::debug!(
                "Volume backend command failed to spawn: {} {} ({})",
                program,
                args.join(" "),
                e
            );
            false
        }
    }
}

fn run_cmd_capture(program: &str, args: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    match cmd.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(format!("status={:?} stderr={:?}", out.status.code(), stderr))
        }
        Err(e) => Err(format!("spawn error: {e}")),
    }
}

/// Parses `pactl list short sinks/sources` to locate `target_name`'s numeric index
/// and identify any WaveController virtual or internal plumbing device indices that
/// must never have their routed streams touched.
pub(crate) fn parse_pactl_short_devices(
    short_output: &str,
    target_name: &str,
) -> (Option<u32>, HashSet<u32>) {
    let mut target_idx = None;
    let mut excluded = HashSet::new();
    for line in short_output.lines() {
        let mut cols = line.split('\t');
        let Some(id_str) = cols.next() else {
            continue;
        };
        let Some(name) = cols.next() else {
            continue;
        };
        let Ok(idx) = id_str.trim().parse::<u32>() else {
            continue;
        };
        let name = name.trim();
        if name == target_name {
            target_idx = Some(idx);
        }
        if is_wavecontroller_virtual_node(name, "") || is_internal_plumbing_node(name, "") {
            excluded.insert(idx);
        }
    }
    (target_idx, excluded)
}

fn unquote_pactl_prop(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

/// Parses `pactl list sink-inputs` / `pactl list source-outputs` and returns active stream IDs
/// that should be migrated to the newly selected default hardware device. Strictly exempts:
/// - Streams currently routed through any WaveController virtual sink/source (`excluded_dev_indices`)
/// - WaveController loopbacks/meters, Ballista VU meters, `pavucontrol`, and peak-detect taps
///
/// Note: intentionally does NOT skip streams whose `Sink:`/`Source:` transiently matches the
/// new target index — on WirePlumber 0.4.x / pipewire-pulse, `pactl list sink-inputs` briefly
/// reports the new default index right after `set-default-sink` before `restore-stream` snaps
/// pinned streams back; issuing an idempotent `pactl move-sink-input` commits the new target
/// in WirePlumber on the first press.
pub(crate) fn parse_pactl_movable_stream_ids(
    list_output: &str,
    excluded_dev_indices: &HashSet<u32>,
    is_source: bool,
) -> Vec<u32> {
    let header_prefix = if is_source {
        "Source Output #"
    } else {
        "Sink Input #"
    };
    let dev_prefix = if is_source { "Source:" } else { "Sink:" };

    let mut result = Vec::new();
    let mut cur_id: Option<u32> = None;
    let mut cur_dev: Option<u32> = None;
    let mut app_name = String::new();
    let mut node_name = String::new();
    let mut media_name = String::new();
    let mut media_role = String::new();

    let flush = |result: &mut Vec<u32>,
                 cur_id: Option<u32>,
                 cur_dev: Option<u32>,
                 app_name: &str,
                 node_name: &str,
                 media_name: &str,
                 media_role: &str| {
        let Some(id) = cur_id else {
            return;
        };
        if let Some(d) = cur_dev {
            if excluded_dev_indices.contains(&d) {
                return;
            }
        }
        if is_wavecontroller_virtual_node(node_name, app_name)
            || is_wavecontroller_virtual_node(media_name, "")
            || is_internal_plumbing_node(node_name, app_name)
            || is_internal_plumbing_node(media_name, "")
        {
            return;
        }
        if is_source
            && (media_name.eq_ignore_ascii_case("Peak detect")
                || media_role.eq_ignore_ascii_case("event"))
        {
            return;
        }
        result.push(id);
    };

    for line in list_output.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix(header_prefix) {
            flush(
                &mut result,
                cur_id,
                cur_dev,
                &app_name,
                &node_name,
                &media_name,
                &media_role,
            );
            cur_id = rest.trim().parse::<u32>().ok();
            cur_dev = None;
            app_name.clear();
            node_name.clear();
            media_name.clear();
            media_role.clear();
        } else if let Some(rest) = t.strip_prefix(dev_prefix) {
            cur_dev = rest.trim().parse::<u32>().ok();
        } else if let Some((k, v)) = t.split_once('=') {
            match k.trim() {
                "application.name" => app_name = unquote_pactl_prop(v),
                "node.name" => node_name = unquote_pactl_prop(v),
                "media.name" => media_name = unquote_pactl_prop(v),
                "media.role" => media_role = unquote_pactl_prop(v),
                _ => {}
            }
        }
    }
    flush(
        &mut result,
        cur_id,
        cur_dev,
        &app_name,
        &node_name,
        &media_name,
        &media_role,
    );
    result
}

fn move_active_streams_to_device(kind: TargetKind, target_name: &str) -> usize {
    if kind == TargetKind::App || target_name.is_empty() || is_wavecontroller_virtual_node(target_name, "") {
        return 0;
    }
    let is_source = kind == TargetKind::Source;
    let short_kind = if is_source { "sources" } else { "sinks" };
    let stream_kind = if is_source {
        "source-outputs"
    } else {
        "sink-inputs"
    };
    let move_cmd = if is_source {
        "move-source-output"
    } else {
        "move-sink-input"
    };

    let Ok(short_out) = Command::new("pactl")
        .args(["list", "short", short_kind])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return 0;
    };
    if !short_out.status.success() {
        return 0;
    }
    let short_txt = String::from_utf8_lossy(&short_out.stdout);
    let (_target_idx, excluded) = parse_pactl_short_devices(&short_txt, target_name);

    let Ok(list_out) = Command::new("pactl")
        .args(["list", stream_kind])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return 0;
    };
    if !list_out.status.success() {
        return 0;
    }
    let list_txt = String::from_utf8_lossy(&list_out.stdout);
    let stream_ids = parse_pactl_movable_stream_ids(&list_txt, &excluded, is_source);

    let mut moved = 0usize;
    for sid in stream_ids {
        let sid_s = sid.to_string();
        if run_cmd_capture("pactl", &[move_cmd, &sid_s, target_name]).is_ok() {
            moved += 1;
        }
    }
    moved
}

fn execute_pending_cmd(cmd: PendingCmd) {
    match cmd {
        PendingCmd::SetVolume {
            kind,
            target_id,
            node_ids,
            vol_pct,
            max_pct,
            allow_default_fallback,
        } => {
            if is_wavecontroller_virtual_node(&target_id, "") {
                return;
            }
            let vol_str = format!("{:.2}", vol_pct as f64 / 100.0);
            let limit_str = format!("{:.2}", max_pct as f64 / 100.0);
            let mut ok = false;

            if !node_ids.is_empty() {
                for id in &node_ids {
                    let id_s = id.to_string();
                    if run_quiet("wpctl", &["set-volume", &id_s, &vol_str, "--limit", &limit_str]) {
                        ok = true;
                    }
                }
            } else if kind != TargetKind::App && allow_default_fallback {
                let wp_target = if kind == TargetKind::Source {
                    DEFAULT_SOURCE_TOKEN
                } else {
                    DEFAULT_SINK_TOKEN
                };
                ok = run_quiet(
                    "wpctl",
                    &["set-volume", wp_target, &vol_str, "--limit", &limit_str],
                );
            }

            if !ok {
                let pct_s = format!("{vol_pct}%");
                let mut fallback_ok = false;
                match kind {
                    TargetKind::Sink => {
                        let is_def = is_default_token(TargetKind::Sink, &target_id);
                        if is_def && !allow_default_fallback {
                            return;
                        }
                        let t = if is_def { "@DEFAULT_SINK@" } else { &target_id };
                        fallback_ok = run_quiet("pactl", &["set-sink-volume", t, &pct_s]);
                    }
                    TargetKind::Source => {
                        let is_def = is_default_token(TargetKind::Source, &target_id);
                        if is_def && !allow_default_fallback {
                            return;
                        }
                        let t = if is_def { "@DEFAULT_SOURCE@" } else { &target_id };
                        fallback_ok = run_quiet("pactl", &["set-source-volume", t, &pct_s]);
                    }
                    TargetKind::App => {
                        for id in &node_ids {
                            let id_s = id.to_string();
                            if run_quiet("pactl", &["set-sink-input-volume", &id_s, &pct_s]) {
                                fallback_ok = true;
                            }
                        }
                    }
                }
                if !fallback_ok {
                    tracing::warn!(
                        "Volume Control SetVolume failed for {:?} '{}' (node_ids={:?}, vol={}%)",
                        kind,
                        target_id,
                        node_ids,
                        vol_pct
                    );
                }
            }
        }
        PendingCmd::SetMute {
            kind,
            target_id,
            node_ids,
            mute,
            allow_default_fallback,
        } => {
            if is_wavecontroller_virtual_node(&target_id, "") {
                return;
            }
            let wp_val = match mute {
                Some(true) => "1",
                Some(false) => "0",
                None => "toggle",
            };
            let mut ok = false;
            if !node_ids.is_empty() {
                for id in &node_ids {
                    let id_s = id.to_string();
                    if run_quiet("wpctl", &["set-mute", &id_s, wp_val]) {
                        ok = true;
                    }
                }
            } else if kind != TargetKind::App && allow_default_fallback {
                let wp_target = if kind == TargetKind::Source {
                    DEFAULT_SOURCE_TOKEN
                } else {
                    DEFAULT_SINK_TOKEN
                };
                ok = run_quiet("wpctl", &["set-mute", wp_target, wp_val]);
            }

            if !ok {
                let pa_val = match mute {
                    Some(true) => "1",
                    Some(false) => "0",
                    None => "toggle",
                };
                let mut fallback_ok = false;
                match kind {
                    TargetKind::Sink => {
                        let is_def = is_default_token(TargetKind::Sink, &target_id);
                        if is_def && !allow_default_fallback {
                            return;
                        }
                        let t = if is_def { "@DEFAULT_SINK@" } else { &target_id };
                        fallback_ok = run_quiet("pactl", &["set-sink-mute", t, pa_val]);
                    }
                    TargetKind::Source => {
                        let is_def = is_default_token(TargetKind::Source, &target_id);
                        if is_def && !allow_default_fallback {
                            return;
                        }
                        let t = if is_def { "@DEFAULT_SOURCE@" } else { &target_id };
                        fallback_ok = run_quiet("pactl", &["set-source-mute", t, pa_val]);
                    }
                    TargetKind::App => {
                        for id in &node_ids {
                            let id_s = id.to_string();
                            if run_quiet("pactl", &["set-sink-input-mute", &id_s, pa_val]) {
                                fallback_ok = true;
                            }
                        }
                    }
                }
                if !fallback_ok {
                    tracing::warn!(
                        "Volume Control SetMute failed for {:?} '{}' (node_ids={:?}, mute={:?})",
                        kind,
                        target_id,
                        node_ids,
                        mute
                    );
                }
            }
        }
        PendingCmd::SetDefault {
            kind,
            target_id,
            node_id,
            move_active_streams,
        } => {
            if is_wavecontroller_virtual_node(&target_id, "") {
                return;
            }
            // Execute BOTH `wpctl set-default <node_id>` (WirePlumber native) and
            // `pactl set-default-sink/source <node_name>` (PulseAudio/pipewire-pulse)
            // so switching succeeds even when WirePlumber 0.4.x ignores a stale ID or
            // when pipewire-pulse needs an explicit sink-name update to move streams.
            let wp_res = if let Some(id) = node_id {
                let id_s = id.to_string();
                Some(run_cmd_capture("wpctl", &["set-default", &id_s]))
            } else {
                None
            };
            let pa_res = if !target_id.is_empty() {
                match kind {
                    TargetKind::Sink => {
                        Some(run_cmd_capture("pactl", &["set-default-sink", &target_id]))
                    }
                    TargetKind::Source => {
                        Some(run_cmd_capture("pactl", &["set-default-source", &target_id]))
                    }
                    TargetKind::App => None,
                }
            } else {
                None
            };

            let wp_ok = wp_res.as_ref().is_some_and(|r| r.is_ok());
            let pa_ok = pa_res.as_ref().is_some_and(|r| r.is_ok());

            if !wp_ok && !pa_ok {
                tracing::warn!(
                    "Volume Control SetDefault failed for {:?} '{}' (node_id={:?}, wpctl={:?}, pactl={:?})",
                    kind,
                    target_id,
                    node_id,
                    wp_res,
                    pa_res
                );
            } else if !wp_ok || !pa_ok {
                tracing::debug!(
                    "Volume Control SetDefault partial success for {:?} '{}' (node_id={:?}, wpctl={:?}, pactl={:?})",
                    kind,
                    target_id,
                    node_id,
                    wp_res,
                    pa_res
                );
            }

            if pa_ok && move_active_streams {
                // Allow WirePlumber 0.4.x / pipewire-pulse async default-node & restore-stream
                // hooks to finish before explicitly moving active hardware streams on this
                // background worker thread (prevents needing a second keypress on LTS distros).
                std::thread::sleep(Duration::from_millis(120));
                let moved = move_active_streams_to_device(kind, &target_id);
                if moved > 0 {
                    tracing::info!(
                        "Volume Control SwitchDevice: moved {} active {:?} stream(s) -> '{}'",
                        moved,
                        kind,
                        target_id
                    );
                }
            }
        }
    }
}
