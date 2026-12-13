use crate::models::{DeviceKind, KeyImageFormat, PageWallpaperMode};
use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, RgbImage, RgbaImage};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

/// Applies hardware orientation transform in exact python-elgato-streamdeck PILHelper order:
/// 1. Counter-clockwise rotation (PIL `rotate(angle)` is CCW -> Rust `rotate270` for 90° CCW)
/// 2. Horizontal flip (`flip[0]`)
/// 3. Vertical flip (`flip[1]`)
pub fn apply_hardware_transform(
    mut img: RgbImage,
    rotation_ccw: u16,
    flip_x: bool,
    flip_y: bool,
) -> RgbImage {
    match rotation_ccw % 360 {
        90 => img = image::imageops::rotate270(&img),
        180 => image::imageops::rotate180_in_place(&mut img),
        270 => img = image::imageops::rotate90(&img),
        _ => {}
    }
    match (flip_x, flip_y) {
        (true, true) => image::imageops::rotate180_in_place(&mut img),
        (true, false) => image::imageops::flip_horizontal_in_place(&mut img),
        (false, true) => image::imageops::flip_vertical_in_place(&mut img),
        (false, false) => {}
    }
    img
}

/// Encodes an RGB image into the native byte format required by a Stream Deck model (JPEG or 24-bit BMP)
pub fn encode_hardware_image(img: &RgbImage, format: KeyImageFormat, jpeg_quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    match format {
        KeyImageFormat::Bmp => {
            let mut encoder = image::codecs::bmp::BmpEncoder::new(&mut out);
            let _ = encoder.encode(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgb8,
            );
        }
        KeyImageFormat::Jpeg => {
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, jpeg_quality);
            let _ = encoder.encode_image(img);
        }
    }
    out
}

/// Alpha-composites an RGBA image over an opaque background RGB color for hardware LCD/OLED
/// encoding so transparent animated WebP/APNG/GIF stickers never show white fringe artifacts.
fn rgba_over_bg_to_rgb8(img: &RgbaImage, bg: [u8; 3]) -> RgbImage {
    let (w, h) = img.dimensions();
    let src = img.as_raw();
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    let bg_r = bg[0] as u32;
    let bg_g = bg[1] as u32;
    let bg_b = bg[2] as u32;
    for px in src.chunks_exact(4) {
        let a = px[3] as u32;
        if a == 255 {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        } else if a == 0 {
            rgb.push(bg[0]);
            rgb.push(bg[1]);
            rgb.push(bg[2]);
        } else {
            let inv = 255 - a;
            rgb.push(((px[0] as u32 * a + bg_r * inv + 127) / 255) as u8);
            rgb.push(((px[1] as u32 * a + bg_g * inv + 127) / 255) as u8);
            rgb.push(((px[2] as u32 * a + bg_b * inv + 127) / 255) as u8);
        }
    }
    RgbImage::from_raw(w, h, rgb).unwrap_or_else(|| RgbImage::new(w, h))
}

/// Alpha-composites an RGBA image over opaque black for hardware LCD/OLED encoding so transparent
/// animated WebP/APNG/GIF stickers never show white fringe artifacts.
fn rgba_over_black_to_rgb8(img: &RgbaImage) -> RgbImage {
    rgba_over_bg_to_rgb8(img, [0, 0, 0])
}

#[derive(Debug, Clone)]
pub struct GifAnimation {
    pub frames: Vec<(Vec<u8>, u32)>, // (encoded_bytes, delay_ms)
}

/// Decoded animated wallpaper frames sized to the device's logical touchscreen dimensions
/// (`800x100` on Stream Deck +, `1200x100` on Stream Deck + XL), ready for live per-frame
/// compositing underneath panoramic Touch Strip actions (e.g., TouchPulse) and per-dial cards.
#[derive(Debug, Clone)]
pub struct TouchscreenRgbAnimation {
    pub frames: Vec<(RgbImage, u32)>, // (logical unrotated RGB image, delay_ms)
}

const MAX_ANIM_FRAMES: usize = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnimatedContainer {
    Gif,
    WebP,
    Apng,
}

fn detect_animated_container(path: &str) -> Option<AnimatedContainer> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".gif") {
        Some(AnimatedContainer::Gif)
    } else if lower.ends_with(".webp") {
        Some(AnimatedContainer::WebP)
    } else if lower.ends_with(".apng") || lower.ends_with(".png") {
        Some(AnimatedContainer::Apng)
    } else {
        None
    }
}

fn decode_animated_frames(path: &str, min_delay_ms: u32) -> Option<Vec<(RgbaImage, u32)>> {
    let container = detect_animated_container(path)?;
    if !Path::new(path).exists() {
        return None;
    }
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);

    let raw_frames: Vec<image::Frame> = match container {
        AnimatedContainer::Gif => {
            let decoder = GifDecoder::new(reader).ok()?;
            decoder
                .into_frames()
                .take(MAX_ANIM_FRAMES)
                .filter_map(|r| r.ok())
                .collect()
        }
        AnimatedContainer::WebP => {
            let decoder = WebPDecoder::new(reader).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            decoder
                .into_frames()
                .take(MAX_ANIM_FRAMES)
                .filter_map(|r| r.ok())
                .collect()
        }
        AnimatedContainer::Apng => {
            let decoder = PngDecoder::new(reader).ok()?;
            if !decoder.is_apng().unwrap_or(false) {
                return None;
            }
            let apng = decoder.apng().ok()?;
            apng.into_frames()
                .take(MAX_ANIM_FRAMES)
                .filter_map(|r| r.ok())
                .collect()
        }
    };

    if raw_frames.len() <= 1 {
        return None;
    }

    let mut out = Vec::with_capacity(raw_frames.len());
    for f in raw_frames {
        let (num, denom) = f.delay().numer_denom_ms();
        let delay_ms = if denom == 0 {
            num.max(min_delay_ms)
        } else {
            (num / denom).max(min_delay_ms)
        };
        out.push((f.into_buffer(), delay_ms));
    }
    Some(out)
}

impl GifAnimation {
    /// Fast extension check for formats that can contain multi-frame animations (`.gif`, `.webp`, `.png`, `.apng`).
    pub fn may_be_animated(path: &str) -> bool {
        detect_animated_container(path).is_some()
    }

    /// Fast header check whether a media file is a multi-frame animated GIF, animated WebP, or APNG.
    /// Returns `false` immediately for non-animated formats and static 1-frame PNG/WebP/GIF files.
    pub fn is_animated_media(path: &str) -> bool {
        let Some(container) = detect_animated_container(path) else {
            return false;
        };
        if !Path::new(path).exists() {
            return false;
        }
        let Ok(file) = File::open(path) else {
            return false;
        };
        let reader = BufReader::new(file);
        match container {
            AnimatedContainer::Gif => {
                let Ok(decoder) = GifDecoder::new(reader) else {
                    return false;
                };
                decoder.into_frames().take(2).filter_map(|r| r.ok()).count() > 1
            }
            AnimatedContainer::WebP => {
                let Ok(decoder) = WebPDecoder::new(reader) else {
                    return false;
                };
                if !decoder.has_animation() {
                    return false;
                }
                decoder.into_frames().take(2).filter_map(|r| r.ok()).count() > 1
            }
            AnimatedContainer::Apng => {
                let Ok(decoder) = PngDecoder::new(reader) else {
                    return false;
                };
                if !decoder.is_apng().unwrap_or(false) {
                    return false;
                }
                let Ok(apng) = decoder.apng() else {
                    return false;
                };
                apng.into_frames().take(2).filter_map(|r| r.ok()).count() > 1
            }
        }
    }

    pub fn load_key_gif(path: &str, kind: DeviceKind) -> Option<Self> {
        let (w, h) = kind.key_image_size()?;
        let raw_frames = decode_animated_frames(path, 30)?;

        let (rot_ccw, flip_x, flip_y) = kind.key_image_transform();
        let format = kind.key_image_format();
        let mut frames = Vec::with_capacity(raw_frames.len());
        for (rgba, delay_ms) in raw_frames {
            let resized = image::imageops::resize(&rgba, w, h, image::imageops::FilterType::Triangle);
            let rgb = rgba_over_black_to_rgb8(&resized);
            let transformed = apply_hardware_transform(rgb, rot_ccw, flip_x, flip_y);
            let encoded = encode_hardware_image(&transformed, format, 90);
            frames.push((encoded, delay_ms));
        }

        Some(Self { frames })
    }

    #[allow(dead_code)]
    pub fn load_touchscreen_gif(path: &str, kind: DeviceKind) -> Option<Self> {
        let rgb_anim = Self::load_touchscreen_rgb_frames(path, kind, None)?;
        let rot_ccw = kind.touchscreen_rotation_ccw();
        let frames = rgb_anim
            .frames
            .into_iter()
            .map(|(rgb, delay_ms)| {
                let transformed = apply_hardware_transform(rgb, rot_ccw, false, false);
                let encoded = encode_hardware_image(&transformed, KeyImageFormat::Jpeg, 92);
                (encoded, delay_ms)
            })
            .collect();

        Some(Self { frames })
    }

    /// Loads an animated GIF/WebP/APNG Touch Strip wallpaper as resized logical RGB frames
    /// (pre-composited over optional `strip_bg` color) so the hardware animation loop can
    /// live-composite panoramic Touch Strip actions (e.g., TouchPulse) or per-dial overlays on top.
    pub fn load_touchscreen_rgb_frames(
        path: &str,
        kind: DeviceKind,
        strip_bg: Option<[u8; 3]>,
    ) -> Option<TouchscreenRgbAnimation> {
        let (w, h) = kind.touchscreen_size()?;
        let raw_frames = decode_animated_frames(path, 20)?;
        let bg = strip_bg.unwrap_or([0, 0, 0]);

        let mut frames = Vec::with_capacity(raw_frames.len());
        for (rgba, delay_ms) in raw_frames {
            let resized = image::imageops::resize(&rgba, w, h, image::imageops::FilterType::Triangle);
            let rgb = rgba_over_bg_to_rgb8(&resized, bg);
            frames.push((rgb, delay_ms));
        }

        Some(TouchscreenRgbAnimation { frames })
    }
}

#[derive(Debug, Clone)]
pub struct RawGifFrame {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub delay_ms: u32,
}

impl GifAnimation {
    pub fn load_key_gif_raw(path: &str, dim: u32, radius: f64) -> Option<Vec<RawGifFrame>> {
        Self::load_rect_animation_raw(path, dim, dim, radius)
    }

    /// Decodes an animated GIF, animated WebP, or APNG into resized RGBA8888 frames with
    /// optional rounded-corner masking for Studio Canvas & Inspector preview playback.
    pub fn load_rect_animation_raw(
        path: &str,
        width: u32,
        height: u32,
        radius: f64,
    ) -> Option<Vec<RawGifFrame>> {
        if width == 0 || height == 0 {
            return None;
        }
        let raw_frames = decode_animated_frames(path, 30)?;

        // Precompute transparent rounded-corner pixel offsets ONCE instead of evaluating float math on every frame
        let corner_mask: Vec<usize> = if radius > 0.0 {
            let r = (radius as f32).min(width as f32 * 0.5).min(height as f32 * 0.5);
            let r2 = r * r;
            let wf = width as f32;
            let hf = height as f32;
            let mut masked = Vec::new();
            for y in 0..height {
                let yf = y as f32 + 0.5;
                if yf >= r && yf <= hf - r {
                    continue;
                }
                for x in 0..width {
                    let xf = x as f32 + 0.5;
                    let in_tl = xf < r && yf < r && (xf - r).powi(2) + (yf - r).powi(2) > r2;
                    let in_tr = xf > wf - r && yf < r && (xf - (wf - r)).powi(2) + (yf - r).powi(2) > r2;
                    let in_bl = xf < r && yf > hf - r && (xf - r).powi(2) + (yf - (hf - r)).powi(2) > r2;
                    let in_br = xf > wf - r && yf > hf - r && (xf - (wf - r)).powi(2) + (yf - (hf - r)).powi(2) > r2;
                    if in_tl || in_tr || in_bl || in_br {
                        masked.push(((y * width + x) * 4) as usize);
                    }
                }
            }
            masked
        } else {
            Vec::new()
        };

        let mut frames = Vec::with_capacity(raw_frames.len());
        for (rgba, delay_ms) in raw_frames {
            let resized = image::imageops::resize(&rgba, width, height, image::imageops::FilterType::Triangle);
            let mut raw = resized.into_raw();

            for &off in &corner_mask {
                raw[off] = 0;
                raw[off + 1] = 0;
                raw[off + 2] = 0;
                raw[off + 3] = 0;
            }

            frames.push(RawGifFrame {
                rgba: raw,
                width,
                height,
                delay_ms,
            });
        }

        Some(frames)
    }
}

// ========================= Page Wallpaper Slicing (Static + Animated) =========================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WallpaperRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Bezel-compensated virtual canvas geometry for slicing a single page wallpaper across
/// every LCD key (and optionally the Touch Strip on Stream Deck + / Stream Deck + XL).
#[derive(Debug, Clone)]
pub struct DeckWallpaperLayout {
    #[cfg_attr(not(test), allow(dead_code))]
    pub mode: PageWallpaperMode,
    pub canvas_w: u32,
    pub canvas_h: u32,
    pub key_w: u32,
    pub key_h: u32,
    pub key_rects: Vec<WallpaperRect>,
    pub touch_rect: Option<WallpaperRect>,
    pub touch_native: Option<(u32, u32)>,
}

impl DeckWallpaperLayout {
    pub fn for_device(kind: DeviceKind, requested_mode: PageWallpaperMode) -> Option<Self> {
        if !kind.is_visual() {
            return None;
        }
        let (key_w, key_h) = kind.key_image_size()?;
        let (rows, cols) = kind.grid_dimensions();
        let mode = if kind.has_touchscreen() {
            requested_mode
        } else {
            PageWallpaperMode::GridOnly
        };

        let (cell_w, cell_h, gap_x, gap_y, canvas_w, grid_h, strip_gap, touch_native) = match kind {
            DeviceKind::StreamDeckPlus => {
                // 4 * 182 + 3 * 24 = 800 (exact native Touch Strip width); 2 * 182 + 24 = 388
                (182u32, 182u32, 24u32, 24u32, 800u32, 388u32, 32u32, kind.touchscreen_size())
            }
            DeviceKind::StreamDeckPlusXL => {
                // 9 * 120 + 8 * 15 = 1200 (exact native Touch Strip width); 4 * 120 + 3 * 15 = 525
                (120u32, 120u32, 15u32, 15u32, 1200u32, 525u32, 25u32, kind.touchscreen_size())
            }
            _ => {
                let gap = match kind {
                    DeviceKind::StreamDeckStudio => ((key_w as f64) * 0.12).round() as u32,
                    _ => ((key_w as f64) * 0.14).round() as u32,
                }
                .max(4);
                let cw = cols as u32 * key_w + (cols as u32).saturating_sub(1) * gap;
                let gh = rows as u32 * key_h + (rows as u32).saturating_sub(1) * gap;
                (key_w, key_h, gap, gap, cw, gh, 0u32, None)
            }
        };

        let mut key_rects = Vec::with_capacity(rows * cols);
        for r in 0..rows {
            for c in 0..cols {
                key_rects.push(WallpaperRect {
                    x: c as u32 * (cell_w + gap_x),
                    y: r as u32 * (cell_h + gap_y),
                    w: cell_w,
                    h: cell_h,
                });
            }
        }

        let (canvas_h, touch_rect, active_touch_native) = match (mode, touch_native) {
            (PageWallpaperMode::GridAndTouchStrip, Some((tw, th))) => {
                let ty = grid_h + strip_gap;
                (
                    ty + th,
                    Some(WallpaperRect {
                        x: 0,
                        y: ty,
                        w: canvas_w,
                        h: th,
                    }),
                    Some((tw, th)),
                )
            }
            _ => (grid_h, None, None),
        };

        Some(Self {
            mode,
            canvas_w,
            canvas_h,
            key_w,
            key_h,
            key_rects,
            touch_rect,
            touch_native: active_touch_native,
        })
    }

    /// Returns `(1x_w, 1x_h, 2x_w, 2x_h)` recommended creator dimensions for the Configure Page hint.
    pub fn recommended_dimensions(&self) -> (u32, u32, u32, u32) {
        (
            self.canvas_w,
            self.canvas_h,
            self.canvas_w * 2,
            self.canvas_h * 2,
        )
    }
}

/// Reason why automatic page wallpaper coverage picked `GridOnly` vs `GridAndTouchStrip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperModeDetectionReason {
    /// Device has no touchscreen; always `GridOnly`.
    NonTouchDevice,
    /// Filename stem contained an explicit creator hint (e.g. `_buttons`, `_buttons_only`, `_full`, `_touchstrip`).
    FilenameHint,
    /// Image dimensions / aspect ratio closely matched the device's `GridOnly` or `GridAndTouchStrip` canvas.
    DimensionsMatch(u32, u32),
    /// Generic image dimensions on a page that already has an explicit Touch Strip backdrop.
    ExistingTouchStripOverride(Option<(u32, u32)>),
    /// Generic image dimensions with no conflicting Touch Strip override; defaulted to full deck.
    DefaultFull(Option<(u32, u32)>),
}

/// Result of automatic page wallpaper coverage detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectedWallpaperMode {
    pub mode: PageWallpaperMode,
    pub reason: WallpaperModeDetectionReason,
}

impl DetectedWallpaperMode {
    /// Short human-readable summary shown in the Configure Page dialog right after picking a file.
    pub fn detection_summary(self) -> Option<String> {
        let mode_lbl = match self.mode {
            PageWallpaperMode::GridAndTouchStrip => "Buttons + Touch Strip",
            PageWallpaperMode::GridOnly => "Buttons Only",
        };
        match self.reason {
            WallpaperModeDetectionReason::NonTouchDevice => None,
            WallpaperModeDetectionReason::FilenameHint => {
                Some(format!("Auto-detected from filename → {mode_lbl}"))
            }
            WallpaperModeDetectionReason::DimensionsMatch(w, h) => {
                Some(format!("Auto-detected from {w}×{h} px → {mode_lbl}"))
            }
            WallpaperModeDetectionReason::ExistingTouchStripOverride(Some((w, h))) => Some(format!(
                "{w}×{h} px — kept Touch Strip independent (page already has a custom Touch Strip background)"
            )),
            WallpaperModeDetectionReason::ExistingTouchStripOverride(None) => Some(
                "Kept Touch Strip independent (page already has a custom Touch Strip background)"
                    .to_string(),
            ),
            WallpaperModeDetectionReason::DefaultFull(Some((w, h))) => Some(format!(
                "{w}×{h} px — spans full deck by default (toggle switch above to restrict to buttons)"
            )),
            WallpaperModeDetectionReason::DefaultFull(None) => None,
        }
    }
}

fn detect_wallpaper_mode_from_filename(path_or_name: &str) -> Option<PageWallpaperMode> {
    let stem = std::path::Path::new(path_or_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(path_or_name)
        .to_ascii_lowercase();
    let tokens: Vec<&str> = stem
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return None;
    }

    let has_token = |needle: &str| tokens.contains(&needle);
    let has_pair = |a: &str, b: &str| tokens.windows(2).any(|w| w[0] == a && w[1] == b);

    // 1. Explicit negative / buttons-only hints take precedence (e.g. "buttons_only", "no_strip")
    if has_token("buttonsonly")
        || has_token("keysonly")
        || has_token("gridonly")
        || has_token("keygrid")
        || has_token("nostrip")
        || has_token("notouch")
        || has_token("notouchstrip")
        || has_pair("buttons", "only")
        || has_pair("button", "only")
        || has_pair("keys", "only")
        || has_pair("key", "only")
        || has_pair("grid", "only")
        || has_pair("key", "grid")
        || has_pair("no", "strip")
        || has_pair("no", "touch")
        || has_pair("no", "touchstrip")
        || has_pair("without", "strip")
        || has_pair("without", "touch")
    {
        return Some(PageWallpaperMode::GridOnly);
    }

    // 2. Explicit full-deck / touch-strip hints (checked before trailing "buttons" so
    //    names like "buttons_and_touch_strip" resolve to GridAndTouchStrip)
    let last = *tokens.last().unwrap_or(&"");
    if has_token("touchstrip")
        || has_token("fulldeck")
        || has_token("withstrip")
        || has_token("withtouch")
        || has_token("fullstrip")
        || has_pair("touch", "strip")
        || has_pair("buttons", "strip")
        || has_pair("buttons", "touch")
        || has_pair("with", "strip")
        || has_pair("with", "touch")
        || has_pair("full", "deck")
        || matches!(last, "full" | "strip" | "touch")
    {
        return Some(PageWallpaperMode::GridAndTouchStrip);
    }

    // 3. Trailing creator suffix (e.g. "cyberpunk_buttons.png", "theme_keys.png")
    if matches!(last, "buttons" | "keys") {
        return Some(PageWallpaperMode::GridOnly);
    }

    None
}

/// Pure metadata-based coverage detection for a page wallpaper:
/// 1. Explicit filename hints (`_buttons`, `_buttons_only`, `_touchstrip`, `_full`, etc.)
/// 2. Tight aspect-ratio match (≤ 3.5%) against the device's `GridOnly` vs `GridAndTouchStrip` canvas
/// 3. Fallback: `GridOnly` if the page already has an explicit Touch Strip backdrop, else `GridAndTouchStrip`
pub fn detect_page_wallpaper_mode_from_meta(
    kind: DeviceKind,
    path_or_name: &str,
    dims: Option<(u32, u32)>,
    has_touch_strip_override: bool,
) -> DetectedWallpaperMode {
    if !kind.has_touchscreen() {
        return DetectedWallpaperMode {
            mode: PageWallpaperMode::GridOnly,
            reason: WallpaperModeDetectionReason::NonTouchDevice,
        };
    }

    if let Some(mode) = detect_wallpaper_mode_from_filename(path_or_name) {
        return DetectedWallpaperMode {
            mode,
            reason: WallpaperModeDetectionReason::FilenameHint,
        };
    }

    if let Some((w, h)) = dims {
        if w > 0 && h > 0 {
            if let (Some(grid_layout), Some(full_layout)) = (
                DeckWallpaperLayout::for_device(kind, PageWallpaperMode::GridOnly),
                DeckWallpaperLayout::for_device(kind, PageWallpaperMode::GridAndTouchStrip),
            ) {
                let src_aspect = w as f64 / h as f64;
                let grid_aspect = grid_layout.canvas_w as f64 / grid_layout.canvas_h as f64;
                let full_aspect = full_layout.canvas_w as f64 / full_layout.canvas_h as f64;
                let grid_err = ((src_aspect - grid_aspect) / grid_aspect).abs();
                let full_err = ((src_aspect - full_aspect) / full_aspect).abs();

                // 3.5% tight tolerance matches purpose-made 1x/2x/3x deck wallpapers
                // (800x388, 800x400, 800x520, 1200x525, 1200x650) while leaving generic
                // 16:9 (1920x1080) and 21:9 (3440x1440) desktop images to the smart fallback.
                const TIGHT_ASPECT_TOL: f64 = 0.035;
                if grid_err <= TIGHT_ASPECT_TOL && grid_err < full_err {
                    return DetectedWallpaperMode {
                        mode: PageWallpaperMode::GridOnly,
                        reason: WallpaperModeDetectionReason::DimensionsMatch(w, h),
                    };
                }
                if full_err <= TIGHT_ASPECT_TOL && full_err < grid_err {
                    return DetectedWallpaperMode {
                        mode: PageWallpaperMode::GridAndTouchStrip,
                        reason: WallpaperModeDetectionReason::DimensionsMatch(w, h),
                    };
                }
            }
        }
    }

    if has_touch_strip_override {
        DetectedWallpaperMode {
            mode: PageWallpaperMode::GridOnly,
            reason: WallpaperModeDetectionReason::ExistingTouchStripOverride(dims),
        }
    } else {
        DetectedWallpaperMode {
            mode: PageWallpaperMode::GridAndTouchStrip,
            reason: WallpaperModeDetectionReason::DefaultFull(dims),
        }
    }
}

/// Detects the best default `PageWallpaperMode` for a newly chosen wallpaper file by reading
/// its filename and image header dimensions (no full pixel decode).
pub fn detect_page_wallpaper_mode(
    kind: DeviceKind,
    path: &str,
    has_touch_strip_override: bool,
) -> DetectedWallpaperMode {
    let dims = image::image_dimensions(path).ok();
    detect_page_wallpaper_mode_from_meta(kind, path, dims, has_touch_strip_override)
}

#[derive(Debug, Clone)]
pub struct SlicedDeckWallpaperFrame {
    pub keys: Vec<RgbImage>,
    pub touch_strip: Option<RgbImage>,
    pub delay_ms: u32,
}

#[derive(Debug, Clone)]
pub struct AnimatedDeckWallpaper {
    pub frames: Vec<SlicedDeckWallpaperFrame>,
}

/// Center-crops (`Cover`) an RGBA image to `(dst_w, dst_h)` without stretching, composites
/// alpha over pure black, and applies an optional `dim_pct` (`0..=80`) darkening pass.
fn scale_cover_rgba_to_rgb_dimmed(
    src: &RgbaImage,
    dst_w: u32,
    dst_h: u32,
    dim_pct: u8,
    filter: image::imageops::FilterType,
) -> RgbImage {
    let (sw, sh) = src.dimensions();
    if sw == 0 || sh == 0 || dst_w == 0 || dst_h == 0 {
        return RgbImage::new(dst_w.max(1), dst_h.max(1));
    }

    let src_aspect = sw as f64 / sh as f64;
    let dst_aspect = dst_w as f64 / dst_h as f64;
    let (crop_x, crop_y, crop_w, crop_h) = if src_aspect > dst_aspect {
        let cw = ((sh as f64 * dst_aspect).round() as u32).clamp(1, sw);
        ((sw - cw) / 2, 0, cw, sh)
    } else {
        let ch = ((sw as f64 / dst_aspect).round() as u32).clamp(1, sh);
        (0, (sh - ch) / 2, sw, ch)
    };

    let cropped = image::imageops::crop_imm(src, crop_x, crop_y, crop_w, crop_h).to_image();
    let resized = if crop_w == dst_w && crop_h == dst_h {
        cropped
    } else {
        image::imageops::resize(&cropped, dst_w, dst_h, filter)
    };

    let brightness = (100u32).saturating_sub(dim_pct.min(80) as u32);
    let raw = resized.as_raw();
    let mut rgb = Vec::with_capacity((dst_w as usize) * (dst_h as usize) * 3);
    for px in raw.chunks_exact(4) {
        let a = px[3] as u32;
        if a == 0 {
            rgb.push(0);
            rgb.push(0);
            rgb.push(0);
        } else if a == 255 && brightness == 100 {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        } else {
            // Combine alpha-over-black and dim scaling cleanly in integer math
            let factor = a * brightness; // max 255 * 100 = 25500
            rgb.push(((px[0] as u32 * factor + 12750) / 25500) as u8);
            rgb.push(((px[1] as u32 * factor + 12750) / 25500) as u8);
            rgb.push(((px[2] as u32 * factor + 12750) / 25500) as u8);
        }
    }
    RgbImage::from_raw(dst_w, dst_h, rgb).unwrap_or_else(|| RgbImage::new(dst_w, dst_h))
}

fn slice_canvas_rgb(
    canvas: &RgbImage,
    layout: &DeckWallpaperLayout,
    delay_ms: u32,
    filter: image::imageops::FilterType,
) -> SlicedDeckWallpaperFrame {
    let mut keys = Vec::with_capacity(layout.key_rects.len());
    for rect in &layout.key_rects {
        let sub = image::imageops::crop_imm(canvas, rect.x, rect.y, rect.w, rect.h).to_image();
        if rect.w == layout.key_w && rect.h == layout.key_h {
            keys.push(sub);
        } else {
            keys.push(image::imageops::resize(
                &sub,
                layout.key_w,
                layout.key_h,
                filter,
            ));
        }
    }

    let touch_strip = match (layout.touch_rect, layout.touch_native) {
        (Some(tr), Some((tw, th))) => {
            let sub = image::imageops::crop_imm(canvas, tr.x, tr.y, tr.w, tr.h).to_image();
            if tr.w == tw && tr.h == th {
                Some(sub)
            } else {
                Some(image::imageops::resize(&sub, tw, th, filter))
            }
        }
        _ => None,
    };

    SlicedDeckWallpaperFrame {
        keys,
        touch_strip,
        delay_ms,
    }
}

/// Loads a static image (PNG, JPEG, static WebP, BMP, or single-frame GIF) and slices it
/// into per-key RGB tiles (+ optional Touch Strip RGB slice on SD+ / SD+ XL).
pub fn load_static_page_wallpaper(
    path: &str,
    kind: DeviceKind,
    mode: PageWallpaperMode,
    dim_pct: u8,
) -> Option<SlicedDeckWallpaperFrame> {
    if !Path::new(path).exists() {
        return None;
    }
    let layout = DeckWallpaperLayout::for_device(kind, mode)?;
    let rgba = image::open(path).ok()?.to_rgba8();
    let canvas = scale_cover_rgba_to_rgb_dimmed(
        &rgba,
        layout.canvas_w,
        layout.canvas_h,
        dim_pct,
        image::imageops::FilterType::Lanczos3,
    );
    Some(slice_canvas_rgb(
        &canvas,
        &layout,
        0,
        image::imageops::FilterType::Lanczos3,
    ))
}

/// Loads an animated GIF/WebP/APNG page wallpaper into lockstep per-key (+ optional Touch Strip)
/// frames with adaptive frame-rate & frame-count guardrails for large XL / + XL decks.
pub fn load_animated_page_wallpaper(
    path: &str,
    kind: DeviceKind,
    mode: PageWallpaperMode,
    dim_pct: u8,
) -> Option<AnimatedDeckWallpaper> {
    let layout = DeckWallpaperLayout::for_device(kind, mode)?;
    let large_deck = kind.total_keys() > 15;
    let min_delay_ms = if large_deck { 70 } else { 40 };
    let max_frames = if large_deck { 90 } else { 120 };

    let raw_frames = decode_animated_frames(path, min_delay_ms)?;
    let mut frames = Vec::with_capacity(raw_frames.len().min(max_frames));
    for (rgba, delay_ms) in raw_frames.into_iter().take(max_frames) {
        let canvas = scale_cover_rgba_to_rgb_dimmed(
            &rgba,
            layout.canvas_w,
            layout.canvas_h,
            dim_pct,
            image::imageops::FilterType::Triangle,
        );
        frames.push(slice_canvas_rgb(
            &canvas,
            &layout,
            delay_ms,
            image::imageops::FilterType::Triangle,
        ));
    }
    if frames.len() <= 1 {
        return None;
    }
    Some(AnimatedDeckWallpaper { frames })
}

/// Renders a crisp RGBA8888 thumbnail preview of a page wallpaper matching the target deck's
/// virtual canvas aspect ratio (for the Configure Page dialog preview).
pub fn render_page_wallpaper_preview_rgba(
    path: &str,
    kind: DeviceKind,
    mode: PageWallpaperMode,
    dim_pct: u8,
    max_w: u32,
    max_h: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    if !Path::new(path).exists() || max_w == 0 || max_h == 0 {
        return None;
    }
    let layout = DeckWallpaperLayout::for_device(kind, mode)?;
    let scale = (max_w as f64 / layout.canvas_w as f64)
        .min(max_h as f64 / layout.canvas_h as f64)
        .min(1.0);
    let pw = ((layout.canvas_w as f64 * scale).round() as u32).max(16);
    let ph = ((layout.canvas_h as f64 * scale).round() as u32).max(16);

    let rgba_src = image::open(path).ok()?.to_rgba8();
    let rgb = scale_cover_rgba_to_rgb_dimmed(
        &rgba_src,
        pw,
        ph,
        dim_pct,
        image::imageops::FilterType::Triangle,
    );
    Some((rgb_image_to_rounded_rgba(&rgb, 10.0), pw, ph))
}

/// Converts an `RgbImage` into straight RGBA8888 bytes with optional rounded-corner alpha masking
/// (for GTK4 `MemoryTexture` rendering in Studio Canvas and Configure Page previews).
pub fn rgb_image_to_rounded_rgba(rgb: &RgbImage, radius: f64) -> Vec<u8> {
    let (w, h) = rgb.dimensions();
    let src = rgb.as_raw();
    let mut out = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for px in src.chunks_exact(3) {
        out.push(px[0]);
        out.push(px[1]);
        out.push(px[2]);
        out.push(255);
    }
    if radius > 0.0 && w > 0 && h > 0 {
        let r = (radius as f32).min(w as f32 * 0.5).min(h as f32 * 0.5);
        let r2 = r * r;
        let wf = w as f32;
        let hf = h as f32;
        for y in 0..h {
            let yf = y as f32 + 0.5;
            if yf >= r && yf <= hf - r {
                continue;
            }
            for x in 0..w {
                let xf = x as f32 + 0.5;
                let in_tl = xf < r && yf < r && (xf - r).powi(2) + (yf - r).powi(2) > r2;
                let in_tr = xf > wf - r && yf < r && (xf - (wf - r)).powi(2) + (yf - r).powi(2) > r2;
                let in_bl = xf < r && yf > hf - r && (xf - r).powi(2) + (yf - (hf - r)).powi(2) > r2;
                let in_br = xf > wf - r && yf > hf - r && (xf - (wf - r)).powi(2) + (yf - (hf - r)).powi(2) > r2;
                if in_tl || in_tr || in_bl || in_br {
                    let off = ((y * w + x) * 4) as usize;
                    out[off] = 0;
                    out[off + 1] = 0;
                    out[off + 2] = 0;
                    out[off + 3] = 0;
                }
            }
        }
    }
    out
}

// ========================= Host-Driven RGBA8888 Slot Transitions =========================

/// Supported host-driven transitions for `set_frame` and `set_media`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionKind {
    Crossfade,
    SlideLeft,
    SlideRight,
    SlideUp,
    SlideDown,
    CarouselLeft,
    CarouselRight,
    CarouselUp,
    CarouselDown,
    DeckLeft,
    DeckRight,
    DeckUp,
    DeckDown,
    ShuffleLeft,
    ShuffleRight,
    ShuffleUp,
    ShuffleDown,
    Pop,
    FlipX,
    FlipY,
    WipeUp,
    WipeRight,
}

impl TransitionKind {
    pub fn parse(kind: &str) -> Option<Self> {
        match kind.trim().to_ascii_lowercase().as_str() {
            "crossfade" | "fade" => Some(Self::Crossfade),
            "slide_left" => Some(Self::SlideLeft),
            "slide_right" => Some(Self::SlideRight),
            "slide_up" => Some(Self::SlideUp),
            "slide_down" => Some(Self::SlideDown),
            "carousel_left" => Some(Self::CarouselLeft),
            "carousel_right" => Some(Self::CarouselRight),
            "carousel_up" => Some(Self::CarouselUp),
            "carousel_down" => Some(Self::CarouselDown),
            "deck_left" => Some(Self::DeckLeft),
            "deck_right" => Some(Self::DeckRight),
            "deck_up" => Some(Self::DeckUp),
            "deck_down" => Some(Self::DeckDown),
            "shuffle_left" => Some(Self::ShuffleLeft),
            "shuffle_right" => Some(Self::ShuffleRight),
            "shuffle_up" => Some(Self::ShuffleUp),
            "shuffle_down" => Some(Self::ShuffleDown),
            "pop" | "zoom" => Some(Self::Pop),
            "flip_x" => Some(Self::FlipX),
            "flip_y" => Some(Self::FlipY),
            "wipe_up" => Some(Self::WipeUp),
            "wipe_right" => Some(Self::WipeRight),
            _ => None,
        }
    }

    /// Default duration tuned per transition style so high-depth card stack & shuffle
    /// transitions have room to read clearly on both 60 FPS Canvas and ~30 FPS Stream Deck LCDs.
    pub fn default_duration_ms(self) -> u32 {
        match self {
            Self::DeckLeft | Self::DeckRight | Self::DeckUp | Self::DeckDown => 300,
            Self::ShuffleLeft | Self::ShuffleRight | Self::ShuffleUp | Self::ShuffleDown => 320,
            _ => 220,
        }
    }

    /// Resolves an optional plugin-supplied duration with this transition's ideal default,
    /// clamped into the host's safe responsive range (`60..=1500` ms).
    pub fn resolve_duration_ms(self, duration_ms: Option<u32>) -> u32 {
        clamp_transition_duration_ms(Some(
            duration_ms.unwrap_or_else(|| self.default_duration_ms()),
        ))
    }
}

/// Clamps plugin-requested transition duration into a safe, responsive range (`60..=1500` ms).
pub fn clamp_transition_duration_ms(duration_ms: Option<u32>) -> u32 {
    duration_ms.unwrap_or(220).clamp(60, 1500)
}

/// Resizes an RGBA8888 buffer once when starting a transition between mismatched frame dimensions.
pub fn resize_rgba_buffer(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    if sw == dw && sh == dh && src.len() == (dw as usize) * (dh as usize) * 4 {
        return src.to_vec();
    }
    if let Some(img) = RgbaImage::from_raw(sw, sh, src.to_vec()) {
        image::imageops::resize(&img, dw, dh, image::imageops::FilterType::Triangle).into_raw()
    } else {
        vec![0u8; (dw as usize) * (dh as usize) * 4]
    }
}

fn parse_hex_rgb(hex: &str) -> Option<[u8; 3]> {
    let s = hex.trim().trim_start_matches('#');
    if s.len() < 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some([r, g, b])
}

/// Decodes a static raster image (PNG/JPEG/WebP/BMP) onto a `width × height` RGBA8888 canvas
/// centered with `icon_scale_pct` (20..=100) over `bg_hex` (defaults to opaque `#191920`).
/// Used so `set_media` events carrying a `transition` animate cleanly via the host compositor.
pub fn decode_static_media_rgba(
    path: &str,
    width: u32,
    height: u32,
    icon_scale_pct: u32,
    bg_hex: Option<&str>,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || !Path::new(path).exists() {
        return None;
    }
    let img = image::open(path).ok()?.to_rgba8();
    let (iw, ih) = img.dimensions();
    if iw == 0 || ih == 0 {
        return None;
    }

    let bg = bg_hex.and_then(parse_hex_rgb).unwrap_or([0x19, 0x19, 0x20]);
    let mut canvas = vec![0u8; (width as usize) * (height as usize) * 4];
    for px in canvas.chunks_exact_mut(4) {
        px[0] = bg[0];
        px[1] = bg[1];
        px[2] = bg[2];
        px[3] = 255;
    }

    let pct = (icon_scale_pct.clamp(20, 100) as f32) / 100.0;
    let max_w = ((width as f32) * pct).round().max(1.0);
    let max_h = ((height as f32) * pct).round().max(1.0);
    let scale = (max_w / iw as f32).min(max_h / ih as f32);
    let draw_w = ((iw as f32 * scale).round() as u32).clamp(1, width);
    let draw_h = ((ih as f32 * scale).round() as u32).clamp(1, height);

    let resized = image::imageops::resize(&img, draw_w, draw_h, image::imageops::FilterType::Triangle);
    let ox = (width - draw_w) / 2;
    let oy = (height - draw_h) / 2;
    let src = resized.as_raw();

    for y in 0..draw_h {
        for x in 0..draw_w {
            let si = ((y * draw_w + x) * 4) as usize;
            let di = (((oy + y) * width + (ox + x)) * 4) as usize;
            let sa = src[si + 3] as u16;
            if sa == 255 {
                canvas[di..di + 4].copy_from_slice(&src[si..si + 4]);
            } else if sa > 0 {
                let inv = 255 - sa;
                canvas[di] = ((src[si] as u16 * sa + canvas[di] as u16 * inv) / 255) as u8;
                canvas[di + 1] = ((src[si + 1] as u16 * sa + canvas[di + 1] as u16 * inv) / 255) as u8;
                canvas[di + 2] = ((src[si + 2] as u16 * sa + canvas[di + 2] as u16 * inv) / 255) as u8;
                canvas[di + 3] = 255;
            }
        }
    }
    Some(canvas)
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

#[inline]
fn ease_in_out_cubic(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
    }
}

#[inline]
fn ease_out_back(t: f32) -> f32 {
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    let x = t - 1.0;
    1.0 + C3 * x * x * x + C1 * x * x
}

#[inline]
fn ease_out_back_subtle(t: f32) -> f32 {
    const C1: f32 = 0.65;
    const C3: f32 = C1 + 1.0;
    let x = t - 1.0;
    1.0 + C3 * x * x * x + C1 * x * x
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AxisDir {
    Left,
    Right,
    Up,
    Down,
}

impl AxisDir {
    #[inline]
    fn is_horizontal(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    #[inline]
    fn sign(self) -> f32 {
        match self {
            Self::Left | Self::Up => -1.0,
            Self::Right | Self::Down => 1.0,
        }
    }
}

/// Signed distance to an axis-aligned rounded rectangle centered at `(0, 0)`.
/// Negative inside, `0` on the border, positive outside.
#[inline]
fn sd_rounded_box(px: f32, py: f32, half_w: f32, half_h: f32, radius: f32) -> f32 {
    let r = radius.clamp(0.0, half_w.min(half_h));
    let qx = px.abs() - (half_w - r);
    let qy = py.abs() - (half_h - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn fill_solid_backdrop(out: &mut [u8], rgb: [u8; 3]) {
    for px in out.chunks_exact_mut(4) {
        px[0] = rgb[0];
        px[1] = rgb[1];
        px[2] = rgb[2];
        px[3] = 255;
    }
}

/// Darkens pixels around/beneath a floating rounded card using an analytical signed-distance
/// quadratic falloff so shadows trail cleanly in both horizontal and vertical directions.
#[allow(clippy::too_many_arguments)]
fn draw_soft_card_shadow(
    dst: &mut [u8],
    w: u32,
    h: u32,
    center_x: f32,
    center_y: f32,
    half_w: f32,
    half_h: f32,
    radius: f32,
    pad: f32,
    max_alpha: f32,
) {
    if max_alpha <= 0.004 || pad <= 0.5 {
        return;
    }
    let wf = w as f32;
    let hf = h as f32;
    let x0 = (center_x - half_w - pad).floor().max(0.0) as i32;
    let x1 = (center_x + half_w + pad).ceil().min(wf) as i32;
    let y0 = (center_y - half_h - pad).floor().max(0.0) as i32;
    let y1 = (center_y + half_h + pad).ceil().min(hf) as i32;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let w_usize = w as usize;
    let inv_pad = 1.0 / pad;
    for y in y0..y1 {
        let py = y as f32 + 0.5 - center_y;
        let row = (y as usize) * w_usize * 4;
        for x in x0..x1 {
            let px = x as f32 + 0.5 - center_x;
            let d = sd_rounded_box(px, py, half_w, half_h, radius);
            if d >= pad {
                continue;
            }
            let norm = (d.max(0.0) * inv_pad).clamp(0.0, 1.0);
            let falloff = 1.0 - norm;
            let sh_a = (max_alpha * falloff * falloff).clamp(0.0, 0.92);
            let keep = 1.0 - sh_a;
            let idx = row + (x as usize) * 4;
            dst[idx] = (dst[idx] as f32 * keep).round() as u8;
            dst[idx + 1] = (dst[idx + 1] as f32 * keep).round() as u8;
            dst[idx + 2] = (dst[idx + 2] as f32 * keep).round() as u8;
        }
    }
}

/// Composites a scaled, rounded, optionally dimmed & rim-lit card onto `dst` via clipped
/// inverse bilinear sampling (skips empty background pixels for `< 0.25 ms` frame times).
#[allow(clippy::too_many_arguments)]
fn blit_transformed_card(
    dst: &mut [u8],
    src: &[u8],
    w: u32,
    h: u32,
    dx: f32,
    dy: f32,
    scale: f32,
    radius: f32,
    brightness: f32,
    alpha: f32,
    rim_alpha: f32,
) {
    if alpha <= 0.004 || scale <= 0.05 {
        return;
    }
    let wf = w as f32;
    let hf = h as f32;
    let cx = wf * 0.5 + dx;
    let cy = hf * 0.5 + dy;
    let half_w = wf * 0.5 * scale;
    let half_h = hf * 0.5 * scale;
    let x0 = (cx - half_w - 1.0).floor().max(0.0) as i32;
    let x1 = (cx + half_w + 1.0).ceil().min(wf) as i32;
    let y0 = (cy - half_h - 1.0).floor().max(0.0) as i32;
    let y1 = (cy + half_h + 1.0).ceil().min(hf) as i32;
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let inv_scale = 1.0 / scale;
    let max_sx = (w - 1) as f32;
    let max_sy = (h - 1) as f32;
    let w_usize = w as usize;

    for y in y0..y1 {
        let py = y as f32 + 0.5 - cy;
        let sy = (py * inv_scale + hf * 0.5 - 0.5).clamp(0.0, max_sy);
        let row = (y as usize) * w_usize * 4;
        for x in x0..x1 {
            let px = x as f32 + 0.5 - cx;
            let d = sd_rounded_box(px, py, half_w, half_h, radius);
            let mask = (0.5 - d).clamp(0.0, 1.0);
            if mask <= 0.002 {
                continue;
            }
            let sx = (px * inv_scale + wf * 0.5 - 0.5).clamp(0.0, max_sx);
            let fg = sample_bilinear(src, w, h, sx, sy);
            let mut r = fg[0] as f32 * brightness;
            let mut g = fg[1] as f32 * brightness;
            let mut b = fg[2] as f32 * brightness;

            if rim_alpha > 0.004 && d > -1.8 {
                let rim = (1.0 - (d + 0.85).abs() / 0.95).clamp(0.0, 1.0) * rim_alpha;
                let inv_rim = 1.0 - rim;
                r = r * inv_rim + 255.0 * rim;
                g = g * inv_rim + 255.0 * rim;
                b = b * inv_rim + 255.0 * rim;
            }

            let a = (fg[3] as f32 / 255.0) * alpha * mask;
            let inv = 1.0 - a;
            let idx = row + (x as usize) * 4;
            dst[idx] = (r * a + dst[idx] as f32 * inv).round().clamp(0.0, 255.0) as u8;
            dst[idx + 1] = (g * a + dst[idx + 1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
            dst[idx + 2] = (b * a + dst[idx + 2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
            dst[idx + 3] = 255;
        }
    }
}

/// Axis-unified Calendar-style carousel: rounded cards separated by a dark gutter,
/// subtle `96%` scale dip and gentle dimming during motion.
fn composite_carousel(
    out: &mut [u8],
    prev: &[u8],
    next: &[u8],
    w: u32,
    h: u32,
    dir: AxisDir,
    t: f32,
) {
    fill_solid_backdrop(out, [14, 17, 25]);
    let e = ease_out_cubic(t);
    let min_dim = w.min(h) as f32;
    let gap = (min_dim * 0.05).clamp(2.0, 10.0);
    let rad = (min_dim * 0.065).clamp(1.0, 12.0);
    let span = if dir.is_horizontal() { w as f32 } else { h as f32 };
    let travel = span + gap;
    let sign = dir.sign();

    let prev_off = sign * e * travel;
    let next_off = -sign * (1.0 - e) * travel;
    let (pdx, pdy, ndx, ndy) = if dir.is_horizontal() {
        (prev_off, 0.0, next_off, 0.0)
    } else {
        (0.0, prev_off, 0.0, next_off)
    };

    blit_transformed_card(
        out,
        prev,
        w,
        h,
        pdx,
        pdy,
        1.0 - 0.04 * e,
        rad,
        1.0 - 0.28 * e,
        1.0,
        0.16,
    );
    blit_transformed_card(
        out,
        next,
        w,
        h,
        ndx,
        ndy,
        0.96 + 0.04 * e,
        rad,
        0.72 + 0.28 * e,
        1.0,
        0.16,
    );
}

/// Axis-unified Deep Z-Rise Peel (`deck_left/right/up/down`):
/// Two-beat depth choreography — top card lifts and peels off in the named direction with a
/// soft trailing shadow while the next card sits deep behind (`70%` scale) before surging forward.
fn composite_deck(
    out: &mut [u8],
    prev: &[u8],
    next: &[u8],
    w: u32,
    h: u32,
    dir: AxisDir,
    t: f32,
) {
    fill_solid_backdrop(out, [9, 11, 18]);
    let wf = w as f32;
    let hf = h as f32;
    let min_dim = w.min(h) as f32;
    let rad = (min_dim * 0.07).clamp(1.0, 14.0);
    let span = if dir.is_horizontal() { wf } else { hf };
    let sign = dir.sign();

    // Beat 1 (t = 0.00..0.62): Top card lifts subtly and peels cleanly out of the way.
    let t_front = (t / 0.62).min(1.0);
    let e_front = ease_in_out_cubic(t_front);

    // Beat 2 (t = 0.34..1.00): Rear card lingers in deep Z-space, then surges forward to 1.0.
    let t_back = ((t - 0.34) / 0.66).clamp(0.0, 1.0);
    let e_back = ease_out_back_subtle(t_back);

    let bg_scale = (0.70 + 0.30 * e_back).clamp(0.65, 1.02);
    let bg_bright = 0.38 + 0.62 * ease_out_cubic(t_back);
    let bg_rim = 0.40 * (1.0 - t_back);
    let bg_rad = if t_back < 0.96 { rad } else { 0.0 };
    let (bg_dx, bg_dy) = if dir.is_horizontal() {
        (
            -sign * (1.0 - e_back) * (wf * 0.04),
            (1.0 - e_back) * (hf * 0.08),
        )
    } else {
        (0.0, -sign * (1.0 - e_back) * (hf * 0.07))
    };

    // 1. Rear card deep in the stack
    blit_transformed_card(
        out,
        next,
        w,
        h,
        bg_dx,
        bg_dy,
        bg_scale,
        bg_rad,
        bg_bright,
        1.0,
        bg_rim,
    );

    // 2. Foreground card peeling away with trailing drop shadow
    if t_front < 0.995 {
        let lift = (e_front * std::f32::consts::PI).sin();
        let fg_scale = 1.0 + 0.03 * lift;
        let primary = sign * e_front * (span * 1.12);
        let (fg_dx, fg_dy, sh_ox, sh_oy) = if dir.is_horizontal() {
            (primary, -lift * (hf * 0.02), -sign * (min_dim * 0.05), min_dim * 0.02)
        } else {
            (0.0, primary, 0.0, -sign * (min_dim * 0.05))
        };
        let shadow_pad = (min_dim * 0.16).clamp(3.0, 24.0);
        let shadow_alpha = 0.80 * (1.0 - e_front * 0.45);
        draw_soft_card_shadow(
            out,
            w,
            h,
            wf * 0.5 + fg_dx + sh_ox,
            hf * 0.5 + fg_dy + sh_oy,
            wf * 0.5 * fg_scale,
            hf * 0.5 * fg_scale,
            rad,
            shadow_pad,
            shadow_alpha,
        );
        blit_transformed_card(
            out,
            prev,
            w,
            h,
            fg_dx,
            fg_dy,
            fg_scale,
            rad,
            1.0,
            1.0,
            0.28,
        );
    }
}

/// Axis-unified 3D Deck Shuffle (`shuffle_left/right/up/down`):
/// Cards separate along the axis with open dark space between them, then flip Z-order mid-flight
/// so the rear card sweeps IN FRONT to 1.0 while the old card tucks smoothly behind.
fn composite_shuffle(
    out: &mut [u8],
    prev: &[u8],
    next: &[u8],
    w: u32,
    h: u32,
    dir: AxisDir,
    t: f32,
) {
    fill_solid_backdrop(out, [9, 11, 18]);
    let wf = w as f32;
    let hf = h as f32;
    let min_dim = w.min(h) as f32;
    let rad = if t > 0.03 && t < 0.97 {
        (min_dim * 0.07).clamp(1.0, 14.0)
    } else {
        0.0
    };
    let span = if dir.is_horizontal() { wf } else { hf };
    let sign = dir.sign();

    let e = ease_in_out_cubic(t);
    let spread = (e * std::f32::consts::PI).sin();

    let prev_primary = sign * spread * (span * 0.56);
    let next_primary = -sign * spread * (span * 0.48);
    let (pdx, pdy, ndx, ndy) = if dir.is_horizontal() {
        (
            prev_primary,
            e * (hf * 0.05),
            next_primary,
            (1.0 - e) * (hf * 0.05),
        )
    } else {
        (0.0, prev_primary, 0.0, next_primary)
    };

    let prev_scale = 1.0 - 0.28 * e;
    let prev_bright = 1.0 - 0.62 * e;
    let prev_alpha = if e < 0.78 {
        1.0
    } else {
        (1.0 - (e - 0.78) / 0.22).max(0.0)
    };

    let next_scale = 0.72 + 0.28 * e;
    let next_bright = 0.42 + 0.58 * e;
    let next_alpha = if e > 0.08 { 1.0 } else { e / 0.08 };

    let shadow_pad = (min_dim * 0.14).clamp(3.0, 22.0);
    let shadow_alpha = 0.76 * spread;

    if e < 0.46 {
        // Before crossover: next peeks from behind, prev stays on top
        blit_transformed_card(
            out,
            next,
            w,
            h,
            ndx,
            ndy,
            next_scale,
            rad,
            next_bright,
            next_alpha,
            0.22,
        );
        draw_soft_card_shadow(
            out,
            w,
            h,
            wf * 0.5 + pdx,
            hf * 0.5 + pdy,
            wf * 0.5 * prev_scale,
            hf * 0.5 * prev_scale,
            rad,
            shadow_pad,
            shadow_alpha,
        );
        blit_transformed_card(
            out,
            prev,
            w,
            h,
            pdx,
            pdy,
            prev_scale,
            rad,
            prev_bright,
            prev_alpha,
            0.30,
        );
    } else {
        // After crossover: prev tucks behind, next sweeps IN FRONT!
        blit_transformed_card(
            out,
            prev,
            w,
            h,
            pdx,
            pdy,
            prev_scale,
            rad,
            prev_bright,
            prev_alpha,
            0.22,
        );
        draw_soft_card_shadow(
            out,
            w,
            h,
            wf * 0.5 + ndx,
            hf * 0.5 + ndy,
            wf * 0.5 * next_scale,
            hf * 0.5 * next_scale,
            rad,
            shadow_pad,
            shadow_alpha,
        );
        blit_transformed_card(
            out,
            next,
            w,
            h,
            ndx,
            ndy,
            next_scale,
            rad,
            next_bright,
            next_alpha,
            0.30,
        );
    }
}

#[inline]
fn sample_bilinear(buf: &[u8], w: u32, h: u32, fx: f32, fy: f32) -> [u8; 4] {
    if fx < 0.0 || fy < 0.0 || fx > (w - 1) as f32 || fy > (h - 1) as f32 {
        return [0, 0, 0, 0];
    }
    let x0 = fx.floor() as u32;
    let y0 = fy.floor() as u32;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let w00 = (1.0 - tx) * (1.0 - ty);
    let w10 = tx * (1.0 - ty);
    let w01 = (1.0 - tx) * ty;
    let w11 = tx * ty;

    let i00 = ((y0 * w + x0) * 4) as usize;
    let i10 = ((y0 * w + x1) * 4) as usize;
    let i01 = ((y1 * w + x0) * 4) as usize;
    let i11 = ((y1 * w + x1) * 4) as usize;

    let mut out = [0u8; 4];
    for c in 0..4 {
        let v = buf[i00 + c] as f32 * w00
            + buf[i10 + c] as f32 * w10
            + buf[i01 + c] as f32 * w01
            + buf[i11 + c] as f32 * w11;
        out[c] = v.round().clamp(0.0, 255.0) as u8;
    }
    out
}

/// Composites a single RGBA8888 animation frame transitioning from `prev` to `next` at progress
/// `raw_t` (`0.0..=1.0`). Both `prev` and `next` must have length `width * height * 4`.
pub fn composite_transition_frame(
    kind: TransitionKind,
    prev: &[u8],
    next: &[u8],
    width: u32,
    height: u32,
    raw_t: f32,
) -> Vec<u8> {
    let expected = (width as usize).saturating_mul(height as usize).saturating_mul(4);
    if width == 0 || height == 0 || prev.len() != expected || next.len() != expected {
        return next.to_vec();
    }
    let t = raw_t.clamp(0.0, 1.0);
    if t <= 0.001 {
        return prev.to_vec();
    }
    if t >= 0.999 {
        return next.to_vec();
    }

    let w = width as usize;
    let h = height as usize;
    let row_bytes = w * 4;
    let mut out = vec![0u8; expected];

    match kind {
        TransitionKind::Crossfade => {
            let e = ease_out_cubic(t);
            let a = (e * 256.0).round() as u32;
            let inv = 256 - a;
            for i in 0..expected {
                out[i] = ((prev[i] as u32 * inv + next[i] as u32 * a) >> 8) as u8;
            }
        }
        TransitionKind::SlideLeft => {
            let shift = (ease_out_cubic(t) * w as f32).round() as usize;
            let keep = w.saturating_sub(shift);
            let keep_bytes = keep * 4;
            let shift_bytes = shift * 4;
            for y in 0..h {
                let row = y * row_bytes;
                if keep_bytes > 0 {
                    out[row..row + keep_bytes].copy_from_slice(&prev[row + shift_bytes..row + row_bytes]);
                }
                if shift_bytes > 0 {
                    out[row + keep_bytes..row + row_bytes].copy_from_slice(&next[row..row + shift_bytes]);
                }
            }
        }
        TransitionKind::SlideRight => {
            let shift = (ease_out_cubic(t) * w as f32).round() as usize;
            let keep = w.saturating_sub(shift);
            let keep_bytes = keep * 4;
            let shift_bytes = shift * 4;
            for y in 0..h {
                let row = y * row_bytes;
                if shift_bytes > 0 {
                    out[row..row + shift_bytes].copy_from_slice(&next[row + keep_bytes..row + row_bytes]);
                }
                if keep_bytes > 0 {
                    out[row + shift_bytes..row + row_bytes].copy_from_slice(&prev[row..row + keep_bytes]);
                }
            }
        }
        TransitionKind::SlideUp => {
            let shift = (ease_out_cubic(t) * h as f32).round() as usize;
            let keep = h.saturating_sub(shift);
            if keep > 0 {
                out[..keep * row_bytes].copy_from_slice(&prev[shift * row_bytes..]);
            }
            if shift > 0 {
                out[keep * row_bytes..].copy_from_slice(&next[..shift * row_bytes]);
            }
        }
        TransitionKind::SlideDown => {
            let shift = (ease_out_cubic(t) * h as f32).round() as usize;
            let keep = h.saturating_sub(shift);
            if shift > 0 {
                out[..shift * row_bytes].copy_from_slice(&next[keep * row_bytes..]);
            }
            if keep > 0 {
                out[shift * row_bytes..].copy_from_slice(&prev[..keep * row_bytes]);
            }
        }
        TransitionKind::CarouselLeft => composite_carousel(&mut out, prev, next, width, height, AxisDir::Left, t),
        TransitionKind::CarouselRight => composite_carousel(&mut out, prev, next, width, height, AxisDir::Right, t),
        TransitionKind::CarouselUp => composite_carousel(&mut out, prev, next, width, height, AxisDir::Up, t),
        TransitionKind::CarouselDown => composite_carousel(&mut out, prev, next, width, height, AxisDir::Down, t),
        TransitionKind::DeckLeft => composite_deck(&mut out, prev, next, width, height, AxisDir::Left, t),
        TransitionKind::DeckRight => composite_deck(&mut out, prev, next, width, height, AxisDir::Right, t),
        TransitionKind::DeckUp => composite_deck(&mut out, prev, next, width, height, AxisDir::Up, t),
        TransitionKind::DeckDown => composite_deck(&mut out, prev, next, width, height, AxisDir::Down, t),
        TransitionKind::ShuffleLeft => composite_shuffle(&mut out, prev, next, width, height, AxisDir::Left, t),
        TransitionKind::ShuffleRight => composite_shuffle(&mut out, prev, next, width, height, AxisDir::Right, t),
        TransitionKind::ShuffleUp => composite_shuffle(&mut out, prev, next, width, height, AxisDir::Up, t),
        TransitionKind::ShuffleDown => composite_shuffle(&mut out, prev, next, width, height, AxisDir::Down, t),
        TransitionKind::Pop => {
            let scale = (0.76 + 0.24 * ease_out_back(t)).max(0.1);
            let inv_scale = 1.0 / scale;
            let fg_alpha = (t / 0.55).clamp(0.0, 1.0);
            let cx = (width as f32 - 1.0) * 0.5;
            let cy = (height as f32 - 1.0) * 0.5;

            for y in 0..height {
                let sy = (y as f32 - cy) * inv_scale + cy;
                for x in 0..width {
                    let sx = (x as f32 - cx) * inv_scale + cx;
                    let idx = ((y * width + x) * 4) as usize;
                    let fg = sample_bilinear(next, width, height, sx, sy);
                    let a = (fg[3] as f32 / 255.0) * fg_alpha;
                    let inv_a = 1.0 - a;
                    out[idx] = (fg[0] as f32 * a + prev[idx] as f32 * inv_a).round().clamp(0.0, 255.0) as u8;
                    out[idx + 1] = (fg[1] as f32 * a + prev[idx + 1] as f32 * inv_a).round().clamp(0.0, 255.0) as u8;
                    out[idx + 2] = (fg[2] as f32 * a + prev[idx + 2] as f32 * inv_a).round().clamp(0.0, 255.0) as u8;
                    out[idx + 3] = (fg[3] as f32 * a + prev[idx + 3] as f32 * inv_a).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        TransitionKind::FlipX => {
            let e = ease_in_out_cubic(t);
            let (src, scale_x) = if e < 0.5 {
                (prev, (1.0 - 2.0 * e).max(0.001))
            } else {
                (next, ((e - 0.5) * 2.0).max(0.001))
            };
            let shade = 0.45 + 0.55 * scale_x;
            let cx = (width as f32 - 1.0) * 0.5;
            let inv_scale = 1.0 / scale_x;
            for y in 0..height {
                for x in 0..width {
                    let idx = ((y * width + x) * 4) as usize;
                    let sx = (x as f32 - cx) * inv_scale + cx;
                    if sx < 0.0 || sx > (width - 1) as f32 {
                        out[idx..idx + 4].copy_from_slice(&[0, 0, 0, 255]);
                    } else {
                        let px = sample_bilinear(src, width, height, sx, y as f32);
                        out[idx] = (px[0] as f32 * shade).round() as u8;
                        out[idx + 1] = (px[1] as f32 * shade).round() as u8;
                        out[idx + 2] = (px[2] as f32 * shade).round() as u8;
                        out[idx + 3] = px[3];
                    }
                }
            }
        }
        TransitionKind::FlipY => {
            let e = ease_in_out_cubic(t);
            let (src, scale_y) = if e < 0.5 {
                (prev, (1.0 - 2.0 * e).max(0.001))
            } else {
                (next, ((e - 0.5) * 2.0).max(0.001))
            };
            let shade = 0.45 + 0.55 * scale_y;
            let cy = (height as f32 - 1.0) * 0.5;
            let inv_scale = 1.0 / scale_y;
            for y in 0..height {
                let sy = (y as f32 - cy) * inv_scale + cy;
                let out_of_bounds = sy < 0.0 || sy > (height - 1) as f32;
                for x in 0..width {
                    let idx = ((y * width + x) * 4) as usize;
                    if out_of_bounds {
                        out[idx..idx + 4].copy_from_slice(&[0, 0, 0, 255]);
                    } else {
                        let px = sample_bilinear(src, width, height, x as f32, sy);
                        out[idx] = (px[0] as f32 * shade).round() as u8;
                        out[idx + 1] = (px[1] as f32 * shade).round() as u8;
                        out[idx + 2] = (px[2] as f32 * shade).round() as u8;
                        out[idx + 3] = px[3];
                    }
                }
            }
        }
        TransitionKind::WipeUp => {
            let e = ease_out_cubic(t);
            let feather = (height as f32 * 0.14).max(3.0);
            let edge_y = (height as f32 + feather) * (1.0 - e) - feather * 0.5;
            for y in 0..height {
                let mix = ((y as f32 - (edge_y - feather * 0.5)) / feather).clamp(0.0, 1.0);
                let a = (mix * 256.0).round() as u32;
                let inv = 256 - a;
                let row = (y as usize) * row_bytes;
                if a == 0 {
                    out[row..row + row_bytes].copy_from_slice(&prev[row..row + row_bytes]);
                } else if a == 256 {
                    out[row..row + row_bytes].copy_from_slice(&next[row..row + row_bytes]);
                } else {
                    for i in row..row + row_bytes {
                        out[i] = ((prev[i] as u32 * inv + next[i] as u32 * a) >> 8) as u8;
                    }
                }
            }
        }
        TransitionKind::WipeRight => {
            let e = ease_out_cubic(t);
            let feather = (width as f32 * 0.14).max(3.0);
            let edge_x = (width as f32 + feather) * e - feather * 0.5;
            let mut col_a = Vec::with_capacity(w);
            for x in 0..width {
                let mix = ((edge_x + feather * 0.5 - x as f32) / feather).clamp(0.0, 1.0);
                col_a.push((mix * 256.0).round() as u32);
            }
            for y in 0..h {
                let row = y * row_bytes;
                for x in 0..w {
                    let a = col_a[x];
                    let inv = 256 - a;
                    let off = row + x * 4;
                    if a == 0 {
                        out[off..off + 4].copy_from_slice(&prev[off..off + 4]);
                    } else if a == 256 {
                        out[off..off + 4].copy_from_slice(&next[off..off + 4]);
                    } else {
                        for c in 0..4 {
                            out[off + c] =
                                ((prev[off + c] as u32 * inv + next[off + c] as u32 * a) >> 8) as u8;
                        }
                    }
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            v.extend_from_slice(&px);
        }
        v
    }

    #[test]
    fn all_transition_kinds_parse_and_composite_cleanly() {
        let names = [
            "crossfade",
            "slide_left",
            "slide_right",
            "slide_up",
            "slide_down",
            "carousel_left",
            "carousel_right",
            "carousel_up",
            "carousel_down",
            "deck_left",
            "deck_right",
            "deck_up",
            "deck_down",
            "shuffle_left",
            "shuffle_right",
            "shuffle_up",
            "shuffle_down",
            "pop",
            "flip_x",
            "flip_y",
            "wipe_up",
            "wipe_right",
        ];

        // Verify both 1:1 key dimensions and 2:1 Stream Deck + dial dimensions
        for (w, h) in [(24u32, 24u32), (40u32, 20u32)] {
            let prev = solid_rgba(w, h, [20, 40, 200, 255]);
            let next = solid_rgba(w, h, [240, 80, 30, 255]);

            for name in names {
                let kind = TransitionKind::parse(name).expect(name);
                let start = composite_transition_frame(kind, &prev, &next, w, h, 0.0);
                let mid = composite_transition_frame(kind, &prev, &next, w, h, 0.5);
                let end = composite_transition_frame(kind, &prev, &next, w, h, 1.0);
                assert_eq!(start, prev, "{name} ({w}x{h}) t=0 must match prev");
                assert_eq!(end, next, "{name} ({w}x{h}) t=1 must match next");
                assert_eq!(mid.len(), prev.len(), "{name} ({w}x{h}) t=0.5 len");
                assert_ne!(mid, prev, "{name} ({w}x{h}) t=0.5 must differ from prev");
                assert_ne!(mid, next, "{name} ({w}x{h}) t=0.5 must differ from next");
            }

            // Verify directional & axis distinctness across Carousel, Deck, and Shuffle families
            for (a, b) in [
                (TransitionKind::CarouselLeft, TransitionKind::CarouselRight),
                (TransitionKind::CarouselUp, TransitionKind::CarouselDown),
                (TransitionKind::CarouselLeft, TransitionKind::CarouselUp),
                (TransitionKind::DeckLeft, TransitionKind::DeckRight),
                (TransitionKind::DeckUp, TransitionKind::DeckDown),
                (TransitionKind::DeckLeft, TransitionKind::DeckUp),
                (TransitionKind::ShuffleLeft, TransitionKind::ShuffleRight),
                (TransitionKind::ShuffleUp, TransitionKind::ShuffleDown),
                (TransitionKind::ShuffleLeft, TransitionKind::ShuffleUp),
            ] {
                let fa = composite_transition_frame(a, &prev, &next, w, h, 0.35);
                let fb = composite_transition_frame(b, &prev, &next, w, h, 0.35);
                assert_ne!(fa, fb, "{a:?} vs {b:?} ({w}x{h}) must render distinct directions");
            }
        }

        assert!(TransitionKind::parse("unknown_fx").is_none());
        assert_eq!(clamp_transition_duration_ms(None), 220);
        assert_eq!(clamp_transition_duration_ms(Some(10)), 60);
        assert_eq!(clamp_transition_duration_ms(Some(9999)), 1500);
        assert_eq!(TransitionKind::SlideLeft.resolve_duration_ms(None), 220);
        assert_eq!(TransitionKind::CarouselLeft.resolve_duration_ms(None), 220);
        assert_eq!(TransitionKind::DeckLeft.resolve_duration_ms(None), 300);
        assert_eq!(TransitionKind::DeckUp.resolve_duration_ms(None), 300);
        assert_eq!(TransitionKind::ShuffleLeft.resolve_duration_ms(None), 320);
        assert_eq!(TransitionKind::ShuffleDown.resolve_duration_ms(None), 320);
        assert_eq!(TransitionKind::DeckLeft.resolve_duration_ms(Some(180)), 180);
    }

    #[test]
    fn static_png_is_not_animated_and_two_frame_gif_is_animated() {
        let dir = std::env::temp_dir().join("ballista_anim_unit_tests");
        let _ = std::fs::create_dir_all(&dir);

        // 1. Static PNG must return false for is_animated_media
        let png_path = dir.join("static.png");
        let img = RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]));
        img.save(&png_path).expect("save static png");
        let png_str = png_path.to_string_lossy().to_string();
        assert!(!GifAnimation::is_animated_media(&png_str));

        // 2. Two-frame GIF must return true and decode both frames
        let gif_path = dir.join("anim.gif");
        {
            let f = File::create(&gif_path).expect("create gif");
            let mut enc = image::codecs::gif::GifEncoder::new(f);
            let f1 = image::Frame::from_parts(
                RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(80, 1),
            );
            let f2 = image::Frame::from_parts(
                RgbaImage::from_pixel(8, 8, image::Rgba([0, 255, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(80, 1),
            );
            enc.encode_frame(f1).expect("gif frame 1");
            enc.encode_frame(f2).expect("gif frame 2");
        }
        let gif_str = gif_path.to_string_lossy().to_string();
        assert!(GifAnimation::is_animated_media(&gif_str));
        let decoded = GifAnimation::load_key_gif_raw(&gif_str, 16, 2.0).expect("load raw gif");
        assert_eq!(decoded.len(), 2);
        assert_eq!((decoded[0].width, decoded[0].height), (16, 16));

        // 3. Static WebP must return false for is_animated_media
        let webp_path = dir.join("static.webp");
        img.save(&webp_path).expect("save static webp");
        let webp_str = webp_path.to_string_lossy().to_string();
        assert!(!GifAnimation::is_animated_media(&webp_str));

        // 4. Two-frame APNG must return true and decode both frames
        let apng_path = dir.join("anim.apng");
        {
            fn crc32(data: &[u8]) -> u32 {
                let mut crc = 0xFFFF_FFFFu32;
                for &b in data {
                    crc ^= b as u32;
                    for _ in 0..8 {
                        crc = if (crc & 1) != 0 {
                            (crc >> 1) ^ 0xEDB8_8320
                        } else {
                            crc >> 1
                        };
                    }
                }
                !crc
            }
            fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
                out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
                out.extend_from_slice(tag);
                out.extend_from_slice(payload);
                let mut crc_in = Vec::with_capacity(4 + payload.len());
                crc_in.extend_from_slice(tag);
                crc_in.extend_from_slice(payload);
                out.extend_from_slice(&crc32(&crc_in).to_be_bytes());
            }
            fn extract_idat(img: &RgbaImage) -> Vec<u8> {
                let mut buf = Vec::new();
                image::DynamicImage::ImageRgba8(img.clone())
                    .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
                    .expect("encode png");
                let mut pos = 8;
                let mut idat = Vec::new();
                while pos + 8 <= buf.len() {
                    let len = u32::from_be_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
                    let tag = &buf[pos + 4..pos + 8];
                    let data = &buf[pos + 8..pos + 8 + len];
                    if tag == b"IDAT" {
                        idat.extend_from_slice(data);
                    }
                    pos += 12 + len;
                }
                idat
            }
            let frame1 = RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]));
            let frame2 = RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 255, 255]));
            let idat1 = extract_idat(&frame1);
            let idat2 = extract_idat(&frame2);

            let mut apng = Vec::new();
            apng.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]); // PNG signature
            let mut ihdr = Vec::new();
            ihdr.extend_from_slice(&4u32.to_be_bytes());
            ihdr.extend_from_slice(&4u32.to_be_bytes());
            ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
            push_chunk(&mut apng, b"IHDR", &ihdr);
            let mut actl = Vec::new();
            actl.extend_from_slice(&2u32.to_be_bytes()); // num_frames
            actl.extend_from_slice(&0u32.to_be_bytes()); // num_plays (infinite)
            push_chunk(&mut apng, b"acTL", &actl);

            let make_fctl = |seq: u32| {
                let mut f = Vec::new();
                f.extend_from_slice(&seq.to_be_bytes());
                f.extend_from_slice(&4u32.to_be_bytes()); // w
                f.extend_from_slice(&4u32.to_be_bytes()); // h
                f.extend_from_slice(&0u32.to_be_bytes()); // x
                f.extend_from_slice(&0u32.to_be_bytes()); // y
                f.extend_from_slice(&80u16.to_be_bytes()); // delay_num
                f.extend_from_slice(&1000u16.to_be_bytes()); // delay_den
                f.push(0); // dispose_op
                f.push(0); // blend_op
                f
            };
            push_chunk(&mut apng, b"fcTL", &make_fctl(0));
            push_chunk(&mut apng, b"IDAT", &idat1);
            push_chunk(&mut apng, b"fcTL", &make_fctl(1));
            let mut fdat = Vec::with_capacity(4 + idat2.len());
            fdat.extend_from_slice(&2u32.to_be_bytes()); // seq = 2
            fdat.extend_from_slice(&idat2);
            push_chunk(&mut apng, b"fdAT", &fdat);
            push_chunk(&mut apng, b"IEND", &[]);
            std::fs::write(&apng_path, &apng).expect("write apng");
        }
        let apng_str = apng_path.to_string_lossy().to_string();
        assert!(GifAnimation::is_animated_media(&apng_str));
        let apng_decoded =
            GifAnimation::load_rect_animation_raw(&apng_str, 16, 12, 2.0).expect("load raw apng");
        assert_eq!(apng_decoded.len(), 2);
        assert_eq!((apng_decoded[0].width, apng_decoded[0].height), (16, 12));

        // 5. Static PNG decode_static_media_rgba works for SetMedia transitions
        let media_rgba = decode_static_media_rgba(&png_str, 20, 20, 80, Some("#102030"))
            .expect("decode static media rgba");
        assert_eq!(media_rgba.len(), 20 * 20 * 4);
        // Corner pixel should be background color #102030
        assert_eq!(&media_rgba[0..4], &[0x10, 0x20, 0x30, 255]);
        // Center pixel should be red icon pixel
        let center = ((10 * 20 + 10) * 4) as usize;
        assert_eq!(&media_rgba[center..center + 4], &[255, 0, 0, 255]);

        // 6. load_touchscreen_rgb_frames decodes animated strip wallpapers to logical RGB frames
        //    for both Stream Deck + (800x100) and Stream Deck + XL (1200x100)
        let rgb_plus = GifAnimation::load_touchscreen_rgb_frames(
            &apng_str,
            DeviceKind::StreamDeckPlus,
            Some([10, 20, 30]),
        )
        .expect("load SD+ rgb frames");
        assert_eq!(rgb_plus.frames.len(), 2);
        assert_eq!(rgb_plus.frames[0].0.dimensions(), (800, 100));
        assert_eq!(rgb_plus.frames[0].0.get_pixel(10, 10).0, [255, 0, 0]);
        assert_eq!(rgb_plus.frames[1].0.get_pixel(10, 10).0, [0, 0, 255]);
        assert_eq!(rgb_plus.frames[0].1, 80);

        let rgb_xl = GifAnimation::load_touchscreen_rgb_frames(
            &apng_str,
            DeviceKind::StreamDeckPlusXL,
            None,
        )
        .expect("load SD+ XL rgb frames");
        assert_eq!(rgb_xl.frames.len(), 2);
        assert_eq!(rgb_xl.frames[0].0.dimensions(), (1200, 100));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deck_wallpaper_layout_enforces_device_coverage_and_slices_static_and_animated_media() {
        // 1. Stream Deck + supports both GridOnly (800x388) and GridAndTouchStrip (800x520)
        let plus_grid = DeckWallpaperLayout::for_device(
            DeviceKind::StreamDeckPlus,
            PageWallpaperMode::GridOnly,
        )
        .expect("SD+ GridOnly layout");
        assert_eq!((plus_grid.canvas_w, plus_grid.canvas_h), (800, 388));
        assert_eq!(plus_grid.key_rects.len(), 8);
        assert!(plus_grid.touch_rect.is_none());

        let plus_full = DeckWallpaperLayout::for_device(
            DeviceKind::StreamDeckPlus,
            PageWallpaperMode::GridAndTouchStrip,
        )
        .expect("SD+ full layout");
        assert_eq!((plus_full.canvas_w, plus_full.canvas_h), (800, 520));
        assert_eq!(plus_full.key_rects.len(), 8);
        assert_eq!(
            plus_full.touch_rect,
            Some(WallpaperRect {
                x: 0,
                y: 420,
                w: 800,
                h: 100
            })
        );

        // 2. Stream Deck + XL supports both GridOnly (1200x525) and GridAndTouchStrip (1200x650)
        let pxl_grid = DeckWallpaperLayout::for_device(
            DeviceKind::StreamDeckPlusXL,
            PageWallpaperMode::GridOnly,
        )
        .expect("SD+ XL GridOnly layout");
        assert_eq!((pxl_grid.canvas_w, pxl_grid.canvas_h), (1200, 525));
        assert_eq!(pxl_grid.key_rects.len(), 36);
        assert!(pxl_grid.touch_rect.is_none());

        let pxl_full = DeckWallpaperLayout::for_device(
            DeviceKind::StreamDeckPlusXL,
            PageWallpaperMode::GridAndTouchStrip,
        )
        .expect("SD+ XL full layout");
        assert_eq!((pxl_full.canvas_w, pxl_full.canvas_h), (1200, 650));
        assert_eq!(pxl_full.key_rects.len(), 36);
        assert_eq!(
            pxl_full.touch_rect,
            Some(WallpaperRect {
                x: 0,
                y: 550,
                w: 1200,
                h: 100
            })
        );

        // 3. All other visual devices strictly clamp to GridOnly with no touch strip rect
        for kind in [
            DeviceKind::StreamDeckMini,
            DeviceKind::StreamDeckOriginal,
            DeviceKind::StreamDeckMK2,
            DeviceKind::StreamDeckXL,
            DeviceKind::StreamDeckNeo,
            DeviceKind::StreamDeckStudio,
        ] {
            let layout = DeckWallpaperLayout::for_device(kind, PageWallpaperMode::GridAndTouchStrip)
                .expect("visual layout");
            assert_eq!(layout.mode, PageWallpaperMode::GridOnly);
            assert!(layout.touch_rect.is_none());
            assert_eq!(layout.key_rects.len(), kind.total_keys());
            for r in &layout.key_rects {
                assert!(r.x + r.w <= layout.canvas_w);
                assert!(r.y + r.h <= layout.canvas_h);
            }
        }
        assert!(DeckWallpaperLayout::for_device(
            DeviceKind::StreamDeckPedal,
            PageWallpaperMode::GridAndTouchStrip
        )
        .is_none());

        // 4. Static PNG & JPEG slicing + dim scaling + animated GIF lockstep slicing
        let dir = std::env::temp_dir().join(format!(
            "ballista_page_wp_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);

        // Create a 2-tone test PNG: top half bright red (200, 0, 0), bottom half bright blue (0, 0, 200)
        let png_path = dir.join("wall.png");
        let mut img = RgbaImage::new(80, 52);
        for y in 0..52 {
            let px = if y < 26 {
                image::Rgba([200, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 200, 255])
            };
            for x in 0..80 {
                img.put_pixel(x, y, px);
            }
        }
        img.save(&png_path).expect("save png");
        let png_str = png_path.to_string_lossy().to_string();

        let sliced = load_static_page_wallpaper(
            &png_str,
            DeviceKind::StreamDeckPlus,
            PageWallpaperMode::GridAndTouchStrip,
            50,
        )
        .expect("slice SD+ full PNG");
        assert_eq!(sliced.keys.len(), 8);
        assert_eq!(sliced.keys[0].dimensions(), (120, 120));
        // Top row should be dimmed red (~100, 0, 0); touch strip at bottom should be dimmed blue (~0, 0, 100)
        let top_px = sliced.keys[0].get_pixel(60, 60).0;
        assert!((top_px[0] as i32 - 100).abs() <= 4 && top_px[2] <= 4);
        let strip = sliced.touch_strip.expect("touch strip slice present");
        assert_eq!(strip.dimensions(), (800, 100));
        let strip_px = strip.get_pixel(400, 50).0;
        assert!(strip_px[0] <= 4 && (strip_px[2] as i32 - 100).abs() <= 4);

        let sliced_grid_only = load_static_page_wallpaper(
            &png_str,
            DeviceKind::StreamDeckPlus,
            PageWallpaperMode::GridOnly,
            0,
        )
        .expect("slice SD+ grid only");
        assert!(sliced_grid_only.touch_strip.is_none());

        // Animated 2-frame GIF test
        let gif_path = dir.join("anim.gif");
        {
            use image::codecs::gif::{GifEncoder, Repeat};
            let file = std::fs::File::create(&gif_path).expect("create gif");
            let mut enc = GifEncoder::new(file);
            enc.set_repeat(Repeat::Infinite).expect("repeat");
            let f1 = image::Frame::from_parts(
                RgbaImage::from_pixel(16, 10, image::Rgba([0, 200, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(60, 1),
            );
            let f2 = image::Frame::from_parts(
                RgbaImage::from_pixel(16, 10, image::Rgba([200, 200, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(60, 1),
            );
            enc.encode_frame(f1).expect("gif f1");
            enc.encode_frame(f2).expect("gif f2");
        }
        let gif_str = gif_path.to_string_lossy().to_string();
        let anim = load_animated_page_wallpaper(
            &gif_str,
            DeviceKind::StreamDeckPlus,
            PageWallpaperMode::GridAndTouchStrip,
            0,
        )
        .expect("load animated page wp");
        assert_eq!(anim.frames.len(), 2);
        assert_eq!(anim.frames[0].keys.len(), 8);
        assert!(anim.frames[0].touch_strip.is_some());
        assert!(anim.frames[0].delay_ms >= 40);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_wallpaper_mode_auto_detects_filenames_dimensions_and_fallbacks() {
        // 1. Non-touch devices always resolve to GridOnly
        let mk2 = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckMK2,
            "cyberpunk_full.png",
            Some((800, 520)),
            false,
        );
        assert_eq!(mk2.mode, PageWallpaperMode::GridOnly);
        assert_eq!(mk2.reason, WallpaperModeDetectionReason::NonTouchDevice);

        // 2. Explicit filename hints override dimensions
        let fn_buttons = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlus,
            "/tmp/nebula_buttons_only.png",
            Some((1920, 1080)),
            false,
        );
        assert_eq!(fn_buttons.mode, PageWallpaperMode::GridOnly);
        assert_eq!(fn_buttons.reason, WallpaperModeDetectionReason::FilenameHint);

        let fn_suffix = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlusXL,
            "/tmp/theme_buttons.png",
            Some((1920, 1080)),
            false,
        );
        assert_eq!(fn_suffix.mode, PageWallpaperMode::GridOnly);
        assert_eq!(fn_suffix.reason, WallpaperModeDetectionReason::FilenameHint);

        let fn_touch = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlus,
            "/tmp/theme_buttons_and_touch_strip.png",
            Some((1920, 1080)),
            true,
        );
        assert_eq!(fn_touch.mode, PageWallpaperMode::GridAndTouchStrip);
        assert_eq!(fn_touch.reason, WallpaperModeDetectionReason::FilenameHint);

        let fn_full = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlusXL,
            "/tmp/cyberpunk_full.webp",
            Some((1920, 1080)),
            true,
        );
        assert_eq!(fn_full.mode, PageWallpaperMode::GridAndTouchStrip);
        assert_eq!(fn_full.reason, WallpaperModeDetectionReason::FilenameHint);

        // False-positive guard: "tron_grid_1920x1080.png" and "full_moon.jpg" must NOT trigger filename hints
        let fp_grid = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlus,
            "/tmp/tron_grid_1920x1080.png",
            Some((1920, 1080)),
            false,
        );
        assert_eq!(fp_grid.mode, PageWallpaperMode::GridAndTouchStrip);
        assert_eq!(
            fp_grid.reason,
            WallpaperModeDetectionReason::DefaultFull(Some((1920, 1080)))
        );

        let fp_full = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlus,
            "/tmp/full_moon.jpg",
            Some((1920, 1080)),
            true,
        );
        assert_eq!(fp_full.mode, PageWallpaperMode::GridOnly);
        assert_eq!(
            fp_full.reason,
            WallpaperModeDetectionReason::ExistingTouchStripOverride(Some((1920, 1080)))
        );

        // 3. Exact & 2x dimensions match on Stream Deck + and Stream Deck + XL
        let plus_grid = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlus,
            "/tmp/wallpaper.png",
            Some((1600, 776)),
            false,
        );
        assert_eq!(plus_grid.mode, PageWallpaperMode::GridOnly);
        assert_eq!(
            plus_grid.reason,
            WallpaperModeDetectionReason::DimensionsMatch(1600, 776)
        );

        let plus_full = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlus,
            "/tmp/wallpaper.png",
            Some((800, 520)),
            true,
        );
        assert_eq!(plus_full.mode, PageWallpaperMode::GridAndTouchStrip);
        assert_eq!(
            plus_full.reason,
            WallpaperModeDetectionReason::DimensionsMatch(800, 520)
        );

        let pxl_grid = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlusXL,
            "/tmp/wallpaper.png",
            Some((2400, 1050)),
            false,
        );
        assert_eq!(pxl_grid.mode, PageWallpaperMode::GridOnly);
        assert_eq!(
            pxl_grid.reason,
            WallpaperModeDetectionReason::DimensionsMatch(2400, 1050)
        );

        let pxl_full = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlusXL,
            "/tmp/wallpaper.png",
            Some((1200, 650)),
            false,
        );
        assert_eq!(pxl_full.mode, PageWallpaperMode::GridAndTouchStrip);
        assert_eq!(
            pxl_full.reason,
            WallpaperModeDetectionReason::DimensionsMatch(1200, 650)
        );

        // 4. Generic 16:9 / 21:9 images on Plus XL respect existing Touch Strip override
        let pxl_generic_ov = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlusXL,
            "/tmp/sunset.jpg",
            Some((1920, 1080)),
            true,
        );
        assert_eq!(pxl_generic_ov.mode, PageWallpaperMode::GridOnly);
        assert_eq!(
            pxl_generic_ov.reason,
            WallpaperModeDetectionReason::ExistingTouchStripOverride(Some((1920, 1080)))
        );

        let pxl_generic_default = detect_page_wallpaper_mode_from_meta(
            DeviceKind::StreamDeckPlusXL,
            "/tmp/ultrawide.jpg",
            Some((3440, 1440)),
            false,
        );
        assert_eq!(pxl_generic_default.mode, PageWallpaperMode::GridAndTouchStrip);
        assert_eq!(
            pxl_generic_default.reason,
            WallpaperModeDetectionReason::DefaultFull(Some((3440, 1440)))
        );
    }
}
