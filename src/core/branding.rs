use crate::core::animation::{apply_hardware_transform, encode_hardware_image};
use crate::models::{DeviceKind, KeyImageFormat};
use image::{imageops::FilterType, ImageBuffer, Rgb, RgbImage, RgbaImage};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

const LOGO_2X2_PNG: &[u8] = include_bytes!("../../resources/branding/logo-2x2.png");
const TOUCHSTRIP_PNG: &[u8] = include_bytes!("../../resources/branding/touchstrip.png");

static RENDER_CACHE: OnceLock<Mutex<HashMap<DeviceKind, Arc<BrandingFrames>>>> = OnceLock::new();

/// Pre-encoded native hardware frames for displaying the Ballista branding
/// (centered logo + black surround keys + touch strip / info bar) on a Stream Deck model.
#[derive(Clone)]
pub struct BrandingFrames {
    pub black_key: Vec<u8>,
    pub logo_keys: HashMap<usize, Vec<u8>>,
    pub touchscreen_jpeg: Option<Vec<u8>>,
    pub neo_info_bar_jpeg: Option<Vec<u8>>,
}

/// Composites an RGBA image onto a pure `#000000` black canvas so transparent
/// pixels (even with non-zero RGB channels) always become crisp black.
fn composite_over_black(rgba: &RgbaImage) -> RgbImage {
    let (w, h) = rgba.dimensions();
    let mut out = ImageBuffer::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = px[3] as u16;
        let r = ((px[0] as u16 * a + 127) / 255) as u8;
        let g = ((px[1] as u16 * a + 127) / 255) as u8;
        let b = ((px[2] as u16 * a + 127) / 255) as u8;
        out.put_pixel(x, y, Rgb([r, g, b]));
    }
    out
}

fn load_logo_rgb() -> RgbImage {
    let img = image::load_from_memory(LOGO_2X2_PNG)
        .expect("Embedded resources/branding/logo-2x2.png must be a valid PNG")
        .to_rgba8();
    composite_over_black(&img)
}

fn load_touchstrip_rgb() -> RgbImage {
    let img = image::load_from_memory(TOUCHSTRIP_PNG)
        .expect("Embedded resources/branding/touchstrip.png must be a valid PNG")
        .to_rgba8();
    composite_over_black(&img)
}

/// Centered key-grid layout for the Ballista branding logo on a visual Stream Deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LogoGridLayout {
    start_row: usize,
    start_col: usize,
    span_rows: usize,
    span_cols: usize,
    /// Optional horizontal bezel gap (in key-pixel units) used when a 2-key-tall square logo
    /// spans 3 columns (e.g. Stream Deck Mini 2x3) so the outer frame preserves 1:1 proportions
    /// while keeping the letter "B" cleanly inside the center column.
    horiz_gap_px: u32,
}

/// Computes a grid-symmetric logo block for any visual Stream Deck so the branding logo is
/// always centered on both axes regardless of even/odd row and column parity:
/// - Even × Even (XL 4x8, Plus 2x4, Neo 2x4, Studio 2x16): centered 2×2 block
/// - Odd  × Odd  (Original / MK.2 3x5): centered 3×3 block
/// - Even × Odd  (Plus XL 4x9): centered 4×3 block (3-key-wide square centered vertically)
/// - Even × Odd  (Mini 2x3): centered 2×3 block (2-key-tall square centered horizontally)
fn center_logo_layout(kind: DeviceKind, kw: u32) -> Option<LogoGridLayout> {
    let (rows, cols) = kind.grid_dimensions();
    if rows < 2 || cols < 2 {
        return None;
    }

    let (span_rows, span_cols, horiz_gap_px) = match (rows % 2 == 0, cols % 2 == 0) {
        // Even × Even: classic 2×2 center block
        (true, true) => (2, 2, 0),
        // Odd × Odd (e.g. Original / MK.2 3×5): centered 3×3 block
        (false, false) => (3.min(rows), 3.min(cols), 0),
        // Even × Odd (e.g. Plus XL 4×9 -> 4×3 bold logo; Mini 2×3 -> 2×3 centered square)
        (true, false) => {
            let span_c = 3.min(cols);
            if rows >= 4 {
                (4, span_c, 0)
            } else {
                let gap = ((kw as f64) * 0.14).round().max(4.0) as u32;
                (2, span_c, gap)
            }
        }
        // Odd × Even (future-proofing): match vertical/horizontal parity cleanly
        (false, true) => (3.min(rows), 2, 0),
    };

    let start_row = (rows - span_rows) / 2;
    let start_col = (cols - span_cols) / 2;

    Some(LogoGridLayout {
        start_row,
        start_col,
        span_rows,
        span_cols,
        horiz_gap_px,
    })
}

/// Renders and caches the native hardware-encoded Ballista branding frames for `kind`.
pub fn branding_frames_for(kind: DeviceKind) -> Arc<BrandingFrames> {
    let cache = RENDER_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(existing) = cache.lock().unwrap().get(&kind).cloned() {
        return existing;
    }

    let built = Arc::new(build_branding_frames(kind));
    cache.lock().unwrap().insert(kind, built.clone());
    built
}

fn build_branding_frames(kind: DeviceKind) -> BrandingFrames {
    let format = kind.key_image_format();
    let (rot_ccw, flip_x, flip_y) = kind.key_image_transform();

    let (black_key, logo_keys) = if let Some((kw, kh)) = kind.key_image_size() {
        let black_img: RgbImage = ImageBuffer::from_pixel(kw, kh, Rgb([0, 0, 0]));
        let black_encoded = encode_hardware_image(&black_img, format, 90);

        let mut map = HashMap::new();
        if let Some(layout) = center_logo_layout(kind, kw) {
            let (_, cols) = kind.grid_dimensions();
            let logo = load_logo_rgb();

            let canvas_w = layout.span_cols as u32 * kw
                + (layout.span_cols as u32).saturating_sub(1) * layout.horiz_gap_px;
            let canvas_h = layout.span_rows as u32 * kh;
            // Always preserve a 1:1 square logo centered inside the block canvas
            let logo_size = canvas_w.min(canvas_h);
            let scaled = image::imageops::resize(&logo, logo_size, logo_size, FilterType::Lanczos3);

            let mut canvas: RgbImage = ImageBuffer::from_pixel(canvas_w, canvas_h, Rgb([0, 0, 0]));
            let x_off = ((canvas_w - logo_size) / 2) as i64;
            let y_off = ((canvas_h - logo_size) / 2) as i64;
            image::imageops::replace(&mut canvas, &scaled, x_off, y_off);

            for dr in 0..layout.span_rows {
                for dc in 0..layout.span_cols {
                    let qx = dc as u32 * (kw + layout.horiz_gap_px);
                    let qy = dr as u32 * kh;
                    let key_idx = (layout.start_row + dr) * cols + (layout.start_col + dc);
                    let tile = image::imageops::crop_imm(&canvas, qx, qy, kw, kh).to_image();
                    let transformed = apply_hardware_transform(tile, rot_ccw, flip_x, flip_y);
                    let encoded = encode_hardware_image(&transformed, format, 95);
                    map.insert(key_idx, encoded);
                }
            }
        }
        (black_encoded, map)
    } else {
        (Vec::new(), HashMap::new())
    };

    // Touch strip (Stream Deck + = 800x100 center-cropped from 1200x100; Plus XL = full 1200x100)
    let touchscreen_jpeg = kind.touchscreen_size().map(|(tw, th)| {
        let strip_src = load_touchstrip_rgb();
        // Normalize source (2000x166, ~12:1) to full 1200x100 scale so typography stays identical
        // physical size on both Stream Deck + (800x100) and Stream Deck + XL (1200x100).
        let full_w = (th * 12).max(tw);
        let scaled = image::imageops::resize(&strip_src, full_w, th, FilterType::Lanczos3);
        let cropped = if full_w > tw {
            let x_off = (full_w - tw) / 2;
            image::imageops::crop_imm(&scaled, x_off, 0, tw, th).to_image()
        } else {
            scaled
        };
        let transformed =
            apply_hardware_transform(cropped, kind.touchscreen_rotation_ccw(), false, false);
        encode_hardware_image(&transformed, KeyImageFormat::Jpeg, 95)
    });

    // Stream Deck Neo 248x58 Info Bar (crop around centered "Ballista" wordmark and flip 180°)
    let neo_info_bar_jpeg = kind.info_screen_size().map(|(nw, nh)| {
        let strip_src = load_touchstrip_rgb();
        // Scale height to fit Neo info bar with comfortable margins, then center-crop width
        let scaled_w = ((strip_src.width() as f64 / strip_src.height().max(1) as f64) * nh as f64)
            .round()
            .max(nw as f64) as u32;
        let scaled = image::imageops::resize(&strip_src, scaled_w, nh, FilterType::Lanczos3);
        let x_off = (scaled_w.saturating_sub(nw)) / 2;
        let cropped = image::imageops::crop_imm(&scaled, x_off, 0, nw, nh).to_image();
        let transformed = apply_hardware_transform(cropped, 0, true, true);
        encode_hardware_image(&transformed, KeyImageFormat::Jpeg, 95)
    });

    BrandingFrames {
        black_key,
        logo_keys,
        touchscreen_jpeg,
        neo_info_bar_jpeg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_branding_assets_decode_and_composite_cleanly() {
        let logo = load_logo_rgb();
        assert_eq!(logo.dimensions(), (1002, 1002));
        // Transparent corners in source PNG must composite to pure black
        assert_eq!(*logo.get_pixel(0, 0), Rgb([0, 0, 0]));
        assert_eq!(*logo.get_pixel(1001, 1001), Rgb([0, 0, 0]));
        // Foreground pixels should use the muted silver-grey palette (~#8C8C90), not harsh pure white
        let max_logo_ch = logo.pixels().flat_map(|p| p.0).max().unwrap_or(0);
        assert!(
            (120..=170).contains(&max_logo_ch),
            "expected muted grey logo foreground, got max channel {max_logo_ch}"
        );

        let strip = load_touchstrip_rgb();
        assert_eq!(strip.dimensions(), (2000, 166));
        assert_eq!(*strip.get_pixel(0, 0), Rgb([0, 0, 0]));
        let max_strip_ch = strip.pixels().flat_map(|p| p.0).max().unwrap_or(0);
        assert!(
            (120..=170).contains(&max_strip_ch),
            "expected muted grey touchstrip foreground, got max channel {max_strip_ch}"
        );
    }

    #[test]
    fn centered_logo_key_indices_are_symmetric_across_all_visual_devices() {
        let sorted_keys = |kind: DeviceKind| -> Vec<usize> {
            let frames = branding_frames_for(kind);
            let mut keys: Vec<usize> = frames.logo_keys.keys().copied().collect();
            keys.sort();
            keys
        };

        // Verify mathematical symmetry for every visual Stream Deck model
        let all_visual = [
            DeviceKind::StreamDeckOriginal,
            DeviceKind::StreamDeckMK2,
            DeviceKind::StreamDeckMini,
            DeviceKind::StreamDeckXL,
            DeviceKind::StreamDeckNeo,
            DeviceKind::StreamDeckPlus,
            DeviceKind::StreamDeckPlusXL,
            DeviceKind::StreamDeckStudio,
        ];
        for kind in all_visual {
            let (rows, cols) = kind.grid_dimensions();
            let (kw, _) = kind.key_image_size().expect("visual device must have key size");
            let layout = center_logo_layout(kind, kw).expect("visual device must have logo layout");
            let bottom_margin = rows - (layout.start_row + layout.span_rows);
            let right_margin = cols - (layout.start_col + layout.span_cols);
            assert_eq!(
                layout.start_row, bottom_margin,
                "{kind:?}: top/bottom margin mismatch"
            );
            assert_eq!(
                layout.start_col, right_margin,
                "{kind:?}: left/right margin mismatch"
            );
            let frames = branding_frames_for(kind);
            assert!(!frames.black_key.is_empty(), "{kind:?}: black_key empty");
            assert_eq!(
                frames.logo_keys.len(),
                layout.span_rows * layout.span_cols,
                "{kind:?}: logo_keys count mismatch"
            );
            for bytes in frames.logo_keys.values() {
                assert!(!bytes.is_empty(), "{kind:?}: empty encoded key frame");
            }
        }

        // Stream Deck XL: 4x8 -> rows 1..=2, cols 3..=4 -> keys 11, 12, 19, 20
        assert_eq!(sorted_keys(DeviceKind::StreamDeckXL), vec![11, 12, 19, 20]);
        assert!(branding_frames_for(DeviceKind::StreamDeckXL).touchscreen_jpeg.is_none());

        // Stream Deck +: 2x4 -> rows 0..=1, cols 1..=2 -> keys 1, 2, 5, 6 + 800x100 strip
        assert_eq!(sorted_keys(DeviceKind::StreamDeckPlus), vec![1, 2, 5, 6]);
        assert!(branding_frames_for(DeviceKind::StreamDeckPlus)
            .touchscreen_jpeg
            .as_ref()
            .is_some_and(|b| !b.is_empty()));

        // Stream Deck + XL: 4x9 -> rows 0..=3, cols 3..=5 (12 keys, 3 blank left / 3 blank right)
        assert_eq!(
            sorted_keys(DeviceKind::StreamDeckPlusXL),
            vec![3, 4, 5, 12, 13, 14, 21, 22, 23, 30, 31, 32]
        );
        assert!(branding_frames_for(DeviceKind::StreamDeckPlusXL)
            .touchscreen_jpeg
            .as_ref()
            .is_some_and(|b| !b.is_empty()));

        // Stream Deck Original / MK.2: 3x5 -> rows 0..=2, cols 1..=3 (9 keys, 1 blank left / 1 right)
        let expected_3x5 = vec![1, 2, 3, 6, 7, 8, 11, 12, 13];
        assert_eq!(sorted_keys(DeviceKind::StreamDeckOriginal), expected_3x5);
        assert_eq!(sorted_keys(DeviceKind::StreamDeckMK2), expected_3x5);

        // Stream Deck Mini: 2x3 -> rows 0..=1, cols 0..=2 (6 keys, centered square across all 3 cols)
        assert_eq!(sorted_keys(DeviceKind::StreamDeckMini), vec![0, 1, 2, 3, 4, 5]);

        // Stream Deck Neo: 2x4 -> rows 0..=1, cols 1..=2 + 248x58 info bar
        assert_eq!(sorted_keys(DeviceKind::StreamDeckNeo), vec![1, 2, 5, 6]);
        assert!(branding_frames_for(DeviceKind::StreamDeckNeo)
            .neo_info_bar_jpeg
            .as_ref()
            .is_some_and(|b| !b.is_empty()));

        // Stream Deck Studio: 2x16 -> rows 0..=1, cols 7..=8 (7 blank left / 7 blank right)
        assert_eq!(sorted_keys(DeviceKind::StreamDeckStudio), vec![7, 8, 23, 24]);
    }
}
