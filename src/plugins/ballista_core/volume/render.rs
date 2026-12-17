use crate::plugins::ballista_core::system_metrics::parse_hex;
use crate::plugins::ballista_core::volume::backend::{format_volume_text, TargetKind};
use pangocairo::functions as pc;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialStyle {
    Dx,
    Slider,
}

impl DialStyle {
    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("slider") || s.eq_ignore_ascii_case("wave") {
            Self::Slider
        } else {
            Self::Dx
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dx => "dx",
            Self::Slider => "slider",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyMode {
    MuteToggle,
    SetVolume,
    SwitchDevice,
}

impl KeyMode {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "set_volume" | "preset" => Self::SetVolume,
            "switch_device" | "switch" => Self::SwitchDevice,
            // Legacy `"slider"` / `"volume_slider"` profiles transparently normalize to
            // auto-stitch-eligible `MuteToggle` so existing 1x2 slider pairs stitch seamlessly.
            _ => Self::MuteToggle,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MuteToggle => "mute",
            Self::SetVolume => "set_volume",
            Self::SwitchDevice => "switch_device",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::MuteToggle => 0,
            Self::SetVolume => 1,
            Self::SwitchDevice => 2,
        }
    }

    pub fn from_index(i: usize) -> Self {
        match i {
            1 => Self::SetVolume,
            2 => Self::SwitchDevice,
            _ => Self::MuteToggle,
        }
    }
}

pub struct DialVisualParams<'a> {
    pub style: DialStyle,
    pub target_kind: TargetKind,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub node_name: &'a str,
    pub custom_icon_path: &'a str,
    pub desktop_icon_name: Option<&'a str>,
    pub volume_pct: i32,
    pub max_pct: i32,
    pub muted: bool,
    pub use_db: bool,
    pub live_meter: bool,
    pub peak_l: f32,
    pub peak_r: f32,
    pub peak_hold: f32,
    pub is_adjusting: bool,
    pub slider_color_hex: &'a str,
    pub is_default: bool,
    pub dual_enabled: bool,
    pub active_slot: u8, // 1 or 2
    pub flash_text: Option<&'a str>,
}

pub struct VerticalSliderVisualParams<'a> {
    pub is_top: bool,
    pub title: &'a str,
    pub volume_pct: i32,
    pub max_pct: i32,
    pub muted: bool,
    pub use_db: bool,
    pub live_meter: bool,
    pub peak: f32,
    pub peak_hold: f32,
    pub slider_color_hex: &'a str,
    pub show_label: bool,
}

pub struct StandaloneKeyVisualParams<'a> {
    pub key_mode: KeyMode,
    pub target_kind: TargetKind,
    pub title: &'a str,
    pub node_name: &'a str,
    pub custom_icon_path: &'a str,
    pub desktop_icon_name: Option<&'a str>,
    pub volume_pct: i32,
    pub preset_pct: i32,
    pub max_pct: i32,
    pub muted: bool,
    pub use_db: bool,
    pub live_meter: bool,
    pub peak: f32,
    pub slider_color_hex: &'a str,
    pub dual_enabled: bool,
    pub active_slot: u8,
}

#[derive(Clone)]
struct CachedIconSurface {
    width: i32,
    height: i32,
    bgra_premul: Vec<u8>,
}

static ICON_CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<CachedIconSurface>>>>> = OnceLock::new();

fn load_icon_from_path(path: &Path) -> Option<Arc<CachedIconSurface>> {
    if !path.is_file() {
        return None;
    }
    // Use gdk-pixbuf first (supports SVG, PNG, JPEG, WebP natively at clean scale)
    if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(path, 64, 64, true) {
        let w = pb.width();
        let h = pb.height();
        let n_ch = pb.n_channels() as usize;
        let rowstride = pb.rowstride() as usize;
        if w > 0 && h > 0 && (n_ch == 3 || n_ch == 4) {
            let pixels = unsafe { pb.pixels() };
            let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
            for y in 0..(h as usize) {
                let row = &pixels[y * rowstride..];
                for x in 0..(w as usize) {
                    let si = x * n_ch;
                    let di = (y * (w as usize) + x) * 4;
                    let r = row[si] as u16;
                    let g = row[si + 1] as u16;
                    let b = row[si + 2] as u16;
                    let a = if n_ch == 4 { row[si + 3] as u16 } else { 255 };
                    bgra[di] = ((b * a + 127) / 255) as u8;
                    bgra[di + 1] = ((g * a + 127) / 255) as u8;
                    bgra[di + 2] = ((r * a + 127) / 255) as u8;
                    bgra[di + 3] = a as u8;
                }
            }
            return Some(Arc::new(CachedIconSurface {
                width: w,
                height: h,
                bgra_premul: bgra,
            }));
        }
    }

    // Fallback to pure-Rust `image` crate (for headless unit tests without pixbuf loaders)
    let dyn_img = image::open(path).ok()?;
    let rgba = dyn_img
        .resize(64, 64, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    for (i, px) in rgba.as_raw().chunks_exact(4).enumerate() {
        let a = px[3] as u16;
        let di = i * 4;
        bgra[di] = ((px[2] as u16 * a + 127) / 255) as u8;
        bgra[di + 1] = ((px[1] as u16 * a + 127) / 255) as u8;
        bgra[di + 2] = ((px[0] as u16 * a + 127) / 255) as u8;
        bgra[di + 3] = a as u8;
    }
    Some(Arc::new(CachedIconSurface {
        width: w as i32,
        height: h as i32,
        bgra_premul: bgra,
    }))
}

fn find_desktop_icon_path(app_name: &str, icon_hint: Option<&str>) -> Option<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(hint) = icon_hint {
        let h = hint.trim();
        if !h.is_empty() {
            if Path::new(h).is_file() {
                return Some(h.to_string());
            }
            let hl = h.to_ascii_lowercase();
            let generic = matches!(
                hl.as_str(),
                "audio-speakers" | "audio-volume-high" | "audio-card" | "audio-card-analog" | "pulseaudio"
            );
            if !generic {
                candidates.push(h.to_string());
            }
        }
    }

    let clean = app_name.trim().to_ascii_lowercase();
    if !clean.is_empty() {
        candidates.push(clean.clone());
        candidates.push(clean.replace(' ', "-"));
        candidates.push(clean.replace(' ', ""));
        let aliases: &[(&str, &[&str])] = &[
            ("spotify", &["spotify", "spotify-client", "com.spotify.Client"]),
            ("discord", &["discord", "com.discordapp.Discord", "vesktop"]),
            ("chrome", &["google-chrome", "chromium", "chromium-browser"]),
            ("firefox", &["firefox", "org.mozilla.firefox"]),
            ("vlc", &["vlc", "org.videolan.VLC"]),
            ("steam", &["steam", "com.valvesoftware.Steam"]),
            ("obs", &["com.obsproject.Studio", "obs-studio", "obs"]),
        ];
        for (needle, list) in aliases {
            if clean.contains(needle) {
                for a in *list {
                    candidates.push((*a).to_string());
                }
            }
        }
    }

    let home = std::env::var("HOME").unwrap_or_default();
    let dirs = [
        "/usr/share/icons/hicolor/scalable/apps".to_string(),
        "/usr/share/icons/hicolor/128x128/apps".to_string(),
        "/usr/share/icons/hicolor/64x64/apps".to_string(),
        "/usr/share/icons/hicolor/48x48/apps".to_string(),
        "/usr/share/pixmaps".to_string(),
        "/var/lib/flatpak/exports/share/icons/hicolor/scalable/apps".to_string(),
        "/var/lib/flatpak/exports/share/icons/hicolor/128x128/apps".to_string(),
        format!("{home}/.local/share/icons/hicolor/scalable/apps"),
        format!("{home}/.local/share/icons/hicolor/128x128/apps"),
        format!("{home}/.local/share/flatpak/exports/share/icons/hicolor/scalable/apps"),
    ];

    for cand in &candidates {
        for dir in &dirs {
            for ext in ["svg", "png"] {
                let p = format!("{dir}/{cand}.{ext}");
                if Path::new(&p).is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn get_cached_icon(
    custom_path: &str,
    target_kind: TargetKind,
    title: &str,
    desktop_icon_name: Option<&str>,
) -> Option<Arc<CachedIconSurface>> {
    let key = if !custom_path.trim().is_empty() {
        format!("file:{}", custom_path.trim())
    } else if target_kind == TargetKind::App {
        format!(
            "app:{}:{}",
            title.trim().to_ascii_lowercase(),
            desktop_icon_name.unwrap_or("")
        )
    } else {
        return None;
    };

    let cache = ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(&key) {
        return hit.clone();
    }

    let resolved = if !custom_path.trim().is_empty() {
        load_icon_from_path(Path::new(custom_path.trim()))
    } else {
        find_desktop_icon_path(title, desktop_icon_name)
            .and_then(|p| load_icon_from_path(Path::new(&p)))
    };

    let mut guard = cache.lock().unwrap();
    if guard.len() > 128 {
        guard.clear();
    }
    guard.insert(key, resolved.clone());
    resolved
}

fn blit_cached_icon(
    cr: &cairo::Context,
    icon: &CachedIconSurface,
    cx: f64,
    cy: f64,
    target_sz: f64,
) -> bool {
    let stride = icon.width * 4;
    if icon.width <= 0 || icon.height <= 0 || icon.bgra_premul.len() < (stride * icon.height) as usize
    {
        return false;
    }
    if let Ok(surf) = cairo::ImageSurface::create_for_data(
        icon.bgra_premul.clone(),
        cairo::Format::ARgb32,
        icon.width,
        icon.height,
        stride,
    ) {
        let scale = (target_sz / icon.width as f64).min(target_sz / icon.height as f64);
        let dw = icon.width as f64 * scale;
        let dh = icon.height as f64 * scale;
        let _ = cr.save();
        cr.translate(cx - dw * 0.5, cy - dh * 0.5);
        cr.scale(scale, scale);
        let _ = cr.set_source_surface(&surf, 0.0, 0.0);
        let _ = cr.paint();
        let _ = cr.restore();
        return true;
    }
    false
}

fn rounded_rect_path(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI * 0.5);
    cr.arc(x + r, y + h - r, r, PI * 0.5, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

fn lerp_rgb(a: (f64, f64, f64), b: (f64, f64, f64), t: f64) -> (f64, f64, f64) {
    let t = t.clamp(0.0, 1.0);
    (
        a.0 + (b.0 - a.0) * t,
        a.1 + (b.1 - a.1) * t,
        a.2 + (b.2 - a.2) * t,
    )
}

fn vu_rgb(frac: f64) -> (f64, f64, f64) {
    let green = (61.0 / 255.0, 179.0 / 255.0, 86.0 / 255.0);
    let yellow = (238.0 / 255.0, 206.0 / 255.0, 28.0 / 255.0);
    let red = (255.0 / 255.0, 50.0 / 255.0, 18.0 / 255.0);
    if frac < 0.65 {
        green
    } else if frac < 0.85 {
        lerp_rgb(green, yellow, (frac - 0.65) / 0.20)
    } else {
        lerp_rgb(yellow, red, (frac - 0.85) / 0.15)
    }
}

fn draw_fitted_text(
    cr: &cairo::Context,
    text: &str,
    x: f64,
    y: f64,
    px_size: f64,
    max_width: f64,
    bold: bool,
    align: pango::Alignment,
    rgba: (f64, f64, f64, f64),
) {
    let layout = pc::create_layout(cr);
    let mut fd = pango::FontDescription::new();
    fd.set_family("Cantarell");
    fd.set_absolute_size(px_size.max(7.0) * pango::SCALE as f64);
    fd.set_weight(if bold {
        pango::Weight::Bold
    } else {
        pango::Weight::Semibold
    });
    layout.set_font_description(Some(&fd));
    layout.set_alignment(align);
    layout.set_ellipsize(pango::EllipsizeMode::End);
    layout.set_single_paragraph_mode(true);
    layout.set_width((max_width.max(8.0) * pango::SCALE as f64) as i32);
    layout.set_text(text);

    cr.set_source_rgba(rgba.0, rgba.1, rgba.2, rgba.3);
    cr.move_to(x, y);
    pc::show_layout(cr, &layout);
}

fn measure_text_w(cr: &cairo::Context, text: &str, px_size: f64, bold: bool) -> f64 {
    let layout = pc::create_layout(cr);
    let mut fd = pango::FontDescription::new();
    fd.set_family("Cantarell");
    fd.set_absolute_size(px_size.max(7.0) * pango::SCALE as f64);
    fd.set_weight(if bold {
        pango::Weight::Bold
    } else {
        pango::Weight::Semibold
    });
    layout.set_font_description(Some(&fd));
    layout.set_text(text);
    let (w, _) = layout.pixel_size();
    w as f64
}

fn draw_vector_speaker(
    cr: &cairo::Context,
    cx: f64,
    cy: f64,
    sz: f64,
    muted: bool,
    rgb: (f64, f64, f64),
) {
    let u = sz / 22.0;
    cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
    // Speaker body + cone
    rounded_rect_path(cr, cx - 8.5 * u, cy - 3.6 * u, 4.0 * u, 7.2 * u, 1.0 * u);
    let _ = cr.fill();
    cr.new_path();
    cr.move_to(cx - 4.8 * u, cy - 3.6 * u);
    cr.line_to(cx + 0.8 * u, cy - 7.8 * u);
    cr.line_to(cx + 0.8 * u, cy + 7.8 * u);
    cr.line_to(cx - 4.8 * u, cy + 3.6 * u);
    cr.close_path();
    let _ = cr.fill();

    cr.set_line_cap(cairo::LineCap::Round);
    if !muted {
        cr.set_line_width(1.8 * u);
        cr.new_path();
        cr.arc(cx + 1.0 * u, cy, 4.4 * u, (-50.0f64).to_radians(), 50.0f64.to_radians());
        let _ = cr.stroke();
        cr.new_path();
        cr.arc(cx + 1.0 * u, cy, 7.6 * u, (-42.0f64).to_radians(), 42.0f64.to_radians());
        let _ = cr.stroke();
    } else {
        cr.set_line_width(2.0 * u);
        cr.move_to(cx + 3.2 * u, cy - 3.6 * u);
        cr.line_to(cx + 9.2 * u, cy + 3.6 * u);
        cr.move_to(cx + 9.2 * u, cy - 3.6 * u);
        cr.line_to(cx + 3.2 * u, cy + 3.6 * u);
        let _ = cr.stroke();
    }
}

fn draw_vector_headphones(cr: &cairo::Context, cx: f64, cy: f64, sz: f64, rgb: (f64, f64, f64)) {
    let u = sz / 22.0;
    cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_width(2.2 * u);
    cr.new_path();
    cr.arc(cx, cy + 0.5 * u, 7.2 * u, PI, 2.0 * PI);
    let _ = cr.stroke();
    rounded_rect_path(cr, cx - 9.0 * u, cy + 0.5 * u, 3.6 * u, 7.2 * u, 1.6 * u);
    let _ = cr.fill();
    rounded_rect_path(cr, cx + 5.4 * u, cy + 0.5 * u, 3.6 * u, 7.2 * u, 1.6 * u);
    let _ = cr.fill();
}

fn draw_vector_mic(
    cr: &cairo::Context,
    cx: f64,
    cy: f64,
    sz: f64,
    muted: bool,
    rgb: (f64, f64, f64),
) {
    let u = sz / 22.0;
    cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
    cr.set_line_cap(cairo::LineCap::Round);
    // Capsule
    rounded_rect_path(cr, cx - 3.2 * u, cy - 8.5 * u, 6.4 * u, 10.0 * u, 3.2 * u);
    let _ = cr.fill();
    // Cradle arc
    cr.set_line_width(1.9 * u);
    cr.new_path();
    cr.arc(cx, cy - 1.2 * u, 6.0 * u, 0.0, PI);
    let _ = cr.stroke();
    // Stem + base
    cr.move_to(cx, cy + 4.8 * u);
    cr.line_to(cx, cy + 8.4 * u);
    cr.move_to(cx - 3.6 * u, cy + 8.4 * u);
    cr.line_to(cx + 3.6 * u, cy + 8.4 * u);
    let _ = cr.stroke();

    if muted {
        cr.set_source_rgb(239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0);
        cr.set_line_width(2.2 * u);
        cr.move_to(cx - 7.5 * u, cy - 7.5 * u);
        cr.line_to(cx + 7.5 * u, cy + 7.5 * u);
        let _ = cr.stroke();
    }
}

fn draw_vector_app_audio(cr: &cairo::Context, cx: f64, cy: f64, sz: f64, rgb: (f64, f64, f64)) {
    let u = sz / 22.0;
    cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
    cr.set_line_cap(cairo::LineCap::Round);
    // Equalizer-style 4 crisp vertical bars
    let bars = [
        (-6.0, 8.0),
        (-2.0, 14.0),
        (2.0, 11.0),
        (6.0, 6.5),
    ];
    for (bx, bh) in bars {
        rounded_rect_path(
            cr,
            cx + (bx - 1.3) * u,
            cy + (7.5 - bh) * u,
            2.6 * u,
            bh * u,
            1.3 * u,
        );
        let _ = cr.fill();
    }
}

fn draw_target_icon(
    cr: &cairo::Context,
    cx: f64,
    cy: f64,
    sz: f64,
    kind: TargetKind,
    title: &str,
    node_name: &str,
    custom_icon_path: &str,
    desktop_icon_name: Option<&str>,
    muted: bool,
    rgb: (f64, f64, f64),
) {
    if let Some(cached) = get_cached_icon(custom_icon_path, kind, title, desktop_icon_name) {
        if blit_cached_icon(cr, &cached, cx, cy, sz) {
            return;
        }
    }
    match kind {
        TargetKind::Source => draw_vector_mic(cr, cx, cy, sz, muted, rgb),
        TargetKind::App => draw_vector_app_audio(cr, cx, cy, sz, rgb),
        TargetKind::Sink => {
            let low = format!("{} {}", title, node_name).to_ascii_lowercase();
            if low.contains("headphone")
                || low.contains("headset")
                || low.contains("airpod")
                || low.contains("earbud")
                || low.contains("wh-1000")
            {
                draw_vector_headphones(cr, cx, cy, sz, rgb);
            } else {
                draw_vector_speaker(cr, cx, cy, sz, muted, rgb);
            }
        }
    }
}

fn draw_dual_slot_pill(
    cr: &cairo::Context,
    right_x: f64,
    top_y: f64,
    s: f64,
    active_slot: u8,
    accent: (f64, f64, f64),
) -> f64 {
    let pw = 36.0 * s;
    let ph = 18.0 * s;
    let x = right_x - pw;
    rounded_rect_path(cr, x, top_y, pw, ph, 5.0 * s);
    cr.set_source_rgba(18.0 / 255.0, 20.0 / 255.0, 28.0 / 255.0, 0.95);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.14);
    cr.set_line_width(1.0 * s);
    let _ = cr.stroke();

    let half_w = (pw - 4.0 * s) * 0.5;
    let hi_x = if active_slot == 2 {
        x + 2.0 * s + half_w
    } else {
        x + 2.0 * s
    };
    rounded_rect_path(cr, hi_x, top_y + 2.0 * s, half_w, ph - 4.0 * s, 3.5 * s);
    cr.set_source_rgba(accent.0, accent.1, accent.2, 0.92);
    let _ = cr.fill();

    let c1 = if active_slot == 1 {
        (1.0, 1.0, 1.0, 1.0)
    } else {
        (0.62, 0.65, 0.72, 1.0)
    };
    let c2 = if active_slot == 2 {
        (1.0, 1.0, 1.0, 1.0)
    } else {
        (0.62, 0.65, 0.72, 1.0)
    };
    draw_fitted_text(
        cr,
        "1",
        x + 2.0 * s,
        top_y + 3.0 * s,
        10.0 * s,
        half_w,
        true,
        pango::Alignment::Center,
        c1,
    );
    draw_fitted_text(
        cr,
        "2",
        x + 2.0 * s + half_w,
        top_y + 3.0 * s,
        10.0 * s,
        half_w,
        true,
        pango::Alignment::Center,
        c2,
    );
    pw
}

fn draw_default_pill(cr: &cairo::Context, right_x: f64, top_y: f64, s: f64) -> f64 {
    let text = "Default";
    let fs = 9.0 * s;
    let tw = measure_text_w(cr, text, fs, true);
    let pw = tw + 11.0 * s;
    let ph = 15.5 * s;
    let x = right_x - pw;
    rounded_rect_path(cr, x, top_y, pw, ph, 4.5 * s);
    cr.set_source_rgba(24.0 / 255.0, 52.0 / 255.0, 34.0 / 255.0, 0.95);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(52.0 / 255.0, 158.0 / 255.0, 82.0 / 255.0, 0.85);
    cr.set_line_width(1.0 * s);
    let _ = cr.stroke();
    draw_fitted_text(
        cr,
        text,
        x,
        top_y + 2.4 * s,
        fs,
        pw,
        true,
        pango::Alignment::Center,
        (74.0 / 255.0, 222.0 / 255.0, 128.0 / 255.0, 1.0),
    );
    pw
}

/// Renders either the curved DX radial dial or the horizontal Slider dial onto a Cairo surface.
pub fn render_dial(cr: &cairo::Context, w: f64, h: f64, p: &DialVisualParams<'_>) {
    match p.style {
        DialStyle::Dx => render_dial_dx(cr, w, h, p),
        DialStyle::Slider => render_dial_slider(cr, w, h, p),
    }
}

fn render_dial_dx(cr: &cairo::Context, w: f64, h: f64, p: &DialVisualParams<'_>) {
    let s = (w / 200.0).min(h / 100.0);
    let custom_rgb = parse_hex(p.slider_color_hex).unwrap_or((0.0, 168.0 / 255.0, 1.0));
    let pill_accent = if p.live_meter {
        (0.0, 168.0 / 255.0, 1.0)
    } else {
        custom_rgb
    };

    // 1. Midnight outer background + rounded card
    cr.set_source_rgb(17.0 / 255.0, 17.0 / 255.0, 20.0 / 255.0);
    let _ = cr.paint();

    let pad = 1.5 * s;
    let cw = w - pad * 2.0;
    let ch = h - pad * 2.0;
    rounded_rect_path(cr, pad, pad, cw, ch, 10.0 * s);
    cr.set_source_rgb(29.0 / 255.0, 29.0 / 255.0, 36.0 / 255.0);
    let _ = cr.fill();

    if p.muted {
        rounded_rect_path(cr, pad, pad, cw, ch, 10.0 * s);
        cr.set_source_rgba(239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 0.17);
        let _ = cr.fill();
    }

    rounded_rect_path(cr, pad, pad, cw, ch, 10.0 * s);
    if p.muted {
        cr.set_source_rgba(239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 0.92);
        cr.set_line_width(1.8 * s);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
        cr.set_line_width(1.2 * s);
    }
    let _ = cr.stroke();

    // 2. Curved 9-tick radial scale + recessed arc track (210° -> 330°)
    let cx = 70.0 * s;
    let cy = 104.0 * s;
    let r_outer = 44.0 * s;
    let r_inner = 39.0 * s;
    let r_arc = 47.5 * s;
    let arc_w = 7.0 * s;

    cr.set_line_cap(cairo::LineCap::Round);
    for i in 0..=8 {
        let deg = 210.0 + (i as f64) * 15.0;
        let rad = deg.to_radians();
        let (r0, r1, tw, col) = if i % 2 == 0 {
            (54.0 * s, 63.0 * s, 2.0 * s, (150.0 / 255.0, 154.0 / 255.0, 165.0 / 255.0))
        } else {
            (56.0 * s, 61.0 * s, 1.4 * s, (100.0 / 255.0, 104.0 / 255.0, 115.0 / 255.0))
        };
        cr.set_source_rgb(col.0, col.1, col.2);
        cr.set_line_width(tw);
        cr.move_to(cx + r0 * rad.cos(), cy + r0 * rad.sin());
        cr.line_to(cx + r1 * rad.cos(), cy + r1 * rad.sin());
        let _ = cr.stroke();
    }

    // Recessed track
    cr.set_source_rgb(18.0 / 255.0, 18.0 / 255.0, 24.0 / 255.0);
    cr.set_line_width(arc_w);
    cr.new_path();
    cr.arc(cx, cy, r_arc, 210.0f64.to_radians(), 330.0f64.to_radians());
    let _ = cr.stroke();

    // Unity 100% tick when Max Volume > 100%
    let max_f = p.max_pct.max(100) as f64;
    if p.max_pct > 100 {
        let unity_rad = (210.0 + 120.0 * (100.0 / max_f)).to_radians();
        cr.set_source_rgba(245.0 / 255.0, 158.0 / 255.0, 11.0 / 255.0, 0.92);
        cr.set_line_width(2.0 * s);
        cr.move_to(cx + 53.5 * s * unity_rad.cos(), cy + 53.5 * s * unity_rad.sin());
        cr.line_to(cx + 63.0 * s * unity_rad.cos(), cy + 63.0 * s * unity_rad.sin());
        let _ = cr.stroke();
    }

    // 3. Top-right pill (Dual 1/2 or Default)
    let right_edge = w - 10.0 * s;
    let right_bound = if p.dual_enabled {
        let pw = draw_dual_slot_pill(cr, right_edge, 9.0 * s, s, p.active_slot, pill_accent);
        right_edge - pw - 6.0 * s
    } else if p.is_default {
        let pw = draw_default_pill(cr, right_edge, 9.0 * s, s);
        right_edge - pw - 6.0 * s
    } else {
        right_edge
    };

    // 4. Top-left icon + title + subtitle
    let icon_sz = 24.0 * s;
    let icon_cx = 11.0 * s + icon_sz * 0.5;
    let icon_cy = 20.0 * s;
    let icon_rgb = if p.muted {
        (239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0)
    } else {
        (242.0 / 255.0, 245.0 / 255.0, 252.0 / 255.0)
    };
    draw_target_icon(
        cr,
        icon_cx,
        icon_cy,
        icon_sz,
        p.target_kind,
        p.title,
        p.node_name,
        p.custom_icon_path,
        p.desktop_icon_name,
        p.muted,
        icon_rgb,
    );

    let text_x = 41.0 * s;
    let max_title_w = (right_bound - text_x).max(36.0 * s);
    draw_fitted_text(
        cr,
        p.title,
        text_x,
        7.5 * s,
        13.0 * s,
        max_title_w,
        true,
        pango::Alignment::Left,
        (245.0 / 255.0, 247.0 / 255.0, 255.0 / 255.0, 1.0),
    );
    let sub = p.flash_text.unwrap_or(p.subtitle);
    if !sub.is_empty() {
        let sub_rgba = if p.flash_text.is_some() {
            (74.0 / 255.0, 222.0 / 255.0, 128.0 / 255.0, 1.0)
        } else {
            (161.0 / 255.0, 161.0 / 255.0, 170.0 / 255.0, 1.0)
        };
        draw_fitted_text(
            cr,
            sub,
            text_x,
            23.5 * s,
            10.0 * s,
            max_title_w,
            p.flash_text.is_some(),
            pango::Alignment::Left,
            sub_rgba,
        );
    }

    // 5. Inner knob core (Midnight Studio Slate semicircle)
    cr.new_path();
    cr.arc(cx, cy, r_outer, PI, 2.0 * PI);
    cr.close_path();
    cr.set_source_rgb(22.0 / 255.0, 22.0 / 255.0, 28.0 / 255.0);
    let _ = cr.fill();

    cr.new_path();
    cr.arc(cx, cy, r_inner, PI, 2.0 * PI);
    cr.close_path();
    cr.set_source_rgb(36.0 / 255.0, 37.0 / 255.0, 46.0 / 255.0);
    let _ = cr.fill();

    cr.new_path();
    cr.arc(cx, cy, r_inner, PI, 2.0 * PI);
    cr.set_source_rgb(62.0 / 255.0, 65.0 / 255.0, 80.0 / 255.0);
    cr.set_line_width(1.3 * s);
    let _ = cr.stroke();

    // 6. Active curved arc (Live VU: 2.0s white peek or VU gradient; Static: custom Slider Color)
    let vol_frac = (p.volume_pct.clamp(0, p.max_pct) as f64) / max_f;
    let unity_frac = (100.0 / max_f).min(1.0);
    if !p.muted && vol_frac > 0.004 {
        cr.set_line_width(arc_w);
        cr.set_line_cap(cairo::LineCap::Round);
        if p.live_meter && p.is_adjusting {
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.new_path();
            cr.arc(
                cx,
                cy,
                r_arc,
                210.0f64.to_radians(),
                (210.0 + 120.0 * vol_frac).to_radians(),
            );
            let _ = cr.stroke();
        } else if p.live_meter {
            let raw_peak = (p.peak_l.max(p.peak_r) as f64).clamp(0.0, 1.0);
            let scaled = raw_peak.min(vol_frac);
            if scaled > 0.015 {
                let total_deg = 120.0 * scaled;
                let segs = ((total_deg / 3.0).ceil() as usize).clamp(1, 42);
                let seg_deg = total_deg / segs as f64;
                for i in 0..segs {
                    let a0 = 210.0 + (i as f64) * seg_deg;
                    let a1 = (a0 + seg_deg + 0.5).min(210.0 + total_deg);
                    let frac = ((a0 + seg_deg * 0.5) - 210.0) / 120.0;
                    let (r, g, b) = if scaled >= 0.98 {
                        (1.0, 34.0 / 255.0, 34.0 / 255.0)
                    } else {
                        vu_rgb(frac)
                    };
                    cr.set_source_rgb(r, g, b);
                    cr.new_path();
                    cr.arc(cx, cy, r_arc, a0.to_radians(), a1.to_radians());
                    let _ = cr.stroke();
                }
            }
            if p.peak_hold > 0.04 {
                let h_deg = 210.0 + 120.0 * (p.peak_hold as f64).min(vol_frac);
                cr.set_source_rgb(1.0, 78.0 / 255.0, 78.0 / 255.0);
                cr.set_line_cap(cairo::LineCap::Butt);
                cr.new_path();
                cr.arc(
                    cx,
                    cy,
                    r_arc,
                    (h_deg - 1.5).max(210.0).to_radians(),
                    (h_deg + 1.5).min(330.0).to_radians(),
                );
                let _ = cr.stroke();
            }
        } else {
            // Solid volume arc in user's Custom Slider Color (+ amber boost above 100%)
            let base_frac = vol_frac.min(unity_frac);
            cr.set_source_rgb(custom_rgb.0, custom_rgb.1, custom_rgb.2);
            cr.new_path();
            cr.arc(
                cx,
                cy,
                r_arc,
                210.0f64.to_radians(),
                (210.0 + 120.0 * base_frac).to_radians(),
            );
            let _ = cr.stroke();

            if vol_frac > unity_frac + 0.005 {
                cr.set_source_rgb(245.0 / 255.0, 158.0 / 255.0, 11.0 / 255.0);
                cr.new_path();
                cr.arc(
                    cx,
                    cy,
                    r_arc,
                    (210.0 + 120.0 * unity_frac).to_radians(),
                    (210.0 + 120.0 * vol_frac).to_radians(),
                );
                let _ = cr.stroke();
            }
        }
    }

    // 7. Rotating pointer notch
    let pt_rad = (210.0 + 120.0 * vol_frac).to_radians();
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_width(2.5 * s);
    if p.muted {
        cr.set_source_rgb(239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0);
    } else {
        cr.set_source_rgb(1.0, 1.0, 1.0);
    }
    cr.move_to(cx + 25.0 * s * pt_rad.cos(), cy + 25.0 * s * pt_rad.sin());
    cr.line_to(cx + 36.0 * s * pt_rad.cos(), cy + 36.0 * s * pt_rad.sin());
    let _ = cr.stroke();

    // 8. Right-column readout
    let vol_text = format_volume_text(p.volume_pct, p.muted, p.use_db);
    let vol_rgba = if p.muted {
        (239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 1.0)
    } else if p.volume_pct > 100 {
        (251.0 / 255.0, 191.0 / 255.0, 36.0 / 255.0, 1.0)
    } else {
        (1.0, 1.0, 1.0, 1.0)
    };
    let v_sz = if p.use_db && !p.muted { 13.5 * s } else { 18.0 * s };
    draw_fitted_text(
        cr,
        &vol_text,
        128.0 * s,
        66.0 * s,
        v_sz,
        66.0 * s,
        true,
        pango::Alignment::Center,
        vol_rgba,
    );
}

fn render_dial_slider(cr: &cairo::Context, w: f64, h: f64, p: &DialVisualParams<'_>) {
    let s = (w / 200.0).min(h / 100.0);
    let custom_rgb = parse_hex(p.slider_color_hex).unwrap_or((0.0, 168.0 / 255.0, 1.0));
    let thumb_rgb = if p.live_meter {
        (61.0 / 255.0, 179.0 / 255.0, 86.0 / 255.0)
    } else {
        custom_rgb
    };

    // 1. Card container
    cr.set_source_rgb(17.0 / 255.0, 17.0 / 255.0, 20.0 / 255.0);
    let _ = cr.paint();

    let pad = 1.5 * s;
    let cw = w - pad * 2.0;
    let ch = h - pad * 2.0;
    rounded_rect_path(cr, pad, pad, cw, ch, 10.0 * s);
    cr.set_source_rgb(29.0 / 255.0, 29.0 / 255.0, 36.0 / 255.0);
    let _ = cr.fill();

    if p.muted {
        rounded_rect_path(cr, pad, pad, cw, ch, 10.0 * s);
        cr.set_source_rgba(239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 0.17);
        let _ = cr.fill();
    }

    rounded_rect_path(cr, pad, pad, cw, ch, 10.0 * s);
    if p.muted {
        cr.set_source_rgba(239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 0.92);
        cr.set_line_width(1.8 * s);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
        cr.set_line_width(1.2 * s);
    }
    let _ = cr.stroke();

    // 2. Top-right pill
    let right_edge = w - 10.0 * s;
    let right_bound = if p.dual_enabled {
        let pw = draw_dual_slot_pill(cr, right_edge, 10.0 * s, s, p.active_slot, thumb_rgb);
        right_edge - pw - 6.0 * s
    } else if p.is_default {
        let pw = draw_default_pill(cr, right_edge, 11.0 * s, s);
        right_edge - pw - 6.0 * s
    } else {
        right_edge
    };

    // 3. Top-left icon + title + subtitle
    let icon_sz = 28.0 * s;
    let icon_cx = 12.0 * s + icon_sz * 0.5;
    let icon_cy = 28.0 * s;
    let icon_rgb = if p.muted {
        (239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0)
    } else {
        (242.0 / 255.0, 245.0 / 255.0, 252.0 / 255.0)
    };
    draw_target_icon(
        cr,
        icon_cx,
        icon_cy,
        icon_sz,
        p.target_kind,
        p.title,
        p.node_name,
        p.custom_icon_path,
        p.desktop_icon_name,
        p.muted,
        icon_rgb,
    );

    let text_x = 46.0 * s;
    let max_title_w = (right_bound - text_x).max(36.0 * s);
    draw_fitted_text(
        cr,
        p.title,
        text_x,
        12.0 * s,
        13.5 * s,
        max_title_w,
        true,
        pango::Alignment::Left,
        (245.0 / 255.0, 247.0 / 255.0, 255.0 / 255.0, 1.0),
    );
    let sub = p.flash_text.unwrap_or(p.subtitle);
    if !sub.is_empty() {
        let sub_rgba = if p.flash_text.is_some() {
            (74.0 / 255.0, 222.0 / 255.0, 128.0 / 255.0, 1.0)
        } else {
            (161.0 / 255.0, 161.0 / 255.0, 170.0 / 255.0, 1.0)
        };
        draw_fitted_text(
            cr,
            sub,
            text_x,
            29.0 * s,
            10.5 * s,
            max_title_w,
            p.flash_text.is_some(),
            pango::Alignment::Left,
            sub_rgba,
        );
    }

    // 4. Bottom horizontal slider row (speaker + twin stereo VU / custom fill + thumb + readout)
    let slider_y = 75.0 * s;
    let spk_cx = 18.0 * s;
    let spk_rgb = if p.muted {
        (239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0)
    } else {
        (161.0 / 255.0, 161.0 / 255.0, 170.0 / 255.0)
    };
    draw_vector_speaker(cr, spk_cx, slider_y, 16.0 * s, p.muted, spk_rgb);

    let vol_text = format_volume_text(p.volume_pct, p.muted, p.use_db);
    let vol_font_sz = if p.use_db && !p.muted { 12.0 * s } else { 14.5 * s };
    let readout_w = measure_text_w(cr, &vol_text, vol_font_sz, true).clamp(34.0 * s, 58.0 * s);
    let readout_x = w - 10.0 * s - readout_w;
    let vol_rgba = if p.muted {
        (239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 1.0)
    } else if p.volume_pct > 100 {
        (251.0 / 255.0, 191.0 / 255.0, 36.0 / 255.0, 1.0)
    } else {
        (235.0 / 255.0, 238.0 / 255.0, 245.0 / 255.0, 1.0)
    };
    draw_fitted_text(
        cr,
        &vol_text,
        readout_x,
        slider_y - vol_font_sz * 0.62,
        vol_font_sz,
        readout_w + 2.0 * s,
        true,
        pango::Alignment::Right,
        vol_rgba,
    );

    let track_x1 = 33.0 * s;
    let track_x2 = (readout_x - 10.0 * s).max(track_x1 + 36.0 * s);
    let track_w = track_x2 - track_x1;
    let bar_h = 3.2 * s;
    let bar_gap = 3.0 * s;
    let bar_r = 1.6 * s;
    let top_y = slider_y - bar_h - bar_gap * 0.5;
    let bot_y = slider_y + bar_gap * 0.5;

    // Recessed tracks
    cr.set_source_rgb(18.0 / 255.0, 18.0 / 255.0, 24.0 / 255.0);
    rounded_rect_path(cr, track_x1, top_y, track_w, bar_h, bar_r);
    let _ = cr.fill();
    rounded_rect_path(cr, track_x1, bot_y, track_w, bar_h, bar_r);
    let _ = cr.fill();

    let max_f = p.max_pct.max(100) as f64;
    let vol_frac = (p.volume_pct.clamp(0, p.max_pct) as f64) / max_f;
    let unity_frac = (100.0 / max_f).min(1.0);
    let vol_x = track_x1 + track_w * vol_frac;
    let guide_w = (vol_x - track_x1).max(0.0);

    // Unity 100% marker when Max Volume = 150%
    if p.max_pct > 100 {
        let ux = track_x1 + track_w * unity_frac;
        cr.set_source_rgba(245.0 / 255.0, 158.0 / 255.0, 11.0 / 255.0, 0.75);
        cr.set_line_width(1.2 * s);
        cr.move_to(ux, top_y - 3.0 * s);
        cr.line_to(ux, bot_y + bar_h + 3.0 * s);
        let _ = cr.stroke();
    }

    if guide_w > 1.0 {
        if p.muted {
            cr.set_source_rgb(100.0 / 255.0, 52.0 / 255.0, 56.0 / 255.0);
            rounded_rect_path(cr, track_x1, top_y, guide_w, bar_h, bar_r);
            let _ = cr.fill();
            rounded_rect_path(cr, track_x1, bot_y, guide_w, bar_h, bar_r);
            let _ = cr.fill();
        } else if p.live_meter {
            // Recessed guide fill under live stereo VU
            cr.set_source_rgb(48.0 / 255.0, 50.0 / 255.0, 64.0 / 255.0);
            rounded_rect_path(cr, track_x1, top_y, guide_w, bar_h, bar_r);
            let _ = cr.fill();
            rounded_rect_path(cr, track_x1, bot_y, guide_w, bar_h, bar_r);
            let _ = cr.fill();

            let p65 = track_x1 + track_w * 0.65;
            let p85 = track_x1 + track_w * 0.85;
            let draw_vu_bar = |y: f64, peak: f32| {
                let eff = (peak as f64).clamp(0.0, 1.0).min(vol_frac);
                let mx = (track_x1 + track_w * eff).min(vol_x);
                if mx <= track_x1 + 0.5 {
                    return;
                }
                let gx2 = mx.min(p65);
                if gx2 > track_x1 {
                    cr.set_source_rgb(61.0 / 255.0, 179.0 / 255.0, 86.0 / 255.0);
                    rounded_rect_path(cr, track_x1, y, gx2 - track_x1, bar_h, bar_r);
                    let _ = cr.fill();
                }
                if mx > p65 {
                    let yx2 = mx.min(p85);
                    cr.set_source_rgb(242.0 / 255.0, 191.0 / 255.0, 51.0 / 255.0);
                    cr.rectangle(p65, y, yx2 - p65, bar_h);
                    let _ = cr.fill();
                }
                if mx > p85 {
                    cr.set_source_rgb(242.0 / 255.0, 76.0 / 255.0, 64.0 / 255.0);
                    rounded_rect_path(cr, p85, y, mx - p85, bar_h, bar_r);
                    let _ = cr.fill();
                }
            };
            draw_vu_bar(top_y, p.peak_l);
            draw_vu_bar(bot_y, p.peak_r);
        } else {
            // Custom Slider Color fill (+ amber boost above 100%)
            let base_w = (track_w * vol_frac.min(unity_frac)).max(0.0);
            cr.set_source_rgb(custom_rgb.0, custom_rgb.1, custom_rgb.2);
            rounded_rect_path(cr, track_x1, top_y, base_w, bar_h, bar_r);
            let _ = cr.fill();
            rounded_rect_path(cr, track_x1, bot_y, base_w, bar_h, bar_r);
            let _ = cr.fill();
            if vol_frac > unity_frac + 0.005 {
                let bx = track_x1 + track_w * unity_frac;
                let bw = (vol_x - bx).max(0.0);
                cr.set_source_rgb(245.0 / 255.0, 158.0 / 255.0, 11.0 / 255.0);
                rounded_rect_path(cr, bx, top_y, bw, bar_h, bar_r);
                let _ = cr.fill();
                rounded_rect_path(cr, bx, bot_y, bw, bar_h, bar_r);
                let _ = cr.fill();
            }
        }
    }

    // Fader thumb knob
    let thumb_r = 6.2 * s;
    cr.new_path();
    cr.arc(vol_x, slider_y + 1.4 * s, thumb_r, 0.0, 2.0 * PI);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.38);
    let _ = cr.fill();

    cr.new_path();
    cr.arc(vol_x, slider_y, thumb_r, 0.0, 2.0 * PI);
    if p.muted {
        cr.set_source_rgb(88.0 / 255.0, 88.0 / 255.0, 98.0 / 255.0);
    } else {
        cr.set_source_rgb(thumb_rgb.0, thumb_rgb.1, thumb_rgb.2);
    }
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.90);
    cr.set_line_width(1.3 * s);
    let _ = cr.stroke();
}

/// Renders either the Top (`+`) or Bottom (`-`) half of an auto-stitched `1×2` vertical volume
/// slider onto a strictly transparent canvas so custom Stream Deck page wallpapers shine cleanly
/// underneath both around the fader and through the hollow circular thumb ring.
pub fn render_key_vertical_slider(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    p: &VerticalSliderVisualParams<'_>,
) {
    // Strictly transparent backdrop — only apply a subtle translucent crimson tint when muted
    if p.muted {
        cr.set_source_rgba(239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 0.16);
        let _ = cr.paint();
    }

    let custom_rgb = parse_hex(p.slider_color_hex).unwrap_or((1.0, 1.0, 1.0));
    let active_rgb = if p.muted {
        (239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0)
    } else if p.live_meter {
        (1.0, 1.0, 1.0)
    } else {
        custom_rgb
    };

    let max_f = p.max_pct.max(100) as f64;
    let vol_frac = (p.volume_pct.clamp(0, p.max_pct) as f64) / max_f;
    let unity_frac = (100.0 / max_f).min(1.0);

    // Virtual vertical span: 2 keys + physical bezel gap (~13% of key height)
    let bezel_gap = h * 0.13;
    let vh = 2.0 * h + bezel_gap;
    let y_shift = if p.is_top { 0.0 } else { h + bezel_gap };

    let cx = w * 0.5;
    let track_w = w * 0.155;
    let track_r = track_w * 0.5;
    let thumb_r = if p.show_label { w * 0.122 } else { w * 0.132 };
    let stroke_w = (w * 0.042).max(2.1);
    let thumb_outer = thumb_r + stroke_w * 0.5;

    // Reserve guaranteed clearance above/below the circular thumb at 100% and 0%
    // so the knob ring never overlaps custom top labels or bottom volume readouts.
    let pad_top = if p.show_label {
        h * 0.24 + thumb_outer
    } else {
        h * 0.06 + thumb_outer
    };
    let pad_bot = if p.show_label {
        h * 0.25 + thumb_outer
    } else {
        h * 0.06 + thumb_outer
    };
    let top_y = pad_top;
    let bot_y = (vh - pad_bot).max(top_y + 16.0);
    let track_len = bot_y - top_y;
    let thumb_y = bot_y - track_len * vol_frac;

    // Isolate the slider track + hollow thumb cutout in an offscreen Cairo group so
    // `Operator::Clear` erases ONLY the track behind the hollow thumb — preserving any
    // pre-painted page wallpaper tile on physical Stream Deck hardware (`hardware.rs`)
    // as well as full alpha transparency on the Studio GTK4 canvas (`canvas.rs`).
    cr.push_group();
    let _ = cr.save();
    cr.translate(0.0, -y_shift);

    // 1. Filled active lower portion (clipped cleanly to the pill track)
    let fill_h = (bot_y - thumb_y).max(0.0);
    if fill_h > 0.5 {
        let _ = cr.save();
        rounded_rect_path(cr, cx - track_w * 0.5, top_y, track_w, track_len, track_r);
        cr.clip();

        if p.muted {
            cr.set_source_rgb(239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0);
            cr.rectangle(cx - track_w * 0.5, thumb_y, track_w, fill_h);
            let _ = cr.fill();
        } else if p.live_meter {
            // Subtle track fill up to thumb
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.24);
            cr.rectangle(cx - track_w * 0.5, thumb_y, track_w, fill_h);
            let _ = cr.fill();

            // Live VU gradient rising from bottom up to min(peak, vol_frac)
            let eff = (p.peak as f64).clamp(0.0, 1.0).min(vol_frac);
            if eff > 0.01 {
                let vu_h = track_len * eff;
                let segs = ((vu_h / 4.0).ceil() as usize).clamp(1, 48);
                let sh = vu_h / segs as f64;
                for i in 0..segs {
                    let frac = ((i as f64) + 0.5) / segs as f64 * eff;
                    let (r, g, b) = vu_rgb(frac);
                    let sy = bot_y - (i as f64 + 1.0) * sh;
                    cr.set_source_rgb(r, g, b);
                    cr.rectangle(cx - track_w * 0.5, sy, track_w, sh + 0.8);
                    let _ = cr.fill();
                }
            }
            if p.peak_hold > 0.03 {
                let hy = bot_y - track_len * (p.peak_hold as f64).min(vol_frac);
                cr.set_source_rgb(1.0, 78.0 / 255.0, 78.0 / 255.0);
                cr.rectangle(cx - track_w * 0.5, hy - 1.5, track_w, 3.0);
                let _ = cr.fill();
            }
        } else {
            // Solid fill in Custom Slider Color (+ amber boost zone above 100%)
            let base_frac = vol_frac.min(unity_frac);
            let base_y = bot_y - track_len * base_frac;
            cr.set_source_rgb(custom_rgb.0, custom_rgb.1, custom_rgb.2);
            cr.rectangle(cx - track_w * 0.5, base_y, track_w, bot_y - base_y);
            let _ = cr.fill();

            if vol_frac > unity_frac + 0.005 {
                cr.set_source_rgb(245.0 / 255.0, 158.0 / 255.0, 11.0 / 255.0);
                cr.rectangle(cx - track_w * 0.5, thumb_y, track_w, base_y - thumb_y);
                let _ = cr.fill();
            }
        }
        let _ = cr.restore();
    }

    // 2. Hollow pill outline for full track (sleek minimalist fader silhouette)
    rounded_rect_path(cr, cx - track_w * 0.5, top_y, track_w, track_len, track_r);
    cr.set_source_rgba(active_rgb.0, active_rgb.1, active_rgb.2, if p.muted { 0.85 } else { 0.92 });
    cr.set_line_width((w * 0.032).max(1.8));
    let _ = cr.stroke();

    // Unity 100% horizontal tick when Max Volume = 150%
    if p.max_pct > 100 {
        let uy = bot_y - track_len * unity_frac;
        cr.set_source_rgba(245.0 / 255.0, 158.0 / 255.0, 11.0 / 255.0, 0.90);
        cr.set_line_width((w * 0.022).max(1.5));
        cr.set_line_cap(cairo::LineCap::Round);
        cr.move_to(cx - track_w * 0.95, uy);
        cr.line_to(cx + track_w * 0.95, uy);
        let _ = cr.stroke();
    }

    // 3. Circular hollow-ring fader thumb with true transparent interior cutout
    {
        let _ = cr.save();
        cr.set_operator(cairo::Operator::Clear);
        cr.new_path();
        cr.arc(cx, thumb_y, thumb_r + stroke_w * 0.5, 0.0, 2.0 * PI);
        let _ = cr.fill();
        let _ = cr.restore();
    }

    cr.new_path();
    cr.arc(cx, thumb_y, thumb_r, 0.0, 2.0 * PI);
    let thumb_ring_rgb = if p.muted {
        (239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0)
    } else if !p.live_meter && p.volume_pct > 100 {
        (251.0 / 255.0, 191.0 / 255.0, 36.0 / 255.0)
    } else {
        active_rgb
    };
    cr.set_source_rgb(thumb_ring_rgb.0, thumb_ring_rgb.1, thumb_ring_rgb.2);
    cr.set_line_width(stroke_w);
    let _ = cr.stroke();

    let _ = cr.restore();
    let _ = cr.pop_group_to_source();
    let _ = cr.paint();

    // 4. Optional micro-labels with crisp drop shadow for legibility over custom wallpapers
    if p.show_label {
        if p.is_top {
            let fs = (w * 0.125).clamp(9.0, 15.0);
            draw_fitted_text(
                cr,
                p.title,
                w * 0.06,
                h * 0.04 + 1.0,
                fs,
                w * 0.88,
                true,
                pango::Alignment::Center,
                (0.0, 0.0, 0.0, 0.72),
            );
            draw_fitted_text(
                cr,
                p.title,
                w * 0.06,
                h * 0.04,
                fs,
                w * 0.88,
                true,
                pango::Alignment::Center,
                (0.92, 0.94, 0.98, 0.98),
            );
        } else {
            let txt = format_volume_text(p.volume_pct, p.muted, p.use_db);
            let col = if p.muted {
                (239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 1.0)
            } else {
                (0.94, 0.96, 1.0, 0.98)
            };
            let fs = (w * 0.135).clamp(9.0, 16.0);
            draw_fitted_text(
                cr,
                &txt,
                w * 0.06,
                h * 0.80 + 1.0,
                fs,
                w * 0.88,
                true,
                pango::Alignment::Center,
                (0.0, 0.0, 0.0, 0.75),
            );
            draw_fitted_text(
                cr,
                &txt,
                w * 0.06,
                h * 0.80,
                fs,
                w * 0.88,
                true,
                pango::Alignment::Center,
                col,
            );
        }
    }
}

/// Renders standalone `1×1` LCD keys (`Mute Toggle`, `Set Volume`, `Switch Default Device`)
/// onto a strictly transparent canvas so custom Stream Deck page wallpapers shine cleanly through.
pub fn render_key_standalone(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    p: &StandaloneKeyVisualParams<'_>,
) {
    let s = w.min(h) / 112.0;
    let custom_rgb = parse_hex(p.slider_color_hex).unwrap_or((0.0, 168.0 / 255.0, 1.0));
    let effective_vu = p.live_meter && p.key_mode == KeyMode::MuteToggle;
    let accent = if effective_vu {
        (61.0 / 255.0, 179.0 / 255.0, 86.0 / 255.0)
    } else {
        custom_rgb
    };

    // Strictly transparent backdrop when unmuted; translucent crimson alert frame when muted
    if p.muted && p.key_mode == KeyMode::MuteToggle {
        rounded_rect_path(cr, 2.0 * s, 2.0 * s, w - 4.0 * s, h - 4.0 * s, 14.0 * s);
        cr.set_source_rgba(239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 0.22);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 0.85);
        cr.set_line_width(2.0 * s);
        let _ = cr.stroke();
    }

    // Top device title with soft drop shadow for legibility over any deck wallpaper
    draw_fitted_text(
        cr,
        p.title,
        7.0 * s,
        9.0 * s,
        12.5 * s,
        w - 14.0 * s,
        true,
        pango::Alignment::Center,
        (0.0, 0.0, 0.0, 0.75),
    );
    draw_fitted_text(
        cr,
        p.title,
        7.0 * s,
        8.0 * s,
        12.5 * s,
        w - 14.0 * s,
        true,
        pango::Alignment::Center,
        (0.95, 0.96, 1.0, 0.98),
    );

    // Center curved DX mini-arc + icon
    let cx = w * 0.5;
    let cy = h * 0.53;
    let arc_r = 28.0 * s;
    let arc_w = 5.0 * s;
    let a_start = 145.0f64.to_radians();
    let a_sweep = 250.0f64;

    cr.set_line_cap(cairo::LineCap::Round);
    // Subtle dark backing halo under track for crisp separation over busy wallpapers
    cr.set_line_width(arc_w + 2.0 * s);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.42);
    cr.new_path();
    cr.arc(cx, cy, arc_r, a_start, (145.0 + a_sweep).to_radians());
    let _ = cr.stroke();

    cr.set_line_width(arc_w);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.20);
    cr.new_path();
    cr.arc(cx, cy, arc_r, a_start, (145.0 + a_sweep).to_radians());
    let _ = cr.stroke();

    let max_f = p.max_pct.max(100) as f64;
    let display_vol = if p.key_mode == KeyMode::SetVolume {
        p.preset_pct
    } else {
        p.volume_pct
    };
    let frac = (display_vol.clamp(0, p.max_pct) as f64) / max_f;
    if !p.muted && frac > 0.005 {
        let arc_rgb = if effective_vu && p.peak > 0.02 {
            vu_rgb((p.peak as f64).min(frac))
        } else if display_vol > 100 {
            (245.0 / 255.0, 158.0 / 255.0, 11.0 / 255.0)
        } else {
            accent
        };
        let fill_frac = if effective_vu && p.peak > 0.02 {
            (p.peak as f64).min(frac)
        } else {
            frac
        };
        cr.set_source_rgb(arc_rgb.0, arc_rgb.1, arc_rgb.2);
        cr.new_path();
        cr.arc(cx, cy, arc_r, a_start, (145.0 + a_sweep * fill_frac).to_radians());
        let _ = cr.stroke();
    }

    let icon_rgb = if p.muted && p.key_mode == KeyMode::MuteToggle {
        (239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0)
    } else {
        (0.95, 0.96, 1.0)
    };
    draw_target_icon(
        cr,
        cx,
        cy,
        28.0 * s,
        p.target_kind,
        p.title,
        p.node_name,
        p.custom_icon_path,
        p.desktop_icon_name,
        p.muted && p.key_mode == KeyMode::MuteToggle,
        icon_rgb,
    );

    // Bottom status readout with soft drop shadow
    let bottom_txt = match p.key_mode {
        KeyMode::MuteToggle => format_volume_text(p.volume_pct, p.muted, p.use_db),
        KeyMode::SetVolume => format!("SET {}%", p.preset_pct.clamp(0, p.max_pct)),
        KeyMode::SwitchDevice => {
            if p.dual_enabled {
                format!("DEV {}/2", p.active_slot)
            } else {
                "SWITCH".to_string()
            }
        }
    };
    let bottom_col = if p.muted && p.key_mode == KeyMode::MuteToggle {
        (239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0, 1.0)
    } else {
        (0.95, 0.97, 1.0, 1.0)
    };
    let bottom_fs = if p.use_db && !p.muted { 12.0 * s } else { 14.0 * s };
    draw_fitted_text(
        cr,
        &bottom_txt,
        6.0 * s,
        h - 22.0 * s,
        bottom_fs,
        w - 12.0 * s,
        true,
        pango::Alignment::Center,
        (0.0, 0.0, 0.0, 0.78),
    );
    draw_fitted_text(
        cr,
        &bottom_txt,
        6.0 * s,
        h - 23.0 * s,
        bottom_fs,
        w - 12.0 * s,
        true,
        pango::Alignment::Center,
        bottom_col,
    );
}
