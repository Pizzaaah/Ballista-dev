use crate::core::animation::{
    apply_hardware_transform, encode_hardware_image, load_animated_page_wallpaper,
    load_static_page_wallpaper, GifAnimation, SlicedDeckWallpaperFrame,
};
use crate::core::branding::branding_frames_for;
use crate::models::{
    DeviceKind, KeyAppearance, KeyImageFormat, PageWallpaperMode, Profile, TextVerticalAlign,
    ELGATO_VENDOR_ID,
};
use cairo::{Context, Format, ImageSurface};
use gtk::gdk::prelude::GdkCairoContextExt;
use hidapi::{HidApi, HidDevice};
use image::{ImageBuffer, Rgb};
use pangocairo::functions as pc;
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

/// Computes horizontal marquee scroll offset (px) and cycle distance (px) for overflowing single-line text.
/// Holds briefly at the beginning (1.0s) so the start is always legible, then smoothly scrolls left
/// and loops seamlessly with a clean gap.
fn marquee_offset(elapsed_sec: f64, text_w: f64, clip_w: f64) -> (f64, f64) {
    const PAUSE_START_SEC: f64 = 1.0;
    const LOOP_GAP_PX: f64 = 28.0;
    let speed_px_s = 32.0 * (clip_w / 88.0).clamp(0.75, 1.35);
    let cycle_dist = text_w + LOOP_GAP_PX;
    let scroll_dur = cycle_dist / speed_px_s;
    let total_cycle = PAUSE_START_SEC + scroll_dur;
    let t = elapsed_sec.max(0.0) % total_cycle;
    let offset = if t < PAUSE_START_SEC {
        0.0
    } else {
        (t - PAUSE_START_SEC) * speed_px_s
    };
    (offset, cycle_dist)
}

/// Renders a strictly single-line button label (Top, Center, or Bottom) onto a Cairo context with
/// proportional pixel sizing (`min_dim / 86.0`), crisp dark outline, and smooth horizontal
const MAX_KEY_LABEL_LINES: usize = 4;

fn extract_label_lines(text: &str, max_lines: usize) -> Vec<&str> {
    text.split('\n')
        .map(|s| s.trim_end_matches('\r').trim())
        .filter(|s| !s.is_empty())
        .take(max_lines)
        .collect()
}

/// Renders one label zone (`Top`, `Center`, or `Bottom`) onto a Cairo context.
/// Supports explicit multi-line breaks (`\n`) with independent horizontal centering per line,
/// position-aware vertical anchoring (Top downward, Center vertically centered, Bottom upward),
/// and smooth per-line horizontal marquee scrolling whenever an individual line overflows.
/// Returns `true` if any line overflowed and requires marquee scrolling.
pub fn draw_single_line_key_label(
    cr: &Context,
    w: f64,
    h: f64,
    text: &str,
    align: TextVerticalAlign,
    font_family: &str,
    font_size: u32,
    text_color_hex: &str,
    elapsed_sec: f64,
) -> bool {
    let lines = extract_label_lines(text, MAX_KEY_LABEL_LINES);
    if lines.is_empty() {
        return false;
    }

    let min_dim = w.min(h).max(24.0);
    let px_size = ((font_size.max(6) as f64) * (min_dim / 86.0)).max(8.0);

    let mut font_desc = pango::FontDescription::new();
    font_desc.set_family(if font_family.is_empty() {
        "Cantarell"
    } else {
        font_family
    });
    font_desc.set_absolute_size(px_size * pango::SCALE as f64);
    font_desc.set_weight(pango::Weight::Bold);

    let mut measured: Vec<(pango::Layout, f64, f64)> = Vec::with_capacity(lines.len());
    for line in &lines {
        let layout = pc::create_layout(cr);
        layout.set_font_description(Some(&font_desc));
        layout.set_single_paragraph_mode(true);
        layout.set_text(line);
        let (_, logical) = layout.pixel_extents();
        measured.push((layout, logical.width() as f64, logical.height() as f64));
    }

    let pad_x = 4.0_f64;
    let pad_y = 4.0_f64;
    let clip_w = (w - pad_x * 2.0).max(8.0);
    let line_gap = (px_size * 0.14).clamp(1.0, 4.0);
    let total_h: f64 = measured.iter().map(|(_, _, lh)| *lh).sum::<f64>()
        + line_gap * (measured.len().saturating_sub(1) as f64);

    let mut cur_y = match align {
        TextVerticalAlign::Top => pad_y,
        TextVerticalAlign::Center => ((h - total_h) / 2.0).max(2.0),
        TextVerticalAlign::Bottom => (h - total_h - pad_y).max(2.0),
    };

    let (tr, tg, tb) = parse_hex_color(text_color_hex).unwrap_or((1.0, 1.0, 1.0));
    let mut any_overflow = false;

    for (layout, text_w, text_h) in &measured {
        let line_y = cur_y;
        let draw_at = |x: f64| {
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.90);
            for (dx, dy) in [
                (-1.0, 0.0),
                (1.0, 0.0),
                (0.0, -1.0),
                (0.0, 1.0),
                (1.0, 1.0),
            ] {
                cr.move_to(x + dx, line_y + dy);
                pc::show_layout(cr, layout);
            }
            cr.set_source_rgb(tr, tg, tb);
            cr.move_to(x, line_y);
            pc::show_layout(cr, layout);
        };

        let _ = cr.save();
        cr.rectangle(pad_x, (line_y - 2.0).max(0.0), clip_w, *text_h + 4.0);
        cr.clip();

        let overflows = *text_w > clip_w + 0.5;
        if !overflows {
            let draw_x = pad_x + (clip_w - *text_w) / 2.0;
            draw_at(draw_x);
        } else {
            let (offset, cycle_dist) = marquee_offset(elapsed_sec, *text_w, clip_w);
            let x1 = pad_x - offset;
            draw_at(x1);
            let x2 = x1 + cycle_dist;
            if x2 < pad_x + clip_w {
                draw_at(x2);
            }
        }

        let _ = cr.restore();
        any_overflow |= overflows;
        cur_y += *text_h + line_gap;
    }

    any_overflow
}

/// Draws all active single-line label zones (top, center, bottom or single title) for a KeyAppearance.
/// Returns `true` if any zone overflows horizontally and requires marquee scrolling.
fn draw_key_appearance_labels(
    cr: &Context,
    w: f64,
    h: f64,
    app: &KeyAppearance,
    elapsed_sec: f64,
) -> bool {
    draw_key_appearance_labels_filtered(cr, w, h, app, elapsed_sec, true)
}

pub(crate) fn draw_key_appearance_labels_filtered(
    cr: &Context,
    w: f64,
    h: f64,
    app: &KeyAppearance,
    elapsed_sec: f64,
    allow_custom_title: bool,
) -> bool {
    if !allow_custom_title && !app.has_plugin_labels() {
        return false;
    }
    let mut overflows = false;
    for pos in [
        TextVerticalAlign::Top,
        TextVerticalAlign::Center,
        TextVerticalAlign::Bottom,
    ] {
        let slot = app.resolved_slot(pos);
        if slot.is_drawn() {
            overflows |= draw_single_line_key_label(
                cr,
                w,
                h,
                &slot.text,
                pos,
                &slot.font_family,
                slot.font_size,
                &slot.text_color,
                elapsed_sec,
            );
        }
    }
    overflows
}

/// Draws active dial / Touch Strip slot labels (top, center, bottom with per-slot styling
/// and explicit multi-line support) for a KeyAppearance.
fn draw_dial_appearance_labels(
    cr: &Context,
    slot_x: f64,
    slot_w: f64,
    app: &KeyAppearance,
    _has_card_icon: bool,
) {
    let strip_h = 100.0_f64;
    let draw_dial_slot = |text: &str,
                          font_family: &str,
                          font_size: u32,
                          text_color: &str,
                          align: TextVerticalAlign| {
        let lines = extract_label_lines(text, 3);
        if lines.is_empty() {
            return;
        }
        let px_size = font_size.max(8) as f64;
        let mut font_desc = pango::FontDescription::new();
        font_desc.set_family(if font_family.is_empty() {
            "Cantarell"
        } else {
            font_family
        });
        font_desc.set_absolute_size(px_size * pango::SCALE as f64);
        font_desc.set_weight(pango::Weight::Bold);

        let width_pango = ((slot_w - 8.0).max(16.0) as i32) * pango::SCALE;
        let mut measured: Vec<(pango::Layout, f64)> = Vec::with_capacity(lines.len());
        for line in &lines {
            let layout = pc::create_layout(cr);
            layout.set_font_description(Some(&font_desc));
            layout.set_single_paragraph_mode(true);
            layout.set_ellipsize(pango::EllipsizeMode::End);
            layout.set_text(line);
            layout.set_alignment(pango::Alignment::Center);
            layout.set_width(width_pango);
            let (_, logical) = layout.pixel_extents();
            measured.push((layout, logical.height() as f64));
        }

        let line_gap = (px_size * 0.14).clamp(1.0, 4.0);
        let total_h: f64 = measured.iter().map(|(_, lh)| *lh).sum::<f64>()
            + line_gap * (measured.len().saturating_sub(1) as f64);
        let mut cur_y = match align {
            TextVerticalAlign::Top => 6.0,
            TextVerticalAlign::Center => ((strip_h - total_h) / 2.0).max(4.0),
            TextVerticalAlign::Bottom => (strip_h - total_h - 6.0).max(4.0),
        };

        let (fg_r, fg_g, fg_b) = parse_hex_color(text_color).unwrap_or((1.0, 1.0, 1.0));
        for (layout, lh) in &measured {
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.85);
            cr.move_to(slot_x + 4.0 + 1.0, cur_y + 1.0);
            pc::show_layout(cr, layout);

            cr.set_source_rgb(fg_r, fg_g, fg_b);
            cr.move_to(slot_x + 4.0, cur_y);
            pc::show_layout(cr, layout);
            cur_y += *lh + line_gap;
        }
    };

    for pos in [
        TextVerticalAlign::Top,
        TextVerticalAlign::Center,
        TextVerticalAlign::Bottom,
    ] {
        let slot = app.resolved_slot(pos);
        if slot.is_drawn() {
            draw_dial_slot(
                &slot.text,
                &slot.font_family,
                slot.font_size,
                &slot.text_color,
                pos,
            );
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConnectedDevice {
    pub kind: DeviceKind,
    pub name: String,
    pub dev_path: PathBuf,
    pub pid: u16,
    pub serial: Option<String>,
}

impl ConnectedDevice {
    /// Stable identifier used for persisting per-device active profiles and brightness across reboots.
    pub fn stable_key(&self) -> String {
        self.serial
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{:?}_{:04x}", self.kind, self.pid))
    }
}

#[derive(Debug, Clone)]
pub enum HardwareEvent {
    KeyDown { key_index: usize },
    KeyUp { key_index: usize },
    DialRotate { dial_index: usize, delta: i32 },
    DialPress { dial_index: usize },
    DialRelease { dial_index: usize },
    TouchTap { slot: usize, x: u16, y: u16, is_long: bool },
    TouchSwipe { is_right: bool },
    DeviceLost { dev_path: PathBuf },
}

struct PendingLiveFrame {
    kind: DeviceKind,
    rgba: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    region: Option<(u16, u16)>,
    action_uuid: Option<String>,
    appearance: Option<KeyAppearance>,
}

#[derive(Default)]
struct PendingSyncWork {
    full_page: Option<(String, DeviceKind, Profile, u64)>,
    single_slots: HashMap<String, (String, DeviceKind, Profile)>,
    live_frames: HashMap<String, PendingLiveFrame>,
    stopped: bool,
}

/// Matches Stream Deck + / + XL / Studio `EP 0x81 IN` `wMaxPacketSize` (512 bytes).
const HID_INPUT_REPORT_BUF_LEN: usize = 512;
/// Upper bound on non-blocking reads drained right after opening a HID handle so a stuck
/// or chattering endpoint can never stall device initialization.
const MAX_STALE_HID_DRAIN_READS: usize = 64;

pub trait DeckDevice: Send + Sync {
    /// Atomically transmits all packets belonging to a single multi-packet transfer
    /// (e.g., all 1024-byte chunks of one key or touchscreen JPEG) while holding the
    /// underlying transport lock so concurrent threads can never interleave chunks.
    fn write_packets(&self, packets: &[Vec<u8>]) -> Result<(), String>;
    fn send_feature_report(&self, data: &[u8]) -> Result<(), String>;
    fn read_input_report(&self, buf: &mut [u8]) -> Result<usize, String>;
    /// Returns `true` if `read_input_report` already waits with an internal timeout on idle
    /// (e.g., NetworkDeck channel `recv_timeout`), so the listener loop does not double-sleep.
    fn is_blocking_read(&self) -> bool {
        false
    }
    fn is_alive(&self) -> bool {
        true
    }
}

impl DeckDevice for Mutex<HidDevice> {
    fn write_packets(&self, packets: &[Vec<u8>]) -> Result<(), String> {
        if packets.is_empty() {
            return Ok(());
        }
        let dev = self.lock().map_err(|e| e.to_string())?;
        let total = packets.len();
        for (idx, packet) in packets.iter().enumerate() {
            let written = dev
                .write(packet)
                .map_err(|e| format!("USB HID write failed at chunk {idx}/{total}: {e}"))?;
            if written != packet.len() {
                return Err(format!(
                    "Short USB HID write at chunk {idx}/{total}: wrote {written} of {} bytes",
                    packet.len()
                ));
            }
        }
        Ok(())
    }

    fn send_feature_report(&self, data: &[u8]) -> Result<(), String> {
        let dev = self.lock().map_err(|e| e.to_string())?;
        dev.send_feature_report(data).map(|_| ()).map_err(|e| e.to_string())
    }

    fn read_input_report(&self, buf: &mut [u8]) -> Result<usize, String> {
        let dev = self.lock().map_err(|e| e.to_string())?;
        dev.read(buf).map_err(|e| e.to_string())
    }
}

struct DeviceSyncQueue {
    state: Mutex<PendingSyncWork>,
    cv: Condvar,
    sync_gen: AtomicU64,
}

#[derive(Clone)]
struct CachedLiveDialFrame {
    action_uuid: String,
    /// Straight-alpha RGBA pre-resized to `(slot_w, th)`.
    rgba: Arc<Vec<u8>>,
    /// Optional premultiplied BGRA persistent dial label overlay `(slot_w, th)`.
    label_overlay: Option<Arc<Vec<u8>>>,
}

#[derive(Clone, Default)]
struct TouchAnimOverlayState {
    /// Monotonic counter bumped whenever any touchscreen overlay changes so the
    /// hardware animation thread invalidates its per-frame JPEG cache cleanly.
    rev: u64,
    /// True when the active page hosts an exclusive panoramic Touch Strip action (e.g., TouchPulse).
    is_strip_mode: bool,
    /// Active panoramic Touch Strip action UUID (when `is_strip_mode` is true).
    strip_action_uuid: Option<String>,
    /// Native Cairo panoramic Touch Strip overlay (premultiplied BGRA, `tw x th`), if any.
    strip_native_bgra: Option<Arc<Vec<u8>>>,
    /// Optional legacy centered strip title overlay (premultiplied BGRA, `tw x th`) when no dials exist.
    strip_title_bgra: Option<Arc<Vec<u8>>>,
    /// Active per-dial action UUIDs (`dial_idx -> uuid`) on the current page.
    dial_uuids: HashMap<usize, String>,
    /// Static / native Cairo per-dial overlays (`dial_idx -> premultiplied BGRA (slot_w x th)`).
    dial_static_bgra: HashMap<usize, Arc<Vec<u8>>>,
    /// Optional explicit per-dial solid background colors (`dial_idx -> [r, g, b]`) for live dials.
    dial_bgs: HashMap<usize, [u8; 3]>,
    /// Latest live `SetFrame` overlays pushed by dial plugins (`dial_idx -> CachedLiveDialFrame`).
    dial_live_frames: HashMap<usize, CachedLiveDialFrame>,
}

#[derive(Clone)]
struct CachedLiveKeyFrame {
    action_uuid: String,
    rgba: Arc<Vec<u8>>,
    label_overlay: Option<Arc<Vec<u8>>>,
}

#[derive(Clone, Default)]
struct PageWallpaperAnimState {
    /// Monotonic counter bumped whenever any key overlay / live frame / occlusion set changes.
    rev: u64,
    /// True when this animated page wallpaper also paints the Touch Strip slice in lockstep.
    covers_touch: bool,
    /// Per-key static/native transparent overlay (premultiplied BGRA, `kw x kh`) composited over
    /// each animated page wallpaper frame (icon / native Cairo + labels).
    key_overlays_bgra: HashMap<usize, Arc<Vec<u8>>>,
    /// Latest live `SetFrame` straight-alpha RGBA overlays pushed by key plugins (`key_idx -> frame`).
    key_live_frames: HashMap<usize, CachedLiveKeyFrame>,
    /// Key indices skipped by the page wallpaper worker (explicit `bg_color` override or own key GIF).
    occluded_keys: HashSet<usize>,
}

#[derive(Clone, Default)]
struct LiveBackdropCache {
    /// Per-key custom background RGB (`bg_color`); absent keys default to pure `#000000` black.
    key_bgs: HashMap<usize, [u8; 3]>,
    /// Signature of the current Page Wallpaper (`path`, `mtime`, `size`, `kind`, `mode`, `dim`).
    page_wp_sig: String,
    /// Cached sliced static Page Wallpaper frame (per-key RGB tiles + optional Touch Strip slice).
    page_wp_static: Option<Arc<SlicedDeckWallpaperFrame>>,
    /// Live overlay stack composited on top of every animated Page Wallpaper frame.
    page_wp_anim: PageWallpaperAnimState,
    /// Signature of the current Touch Strip wallpaper, strip `bg_color`, and per-dial `bg_color`s
    /// so 1 Hz single-slot updates skip rebuilding `touch_strip_rgb` when unchanged.
    touch_sig: String,
    /// Pre-rendered Touch Strip backdrop (strip `bg_color` + wallpaper + per-dial `bg_color`),
    /// sized to `kind.touchscreen_size()` (e.g., 800x100 or 1200x100).
    touch_strip_rgb: Option<Arc<ImageBuffer<Rgb<u8>, Vec<u8>>>>,
    /// Cached transparent ARgb32 (premultiplied BGRA) label overlays per key so live
    /// `SetFrame` pushes keep persistent hardware labels with zero Cairo/Pango work per frame.
    key_label_overlays: HashMap<usize, (String, Arc<Vec<u8>>)>,
    /// Cached transparent ARgb32 (premultiplied BGRA) label overlays per dial slot.
    dial_label_overlays: HashMap<usize, (String, Arc<Vec<u8>>)>,
    /// Bounded content-addressed cache of pre-encoded hardware key frames (JPEG/BMP), keyed by
    /// `(DeviceKind, rgba, w, h, custom_bg, label_sig)` hash so repeat animation frames bypass
    /// resize, compositing, label blending, transform, and JPEG encoding completely.
    encoded_key_frames: HashMap<u64, Arc<Vec<u8>>>,
    /// Bounded content-addressed cache of pre-encoded live dial frames (JPEG).
    encoded_dial_frames: HashMap<u64, Arc<Vec<u8>>>,
    /// Bounded content-addressed cache of pre-encoded live panoramic Touch Strip frames (JPEG).
    encoded_touch_strip_frames: HashMap<u64, Arc<Vec<u8>>>,
    /// Latest compositable full-strip straight-alpha RGBA buffer `(action_uuid, width, height, rgba)`
    /// pushed by an active Touch Strip plugin action so full-page syncs never flash blank.
    last_touch_strip_frame: Option<(String, u32, u32, Arc<Vec<u8>>)>,
    /// Latest straight-alpha RGBA frame `(action_uuid, width, height, rgba)` pushed by each live
    /// `SetFrame` key slot so Appearance edits / single-key resyncs preserve live artwork.
    last_key_frames: HashMap<usize, (String, u32, u32, Arc<Vec<u8>>)>,
    /// Live overlay stack composited on top of every animated Touch Strip wallpaper frame.
    touch_anim: TouchAnimOverlayState,
}

#[derive(Clone)]
pub struct HardwareManager {
    hid_api: Arc<Mutex<Option<HidApi>>>,
    open_handles: Arc<Mutex<HashMap<PathBuf, Arc<dyn DeckDevice>>>>,
    device_kinds: Arc<Mutex<HashMap<PathBuf, DeviceKind>>>,
    network_metadata: Arc<Mutex<HashMap<PathBuf, super::network_deck::DiscoveredNetworkDock>>>,
    listener_stops: Arc<Mutex<HashMap<PathBuf, Arc<AtomicBool>>>>,
    active_animations: Arc<Mutex<HashMap<String, (String, Arc<AtomicBool>)>>>,
    live_key_marquee_bases: Arc<Mutex<HashMap<String, Arc<Mutex<(u64, Vec<u8>)>>>>>,
    sync_workers: Arc<Mutex<HashMap<PathBuf, Arc<DeviceSyncQueue>>>>,
    live_backdrops: Arc<Mutex<HashMap<PathBuf, LiveBackdropCache>>>,
    native_host: Arc<Mutex<Option<crate::native_sdk::NativePluginHost>>>,
    suspended: Arc<AtomicBool>,
    branding_locked: Arc<AtomicBool>,
    branding_painted: Arc<Mutex<HashMap<PathBuf, bool>>>,
    current_brightness: Arc<Mutex<HashMap<PathBuf, u8>>>,
    transition_gen: Arc<AtomicU64>,
}

/// Sleeps up to `duration` in short slices, waking immediately if `stop_flag` becomes true.
fn sleep_interruptible(stop_flag: &AtomicBool, duration: Duration) {
    let deadline = std::time::Instant::now() + duration;
    while !stop_flag.load(Ordering::SeqCst) {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        let step = (deadline - now).min(Duration::from_millis(10));
        thread::sleep(step);
    }
}

fn parse_hex_color(hex: &str) -> Option<(f64, f64, f64)> {
    let [r, g, b] = parse_hex_rgb_u8(hex)?;
    Some((r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0))
}

fn parse_hex_rgb_u8(hex: &str) -> Option<[u8; 3]> {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some([r, g, b])
    } else {
        None
    }
}

#[inline]
fn blend_channel(fg: u8, bg: u8, a: u8) -> u8 {
    let fg = fg as u32;
    let bg = bg as u32;
    let a = a as u32;
    ((fg * a + bg * (255 - a) + 127) / 255) as u8
}

fn convert_original_key_index(key: usize) -> usize {
    let key_col = key % 5;
    (key - key_col) + (4 - key_col)
}

fn decode_dial_delta(raw_val: u8) -> i32 {
    if raw_val < 0x80 {
        raw_val as i32
    } else {
        -((0x100 - raw_val as u16) as i32)
    }
}

fn load_icon(icon_path: Option<&str>, icon_name: Option<&str>, max_size: i32) -> Option<gdk_pixbuf::Pixbuf> {
    if let Some(path) = icon_path {
        if Path::new(path).exists() {
            if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(path, max_size, max_size, true) {
                return Some(pb);
            }
        }
    }
    if let Some(name) = icon_name {
        if Path::new(name).exists() {
            if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(name, max_size, max_size, true) {
                return Some(pb);
            }
        }
        if let Some(resolved) = crate::ui::canvas::resolve_icon_path(name, max_size) {
            if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(&resolved, max_size, max_size, true) {
                return Some(pb);
            }
        }
        let candidates = [
            format!("/usr/share/pixmaps/{name}.png"),
            format!("/usr/share/pixmaps/{name}.svg"),
            format!("/usr/share/icons/hicolor/48x48/apps/{name}.png"),
            format!("/usr/share/icons/hicolor/scalable/apps/{name}.svg"),
            format!("/usr/share/icons/hicolor/128x128/apps/{name}.png"),
            format!("/usr/share/icons/hicolor/256x256/apps/{name}.png"),
        ];
        for cand in candidates {
            if Path::new(&cand).exists() {
                if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(&cand, max_size, max_size, true) {
                    return Some(pb);
                }
            }
        }
    }
    None
}

impl HardwareManager {
    pub fn new() -> Self {
        let api = match HidApi::new() {
            Ok(a) => Some(a),
            Err(e) => {
                tracing::error!("Failed to initialize libusb HIDAPI transport: {e}");
                None
            }
        };
        Self {
            hid_api: Arc::new(Mutex::new(api)),
            open_handles: Arc::new(Mutex::new(HashMap::new())),
            device_kinds: Arc::new(Mutex::new(HashMap::new())),
            network_metadata: Arc::new(Mutex::new(HashMap::new())),
            listener_stops: Arc::new(Mutex::new(HashMap::new())),
            active_animations: Arc::new(Mutex::new(HashMap::new())),
            live_key_marquee_bases: Arc::new(Mutex::new(HashMap::new())),
            sync_workers: Arc::new(Mutex::new(HashMap::new())),
            live_backdrops: Arc::new(Mutex::new(HashMap::new())),
            native_host: Arc::new(Mutex::new(None)),
            suspended: Arc::new(AtomicBool::new(false)),
            branding_locked: Arc::new(AtomicBool::new(false)),
            branding_painted: Arc::new(Mutex::new(HashMap::new())),
            current_brightness: Arc::new(Mutex::new(HashMap::new())),
            transition_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn is_suspended(&self) -> bool {
        self.suspended.load(Ordering::SeqCst)
    }

    pub fn is_branding_locked(&self) -> bool {
        self.branding_locked.load(Ordering::SeqCst)
    }

    pub fn set_branding_locked(&self, locked: bool) {
        self.branding_locked.store(locked, Ordering::SeqCst);
    }

    pub fn set_native_host(&self, host: crate::native_sdk::NativePluginHost) {
        *self.native_host.lock().unwrap() = Some(host);
    }

    fn get_native_host(&self) -> Option<crate::native_sdk::NativePluginHost> {
        self.native_host.lock().unwrap().clone()
    }

    /// Enumerates all connected Elgato Stream Deck devices over USB HID (libusb backend,
    /// matching python-elgato-streamdeck LibUSBHIDAPI so devices are always found regardless
    /// of whether Linux `usbhid` kernel driver is attached or detached).
    pub fn scan_devices(&self) -> Vec<ConnectedDevice> {
        let mut devices = Vec::new();
        let mut seen_paths: HashSet<String> = HashSet::new();
        let state = crate::models::WindowState::load();

        let mut api_guard = self.hid_api.lock().unwrap();
        if api_guard.is_none() {
            if let Ok(a) = HidApi::new() {
                *api_guard = Some(a);
            }
        }

        if let Some(ref mut api) = *api_guard {
            if let Err(e) = api.refresh_devices() {
                tracing::warn!("HIDAPI refresh_devices warning: {e}");
            }

            let mut kind_map = self.device_kinds.lock().unwrap();
            for info in api.device_list() {
                if info.vendor_id() != ELGATO_VENDOR_ID {
                    continue;
                }
                let pid = info.product_id();
                if let Some((kind, display_name)) = DeviceKind::from_usb_pid(pid) {
                    let path_str = info.path().to_string_lossy().to_string();
                    if !seen_paths.insert(path_str.clone()) {
                        continue;
                    }
                    let dev_path = PathBuf::from(&path_str);
                    let serial = info
                        .serial_number()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());

                    kind_map.insert(dev_path.clone(), kind);
                    tracing::info!(
                        "Detected Elgato Stream Deck: {} (VID={:#06x}, PID={:#06x}, serial={:?}, path={})",
                        display_name,
                        ELGATO_VENDOR_ID,
                        pid,
                        serial,
                        path_str
                    );

                    let skey = serial
                        .clone()
                        .unwrap_or_else(|| dev_path.to_string_lossy().to_string());
                    let name = state.name_for(&skey, display_name);

                    devices.push(ConnectedDevice {
                        kind,
                        name,
                        dev_path,
                        pid,
                        serial,
                    });
                }
            }
        }

        // Include paired Network Docks persisted in WindowState ONLY when genuinely reachable
        // on the LAN with an attached Stream Deck (probes run in parallel without holding locks).
        let mut to_probe: Vec<(String, PathBuf)> = Vec::new();
        let mut live_cached: Vec<(String, PathBuf, super::network_deck::DiscoveredNetworkDock)> = Vec::new();
        {
            let mut handles = self.open_handles.lock().unwrap();
            let net_meta = self.network_metadata.lock().unwrap();
            for endpoint in &state.paired_network_decks {
                let Some(clean) = super::network_deck::normalize_endpoint(endpoint) else {
                    continue;
                };
                let net_path = PathBuf::from(format!("net://{clean}"));
                let path_str = net_path.to_string_lossy().to_string();
                if !seen_paths.insert(path_str) {
                    continue;
                }
                let is_live_handle = handles.get(&net_path).map(|h| h.is_alive()).unwrap_or(false);
                if is_live_handle {
                    if let Some(cached) = net_meta.get(&net_path).cloned() {
                        live_cached.push((clean, net_path, cached));
                        continue;
                    }
                } else {
                    handles.remove(&net_path);
                }
                to_probe.push((clean, net_path));
            }
        }

        let probed: Vec<(String, PathBuf, Option<super::network_deck::DiscoveredNetworkDock>)> =
            if to_probe.len() <= 1 {
                to_probe
                    .into_iter()
                    .map(|(clean, net_path)| {
                        let dock = super::network_deck::probe_endpoint(&clean, Duration::from_millis(280));
                        (clean, net_path, dock)
                    })
                    .collect()
            } else {
                let results = Mutex::new(Vec::with_capacity(to_probe.len()));
                thread::scope(|s| {
                    for (clean, net_path) in to_probe {
                        let res_ref = &results;
                        s.spawn(move || {
                            let dock = super::network_deck::probe_endpoint(&clean, Duration::from_millis(280));
                            res_ref.lock().unwrap().push((clean, net_path, dock));
                        });
                    }
                });
                results.into_inner().unwrap()
            };

        let mut kind_map = self.device_kinds.lock().unwrap();
        let mut net_meta = self.network_metadata.lock().unwrap();
        for (clean, net_path, dock_opt) in live_cached
            .into_iter()
            .map(|(c, p, d)| (c, p, Some(d)))
            .chain(probed.into_iter())
        {
            let Some(dock) = dock_opt else {
                tracing::debug!("Paired Network Dock {clean} is currently offline/unreachable; skipping");
                net_meta.remove(&net_path);
                continue;
            };

            let Some(detected_kind) = dock.kind else {
                tracing::debug!("Paired Network Dock {clean} is online but has no Stream Deck docked; skipping");
                net_meta.insert(net_path.clone(), dock);
                continue;
            };

            net_meta.insert(net_path.clone(), dock.clone());
            kind_map.insert(net_path.clone(), detected_kind);
            let serial = dock
                .serial
                .clone()
                .or_else(|| Some(format!("NET_{}", clean.replace(['.', ':'], "_"))));
            let skey = serial
                .clone()
                .unwrap_or_else(|| format!("NET_{}", clean.replace(['.', ':'], "_")));
            let default_name = format!("{} - Network", dock.model_name);
            let name = state.name_for(&skey, &default_name);
            devices.push(ConnectedDevice {
                kind: detected_kind,
                name,
                dev_path: net_path,
                pid: dock.pid,
                serial,
            });
        }
        drop(net_meta);
        drop(kind_map);

        devices.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then_with(|| a.serial.cmp(&b.serial))
                .then_with(|| a.dev_path.cmp(&b.dev_path))
        });
        devices
    }

    /// Drops cached device handles, animation workers, backdrop caches, and metadata for devices
    /// that are no longer connected or paired.
    pub fn prune_stale_handles(&self, active_paths: &HashSet<PathBuf>) {
        self.open_handles
            .lock()
            .unwrap()
            .retain(|p, dev| active_paths.contains(p) && dev.is_alive());
        self.network_metadata
            .lock()
            .unwrap()
            .retain(|p, _| active_paths.contains(p));
        self.device_kinds
            .lock()
            .unwrap()
            .retain(|p, _| active_paths.contains(p));
        self.live_backdrops
            .lock()
            .unwrap()
            .retain(|p, _| active_paths.contains(p));
        self.branding_painted
            .lock()
            .unwrap()
            .retain(|p, _| active_paths.contains(p));
        self.current_brightness
            .lock()
            .unwrap()
            .retain(|p, _| active_paths.contains(p));
        {
            let active_prefixes: Vec<String> = active_paths
                .iter()
                .map(|p| p.display().to_string())
                .collect();
            let mut anims = self.active_animations.lock().unwrap();
            anims.retain(|k, (_, stop_flag)| {
                let keep = active_prefixes.iter().any(|pref| {
                    k.starts_with(&format!("key_{pref}_"))
                        || k == &format!("touch_{pref}")
                        || k == &format!("page_wp_{pref}")
                });
                if !keep {
                    stop_flag.store(true, Ordering::SeqCst);
                }
                keep
            });
        }
        let stale_workers: Vec<Arc<DeviceSyncQueue>> = {
            let mut map = self.sync_workers.lock().unwrap();
            let stale_keys: Vec<PathBuf> = map
                .keys()
                .filter(|k| !active_paths.contains(*k))
                .cloned()
                .collect();
            stale_keys
                .into_iter()
                .filter_map(|k| map.remove(&k))
                .collect()
        };
        for q in stale_workers {
            q.sync_gen.fetch_add(1, Ordering::SeqCst);
            let mut st = q.state.lock().unwrap();
            st.full_page = None;
            st.single_slots.clear();
            st.live_frames.clear();
            st.stopped = true;
            q.cv.notify_all();
        }
    }

    /// Reads Linux `/sys/bus/usb/devices` to build a lightweight, zero-USB-I/O signature of all
    /// currently attached Elgato Stream Deck USB devices (`bus:dev:pid:serial`).
    pub fn elgato_usb_sysfs_signature() -> Vec<String> {
        let mut sigs = Vec::new();
        let Ok(entries) = std::fs::read_dir("/sys/bus/usb/devices") else {
            return sigs;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(vid_str) = std::fs::read_to_string(path.join("idVendor")) else {
                continue;
            };
            if !vid_str.trim().eq_ignore_ascii_case("0fd9") {
                continue;
            }
            let Ok(pid_str) = std::fs::read_to_string(path.join("idProduct")) else {
                continue;
            };
            let Ok(pid) = u16::from_str_radix(pid_str.trim(), 16) else {
                continue;
            };
            if DeviceKind::from_usb_pid(pid).is_none() {
                continue;
            }
            let bus = std::fs::read_to_string(path.join("busnum"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            let dev = std::fs::read_to_string(path.join("devnum"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            let serial = std::fs::read_to_string(path.join("serial"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            sigs.push(format!("{bus}:{dev}:{pid:04x}:{serial}"));
        }
        sigs.sort();
        sigs
    }

    /// Spawns a lightweight background watcher that detects USB Stream Deck plug-in and unplug
    /// events via sysfs (zero USB I/O or interference with active HID streams) and invokes
    /// `on_change` after a short udev permission settle delay.
    pub fn start_usb_hotplug_monitor<F>(stop_flag: Arc<AtomicBool>, on_change: F)
    where
        F: Fn() + Send + 'static,
    {
        thread::spawn(move || {
            let mut last_sig = Self::elgato_usb_sysfs_signature();
            tracing::info!(
                "Started automatic USB Stream Deck hotplug monitor (initial USB decks={})",
                last_sig.len()
            );
            while !stop_flag.load(Ordering::SeqCst) {
                sleep_interruptible(&stop_flag, Duration::from_millis(1000));
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                let cur_sig = Self::elgato_usb_sysfs_signature();
                if cur_sig != last_sig {
                    // Brief settle delay so udev finishes applying /dev/bus/usb + hidraw permissions
                    sleep_interruptible(&stop_flag, Duration::from_millis(450));
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    let settled_sig = Self::elgato_usb_sysfs_signature();
                    if settled_sig != last_sig {
                        tracing::info!(
                            "USB Stream Deck hotplug detected ({} -> {} USB deck(s))",
                            last_sig.len(),
                            settled_sig.len()
                        );
                        last_sig = settled_sig;
                        on_change();
                    }
                }
            }
        });
    }

    /// Returns a persistent shared device handle for `dev_path` (USB HID or Network TCP).
    fn get_or_open_device(&self, dev_path: &Path) -> Result<Arc<dyn DeckDevice>, String> {
        if self.is_suspended() {
            return Err("Hardware transport is suspended".to_string());
        }
        let path_str = dev_path.to_string_lossy();
        if path_str.starts_with("net://") {
            {
                let handles = self.open_handles.lock().unwrap();
                if let Some(existing) = handles.get(dev_path) {
                    return Ok(existing.clone());
                }
            }
            let endpoint = path_str.strip_prefix("net://").unwrap();
            let kind = self.lookup_kind(dev_path);
            let client = super::network_deck::NetworkDeckClient::connect(endpoint, kind)?;
            let arc: Arc<dyn DeckDevice> = Arc::new(client);
            self.open_handles
                .lock()
                .unwrap()
                .insert(dev_path.to_path_buf(), arc.clone());
            return Ok(arc);
        }
        {
            let handles = self.open_handles.lock().unwrap();
            if let Some(existing) = handles.get(dev_path) {
                return Ok(existing.clone());
            }
        }

        let path_str = dev_path.to_string_lossy();
        let c_path = CString::new(path_str.as_bytes())
            .map_err(|e| format!("Invalid HID device path '{}': {e}", path_str))?;

        // Serialize concurrent opens on the same USB interface via `hid_api` and re-check
        // `open_handles` while holding it so startup threads (e.g. fade-in + input listener)
        // never race to call `api.open_path()` twice on the same device.
        let api_guard = self.hid_api.lock().unwrap();
        if self.is_suspended() {
            return Err("Hardware transport is suspended".to_string());
        }
        {
            let handles = self.open_handles.lock().unwrap();
            if let Some(existing) = handles.get(dev_path) {
                return Ok(existing.clone());
            }
        }
        let api = api_guard
            .as_ref()
            .ok_or_else(|| "HIDAPI transport is not initialized".to_string())?;

        let dev = api
            .open_path(&c_path)
            .map_err(|e| format!("Failed to open USB HID device '{}': {e}", path_str))?;

        // Match python-elgato-streamdeck LibUSBHIDAPI: always use non-blocking reads so the
        // input polling thread never holds the device mutex while waiting for USB reports!
        let nonblocking_ok = match dev.set_blocking_mode(false) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("Could not set non-blocking mode on {}: {e}", path_str);
                false
            }
        };

        let arc: Arc<dyn DeckDevice> = Arc::new(Mutex::new(dev));
        if nonblocking_ok {
            Self::drain_stale_input_reports(arc.as_ref(), &path_str);
        }
        self.open_handles
            .lock()
            .unwrap()
            .insert(dev_path.to_path_buf(), arc.clone());
        Ok(arc)
    }

    /// Discards any stale buffered input reports lingering on a newly opened non-blocking HID
    /// handle so old pre-open button/touch events cannot replay on startup or USB recovery.
    fn drain_stale_input_reports(dev: &dyn DeckDevice, dev_label: &str) -> usize {
        let mut buf = [0u8; HID_INPUT_REPORT_BUF_LEN];
        let mut drained = 0usize;
        for _ in 0..MAX_STALE_HID_DRAIN_READS {
            match dev.read_input_report(&mut buf) {
                Ok(n) if n > 0 => drained += 1,
                _ => break,
            }
        }
        if drained > 0 {
            tracing::debug!(
                "Drained {} stale HID input report(s) on {}",
                drained,
                dev_label
            );
        }
        drained
    }

    fn lookup_kind(&self, dev_path: &Path) -> DeviceKind {
        self.device_kinds
            .lock()
            .unwrap()
            .get(dev_path)
            .copied()
            .unwrap_or(DeviceKind::StreamDeckMK2)
    }

    /// Stops all active animation/marquee threads without dropping device handles.
    pub fn stop_all_animations(&self) {
        let mut anims = self.active_animations.lock().unwrap();
        for (_, (_, flag)) in anims.drain() {
            flag.store(true, Ordering::SeqCst);
        }
        self.live_key_marquee_bases.lock().unwrap().clear();
    }

    /// Stops all active device listeners without closing handles.
    pub fn stop_all_listeners(&self) {
        let mut stops = self.listener_stops.lock().unwrap();
        for (_, flag) in stops.drain() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Stops and drains all per-device background hardware sync worker threads.
    fn stop_all_sync_workers(&self) {
        let workers: Vec<Arc<DeviceSyncQueue>> = {
            let mut map = self.sync_workers.lock().unwrap();
            map.drain().map(|(_, q)| q).collect()
        };
        for q in workers {
            q.sync_gen.fetch_add(1, Ordering::SeqCst);
            let mut st = q.state.lock().unwrap();
            st.full_page = None;
            st.single_slots.clear();
            st.live_frames.clear();
            st.stopped = true;
            q.cv.notify_all();
        }
    }

    /// Cancels any queued/in-flight async page or slot sync for a specific device path
    /// (used before blocking fade-in / branding transitions so stale jobs never race).
    fn cancel_pending_sync_for(&self, dev_path: &Path) {
        let q_opt = self.sync_workers.lock().unwrap().get(dev_path).cloned();
        if let Some(q) = q_opt {
            q.sync_gen.fetch_add(1, Ordering::SeqCst);
            let mut st = q.state.lock().unwrap();
            st.full_page = None;
            st.single_slots.clear();
            st.live_frames.clear();
        }
    }

    /// Returns (or lazily spawns) the dedicated single-threaded coalescing hardware sync worker
    /// for `dev_path`. Keeps the GTK main thread 100% free of JPEG encoding and USB HID I/O.
    fn get_or_spawn_sync_worker(&self, dev_path: &Path) -> Arc<DeviceSyncQueue> {
        let mut map = self.sync_workers.lock().unwrap();
        if let Some(existing) = map.get(dev_path) {
            if !existing.state.lock().unwrap().stopped {
                return existing.clone();
            }
        }
        let queue = Arc::new(DeviceSyncQueue {
            state: Mutex::new(PendingSyncWork::default()),
            cv: Condvar::new(),
            sync_gen: AtomicU64::new(0),
        });
        map.insert(dev_path.to_path_buf(), queue.clone());
        drop(map);

        let hw_w = self.clone();
        let path_w = dev_path.to_path_buf();
        let q_w = queue.clone();
        thread::spawn(move || {
            loop {
                let (full_job, slot_jobs, frame_jobs) = {
                    let mut st = q_w.state.lock().unwrap();
                    while !st.stopped
                        && st.full_page.is_none()
                        && st.single_slots.is_empty()
                        && st.live_frames.is_empty()
                    {
                        st = q_w.cv.wait(st).unwrap();
                    }
                    if st.stopped {
                        break;
                    }
                    if let Some(full) = st.full_page.take() {
                        st.single_slots.clear();
                        st.live_frames.clear();
                        (Some(full), Vec::new(), Vec::new())
                    } else {
                        let slots: Vec<(String, (String, DeviceKind, Profile))> =
                            st.single_slots.drain().collect();
                        let frames: Vec<(String, PendingLiveFrame)> =
                            st.live_frames.drain().collect();
                        (None, slots, frames)
                    }
                };

                if let Some((device_key, kind, profile, expected_gen)) = full_job {
                    hw_w.sync_hardware_page_inner(
                        &path_w,
                        &device_key,
                        kind,
                        &profile,
                        Some((&q_w.sync_gen, expected_gen)),
                    );
                } else {
                    for (slot, (device_key, kind, profile)) in slot_jobs {
                        if hw_w.is_suspended() || hw_w.is_branding_locked() {
                            break;
                        }
                        if q_w.state.lock().unwrap().full_page.is_some() {
                            break;
                        }
                        hw_w.sync_single_slot_blocking(&path_w, &device_key, kind, &profile, &slot);
                    }
                    for (slot, frame) in frame_jobs {
                        if hw_w.is_suspended() || hw_w.is_branding_locked() {
                            break;
                        }
                        if q_w.state.lock().unwrap().full_page.is_some() {
                            break;
                        }
                        hw_w.push_live_frame_blocking(
                            &path_w,
                            frame.kind,
                            &slot,
                            &frame.rgba,
                            frame.width,
                            frame.height,
                            frame.region,
                            frame.action_uuid.as_deref(),
                            frame.appearance.as_ref(),
                        );
                    }
                }
            }
        });

        queue
    }

    /// Writes the Ballista branding frames (centered logo + black surround keys +
    /// touch strip / Neo info bar) directly to an already-open `DeckDevice`.
    pub fn write_branding_direct(dev: &dyn DeckDevice, kind: DeviceKind) -> Result<(), String> {
        if !kind.is_visual() {
            return Ok(());
        }
        let frames = branding_frames_for(kind);
        let total_keys = kind.total_keys();
        for key in 0..total_keys {
            let bytes = frames.logo_keys.get(&key).unwrap_or(&frames.black_key);
            if !bytes.is_empty() {
                Self::write_key_image_direct(dev, kind, key, bytes)?;
            }
        }
        if let (Some((tw, th)), Some(jpeg)) = (kind.touchscreen_size(), frames.touchscreen_jpeg.as_deref()) {
            Self::write_touchscreen_image_direct(dev, kind, 0, 0, tw as u16, th as u16, jpeg)?;
        }
        if kind.has_info_screen() {
            if let Some(ref jpeg) = frames.neo_info_bar_jpeg {
                Self::write_neo_screen_image_direct(dev, jpeg)?;
            }
        }
        Ok(())
    }

    /// Smoothly fades hardware backlight brightness between `from` and `to` using a cosine
    /// ease-in-out curve (~60Hz). Returns `false` if cancelled by a newer `transition_gen`.
    fn fade_brightness_interruptible(
        dev_arc: &Arc<dyn DeckDevice>,
        dev_path: &Path,
        kind: DeviceKind,
        from: u8,
        to: u8,
        duration_ms: u64,
        steps: u32,
        cur_bright_map: &Arc<Mutex<HashMap<PathBuf, u8>>>,
        gen_guard: Option<(&Arc<AtomicU64>, u64)>,
    ) -> bool {
        if !kind.is_visual() {
            return true;
        }
        let from = from.min(100);
        let to = to.min(100);
        if from == to || steps == 0 || duration_ms == 0 {
            if let Some((gen_arc, expected)) = gen_guard {
                if gen_arc.load(Ordering::SeqCst) != expected {
                    return false;
                }
            }
            let _ = Self::send_brightness_direct(dev_arc.as_ref(), kind, to);
            cur_bright_map
                .lock()
                .unwrap()
                .insert(dev_path.to_path_buf(), to);
            return true;
        }

        let step_ms = (duration_ms / steps as u64).max(10);
        let mut last_sent: Option<u8> = None;

        for i in 1..=steps {
            if let Some((gen_arc, expected)) = gen_guard {
                if gen_arc.load(Ordering::SeqCst) != expected {
                    return false;
                }
            }
            let t = i as f64 / steps as f64;
            let eased = 0.5 - 0.5 * (std::f64::consts::PI * t).cos();
            let val = (from as f64 + (to as f64 - from as f64) * eased)
                .round()
                .clamp(0.0, 100.0) as u8;
            if last_sent != Some(val) {
                let _ = Self::send_brightness_direct(dev_arc.as_ref(), kind, val);
                cur_bright_map
                    .lock()
                    .unwrap()
                    .insert(dev_path.to_path_buf(), val);
                last_sent = Some(val);
            }
            if i < steps {
                thread::sleep(Duration::from_millis(step_ms));
            }
        }
        true
    }

    /// Safely stops all listeners/animations, drains open device handles while waiting
    /// for worker threads to release cloned `Arc` references, optionally runs the Ballista
    /// branding transition in parallel across all connected decks, and tears down transport.
    fn teardown_transport_with_transition(
        &self,
        show_branding: bool,
        fade_to_zero_after_hold: bool,
        default_brightness: u8,
    ) {
        self.transition_gen.fetch_add(1, Ordering::SeqCst);
        self.stop_all_sync_workers();
        self.stop_all_listeners();
        self.stop_all_animations();

        let drained: Vec<(PathBuf, Arc<dyn DeckDevice>)> = {
            let mut handles = self.open_handles.lock().unwrap();
            handles.drain().collect()
        };

        // Wait briefly for listener/animation/fade threads to exit and drop their cloned
        // device handles before we run the final power transition and close handles.
        let wait_deadline = std::time::Instant::now() + Duration::from_millis(250);
        while drained.iter().any(|(_, arc)| Arc::strong_count(arc) > 1)
            && std::time::Instant::now() < wait_deadline
        {
            thread::sleep(Duration::from_millis(5));
        }

        if show_branding && !drained.is_empty() {
            let kinds = self.device_kinds.lock().unwrap().clone();
            let painted_snap = self.branding_painted.lock().unwrap().clone();
            let bright_snap = self.current_brightness.lock().unwrap().clone();
            let bright_map = self.current_brightness.clone();

            thread::scope(|s| {
                for (path, dev_arc) in &drained {
                    let kind = kinds
                        .get(path)
                        .copied()
                        .unwrap_or(DeviceKind::StreamDeckMK2);
                    if !kind.is_visual() {
                        continue;
                    }
                    let already_branded = painted_snap.get(path).copied().unwrap_or(false);
                    let cur_b = bright_snap.get(path).copied().unwrap_or(default_brightness);
                    let bm = bright_map.clone();
                    let p = path.clone();

                    s.spawn(move || {
                        if already_branded {
                            // Branding is already on screen (e.g. suspending/shutting down from Lock Screen)
                            if fade_to_zero_after_hold && cur_b > 0 {
                                Self::fade_brightness_interruptible(
                                    dev_arc, &p, kind, cur_b, 0, 320, 18, &bm, None,
                                );
                            } else if fade_to_zero_after_hold {
                                let _ = Self::send_brightness_direct(dev_arc.as_ref(), kind, 0);
                            }
                            return;
                        }

                        if cur_b > 0 {
                            // 1. Fade Action UI out cleanly to 0%
                            Self::fade_brightness_interruptible(
                                dev_arc, &p, kind, cur_b, 0, 240, 14, &bm, None,
                            );
                        } else {
                            let _ = Self::send_brightness_direct(dev_arc.as_ref(), kind, 0);
                        }

                        // 2. Paint Ballista 2x2 logo + touch strip while dark (zero tearing)
                        if let Err(e) = Self::write_branding_direct(dev_arc.as_ref(), kind) {
                            tracing::warn!(
                                "Failed to write Ballista branding to {} ({}): {e}",
                                kind.name(),
                                p.display()
                            );
                        }

                        if cur_b == 0 {
                            // Manually slept deck: branding is now safely in framebuffer, stay dark
                            return;
                        }

                        // 3. Fade Ballista branding smoothly in
                        let target_b = cur_b.max(35);
                        Self::fade_brightness_interruptible(
                            dev_arc, &p, kind, 0, target_b, 260, 15, &bm, None,
                        );

                        if fade_to_zero_after_hold {
                            // 4. Option A: Hold Ballista branding briefly, then fade cleanly to 0% black
                            thread::sleep(Duration::from_millis(550));
                            Self::fade_brightness_interruptible(
                                dev_arc, &p, kind, target_b, 0, 320, 18, &bm, None,
                            );
                        }
                    });
                }
            });
        }

        // Explicitly close all HidDevice handles BEFORE dropping HidApi (hid_exit / libusb_exit).
        drop(drained);
        self.device_kinds.lock().unwrap().clear();
        self.network_metadata.lock().unwrap().clear();
        self.live_backdrops.lock().unwrap().clear();
        self.branding_painted.lock().unwrap().clear();
        self.current_brightness.lock().unwrap().clear();
        *self.hid_api.lock().unwrap() = None;
    }

    /// Prepares hardware for system suspend (Option A): fades Action UI into Ballista branding,
    /// holds briefly, fades backlight to 0%, stops listeners & animations, and releases USB HID.
    pub fn prepare_for_suspend(&self) {
        tracing::info!("Preparing Elgato Stream Deck hardware for system suspend (branding fade -> 0%)...");
        self.suspended.store(true, Ordering::SeqCst);
        self.branding_locked.store(true, Ordering::SeqCst);
        self.teardown_transport_with_transition(true, true, 75);
        tracing::info!("Stream Deck suspend branding transition complete; USB HID transport released");
    }

    /// Prepares hardware for shutdown/reboot (Option A: `fade_to_zero_after_hold = true`) or
    /// logout/restart (`fade_to_zero_after_hold = false`, leaving Ballista branding lit for GDM).
    pub fn prepare_for_shutdown(&self, fade_to_zero_after_hold: bool) {
        tracing::info!(
            "Running Stream Deck exit branding transition (fade_to_zero={fade_to_zero_after_hold})..."
        );
        self.suspended.store(true, Ordering::SeqCst);
        self.branding_locked.store(true, Ordering::SeqCst);
        self.teardown_transport_with_transition(true, fade_to_zero_after_hold, 75);
        tracing::info!("Stream Deck exit branding transition complete; USB HID transport released");
    }

    /// Full USB HID transport reset (used on system wake, Tray Rescan, and I/O error recovery):
    /// tears down stale handles/animations and initializes a fresh `HidApi` (libusb) context.
    pub fn reset_transport(&self) {
        self.suspended.store(true, Ordering::SeqCst);
        self.teardown_transport_with_transition(false, false, 0);
        let fresh_api = match HidApi::new() {
            Ok(a) => Some(a),
            Err(e) => {
                tracing::error!("Failed to re-initialize libusb HIDAPI transport: {e}");
                None
            }
        };
        *self.hid_api.lock().unwrap() = fresh_api;
        self.suspended.store(false, Ordering::SeqCst);
    }

    /// Stops all background listeners/animations and releases USB device handles cleanly.
    pub fn shutdown(&self) {
        self.suspended.store(true, Ordering::SeqCst);
        self.teardown_transport_with_transition(false, false, 0);
    }

    /// Transitions all connected visual decks in parallel from their current display (e.g.
    /// boot branding or lock screen branding) into the live Action UI with a smooth fade-out ->
    /// frame swap -> fade-in crossfade.
    pub fn fade_in_all_devices_async(
        &self,
        targets: Vec<(PathBuf, String, DeviceKind, Profile, u8)>,
        assumed_start_brightness: Option<u8>,
    ) {
        self.branding_locked.store(false, Ordering::SeqCst);
        let my_gen = self.transition_gen.fetch_add(1, Ordering::SeqCst) + 1;

        for (dev_path, device_key, kind, profile, brightness) in targets {
            let hw = self.clone();
            thread::spawn(move || {
                if hw.is_suspended() || hw.is_branding_locked() {
                    return;
                }
                if !kind.is_visual() {
                    return;
                }
                let t0 = std::time::Instant::now();
                let dev_arc = match hw.get_or_open_device(&dev_path) {
                    Ok(d) => d,
                    Err(e) => {
                        tracing::warn!("Cannot open {} for fade-in sync: {e}", dev_path.display());
                        return;
                    }
                };

                let start_b = hw
                    .current_brightness
                    .lock()
                    .unwrap()
                    .get(&dev_path)
                    .copied()
                    .or(assumed_start_brightness)
                    .unwrap_or(0);

                // 1. Fade out existing branding (if lit) to 0% so frame swap is completely tear-free
                if start_b > 0 {
                    if !Self::fade_brightness_interruptible(
                        &dev_arc,
                        &dev_path,
                        kind,
                        start_b,
                        0,
                        220,
                        13,
                        &hw.current_brightness,
                        Some((&hw.transition_gen, my_gen)),
                    ) {
                        return;
                    }
                } else {
                    let _ = Self::send_brightness_direct(dev_arc.as_ref(), kind, 0);
                    hw.current_brightness
                        .lock()
                        .unwrap()
                        .insert(dev_path.clone(), 0);
                }

                if hw.transition_gen.load(Ordering::SeqCst) != my_gen
                    || hw.is_suspended()
                    || hw.is_branding_locked()
                {
                    return;
                }

                // 2. Render and upload the complete Action UI while dark at 0%
                hw.cancel_pending_sync_for(&dev_path);
                hw.sync_hardware_page_blocking(&dev_path, &device_key, kind, &profile);

                if hw.transition_gen.load(Ordering::SeqCst) != my_gen
                    || hw.is_suspended()
                    || hw.is_branding_locked()
                {
                    return;
                }

                // 3. Smoothly fade Action UI up to the deck's saved brightness
                Self::fade_brightness_interruptible(
                    &dev_arc,
                    &dev_path,
                    kind,
                    0,
                    brightness,
                    320,
                    18,
                    &hw.current_brightness,
                    Some((&hw.transition_gen, my_gen)),
                );

                tracing::info!(
                    "Fade-in hardware sync complete for {} ({}) in {:?}",
                    kind.name(),
                    dev_path.display(),
                    t0.elapsed()
                );
            });
        }
    }

    /// Transitions all connected visual decks in parallel to the Ballista branding screen
    /// (used when locking the screen or waking from suspend onto the lock screen).
    pub fn fade_to_branding_all_async(
        &self,
        targets: Vec<(PathBuf, DeviceKind, u8)>,
        fade_from_zero: bool,
    ) {
        self.branding_locked.store(true, Ordering::SeqCst);
        let my_gen = self.transition_gen.fetch_add(1, Ordering::SeqCst) + 1;
        for (dev_path, _, _) in &targets {
            self.cancel_pending_sync_for(dev_path);
        }
        self.stop_all_animations();

        for (dev_path, kind, target_brightness) in targets {
            let hw = self.clone();
            thread::spawn(move || {
                if hw.is_suspended() || !kind.is_visual() {
                    return;
                }
                let dev_arc = match hw.get_or_open_device(&dev_path) {
                    Ok(d) => d,
                    Err(e) => {
                        tracing::warn!("Cannot open {} for lock branding: {e}", dev_path.display());
                        return;
                    }
                };

                let start_b = if fade_from_zero {
                    0
                } else {
                    hw.current_brightness
                        .lock()
                        .unwrap()
                        .get(&dev_path)
                        .copied()
                        .unwrap_or(target_brightness)
                };

                // 1. Fade Action UI down to 0%
                if start_b > 0 {
                    if !Self::fade_brightness_interruptible(
                        &dev_arc,
                        &dev_path,
                        kind,
                        start_b,
                        0,
                        240,
                        14,
                        &hw.current_brightness,
                        Some((&hw.transition_gen, my_gen)),
                    ) {
                        return;
                    }
                } else {
                    let _ = Self::send_brightness_direct(dev_arc.as_ref(), kind, 0);
                    hw.current_brightness
                        .lock()
                        .unwrap()
                        .insert(dev_path.clone(), 0);
                }

                if hw.transition_gen.load(Ordering::SeqCst) != my_gen || hw.is_suspended() {
                    return;
                }

                // 2. Paint Ballista 2x2 logo + touch strip while dark
                let write_ok = match Self::write_branding_direct(dev_arc.as_ref(), kind) {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::warn!(
                            "Failed to render Ballista lock branding on {}: {e}",
                            dev_path.display()
                        );
                        false
                    }
                };
                if write_ok {
                    hw.branding_painted
                        .lock()
                        .unwrap()
                        .insert(dev_path.clone(), true);
                }

                if hw.transition_gen.load(Ordering::SeqCst) != my_gen || hw.is_suspended() {
                    return;
                }

                // 3. Fade Ballista branding smoothly up to target_brightness
                if target_brightness > 0 {
                    Self::fade_brightness_interruptible(
                        &dev_arc,
                        &dev_path,
                        kind,
                        0,
                        target_brightness,
                        300,
                        16,
                        &hw.current_brightness,
                        Some((&hw.transition_gen, my_gen)),
                    );
                }
            });
        }
    }

    /// Standalone headless boot-splash runner (requires no GTK/Wayland/D-Bus).
    /// Retries USB scan briefly during early kernel boot, paints the Ballista 2x2 logo +
    /// touch strip onto every connected Stream Deck in parallel, smoothly fades up to
    /// `target_brightness`, and optionally holds and fades back to 0% (for testing Option A).
    pub fn run_boot_splash(
        target_brightness: u8,
        animate_fade_in: bool,
        hold_then_fade_off: bool,
    ) -> usize {
        let hw = Self::new();
        let mut devices = hw.scan_devices();
        for attempt in 1..=3 {
            if !devices.is_empty() {
                break;
            }
            tracing::info!(
                "No Elgato Stream Decks enumerated yet (boot retry {attempt}/3)..."
            );
            thread::sleep(Duration::from_millis(450));
            devices = hw.scan_devices();
        }
        if devices.is_empty() {
            tracing::info!("Boot splash: no Elgato Stream Deck devices found");
            return 0;
        }

        let total_detected = devices.len();
        let painted = AtomicUsize::new(0);
        thread::scope(|s| {
            for dev_info in &devices {
                if !dev_info.kind.is_visual() {
                    continue;
                }
                let hw_ref = &hw;
                let painted_ref = &painted;
                s.spawn(move || {
                    let dev_arc = match hw_ref.get_or_open_device(&dev_info.dev_path) {
                        Ok(d) => d,
                        Err(e) => {
                            tracing::warn!(
                                "Boot splash could not open {} ({}): {e}",
                                dev_info.name,
                                dev_info.dev_path.display()
                            );
                            return;
                        }
                    };
                    let _ = Self::send_brightness_direct(dev_arc.as_ref(), dev_info.kind, 0);
                    if let Err(e) = Self::write_branding_direct(dev_arc.as_ref(), dev_info.kind) {
                        tracing::warn!(
                            "Boot splash write failed on {} ({}): {e}",
                            dev_info.name,
                            dev_info.dev_path.display()
                        );
                        return;
                    }
                    if target_brightness > 0 {
                        if animate_fade_in {
                            Self::fade_brightness_interruptible(
                                &dev_arc,
                                &dev_info.dev_path,
                                dev_info.kind,
                                0,
                                target_brightness,
                                320,
                                18,
                                &hw_ref.current_brightness,
                                None,
                            );
                        } else {
                            let _ = Self::send_brightness_direct(
                                dev_arc.as_ref(),
                                dev_info.kind,
                                target_brightness,
                            );
                        }
                    }
                    if hold_then_fade_off && target_brightness > 0 {
                        thread::sleep(Duration::from_millis(600));
                        Self::fade_brightness_interruptible(
                            &dev_arc,
                            &dev_info.dev_path,
                            dev_info.kind,
                            target_brightness,
                            0,
                            320,
                            18,
                            &hw_ref.current_brightness,
                            None,
                        );
                    }
                    painted_ref.fetch_add(1, Ordering::SeqCst);
                });
            }
        });

        hw.shutdown();
        let painted_count = painted.load(Ordering::SeqCst);
        tracing::info!(
            "Ballista boot splash completed for {painted_count}/{total_detected} device(s)"
        );
        painted_count
    }

    /// Phase-1 Fast Boot: renders and pushes initial saved brightness & active pages to ALL
    /// connected decks simultaneously on parallel threads (<250ms total even with multiple decks).
    pub fn sync_all_devices_async(&self, targets: Vec<(PathBuf, String, DeviceKind, Profile, u8)>) {
        self.fade_in_all_devices_async(targets, Some(75));
    }

    fn send_brightness_direct(dev: &dyn DeckDevice, kind: DeviceKind, brightness: u8) -> Result<(), String> {
        let pct = brightness.min(100);
        match kind {
            DeviceKind::StreamDeckOriginal | DeviceKind::StreamDeckMini => {
                let mut payload = [0u8; 17];
                payload[0..6].copy_from_slice(&[0x05, 0x55, 0xAA, 0xD1, 0x01, pct]);
                dev.send_feature_report(&payload)
                    .map_err(|e| format!("Gen1 set_brightness failed: {e}"))?;
            }
            _ => {
                let mut payload = [0u8; 32];
                payload[0..3].copy_from_slice(&[0x03, 0x08, pct]);
                dev.send_feature_report(&payload)
                    .map_err(|e| format!("Gen2 set_brightness failed: {e}"))?;
            }
        }
        Ok(())
    }

    /// Send hardware brightness feature report (0-100%) using the exact Gen1 or Gen2 protocol
    pub fn set_brightness(&self, dev_path: &Path, brightness: u8) -> Result<(), String> {
        if self.is_branding_locked() {
            return Ok(());
        }
        let kind = self.lookup_kind(dev_path);
        if !kind.is_visual() {
            return Ok(());
        }

        let dev_arc = self.get_or_open_device(dev_path)?;
        let res = Self::send_brightness_direct(dev_arc.as_ref(), kind, brightness);
        if res.is_ok() {
            self.current_brightness
                .lock()
                .unwrap()
                .insert(dev_path.to_path_buf(), brightness.min(100));
        }
        res
    }

    /// Write an encoded key image (BMP for Original/Mini, JPEG for Gen2) directly to an open DeckDevice
    pub fn write_key_image_direct(
        dev: &dyn DeckDevice,
        kind: DeviceKind,
        key: usize,
        image_data: &[u8],
    ) -> Result<(), String> {
        if image_data.is_empty() {
            return Ok(());
        }
        match kind {
            DeviceKind::StreamDeckPedal => Ok(()),
            DeviceKind::StreamDeckOriginal => {
                const REPORT_LEN: usize = 8191;
                let payload_len = (image_data.len() / 2).max(1);
                let hw_key = convert_original_key_index(key);
                let mut bytes_remaining = image_data.len();
                let mut page_number: usize = 0;
                let mut packets: Vec<Vec<u8>> = Vec::with_capacity(2);

                while bytes_remaining > 0 {
                    let this_length = std::cmp::min(bytes_remaining, payload_len);
                    let is_last: u8 = if this_length == bytes_remaining { 1 } else { 0 };
                    let bytes_sent = page_number * payload_len;

                    let mut packet = vec![0u8; REPORT_LEN];
                    packet[0] = 0x02;
                    packet[1] = 0x01;
                    packet[2] = (page_number + 1) as u8;
                    packet[3] = 0x00;
                    packet[4] = is_last;
                    packet[5] = (hw_key + 1) as u8;

                    let copy_len = this_length.min(REPORT_LEN - 16);
                    packet[16..16 + copy_len]
                        .copy_from_slice(&image_data[bytes_sent..bytes_sent + copy_len]);
                    packets.push(packet);

                    bytes_remaining -= this_length;
                    page_number += 1;
                }
                dev.write_packets(&packets)
                    .map_err(|e| format!("StreamDeckOriginal write_key_image failed: {e}"))
            }
            DeviceKind::StreamDeckMini => {
                const REPORT_LEN: usize = 1024;
                const HEADER_LEN: usize = 16;
                const PAYLOAD_LEN: usize = REPORT_LEN - HEADER_LEN; // 1008 bytes

                let mut bytes_remaining = image_data.len();
                let mut page_number: usize = 0;
                let mut packets: Vec<Vec<u8>> =
                    Vec::with_capacity((image_data.len() + PAYLOAD_LEN - 1) / PAYLOAD_LEN);

                while bytes_remaining > 0 {
                    let this_length = std::cmp::min(bytes_remaining, PAYLOAD_LEN);
                    let is_last: u8 = if this_length == bytes_remaining { 1 } else { 0 };
                    let bytes_sent = page_number * PAYLOAD_LEN;

                    let mut packet = vec![0u8; REPORT_LEN];
                    packet[0] = 0x02;
                    packet[1] = 0x01;
                    packet[2] = (page_number & 0xFF) as u8;
                    packet[3] = 0x00;
                    packet[4] = is_last;
                    packet[5] = (key + 1) as u8;

                    packet[HEADER_LEN..HEADER_LEN + this_length]
                        .copy_from_slice(&image_data[bytes_sent..bytes_sent + this_length]);
                    packets.push(packet);

                    bytes_remaining -= this_length;
                    page_number += 1;
                }
                dev.write_packets(&packets)
                    .map_err(|e| format!("StreamDeckMini write_key_image failed: {e}"))
            }
            _ => {
                // Gen2 JPEG protocol: MK.2, Original V2, XL, XL V2, Neo, Plus, Plus XL, Studio
                const REPORT_LEN: usize = 1024;
                const HEADER_LEN: usize = 8;
                const PAYLOAD_LEN: usize = REPORT_LEN - HEADER_LEN; // 1016 bytes

                let mut bytes_remaining = image_data.len();
                let mut page_number: u16 = 0;
                let mut packets: Vec<Vec<u8>> =
                    Vec::with_capacity((image_data.len() + PAYLOAD_LEN - 1) / PAYLOAD_LEN);

                while bytes_remaining > 0 {
                    let this_length = std::cmp::min(bytes_remaining, PAYLOAD_LEN);
                    let is_last: u8 = if this_length == bytes_remaining { 1 } else { 0 };
                    let bytes_sent = page_number as usize * PAYLOAD_LEN;

                    let mut packet = vec![0u8; REPORT_LEN];
                    packet[0] = 0x02; // Output Report ID
                    packet[1] = 0x07; // Set key image command
                    packet[2] = (key & 0xFF) as u8;
                    packet[3] = is_last;
                    packet[4] = (this_length & 0xFF) as u8;
                    packet[5] = ((this_length >> 8) & 0xFF) as u8;
                    packet[6] = (page_number & 0xFF) as u8;
                    packet[7] = ((page_number >> 8) & 0xFF) as u8;

                    packet[HEADER_LEN..HEADER_LEN + this_length]
                        .copy_from_slice(&image_data[bytes_sent..bytes_sent + this_length]);
                    packets.push(packet);

                    page_number += 1;
                    bytes_remaining -= this_length;
                }
                dev.write_packets(&packets)
                    .map_err(|e| format!("Gen2 write_key_image failed: {e}"))
            }
        }
    }

    /// Write a touchscreen strip JPEG to Stream Deck + (800x100) or Stream Deck + XL (1200x100 rotated 90° CCW).
    ///
    /// Per Elgato's official Stream Deck + XL HID specification:
    /// - Full-strip (`1200x100`) uploads use Command `0x02 0x0B` (*Update Window Image*, 8-byte header).
    /// - Partial window uploads (e.g. `200x100` dial slices) use Command `0x02 0x0C`
    ///   (*Update Partial Window Image*, 16-byte header) with **logical** `(x_pos, y_pos, width, height)`
    ///   coordinates ("without accounting for image rotation"), while the JPEG payload itself is rotated 90° CCW.
    pub fn write_touchscreen_image_direct(
        dev: &dyn DeckDevice,
        kind: DeviceKind,
        x_pos: u16,
        y_pos: u16,
        width: u16,
        height: u16,
        jpeg_data: &[u8],
    ) -> Result<(), String> {
        if jpeg_data.is_empty() {
            return Ok(());
        }
        const REPORT_LEN: usize = 1024;

        let is_plus_xl_full_strip = kind == DeviceKind::StreamDeckPlusXL
            && kind
                .touchscreen_size()
                .map_or(false, |(tw, th)| x_pos == 0 && y_pos == 0 && width as u32 == tw && height as u32 == th);

        if is_plus_xl_full_strip {
            const FULL_HEADER_LEN: usize = 8;
            const FULL_PAYLOAD_LEN: usize = REPORT_LEN - FULL_HEADER_LEN; // 1016 bytes
            let mut bytes_remaining = jpeg_data.len();
            let mut page_number: u16 = 0;
            let mut packets: Vec<Vec<u8>> =
                Vec::with_capacity((jpeg_data.len() + FULL_PAYLOAD_LEN - 1) / FULL_PAYLOAD_LEN);

            while bytes_remaining > 0 {
                let this_length = std::cmp::min(bytes_remaining, FULL_PAYLOAD_LEN);
                let is_last: u8 = if this_length == bytes_remaining { 1 } else { 0 };
                let bytes_sent = page_number as usize * FULL_PAYLOAD_LEN;

                let mut packet = vec![0u8; REPORT_LEN];
                packet[0] = 0x02; // Output Report ID
                packet[1] = 0x0B; // Update Window Image (full strip)
                packet[2] = 0x00; // Reserved
                packet[3] = is_last;
                packet[4] = (this_length & 0xFF) as u8;
                packet[5] = ((this_length >> 8) & 0xFF) as u8;
                packet[6] = (page_number & 0xFF) as u8;
                packet[7] = ((page_number >> 8) & 0xFF) as u8;

                packet[FULL_HEADER_LEN..FULL_HEADER_LEN + this_length]
                    .copy_from_slice(&jpeg_data[bytes_sent..bytes_sent + this_length]);
                packets.push(packet);

                page_number += 1;
                bytes_remaining -= this_length;
            }

            return dev
                .write_packets(&packets)
                .map_err(|e| format!("write_touchscreen_image failed: {e}"));
        }

        const HEADER_LEN: usize = 16;
        const PAYLOAD_LEN: usize = REPORT_LEN - HEADER_LEN; // 1008 bytes

        let mut bytes_remaining = jpeg_data.len();
        let mut page_number: u16 = 0;
        let mut packets: Vec<Vec<u8>> =
            Vec::with_capacity((jpeg_data.len() + PAYLOAD_LEN - 1) / PAYLOAD_LEN);

        while bytes_remaining > 0 {
            let this_length = std::cmp::min(bytes_remaining, PAYLOAD_LEN);
            let is_last: u8 = if this_length == bytes_remaining { 1 } else { 0 };
            let bytes_sent = page_number as usize * PAYLOAD_LEN;

            let mut packet = vec![0u8; REPORT_LEN];
            packet[0] = 0x02; // Output Report ID
            packet[1] = 0x0C; // Update Partial Window Image (logical coordinates)
            packet[2] = (x_pos & 0xFF) as u8;
            packet[3] = ((x_pos >> 8) & 0xFF) as u8;
            packet[4] = (y_pos & 0xFF) as u8;
            packet[5] = ((y_pos >> 8) & 0xFF) as u8;
            packet[6] = (width & 0xFF) as u8;
            packet[7] = ((width >> 8) & 0xFF) as u8;
            packet[8] = (height & 0xFF) as u8;
            packet[9] = ((height >> 8) & 0xFF) as u8;
            packet[10] = is_last;
            packet[11] = (page_number & 0xFF) as u8;
            packet[12] = ((page_number >> 8) & 0xFF) as u8;
            packet[13] = (this_length & 0xFF) as u8;
            packet[14] = ((this_length >> 8) & 0xFF) as u8;
            packet[15] = 0x00;

            packet[HEADER_LEN..HEADER_LEN + this_length]
                .copy_from_slice(&jpeg_data[bytes_sent..bytes_sent + this_length]);
            packets.push(packet);

            page_number += 1;
            bytes_remaining -= this_length;
        }

        dev.write_packets(&packets)
            .map_err(|e| format!("write_touchscreen_image failed: {e}"))
    }

    /// Write the 248x58 JPEG Info Bar image to Stream Deck Neo (command 0x02 0x0B)
    pub fn write_neo_screen_image_direct(dev: &dyn DeckDevice, jpeg_data: &[u8]) -> Result<(), String> {
        if jpeg_data.is_empty() {
            return Ok(());
        }
        const REPORT_LEN: usize = 1024;
        const HEADER_LEN: usize = 8;
        const PAYLOAD_LEN: usize = REPORT_LEN - HEADER_LEN;

        let mut bytes_remaining = jpeg_data.len();
        let mut page_number: u16 = 0;
        let mut packets: Vec<Vec<u8>> =
            Vec::with_capacity((jpeg_data.len() + PAYLOAD_LEN - 1) / PAYLOAD_LEN);

        while bytes_remaining > 0 {
            let this_length = std::cmp::min(bytes_remaining, PAYLOAD_LEN);
            let is_last: u8 = if this_length == bytes_remaining { 1 } else { 0 };
            let bytes_sent = page_number as usize * PAYLOAD_LEN;

            let mut packet = vec![0u8; REPORT_LEN];
            packet[0] = 0x02;
            packet[1] = 0x0B; // Neo Info Bar screen image command
            packet[2] = 0x00;
            packet[3] = is_last;
            packet[4] = (this_length & 0xFF) as u8;
            packet[5] = ((this_length >> 8) & 0xFF) as u8;
            packet[6] = (page_number & 0xFF) as u8;
            packet[7] = ((page_number >> 8) & 0xFF) as u8;

            packet[HEADER_LEN..HEADER_LEN + this_length]
                .copy_from_slice(&jpeg_data[bytes_sent..bytes_sent + this_length]);
            packets.push(packet);

            page_number += 1;
            bytes_remaining -= this_length;
        }
        dev.write_packets(&packets)
            .map_err(|e| format!("write_neo_screen_image failed: {e}"))
    }

    /// Paints an `RgbImage` directly onto a Cairo context at `(0, 0)`.
    fn paint_rgb_image_to_cairo(cr: &Context, img: &ImageBuffer<Rgb<u8>, Vec<u8>>) {
        let (w, h) = img.dimensions();
        if w == 0 || h == 0 {
            return;
        }
        let mut bgrx = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for px in img.as_raw().chunks_exact(3) {
            bgrx.push(px[2]);
            bgrx.push(px[1]);
            bgrx.push(px[0]);
            bgrx.push(255);
        }
        if let Ok(surf) =
            ImageSurface::create_for_data(bgrx, Format::Rgb24, w as i32, h as i32, (w * 4) as i32)
        {
            let _ = cr.set_source_surface(&surf, 0.0, 0.0);
            let _ = cr.paint();
        }
    }

    fn page_wallpaper_cache_key(
        path: &str,
        kind: DeviceKind,
        mode: PageWallpaperMode,
        dim: u8,
    ) -> Option<String> {
        let meta = std::fs::metadata(path).ok()?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Some(format!(
            "{path}:{mtime}:{}:{kind:?}:{mode:?}:dim={dim}",
            meta.len()
        ))
    }

    fn load_static_page_wallpaper_cached(
        path: &str,
        kind: DeviceKind,
        mode: PageWallpaperMode,
        dim: u8,
    ) -> Option<Arc<SlicedDeckWallpaperFrame>> {
        static CACHE: std::sync::OnceLock<
            Mutex<HashMap<String, Arc<SlicedDeckWallpaperFrame>>>,
        > = std::sync::OnceLock::new();
        let key = Self::page_wallpaper_cache_key(path, kind, mode, dim)?;
        let cell = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(hit) = cell.lock().unwrap().get(&key).cloned() {
            return Some(hit);
        }
        let sliced = Arc::new(load_static_page_wallpaper(path, kind, mode, dim)?);
        let mut map = cell.lock().unwrap();
        if map.len() >= 8 {
            map.clear();
        }
        map.insert(key, sliced.clone());
        Some(sliced)
    }

    fn compute_page_wallpaper_sig(kind: DeviceKind, page: &crate::models::Page) -> String {
        let Some(path) = page.effective_wallpaper_path() else {
            return String::new();
        };
        let mode = page.effective_wallpaper_mode(kind);
        let dim = page.effective_wallpaper_dim();
        Self::page_wallpaper_cache_key(path, kind, mode, dim).unwrap_or_default()
    }

    /// Pre-renders the static key background + icon (or native Cairo vector visual) layer
    /// so marquee frames never reload icon assets from disk on each scroll tick.
    #[allow(clippy::too_many_arguments)]
    fn render_key_base_layer(
        device_key: &str,
        kind: DeviceKind,
        key_idx: usize,
        appearance: Option<&KeyAppearance>,
        icon_name: Option<&str>,
        is_active: bool,
        native_host: Option<&crate::native_sdk::NativePluginHost>,
        page_wallpaper_tile: Option<&ImageBuffer<Rgb<u8>, Vec<u8>>>,
    ) -> Option<(u32, u32, i32, Vec<u8>)> {
        let (w, h) = kind.key_image_size()?;
        let min_dim = w.min(h);

        let surface = ImageSurface::create(Format::Rgb24, w as i32, h as i32)
            .expect("Failed to create Cairo image surface");
        let cr = Context::new(&surface).expect("Failed to create Cairo context");

        // Empty / unassigned keys show the page wallpaper slice when configured, or pure black otherwise.
        if !is_active {
            if let Some(tile) = page_wallpaper_tile {
                Self::paint_rgb_image_to_cairo(&cr, tile);
            } else {
                cr.set_source_rgb(0.0, 0.0, 0.0);
                let _ = cr.paint();
            }
        } else {
            let custom_bg = appearance
                .and_then(|a| a.bg_color.as_deref())
                .and_then(parse_hex_color);
            // Explicit per-key `bg_color` always overrides the page wallpaper.
            let (r, g, b) = custom_bg.unwrap_or((0.0, 0.0, 0.0));
            if custom_bg.is_some() {
                cr.set_source_rgb(r, g, b);
                let _ = cr.paint();
            } else if let Some(tile) = page_wallpaper_tile {
                Self::paint_rgb_image_to_cairo(&cr, tile);
            } else {
                cr.set_source_rgb(0.0, 0.0, 0.0);
                let _ = cr.paint();
            }

            let custom_icon_override = appearance
                .and_then(|a| a.icon_path.as_deref())
                .filter(|p| !p.is_empty() && Path::new(p).exists())
                .is_some();

            let painted_native = if !custom_icon_override {
                if let Some(host) = native_host {
                    host.render_slot_visual(device_key, &format!("key_{key_idx}"), &cr, w as f64, h as f64)
                } else {
                    false
                }
            } else {
                false
            };

            if !painted_native {
                if custom_bg.is_some() {
                    cr.set_source_rgb(
                        (r + 0.15).min(1.0),
                        (g + 0.15).min(1.0),
                        (b + 0.15).min(1.0),
                    );
                    cr.set_line_width(2.0);
                    cr.rectangle(1.0, 1.0, (w - 2) as f64, (h - 2) as f64);
                    let _ = cr.stroke();
                }

                let mut icon_path = appearance.and_then(|a| a.icon_path.as_deref());
                if let Some(p) = icon_path {
                    if (p.ends_with("action_launch.png") || p.ends_with("default_app.png"))
                        && icon_name.is_some()
                    {
                        icon_path = None;
                    }
                }
                let scale_pct =
                    appearance.map(|a| a.icon_scale).unwrap_or(100).clamp(20, 100) as f64 / 100.0;
                let icon_max = ((min_dim as f64 * scale_pct) as i32).max(12);

                if let Some(pixbuf) = load_icon(icon_path, icon_name, icon_max) {
                    let icon_w = pixbuf.width() as f64;
                    let icon_h = pixbuf.height() as f64;
                    let icon_x = ((w as f64 - icon_w) / 2.0).max(0.0);
                    let icon_y = ((h as f64 - icon_h) / 2.0).max(0.0);

                    cr.set_source_pixbuf(&pixbuf, icon_x, icon_y);
                    let _ = cr.paint();
                }
            }
        }

        drop(cr);
        let stride = surface.stride();
        let data = surface.take_data().ok()?.to_vec();
        Some((w, h, stride, data))
    }

    fn hash_base_pixels_fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let chunks = bytes.chunks_exact(8);
    let rem = chunks.remainder();
    for c in chunks {
        let word = u64::from_ne_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
        h ^= word;
        h = h.wrapping_mul(0x100000001b3);
    }
    for &b in rem {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Renders single-line (and optionally scrolling marquee) labels onto a pre-rendered base buffer
    /// and encodes the final frame for the target Stream Deck hardware.
    fn composite_key_frame(
        kind: DeviceKind,
        w: u32,
        h: u32,
        stride: i32,
        base_data: &[u8],
        appearance: Option<&KeyAppearance>,
        is_active: bool,
        elapsed_sec: f64,
        allow_custom_title: bool,
    ) -> (Vec<u8>, bool) {
        let mut overflows = false;
        let stride_u = stride as usize;

        // Avoid copying base_data twice when labels are rendered, and skip copying entirely when no labels exist
        let owned_drawn: Option<cairo::ImageSurfaceDataOwned> = if is_active {
            if let Some(app) = appearance {
                if let Ok(surface) = ImageSurface::create_for_data(
                    base_data.to_vec(),
                    Format::Rgb24,
                    w as i32,
                    h as i32,
                    stride,
                ) {
                    if let Ok(cr) = Context::new(&surface) {
                        overflows = draw_key_appearance_labels_filtered(
                            &cr,
                            w as f64,
                            h as f64,
                            app,
                            elapsed_sec,
                            allow_custom_title,
                        );
                    }
                    surface.take_data().ok()
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let src_bytes: &[u8] = match owned_drawn {
            Some(ref d) => d.as_ref(),
            None => base_data,
        };

        let mut img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::new(w, h);
        for y in 0..h {
            let row_off = y as usize * stride_u;
            for x in 0..w {
                let offset = row_off + x as usize * 4;
                img.put_pixel(
                    x,
                    y,
                    Rgb([src_bytes[offset + 2], src_bytes[offset + 1], src_bytes[offset]]),
                );
            }
        }

        let (rot_ccw, flip_x, flip_y) = kind.key_image_transform();
        let transformed = apply_hardware_transform(img, rot_ccw, flip_x, flip_y);
        (
            encode_hardware_image(&transformed, kind.key_image_format(), 95),
            overflows,
        )
    }

    fn wallpaper_cache_key(path: &str, width: u32, height: u32) -> Option<String> {
        let meta = std::fs::metadata(path).ok()?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Some(format!("{path}:{mtime}:{}:{width}x{height}", meta.len()))
    }

    fn load_touch_wallpaper_bgrx(path: &str, width: u32, height: u32) -> Option<Arc<Vec<u8>>> {
        static CACHE: std::sync::OnceLock<Mutex<HashMap<String, Arc<Vec<u8>>>>> =
            std::sync::OnceLock::new();
        let key = Self::wallpaper_cache_key(path, width, height)?;
        let cell = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(bytes) = cell.lock().unwrap().get(&key).cloned() {
            return Some(bytes);
        }
        let pixbuf = gdk_pixbuf::Pixbuf::from_file_at_scale(
            path,
            width as i32,
            height as i32,
            false,
        )
        .ok()?;
        let surf = ImageSurface::create(Format::ARgb32, width as i32, height as i32).ok()?;
        {
            let cr = Context::new(&surf).ok()?;
            cr.set_source_pixbuf(&pixbuf, 0.0, 0.0);
            let _ = cr.paint();
        }
        let stride = surf.stride() as usize;
        let data = surf.take_data().ok()?;
        let row_bytes = (width as usize) * 4;
        let mut tight = Vec::with_capacity(row_bytes * (height as usize));
        for y in 0..(height as usize) {
            let start = y * stride;
            tight.extend_from_slice(&data[start..start + row_bytes]);
        }
        let arc = Arc::new(tight);
        let mut map = cell.lock().unwrap();
        if map.len() >= 8 {
            map.clear();
        }
        map.insert(key, arc.clone());
        Some(arc)
    }

    /// Paints the Touch Strip base backdrop (solid pure black -> page wallpaper strip slice on
    /// SD+/SD+ XL when in `GridAndTouchStrip` mode -> optional explicit strip `bg_color` and
    /// explicit Touch Strip wallpaper image). Always painted underneath all dial action slots.
    fn paint_touchscreen_strip_background(
        cr: &Context,
        kind: DeviceKind,
        page: &crate::models::Page,
        width: u32,
        height: u32,
    ) {
        cr.set_source_rgb(0.0, 0.0, 0.0);
        cr.rectangle(0.0, 0.0, width as f64, height as f64);
        let _ = cr.fill();

        if page.uses_page_wallpaper_on_touch_strip(kind) {
            if let Some(wp_path) = page.effective_wallpaper_path() {
                if let Some(sliced) = Self::load_static_page_wallpaper_cached(
                    wp_path,
                    kind,
                    page.effective_wallpaper_mode(kind),
                    page.effective_wallpaper_dim(),
                ) {
                    if let Some(ref strip_img) = sliced.touch_strip {
                        Self::paint_rgb_image_to_cairo(cr, strip_img);
                    }
                }
            }
            return;
        }

        if let Some(ref action) = page.touchscreen_action {
            let app = action.active_appearance();
            if let Some(ref bg_hex) = app.bg_color {
                if let Some((bg_r, bg_g, bg_b)) = parse_hex_color(bg_hex) {
                    cr.set_source_rgb(bg_r, bg_g, bg_b);
                    cr.rectangle(0.0, 0.0, width as f64, height as f64);
                    let _ = cr.fill();
                }
            }

            if let Some(ref icon_path) = app.icon_path {
                if Path::new(icon_path).exists() {
                    if let Some(bgrx) = Self::load_touch_wallpaper_bgrx(icon_path, width, height) {
                        if let Ok(wp_surf) = ImageSurface::create_for_data(
                            (*bgrx).clone(),
                            Format::ARgb32,
                            width as i32,
                            height as i32,
                            (width * 4) as i32,
                        ) {
                            let _ = cr.set_source_surface(&wp_surf, 0.0, 0.0);
                            let _ = cr.paint();
                        }
                    }
                }
            }
        }
    }

    fn compute_touch_backdrop_sig(kind: DeviceKind, page: &crate::models::Page) -> String {
        let Some((tw, th)) = kind.touchscreen_size() else {
            return String::new();
        };
        let is_strip = page.has_touch_strip_action();
        let mut sig = format!("{tw}x{th}|strip={is_strip}|");
        if page.uses_page_wallpaper_on_touch_strip(kind) {
            sig.push_str("page_wp=");
            sig.push_str(&Self::compute_page_wallpaper_sig(kind, page));
            sig.push('|');
        }
        if let Some(ref act) = page.touchscreen_action {
            let app = act.active_appearance();
            if let Some(ref bg) = app.bg_color {
                sig.push_str(bg);
            }
            sig.push('|');
            if let Some(ref p) = app.icon_path {
                if let Some(k) = Self::wallpaper_cache_key(p, tw, th) {
                    sig.push_str(&k);
                }
            }
        }
        if !is_strip {
            let dial_count = kind.dial_count();
            for i in 0..dial_count {
                sig.push('|');
                if let Some(act) = page.dial_actions.get(&i) {
                    if let Some(ref bg) = act.active_appearance().bg_color {
                        sig.push_str(bg);
                    }
                }
            }
        }
        sig
    }

    fn build_touch_strip_rgb(
        kind: DeviceKind,
        page: &crate::models::Page,
    ) -> Option<Arc<ImageBuffer<Rgb<u8>, Vec<u8>>>> {
        let (tw, th) = kind.touchscreen_size()?;
        let is_strip = page.has_touch_strip_action();
        let has_page_wp = page.uses_page_wallpaper_on_touch_strip(kind);
        let has_strip_bg = has_page_wp
            || page.touchscreen_action.as_ref().map_or(false, |act| {
                let app = act.active_appearance();
                app.bg_color.as_deref().and_then(parse_hex_rgb_u8).is_some()
                    || app
                        .icon_path
                        .as_deref()
                        .map_or(false, |p| !p.is_empty() && Path::new(p).exists())
            });
        let has_dial_bg = !is_strip
            && page.dial_actions.values().any(|act| {
                act.active_appearance()
                    .bg_color
                    .as_deref()
                    .and_then(parse_hex_rgb_u8)
                    .is_some()
            });
        if !has_strip_bg && !has_dial_bg {
            return None;
        }
        let surface = ImageSurface::create(Format::Rgb24, tw as i32, th as i32).ok()?;
        {
            let cr = Context::new(&surface).ok()?;
            Self::paint_touchscreen_strip_background(&cr, kind, page, tw, th);
            if !is_strip {
                let dial_count = kind.dial_count().max(1);
                let slot_w = (tw as f64) / (dial_count as f64);
                for i in 0..dial_count {
                    if let Some(act) = page.dial_actions.get(&i) {
                        if let Some(ref bg_hex) = act.active_appearance().bg_color {
                            if let Some((r, g, b)) = parse_hex_color(bg_hex) {
                                cr.set_source_rgb(r, g, b);
                                cr.rectangle((i as f64) * slot_w, 0.0, slot_w, th as f64);
                                let _ = cr.fill();
                            }
                        }
                    }
                }
            }
        }
        let stride = surface.stride() as usize;
        let data = surface.take_data().ok()?;
        let mut img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::new(tw, th);
        for y in 0..th {
            let row_off = y as usize * stride;
            for x in 0..tw {
                let offset = row_off + x as usize * 4;
                img.put_pixel(x, y, Rgb([data[offset + 2], data[offset + 1], data[offset]]));
            }
        }
        Some(Arc::new(img))
    }

    /// Updates `LiveBackdropCache` in-place under a single lock with zero double-cloning of
    /// `key_label_overlays`, `dial_label_overlays`, or `encoded_key_frames`.
    fn refresh_live_backdrops(&self, dev_path: &Path, kind: DeviceKind, profile: &Profile) {
        let Some(page) = profile.current_page() else {
            return;
        };
        let mut key_bgs = HashMap::new();
        for (&k, act) in &page.keys {
            if let Some(rgb) = act
                .active_appearance()
                .bg_color
                .as_deref()
                .and_then(parse_hex_rgb_u8)
            {
                key_bgs.insert(k, rgb);
            }
        }
        let page_wp_sig = Self::compute_page_wallpaper_sig(kind, page);
        let touch_sig = Self::compute_touch_backdrop_sig(kind, page);
        let (need_rebuild_page_wp, need_rebuild_touch) = {
            let mut map = self.live_backdrops.lock().unwrap();
            let entry = map.entry(dev_path.to_path_buf()).or_default();
            entry.key_bgs = key_bgs;
            (entry.page_wp_sig != page_wp_sig, entry.touch_sig != touch_sig)
        };
        if need_rebuild_page_wp {
            let rebuilt_wp = page.effective_wallpaper_path().and_then(|wp_path| {
                Self::load_static_page_wallpaper_cached(
                    wp_path,
                    kind,
                    page.effective_wallpaper_mode(kind),
                    page.effective_wallpaper_dim(),
                )
            });
            let mut map = self.live_backdrops.lock().unwrap();
            let entry = map.entry(dev_path.to_path_buf()).or_default();
            entry.page_wp_sig = page_wp_sig;
            entry.page_wp_static = rebuilt_wp;
            entry.encoded_key_frames.clear();
        }
        if need_rebuild_touch {
            let rebuilt = Self::build_touch_strip_rgb(kind, page);
            let mut map = self.live_backdrops.lock().unwrap();
            let entry = map.entry(dev_path.to_path_buf()).or_default();
            entry.touch_sig = touch_sig;
            entry.touch_strip_rgb = rebuilt;
            entry.encoded_dial_frames.clear();
            entry.encoded_touch_strip_frames.clear();
        }
    }

    fn paint_touchscreen_dial_slot(
        cr: &Context,
        device_key: &str,
        page: &crate::models::Page,
        i: usize,
        slot_x: f64,
        slot_w: f64,
        height: f64,
        native_host: Option<&crate::native_sdk::NativePluginHost>,
    ) {
        if let Some(action) = page.dial_actions.get(&i) {
            let app = action.active_appearance();
            let allow_custom_title = native_host
                .map(|h| {
                    h.is_title_editable(
                        &action.plugin_id,
                        &action.action_id,
                        crate::native_sdk::SlotSurface::Dial,
                    )
                })
                .unwrap_or(true);
            let allow_any_labels = allow_custom_title || app.has_plugin_labels();
            let summary_title = if allow_any_labels {
                app.combined_display_summary()
            } else {
                String::new()
            };
            let title = summary_title.as_str();

            let has_custom_path = app
                .icon_path
                .as_deref()
                .filter(|p| !p.is_empty() && Path::new(p).exists())
                .is_some();

            if let Some(ref bg_hex) = app.bg_color {
                if let Some((bg_r, bg_g, bg_b)) = parse_hex_color(bg_hex) {
                    cr.set_source_rgb(bg_r, bg_g, bg_b);
                    cr.rectangle(slot_x, 0.0, slot_w, height);
                    let _ = cr.fill();
                }
            }

            if !has_custom_path {
                if let Some(host) = native_host {
                    let _ = cr.save();
                    cr.rectangle(slot_x, 0.0, slot_w, height);
                    cr.clip();
                    cr.translate(slot_x, 0.0);
                    let painted = host.render_slot_visual(
                        device_key,
                        &format!("dial_{i}"),
                        cr,
                        slot_w,
                        height,
                    );
                    let _ = cr.restore();
                    if painted {
                        if allow_custom_title {
                            draw_dial_appearance_labels(cr, slot_x, slot_w, app, true);
                        }
                        return;
                    }
                }
            }

            let mut has_card_icon = false;
            if let Some(ref path) = app.icon_path {
                if Path::new(path).exists() {
                    let scale_pct = (app.icon_scale.clamp(20, 100) as f64) / 100.0;
                    let is_svg = path.to_lowercase().ends_with(".svg");

                    let loaded_pb: Option<(gdk_pixbuf::Pixbuf, bool)> = if is_svg {
                        // Read SVG dimensions via Pixbuf::file_info without rasterizing twice!
                        let aspect = gdk_pixbuf::Pixbuf::file_info(path)
                            .map(|(_, w, h)| w.max(1) as f64 / h.max(1) as f64)
                            .unwrap_or(1.0);
                        let is_wide = aspect > 1.35;
                        let (tw, th) = if is_wide {
                            (
                                (slot_w * scale_pct).round().max(16.0) as i32,
                                (height * scale_pct).round().max(16.0) as i32,
                            )
                        } else {
                            let base = if title.is_empty() { height - 12.0 } else { height - 36.0 };
                            let sq = (base * scale_pct).round().max(16.0) as i32;
                            (sq, sq)
                        };
                        gdk_pixbuf::Pixbuf::from_file_at_scale(path, tw, th, true)
                            .ok()
                            .map(|pb| (pb, is_wide))
                    } else if let Ok(raw_pb) = gdk_pixbuf::Pixbuf::from_file(path) {
                        let src_w = raw_pb.width().max(1) as f64;
                        let src_h = raw_pb.height().max(1) as f64;
                        let aspect = src_w / src_h;
                        let is_wide = aspect > 1.35;

                        let (max_w, max_h) = if is_wide {
                            (
                                (slot_w * scale_pct).max(16.0),
                                (height * scale_pct).max(16.0),
                            )
                        } else {
                            let base = if title.is_empty() { height - 12.0 } else { height - 36.0 };
                            let sq = (base * scale_pct).max(16.0);
                            (sq, sq)
                        };

                        let fit_scale = (max_w / src_w).min(max_h / src_h);
                        let dst_w = (src_w * fit_scale).round().max(1.0) as i32;
                        let dst_h = (src_h * fit_scale).round().max(1.0) as i32;

                        let scaled = if dst_w == raw_pb.width() && dst_h == raw_pb.height() {
                            Some(raw_pb)
                        } else {
                            raw_pb.scale_simple(dst_w, dst_h, gdk_pixbuf::InterpType::Hyper)
                        };
                        scaled.map(|pb| (pb, is_wide))
                    } else {
                        None
                    };

                    if let Some((pixbuf, is_wide_card)) = loaded_pb {
                        has_card_icon = true;
                        let pw = pixbuf.width() as f64;
                        let ph = pixbuf.height() as f64;
                        let px = slot_x + (slot_w - pw) / 2.0;
                        let py = if is_wide_card || title.is_empty() {
                            (height - ph) / 2.0
                        } else {
                            8.0
                        };
                        cr.set_source_pixbuf(&pixbuf, px, py);
                        let _ = cr.paint();
                    }
                }
            }

            if allow_any_labels {
                draw_dial_appearance_labels(cr, slot_x, slot_w, app, has_card_icon);
            }
        }
    }

    /// Renders a single dial segment (e.g. 200x100) for partial USB touchscreen updates
    /// (4x faster on Stream Deck +, 6x faster on Stream Deck + XL), preserving that dial's
    /// pixel-aligned slice of any Touch Strip wallpaper or background color underneath.
    pub fn render_touchscreen_segment_jpeg(
        &self,
        device_key: &str,
        kind: DeviceKind,
        profile: &Profile,
        dial_idx: usize,
    ) -> Option<(u16, u16, u16, u16, Vec<u8>)> {
        let (tw, th) = kind.touchscreen_size()?;
        let dial_count = kind.dial_count();
        if dial_count == 0 || dial_idx >= dial_count {
            return None;
        }
        let page = profile.current_page()?;

        let slot_w = tw / (dial_count as u32);
        let x_pos = (dial_idx as u32) * slot_w;

        let surface = ImageSurface::create(Format::Rgb24, slot_w as i32, th as i32).ok()?;
        let cr = Context::new(&surface).ok()?;

        // Layer 1 (Bottom): Pixel-aligned slice of the full Touch Strip backdrop (bg_color + wallpaper)
        let _ = cr.save();
        cr.translate(-(x_pos as f64), 0.0);
        Self::paint_touchscreen_strip_background(&cr, kind, page, tw, th);
        let _ = cr.restore();

        // Layer 2 (Top): Dial action content on top of the Touch Strip backdrop
        let native_host = self.get_native_host();
        Self::paint_touchscreen_dial_slot(
            &cr,
            device_key,
            page,
            dial_idx,
            0.0,
            slot_w as f64,
            th as f64,
            native_host.as_ref(),
        );
        drop(cr);

        let stride = surface.stride() as usize;
        let surface_data = surface.take_data().ok()?;
        let mut img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::new(slot_w, th);
        for y in 0..th {
            for x in 0..slot_w {
                let offset = y as usize * stride + x as usize * 4;
                img.put_pixel(
                    x,
                    y,
                    Rgb([
                        surface_data[offset + 2],
                        surface_data[offset + 1],
                        surface_data[offset],
                    ]),
                );
            }
        }
        let transformed =
            apply_hardware_transform(img, kind.touchscreen_rotation_ccw(), false, false);
        let jpeg = encode_hardware_image(&transformed, KeyImageFormat::Jpeg, 92);
        Some((x_pos as u16, 0, slot_w as u16, th as u16, jpeg))
    }

    /// Renders the touchscreen strip JPEG for Stream Deck + (800x100) or Stream Deck + XL (1200x100 -> rotated 90° CCW).
    /// Always paints the Touch Strip wallpaper / background first, then composites either:
    /// - The active panoramic Touch Strip plugin action (exclusive strip mode — masks per-dial cards), OR
    /// - Individual dial actions on top of the wallpaper.
    #[cfg(test)]
    pub fn render_touchscreen_jpeg(&self, device_key: &str, kind: DeviceKind, profile: &Profile) -> Vec<u8> {
        self.render_touchscreen_jpeg_for_dev(None, device_key, kind, profile)
    }

    fn render_touchscreen_jpeg_for_dev(
        &self,
        dev_path: Option<&Path>,
        device_key: &str,
        kind: DeviceKind,
        profile: &Profile,
    ) -> Vec<u8> {
        let (width, height) = kind.touchscreen_size().unwrap_or((800, 100));
        let dial_count = kind.dial_count().max(1);
        let slot_w = (width as f64) / (dial_count as f64);

        let surface = ImageSurface::create(Format::Rgb24, width as i32, height as i32)
            .expect("Failed to create Touchscreen Cairo surface");
        let cr = Context::new(&surface).expect("Failed to create Touchscreen Cairo context");

        cr.set_source_rgb(0.0, 0.0, 0.0);
        let _ = cr.paint();

        if let Some(page) = profile.current_page() {
            // Layer 1 (Bottom): Touch Strip background color & wallpaper image
            Self::paint_touchscreen_strip_background(&cr, kind, page, width, height);

            if page.has_touch_strip_action() {
                // Layer 2 (Exclusive Panoramic Touch Strip Action):
                // Built-in native Cairo renderer takes priority; otherwise composite latest cached SetFrame.
                let native_host = self.get_native_host();
                let rendered_native = native_host.as_ref().is_some_and(|nh| {
                    nh.render_slot_visual(device_key, "touchscreen", &cr, width as f64, height as f64)
                });
                if !rendered_native {
                    if let (Some(dp), Some(act)) = (dev_path, page.touchscreen_action.as_ref()) {
                        let cached = self
                            .live_backdrops
                            .lock()
                            .unwrap()
                            .get(dp)
                            .and_then(|c| c.last_touch_strip_frame.clone())
                            .filter(|(uuid, _, _, _)| uuid.is_empty() || uuid == &act.uuid);
                        if let Some((_, fw, fh, rgba)) = cached {
                            if let Some(pixels) =
                                Self::resize_rgba_if_needed(&rgba, fw, fh, width, height)
                            {
                                let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
                                for (src, dst) in pixels.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
                                    let a = src[3] as u32;
                                    dst[0] = ((src[2] as u32 * a + 127) / 255) as u8;
                                    dst[1] = ((src[1] as u32 * a + 127) / 255) as u8;
                                    dst[2] = ((src[0] as u32 * a + 127) / 255) as u8;
                                    dst[3] = src[3];
                                }
                                if let Ok(frame_surf) = ImageSurface::create_for_data(
                                    bgra,
                                    Format::ARgb32,
                                    width as i32,
                                    height as i32,
                                    (width * 4) as i32,
                                ) {
                                    let _ = cr.set_source_surface(&frame_surf, 0.0, 0.0);
                                    let _ = cr.paint();
                                }
                            }
                        }
                    }
                }
            } else {
                // Layer 2 (Top): Dial actions ALWAYS render on top of the wallpaper
                let native_host = self.get_native_host();
                let slot_w_u = (slot_w.round() as u32).max(1);
                for i in 0..dial_count {
                    let slot_x = (i as f64) * slot_w;
                    // Preserve cached live SetFrame dial cards (e.g., Govee, Music Assistant, OBS,
                    // Ballista Core) across full-strip syncs so physical Stream Deck + hardware
                    // never gets wiped blank.
                    let cached_live_dial = dev_path.and_then(|dp| {
                        let act = page.dial_actions.get(&i)?;
                        if act.active_appearance().custom_icon_override {
                            return None;
                        }
                        self.live_backdrops
                            .lock()
                            .unwrap()
                            .get(dp)
                            .and_then(|c| c.touch_anim.dial_live_frames.get(&i).cloned())
                            .filter(|live| live.action_uuid.is_empty() || live.action_uuid == act.uuid)
                    });
                    if let (Some(live), Some(action)) = (cached_live_dial, page.dial_actions.get(&i)) {
                        let app = action.active_appearance();
                        if let Some(ref bg_hex) = app.bg_color {
                            if let Some((bg_r, bg_g, bg_b)) = parse_hex_color(bg_hex) {
                                cr.set_source_rgb(bg_r, bg_g, bg_b);
                                cr.rectangle(slot_x, 0.0, slot_w, height as f64);
                                let _ = cr.fill();
                            }
                        }
                        if live.rgba.len() == (slot_w_u as usize) * (height as usize) * 4 {
                            let mut bgra = vec![0u8; live.rgba.len()];
                            for (src, dst) in live.rgba.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
                                let a = src[3] as u32;
                                dst[0] = ((src[2] as u32 * a + 127) / 255) as u8;
                                dst[1] = ((src[1] as u32 * a + 127) / 255) as u8;
                                dst[2] = ((src[0] as u32 * a + 127) / 255) as u8;
                                dst[3] = src[3];
                            }
                            if let Ok(frame_surf) = ImageSurface::create_for_data(
                                bgra,
                                Format::ARgb32,
                                slot_w_u as i32,
                                height as i32,
                                (slot_w_u * 4) as i32,
                            ) {
                                let _ = cr.save();
                                cr.rectangle(slot_x, 0.0, slot_w, height as f64);
                                cr.clip();
                                let _ = cr.set_source_surface(&frame_surf, slot_x, 0.0);
                                let _ = cr.paint();
                                let _ = cr.restore();
                            }
                        }
                        let allow_custom_title = native_host
                            .as_ref()
                            .map(|h| {
                                h.is_title_editable(
                                    &action.plugin_id,
                                    &action.action_id,
                                    crate::native_sdk::SlotSurface::Dial,
                                )
                            })
                            .unwrap_or(true);
                        if allow_custom_title || app.has_plugin_labels() {
                            draw_dial_appearance_labels(&cr, slot_x, slot_w, app, true);
                        }
                        continue;
                    }
                    Self::paint_touchscreen_dial_slot(
                        &cr,
                        device_key,
                        page,
                        i,
                        slot_x,
                        slot_w,
                        height as f64,
                        native_host.as_ref(),
                    );
                }

                // Optional legacy strip title only when no dial actions are placed on the page
                if page.dial_actions.is_empty() {
                    if let Some(ref action) = page.touchscreen_action {
                        let app = action.active_appearance();
                        if app.show_title && !app.title.is_empty() {
                            let layout = pc::create_layout(&cr);
                            let mut font_desc = pango::FontDescription::new();
                            font_desc.set_family(&app.font_family);
                            font_desc.set_size(15 * pango::SCALE);
                            font_desc.set_weight(pango::Weight::Bold);
                            layout.set_font_description(Some(&font_desc));
                            layout.set_text(&app.title);
                            layout.set_alignment(pango::Alignment::Center);
                            layout.set_width((width as i32) * pango::SCALE);

                            let (fg_r, fg_g, fg_b) =
                                parse_hex_color(&app.text_color).unwrap_or((1.0, 1.0, 1.0));
                            cr.set_source_rgb(fg_r, fg_g, fg_b);
                            cr.move_to(0.0, 36.0);
                            pc::show_layout(&cr, &layout);
                        }
                    }
                }
            }
        }

        drop(cr);
        let stride = surface.stride() as usize;
        let surface_data = surface
            .take_data()
            .expect("Failed to read touchscreen surface");

        let mut img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::new(width, height);
        for y in 0..height {
            for x in 0..width {
                let offset = y as usize * stride + x as usize * 4;
                let b_val = surface_data[offset];
                let g_val = surface_data[offset + 1];
                let r_val = surface_data[offset + 2];
                img.put_pixel(x, y, Rgb([r_val, g_val, b_val]));
            }
        }

        let transformed =
            apply_hardware_transform(img, kind.touchscreen_rotation_ccw(), false, false);
        encode_hardware_image(&transformed, KeyImageFormat::Jpeg, 95)
    }

    /// Renders the 248x58 Info Bar LCD for Stream Deck Neo (flipped XY = 180° per StreamDeckNeo.py)
    pub fn render_neo_info_bar_jpeg(&self, profile: &Profile) -> Vec<u8> {
        let width = 248u32;
        let height = 58u32;

        let surface = ImageSurface::create(Format::Rgb24, width as i32, height as i32)
            .expect("Failed to create Neo InfoBar Cairo surface");
        let cr = Context::new(&surface).expect("Failed to create Neo InfoBar Cairo context");

        cr.set_source_rgb(0.0, 0.0, 0.0);
        let _ = cr.paint();

        let page_num = profile.current_page_idx + 1;
        let page_total = profile.pages.len().max(1);
        let label_text = format!("Page {page_num} / {page_total}");

        let layout = pc::create_layout(&cr);
        let mut font_desc = pango::FontDescription::new();
        font_desc.set_family("Cantarell");
        font_desc.set_size(14 * pango::SCALE);
        font_desc.set_weight(pango::Weight::Bold);
        layout.set_font_description(Some(&font_desc));
        layout.set_text(&label_text);
        layout.set_alignment(pango::Alignment::Center);
        layout.set_width((width as i32) * pango::SCALE);

        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.move_to(0.0, 17.0);
        pc::show_layout(&cr, &layout);

        drop(cr);
        let stride = surface.stride() as usize;
        let surface_data = surface
            .take_data()
            .expect("Failed to read Neo InfoBar surface");

        let mut img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::new(width, height);
        for y in 0..height {
            for x in 0..width {
                let offset = y as usize * stride + x as usize * 4;
                img.put_pixel(
                    x,
                    y,
                    Rgb([
                        surface_data[offset + 2],
                        surface_data[offset + 1],
                        surface_data[offset],
                    ]),
                );
            }
        }

        let transformed = apply_hardware_transform(img, 0, true, true);
        encode_hardware_image(&transformed, KeyImageFormat::Jpeg, 95)
    }

    /// Enqueues a non-blocking, latest-wins full-page hardware sync on this device's dedicated
    /// background worker thread. Returns immediately so the GTK UI renders on the very next frame!
    pub fn sync_hardware_page(&self, dev_path: &Path, device_key: &str, kind: DeviceKind, profile: &Profile) {
        if !kind.is_visual() || self.is_suspended() || self.is_branding_locked() {
            return;
        }
        let q = self.get_or_spawn_sync_worker(dev_path);
        let my_gen = q.sync_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let mut st = q.state.lock().unwrap();
        if st.stopped {
            return;
        }
        st.full_page = Some((device_key.to_string(), kind, profile.clone(), my_gen));
        st.single_slots.clear();
        st.live_frames.clear();
        q.cv.notify_one();
    }

    /// Synchronously renders and uploads an entire profile page to physical hardware LCD keys,
    /// touchscreen strip, and Neo info bar (used on background fade-in threads).
    pub fn sync_hardware_page_blocking(&self, dev_path: &Path, device_key: &str, kind: DeviceKind, profile: &Profile) {
        self.sync_hardware_page_inner(dev_path, device_key, kind, profile, None);
    }

    /// Shared marquee worker spawned for any overflowing key label. Skips redundant re-renders
    /// and USB transfers during the initial 1.0s pause window (where the label is stationary at offset 0).
    #[allow(clippy::too_many_arguments)]
    fn spawn_key_marquee_worker(
        dev_arc: Arc<dyn DeckDevice>,
        kind: DeviceKind,
        key: usize,
        kw: u32,
        kh: u32,
        kstride: i32,
        base_data: Vec<u8>,
        app_owned: KeyAppearance,
        allow_custom_title: bool,
        stop_flag: Arc<AtomicBool>,
    ) {
        thread::spawn(move || {
            let started = std::time::Instant::now();
            let mut err_count: u32 = 0;
            let mut last_was_zero = true;
            while !stop_flag.load(Ordering::SeqCst) {
                sleep_interruptible(&stop_flag, Duration::from_millis(85));
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                let elapsed = started.elapsed().as_secs_f64();
                // During the first 1.0s pause window, marquee_offset() is identically 0.0 — skip
                // re-rendering and sending ~11 duplicate JPEG frames over USB.
                if elapsed < 0.98 && last_was_zero {
                    continue;
                }
                last_was_zero = false;
                let (frame_bytes, _) = Self::composite_key_frame(
                    kind,
                    kw,
                    kh,
                    kstride,
                    &base_data,
                    Some(&app_owned),
                    true,
                    elapsed,
                    allow_custom_title,
                );
                match Self::write_key_image_direct(dev_arc.as_ref(), kind, key, &frame_bytes) {
                    Ok(()) => err_count = 0,
                    Err(e) if !stop_flag.load(Ordering::SeqCst) => {
                        err_count += 1;
                        if err_count == 1 || err_count % 25 == 0 {
                            tracing::warn!(
                                "Marquee key {} write failed (error #{}): {}",
                                key,
                                err_count,
                                e
                            );
                        }
                    }
                    Err(_) => {}
                }
            }
        });
    }

    /// Marquee worker for live `SetFrame` keys whose underlying base artwork updates dynamically
    /// (e.g. Govee bulb color, OBS state, Music Assistant art). Updates the shared BGRA base
    /// buffer in place without resetting the horizontal marquee scroll phase.
    #[allow(clippy::too_many_arguments)]
    fn spawn_live_key_marquee_worker(
        dev_arc: Arc<dyn DeckDevice>,
        kind: DeviceKind,
        key: usize,
        kw: u32,
        kh: u32,
        kstride: i32,
        shared_base: Arc<Mutex<(u64, Vec<u8>)>>,
        app_owned: KeyAppearance,
        allow_custom_title: bool,
        stop_flag: Arc<AtomicBool>,
    ) {
        thread::spawn(move || {
            let started = std::time::Instant::now();
            let mut err_count: u32 = 0;
            let mut last_was_zero = true;
            let mut last_rev: u64 = 0;
            while !stop_flag.load(Ordering::SeqCst) {
                sleep_interruptible(&stop_flag, Duration::from_millis(85));
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                let elapsed = started.elapsed().as_secs_f64();
                let (cur_rev, base_snapshot) = {
                    let guard = shared_base.lock().unwrap();
                    if elapsed < 0.98 && last_was_zero && guard.0 == last_rev {
                        continue;
                    }
                    (guard.0, guard.1.clone())
                };
                if elapsed >= 0.98 {
                    last_was_zero = false;
                }
                last_rev = cur_rev;
                let (frame_bytes, _) = Self::composite_key_frame(
                    kind,
                    kw,
                    kh,
                    kstride,
                    &base_snapshot,
                    Some(&app_owned),
                    true,
                    elapsed,
                    allow_custom_title,
                );
                match Self::write_key_image_direct(dev_arc.as_ref(), kind, key, &frame_bytes) {
                    Ok(()) => err_count = 0,
                    Err(e) if !stop_flag.load(Ordering::SeqCst) => {
                        err_count += 1;
                        if err_count == 1 || err_count % 25 == 0 {
                            tracing::warn!(
                                "Live marquee key {} write failed (error #{}): {}",
                                key,
                                err_count,
                                e
                            );
                        }
                    }
                    Err(_) => {}
                }
            }
        });
    }

    /// Converts an opaque `Rgb<u8>` buffer into tight Cairo `Format::Rgb24` (`[B, G, R, 0xFF]`).
    fn rgb_image_to_cairo_rgb24(rgb: &ImageBuffer<Rgb<u8>, Vec<u8>>) -> Vec<u8> {
        let mut out = Vec::with_capacity((rgb.width() as usize) * (rgb.height() as usize) * 4);
        for px in rgb.as_raw().chunks_exact(3) {
            out.push(px[2]);
            out.push(px[1]);
            out.push(px[0]);
            out.push(0xFF);
        }
        out
    }

    fn sync_hardware_page_inner(
        &self,
        dev_path: &Path,
        device_key: &str,
        kind: DeviceKind,
        profile: &Profile,
        cancel_gen: Option<(&AtomicU64, u64)>,
    ) {
        let is_cancelled = || -> bool {
            self.is_suspended()
                || self.is_branding_locked()
                || cancel_gen.map_or(false, |(g, exp)| g.load(Ordering::SeqCst) != exp)
        };
        if !kind.is_visual() || is_cancelled() {
            return;
        }
        self.branding_painted
            .lock()
            .unwrap()
            .insert(dev_path.to_path_buf(), false);
        self.refresh_live_backdrops(dev_path, kind, profile);

        let dev_arc = match self.get_or_open_device(dev_path) {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!("Cannot open {} to sync hardware page: {e}", dev_path.display());
                return;
            }
        };

        let total_keys = kind.total_keys();
        let page_wp_anim_id = format!("page_wp_{}", dev_path.display());
        let mut animated_page_wp_active = false;
        let mut animated_page_wp_covers_touch = false;

        if let Some(page) = profile.current_page() {
            let native_host = self.get_native_host();
            let wp_path_opt = page
                .effective_wallpaper_path()
                .filter(|p| Path::new(p).exists());
            let is_page_wp_animated = wp_path_opt
                .filter(|p| GifAnimation::may_be_animated(p))
                .is_some_and(GifAnimation::is_animated_media);

            if !is_page_wp_animated {
                let mut anim_lock = self.active_animations.lock().unwrap();
                if let Some((_, stop_flag)) = anim_lock.remove(&page_wp_anim_id) {
                    stop_flag.store(true, Ordering::SeqCst);
                }
                drop(anim_lock);
                let mut lb = self.live_backdrops.lock().unwrap();
                if let Some(cache) = lb.get_mut(dev_path) {
                    cache.page_wp_anim.covers_touch = false;
                    cache.page_wp_anim.key_overlays_bgra.clear();
                    cache.page_wp_anim.key_live_frames.clear();
                    cache.page_wp_anim.occluded_keys.clear();
                }
            }

            let static_page_wp = if !is_page_wp_animated {
                self.live_backdrops
                    .lock()
                    .unwrap()
                    .get(dev_path)
                    .and_then(|c| c.page_wp_static.clone())
            } else {
                None
            };

            let mut occluded_for_anim: HashSet<usize> = HashSet::new();
            let mut key_overlays_for_anim: HashMap<usize, Arc<Vec<u8>>> = HashMap::new();
            let mut cached_black_key: Option<Arc<crate::core::branding::BrandingFrames>> = None;

            for key in 0..total_keys {
                if is_cancelled() {
                    return;
                }
                let action = page.keys.get(&key);
                let appearance = action.map(|a| a.active_appearance());
                let icon_name = action
                    .and_then(|a| a.parameters.get("icon_name"))
                    .map(|s| s.as_str());
                let is_active = action.is_some();

                let key_anim_id = format!("key_{}_{}", dev_path.display(), key);
                let page_tile = static_page_wp.as_ref().and_then(|wp| wp.keys.get(key));

                let has_explicit_key_bg = appearance
                    .and_then(|a| a.bg_color.as_deref())
                    .and_then(parse_hex_rgb_u8)
                    .is_some();

                let gif_path_opt = appearance
                    .and_then(|a| a.icon_path.as_deref())
                    .filter(|p| GifAnimation::may_be_animated(p) && Path::new(p).exists());

                // When an animated Page Wallpaper is active, keys without an explicit solid `bg_color`
                // and without their own animated key GIF are driven in lockstep by `page_wp_<dev>`.
                if is_page_wp_animated {
                    let key_has_own_gif = gif_path_opt.is_some_and(GifAnimation::is_animated_media);
                    if !has_explicit_key_bg && !key_has_own_gif {
                        {
                            let mut anim_lock = self.active_animations.lock().unwrap();
                            if let Some((_, stop_flag)) = anim_lock.remove(&key_anim_id) {
                                stop_flag.store(true, Ordering::SeqCst);
                            }
                        }
                        if is_active {
                            if let Some(overlay) = Self::render_key_transparent_overlay_bgra(
                                device_key,
                                kind,
                                key,
                                action,
                                appearance,
                                icon_name,
                                native_host.as_ref(),
                            ) {
                                key_overlays_for_anim.insert(key, Arc::new(overlay));
                            }
                        }
                        continue;
                    }
                    occluded_for_anim.insert(key);
                }

                // Fast-path empty/unassigned keys: pure black when no static page wallpaper is active,
                // or directly encode the sliced wallpaper tile when a static page wallpaper is set.
                if !is_active {
                    {
                        let mut anim_lock = self.active_animations.lock().unwrap();
                        if let Some((_, stop_flag)) = anim_lock.remove(&key_anim_id) {
                            stop_flag.store(true, Ordering::SeqCst);
                        }
                    }
                    if let Some(tile) = page_tile {
                        let (rot_ccw, flip_x, flip_y) = kind.key_image_transform();
                        let transformed =
                            apply_hardware_transform(tile.clone(), rot_ccw, flip_x, flip_y);
                        let encoded =
                            encode_hardware_image(&transformed, kind.key_image_format(), 88);
                        if let Err(e) =
                            Self::write_key_image_direct(dev_arc.as_ref(), kind, key, &encoded)
                        {
                            tracing::error!(
                                "Failed to write wallpaper key {} image to {}: {}",
                                key,
                                dev_path.display(),
                                e
                            );
                        }
                    } else {
                        let brand = cached_black_key
                            .get_or_insert_with(|| branding_frames_for(kind));
                        if !brand.black_key.is_empty() {
                            if let Err(e) = Self::write_key_image_direct(
                                dev_arc.as_ref(),
                                kind,
                                key,
                                &brand.black_key,
                            ) {
                                tracing::error!(
                                    "Failed to write black key {} image to {}: {}",
                                    key,
                                    dev_path.display(),
                                    e
                                );
                            }
                        }
                    }
                    continue;
                }

                if let Some(path) = gif_path_opt {
                    // Check if already running under brief lock first (zero disk read if unchanged)
                    let already_running = {
                        let anim_lock = self.active_animations.lock().unwrap();
                        anim_lock
                            .get(&key_anim_id)
                            .map(|(p, _)| p == path)
                            .unwrap_or(false)
                    };
                    if already_running {
                        continue;
                    }
                    // Verify multi-frame GIF/WebP/APNG BEFORE registering animation so static images render statically
                    if GifAnimation::is_animated_media(path) {
                        let stop_flag = Arc::new(AtomicBool::new(false));
                        {
                            let mut anim_lock = self.active_animations.lock().unwrap();
                            if let Some((_, old_stop)) = anim_lock.remove(&key_anim_id) {
                                old_stop.store(true, Ordering::SeqCst);
                            }
                            anim_lock
                                .insert(key_anim_id.clone(), (path.to_string(), stop_flag.clone()));
                        }

                        let dev_arc_anim = dev_arc.clone();
                        let path_str = path.to_string();

                        thread::spawn(move || {
                            if let Some(anim) = GifAnimation::load_key_gif(&path_str, kind) {
                                let mut frame_idx = 0;
                                let mut err_count: u32 = 0;
                                while !stop_flag.load(Ordering::SeqCst) {
                                    let (ref frame_bytes, delay_ms) = anim.frames[frame_idx];
                                    match Self::write_key_image_direct(
                                        dev_arc_anim.as_ref(),
                                        kind,
                                        key,
                                        frame_bytes,
                                    ) {
                                        Ok(()) => err_count = 0,
                                        Err(e) if !stop_flag.load(Ordering::SeqCst) => {
                                            err_count += 1;
                                            if err_count == 1 || err_count % 25 == 0 {
                                                tracing::warn!(
                                                    "GIF key {} write failed (error #{}): {}",
                                                    key,
                                                    err_count,
                                                    e
                                                );
                                            }
                                        }
                                        Err(_) => {}
                                    }
                                    frame_idx = (frame_idx + 1) % anim.frames.len();
                                    sleep_interruptible(&stop_flag, Duration::from_millis(delay_ms as u64));
                                }
                            }
                        });
                        continue;
                    }
                }

                // Render Cairo base + Pango text + JPEG WITHOUT holding active_animations lock.
                // Preserve cached live SetFrame artwork when matching the current action UUID.
                let cached_live_base = action.and_then(|act| {
                    if act.active_appearance().custom_icon_override {
                        return None;
                    }
                    let (kw, kh) = kind.key_image_size()?;
                    let (luuid, lw, lh, lrgba) = self
                        .live_backdrops
                        .lock()
                        .unwrap()
                        .get(dev_path)
                        .and_then(|c| c.last_key_frames.get(&key).cloned())?;
                    if !luuid.is_empty() && luuid != act.uuid {
                        return None;
                    }
                    let custom_bg = appearance
                        .and_then(|a| a.bg_color.as_deref())
                        .and_then(parse_hex_rgb_u8);
                    let tile = if custom_bg.is_none() { page_tile } else { None };
                    let rgb = Self::composite_rgba_over_key_backdrop(
                        &lrgba, lw, lh, kw, kh, custom_bg, tile,
                    )?;
                    Some((kw, kh, (kw * 4) as i32, Self::rgb_image_to_cairo_rgb24(&rgb)))
                });
                let Some((kw, kh, kstride, base_data)) = cached_live_base.or_else(|| {
                    Self::render_key_base_layer(
                        device_key,
                        kind,
                        key,
                        appearance,
                        icon_name,
                        true,
                        native_host.as_ref(),
                        page_tile,
                    )
                }) else {
                    let mut anim_lock = self.active_animations.lock().unwrap();
                    if let Some((_, stop_flag)) = anim_lock.remove(&key_anim_id) {
                        stop_flag.store(true, Ordering::SeqCst);
                    }
                    continue;
                };

                let allow_custom_title = action
                    .map(|a| {
                        native_host
                            .as_ref()
                            .map(|h| {
                                h.is_title_editable(
                                    &a.plugin_id,
                                    &a.action_id,
                                    crate::native_sdk::SlotSurface::Key,
                                )
                            })
                            .unwrap_or(true)
                    })
                    .unwrap_or(true);
                let (encoded_0, overflows) = Self::composite_key_frame(
                    kind,
                    kw,
                    kh,
                    kstride,
                    &base_data,
                    appearance,
                    true,
                    0.0,
                    allow_custom_title,
                );

                if overflows {
                    if let Some(app) = appearance {
                        let base_hash = Self::hash_base_pixels_fnv1a(&base_data);
                        let marquee_sig = format!(
                            "marquee:{:?}:{:?}:{:?}:{:?}:{:?}:{}:{:016x}",
                            app.resolved_slot(TextVerticalAlign::Top),
                            app.resolved_slot(TextVerticalAlign::Center),
                            app.resolved_slot(TextVerticalAlign::Bottom),
                            app.bg_color,
                            app.icon_path,
                            app.icon_scale,
                            base_hash
                        );
                        let stop_flag_opt = {
                            let mut anim_lock = self.active_animations.lock().unwrap();
                            let already_running = anim_lock
                                .get(&key_anim_id)
                                .map(|(sig, _)| sig == &marquee_sig)
                                .unwrap_or(false);
                            if already_running {
                                None
                            } else {
                                if let Some((_, old_stop)) = anim_lock.remove(&key_anim_id) {
                                    old_stop.store(true, Ordering::SeqCst);
                                }
                                let sf = Arc::new(AtomicBool::new(false));
                                anim_lock.insert(key_anim_id.clone(), (marquee_sig, sf.clone()));
                                Some(sf)
                            }
                        };
                        let Some(stop_flag) = stop_flag_opt else {
                            continue;
                        };

                        if let Err(e) = Self::write_key_image_direct(dev_arc.as_ref(), kind, key, &encoded_0) {
                            tracing::warn!("Marquee initial write failed for key {}: {}", key, e);
                        }
                        Self::spawn_key_marquee_worker(
                            dev_arc.clone(),
                            kind,
                            key,
                            kw,
                            kh,
                            kstride,
                            base_data,
                            app.clone(),
                            allow_custom_title,
                            stop_flag,
                        );
                        continue;
                    }
                }

                {
                    let mut anim_lock = self.active_animations.lock().unwrap();
                    if let Some((_, stop_flag)) = anim_lock.remove(&key_anim_id) {
                        stop_flag.store(true, Ordering::SeqCst);
                    }
                }

                let res = Self::write_key_image_direct(dev_arc.as_ref(), kind, key, &encoded_0);
                if let Err(e) = res {
                    tracing::error!(
                        "Failed to write key {} image to {}: {}",
                        key,
                        dev_path.display(),
                        e
                    );
                }
            }

            if is_page_wp_animated {
                if let Some(wp_path) = wp_path_opt {
                    let covers_touch = page.uses_page_wallpaper_on_touch_strip(kind);
                    animated_page_wp_active = true;
                    animated_page_wp_covers_touch = covers_touch;

                    if covers_touch {
                        self.refresh_touch_anim_overlays(dev_path, device_key, kind, profile);
                        let touch_anim_id = format!("touch_{}", dev_path.display());
                        let mut anim_lock = self.active_animations.lock().unwrap();
                        if let Some((_, old_stop)) = anim_lock.remove(&touch_anim_id) {
                            old_stop.store(true, Ordering::SeqCst);
                        }
                    }

                    // Update lockstep overlay state in LiveBackdropCache
                    {
                        let mut lb = self.live_backdrops.lock().unwrap();
                        let cache = lb.entry(dev_path.to_path_buf()).or_default();
                        cache.page_wp_anim.covers_touch = covers_touch;
                        cache.page_wp_anim.key_overlays_bgra = key_overlays_for_anim;
                        cache.page_wp_anim.occluded_keys = occluded_for_anim;
                        cache.page_wp_anim.key_live_frames.retain(|k, live| {
                            !cache.page_wp_anim.occluded_keys.contains(k)
                                && page
                                    .keys
                                    .get(k)
                                    .is_some_and(|a| live.action_uuid.is_empty() || a.uuid == live.action_uuid)
                        });
                        cache.page_wp_anim.rev = cache.page_wp_anim.rev.wrapping_add(1);
                    }

                    self.ensure_page_wallpaper_anim_worker(
                        dev_path,
                        &dev_arc,
                        kind,
                        wp_path,
                        page.effective_wallpaper_mode(kind),
                        page.effective_wallpaper_dim(),
                        covers_touch,
                    );
                }
            }
        }

        // Stream Deck + (800x100) and Stream Deck + XL (1200x100) Touchscreen strip
        // (Skipped when the unified animated Page Wallpaper worker is driving the strip in lockstep.)
        if is_cancelled() {
            return;
        }
        if !(animated_page_wp_active && animated_page_wp_covers_touch) {
            self.sync_touchscreen_strip(dev_path, &dev_arc, device_key, kind, profile);
        }

        // Stream Deck Neo 248x58 Info Bar LCD
        if is_cancelled() {
            return;
        }
        if kind.has_info_screen() {
            let bar_jpeg = self.render_neo_info_bar_jpeg(profile);
            if let Err(e) = Self::write_neo_screen_image_direct(dev_arc.as_ref(), &bar_jpeg) {
                tracing::error!(
                    "Failed to write Neo info screen to {}: {}",
                    dev_path.display(),
                    e
                );
            }
        }
    }

    /// Lightweight non-blocking single-slot hardware push for live 1Hz native action ticks
    /// (Clock, System Metrics, Media) and bridge slot updates, coalesced per device & slot
    /// on the device's background worker thread.
    pub fn sync_single_slot(&self, dev_path: &Path, device_key: &str, kind: DeviceKind, profile: &Profile, slot: &str) {
        if !kind.is_visual() || self.is_suspended() || self.is_branding_locked() {
            return;
        }
        let q = self.get_or_spawn_sync_worker(dev_path);
        let mut st = q.state.lock().unwrap();
        if st.stopped {
            return;
        }
        if let Some((_, _, ref mut pending_prof, _)) = st.full_page {
            *pending_prof = profile.clone();
        } else {
            st.live_frames.remove(slot);
            st.single_slots
                .insert(slot.to_string(), (device_key.to_string(), kind, profile.clone()));
        }
        q.cv.notify_one();
    }

    /// Ultra-fast volatile live frame push (e.g. 25–30 FPS VU meters & live animations).
    /// Coalesced latest-wins per `(dev_path, slot)` on the device's background USB worker thread;
    /// bypasses profile cloning, disk reads, and full-strip touchscreen redraws while compositing
    /// cached persistent action labels on top whenever labels are enabled.
    pub fn push_live_frame(
        &self,
        dev_path: &Path,
        kind: DeviceKind,
        slot: &str,
        rgba: Arc<Vec<u8>>,
        width: u32,
        height: u32,
        appearance: Option<KeyAppearance>,
    ) {
        self.push_live_frame_with_region(dev_path, kind, slot, rgba, width, height, None, None, appearance);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_live_frame_with_region(
        &self,
        dev_path: &Path,
        kind: DeviceKind,
        slot: &str,
        rgba: Arc<Vec<u8>>,
        width: u32,
        height: u32,
        region: Option<(u16, u16)>,
        action_uuid: Option<String>,
        appearance: Option<KeyAppearance>,
    ) {
        if !kind.is_visual() || self.is_suspended() || self.is_branding_locked() {
            return;
        }
        if width == 0 || height == 0 {
            return;
        }
        let q = self.get_or_spawn_sync_worker(dev_path);
        let mut st = q.state.lock().unwrap();
        if st.stopped || st.full_page.is_some() {
            return;
        }
        st.live_frames.insert(
            slot.to_string(),
            PendingLiveFrame {
                kind,
                rgba,
                width,
                height,
                region,
                action_uuid,
                appearance,
            },
        );
        q.cv.notify_one();
    }

    fn resize_rgba_if_needed<'a>(
        rgba: &'a [u8],
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
    ) -> Option<std::borrow::Cow<'a, [u8]>> {
        let expected = (src_w as usize).checked_mul(src_h as usize)?.checked_mul(4)?;
        if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 || rgba.len() != expected {
            return None;
        }
        if src_w == dst_w && src_h == dst_h {
            Some(std::borrow::Cow::Borrowed(rgba))
        } else {
            let src_img = image::RgbaImage::from_raw(src_w, src_h, rgba.to_vec())?;
            let resized = image::imageops::resize(
                &src_img,
                dst_w,
                dst_h,
                image::imageops::FilterType::Triangle,
            );
            Some(std::borrow::Cow::Owned(resized.into_raw()))
        }
    }

    /// Straight-alpha composites a live `SetFrame` RGBA buffer onto a key's custom background color
    /// (or pure `#000000` black when unset), matching `render_key_base_layer`'s subtle 2px edge
    /// highlight for custom-colored keys so static and live frames stay visually seamless.
    #[cfg(test)]
    fn composite_rgba_over_key_bg(
        rgba: &[u8],
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        custom_bg: Option<[u8; 3]>,
    ) -> Option<ImageBuffer<Rgb<u8>, Vec<u8>>> {
        Self::composite_rgba_over_key_backdrop(rgba, src_w, src_h, dst_w, dst_h, custom_bg, None)
    }

    /// Straight-alpha composites a live `SetFrame` RGBA buffer over explicit `custom_bg` (takes
    /// priority), else over the key's sliced `page_tile` wallpaper, else pure `#000000` black.
    fn composite_rgba_over_key_backdrop(
        rgba: &[u8],
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        custom_bg: Option<[u8; 3]>,
        page_tile: Option<&ImageBuffer<Rgb<u8>, Vec<u8>>>,
    ) -> Option<ImageBuffer<Rgb<u8>, Vec<u8>>> {
        let pixels = Self::resize_rgba_if_needed(rgba, src_w, src_h, dst_w, dst_h)?;
        let bg = custom_bg.unwrap_or([0, 0, 0]);
        let border_bg = custom_bg.map(|[r, g, b]| [
            r.saturating_add(38),
            g.saturating_add(38),
            b.saturating_add(38),
        ]);
        let mut out = Vec::with_capacity((dst_w as usize) * (dst_h as usize) * 3);
        let mut chunks = pixels.chunks_exact(4);
        for y in 0..dst_h {
            let y_border = y < 2 || y + 2 >= dst_h;
            for x in 0..dst_w {
                let px = chunks.next()?;
                let a = px[3];
                if a == 255 {
                    out.push(px[0]);
                    out.push(px[1]);
                    out.push(px[2]);
                    continue;
                }
                let base = if let Some(b_col) = border_bg {
                    if y_border || x < 2 || x + 2 >= dst_w {
                        b_col
                    } else {
                        bg
                    }
                } else if let Some(tile) = page_tile {
                    if x < tile.width() && y < tile.height() {
                        tile.get_pixel(x, y).0
                    } else {
                        bg
                    }
                } else {
                    bg
                };
                if a == 0 {
                    out.push(base[0]);
                    out.push(base[1]);
                    out.push(base[2]);
                } else {
                    out.push(blend_channel(px[0], base[0], a));
                    out.push(blend_channel(px[1], base[1], a));
                    out.push(blend_channel(px[2], base[2], a));
                }
            }
        }
        ImageBuffer::<Rgb<u8>, Vec<u8>>::from_raw(dst_w, dst_h, out)
    }

    /// Straight-alpha composites a live `SetFrame` dial RGBA buffer onto the matching horizontal
    /// slice `[x_offset .. x_offset + dst_w]` of the cached Touch Strip backdrop (or pure `#000000`).
    fn composite_rgba_over_touch_backdrop(
        rgba: &[u8],
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        backdrop: Option<&ImageBuffer<Rgb<u8>, Vec<u8>>>,
        x_offset: u32,
    ) -> Option<ImageBuffer<Rgb<u8>, Vec<u8>>> {
        Self::composite_rgba_over_touch_backdrop_xy(
            rgba, src_w, src_h, dst_w, dst_h, backdrop, x_offset, 0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn composite_rgba_over_touch_backdrop_xy(
        rgba: &[u8],
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        backdrop: Option<&ImageBuffer<Rgb<u8>, Vec<u8>>>,
        x_offset: u32,
        y_offset: u32,
    ) -> Option<ImageBuffer<Rgb<u8>, Vec<u8>>> {
        let pixels = Self::resize_rgba_if_needed(rgba, src_w, src_h, dst_w, dst_h)?;
        let mut out = Vec::with_capacity((dst_w as usize) * (dst_h as usize) * 3);
        let mut chunks = pixels.chunks_exact(4);
        for y in 0..dst_h {
            let by = y_offset + y;
            for x in 0..dst_w {
                let px = chunks.next()?;
                let a = px[3];
                if a == 255 {
                    out.push(px[0]);
                    out.push(px[1]);
                    out.push(px[2]);
                } else {
                    let base = backdrop
                        .and_then(|b| {
                            let bx = x_offset + x;
                            if bx < b.width() && by < b.height() {
                                Some(b.get_pixel(bx, by).0)
                            } else {
                                None
                            }
                        })
                        .unwrap_or([0, 0, 0]);
                    if a == 0 {
                        out.push(base[0]);
                        out.push(base[1]);
                        out.push(base[2]);
                    } else {
                        out.push(blend_channel(px[0], base[0], a));
                        out.push(blend_channel(px[1], base[1], a));
                        out.push(blend_channel(px[2], base[2], a));
                    }
                }
            }
        }
        ImageBuffer::<Rgb<u8>, Vec<u8>>::from_raw(dst_w, dst_h, out)
    }

    /// Computes a deterministic cache key for a slot's persistent label overlay, or returns `None`
    /// when all three positions are hidden or completely empty (zero-overhead fast path).
    fn appearance_label_sig(w: u32, h: u32, app: &KeyAppearance) -> Option<String> {
        if !app.has_any_visible_label() {
            return None;
        }
        let top = app.resolved_slot(TextVerticalAlign::Top);
        let cen = app.resolved_slot(TextVerticalAlign::Center);
        let bot = app.resolved_slot(TextVerticalAlign::Bottom);
        Some(format!(
            "{w}x{h}|{:?}|{:?}|{:?}",
            top, cen, bot
        ))
    }

    fn extract_cairo_argb32_tight(surface: ImageSurface, w: u32, h: u32) -> Option<Vec<u8>> {
        let stride = surface.stride() as usize;
        let row_bytes = (w as usize) * 4;
        let data = surface.take_data().ok()?;
        if stride == row_bytes && data.len() >= row_bytes * (h as usize) {
            return Some(data[..row_bytes * (h as usize)].to_vec());
        }
        let mut out = Vec::with_capacity(row_bytes * (h as usize));
        for y in 0..(h as usize) {
            let start = y * stride;
            out.extend_from_slice(&data[start..start + row_bytes]);
        }
        Some(out)
    }

    /// Pre-renders a key's persistent labels onto a transparent premultiplied ARgb32 buffer
    /// using the exact same `draw_key_appearance_labels` routine as static key renders.
    fn render_key_label_overlay_bgra(w: u32, h: u32, app: &KeyAppearance) -> Option<Vec<u8>> {
        let surface = ImageSurface::create(Format::ARgb32, w as i32, h as i32).ok()?;
        {
            let cr = Context::new(&surface).ok()?;
            draw_key_appearance_labels(&cr, w as f64, h as f64, app, 0.0);
        }
        Self::extract_cairo_argb32_tight(surface, w, h)
    }

    /// Pre-renders a dial's persistent labels onto a transparent premultiplied ARgb32 buffer
    /// using the exact same `draw_dial_appearance_labels` routine as static dial renders.
    fn render_dial_label_overlay_bgra(w: u32, h: u32, app: &KeyAppearance) -> Option<Vec<u8>> {
        let surface = ImageSurface::create(Format::ARgb32, w as i32, h as i32).ok()?;
        {
            let cr = Context::new(&surface).ok()?;
            draw_dial_appearance_labels(&cr, 0.0, w as f64, app, true);
        }
        Self::extract_cairo_argb32_tight(surface, w, h)
    }

    /// Porter-Duff `SRC_OVER` composites a Cairo premultiplied ARgb32 (little-endian BGRA)
    /// label overlay directly onto an opaque `Rgb<u8>` hardware frame buffer.
    /// Skips transparent pixels (`a == 0`, ~92% of the key) for <20µs overhead per 30 FPS frame.
    fn blend_premul_bgra_over_rgb(
        dst: &mut ImageBuffer<Rgb<u8>, Vec<u8>>,
        overlay_bgra: &[u8],
    ) {
        let raw = dst.as_mut();
        for (dst_px, src_px) in raw.chunks_exact_mut(3).zip(overlay_bgra.chunks_exact(4)) {
            let a = src_px[3];
            if a == 0 {
                continue;
            }
            if a == 255 {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
            } else {
                let inv_a = 255u16 - a as u16;
                dst_px[0] = src_px[2].saturating_add(((dst_px[0] as u16 * inv_a + 127) / 255) as u8);
                dst_px[1] = src_px[1].saturating_add(((dst_px[1] as u16 * inv_a + 127) / 255) as u8);
                dst_px[2] = src_px[0].saturating_add(((dst_px[2] as u16 * inv_a + 127) / 255) as u8);
            }
        }
    }

    /// Porter-Duff `SRC_OVER` composites a Cairo premultiplied ARgb32 (little-endian BGRA)
    /// sub-rectangle `(src_w x src_h)` onto `dst` starting at `(x_offset, y_offset)`.
    fn blend_premul_bgra_over_rgb_xy(
        dst: &mut ImageBuffer<Rgb<u8>, Vec<u8>>,
        overlay_bgra: &[u8],
        src_w: u32,
        src_h: u32,
        x_offset: u32,
        y_offset: u32,
    ) {
        let dst_w = dst.width();
        let dst_h = dst.height();
        let copy_w = src_w.min(dst_w.saturating_sub(x_offset));
        let copy_h = src_h.min(dst_h.saturating_sub(y_offset));
        let raw = dst.as_mut();
        for y in 0..copy_h {
            let dst_row = ((y_offset + y) * dst_w + x_offset) as usize * 3;
            let src_row = (y * src_w) as usize * 4;
            for x in 0..copy_w as usize {
                let s = src_row + x * 4;
                if s + 4 > overlay_bgra.len() {
                    break;
                }
                let a = overlay_bgra[s + 3];
                if a == 0 {
                    continue;
                }
                let d = dst_row + x * 3;
                if a == 255 {
                    raw[d] = overlay_bgra[s + 2];
                    raw[d + 1] = overlay_bgra[s + 1];
                    raw[d + 2] = overlay_bgra[s];
                } else {
                    let inv_a = 255u16 - a as u16;
                    raw[d] = overlay_bgra[s + 2]
                        .saturating_add(((raw[d] as u16 * inv_a + 127) / 255) as u8);
                    raw[d + 1] = overlay_bgra[s + 1]
                        .saturating_add(((raw[d + 1] as u16 * inv_a + 127) / 255) as u8);
                    raw[d + 2] = overlay_bgra[s]
                        .saturating_add(((raw[d + 2] as u16 * inv_a + 127) / 255) as u8);
                }
            }
        }
    }

    /// Straight-alpha composites a `(src_w x src_h)` RGBA sub-rectangle onto `dst`
    /// starting at `(x_offset, y_offset)`.
    fn blend_straight_rgba_over_rgb_xy(
        dst: &mut ImageBuffer<Rgb<u8>, Vec<u8>>,
        rgba: &[u8],
        src_w: u32,
        src_h: u32,
        x_offset: u32,
        y_offset: u32,
    ) {
        let dst_w = dst.width();
        let dst_h = dst.height();
        let copy_w = src_w.min(dst_w.saturating_sub(x_offset));
        let copy_h = src_h.min(dst_h.saturating_sub(y_offset));
        let raw = dst.as_mut();
        for y in 0..copy_h {
            let dst_row = ((y_offset + y) * dst_w + x_offset) as usize * 3;
            let src_row = (y * src_w) as usize * 4;
            for x in 0..copy_w as usize {
                let s = src_row + x * 4;
                if s + 4 > rgba.len() {
                    break;
                }
                let a = rgba[s + 3];
                if a == 0 {
                    continue;
                }
                let d = dst_row + x * 3;
                if a == 255 {
                    raw[d] = rgba[s];
                    raw[d + 1] = rgba[s + 1];
                    raw[d + 2] = rgba[s + 2];
                } else {
                    raw[d] = blend_channel(rgba[s], raw[d], a);
                    raw[d + 1] = blend_channel(rgba[s + 1], raw[d + 1], a);
                    raw[d + 2] = blend_channel(rgba[s + 2], raw[d + 2], a);
                }
            }
        }
    }

    fn is_page_wp_anim_active(&self, dev_path: &Path) -> bool {
        let anim_id = format!("page_wp_{}", dev_path.display());
        let anim_lock = self.active_animations.lock().unwrap();
        anim_lock
            .get(&anim_id)
            .map(|(_, stop_flag)| !stop_flag.load(Ordering::SeqCst))
            .unwrap_or(false)
    }

    fn is_touch_anim_active(&self, dev_path: &Path) -> bool {
        let touch_anim_id = format!("touch_{}", dev_path.display());
        let page_wp_id = format!("page_wp_{}", dev_path.display());
        let (touch_running, page_wp_running) = {
            let anim_lock = self.active_animations.lock().unwrap();
            let t = anim_lock
                .get(&touch_anim_id)
                .map(|(_, stop_flag)| !stop_flag.load(Ordering::SeqCst))
                .unwrap_or(false);
            let p = anim_lock
                .get(&page_wp_id)
                .map(|(_, stop_flag)| !stop_flag.load(Ordering::SeqCst))
                .unwrap_or(false);
            (t, p)
        };
        if touch_running {
            return true;
        }
        if page_wp_running {
            let lock = self.live_backdrops.lock().unwrap();
            return lock
                .get(dev_path)
                .map(|c| c.page_wp_anim.covers_touch)
                .unwrap_or(false);
        }
        false
    }

    /// Renders a single key's transparent ARgb32 overlay (native Cairo artwork OR icon + static labels)
    /// so animated Page Wallpapers can composite every key cleanly in lockstep.
    #[allow(clippy::too_many_arguments)]
    fn render_key_transparent_overlay_bgra(
        device_key: &str,
        kind: DeviceKind,
        key_idx: usize,
        action: Option<&crate::models::KeyAction>,
        appearance: Option<&KeyAppearance>,
        icon_name: Option<&str>,
        native_host: Option<&crate::native_sdk::NativePluginHost>,
    ) -> Option<Vec<u8>> {
        let (w, h) = kind.key_image_size()?;
        let min_dim = w.min(h);
        let surface = ImageSurface::create(Format::ARgb32, w as i32, h as i32).ok()?;
        let mut drew_anything = false;
        {
            let cr = Context::new(&surface).ok()?;
            let custom_icon_override = appearance
                .and_then(|a| a.icon_path.as_deref())
                .filter(|p| !p.is_empty() && Path::new(p).exists())
                .is_some();

            let painted_native = if !custom_icon_override {
                if let Some(host) = native_host {
                    host.render_slot_visual(device_key, &format!("key_{key_idx}"), &cr, w as f64, h as f64)
                } else {
                    false
                }
            } else {
                false
            };

            if painted_native {
                drew_anything = true;
            } else {
                let mut icon_path = appearance.and_then(|a| a.icon_path.as_deref());
                if let Some(p) = icon_path {
                    if (p.ends_with("action_launch.png") || p.ends_with("default_app.png"))
                        && icon_name.is_some()
                    {
                        icon_path = None;
                    }
                }
                let scale_pct =
                    appearance.map(|a| a.icon_scale).unwrap_or(100).clamp(20, 100) as f64 / 100.0;
                let icon_max = ((min_dim as f64 * scale_pct) as i32).max(12);
                if let Some(pixbuf) = load_icon(icon_path, icon_name, icon_max) {
                    let icon_w = pixbuf.width() as f64;
                    let icon_h = pixbuf.height() as f64;
                    let icon_x = ((w as f64 - icon_w) / 2.0).max(0.0);
                    let icon_y = ((h as f64 - icon_h) / 2.0).max(0.0);
                    cr.set_source_pixbuf(&pixbuf, icon_x, icon_y);
                    let _ = cr.paint();
                    drew_anything = true;
                }
            }

            if let Some(app) = appearance {
                let allow_custom_title = action
                    .map(|a| {
                        native_host
                            .as_ref()
                            .map(|h| {
                                h.is_title_editable(
                                    &a.plugin_id,
                                    &a.action_id,
                                    crate::native_sdk::SlotSurface::Key,
                                )
                            })
                            .unwrap_or(true)
                    })
                    .unwrap_or(true);
                let has_labels = (allow_custom_title || app.has_plugin_labels())
                    && [
                        TextVerticalAlign::Top,
                        TextVerticalAlign::Center,
                        TextVerticalAlign::Bottom,
                    ]
                    .into_iter()
                    .any(|pos| app.resolved_slot(pos).is_drawn());
                if has_labels {
                    let _ = draw_key_appearance_labels_filtered(
                        &cr,
                        w as f64,
                        h as f64,
                        app,
                        0.0,
                        allow_custom_title,
                    );
                    drew_anything = true;
                }
            }
        }
        if !drew_anything {
            return None;
        }
        Self::extract_cairo_argb32_tight(surface, w, h)
    }

    /// Spawns (or retains if unchanged) ONE synchronized lockstep animation worker per device
    /// that animates all non-occluded keys (and the Touch Strip on SD+/SD+ XL when `covers_touch`
    /// is true) with per-frame JPEG caching and zero tearing across the hardware surface.
    #[allow(clippy::too_many_arguments)]
    fn ensure_page_wallpaper_anim_worker(
        &self,
        dev_path: &Path,
        dev_arc: &Arc<dyn DeckDevice>,
        kind: DeviceKind,
        wp_path: &str,
        mode: PageWallpaperMode,
        dim: u8,
        covers_touch: bool,
    ) {
        let page_wp_anim_id = format!("page_wp_{}", dev_path.display());
        let file_sig = Self::page_wallpaper_cache_key(wp_path, kind, mode, dim)
            .unwrap_or_else(|| format!("{wp_path}:{kind:?}:{mode:?}:dim={dim}"));
        let anim_key = format!("{file_sig}|touch={covers_touch}");

        let already_running = {
            let anim_lock = self.active_animations.lock().unwrap();
            anim_lock
                .get(&page_wp_anim_id)
                .map(|(k, stop)| k == &anim_key && !stop.load(Ordering::SeqCst))
                .unwrap_or(false)
        };
        if already_running {
            return;
        }

        let Some(anim) = load_animated_page_wallpaper(wp_path, kind, mode, dim) else {
            return;
        };

        let stop_flag = Arc::new(AtomicBool::new(false));
        {
            let mut anim_lock = self.active_animations.lock().unwrap();
            if let Some((_, old_stop)) = anim_lock.remove(&page_wp_anim_id) {
                old_stop.store(true, Ordering::SeqCst);
            }
            anim_lock.insert(page_wp_anim_id, (anim_key, stop_flag.clone()));
        }

        let dev_arc_anim = dev_arc.clone();
        let dev_path_anim = dev_path.to_path_buf();
        let live_backdrops_anim = self.live_backdrops.clone();
        let suspended_anim = self.suspended.clone();
        let branding_anim = self.branding_locked.clone();
        let total_keys = kind.total_keys();
        let (rot_ccw, flip_x, flip_y) = kind.key_image_transform();
        let key_fmt = kind.key_image_format();
        let touch_size = kind.touchscreen_size();
        let dial_count = kind.dial_count();
        let touch_rot = kind.touchscreen_rotation_ccw();

        thread::spawn(move || {
            let frame_count = anim.frames.len();
            if frame_count == 0 {
                return;
            }
            let mut frame_idx = 0usize;
            let mut err_count: u32 = 0;
            let mut cached_key_rev: u64 = u64::MAX;
            let mut cached_touch_rev: u64 = u64::MAX;
            let mut cached_keys: Vec<HashMap<usize, Arc<Vec<u8>>>> =
                (0..frame_count).map(|_| HashMap::new()).collect();
            let mut cached_strips: Vec<Option<Arc<Vec<u8>>>> = vec![None; frame_count];

            while !stop_flag.load(Ordering::SeqCst) {
                let delay_ms = anim.frames[frame_idx].delay_ms;
                if suspended_anim.load(Ordering::SeqCst) || branding_anim.load(Ordering::SeqCst) {
                    sleep_interruptible(&stop_flag, Duration::from_millis(50));
                    continue;
                }

                // Snapshot current overlay revisions under brief lock
                let (key_state_opt, touch_state_opt) = {
                    let lock = live_backdrops_anim.lock().unwrap();
                    if let Some(cache) = lock.get(&dev_path_anim) {
                        let k_rev = cache.page_wp_anim.rev;
                        let k_snap = if k_rev != cached_key_rev {
                            Some((k_rev, cache.page_wp_anim.clone()))
                        } else if cached_keys[frame_idx].is_empty() {
                            Some((k_rev, cache.page_wp_anim.clone()))
                        } else {
                            None
                        };
                        let t_snap = if covers_touch {
                            let t_rev = cache.touch_anim.rev;
                            if t_rev != cached_touch_rev || cached_strips[frame_idx].is_none() {
                                Some((
                                    t_rev,
                                    cache.touch_anim.clone(),
                                    cache.last_touch_strip_frame.clone(),
                                ))
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        (k_snap, t_snap)
                    } else {
                        (None, None)
                    }
                };

                if let Some((k_rev, k_overlay)) = key_state_opt {
                    if k_rev != cached_key_rev {
                        for m in &mut cached_keys {
                            m.clear();
                        }
                        cached_key_rev = k_rev;
                    }
                    let frame_keys = &anim.frames[frame_idx].keys;
                    for key in 0..total_keys.min(frame_keys.len()) {
                        if k_overlay.occluded_keys.contains(&key) {
                            continue;
                        }
                        let mut rgb = frame_keys[key].clone();
                        let (kw, kh) = rgb.dimensions();
                        if let Some(live) = k_overlay.key_live_frames.get(&key) {
                            Self::blend_straight_rgba_over_rgb_xy(&mut rgb, &live.rgba, kw, kh, 0, 0);
                            if let Some(ref lbl) = live.label_overlay {
                                Self::blend_premul_bgra_over_rgb(&mut rgb, lbl);
                            }
                        } else if let Some(static_ov) = k_overlay.key_overlays_bgra.get(&key) {
                            Self::blend_premul_bgra_over_rgb(&mut rgb, static_ov);
                        }
                        let transformed = apply_hardware_transform(rgb, rot_ccw, flip_x, flip_y);
                        let enc = Arc::new(encode_hardware_image(&transformed, key_fmt, 82));
                        cached_keys[frame_idx].insert(key, enc);
                    }
                }

                // Write all cached non-occluded keys for this frame in lockstep
                for key in 0..total_keys {
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Some(enc) = cached_keys[frame_idx].get(&key) {
                        match Self::write_key_image_direct(dev_arc_anim.as_ref(), kind, key, enc) {
                            Ok(()) => err_count = 0,
                            Err(e) if !stop_flag.load(Ordering::SeqCst) => {
                                err_count += 1;
                                if err_count == 1 || err_count % 50 == 0 {
                                    tracing::warn!(
                                        "Page wallpaper GIF key {} write failed (error #{}): {}",
                                        key,
                                        err_count,
                                        e
                                    );
                                }
                            }
                            Err(_) => {}
                        }
                    }
                }

                // Write touch strip slice in lockstep on Stream Deck + / + XL
                if covers_touch && !stop_flag.load(Ordering::SeqCst) {
                    if let (Some((tw, th)), Some(ref strip_base)) =
                        (touch_size, anim.frames[frame_idx].touch_strip.as_ref())
                    {
                        if let Some((t_rev, t_overlay, last_strip)) = touch_state_opt {
                            if t_rev != cached_touch_rev {
                                for s in &mut cached_strips {
                                    *s = None;
                                }
                                cached_touch_rev = t_rev;
                            }
                            let composited = Self::composite_touch_anim_frame(
                                strip_base,
                                dial_count,
                                &t_overlay,
                                last_strip.as_ref(),
                            );
                            let transformed =
                                apply_hardware_transform(composited, touch_rot, false, false);
                            let enc = Arc::new(encode_hardware_image(
                                &transformed,
                                KeyImageFormat::Jpeg,
                                88,
                            ));
                            cached_strips[frame_idx] = Some(enc);
                        }
                        if let Some(ref strip_jpeg) = cached_strips[frame_idx] {
                            let _ = Self::write_touchscreen_image_direct(
                                dev_arc_anim.as_ref(),
                                kind,
                                0,
                                0,
                                tw as u16,
                                th as u16,
                                strip_jpeg,
                            );
                        }
                    }
                }

                frame_idx = (frame_idx + 1) % frame_count;
                sleep_interruptible(&stop_flag, Duration::from_millis(delay_ms as u64));
            }
        });
    }

    fn render_touchscreen_native_strip_overlay_bgra(
        device_key: &str,
        tw: u32,
        th: u32,
        native_host: Option<&crate::native_sdk::NativePluginHost>,
    ) -> Option<Arc<Vec<u8>>> {
        let host = native_host?;
        let surface = ImageSurface::create(Format::ARgb32, tw as i32, th as i32).ok()?;
        let painted = {
            let cr = Context::new(&surface).ok()?;
            host.render_slot_visual(device_key, "touchscreen", &cr, tw as f64, th as f64)
        };
        if !painted {
            return None;
        }
        Self::extract_cairo_argb32_tight(surface, tw, th).map(Arc::new)
    }

    fn render_touchscreen_strip_title_overlay_bgra(
        page: &crate::models::Page,
        tw: u32,
        th: u32,
    ) -> Option<Arc<Vec<u8>>> {
        if !page.dial_actions.is_empty() {
            return None;
        }
        let action = page.touchscreen_action.as_ref()?;
        let app = action.active_appearance();
        if !app.show_title || app.title.is_empty() {
            return None;
        }
        let surface = ImageSurface::create(Format::ARgb32, tw as i32, th as i32).ok()?;
        {
            let cr = Context::new(&surface).ok()?;
            let layout = pc::create_layout(&cr);
            let mut font_desc = pango::FontDescription::new();
            font_desc.set_family(&app.font_family);
            font_desc.set_size(15 * pango::SCALE);
            font_desc.set_weight(pango::Weight::Bold);
            layout.set_font_description(Some(&font_desc));
            layout.set_text(&app.title);
            layout.set_alignment(pango::Alignment::Center);
            layout.set_width((tw as i32) * pango::SCALE);

            let (fg_r, fg_g, fg_b) = parse_hex_color(&app.text_color).unwrap_or((1.0, 1.0, 1.0));
            cr.set_source_rgb(fg_r, fg_g, fg_b);
            cr.move_to(0.0, 36.0);
            pc::show_layout(&cr, &layout);
        }
        Self::extract_cairo_argb32_tight(surface, tw, th).map(Arc::new)
    }

    fn render_dial_slot_overlay_bgra(
        device_key: &str,
        page: &crate::models::Page,
        dial_idx: usize,
        slot_w: u32,
        th: u32,
        native_host: Option<&crate::native_sdk::NativePluginHost>,
    ) -> Option<Arc<Vec<u8>>> {
        if !page.dial_actions.contains_key(&dial_idx) {
            return None;
        }
        let surface = ImageSurface::create(Format::ARgb32, slot_w as i32, th as i32).ok()?;
        {
            let cr = Context::new(&surface).ok()?;
            Self::paint_touchscreen_dial_slot(
                &cr,
                device_key,
                page,
                dial_idx,
                0.0,
                slot_w as f64,
                th as f64,
                native_host,
            );
        }
        Self::extract_cairo_argb32_tight(surface, slot_w, th).map(Arc::new)
    }

    /// Rebuilds transparent overlay layers for the animated Touch Strip wallpaper compositor
    /// without holding `live_backdrops` during Cairo/Pango rendering, preserving matching live
    /// `SetFrame` overlays (e.g., TouchPulse or OBS/WaveController dials) across updates.
    fn refresh_touch_anim_overlays(
        &self,
        dev_path: &Path,
        device_key: &str,
        kind: DeviceKind,
        profile: &Profile,
    ) {
        let Some((tw, th)) = kind.touchscreen_size() else {
            return;
        };
        let Some(page) = profile.current_page() else {
            return;
        };
        let native_host = self.get_native_host();
        let is_strip_mode = page.has_touch_strip_action();
        let strip_action_uuid = if is_strip_mode {
            page.touchscreen_action.as_ref().map(|a| a.uuid.clone())
        } else {
            None
        };
        let strip_native_bgra = if is_strip_mode {
            Self::render_touchscreen_native_strip_overlay_bgra(
                device_key,
                tw,
                th,
                native_host.as_ref(),
            )
        } else {
            None
        };
        let strip_title_bgra = if !is_strip_mode {
            Self::render_touchscreen_strip_title_overlay_bgra(page, tw, th)
        } else {
            None
        };

        let dial_count = kind.dial_count().max(1);
        let slot_w = tw / (dial_count as u32);
        let mut dial_uuids = HashMap::new();
        let mut dial_static_bgra = HashMap::new();
        let mut dial_bgs = HashMap::new();
        let mut dial_custom_override = HashSet::new();
        let mut dial_label_overlays: HashMap<usize, Option<Arc<Vec<u8>>>> = HashMap::new();

        if !is_strip_mode {
            for i in 0..dial_count {
                if let Some(act) = page.dial_actions.get(&i) {
                    dial_uuids.insert(i, act.uuid.clone());
                    let app = act.active_appearance();
                    if app.custom_icon_override {
                        dial_custom_override.insert(i);
                    }
                    if let Some(rgb) = app.bg_color.as_deref().and_then(parse_hex_rgb_u8) {
                        dial_bgs.insert(i, rgb);
                    }
                    if let Some(bgra) = Self::render_dial_slot_overlay_bgra(
                        device_key,
                        page,
                        i,
                        slot_w,
                        th,
                        native_host.as_ref(),
                    ) {
                        dial_static_bgra.insert(i, bgra);
                    }
                    let allow_custom_title = native_host
                        .as_ref()
                        .map(|h| {
                            h.is_title_editable(
                                &act.plugin_id,
                                &act.action_id,
                                crate::native_sdk::SlotSurface::Dial,
                            )
                        })
                        .unwrap_or(true);
                    let dial_lbl = if allow_custom_title || app.has_plugin_labels() {
                        self.get_or_render_dial_label_overlay(dev_path, i, slot_w, th, app)
                    } else {
                        None
                    };
                    dial_label_overlays.insert(i, dial_lbl);
                }
            }
        }

        let mut lock = self.live_backdrops.lock().unwrap();
        let entry = lock.entry(dev_path.to_path_buf()).or_default();
        let old_strip_uuid = entry.touch_anim.strip_action_uuid.clone();
        let old_dial_uuids = std::mem::replace(&mut entry.touch_anim.dial_uuids, dial_uuids);

        entry.touch_anim.is_strip_mode = is_strip_mode;
        entry.touch_anim.strip_action_uuid = strip_action_uuid.clone();
        entry.touch_anim.strip_native_bgra = strip_native_bgra;
        entry.touch_anim.strip_title_bgra = strip_title_bgra;
        entry.touch_anim.dial_static_bgra = dial_static_bgra;
        entry.touch_anim.dial_bgs = dial_bgs;

        if is_strip_mode {
            if let Some((ref cached_uuid, _, _, _)) = entry.last_touch_strip_frame {
                let uuid_mismatch = !cached_uuid.is_empty()
                    && strip_action_uuid.as_deref() != Some(cached_uuid.as_str());
                let action_swapped =
                    old_strip_uuid.is_some() && old_strip_uuid != strip_action_uuid;
                if uuid_mismatch || (cached_uuid.is_empty() && action_swapped) {
                    entry.last_touch_strip_frame = None;
                }
            }
        } else {
            entry.touch_anim.dial_live_frames.retain(|idx, live| {
                let Some(new_uuid) = entry.touch_anim.dial_uuids.get(idx) else {
                    return false;
                };
                if dial_custom_override.contains(idx) {
                    return false;
                }
                if let Some(old_uuid) = old_dial_uuids.get(idx) {
                    if old_uuid != new_uuid {
                        return false;
                    }
                }
                if !live.action_uuid.is_empty() && &live.action_uuid != new_uuid {
                    return false;
                }
                true
            });
            for (idx, live) in entry.touch_anim.dial_live_frames.iter_mut() {
                if let Some(lbl) = dial_label_overlays.get(idx) {
                    live.label_overlay = lbl.clone();
                }
            }
        }

        entry.touch_anim.rev = entry.touch_anim.rev.wrapping_add(1);
    }

    /// Clears any cached volatile `SetFrame` overlay for a single key, dial, or touch strip slot
    /// so resting `SetMedia` updates (e.g. `OBS Offline` on disconnect) always override stale
    /// live frames on physical Stream Deck hardware.
    pub fn clear_live_slot_frame(&self, dev_path: &Path, target_slot: &str) {
        let mut lb = self.live_backdrops.lock().unwrap();
        if let Some(cache) = lb.get_mut(dev_path) {
            if let Some(idx_s) = target_slot.strip_prefix("dial_") {
                if let Ok(d) = idx_s.parse::<usize>() {
                    if cache.touch_anim.dial_live_frames.remove(&d).is_some() {
                        cache.touch_anim.rev = cache.touch_anim.rev.wrapping_add(1);
                    }
                }
            } else if let Some(idx_s) = target_slot.strip_prefix("key_") {
                if let Ok(k) = idx_s.parse::<usize>() {
                    cache.last_key_frames.remove(&k);
                    if cache.page_wp_anim.key_live_frames.remove(&k).is_some() {
                        cache.page_wp_anim.rev = cache.page_wp_anim.rev.wrapping_add(1);
                    }
                }
            } else if target_slot == "touchscreen" {
                cache.last_touch_strip_frame = None;
            }
        }
    }

    fn refresh_single_dial_anim_overlay(
        &self,
        dev_path: &Path,
        device_key: &str,
        kind: DeviceKind,
        profile: &Profile,
        dial_idx: usize,
    ) {
        let Some((tw, th)) = kind.touchscreen_size() else {
            return;
        };
        let dial_count = kind.dial_count();
        if dial_count == 0 || dial_idx >= dial_count {
            return;
        }
        let Some(page) = profile.current_page() else {
            return;
        };
        let slot_w = tw / (dial_count as u32);
        let native_host = self.get_native_host();

        let (new_uuid, custom_override, dial_bg, static_bgra, label_overlay) =
            if let Some(act) = page.dial_actions.get(&dial_idx) {
                let app = act.active_appearance();
                let bg = app.bg_color.as_deref().and_then(parse_hex_rgb_u8);
                let bgra = Self::render_dial_slot_overlay_bgra(
                    device_key,
                    page,
                    dial_idx,
                    slot_w,
                    th,
                    native_host.as_ref(),
                );
                let allow_custom_title = native_host
                    .as_ref()
                    .map(|h| {
                        h.is_title_editable(
                            &act.plugin_id,
                            &act.action_id,
                            crate::native_sdk::SlotSurface::Dial,
                        )
                    })
                    .unwrap_or(true);
                let lbl = if allow_custom_title || app.has_plugin_labels() {
                    self.get_or_render_dial_label_overlay(dev_path, dial_idx, slot_w, th, app)
                } else {
                    None
                };
                (Some(act.uuid.clone()), app.custom_icon_override, bg, bgra, lbl)
            } else {
                (None, false, None, None, None)
            };

        let mut lock = self.live_backdrops.lock().unwrap();
        let entry = lock.entry(dev_path.to_path_buf()).or_default();
        let old_uuid = entry.touch_anim.dial_uuids.get(&dial_idx).cloned();

        if let Some(ref uuid) = new_uuid {
            entry.touch_anim.dial_uuids.insert(dial_idx, uuid.clone());
        } else {
            entry.touch_anim.dial_uuids.remove(&dial_idx);
        }
        if let Some(bgra) = static_bgra {
            entry.touch_anim.dial_static_bgra.insert(dial_idx, bgra);
        } else {
            entry.touch_anim.dial_static_bgra.remove(&dial_idx);
        }
        if let Some(bg) = dial_bg {
            entry.touch_anim.dial_bgs.insert(dial_idx, bg);
        } else {
            entry.touch_anim.dial_bgs.remove(&dial_idx);
        }

        let clear_live = new_uuid.is_none()
            || custom_override
            || old_uuid.as_ref().is_some_and(|old| Some(old) != new_uuid.as_ref());
        if clear_live {
            entry.touch_anim.dial_live_frames.remove(&dial_idx);
        } else if let Some(live) = entry.touch_anim.dial_live_frames.get_mut(&dial_idx) {
            if let Some(ref uuid) = new_uuid {
                if !live.action_uuid.is_empty() && &live.action_uuid != uuid {
                    entry.touch_anim.dial_live_frames.remove(&dial_idx);
                } else {
                    live.label_overlay = label_overlay;
                }
            }
        }

        entry.touch_anim.rev = entry.touch_anim.rev.wrapping_add(1);
    }

    /// Composites the active panoramic Touch Strip action (e.g., TouchPulse or native strip)
    /// OR per-dial overlays (live `SetFrame` cards, native Cairo dials, static icons/labels)
    /// directly on top of a single logical animated wallpaper RGB frame (`tw x th`).
    fn composite_touch_anim_frame(
        base: &ImageBuffer<Rgb<u8>, Vec<u8>>,
        dial_count: usize,
        overlay: &TouchAnimOverlayState,
        last_strip_frame: Option<&(String, u32, u32, Arc<Vec<u8>>)>,
    ) -> ImageBuffer<Rgb<u8>, Vec<u8>> {
        let (tw, th) = base.dimensions();
        let mut frame = base.clone();

        if overlay.is_strip_mode {
            if let Some(ref native_bgra) = overlay.strip_native_bgra {
                Self::blend_premul_bgra_over_rgb(&mut frame, native_bgra);
            } else if let Some((uuid, fw, fh, rgba)) = last_strip_frame {
                let uuid_ok = uuid.is_empty()
                    || overlay.strip_action_uuid.as_deref() == Some(uuid.as_str());
                if uuid_ok {
                    if let Some(comp) = Self::composite_rgba_over_touch_backdrop_xy(
                        rgba,
                        *fw,
                        *fh,
                        tw,
                        th,
                        Some(&frame),
                        0,
                        0,
                    ) {
                        frame = comp;
                    }
                }
            }
            return frame;
        }

        if overlay.dial_uuids.is_empty() {
            if let Some(ref title_bgra) = overlay.strip_title_bgra {
                Self::blend_premul_bgra_over_rgb(&mut frame, title_bgra);
            }
            return frame;
        }

        let slots = dial_count.max(1);
        let slot_w = tw / (slots as u32);
        for i in 0..slots {
            let x_pos = (i as u32) * slot_w;
            let live_match = overlay.dial_live_frames.get(&i).filter(|live| {
                overlay.dial_uuids.get(&i).is_some_and(|cur_uuid| {
                    live.action_uuid.is_empty() || &live.action_uuid == cur_uuid
                })
            });

            if let Some(live) = live_match {
                if let Some(bg) = overlay.dial_bgs.get(&i) {
                    let max_x = (x_pos + slot_w).min(tw);
                    for y in 0..th {
                        for x in x_pos..max_x {
                            frame.put_pixel(x, y, Rgb(*bg));
                        }
                    }
                }
                Self::blend_straight_rgba_over_rgb_xy(&mut frame, &live.rgba, slot_w, th, x_pos, 0);
                if let Some(ref lbl_bgra) = live.label_overlay {
                    Self::blend_premul_bgra_over_rgb_xy(&mut frame, lbl_bgra, slot_w, th, x_pos, 0);
                }
            } else if let Some(ref static_bgra) = overlay.dial_static_bgra.get(&i) {
                Self::blend_premul_bgra_over_rgb_xy(&mut frame, static_bgra, slot_w, th, x_pos, 0);
            }
        }

        frame
    }

    /// Synchronizes the Stream Deck + / + XL touchscreen strip, supporting animated GIF/WebP/APNG
    /// wallpapers seamlessly underneath panoramic Touch Strip actions (e.g., TouchPulse),
    /// per-dial actions (static, native Cairo, and live `SetFrame`), or an empty strip.
    fn sync_touchscreen_strip(
        &self,
        dev_path: &Path,
        dev_arc: &Arc<dyn DeckDevice>,
        device_key: &str,
        kind: DeviceKind,
        profile: &Profile,
    ) {
        let Some((tw, th)) = kind.touchscreen_size() else {
            return;
        };
        let touch_anim_id = format!("touch_{}", dev_path.display());

        // Always keep animated-wallpaper overlay state fresh (panoramic Touch Strip & per-dial layers)
        self.refresh_touch_anim_overlays(dev_path, device_key, kind, profile);

        let touch_app = profile
            .current_page()
            .and_then(|p| p.touchscreen_action.as_ref())
            .map(|a| a.active_appearance());
        let touch_gif_path = touch_app
            .and_then(|a| a.icon_path.as_deref())
            .filter(|p| GifAnimation::may_be_animated(p) && Path::new(p).exists());
        let strip_bg = touch_app
            .and_then(|a| a.bg_color.as_deref())
            .and_then(parse_hex_rgb_u8);

        if let Some(path) = touch_gif_path {
            let file_sig = Self::wallpaper_cache_key(path, tw, th)
                .unwrap_or_else(|| path.to_string());
            let anim_key = format!("{file_sig}|bg={strip_bg:?}");

            let already_running = {
                let anim_lock = self.active_animations.lock().unwrap();
                anim_lock
                    .get(&touch_anim_id)
                    .map(|(k, stop)| k == &anim_key && !stop.load(Ordering::SeqCst))
                    .unwrap_or(false)
            };
            if already_running {
                // Existing thread automatically picks up updated overlays via `touch_anim.rev`
                return;
            }

            if GifAnimation::is_animated_media(path) {
                if let Some(anim) = GifAnimation::load_touchscreen_rgb_frames(path, kind, strip_bg) {
                    let stop_flag = Arc::new(AtomicBool::new(false));
                    {
                        let mut anim_lock = self.active_animations.lock().unwrap();
                        if let Some((_, old_stop)) = anim_lock.remove(&touch_anim_id) {
                            old_stop.store(true, Ordering::SeqCst);
                        }
                        anim_lock.insert(touch_anim_id.clone(), (anim_key, stop_flag.clone()));
                    }

                    let dev_arc_anim = dev_arc.clone();
                    let dev_path_anim = dev_path.to_path_buf();
                    let live_backdrops_anim = self.live_backdrops.clone();
                    let suspended_anim = self.suspended.clone();
                    let branding_anim = self.branding_locked.clone();
                    let dial_count = kind.dial_count();
                    let rot_ccw = kind.touchscreen_rotation_ccw();

                    thread::spawn(move || {
                        let frame_count = anim.frames.len();
                        if frame_count == 0 {
                            return;
                        }
                        let mut frame_idx = 0usize;
                        let mut err_count: u32 = 0;
                        let mut cached_rev: u64 = u64::MAX;
                        let mut cached_jpegs: Vec<Option<Arc<Vec<u8>>>> = vec![None; frame_count];

                        while !stop_flag.load(Ordering::SeqCst) {
                            let delay_ms = anim.frames[frame_idx].1;
                            if suspended_anim.load(Ordering::SeqCst)
                                || branding_anim.load(Ordering::SeqCst)
                            {
                                sleep_interruptible(&stop_flag, Duration::from_millis(50));
                                continue;
                            }

                            let jpeg: Arc<Vec<u8>> = {
                                let snapshot = {
                                    let lock = live_backdrops_anim.lock().unwrap();
                                    if let Some(cache) = lock.get(&dev_path_anim) {
                                        let cur_rev = cache.touch_anim.rev;
                                        if cur_rev == cached_rev {
                                            if let Some(ref hit) = cached_jpegs[frame_idx] {
                                                Ok(hit.clone())
                                            } else {
                                                Err((
                                                    cur_rev,
                                                    cache.touch_anim.clone(),
                                                    cache.last_touch_strip_frame.clone(),
                                                ))
                                            }
                                        } else {
                                            Err((
                                                cur_rev,
                                                cache.touch_anim.clone(),
                                                cache.last_touch_strip_frame.clone(),
                                            ))
                                        }
                                    } else {
                                        Err((0, TouchAnimOverlayState::default(), None))
                                    }
                                };

                                match snapshot {
                                    Ok(hit) => hit,
                                    Err((cur_rev, overlay, last_strip)) => {
                                        if cur_rev != cached_rev {
                                            for slot in &mut cached_jpegs {
                                                *slot = None;
                                            }
                                            cached_rev = cur_rev;
                                        }
                                        let composited = Self::composite_touch_anim_frame(
                                            &anim.frames[frame_idx].0,
                                            dial_count,
                                            &overlay,
                                            last_strip.as_ref(),
                                        );
                                        let transformed = apply_hardware_transform(
                                            composited,
                                            rot_ccw,
                                            false,
                                            false,
                                        );
                                        let enc = Arc::new(encode_hardware_image(
                                            &transformed,
                                            KeyImageFormat::Jpeg,
                                            90,
                                        ));
                                        cached_jpegs[frame_idx] = Some(enc.clone());
                                        enc
                                    }
                                }
                            };

                            if stop_flag.load(Ordering::SeqCst) {
                                break;
                            }

                            match Self::write_touchscreen_image_direct(
                                dev_arc_anim.as_ref(),
                                kind,
                                0,
                                0,
                                tw as u16,
                                th as u16,
                                &jpeg,
                            ) {
                                Ok(()) => err_count = 0,
                                Err(e) if !stop_flag.load(Ordering::SeqCst) => {
                                    err_count += 1;
                                    if err_count == 1 || err_count % 25 == 0 {
                                        tracing::warn!(
                                            "Touchscreen GIF write failed (error #{}): {}",
                                            err_count,
                                            e
                                        );
                                    }
                                }
                                Err(_) => {}
                            }
                            frame_idx = (frame_idx + 1) % frame_count;
                            sleep_interruptible(&stop_flag, Duration::from_millis(delay_ms as u64));
                        }
                    });
                    return;
                }
            }
        }

        let mut anim_lock = self.active_animations.lock().unwrap();
        if let Some((_, stop_flag)) = anim_lock.remove(&touch_anim_id) {
            stop_flag.store(true, Ordering::SeqCst);
        }
        drop(anim_lock);

        let touch_jpeg =
            self.render_touchscreen_jpeg_for_dev(Some(dev_path), device_key, kind, profile);
        let res = Self::write_touchscreen_image_direct(
            dev_arc.as_ref(),
            kind,
            0,
            0,
            tw as u16,
            th as u16,
            &touch_jpeg,
        );
        if let Err(e) = res {
            tracing::error!(
                "Failed to write touchscreen image to {}: {}",
                dev_path.display(),
                e
            );
        }
    }

    fn get_or_render_key_label_overlay(
        &self,
        dev_path: &Path,
        key: usize,
        kw: u32,
        kh: u32,
        app: &KeyAppearance,
    ) -> Option<Arc<Vec<u8>>> {
        let sig = Self::appearance_label_sig(kw, kh, app)?;
        {
            let lock = self.live_backdrops.lock().unwrap();
            if let Some((cached_sig, bytes)) =
                lock.get(dev_path).and_then(|c| c.key_label_overlays.get(&key))
            {
                if cached_sig == &sig {
                    return Some(bytes.clone());
                }
            }
        }
        let rendered = Arc::new(Self::render_key_label_overlay_bgra(kw, kh, app)?);
        let mut lock = self.live_backdrops.lock().unwrap();
        lock.entry(dev_path.to_path_buf())
            .or_default()
            .key_label_overlays
            .insert(key, (sig, rendered.clone()));
        Some(rendered)
    }

    fn get_or_render_dial_label_overlay(
        &self,
        dev_path: &Path,
        dial_idx: usize,
        slot_w: u32,
        th: u32,
        app: &KeyAppearance,
    ) -> Option<Arc<Vec<u8>>> {
        let sig = Self::appearance_label_sig(slot_w, th, app)?;
        {
            let lock = self.live_backdrops.lock().unwrap();
            if let Some((cached_sig, bytes)) = lock
                .get(dev_path)
                .and_then(|c| c.dial_label_overlays.get(&dial_idx))
            {
                if cached_sig == &sig {
                    return Some(bytes.clone());
                }
            }
        }
        let rendered = Arc::new(Self::render_dial_label_overlay_bgra(slot_w, th, app)?);
        let mut lock = self.live_backdrops.lock().unwrap();
        lock.entry(dev_path.to_path_buf())
            .or_default()
            .dial_label_overlays
            .insert(dial_idx, (sig, rendered.clone()));
        Some(rendered)
    }

    fn hash_live_key_frame(
        kind: DeviceKind,
        rgba: &[u8],
        width: u32,
        height: u32,
        custom_bg: Option<[u8; 3]>,
        label_sig: Option<&str>,
    ) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (kind as u8).hash(&mut h);
        width.hash(&mut h);
        height.hash(&mut h);
        custom_bg.hash(&mut h);
        label_sig.hash(&mut h);
        rgba.hash(&mut h);
        h.finish()
    }

    fn get_or_encode_live_key_frame(
        &self,
        dev_path: &Path,
        kind: DeviceKind,
        key: usize,
        kw: u32,
        kh: u32,
        rgba: &[u8],
        width: u32,
        height: u32,
        custom_bg: Option<[u8; 3]>,
        appearance: Option<&KeyAppearance>,
    ) -> Option<Arc<Vec<u8>>> {
        let label_sig = appearance.and_then(|app| Self::appearance_label_sig(kw, kh, app));
        let (page_wp_tile, wp_sig_part) = if custom_bg.is_none() {
            let lock = self.live_backdrops.lock().unwrap();
            lock.get(dev_path)
                .map(|c| (c.page_wp_static.clone(), c.page_wp_sig.clone()))
                .unwrap_or((None, String::new()))
        } else {
            (None, String::new())
        };
        let combined_sig = if wp_sig_part.is_empty() {
            label_sig
        } else {
            Some(format!(
                "{}|wp:{wp_sig_part}:k{key}",
                label_sig.as_deref().unwrap_or("")
            ))
        };
        let frame_hash = Self::hash_live_key_frame(
            kind,
            rgba,
            width,
            height,
            custom_bg,
            combined_sig.as_deref(),
        );
        {
            let lock = self.live_backdrops.lock().unwrap();
            if let Some(cached) = lock
                .get(dev_path)
                .and_then(|c| c.encoded_key_frames.get(&frame_hash))
            {
                return Some(cached.clone());
            }
        }
        let tile_ref = page_wp_tile.as_ref().and_then(|wp| wp.keys.get(key));
        let mut rgb = Self::composite_rgba_over_key_backdrop(
            rgba, width, height, kw, kh, custom_bg, tile_ref,
        )?;
        if let Some(app) = appearance {
            if let Some(overlay) = self.get_or_render_key_label_overlay(dev_path, key, kw, kh, app)
            {
                Self::blend_premul_bgra_over_rgb(&mut rgb, &overlay);
            }
        }
        let (rot_ccw, flip_x, flip_y) = kind.key_image_transform();
        let transformed = apply_hardware_transform(rgb, rot_ccw, flip_x, flip_y);
        let encoded = Arc::new(encode_hardware_image(
            &transformed,
            kind.key_image_format(),
            84,
        ));
        {
            let mut lock = self.live_backdrops.lock().unwrap();
            let cache = lock.entry(dev_path.to_path_buf()).or_default();
            if cache.encoded_key_frames.len() >= 192 {
                cache.encoded_key_frames.clear();
            }
            cache.encoded_key_frames.insert(frame_hash, encoded.clone());
        }
        Some(encoded)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_live_frame_blocking(
        &self,
        dev_path: &Path,
        kind: DeviceKind,
        slot: &str,
        rgba: &[u8],
        width: u32,
        height: u32,
        region: Option<(u16, u16)>,
        action_uuid: Option<&str>,
        appearance: Option<&KeyAppearance>,
    ) {
        if !kind.is_visual() || self.is_suspended() || self.is_branding_locked() {
            return;
        }
        let Ok(dev_arc) = self.get_or_open_device(dev_path) else {
            return;
        };

        if let Some(key_str) = slot.strip_prefix("key_") {
            if let Ok(key) = key_str.parse::<usize>() {
                if key >= kind.total_keys() {
                    return;
                }
                let Some((kw, kh)) = kind.key_image_size() else {
                    return;
                };
                let key_anim_id = format!("key_{}_{}", dev_path.display(), key);
                // Always cache the latest live key RGBA so single-key Appearance resyncs keep live artwork
                {
                    let mut lock = self.live_backdrops.lock().unwrap();
                    let entry = lock.entry(dev_path.to_path_buf()).or_default();
                    entry.last_key_frames.insert(
                        key,
                        (
                            action_uuid.unwrap_or("").to_string(),
                            width,
                            height,
                            Arc::new(rgba.to_vec()),
                        ),
                    );
                }
                let custom_bg = appearance
                    .and_then(|a| a.bg_color.as_deref())
                    .and_then(parse_hex_rgb_u8)
                    .or_else(|| {
                        self.live_backdrops
                            .lock()
                            .unwrap()
                            .get(dev_path)
                            .and_then(|c| c.key_bgs.get(&key).copied())
                    });
                // If an animated Page Wallpaper owns this key (no explicit bg_color override),
                // feed the live SetFrame into `page_wp_anim.key_live_frames` so it composites cleanly
                // over every animated wallpaper frame in lockstep.
                if custom_bg.is_none() && self.is_page_wp_anim_active(dev_path) {
                    let is_occluded = self
                        .live_backdrops
                        .lock()
                        .unwrap()
                        .get(dev_path)
                        .map(|c| c.page_wp_anim.occluded_keys.contains(&key))
                        .unwrap_or(false);
                    if !is_occluded {
                        {
                            let mut anim_lock = self.active_animations.lock().unwrap();
                            if let Some((_, stop_flag)) = anim_lock.remove(&key_anim_id) {
                                stop_flag.store(true, Ordering::SeqCst);
                            }
                            self.live_key_marquee_bases.lock().unwrap().remove(&key_anim_id);
                        }
                        let key_label_overlay = appearance.and_then(|app| {
                            self.get_or_render_key_label_overlay(dev_path, key, kw, kh, app)
                        });
                        if let Some(resized_rgba) = Self::resize_rgba_if_needed(rgba, width, height, kw, kh) {
                            let mut lock = self.live_backdrops.lock().unwrap();
                            let entry = lock.entry(dev_path.to_path_buf()).or_default();
                            entry.page_wp_anim.key_live_frames.insert(
                                key,
                                CachedLiveKeyFrame {
                                    action_uuid: action_uuid.unwrap_or("").to_string(),
                                    rgba: Arc::new(resized_rgba.into_owned()),
                                    label_overlay: key_label_overlay,
                                },
                            );
                            entry.page_wp_anim.rev = entry.page_wp_anim.rev.wrapping_add(1);
                        }
                        return;
                    }
                }

                // If this live SetFrame key has visible Appearance labels, check for horizontal
                // overflow and drive smooth hardware marquee scrolling (updating the shared base
                // artwork in place so live color/state changes never reset the scroll position).
                if let Some(app) = appearance.filter(|a| a.has_any_visible_label()) {
                    let page_wp_tile = if custom_bg.is_none() {
                        self.live_backdrops
                            .lock()
                            .unwrap()
                            .get(dev_path)
                            .and_then(|c| c.page_wp_static.clone())
                    } else {
                        None
                    };
                    let tile_ref = page_wp_tile.as_ref().and_then(|wp| wp.keys.get(key));
                    if let Some(rgb) = Self::composite_rgba_over_key_backdrop(
                        rgba, width, height, kw, kh, custom_bg, tile_ref,
                    ) {
                        let base_bgra = Self::rgb_image_to_cairo_rgb24(&rgb);
                        let kstride = (kw * 4) as i32;
                        let (encoded_0, overflows) = Self::composite_key_frame(
                            kind,
                            kw,
                            kh,
                            kstride,
                            &base_bgra,
                            Some(app),
                            true,
                            0.0,
                            true,
                        );
                        if overflows {
                            let label_sig = Self::appearance_label_sig(kw, kh, app).unwrap_or_default();
                            let live_marquee_sig = format!("live_marquee:{label_sig}");
                            let mut anim_lock = self.active_animations.lock().unwrap();
                            let existing_same = anim_lock
                                .get(&key_anim_id)
                                .map(|(sig, stop)| sig == &live_marquee_sig && !stop.load(Ordering::SeqCst))
                                .unwrap_or(false);
                            if existing_same {
                                let shared = self
                                    .live_key_marquee_bases
                                    .lock()
                                    .unwrap()
                                    .get(&key_anim_id)
                                    .cloned();
                                if let Some(shared_base) = shared {
                                    drop(anim_lock);
                                    let mut guard = shared_base.lock().unwrap();
                                    guard.0 = guard.0.wrapping_add(1);
                                    guard.1 = base_bgra;
                                    return;
                                }
                            }
                            if let Some((_, stop_flag)) = anim_lock.remove(&key_anim_id) {
                                stop_flag.store(true, Ordering::SeqCst);
                            }
                            let stop_flag = Arc::new(AtomicBool::new(false));
                            let shared_base = Arc::new(Mutex::new((0u64, base_bgra)));
                            self.live_key_marquee_bases
                                .lock()
                                .unwrap()
                                .insert(key_anim_id.clone(), shared_base.clone());
                            anim_lock.insert(key_anim_id, (live_marquee_sig, stop_flag.clone()));
                            drop(anim_lock);

                            if let Err(e) = Self::write_key_image_direct(dev_arc.as_ref(), kind, key, &encoded_0) {
                                tracing::debug!("Live marquee initial write failed for key {}: {}", key, e);
                            }
                            Self::spawn_live_key_marquee_worker(
                                dev_arc.clone(),
                                kind,
                                key,
                                kw,
                                kh,
                                kstride,
                                shared_base,
                                app.clone(),
                                true,
                                stop_flag,
                            );
                            return;
                        } else {
                            let mut anim_lock = self.active_animations.lock().unwrap();
                            if let Some((_, stop_flag)) = anim_lock.remove(&key_anim_id) {
                                stop_flag.store(true, Ordering::SeqCst);
                            }
                            self.live_key_marquee_bases.lock().unwrap().remove(&key_anim_id);
                            drop(anim_lock);
                            if let Err(e) = Self::write_key_image_direct(dev_arc.as_ref(), kind, key, &encoded_0) {
                                tracing::debug!("Live frame write failed for key {} on {}: {}", key, dev_path.display(), e);
                            }
                            return;
                        }
                    }
                }

                // Cancel any legacy GIF/marquee worker on this key only if one exists
                {
                    let mut anim_lock = self.active_animations.lock().unwrap();
                    if !anim_lock.is_empty() {
                        if let Some((_, stop_flag)) = anim_lock.remove(&key_anim_id) {
                            stop_flag.store(true, Ordering::SeqCst);
                        }
                        self.live_key_marquee_bases.lock().unwrap().remove(&key_anim_id);
                    }
                }
                let Some(encoded) = self.get_or_encode_live_key_frame(
                    dev_path,
                    kind,
                    key,
                    kw,
                    kh,
                    rgba,
                    width,
                    height,
                    custom_bg,
                    appearance,
                ) else {
                    return;
                };
                if let Err(e) = Self::write_key_image_direct(dev_arc.as_ref(), kind, key, &encoded) {
                    tracing::debug!("Live frame write failed for key {} on {}: {}", key, dev_path.display(), e);
                }
            }
        } else if let Some(dial_str) = slot.strip_prefix("dial_") {
            if let Ok(dial_idx) = dial_str.parse::<usize>() {
                let dial_count = kind.dial_count();
                let Some((tw, th)) = kind.touchscreen_size() else {
                    return;
                };
                if dial_count == 0 || dial_idx >= dial_count {
                    return;
                }
                let slot_w = tw / (dial_count as u32);
                let x_pos = (dial_idx as u32) * slot_w;
                let label_sig = appearance.and_then(|app| Self::appearance_label_sig(slot_w, th, app));
                let dial_label_overlay = appearance.and_then(|app| {
                    self.get_or_render_dial_label_overlay(dev_path, dial_idx, slot_w, th, app)
                });
                if let Some(resized_rgba) = Self::resize_rgba_if_needed(rgba, width, height, slot_w, th) {
                    let mut lock = self.live_backdrops.lock().unwrap();
                    let entry = lock.entry(dev_path.to_path_buf()).or_default();
                    entry.touch_anim.dial_live_frames.insert(
                        dial_idx,
                        CachedLiveDialFrame {
                            action_uuid: action_uuid.unwrap_or("").to_string(),
                            rgba: Arc::new(resized_rgba.into_owned()),
                            label_overlay: dial_label_overlay.clone(),
                        },
                    );
                    entry.touch_anim.rev = entry.touch_anim.rev.wrapping_add(1);
                }
                if self.is_touch_anim_active(dev_path) {
                    // Animated Touch Strip wallpaper loop composites this live dial on its next tick.
                    return;
                }
                let dial_hash = Self::hash_live_key_frame(
                    kind,
                    rgba,
                    width,
                    height,
                    Some([(dial_idx & 0xFF) as u8, 0, 0]),
                    label_sig.as_deref(),
                );
                let (touch_backdrop, cached_encoded) = {
                    let lock = self.live_backdrops.lock().unwrap();
                    if let Some(c) = lock.get(dev_path) {
                        (
                            c.touch_strip_rgb.clone(),
                            c.encoded_dial_frames.get(&dial_hash).cloned(),
                        )
                    } else {
                        (None, None)
                    }
                };
                let encoded = if let Some(cached) = cached_encoded {
                    cached
                } else {
                    let Some(mut rgb) = Self::composite_rgba_over_touch_backdrop(
                        rgba,
                        width,
                        height,
                        slot_w,
                        th,
                        touch_backdrop.as_deref(),
                        x_pos,
                    ) else {
                        return;
                    };
                    if let Some(overlay) = dial_label_overlay {
                        Self::blend_premul_bgra_over_rgb(&mut rgb, &overlay);
                    }
                    let transformed =
                        apply_hardware_transform(rgb, kind.touchscreen_rotation_ccw(), false, false);
                    let enc = Arc::new(encode_hardware_image(&transformed, KeyImageFormat::Jpeg, 86));
                    let mut lock = self.live_backdrops.lock().unwrap();
                    let cache = lock.entry(dev_path.to_path_buf()).or_default();
                    if cache.encoded_dial_frames.len() >= 128 {
                        cache.encoded_dial_frames.clear();
                    }
                    cache.encoded_dial_frames.insert(dial_hash, enc.clone());
                    enc
                };
                if let Err(e) = Self::write_touchscreen_image_direct(
                    dev_arc.as_ref(),
                    kind,
                    x_pos as u16,
                    0,
                    slot_w as u16,
                    th as u16,
                    &encoded,
                ) {
                    tracing::debug!(
                        "Live frame write failed for dial {} on {}: {}",
                        dial_idx,
                        dev_path.display(),
                        e
                    );
                }
            }
        } else if slot == "touchscreen" {
            let Some((tw, th)) = kind.touchscreen_size() else {
                return;
            };

            let (dst_x, dst_y, dst_w, dst_h, is_full_strip) = match region {
                Some((rx, ry)) => {
                    let rx32 = (rx as u32).min(tw.saturating_sub(1));
                    let ry32 = (ry as u32).min(th.saturating_sub(1));
                    let rw = width.min(tw - rx32);
                    let rh = height.min(th - ry32);
                    if rw == 0 || rh == 0 {
                        return;
                    }
                    (rx32, ry32, rw, rh, rx32 == 0 && ry32 == 0 && rw == tw && rh == th)
                }
                None => (0, 0, tw, th, true),
            };

            let strip_tag = Some([
                (dst_x & 0xFF) as u8,
                ((dst_x >> 8) & 0xFF) as u8,
                (dst_y & 0xFF) as u8,
            ]);
            let region_sig = format!("strip:{dst_x},{dst_y},{dst_w}x{dst_h}");
            let strip_hash = Self::hash_live_key_frame(
                kind,
                rgba,
                width,
                height,
                strip_tag,
                Some(&region_sig),
            );

            let (touch_backdrop, cached_encoded) = {
                let mut lock = self.live_backdrops.lock().unwrap();
                let entry = lock.entry(dev_path.to_path_buf()).or_default();
                if is_full_strip {
                    let uuid_s = action_uuid.unwrap_or("").to_string();
                    entry.last_touch_strip_frame =
                        Some((uuid_s, width, height, Arc::new(rgba.to_vec())));
                } else {
                    if entry.last_touch_strip_frame.is_none() {
                        let uuid_s = action_uuid.unwrap_or("").to_string();
                        entry.last_touch_strip_frame = Some((
                            uuid_s,
                            tw,
                            th,
                            Arc::new(vec![0u8; (tw as usize) * (th as usize) * 4]),
                        ));
                    }
                    if let Some((_, cw, ch, ref mut cached_rgba)) = entry.last_touch_strip_frame {
                        if cw == tw && ch == th && width == dst_w && height == dst_h {
                            let buf = Arc::make_mut(cached_rgba);
                            for row in 0..dst_h {
                                let src_off = (row * dst_w * 4) as usize;
                                let dst_off = (((dst_y + row) * tw + dst_x) * 4) as usize;
                                let len = (dst_w * 4) as usize;
                                if src_off + len <= rgba.len() && dst_off + len <= buf.len() {
                                    buf[dst_off..dst_off + len]
                                        .copy_from_slice(&rgba[src_off..src_off + len]);
                                }
                            }
                        }
                    }
                }
                entry.touch_anim.rev = entry.touch_anim.rev.wrapping_add(1);
                (
                    entry.touch_strip_rgb.clone(),
                    entry.encoded_touch_strip_frames.get(&strip_hash).cloned(),
                )
            };

            if self.is_touch_anim_active(dev_path) {
                // Animated Touch Strip wallpaper loop composites `last_touch_strip_frame` on its next tick.
                return;
            }

            let encoded = if let Some(cached) = cached_encoded {
                cached
            } else {
                let Some(rgb) = Self::composite_rgba_over_touch_backdrop_xy(
                    rgba,
                    width,
                    height,
                    dst_w,
                    dst_h,
                    touch_backdrop.as_deref(),
                    dst_x,
                    dst_y,
                ) else {
                    return;
                };
                let transformed =
                    apply_hardware_transform(rgb, kind.touchscreen_rotation_ccw(), false, false);
                let enc = Arc::new(encode_hardware_image(&transformed, KeyImageFormat::Jpeg, 86));
                let mut lock = self.live_backdrops.lock().unwrap();
                let cache = lock.entry(dev_path.to_path_buf()).or_default();
                if cache.encoded_touch_strip_frames.len() >= 64 {
                    cache.encoded_touch_strip_frames.clear();
                }
                cache.encoded_touch_strip_frames.insert(strip_hash, enc.clone());
                enc
            };

            if let Err(e) = Self::write_touchscreen_image_direct(
                dev_arc.as_ref(),
                kind,
                dst_x as u16,
                dst_y as u16,
                dst_w as u16,
                dst_h as u16,
                &encoded,
            ) {
                tracing::debug!(
                    "Live frame write failed for touch strip on {}: {}",
                    dev_path.display(),
                    e
                );
            }
        }
    }

    fn sync_single_slot_blocking(&self, dev_path: &Path, device_key: &str, kind: DeviceKind, profile: &Profile, slot: &str) {
        if !kind.is_visual() || self.is_suspended() || self.is_branding_locked() {
            return;
        }
        self.refresh_live_backdrops(dev_path, kind, profile);
        let Ok(dev_arc) = self.get_or_open_device(dev_path) else {
            return;
        };

        if let Some(key_str) = slot.strip_prefix("key_") {
            if let Ok(key) = key_str.parse::<usize>() {
                if key >= kind.total_keys() {
                    return;
                }
                let page = match profile.current_page() {
                    Some(p) => p,
                    None => return,
                };
                let action = page.keys.get(&key);
                let appearance = action.map(|a| a.active_appearance());
                let icon_name = action
                    .and_then(|a| a.parameters.get("icon_name"))
                    .map(|s| s.as_str());
                let is_active = action.is_some();
                let native_host = self.get_native_host();

                let has_explicit_key_bg = appearance
                    .and_then(|a| a.bg_color.as_deref())
                    .and_then(parse_hex_rgb_u8)
                    .is_some();
                let key_has_own_gif = appearance
                    .and_then(|a| a.icon_path.as_deref())
                    .filter(|p| GifAnimation::may_be_animated(p) && Path::new(p).exists())
                    .is_some_and(GifAnimation::is_animated_media);

                if self.is_page_wp_anim_active(dev_path) {
                    if !has_explicit_key_bg && !key_has_own_gif {
                        let new_overlay = if is_active {
                            Self::render_key_transparent_overlay_bgra(
                                device_key,
                                kind,
                                key,
                                action,
                                appearance,
                                icon_name,
                                native_host.as_ref(),
                            )
                            .map(Arc::new)
                        } else {
                            None
                        };
                        let mut lb = self.live_backdrops.lock().unwrap();
                        let cache = lb.entry(dev_path.to_path_buf()).or_default();
                        cache.page_wp_anim.occluded_keys.remove(&key);
                        if let Some(ov) = new_overlay {
                            cache.page_wp_anim.key_overlays_bgra.insert(key, ov);
                        } else {
                            cache.page_wp_anim.key_overlays_bgra.remove(&key);
                        }
                        if !is_active {
                            cache.page_wp_anim.key_live_frames.remove(&key);
                        }
                        cache.page_wp_anim.rev = cache.page_wp_anim.rev.wrapping_add(1);
                        return;
                    } else {
                        let mut lb = self.live_backdrops.lock().unwrap();
                        let cache = lb.entry(dev_path.to_path_buf()).or_default();
                        cache.page_wp_anim.occluded_keys.insert(key);
                        cache.page_wp_anim.key_overlays_bgra.remove(&key);
                        cache.page_wp_anim.key_live_frames.remove(&key);
                        cache.page_wp_anim.rev = cache.page_wp_anim.rev.wrapping_add(1);
                    }
                }

                let static_page_wp = self
                    .live_backdrops
                    .lock()
                    .unwrap()
                    .get(dev_path)
                    .and_then(|c| c.page_wp_static.clone());
                let page_tile = static_page_wp.as_ref().and_then(|wp| wp.keys.get(key));

                // If this key has a cached live SetFrame matching its current action UUID (and no
                // custom icon override), rebuild the base layer from that live frame so editing
                // Appearance labels/colors preserves the live artwork instead of flashing a sidebar icon.
                let cached_live_base = action.and_then(|act| {
                    if act.active_appearance().custom_icon_override {
                        return None;
                    }
                    let (kw, kh) = kind.key_image_size()?;
                    let (luuid, lw, lh, lrgba) = self
                        .live_backdrops
                        .lock()
                        .unwrap()
                        .get(dev_path)
                        .and_then(|c| c.last_key_frames.get(&key).cloned())?;
                    if !luuid.is_empty() && luuid != act.uuid {
                        return None;
                    }
                    let custom_bg = appearance
                        .and_then(|a| a.bg_color.as_deref())
                        .and_then(parse_hex_rgb_u8);
                    let tile = if custom_bg.is_none() { page_tile } else { None };
                    let rgb = Self::composite_rgba_over_key_backdrop(
                        &lrgba, lw, lh, kw, kh, custom_bg, tile,
                    )?;
                    Some((kw, kh, (kw * 4) as i32, Self::rgb_image_to_cairo_rgb24(&rgb)))
                });

                let Some((kw, kh, kstride, base_data)) = cached_live_base.or_else(|| {
                    Self::render_key_base_layer(
                        device_key,
                        kind,
                        key,
                        appearance,
                        icon_name,
                        is_active,
                        native_host.as_ref(),
                        page_tile,
                    )
                }) else {
                    return;
                };
                let allow_custom_title = action
                    .map(|a| {
                        native_host
                            .as_ref()
                            .map(|h| {
                                h.is_title_editable(
                                    &a.plugin_id,
                                    &a.action_id,
                                    crate::native_sdk::SlotSurface::Key,
                                )
                            })
                            .unwrap_or(true)
                    })
                    .unwrap_or(true);
                let (encoded_0, overflows) = Self::composite_key_frame(
                    kind,
                    kw,
                    kh,
                    kstride,
                    &base_data,
                    appearance,
                    is_active,
                    0.0,
                    allow_custom_title,
                );

                let key_anim_id = format!("key_{}_{}", dev_path.display(), key);
                let mut anim_lock = self.active_animations.lock().unwrap();
                if overflows {
                    if let Some(app) = appearance {
                        let base_hash = Self::hash_base_pixels_fnv1a(&base_data);
                        let marquee_sig = format!(
                            "marquee:{:?}:{:?}:{:?}:{:?}:{:?}:{}:{:016x}",
                            app.resolved_slot(TextVerticalAlign::Top),
                            app.resolved_slot(TextVerticalAlign::Center),
                            app.resolved_slot(TextVerticalAlign::Bottom),
                            app.bg_color,
                            app.icon_path,
                            app.icon_scale,
                            base_hash
                        );
                        let already_running = anim_lock
                            .get(&key_anim_id)
                            .map(|(sig, _)| sig == &marquee_sig)
                            .unwrap_or(false);
                        if already_running {
                            return;
                        }
                        if let Some((_, stop_flag)) = anim_lock.remove(&key_anim_id) {
                            stop_flag.store(true, Ordering::SeqCst);
                        }
                        let stop_flag = Arc::new(AtomicBool::new(false));
                        anim_lock.insert(key_anim_id.clone(), (marquee_sig, stop_flag.clone()));
                        drop(anim_lock);

                        if let Err(e) = Self::write_key_image_direct(dev_arc.as_ref(), kind, key, &encoded_0) {
                            tracing::warn!("Marquee initial write failed for key {}: {}", key, e);
                        }
                        Self::spawn_key_marquee_worker(
                            dev_arc.clone(),
                            kind,
                            key,
                            kw,
                            kh,
                            kstride,
                            base_data,
                            app.clone(),
                            allow_custom_title,
                            stop_flag,
                        );
                        return;
                    }
                }
                if let Some((_, stop_flag)) = anim_lock.remove(&key_anim_id) {
                    stop_flag.store(true, Ordering::SeqCst);
                }
                drop(anim_lock);

                if let Err(e) = Self::write_key_image_direct(dev_arc.as_ref(), kind, key, &encoded_0) {
                    tracing::warn!(
                        "Failed to update key {} on {}: {}",
                        key,
                        dev_path.display(),
                        e
                    );
                }
            }
        } else if let Some(dial_str) = slot.strip_prefix("dial_") {
            if profile
                .current_page()
                .is_some_and(|p| p.has_touch_strip_action())
            {
                return;
            }
            if let Ok(dial_idx) = dial_str.parse::<usize>() {
                if self.is_touch_anim_active(dev_path) {
                    self.refresh_single_dial_anim_overlay(
                        dev_path, device_key, kind, profile, dial_idx,
                    );
                    return;
                }
                if let Some((x_pos, y_pos, seg_w, seg_h, seg_jpeg)) =
                    self.render_touchscreen_segment_jpeg(device_key, kind, profile, dial_idx)
                {
                    if let Err(e) = Self::write_touchscreen_image_direct(
                        dev_arc.as_ref(),
                        kind,
                        x_pos,
                        y_pos,
                        seg_w,
                        seg_h,
                        &seg_jpeg,
                    ) {
                        tracing::warn!(
                            "Failed to update touchscreen dial {} on {}: {}",
                            dial_idx,
                            dev_path.display(),
                            e
                        );
                    }
                    return;
                }
            }
            if let Some((tw, th)) = kind.touchscreen_size() {
                let touch_jpeg =
                    self.render_touchscreen_jpeg_for_dev(Some(dev_path), device_key, kind, profile);
                if let Err(e) = Self::write_touchscreen_image_direct(
                    dev_arc.as_ref(),
                    kind,
                    0,
                    0,
                    tw as u16,
                    th as u16,
                    &touch_jpeg,
                ) {
                    tracing::warn!(
                        "Failed to update touchscreen on {}: {}",
                        dev_path.display(),
                        e
                    );
                }
            }
        } else if slot == "touchscreen" {
            let page_wp_owns_touch = self.is_page_wp_anim_active(dev_path)
                && profile
                    .current_page()
                    .is_some_and(|p| p.uses_page_wallpaper_on_touch_strip(kind));
            if page_wp_owns_touch {
                self.refresh_touch_anim_overlays(dev_path, device_key, kind, profile);
            } else {
                self.sync_touchscreen_strip(dev_path, &dev_arc, device_key, kind, profile);
            }
        }
    }

    /// Spawn background listener thread polling USB HID input reports for a connected Stream Deck.
    /// Supports simultaneous listeners across ALL connected decks (only replaces an existing listener
    /// for the same `dev_path`).
    pub fn start_listener<F>(&self, dev_path: PathBuf, kind: DeviceKind, callback: F)
    where
        F: Fn(HardwareEvent) + Send + 'static,
    {
        // Stop any previous listener for THIS specific device only (other decks remain active!)
        if let Some(old_stop) = self.listener_stops.lock().unwrap().remove(&dev_path) {
            old_stop.store(true, Ordering::SeqCst);
        }

        let dev_arc = match self.get_or_open_device(&dev_path) {
            Ok(d) => d,
            Err(e) => {
                tracing::error!(
                    "Failed to open {} for hardware input listening: {e}",
                    dev_path.display()
                );
                return;
            }
        };

        let stop_flag = Arc::new(AtomicBool::new(false));
        let suspended_flag = self.suspended.clone();
        self.listener_stops
            .lock()
            .unwrap()
            .insert(dev_path.clone(), stop_flag.clone());

        thread::spawn(move || {
            let key_count = kind.total_keys();
            let dial_count = kind.dial_count();
            let touch_key_count = kind.touch_key_count();

            let mut prev_keys = vec![false; key_count];
            let mut prev_touch_keys = vec![false; touch_key_count];
            let mut prev_dial_press = vec![false; dial_count];
            let mut buf = [0u8; HID_INPUT_REPORT_BUF_LEN];
            let mut consecutive_errors: u32 = 0;

            tracing::info!(
                "Started USB HID listener for {} ({}) [keys={}, dials={}]",
                kind.name(),
                dev_path.display(),
                key_count,
                dial_count
            );

            while !stop_flag.load(Ordering::SeqCst) && !suspended_flag.load(Ordering::SeqCst) {
                let read_res = dev_arc.read_input_report(&mut buf);

                match read_res {
                    Ok(0) => {
                        consecutive_errors = 0;
                        // Sleep OUTSIDE the device mutex so writes & brightness updates acquire immediately.
                        // Skip extra sleep when transport already waited on an internal timeout (NetworkDeck).
                        if !dev_arc.is_blocking_read() {
                            sleep_interruptible(&stop_flag, Duration::from_millis(5));
                        }
                    }
                    Ok(n) if n >= 2 && buf[0] == 0x01 => {
                        consecutive_errors = 0;
                        match kind {
                        DeviceKind::StreamDeckOriginal => {
                            for i in 0..key_count {
                                let hw_idx = convert_original_key_index(i);
                                if 1 + hw_idx < n {
                                    let is_down = buf[1 + hw_idx] != 0;
                                    if is_down && !prev_keys[i] {
                                        callback(HardwareEvent::KeyDown { key_index: i });
                                    } else if !is_down && prev_keys[i] {
                                        callback(HardwareEvent::KeyUp { key_index: i });
                                    }
                                    prev_keys[i] = is_down;
                                }
                            }
                        }
                        DeviceKind::StreamDeckMini => {
                            for i in 0..key_count {
                                if 1 + i < n {
                                    let is_down = buf[1 + i] != 0;
                                    if is_down && !prev_keys[i] {
                                        callback(HardwareEvent::KeyDown { key_index: i });
                                    } else if !is_down && prev_keys[i] {
                                        callback(HardwareEvent::KeyUp { key_index: i });
                                    }
                                    prev_keys[i] = is_down;
                                }
                            }
                        }
                        DeviceKind::StreamDeckMK2
                        | DeviceKind::StreamDeckXL
                        | DeviceKind::StreamDeckPedal => {
                            for i in 0..key_count {
                                if 4 + i < n {
                                    let is_down = buf[4 + i] != 0;
                                    if is_down && !prev_keys[i] {
                                        callback(HardwareEvent::KeyDown { key_index: i });
                                    } else if !is_down && prev_keys[i] {
                                        callback(HardwareEvent::KeyUp { key_index: i });
                                    }
                                    prev_keys[i] = is_down;
                                }
                            }
                        }
                        DeviceKind::StreamDeckNeo => {
                            for i in 0..key_count {
                                if 4 + i < n {
                                    let is_down = buf[4 + i] != 0;
                                    if is_down && !prev_keys[i] {
                                        callback(HardwareEvent::KeyDown { key_index: i });
                                    } else if !is_down && prev_keys[i] {
                                        callback(HardwareEvent::KeyUp { key_index: i });
                                    }
                                    prev_keys[i] = is_down;
                                }
                            }
                            // 2 hardware capacitive touch points flanking Info Bar (left=prev page, right=next page)
                            for t in 0..touch_key_count {
                                let offset = 4 + key_count + t;
                                if offset < n {
                                    let is_down = buf[offset] != 0;
                                    if is_down && !prev_touch_keys[t] {
                                        callback(HardwareEvent::TouchSwipe { is_right: t == 0 });
                                    }
                                    prev_touch_keys[t] = is_down;
                                }
                            }
                        }
                        DeviceKind::StreamDeckPlus
                        | DeviceKind::StreamDeckPlusXL
                        | DeviceKind::StreamDeckStudio => {
                            if buf[1] == 0x00 {
                                // LCD Key Matrix Event
                                for i in 0..key_count {
                                    if 4 + i < n {
                                        let is_down = buf[4 + i] != 0;
                                        if is_down && !prev_keys[i] {
                                            callback(HardwareEvent::KeyDown { key_index: i });
                                        } else if !is_down && prev_keys[i] {
                                            callback(HardwareEvent::KeyUp { key_index: i });
                                        }
                                        prev_keys[i] = is_down;
                                    }
                                }
                            } else if buf[1] == 0x02 && n >= 10 && kind.has_touchscreen() {
                                // Touchscreen Event (matches StreamDeckPlus.py / StreamDeckPlusXL.py):
                                // buf[4]: 1=Short, 2=Long, 3=Drag
                                // buf[6..8]: x (LE u16), buf[8..10]: y (LE u16)
                                // buf[10..12]: x_out (LE u16), buf[12..14]: y_out (LE u16)
                                let event_type = buf[4];
                                let x = u16::from_le_bytes([buf[6], buf[7]]);
                                let y = u16::from_le_bytes([buf[8], buf[9]]);
                                if tracing::enabled!(tracing::Level::DEBUG) {
                                    let raw_hex: String = buf[..n.min(16)]
                                        .iter()
                                        .map(|b| format!("{b:02x}"))
                                        .collect::<Vec<_>>()
                                        .join(" ");
                                    tracing::debug!(
                                        "HID touch report [{}] len={} type=0x{:02x} x={} y={} raw=[{}]",
                                        kind.name(),
                                        n,
                                        event_type,
                                        x,
                                        y,
                                        raw_hex
                                    );
                                }
                                if event_type == 0x03 && n >= 14 {
                                    let x_out = u16::from_le_bytes([buf[10], buf[11]]);
                                    if x_out > x + 50 {
                                        callback(HardwareEvent::TouchSwipe { is_right: true });
                                    } else if x > x_out + 50 {
                                        callback(HardwareEvent::TouchSwipe { is_right: false });
                                    }
                                } else if event_type == 0x01 || event_type == 0x02 {
                                    let max_slot = dial_count.saturating_sub(1);
                                    let slot = ((x / 200) as usize).min(max_slot);
                                    callback(HardwareEvent::TouchTap {
                                        slot,
                                        x,
                                        y,
                                        is_long: event_type == 0x02,
                                    });
                                }
                            } else if buf[1] == 0x03 && n >= 5 + dial_count {
                                // Dial Event: buf[4] == 0x01 (Turn), 0x00 (Push/Release)
                                if buf[4] == 0x01 {
                                    for i in 0..dial_count {
                                        let raw_val = buf[5 + i];
                                        if raw_val != 0 {
                                            let delta = decode_dial_delta(raw_val);
                                            callback(HardwareEvent::DialRotate {
                                                dial_index: i,
                                                delta,
                                            });
                                        }
                                    }
                                } else if buf[4] == 0x00 {
                                    for i in 0..dial_count {
                                        let is_down = buf[5 + i] != 0;
                                        if is_down && !prev_dial_press[i] {
                                            callback(HardwareEvent::DialPress { dial_index: i });
                                        } else if !is_down && prev_dial_press[i] {
                                            callback(HardwareEvent::DialRelease { dial_index: i });
                                        }
                                        prev_dial_press[i] = is_down;
                                    }
                                }
                            }
                        }
                    }
                    }
                    Ok(_) => {
                        consecutive_errors = 0;
                    }
                    Err(e) => {
                        if stop_flag.load(Ordering::SeqCst) || suspended_flag.load(Ordering::SeqCst) {
                            break;
                        }
                        consecutive_errors += 1;
                        if consecutive_errors == 1 || consecutive_errors % 5 == 0 {
                            tracing::warn!(
                                "HID read error #{} on {}: {e}",
                                consecutive_errors,
                                dev_path.display()
                            );
                        }
                        if consecutive_errors >= 10 {
                            tracing::warn!(
                                "USB HID transport lost on {} after {} consecutive errors — requesting automatic recovery",
                                dev_path.display(),
                                consecutive_errors
                            );
                            callback(HardwareEvent::DeviceLost {
                                dev_path: dev_path.clone(),
                            });
                            break;
                        }
                        sleep_interruptible(&stop_flag, Duration::from_millis(50));
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RecordingDeck {
        /// Stores `(cmd, key_or_zero, is_last, page_num)` under one transport mutex,
        /// mirroring `Mutex<HidDevice>`'s atomic `write_packets` serialization.
        log: Mutex<Vec<(u8, u8, u8, u16)>>,
    }

    impl RecordingDeck {
        fn new() -> Self {
            Self {
                log: Mutex::new(Vec::new()),
            }
        }
    }

    impl DeckDevice for RecordingDeck {
        fn write_packets(&self, packets: &[Vec<u8>]) -> Result<(), String> {
            let mut log = self.log.lock().unwrap();
            for data in packets {
                let page = u16::from_le_bytes([data[6], data[7]]);
                log.push((data[1], data[2], data[3], page));
                // Deliberately yield inside the atomic lock to prove another thread
                // cannot interleave packets mid-transfer!
                thread::yield_now();
            }
            Ok(())
        }

        fn send_feature_report(&self, _data: &[u8]) -> Result<(), String> {
            Ok(())
        }

        fn read_input_report(&self, _buf: &mut [u8]) -> Result<usize, String> {
            Ok(0)
        }
    }

    #[test]
    fn concurrent_gen2_key_uploads_never_interleave_chunks() {
        let dev = Arc::new(RecordingDeck::new());
        let keys = [0usize, 4, 7, 31];
        let payload = vec![0xABu8; 4800]; // 5 consecutive 1024-byte HID packets per image

        thread::scope(|s| {
            for &key in &keys {
                let d = dev.clone();
                let img = payload.clone();
                s.spawn(move || {
                    for _ in 0..40 {
                        HardwareManager::write_key_image_direct(
                            d.as_ref(),
                            DeviceKind::StreamDeckXL,
                            key,
                            &img,
                        )
                        .expect("write_key_image_direct must succeed");
                    }
                });
            }
        });

        let packets = dev.log.lock().unwrap();
        assert_eq!(packets.len(), keys.len() * 40 * 5);

        // Verify every 5-packet group belongs to one key with strictly ordered pages 0..=4
        for transfer in packets.chunks_exact(5) {
            let key_id = transfer[0].1;
            for (expected_page, &(cmd, k, is_last, page)) in transfer.iter().enumerate() {
                assert_eq!(cmd, 0x07);
                assert_eq!(k, key_id, "chunks from different keys interleaved mid-transfer!");
                assert_eq!(page, expected_page as u16);
                assert_eq!(is_last, if expected_page == 4 { 1 } else { 0 });
            }
        }
    }

    #[test]
    fn live_frame_key_alpha_composites_over_custom_bg_color() {
        // 6x6 RGBA frame: transparent interior, opaque white center pixel, 50% red pixel
        let mut rgba = vec![0u8; 6 * 6 * 4];
        // Pixel (3, 3): opaque white
        let p_white = (3 * 6 + 3) * 4;
        rgba[p_white..p_white + 4].copy_from_slice(&[255, 255, 255, 255]);
        // Pixel (2, 2): ~50% alpha pure red (255, 0, 0, 128)
        let p_blend = (2 * 6 + 2) * 4;
        rgba[p_blend..p_blend + 4].copy_from_slice(&[255, 0, 0, 128]);

        // With custom blue background #1040C0
        let comp = HardwareManager::composite_rgba_over_key_bg(
            &rgba,
            6,
            6,
            6,
            6,
            Some([0x10, 0x40, 0xC0]),
        )
        .expect("composite must succeed");

        // Transparent interior pixel (3, 2) reveals custom bg color
        assert_eq!(comp.get_pixel(3, 2).0, [0x10, 0x40, 0xC0]);
        // Transparent border pixel (0, 0) gets subtle +38 edge highlight matching render_key_base_layer
        assert_eq!(comp.get_pixel(0, 0).0, [0x10 + 38, 0x40 + 38, 0xC0 + 38]);
        // Opaque foreground pixel stays pure white
        assert_eq!(comp.get_pixel(3, 3).0, [255, 255, 255]);
        // Semi-transparent red blends cleanly with blue background
        let blended = comp.get_pixel(2, 2).0;
        assert!(blended[0] > 120 && blended[2] > 80 && blended[2] < 110);

        // With no custom bg color -> transparent pixels composite cleanly to pure #000000 black
        let black = HardwareManager::composite_rgba_over_key_bg(&rgba, 6, 6, 6, 6, None)
            .expect("composite over black must succeed");
        assert_eq!(black.get_pixel(3, 2).0, [0, 0, 0]);
        assert_eq!(black.get_pixel(0, 0).0, [0, 0, 0]);
        assert_eq!(black.get_pixel(3, 3).0, [255, 255, 255]);
    }

    #[test]
    fn live_frame_dial_alpha_composites_over_sliced_touchscreen_wallpaper() {
        // Synthetic 800x100 strip backdrop where each 200px dial zone has a distinct RGB color
        let mut strip: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::new(800, 100);
        for y in 0..100 {
            for x in 0..800 {
                let col = match x / 200 {
                    0 => Rgb([20, 40, 80]),
                    1 => Rgb([40, 120, 60]),
                    2 => Rgb([140, 30, 180]),
                    _ => Rgb([200, 140, 20]),
                };
                strip.put_pixel(x, y, col);
            }
        }

        // 200x100 transparent dial frame with an opaque green pixel at (10, 10)
        let mut rgba = vec![0u8; 200 * 100 * 4];
        let p_fg = (10 * 200 + 10) * 4;
        rgba[p_fg..p_fg + 4].copy_from_slice(&[74, 222, 128, 255]);

        // Composite dial 2 (x_offset = 400)
        let dial2 = HardwareManager::composite_rgba_over_touch_backdrop(
            &rgba,
            200,
            100,
            200,
            100,
            Some(&strip),
            400,
        )
        .expect("dial composite must succeed");

        assert_eq!(dial2.get_pixel(0, 0).0, [140, 30, 180]);
        assert_eq!(dial2.get_pixel(199, 99).0, [140, 30, 180]);
        assert_eq!(dial2.get_pixel(10, 10).0, [74, 222, 128]);
    }

    #[test]
    fn live_frame_key_and_dial_preserve_persistent_labels_when_enabled() {
        // 96x96 solid blue key frame (like a plugin SetFrame icon)
        let mut key_rgba = vec![0u8; 96 * 96 * 4];
        for px in key_rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[88, 101, 242, 255]);
        }
        let mut key_rgb =
            HardwareManager::composite_rgba_over_key_bg(&key_rgba, 96, 96, 96, 96, None)
                .expect("key composite");

        let mut app = KeyAppearance::default();
        app.show_title = true;
        app.bottom_label = Some("Mute".to_string());
        app.title = "Mute".to_string();
        app.font_size = 14;
        app.text_color = "#ffffff".to_string();

        assert!(HardwareManager::appearance_label_sig(96, 96, &app).is_some());
        let overlay = HardwareManager::render_key_label_overlay_bgra(96, 96, &app)
            .expect("key label overlay must render");
        HardwareManager::blend_premul_bgra_over_rgb(&mut key_rgb, &overlay);

        // Top artwork area stays untouched pure blurple
        assert_eq!(key_rgb.get_pixel(48, 12).0, [88, 101, 242]);
        // Bottom label band must contain bright white label pixels composited over the frame
        let mut bright_label_pixels = 0usize;
        for y in 66..94 {
            for x in 10..86 {
                let [r, g, b] = key_rgb.get_pixel(x, y).0;
                if r > 220 && g > 220 && b > 220 {
                    bright_label_pixels += 1;
                }
            }
        }
        assert!(
            bright_label_pixels > 20,
            "Expected persistent 'Mute' label pixels on physical live key (found {bright_label_pixels})"
        );

        // Disabled show_title produces None (strict zero-overhead fast path)
        app.show_title = false;
        assert!(HardwareManager::appearance_label_sig(96, 96, &app).is_none());

        // Dial persistent label overlay when enabled
        let mut dial_app = KeyAppearance::default();
        dial_app.show_title = true;
        dial_app.title = "Voice".to_string();
        dial_app.font_size = 14;
        dial_app.text_color = "#ffffff".to_string();
        let dial_overlay = HardwareManager::render_dial_label_overlay_bgra(200, 100, &dial_app)
            .expect("dial label overlay must render");
        let mut dial_rgb: ImageBuffer<Rgb<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(200, 100, Rgb([20, 24, 34]));
        HardwareManager::blend_premul_bgra_over_rgb(&mut dial_rgb, &dial_overlay);
        let mut dial_bright = 0usize;
        for y in 0..100 {
            for x in 0..200 {
                let [r, g, b] = dial_rgb.get_pixel(x, y).0;
                if r > 220 && g > 220 && b > 220 {
                    dial_bright += 1;
                }
            }
        }
        assert!(
            dial_bright > 20,
            "Expected persistent dial label pixels on live dial frame (found {dial_bright})"
        );
    }

    #[test]
    fn live_key_frame_jpeg_cache_reuses_encoded_bytes_and_invalidates_on_label_change() {
        let hw = HardwareManager::new();
        let dev_path = Path::new("/dev/mock-streamdeck-cache");
        let rgba = vec![88u8; 72 * 72 * 4];

        let mut app = KeyAppearance::default();
        app.show_title = true;
        app.bottom_label = Some("Unmute".to_string());
        app.title = "Unmute".to_string();

        let first = hw
            .get_or_encode_live_key_frame(
                dev_path,
                DeviceKind::StreamDeckMK2,
                0,
                72,
                72,
                &rgba,
                72,
                72,
                None,
                Some(&app),
            )
            .expect("first encode");
        let second = hw
            .get_or_encode_live_key_frame(
                dev_path,
                DeviceKind::StreamDeckMK2,
                0,
                72,
                72,
                &rgba,
                72,
                72,
                None,
                Some(&app),
            )
            .expect("second cached lookup");
        assert!(
            Arc::ptr_eq(&first, &second),
            "Repeat identical live frame must reuse exact cached encoded bytes with zero re-encoding"
        );

        // Changing label text must produce a distinct encoded JPEG
        app.bottom_label = Some("Mute".to_string());
        app.title = "Mute".to_string();
        let third = hw
            .get_or_encode_live_key_frame(
                dev_path,
                DeviceKind::StreamDeckMK2,
                0,
                72,
                72,
                &rgba,
                72,
                72,
                None,
                Some(&app),
            )
            .expect("re-encoded after label change");
        assert!(
            !Arc::ptr_eq(&first, &third),
            "Label change must invalidate cached live key JPEG"
        );

        // Changing independent per-slot color or hiding a single slot must also invalidate cache
        app.set_slot_text(TextVerticalAlign::Top, "Mic".into(), true);
        app.set_slot_text_color(TextVerticalAlign::Top, "#ff5555".into());
        let fourth = hw
            .get_or_encode_live_key_frame(
                dev_path,
                DeviceKind::StreamDeckMK2,
                0,
                72,
                72,
                &rgba,
                72,
                72,
                None,
                Some(&app),
            )
            .expect("re-encoded after top slot change");
        assert!(!Arc::ptr_eq(&third, &fourth));

        app.set_slot_visible(TextVerticalAlign::Top, false);
        let fifth = hw
            .get_or_encode_live_key_frame(
                dev_path,
                DeviceKind::StreamDeckMK2,
                0,
                72,
                72,
                &rgba,
                72,
                72,
                None,
                Some(&app),
            )
            .expect("re-encoded after hiding top slot");
        assert!(!Arc::ptr_eq(&fourth, &fifth));
    }

    #[test]
    fn stream_deck_plus_xl_touchscreen_packets_follow_elgato_hid_spec() {
        struct RawPacketDeck {
            packets: Mutex<Vec<Vec<u8>>>,
        }
        impl DeckDevice for RawPacketDeck {
            fn write_packets(&self, packets: &[Vec<u8>]) -> Result<(), String> {
                self.packets.lock().unwrap().extend(packets.iter().cloned());
                Ok(())
            }
            fn send_feature_report(&self, _data: &[u8]) -> Result<(), String> {
                Ok(())
            }
            fn read_input_report(&self, _buf: &mut [u8]) -> Result<usize, String> {
                Ok(0)
            }
        }

        // 1. Partial dial updates on Stream Deck + XL MUST send logical (x, y, w, h) on 0x02 0x0C
        let deck = RawPacketDeck {
            packets: Mutex::new(Vec::new()),
        };
        let payload = vec![0x5Au8; 1500]; // 2 chunks (1008 + 492)
        for dial_idx in 0u16..6u16 {
            let x = dial_idx * 200;
            deck.packets.lock().unwrap().clear();
            HardwareManager::write_touchscreen_image_direct(
                &deck,
                DeviceKind::StreamDeckPlusXL,
                x,
                0,
                200,
                100,
                &payload,
            )
            .expect("partial Plus XL write must succeed");
            let pkts = deck.packets.lock().unwrap();
            assert_eq!(pkts.len(), 2);
            for (chunk_idx, p) in pkts.iter().enumerate() {
                assert_eq!(p.len(), 1024);
                assert_eq!(p[0], 0x02);
                assert_eq!(p[1], 0x0C);
                assert_eq!(u16::from_le_bytes([p[2], p[3]]), x, "logical X for dial {dial_idx}");
                assert_eq!(u16::from_le_bytes([p[4], p[5]]), 0, "logical Y must be 0");
                assert_eq!(u16::from_le_bytes([p[6], p[7]]), 200, "logical width must be 200");
                assert_eq!(u16::from_le_bytes([p[8], p[9]]), 100, "logical height must be 100");
                assert_eq!(p[10], if chunk_idx == 1 { 1 } else { 0 });
                assert_eq!(u16::from_le_bytes([p[11], p[12]]), chunk_idx as u16);
                let expected_len: u16 = if chunk_idx == 0 { 1008 } else { 492 };
                assert_eq!(u16::from_le_bytes([p[13], p[14]]), expected_len);
                assert_eq!(p[15], 0x00);
            }
        }

        // 2. Full-strip (0, 0, 1200, 100) on Stream Deck + XL uses 0x02 0x0B (8-byte header)
        deck.packets.lock().unwrap().clear();
        HardwareManager::write_touchscreen_image_direct(
            &deck,
            DeviceKind::StreamDeckPlusXL,
            0,
            0,
            1200,
            100,
            &payload,
        )
        .expect("full Plus XL write must succeed");
        {
            let pkts = deck.packets.lock().unwrap();
            assert_eq!(pkts.len(), 2); // 1016 + 484
            assert_eq!(pkts[0][0], 0x02);
            assert_eq!(pkts[0][1], 0x0B);
            assert_eq!(pkts[0][2], 0x00);
            assert_eq!(pkts[0][3], 0);
            assert_eq!(u16::from_le_bytes([pkts[0][4], pkts[0][5]]), 1016);
            assert_eq!(u16::from_le_bytes([pkts[0][6], pkts[0][7]]), 0);

            assert_eq!(pkts[1][0], 0x02);
            assert_eq!(pkts[1][1], 0x0B);
            assert_eq!(pkts[1][3], 1);
            assert_eq!(u16::from_le_bytes([pkts[1][4], pkts[1][5]]), 484);
            assert_eq!(u16::from_le_bytes([pkts[1][6], pkts[1][7]]), 1);
        }

        // 3. Stream Deck + (800x100) continues using 0x02 0x0C unchanged for both full and partial
        deck.packets.lock().unwrap().clear();
        HardwareManager::write_touchscreen_image_direct(
            &deck,
            DeviceKind::StreamDeckPlus,
            0,
            0,
            800,
            100,
            &payload,
        )
        .expect("Stream Deck + full write must succeed");
        {
            let pkts = deck.packets.lock().unwrap();
            assert_eq!(pkts[0][0], 0x02);
            assert_eq!(pkts[0][1], 0x0C);
            assert_eq!(u16::from_le_bytes([pkts[0][2], pkts[0][3]]), 0);
            assert_eq!(u16::from_le_bytes([pkts[0][6], pkts[0][7]]), 800);
            assert_eq!(u16::from_le_bytes([pkts[0][8], pkts[0][9]]), 100);
        }
    }

    #[test]
    fn explicit_multiline_labels_stack_vertically_without_overflow_across_all_positions() {
        for pos in [
            TextVerticalAlign::Top,
            TextVerticalAlign::Center,
            TextVerticalAlign::Bottom,
        ] {
            let surface = ImageSurface::create(Format::ARgb32, 96, 96).expect("surface");
            let cr = Context::new(&surface).expect("ctx");
            let overflows = draw_single_line_key_label(
                &cr,
                96.0,
                96.0,
                "Text\nSample",
                pos,
                "Cantarell",
                12,
                "#ffffff",
                0.0,
            );
            assert!(
                !overflows,
                "Short 2-line label at {pos:?} should fit cleanly without marquee scrolling"
            );
            drop(cr);
            let data = surface.take_data().expect("pixels");

            // Find vertical pixel span of bright white glyphs; 2 stacked lines at 12pt on 96x96
            // must span significantly taller than a single 12pt line (>22px tall)
            let mut min_y = 96usize;
            let mut max_y = 0usize;
            for y in 0..96 {
                for x in 0..96 {
                    let off = (y * 96 + x) * 4;
                    let (b, g, r, a) = (data[off], data[off + 1], data[off + 2], data[off + 3]);
                    if a > 200 && r > 200 && g > 200 && b > 200 {
                        min_y = min_y.min(y);
                        max_y = max_y.max(y);
                    }
                }
            }
            assert!(
                max_y > min_y + 20,
                "Expected 2 stacked lines at {pos:?} to span >20px vertically (got {min_y}..{max_y})"
            );
        }
    }

    #[test]
    fn touch_strip_exclusive_mode_masks_dials_and_composites_full_and_partial_frames_on_plus_and_plus_xl() {
        use crate::models::{KeyAction, Profile};

        // 1. Verify Option A masking in render_touchscreen_jpeg:
        //    When a Touch Strip action is active, per-dial bg_colors / labels MUST NOT bleed onto the strip;
        //    once cleared, the masked dial renders again automatically.
        let hw = HardwareManager::new();
        let mut prof = Profile::new_for_device("SD+ Test", DeviceKind::StreamDeckPlus);
        let mut dial0 = KeyAction::new("test", "Test", "dial_act", "Dial 0");
        dial0.appearance.bg_color = Some("#FF0000".to_string());
        if let Some(st) = dial0.states.first_mut() {
            st.bg_color = Some("#FF0000".to_string());
        }
        prof.pages[0].dial_actions.insert(0, dial0);

        // Without Touch Strip action: dial 0's red tile appears in the left quadrant
        let jpeg_dials = hw.render_touchscreen_jpeg("dev-plus", DeviceKind::StreamDeckPlus, &prof);
        let img_dials = image::load_from_memory(&jpeg_dials).expect("decode dials JPEG").to_rgb8();
        assert_eq!(img_dials.dimensions(), (800, 100));
        let px_dials = img_dials.get_pixel(50, 50).0;
        assert!(px_dials[0] > 180 && px_dials[1] < 60 && px_dials[2] < 60, "expected red dial tile, got {px_dials:?}");

        // With Touch Strip action (blue strip background): dial 0 is masked!
        let mut strip_act = KeyAction::new(
            "com_oparada_TouchBarInfo",
            "TouchPulse",
            "com_oparada_TouchBarInfo::TouchBarInfoAction",
            "TouchPulse",
        );
        strip_act.appearance.bg_color = Some("#0040C0".to_string());
        if let Some(st) = strip_act.states.first_mut() {
            st.bg_color = Some("#0040C0".to_string());
        }
        prof.pages[0].touchscreen_action = Some(strip_act);

        let jpeg_strip = hw.render_touchscreen_jpeg("dev-plus", DeviceKind::StreamDeckPlus, &prof);
        let img_strip = image::load_from_memory(&jpeg_strip).expect("decode strip JPEG").to_rgb8();
        assert_eq!(img_strip.dimensions(), (800, 100));
        let px_strip = img_strip.get_pixel(50, 50).0;
        assert!(px_strip[2] > 140 && px_strip[0] < 50, "expected masked dial and blue strip bg, got {px_strip:?}");

        // Clear Touch Strip action preserving wallpaper/bg_color -> dial 0 immediately returns
        prof.pages[0].clear_touch_strip_action_preserving_wallpaper();
        let jpeg_restored = hw.render_touchscreen_jpeg("dev-plus", DeviceKind::StreamDeckPlus, &prof);
        let img_restored = image::load_from_memory(&jpeg_restored).expect("decode restored JPEG").to_rgb8();
        let px_restored = img_restored.get_pixel(50, 50).0;
        assert!(px_restored[0] > 180 && px_restored[1] < 60, "expected restored red dial tile, got {px_restored:?}");

        // 2. Verify full-strip & partial dirty-rect RGBA compositing for Stream Deck + (800x100)
        //    and scaled + 90° CCW rotated full-strip compositing for Stream Deck + XL (1200x100 -> 100x1200)
        let mut backdrop_plus: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::new(800, 100);
        for px in backdrop_plus.pixels_mut() {
            *px = Rgb([10, 20, 30]);
        }
        // 800x100 RGBA frame: transparent left half, opaque green right half
        let mut full_rgba = vec![0u8; 800 * 100 * 4];
        for y in 0..100 {
            for x in 400..800 {
                let off = (y * 800 + x) * 4;
                full_rgba[off..off + 4].copy_from_slice(&[40, 220, 80, 255]);
            }
        }
        let comp_plus = HardwareManager::composite_rgba_over_touch_backdrop_xy(
            &full_rgba,
            800,
            100,
            800,
            100,
            Some(&backdrop_plus),
            0,
            0,
        )
        .expect("SD+ full strip composite");
        assert_eq!(comp_plus.dimensions(), (800, 100));
        assert_eq!(comp_plus.get_pixel(100, 50).0, [10, 20, 30]);
        assert_eq!(comp_plus.get_pixel(600, 50).0, [40, 220, 80]);

        // Partial dirty rect at (200, 10) of size 100x50
        let mut dirty_rgba = vec![0u8; 100 * 50 * 4];
        for px in dirty_rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[240, 180, 20, 255]);
        }
        let comp_dirty = HardwareManager::composite_rgba_over_touch_backdrop_xy(
            &dirty_rgba,
            100,
            50,
            100,
            50,
            Some(&backdrop_plus),
            200,
            10,
        )
        .expect("SD+ partial dirty-rect composite");
        assert_eq!(comp_dirty.dimensions(), (100, 50));
        assert_eq!(comp_dirty.get_pixel(50, 25).0, [240, 180, 20]);

        // Stream Deck + XL (1200x100): scaling an 800x100 frame to 1200x100 & rotating 90° CCW -> 100x1200
        let comp_xl = HardwareManager::composite_rgba_over_touch_backdrop_xy(
            &full_rgba,
            800,
            100,
            1200,
            100,
            None,
            0,
            0,
        )
        .expect("SD+ XL scaled full strip composite");
        assert_eq!(comp_xl.dimensions(), (1200, 100));
        let rotated_xl = apply_hardware_transform(
            comp_xl,
            DeviceKind::StreamDeckPlusXL.touchscreen_rotation_ccw(),
            false,
            false,
        );
        assert_eq!(rotated_xl.dimensions(), (100, 1200));
    }

    #[test]
    fn animated_touch_wallpaper_composites_panoramic_strip_and_dial_overlays_cleanly() {
        use crate::models::{KeyAction, Profile};

        // Two distinct animated wallpaper frames (800x100) simulating motion between frames
        let frame_a: ImageBuffer<Rgb<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(800, 100, Rgb([20, 40, 80]));
        let frame_b: ImageBuffer<Rgb<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(800, 100, Rgb([90, 30, 140]));

        // 1. Panoramic Touch Strip mode (e.g. TouchPulse transparent RGBA overlay)
        let mut touchpulse_rgba = vec![0u8; 800 * 100 * 4];
        for y in 20..80 {
            for x in 100..250 {
                let off = (y * 800 + x) * 4;
                touchpulse_rgba[off..off + 4].copy_from_slice(&[240, 200, 40, 255]);
            }
        }
        let strip_frame = (
            "strip-uuid-1".to_string(),
            800u32,
            100u32,
            Arc::new(touchpulse_rgba),
        );
        let mut strip_overlay = TouchAnimOverlayState {
            rev: 1,
            is_strip_mode: true,
            strip_action_uuid: Some("strip-uuid-1".to_string()),
            ..Default::default()
        };
        // Even if stale dial overlays are present in state, panoramic strip mode MUST mask them
        let red_dial_bgra = vec![0u8, 0u8, 255u8, 255u8].repeat(200 * 100);
        strip_overlay.dial_uuids.insert(3, "dial-3".to_string());
        strip_overlay
            .dial_static_bgra
            .insert(3, Arc::new(red_dial_bgra.clone()));

        let comp_a = HardwareManager::composite_touch_anim_frame(
            &frame_a,
            4,
            &strip_overlay,
            Some(&strip_frame),
        );
        let comp_b = HardwareManager::composite_touch_anim_frame(
            &frame_b,
            4,
            &strip_overlay,
            Some(&strip_frame),
        );
        // Opaque TouchPulse widget renders identically on top of both frames
        assert_eq!(comp_a.get_pixel(150, 50).0, [240, 200, 40]);
        assert_eq!(comp_b.get_pixel(150, 50).0, [240, 200, 40]);
        // Transparent background reveals each animated frame underneath (and masks dial 3 at x=700)
        assert_eq!(comp_a.get_pixel(700, 50).0, [20, 40, 80]);
        assert_eq!(comp_b.get_pixel(700, 50).0, [90, 30, 140]);

        // Mismatched strip UUID must not bleed stale TouchPulse frames onto a different strip action
        let mut other_strip_overlay = strip_overlay.clone();
        other_strip_overlay.strip_action_uuid = Some("strip-uuid-2".to_string());
        let comp_mismatch = HardwareManager::composite_touch_anim_frame(
            &frame_a,
            4,
            &other_strip_overlay,
            Some(&strip_frame),
        );
        assert_eq!(comp_mismatch.get_pixel(150, 50).0, [20, 40, 80]);

        // 2. Dial Actions mode: mix of live SetFrame dial (0), static/native BGRA dial (1),
        //    live SetFrame dial with explicit bg_color (2), and empty dial slot (3)
        let mut dial_overlay = TouchAnimOverlayState {
            rev: 2,
            is_strip_mode: false,
            ..Default::default()
        };
        dial_overlay.dial_uuids.insert(0, "dial-live-0".to_string());
        dial_overlay.dial_uuids.insert(1, "dial-static-1".to_string());
        dial_overlay.dial_uuids.insert(2, "dial-live-bg-2".to_string());

        // Dial 0: transparent left half, opaque cyan right half + white premul label dot at (20, 20)
        let mut dial0_rgba = vec![0u8; 200 * 100 * 4];
        for y in 0..100 {
            for x in 100..200 {
                let off = (y * 200 + x) * 4;
                dial0_rgba[off..off + 4].copy_from_slice(&[0, 210, 240, 255]);
            }
        }
        let mut dial0_lbl_bgra = vec![0u8; 200 * 100 * 4];
        let lbl_off = (20 * 200 + 20) * 4;
        dial0_lbl_bgra[lbl_off..lbl_off + 4].copy_from_slice(&[255, 255, 255, 255]);
        dial_overlay.dial_live_frames.insert(
            0,
            CachedLiveDialFrame {
                action_uuid: "dial-live-0".to_string(),
                rgba: Arc::new(dial0_rgba),
                label_overlay: Some(Arc::new(dial0_lbl_bgra)),
            },
        );

        // Dial 1: static premultiplied BGRA with opaque green center box (50..150) & transparent border
        let mut dial1_bgra = vec![0u8; 200 * 100 * 4];
        for y in 25..75 {
            for x in 50..150 {
                let off = (y * 200 + x) * 4;
                dial1_bgra[off..off + 4].copy_from_slice(&[30, 220, 40, 255]); // BGRA -> RGB(40, 220, 30)
            }
        }
        dial_overlay
            .dial_static_bgra
            .insert(1, Arc::new(dial1_bgra));

        // Dial 2: explicit red dial bg_color + fully transparent live frame -> red tile fills dial 2
        dial_overlay.dial_bgs.insert(2, [200, 15, 25]);
        dial_overlay.dial_live_frames.insert(
            2,
            CachedLiveDialFrame {
                action_uuid: "dial-live-bg-2".to_string(),
                rgba: Arc::new(vec![0u8; 200 * 100 * 4]),
                label_overlay: None,
            },
        );

        let comp_dials_a =
            HardwareManager::composite_touch_anim_frame(&frame_a, 4, &dial_overlay, None);
        let comp_dials_b =
            HardwareManager::composite_touch_anim_frame(&frame_b, 4, &dial_overlay, None);

        // Dial 0 transparent area shows live animated wallpaper, label dot shows white, right half shows cyan
        assert_eq!(comp_dials_a.get_pixel(10, 50).0, [20, 40, 80]);
        assert_eq!(comp_dials_b.get_pixel(10, 50).0, [90, 30, 140]);
        assert_eq!(comp_dials_a.get_pixel(20, 20).0, [255, 255, 255]);
        assert_eq!(comp_dials_a.get_pixel(150, 50).0, [0, 210, 240]);

        // Dial 1 transparent border shows animated wallpaper, center box shows RGB(40, 220, 30)
        assert_eq!(comp_dials_a.get_pixel(210, 10).0, [20, 40, 80]);
        assert_eq!(comp_dials_b.get_pixel(210, 10).0, [90, 30, 140]);
        assert_eq!(comp_dials_a.get_pixel(300, 50).0, [40, 220, 30]);

        // Dial 2 explicit bg_color fills its slot cleanly
        assert_eq!(comp_dials_a.get_pixel(500, 50).0, [200, 15, 25]);

        // Dial 3 empty slot passes animated wallpaper through untouched
        assert_eq!(comp_dials_a.get_pixel(700, 50).0, [20, 40, 80]);
        assert_eq!(comp_dials_b.get_pixel(700, 50).0, [90, 30, 140]);

        // 3. Verify refresh_touch_anim_overlays & refresh_single_dial_anim_overlay lifecycle
        let hw = HardwareManager::new();
        let dev_path = PathBuf::from("/dev/hidraw-test-anim");
        let mut prof = Profile::new_for_device("SD+ Anim", DeviceKind::StreamDeckPlus);
        let dial_a = KeyAction::new("test", "Test", "dial_a", "Dial A");
        let dial_a_uuid = dial_a.uuid.clone();
        prof.pages[0].dial_actions.insert(0, dial_a);

        hw.refresh_touch_anim_overlays(&dev_path, "dev-plus", DeviceKind::StreamDeckPlus, &prof);
        // Simulate a live SetFrame arriving on dial 0
        {
            let mut lock = hw.live_backdrops.lock().unwrap();
            let entry = lock.entry(dev_path.clone()).or_default();
            entry.touch_anim.dial_live_frames.insert(
                0,
                CachedLiveDialFrame {
                    action_uuid: dial_a_uuid.clone(),
                    rgba: Arc::new(vec![0u8; 200 * 100 * 4]),
                    label_overlay: None,
                },
            );
        }
        // Refreshing the same dial UUID preserves its live frame and bumps rev
        let rev_before = hw
            .live_backdrops
            .lock()
            .unwrap()
            .get(&dev_path)
            .unwrap()
            .touch_anim
            .rev;
        hw.refresh_single_dial_anim_overlay(
            &dev_path,
            "dev-plus",
            DeviceKind::StreamDeckPlus,
            &prof,
            0,
        );
        {
            let lock = hw.live_backdrops.lock().unwrap();
            let st = &lock.get(&dev_path).unwrap().touch_anim;
            assert!(st.rev > rev_before);
            assert!(st.dial_live_frames.contains_key(&0));
        }

        // Replacing dial 0 with a new action UUID evicts the stale live dial frame immediately
        let dial_b = KeyAction::new("test", "Test", "dial_b", "Dial B");
        prof.pages[0].dial_actions.insert(0, dial_b);
        hw.refresh_single_dial_anim_overlay(
            &dev_path,
            "dev-plus",
            DeviceKind::StreamDeckPlus,
            &prof,
            0,
        );
        {
            let lock = hw.live_backdrops.lock().unwrap();
            let st = &lock.get(&dev_path).unwrap().touch_anim;
            assert!(!st.dial_live_frames.contains_key(&0));
        }

        // Adding TouchPulse switches touch_anim into strip mode without losing overlay state
        let strip_act = KeyAction::new(
            "com_oparada_TouchBarInfo",
            "TouchPulse",
            "com_oparada_TouchBarInfo::TouchBarInfoAction",
            "TouchPulse",
        );
        let strip_uuid = strip_act.uuid.clone();
        prof.pages[0].touchscreen_action = Some(strip_act);
        hw.refresh_touch_anim_overlays(&dev_path, "dev-plus", DeviceKind::StreamDeckPlus, &prof);
        {
            let lock = hw.live_backdrops.lock().unwrap();
            let st = &lock.get(&dev_path).unwrap().touch_anim;
            assert!(st.is_strip_mode);
            assert_eq!(st.strip_action_uuid.as_deref(), Some(strip_uuid.as_str()));
        }
    }

    #[test]
    fn key_bg_color_overrides_page_wallpaper_while_transparent_live_frame_reveals_wallpaper() {
        let tile = ImageBuffer::from_pixel(6, 6, Rgb([10, 120, 200]));
        // 6x6 RGBA: top-left transparent, center opaque white
        let mut rgba = vec![0u8; 6 * 6 * 4];
        let mid = (3 * 6 + 3) * 4;
        rgba[mid..mid + 4].copy_from_slice(&[255, 255, 255, 255]);

        // Without custom bg_color -> transparent pixel shows page wallpaper tile
        let over_wp = HardwareManager::composite_rgba_over_key_backdrop(
            &rgba,
            6,
            6,
            6,
            6,
            None,
            Some(&tile),
        )
        .expect("composite over wallpaper");
        assert_eq!(over_wp.get_pixel(2, 2).0, [10, 120, 200]);
        assert_eq!(over_wp.get_pixel(3, 3).0, [255, 255, 255]);

        // With explicit custom bg_color -> button color overrides wallpaper completely
        let over_bg = HardwareManager::composite_rgba_over_key_backdrop(
            &rgba,
            6,
            6,
            6,
            6,
            Some([80, 20, 40]),
            Some(&tile),
        )
        .expect("composite over custom bg");
        assert_eq!(over_bg.get_pixel(2, 2).0, [80, 20, 40]);
        assert_eq!(over_bg.get_pixel(3, 3).0, [255, 255, 255]);
    }

    #[test]
    fn drain_stale_input_reports_uses_512_byte_buffer_and_respects_bound() {
        struct MockReadDeck {
            remaining: Mutex<usize>,
            seen_buf_len: Mutex<usize>,
        }
        impl DeckDevice for MockReadDeck {
            fn write_packets(&self, _packets: &[Vec<u8>]) -> Result<(), String> {
                Ok(())
            }
            fn send_feature_report(&self, _data: &[u8]) -> Result<(), String> {
                Ok(())
            }
            fn read_input_report(&self, buf: &mut [u8]) -> Result<usize, String> {
                *self.seen_buf_len.lock().unwrap() = buf.len();
                let mut rem = self.remaining.lock().unwrap();
                if *rem > 0 {
                    *rem -= 1;
                    buf[0] = 0x01;
                    Ok(14)
                } else {
                    Ok(0)
                }
            }
        }

        // Drains exact count when fewer than MAX_STALE_HID_DRAIN_READS reports are pending
        let deck_small = MockReadDeck {
            remaining: Mutex::new(3),
            seen_buf_len: Mutex::new(0),
        };
        assert_eq!(
            HardwareManager::drain_stale_input_reports(&deck_small, "mock-small"),
            3
        );
        assert_eq!(*deck_small.seen_buf_len.lock().unwrap(), 512);
        assert_eq!(*deck_small.remaining.lock().unwrap(), 0);

        // Caps at MAX_STALE_HID_DRAIN_READS so a chattering endpoint cannot stall open
        let deck_flood = MockReadDeck {
            remaining: Mutex::new(200),
            seen_buf_len: Mutex::new(0),
        };
        assert_eq!(
            HardwareManager::drain_stale_input_reports(&deck_flood, "mock-flood"),
            MAX_STALE_HID_DRAIN_READS
        );
        assert_eq!(*deck_flood.remaining.lock().unwrap(), 200 - MAX_STALE_HID_DRAIN_READS);
    }

    #[test]
    fn render_touchscreen_jpeg_for_dev_preserves_cached_live_dial_frames() {
        let hw = HardwareManager::new();
        let dev_path = Path::new("/dev/mock-sd-plus-live-dial");
        let mut profile = Profile::new_for_device("SD+", DeviceKind::StreamDeckPlus);
        let mut dial_act = crate::models::KeyAction::new(
            "com_oparada_GoveeStreamController",
            "Govee",
            "com_oparada_GoveeStreamController::LightControlAction",
            "Light Control",
        );
        dial_act.uuid = "govee-dial-3".to_string();
        let dial_uuid = dial_act.uuid.clone();
        profile.pages[0].dial_actions.insert(3, dial_act);

        // Cache a bright cyan 200x100 live RGBA frame for Dial 3
        let mut rgba = vec![0u8; 200 * 100 * 4];
        for px in rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[0, 255, 234, 255]);
        }
        {
            let mut lock = hw.live_backdrops.lock().unwrap();
            let entry = lock.entry(dev_path.to_path_buf()).or_default();
            entry.touch_anim.dial_live_frames.insert(
                3,
                CachedLiveDialFrame {
                    action_uuid: dial_uuid,
                    rgba: Arc::new(rgba),
                    label_overlay: None,
                },
            );
        }

        let jpeg = hw.render_touchscreen_jpeg_for_dev(
            Some(dev_path),
            "mock-sd-plus",
            DeviceKind::StreamDeckPlus,
            &profile,
        );
        let decoded = image::load_from_memory(&jpeg)
            .expect("valid touchscreen jpeg")
            .to_rgb8();
        assert_eq!(decoded.dimensions(), (800, 100));
        // Slot 0 (unassigned) stays dark; Slot 3 (x=600..800) must show the preserved bright cyan card!
        let p0 = decoded.get_pixel(100, 50).0;
        let p3 = decoded.get_pixel(700, 50).0;
        assert!(p0[0] < 15 && p0[1] < 15 && p0[2] < 15, "unassigned dial 0 should be dark, got {p0:?}");
        assert!(p3[1] > 200 && p3[2] > 190, "live SetFrame dial 3 must be preserved on hardware strip, got {p3:?}");
    }
}
