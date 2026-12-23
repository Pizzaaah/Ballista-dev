use crate::models::{DeviceKind, Profile, TextVerticalAlign};
use gio::prelude::FileExt;
use gtk::cairo;
use gtk::prelude::*;
use gtk::{Box, Button, CenterBox, DrawingArea, Grid, Label, Orientation, Overlay, Picture};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

/// Returns a lightweight filesystem content fingerprint `(mtime_nanos, byte_len, inode)`
/// so texture caches and bridge `SetMedia` deduplication stay 100% accurate even when a
/// plugin atomically overwrites the same filename (e.g. `np_dial_0.png`).
pub fn file_content_stamp(path: &str) -> Option<(u128, u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_nanos = meta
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
    Some((mtime_nanos, meta.len(), ino))
}

#[derive(Hash, PartialEq, Eq, Clone)]
struct TextureCacheKey {
    path: String,
    stamp: (u128, u64, u64),
    width: i32,
    height: i32,
    radius_tenths: i32,
    preserve_aspect: bool,
}

struct BoundedTextureCache {
    map: HashMap<TextureCacheKey, gtk::gdk::Texture>,
    order: VecDeque<TextureCacheKey>,
    max_entries: usize,
}

impl BoundedTextureCache {
    fn new(max_entries: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            max_entries,
        }
    }

    fn get(&self, key: &TextureCacheKey) -> Option<gtk::gdk::Texture> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: TextureCacheKey, tex: gtk::gdk::Texture) {
        if let std::collections::hash_map::Entry::Occupied(mut entry) = self.map.entry(key.clone()) {
            entry.insert(tex);
            return;
        }
        while self.map.len() >= self.max_entries {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, tex);
    }
}

thread_local! {
    static TEXTURE_CACHE: RefCell<BoundedTextureCache> = RefCell::new(BoundedTextureCache::new(160));
    // Caches both hits (`Some(path)`) and negative misses (`None`) so missing icon names never trigger ~100 stat() storms
    static RESOLVED_ICON_CACHE: RefCell<HashMap<(String, i32), Option<String>>> = RefCell::new(HashMap::new());
}

pub fn resolve_icon_path(icon_name_or_path: &str, size: i32) -> Option<String> {
    if icon_name_or_path.is_empty() {
        return None;
    }
    // 1. Direct path check (handles AppImage, Snap, and user absolute icon paths)
    let p = std::path::Path::new(icon_name_or_path);
    if p.is_absolute() && p.exists() {
        return Some(icon_name_or_path.to_string());
    }

    let cache_key = (icon_name_or_path.to_string(), size);
    if let Some(cached_opt) = RESOLVED_ICON_CACHE.with(|c| c.borrow().get(&cache_key).cloned()) {
        match cached_opt {
            Some(cached) => {
                if std::path::Path::new(&cached).exists() {
                    return Some(cached);
                }
                RESOLVED_ICON_CACHE.with(|c| {
                    c.borrow_mut().remove(&cache_key);
                });
            }
            None => return None,
        }
    }

    let resolved = resolve_icon_path_uncached(icon_name_or_path, size);
    RESOLVED_ICON_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= 1024 {
            map.clear();
        }
        map.insert(cache_key, resolved.clone());
    });
    resolved
}

fn resolve_icon_path_uncached(icon_name_or_path: &str, size: i32) -> Option<String> {
    let p = std::path::Path::new(icon_name_or_path);

    let raw_name = p.file_name().and_then(|n| n.to_str()).unwrap_or(icon_name_or_path);
    let clean_name = raw_name
        .strip_suffix(".svg")
        .or_else(|| raw_name.strip_suffix(".png"))
        .or_else(|| raw_name.strip_suffix(".xpm"))
        .unwrap_or(raw_name);

    // 2. GtkIconTheme lookup (main-thread only — augment search paths with Flatpak & Snap icon roots!)
    if gtk::is_initialized_main_thread() {
        if let Some(display) = gtk::gdk::Display::default() {
            let theme = gtk::IconTheme::for_display(&display);
            let home = std::env::var("HOME").unwrap_or_default();
            let extra_roots = [
                format!("{home}/.local/share/flatpak/exports/share/icons"),
                "/var/lib/flatpak/exports/share/icons".to_string(),
                "/var/lib/snapd/desktop/icons".to_string(),
                format!("{home}/.local/share/icons"),
            ];
            let existing_paths = theme.search_path();
            for root in &extra_roots {
                let rp = std::path::Path::new(root);
                if rp.exists() && !existing_paths.iter().any(|ep| ep == rp) {
                    theme.add_search_path(rp);
                }
            }

            if theme.has_icon(clean_name) {
                let paintable = theme.lookup_icon(clean_name, &[], size, 1, gtk::TextDirection::None, gtk::IconLookupFlags::empty());
                if let Some(file) = paintable.file() {
                    if let Some(fp) = file.path() {
                        if fp.exists() {
                            return Some(fp.to_string_lossy().to_string());
                        }
                    }
                }
            }
            let short = clean_name.rsplit('.').next().unwrap_or(clean_name);
            if short != clean_name && theme.has_icon(short) {
                let paintable = theme.lookup_icon(short, &[], size, 1, gtk::TextDirection::None, gtk::IconLookupFlags::empty());
                if let Some(file) = paintable.file() {
                    if let Some(fp) = file.path() {
                        if fp.exists() {
                            return Some(fp.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
    }

    // 3. Comprehensive filesystem search across Flatpak (user & system), User/AppImage, Snap, Local, and System icon roots
    let home = std::env::var("HOME").unwrap_or_default();
    let icon_roots = [
        format!("{home}/.local/share/flatpak/exports/share/icons"),
        "/var/lib/flatpak/exports/share/icons".to_string(),
        format!("{home}/.local/share/icons"),
        "/var/lib/snapd/desktop/icons".to_string(),
        "/usr/local/share/icons".to_string(),
        "/usr/share/icons".to_string(),
    ];
    let subdirs = [
        "hicolor/scalable/apps",
        "hicolor/512x512/apps",
        "hicolor/256x256/apps",
        "hicolor/128x128/apps",
        "hicolor/96x96/apps",
        "hicolor/64x64/apps",
        "hicolor/48x48/apps",
    ];
    let exts = ["svg", "png"];

    for root in &icon_roots {
        if !std::path::Path::new(root).exists() {
            continue;
        }
        // Check direct files inside ~/.local/share/icons (common for Gear Lever / AppImage icons)
        for ext in &exts {
            let direct = format!("{root}/{clean_name}.{ext}");
            if std::path::Path::new(&direct).exists() {
                return Some(direct);
            }
        }
        for sub in &subdirs {
            for ext in &exts {
                let cand = format!("{root}/{sub}/{clean_name}.{ext}");
                if std::path::Path::new(&cand).exists() {
                    return Some(cand);
                }
            }
        }
    }

    let pixmap_candidates = [
        format!("{home}/.cache/streamcontroller_apps/icons/{clean_name}.png"),
        format!("{home}/.cache/streamcontroller_apps/icons/{clean_name}.svg"),
        format!("/usr/share/pixmaps/{clean_name}.svg"),
        format!("/usr/share/pixmaps/{clean_name}.png"),
        format!("/usr/share/pixmaps/{raw_name}"),
    ];
    for cand in &pixmap_candidates {
        if std::path::Path::new(cand).exists() {
            return Some(cand.clone());
        }
    }

    None
}

pub fn create_rounded_texture(path: &str, width: i32, height: i32, radius: f64, preserve_aspect: bool) -> Option<gtk::gdk::Texture> {
    use gtk::gdk::prelude::GdkCairoContextExt;
    let stamp = file_content_stamp(path)?;
    let cache_key = TextureCacheKey {
        path: path.to_string(),
        stamp,
        width,
        height,
        radius_tenths: (radius * 10.0).round() as i32,
        preserve_aspect,
    };
    if let Some(hit) = TEXTURE_CACHE.with(|c| c.borrow().get(&cache_key)) {
        return Some(hit);
    }

    let is_svg = path.to_lowercase().ends_with(".svg");
    let pb = if is_svg {
        // Rasterize vector artwork at crisp 2x HiDPI resolution
        gdk_pixbuf::Pixbuf::from_file_at_scale(path, (width * 2).max(16), (height * 2).max(16), preserve_aspect).ok()?
    } else if !preserve_aspect {
        let raw = gdk_pixbuf::Pixbuf::from_file(path).ok()?;
        let tw = (width * 2).max(16).min(raw.width().max(width));
        let th = (height * 2).max(16).min(raw.height().max(height));
        if raw.width() == tw && raw.height() == th {
            raw
        } else {
            raw.scale_simple(tw, th, gdk_pixbuf::InterpType::Bilinear)?
        }
    } else {
        // Preserve native raster resolution (up to 2x target) so crisp 200x100 dial cards
        // and high-res icons are NEVER downsampled to blurry low-res bitmaps!
        let raw = gdk_pixbuf::Pixbuf::from_file(path).ok()?;
        let max_w = (width * 2).max(200);
        let max_h = (height * 2).max(100);
        if raw.width() <= max_w && raw.height() <= max_h {
            raw
        } else {
            let scale = (max_w as f64 / raw.width() as f64).min(max_h as f64 / raw.height() as f64);
            let nw = (raw.width() as f64 * scale).round().max(1.0) as i32;
            let nh = (raw.height() as f64 * scale).round().max(1.0) as i32;
            raw.scale_simple(nw, nh, gdk_pixbuf::InterpType::Bilinear)?
        }
    };
    let pw = pb.width();
    let ph = pb.height();

    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, pw, ph).ok()?;
    let cr = cairo::Context::new(&surface).ok()?;

    if radius > 0.0 {
        let scale_r = if width > 0 { (pw as f64 / width as f64).max(1.0) } else { 1.0 };
        let r = (radius * scale_r).min((pw.min(ph) as f64) / 2.0);
        let w = pw as f64;
        let h = ph as f64;
        cr.new_sub_path();
        cr.arc(w - r, r, r, -std::f64::consts::FRAC_PI_2, 0.0);
        cr.arc(w - r, h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
        cr.arc(r, h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
        cr.arc(r, r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
        cr.close_path();
        cr.clip();
    }

    cr.set_source_pixbuf(&pb, 0.0, 0.0);
    let _ = cr.paint();
    drop(cr);

    let stride = surface.stride();
    let data = surface.take_data().ok()?;
    let bytes = glib::Bytes::from(&*data);
    let texture: gtk::gdk::Texture = gtk::gdk::MemoryTexture::new(
        pw,
        ph,
        gtk::gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &bytes,
        stride as usize,
    )
    .upcast();
    TEXTURE_CACHE.with(|c| c.borrow_mut().insert(cache_key, texture.clone()));
    Some(texture)
}

/// Resolves a rectangular (e.g. 2:1 dial card) paintable at crisp HiDPI resolution
pub fn lookup_rect_paintable(
    icon_path: Option<&str>,
    icon_name: Option<&str>,
    width: i32,
    height: i32,
    radius: f64,
) -> Option<gtk::gdk::Paintable> {
    if let Some(path) = icon_path {
        if std::path::Path::new(path).exists() {
            if let Some(texture) = create_rounded_texture(path, width, height, radius, true) {
                return Some(texture.upcast());
            } else if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file(path) {
                return Some(gtk::gdk::Texture::for_pixbuf(&pb).upcast());
            }
        }
    }
    lookup_icon_paintable(None, icon_name, width.min(height).max(24), radius)
}

/// Resolves an icon paintable from either a file path or an icon name (system/app icon)
pub fn lookup_icon_paintable(
    icon_path: Option<&str>,
    icon_name: Option<&str>,
    size: i32,
    radius: f64,
) -> Option<gtk::gdk::Paintable> {
    // 1. Explicit file path
    if let Some(path) = icon_path {
        if std::path::Path::new(path).exists() {
            if let Some(texture) = create_rounded_texture(path, size, size, radius, true) {
                return Some(texture.upcast());
            } else if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(path, size, size, true) {
                return Some(gtk::gdk::Texture::for_pixbuf(&pb).upcast());
            }
        }
    }
    // 2. Icon name (app icon, system icon, or freedesktop path)
    if let Some(name) = icon_name {
        if !name.is_empty() {
            // Check resolve_icon_path (resolves via GtkIconTheme, theme cache, or system directories)
            if let Some(resolved) = resolve_icon_path(name, size) {
                if let Some(texture) = create_rounded_texture(&resolved, size, size, radius, true) {
                    return Some(texture.upcast());
                } else if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(&resolved, size, size, true) {
                    return Some(gtk::gdk::Texture::for_pixbuf(&pb).upcast());
                }
            }
            // Direct path check if name is a relative filepath (absolute paths & /usr/share/* already checked by resolve_icon_path)
            if std::path::Path::new(name).exists() {
                if let Some(texture) = create_rounded_texture(name, size, size, radius, true) {
                    return Some(texture.upcast());
                } else if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(name, size, size, true) {
                    return Some(gtk::gdk::Texture::for_pixbuf(&pb).upcast());
                }
            }
            // GtkIconTheme lookup (covers symbolic icons without file paths)
            if let Some(display) = gtk::gdk::Display::default() {
                let theme = gtk::IconTheme::for_display(&display);
                if theme.has_icon(name) {
                    let paintable = theme.lookup_icon(
                        name,
                        &[],
                        size,
                        1,
                        gtk::TextDirection::None,
                        gtk::IconLookupFlags::empty(),
                    );
                    return Some(paintable.upcast());
                }
                // Try short name without reverse-DNS domain
                let short_name = name.rsplit('.').next().unwrap_or(name);
                if short_name != name && theme.has_icon(short_name) {
                    let paintable = theme.lookup_icon(
                        short_name,
                        &[],
                        size,
                        1,
                        gtk::TextDirection::None,
                        gtk::IconLookupFlags::empty(),
                    );
                    return Some(paintable.upcast());
                }
            }
            // Fallback to AppLauncher default_app.png if installed
            let fallback_app = glib::user_data_dir()
                .join("ballista")
                .join("plugins")
                .join("com_oparada_AppLauncher")
                .join("assets")
                .join("default_app.png");
            if fallback_app.exists() {
                let fallback_str = fallback_app.to_string_lossy();
                if let Some(texture) = create_rounded_texture(&fallback_str, size, size, radius, true) {
                    return Some(texture.upcast());
                } else if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(&fallback_app, size, size, true) {
                    return Some(gtk::gdk::Texture::for_pixbuf(&pb).upcast());
                }
            }
        }
    }
    None
}

/// Renders a uniform, crisp 44x44 rounded Midnight drag chip containing the action's icon
/// so drag-and-drop cursor previews stay compact and consistent across all plugins.
pub fn create_drag_chip_texture(icon_path: Option<&str>, icon_name: Option<&str>) -> Option<gtk::gdk::Texture> {
    use gtk::gdk::prelude::GdkCairoContextExt;
    const CHIP_SIZE: i32 = 44;
    const ICON_MAX: i32 = 24;
    const RADIUS: f64 = 10.0;

    let resolved_path: Option<String> = if let Some(p) = icon_path.filter(|s| !s.is_empty() && std::path::Path::new(s).exists()) {
        Some(p.to_string())
    } else if let Some(name) = icon_name.filter(|s| !s.is_empty()) {
        if std::path::Path::new(name).exists() {
            Some(name.to_string())
        } else {
            resolve_icon_path(name, ICON_MAX * 2)
        }
    } else {
        None
    };

    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, CHIP_SIZE, CHIP_SIZE).ok()?;
    let cr = cairo::Context::new(&surface).ok()?;
    let s = CHIP_SIZE as f64;

    let rounded_rect = |cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64| {
        cr.new_sub_path();
        cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
        cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
        cr.arc(x + r, y + h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
        cr.arc(x + r, y + r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
        cr.close_path();
    };

    let dark = crate::ui::theme::is_dark();
    let (acc_r, acc_g, acc_b) = crate::ui::theme::accent_rgba();

    // Theme-aware rounded chip background
    rounded_rect(&cr, 1.0, 1.0, s - 2.0, s - 2.0, RADIUS);
    if dark {
        cr.set_source_rgba(0.118, 0.118, 0.165, 0.94);
    } else {
        cr.set_source_rgba(0.97, 0.97, 0.985, 0.96);
    }
    let _ = cr.fill_preserve();

    // System accent border
    cr.set_source_rgba(acc_r, acc_g, acc_b, 0.92);
    cr.set_line_width(1.5);
    let _ = cr.stroke();

    // Centered action icon (bounded strictly within ICON_MAX x ICON_MAX)
    if let Some(ref path) = resolved_path {
        let is_symbolic = path.contains("-symbolic");
        let pb_opt = if path.to_lowercase().ends_with(".svg") {
            gdk_pixbuf::Pixbuf::from_file_at_scale(path, ICON_MAX, ICON_MAX, true).ok()
        } else {
            gdk_pixbuf::Pixbuf::from_file(path).ok().and_then(|raw| {
                let rw = raw.width().max(1) as f64;
                let rh = raw.height().max(1) as f64;
                let sc = (ICON_MAX as f64 / rw).min(ICON_MAX as f64 / rh);
                let nw = (rw * sc).round().max(1.0) as i32;
                let nh = (rh * sc).round().max(1.0) as i32;
                raw.scale_simple(nw, nh, gdk_pixbuf::InterpType::Hyper)
            })
        };

        if let Some(pb) = pb_opt {
            let iw = pb.width() as f64;
            let ih = pb.height() as f64;
            let dx = ((s - iw) / 2.0).round();
            let dy = ((s - ih) / 2.0).round();
            if is_symbolic {
                // Tint monochrome symbolic icons to contrast cleanly against chip background
                if let Ok(icon_surf) = cairo::ImageSurface::create(cairo::Format::ARgb32, pb.width(), pb.height()) {
                    if let Ok(icr) = cairo::Context::new(&icon_surf) {
                        icr.set_source_pixbuf(&pb, 0.0, 0.0);
                        let _ = icr.paint();
                        icr.set_operator(cairo::Operator::In);
                        if dark {
                            icr.set_source_rgba(0.92, 0.92, 0.96, 1.0);
                        } else {
                            icr.set_source_rgba(0.14, 0.14, 0.18, 0.92);
                        }
                        let _ = icr.paint();
                    }
                    let _ = cr.set_source_surface(&icon_surf, dx, dy);
                    let _ = cr.paint();
                }
            } else {
                cr.set_source_pixbuf(&pb, dx, dy);
                let _ = cr.paint();
            }
        }
    } else {
        // Clean centered '+' fallback glyph
        if dark {
            cr.set_source_rgba(0.89, 0.89, 0.94, 0.95);
        } else {
            cr.set_source_rgba(0.18, 0.18, 0.22, 0.90);
        }
        cr.set_line_width(2.0);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.move_to(s / 2.0 - 6.0, s / 2.0);
        cr.line_to(s / 2.0 + 6.0, s / 2.0);
        cr.move_to(s / 2.0, s / 2.0 - 6.0);
        cr.line_to(s / 2.0, s / 2.0 + 6.0);
        let _ = cr.stroke();
    }

    drop(cr);
    let stride = surface.stride();
    let data = surface.take_data().ok()?;
    let bytes = glib::Bytes::from(&*data);
    let texture = gtk::gdk::MemoryTexture::new(
        CHIP_SIZE,
        CHIP_SIZE,
        gtk::gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &bytes,
        stride as usize,
    );
    Some(texture.upcast())
}

const SLOT_MOVE_PREFIX: &str = "ballista-slot-move:";
const PAGE_MOVE_PREFIX: &str = "ballista-page-move:";

#[derive(Debug, Clone, Default)]
pub struct SlotContextMenuInfo {
    pub can_copy: bool,
    pub can_paste: bool,
    pub paste_label: String,
    pub paste_tooltip: Option<String>,
    pub can_delete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotContextCommand {
    Copy,
    Paste,
    Delete,
}

#[derive(Debug, Clone, Default)]
pub struct PageContextMenuInfo {
    pub can_rearrange: bool,
    pub is_rearranging: bool,
    pub rearrange_tooltip: Option<String>,
    pub can_duplicate: bool,
    pub duplicate_tooltip: Option<String>,
    pub can_delete: bool,
    pub delete_tooltip: Option<String>,
    pub can_copy: bool,
    pub can_paste: bool,
    pub paste_label: String,
    pub paste_tooltip: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageContextCommand {
    ToggleRearrange,
    Duplicate,
    Delete,
    Copy,
    Paste,
}

#[derive(Clone, Default)]
pub struct SlotDragMeta {
    pub has_action: bool,
    pub icon_path: Option<String>,
    pub icon_name: Option<String>,
    pub is_native: bool,
    pub caps: crate::native_sdk::TargetCaps,
}

fn target_to_surface(t: crate::ui::inspector::InspectorTarget) -> crate::native_sdk::SlotSurface {
    match t {
        crate::ui::inspector::InspectorTarget::Key(_) => crate::native_sdk::SlotSurface::Key,
        crate::ui::inspector::InspectorTarget::Dial(_) => crate::native_sdk::SlotSurface::Dial,
        crate::ui::inspector::InspectorTarget::Touchscreen => {
            crate::native_sdk::SlotSurface::Touchscreen
        }
    }
}

/// Enforces `TargetCaps` exclusivity during both Sidebar -> Canvas drags and Canvas Move/Swap drags.
fn can_accept_drag_on_target(
    drag_caps: Option<crate::native_sdk::TargetCaps>,
    drag_src: Option<crate::ui::inspector::InspectorTarget>,
    dest_target: crate::ui::inspector::InspectorTarget,
    dest_meta: Option<&SlotDragMeta>,
) -> bool {
    if drag_src == Some(dest_target) {
        return false;
    }
    let dest_surface = target_to_surface(dest_target);
    if let Some(caps) = drag_caps {
        if !caps.supports(dest_surface) {
            return false;
        }
    }
    // If moving/swapping between different surface types (e.g. Dial -> occupied Key),
    // verify the displaced action also supports the source surface!
    if let Some(src_t) = drag_src {
        if let Some(dm) = dest_meta {
            if dm.has_action && !dm.caps.supports(target_to_surface(src_t)) {
                return false;
            }
        }
    }
    true
}

fn encode_slot_move(target: crate::ui::inspector::InspectorTarget) -> Option<String> {
    match target {
        crate::ui::inspector::InspectorTarget::Key(k) => Some(format!("{SLOT_MOVE_PREFIX}key:{k}")),
        crate::ui::inspector::InspectorTarget::Dial(d) => Some(format!("{SLOT_MOVE_PREFIX}dial:{d}")),
        crate::ui::inspector::InspectorTarget::Touchscreen => None,
    }
}

fn decode_slot_move(payload: &str) -> Option<crate::ui::inspector::InspectorTarget> {
    let rest = payload.strip_prefix(SLOT_MOVE_PREFIX)?;
    if let Some(k) = rest.strip_prefix("key:") {
        k.parse::<usize>().ok().map(crate::ui::inspector::InspectorTarget::Key)
    } else if let Some(d) = rest.strip_prefix("dial:") {
        d.parse::<usize>().ok().map(crate::ui::inspector::InspectorTarget::Dial)
    } else {
        None
    }
}

fn encode_page_move(page_idx: usize) -> String {
    format!("{PAGE_MOVE_PREFIX}{page_idx}")
}

fn decode_page_move(payload: &str) -> Option<usize> {
    payload.strip_prefix(PAGE_MOVE_PREFIX)?.parse::<usize>().ok()
}

/// Renders a crisp circular drag badge displaying the 1-based target page number being rearranged.
/// Active page drags render solid purple; inactive page drags render dark charcoal with a purple rim.
fn create_page_drag_chip_texture(page_idx: usize, is_active: bool) -> Option<gtk::gdk::Texture> {
    const SIZE: i32 = 34;
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, SIZE, SIZE).ok()?;
    let cr = cairo::Context::new(&surface).ok()?;
    let c = SIZE as f64 / 2.0;
    let r = c - 2.0;

    cr.arc(c, c, r, 0.0, 2.0 * std::f64::consts::PI);
    if is_active {
        cr.set_source_rgba(0.569, 0.275, 1.0, 0.96);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(0.84, 0.72, 1.0, 0.95);
        cr.set_line_width(1.5);
    } else {
        cr.set_source_rgba(0.114, 0.114, 0.149, 0.96);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(0.569, 0.275, 1.0, 0.96);
        cr.set_line_width(1.75);
    }
    let _ = cr.stroke();

    let label = format!("{}", page_idx + 1);
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(13.5);
    if let Ok(ext) = cr.text_extents(&label) {
        let tx = c - (ext.width() / 2.0 + ext.x_bearing());
        let ty = c - (ext.height() / 2.0 + ext.y_bearing());
        cr.move_to(tx, ty);
        cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
        let _ = cr.show_text(&label);
    }

    drop(cr);
    let stride = surface.stride();
    let data = surface.take_data().ok()?;
    let bytes = glib::Bytes::from(&*data);
    let texture = gtk::gdk::MemoryTexture::new(
        SIZE,
        SIZE,
        gtk::gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &bytes,
        stride as usize,
    );
    Some(texture.upcast())
}

fn compute_page_slot_at_x(page_chips_box: &Box, count: usize, x: f64) -> usize {
    if count <= 1 {
        return 0;
    }
    let box_w = page_chips_box.width().max(1) as f64;
    let slot_w = box_w / count as f64;
    ((x / slot_w).floor() as isize).clamp(0, (count - 1) as isize) as usize
}

/// Applies iOS/Android-style push-aside transforms to neighbor `.page-chip-slot` wrappers
/// and immediately updates every chip's 1-based number + the floating drag icon to match
/// the live `from_idx -> target_idx` preview order.
fn apply_page_drag_push_preview(
    slots: &Rc<RefCell<Vec<Box>>>,
    chips: &Rc<RefCell<Vec<Button>>>,
    active_drag: &Rc<RefCell<Option<gtk::gdk::Drag>>>,
    drag_was_active: &Rc<Cell<bool>>,
    from_idx: usize,
    target_idx: usize,
) {
    let slots_b = slots.borrow();
    let chips_b = chips.borrow();
    for (k, (slot, chip)) in slots_b.iter().zip(chips_b.iter()).enumerate() {
        slot.remove_css_class("push-left");
        slot.remove_css_class("push-right");
        if k == from_idx {
            slot.add_css_class("dragging-origin");
        } else {
            slot.remove_css_class("dragging-origin");
            if target_idx < from_idx && k >= target_idx && k < from_idx {
                slot.add_css_class("push-right");
            } else if target_idx > from_idx && k > from_idx && k <= target_idx {
                slot.add_css_class("push-left");
            }
        }
        let preview_num = crate::models::remap_page_index(k, from_idx, target_idx) + 1;
        chip.set_label(&preview_num.to_string());
    }

    if let Some(ref drag) = *active_drag.borrow() {
        if let Some(tex) = create_page_drag_chip_texture(target_idx, drag_was_active.get()) {
            let paintable: gtk::gdk::Paintable = tex.upcast();
            gtk::DragIcon::set_from_paintable(drag, &paintable, 17, 17);
        }
    }
}

/// Clears all drag push-aside transforms and restores canonical `1..=N` labels.
/// When `snap_reset` is `true` (on a committed drop), temporarily disables transitions for one
/// paint cycle so chips land instantaneously in their new positions without snapping backward.
fn clear_page_drag_push_preview(
    page_chips_box: &Box,
    slots: &Rc<RefCell<Vec<Box>>>,
    chips: &Rc<RefCell<Vec<Button>>>,
    snap_reset: bool,
) {
    if snap_reset {
        page_chips_box.add_css_class("snap-reset");
    }
    let slots_b = slots.borrow();
    let chips_b = chips.borrow();
    for (k, (slot, chip)) in slots_b.iter().zip(chips_b.iter()).enumerate() {
        slot.remove_css_class("push-left");
        slot.remove_css_class("push-right");
        slot.remove_css_class("dragging-origin");
        chip.remove_css_class("drag-source");
        chip.set_label(&format!("{}", k + 1));
    }
    if snap_reset {
        let box_weak = page_chips_box.downgrade();
        glib::timeout_add_local_once(std::time::Duration::from_millis(40), move || {
            if let Some(b) = box_weak.upgrade() {
                b.remove_css_class("snap-reset");
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_page_rearrange_visuals_inner(
    page_pill_box: &Box,
    page_chips: &Rc<RefCell<Vec<Button>>>,
    add_page_btn: &Button,
    done_rearrange_btn: &Button,
    rearrange_mode: &Rc<Cell<bool>>,
    shift_held: &Rc<Cell<bool>>,
    pill_hovered: &Rc<Cell<bool>>,
    dragging_page_idx: &Rc<Cell<Option<usize>>>,
) {
    let chips = page_chips.borrow();
    let can_rearrange = chips.len() > 1;
    if !can_rearrange && rearrange_mode.get() {
        rearrange_mode.set(false);
    }
    let persistent = can_rearrange && rearrange_mode.get();
    let active = can_rearrange
        && (persistent
            || (shift_held.get() && pill_hovered.get())
            || dragging_page_idx.get().is_some());

    if active {
        page_pill_box.add_css_class("rearranging");
    } else {
        page_pill_box.remove_css_class("rearranging");
    }

    for chip in chips.iter() {
        if active {
            chip.add_css_class("rearranging");
            chip.set_cursor_from_name(Some("grab"));
        } else {
            chip.remove_css_class("rearranging");
            chip.set_cursor_from_name(None);
        }
    }

    // Only swap [+] for [Done] in persistent Rearrange Mode so Shift+Hover never shifts the pill under the cursor
    add_page_btn.set_visible(!persistent);
    done_rearrange_btn.set_visible(persistent);
}

/// Renders a crisp 48x48 rounded Midnight drag chip for moving/swapping an existing canvas slot.
/// For Ballista-native actions without a custom image path, draws a live miniature Cairo tile directly.
fn create_slot_drag_chip_texture(
    device_key: &str,
    slot_name: &str,
    meta: &SlotDragMeta,
    native_host: Option<&crate::native_sdk::NativePluginHost>,
) -> Option<gtk::gdk::Texture> {
    let has_custom_path = meta
        .icon_path
        .as_deref()
        .filter(|p| !p.is_empty() && std::path::Path::new(p).exists())
        .is_some();

    if meta.is_native && !has_custom_path {
        if let Some(host) = native_host {
            if host.has_slot(device_key, slot_name) {
                const CHIP: i32 = 48;
                const R: f64 = 10.0;
                let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, CHIP, CHIP).ok()?;
                let cr = cairo::Context::new(&surface).ok()?;
                let s = CHIP as f64;

                let rounded_rect = |cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64| {
                    cr.new_sub_path();
                    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
                    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
                    cr.arc(x + r, y + h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
                    cr.arc(x + r, y + r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
                    cr.close_path();
                };

                // Clipped live miniature native action tile
                let _ = cr.save();
                rounded_rect(&cr, 1.5, 1.5, s - 3.0, s - 3.0, R - 1.0);
                cr.clip();
                cr.set_source_rgba(0.098, 0.098, 0.125, 0.96);
                let _ = cr.paint();
                cr.translate(1.5, 1.5);
                let _ = host.render_slot_visual(device_key, slot_name, &cr, s - 3.0, s - 3.0);
                let _ = cr.restore();

                // Crisp purple accent border
                rounded_rect(&cr, 1.0, 1.0, s - 2.0, s - 2.0, R);
                cr.set_source_rgba(0.569, 0.275, 1.0, 0.95);
                cr.set_line_width(1.75);
                let _ = cr.stroke();

                drop(cr);
                let stride = surface.stride();
                let data = surface.take_data().ok()?;
                let bytes = glib::Bytes::from(&*data);
                let texture = gtk::gdk::MemoryTexture::new(
                    CHIP,
                    CHIP,
                    gtk::gdk::MemoryFormat::B8g8r8a8Premultiplied,
                    &bytes,
                    stride as usize,
                );
                return Some(texture.upcast());
            }
        }
    }

    create_drag_chip_texture(meta.icon_path.as_deref(), meta.icon_name.as_deref())
}

/// Computes exact outer and inner touchscreen capsule dimensions so each dial zone
/// maintains a true 2:1 inner content aspect ratio (matching 200x100 on both Stream Deck +
/// and Stream Deck + XL) after accounting for the 2px CSS border on `.deck-touchscreen-capsule`.
fn touch_strip_dimensions(kind: DeviceKind, btn_size: i32, spacing: u32) -> (i32, i32, i32, i32) {
    const CAPSULE_BORDER_PX: f64 = 4.0; // 2px top/bottom and left/right CSS border
    let (_rows, cols) = kind.grid_dimensions();
    let dial_count = kind.dial_count().max(1) as f64;
    let strip_w = cols as i32 * btn_size + (cols as i32 - 1) * spacing as i32;
    let inner_w = (strip_w as f64 - CAPSULE_BORDER_PX).max(40.0);
    let inner_h = (inner_w / (dial_count * 2.0)).round().max(36.0);
    let strip_h = (inner_h + CAPSULE_BORDER_PX).round() as i32;
    let slot_w = (inner_w / dial_count).round().max(40.0) as i32;
    (strip_w, strip_h, slot_w, inner_h as i32)
}

#[derive(Clone, PartialEq, Eq)]
pub struct SingleLabelVisual {
    pub text: String,
    pub font_family: String,
    pub font_size: u32,
    pub text_color: String,
}

impl Default for SingleLabelVisual {
    fn default() -> Self {
        Self {
            text: String::new(),
            font_family: "Cantarell".to_string(),
            font_size: 11,
            text_color: "#ffffff".to_string(),
        }
    }
}

impl SingleLabelVisual {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn clear(&mut self) {
        self.text.clear();
    }
}

#[derive(Clone)]
pub struct KeyLabelSlotState {
    pub top: SingleLabelVisual,
    pub center: SingleLabelVisual,
    pub bottom: SingleLabelVisual,
    pub marquee_start: std::time::Instant,
    pub needs_scroll: Rc<Cell<bool>>,
}

impl Default for KeyLabelSlotState {
    fn default() -> Self {
        Self {
            top: SingleLabelVisual::default(),
            center: SingleLabelVisual::default(),
            bottom: SingleLabelVisual::default(),
            marquee_start: std::time::Instant::now(),
            needs_scroll: Rc::new(Cell::new(false)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LiveFrameGuard {
    action_uuid: String,
    current_state: usize,
    custom_icon_override: bool,
    icon_path: Option<String>,
    icon_stamp: Option<(u128, u64, u64)>,
    icon_name: Option<String>,
    icon_scale: u32,
}

fn should_preserve_live_frame(
    same_page: bool,
    current_sig: Option<&str>,
    prev_guard: Option<&LiveFrameGuard>,
    cur_guard: &LiveFrameGuard,
) -> bool {
    same_page
        && current_sig == Some("__live_frame__")
        && !cur_guard.custom_icon_override
        && prev_guard == Some(cur_guard)
}

fn compute_target_button_size(kind: DeviceKind, available_w: i32, available_h: i32) -> (i32, i32) {
    let (rows, cols) = kind.grid_dimensions();
    let row_count = if kind.has_touchscreen() && kind.has_dials() {
        rows as f64 + 1.8
    } else if kind.has_dials() || kind.has_info_screen() {
        rows as f64 + 1.0
    } else {
        rows as f64 + 0.6
    };

    let (min_sz, max_sz) = match kind {
        DeviceKind::StreamDeckStudio => (38, 56),
        DeviceKind::StreamDeckPlusXL => (52, 78),
        DeviceKind::StreamDeckXL => (58, 88),
        DeviceKind::StreamDeckPlus => (58, 115),
        _ => (74, 115),
    };

    let height_target = ((available_h - 110) as f64 / row_count) as i32;
    let raw_target = if available_w > 120 {
        let col_count = match kind {
            DeviceKind::StreamDeckStudio => cols.max(1) as f64 * 1.14 + 2.2,
            _ => cols.max(1) as f64 * 1.16,
        };
        let width_target = ((available_w - 56) as f64 / col_count) as i32;
        height_target.min(width_target)
    } else {
        height_target
    };

    (raw_target.clamp(min_sz, max_sz), min_sz)
}

pub struct Canvas {
    pub container: Box,
    pub folder_bar_box: Box,
    pub folder_breadcrumb_label: Label,
    pub page_title_label: Label,
    pub on_folder_back: Rc<RefCell<Option<std::boxed::Box<dyn Fn()>>>>,
    pub native_host: Rc<RefCell<Option<crate::native_sdk::NativePluginHost>>>,
    pub active_device_key: Rc<RefCell<String>>,
    pub hardware_area: Box,
    pub key_buttons: Rc<RefCell<Vec<Button>>>,
    pub key_sizers: Rc<RefCell<Vec<Box>>>,
    pub key_native_canvases: Rc<RefCell<Vec<DrawingArea>>>,
    pub key_label_canvases: Rc<RefCell<Vec<DrawingArea>>>,
    pub key_label_states: Rc<RefCell<Vec<Rc<RefCell<KeyLabelSlotState>>>>>,
    pub marquee_timer: Rc<RefCell<Option<glib::SourceId>>>,
    pub key_icons: Rc<RefCell<Vec<Picture>>>,
    pub key_wallpaper_pics: Rc<RefCell<Vec<Picture>>>,
    pub touch_segments: Rc<RefCell<Vec<Box>>>,
    pub touch_native_canvases: Rc<RefCell<Vec<DrawingArea>>>,
    pub touch_labels: Rc<RefCell<Vec<DrawingArea>>>,
    pub touch_label_states: Rc<RefCell<Vec<Rc<RefCell<Option<(crate::models::KeyAppearance, bool)>>>>>>,
    pub touch_icons: Rc<RefCell<Vec<Picture>>>,
    pub touch_capsule: Rc<RefCell<Option<Box>>>,
    pub touch_overlay: Rc<RefCell<Option<Overlay>>>,
    pub touch_sizer: Rc<RefCell<Option<Box>>>,
    pub touch_wallpaper_pic: Rc<RefCell<Option<Picture>>>,
    pub touch_live_pic: Rc<RefCell<Option<Picture>>>,
    pub touch_strip_native_da: Rc<RefCell<Option<DrawingArea>>>,
    pub touch_strip_drop_veil: Rc<RefCell<Option<Box>>>,
    pub touch_strip_active: Rc<Cell<bool>>,
    touch_strip_visual_sig: Rc<RefCell<Option<String>>>,
    touch_strip_live_guard: Rc<RefCell<Option<LiveFrameGuard>>>,
    touch_strip_rgba_buf: Rc<RefCell<Option<(u32, u32, Vec<u8>)>>>,
    pub dials_row_box: Rc<RefCell<Option<Box>>>,
    pub neo_info_label: Rc<RefCell<Option<Label>>>,
    pub dial_draw_areas: Rc<RefCell<Vec<DrawingArea>>>,
    pub dial_drop_hovered: Rc<RefCell<Vec<Rc<Cell<bool>>>>>,
    pub dial_pressed_states: Rc<RefCell<Vec<Rc<Cell<bool>>>>>,
    pub dial_highlight_states: Rc<RefCell<Vec<Rc<Cell<bool>>>>>,
    pub selected_dial_idx: Rc<RefCell<Option<usize>>>,
    pub on_dial_rotate: Rc<RefCell<Option<std::boxed::Box<dyn Fn(usize, i32)>>>>,
    pub on_dial_clicked: Rc<RefCell<Option<std::boxed::Box<dyn Fn(usize)>>>>,
    pub on_dial_pressed: Rc<RefCell<Option<std::boxed::Box<dyn Fn(usize)>>>>,
    pub on_touch_capsule_clicked: Rc<RefCell<Option<std::boxed::Box<dyn Fn()>>>>,
    pub on_touch_strip_tapped: Rc<RefCell<Option<std::boxed::Box<dyn Fn(f64, f64)>>>>,
    pub on_action_dropped: Rc<RefCell<Option<std::boxed::Box<dyn Fn(crate::ui::inspector::InspectorTarget, crate::ui::sidebar::SelectedAction)>>>>,
    pub on_slot_moved: Rc<RefCell<Option<std::boxed::Box<dyn Fn(crate::ui::inspector::InspectorTarget, crate::ui::inspector::InspectorTarget)>>>>,
    pub slot_context_popover: gtk::Popover,
    pub on_slot_context_query: Rc<RefCell<Option<std::boxed::Box<dyn Fn(crate::ui::inspector::InspectorTarget) -> SlotContextMenuInfo>>>>,
    pub on_slot_context_command: Rc<RefCell<Option<std::boxed::Box<dyn Fn(crate::ui::inspector::InspectorTarget, SlotContextCommand)>>>>,
    pub page_context_popover: gtk::Popover,
    pub on_page_context_query: Rc<RefCell<Option<std::boxed::Box<dyn Fn(usize) -> PageContextMenuInfo>>>>,
    pub on_page_context_command: Rc<RefCell<Option<std::boxed::Box<dyn Fn(usize, PageContextCommand)>>>>,
    pub key_drag_meta: Rc<RefCell<Vec<SlotDragMeta>>>,
    pub dial_drag_meta: Rc<RefCell<Vec<SlotDragMeta>>>,
    pub dragging_source: Rc<RefCell<Option<crate::ui::inspector::InspectorTarget>>>,
    pub active_drag_caps: Rc<Cell<Option<crate::native_sdk::TargetCaps>>>,
    pub grid: Rc<RefCell<Option<Grid>>>,
    pub selected_idx: Rc<RefCell<Option<usize>>>,
    pub current_kind: Rc<RefCell<DeviceKind>>,
    pub current_btn_size: Rc<Cell<i32>>,
    pub css_provider: gtk::CssProvider,
    pub last_css: Rc<RefCell<String>>,
    pub key_visual_sigs: Rc<RefCell<Vec<Option<String>>>>,
    pub touch_visual_sigs: Rc<RefCell<Vec<Option<String>>>>,
    key_live_guards: Rc<RefCell<Vec<Option<LiveFrameGuard>>>>,
    touch_live_guards: Rc<RefCell<Vec<Option<LiveFrameGuard>>>>,
    last_rendered_page_key: Rc<RefCell<String>>,
    pub touch_wallpaper_sig: Rc<RefCell<Option<String>>>,
    pub page_wallpaper_sig: Rc<RefCell<Option<String>>>,
    page_wallpaper_timer: Rc<RefCell<Option<glib::SourceId>>>,
    pub page_pill_box: Box,
    pub page_chips_box: Box,
    pub page_chip_slots: Rc<RefCell<Vec<Box>>>,
    pub page_chips: Rc<RefCell<Vec<Button>>>,
    pub add_page_btn: Button,
    pub done_rearrange_btn: Button,
    pub page_config_btn: Button,
    pub page_rearrange_mode: Rc<Cell<bool>>,
    pub page_shift_held: Rc<Cell<bool>>,
    pub page_pill_hovered: Rc<Cell<bool>>,
    pub dragging_page_idx: Rc<Cell<Option<usize>>>,
    hover_page_idx: Rc<Cell<Option<usize>>>,
    active_page_drag: Rc<RefCell<Option<gtk::gdk::Drag>>>,
    dragging_page_was_active: Rc<Cell<bool>>,
    last_rearrange_context_key: Rc<RefCell<String>>,
    pub on_page_selected: Rc<RefCell<Option<std::boxed::Box<dyn Fn(usize)>>>>,
    pub on_page_moved: Rc<RefCell<Option<std::boxed::Box<dyn Fn(usize, usize)>>>>,
    pub active_ui_animations: Rc<RefCell<std::collections::HashMap<usize, glib::SourceId>>>,
    pub key_pressed_since: Rc<RefCell<std::collections::HashMap<usize, std::time::Instant>>>,
    pub key_release_timers: Rc<RefCell<std::collections::HashMap<usize, glib::SourceId>>>,
    pub dial_pressed_since: Rc<RefCell<std::collections::HashMap<usize, std::time::Instant>>>,
    pub dial_release_timers: Rc<RefCell<std::collections::HashMap<usize, glib::SourceId>>>,
}

impl Canvas {
    pub fn new(initial_kind: DeviceKind) -> Self {
        let container = Box::new(Orientation::Vertical, 16);
        container.add_css_class("deck-canvas");
        container.set_focusable(true);
        container.set_valign(gtk::Align::Center);
        container.set_halign(gtk::Align::Center);
        container.set_vexpand(true);
        container.set_hexpand(true);

        // Sleek Folder Breadcrumb Pill (visible only when navigated inside a Folder)
        let folder_bar_box = Box::new(Orientation::Horizontal, 8);
        folder_bar_box.add_css_class("folder-breadcrumb-pill");
        folder_bar_box.set_halign(gtk::Align::Center);
        folder_bar_box.set_visible(false);

        let folder_back_btn = Button::new();
        let back_inner = Box::new(Orientation::Horizontal, 4);
        let back_icon = gtk::Image::from_icon_name("go-previous-symbolic");
        back_icon.set_pixel_size(14);
        let back_lbl = Label::new(Some("Back"));
        back_inner.append(&back_icon);
        back_inner.append(&back_lbl);
        folder_back_btn.set_child(Some(&back_inner));
        folder_back_btn.add_css_class("flat");
        folder_back_btn.add_css_class("folder-back-btn");

        let folder_icon = gtk::Image::from_icon_name("folder-open-symbolic");
        folder_icon.set_pixel_size(14);
        folder_icon.add_css_class("folder-breadcrumb-icon");

        let folder_breadcrumb_label = Label::new(Some("Page 1"));
        folder_breadcrumb_label.add_css_class("folder-breadcrumb-label");

        folder_bar_box.append(&folder_back_btn);
        folder_bar_box.append(&folder_icon);
        folder_bar_box.append(&folder_breadcrumb_label);
        container.append(&folder_bar_box);

        // Pure-text custom Page Title centered above the key grid (hidden when using default "Page N")
        let page_title_label = Label::new(None);
        page_title_label.add_css_class("canvas-page-title");
        page_title_label.set_halign(gtk::Align::Center);
        page_title_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        page_title_label.set_max_width_chars(36);
        page_title_label.set_visible(false);
        container.append(&page_title_label);

        let on_folder_back: Rc<RefCell<Option<std::boxed::Box<dyn Fn()>>>> =
            Rc::new(RefCell::new(None));
        let back_cb_ref = on_folder_back.clone();
        folder_back_btn.connect_clicked(move |_| {
            if let Some(ref cb) = *back_cb_ref.borrow() {
                cb();
            }
        });

        let hardware_area = Box::new(Orientation::Vertical, 12);
        hardware_area.set_halign(gtk::Align::Center);
        hardware_area.set_valign(gtk::Align::Center);
        container.append(&hardware_area);

        // Elgato-Style Growing Pill Navigation Bar: Pages: [ (1) ] [ 2 ] [ 3 ] [ + ]
        let pagination_bar = CenterBox::new();
        let page_pill_box = Box::new(Orientation::Horizontal, 6);
        page_pill_box.add_css_class("page-pill");

        let pages_caption = Label::new(Some("Pages:"));
        pages_caption.add_css_class("page-caption");

        let page_chips_box = Box::new(Orientation::Horizontal, 4);
        page_chips_box.add_css_class("page-chips-box");

        let add_page_btn = Button::from_icon_name("list-add-symbolic");
        add_page_btn.add_css_class("flat");
        add_page_btn.add_css_class("page-add-chip");
        add_page_btn.set_tooltip_text(Some("Add New Page (Max 10)"));

        let done_rearrange_btn = Button::new();
        let done_inner = Box::new(Orientation::Horizontal, 4);
        let done_icon = gtk::Image::from_icon_name("object-select-symbolic");
        done_icon.set_pixel_size(13);
        let done_lbl = Label::new(Some("Done"));
        done_inner.append(&done_icon);
        done_inner.append(&done_lbl);
        done_rearrange_btn.set_child(Some(&done_inner));
        done_rearrange_btn.add_css_class("flat");
        done_rearrange_btn.add_css_class("page-done-chip");
        done_rearrange_btn.set_tooltip_text(Some("Finish Rearranging Pages (Esc)"));
        done_rearrange_btn.set_visible(false);

        page_pill_box.append(&pages_caption);
        page_pill_box.append(&page_chips_box);
        page_pill_box.append(&add_page_btn);
        page_pill_box.append(&done_rearrange_btn);

        let active_drag_caps: Rc<Cell<Option<crate::native_sdk::TargetCaps>>> =
            Rc::new(Cell::new(None));
        let page_chip_slots: Rc<RefCell<Vec<Box>>> = Rc::new(RefCell::new(Vec::new()));
        let page_chips: Rc<RefCell<Vec<Button>>> = Rc::new(RefCell::new(Vec::new()));
        let page_rearrange_mode = Rc::new(Cell::new(false));
        let page_shift_held = Rc::new(Cell::new(false));
        let page_pill_hovered = Rc::new(Cell::new(false));
        let dragging_page_idx: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
        let hover_page_idx: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
        let active_page_drag: Rc<RefCell<Option<gtk::gdk::Drag>>> = Rc::new(RefCell::new(None));
        let dragging_page_was_active = Rc::new(Cell::new(false));
        let on_page_moved: Rc<RefCell<Option<std::boxed::Box<dyn Fn(usize, usize)>>>> =
            Rc::new(RefCell::new(None));

        // Stationary container-level DropTarget on `page_chips_box` so pushed `.page-chip-slot`
        // wrappers never oscillate under the cursor and live numbers update immediately on crossing
        {
            let chips_drop = gtk::DropTarget::new(glib::Type::STRING, gtk::gdk::DragAction::MOVE);

            let box_enter = page_chips_box.clone();
            let slots_enter = page_chip_slots.clone();
            let chips_enter = page_chips.clone();
            let drag_idx_enter = dragging_page_idx.clone();
            let hov_idx_enter = hover_page_idx.clone();
            let active_drag_enter = active_page_drag.clone();
            let was_act_enter = dragging_page_was_active.clone();
            chips_drop.connect_enter(move |_t, x, _y| {
                let Some(from_idx) = drag_idx_enter.get() else {
                    return gtk::gdk::DragAction::empty();
                };
                let count = chips_enter.borrow().len();
                let target_idx = compute_page_slot_at_x(&box_enter, count, x);
                if hov_idx_enter.get() != Some(target_idx) {
                    hov_idx_enter.set(Some(target_idx));
                    apply_page_drag_push_preview(
                        &slots_enter,
                        &chips_enter,
                        &active_drag_enter,
                        &was_act_enter,
                        from_idx,
                        target_idx,
                    );
                }
                gtk::gdk::DragAction::MOVE
            });

            let box_motion = page_chips_box.clone();
            let slots_motion = page_chip_slots.clone();
            let chips_motion = page_chips.clone();
            let drag_idx_motion = dragging_page_idx.clone();
            let hov_idx_motion = hover_page_idx.clone();
            let active_drag_motion = active_page_drag.clone();
            let was_act_motion = dragging_page_was_active.clone();
            chips_drop.connect_motion(move |_t, x, _y| {
                let Some(from_idx) = drag_idx_motion.get() else {
                    return gtk::gdk::DragAction::empty();
                };
                let count = chips_motion.borrow().len();
                let target_idx = compute_page_slot_at_x(&box_motion, count, x);
                if hov_idx_motion.get() != Some(target_idx) {
                    hov_idx_motion.set(Some(target_idx));
                    apply_page_drag_push_preview(
                        &slots_motion,
                        &chips_motion,
                        &active_drag_motion,
                        &was_act_motion,
                        from_idx,
                        target_idx,
                    );
                }
                gtk::gdk::DragAction::MOVE
            });

            let slots_leave = page_chip_slots.clone();
            let chips_leave = page_chips.clone();
            let drag_idx_leave = dragging_page_idx.clone();
            let hov_idx_leave = hover_page_idx.clone();
            let active_drag_leave = active_page_drag.clone();
            let was_act_leave = dragging_page_was_active.clone();
            chips_drop.connect_leave(move |_t| {
                if let Some(from_idx) = drag_idx_leave.get() {
                    if hov_idx_leave.get() != Some(from_idx) {
                        hov_idx_leave.set(Some(from_idx));
                        apply_page_drag_push_preview(
                            &slots_leave,
                            &chips_leave,
                            &active_drag_leave,
                            &was_act_leave,
                            from_idx,
                            from_idx,
                        );
                    }
                }
            });

            let box_drop = page_chips_box.clone();
            let slots_drop = page_chip_slots.clone();
            let chips_drop_ref = page_chips.clone();
            let drag_idx_drop = dragging_page_idx.clone();
            let hov_idx_drop = hover_page_idx.clone();
            let active_drag_drop = active_page_drag.clone();
            let caps_drop = active_drag_caps.clone();
            let pill_hov_drop = page_pill_hovered.clone();
            let moved_cb = on_page_moved.clone();
            chips_drop.connect_drop(move |_t, val, x, _y| {
                let Ok(payload) = val.get::<String>() else {
                    return false;
                };
                let Some(from_idx) = decode_page_move(&payload) else {
                    return false;
                };
                let count = chips_drop_ref.borrow().len();
                let to_idx = compute_page_slot_at_x(&box_drop, count, x);

                drag_idx_drop.set(None);
                hov_idx_drop.set(None);
                *active_drag_drop.borrow_mut() = None;
                caps_drop.set(None);
                pill_hov_drop.set(true);

                if from_idx == to_idx {
                    clear_page_drag_push_preview(&box_drop, &slots_drop, &chips_drop_ref, false);
                    return false;
                }

                // Snap-reset transforms without transition so chips settle seamlessly into their pushed positions
                clear_page_drag_push_preview(&box_drop, &slots_drop, &chips_drop_ref, true);
                if let Some(ref cb) = *moved_cb.borrow() {
                    cb(from_idx, to_idx);
                    return true;
                }
                false
            });

            page_chips_box.add_controller(chips_drop);
        }

        {
            let pill_done = page_pill_box.clone();
            let chips_done = page_chips.clone();
            let add_done = add_page_btn.clone();
            let done_self = done_rearrange_btn.clone();
            let mode_done = page_rearrange_mode.clone();
            let shift_done = page_shift_held.clone();
            let hov_done = page_pill_hovered.clone();
            let drag_done = dragging_page_idx.clone();
            done_rearrange_btn.connect_clicked(move |_| {
                mode_done.set(false);
                sync_page_rearrange_visuals_inner(
                    &pill_done,
                    &chips_done,
                    &add_done,
                    &done_self,
                    &mode_done,
                    &shift_done,
                    &hov_done,
                    &drag_done,
                );
            });
        }

        // Hover tracking on the page pill so Shift+Hover gently wakes up page-chip jiggle without layout jump
        {
            let pill_motion = gtk::EventControllerMotion::new();

            let pill_e = page_pill_box.clone();
            let chips_e = page_chips.clone();
            let add_e = add_page_btn.clone();
            let done_e = done_rearrange_btn.clone();
            let mode_e = page_rearrange_mode.clone();
            let shift_e = page_shift_held.clone();
            let hov_e = page_pill_hovered.clone();
            let drag_e = dragging_page_idx.clone();
            pill_motion.connect_enter(move |_m, _x, _y| {
                hov_e.set(true);
                sync_page_rearrange_visuals_inner(
                    &pill_e, &chips_e, &add_e, &done_e, &mode_e, &shift_e, &hov_e, &drag_e,
                );
            });

            let pill_m = page_pill_box.clone();
            let chips_m = page_chips.clone();
            let add_m = add_page_btn.clone();
            let done_m = done_rearrange_btn.clone();
            let mode_m = page_rearrange_mode.clone();
            let shift_m = page_shift_held.clone();
            let hov_m = page_pill_hovered.clone();
            let drag_m = dragging_page_idx.clone();
            pill_motion.connect_motion(move |_m, _x, _y| {
                if !hov_m.get() {
                    hov_m.set(true);
                    sync_page_rearrange_visuals_inner(
                        &pill_m, &chips_m, &add_m, &done_m, &mode_m, &shift_m, &hov_m, &drag_m,
                    );
                }
            });

            let pill_l = page_pill_box.clone();
            let chips_l = page_chips.clone();
            let add_l = add_page_btn.clone();
            let done_l = done_rearrange_btn.clone();
            let mode_l = page_rearrange_mode.clone();
            let shift_l = page_shift_held.clone();
            let hov_l = page_pill_hovered.clone();
            let drag_l = dragging_page_idx.clone();
            pill_motion.connect_leave(move |_m| {
                hov_l.set(false);
                sync_page_rearrange_visuals_inner(
                    &pill_l, &chips_l, &add_l, &done_l, &mode_l, &shift_l, &hov_l, &drag_l,
                );
            });

            page_pill_box.add_controller(pill_motion);
        }

        let page_config_icon = gtk::Image::from_icon_name("emblem-system-symbolic");
        page_config_icon.set_pixel_size(18);
        let page_config_btn = Button::new();
        page_config_btn.set_child(Some(&page_config_icon));
        page_config_btn.add_css_class("flat");
        page_config_btn.add_css_class("page-config-btn");
        page_config_btn.set_valign(gtk::Align::Center);
        page_config_btn.set_tooltip_text(Some("Page Configuration"));

        // Matching invisible left spacer keeps the page pill optically centered beneath the deck grid
        let page_config_spacer = Box::new(Orientation::Horizontal, 0);
        page_config_spacer.set_size_request(32, -1);
        page_config_spacer.set_valign(gtk::Align::Center);
        page_config_spacer.set_can_target(false);

        let pagination_row = Box::new(Orientation::Horizontal, 8);
        pagination_row.set_halign(gtk::Align::Center);
        pagination_row.set_valign(gtk::Align::Center);
        pagination_row.append(&page_config_spacer);
        pagination_row.append(&page_pill_box);
        pagination_row.append(&page_config_btn);

        pagination_bar.set_center_widget(Some(&pagination_row));
        container.append(&pagination_bar);

        let slot_context_popover = gtk::Popover::new();
        slot_context_popover.set_has_arrow(true);
        slot_context_popover.set_autohide(true);
        slot_context_popover.add_css_class("menu");
        slot_context_popover.set_parent(&container);

        let page_context_popover = gtk::Popover::new();
        page_context_popover.set_has_arrow(true);
        page_context_popover.set_autohide(true);
        page_context_popover.add_css_class("menu");
        page_context_popover.set_parent(&container);

        let pop_cleanup = slot_context_popover.downgrade();
        let page_pop_cleanup = page_context_popover.downgrade();
        container.connect_destroy(move |_| {
            if let Some(p) = pop_cleanup.upgrade() {
                p.unparent();
            }
            if let Some(p) = page_pop_cleanup.upgrade() {
                p.unparent();
            }
        });

        let css_provider = gtk::CssProvider::new();
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &css_provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }

        let s = Self {
            container,
            folder_bar_box,
            folder_breadcrumb_label,
            page_title_label,
            on_folder_back,
            native_host: Rc::new(RefCell::new(None)),
            active_device_key: Rc::new(RefCell::new(String::new())),
            hardware_area,
            key_buttons: Rc::new(RefCell::new(Vec::new())),
            key_sizers: Rc::new(RefCell::new(Vec::new())),
            key_native_canvases: Rc::new(RefCell::new(Vec::new())),
            key_label_canvases: Rc::new(RefCell::new(Vec::new())),
            key_label_states: Rc::new(RefCell::new(Vec::new())),
            marquee_timer: Rc::new(RefCell::new(None)),
            key_icons: Rc::new(RefCell::new(Vec::new())),
            key_wallpaper_pics: Rc::new(RefCell::new(Vec::new())),
            touch_segments: Rc::new(RefCell::new(Vec::new())),
            touch_native_canvases: Rc::new(RefCell::new(Vec::new())),
            touch_labels: Rc::new(RefCell::new(Vec::new())),
            touch_label_states: Rc::new(RefCell::new(Vec::new())),
            touch_icons: Rc::new(RefCell::new(Vec::new())),
            touch_capsule: Rc::new(RefCell::new(None)),
            touch_overlay: Rc::new(RefCell::new(None)),
            touch_sizer: Rc::new(RefCell::new(None)),
            touch_wallpaper_pic: Rc::new(RefCell::new(None)),
            touch_live_pic: Rc::new(RefCell::new(None)),
            touch_strip_native_da: Rc::new(RefCell::new(None)),
            touch_strip_drop_veil: Rc::new(RefCell::new(None)),
            touch_strip_active: Rc::new(Cell::new(false)),
            touch_strip_visual_sig: Rc::new(RefCell::new(None)),
            touch_strip_live_guard: Rc::new(RefCell::new(None)),
            touch_strip_rgba_buf: Rc::new(RefCell::new(None)),
            dials_row_box: Rc::new(RefCell::new(None)),
            neo_info_label: Rc::new(RefCell::new(None)),
            dial_draw_areas: Rc::new(RefCell::new(Vec::new())),
            dial_drop_hovered: Rc::new(RefCell::new(Vec::new())),
            dial_pressed_states: Rc::new(RefCell::new(Vec::new())),
            dial_highlight_states: Rc::new(RefCell::new(Vec::new())),
            selected_dial_idx: Rc::new(RefCell::new(None)),
            on_dial_rotate: Rc::new(RefCell::new(None)),
            on_dial_clicked: Rc::new(RefCell::new(None)),
            on_dial_pressed: Rc::new(RefCell::new(None)),
            on_touch_capsule_clicked: Rc::new(RefCell::new(None)),
            on_touch_strip_tapped: Rc::new(RefCell::new(None)),
            on_action_dropped: Rc::new(RefCell::new(None)),
            on_slot_moved: Rc::new(RefCell::new(None)),
            slot_context_popover,
            on_slot_context_query: Rc::new(RefCell::new(None)),
            on_slot_context_command: Rc::new(RefCell::new(None)),
            page_context_popover,
            on_page_context_query: Rc::new(RefCell::new(None)),
            on_page_context_command: Rc::new(RefCell::new(None)),
            key_drag_meta: Rc::new(RefCell::new(Vec::new())),
            dial_drag_meta: Rc::new(RefCell::new(Vec::new())),
            dragging_source: Rc::new(RefCell::new(None)),
            active_drag_caps,
            grid: Rc::new(RefCell::new(None)),
            selected_idx: Rc::new(RefCell::new(None)),
            current_kind: Rc::new(RefCell::new(initial_kind)),
            current_btn_size: Rc::new(Cell::new(86)),
            css_provider,
            last_css: Rc::new(RefCell::new(String::new())),
            key_visual_sigs: Rc::new(RefCell::new(Vec::new())),
            touch_visual_sigs: Rc::new(RefCell::new(Vec::new())),
            key_live_guards: Rc::new(RefCell::new(Vec::new())),
            touch_live_guards: Rc::new(RefCell::new(Vec::new())),
            last_rendered_page_key: Rc::new(RefCell::new(String::new())),
            touch_wallpaper_sig: Rc::new(RefCell::new(None)),
            page_wallpaper_sig: Rc::new(RefCell::new(None)),
            page_wallpaper_timer: Rc::new(RefCell::new(None)),
            page_pill_box,
            page_chips_box,
            page_chip_slots,
            page_chips,
            add_page_btn,
            done_rearrange_btn,
            page_config_btn,
            page_rearrange_mode,
            page_shift_held,
            page_pill_hovered,
            dragging_page_idx,
            hover_page_idx,
            active_page_drag,
            dragging_page_was_active,
            last_rearrange_context_key: Rc::new(RefCell::new(String::new())),
            on_page_selected: Rc::new(RefCell::new(None)),
            on_page_moved,
            active_ui_animations: Rc::new(RefCell::new(std::collections::HashMap::new())),
            key_pressed_since: Rc::new(RefCell::new(std::collections::HashMap::new())),
            key_release_timers: Rc::new(RefCell::new(std::collections::HashMap::new())),
            dial_pressed_since: Rc::new(RefCell::new(std::collections::HashMap::new())),
            dial_release_timers: Rc::new(RefCell::new(std::collections::HashMap::new())),
        };

        s.build_hardware_layout(initial_kind);
        s
    }

    pub fn set_page_callback<F: Fn(usize) + 'static>(&self, f: F) {
        *self.on_page_selected.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    pub fn set_page_moved_callback<F: Fn(usize, usize) + 'static>(&self, f: F) {
        *self.on_page_moved.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    pub fn is_page_rearrange_mode(&self) -> bool {
        self.page_rearrange_mode.get()
    }

    pub fn set_page_rearrange_mode(&self, active: bool) {
        let allowed = active && self.page_chips.borrow().len() > 1;
        if self.page_rearrange_mode.get() != allowed {
            self.page_rearrange_mode.set(allowed);
        }
        self.sync_page_rearrange_visuals();
    }

    pub fn set_page_shift_held(&self, held: bool) {
        if self.page_shift_held.get() != held {
            self.page_shift_held.set(held);
            self.sync_page_rearrange_visuals();
        }
    }

    pub fn sync_page_rearrange_visuals(&self) {
        sync_page_rearrange_visuals_inner(
            &self.page_pill_box,
            &self.page_chips,
            &self.add_page_btn,
            &self.done_rearrange_btn,
            &self.page_rearrange_mode,
            &self.page_shift_held,
            &self.page_pill_hovered,
            &self.dragging_page_idx,
        );
    }

    /// Updates page chip tooltips, folder breadcrumb & Neo info bar after an inline page rename.
    pub fn refresh_page_metadata(&self, profile: &Profile) {
        let total_pages = profile.active_pages_len();
        let cur_idx = profile.active_page_idx();
        for (i, chip) in self.page_chips.borrow().iter().enumerate() {
            let name = profile.active_page_display_name(i);
            chip.set_tooltip_text(Some(&name));
        }
        if profile.is_in_folder() {
            self.folder_breadcrumb_label.set_text(&profile.folder_breadcrumb());
        }
        match profile.active_page_visible_title(cur_idx) {
            Some(custom_name) => {
                self.page_title_label.set_text(&custom_name);
                self.page_title_label.set_visible(true);
            }
            None => {
                self.page_title_label.set_text("");
                self.page_title_label.set_visible(false);
            }
        }
        if let Some(ref neo_lbl) = *self.neo_info_label.borrow() {
            let cur_name = profile.active_page_display_name(cur_idx);
            let default_name = format!("Page {}", cur_idx + 1);
            if cur_name == default_name {
                neo_lbl.set_text(&format!("Page {} / {}", cur_idx + 1, total_pages.max(1)));
            } else {
                neo_lbl.set_text(&format!(
                    "{} ({}/{})",
                    cur_name,
                    cur_idx + 1,
                    total_pages.max(1)
                ));
            }
        }
    }

    pub fn set_folder_back_callback<F: Fn() + 'static>(&self, f: F) {
        *self.on_folder_back.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    pub fn set_native_host(&self, host: crate::native_sdk::NativePluginHost) {
        *self.native_host.borrow_mut() = Some(host);
    }

    pub fn set_active_device_key(&self, key: &str) {
        *self.active_device_key.borrow_mut() = key.to_string();
    }

    /// Ultra-fast single-slot UI redraw for 1Hz native action ticks (Clock, System Metrics, Media).
    pub fn redraw_native_slot(&self, slot: &str) {
        if let Some(k_str) = slot.strip_prefix("key_") {
            if let Ok(idx) = k_str.parse::<usize>() {
                if let Some(da) = self.key_native_canvases.borrow().get(idx) {
                    da.queue_draw();
                }
            }
        } else if let Some(d_str) = slot.strip_prefix("dial_") {
            if let Ok(idx) = d_str.parse::<usize>() {
                if let Some(da) = self.touch_native_canvases.borrow().get(idx) {
                    da.queue_draw();
                }
            }
        } else if slot == "touchscreen" {
            if let Some(ref da) = *self.touch_strip_native_da.borrow() {
                da.queue_draw();
            }
        }
    }

    pub fn set_action_dropped_callback<F: Fn(crate::ui::inspector::InspectorTarget, crate::ui::sidebar::SelectedAction) + 'static>(&self, f: F) {
        *self.on_action_dropped.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    pub fn set_slot_moved_callback<F: Fn(crate::ui::inspector::InspectorTarget, crate::ui::inspector::InspectorTarget) + 'static>(&self, f: F) {
        *self.on_slot_moved.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    pub fn set_slot_context_callbacks<Q, C>(&self, query: Q, command: C)
    where
        Q: Fn(crate::ui::inspector::InspectorTarget) -> SlotContextMenuInfo + 'static,
        C: Fn(crate::ui::inspector::InspectorTarget, SlotContextCommand) + 'static,
    {
        *self.on_slot_context_query.borrow_mut() = Some(std::boxed::Box::new(query));
        *self.on_slot_context_command.borrow_mut() = Some(std::boxed::Box::new(command));
    }

    pub fn set_page_context_callbacks<Q, C>(&self, query: Q, command: C)
    where
        Q: Fn(usize) -> PageContextMenuInfo + 'static,
        C: Fn(usize, PageContextCommand) + 'static,
    {
        *self.on_page_context_query.borrow_mut() = Some(std::boxed::Box::new(query));
        *self.on_page_context_command.borrow_mut() = Some(std::boxed::Box::new(command));
    }

    /// Forces the next `render_profile_page` call to treat the page as changed so replaced
    /// same-index pages (e.g. Page Paste or Page Delete) never keep stale live-frame textures.
    pub fn invalidate_page_render_cache(&self) {
        self.last_rendered_page_key.borrow_mut().clear();
    }

    fn attach_page_context_menu(&self, chip: &Button, page_idx: usize) {
        let right_click = gtk::GestureClick::new();
        right_click.set_button(3);
        right_click.set_propagation_phase(gtk::PropagationPhase::Capture);

        let container_ref = self.container.clone();
        let popover_ref = self.page_context_popover.clone();
        let slot_popover_ref = self.slot_context_popover.clone();
        let query_ref = self.on_page_context_query.clone();
        let cmd_ref = self.on_page_context_command.clone();
        let chip_weak = chip.upcast_ref::<gtk::Widget>().downgrade();

        right_click.connect_pressed(move |gesture, _n_press, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            slot_popover_ref.popdown();

            let info = query_ref
                .borrow()
                .as_ref()
                .map(|cb| cb(page_idx))
                .unwrap_or_default();

            let pop_box = Box::new(Orientation::Vertical, 2);
            pop_box.set_margin_top(4);
            pop_box.set_margin_bottom(4);
            pop_box.set_margin_start(4);
            pop_box.set_margin_end(4);
            pop_box.set_size_request(184, -1);

            let make_row = |icon_name: &str,
                            label_text: &str,
                            sensitive: bool,
                            tooltip: Option<&str>,
                            destructive: bool,
                            cmd: PageContextCommand|
             -> Button {
                let row_btn = Button::new();
                row_btn.add_css_class("flat");
                row_btn.set_sensitive(sensitive);
                if let Some(tip) = tooltip {
                    row_btn.set_tooltip_text(Some(tip));
                }

                let inner = Box::new(Orientation::Horizontal, 8);
                inner.set_margin_start(4);
                inner.set_margin_end(4);

                let icon = gtk::Image::from_icon_name(icon_name);
                icon.set_pixel_size(14);
                if destructive && sensitive {
                    icon.add_css_class("error");
                }

                let title_lbl = Label::new(Some(label_text));
                title_lbl.set_xalign(0.0);
                title_lbl.set_hexpand(true);
                title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
                title_lbl.set_max_width_chars(24);
                if destructive && sensitive {
                    title_lbl.add_css_class("error");
                }

                inner.append(&icon);
                inner.append(&title_lbl);
                row_btn.set_child(Some(&inner));

                let pop_weak = popover_ref.downgrade();
                let cmd_cb = cmd_ref.clone();
                row_btn.connect_clicked(move |_| {
                    if let Some(p) = pop_weak.upgrade() {
                        p.popdown();
                    }
                    if let Some(ref cb) = *cmd_cb.borrow() {
                        cb(page_idx, cmd);
                    }
                });
                row_btn
            };

            let paste_lbl = if info.paste_label.is_empty() {
                "Paste".to_string()
            } else {
                info.paste_label.clone()
            };

            pop_box.append(&make_row(
                "tab-new-symbolic",
                "Duplicate",
                info.can_duplicate,
                info.duplicate_tooltip.as_deref(),
                false,
                PageContextCommand::Duplicate,
            ));
            pop_box.append(&make_row(
                "user-trash-symbolic",
                "Delete",
                info.can_delete,
                info.delete_tooltip.as_deref(),
                true,
                PageContextCommand::Delete,
            ));

            let sep1 = gtk::Separator::new(Orientation::Horizontal);
            sep1.set_margin_top(2);
            sep1.set_margin_bottom(2);
            pop_box.append(&sep1);

            pop_box.append(&make_row(
                "edit-copy-symbolic",
                "Copy",
                info.can_copy,
                None,
                false,
                PageContextCommand::Copy,
            ));
            pop_box.append(&make_row(
                "edit-paste-symbolic",
                &paste_lbl,
                info.can_paste,
                info.paste_tooltip.as_deref(),
                false,
                PageContextCommand::Paste,
            ));

            let sep2 = gtk::Separator::new(Orientation::Horizontal);
            sep2.set_margin_top(2);
            sep2.set_margin_bottom(2);
            pop_box.append(&sep2);

            let (rearrange_icon, rearrange_lbl) = if info.is_rearranging {
                ("object-select-symbolic", "Done Rearranging")
            } else {
                ("object-flip-horizontal-symbolic", "Rearrange Pages")
            };
            pop_box.append(&make_row(
                rearrange_icon,
                rearrange_lbl,
                info.can_rearrange,
                info.rearrange_tooltip.as_deref(),
                false,
                PageContextCommand::ToggleRearrange,
            ));

            popover_ref.set_child(Some(&pop_box));

            let pt = chip_weak
                .upgrade()
                .and_then(|w| {
                    w.compute_point(
                        &container_ref,
                        &gtk::graphene::Point::new(x as f32, y as f32),
                    )
                })
                .unwrap_or_else(|| gtk::graphene::Point::new(x as f32, y as f32));
            let rect =
                gtk::gdk::Rectangle::new(pt.x().round() as i32, pt.y().round() as i32, 1, 1);
            popover_ref.set_pointing_to(Some(&rect));
            popover_ref.popup();
        });

        chip.add_controller(right_click);
    }

    fn attach_page_chip_dnd(&self, chip: &Button, page_idx: usize) {
        // DragSource (Capture phase so plain clicks select pages cleanly while Shift+Drag or Rearrange Mode drags).
        // Drop hit-testing & iOS/Android push-aside previews live on the stationary `page_chips_box` DropTarget.
        let drag_src = gtk::DragSource::new();
        drag_src.set_actions(gtk::gdk::DragAction::MOVE);
        drag_src.set_propagation_phase(gtk::PropagationPhase::Capture);

        let mode_prep = self.page_rearrange_mode.clone();
        let shift_prep = self.page_shift_held.clone();
        let chips_prep = self.page_chips.clone();
        drag_src.connect_prepare(move |src, _x, _y| {
            if chips_prep.borrow().len() <= 1 {
                return None;
            }
            let shift_now = src
                .current_event_state()
                .contains(gtk::gdk::ModifierType::SHIFT_MASK)
                || shift_prep.get();
            if !mode_prep.get() && !shift_now {
                return None;
            }
            let payload = encode_page_move(page_idx);
            Some(gtk::gdk::ContentProvider::for_value(&payload.to_value()))
        });

        let drag_idx_begin = self.dragging_page_idx.clone();
        let hov_idx_begin = self.hover_page_idx.clone();
        let active_drag_begin = self.active_page_drag.clone();
        let was_act_begin = self.dragging_page_was_active.clone();
        let caps_begin = self.active_drag_caps.clone();
        let chip_begin = chip.clone();
        let slots_b = self.page_chip_slots.clone();
        let pill_b = self.page_pill_box.clone();
        let chips_b = self.page_chips.clone();
        let add_b = self.add_page_btn.clone();
        let done_b = self.done_rearrange_btn.clone();
        let mode_b = self.page_rearrange_mode.clone();
        let shift_b = self.page_shift_held.clone();
        let hov_b = self.page_pill_hovered.clone();
        let pop_b = self.page_context_popover.clone();
        drag_src.connect_drag_begin(move |src, drag| {
            pop_b.popdown();
            let is_active = chip_begin.has_css_class("active");
            was_act_begin.set(is_active);
            drag_idx_begin.set(Some(page_idx));
            hov_idx_begin.set(Some(page_idx));
            *active_drag_begin.borrow_mut() = Some(drag.clone());
            // Block canvas key/dial/touchscreen DropTargets from lighting up while dragging a page chip
            caps_begin.set(Some(crate::native_sdk::TargetCaps::NONE));
            chip_begin.add_css_class("drag-source");
            if let Some(tex) = create_page_drag_chip_texture(page_idx, is_active) {
                let paintable: gtk::gdk::Paintable = tex.upcast();
                src.set_icon(Some(&paintable), 17, 17);
            }
            apply_page_drag_push_preview(
                &slots_b,
                &chips_b,
                &active_drag_begin,
                &was_act_begin,
                page_idx,
                page_idx,
            );
            sync_page_rearrange_visuals_inner(
                &pill_b,
                &chips_b,
                &add_b,
                &done_b,
                &mode_b,
                &shift_b,
                &hov_b,
                &drag_idx_begin,
            );
        });

        let drag_idx_end = self.dragging_page_idx.clone();
        let hov_idx_end = self.hover_page_idx.clone();
        let active_drag_end = self.active_page_drag.clone();
        let caps_end = self.active_drag_caps.clone();
        let box_e = self.page_chips_box.clone();
        let slots_e = self.page_chip_slots.clone();
        let pill_e = self.page_pill_box.clone();
        let chips_e = self.page_chips.clone();
        let add_e = self.add_page_btn.clone();
        let done_e = self.done_rearrange_btn.clone();
        let mode_e = self.page_rearrange_mode.clone();
        let shift_e = self.page_shift_held.clone();
        let hov_e = self.page_pill_hovered.clone();
        drag_src.connect_drag_end(move |_src, _drag, _delete| {
            let was_pending = drag_idx_end.take().is_some();
            hov_idx_end.set(None);
            *active_drag_end.borrow_mut() = None;
            caps_end.set(None);
            if was_pending {
                // Drag ended without a committed drop: smoothly ease pushed chips back home
                clear_page_drag_push_preview(&box_e, &slots_e, &chips_e, false);
            }
            sync_page_rearrange_visuals_inner(
                &pill_e,
                &chips_e,
                &add_e,
                &done_e,
                &mode_e,
                &shift_e,
                &hov_e,
                &drag_idx_end,
            );
        });

        let drag_idx_cancel = self.dragging_page_idx.clone();
        let hov_idx_cancel = self.hover_page_idx.clone();
        let active_drag_cancel = self.active_page_drag.clone();
        let caps_cancel = self.active_drag_caps.clone();
        let box_c = self.page_chips_box.clone();
        let slots_c = self.page_chip_slots.clone();
        let pill_c = self.page_pill_box.clone();
        let chips_c = self.page_chips.clone();
        let add_c = self.add_page_btn.clone();
        let done_c = self.done_rearrange_btn.clone();
        let mode_c = self.page_rearrange_mode.clone();
        let shift_c = self.page_shift_held.clone();
        let hov_c = self.page_pill_hovered.clone();
        drag_src.connect_drag_cancel(move |_src, _drag, _reason| {
            let was_pending = drag_idx_cancel.take().is_some();
            hov_idx_cancel.set(None);
            *active_drag_cancel.borrow_mut() = None;
            caps_cancel.set(None);
            if was_pending {
                clear_page_drag_push_preview(&box_c, &slots_c, &chips_c, false);
            }
            sync_page_rearrange_visuals_inner(
                &pill_c,
                &chips_c,
                &add_c,
                &done_c,
                &mode_c,
                &shift_c,
                &hov_c,
                &drag_idx_cancel,
            );
            true
        });

        chip.add_controller(drag_src);
    }

    fn attach_slot_context_menu<W: IsA<gtk::Widget>>(
        &self,
        widget: &W,
        target: crate::ui::inspector::InspectorTarget,
    ) {
        let right_click = gtk::GestureClick::new();
        right_click.set_button(3);
        right_click.set_propagation_phase(gtk::PropagationPhase::Capture);

        let container_ref = self.container.clone();
        let popover_ref = self.slot_context_popover.clone();
        let page_popover_ref = self.page_context_popover.clone();
        let query_ref = self.on_slot_context_query.clone();
        let cmd_ref = self.on_slot_context_command.clone();
        let widget_weak = widget.upcast_ref::<gtk::Widget>().downgrade();

        right_click.connect_pressed(move |gesture, _n_press, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            page_popover_ref.popdown();

            let info = query_ref
                .borrow()
                .as_ref()
                .map(|cb| cb(target))
                .unwrap_or_default();

            let pop_box = Box::new(Orientation::Vertical, 2);
            pop_box.set_margin_top(4);
            pop_box.set_margin_bottom(4);
            pop_box.set_margin_start(4);
            pop_box.set_margin_end(4);
            pop_box.set_size_request(196, -1);

            let make_row = |icon_name: &str,
                            label_text: &str,
                            shortcut_text: &str,
                            sensitive: bool,
                            tooltip: Option<&str>,
                            destructive: bool,
                            cmd: SlotContextCommand|
             -> Button {
                let row_btn = Button::new();
                row_btn.add_css_class("flat");
                row_btn.set_sensitive(sensitive);
                if let Some(tip) = tooltip {
                    row_btn.set_tooltip_text(Some(tip));
                }

                let inner = Box::new(Orientation::Horizontal, 8);
                inner.set_margin_start(4);
                inner.set_margin_end(4);

                let icon = gtk::Image::from_icon_name(icon_name);
                icon.set_pixel_size(14);
                if destructive && sensitive {
                    icon.add_css_class("error");
                }

                let title_lbl = Label::new(Some(label_text));
                title_lbl.set_xalign(0.0);
                title_lbl.set_hexpand(true);
                title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
                title_lbl.set_max_width_chars(26);
                if destructive && sensitive {
                    title_lbl.add_css_class("error");
                }

                let key_lbl = Label::new(Some(shortcut_text));
                key_lbl.add_css_class("dim-label");
                key_lbl.add_css_class("caption");
                key_lbl.set_margin_start(12);

                inner.append(&icon);
                inner.append(&title_lbl);
                inner.append(&key_lbl);
                row_btn.set_child(Some(&inner));

                let pop_weak = popover_ref.downgrade();
                let cmd_cb = cmd_ref.clone();
                row_btn.connect_clicked(move |_| {
                    if let Some(p) = pop_weak.upgrade() {
                        p.popdown();
                    }
                    if let Some(ref cb) = *cmd_cb.borrow() {
                        cb(target, cmd);
                    }
                });
                row_btn
            };

            let paste_lbl = if info.paste_label.is_empty() {
                "Paste".to_string()
            } else {
                info.paste_label.clone()
            };

            pop_box.append(&make_row(
                "edit-copy-symbolic",
                "Copy",
                "Ctrl+C",
                info.can_copy,
                None,
                false,
                SlotContextCommand::Copy,
            ));
            pop_box.append(&make_row(
                "edit-paste-symbolic",
                &paste_lbl,
                "Ctrl+V",
                info.can_paste,
                info.paste_tooltip.as_deref(),
                false,
                SlotContextCommand::Paste,
            ));

            let sep = gtk::Separator::new(Orientation::Horizontal);
            sep.set_margin_top(2);
            sep.set_margin_bottom(2);
            pop_box.append(&sep);

            pop_box.append(&make_row(
                "user-trash-symbolic",
                "Delete",
                "Del",
                info.can_delete,
                None,
                true,
                SlotContextCommand::Delete,
            ));

            popover_ref.set_child(Some(&pop_box));

            let pt = widget_weak
                .upgrade()
                .and_then(|w| {
                    w.compute_point(
                        &container_ref,
                        &gtk::graphene::Point::new(x as f32, y as f32),
                    )
                })
                .unwrap_or_else(|| gtk::graphene::Point::new(x as f32, y as f32));
            let rect = gtk::gdk::Rectangle::new(pt.x().round() as i32, pt.y().round() as i32, 1, 1);
            popover_ref.set_pointing_to(Some(&rect));
            popover_ref.popup();
        });

        widget.add_controller(right_click);
    }

    /// Rebuilds the hardware canvas layout using a single unified Grid
    pub fn build_hardware_layout(&self, kind: DeviceKind) {
        self.slot_context_popover.popdown();
        self.page_context_popover.popdown();
        *self.current_kind.borrow_mut() = kind;

        // Clear existing widgets
        while let Some(child) = self.hardware_area.first_child() {
            self.hardware_area.remove(&child);
        }
        self.key_buttons.borrow_mut().clear();
        self.key_sizers.borrow_mut().clear();
        self.key_drag_meta.borrow_mut().clear();
        self.dial_drag_meta.borrow_mut().clear();
        *self.dragging_source.borrow_mut() = None;
        self.active_drag_caps.set(None);
        self.key_native_canvases.borrow_mut().clear();
        self.key_label_canvases.borrow_mut().clear();
        self.key_label_states.borrow_mut().clear();
        if let Some(src) = self.marquee_timer.borrow_mut().take() {
            src.remove();
        }
        self.key_icons.borrow_mut().clear();
        self.key_wallpaper_pics.borrow_mut().clear();
        self.key_visual_sigs.borrow_mut().clear();
        self.touch_visual_sigs.borrow_mut().clear();
        self.key_live_guards.borrow_mut().clear();
        self.touch_live_guards.borrow_mut().clear();
        self.last_rendered_page_key.borrow_mut().clear();
        *self.touch_wallpaper_sig.borrow_mut() = None;
        *self.page_wallpaper_sig.borrow_mut() = None;
        if let Some(src) = self.page_wallpaper_timer.borrow_mut().take() {
            src.remove();
        }
        self.last_css.borrow_mut().clear();
        for (_, src) in self.active_ui_animations.borrow_mut().drain() {
            src.remove();
        }
        self.touch_segments.borrow_mut().clear();
        self.touch_native_canvases.borrow_mut().clear();
        self.touch_labels.borrow_mut().clear();
        self.touch_label_states.borrow_mut().clear();
        self.touch_icons.borrow_mut().clear();
        *self.touch_capsule.borrow_mut() = None;
        *self.touch_overlay.borrow_mut() = None;
        *self.touch_sizer.borrow_mut() = None;
        *self.touch_wallpaper_pic.borrow_mut() = None;
        *self.touch_live_pic.borrow_mut() = None;
        *self.touch_strip_native_da.borrow_mut() = None;
        *self.touch_strip_drop_veil.borrow_mut() = None;
        self.touch_strip_active.set(false);
        *self.touch_strip_visual_sig.borrow_mut() = None;
        *self.touch_strip_live_guard.borrow_mut() = None;
        *self.touch_strip_rgba_buf.borrow_mut() = None;
        *self.dials_row_box.borrow_mut() = None;
        *self.neo_info_label.borrow_mut() = None;
        self.dial_draw_areas.borrow_mut().clear();
        self.dial_drop_hovered.borrow_mut().clear();
        self.dial_pressed_states.borrow_mut().clear();
        self.dial_highlight_states.borrow_mut().clear();
        for (_, src) in self.key_release_timers.borrow_mut().drain() {
            src.remove();
        }
        self.key_pressed_since.borrow_mut().clear();
        for (_, src) in self.dial_release_timers.borrow_mut().drain() {
            src.remove();
        }
        self.dial_pressed_since.borrow_mut().clear();

        let (rows, cols) = kind.grid_dimensions();

        // 1. Unified Grid System
        let grid = Grid::new();
        grid.set_halign(gtk::Align::Center);
        grid.set_valign(gtk::Align::Center);
        grid.set_hexpand(false);
        grid.set_vexpand(false);

        let (btn_size, spacing) = match kind {
            DeviceKind::StreamDeckStudio => (44, 6),
            DeviceKind::StreamDeckPlusXL => (64, 8),
            DeviceKind::StreamDeckXL => (72, 10),
            DeviceKind::StreamDeckMini => (94, 14),
            DeviceKind::StreamDeckPedal => (120, 18),
            _ => (86, 12), // Original, MK.2, Neo, Plus
        };
        let btn_height = if kind == DeviceKind::StreamDeckStudio {
            (btn_size as f64 * 1.45) as i32
        } else {
            btn_size
        };
        self.current_btn_size.set(btn_size);

        grid.set_row_spacing(spacing);
        grid.set_column_spacing(spacing);
        grid.set_column_homogeneous(true);
        grid.set_row_homogeneous(false);

        let mut key_buttons = Vec::new();
        let mut key_sizers = Vec::new();
        let mut key_native_canvases = Vec::new();
        let mut key_label_canvases = Vec::new();
        let mut key_label_states = Vec::new();
        let mut key_icons = Vec::new();
        let mut key_wallpaper_pics = Vec::new();

        let inner_btn_w = (btn_size - 4).max(20);
        let inner_btn_h = (btn_height - 4).max(20);

        // Primary LCD Keys: Rows 0..rows (Pure blank initially, zero numbers)
        for r in 0..rows {
            for c in 0..cols {
                let idx = r * cols + c;
                let btn = Button::new();
                btn.add_css_class("deck-key");
                btn.add_css_class(&format!("deck-key-slot-{}", idx));
                btn.set_size_request(btn_size, btn_height);
                btn.set_hexpand(false);
                btn.set_vexpand(false);
                btn.set_focus_on_click(false);
                btn.set_overflow(gtk::Overflow::Hidden);

                let overlay = Overlay::new();
                overlay.set_can_target(false);
                overlay.set_overflow(gtk::Overflow::Hidden);
                overlay.set_hexpand(false);
                overlay.set_vexpand(false);

                // Fixed-size transparent sizer locks min == nat == (inner_btn_w, inner_btn_h)
                // so high-res icons or multi-line labels NEVER shift or resize the button grid!
                let sizer = Box::new(Orientation::Vertical, 0);
                sizer.set_size_request(inner_btn_w, inner_btn_h);
                sizer.set_hexpand(false);
                sizer.set_vexpand(false);
                sizer.set_can_target(false);

                let icon = Picture::new();
                icon.set_can_shrink(true);
                icon.set_content_fit(gtk::ContentFit::Contain);
                icon.set_halign(gtk::Align::Fill);
                icon.set_valign(gtk::Align::Fill);
                icon.set_hexpand(true);
                icon.set_vexpand(true);
                icon.set_visible(false);
                icon.set_can_target(false);

                // Unified single-line Cairo/Pango label overlay (Top / Center / Bottom)
                // with 1:1 WYSIWYG hardware scaling and smooth marquee scrolling when overflowing.
                let label_state = Rc::new(RefCell::new(KeyLabelSlotState::default()));
                let label_da = DrawingArea::new();
                label_da.set_hexpand(true);
                label_da.set_vexpand(true);
                label_da.set_halign(gtk::Align::Fill);
                label_da.set_valign(gtk::Align::Fill);
                label_da.set_can_target(false);

                let st_draw = label_state.clone();
                let marquee_timer_draw = self.marquee_timer.clone();
                let all_das_draw = self.key_label_canvases.clone();
                let all_states_draw = self.key_label_states.clone();
                let container_draw = self.container.clone();
                label_da.set_draw_func(move |_area, cr, width, height| {
                    let st = st_draw.borrow();
                    if st.top.is_empty() && st.center.is_empty() && st.bottom.is_empty() {
                        st.needs_scroll.set(false);
                        return;
                    }
                    let w = width as f64;
                    let h = height as f64;
                    let elapsed = st.marquee_start.elapsed().as_secs_f64();
                    let mut any_overflow = false;
                    if !st.top.is_empty() {
                        any_overflow |= crate::core::hardware::draw_single_line_key_label(
                            cr,
                            w,
                            h,
                            &st.top.text,
                            TextVerticalAlign::Top,
                            &st.top.font_family,
                            st.top.font_size,
                            &st.top.text_color,
                            elapsed,
                        );
                    }
                    if !st.center.is_empty() {
                        any_overflow |= crate::core::hardware::draw_single_line_key_label(
                            cr,
                            w,
                            h,
                            &st.center.text,
                            TextVerticalAlign::Center,
                            &st.center.font_family,
                            st.center.font_size,
                            &st.center.text_color,
                            elapsed,
                        );
                    }
                    if !st.bottom.is_empty() {
                        any_overflow |= crate::core::hardware::draw_single_line_key_label(
                            cr,
                            w,
                            h,
                            &st.bottom.text,
                            TextVerticalAlign::Bottom,
                            &st.bottom.font_family,
                            st.bottom.font_size,
                            &st.bottom.text_color,
                            elapsed,
                        );
                    }
                    st.needs_scroll.set(any_overflow);
                    drop(st);

                    if any_overflow && marquee_timer_draw.borrow().is_none() {
                        let timer_slot = marquee_timer_draw.clone();
                        let das_tick = all_das_draw.clone();
                        let states_tick = all_states_draw.clone();
                        let cont_tick = container_draw.clone();
                        let src = glib::timeout_add_local(
                            std::time::Duration::from_millis(50),
                            move || {
                                let states = states_tick.borrow();
                                let das = das_tick.borrow();
                                let mut still_scrolling = false;
                                let is_visible = cont_tick.is_mapped();
                                for (i, st_rc) in states.iter().enumerate() {
                                    if st_rc.borrow().needs_scroll.get() {
                                        still_scrolling = true;
                                        if is_visible {
                                            if let Some(da) = das.get(i) {
                                                da.queue_draw();
                                            }
                                        }
                                    }
                                }
                                if !still_scrolling {
                                    *timer_slot.borrow_mut() = None;
                                    glib::ControlFlow::Break
                                } else {
                                    glib::ControlFlow::Continue
                                }
                            },
                        );
                        *marquee_timer_draw.borrow_mut() = Some(src);
                    }
                });

                // Top-layer physical push-in depth vignette (visible even over opaque icons)
                let press_veil = Box::new(Orientation::Vertical, 0);
                press_veil.add_css_class("deck-key-press-veil");
                press_veil.set_hexpand(true);
                press_veil.set_vexpand(true);
                press_veil.set_can_target(false);

                // Top-layer rounded drag-and-drop highlight overlay (visible on empty & filled keys)
                let drop_veil = Box::new(Orientation::Vertical, 0);
                drop_veil.add_css_class("deck-key-drop-veil");
                drop_veil.set_hexpand(true);
                drop_veil.set_vexpand(true);
                drop_veil.set_halign(gtk::Align::Fill);
                drop_veil.set_valign(gtk::Align::Fill);
                drop_veil.set_visible(false);
                drop_veil.set_can_target(false);

                let drop_plus = gtk::Image::from_icon_name("list-add-symbolic");
                drop_plus.set_pixel_size(24);
                drop_plus.add_css_class("deck-drop-plus");
                drop_plus.set_halign(gtk::Align::Center);
                drop_plus.set_valign(gtk::Align::Center);
                drop_plus.set_hexpand(true);
                drop_plus.set_vexpand(true);
                drop_plus.set_can_target(false);
                drop_veil.append(&drop_plus);

                // Drag Source: allow dragging a populated button onto another button or dial to Move / Swap
                {
                    let drag_src = gtk::DragSource::new();
                    drag_src.set_actions(gtk::gdk::DragAction::MOVE);
                    drag_src.set_propagation_phase(gtk::PropagationPhase::Capture);

                    let meta_prep = self.key_drag_meta.clone();
                    let k_prep = idx;
                    drag_src.connect_prepare(move |_src, _x, _y| {
                        let has = meta_prep
                            .borrow()
                            .get(k_prep)
                            .map(|m| m.has_action)
                            .unwrap_or(false);
                        if !has {
                            return None;
                        }
                        let payload = encode_slot_move(crate::ui::inspector::InspectorTarget::Key(k_prep))?;
                        Some(gtk::gdk::ContentProvider::for_value(&payload.to_value()))
                    });

                    let meta_begin = self.key_drag_meta.clone();
                    let nh_begin = self.native_host.clone();
                    let dev_key_begin = self.active_device_key.clone();
                    let drag_state_begin = self.dragging_source.clone();
                    let drag_caps_begin = self.active_drag_caps.clone();
                    let btn_begin = btn.clone();
                    let k_begin = idx;
                    drag_src.connect_drag_begin(move |src, _drag| {
                        let meta = meta_begin
                            .borrow()
                            .get(k_begin)
                            .cloned()
                            .unwrap_or_default();
                        *drag_state_begin.borrow_mut() =
                            Some(crate::ui::inspector::InspectorTarget::Key(k_begin));
                        drag_caps_begin.set(Some(meta.caps));
                        btn_begin.add_css_class("drag-source");
                        let nh_opt = nh_begin.borrow().clone();
                        let dkey = dev_key_begin.borrow().clone();
                        let slot_name = format!("key_{k_begin}");
                        if let Some(tex) =
                            create_slot_drag_chip_texture(&dkey, &slot_name, &meta, nh_opt.as_ref())
                        {
                            let paintable: gtk::gdk::Paintable = tex.upcast();
                            src.set_icon(Some(&paintable), 24, 24);
                        }
                    });

                    let drag_state_end = self.dragging_source.clone();
                    let drag_caps_end = self.active_drag_caps.clone();
                    let btn_end = btn.clone();
                    drag_src.connect_drag_end(move |_src, _drag, _delete| {
                        *drag_state_end.borrow_mut() = None;
                        drag_caps_end.set(None);
                        btn_end.remove_css_class("drag-source");
                    });

                    let drag_state_cancel = self.dragging_source.clone();
                    let drag_caps_cancel = self.active_drag_caps.clone();
                    let btn_cancel = btn.clone();
                    drag_src.connect_drag_cancel(move |_src, _drag, _reason| {
                        *drag_state_cancel.borrow_mut() = None;
                        drag_caps_cancel.set(None);
                        btn_cancel.remove_css_class("drag-source");
                        true
                    });

                    btn.add_controller(drag_src);
                }

                // Drag and Drop Target for Sidebar Actions (COPY) & Canvas Move/Swap (MOVE) with TargetCaps Exclusivity
                let drop_target = gtk::DropTarget::new(
                    glib::Type::STRING,
                    gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE,
                );
                let btn_enter = btn.clone();
                let veil_enter = drop_veil.clone();
                let plus_enter = drop_plus.clone();
                let drag_state_enter = self.dragging_source.clone();
                let drag_caps_enter = self.active_drag_caps.clone();
                let meta_enter = self.key_drag_meta.clone();
                let k_enter = idx;
                drop_target.connect_enter(move |_target, _x, _y| {
                    let src = *drag_state_enter.borrow();
                    let dest = crate::ui::inspector::InspectorTarget::Key(k_enter);
                    let meta_b = meta_enter.borrow();
                    let dest_meta = meta_b.get(k_enter);
                    if !can_accept_drag_on_target(drag_caps_enter.get(), src, dest, dest_meta) {
                        return gtk::gdk::DragAction::empty();
                    }
                    let is_move = src.is_some();
                    if is_move {
                        let occupied = dest_meta.map(|m| m.has_action).unwrap_or(false);
                        plus_enter.set_icon_name(Some(if occupied {
                            "object-flip-horizontal-symbolic"
                        } else {
                            "go-down-symbolic"
                        }));
                    } else {
                        plus_enter.set_icon_name(Some("list-add-symbolic"));
                    }
                    btn_enter.add_css_class("drop-hover");
                    veil_enter.set_visible(true);
                    if is_move {
                        gtk::gdk::DragAction::MOVE
                    } else {
                        gtk::gdk::DragAction::COPY
                    }
                });
                let drag_state_motion = self.dragging_source.clone();
                let drag_caps_motion = self.active_drag_caps.clone();
                let meta_motion = self.key_drag_meta.clone();
                let k_motion = idx;
                drop_target.connect_motion(move |_target, _x, _y| {
                    let src = *drag_state_motion.borrow();
                    let dest = crate::ui::inspector::InspectorTarget::Key(k_motion);
                    let meta_b = meta_motion.borrow();
                    if !can_accept_drag_on_target(
                        drag_caps_motion.get(),
                        src,
                        dest,
                        meta_b.get(k_motion),
                    ) {
                        gtk::gdk::DragAction::empty()
                    } else if src.is_some() {
                        gtk::gdk::DragAction::MOVE
                    } else {
                        gtk::gdk::DragAction::COPY
                    }
                });
                let btn_leave = btn.clone();
                let veil_leave = drop_veil.clone();
                drop_target.connect_leave(move |_target| {
                    btn_leave.remove_css_class("drop-hover");
                    veil_leave.set_visible(false);
                });
                let dropped_cb = self.on_action_dropped.clone();
                let moved_cb = self.on_slot_moved.clone();
                let drag_state_drop = self.dragging_source.clone();
                let drag_caps_drop = self.active_drag_caps.clone();
                let meta_drop = self.key_drag_meta.clone();
                let btn_drop = btn.clone();
                let veil_drop = drop_veil.clone();
                let k_idx = idx;
                drop_target.connect_drop(move |_target, value, _x, _y| {
                    btn_drop.remove_css_class("drop-hover");
                    veil_drop.set_visible(false);
                    let cur_caps = drag_caps_drop.get();
                    drag_caps_drop.set(None);
                    if let Ok(json_str) = value.get::<String>() {
                        let dest = crate::ui::inspector::InspectorTarget::Key(k_idx);
                        if let Some(from_target) = decode_slot_move(&json_str) {
                            *drag_state_drop.borrow_mut() = None;
                            let meta_b = meta_drop.borrow();
                            if !can_accept_drag_on_target(
                                cur_caps,
                                Some(from_target),
                                dest,
                                meta_b.get(k_idx),
                            ) {
                                return false;
                            }
                            drop(meta_b);
                            if let Some(ref cb) = *moved_cb.borrow() {
                                cb(from_target, dest);
                                return true;
                            }
                            return false;
                        }
                        if let Ok(action) = serde_json::from_str::<crate::ui::sidebar::SelectedAction>(&json_str) {
                            if !action.caps.supports(crate::native_sdk::SlotSurface::Key) {
                                return false;
                            }
                            if let Some(ref cb) = *dropped_cb.borrow() {
                                cb(dest, action);
                                return true;
                            }
                        }
                    }
                    false
                });
                btn.add_controller(drop_target);
                self.attach_slot_context_menu(&btn, crate::ui::inspector::InspectorTarget::Key(idx));

                // Direct Cairo vector canvas for Ballista-native Rust actions (System Metrics, Clock, Media, etc.)
                let native_da = DrawingArea::new();
                native_da.set_hexpand(true);
                native_da.set_vexpand(true);
                native_da.set_halign(gtk::Align::Fill);
                native_da.set_valign(gtk::Align::Fill);
                native_da.set_visible(false);
                native_da.set_can_target(false);
                {
                    let nh_draw = self.native_host.clone();
                    let dkey_draw = self.active_device_key.clone();
                    let slot_name = format!("key_{idx}");
                    native_da.set_draw_func(move |_area, cr, width, height| {
                        if width <= 0 || height <= 0 {
                            return;
                        }
                        let w = width as f64;
                        let h = height as f64;
                        let r = 11.0_f64.min(w / 2.0).min(h / 2.0);
                        cr.new_sub_path();
                        cr.arc(w - r, r, r, -std::f64::consts::FRAC_PI_2, 0.0);
                        cr.arc(w - r, h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
                        cr.arc(r, h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
                        cr.arc(r, r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
                        cr.close_path();
                        cr.clip();
                        if let Some(ref host) = *nh_draw.borrow() {
                            let dkey = dkey_draw.borrow();
                            let _ = host.render_slot_visual(&dkey, &slot_name, cr, w, h);
                        }
                    });
                }

                let wp_pic = Picture::new();
                wp_pic.set_can_shrink(true);
                wp_pic.set_content_fit(gtk::ContentFit::Fill);
                wp_pic.set_hexpand(true);
                wp_pic.set_vexpand(true);
                wp_pic.set_halign(gtk::Align::Fill);
                wp_pic.set_valign(gtk::Align::Fill);
                wp_pic.set_visible(false);
                wp_pic.set_can_target(false);

                overlay.set_child(Some(&sizer));
                overlay.add_overlay(&wp_pic);
                overlay.add_overlay(&native_da);
                overlay.add_overlay(&icon);
                overlay.add_overlay(&label_da);
                overlay.add_overlay(&press_veil);
                overlay.add_overlay(&drop_veil);
                btn.set_child(Some(&overlay));

                grid.attach(&btn, c as i32, r as i32, 1, 1);
                key_buttons.push(btn);
                key_sizers.push(sizer);
                key_native_canvases.push(native_da);
                key_label_canvases.push(label_da);
                key_label_states.push(label_state);
                key_icons.push(icon);
                key_wallpaper_pics.push(wp_pic);
            }
        }

        let (strip_width, strip_height, _, _) = touch_strip_dimensions(kind, btn_size, spacing);

        // Pre-allocate dial drop-hover & press state cells so touch strip slots and dials stay in sync
        let total_dials = kind.dial_count();
        let dial_drop_hovered: Vec<Rc<Cell<bool>>> = (0..total_dials).map(|_| Rc::new(Cell::new(false))).collect();
        let dial_pressed_states: Vec<Rc<Cell<bool>>> = (0..total_dials).map(|_| Rc::new(Cell::new(false))).collect();
        let dial_highlight_states: Vec<Rc<Cell<bool>>> = (0..total_dials).map(|_| Rc::new(Cell::new(false))).collect();
        let mut touch_drop_veils: Vec<Box> = Vec::new();
        let mut touch_drop_icons: Vec<gtk::Image> = Vec::new();
        *self.key_drag_meta.borrow_mut() = vec![SlotDragMeta::default(); rows * cols];
        *self.dial_drag_meta.borrow_mut() = vec![SlotDragMeta::default(); total_dials];

        // 2a. Stream Deck Plus / Stream Deck Plus XL: Full-Width Touchscreen Capsule
        if kind.has_touchscreen() {
            let dial_count = kind.dial_count().max(1);
            let inner_w = (strip_width - 4).max(40);
            let inner_h = (strip_height - 4).max(36);

            // Row `rows`: Continuous Touchscreen Capsule spanning all `cols` columns
            let touch_overlay = Overlay::new();
            touch_overlay.add_css_class("deck-touchscreen-capsule");
            touch_overlay.set_overflow(gtk::Overflow::Hidden);
            touch_overlay.set_hexpand(false);
            touch_overlay.set_vexpand(false);
            touch_overlay.set_halign(gtk::Align::Center);
            touch_overlay.set_valign(gtk::Align::Center);
            touch_overlay.set_margin_top(6);
            touch_overlay.set_size_request(strip_width, strip_height);

            // Fixed sizer locks touch_overlay to exact inner dimensions regardless of wallpaper resolution
            let touch_sizer = Box::new(Orientation::Vertical, 0);
            touch_sizer.set_size_request(inner_w, inner_h);
            touch_sizer.set_hexpand(false);
            touch_sizer.set_vexpand(false);
            touch_sizer.set_can_target(false);
            touch_overlay.set_child(Some(&touch_sizer));

            let touch_wallpaper_pic = Picture::new();
            touch_wallpaper_pic.set_can_shrink(true);
            touch_wallpaper_pic.set_content_fit(gtk::ContentFit::Cover);
            touch_wallpaper_pic.set_hexpand(true);
            touch_wallpaper_pic.set_vexpand(true);
            touch_wallpaper_pic.set_halign(gtk::Align::Fill);
            touch_wallpaper_pic.set_valign(gtk::Align::Fill);
            touch_wallpaper_pic.set_visible(false);
            touch_wallpaper_pic.set_can_target(false);
            touch_overlay.add_overlay(&touch_wallpaper_pic);

            // Full-width panoramic live frame Picture (for Touch Strip actions like TouchPulse)
            let touch_live_pic = Picture::new();
            touch_live_pic.set_can_shrink(true);
            touch_live_pic.set_content_fit(gtk::ContentFit::Fill);
            touch_live_pic.set_hexpand(true);
            touch_live_pic.set_vexpand(true);
            touch_live_pic.set_halign(gtk::Align::Fill);
            touch_live_pic.set_valign(gtk::Align::Fill);
            touch_live_pic.set_visible(false);
            touch_live_pic.set_can_target(false);
            touch_overlay.add_overlay(&touch_live_pic);

            // Full-width panoramic built-in native Cairo renderer canvas
            let touch_strip_native_da = DrawingArea::new();
            touch_strip_native_da.set_hexpand(true);
            touch_strip_native_da.set_vexpand(true);
            touch_strip_native_da.set_halign(gtk::Align::Fill);
            touch_strip_native_da.set_valign(gtk::Align::Fill);
            touch_strip_native_da.set_visible(false);
            touch_strip_native_da.set_can_target(false);
            {
                let nh_strip = self.native_host.clone();
                let dkey_strip = self.active_device_key.clone();
                touch_strip_native_da.set_draw_func(move |_area, cr, width, height| {
                    if width <= 0 || height <= 0 {
                        return;
                    }
                    if let Some(ref host) = *nh_strip.borrow() {
                        let dkey = dkey_strip.borrow();
                        let _ = host.render_slot_visual(
                            &dkey,
                            "touchscreen",
                            cr,
                            width as f64,
                            height as f64,
                        );
                    }
                });
            }
            touch_overlay.add_overlay(&touch_strip_native_da);

            // Full-width drop target veil shown when hovering a Touch Strip action over the capsule
            let touch_strip_drop_veil = Box::new(Orientation::Horizontal, 8);
            touch_strip_drop_veil.add_css_class("deck-touch-strip-drop-veil");
            touch_strip_drop_veil.set_hexpand(true);
            touch_strip_drop_veil.set_vexpand(true);
            touch_strip_drop_veil.set_halign(gtk::Align::Fill);
            touch_strip_drop_veil.set_valign(gtk::Align::Fill);
            touch_strip_drop_veil.set_visible(false);
            touch_strip_drop_veil.set_can_target(false);
            {
                let inner_hint = Box::new(Orientation::Horizontal, 6);
                inner_hint.set_halign(gtk::Align::Center);
                inner_hint.set_valign(gtk::Align::Center);
                inner_hint.set_hexpand(true);
                inner_hint.set_vexpand(true);
                inner_hint.set_can_target(false);
                let plus_ico = gtk::Image::from_icon_name("list-add-symbolic");
                plus_ico.set_pixel_size(18);
                plus_ico.add_css_class("deck-drop-plus");
                let lbl = Label::new(Some("Drop Touch Strip Action"));
                lbl.add_css_class("deck-touch-strip-drop-label");
                inner_hint.append(&plus_ico);
                inner_hint.append(&lbl);
                touch_strip_drop_veil.append(&inner_hint);
            }

            let touch_capsule = Box::new(Orientation::Horizontal, 0);
            touch_capsule.set_homogeneous(true);
            touch_capsule.set_hexpand(true);
            touch_capsule.set_vexpand(true);

            let mut touch_segments = Vec::new();
            let mut touch_native_canvases = Vec::new();
            let mut touch_labels = Vec::new();
            let mut touch_label_states = Vec::new();
            let mut touch_icons = Vec::new();

            for slot_idx in 0..dial_count {
                let slot_box = Box::new(Orientation::Vertical, 0);
                slot_box.add_css_class("deck-touch-slot");
                slot_box.add_css_class(&format!("deck-touch-slot-{}", slot_idx));
                slot_box.set_overflow(gtk::Overflow::Hidden);
                slot_box.set_hexpand(true);
                slot_box.set_vexpand(true);

                let slot_overlay = Overlay::new();
                slot_overlay.set_overflow(gtk::Overflow::Hidden);
                slot_overlay.set_hexpand(true);
                slot_overlay.set_vexpand(true);

                let slot_sizer = Box::new(Orientation::Vertical, 0);
                slot_sizer.set_hexpand(true);
                slot_sizer.set_vexpand(true);
                slot_sizer.set_can_target(false);

                let slot_icon = Picture::new();
                slot_icon.set_can_shrink(true);
                slot_icon.set_content_fit(gtk::ContentFit::Contain);
                slot_icon.set_hexpand(true);
                slot_icon.set_vexpand(true);
                slot_icon.set_halign(gtk::Align::Fill);
                slot_icon.set_valign(gtk::Align::Fill);
                slot_icon.set_visible(false);
                slot_icon.set_can_target(false);

                let slot_label_state: Rc<RefCell<Option<(crate::models::KeyAppearance, bool)>>> =
                    Rc::new(RefCell::new(None));
                let slot_label = DrawingArea::new();
                slot_label.set_hexpand(true);
                slot_label.set_vexpand(true);
                slot_label.set_halign(gtk::Align::Fill);
                slot_label.set_valign(gtk::Align::Fill);
                slot_label.set_visible(false);
                slot_label.set_can_target(false);
                {
                    let state_draw = slot_label_state.clone();
                    slot_label.set_draw_func(move |_area, cr, width, height| {
                        if width <= 0 || height <= 0 {
                            return;
                        }
                        if let Some((ref app, allow_custom)) = *state_draw.borrow() {
                            crate::core::hardware::draw_key_appearance_labels_filtered(
                                cr,
                                width as f64,
                                height as f64,
                                app,
                                0.0,
                                allow_custom,
                            );
                        }
                    });
                }

                let slot_drop_veil = Box::new(Orientation::Vertical, 0);
                slot_drop_veil.add_css_class("deck-touch-drop-veil");
                slot_drop_veil.set_hexpand(true);
                slot_drop_veil.set_vexpand(true);
                slot_drop_veil.set_visible(false);
                slot_drop_veil.set_can_target(false);

                let slot_drop_plus = gtk::Image::from_icon_name("list-add-symbolic");
                slot_drop_plus.set_pixel_size(20);
                slot_drop_plus.add_css_class("deck-drop-plus");
                slot_drop_plus.set_halign(gtk::Align::Center);
                slot_drop_plus.set_valign(gtk::Align::Center);
                slot_drop_plus.set_hexpand(true);
                slot_drop_plus.set_vexpand(true);
                slot_drop_plus.set_can_target(false);
                slot_drop_veil.append(&slot_drop_plus);

                let slot_native_da = DrawingArea::new();
                slot_native_da.set_hexpand(true);
                slot_native_da.set_vexpand(true);
                slot_native_da.set_halign(gtk::Align::Fill);
                slot_native_da.set_valign(gtk::Align::Fill);
                slot_native_da.set_visible(false);
                slot_native_da.set_can_target(false);
                {
                    let nh_touch = self.native_host.clone();
                    let dkey_touch = self.active_device_key.clone();
                    let slot_name = format!("dial_{slot_idx}");
                    slot_native_da.set_draw_func(move |_area, cr, width, height| {
                        if width <= 0 || height <= 0 {
                            return;
                        }
                        if let Some(ref host) = *nh_touch.borrow() {
                            let dkey = dkey_touch.borrow();
                            let _ = host.render_slot_visual(&dkey, &slot_name, cr, width as f64, height as f64);
                        }
                    });
                }

                slot_overlay.set_child(Some(&slot_sizer));
                slot_overlay.add_overlay(&slot_native_da);
                slot_overlay.add_overlay(&slot_icon);
                slot_overlay.add_overlay(&slot_label);
                slot_overlay.add_overlay(&slot_drop_veil);
                slot_box.append(&slot_overlay);

                // Drag Source on populated Dial Touch Segment: drag to move/swap onto another Dial or Key
                {
                    let drag_src = gtk::DragSource::new();
                    drag_src.set_actions(gtk::gdk::DragAction::MOVE);
                    drag_src.set_propagation_phase(gtk::PropagationPhase::Capture);

                    let meta_prep = self.dial_drag_meta.clone();
                    let d_prep = slot_idx;
                    drag_src.connect_prepare(move |_src, _x, _y| {
                        let has = meta_prep
                            .borrow()
                            .get(d_prep)
                            .map(|m| m.has_action)
                            .unwrap_or(false);
                        if !has {
                            return None;
                        }
                        let payload =
                            encode_slot_move(crate::ui::inspector::InspectorTarget::Dial(d_prep))?;
                        Some(gtk::gdk::ContentProvider::for_value(&payload.to_value()))
                    });

                    let meta_begin = self.dial_drag_meta.clone();
                    let nh_begin = self.native_host.clone();
                    let dev_key_begin = self.active_device_key.clone();
                    let drag_state_begin = self.dragging_source.clone();
                    let drag_caps_begin = self.active_drag_caps.clone();
                    let seg_begin = slot_box.clone();
                    let d_begin = slot_idx;
                    drag_src.connect_drag_begin(move |src, _drag| {
                        let meta = meta_begin
                            .borrow()
                            .get(d_begin)
                            .cloned()
                            .unwrap_or_default();
                        *drag_state_begin.borrow_mut() =
                            Some(crate::ui::inspector::InspectorTarget::Dial(d_begin));
                        drag_caps_begin.set(Some(meta.caps));
                        seg_begin.add_css_class("drag-source");
                        let nh_opt = nh_begin.borrow().clone();
                        let dkey = dev_key_begin.borrow().clone();
                        let slot_name = format!("dial_{d_begin}");
                        if let Some(tex) =
                            create_slot_drag_chip_texture(&dkey, &slot_name, &meta, nh_opt.as_ref())
                        {
                            let paintable: gtk::gdk::Paintable = tex.upcast();
                            src.set_icon(Some(&paintable), 24, 24);
                        }
                    });

                    let drag_state_end = self.dragging_source.clone();
                    let drag_caps_end = self.active_drag_caps.clone();
                    let seg_end = slot_box.clone();
                    drag_src.connect_drag_end(move |_src, _drag, _delete| {
                        *drag_state_end.borrow_mut() = None;
                        drag_caps_end.set(None);
                        seg_end.remove_css_class("drag-source");
                    });

                    let drag_state_cancel = self.dragging_source.clone();
                    let drag_caps_cancel = self.active_drag_caps.clone();
                    let seg_cancel = slot_box.clone();
                    drag_src.connect_drag_cancel(move |_src, _drag, _reason| {
                        *drag_state_cancel.borrow_mut() = None;
                        drag_caps_cancel.set(None);
                        seg_cancel.remove_css_class("drag-source");
                        true
                    });

                    slot_box.add_controller(drag_src);
                }

                // Drag and Drop Target for Sidebar Actions (COPY) & Canvas Move/Swap (MOVE) onto Dial Touch Segment
                let drop_target = gtk::DropTarget::new(
                    glib::Type::STRING,
                    gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE,
                );
                {
                    let drag_caps_acc = self.active_drag_caps.clone();
                    let strip_active_acc = self.touch_strip_active.clone();
                    drop_target.connect_accept(move |_target, _drop| {
                        if strip_active_acc.get() {
                            return false;
                        }
                        if let Some(caps) = drag_caps_acc.get() {
                            if !caps.supports(crate::native_sdk::SlotSurface::Dial) {
                                return false;
                            }
                        }
                        true
                    });
                }
                let veil_enter = slot_drop_veil.clone();
                let icon_enter = slot_drop_plus.clone();
                let dial_hov_enter = dial_drop_hovered.get(slot_idx).cloned();
                let dial_areas_enter = self.dial_draw_areas.clone();
                let drag_state_enter = self.dragging_source.clone();
                let drag_caps_enter = self.active_drag_caps.clone();
                let dial_meta_enter = self.dial_drag_meta.clone();
                let d_slot = slot_idx;
                drop_target.connect_enter(move |_target, _x, _y| {
                    let src = *drag_state_enter.borrow();
                    let dest = crate::ui::inspector::InspectorTarget::Dial(d_slot);
                    let meta_b = dial_meta_enter.borrow();
                    let dest_meta = meta_b.get(d_slot);
                    if !can_accept_drag_on_target(drag_caps_enter.get(), src, dest, dest_meta) {
                        return gtk::gdk::DragAction::empty();
                    }
                    let is_move = src.is_some();
                    if is_move {
                        let occupied = dest_meta.map(|m| m.has_action).unwrap_or(false);
                        icon_enter.set_icon_name(Some(if occupied {
                            "object-flip-horizontal-symbolic"
                        } else {
                            "go-down-symbolic"
                        }));
                    } else {
                        icon_enter.set_icon_name(Some("list-add-symbolic"));
                    }
                    veil_enter.set_visible(true);
                    if let Some(ref cell) = dial_hov_enter {
                        cell.set(true);
                    }
                    if let Some(da) = dial_areas_enter.borrow().get(d_slot) {
                        da.queue_draw();
                    }
                    if is_move {
                        gtk::gdk::DragAction::MOVE
                    } else {
                        gtk::gdk::DragAction::COPY
                    }
                });
                let drag_state_motion = self.dragging_source.clone();
                let drag_caps_motion = self.active_drag_caps.clone();
                let dial_meta_motion = self.dial_drag_meta.clone();
                let d_motion = slot_idx;
                drop_target.connect_motion(move |_target, _x, _y| {
                    let src = *drag_state_motion.borrow();
                    let dest = crate::ui::inspector::InspectorTarget::Dial(d_motion);
                    let meta_b = dial_meta_motion.borrow();
                    if !can_accept_drag_on_target(
                        drag_caps_motion.get(),
                        src,
                        dest,
                        meta_b.get(d_motion),
                    ) {
                        gtk::gdk::DragAction::empty()
                    } else if src.is_some() {
                        gtk::gdk::DragAction::MOVE
                    } else {
                        gtk::gdk::DragAction::COPY
                    }
                });
                let veil_leave = slot_drop_veil.clone();
                let dial_hov_leave = dial_drop_hovered.get(slot_idx).cloned();
                let dial_areas_leave = self.dial_draw_areas.clone();
                drop_target.connect_leave(move |_target| {
                    veil_leave.set_visible(false);
                    if let Some(ref cell) = dial_hov_leave {
                        cell.set(false);
                    }
                    if let Some(da) = dial_areas_leave.borrow().get(d_slot) {
                        da.queue_draw();
                    }
                });
                let dropped_cb = self.on_action_dropped.clone();
                let moved_cb = self.on_slot_moved.clone();
                let drag_state_drop = self.dragging_source.clone();
                let drag_caps_drop = self.active_drag_caps.clone();
                let dial_meta_drop = self.dial_drag_meta.clone();
                let veil_drop = slot_drop_veil.clone();
                let dial_hov_drop = dial_drop_hovered.get(slot_idx).cloned();
                let dial_areas_drop = self.dial_draw_areas.clone();
                drop_target.connect_drop(move |_target, value, _x, _y| {
                    veil_drop.set_visible(false);
                    if let Some(ref cell) = dial_hov_drop {
                        cell.set(false);
                    }
                    if let Some(da) = dial_areas_drop.borrow().get(d_slot) {
                        da.queue_draw();
                    }
                    let cur_caps = drag_caps_drop.get();
                    drag_caps_drop.set(None);
                    if let Ok(json_str) = value.get::<String>() {
                        let dest = crate::ui::inspector::InspectorTarget::Dial(d_slot);
                        if let Some(from_target) = decode_slot_move(&json_str) {
                            *drag_state_drop.borrow_mut() = None;
                            let meta_b = dial_meta_drop.borrow();
                            if !can_accept_drag_on_target(
                                cur_caps,
                                Some(from_target),
                                dest,
                                meta_b.get(d_slot),
                            ) {
                                return false;
                            }
                            drop(meta_b);
                            if let Some(ref cb) = *moved_cb.borrow() {
                                cb(from_target, dest);
                                return true;
                            }
                            return false;
                        }
                        if let Ok(action) = serde_json::from_str::<crate::ui::sidebar::SelectedAction>(&json_str) {
                            if !action.caps.supports(crate::native_sdk::SlotSurface::Dial) {
                                return false;
                            }
                            if let Some(ref cb) = *dropped_cb.borrow() {
                                cb(dest, action);
                                return true;
                            }
                        }
                    }
                    false
                });
                slot_box.add_controller(drop_target);
                self.attach_slot_context_menu(&slot_box, crate::ui::inspector::InspectorTarget::Dial(slot_idx));

                touch_capsule.append(&slot_box);
                touch_segments.push(slot_box);
                touch_native_canvases.push(slot_native_da);
                touch_labels.push(slot_label);
                touch_label_states.push(slot_label_state);
                touch_icons.push(slot_icon);
                touch_drop_veils.push(slot_drop_veil);
                touch_drop_icons.push(slot_drop_plus);
            }

            touch_overlay.add_overlay(&touch_capsule);
            touch_overlay.add_overlay(&touch_strip_drop_veil);

            // Click controller on touch_overlay:
            // Single-click selects Touchscreen panoramic; double-click when Touch Strip action is active sends software Touch Tap!
            let capsule_click = gtk::GestureClick::new();
            let on_capsule_click_ref = self.on_touch_capsule_clicked.clone();
            let on_strip_tap_ref = self.on_touch_strip_tapped.clone();
            let strip_active_click = self.touch_strip_active.clone();
            let overlay_for_click = touch_overlay.clone();
            capsule_click.connect_pressed(move |_g, n_press, x, y| {
                if let Some(ref cb) = *on_capsule_click_ref.borrow() {
                    cb();
                }
                if n_press == 2 && strip_active_click.get() {
                    let w = (overlay_for_click.width() as f64).max(1.0);
                    let h = (overlay_for_click.height() as f64).max(1.0);
                    let nx = (x / w).clamp(0.0, 1.0);
                    let ny = (y / h).clamp(0.0, 1.0);
                    if let Some(ref tcb) = *on_strip_tap_ref.borrow() {
                        tcb(nx, ny);
                    }
                }
            });
            touch_overlay.add_controller(capsule_click);
            self.attach_slot_context_menu(
                &touch_overlay,
                crate::ui::inspector::InspectorTarget::Touchscreen,
            );

            // Drag and Drop Target for Touch Strip Actions dropped onto Touchscreen Panoramic.
            // Uses Capture phase + connect_accept so dragging a Touch Strip action over an existing
            // or empty Touch Strip intercepts cleanly above the per-dial touch segments.
            let touch_drop = gtk::DropTarget::new(glib::Type::STRING, gtk::gdk::DragAction::COPY);
            touch_drop.set_propagation_phase(gtk::PropagationPhase::Capture);
            {
                let drag_caps_touch_acc = self.active_drag_caps.clone();
                let drag_src_touch_acc = self.dragging_source.clone();
                let strip_active_touch_acc = self.touch_strip_active.clone();
                touch_drop.connect_accept(move |_target, _drop| {
                    if drag_src_touch_acc.borrow().is_some() {
                        return false;
                    }
                    let Some(caps) = drag_caps_touch_acc.get() else {
                        return false;
                    };
                    caps.supports(crate::native_sdk::SlotSurface::Touchscreen)
                        && (strip_active_touch_acc.get()
                            || !caps.supports(crate::native_sdk::SlotSurface::Dial))
                });
            }
            let drag_caps_touch_enter = self.active_drag_caps.clone();
            let drag_src_touch_enter = self.dragging_source.clone();
            let strip_veil_enter = touch_strip_drop_veil.clone();
            touch_drop.connect_enter(move |_target, _x, _y| {
                let src = *drag_src_touch_enter.borrow();
                if src.is_some()
                    || !can_accept_drag_on_target(
                        drag_caps_touch_enter.get(),
                        src,
                        crate::ui::inspector::InspectorTarget::Touchscreen,
                        None,
                    )
                {
                    return gtk::gdk::DragAction::empty();
                }
                strip_veil_enter.set_visible(true);
                gtk::gdk::DragAction::COPY
            });
            let drag_caps_touch_motion = self.active_drag_caps.clone();
            let drag_src_touch_motion = self.dragging_source.clone();
            touch_drop.connect_motion(move |_target, _x, _y| {
                let src = *drag_src_touch_motion.borrow();
                if src.is_some()
                    || !can_accept_drag_on_target(
                        drag_caps_touch_motion.get(),
                        src,
                        crate::ui::inspector::InspectorTarget::Touchscreen,
                        None,
                    )
                {
                    gtk::gdk::DragAction::empty()
                } else {
                    gtk::gdk::DragAction::COPY
                }
            });
            let strip_veil_leave = touch_strip_drop_veil.clone();
            touch_drop.connect_leave(move |_target| {
                strip_veil_leave.set_visible(false);
            });
            let dropped_cb_touch = self.on_action_dropped.clone();
            let drag_caps_touch_drop = self.active_drag_caps.clone();
            let strip_veil_drop = touch_strip_drop_veil.clone();
            touch_drop.connect_drop(move |_target, value, _x, _y| {
                strip_veil_drop.set_visible(false);
                drag_caps_touch_drop.set(None);
                if let Ok(json_str) = value.get::<String>() {
                    if let Ok(action) = serde_json::from_str::<crate::ui::sidebar::SelectedAction>(&json_str) {
                        if !action.caps.supports(crate::native_sdk::SlotSurface::Touchscreen) {
                            return false;
                        }
                        if let Some(ref cb) = *dropped_cb_touch.borrow() {
                            cb(crate::ui::inspector::InspectorTarget::Touchscreen, action);
                            return true;
                        }
                    }
                }
                false
            });
            touch_overlay.add_controller(touch_drop);

            grid.attach(&touch_overlay, 0, rows as i32, cols as i32, 1);
            *self.touch_segments.borrow_mut() = touch_segments;
            *self.touch_native_canvases.borrow_mut() = touch_native_canvases;
            *self.touch_labels.borrow_mut() = touch_labels;
            *self.touch_label_states.borrow_mut() = touch_label_states;
            *self.touch_icons.borrow_mut() = touch_icons;
            *self.touch_capsule.borrow_mut() = Some(touch_capsule);
            *self.touch_overlay.borrow_mut() = Some(touch_overlay);
            *self.touch_sizer.borrow_mut() = Some(touch_sizer);
            *self.touch_wallpaper_pic.borrow_mut() = Some(touch_wallpaper_pic);
            *self.touch_live_pic.borrow_mut() = Some(touch_live_pic);
            *self.touch_strip_native_da.borrow_mut() = Some(touch_strip_native_da);
            *self.touch_strip_drop_veil.borrow_mut() = Some(touch_strip_drop_veil);
        }

        // 2b. Stream Deck Plus (4 dials), Stream Deck Plus XL (6 dials), Stream Deck Studio (2 dials):
        // Evenly distributed full-width homogeneous row directly aligned with the touchscreen cards above!
        if kind.has_dials() {
            let dial_count = kind.dial_count();
            let dial_row = if kind.has_touchscreen() {
                (rows + 1) as i32
            } else {
                rows as i32
            };
            let dial_size = (btn_size as f64 * 0.72).clamp(48.0, 68.0) as i32;

            let dials_row_box = Box::new(Orientation::Horizontal, 0);
            dials_row_box.set_homogeneous(true);
            dials_row_box.set_halign(gtk::Align::Center);
            dials_row_box.set_valign(gtk::Align::Center);
            dials_row_box.set_hexpand(false);
            dials_row_box.set_vexpand(false);
            dials_row_box.set_margin_top(6);
            dials_row_box.set_size_request(strip_width, -1);

            let mut dial_draw_areas = Vec::new();

            for dial_idx in 0..dial_count {
                let dial_wrapper = Box::new(Orientation::Vertical, 0);
                dial_wrapper.add_css_class("deck-dial-wrapper");
                dial_wrapper.set_hexpand(true);
                dial_wrapper.set_halign(gtk::Align::Fill);
                dial_wrapper.set_valign(gtk::Align::Center);
                dial_wrapper.set_size_request(-1, dial_size + 12);

                let da = DrawingArea::new();
                da.set_size_request(dial_size, dial_size);
                da.set_content_width(dial_size);
                da.set_content_height(dial_size);
                da.set_halign(gtk::Align::Center);
                da.set_valign(gtk::Align::Center);
                da.set_cursor_from_name(Some("grab"));

                let is_hovered = Rc::new(Cell::new(false));
                let is_drop_hov = dial_drop_hovered
                    .get(dial_idx)
                    .cloned()
                    .unwrap_or_else(|| Rc::new(Cell::new(false)));
                let is_pressed_cell = dial_pressed_states
                    .get(dial_idx)
                    .cloned()
                    .unwrap_or_else(|| Rc::new(Cell::new(false)));
                let is_highlighted_cell = dial_highlight_states
                    .get(dial_idx)
                    .cloned()
                    .unwrap_or_else(|| Rc::new(Cell::new(false)));

                // Drag and Drop Target for Sidebar Actions (COPY) & Canvas Move/Swap (MOVE) onto Rotary Dial
                let dial_drop = gtk::DropTarget::new(
                    glib::Type::STRING,
                    gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE,
                );
                let drop_hov_enter = is_drop_hov.clone();
                let da_drop_enter = da.clone();
                let touch_veil_enter = touch_drop_veils.get(dial_idx).cloned();
                let touch_icon_enter = touch_drop_icons.get(dial_idx).cloned();
                let drag_state_enter = self.dragging_source.clone();
                let drag_caps_enter = self.active_drag_caps.clone();
                let dial_meta_enter = self.dial_drag_meta.clone();
                let strip_active_dial_enter = self.touch_strip_active.clone();
                let d_enter = dial_idx;
                dial_drop.connect_enter(move |_target, _x, _y| {
                    if strip_active_dial_enter.get() {
                        return gtk::gdk::DragAction::empty();
                    }
                    let src = *drag_state_enter.borrow();
                    let dest = crate::ui::inspector::InspectorTarget::Dial(d_enter);
                    let meta_b = dial_meta_enter.borrow();
                    let dest_meta = meta_b.get(d_enter);
                    if !can_accept_drag_on_target(drag_caps_enter.get(), src, dest, dest_meta) {
                        return gtk::gdk::DragAction::empty();
                    }
                    let is_move = src.is_some();
                    if let Some(ref ic) = touch_icon_enter {
                        if is_move {
                            let occupied = dest_meta.map(|m| m.has_action).unwrap_or(false);
                            ic.set_icon_name(Some(if occupied {
                                "object-flip-horizontal-symbolic"
                            } else {
                                "go-down-symbolic"
                            }));
                        } else {
                            ic.set_icon_name(Some("list-add-symbolic"));
                        }
                    }
                    drop_hov_enter.set(true);
                    da_drop_enter.queue_draw();
                    if let Some(ref veil) = touch_veil_enter {
                        veil.set_visible(true);
                    }
                    if is_move {
                        gtk::gdk::DragAction::MOVE
                    } else {
                        gtk::gdk::DragAction::COPY
                    }
                });
                let drag_state_dial_motion = self.dragging_source.clone();
                let drag_caps_dial_motion = self.active_drag_caps.clone();
                let dial_meta_dial_motion = self.dial_drag_meta.clone();
                let strip_active_dial_motion = self.touch_strip_active.clone();
                let d_dial_motion = dial_idx;
                dial_drop.connect_motion(move |_target, _x, _y| {
                    if strip_active_dial_motion.get() {
                        return gtk::gdk::DragAction::empty();
                    }
                    let src = *drag_state_dial_motion.borrow();
                    let dest = crate::ui::inspector::InspectorTarget::Dial(d_dial_motion);
                    let meta_b = dial_meta_dial_motion.borrow();
                    if !can_accept_drag_on_target(
                        drag_caps_dial_motion.get(),
                        src,
                        dest,
                        meta_b.get(d_dial_motion),
                    ) {
                        gtk::gdk::DragAction::empty()
                    } else if src.is_some() {
                        gtk::gdk::DragAction::MOVE
                    } else {
                        gtk::gdk::DragAction::COPY
                    }
                });
                let drop_hov_leave = is_drop_hov.clone();
                let da_drop_leave = da.clone();
                let touch_veil_leave = touch_drop_veils.get(dial_idx).cloned();
                dial_drop.connect_leave(move |_target| {
                    drop_hov_leave.set(false);
                    da_drop_leave.queue_draw();
                    if let Some(ref veil) = touch_veil_leave {
                        veil.set_visible(false);
                    }
                });
                let dropped_cb_dial = self.on_action_dropped.clone();
                let moved_cb_dial = self.on_slot_moved.clone();
                let drag_state_dial_drop = self.dragging_source.clone();
                let drag_caps_dial_drop = self.active_drag_caps.clone();
                let dial_meta_dial_drop = self.dial_drag_meta.clone();
                let drop_hov_done = is_drop_hov.clone();
                let da_drop_done = da.clone();
                let touch_veil_done = touch_drop_veils.get(dial_idx).cloned();
                let strip_active_dial_drop = self.touch_strip_active.clone();
                let d_num = dial_idx;
                dial_drop.connect_drop(move |_target, value, _x, _y| {
                    drop_hov_done.set(false);
                    da_drop_done.queue_draw();
                    if let Some(ref veil) = touch_veil_done {
                        veil.set_visible(false);
                    }
                    if strip_active_dial_drop.get() {
                        return false;
                    }
                    let cur_caps = drag_caps_dial_drop.get();
                    drag_caps_dial_drop.set(None);
                    if let Ok(json_str) = value.get::<String>() {
                        let dest = crate::ui::inspector::InspectorTarget::Dial(d_num);
                        if let Some(from_target) = decode_slot_move(&json_str) {
                            *drag_state_dial_drop.borrow_mut() = None;
                            let meta_b = dial_meta_dial_drop.borrow();
                            if !can_accept_drag_on_target(
                                cur_caps,
                                Some(from_target),
                                dest,
                                meta_b.get(d_num),
                            ) {
                                return false;
                            }
                            drop(meta_b);
                            if let Some(ref cb) = *moved_cb_dial.borrow() {
                                cb(from_target, dest);
                                return true;
                            }
                            return false;
                        }
                        if let Ok(action) = serde_json::from_str::<crate::ui::sidebar::SelectedAction>(&json_str) {
                            if !action.caps.supports(crate::native_sdk::SlotSurface::Dial) {
                                return false;
                            }
                            if let Some(ref cb) = *dropped_cb_dial.borrow() {
                                cb(dest, action);
                                return true;
                            }
                        }
                    }
                    false
                });
                dial_wrapper.add_controller(dial_drop);

                let selected_dial_ref = self.selected_dial_idx.clone();
                let is_hovered_draw = is_hovered.clone();
                let is_drop_draw = is_drop_hov.clone();
                let is_pressed_draw = is_pressed_cell.clone();
                let is_hl_draw = is_highlighted_cell.clone();
                let d_idx = dial_idx;

                crate::ui::theme::register_redraw_on_theme_change(&da);
                da.set_draw_func(move |_area, cr, width, height| {
                    let w = width as f64;
                    let h = height as f64;
                    let cx = w / 2.0;
                    let cy = h / 2.0;
                    let base_r = (w.min(h) / 2.0 - 5.0).max(10.0);
                    let is_sel = selected_dial_ref.borrow().map_or(false, |sel| sel == d_idx);
                    let is_hov = is_hovered_draw.get();
                    let is_drop = is_drop_draw.get();
                    let is_pressed = is_pressed_draw.get();
                    let is_hl = is_hl_draw.get();
                    let r = if is_pressed { base_r * 0.90 } else { base_r };

                    let (acc_r, acc_g, acc_b) = crate::ui::theme::accent_rgba();
                    let (br_r, br_g, br_b) = crate::ui::theme::accent_bright_rgba();
                    let is_midnight = crate::ui::theme::is_midnight();
                    let is_dark = crate::ui::theme::is_dark();

                    // 1. Outer circular glow ring (selection, highlight, drop hover, or physical press)
                    if is_drop {
                        cr.set_source_rgba(acc_r, acc_g, acc_b, 0.48);
                        cr.set_line_width(7.0);
                        cr.arc(cx, cy, r + 2.0, 0.0, 2.0 * std::f64::consts::PI);
                        let _ = cr.stroke();
                    } else if is_pressed {
                        cr.set_source_rgba(br_r, br_g, br_b, 0.55);
                        cr.set_line_width(5.5);
                        cr.arc(cx, cy, r + 2.0, 0.0, 2.0 * std::f64::consts::PI);
                        let _ = cr.stroke();
                    } else if is_hl {
                        cr.set_source_rgba(br_r, br_g, br_b, 0.62);
                        cr.set_line_width(6.5);
                        cr.arc(cx, cy, r + 2.0, 0.0, 2.0 * std::f64::consts::PI);
                        let _ = cr.stroke();
                    } else if is_sel {
                        cr.set_source_rgba(acc_r, acc_g, acc_b, 0.40);
                        cr.set_line_width(6.0);
                        cr.arc(cx, cy, r + 2.0, 0.0, 2.0 * std::f64::consts::PI);
                        let _ = cr.stroke();
                    }

                    // 2. Knob circular body matching active theme (Midnight Dark / System Dark / System Light)
                    let (base_fill_r, base_fill_g, base_fill_b) = if is_midnight {
                        (0.0980, 0.0980, 0.1255) // #191920 Midnight Dark
                    } else if is_dark {
                        (0.180, 0.180, 0.200) // Native Adwaita Dark surface
                    } else {
                        (0.955, 0.955, 0.968) // Native Adwaita Light surface
                    };

                    let (fill_r, fill_g, fill_b) = if is_drop {
                        let mix_t = 0.24;
                        (
                            base_fill_r * (1.0 - mix_t) + acc_r * mix_t,
                            base_fill_g * (1.0 - mix_t) + acc_g * mix_t,
                            base_fill_b * (1.0 - mix_t) + acc_b * mix_t,
                        )
                    } else if is_pressed {
                        if is_dark {
                            (base_fill_r * 0.76, base_fill_g * 0.76, base_fill_b * 0.82)
                        } else {
                            (0.84, 0.84, 0.87)
                        }
                    } else if is_hov && !is_sel {
                        if is_midnight {
                            (0.1294, 0.1294, 0.1725) // #21212c on hover
                        } else if is_dark {
                            (0.225, 0.225, 0.250)
                        } else {
                            (0.90, 0.90, 0.925)
                        }
                    } else {
                        (base_fill_r, base_fill_g, base_fill_b)
                    };
                    cr.set_source_rgb(fill_r, fill_g, fill_b);
                    cr.arc(cx, cy, r, 0.0, 2.0 * std::f64::consts::PI);
                    let _ = cr.fill();

                    // Inner push-in depth ring when pressed
                    if is_pressed {
                        cr.set_source_rgba(0.0, 0.0, 0.0, if is_dark { 0.45 } else { 0.18 });
                        cr.set_line_width(3.0);
                        cr.arc(cx, cy, (r - 2.0).max(4.0), 0.0, 2.0 * std::f64::consts::PI);
                        let _ = cr.stroke();
                    }

                    // 3. Knob circular rim
                    if is_drop || is_pressed || is_hl {
                        cr.set_source_rgba(br_r, br_g, br_b, 1.0);
                        cr.set_line_width(2.5);
                    } else if is_sel {
                        cr.set_source_rgba(acc_r, acc_g, acc_b, 0.95);
                        cr.set_line_width(2.0);
                    } else if is_hov {
                        cr.set_source_rgba(acc_r, acc_g, acc_b, 0.50);
                        cr.set_line_width(2.0);
                    } else if is_dark {
                        cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
                        cr.set_line_width(2.0);
                    } else {
                        cr.set_source_rgba(0.0, 0.0, 0.05, 0.14);
                        cr.set_line_width(2.0);
                    }
                    cr.arc(cx, cy, r, 0.0, 2.0 * std::f64::consts::PI);
                    let _ = cr.stroke();

                    // 4. Clean centered '+' drop glyph inside circular dial on drag-over
                    if is_drop {
                        let arm = (r * 0.34).clamp(6.0, 10.0);
                        if is_dark {
                            cr.set_source_rgba(0.96, 0.96, 1.0, 0.96);
                        } else {
                            cr.set_source_rgba(acc_r, acc_g, acc_b, 0.95);
                        }
                        cr.set_line_width(2.2);
                        cr.set_line_cap(cairo::LineCap::Round);
                        cr.move_to(cx - arm, cy);
                        cr.line_to(cx + arm, cy);
                        cr.move_to(cx, cy - arm);
                        cr.line_to(cx, cy + arm);
                        let _ = cr.stroke();
                    }
                });

                // Hover Controller
                let motion = gtk::EventControllerMotion::new();
                let is_hov_enter = is_hovered.clone();
                let da_hov_enter = da.clone();
                motion.connect_enter(move |_m, _x, _y| {
                    is_hov_enter.set(true);
                    da_hov_enter.set_cursor_from_name(Some("grab"));
                    da_hov_enter.queue_draw();
                });
                let is_hov_leave = is_hovered.clone();
                let da_hov_leave = da.clone();
                motion.connect_leave(move |_m| {
                    is_hov_leave.set(false);
                    da_hov_leave.queue_draw();
                });
                da.add_controller(motion);

                // Click Controller (Single-click selects Dial; Double-click triggers Dial Press!)
                let click = gtk::GestureClick::new();
                let dial_selected_click = self.selected_dial_idx.clone();
                let on_click_ref = self.on_dial_clicked.clone();
                let on_press_ref = self.on_dial_pressed.clone();
                let da_click = da.clone();
                click.connect_pressed(move |_g, n_press, _x, _y| {
                    *dial_selected_click.borrow_mut() = Some(d_idx);
                    da_click.queue_draw();
                    if let Some(ref cb) = *on_click_ref.borrow() {
                        cb(d_idx);
                    }
                    if n_press == 2 {
                        if let Some(ref pcb) = *on_press_ref.borrow() {
                            pcb(d_idx);
                        }
                    }
                });
                da.add_controller(click);
                self.attach_slot_context_menu(&da, crate::ui::inspector::InspectorTarget::Dial(d_idx));

                // Mouse Drag Gesture (Rotates Dial)
                let drag = gtk::GestureDrag::new();
                let start_pos_cell = Rc::new(Cell::new((0.0f64, 0.0f64)));
                let last_pos_cell = Rc::new(Cell::new((0.0f64, 0.0f64)));
                let da_drag_begin = da.clone();
                let dial_selected_drag = self.selected_dial_idx.clone();
                let on_click_drag = self.on_dial_clicked.clone();
                let start_pos_begin = start_pos_cell.clone();
                let last_pos_begin = last_pos_cell.clone();

                drag.connect_drag_begin(move |_g, start_x, start_y| {
                    da_drag_begin.set_cursor_from_name(Some("grabbing"));
                    *dial_selected_drag.borrow_mut() = Some(d_idx);
                    da_drag_begin.queue_draw();
                    if let Some(ref cb) = *on_click_drag.borrow() {
                        cb(d_idx);
                    }
                    start_pos_begin.set((start_x, start_y));
                    last_pos_begin.set((start_x, start_y));
                });

                let start_pos_update = start_pos_cell.clone();
                let last_pos_update = last_pos_cell.clone();
                let da_drag_update = da.clone();
                let accum_update = Rc::new(Cell::new(0.0f64));
                let rotate_cb_update = self.on_dial_rotate.clone();

                drag.connect_drag_update(move |_g, offset_x, offset_y| {
                    let (start_x, start_y) = start_pos_update.get();
                    let cur_x = start_x + offset_x;
                    let cur_y = start_y + offset_y;
                    let (prev_x, prev_y) = last_pos_update.get();
                    last_pos_update.set((cur_x, cur_y));

                    let w = da_drag_update.width() as f64;
                    let h = da_drag_update.height() as f64;
                    let cx = w / 2.0;
                    let cy = h / 2.0;

                    let cur_polar = (cur_y - cy).atan2(cur_x - cx);
                    let prev_polar = (prev_y - cy).atan2(prev_x - cx);
                    let mut polar_delta = cur_polar - prev_polar;
                    while polar_delta > std::f64::consts::PI { polar_delta -= 2.0 * std::f64::consts::PI; }
                    while polar_delta < -std::f64::consts::PI { polar_delta += 2.0 * std::f64::consts::PI; }

                    // Linear drag: dragging up/right rotates clockwise, down/left counter-clockwise
                    let linear_delta = (-(cur_y - prev_y) * 0.04) + ((cur_x - prev_x) * 0.02);

                    let dist = ((cur_x - cx).powi(2) + (cur_y - cy).powi(2)).sqrt();
                    let delta = if dist >= 12.0 && polar_delta.abs() > 0.005 && polar_delta.abs() < 1.2 {
                        polar_delta
                    } else {
                        linear_delta
                    };

                    // Step threshold: approx 15 degrees (~0.2618 rad) per rotary step
                    let step_rad = std::f64::consts::PI / 12.0;
                    let acc = accum_update.get() + delta;
                    if acc.abs() >= step_rad {
                        let steps = (acc / step_rad).trunc() as i32;
                        accum_update.set(acc - (steps as f64 * step_rad));
                        if let Some(ref cb) = *rotate_cb_update.borrow() {
                            cb(d_idx, steps);
                        }
                    }
                });

                let da_drag_end = da.clone();
                drag.connect_drag_end(move |_g, _offset_x, _offset_y| {
                    da_drag_end.set_cursor_from_name(Some("grab"));
                });
                da.add_controller(drag);

                // Mouse Scroll Wheel Controller
                let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
                let rotate_cb_scroll = self.on_dial_rotate.clone();

                scroll.connect_scroll(move |_c, _dx, dy| {
                    let step = if dy < 0.0 { 1 } else { -1 };
                    if let Some(ref cb) = *rotate_cb_scroll.borrow() {
                        cb(d_idx, step);
                    }
                    glib::Propagation::Stop
                });
                da.add_controller(scroll);

                dial_wrapper.append(&da);
                dials_row_box.append(&dial_wrapper);
                dial_draw_areas.push(da);
            }
            grid.attach(&dials_row_box, 0, dial_row, cols as i32, 1);
            *self.dials_row_box.borrow_mut() = Some(dials_row_box);
            *self.dial_draw_areas.borrow_mut() = dial_draw_areas;
        }

        // 2c. Stream Deck Neo: Info Bar LCD + Left/Right Touch Points
        if kind.has_info_screen() {
            let neo_bar_box = Box::new(Orientation::Horizontal, 16);
            neo_bar_box.set_halign(gtk::Align::Center);
            neo_bar_box.set_valign(gtk::Align::Center);
            neo_bar_box.set_margin_top(8);

            let left_dot = Label::new(Some("◀"));
            left_dot.add_css_class("dim-label");

            let info_capsule = Box::new(Orientation::Horizontal, 0);
            info_capsule.add_css_class("deck-touchscreen-capsule");
            info_capsule.set_size_request(180, 38);
            info_capsule.set_halign(gtk::Align::Center);
            info_capsule.set_valign(gtk::Align::Center);

            let info_lbl = Label::new(Some("Page 1 / 1"));
            info_lbl.add_css_class("deck-touch-slot-label");
            info_lbl.set_hexpand(true);
            info_lbl.set_halign(gtk::Align::Center);
            info_lbl.set_valign(gtk::Align::Center);
            info_capsule.append(&info_lbl);

            let right_dot = Label::new(Some("▶"));
            right_dot.add_css_class("dim-label");

            neo_bar_box.append(&left_dot);
            neo_bar_box.append(&info_capsule);
            neo_bar_box.append(&right_dot);
            grid.attach(&neo_bar_box, 0, rows as i32, cols as i32, 1);
            *self.neo_info_label.borrow_mut() = Some(info_lbl);
        }

        self.hardware_area.append(&grid);
        *self.grid.borrow_mut() = Some(grid);
        *self.key_buttons.borrow_mut() = key_buttons;
        *self.key_sizers.borrow_mut() = key_sizers;
        *self.key_native_canvases.borrow_mut() = key_native_canvases;
        *self.key_label_canvases.borrow_mut() = key_label_canvases;
        *self.key_label_states.borrow_mut() = key_label_states;
        *self.key_icons.borrow_mut() = key_icons;
        *self.key_wallpaper_pics.borrow_mut() = key_wallpaper_pics;
        *self.dial_drop_hovered.borrow_mut() = dial_drop_hovered;
        *self.dial_pressed_states.borrow_mut() = dial_pressed_states;
        *self.dial_highlight_states.borrow_mut() = dial_highlight_states;
    }

    pub fn set_touch_strip_tap_callback<F: Fn(f64, f64) + 'static>(&self, f: F) {
        *self.on_touch_strip_tapped.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    /// Highlights a specific set of rotary dials (e.g., when expanding Section A/B/C in a Touch Strip plugin).
    pub fn set_highlighted_dials(&self, dials: &[usize]) {
        let states = self.dial_highlight_states.borrow();
        let das = self.dial_draw_areas.borrow();
        for (i, cell) in states.iter().enumerate() {
            let want = dials.contains(&i);
            if cell.get() != want {
                cell.set(want);
                if let Some(da) = das.get(i) {
                    da.queue_draw();
                }
            }
        }
    }

    pub fn set_dial_rotate_callback<F: Fn(usize, i32) + 'static>(&self, f: F) {
        *self.on_dial_rotate.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    pub fn set_dial_click_callback<F: Fn(usize) + 'static>(&self, f: F) {
        *self.on_dial_clicked.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    pub fn set_dial_press_callback<F: Fn(usize) + 'static>(&self, f: F) {
        *self.on_dial_pressed.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    /// Proportionally scales the hardware canvas to fit within both `available_w` (when > 0) and `available_h`.
    fn apply_scale_geometry(&self, kind: DeviceKind, target_size: i32) {
        let target_h = if kind == DeviceKind::StreamDeckStudio {
            (target_size as f64 * 1.45) as i32
        } else {
            target_size
        };

        let spacing = match kind {
            DeviceKind::StreamDeckStudio => (target_size as f64 * 0.12).clamp(4.0, 8.0) as u32,
            DeviceKind::StreamDeckPlusXL => (target_size as f64 * 0.13).clamp(6.0, 12.0) as u32,
            _ => (target_size as f64 * 0.14).clamp(8.0, 16.0) as u32,
        };
        if let Some(ref g) = *self.grid.borrow() {
            g.set_row_spacing(spacing);
            g.set_column_spacing(spacing);
        }

        let inner_btn_w = (target_size - 4).max(20);
        let inner_btn_h = (target_h - 4).max(20);
        for btn in self.key_buttons.borrow().iter() {
            btn.set_size_request(target_size, target_h);
        }
        for sizer in self.key_sizers.borrow().iter() {
            sizer.set_size_request(inner_btn_w, inner_btn_h);
        }
        for da in self.key_label_canvases.borrow().iter() {
            da.queue_draw();
        }

        let (strip_w, strip_h, _, _) = touch_strip_dimensions(kind, target_size, spacing);
        let inner_w = (strip_w - 4).max(40);
        let inner_h = (strip_h - 4).max(36);
        if let Some(ref to) = *self.touch_overlay.borrow() {
            to.set_size_request(strip_w, strip_h);
        }
        if let Some(ref ts) = *self.touch_sizer.borrow() {
            ts.set_size_request(inner_w, inner_h);
        }
        if let Some(ref db) = *self.dials_row_box.borrow() {
            db.set_size_request(strip_w, -1);
        }

        let dial_size = (target_size as f64 * 0.72).clamp(48.0, 76.0) as i32;
        for da in self.dial_draw_areas.borrow().iter() {
            da.set_size_request(dial_size, dial_size);
            da.set_content_width(dial_size);
            da.set_content_height(dial_size);
            da.queue_draw();
        }
    }

    /// Prevents horizontal overflow when both Left and Right docks are open alongside wide decks (XL / + XL / Studio).
    /// Returns `true` if the button size actually changed (allowing callers to skip redundant page re-renders).
    pub fn update_scale_in_bounds(&self, available_w: i32, available_h: i32) -> bool {
        let kind = *self.current_kind.borrow();
        let (rows, cols) = kind.grid_dimensions();
        let (mut target_size, min_sz) = compute_target_button_size(kind, available_w, available_h);
        let prev_size = self.current_btn_size.get();
        if target_size == prev_size {
            return false;
        }

        self.apply_scale_geometry(kind, target_size);

        // Verify against GTK's true measured minimum size (including CSS padding, borders,
        // page bar, and touch strip) so scaling up can NEVER exceed `(available_w, available_h)`
        // and force the compositor (e.g. KWin) to widen or heighten the outer window.
        if target_size > min_sz && available_w > 120 && available_h > 120 {
            let cols_i = cols.max(1) as i32;
            let rows_i = rows.max(1) as i32;
            for _ in 0..4 {
                let (min_w, _, _, _) = self.container.measure(gtk::Orientation::Horizontal, -1);
                let (min_h, _, _, _) = self.container.measure(gtk::Orientation::Vertical, -1);
                if min_w <= available_w && min_h <= available_h {
                    break;
                }
                let step_w = if min_w > available_w {
                    ((min_w - available_w + cols_i - 1) / cols_i).max(1)
                } else {
                    0
                };
                let step_h = if min_h > available_h {
                    ((min_h - available_h + rows_i - 1) / rows_i).max(1)
                } else {
                    0
                };
                let next_size = (target_size - step_w.max(step_h)).max(min_sz);
                if next_size == target_size {
                    break;
                }
                target_size = next_size;
                self.apply_scale_geometry(kind, target_size);
            }
        }

        self.current_btn_size.set(target_size);
        target_size != prev_size
    }

    pub fn set_touch_capsule_click_callback<F: Fn() + 'static>(&self, f: F) {
        *self.on_touch_capsule_clicked.borrow_mut() = Some(std::boxed::Box::new(f));
    }

    pub fn select_key(&self, index: usize) {
        let keys = self.key_buttons.borrow();
        for (i, btn) in keys.iter().enumerate() {
            if i == index {
                btn.add_css_class("selected");
            } else {
                btn.remove_css_class("selected");
            }
        }
        for seg in self.touch_segments.borrow().iter() {
            seg.remove_css_class("selected");
        }
        if let Some(ref tc) = *self.touch_capsule.borrow() {
            tc.remove_css_class("selected");
        }
        if let Some(ref to) = *self.touch_overlay.borrow() {
            to.remove_css_class("selected");
        }
        *self.selected_dial_idx.borrow_mut() = None;
        for da in self.dial_draw_areas.borrow().iter() {
            da.queue_draw();
        }
        *self.selected_idx.borrow_mut() = Some(index);
    }

    pub fn set_key_pressed(&self, index: usize, is_pressed: bool) {
        const MIN_VISUAL_PRESS_MS: u64 = 95;
        let keys = self.key_buttons.borrow();
        let Some(btn) = keys.get(index).cloned() else {
            return;
        };
        drop(keys);

        if is_pressed {
            if let Some(old) = self.key_release_timers.borrow_mut().remove(&index) {
                old.remove();
            }
            self.key_pressed_since.borrow_mut().insert(index, std::time::Instant::now());
            btn.add_css_class("pressed");
        } else {
            let elapsed_ms = self
                .key_pressed_since
                .borrow()
                .get(&index)
                .map(|t| t.elapsed().as_millis() as u64)
                .unwrap_or(MIN_VISUAL_PRESS_MS);

            if elapsed_ms >= MIN_VISUAL_PRESS_MS {
                if let Some(old) = self.key_release_timers.borrow_mut().remove(&index) {
                    old.remove();
                }
                btn.remove_css_class("pressed");
            } else {
                let remaining = MIN_VISUAL_PRESS_MS - elapsed_ms;
                let timers = self.key_release_timers.clone();
                let btn_rel = btn.clone();
                if let Some(old) = timers.borrow_mut().remove(&index) {
                    old.remove();
                }
                let timers_inner = timers.clone();
                let src = glib::timeout_add_local_once(
                    std::time::Duration::from_millis(remaining),
                    move || {
                        timers_inner.borrow_mut().remove(&index);
                        btn_rel.remove_css_class("pressed");
                    },
                );
                timers.borrow_mut().insert(index, src);
            }
        }
    }

    pub fn pulse_key_press(&self, index: usize, duration_ms: u64) {
        self.set_key_pressed(index, true);
        let keys = self.key_buttons.borrow();
        let Some(btn) = keys.get(index).cloned() else {
            return;
        };
        drop(keys);
        let timers = self.key_release_timers.clone();
        if let Some(old) = timers.borrow_mut().remove(&index) {
            old.remove();
        }
        let timers_inner = timers.clone();
        let src = glib::timeout_add_local_once(
            std::time::Duration::from_millis(duration_ms.max(90)),
            move || {
                timers_inner.borrow_mut().remove(&index);
                btn.remove_css_class("pressed");
            },
        );
        timers.borrow_mut().insert(index, src);
    }

    pub fn set_dial_pressed(&self, dial_idx: usize, is_pressed: bool) {
        const MIN_VISUAL_PRESS_MS: u64 = 95;
        let state_opt = self.dial_pressed_states.borrow().get(dial_idx).cloned();
        let da_opt = self.dial_draw_areas.borrow().get(dial_idx).cloned();
        let (Some(state), Some(da)) = (state_opt, da_opt) else {
            return;
        };

        if is_pressed {
            if let Some(old) = self.dial_release_timers.borrow_mut().remove(&dial_idx) {
                old.remove();
            }
            self.dial_pressed_since.borrow_mut().insert(dial_idx, std::time::Instant::now());
            state.set(true);
            da.queue_draw();
        } else {
            let elapsed_ms = self
                .dial_pressed_since
                .borrow()
                .get(&dial_idx)
                .map(|t| t.elapsed().as_millis() as u64)
                .unwrap_or(MIN_VISUAL_PRESS_MS);

            if elapsed_ms >= MIN_VISUAL_PRESS_MS {
                if let Some(old) = self.dial_release_timers.borrow_mut().remove(&dial_idx) {
                    old.remove();
                }
                state.set(false);
                da.queue_draw();
            } else {
                let remaining = MIN_VISUAL_PRESS_MS - elapsed_ms;
                let timers = self.dial_release_timers.clone();
                if let Some(old) = timers.borrow_mut().remove(&dial_idx) {
                    old.remove();
                }
                let timers_inner = timers.clone();
                let src = glib::timeout_add_local_once(
                    std::time::Duration::from_millis(remaining),
                    move || {
                        timers_inner.borrow_mut().remove(&dial_idx);
                        state.set(false);
                        da.queue_draw();
                    },
                );
                timers.borrow_mut().insert(dial_idx, src);
            }
        }
    }

    pub fn pulse_dial_press(&self, dial_idx: usize, duration_ms: u64) {
        self.set_dial_pressed(dial_idx, true);
        let state_opt = self.dial_pressed_states.borrow().get(dial_idx).cloned();
        let da_opt = self.dial_draw_areas.borrow().get(dial_idx).cloned();
        let (Some(state), Some(da)) = (state_opt, da_opt) else {
            return;
        };
        let timers = self.dial_release_timers.clone();
        if let Some(old) = timers.borrow_mut().remove(&dial_idx) {
            old.remove();
        }
        let timers_inner = timers.clone();
        let src = glib::timeout_add_local_once(
            std::time::Duration::from_millis(duration_ms.max(90)),
            move || {
                timers_inner.borrow_mut().remove(&dial_idx);
                state.set(false);
                da.queue_draw();
            },
        );
        timers.borrow_mut().insert(dial_idx, src);
    }

    /// Highlights Dial `dial_idx` cleanly (without drawing a selection box over the touch strip,
    /// matching StreamController's clean dial-only highlight)
    pub fn select_dial_and_touch(&self, dial_idx: usize) {
        // Clear key selection
        for btn in self.key_buttons.borrow().iter() {
            btn.remove_css_class("selected");
        }
        *self.selected_idx.borrow_mut() = None;

        if let Some(ref tc) = *self.touch_capsule.borrow() {
            tc.remove_css_class("selected");
        }
        if let Some(ref to) = *self.touch_overlay.borrow() {
            to.remove_css_class("selected");
        }

        // Keep touch strip segments unhighlighted so the dial card renders cleanly edge-to-edge
        for seg in self.touch_segments.borrow().iter() {
            seg.remove_css_class("selected");
        }

        // Highlight Rotary Dial ring only
        *self.selected_dial_idx.borrow_mut() = Some(dial_idx);
        for da in self.dial_draw_areas.borrow().iter() {
            da.queue_draw();
        }
    }

    /// Highlights the entire Touchscreen as one unified Panoramic Button
    pub fn select_touchscreen_panoramic(&self) {
        for btn in self.key_buttons.borrow().iter() {
            btn.remove_css_class("selected");
        }
        *self.selected_idx.borrow_mut() = None;

        for seg in self.touch_segments.borrow().iter() {
            seg.remove_css_class("selected");
        }

        *self.selected_dial_idx.borrow_mut() = None;
        for da in self.dial_draw_areas.borrow().iter() {
            da.queue_draw();
        }

        if let Some(ref tc) = *self.touch_capsule.borrow() {
            tc.add_css_class("selected");
        }
        if let Some(ref to) = *self.touch_overlay.borrow() {
            to.add_css_class("selected");
        }
    }

    /// Renders profile page data and dynamically rebuilds the animated page pill chips
    pub fn render_profile_page(&self, profile: &Profile) {
        let total_pages = profile.active_pages_len();
        let cur_idx = profile.active_page_idx();
        let in_folder = profile.is_in_folder();

        // Automatically exit persistent Rearrange Mode when switching device, profile, or folder context
        {
            let active_dkey = self.active_device_key.borrow();
            let folder_ids: Vec<&str> = profile.folder_stack.iter().map(|(id, _)| id.as_str()).collect();
            let ctx_key = format!("{}|{}|{:?}", *active_dkey, profile.id, folder_ids);
            let mut prev_ctx = self.last_rearrange_context_key.borrow_mut();
            if *prev_ctx != ctx_key {
                if !prev_ctx.is_empty() && self.page_rearrange_mode.get() {
                    self.page_rearrange_mode.set(false);
                }
                *prev_ctx = ctx_key;
            }
        }

        // Incrementally update dynamic circular page chips [ (1) ] [ 2 ] [ 3 ] ...
        // Each chip sits inside a `.page-chip-slot` wrapper so horizontal push-aside slides and
        // inner `.page-chip` jiggle animations compose smoothly without CSS transform conflicts.
        if self.page_chips.borrow().len() != total_pages {
            while let Some(child) = self.page_chips_box.first_child() {
                self.page_chips_box.remove(&child);
            }
            self.page_chip_slots.borrow_mut().clear();
            self.page_chips.borrow_mut().clear();

            for i in 0..total_pages {
                let slot = Box::new(Orientation::Horizontal, 0);
                slot.add_css_class("page-chip-slot");

                let chip = Button::with_label(&format!("{}", i + 1));
                chip.add_css_class("page-chip");

                let cb_ref = self.on_page_selected.clone();
                chip.connect_clicked(move |_| {
                    if let Some(ref cb) = *cb_ref.borrow() {
                        cb(i);
                    }
                });
                self.attach_page_context_menu(&chip, i);
                self.attach_page_chip_dnd(&chip, i);

                slot.append(&chip);
                self.page_chips_box.append(&slot);
                self.page_chip_slots.borrow_mut().push(slot);
                self.page_chips.borrow_mut().push(chip);
            }
        }

        let is_dragging_page = self.dragging_page_idx.get().is_some();
        for (i, chip) in self.page_chips.borrow().iter().enumerate() {
            if !is_dragging_page {
                chip.set_label(&format!("{}", i + 1));
            }
            let active = i == cur_idx;
            if active {
                chip.add_css_class("active");
            } else {
                chip.remove_css_class("active");
            }
            let page_name = profile.active_page_display_name(i);
            chip.set_tooltip_text(Some(&page_name));
        }
        self.sync_page_rearrange_visuals();

        let can_add_page = total_pages < 10;
        self.add_page_btn.set_sensitive(can_add_page);
        if total_pages >= 10 {
            self.add_page_btn
                .set_tooltip_text(Some("Maximum of 10 pages reached"));
        } else if in_folder {
            self.add_page_btn
                .set_tooltip_text(Some("Add New Folder Page (Max 10)"));
        } else {
            self.add_page_btn
                .set_tooltip_text(Some("Add New Page (Max 10)"));
        }

        // Update Folder Breadcrumb Bar when inside a Folder while keeping the Page Pill visible
        // so users can create, switch, and manage pages inside Folders (up to 10 pages).
        if in_folder {
            self.folder_breadcrumb_label.set_text(&profile.folder_breadcrumb());
            self.folder_bar_box.set_visible(true);
        } else {
            self.folder_bar_box.set_visible(false);
        }
        match profile.active_page_visible_title(cur_idx) {
            Some(custom_name) => {
                self.page_title_label.set_text(&custom_name);
                self.page_title_label.set_visible(true);
            }
            None => {
                self.page_title_label.set_text("");
                self.page_title_label.set_visible(false);
            }
        }
        self.page_pill_box.set_visible(true);

        let cur_default = format!("Page {}", cur_idx + 1);
        let cur_display_name = profile.active_page_display_name(cur_idx);
        if let Some(ref neo_lbl) = *self.neo_info_label.borrow() {
            if cur_display_name == cur_default {
                neo_lbl.set_text(&format!("Page {} / {}", cur_idx + 1, total_pages.max(1)));
            } else {
                neo_lbl.set_text(&format!(
                    "{} ({}/{})",
                    cur_display_name,
                    cur_idx + 1,
                    total_pages.max(1)
                ));
            }
        }

        let mut css = String::new();
        if let Some(page) = profile.current_page() {
            let keys = self.key_buttons.borrow();
            let native_canvases = self.key_native_canvases.borrow();
            let label_canvases = self.key_label_canvases.borrow();
            let label_states = self.key_label_states.borrow();
            let icons = self.key_icons.borrow();
            let native_host_opt = self.native_host.borrow().clone();
            let mut key_meta = self.key_drag_meta.borrow_mut();
            if key_meta.len() != keys.len() {
                key_meta.resize(keys.len(), SlotDragMeta::default());
            }
            let mut key_sigs = self.key_visual_sigs.borrow_mut();
            if key_sigs.len() != keys.len() {
                key_sigs.resize(keys.len(), None);
            }
            let mut key_guards = self.key_live_guards.borrow_mut();
            if key_guards.len() != keys.len() {
                key_guards.resize(keys.len(), None);
            }
            let active_dkey = self.active_device_key.borrow().clone();
            let folder_ids: Vec<&str> = profile.folder_stack.iter().map(|(id, _)| id.as_str()).collect();
            let page_key = format!("{}|{}|{}|{:?}", active_dkey, profile.id, cur_idx, folder_ids);
            let same_page = {
                let mut prev = self.last_rendered_page_key.borrow_mut();
                let is_same = *prev == page_key;
                if !is_same {
                    *prev = page_key;
                }
                is_same
            };

            // 1. Primary LCD Keys
            for (idx, _btn) in keys.iter().enumerate() {
                if let Some(action) = page.keys.get(&idx) {
                    let app = action.active_appearance();
                    let is_native_meta = native_host_opt
                        .as_ref()
                        .map(|h| h.is_native_plugin(&action.plugin_id))
                        .unwrap_or(false);
                    let action_caps = native_host_opt
                        .as_ref()
                        .map(|h| h.action_caps(&action.plugin_id, &action.action_id))
                        .unwrap_or_default();
                    key_meta[idx] = SlotDragMeta {
                        has_action: true,
                        icon_path: app.icon_path.clone(),
                        icon_name: action.parameters.get("icon_name").cloned(),
                        is_native: is_native_meta,
                        caps: action_caps,
                    };

                    let title_editable = native_host_opt
                        .as_ref()
                        .map(|h| {
                            h.is_title_editable(
                                &action.plugin_id,
                                &action.action_id,
                                crate::native_sdk::SlotSurface::Key,
                            )
                        })
                        .unwrap_or(true);

                    let allow_any_labels = title_editable || app.has_plugin_labels();
                    let to_visual = |pos: TextVerticalAlign| -> SingleLabelVisual {
                        if !allow_any_labels {
                            return SingleLabelVisual::default();
                        }
                        let slot = app.resolved_slot(pos);
                        if slot.is_drawn() {
                            SingleLabelVisual {
                                text: slot.text,
                                font_family: slot.font_family,
                                font_size: slot.font_size,
                                text_color: slot.text_color,
                            }
                        } else {
                            SingleLabelVisual::default()
                        }
                    };
                    let new_top = to_visual(TextVerticalAlign::Top);
                    let new_center = to_visual(TextVerticalAlign::Center);
                    let new_bottom = to_visual(TextVerticalAlign::Bottom);

                    let mut label_dirty = false;
                    if let Some(st_rc) = label_states.get(idx) {
                        let mut st = st_rc.borrow_mut();
                        let text_or_metrics_changed = st.top.text != new_top.text
                            || st.top.font_family != new_top.font_family
                            || st.top.font_size != new_top.font_size
                            || st.center.text != new_center.text
                            || st.center.font_family != new_center.font_family
                            || st.center.font_size != new_center.font_size
                            || st.bottom.text != new_bottom.text
                            || st.bottom.font_family != new_bottom.font_family
                            || st.bottom.font_size != new_bottom.font_size;
                        let color_changed = st.top.text_color != new_top.text_color
                            || st.center.text_color != new_center.text_color
                            || st.bottom.text_color != new_bottom.text_color;
                        if text_or_metrics_changed || color_changed {
                            st.top = new_top;
                            st.center = new_center;
                            st.bottom = new_bottom;
                            if text_or_metrics_changed {
                                st.marquee_start = std::time::Instant::now();
                            }
                            label_dirty = true;
                        }
                    }
                    if label_dirty {
                        if let Some(da) = label_canvases.get(idx) {
                            da.queue_draw();
                        }
                    }

                    // Check if this key is backed by a Ballista-native Rust action with custom Cairo artwork
                    let has_custom_path = app
                        .icon_path
                        .as_deref()
                        .filter(|p| !p.is_empty() && std::path::Path::new(p).exists())
                        .is_some();
                    let is_native_action = native_host_opt
                        .as_ref()
                        .map(|h| h.is_native_plugin(&action.plugin_id) && h.has_slot(&active_dkey, &format!("key_{idx}")))
                        .unwrap_or(false);
                    let show_native_canvas = is_native_action && !has_custom_path;

                    if let Some(nda) = native_canvases.get(idx) {
                        nda.set_visible(show_native_canvas);
                        if show_native_canvas {
                            nda.queue_draw();
                        }
                    }

                    if let Some(icon) = icons.get(idx) {
                        if show_native_canvas {
                            key_guards[idx] = None;
                            if key_sigs[idx].as_deref() != Some("native") {
                                if let Some(src) = self.active_ui_animations.borrow_mut().remove(&idx) {
                                    src.remove();
                                }
                                icon.set_visible(false);
                                key_sigs[idx] = Some("native".to_string());
                            }
                        } else {
                            let btn_sz = (self.current_btn_size.get() - 4).max(20) as f64;
                            let scale_pct = (app.icon_scale.clamp(20, 100) as f64) / 100.0;
                            let icon_sz = ((btn_sz * scale_pct) as i32).max(12);
                            let pad = if app.icon_scale < 100 {
                                ((btn_sz * (1.0 - scale_pct)) / 2.0).round() as i32
                            } else {
                                0
                            };

                            let mut icon_path = app.icon_path.as_deref();
                            let icon_name = action.parameters.get("icon_name").map(|s| s.as_str())
                                .or_else(|| match action.action_id.as_str() {
                                    "system.hotkey" => Some("input-keyboard-symbolic"),
                                    "system.url" => Some("web-browser-symbolic"),
                                    "system.terminal" => Some("utilities-terminal-symbolic"),
                                    "app_launcher.launch" => Some("system-run"),
                                    _ => None,
                                });

                            // For App Launcher actions: ignore generic placeholder icons if an app has been configured
                            if action.action_id.contains("AppLauncher") || action.action_id == "app_launcher.launch" {
                                if action.parameters.contains_key("desktop_id") || action.parameters.contains_key("icon_name") {
                                    if let Some(p) = icon_path {
                                        if p.ends_with("action_launch.png") || p.ends_with("default_app.png") {
                                            icon_path = action.parameters.get("icon_path").map(|s| s.as_str());
                                        }
                                    }
                                }
                            }

                            let icon_stamp = icon_path.and_then(file_content_stamp);
                            let cur_guard = LiveFrameGuard {
                                action_uuid: action.uuid.clone(),
                                current_state: action.current_state,
                                custom_icon_override: app.custom_icon_override,
                                icon_path: icon_path.map(|s| s.to_string()),
                                icon_stamp,
                                icon_name: icon_name.map(|s| s.to_string()),
                                icon_scale: app.icon_scale,
                            };

                            if should_preserve_live_frame(
                                same_page,
                                key_sigs[idx].as_deref(),
                                key_guards[idx].as_ref(),
                                &cur_guard,
                            ) {
                                // Keep active live SetFrame GPU texture intact across same-page redraws
                                // (e.g. Lock/Unlock, page rename, pane resize, or sibling slot SetState).
                            } else {
                                let desired_sig = if let Some(p) = icon_path {
                                    Some(format!("p:{p}:{:?}:{:?}:{icon_sz}:{pad}", icon_stamp, icon_name))
                                } else if let Some(n) = icon_name {
                                    Some(format!("n:{n}:{icon_sz}:{pad}"))
                                } else {
                                    None
                                };

                                if key_sigs[idx] != desired_sig {
                                    if let Some(src) = self.active_ui_animations.borrow_mut().remove(&idx) {
                                        src.remove();
                                    }
                                    icon.set_content_fit(gtk::ContentFit::Contain);
                                    icon.set_margin_start(pad);
                                    icon.set_margin_end(pad);
                                    icon.set_margin_top(pad);
                                    icon.set_margin_bottom(pad);
                                    icon.set_size_request(-1, -1);

                                    if let Some(path) = icon_path {
                                        if crate::core::animation::GifAnimation::is_animated_media(path) {
                                            // 1. Immediately show first frame with zero UI hitch
                                            if let Some(texture) = create_rounded_texture(path, icon_sz, icon_sz, 11.0, true) {
                                                icon.set_paintable(Some(&texture));
                                                icon.set_visible(true);
                                            }

                                            // 2. Decode animation frames in background thread via async_channel
                                            let (sender, receiver) = async_channel::bounded::<Vec<crate::core::animation::RawGifFrame>>(1);
                                            let pic_clone = icon.clone();
                                            let active_anims = self.active_ui_animations.clone();
                                            let sigs_check = self.key_visual_sigs.clone();
                                            let expected_sig = desired_sig.clone();
                                            let key_idx = idx;

                                            glib::spawn_future_local(async move {
                                                if let Ok(raw_frames) = receiver.recv().await {
                                                    // Drop stale decode if user switched pages or reassigned this key
                                                    if sigs_check.borrow().get(key_idx) != Some(&expected_sig) {
                                                        return;
                                                    }
                                                    if raw_frames.len() > 1 {
                                                        use gtk::prelude::Cast;
                                                        let mut textures: Vec<(gtk::gdk::Texture, u32)> = Vec::with_capacity(raw_frames.len());
                                                        for f in raw_frames {
                                                            let bytes = glib::Bytes::from_owned(f.rgba);
                                                            let texture = gtk::gdk::MemoryTexture::new(
                                                                f.width as i32,
                                                                f.height as i32,
                                                                gtk::gdk::MemoryFormat::R8g8b8a8,
                                                                &bytes,
                                                                (f.width * 4) as usize,
                                                            );
                                                            textures.push((texture.upcast(), f.delay_ms));
                                                        }

                                                        let frames_rc = std::rc::Rc::new(textures);
                                                        let frame_idx = std::rc::Rc::new(std::cell::Cell::new(0));
                                                        let delay = frames_rc[0].1.max(50);

                                                        let pic_anim = pic_clone.clone();
                                                        let frames_anim = frames_rc.clone();
                                                        let idx_anim = frame_idx.clone();

                                                        let source_id = glib::timeout_add_local(
                                                            std::time::Duration::from_millis(delay as u64),
                                                            move || {
                                                                // Zero GUI animations while minimized to tray / hidden
                                                                if !pic_anim.is_mapped() {
                                                                    return glib::ControlFlow::Continue;
                                                                }
                                                                let next_i = (idx_anim.get() + 1) % frames_anim.len();
                                                                idx_anim.set(next_i);
                                                                pic_anim.set_paintable(Some(&frames_anim[next_i].0));
                                                                glib::ControlFlow::Continue
                                                            }
                                                        );

                                                        if let Some(old) = active_anims.borrow_mut().insert(key_idx, source_id) {
                                                            old.remove();
                                                        }
                                                    }
                                                }
                                            });

                                            let path_clone = path.to_string();
                                            let dim = icon_sz as u32;
                                            std::thread::spawn(move || {
                                                if let Some(raw_frames) = crate::core::animation::GifAnimation::load_key_gif_raw(&path_clone, dim, 11.0) {
                                                    let _ = sender.send_blocking(raw_frames);
                                                }
                                            });
                                        } else if let Some(paintable) = lookup_icon_paintable(Some(path), icon_name, icon_sz, 11.0) {
                                            icon.set_paintable(Some(&paintable));
                                            icon.set_visible(true);
                                        } else {
                                            icon.set_visible(false);
                                        }
                                    } else if let Some(paintable) = lookup_icon_paintable(None, icon_name, icon_sz, 11.0) {
                                        icon.set_paintable(Some(&paintable));
                                        icon.set_visible(true);
                                    } else {
                                        icon.set_visible(false);
                                    }
                                    key_sigs[idx] = desired_sig;
                                }
                                key_guards[idx] = Some(cur_guard);
                            }
                        }
                    }

                    let bg = app.bg_color.as_deref().unwrap_or("#191920");
                    css.push_str(&format!(
                        "button.deck-key.deck-key-slot-{} {{ background-color: {}; background-image: none; }}\n",
                        idx, bg
                    ));
                } else {
                    key_meta[idx] = SlotDragMeta::default();
                    key_guards[idx] = None;
                    if key_sigs[idx].is_some() {
                        if let Some(src) = self.active_ui_animations.borrow_mut().remove(&idx) {
                            src.remove();
                        }
                        key_sigs[idx] = None;
                    }
                    if let Some(nda) = native_canvases.get(idx) {
                        nda.set_visible(false);
                    }
                    let mut had_label = false;
                    if let Some(st_rc) = label_states.get(idx) {
                        let mut st = st_rc.borrow_mut();
                        if !st.top.is_empty() || !st.center.is_empty() || !st.bottom.is_empty() {
                            st.top.clear();
                            st.center.clear();
                            st.bottom.clear();
                            st.needs_scroll.set(false);
                            had_label = true;
                        }
                    }
                    if had_label {
                        if let Some(da) = label_canvases.get(idx) {
                            da.queue_draw();
                        }
                    }
                    if let Some(icon) = icons.get(idx) {
                        icon.set_visible(false);
                    }
                    css.push_str(&format!(
                        "button.deck-key.deck-key-slot-{} {{ background-color: #191920; background-image: none; }}\n",
                        idx
                    ));
                }
            }

            // 1b. Page Wallpaper Layer (Static PNG/JPEG/WebP/BMP & Synchronized Animated GIF/WebP/APNG)
            let kind_now = *self.current_kind.borrow();
            let page_wp_path = page
                .effective_wallpaper_path()
                .filter(|p| std::path::Path::new(p).exists());
            let page_wp_mode = page.effective_wallpaper_mode(kind_now);
            let page_wp_dim = page.effective_wallpaper_dim();
            let page_wp_covers_touch =
                page_wp_path.is_some() && page.uses_page_wallpaper_on_touch_strip(kind_now);

            {
                let wp_pics = self.key_wallpaper_pics.borrow();
                let touch_wp_pic = self.touch_wallpaper_pic.borrow().clone();

                if let Some(path) = page_wp_path {
                    let wp_sig = Some(format!(
                        "{path}:{:?}:{kind_now:?}:{page_wp_mode:?}:dim={page_wp_dim}:touch={page_wp_covers_touch}",
                        file_content_stamp(path)
                    ));

                    if *self.page_wallpaper_sig.borrow() != wp_sig {
                        if let Some(src) = self.page_wallpaper_timer.borrow_mut().take() {
                            src.remove();
                        }
                        if page_wp_covers_touch {
                            if let Some(src) = self.active_ui_animations.borrow_mut().remove(&usize::MAX) {
                                src.remove();
                            }
                            *self.touch_wallpaper_sig.borrow_mut() = None;
                        }

                        // Immediately apply static / first frame for zero flicker
                        if let Some(sliced) = crate::core::animation::load_static_page_wallpaper(
                            path,
                            kind_now,
                            page_wp_mode,
                            page_wp_dim,
                        ) {
                            for (idx, pic) in wp_pics.iter().enumerate() {
                                if let Some(tile) = sliced.keys.get(idx) {
                                    let (tw, th) = tile.dimensions();
                                    let radius = (tw.min(th) as f64 * (11.0 / 82.0)).clamp(6.0, 16.0);
                                    let rgba = crate::core::animation::rgb_image_to_rounded_rgba(tile, radius);
                                    let bytes = glib::Bytes::from_owned(rgba);
                                    let tex = gtk::gdk::MemoryTexture::new(
                                        tw as i32,
                                        th as i32,
                                        gtk::gdk::MemoryFormat::R8g8b8a8,
                                        &bytes,
                                        (tw * 4) as usize,
                                    );
                                    pic.set_paintable(Some(&tex));
                                }
                            }
                            if page_wp_covers_touch {
                                if let (Some(tpic), Some(strip_rgb)) =
                                    (&touch_wp_pic, &sliced.touch_strip)
                                {
                                    let (sw, sh) = strip_rgb.dimensions();
                                    let rgba = crate::core::animation::rgb_image_to_rounded_rgba(strip_rgb, 14.0);
                                    let bytes = glib::Bytes::from_owned(rgba);
                                    let tex = gtk::gdk::MemoryTexture::new(
                                        sw as i32,
                                        sh as i32,
                                        gtk::gdk::MemoryFormat::R8g8b8a8,
                                        &bytes,
                                        (sw * 4) as usize,
                                    );
                                    tpic.set_content_fit(gtk::ContentFit::Fill);
                                    tpic.set_paintable(Some(&tex));
                                    tpic.set_visible(true);
                                }
                            }
                        }

                        // Decode animated GIF/WebP/APNG page wallpaper off the GTK main thread
                        if crate::core::animation::GifAnimation::may_be_animated(path)
                            && crate::core::animation::GifAnimation::is_animated_media(path)
                        {
                            type DecodedPageWpFrames = Vec<(
                                Vec<(Vec<u8>, u32, u32)>,
                                Option<(Vec<u8>, u32, u32)>,
                                u32,
                            )>;
                            let (sender, receiver) =
                                async_channel::bounded::<DecodedPageWpFrames>(1);
                            let wp_pics_anim: Vec<Picture> = wp_pics.iter().cloned().collect();
                            let touch_pic_anim = if page_wp_covers_touch {
                                touch_wp_pic.clone()
                            } else {
                                None
                            };
                            let grid_anim = self.grid.borrow().clone();
                            let timer_slot = self.page_wallpaper_timer.clone();
                            let sig_check = self.page_wallpaper_sig.clone();
                            let expected_sig = wp_sig.clone();

                            glib::spawn_future_local(async move {
                                if let Ok(raw_frames) = receiver.recv().await {
                                    if *sig_check.borrow() != expected_sig || raw_frames.len() <= 1 {
                                        return;
                                    }
                                    use gtk::prelude::Cast;
                                    let mut tex_frames: Vec<(
                                        Vec<gtk::gdk::Texture>,
                                        Option<gtk::gdk::Texture>,
                                        u32,
                                    )> = Vec::with_capacity(raw_frames.len());
                                    for (key_tiles, strip_opt, delay_ms) in raw_frames {
                                        let mut k_texs = Vec::with_capacity(key_tiles.len());
                                        for (rgba, tw, th) in key_tiles {
                                            let bytes = glib::Bytes::from_owned(rgba);
                                            let tex = gtk::gdk::MemoryTexture::new(
                                                tw as i32,
                                                th as i32,
                                                gtk::gdk::MemoryFormat::R8g8b8a8,
                                                &bytes,
                                                (tw * 4) as usize,
                                            );
                                            k_texs.push(tex.upcast());
                                        }
                                        let s_tex = strip_opt.map(|(rgba, sw, sh)| {
                                            let bytes = glib::Bytes::from_owned(rgba);
                                            let tex = gtk::gdk::MemoryTexture::new(
                                                sw as i32,
                                                sh as i32,
                                                gtk::gdk::MemoryFormat::R8g8b8a8,
                                                &bytes,
                                                (sw * 4) as usize,
                                            );
                                            tex.upcast()
                                        });
                                        tex_frames.push((k_texs, s_tex, delay_ms));
                                    }

                                    let frames_rc = std::rc::Rc::new(tex_frames);
                                    let frame_idx = std::rc::Rc::new(std::cell::Cell::new(0usize));
                                    let delay = frames_rc[0].2.max(50);

                                    let frames_tick = frames_rc.clone();
                                    let idx_tick = frame_idx.clone();
                                    let source_id = glib::timeout_add_local(
                                        std::time::Duration::from_millis(delay as u64),
                                        move || {
                                            if let Some(ref g) = grid_anim {
                                                if !g.is_mapped() {
                                                    return glib::ControlFlow::Continue;
                                                }
                                            }
                                            let next_i = (idx_tick.get() + 1) % frames_tick.len();
                                            idx_tick.set(next_i);
                                            let (ref k_texs, ref s_tex, _) = frames_tick[next_i];
                                            for (pic, tex) in wp_pics_anim.iter().zip(k_texs.iter()) {
                                                if pic.is_visible() {
                                                    pic.set_paintable(Some(tex));
                                                }
                                            }
                                            if let (Some(tpic), Some(tex)) =
                                                (&touch_pic_anim, s_tex)
                                            {
                                                tpic.set_paintable(Some(tex));
                                            }
                                            glib::ControlFlow::Continue
                                        },
                                    );
                                    if let Some(old) = timer_slot.borrow_mut().replace(source_id) {
                                        old.remove();
                                    }
                                }
                            });

                            let path_bg = path.to_string();
                            std::thread::spawn(move || {
                                if let Some(anim) = crate::core::animation::load_animated_page_wallpaper(
                                    &path_bg,
                                    kind_now,
                                    page_wp_mode,
                                    page_wp_dim,
                                ) {
                                    let mut out = Vec::with_capacity(anim.frames.len());
                                    for f in anim.frames {
                                        let mut key_tiles = Vec::with_capacity(f.keys.len());
                                        for tile in &f.keys {
                                            let (tw, th) = tile.dimensions();
                                            let radius =
                                                (tw.min(th) as f64 * (11.0 / 82.0)).clamp(6.0, 16.0);
                                            key_tiles.push((
                                                crate::core::animation::rgb_image_to_rounded_rgba(
                                                    tile, radius,
                                                ),
                                                tw,
                                                th,
                                            ));
                                        }
                                        let strip_opt = if page_wp_covers_touch {
                                            f.touch_strip.as_ref().map(|s| {
                                                let (sw, sh) = s.dimensions();
                                                (
                                                    crate::core::animation::rgb_image_to_rounded_rgba(
                                                        s, 14.0,
                                                    ),
                                                    sw,
                                                    sh,
                                                )
                                            })
                                        } else {
                                            None
                                        };
                                        out.push((key_tiles, strip_opt, f.delay_ms));
                                    }
                                    let _ = sender.send_blocking(out);
                                }
                            });
                        }

                        *self.page_wallpaper_sig.borrow_mut() = wp_sig;
                    }

                    // Always enforce per-key `bg_color` override visibility on every render pass
                    for (idx, pic) in wp_pics.iter().enumerate() {
                        let has_explicit_bg = page
                            .keys
                            .get(&idx)
                            .and_then(|a| a.active_appearance().bg_color.as_deref())
                            .map(str::trim)
                            .is_some_and(|c| !c.is_empty());
                        pic.set_visible(!has_explicit_bg);
                    }
                    if page_wp_covers_touch {
                        if let Some(ref tpic) = touch_wp_pic {
                            tpic.set_visible(true);
                        }
                    }
                } else {
                    if let Some(src) = self.page_wallpaper_timer.borrow_mut().take() {
                        src.remove();
                    }
                    *self.page_wallpaper_sig.borrow_mut() = None;
                    for pic in wp_pics.iter() {
                        pic.set_visible(false);
                    }
                }
            }

            // 2. Touchscreen & Dial Slots Rendering
            drop(key_sigs);
            drop(key_meta);
            let touch_labels = self.touch_labels.borrow();
            let touch_label_states = self.touch_label_states.borrow();
            let touch_icons = self.touch_icons.borrow();
            let touch_segs = self.touch_segments.borrow();
            let touch_native_canvases = self.touch_native_canvases.borrow();
            let mut dial_meta = self.dial_drag_meta.borrow_mut();
            if dial_meta.len() != touch_segs.len() {
                dial_meta.resize(touch_segs.len(), SlotDragMeta::default());
            }
            for (d_idx, slot_m) in dial_meta.iter_mut().enumerate() {
                if let Some(action) = page.dial_actions.get(&d_idx) {
                    let app = action.active_appearance();
                    let is_native_meta = native_host_opt
                        .as_ref()
                        .map(|h| h.is_native_plugin(&action.plugin_id))
                        .unwrap_or(false);
                    let action_caps = native_host_opt
                        .as_ref()
                        .map(|h| h.action_caps(&action.plugin_id, &action.action_id))
                        .unwrap_or_default();
                    *slot_m = SlotDragMeta {
                        has_action: true,
                        icon_path: app.icon_path.clone(),
                        icon_name: action.parameters.get("icon_name").cloned(),
                        is_native: is_native_meta,
                        caps: action_caps,
                    };
                } else {
                    *slot_m = SlotDragMeta::default();
                }
            }
            drop(dial_meta);

            // Layer 1 (Bottom): Standalone Touch Strip Wallpaper & Background Color
            // (Skipped when Page Wallpaper owns the Touch Strip slice in `GridAndTouchStrip` mode.)
            if !page_wp_covers_touch {
            if let Some(ref pic) = *self.touch_wallpaper_pic.borrow() {
                pic.set_content_fit(gtk::ContentFit::Cover);
                let wallpaper_path = page
                    .touchscreen_action
                    .as_ref()
                    .and_then(|a| a.active_appearance().icon_path.as_deref());
                if let Some(path) = wallpaper_path {
                    if std::path::Path::new(path).exists() {
                        let kind = *self.current_kind.borrow();
                        let btn_size = self.current_btn_size.get();
                        let spacing = match kind {
                            DeviceKind::StreamDeckStudio => (btn_size as f64 * 0.12).clamp(4.0, 8.0) as u32,
                            DeviceKind::StreamDeckPlusXL => (btn_size as f64 * 0.13).clamp(6.0, 12.0) as u32,
                            _ => (btn_size as f64 * 0.14).clamp(8.0, 16.0) as u32,
                        };
                        let (strip_w, strip_h, _, _) = touch_strip_dimensions(kind, btn_size, spacing);
                        let inner_w = (strip_w - 4).max(40);
                        let inner_h = (strip_h - 4).max(36);
                        let wp_sig = Some(format!("{path}:{:?}:{inner_w}x{inner_h}", file_content_stamp(path)));

                        if *self.touch_wallpaper_sig.borrow() != wp_sig {
                            if let Some(src) = self.active_ui_animations.borrow_mut().remove(&usize::MAX) {
                                src.remove();
                            }
                            if crate::core::animation::GifAnimation::is_animated_media(path) {
                                if let Some(texture) = create_rounded_texture(path, inner_w, inner_h, 11.0, false) {
                                    pic.set_paintable(Some(&texture));
                                } else {
                                    pic.set_filename(Some(path));
                                }

                                let (sender, receiver) =
                                    async_channel::bounded::<Vec<crate::core::animation::RawGifFrame>>(1);
                                let pic_clone = pic.clone();
                                let active_anims = self.active_ui_animations.clone();
                                let sig_check = self.touch_wallpaper_sig.clone();
                                let expected_sig = wp_sig.clone();

                                glib::spawn_future_local(async move {
                                    if let Ok(raw_frames) = receiver.recv().await {
                                        if *sig_check.borrow() != expected_sig {
                                            return;
                                        }
                                        if raw_frames.len() > 1 {
                                            use gtk::prelude::Cast;
                                            let mut textures: Vec<(gtk::gdk::Texture, u32)> =
                                                Vec::with_capacity(raw_frames.len());
                                            for f in raw_frames {
                                                let bytes = glib::Bytes::from_owned(f.rgba);
                                                let texture = gtk::gdk::MemoryTexture::new(
                                                    f.width as i32,
                                                    f.height as i32,
                                                    gtk::gdk::MemoryFormat::R8g8b8a8,
                                                    &bytes,
                                                    (f.width * 4) as usize,
                                                );
                                                textures.push((texture.upcast(), f.delay_ms));
                                            }
                                            let frames_rc = std::rc::Rc::new(textures);
                                            let frame_idx = std::rc::Rc::new(std::cell::Cell::new(0usize));
                                            let delay = frames_rc[0].1.max(40);
                                            let pic_anim = pic_clone.clone();
                                            let frames_anim = frames_rc.clone();
                                            let idx_anim = frame_idx.clone();
                                            let source_id = glib::timeout_add_local(
                                                std::time::Duration::from_millis(delay as u64),
                                                move || {
                                                    if !pic_anim.is_mapped() {
                                                        return glib::ControlFlow::Continue;
                                                    }
                                                    let next_i = (idx_anim.get() + 1) % frames_anim.len();
                                                    idx_anim.set(next_i);
                                                    pic_anim.set_paintable(Some(&frames_anim[next_i].0));
                                                    glib::ControlFlow::Continue
                                                },
                                            );
                                            if let Some(old) = active_anims.borrow_mut().insert(usize::MAX, source_id) {
                                                old.remove();
                                            }
                                        }
                                    }
                                });

                                let path_clone = path.to_string();
                                let rw = inner_w as u32;
                                let rh = inner_h as u32;
                                std::thread::spawn(move || {
                                    if let Some(raw_frames) =
                                        crate::core::animation::GifAnimation::load_rect_animation_raw(
                                            &path_clone,
                                            rw,
                                            rh,
                                            11.0,
                                        )
                                    {
                                        let _ = sender.send_blocking(raw_frames);
                                    }
                                });
                            } else if let Some(texture) = create_rounded_texture(path, inner_w, inner_h, 11.0, false) {
                                pic.set_paintable(Some(&texture));
                            } else if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(path, inner_w, inner_h, false) {
                                let texture = gtk::gdk::Texture::for_pixbuf(&pb);
                                pic.set_paintable(Some(&texture));
                            } else {
                                pic.set_filename(Some(path));
                            }
                            *self.touch_wallpaper_sig.borrow_mut() = wp_sig;
                        }
                        pic.set_visible(true);
                    } else {
                        if let Some(src) = self.active_ui_animations.borrow_mut().remove(&usize::MAX) {
                            src.remove();
                        }
                        *self.touch_wallpaper_sig.borrow_mut() = None;
                        pic.set_visible(false);
                    }
                } else {
                    if let Some(src) = self.active_ui_animations.borrow_mut().remove(&usize::MAX) {
                        src.remove();
                    }
                    *self.touch_wallpaper_sig.borrow_mut() = None;
                    pic.set_visible(false);
                }
            }
            }

            if let Some(bg) = page
                .touchscreen_action
                .as_ref()
                .and_then(|a| a.active_appearance().bg_color.as_deref())
            {
                css.push_str(&format!(
                    ".deck-touchscreen-capsule {{ background-color: {}; }}\n",
                    bg
                ));
            }

            let mut touch_sigs = self.touch_visual_sigs.borrow_mut();
            if touch_sigs.len() != touch_segs.len() {
                touch_sigs.resize(touch_segs.len(), None);
            }
            let mut touch_guards = self.touch_live_guards.borrow_mut();
            if touch_guards.len() != touch_segs.len() {
                touch_guards.resize(touch_segs.len(), None);
            }

            // Layer 2 (Top): Exclusive Panoramic Touch Strip Action OR Per-Dial Actions
            let has_touch_strip = page.has_touch_strip_action();
            self.touch_strip_active.set(has_touch_strip);
            if !same_page || !has_touch_strip {
                self.set_highlighted_dials(&[]);
            }
            if let Some(ref tc) = *self.touch_capsule.borrow() {
                tc.set_visible(!has_touch_strip);
            }
            if has_touch_strip {
                if let Some(ref strip_act) = page.touchscreen_action {
                    let is_native_strip = native_host_opt
                        .as_ref()
                        .map(|h| {
                            h.is_native_plugin(&strip_act.plugin_id)
                                && h.has_slot(&active_dkey, "touchscreen")
                        })
                        .unwrap_or(false);
                    if let Some(ref nda) = *self.touch_strip_native_da.borrow() {
                        nda.set_visible(is_native_strip);
                        if is_native_strip {
                            nda.queue_draw();
                        }
                    }
                    if let Some(ref live_pic) = *self.touch_live_pic.borrow() {
                        if is_native_strip {
                            live_pic.set_visible(false);
                            *self.touch_strip_visual_sig.borrow_mut() = Some("native".to_string());
                            *self.touch_strip_live_guard.borrow_mut() = None;
                        } else {
                            let cur_guard = LiveFrameGuard {
                                action_uuid: strip_act.uuid.clone(),
                                current_state: strip_act.current_state,
                                custom_icon_override: false,
                                icon_path: None,
                                icon_stamp: None,
                                icon_name: strip_act.parameters.get("icon_name").cloned(),
                                icon_scale: 100,
                            };
                            let keep_live = should_preserve_live_frame(
                                same_page,
                                self.touch_strip_visual_sig.borrow().as_deref(),
                                self.touch_strip_live_guard.borrow().as_ref(),
                                &cur_guard,
                            );
                            if !keep_live {
                                *self.touch_strip_visual_sig.borrow_mut() = None;
                                *self.touch_strip_rgba_buf.borrow_mut() = None;
                                live_pic.set_paintable(Option::<&gtk::gdk::Paintable>::None);
                                live_pic.set_visible(false);
                                *self.touch_strip_live_guard.borrow_mut() = Some(cur_guard);
                            }
                        }
                    }
                }
            } else {
                if let Some(ref nda) = *self.touch_strip_native_da.borrow() {
                    nda.set_visible(false);
                }
                if let Some(ref live_pic) = *self.touch_live_pic.borrow() {
                    live_pic.set_paintable(Option::<&gtk::gdk::Paintable>::None);
                    live_pic.set_visible(false);
                }
                *self.touch_strip_visual_sig.borrow_mut() = None;
                *self.touch_strip_live_guard.borrow_mut() = None;
                *self.touch_strip_rgba_buf.borrow_mut() = None;
                self.set_highlighted_dials(&[]);
            }

            if !has_touch_strip {
                let kind = *self.current_kind.borrow();
                let btn_size = self.current_btn_size.get();
                let spacing = match kind {
                    DeviceKind::StreamDeckStudio => (btn_size as f64 * 0.12).clamp(4.0, 8.0) as u32,
                    DeviceKind::StreamDeckPlusXL => (btn_size as f64 * 0.13).clamp(6.0, 12.0) as u32,
                    _ => (btn_size as f64 * 0.14).clamp(8.0, 16.0) as u32,
                };
                let (_strip_w, _strip_h, slot_w, slot_h) = touch_strip_dimensions(kind, btn_size, spacing);

                for (idx, _seg) in touch_segs.iter().enumerate() {
                    if let Some(action) = page.dial_actions.get(&idx) {
                        let app = action.active_appearance();

                        let has_custom_path = app
                            .icon_path
                            .as_deref()
                            .filter(|p| !p.is_empty() && std::path::Path::new(p).exists())
                            .is_some();
                        let show_native_touch = native_host_opt
                            .as_ref()
                            .map(|h| h.is_native_plugin(&action.plugin_id) && h.has_slot(&active_dkey, &format!("dial_{idx}")))
                            .unwrap_or(false)
                            && !has_custom_path;

                        if let Some(nda) = touch_native_canvases.get(idx) {
                            nda.set_visible(show_native_touch);
                            if show_native_touch {
                                nda.queue_draw();
                            }
                        }

                        let dial_title_editable = native_host_opt
                            .as_ref()
                            .map(|h| {
                                h.is_title_editable(
                                    &action.plugin_id,
                                    &action.action_id,
                                    crate::native_sdk::SlotSurface::Dial,
                                )
                            })
                            .unwrap_or(true);
                        if let Some(label_da) = touch_labels.get(idx) {
                            let show_lbl = (dial_title_editable || app.has_plugin_labels())
                                && app.has_any_visible_label()
                                && (!show_native_touch || dial_title_editable);
                            if let Some(st_rc) = touch_label_states.get(idx) {
                                *st_rc.borrow_mut() = if show_lbl {
                                    Some((app.clone(), dial_title_editable))
                                } else {
                                    None
                                };
                            }
                            label_da.set_visible(show_lbl);
                            if show_lbl {
                                label_da.queue_draw();
                            }
                        }

                        if let Some(icon) = touch_icons.get(idx) {
                            if show_native_touch {
                                touch_guards[idx] = None;
                                touch_sigs[idx] = Some("native".to_string());
                                icon.set_visible(false);
                            } else {
                                let scale_pct = (app.icon_scale.clamp(20, 100) as f64) / 100.0;
                                let target_w = ((slot_w as f64 * scale_pct).round() as i32).max(24);
                                let target_h = ((slot_h as f64 * scale_pct).round() as i32).max(16);

                                let icon_path = app.icon_path.as_deref();
                                let icon_name = action.parameters.get("icon_name").map(|s| s.as_str())
                                    .or_else(|| match action.action_id.as_str() {
                                        "system.hotkey" => Some("input-keyboard-symbolic"),
                                        "system.url" => Some("web-browser-symbolic"),
                                        "system.terminal" => Some("utilities-terminal-symbolic"),
                                        "app_launcher.launch" => Some("system-run"),
                                        _ => None,
                                    });

                                let icon_stamp = icon_path.and_then(file_content_stamp);
                                let cur_guard = LiveFrameGuard {
                                    action_uuid: action.uuid.clone(),
                                    current_state: action.current_state,
                                    custom_icon_override: app.custom_icon_override,
                                    icon_path: icon_path.map(|s| s.to_string()),
                                    icon_stamp,
                                    icon_name: icon_name.map(|s| s.to_string()),
                                    icon_scale: app.icon_scale,
                                };

                                if should_preserve_live_frame(
                                    same_page,
                                    touch_sigs[idx].as_deref(),
                                    touch_guards[idx].as_ref(),
                                    &cur_guard,
                                ) {
                                    // Keep active live SetFrame touch-strip texture intact across same-page redraws
                                } else {
                                    let desired_touch_sig = if let Some(p) = icon_path {
                                        Some(format!("p:{p}:{:?}:{:?}:{target_w}x{target_h}:{}", icon_stamp, icon_name, app.icon_scale))
                                    } else if let Some(n) = icon_name {
                                        Some(format!("n:{n}:{target_w}x{target_h}:{}", app.icon_scale))
                                    } else {
                                        None
                                    };

                                    if touch_sigs[idx] != desired_touch_sig {
                                        if let Some(paintable) = lookup_rect_paintable(icon_path, icon_name, target_w, target_h, 0.0) {
                                            let aspect = paintable.intrinsic_aspect_ratio();
                                            let is_dial_card = (1.80..=2.20).contains(&aspect);
                                            icon.set_paintable(Some(&paintable));
                                            if app.icon_scale < 100 {
                                                icon.set_content_fit(gtk::ContentFit::Contain);
                                                icon.set_halign(gtk::Align::Center);
                                                icon.set_valign(gtk::Align::Center);
                                                icon.set_size_request(target_w, target_h);
                                            } else {
                                                // True 2:1 dial cards fill edge-to-edge (eliminating sub-pixel rounding gaps);
                                                // square icons preserve their natural aspect ratio cleanly.
                                                icon.set_content_fit(if is_dial_card {
                                                    gtk::ContentFit::Fill
                                                } else {
                                                    gtk::ContentFit::Contain
                                                });
                                                icon.set_halign(gtk::Align::Fill);
                                                icon.set_valign(gtk::Align::Fill);
                                                icon.set_size_request(-1, -1);
                                            }
                                            icon.set_visible(true);
                                        } else {
                                            icon.set_visible(false);
                                        }
                                        touch_sigs[idx] = desired_touch_sig;
                                    }
                                    touch_guards[idx] = Some(cur_guard);
                                }
                            }
                        }

                        let bg = app.bg_color.as_deref().unwrap_or("transparent");
                        css.push_str(&format!(
                            ".deck-touch-slot.deck-touch-slot-{} {{ background-color: {}; }}\n",
                            idx, bg
                        ));
                    } else {
                        touch_sigs[idx] = None;
                        touch_guards[idx] = None;
                        if let Some(nda) = touch_native_canvases.get(idx) {
                            nda.set_visible(false);
                        }
                        if let Some(st_rc) = touch_label_states.get(idx) {
                            *st_rc.borrow_mut() = None;
                        }
                        if let Some(label) = touch_labels.get(idx) {
                            label.set_visible(false);
                        }
                        if let Some(icon) = touch_icons.get(idx) {
                            icon.set_visible(false);
                        }
                        css.push_str(&format!(
                            ".deck-touch-slot.deck-touch-slot-{} {{ background-color: transparent; }}\n",
                            idx
                        ));
                    }
                }
            }
        }
        let mut prev_css = self.last_css.borrow_mut();
        if *prev_css != css {
            self.css_provider.load_from_data(&css);
            *prev_css = css;
        }
    }

    /// Ultra-fast volatile live frame update for a single key or dial slot (e.g. 30 FPS VU meters).
    /// Bypasses full-page traversal, CSS regeneration, disk I/O, and texture cache churn by
    /// wrapping decoded RGBA bytes straight into a GPU-clipped `gdk::MemoryTexture`.
    pub fn update_live_slot_frame(
        &self,
        base_slot: &str,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Option<gtk::gdk::Texture> {
        self.update_live_slot_frame_with_region(base_slot, rgba, width, height, None)
    }

    pub fn update_live_slot_frame_with_region(
        &self,
        base_slot: &str,
        rgba: &[u8],
        width: u32,
        height: u32,
        region: Option<(u16, u16)>,
    ) -> Option<gtk::gdk::Texture> {
        use gtk::prelude::Cast;
        let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        if width == 0 || height == 0 || rgba.len() != expected {
            return None;
        }

        if base_slot == "touchscreen" {
            if let Some(ref nda) = *self.touch_strip_native_da.borrow() {
                if nda.is_visible() {
                    nda.set_visible(false);
                }
            }
            if let Some(ref live_pic) = *self.touch_live_pic.borrow() {
                let (tex_w, tex_h, tex_bytes) = if let Some((rx, ry)) = region {
                    let mut buf_guard = self.touch_strip_rgba_buf.borrow_mut();
                    let (tw, th) = self
                        .current_kind
                        .borrow()
                        .touchscreen_size()
                        .unwrap_or((800, 100));
                    let entry = buf_guard.get_or_insert_with(|| {
                        (tw, th, vec![0u8; (tw as usize) * (th as usize) * 4])
                    });
                    let (cw, ch, ref mut full) = *entry;
                    let rx32 = (rx as u32).min(cw);
                    let ry32 = (ry as u32).min(ch);
                    let copy_w = width.min(cw.saturating_sub(rx32));
                    let copy_h = height.min(ch.saturating_sub(ry32));
                    for row in 0..copy_h {
                        let src_off = (row * width * 4) as usize;
                        let dst_off = (((ry32 + row) * cw + rx32) * 4) as usize;
                        let len = (copy_w * 4) as usize;
                        if src_off + len <= rgba.len() && dst_off + len <= full.len() {
                            full[dst_off..dst_off + len].copy_from_slice(&rgba[src_off..src_off + len]);
                        }
                    }
                    (cw, ch, glib::Bytes::from(&full[..]))
                } else {
                    *self.touch_strip_rgba_buf.borrow_mut() = Some((width, height, rgba.to_vec()));
                    (width, height, glib::Bytes::from(rgba))
                };

                let texture: gtk::gdk::Texture = gtk::gdk::MemoryTexture::new(
                    tex_w as i32,
                    tex_h as i32,
                    gtk::gdk::MemoryFormat::R8g8b8a8,
                    &tex_bytes,
                    (tex_w * 4) as usize,
                )
                .upcast();

                let need_layout_setup =
                    self.touch_strip_visual_sig.borrow().as_deref() != Some("__live_frame__");
                if need_layout_setup {
                    live_pic.set_content_fit(gtk::ContentFit::Fill);
                    live_pic.set_halign(gtk::Align::Fill);
                    live_pic.set_valign(gtk::Align::Fill);
                    live_pic.set_size_request(-1, -1);
                    *self.touch_strip_visual_sig.borrow_mut() = Some("__live_frame__".to_string());
                }
                live_pic.set_paintable(Some(&texture));
                if !live_pic.is_visible() {
                    live_pic.set_visible(true);
                }
                return Some(texture);
            }
            return None;
        }

        let bytes = glib::Bytes::from(rgba);
        let texture: gtk::gdk::Texture = gtk::gdk::MemoryTexture::new(
            width as i32,
            height as i32,
            gtk::gdk::MemoryFormat::R8g8b8a8,
            &bytes,
            (width * 4) as usize,
        )
        .upcast();

        if let Some(key_str) = base_slot.strip_prefix("key_") {
            if let Ok(idx) = key_str.parse::<usize>() {
                if let Some(src) = self.active_ui_animations.borrow_mut().remove(&idx) {
                    src.remove();
                }
                if let Some(nda) = self.key_native_canvases.borrow().get(idx) {
                    if nda.is_visible() {
                        nda.set_visible(false);
                    }
                }
                if let Some(icon) = self.key_icons.borrow().get(idx) {
                    let mut key_sigs = self.key_visual_sigs.borrow_mut();
                    let need_layout_setup = key_sigs
                        .get(idx)
                        .and_then(|s| s.as_deref())
                        != Some("__live_frame__");
                    if need_layout_setup {
                        icon.set_margin_start(0);
                        icon.set_margin_end(0);
                        icon.set_margin_top(0);
                        icon.set_margin_bottom(0);
                        icon.set_size_request(-1, -1);
                        icon.set_content_fit(gtk::ContentFit::Fill);
                        icon.set_overflow(gtk::Overflow::Hidden);
                        if idx < key_sigs.len() {
                            key_sigs[idx] = Some("__live_frame__".to_string());
                        }
                    }
                    icon.set_paintable(Some(&texture));
                    if !icon.is_visible() {
                        icon.set_visible(true);
                    }
                    return Some(texture);
                }
            }
        } else if let Some(dial_str) = base_slot.strip_prefix("dial_") {
            if let Ok(idx) = dial_str.parse::<usize>() {
                if let Some(nda) = self.touch_native_canvases.borrow().get(idx) {
                    if nda.is_visible() {
                        nda.set_visible(false);
                    }
                }
                if let Some(icon) = self.touch_icons.borrow().get(idx) {
                    let mut touch_sigs = self.touch_visual_sigs.borrow_mut();
                    let need_layout_setup = touch_sigs
                        .get(idx)
                        .and_then(|s| s.as_deref())
                        != Some("__live_frame__");
                    if need_layout_setup {
                        icon.set_content_fit(gtk::ContentFit::Fill);
                        icon.set_halign(gtk::Align::Fill);
                        icon.set_valign(gtk::Align::Fill);
                        icon.set_size_request(-1, -1);
                        if idx < touch_sigs.len() {
                            touch_sigs[idx] = Some("__live_frame__".to_string());
                        }
                    }
                    icon.set_paintable(Some(&texture));
                    if !icon.is_visible() {
                        icon.set_visible(true);
                    }
                    return Some(texture);
                }
            }
        }
        None
    }

    /// Returns the currently displayed live `SetFrame` GPU texture for `base_slot`
    /// (`"key_N"`, `"dial_N"`, or `"touchscreen"`), if that slot is actively showing a live frame.
    pub fn get_live_slot_texture(&self, base_slot: &str) -> Option<gtk::gdk::Texture> {
        use gtk::prelude::Cast;
        if base_slot == "touchscreen" {
            if self.touch_strip_visual_sig.borrow().as_deref() == Some("__live_frame__") {
                return self
                    .touch_live_pic
                    .borrow()
                    .as_ref()
                    .and_then(|pic| pic.paintable())
                    .and_then(|p| p.downcast::<gtk::gdk::Texture>().ok());
            }
            return None;
        }
        if let Some(key_str) = base_slot.strip_prefix("key_") {
            if let Ok(idx) = key_str.parse::<usize>() {
                if self
                    .key_visual_sigs
                    .borrow()
                    .get(idx)
                    .and_then(|s| s.as_deref())
                    == Some("__live_frame__")
                {
                    return self
                        .key_icons
                        .borrow()
                        .get(idx)
                        .and_then(|pic| pic.paintable())
                        .and_then(|p| p.downcast::<gtk::gdk::Texture>().ok());
                }
            }
            return None;
        }
        if let Some(dial_str) = base_slot.strip_prefix("dial_") {
            if let Ok(idx) = dial_str.parse::<usize>() {
                if self
                    .touch_visual_sigs
                    .borrow()
                    .get(idx)
                    .and_then(|s| s.as_deref())
                    == Some("__live_frame__")
                {
                    return self
                        .touch_icons
                        .borrow()
                        .get(idx)
                        .and_then(|pic| pic.paintable())
                        .and_then(|p| p.downcast::<gtk::gdk::Texture>().ok());
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_frame_guard_preserves_textures_across_same_page_redraws_only() {
        let base = LiveFrameGuard {
            action_uuid: "obs-dial-0".into(),
            current_state: 0,
            custom_icon_override: false,
            icon_path: Some("/tmp/obs_dial_0.png".into()),
            icon_stamp: Some((1000, 123, 1)),
            icon_name: None,
            icon_scale: 100,
        };

        // Same page, active live frame, identical action/resting PNG -> MUST preserve live texture
        assert!(should_preserve_live_frame(
            true,
            Some("__live_frame__"),
            Some(&base),
            &base,
        ));

        // Page/folder/profile switch -> MUST NOT preserve (must paint new page)
        assert!(!should_preserve_live_frame(
            false,
            Some("__live_frame__"),
            Some(&base),
            &base,
        ));

        // Not currently holding a live frame -> MUST render normally
        assert!(!should_preserve_live_frame(
            true,
            Some("p:/tmp/obs_dial_0.png"),
            Some(&base),
            &base,
        ));

        // User set a custom icon override -> MUST replace live frame with custom icon
        let mut custom = base.clone();
        custom.custom_icon_override = true;
        assert!(!should_preserve_live_frame(
            true,
            Some("__live_frame__"),
            Some(&base),
            &custom,
        ));

        // New SetMedia PNG arrived on disk (mtime/size stamp changed) -> MUST render new resting PNG
        let mut updated_media = base.clone();
        updated_media.icon_stamp = Some((1001, 456, 2));
        assert!(!should_preserve_live_frame(
            true,
            Some("__live_frame__"),
            Some(&base),
            &updated_media,
        ));

        // Action reassigned / swapped (UUID changed) -> MUST NOT keep old live frame
        let mut swapped = base.clone();
        swapped.action_uuid = "other-action".into();
        assert!(!should_preserve_live_frame(
            true,
            Some("__live_frame__"),
            Some(&base),
            &swapped,
        ));
    }

    #[test]
    fn compute_target_button_size_clamps_within_device_bounds() {
        let (tight_xl, min_xl) = compute_target_button_size(DeviceKind::StreamDeckXL, 420, 460);
        assert_eq!(min_xl, 58);
        assert_eq!(tight_xl, 58);

        let (wide_xl, _) = compute_target_button_size(DeviceKind::StreamDeckXL, 1200, 900);
        assert_eq!(wide_xl, 88);

        let (mid_xl, _) = compute_target_button_size(DeviceKind::StreamDeckXL, 680, 480);
        assert!(mid_xl >= 58 && mid_xl <= 88);
    }
}
