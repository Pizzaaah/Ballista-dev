use crate::core::plugin_bridge::BridgeConfigRow;
use crate::native_sdk::plugin::{
    make_row, ActionContext, BallistaAction, ConfigChange, ConfigContext, HostCommand, SlotSurface,
};
use crate::plugins::ballista_core::system_metrics::{draw_cairo_text, draw_pill, parse_hex};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const DEFAULT_ELGATO_PORT: u16 = 9123;
pub const TARGET_ALL_LIGHTS: &str = "__all__";
pub const MIN_KELVIN: u32 = 2900;
pub const MAX_KELVIN: u32 = 7000;
pub const MIN_MIRED: u32 = 143;
pub const MAX_MIRED: u32 = 344;
pub const MIN_BRIGHTNESS: u8 = 3;
pub const MAX_BRIGHTNESS: u8 = 100;

const KEY_MODES: &[&str] = &[
    "Toggle On / Off",
    "Turn On",
    "Turn Off",
    "Set Brightness",
    "Adjust Brightness (+/-)",
    "Set Temperature",
    "Adjust Temperature (+/-)",
    "Preset (Brightness + Temp / Color)",
];

const DIAL_MODES: &[&str] = &[
    "Dual (Tap Strip: Brightness ↔ Temp)",
    "Brightness Only",
    "Temperature Only",
];

// Row indices
const ROW_TARGET: usize = 0;
const ROW_MODE: usize = 1;
const ROW_BRIGHTNESS: usize = 2;
const ROW_BRIGHTNESS_STEP: usize = 3;
const ROW_TEMPERATURE: usize = 4;
const ROW_TEMPERATURE_STEP: usize = 5;
const ROW_USE_COLOR: usize = 6;
const ROW_COLOR: usize = 7;
const ROW_TURN_ON_IF_OFF: usize = 8;
const ROW_MANAGE_EXPANDER: usize = 10;
const ROW_ADD_IP: usize = 11;
const ROW_ADD_NAME: usize = 12;
const ROW_BTN_ADD: usize = 13;
const ROW_BTN_IDENTIFY: usize = 14;
const ROW_BTN_REMOVE: usize = 15;
const ROW_STATUS: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedLight {
    pub id: String,
    pub ip: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub name: String,
    #[serde(default)]
    pub product_name: String,
    #[serde(default)]
    pub supports_color: bool,
}

fn default_port() -> u16 {
    DEFAULT_ELGATO_PORT
}

#[derive(Debug, Clone, PartialEq)]
pub struct LightRuntimeState {
    pub on: bool,
    pub brightness: u8,
    pub temperature_mired: u32,
    pub hue: Option<f64>,
    pub saturation: Option<f64>,
    pub online: bool,
    pub last_checked: Option<Instant>,
}

impl Default for LightRuntimeState {
    fn default() -> Self {
        Self {
            on: false,
            brightness: 50,
            temperature_mired: kelvin_to_mired(4500),
            hue: None,
            saturation: None,
            online: false,
            last_checked: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LightCommandPayload {
    pub on: bool,
    pub brightness: Option<u8>,
    pub temperature_mired: Option<u32>,
    pub hue: Option<f64>,
    pub saturation: Option<f64>,
}

impl LightCommandPayload {
    /// Pure power command (`{"on": 1}` or `{"on": 0}`) that preserves brightness,
    /// color, and active Light Strip Pro JavaScript scenes without clobbering them.
    pub fn power(on: bool) -> Self {
        Self {
            on,
            brightness: None,
            temperature_mired: None,
            hue: None,
            saturation: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AccessoryInfo {
    pub display_name: String,
    pub product_name: String,
    pub firmware_version: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LightRegistryFile {
    #[serde(default)]
    lights: Vec<SavedLight>,
}

/// Converts Kelvin (2900K..=7000K) to Elgato Mireds (344..=143).
pub fn kelvin_to_mired(kelvin: u32) -> u32 {
    let k = kelvin.clamp(MIN_KELVIN, MAX_KELVIN) as f64;
    (1_000_000.0 / k).round().clamp(MIN_MIRED as f64, MAX_MIRED as f64) as u32
}

/// Converts Elgato Mireds (143..=344) to clean studio Kelvin rounded to nearest 50K.
pub fn mired_to_kelvin(mired: u32) -> u32 {
    let m = mired.clamp(MIN_MIRED, MAX_MIRED) as f64;
    let raw = 1_000_000.0 / m;
    let rounded = ((raw / 50.0).round() as u32) * 50;
    rounded.clamp(MIN_KELVIN, MAX_KELVIN)
}

/// Parses user-entered IP/host input such as `192.168.1.50`, `192.168.1.50:9123`,
/// `http://192.168.1.50:9123/elgato/lights`, or `[::1]:9123` into `(host, port)`.
pub fn parse_host_port(raw: &str) -> Option<(String, u16)> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix("http://") {
        s = rest;
    } else if let Some(rest) = s.strip_prefix("https://") {
        s = rest;
    }
    if let Some((host_port, _)) = s.split_once('/') {
        s = host_port;
    }
    s = s.trim();
    if s.is_empty() {
        return None;
    }

    if let Some(rest) = s.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        let port = if let Some(p_str) = after.strip_prefix(':') {
            p_str.parse::<u16>().ok()?
        } else {
            DEFAULT_ELGATO_PORT
        };
        if addr.trim().is_empty() {
            return None;
        }
        return Some((addr.trim().to_string(), port));
    }

    if let Some((host, port_str)) = s.rsplit_once(':') {
        if !host.contains(':') {
            let port = port_str.parse::<u16>().ok()?;
            if host.trim().is_empty() {
                return None;
            }
            return Some((host.trim().to_string(), port));
        }
    }

    Some((s.to_string(), DEFAULT_ELGATO_PORT))
}

/// Approximates a visually accurate RGB color `(0..=1)` for a studio Kelvin temperature (`2900K..=7000K`).
pub fn kelvin_to_rgb(kelvin: u32) -> (f64, f64, f64) {
    let t = ((kelvin.clamp(MIN_KELVIN, MAX_KELVIN) as f64) - MIN_KELVIN as f64)
        / (MAX_KELVIN - MIN_KELVIN) as f64;
    if t <= 0.5 {
        // Warm amber (2900K: 1.0, 0.72, 0.36) -> Neutral white (4950K: 1.0, 0.97, 0.92)
        let u = t * 2.0;
        (1.0, 0.72 + 0.25 * u, 0.36 + 0.56 * u)
    } else {
        // Neutral white -> Crisp daylight cool white (7000K: 0.76, 0.89, 1.0)
        let u = (t - 0.5) * 2.0;
        (1.0 - 0.24 * u, 0.97 - 0.08 * u, 0.92 + 0.08 * u)
    }
}

pub fn hex_to_hsv(hex: &str) -> (f64, f64, f64) {
    let (r, g, b) = parse_hex(hex).unwrap_or((0.569, 0.275, 1.0));
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() <= 1e-6 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    let s = if max <= 1e-6 { 0.0 } else { (d / max) * 100.0 };
    let v = max * 100.0;
    (h.clamp(0.0, 359.9), s.clamp(0.0, 100.0), v.clamp(0.0, 100.0))
}

pub fn hsv_to_rgb(h: f64, s_pct: f64, v_pct: f64) -> (f64, f64, f64) {
    let s = (s_pct / 100.0).clamp(0.0, 1.0);
    let v = (v_pct / 100.0).clamp(0.0, 1.0);
    let c = v * s;
    let h_sector = (h.rem_euclid(360.0)) / 60.0;
    let x = c * (1.0 - (h_sector % 2.0 - 1.0).abs());
    let (r1, g1, b1) = if h_sector < 1.0 {
        (c, x, 0.0)
    } else if h_sector < 2.0 {
        (x, c, 0.0)
    } else if h_sector < 3.0 {
        (0.0, c, x)
    } else if h_sector < 4.0 {
        (0.0, x, c)
    } else if h_sector < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = v - c;
    (r1 + m, g1 + m, b1 + m)
}

fn format_host_header(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn resolve_socket_addr(host: &str, port: u16) -> Result<SocketAddr, String> {
    let mut addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("Invalid address '{host}:{port}': {e}"))?;
    addrs
        .next()
        .ok_or_else(|| format!("Could not resolve '{host}:{port}'"))
}

/// Minimal, zero-dependency HTTP/1.1 client for Elgato Key Light local REST API (port 9123).
pub fn elgato_http_request(
    host: &str,
    port: u16,
    method: &str,
    path: &str,
    body: Option<&str>,
    timeout: Duration,
) -> Result<(u16, String), String> {
    let addr = resolve_socket_addr(host, port)?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("Cannot reach {host}:{port} ({e})"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let body_bytes = body.unwrap_or("").as_bytes();
    let host_hdr = format_host_header(host, port);
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host_hdr}\r\nAccept: application/json\r\nConnection: close\r\n"
    );
    if !body_bytes.is_empty() || method == "PUT" || method == "POST" {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("\r\n");

    let mut req_bytes = req.into_bytes();
    req_bytes.extend_from_slice(body_bytes);
    stream
        .write_all(&req_bytes)
        .map_err(|e| format!("Write failed to {host}:{port}: {e}"))?;
    let _ = stream.flush();

    let mut raw = Vec::with_capacity(1024);
    let mut buf = [0u8; 2048];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > 256 * 1024 {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if !raw.is_empty() {
                    break;
                }
                return Err(format!("Timeout waiting for {host}:{port}"));
            }
            Err(e) => return Err(format!("Read error from {host}:{port}: {e}")),
        }
    }

    let raw_str = String::from_utf8_lossy(&raw);
    let (headers, resp_body) = raw_str
        .split_once("\r\n\r\n")
        .or_else(|| raw_str.split_once("\n\n"))
        .ok_or_else(|| format!("Malformed HTTP response from {host}:{port}"))?;

    let status_line = headers.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| format!("Missing HTTP status from {host}:{port}"))?;

    let is_chunked = headers
        .lines()
        .any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
    let decoded_body = if is_chunked {
        decode_http_chunked(resp_body)
    } else {
        resp_body.to_string()
    };

    Ok((status_code, decoded_body))
}

fn decode_http_chunked(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    loop {
        let Some((len_line, after_len)) = rest.split_once("\r\n") else {
            break;
        };
        let len_hex = len_line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(len_hex, 16) else {
            break;
        };
        if chunk_len == 0 {
            break;
        }
        let bytes = after_len.as_bytes();
        if bytes.len() < chunk_len {
            out.push_str(after_len);
            break;
        }
        out.push_str(&String::from_utf8_lossy(&bytes[..chunk_len]));
        let tail = &after_len[chunk_len..];
        rest = tail.strip_prefix("\r\n").unwrap_or(tail);
    }
    out
}

pub fn fetch_accessory_info(host: &str, port: u16) -> Result<AccessoryInfo, String> {
    let (status, body) = elgato_http_request(
        host,
        port,
        "GET",
        "/elgato/accessory-info",
        None,
        Duration::from_millis(1200),
    )?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status} from /elgato/accessory-info"));
    }
    let val: Value = serde_json::from_str(&body)
        .map_err(|e| format!("Invalid accessory-info JSON: {e}"))?;
    Ok(AccessoryInfo {
        display_name: val
            .get("displayName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string(),
        product_name: val
            .get("productName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string(),
        firmware_version: val
            .get("firmwareVersion")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string(),
    })
}

pub fn parse_lights_state_json(body: &str) -> Result<(LightRuntimeState, bool), String> {
    let val: Value = serde_json::from_str(body)
        .map_err(|e| format!("Invalid /elgato/lights JSON: {e}"))?;
    let first = val
        .get("lights")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .ok_or_else(|| "Missing lights[0] entry in response".to_string())?;

    let on = first
        .get("on")
        .and_then(|v| v.as_u64().map(|n| n != 0).or_else(|| v.as_bool()))
        .unwrap_or(false);
    let brightness = first
        .get("brightness")
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.round() as u64)))
        .map(|b| (b as u8).clamp(0, MAX_BRIGHTNESS))
        .unwrap_or(50);
    let temp = first
        .get("temperature")
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.round() as u64)))
        .filter(|&t| t > 0)
        .map(|t| (t as u32).clamp(MIN_MIRED, MAX_MIRED))
        .unwrap_or_else(|| kelvin_to_mired(4500));
    let hue = first.get("hue").and_then(|v| v.as_f64());
    let saturation = first.get("saturation").and_then(|v| v.as_f64());
    let is_scene = first.get("id").is_some() || first.get("scene").is_some();
    let supports_color = hue.is_some() || saturation.is_some() || is_scene;

    Ok((
        LightRuntimeState {
            on,
            brightness: brightness.max(MIN_BRIGHTNESS),
            temperature_mired: temp,
            hue,
            saturation,
            online: true,
            last_checked: Some(Instant::now()),
        },
        supports_color,
    ))
}

pub fn fetch_light_state(host: &str, port: u16) -> Result<(LightRuntimeState, bool), String> {
    let (status, body) = elgato_http_request(
        host,
        port,
        "GET",
        "/elgato/lights",
        None,
        Duration::from_millis(1200),
    )?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status} from /elgato/lights"));
    }
    parse_lights_state_json(&body)
}

pub fn build_put_lights_payload(cmd: &LightCommandPayload) -> String {
    let mut light_obj = serde_json::Map::new();
    light_obj.insert("on".into(), json!(if cmd.on { 1 } else { 0 }));
    // When turning OFF, send ONLY `{"on": 0}` — never attach brightness, temperature,
    // or hue/saturation, which can be rejected or re-activate Light Strip Pro / RGBIC firmware.
    if cmd.on {
        if let Some(bri) = cmd.brightness {
            light_obj.insert(
                "brightness".into(),
                json!(bri.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS)),
            );
        }
        if let (Some(h), Some(s)) = (cmd.hue, cmd.saturation) {
            light_obj.insert("hue".into(), json!(h.clamp(0.0, 359.9)));
            light_obj.insert("saturation".into(), json!(s.clamp(0.0, 100.0)));
        } else if let Some(temp) = cmd.temperature_mired {
            light_obj.insert(
                "temperature".into(),
                json!(temp.clamp(MIN_MIRED, MAX_MIRED)),
            );
        }
    }
    json!({
        "numberOfLights": 1,
        "lights": [Value::Object(light_obj)]
    })
    .to_string()
}

pub fn send_light_command(
    host: &str,
    port: u16,
    cmd: &LightCommandPayload,
) -> Result<Option<(LightRuntimeState, bool)>, String> {
    let payload = build_put_lights_payload(cmd);
    let (status, body) = elgato_http_request(
        host,
        port,
        "PUT",
        "/elgato/lights",
        Some(&payload),
        Duration::from_millis(1500),
    )?;
    if !(200..300).contains(&status) {
        let snippet: String = body.trim().chars().take(180).collect();
        return Err(format!(
            "HTTP {status} from PUT /elgato/lights (payload={payload}, body={snippet})"
        ));
    }
    if body.trim().is_empty() {
        return Ok(None);
    }
    match parse_lights_state_json(&body) {
        Ok(parsed) => Ok(Some(parsed)),
        Err(e) => {
            let snippet: String = body.trim().chars().take(180).collect();
            tracing::warn!(
                "Key Light {host}:{port} PUT /elgato/lights returned HTTP {status} with non-standard body ({e}): {snippet}"
            );
            Ok(None)
        }
    }
}

pub fn send_identify(host: &str, port: u16) -> Result<(), String> {
    let (status, _) = elgato_http_request(
        host,
        port,
        "POST",
        "/elgato/identify",
        None,
        Duration::from_millis(1200),
    )?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status} from POST /elgato/identify"));
    }
    Ok(())
}

fn registry_file_path() -> PathBuf {
    let base = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join(".local/share"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("ballista").join("key_lights.json")
}

struct ServiceInner {
    lights: Vec<SavedLight>,
    states: HashMap<String, LightRuntimeState>,
    pending_writes: HashMap<String, LightCommandPayload>,
    poll_now: bool,
    last_status: String,
    registry_path: PathBuf,
}

/// Shared background manager for all configured Elgato Key Lights.
/// Handles persistent IP registry, coalesced HTTP PUT writes, and non-blocking LAN polling.
pub struct KeyLightService {
    inner: Mutex<ServiceInner>,
    cv: Condvar,
    generation: AtomicU64,
}

static KEY_LIGHT_SERVICE: OnceLock<Arc<KeyLightService>> = OnceLock::new();

impl KeyLightService {
    pub fn global() -> Arc<Self> {
        KEY_LIGHT_SERVICE
            .get_or_init(|| {
                let path = registry_file_path();
                let loaded = Self::load_from_disk(&path);
                let mut states = HashMap::new();
                for l in &loaded {
                    states.insert(l.id.clone(), LightRuntimeState::default());
                }
                let svc = Arc::new(Self {
                    inner: Mutex::new(ServiceInner {
                        lights: loaded,
                        states,
                        pending_writes: HashMap::new(),
                        poll_now: true,
                        last_status: String::new(),
                        registry_path: path,
                    }),
                    cv: Condvar::new(),
                    generation: AtomicU64::new(1),
                });
                let bg = svc.clone();
                std::thread::Builder::new()
                    .name("ballista-keylights".into())
                    .spawn(move || bg.worker_loop())
                    .ok();
                svc
            })
            .clone()
    }

    fn load_from_disk(path: &PathBuf) -> Vec<SavedLight> {
        let Ok(raw) = fs::read_to_string(path) else {
            return Vec::new();
        };
        serde_json::from_str::<LightRegistryFile>(&raw)
            .map(|f| f.lights)
            .unwrap_or_default()
    }

    fn persist_locked(inner: &ServiceInner) {
        if let Some(parent) = inner.registry_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let doc = LightRegistryFile {
            lights: inner.lights.clone(),
        };
        if let Ok(json_str) = serde_json::to_string_pretty(&doc) {
            let tmp = inner.registry_path.with_extension("json.tmp");
            if fs::write(&tmp, json_str).is_ok() {
                let _ = fs::rename(&tmp, &inner.registry_path);
            }
        }
    }

    fn bump_gen(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn list_lights(&self) -> Vec<SavedLight> {
        self.inner.lock().unwrap().lights.clone()
    }

    pub fn last_status(&self) -> String {
        self.inner.lock().unwrap().last_status.clone()
    }

    pub fn set_status(&self, msg: impl Into<String>) {
        let mut g = self.inner.lock().unwrap();
        g.last_status = msg.into();
        self.bump_gen();
    }

    pub fn snapshot_for_target(
        &self,
        target_id: &str,
    ) -> (Vec<SavedLight>, LightRuntimeState, bool) {
        let g = self.inner.lock().unwrap();
        if g.lights.is_empty() {
            return (Vec::new(), LightRuntimeState::default(), false);
        }
        if target_id == TARGET_ALL_LIGHTS || target_id.is_empty() {
            let lights = g.lights.clone();
            let mut any_on = false;
            let mut any_online = false;
            let mut any_color = false;
            let mut bri_sum: u32 = 0;
            let mut bri_cnt: u32 = 0;
            let mut temp_sum: u32 = 0;
            let mut temp_cnt: u32 = 0;
            let mut first_hue = None;
            let mut first_sat = None;
            for l in &lights {
                if l.supports_color {
                    any_color = true;
                }
                if let Some(st) = g.states.get(&l.id) {
                    if st.online {
                        any_online = true;
                    }
                    if st.on {
                        any_on = true;
                    }
                    bri_sum += st.brightness as u32;
                    bri_cnt += 1;
                    temp_sum += st.temperature_mired;
                    temp_cnt += 1;
                    if first_hue.is_none() && st.hue.is_some() {
                        first_hue = st.hue;
                        first_sat = st.saturation;
                    }
                }
            }
            let agg = LightRuntimeState {
                on: any_on,
                brightness: if bri_cnt > 0 {
                    (bri_sum / bri_cnt) as u8
                } else {
                    50
                },
                temperature_mired: if temp_cnt > 0 {
                    temp_sum / temp_cnt
                } else {
                    kelvin_to_mired(4500)
                },
                hue: first_hue,
                saturation: first_sat,
                online: any_online,
                last_checked: Some(Instant::now()),
            };
            (lights, agg, any_color)
        } else if let Some(light) = g.lights.iter().find(|l| l.id == target_id).cloned() {
            let st = g
                .states
                .get(&light.id)
                .cloned()
                .unwrap_or_default();
            let color = light.supports_color;
            (vec![light], st, color)
        } else {
            (Vec::new(), LightRuntimeState::default(), false)
        }
    }

    /// Adds or updates a light by IP address, probing `/elgato/accessory-info` & `/elgato/lights`
    /// in a background thread so GTK never stalls.
    pub fn add_light_async(self: &Arc<Self>, raw_ip: String, optional_name: String) -> Result<String, String> {
        let (host, port) = parse_host_port(&raw_ip)
            .ok_or_else(|| "Enter a valid IP address (e.g. 192.168.1.50)".to_string())?;
        let id = format!("{host}:{port}");
        let trimmed_name = optional_name.trim().to_string();
        let initial_name = if trimmed_name.is_empty() {
            format!("Key Light ({host})")
        } else {
            trimmed_name.clone()
        };

        {
            let mut g = self.inner.lock().unwrap();
            if let Some(existing) = g.lights.iter_mut().find(|l| l.id == id) {
                if !trimmed_name.is_empty() {
                    existing.name = trimmed_name.clone();
                }
            } else {
                g.lights.push(SavedLight {
                    id: id.clone(),
                    ip: host.clone(),
                    port,
                    name: initial_name.clone(),
                    product_name: String::new(),
                    supports_color: false,
                });
                g.states.entry(id.clone()).or_default();
            }
            g.last_status = format!("Connecting to {host}:{port}…");
            Self::persist_locked(&g);
            self.bump_gen();
        }

        let svc = self.clone();
        let id_bg = id.clone();
        std::thread::spawn(move || {
            let info_res = fetch_accessory_info(&host, port);
            let state_res = fetch_light_state(&host, port);
            let mut g = svc.inner.lock().unwrap();
            if let Some(light) = g.lights.iter_mut().find(|l| l.id == id_bg) {
                if let Ok(ref info) = info_res {
                    light.product_name = info.product_name.clone();
                    if trimmed_name.is_empty() {
                        if !info.display_name.is_empty() {
                            light.name = info.display_name.clone();
                        } else if !info.product_name.is_empty() {
                            light.name = info.product_name.clone();
                        }
                    }
                    if info.product_name.to_lowercase().contains("strip") {
                        light.supports_color = true;
                    }
                }
                let fw_suffix = info_res
                    .as_ref()
                    .ok()
                    .filter(|i| !i.firmware_version.is_empty())
                    .map(|i| format!(" · fw {}", i.firmware_version))
                    .unwrap_or_default();
                match state_res {
                    Ok((st, supports_color)) => {
                        if supports_color {
                            light.supports_color = true;
                        }
                        let disp = light.name.clone();
                        let prod = light.product_name.clone();
                        let bri = st.brightness;
                        let k = mired_to_kelvin(st.temperature_mired);
                        let power = if st.on { "ON" } else { "OFF" };
                        tracing::info!(
                            "Key Light connected: '{}' ({host}:{port}, product='{}'{fw_suffix}, color={}) — {power} · {bri}% · {k}K",
                            disp,
                            prod,
                            light.supports_color
                        );
                        g.states.insert(id_bg.clone(), st);
                        g.last_status = format!("Connected '{disp}' ({host}:{port}{fw_suffix}) — {power} · {bri}% · {k}K");
                    }
                    Err(e) => {
                        let disp = light.name.clone();
                        tracing::warn!("Key Light probe failed for '{}' ({host}:{port}): {e}", disp);
                        g.last_status = format!("Saved '{disp}' ({host}:{port}) — offline ({e})");
                    }
                }
                Self::persist_locked(&g);
                svc.bump_gen();
                svc.cv.notify_all();
            }
        });

        Ok(id)
    }

    pub fn remove_light(&self, light_id: &str) -> Option<String> {
        let mut g = self.inner.lock().unwrap();
        let pos = g.lights.iter().position(|l| l.id == light_id)?;
        let removed = g.lights.remove(pos);
        g.states.remove(&removed.id);
        g.pending_writes.remove(&removed.id);
        g.last_status = format!("Removed '{}' ({})", removed.name, removed.ip);
        Self::persist_locked(&g);
        self.bump_gen();
        Some(removed.name)
    }

    pub fn identify_target_async(self: &Arc<Self>, target_id: &str) {
        let targets: Vec<SavedLight> = {
            let g = self.inner.lock().unwrap();
            if target_id == TARGET_ALL_LIGHTS || target_id.is_empty() {
                g.lights.clone()
            } else {
                g.lights
                    .iter()
                    .filter(|l| l.id == target_id)
                    .cloned()
                    .collect()
            }
        };
        if targets.is_empty() {
            self.set_status("Add a light first before identifying.");
            return;
        }
        let svc = self.clone();
        std::thread::spawn(move || {
            let mut ok_names = Vec::new();
            let mut last_err = String::new();
            for l in targets {
                match send_identify(&l.ip, l.port) {
                    Ok(()) => ok_names.push(l.name),
                    Err(e) => last_err = format!("{}: {e}", l.name),
                }
            }
            if !ok_names.is_empty() {
                svc.set_status(format!("Identified (blinked): {}", ok_names.join(", ")));
            } else if !last_err.is_empty() {
                svc.set_status(format!("Identify failed: {last_err}"));
            }
        });
    }

    /// Optimistically updates cached state for immediate UI feedback and coalesces HTTP PUT writes.
    pub fn apply_to_target<F>(&self, target_id: &str, mut transform: F)
    where
        F: FnMut(&SavedLight, &LightRuntimeState) -> LightCommandPayload,
    {
        let mut g = self.inner.lock().unwrap();
        let target_ids: Vec<String> = if target_id == TARGET_ALL_LIGHTS || target_id.is_empty() {
            g.lights.iter().map(|l| l.id.clone()).collect()
        } else {
            g.lights
                .iter()
                .filter(|l| l.id == target_id)
                .map(|l| l.id.clone())
                .collect()
        };
        if target_ids.is_empty() {
            return;
        }
        for lid in target_ids {
            let Some(light) = g.lights.iter().find(|l| l.id == lid).cloned() else {
                continue;
            };
            let cur = g.states.get(&lid).cloned().unwrap_or_default();
            let cmd = transform(&light, &cur);
            let mut optimistic = cur.clone();
            optimistic.on = cmd.on;
            if let Some(bri) = cmd.brightness {
                optimistic.brightness = bri.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS);
            }
            if let Some(m) = cmd.temperature_mired {
                optimistic.temperature_mired = m.clamp(MIN_MIRED, MAX_MIRED);
                optimistic.hue = None;
                optimistic.saturation = None;
            }
            if let (Some(h), Some(s)) = (cmd.hue, cmd.saturation) {
                optimistic.hue = Some(h);
                optimistic.saturation = Some(s);
            }
            g.states.insert(lid.clone(), optimistic);
            // Coalesce queued writes cleanly: turning OFF supersedes prior pending adjustments,
            // while consecutive ON adjustments preserve fields from the queued write.
            let merged = if let Some(prev) = g.pending_writes.remove(&lid) {
                if !cmd.on {
                    LightCommandPayload::power(false)
                } else if prev.on {
                    let (hue, sat, temp) = if cmd.hue.is_some() && cmd.saturation.is_some() {
                        (cmd.hue, cmd.saturation, None)
                    } else if cmd.temperature_mired.is_some() {
                        (None, None, cmd.temperature_mired)
                    } else {
                        (prev.hue, prev.saturation, prev.temperature_mired)
                    };
                    LightCommandPayload {
                        on: true,
                        brightness: cmd.brightness.or(prev.brightness),
                        temperature_mired: temp,
                        hue,
                        saturation: sat,
                    }
                } else {
                    cmd
                }
            } else {
                cmd
            };
            g.pending_writes.insert(lid, merged);
        }
        self.bump_gen();
        self.cv.notify_all();
    }

    fn worker_loop(&self) {
        let mut last_poll = Instant::now() - Duration::from_secs(10);
        loop {
            let (writes_batch, poll_lights) = {
                let mut g = self.inner.lock().unwrap();
                let wait_dur = if g.lights.is_empty() {
                    Duration::from_secs(30)
                } else {
                    Duration::from_millis(500)
                };
                if g.pending_writes.is_empty()
                    && !g.poll_now
                    && last_poll.elapsed() < Duration::from_secs(3)
                {
                    let (guard, _) = self.cv.wait_timeout(g, wait_dur).unwrap();
                    g = guard;
                }

                let drained: Vec<(String, LightCommandPayload)> =
                    g.pending_writes.drain().collect();
                let mut writes = Vec::new();
                for (lid, cmd) in drained {
                    if let Some(light) = g.lights.iter().find(|l| l.id == lid).cloned() {
                        writes.push((light, cmd));
                    }
                }

                let should_poll = writes.is_empty()
                    && !g.lights.is_empty()
                    && (g.poll_now || last_poll.elapsed() >= Duration::from_secs(3));
                let to_poll = if should_poll {
                    g.poll_now = false;
                    last_poll = Instant::now();
                    g.lights.clone()
                } else {
                    Vec::new()
                };

                (writes, to_poll)
            };

            if !writes_batch.is_empty() {
                for (light, cmd) in writes_batch {
                    let res = send_light_command(&light.ip, light.port, &cmd);
                    let mut g = self.inner.lock().unwrap();
                    // Skip overwriting if a newer dial rotation already superseded this write
                    if g.pending_writes.contains_key(&light.id) {
                        continue;
                    }
                    match res {
                        Ok(Some((st, supports_color))) => {
                            if supports_color {
                                if let Some(l) = g.lights.iter_mut().find(|x| x.id == light.id) {
                                    if !l.supports_color {
                                        l.supports_color = true;
                                        Self::persist_locked(&g);
                                    }
                                }
                            }
                            g.states.insert(light.id.clone(), st);
                            self.bump_gen();
                        }
                        Ok(None) => {
                            if let Some(st) = g.states.get_mut(&light.id) {
                                st.online = true;
                                st.last_checked = Some(Instant::now());
                            }
                            self.bump_gen();
                        }
                        Err(e) => {
                            tracing::warn!(
                                "Key Light '{}' ({}:{}) PUT command failed: {e}",
                                light.name,
                                light.ip,
                                light.port
                            );
                            if let Some(st) = g.states.get_mut(&light.id) {
                                if st.online {
                                    st.online = false;
                                    self.bump_gen();
                                }
                            }
                        }
                    }
                }
                continue;
            }

            if !poll_lights.is_empty() {
                for light in poll_lights {
                    let res = fetch_light_state(&light.ip, light.port);
                    let mut g = self.inner.lock().unwrap();
                    if g.pending_writes.contains_key(&light.id) {
                        continue;
                    }
                    match res {
                        Ok((st, supports_color)) => {
                            if supports_color {
                                if let Some(l) = g.lights.iter_mut().find(|x| x.id == light.id) {
                                    if !l.supports_color {
                                        l.supports_color = true;
                                        Self::persist_locked(&g);
                                    }
                                }
                            }
                            let changed = g
                                .states
                                .get(&light.id)
                                .map(|prev| {
                                    prev.on != st.on
                                        || prev.brightness != st.brightness
                                        || prev.temperature_mired != st.temperature_mired
                                        || prev.online != st.online
                                        || prev.hue != st.hue
                                        || prev.saturation != st.saturation
                                })
                                .unwrap_or(true);
                            g.states.insert(light.id.clone(), st);
                            if changed {
                                self.bump_gen();
                            }
                        }
                        Err(e) => {
                            if let Some(st) = g.states.get_mut(&light.id) {
                                if st.online {
                                    tracing::warn!(
                                        "Key Light '{}' ({}:{}) went offline during poll: {e}",
                                        light.name,
                                        light.ip,
                                        light.port
                                    );
                                    st.online = false;
                                    self.bump_gen();
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub struct KeyLightsAction {
    surface: SlotSurface,
    target_id: String,
    mode_idx: usize,
    dial_mode_idx: usize,
    dial_dual_temp_active: bool,
    target_brightness: u8,
    brightness_step: i32,
    target_kelvin: u32,
    kelvin_step: i32,
    use_color: bool,
    preset_color_hex: String,
    turn_on_if_off: bool,
    manage_expanded: bool,
    draft_ip: String,
    draft_name: String,
    last_seen_gen: u64,
}

impl KeyLightsAction {
    pub fn new() -> Self {
        Self {
            surface: SlotSurface::Key,
            target_id: TARGET_ALL_LIGHTS.to_string(),
            mode_idx: 0,
            dial_mode_idx: 0,
            dial_dual_temp_active: false,
            target_brightness: 70,
            brightness_step: 10,
            target_kelvin: 4500,
            kelvin_step: 200,
            use_color: false,
            preset_color_hex: "#9146ff".to_string(),
            turn_on_if_off: true,
            manage_expanded: false,
            draft_ip: String::new(),
            draft_name: String::new(),
            last_seen_gen: 0,
        }
    }

    fn sync_from_settings(&mut self, ctx: &ActionContext) {
        self.surface = ctx.surface;
        let tid = ctx.get_str("target_id", TARGET_ALL_LIGHTS);
        self.target_id = if tid.trim().is_empty() {
            TARGET_ALL_LIGHTS.to_string()
        } else {
            tid
        };
        self.mode_idx = ctx.get_usize("mode", 0).min(KEY_MODES.len() - 1);
        self.dial_mode_idx = ctx.get_usize("dial_mode", 0).min(DIAL_MODES.len() - 1);
        self.target_brightness = (ctx.get_f64("brightness", 70.0).round() as u8)
            .clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS);
        let default_b_step = if ctx.surface == SlotSurface::Dial {
            5.0
        } else {
            10.0
        };
        self.brightness_step = (ctx.get_f64("brightness_step", default_b_step).round() as i32)
            .clamp(-50, 50);
        self.target_kelvin = (ctx.get_f64("temperature_k", 4500.0).round() as u32)
            .clamp(MIN_KELVIN, MAX_KELVIN);
        let default_k_step = if ctx.surface == SlotSurface::Dial {
            150.0
        } else {
            200.0
        };
        self.kelvin_step = (ctx.get_f64("temperature_step", default_k_step).round() as i32)
            .clamp(-2000, 2000);
        self.use_color = ctx.get_bool("use_color", false);
        self.preset_color_hex = ctx.get_str("preset_color", "#9146ff");
        self.turn_on_if_off = ctx.get_bool("turn_on_if_off", true);
        let has_lights = !KeyLightService::global().list_lights().is_empty();
        self.manage_expanded = ctx.get_bool("manage_expanded", !has_lights);
    }

    fn active_dial_is_temp(&self) -> bool {
        match self.dial_mode_idx {
            1 => false,
            2 => true,
            _ => self.dial_dual_temp_active,
        }
    }

    fn toggle_power(&self, svc: &KeyLightService) {
        let (_, agg, _) = svc.snapshot_for_target(&self.target_id);
        let next_on = !agg.on;
        svc.apply_to_target(&self.target_id, |_l, _st| LightCommandPayload::power(next_on));
    }

    fn step_brightness(&self, svc: &KeyLightService, delta_pct: i32, turn_on_if_off: bool) {
        svc.apply_to_target(&self.target_id, |_l, st| {
            let next_bri = (st.brightness as i32 + delta_pct)
                .clamp(MIN_BRIGHTNESS as i32, MAX_BRIGHTNESS as i32) as u8;
            LightCommandPayload {
                on: if turn_on_if_off { true } else { st.on },
                brightness: Some(next_bri),
                temperature_mired: None,
                hue: None,
                saturation: None,
            }
        });
    }

    fn step_temperature(&self, svc: &KeyLightService, delta_k: i32, turn_on_if_off: bool) {
        svc.apply_to_target(&self.target_id, |_l, st| {
            let cur_k = mired_to_kelvin(st.temperature_mired) as i32;
            let next_k = (cur_k + delta_k).clamp(MIN_KELVIN as i32, MAX_KELVIN as i32) as u32;
            LightCommandPayload {
                on: if turn_on_if_off { true } else { st.on },
                brightness: None,
                temperature_mired: Some(kelvin_to_mired(next_k)),
                hue: None,
                saturation: None,
            }
        });
    }

    fn light_rgb_for_state(&self, st: &LightRuntimeState) -> (f64, f64, f64) {
        if let (Some(h), Some(s)) = (st.hue, st.saturation) {
            if s > 2.0 {
                return hsv_to_rgb(h, s, 100.0);
            }
        }
        kelvin_to_rgb(mired_to_kelvin(st.temperature_mired))
    }

    fn render_key_visual(&self, cr: &cairo::Context, w: f64, h: f64) {
        let svc = KeyLightService::global();
        let (lights, st, _) = svc.snapshot_for_target(&self.target_id);
        let min_d = w.min(h).max(24.0);
        let configured = !lights.is_empty();

        // Determine visual glow color (actual Kelvin / RGB when ON, cool dim slate when OFF)
        let (lr, lg, lb) = if configured && st.on {
            self.light_rgb_for_state(&st)
        } else if self.mode_idx == 5 {
            kelvin_to_rgb(self.target_kelvin)
        } else if self.mode_idx == 7 && self.use_color {
            parse_hex(&self.preset_color_hex).unwrap_or((0.569, 0.275, 1.0))
        } else {
            (0.55, 0.57, 0.66)
        };

        // Top compact telemetry badge (e.g. "70%", "4500K", "OFF", "ADD IP")
        let badge = if !configured {
            "ADD IP".to_string()
        } else if !st.online {
            "OFFLINE".to_string()
        } else if !st.on {
            "OFF".to_string()
        } else if self.mode_idx == 5 || self.mode_idx == 6 {
            format!("{}K", mired_to_kelvin(st.temperature_mired))
        } else {
            format!("{}%", st.brightness)
        };
        let badge_col = if !configured {
            (0.68, 0.52, 1.0)
        } else if !st.online {
            (0.95, 0.42, 0.42)
        } else if st.on {
            (lr, lg, lb)
        } else {
            (0.56, 0.58, 0.68)
        };
        draw_cairo_text(
            cr,
            &badge,
            4.0,
            (h * 0.045).max(2.5),
            (min_d * 0.13).clamp(8.5, 13.5),
            badge_col,
            true,
            pango::Alignment::Center,
            w - 8.0,
        );

        // Center crisp 8-ray sun glyph sized with clean margins below top badge and above bottom label
        let cx = w * 0.5;
        let cy = h * 0.48;
        let outer_r = (min_d * 0.195).clamp(9.0, 24.0);
        let core_r = outer_r * 0.50;
        let r_in = outer_r * 0.74;
        let r_out = outer_r * 0.94;
        let ray_w = (outer_r * 0.25).clamp(1.8, 4.6);

        let is_lit = configured && st.on;
        let bri_frac = (st.brightness as f64 / 100.0).clamp(0.03, 1.0);

        if is_lit {
            // Soft radial ambient glow proportional to brightness & live Kelvin/RGB tint
            let glow = cairo::RadialGradient::new(cx, cy, core_r * 0.2, cx, cy, outer_r * 1.28);
            glow.add_color_stop_rgba(0.0, lr, lg, lb, 0.20 + 0.28 * bri_frac);
            glow.add_color_stop_rgba(1.0, lr, lg, lb, 0.0);
            cr.arc(cx, cy, outer_r * 1.28, 0.0, 2.0 * std::f64::consts::PI);
            let _ = cr.set_source(&glow);
            let _ = cr.fill();

            let fg_alpha = 0.62 + 0.38 * bri_frac;
            cr.set_source_rgba(lr, lg, lb, fg_alpha);
            cr.arc(cx, cy, core_r, 0.0, 2.0 * std::f64::consts::PI);
            let _ = cr.fill();

            cr.set_line_width(ray_w);
            cr.set_line_cap(cairo::LineCap::Round);
            for k in 0..8 {
                let ang = (k as f64) * std::f64::consts::FRAC_PI_4;
                let (sin_a, cos_a) = ang.sin_cos();
                cr.move_to(cx + cos_a * r_in, cy + sin_a * r_in);
                cr.line_to(cx + cos_a * r_out, cy + sin_a * r_out);
                let _ = cr.stroke();
            }
        } else {
            // Clean muted ring + dim rays when OFF or unconfigured
            let dim_col = if !configured {
                (0.68, 0.52, 1.0, 0.55)
            } else {
                (0.66, 0.68, 0.76, 0.42)
            };
            cr.set_source_rgba(dim_col.0, dim_col.1, dim_col.2, dim_col.3);
            cr.set_line_width((ray_w * 0.85).clamp(1.8, 4.5));
            cr.arc(cx, cy, core_r * 0.88, 0.0, 2.0 * std::f64::consts::PI);
            let _ = cr.stroke();

            cr.set_line_width(ray_w);
            cr.set_line_cap(cairo::LineCap::Round);
            for k in 0..8 {
                let ang = (k as f64) * std::f64::consts::FRAC_PI_4;
                let (sin_a, cos_a) = ang.sin_cos();
                cr.move_to(cx + cos_a * r_in, cy + sin_a * r_in);
                cr.line_to(cx + cos_a * r_out, cy + sin_a * r_out);
                let _ = cr.stroke();
            }
        }
    }

    fn dial_card_vertical_layout(h: f64) -> (f64, f64, f64, f64, f64, f64) {
        let top_y = (h * 0.08).clamp(3.0, 12.0);
        let pill_h = (h * 0.18).clamp(10.0, 22.0);
        let header_bottom = top_y + pill_h;

        let bar_h = (h * 0.11).clamp(5.0, 13.0);
        let bot_margin = (h * 0.10).clamp(4.0, 13.0);
        let bar_y = h - bar_h - bot_margin;

        let min_gap = (h * 0.06).clamp(3.0, 9.0);
        let avail_mid = (bar_y - header_bottom - min_gap * 2.0).max(10.0);
        let box_h = (h * 0.31).min(avail_mid);
        let mid_y = header_bottom + (bar_y - header_bottom - box_h) * 0.5;
        (top_y, pill_h, mid_y, box_h, bar_y, bar_h)
    }

    fn render_dial_card(&self, cr: &cairo::Context, w: f64, h: f64) {
        let svc = KeyLightService::global();
        let (lights, st, _) = svc.snapshot_for_target(&self.target_id);
        let s = (h / 100.0).clamp(0.45, 2.0);
        let pad_x = (w * 0.05).clamp(5.0, 14.0);
        let col_gap = (w * 0.04).clamp(4.0, 10.0);
        let configured = !lights.is_empty();
        let is_temp_active = self.active_dial_is_temp();
        let (top_y, pill_h, mid_y, box_h, bar_y, bar_h) = Self::dial_card_vertical_layout(h);

        let title = if !configured {
            "Key Lights".to_string()
        } else if self.target_id == TARGET_ALL_LIGHTS || self.target_id.is_empty() {
            if lights.len() == 1 {
                lights[0].name.clone()
            } else {
                format!("All Lights ({})", lights.len())
            }
        } else {
            lights
                .first()
                .map(|l| l.name.clone())
                .unwrap_or_else(|| "Key Light".to_string())
        };

        let (pill_txt, pill_col) = if !configured {
            ("ADD IP", (0.569, 0.275, 1.0))
        } else if !st.online {
            ("OFFLINE", (0.937, 0.267, 0.267))
        } else if st.on {
            ("ON", (0.133, 0.773, 0.369))
        } else {
            ("OFF", (0.44, 0.45, 0.52))
        };

        // Top-right status pill (proportionally scaled for both 200x100 hardware & compact GUI previews)
        let pill_w = ((if pill_txt.len() >= 6 { 54.0 } else { 36.0 }) * s).clamp(22.0, 72.0);
        let pill_x = w - pad_x - pill_w;
        let pill_font = (pill_h * 0.58).clamp(6.0, 12.0);
        draw_pill(cr, pill_x, top_y, pill_w, pill_h, pill_h / 2.0);
        cr.set_source_rgba(pill_col.0, pill_col.1, pill_col.2, 0.90);
        let _ = cr.fill();
        draw_cairo_text(
            cr,
            pill_txt,
            pill_x,
            top_y + (pill_h - pill_font * 1.28).max(0.0) * 0.5,
            pill_font,
            (1.0, 1.0, 1.0),
            true,
            pango::Alignment::Center,
            pill_w,
        );

        // Top-left Light Name
        let title_font = (h * 0.145).clamp(7.5, 16.0);
        draw_cairo_text(
            cr,
            &title,
            pad_x,
            top_y + (pill_h - title_font * 1.25).max(0.0) * 0.45,
            title_font,
            (1.0, 1.0, 1.0),
            true,
            pango::Alignment::Left,
            (pill_x - pad_x - 4.0 * s).max(24.0),
        );

        if !configured {
            draw_cairo_text(
                cr,
                "Add light IP in Settings",
                pad_x,
                h * 0.45,
                (h * 0.135).clamp(7.5, 14.0),
                (0.75, 0.75, 0.86),
                false,
                pango::Alignment::Center,
                w - pad_x * 2.0,
            );
            return;
        }

        let (lr, lg, lb) = self.light_rgb_for_state(&st);
        let kelvin = mired_to_kelvin(st.temperature_mired);

        // Middle two side-by-side readouts: Brightness (%) on left, Temperature (K) on right
        let half_w = ((w - pad_x * 2.0 - col_gap) / 2.0).max(24.0);
        let box_r = (box_h * 0.24).clamp(3.5, 8.0);
        let stroke_w = (1.4 * s).clamp(0.9, 2.0);
        let val_font = (box_h * 0.54).clamp(7.5, 19.0);
        let val_y = mid_y + (box_h - val_font * 1.28).max(0.0) * 0.5;
        let inner_pad = (4.0 * s).clamp(2.0, 6.0);

        let bri_active = !is_temp_active;
        let temp_active = is_temp_active;

        // Left: Brightness readout card
        draw_pill(cr, pad_x, mid_y, half_w, box_h, box_r);
        cr.set_source_rgba(1.0, 1.0, 1.0, if bri_active { 0.13 } else { 0.04 });
        let _ = cr.fill_preserve();
        if bri_active {
            cr.set_source_rgba(lr, lg, lb, 0.82);
            cr.set_line_width(stroke_w);
            let _ = cr.stroke();
        } else {
            cr.new_path();
        }
        draw_cairo_text(
            cr,
            &format!("{}%", st.brightness),
            pad_x + inner_pad,
            val_y,
            val_font,
            if bri_active && st.on {
                (1.0, 1.0, 1.0)
            } else {
                (0.72, 0.73, 0.82)
            },
            true,
            pango::Alignment::Center,
            (half_w - inner_pad * 2.0).max(16.0),
        );

        // Right: Temperature readout card
        let rx = pad_x + half_w + col_gap;
        draw_pill(cr, rx, mid_y, half_w, box_h, box_r);
        cr.set_source_rgba(1.0, 1.0, 1.0, if temp_active { 0.13 } else { 0.04 });
        let _ = cr.fill_preserve();
        if temp_active {
            cr.set_source_rgba(lr, lg, lb, 0.82);
            cr.set_line_width(stroke_w);
            let _ = cr.stroke();
        } else {
            cr.new_path();
        }
        draw_cairo_text(
            cr,
            &format!("{kelvin}K"),
            rx + inner_pad,
            val_y,
            val_font,
            if temp_active && st.on {
                (1.0, 1.0, 1.0)
            } else {
                (0.72, 0.73, 0.82)
            },
            true,
            pango::Alignment::Center,
            (half_w - inner_pad * 2.0).max(16.0),
        );

        // Bottom interactive slider bar (Brightness bar OR Warm->Cool Kelvin spectrum bar)
        let bar_w = (w - pad_x * 2.0).max(24.0);
        let r = bar_h / 2.0;

        if is_temp_active {
            // Warm (2900K) -> Neutral (4950K) -> Cool (7000K) spectrum gradient
            let grad = cairo::LinearGradient::new(pad_x, 0.0, pad_x + bar_w, 0.0);
            grad.add_color_stop_rgba(0.0, 1.0, 0.68, 0.28, if st.on { 0.95 } else { 0.35 });
            grad.add_color_stop_rgba(0.5, 1.0, 0.97, 0.92, if st.on { 0.95 } else { 0.35 });
            grad.add_color_stop_rgba(1.0, 0.68, 0.85, 1.0, if st.on { 0.95 } else { 0.35 });
            draw_pill(cr, pad_x, bar_y, bar_w, bar_h, r);
            let _ = cr.set_source(&grad);
            let _ = cr.fill();

            let frac = ((kelvin.saturating_sub(MIN_KELVIN)) as f64
                / (MAX_KELVIN - MIN_KELVIN) as f64)
                .clamp(0.0, 1.0);
            let thumb_x = pad_x + r + (bar_w - bar_h) * frac;
            cr.set_source_rgba(0.08, 0.08, 0.12, 0.92);
            cr.arc(thumb_x, bar_y + r, r + 2.2 * s, 0.0, 2.0 * std::f64::consts::PI);
            let _ = cr.fill();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.arc(thumb_x, bar_y + r, r + 0.7 * s, 0.0, 2.0 * std::f64::consts::PI);
            let _ = cr.fill();
        } else {
            // Brightness progress bar tinted with the light's actual Kelvin/RGB color
            draw_pill(cr, pad_x, bar_y, bar_w, bar_h, r);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.14);
            let _ = cr.fill();

            let frac = (st.brightness as f64 / 100.0).clamp(0.0, 1.0);
            let fill_w = (bar_w * frac).max(bar_h).min(bar_w);
            draw_pill(cr, pad_x, bar_y, fill_w, bar_h, r);
            cr.set_source_rgba(lr, lg, lb, if st.on { 0.95 } else { 0.35 });
            let _ = cr.fill();
        }
    }
}

impl BallistaAction for KeyLightsAction {
    fn on_load(&mut self, ctx: &mut ActionContext) {
        self.sync_from_settings(ctx);
        let svc = KeyLightService::global();
        self.last_seen_gen = svc.generation();
        ctx.mark_dirty();
    }

    fn on_key_down(&mut self, ctx: &mut ActionContext) {
        let svc = KeyLightService::global();
        match self.mode_idx {
            0 => self.toggle_power(&svc),
            1 => {
                svc.apply_to_target(&self.target_id, |_l, _st| LightCommandPayload::power(true));
            }
            2 => {
                svc.apply_to_target(&self.target_id, |_l, _st| LightCommandPayload::power(false));
            }
            3 => {
                let bri = self.target_brightness;
                let auto_on = self.turn_on_if_off;
                svc.apply_to_target(&self.target_id, |_l, st| LightCommandPayload {
                    on: if auto_on { true } else { st.on },
                    brightness: Some(bri),
                    temperature_mired: None,
                    hue: None,
                    saturation: None,
                });
            }
            4 => self.step_brightness(&svc, self.brightness_step, self.turn_on_if_off),
            5 => {
                let mired = kelvin_to_mired(self.target_kelvin);
                let auto_on = self.turn_on_if_off;
                svc.apply_to_target(&self.target_id, |_l, st| LightCommandPayload {
                    on: if auto_on { true } else { st.on },
                    brightness: None,
                    temperature_mired: Some(mired),
                    hue: None,
                    saturation: None,
                });
            }
            6 => self.step_temperature(&svc, self.kelvin_step, self.turn_on_if_off),
            _ => {
                // Mode 7: Full Preset (Brightness + Temperature or RGB Color)
                let bri = self.target_brightness;
                let mired = kelvin_to_mired(self.target_kelvin);
                let use_col = self.use_color;
                let (h, s, _) = hex_to_hsv(&self.preset_color_hex);
                let auto_on = self.turn_on_if_off;
                svc.apply_to_target(&self.target_id, |light, st| {
                    if use_col && light.supports_color {
                        LightCommandPayload {
                            on: if auto_on { true } else { st.on },
                            brightness: Some(bri),
                            temperature_mired: None,
                            hue: Some(h),
                            saturation: Some(s),
                        }
                    } else {
                        LightCommandPayload {
                            on: if auto_on { true } else { st.on },
                            brightness: Some(bri),
                            temperature_mired: Some(mired),
                            hue: None,
                            saturation: None,
                        }
                    }
                });
            }
        }
        self.last_seen_gen = svc.generation();
        ctx.mark_dirty();
    }

    fn on_dial_press(&mut self, ctx: &mut ActionContext) {
        let svc = KeyLightService::global();
        self.toggle_power(&svc);
        self.last_seen_gen = svc.generation();
        ctx.mark_dirty();
    }

    fn on_touch_tap(&mut self, ctx: &mut ActionContext, _norm_x: f64, _norm_y: f64) {
        if self.dial_mode_idx == 0 {
            self.dial_dual_temp_active = !self.dial_dual_temp_active;
            ctx.mark_dirty();
        } else {
            self.on_dial_press(ctx);
        }
    }

    fn on_dial_rotate(&mut self, ctx: &mut ActionContext, delta: i32) {
        if delta == 0 {
            return;
        }
        let svc = KeyLightService::global();
        if self.active_dial_is_temp() {
            let step = self.kelvin_step.abs().max(50);
            self.step_temperature(&svc, delta.saturating_mul(step), true);
        } else {
            let step = self.brightness_step.abs().max(1);
            self.step_brightness(&svc, delta.saturating_mul(step), true);
        }
        self.last_seen_gen = svc.generation();
        ctx.mark_dirty();
    }

    fn tick_interval(&self) -> Option<Duration> {
        Some(Duration::from_millis(600))
    }

    fn on_tick(&mut self, ctx: &mut ActionContext) {
        let cur_gen = KeyLightService::global().generation();
        if cur_gen != self.last_seen_gen {
            self.last_seen_gen = cur_gen;
            ctx.push(HostCommand::RefreshConfigRows);
            ctx.mark_dirty();
        }
    }

    fn config_rows(&self, ctx: &ConfigContext) -> Vec<BridgeConfigRow> {
        let svc = KeyLightService::global();
        let lights = svc.list_lights();
        let saved_target = ctx.get_str("target_id", TARGET_ALL_LIGHTS);
        let (_, _, target_supports_color) = svc.snapshot_for_target(&saved_target);

        // Row 0: Target Light selector
        let mut target_opts = Vec::with_capacity(lights.len() + 1);
        target_opts.push(if lights.is_empty() {
            "No Lights Added (Add IP below)".to_string()
        } else {
            format!("All Lights ({})", lights.len())
        });
        let mut target_sel = 0usize;
        for (i, l) in lights.iter().enumerate() {
            target_opts.push(format!("{} ({})", l.name, l.ip));
            if l.id == saved_target {
                target_sel = i + 1;
            }
        }
        let mut r_target = make_row(ROW_TARGET, "ComboRow", "Target Light");
        r_target.options = target_opts;
        r_target.selected = target_sel;

        let mut rows = vec![r_target];

        if ctx.surface == SlotSurface::Dial {
            let dmode = ctx.get_usize("dial_mode", 0).min(DIAL_MODES.len() - 1);
            let mut r_dmode = make_row(ROW_MODE, "ComboRow", "Dial Mode");
            r_dmode.options = DIAL_MODES.iter().map(|s| s.to_string()).collect();
            r_dmode.selected = dmode;
            r_dmode.subtitle = "Click dial to toggle On/Off · Rotate to adjust".into();

            let mut r_bstep = make_row(ROW_BRIGHTNESS_STEP, "SpinRow", "Brightness Step (%)");
            r_bstep.min = 1.0;
            r_bstep.max = 25.0;
            r_bstep.step = 1.0;
            r_bstep.digits = 0;
            r_bstep.value = ctx.get_f64("brightness_step", 5.0).clamp(1.0, 25.0);
            r_bstep.visible = dmode == 0 || dmode == 1;

            let mut r_tstep = make_row(ROW_TEMPERATURE_STEP, "SpinRow", "Temp Step (K)");
            r_tstep.min = 50.0;
            r_tstep.max = 500.0;
            r_tstep.step = 50.0;
            r_tstep.digits = 0;
            r_tstep.value = ctx.get_f64("temperature_step", 150.0).clamp(50.0, 500.0);
            r_tstep.visible = dmode == 0 || dmode == 2;

            rows.push(r_dmode);
            rows.push(r_bstep);
            rows.push(r_tstep);
        } else {
            let mode = ctx.get_usize("mode", 0).min(KEY_MODES.len() - 1);
            let mut r_mode = make_row(ROW_MODE, "ComboRow", "Action Mode");
            r_mode.options = KEY_MODES.iter().map(|s| s.to_string()).collect();
            r_mode.selected = mode;

            let mut r_bri = make_row(ROW_BRIGHTNESS, "ScaleRow", "Brightness (%)");
            r_bri.min = MIN_BRIGHTNESS as f64;
            r_bri.max = MAX_BRIGHTNESS as f64;
            r_bri.step = 1.0;
            r_bri.digits = 0;
            r_bri.value = ctx
                .get_f64("brightness", 70.0)
                .clamp(MIN_BRIGHTNESS as f64, MAX_BRIGHTNESS as f64);
            r_bri.visible = mode == 3 || mode == 7;

            let mut r_bstep = make_row(ROW_BRIGHTNESS_STEP, "SpinRow", "Brightness Step (%)");
            r_bstep.min = -50.0;
            r_bstep.max = 50.0;
            r_bstep.step = 5.0;
            r_bstep.digits = 0;
            r_bstep.value = ctx.get_f64("brightness_step", 10.0).clamp(-50.0, 50.0);
            r_bstep.subtitle = "Positive brightens, negative dims".into();
            r_bstep.visible = mode == 4;

            let mut r_temp = make_row(ROW_TEMPERATURE, "ScaleRow", "Temperature (K)");
            r_temp.min = MIN_KELVIN as f64;
            r_temp.max = MAX_KELVIN as f64;
            r_temp.step = 100.0;
            r_temp.digits = 0;
            r_temp.value = ctx
                .get_f64("temperature_k", 4500.0)
                .clamp(MIN_KELVIN as f64, MAX_KELVIN as f64);
            r_temp.subtitle = "2900K (Warm) — 7000K (Cool Daylight)".into();
            r_temp.visible = mode == 5 || (mode == 7 && !ctx.get_bool("use_color", false));

            let mut r_tstep = make_row(ROW_TEMPERATURE_STEP, "SpinRow", "Temp Step (K)");
            r_tstep.min = -2000.0;
            r_tstep.max = 2000.0;
            r_tstep.step = 100.0;
            r_tstep.digits = 0;
            r_tstep.value = ctx
                .get_f64("temperature_step", 200.0)
                .clamp(-2000.0, 2000.0);
            r_tstep.subtitle = "Positive = cooler, negative = warmer".into();
            r_tstep.visible = mode == 6;

            let use_col = ctx.get_bool("use_color", false);
            let mut r_use_col = make_row(ROW_USE_COLOR, "SwitchRow", "RGB Color Mode");
            r_use_col.active = use_col;
            r_use_col.subtitle = "For Elgato Light Strip RGB color presets".into();
            r_use_col.visible = mode == 7 && (target_supports_color || lights.is_empty());

            let mut r_col = make_row(ROW_COLOR, "ColorRow", "Preset Color");
            r_col.color = ctx.get_str("preset_color", "#9146ff");
            r_col.visible = mode == 7 && use_col && (target_supports_color || lights.is_empty());

            let mut r_auto_on = make_row(ROW_TURN_ON_IF_OFF, "SwitchRow", "Turn On if Off");
            r_auto_on.active = ctx.get_bool("turn_on_if_off", true);
            r_auto_on.visible = matches!(mode, 3..=7);

            rows.push(r_mode);
            rows.push(r_bri);
            rows.push(r_bstep);
            rows.push(r_temp);
            rows.push(r_tstep);
            rows.push(r_use_col);
            rows.push(r_col);
            rows.push(r_auto_on);
        }

        // Shared Manage Lights expander (Add by IP, Identify/Blink, Remove)
        let expanded = ctx.get_bool("manage_expanded", lights.is_empty());
        let mut r_exp = make_row(ROW_MANAGE_EXPANDER, "ExpanderRow", "Manage Lights (IP Setup)");
        r_exp.expanded = expanded;
        r_exp.subtitle = if lights.is_empty() {
            "Add your Elgato Key Light IP address".into()
        } else {
            format!("{} light(s) configured", lights.len())
        };
        rows.push(r_exp);

        let mut r_ip = make_row(ROW_ADD_IP, "EntryRow", "Light IP Address");
        r_ip.text = self.draft_ip.clone();
        r_ip.subtitle = "e.g. 192.168.1.50 (port 9123 default)".into();
        r_ip.depth = 1;
        r_ip.visible = expanded;

        let mut r_name = make_row(ROW_ADD_NAME, "EntryRow", "Light Name");
        r_name.text = self.draft_name.clone();
        r_name.subtitle = "Optional — auto-fetched from light if blank".into();
        r_name.depth = 1;
        r_name.visible = expanded;

        let mut r_add = make_row(ROW_BTN_ADD, "ButtonRow", "");
        r_add.button_label = "Add Light".into();
        r_add.suggested = true;
        r_add.depth = 1;
        r_add.visible = expanded;

        let mut r_ident = make_row(ROW_BTN_IDENTIFY, "ButtonRow", "");
        r_ident.button_label = "Identify (Blink)".into();
        r_ident.subtitle = "Flash the selected light to confirm its position".into();
        r_ident.inline = true;
        r_ident.sensitive = !lights.is_empty();
        r_ident.depth = 1;
        r_ident.visible = expanded;

        let mut r_remove = make_row(ROW_BTN_REMOVE, "ButtonRow", "");
        r_remove.button_label = "Remove Selected Light".into();
        r_remove.sensitive = target_sel > 0;
        r_remove.depth = 1;
        r_remove.visible = expanded && !lights.is_empty();

        let status = svc.last_status();
        let mut r_status = make_row(ROW_STATUS, "CalloutRow", "");
        r_status.subtitle = if !status.is_empty() {
            status
        } else if lights.is_empty() {
            "Enter an Elgato Key Light IP address above and click Add Light.".into()
        } else {
            format!("{} light(s) saved in Ballista — available on all keys & dials.", lights.len())
        };
        r_status.depth = 1;
        r_status.visible = expanded;

        rows.push(r_ip);
        rows.push(r_name);
        rows.push(r_add);
        rows.push(r_ident);
        rows.push(r_remove);
        rows.push(r_status);

        rows
    }

    fn on_config_changed(&mut self, ctx: &mut ActionContext, row_idx: usize, change: ConfigChange) {
        match row_idx {
            ROW_TARGET => {
                if let Some(sel) = change.selected {
                    let lights = KeyLightService::global().list_lights();
                    if sel == 0 {
                        ctx.set_setting("target_id", json!(TARGET_ALL_LIGHTS));
                    } else if let Some(l) = lights.get(sel - 1) {
                        ctx.set_setting("target_id", json!(l.id));
                    }
                }
            }
            ROW_MODE => {
                if let Some(sel) = change.selected {
                    if ctx.surface == SlotSurface::Dial {
                        ctx.set_setting("dial_mode", json!(sel.min(DIAL_MODES.len() - 1)));
                    } else {
                        ctx.set_setting("mode", json!(sel.min(KEY_MODES.len() - 1)));
                    }
                }
            }
            ROW_BRIGHTNESS => {
                if let Some(v) = change.value {
                    ctx.set_setting(
                        "brightness",
                        json!(v.round().clamp(MIN_BRIGHTNESS as f64, MAX_BRIGHTNESS as f64)),
                    );
                }
            }
            ROW_BRIGHTNESS_STEP => {
                if let Some(v) = change.value {
                    ctx.set_setting("brightness_step", json!(v.round().clamp(-50.0, 50.0)));
                }
            }
            ROW_TEMPERATURE => {
                if let Some(v) = change.value {
                    ctx.set_setting(
                        "temperature_k",
                        json!(v.round().clamp(MIN_KELVIN as f64, MAX_KELVIN as f64)),
                    );
                }
            }
            ROW_TEMPERATURE_STEP => {
                if let Some(v) = change.value {
                    ctx.set_setting(
                        "temperature_step",
                        json!(v.round().clamp(-2000.0, 2000.0)),
                    );
                }
            }
            ROW_USE_COLOR => {
                if let Some(a) = change.active {
                    ctx.set_setting("use_color", json!(a));
                }
            }
            ROW_COLOR => {
                if let Some(c) = change.color {
                    ctx.set_setting("preset_color", json!(c));
                }
            }
            ROW_TURN_ON_IF_OFF => {
                if let Some(a) = change.active {
                    ctx.set_setting("turn_on_if_off", json!(a));
                }
            }
            ROW_MANAGE_EXPANDER => {
                if let Some(a) = change.active {
                    ctx.set_setting("manage_expanded", json!(a));
                }
            }
            ROW_ADD_IP => {
                if let Some(t) = change.text {
                    self.draft_ip = t;
                }
                return;
            }
            ROW_ADD_NAME => {
                if let Some(t) = change.text {
                    self.draft_name = t;
                }
                return;
            }
            _ => {}
        }
        self.sync_from_settings(ctx);
        ctx.push(HostCommand::RefreshConfigRows);
        ctx.mark_dirty();
    }

    fn on_button_clicked(&mut self, ctx: &mut ActionContext, row_idx: usize) {
        let svc = KeyLightService::global();
        match row_idx {
            ROW_BTN_ADD => {
                let ip = self.draft_ip.clone();
                let name = self.draft_name.clone();
                match svc.add_light_async(ip, name) {
                    Ok(new_id) => {
                        self.draft_ip.clear();
                        self.draft_name.clear();
                        // Automatically point this slot to the newly added light if it was empty/All
                        if self.target_id == TARGET_ALL_LIGHTS || svc.list_lights().len() == 1 {
                            ctx.set_setting("target_id", json!(new_id));
                        }
                    }
                    Err(err) => {
                        svc.set_status(err);
                    }
                }
                self.sync_from_settings(ctx);
                self.last_seen_gen = svc.generation();
                ctx.push(HostCommand::RefreshConfigRows);
                ctx.mark_dirty();
            }
            ROW_BTN_IDENTIFY => {
                svc.identify_target_async(&self.target_id);
                self.last_seen_gen = svc.generation();
                ctx.push(HostCommand::RefreshConfigRows);
            }
            ROW_BTN_REMOVE => {
                if self.target_id != TARGET_ALL_LIGHTS && !self.target_id.is_empty() {
                    let _ = svc.remove_light(&self.target_id);
                    ctx.set_setting("target_id", json!(TARGET_ALL_LIGHTS));
                    self.sync_from_settings(ctx);
                    self.last_seen_gen = svc.generation();
                    ctx.push(HostCommand::RefreshConfigRows);
                    ctx.mark_dirty();
                }
            }
            _ => {}
        }
    }

    fn render_visual(&self, cr: &cairo::Context, w: f64, h: f64) -> bool {
        let surf = if w > h * 1.35 {
            SlotSurface::Dial
        } else {
            self.surface
        };
        self.render_visual_for_surface(cr, w, h, surf)
    }

    fn render_visual_for_surface(
        &self,
        cr: &cairo::Context,
        w: f64,
        h: f64,
        surface: SlotSurface,
    ) -> bool {
        if surface == SlotSurface::Dial || w > h * 1.35 {
            self.render_dial_card(cr, w, h);
        } else {
            self.render_key_visual(cr, w, h);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn kelvin_and_mired_conversions_and_host_parsing_are_exact() {
        assert_eq!(kelvin_to_mired(2900), 344);
        assert_eq!(kelvin_to_mired(7000), 143);
        assert_eq!(mired_to_kelvin(344), 2900);
        assert_eq!(mired_to_kelvin(143), 7000);
        assert_eq!(mired_to_kelvin(kelvin_to_mired(4500)), 4500);

        assert_eq!(parse_host_port("192.168.1.50"), Some(("192.168.1.50".into(), 9123)));
        assert_eq!(parse_host_port("192.168.1.50:9124"), Some(("192.168.1.50".into(), 9124)));
        assert_eq!(
            parse_host_port("http://192.168.1.50:9123/elgato/lights"),
            Some(("192.168.1.50".into(), 9123))
        );
        assert_eq!(parse_host_port(""), None);
    }

    #[test]
    fn mock_elgato_http_server_roundtrips_info_state_put_and_identify() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral mock port");
        let port = listener.local_addr().unwrap().port();

        let state = Arc::new(Mutex::new((1u8, 60u8, 222u32, 0u32)));
        let st_srv = state.clone();

        std::thread::spawn(move || {
            for stream in listener.incoming().take(4).flatten() {
                let mut s = stream;
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, resp_body) = if first_line.starts_with("GET /elgato/accessory-info") {
                    (
                        "200 OK",
                        r#"{"productName":"Elgato Key Light","displayName":"Studio Left","firmwareVersion":"1.0.3","serialNumber":"KL123"}"#.to_string(),
                    )
                } else if first_line.starts_with("GET /elgato/lights") {
                    let g = st_srv.lock().unwrap();
                    (
                        "200 OK",
                        format!(
                            r#"{{"numberOfLights":1,"lights":[{{"on":{},"brightness":{},"temperature":{}}}]}}"#,
                            g.0, g.1, g.2
                        ),
                    )
                } else if first_line.starts_with("PUT /elgato/lights") {
                    let body = req.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
                    if let Ok(v) = serde_json::from_str::<Value>(body) {
                        if let Some(l0) = v.get("lights").and_then(|a| a.as_array()).and_then(|a| a.first()) {
                            let mut g = st_srv.lock().unwrap();
                            if let Some(o) = l0.get("on").and_then(|x| x.as_u64()) {
                                g.0 = o as u8;
                            }
                            if let Some(b) = l0.get("brightness").and_then(|x| x.as_u64()) {
                                g.1 = b as u8;
                            }
                            if let Some(t) = l0.get("temperature").and_then(|x| x.as_u64()) {
                                g.2 = t as u32;
                            }
                        }
                    }
                    let g = st_srv.lock().unwrap();
                    (
                        "200 OK",
                        format!(
                            r#"{{"numberOfLights":1,"lights":[{{"on":{},"brightness":{},"temperature":{}}}]}}"#,
                            g.0, g.1, g.2
                        ),
                    )
                } else if first_line.starts_with("POST /elgato/identify") {
                    st_srv.lock().unwrap().3 += 1;
                    ("200 OK", "{}".to_string())
                } else {
                    ("404 Not Found", "{}".to_string())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });

        let info = fetch_accessory_info("127.0.0.1", port).expect("accessory info");
        assert_eq!(info.display_name, "Studio Left");
        assert_eq!(info.product_name, "Elgato Key Light");

        let (st0, is_color) = fetch_light_state("127.0.0.1", port).expect("initial state");
        assert!(st0.on && st0.brightness == 60 && st0.temperature_mired == 222 && !is_color);

        let (st1, _) = send_light_command(
            "127.0.0.1",
            port,
            &LightCommandPayload {
                on: true,
                brightness: Some(85),
                temperature_mired: Some(kelvin_to_mired(5600)),
                hue: None,
                saturation: None,
            },
        )
        .expect("put state")
        .expect("parsed state");
        assert_eq!(st1.brightness, 85);
        assert_eq!(st1.temperature_mired, kelvin_to_mired(5600));

        send_identify("127.0.0.1", port).expect("identify blink");
        assert_eq!(state.lock().unwrap().3, 1);
    }

    #[test]
    fn minimal_put_payloads_and_light_strip_pro_state_parsing_work() {
        // Turn Off must send ONLY {"on": 0} — never brightness/temperature/hue/saturation
        let off_json: Value = serde_json::from_str(&build_put_lights_payload(&LightCommandPayload {
            on: false,
            brightness: Some(80),
            temperature_mired: Some(222),
            hue: Some(120.0),
            saturation: Some(100.0),
        }))
        .unwrap();
        let off_l0 = off_json["lights"][0].as_object().unwrap();
        assert_eq!(off_l0.len(), 1);
        assert_eq!(off_l0["on"], json!(0));

        // Pure Turn On must send ONLY {"on": 1} to preserve active RGB/JS scenes
        let on_json: Value =
            serde_json::from_str(&build_put_lights_payload(&LightCommandPayload::power(true)))
                .unwrap();
        let on_l0 = on_json["lights"][0].as_object().unwrap();
        assert_eq!(on_l0.len(), 1);
        assert_eq!(on_l0["on"], json!(1));

        // Brightness-only adjust must omit temperature/hue/saturation
        let bri_json: Value = serde_json::from_str(&build_put_lights_payload(&LightCommandPayload {
            on: true,
            brightness: Some(65),
            temperature_mired: None,
            hue: None,
            saturation: None,
        }))
        .unwrap();
        let bri_l0 = bri_json["lights"][0].as_object().unwrap();
        assert_eq!(bri_l0.len(), 2);
        assert_eq!(bri_l0["on"], json!(1));
        assert_eq!(bri_l0["brightness"], json!(65));

        // Parse boolean `on` and Light Strip Pro scene response (`id` without `temperature`/`hue`)
        let (st_scene, is_color) = parse_lights_state_json(
            r#"{"numberOfLights":1,"lights":[{"on":true,"brightness":72,"id":"rainbow_scene"}]}"#,
        )
        .expect("parse scene state");
        assert!(st_scene.on);
        assert_eq!(st_scene.brightness, 72);
        assert!(is_color);

        let (st_off, _) =
            parse_lights_state_json(r#"{"numberOfLights":1,"lights":[{"on":false,"brightness":0}]}"#)
                .expect("parse boolean off state");
        assert!(!st_off.on);
    }

    #[test]
    fn key_lights_action_renders_keys_and_dials_and_toggles_dual_mode() {
        let mut act = KeyLightsAction::new();
        let profiles = vec!["Default".to_string()];
        let mut settings = HashMap::new();
        let mut ctx = ActionContext::new("dial_0", &mut settings, &profiles, "Default", 0, 1, 80);
        ctx.surface = SlotSurface::Dial;
        act.on_load(&mut ctx);

        // Dual mode (default): tap switches Brightness <-> Temp
        assert!(!act.active_dial_is_temp());
        act.on_touch_tap(&mut ctx, 0.5, 0.5);
        assert!(act.active_dial_is_temp());
        act.on_touch_tap(&mut ctx, 0.5, 0.5);
        assert!(!act.active_dial_is_temp());

        let key_surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 120, 120).unwrap();
        let key_cr = cairo::Context::new(&key_surface).unwrap();
        let dial_surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 100).unwrap();
        let dial_cr = cairo::Context::new(&dial_surface).unwrap();
        let preview_surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 120, 60).unwrap();
        let preview_cr = cairo::Context::new(&preview_surface).unwrap();
        assert!(act.render_visual_for_surface(&key_cr, 120.0, 120.0, SlotSurface::Key));
        assert!(act.render_visual_for_surface(&dial_cr, 200.0, 100.0, SlotSurface::Dial));
        assert!(act.render_visual_for_surface(&preview_cr, 120.0, 60.0, SlotSurface::Dial));

        // Verify strict non-overlapping vertical layout at compact preview and hardware heights
        for h in [48.0_f64, 56.0, 60.0, 64.0, 80.0, 100.0, 128.0] {
            let (top_y, pill_h, mid_y, box_h, bar_y, bar_h) =
                KeyLightsAction::dial_card_vertical_layout(h);
            assert!(
                top_y + pill_h + 2.0 <= mid_y,
                "header overlaps mid box at h={h}: header_bottom={} mid_y={mid_y}",
                top_y + pill_h
            );
            assert!(
                mid_y + box_h + 2.0 <= bar_y,
                "mid box overlaps bar at h={h}: box_bottom={} bar_y={bar_y}",
                mid_y + box_h
            );
            assert!(bar_y + bar_h < h, "bar exceeds bottom at h={h}");
        }
    }
}
