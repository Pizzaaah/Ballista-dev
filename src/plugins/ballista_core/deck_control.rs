use crate::core::plugin_bridge::BridgeConfigRow;
use crate::native_sdk::plugin::{
    make_row, ActionContext, BallistaAction, BrightnessOp, ConfigChange, ConfigContext,
    DeckDeviceInfo, HostCommand, PageNav, SlotSurface,
};
use crate::plugins::ballista_core::system_metrics::{draw_cairo_text, draw_pill, parse_hex};
use serde_json::json;
use std::time::{Duration, Instant};

const DECK_MODES: &[&str] = &[
    "Next Page",
    "Previous Page",
    "Go to Page",
    "Switch Profile",
    "Brightness",
    "Sleep / Wake Deck",
];
const DIAL_DECK_MODES: &[&str] = &["Brightness Slider", "Page Switcher", "Profile Switcher"];
const BRIGHTNESS_OPS: &[&str] = &["Set Brightness", "Increase", "Decrease"];
const KEY_BRIGHTNESS_STEPS: &[u8] = &[2, 5, 10, 15, 25];
const DIAL_BRIGHTNESS_STEPS: &[u8] = &[1, 2, 5, 10];
const DEFAULT_KEY_BRIGHTNESS_STEP: u8 = 10;
const DEFAULT_DIAL_BRIGHTNESS_STEP: u8 = 5;

pub struct DeckControlAction {
    surface: SlotSurface,
    mode_idx: usize,
    dial_mode_idx: usize, // 0 = Brightness Slider, 1 = Page Switcher, 2 = Profile Switcher
    target_device_key: String,
    target_device_name: String,
    target_page: usize,
    target_profile: String,
    brightness_op: usize,
    brightness_pct: u8,
    brightness_step: u8,
    dial_brightness_step: u8,
    cycle_pages: bool,
    accent_color: String,
    // Live mirrored deck state for rich 200x100 dial card rendering
    live_brightness: u8,
    live_page_idx: usize,
    live_total_pages: usize,
    live_page_name: String,
    live_profile: String,
    last_rotate_step: Option<Instant>,
}

impl DeckControlAction {
    pub fn new() -> Self {
        Self {
            surface: SlotSurface::Key,
            mode_idx: 0,
            dial_mode_idx: 0,
            target_device_key: String::new(),
            target_device_name: String::new(),
            target_page: 1,
            target_profile: String::new(),
            brightness_op: 0,
            brightness_pct: 80,
            brightness_step: DEFAULT_KEY_BRIGHTNESS_STEP,
            dial_brightness_step: DEFAULT_DIAL_BRIGHTNESS_STEP,
            cycle_pages: false,
            accent_color: "#9146ff".to_string(),
            live_brightness: 80,
            live_page_idx: 0,
            live_total_pages: 1,
            live_page_name: "Page 1".to_string(),
            live_profile: "Default Profile".to_string(),
            last_rotate_step: None,
        }
    }

    fn resolve_live_page_name(
        available_decks: &[DeckDeviceInfo],
        device_key: &str,
        page_idx: usize,
    ) -> String {
        if let Some(d) = available_decks.iter().find(|d| d.device_key == device_key) {
            if let Some(name) = d.page_names.get(page_idx) {
                if !name.trim().is_empty() {
                    return name.clone();
                }
            }
        }
        format!("Page {}", page_idx + 1)
    }

    fn resolve_device_options(
        available_decks: &[DeckDeviceInfo],
        saved_key: &str,
        saved_name: &str,
    ) -> Vec<(String, String)> {
        let mut opts: Vec<(String, String)> = vec![(String::new(), "This Deck (Current)".into())];
        for d in available_decks {
            opts.push((d.device_key.clone(), d.display_name.clone()));
        }
        if !saved_key.is_empty() && !available_decks.iter().any(|d| d.device_key == saved_key) {
            let fallback = if saved_name.trim().is_empty() {
                saved_key
            } else {
                saved_name.trim()
            };
            opts.push((saved_key.to_string(), format!("{fallback} (Disconnected)")));
        }
        opts
    }

    fn resolve_target_pages(
        available_decks: &[DeckDeviceInfo],
        current_device_key: &str,
        current_total_pages: usize,
        target_device_key: &str,
        saved_page: usize,
    ) -> Vec<String> {
        let eff_key = if target_device_key.is_empty() {
            current_device_key
        } else {
            target_device_key
        };
        if let Some(d) = available_decks.iter().find(|d| d.device_key == eff_key) {
            if !d.page_names.is_empty() {
                return d.page_names.clone();
            }
        }
        if target_device_key.is_empty() {
            (1..=current_total_pages.max(1))
                .map(|i| format!("Page {i}"))
                .collect()
        } else {
            vec![format!("Page {}", saved_page.max(1))]
        }
    }

    fn resolve_target_device_label(
        available_decks: &[DeckDeviceInfo],
        current_device_key: &str,
        target_device_key: &str,
        saved_name: &str,
    ) -> String {
        let eff_key = if target_device_key.is_empty() {
            current_device_key
        } else {
            target_device_key
        };
        if let Some(d) = available_decks.iter().find(|d| d.device_key == eff_key) {
            if !d.display_name.trim().is_empty() {
                return d.display_name.clone();
            }
        }
        if !saved_name.trim().is_empty() {
            return saved_name.trim().to_string();
        }
        "Stream Deck".to_string()
    }

    fn sync_from_settings(&mut self, ctx: &ActionContext) {
        self.surface = ctx.surface;
        self.mode_idx = ctx.get_usize("mode", 0).min(DECK_MODES.len() - 1);
        self.dial_mode_idx = ctx
            .get_usize("dial_mode", 0)
            .min(DIAL_DECK_MODES.len() - 1);
        self.target_device_key = ctx.get_str("target_device_key", "");
        self.target_device_name = ctx.get_str("target_device_name", "");
        let raw_page = ctx.get_f64("target_page", 1.0).round().max(1.0) as usize;
        let pages = Self::resolve_target_pages(
            ctx.available_decks,
            ctx.device_key,
            ctx.total_pages,
            &self.target_device_key,
            raw_page,
        );
        self.target_page = raw_page.clamp(1, pages.len().max(1));
        self.target_profile = ctx.get_str("target_profile", "");
        self.brightness_op = ctx
            .get_usize("brightness_op", 0)
            .min(BRIGHTNESS_OPS.len() - 1);
        self.brightness_pct = ctx.get_f64("brightness_pct", 80.0).round().clamp(0.0, 100.0) as u8;
        self.brightness_step = ctx
            .get_f64("brightness_step", DEFAULT_KEY_BRIGHTNESS_STEP as f64)
            .round()
            .clamp(1.0, 50.0) as u8;
        self.dial_brightness_step = ctx
            .get_f64("dial_brightness_step", DEFAULT_DIAL_BRIGHTNESS_STEP as f64)
            .round()
            .clamp(1.0, 50.0) as u8;
        self.cycle_pages = ctx.get_bool("cycle_pages", false);
        self.accent_color = ctx.get_str("accent_color", "#9146ff");

        self.live_brightness = ctx.current_brightness;
        self.live_page_idx = ctx.current_page_idx;
        self.live_total_pages = ctx.total_pages.max(1);
        self.live_page_name =
            Self::resolve_live_page_name(ctx.available_decks, ctx.device_key, ctx.current_page_idx);
        self.live_profile = ctx.active_profile_name.to_string();
    }

    fn emit_auto_key_labels(&self, ctx: &mut ActionContext) {
        if ctx.surface != SlotSurface::Key {
            return;
        }
        if self.mode_idx == 2 {
            let dev_label = Self::resolve_target_device_label(
                ctx.available_decks,
                ctx.device_key,
                &self.target_device_key,
                &self.target_device_name,
            );
            let pages = Self::resolve_target_pages(
                ctx.available_decks,
                ctx.device_key,
                ctx.total_pages,
                &self.target_device_key,
                self.target_page,
            );
            let page_idx = self.target_page.saturating_sub(1).min(pages.len().saturating_sub(1));
            let page_label = pages
                .get(page_idx)
                .cloned()
                .unwrap_or_else(|| format!("Page {}", self.target_page));
            ctx.push(HostCommand::SetAutoLabels {
                top: Some(dev_label.clone()),
                bottom: Some(page_label.clone()),
                title: format!("{dev_label} · {page_label}"),
            });
        } else {
            ctx.push(HostCommand::SetAutoTitle(self.default_key_title()));
        }
    }

    fn default_key_title(&self) -> String {
        match self.mode_idx {
            0 => "Next Page".to_string(),
            1 => "Prev Page".to_string(),
            2 => format!("Page {}", self.target_page),
            3 => {
                if self.target_profile.is_empty() {
                    "Profile".into()
                } else {
                    self.target_profile.clone()
                }
            }
            4 => match self.brightness_op {
                1 => format!("Bright +{}%", self.brightness_step),
                2 => format!("Bright -{}%", self.brightness_step),
                _ => format!("{}%", self.brightness_pct),
            },
            _ => "Sleep".into(),
        }
    }

    fn render_dial_card(&self, cr: &cairo::Context, w: f64, h: f64) {
        let (ar, ag, ab) = parse_hex(&self.accent_color).unwrap_or((0.569, 0.275, 1.0));

        let pad_x = 12.0;

        match self.dial_mode_idx {
            1 => {
                // LIVE PAGE SWITCHER CARD
                draw_cairo_text(
                    cr,
                    "DECK PAGE",
                    pad_x,
                    h * 0.10,
                    (h * 0.115).clamp(8.5, 11.5),
                    (ar, ag, ab),
                    true,
                    pango::Alignment::Left,
                    w * 0.5,
                );
                draw_cairo_text(
                    cr,
                    &format!("{} / {}", self.live_page_idx + 1, self.live_total_pages),
                    w * 0.5,
                    h * 0.09,
                    (h * 0.13).clamp(9.0, 13.0),
                    (0.86, 0.86, 0.94),
                    true,
                    pango::Alignment::Right,
                    w * 0.5 - pad_x,
                );

                let char_count = self.live_page_name.chars().count();
                let scale = if char_count > 14 {
                    0.165
                } else if char_count > 9 {
                    0.20
                } else {
                    0.25
                };
                let num_sz = (h * scale).clamp(12.0, 26.0);
                draw_cairo_text(
                    cr,
                    &self.live_page_name,
                    pad_x,
                    h * 0.44 - num_sz * 0.54,
                    num_sz,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    w - pad_x * 2.0,
                );

                // Visual page dot strip
                let count = self.live_total_pages.clamp(1, 10);
                let gap = ((w - 40.0) / count.max(2) as f64).clamp(10.0, 18.0);
                let total_w = (count - 1) as f64 * gap;
                let start_x = (w - total_w) / 2.0;
                let dot_y = h * 0.77;
                for i in 0..count {
                    let dx = start_x + i as f64 * gap;
                    if i == self.live_page_idx {
                        draw_pill(cr, dx - 7.0, dot_y - 3.5, 14.0, 7.0, 3.5);
                        cr.set_source_rgba(ar, ag, ab, 0.98);
                        let _ = cr.fill();
                    } else {
                        cr.set_source_rgba(1.0, 1.0, 1.0, 0.26);
                        cr.arc(dx, dot_y, 3.2, 0.0, 2.0 * std::f64::consts::PI);
                        let _ = cr.fill();
                    }
                }
            }
            2 => {
                // LIVE PROFILE SWITCHER CARD
                draw_cairo_text(
                    cr,
                    "PROFILE",
                    pad_x,
                    h * 0.11,
                    (h * 0.115).clamp(8.5, 11.5),
                    (ar, ag, ab),
                    true,
                    pango::Alignment::Center,
                    w - pad_x * 2.0,
                );

                // Carousel pill with left/right arrows
                let pill_y = h * 0.34;
                let pill_h = h * 0.36;
                draw_pill(cr, pad_x, pill_y, w - pad_x * 2.0, pill_h, 9.0);
                cr.set_source_rgba(ar, ag, ab, 0.16);
                let _ = cr.fill_preserve();
                cr.set_source_rgba(ar, ag, ab, 0.65);
                cr.set_line_width(1.3);
                let _ = cr.stroke();

                let p_sz = (h * 0.155).clamp(10.0, 16.0);
                draw_cairo_text(
                    cr,
                    "◀",
                    pad_x + 6.0,
                    pill_y + (pill_h - p_sz) * 0.35,
                    p_sz * 0.85,
                    (0.75, 0.75, 0.88),
                    true,
                    pango::Alignment::Left,
                    18.0,
                );
                draw_cairo_text(
                    cr,
                    &self.live_profile,
                    pad_x + 22.0,
                    pill_y + (pill_h - p_sz) * 0.34,
                    p_sz,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    (w - pad_x * 2.0 - 44.0).max(20.0),
                );
                draw_cairo_text(
                    cr,
                    "▶",
                    w - pad_x - 24.0,
                    pill_y + (pill_h - p_sz) * 0.35,
                    p_sz * 0.85,
                    (0.75, 0.75, 0.88),
                    true,
                    pango::Alignment::Right,
                    18.0,
                );

                draw_cairo_text(
                    cr,
                    "Rotate to switch profile",
                    pad_x,
                    h * 0.77,
                    (h * 0.10).clamp(7.5, 10.5),
                    (0.60, 0.60, 0.72),
                    false,
                    pango::Alignment::Center,
                    w - pad_x * 2.0,
                );
            }
            _ => {
                // LIVE BRIGHTNESS SLIDER CARD (Default Dial Mode)
                let pct = self.live_brightness.min(100);
                let is_sleep = pct == 0;

                draw_cairo_text(
                    cr,
                    if is_sleep { "☾  SLEEPING" } else { "☀  BRIGHTNESS" },
                    pad_x,
                    h * 0.12,
                    (h * 0.125).clamp(9.0, 13.0),
                    if is_sleep { (0.65, 0.65, 0.78) } else { (ar, ag, ab) },
                    true,
                    pango::Alignment::Left,
                    w * 0.68,
                );
                draw_cairo_text(
                    cr,
                    &format!("{}%", pct),
                    w * 0.60,
                    h * 0.10,
                    (h * 0.175).clamp(11.0, 18.0),
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Right,
                    w * 0.40 - pad_x,
                );

                // Horizontal slider track + glowing active bar + circular thumb
                let bar_w = (w - pad_x * 2.0).max(24.0);
                let bar_h = (h * 0.13).clamp(8.0, 14.0);
                let bar_y = h * 0.52 - bar_h / 2.0;
                let r = bar_h / 2.0;

                draw_pill(cr, pad_x, bar_y, bar_w, bar_h, r);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.14);
                let _ = cr.fill();

                let frac = pct as f64 / 100.0;
                if frac > 0.0 {
                    let fill_w = (bar_w * frac).max(bar_h).min(bar_w);
                    draw_pill(cr, pad_x, bar_y, fill_w, bar_h, r);
                    let bar_grad = cairo::LinearGradient::new(pad_x, 0.0, pad_x + bar_w, 0.0);
                    bar_grad.add_color_stop_rgba(0.0, ar, ag, ab, 0.85);
                    bar_grad.add_color_stop_rgba(1.0, (ar + 0.18).min(1.0), (ag + 0.18).min(1.0), 1.0, 0.98);
                    let _ = cr.set_source(&bar_grad);
                    let _ = cr.fill();

                    // Tactile white knob thumb
                    let thumb_x = pad_x + fill_w - r.min(fill_w / 2.0);
                    let thumb_y = bar_y + bar_h / 2.0;
                    cr.set_source_rgb(1.0, 1.0, 1.0);
                    cr.arc(thumb_x, thumb_y, bar_h * 0.64, 0.0, 2.0 * std::f64::consts::PI);
                    let _ = cr.fill();
                }

                draw_cairo_text(
                    cr,
                    "Press dial to Sleep / Wake",
                    pad_x,
                    h * 0.74,
                    (h * 0.105).clamp(7.5, 10.5),
                    (0.62, 0.62, 0.74),
                    false,
                    pango::Alignment::Center,
                    w - pad_x * 2.0,
                );
            }
        }
    }
}

impl BallistaAction for DeckControlAction {
    fn on_load(&mut self, ctx: &mut ActionContext) {
        self.sync_from_settings(ctx);
        self.emit_auto_key_labels(ctx);
        ctx.mark_dirty();
    }

    fn on_key_down(&mut self, ctx: &mut ActionContext) {
        match self.mode_idx {
            0 => ctx.push(HostCommand::SwitchPage {
                nav: PageNav::Next {
                    wrap: self.cycle_pages,
                },
                target_device_key: None,
            }),
            1 => ctx.push(HostCommand::SwitchPage {
                nav: PageNav::Prev {
                    wrap: self.cycle_pages,
                },
                target_device_key: None,
            }),
            2 => {
                let target_dev = if self.target_device_key.is_empty() {
                    None
                } else {
                    Some(self.target_device_key.clone())
                };
                ctx.push(HostCommand::SwitchPage {
                    nav: PageNav::Index(self.target_page.saturating_sub(1)),
                    target_device_key: target_dev,
                });
            }
            3 => {
                if !self.target_profile.is_empty() {
                    ctx.push(HostCommand::SwitchProfile(self.target_profile.clone()));
                }
            }
            4 => match self.brightness_op {
                1 => ctx.push(HostCommand::SetBrightness(BrightnessOp::Delta(
                    self.brightness_step as i16,
                ))),
                2 => ctx.push(HostCommand::SetBrightness(BrightnessOp::Delta(
                    -(self.brightness_step as i16),
                ))),
                _ => ctx.push(HostCommand::SetBrightness(BrightnessOp::Set(
                    self.brightness_pct,
                ))),
            },
            _ => ctx.push(HostCommand::ToggleSleep),
        }
    }

    fn on_dial_rotate(&mut self, ctx: &mut ActionContext, delta: i32) {
        if delta == 0 {
            return;
        }
        match self.dial_mode_idx {
            0 => {
                // Smooth brightness slider (configurable increment per detent)
                let step = (delta * self.dial_brightness_step as i32) as i16;
                self.live_brightness = (self.live_brightness as i16 + step).clamp(0, 100) as u8;
                ctx.push(HostCommand::SetBrightness(BrightnessOp::Delta(step)));
                ctx.mark_dirty();
            }
            1 => {
                // Debounced page flip
                let now = Instant::now();
                if let Some(last) = self.last_rotate_step {
                    if now.duration_since(last) < Duration::from_millis(180) {
                        return;
                    }
                }
                self.last_rotate_step = Some(now);
                if delta > 0 {
                    ctx.push(HostCommand::SwitchPage {
                        nav: PageNav::Next {
                            wrap: self.cycle_pages,
                        },
                        target_device_key: None,
                    });
                } else {
                    ctx.push(HostCommand::SwitchPage {
                        nav: PageNav::Prev {
                            wrap: self.cycle_pages,
                        },
                        target_device_key: None,
                    });
                }
            }
            _ => {
                // Debounced profile carousel
                let now = Instant::now();
                if let Some(last) = self.last_rotate_step {
                    if now.duration_since(last) < Duration::from_millis(240) {
                        return;
                    }
                }
                self.last_rotate_step = Some(now);
                if ctx.available_profiles.len() > 1 {
                    let cur = ctx
                        .available_profiles
                        .iter()
                        .position(|p| p == ctx.active_profile_name)
                        .unwrap_or(0);
                    let n = ctx.available_profiles.len() as i32;
                    let next = (cur as i32 + if delta > 0 { 1 } else { -1 }).rem_euclid(n) as usize;
                    if let Some(name) = ctx.available_profiles.get(next) {
                        ctx.push(HostCommand::SwitchProfile(name.clone()));
                    }
                }
            }
        }
    }

    fn on_dial_press(&mut self, ctx: &mut ActionContext) {
        match self.dial_mode_idx {
            0 => {
                ctx.push(HostCommand::ToggleSleep);
                ctx.mark_dirty();
            }
            1 => {
                ctx.push(HostCommand::SwitchPage {
                    nav: PageNav::Index(0),
                    target_device_key: None,
                });
            }
            _ => {
                if let Some(first) = ctx.available_profiles.first() {
                    ctx.push(HostCommand::SwitchProfile(first.clone()));
                }
            }
        }
    }

    fn tick_interval(&self) -> Option<Duration> {
        if self.surface == SlotSurface::Dial {
            Some(Duration::from_secs(1))
        } else {
            None
        }
    }

    fn on_tick(&mut self, ctx: &mut ActionContext) {
        let next_page_name =
            Self::resolve_live_page_name(ctx.available_decks, ctx.device_key, ctx.current_page_idx);
        let changed = self.live_brightness != ctx.current_brightness
            || self.live_page_idx != ctx.current_page_idx
            || self.live_total_pages != ctx.total_pages
            || self.live_page_name != next_page_name
            || self.live_profile != ctx.active_profile_name;
        if changed {
            self.live_brightness = ctx.current_brightness;
            self.live_page_idx = ctx.current_page_idx;
            self.live_total_pages = ctx.total_pages.max(1);
            self.live_page_name = next_page_name;
            self.live_profile = ctx.active_profile_name.to_string();
            ctx.mark_dirty();
        }
    }

    fn config_rows(&self, ctx: &ConfigContext) -> Vec<BridgeConfigRow> {
        if ctx.surface == SlotSurface::Dial {
            let d_mode = ctx
                .get_usize("dial_mode", 0)
                .min(DIAL_DECK_MODES.len() - 1);
            let dial_step = ctx
                .get_f64("dial_brightness_step", DEFAULT_DIAL_BRIGHTNESS_STEP as f64)
                .round()
                .clamp(1.0, 50.0) as u8;
            let dial_step_idx = DIAL_BRIGHTNESS_STEPS
                .iter()
                .position(|&s| s == dial_step)
                .unwrap_or(2);

            let mut r0 = make_row(0, "ComboRow", "Dial Function");
            r0.options = DIAL_DECK_MODES.iter().map(|s| s.to_string()).collect();
            r0.selected = d_mode;

            let mut r1 = make_row(1, "ComboRow", "Brightness Step");
            r1.options = DIAL_BRIGHTNESS_STEPS
                .iter()
                .map(|s| format!("{s}%"))
                .collect();
            r1.selected = dial_step_idx;
            r1.visible = d_mode == 0;

            let mut r2 = make_row(2, "ColorRow", "Accent Color");
            r2.color = ctx.get_str("accent_color", "#9146ff");

            let mut r3 = make_row(3, "SwitchRow", "Cycle Pages");
            r3.subtitle = "Wrap around between the first and last pages".into();
            r3.active = ctx.get_bool("cycle_pages", false);
            r3.visible = d_mode == 1;

            let mut r4 = make_row(4, "ActionRow", "Dial Controls");
            r4.subtitle = match d_mode {
                0 => format!("Rotate: Dim / Brighten (±{dial_step}%) · Press: Sleep / Wake"),
                1 => "Rotate: Next / Previous Page · Press: Jump to Page 1".into(),
                _ => "Rotate: Cycle Profiles · Press: Default Profile".into(),
            };

            return vec![r0, r1, r2, r3, r4];
        }

        // Square Key Settings
        let mode = ctx.get_usize("mode", 0).min(DECK_MODES.len() - 1);
        let b_op = ctx
            .get_usize("brightness_op", 0)
            .min(BRIGHTNESS_OPS.len() - 1);
        let key_step = ctx
            .get_f64("brightness_step", DEFAULT_KEY_BRIGHTNESS_STEP as f64)
            .round()
            .clamp(1.0, 50.0) as u8;
        let key_step_idx = KEY_BRIGHTNESS_STEPS
            .iter()
            .position(|&s| s == key_step)
            .unwrap_or(2);

        let mut r0 = make_row(0, "ComboRow", "Deck Action");
        r0.options = DECK_MODES.iter().map(|s| s.to_string()).collect();
        r0.selected = mode;

        let saved_dev_key = ctx.get_str("target_device_key", "");
        let saved_dev_name = ctx.get_str("target_device_name", "");
        let dev_opts = Self::resolve_device_options(
            ctx.available_decks,
            &saved_dev_key,
            &saved_dev_name,
        );
        let dev_sel = dev_opts
            .iter()
            .position(|(k, _)| k == &saved_dev_key)
            .unwrap_or(0);

        let mut r1 = make_row(1, "ComboRow", "Target Device");
        r1.options = dev_opts.iter().map(|(_, label)| label.clone()).collect();
        r1.selected = dev_sel;
        r1.visible = mode == 2;

        let saved_page = ctx.get_f64("target_page", 1.0).round().max(1.0) as usize;
        let page_opts = Self::resolve_target_pages(
            ctx.available_decks,
            ctx.device_key,
            ctx.total_pages,
            &saved_dev_key,
            saved_page,
        );
        let page_sel = saved_page
            .saturating_sub(1)
            .min(page_opts.len().saturating_sub(1));

        let mut r2 = make_row(2, "ComboRow", "Target Page");
        r2.options = page_opts;
        r2.selected = page_sel;
        r2.visible = mode == 2;

        let mut r3 = make_row(3, "ComboRow", "Target Profile");
        r3.options = if ctx.available_profiles.is_empty() {
            vec!["Default Profile".to_string()]
        } else {
            ctx.available_profiles.to_vec()
        };
        let saved_prof = ctx.get_str("target_profile", "");
        r3.selected = r3
            .options
            .iter()
            .position(|p| p == &saved_prof)
            .unwrap_or(0);
        r3.visible = mode == 3;

        let mut r4 = make_row(4, "ComboRow", "Brightness Mode");
        r4.options = BRIGHTNESS_OPS.iter().map(|s| s.to_string()).collect();
        r4.selected = b_op;
        r4.visible = mode == 4;

        let mut r5 = make_row(5, "SpinRow", "Brightness (%)");
        r5.min = 0.0;
        r5.max = 100.0;
        r5.step = 5.0;
        r5.value = ctx.get_f64("brightness_pct", 80.0);
        r5.visible = mode == 4 && b_op == 0;

        let mut r6 = make_row(6, "ComboRow", "Brightness Step");
        r6.options = KEY_BRIGHTNESS_STEPS
            .iter()
            .map(|s| format!("{s}%"))
            .collect();
        r6.selected = key_step_idx;
        r6.visible = mode == 4 && (b_op == 1 || b_op == 2);

        let (cycle_title, cycle_subtitle) = if mode == 1 {
            (
                "Cycle to Last Page",
                "Jump to the last page when on Page 1",
            )
        } else {
            (
                "Cycle to First Page",
                "Jump back to Page 1 when on the last page",
            )
        };
        let mut r7 = make_row(7, "SwitchRow", cycle_title);
        r7.subtitle = cycle_subtitle.into();
        r7.active = ctx.get_bool("cycle_pages", false);
        r7.visible = mode == 0 || mode == 1;

        vec![r0, r1, r2, r3, r4, r5, r6, r7]
    }

    fn on_config_changed(&mut self, ctx: &mut ActionContext, row_idx: usize, change: ConfigChange) {
        if ctx.surface == SlotSurface::Dial {
            match row_idx {
                0 => {
                    if let Some(s) = change.selected {
                        ctx.set_setting("dial_mode", json!(s));
                        ctx.push(HostCommand::RefreshConfigRows);
                    }
                }
                1 => {
                    if let Some(s) = change.selected {
                        if let Some(&step_val) = DIAL_BRIGHTNESS_STEPS.get(s) {
                            ctx.set_setting("dial_brightness_step", json!(step_val));
                            ctx.push(HostCommand::RefreshConfigRows);
                        }
                    }
                }
                2 => {
                    if let Some(c) = change.color {
                        ctx.set_setting("accent_color", json!(c));
                    }
                }
                3 => {
                    if let Some(a) = change.active {
                        ctx.set_setting("cycle_pages", json!(a));
                    }
                }
                _ => {}
            }
        } else {
            match row_idx {
                0 => {
                    if let Some(s) = change.selected {
                        ctx.set_setting("mode", json!(s));
                        ctx.push(HostCommand::RefreshConfigRows);
                    }
                }
                1 => {
                    if let Some(s) = change.selected {
                        let saved_key = ctx.get_str("target_device_key", "");
                        let saved_name = ctx.get_str("target_device_name", "");
                        let dev_opts = Self::resolve_device_options(
                            ctx.available_decks,
                            &saved_key,
                            &saved_name,
                        );
                        if let Some((new_key, new_label)) = dev_opts.get(s).cloned() {
                            ctx.set_setting("target_device_key", json!(new_key));
                            if new_key.is_empty() {
                                ctx.set_setting("target_device_name", json!(""));
                            } else {
                                let clean_name = ctx
                                    .available_decks
                                    .iter()
                                    .find(|d| d.device_key == new_key)
                                    .map(|d| d.display_name.clone())
                                    .unwrap_or(new_label);
                                ctx.set_setting("target_device_name", json!(clean_name));
                            }
                            let cur_page = ctx.get_f64("target_page", 1.0).round().max(1.0) as usize;
                            let next_pages = Self::resolve_target_pages(
                                ctx.available_decks,
                                ctx.device_key,
                                ctx.total_pages,
                                &new_key,
                                cur_page,
                            );
                            let clamped = cur_page.clamp(1, next_pages.len().max(1));
                            ctx.set_setting("target_page", json!(clamped));
                            ctx.push(HostCommand::RefreshConfigRows);
                        }
                    }
                }
                2 => {
                    if let Some(s) = change.selected {
                        let target_key = ctx.get_str("target_device_key", "");
                        let pages = Self::resolve_target_pages(
                            ctx.available_decks,
                            ctx.device_key,
                            ctx.total_pages,
                            &target_key,
                            s + 1,
                        );
                        let chosen = (s + 1).clamp(1, pages.len().max(1));
                        ctx.set_setting("target_page", json!(chosen));
                    }
                }
                3 => {
                    if let Some(s) = change.selected {
                        if let Some(name) = ctx.available_profiles.get(s).cloned() {
                            ctx.set_setting("target_profile", json!(name));
                        }
                    }
                }
                4 => {
                    if let Some(s) = change.selected {
                        ctx.set_setting("brightness_op", json!(s));
                        ctx.push(HostCommand::RefreshConfigRows);
                    }
                }
                5 => {
                    if let Some(v) = change.value {
                        ctx.set_setting("brightness_pct", json!(v.round() as u8));
                    }
                }
                6 => {
                    if let Some(s) = change.selected {
                        if let Some(&step_val) = KEY_BRIGHTNESS_STEPS.get(s) {
                            ctx.set_setting("brightness_step", json!(step_val));
                        }
                    }
                }
                7 => {
                    if let Some(a) = change.active {
                        ctx.set_setting("cycle_pages", json!(a));
                    }
                }
                _ => {}
            }
        }
        self.sync_from_settings(ctx);
        self.emit_auto_key_labels(ctx);
        ctx.mark_dirty();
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
            return true;
        }

        let min_d = w.min(h).max(24.0);

        let glyph = match self.mode_idx {
            0 => "▶",
            1 => "◀",
            2 => "#",
            3 => "⇄",
            4 => match self.brightness_op {
                1 => "☀+",
                2 => "☀-",
                _ => "☀",
            },
            _ => "☾",
        };

        let g_sz = if self.mode_idx == 2 {
            (min_d * 0.28).clamp(12.0, 32.0)
        } else {
            (min_d * 0.32).clamp(13.0, 36.0)
        };
        let g_y = if self.mode_idx == 2 {
            h * 0.50 - g_sz * 0.58
        } else {
            h * 0.40 - g_sz * 0.56
        };
        draw_cairo_text(
            cr,
            glyph,
            4.0,
            g_y,
            g_sz,
            (0.659, 0.400, 1.0),
            true,
            pango::Alignment::Center,
            w - 8.0,
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn go_to_page_and_page_switcher_use_custom_page_names() {
        let mut settings = HashMap::new();
        settings.insert("mode".into(), json!(2));
        settings.insert("target_device_key".into(), json!("sd-plus"));
        settings.insert("target_device_name".into(), json!("Stream Deck +"));
        settings.insert("target_page".into(), json!(2));

        let decks = vec![DeckDeviceInfo {
            device_key: "sd-plus".into(),
            display_name: "Stream Deck +".into(),
            page_names: vec!["SD+ Home".into(), "SD+ OBS".into()],
            has_touchscreen: true,
            grid_rows: 2,
            grid_cols: 4,
        }];
        let profiles = vec!["Default Profile".to_string()];

        let mut key_act = DeckControlAction::new();
        {
            let mut ctx = ActionContext::with_decks(
                "key_0",
                &mut settings,
                &profiles,
                "Default Profile",
                0,
                2,
                80,
                "sd-xl",
                &decks,
            );
            key_act.on_load(&mut ctx);
            let auto_lbl = ctx.commands.iter().find_map(|c| match c {
                HostCommand::SetAutoLabels { top, bottom, title } => {
                    Some((top.clone(), bottom.clone(), title.clone()))
                }
                _ => None,
            });
            assert_eq!(
                auto_lbl,
                Some((
                    Some("Stream Deck +".into()),
                    Some("SD+ OBS".into()),
                    "Stream Deck + · SD+ OBS".into()
                ))
            );
        }

        // Page Switcher dial picks up custom page name on load and updates on tick after rename
        let mut dial_settings = HashMap::new();
        dial_settings.insert("dial_mode".into(), json!(1));
        let mut dial_act = DeckControlAction::new();
        {
            let mut ctx = ActionContext::with_decks(
                "dial_0",
                &mut dial_settings,
                &profiles,
                "Default Profile",
                1,
                2,
                80,
                "sd-plus",
                &decks,
            );
            dial_act.on_load(&mut ctx);
            assert_eq!(dial_act.live_page_name, "SD+ OBS");
        }

        let renamed_decks = vec![DeckDeviceInfo {
            device_key: "sd-plus".into(),
            display_name: "Stream Deck +".into(),
            page_names: vec!["SD+ Home".into(), "Studio Live".into()],
            has_touchscreen: true,
            grid_rows: 2,
            grid_cols: 4,
        }];
        {
            let mut ctx = ActionContext::with_decks(
                "dial_0",
                &mut dial_settings,
                &profiles,
                "Default Profile",
                1,
                2,
                80,
                "sd-plus",
                &renamed_decks,
            );
            dial_act.on_tick(&mut ctx);
            assert_eq!(dial_act.live_page_name, "Studio Live");
            assert!(ctx
                .commands
                .iter()
                .any(|c| matches!(c, HostCommand::DirtyVisual)));
        }
    }

    #[test]
    fn next_prev_and_dial_page_switcher_cycle_toggle_defaults_off_and_emits_wrap() {
        let profiles = vec!["Default Profile".to_string()];
        let decks: Vec<DeckDeviceInfo> = vec![];

        fn make_cfg<'a>(
            slot: &'a str,
            settings: &'a HashMap<String, serde_json::Value>,
            profiles: &'a [String],
            decks: &'a [DeckDeviceInfo],
            page_idx: usize,
            dev_key: &'a str,
        ) -> ConfigContext<'a> {
            ConfigContext {
                slot,
                surface: SlotSurface::from_slot(slot),
                settings,
                available_profiles: profiles,
                active_profile_name: "Default Profile",
                current_page_idx: page_idx,
                total_pages: 6,
                current_brightness: 80,
                device_key: dev_key,
                available_decks: decks,
            }
        }

        // 1. Square Key: Next Page (mode 0) defaults to cycle_pages = false
        let mut settings = HashMap::new();
        settings.insert("mode".into(), json!(0));
        let mut key_act = DeckControlAction::new();
        {
            let mut ctx = ActionContext::with_decks(
                "key_0",
                &mut settings,
                &profiles,
                "Default Profile",
                5,
                6,
                80,
                "sd-xl",
                &decks,
            );
            key_act.on_load(&mut ctx);
            key_act.on_key_down(&mut ctx);
            assert!(ctx.commands.iter().any(|c| matches!(
                c,
                HostCommand::SwitchPage {
                    nav: PageNav::Next { wrap: false },
                    target_device_key: None
                }
            )));
        }
        {
            let cfg = make_cfg("key_0", &settings, &profiles, &decks, 5, "sd-xl");
            let rows = key_act.config_rows(&cfg);
            let r7 = rows.iter().find(|r| r.index == 7).expect("cycle row 7");
            assert_eq!(r7.row_type, "SwitchRow");
            assert_eq!(r7.title, "Cycle to First Page");
            assert!(r7.visible);
            assert!(!r7.active);
        }

        // Toggle cycle ON -> Next Page emits wrap: true
        {
            let mut ctx = ActionContext::with_decks(
                "key_0",
                &mut settings,
                &profiles,
                "Default Profile",
                5,
                6,
                80,
                "sd-xl",
                &decks,
            );
            key_act.on_config_changed(
                &mut ctx,
                7,
                ConfigChange {
                    active: Some(true),
                    ..Default::default()
                },
            );
            ctx.commands.clear();
            key_act.on_key_down(&mut ctx);
            assert!(ctx.commands.iter().any(|c| matches!(
                c,
                HostCommand::SwitchPage {
                    nav: PageNav::Next { wrap: true },
                    target_device_key: None
                }
            )));
        }

        // Switch to Previous Page (mode 1) -> unique label & emits Prev { wrap: true }
        {
            let mut ctx = ActionContext::with_decks(
                "key_0",
                &mut settings,
                &profiles,
                "Default Profile",
                0,
                6,
                80,
                "sd-xl",
                &decks,
            );
            key_act.on_config_changed(
                &mut ctx,
                0,
                ConfigChange {
                    selected: Some(1),
                    ..Default::default()
                },
            );
            ctx.commands.clear();
            key_act.on_key_down(&mut ctx);
            assert!(ctx.commands.iter().any(|c| matches!(
                c,
                HostCommand::SwitchPage {
                    nav: PageNav::Prev { wrap: true },
                    target_device_key: None
                }
            )));
        }
        {
            let cfg = make_cfg("key_0", &settings, &profiles, &decks, 0, "sd-xl");
            let rows = key_act.config_rows(&cfg);
            let r7 = rows.iter().find(|r| r.index == 7).expect("cycle row 7");
            assert_eq!(r7.title, "Cycle to Last Page");
            assert!(r7.visible);
            assert!(r7.active);
        }

        // Switch to Go to Page (mode 2) -> cycle row hidden
        settings.insert("mode".into(), json!(2));
        {
            let cfg = make_cfg("key_0", &settings, &profiles, &decks, 0, "sd-xl");
            let rows = key_act.config_rows(&cfg);
            let r7 = rows.iter().find(|r| r.index == 7).expect("cycle row 7");
            assert!(!r7.visible);
        }

        // 2. Dial Page Switcher (dial_mode 1) defaults to cycle_pages = false and respects toggle
        let mut dial_settings = HashMap::new();
        dial_settings.insert("dial_mode".into(), json!(1));
        let mut dial_act = DeckControlAction::new();
        {
            let cfg = make_cfg("dial_0", &dial_settings, &profiles, &decks, 0, "sd-plus");
            let rows = dial_act.config_rows(&cfg);
            let r3 = rows.iter().find(|r| r.index == 3).expect("dial cycle row 3");
            assert_eq!(r3.row_type, "SwitchRow");
            assert_eq!(r3.title, "Cycle Pages");
            assert!(r3.visible);
            assert!(!r3.active);
        }
        {
            let mut ctx = ActionContext::with_decks(
                "dial_0",
                &mut dial_settings,
                &profiles,
                "Default Profile",
                0,
                6,
                80,
                "sd-plus",
                &decks,
            );
            dial_act.on_load(&mut ctx);
            dial_act.on_dial_rotate(&mut ctx, -1);
            assert!(ctx.commands.iter().any(|c| matches!(
                c,
                HostCommand::SwitchPage {
                    nav: PageNav::Prev { wrap: false },
                    target_device_key: None
                }
            )));

            dial_act.on_config_changed(
                &mut ctx,
                3,
                ConfigChange {
                    active: Some(true),
                    ..Default::default()
                },
            );
            dial_act.last_rotate_step = None;
            ctx.commands.clear();
            dial_act.on_dial_rotate(&mut ctx, 1);
            assert!(ctx.commands.iter().any(|c| matches!(
                c,
                HostCommand::SwitchPage {
                    nav: PageNav::Next { wrap: true },
                    target_device_key: None
                }
            )));
        }
    }
}
