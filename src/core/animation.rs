use crate::models::{DeviceKind, KeyImageFormat};
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, RgbImage};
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

#[derive(Debug, Clone)]
pub struct GifAnimation {
    pub frames: Vec<(Vec<u8>, u32)>, // (encoded_bytes, delay_ms)
}

const MAX_GIF_FRAMES: usize = 240;

impl GifAnimation {
    /// Fast check whether a `.gif` file contains more than 1 frame (returns `false` for static 1-frame GIFs).
    pub fn is_animated_gif(path: &str) -> bool {
        if !path.to_lowercase().ends_with(".gif") || !Path::new(path).exists() {
            return false;
        }
        let Ok(file) = File::open(path) else {
            return false;
        };
        let Ok(decoder) = GifDecoder::new(BufReader::new(file)) else {
            return false;
        };
        decoder.into_frames().take(2).filter_map(|r| r.ok()).count() > 1
    }

    pub fn load_key_gif(path: &str, kind: DeviceKind) -> Option<Self> {
        let (w, h) = kind.key_image_size()?;
        if !path.to_lowercase().ends_with(".gif") || !Path::new(path).exists() {
            return None;
        }
        let file = File::open(path).ok()?;
        let decoder = GifDecoder::new(BufReader::new(file)).ok()?;
        let raw_frames: Vec<_> = decoder
            .into_frames()
            .take(MAX_GIF_FRAMES)
            .filter_map(|r| r.ok())
            .collect();
        if raw_frames.len() <= 1 {
            return None;
        }

        let (rot_ccw, flip_x, flip_y) = kind.key_image_transform();
        let format = kind.key_image_format();
        let mut frames = Vec::with_capacity(raw_frames.len());
        for f in raw_frames {
            let (num, denom) = f.delay().numer_denom_ms();
            let delay_ms = if denom == 0 { num.max(30) } else { (num / denom).max(30) };
            let img = image::DynamicImage::ImageRgba8(f.into_buffer());
            let resized = img.resize_exact(w, h, image::imageops::FilterType::Triangle).to_rgb8();
            let transformed = apply_hardware_transform(resized, rot_ccw, flip_x, flip_y);
            let encoded = encode_hardware_image(&transformed, format, 90);
            frames.push((encoded, delay_ms));
        }

        Some(Self { frames })
    }

    pub fn load_touchscreen_gif(path: &str, kind: DeviceKind) -> Option<Self> {
        let (w, h) = kind.touchscreen_size()?;
        if !path.to_lowercase().ends_with(".gif") || !Path::new(path).exists() {
            return None;
        }
        let file = File::open(path).ok()?;
        let decoder = GifDecoder::new(BufReader::new(file)).ok()?;
        let raw_frames: Vec<_> = decoder
            .into_frames()
            .take(MAX_GIF_FRAMES)
            .filter_map(|r| r.ok())
            .collect();
        if raw_frames.len() <= 1 {
            return None;
        }

        let rot_ccw = kind.touchscreen_rotation_ccw();
        let mut frames = Vec::with_capacity(raw_frames.len());
        for f in raw_frames {
            let (num, denom) = f.delay().numer_denom_ms();
            let delay_ms = if denom == 0 { num.max(20) } else { (num / denom).max(20) };
            let img = image::DynamicImage::ImageRgba8(f.into_buffer());
            let resized = img.resize_exact(w, h, image::imageops::FilterType::Triangle).to_rgb8();
            let transformed = apply_hardware_transform(resized, rot_ccw, false, false);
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
        if !path.to_lowercase().ends_with(".gif") || !Path::new(path).exists() {
            return None;
        }
        let file = File::open(path).ok()?;
        let decoder = GifDecoder::new(BufReader::new(file)).ok()?;
        let raw_frames: Vec<_> = decoder
            .into_frames()
            .take(MAX_GIF_FRAMES)
            .filter_map(|r| r.ok())
            .collect();
        if raw_frames.is_empty() {
            return None;
        }

        // Precompute transparent rounded-corner pixel offsets ONCE instead of evaluating float math on every frame
        let corner_mask: Vec<usize> = if radius > 0.0 {
            let r = radius as f32;
            let r2 = r * r;
            let dim_f = dim as f32;
            let mut masked = Vec::new();
            for y in 0..dim {
                let yf = y as f32 + 0.5;
                if yf >= r && yf <= dim_f - r {
                    continue;
                }
                for x in 0..dim {
                    let xf = x as f32 + 0.5;
                    let in_tl = xf < r && yf < r && (xf - r).powi(2) + (yf - r).powi(2) > r2;
                    let in_tr = xf > dim_f - r && yf < r && (xf - (dim_f - r)).powi(2) + (yf - r).powi(2) > r2;
                    let in_bl = xf < r && yf > dim_f - r && (xf - r).powi(2) + (yf - (dim_f - r)).powi(2) > r2;
                    let in_br = xf > dim_f - r && yf > dim_f - r && (xf - (dim_f - r)).powi(2) + (yf - (dim_f - r)).powi(2) > r2;
                    if in_tl || in_tr || in_bl || in_br {
                        masked.push(((y * dim + x) * 4) as usize);
                    }
                }
            }
            masked
        } else {
            Vec::new()
        };

        let mut frames = Vec::with_capacity(raw_frames.len());
        for f in raw_frames {
            let (num, denom) = f.delay().numer_denom_ms();
            let delay_ms = if denom == 0 { num.max(30) } else { (num / denom).max(30) };
            let img = image::DynamicImage::ImageRgba8(f.into_buffer());
            let resized = img.resize_exact(dim, dim, image::imageops::FilterType::Triangle);
            let mut raw = resized.to_rgba8().into_raw();

            for &off in &corner_mask {
                raw[off] = 0;
                raw[off + 1] = 0;
                raw[off + 2] = 0;
                raw[off + 3] = 0;
            }

            frames.push(RawGifFrame {
                rgba: raw,
                width: dim,
                height: dim,
                delay_ms,
            });
        }

        Some(frames)
    }
}
