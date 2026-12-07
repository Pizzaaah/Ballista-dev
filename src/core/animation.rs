use crate::models::{DeviceKind, KeyImageFormat};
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

/// Alpha-composites an RGBA image over opaque black for hardware LCD/OLED encoding so transparent
/// animated WebP/APNG/GIF stickers never show white fringe artifacts.
fn rgba_over_black_to_rgb8(img: &RgbaImage) -> RgbImage {
    let (w, h) = img.dimensions();
    let src = img.as_raw();
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for px in src.chunks_exact(4) {
        let a = px[3] as u16;
        if a == 255 {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        } else if a == 0 {
            rgb.push(0);
            rgb.push(0);
            rgb.push(0);
        } else {
            rgb.push(((px[0] as u16 * a) / 255) as u8);
            rgb.push(((px[1] as u16 * a) / 255) as u8);
            rgb.push(((px[2] as u16 * a) / 255) as u8);
        }
    }
    RgbImage::from_raw(w, h, rgb).unwrap_or_else(|| RgbImage::new(w, h))
}

#[derive(Debug, Clone)]
pub struct GifAnimation {
    pub frames: Vec<(Vec<u8>, u32)>, // (encoded_bytes, delay_ms)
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

    pub fn load_touchscreen_gif(path: &str, kind: DeviceKind) -> Option<Self> {
        let (w, h) = kind.touchscreen_size()?;
        let raw_frames = decode_animated_frames(path, 20)?;

        let rot_ccw = kind.touchscreen_rotation_ccw();
        let mut frames = Vec::with_capacity(raw_frames.len());
        for (rgba, delay_ms) in raw_frames {
            let resized = image::imageops::resize(&rgba, w, h, image::imageops::FilterType::Triangle);
            let rgb = rgba_over_black_to_rgb8(&resized);
            let transformed = apply_hardware_transform(rgb, rot_ccw, false, false);
            let encoded = encode_hardware_image(&transformed, KeyImageFormat::Jpeg, 92);
            frames.push((encoded, delay_ms));
        }

        Some(Self { frames })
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

// ========================= Host-Driven RGBA8888 Slot Transitions =========================

/// Supported host-driven transitions for `set_frame` and `set_media`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionKind {
    Crossfade,
    SlideLeft,
    SlideRight,
    SlideUp,
    SlideDown,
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
            "pop" | "zoom" => Some(Self::Pop),
            "flip_x" => Some(Self::FlipX),
            "flip_y" => Some(Self::FlipY),
            "wipe_up" => Some(Self::WipeUp),
            "wipe_right" => Some(Self::WipeRight),
            _ => None,
        }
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
    fn all_ten_transition_kinds_parse_and_composite_cleanly() {
        let names = [
            "crossfade",
            "slide_left",
            "slide_right",
            "slide_up",
            "slide_down",
            "pop",
            "flip_x",
            "flip_y",
            "wipe_up",
            "wipe_right",
        ];
        let prev = solid_rgba(24, 24, [20, 40, 200, 255]);
        let next = solid_rgba(24, 24, [240, 80, 30, 255]);

        for name in names {
            let kind = TransitionKind::parse(name).expect(name);
            let start = composite_transition_frame(kind, &prev, &next, 24, 24, 0.0);
            let mid = composite_transition_frame(kind, &prev, &next, 24, 24, 0.5);
            let end = composite_transition_frame(kind, &prev, &next, 24, 24, 1.0);
            assert_eq!(start, prev, "{name} t=0 must match prev");
            assert_eq!(end, next, "{name} t=1 must match next");
            assert_eq!(mid.len(), prev.len(), "{name} t=0.5 len");
            assert_ne!(mid, prev, "{name} t=0.5 must differ from prev");
            assert_ne!(mid, next, "{name} t=0.5 must differ from next");
        }
        assert!(TransitionKind::parse("unknown_fx").is_none());
        assert_eq!(clamp_transition_duration_ms(None), 220);
        assert_eq!(clamp_transition_duration_ms(Some(10)), 60);
        assert_eq!(clamp_transition_duration_ms(Some(9999)), 1500);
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

        let _ = std::fs::remove_dir_all(&dir);
    }
}
