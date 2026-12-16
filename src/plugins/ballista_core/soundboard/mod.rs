pub mod decode;
pub mod engine;

use crate::core::plugin_bridge::BridgeConfigRow;
use crate::native_sdk::plugin::{
    make_row, ActionContext, BallistaAction, ConfigChange, ConfigContext, HostCommand, SlotSurface,
};
use crate::plugins::ballista_core::soundboard::decode::{
    format_duration, AudioFileInfo, ClipCache,
};
use crate::plugins::ballista_core::soundboard::engine::{
    normalize_output_target, FadeMode, PlayRequest, SlotPlaybackStatus, SoundboardActionMode,
    SoundboardEngine, DEFAULT_FADE_SECS, FADE_DURATION_OPTIONS,
};
use crate::plugins::ballista_core::system_metrics::{draw_cairo_text, draw_pill};
use crate::plugins::ballista_core::volume::backend::{AudioGraphSnapshot, PipeWireAudioService};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ROW_FILE_PICK: usize = 0;
const ROW_PREVIEW: usize = 1;
const ROW_ACTION_MODE: usize = 2;
const ROW_FADE_MODE: usize = 3;
const ROW_FADE_DURATION: usize = 4;
const ROW_VOLUME: usize = 5;
const ROW_OUTPUT: usize = 6;
const ROW_REFRESH_OUTPUTS: usize = 7;

#[derive(Debug, Clone)]
enum ProbeState {
    Idle,
    Probing(String),
    Ready(String, Result<AudioFileInfo, String>),
}

pub struct SoundboardAction {
    surface: SlotSurface,
    slot_key: String,
    file_path: String,
    mode: SoundboardActionMode,
    fade_mode: FadeMode,
    fade_secs: u8,
    volume: u8,
    output_device: String,
    output_device_label: String,
    audio_service: Arc<PipeWireAudioService>,
    service_acquired: bool,
    engine: Arc<SoundboardEngine>,
    probe_state: Arc<Mutex<ProbeState>>,
    live_status: SlotPlaybackStatus,
    live_global_active: usize,
    last_trigger_at: Option<Instant>,
    last_volume_adjust_at: Option<Instant>,
    last_known_playing: bool,
    last_probe_done_path: String,
}

impl SoundboardAction {
    pub fn new() -> Self {
        Self {
            surface: SlotSurface::Key,
            slot_key: String::new(),
            file_path: String::new(),
            mode: SoundboardActionMode::PlayStop,
            fade_mode: FadeMode::None,
            fade_secs: DEFAULT_FADE_SECS,
            volume: 100,
            output_device: String::new(),
            output_device_label: String::new(),
            audio_service: PipeWireAudioService::global(),
            service_acquired: false,
            engine: SoundboardEngine::global(),
            probe_state: Arc::new(Mutex::new(ProbeState::Idle)),
            live_status: SlotPlaybackStatus::default(),
            live_global_active: 0,
            last_trigger_at: None,
            last_volume_adjust_at: None,
            last_known_playing: false,
            last_probe_done_path: String::new(),
        }
    }

    fn compute_slot_key(device_key: &str, slot: &str) -> String {
        if device_key.is_empty() {
            slot.to_string()
        } else {
            format!("{device_key}::{slot}")
        }
    }

    fn clip_display_name(&self) -> String {
        if self.mode == SoundboardActionMode::StopAll {
            return "Stop All".to_string();
        }
        if self.file_path.trim().is_empty() {
            return "Soundboard".to_string();
        }
        Path::new(&self.file_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "Soundboard".to_string())
    }

    fn build_output_options(
        snap: &AudioGraphSnapshot,
        saved_sink: &str,
        saved_label: &str,
    ) -> Vec<(String, String)> {
        let mut opts: Vec<(String, String)> = Vec::new();
        let default_desc = snap
            .sinks
            .iter()
            .find(|s| s.is_default)
            .map(|s| format!("Default ({})", s.display_name))
            .unwrap_or_else(|| "Default".to_string());
        opts.push((String::new(), default_desc));

        for sink in &snap.sinks {
            let label = if sink.is_default {
                format!("{} (Default)", sink.display_name)
            } else {
                sink.display_name.clone()
            };
            opts.push((sink.node_name.clone(), label));
        }

        let norm_saved = normalize_output_target(saved_sink);
        if !norm_saved.is_empty() && !opts.iter().any(|(id, _)| id == &norm_saved) {
            let fallback = if !saved_label.trim().is_empty() {
                saved_label.trim().to_string()
            } else {
                norm_saved.clone()
            };
            opts.push((norm_saved, format!("{fallback} (Disconnected)")));
        }

        opts
    }

    fn start_probe_if_needed(&self, path_str: &str) {
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            *self.probe_state.lock().unwrap() = ProbeState::Idle;
            return;
        }
        {
            let g = self.probe_state.lock().unwrap();
            match &*g {
                ProbeState::Probing(p) if p == trimmed => return,
                ProbeState::Ready(p, _) if p == trimmed => return,
                _ => {}
            }
        }
        *self.probe_state.lock().unwrap() = ProbeState::Probing(trimmed.to_string());
        let st = self.probe_state.clone();
        let owned = trimmed.to_string();
        std::thread::Builder::new()
            .name("ballista-sb-probe".into())
            .spawn(move || {
                let res = ClipCache::global().probe_cached(Path::new(&owned));
                let mut g = st.lock().unwrap();
                if matches!(&*g, ProbeState::Probing(p) if p == &owned) {
                    *g = ProbeState::Ready(owned, res);
                }
            })
            .ok();
    }

    fn probed_info_for(&self, path_str: &str) -> Option<Result<AudioFileInfo, String>> {
        let g = self.probe_state.lock().unwrap();
        if let ProbeState::Ready(p, res) = &*g {
            if p == path_str.trim() {
                return Some(res.clone());
            }
        }
        None
    }

    fn is_probing(&self) -> bool {
        matches!(&*self.probe_state.lock().unwrap(), ProbeState::Probing(_))
    }

    fn sync_from_settings(&mut self, ctx: &ActionContext) {
        self.surface = ctx.surface;
        self.slot_key = Self::compute_slot_key(ctx.device_key, ctx.slot);
        let prev_path = self.file_path.clone();
        self.file_path = ctx.get_str("file_path", "");
        self.mode = SoundboardActionMode::from_str(&ctx.get_str("action_mode", "play_stop"));
        self.fade_mode = FadeMode::from_str(&ctx.get_str("fade_mode", "none"));
        self.fade_secs = (ctx.get_f64("fade_secs", DEFAULT_FADE_SECS as f64).round() as i32)
            .clamp(1, 5) as u8;
        self.volume = (ctx.get_f64("volume", 100.0).round() as i32).clamp(0, 100) as u8;
        self.output_device = normalize_output_target(&ctx.get_str("output_device", ""));
        self.output_device_label = ctx.get_str("output_device_label", "");

        if prev_path != self.file_path {
            // Stop previous clip on this key if the user swapped in a different audio file
            if !prev_path.is_empty() && self.engine.has_active_voices(&self.slot_key) {
                self.engine.hard_stop_slot(&self.slot_key);
            }
            self.start_probe_if_needed(&self.file_path);
        } else if !self.file_path.is_empty() && self.probed_info_for(&self.file_path).is_none() {
            self.start_probe_if_needed(&self.file_path);
        }

        self.live_status = self.engine.slot_status(&self.slot_key);
        self.live_global_active = self.engine.total_active_voices();
        self.last_known_playing = self.live_status.is_playing;
    }

    fn build_play_request(&self) -> PlayRequest {
        PlayRequest {
            slot_key: self.slot_key.clone(),
            file_path: PathBuf::from(self.file_path.trim()),
            mode: self.mode,
            fade_mode: self.fade_mode,
            fade_secs: self.fade_secs,
            volume_pct: self.volume,
            output_sink: self.output_device.clone(),
        }
    }

    fn emit_auto_title(&self, ctx: &mut ActionContext) {
        if ctx.surface != SlotSurface::Key {
            return;
        }
        ctx.push(HostCommand::SetAutoTitle(self.clip_display_name()));
    }

    fn render_key_visual(&self, cr: &cairo::Context, w: f64, h: f64) {
        let min_d = w.min(h).max(24.0);
        let cx = w / 2.0;
        let cy = h * 0.44;

        // Shared Soundboard Pad geometry (matches Elgato's iconic rounded pad + twin top LEDs)
        let pad_w = min_d * 0.54;
        let pad_h = min_d * 0.43;
        let pad_x = cx - pad_w / 2.0;
        let pad_y = cy - pad_h / 2.0;
        let pad_r = (min_d * 0.085).clamp(4.0, 10.0);
        let border_w = (min_d * 0.044).clamp(2.2, 5.2);

        if self.mode == SoundboardActionMode::StopAll {
            let active = self.live_global_active > 0;
            if active {
                let glow = cairo::RadialGradient::new(cx, cy, min_d * 0.05, cx, cy, min_d * 0.56);
                glow.add_color_stop_rgba(0.0, 0.937, 0.267, 0.267, 0.36);
                glow.add_color_stop_rgba(1.0, 0.937, 0.267, 0.267, 0.0);
                let _ = cr.set_source(&glow);
                let _ = cr.paint();
            }

            // Pad frame
            draw_pill(cr, pad_x, pad_y, pad_w, pad_h, pad_r);
            cr.set_source_rgba(0.09, 0.09, 0.11, 0.92);
            let _ = cr.fill_preserve();
            cr.set_line_width(border_w);
            if active {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
            } else {
                cr.set_source_rgba(0.84, 0.84, 0.90, 0.72);
            }
            let _ = cr.stroke();

            // Twin crimson LED pills along top inside edge
            let led_h = (pad_h * 0.115).clamp(2.4, 5.0);
            let led_y = pad_y + pad_h * 0.16;
            let led_alpha = if active { 0.98 } else { 0.55 };
            cr.set_source_rgba(0.95, 0.30, 0.30, led_alpha);
            draw_pill(cr, pad_x + pad_w * 0.15, led_y, pad_w * 0.30, led_h, led_h / 2.0);
            let _ = cr.fill();
            draw_pill(cr, pad_x + pad_w * 0.69, led_y, pad_w * 0.16, led_h, led_h / 2.0);
            let _ = cr.fill();

            // Centered Stop square inside pad
            let sq = pad_h * 0.36;
            let sq_cy = pad_y + pad_h * 0.62;
            draw_pill(cr, cx - sq / 2.0, sq_cy - sq / 2.0, sq, sq, (sq * 0.18).max(1.8));
            if active {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
            } else {
                cr.set_source_rgba(0.88, 0.88, 0.94, 0.78);
            }
            let _ = cr.fill();

            // Active voices count badge top-right
            if self.live_global_active > 0 {
                let badge = format!("{}", self.live_global_active);
                let bw = (min_d * 0.22).max(18.0);
                let bh = (min_d * 0.16).max(14.0);
                let bx = w - bw - 6.0;
                let by = 6.0;
                draw_pill(cr, bx, by, bw, bh, bh / 2.0);
                cr.set_source_rgba(0.937, 0.267, 0.267, 0.94);
                let _ = cr.fill();
                draw_cairo_text(
                    cr,
                    &badge,
                    bx,
                    by + 1.0,
                    (bh * 0.62).clamp(7.5, 11.0),
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    bw,
                );
            }
            return;
        }

        let has_file = !self.file_path.trim().is_empty();
        let playing = self.live_status.is_playing;
        let fading = self.live_status.is_fading_out;
        let level = self.live_status.level as f64;

        // Ambient glow behind pad when actively playing
        if playing {
            let (gr, gg, gb) = if fading {
                (0.96, 0.62, 0.04) // Amber during fade-out
            } else {
                (0.133, 0.773, 0.369) // Signature Soundboard emerald green glow
            };
            let pulse = 0.24 + level * 0.24;
            let glow = cairo::RadialGradient::new(cx, cy, min_d * 0.04, cx, cy, min_d * 0.56);
            glow.add_color_stop_rgba(0.0, gr, gg, gb, pulse);
            glow.add_color_stop_rgba(1.0, gr, gg, gb, 0.0);
            let _ = cr.set_source(&glow);
            let _ = cr.paint();
        }

        // Top-edge slim progress bar (never collides with Appearance Bottom Title!)
        if playing {
            let pad = (w * 0.10).max(7.0);
            let bar_w = (w - pad * 2.0).max(16.0);
            let bar_h = (min_d * 0.042).clamp(3.0, 5.0);
            let bar_y = (h * 0.075).max(6.0);
            draw_pill(cr, pad, bar_y, bar_w, bar_h, bar_h / 2.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.18);
            let _ = cr.fill();

            let frac = (self.live_status.progress as f64).clamp(0.0, 1.0);
            let fill_w = (bar_w * frac).max(bar_h).min(bar_w);
            draw_pill(cr, pad, bar_y, fill_w, bar_h, bar_h / 2.0);
            if fading {
                cr.set_source_rgba(0.98, 0.72, 0.18, 0.96);
            } else {
                cr.set_source_rgba(0.20, 0.86, 0.46, 0.98);
            }
            let _ = cr.fill();
        }

        // Rounded Soundboard Pad frame (matching Elgato's iconic Play Audio key glyph)
        draw_pill(cr, pad_x, pad_y, pad_w, pad_h, pad_r);
        cr.set_source_rgba(0.09, 0.09, 0.11, 0.92);
        let _ = cr.fill_preserve();
        cr.set_line_width(border_w);
        if playing {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
        } else if has_file {
            cr.set_source_rgba(0.95, 0.95, 0.98, 0.94);
        } else {
            cr.set_source_rgba(0.72, 0.72, 0.80, 0.70);
        }
        let _ = cr.stroke();

        // Twin top LED indicator pills (signature Elgato emerald green; amber when fading out)
        let led_h = (pad_h * 0.115).clamp(2.4, 5.0);
        let led_y = pad_y + pad_h * 0.16;
        let (lr, lg, lb, la) = if playing && fading {
            (0.98, 0.72, 0.18, 0.98)
        } else if playing {
            (0.22, 0.90, 0.48, 1.0)
        } else if has_file {
            (0.18, 0.80, 0.42, 0.92)
        } else {
            (0.18, 0.76, 0.40, 0.48)
        };
        cr.set_source_rgba(lr, lg, lb, la);
        draw_pill(cr, pad_x + pad_w * 0.15, led_y, pad_w * 0.30, led_h, led_h / 2.0);
        let _ = cr.fill();
        draw_pill(cr, pad_x + pad_w * 0.69, led_y, pad_w * 0.16, led_h, led_h / 2.0);
        let _ = cr.fill();

        // Inner center graphic: live audio-reactive equalizer bars when playing, Play triangle when idle
        let glyph_cy = pad_y + pad_h * 0.62;
        if playing {
            let lvl = level.clamp(0.15, 1.0);
            let phase = (self.live_status.elapsed_secs * 11.0).sin().abs();
            let weights = [
                (lvl * (0.50 + 0.50 * phase)).clamp(0.20, 1.0),
                (lvl * (0.88 + 0.12 * (1.0 - phase))).clamp(0.28, 1.0),
                (lvl * (0.65 + 0.35 * phase)).clamp(0.22, 1.0),
                (lvl * (0.45 + 0.55 * (1.0 - phase))).clamp(0.20, 1.0),
            ];
            let bar_w = (pad_w * 0.09).clamp(2.5, 5.5);
            let gap = (pad_w * 0.06).clamp(1.8, 4.0);
            let total_bw = weights.len() as f64 * bar_w + (weights.len() - 1) as f64 * gap;
            let start_x = cx - total_bw / 2.0;
            let max_bh = pad_h * 0.42;
            let base_y = glyph_cy + max_bh / 2.0;
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
            for (i, &wt) in weights.iter().enumerate() {
                let bh = (max_bh * wt).max(bar_w);
                draw_pill(
                    cr,
                    start_x + i as f64 * (bar_w + gap),
                    base_y - bh,
                    bar_w,
                    bh,
                    bar_w / 2.0,
                );
                let _ = cr.fill();
            }
        } else {
            let tri_h = pad_h * 0.42;
            let tri_w = tri_h * 0.88;
            let tx = cx - tri_w * 0.42;
            if has_file {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
            } else {
                cr.set_source_rgba(0.80, 0.80, 0.88, 0.70);
            }
            cr.new_path();
            cr.move_to(tx, glyph_cy - tri_h / 2.0);
            cr.line_to(tx + tri_w, glyph_cy);
            cr.line_to(tx, glyph_cy + tri_h / 2.0);
            cr.close_path();
            let _ = cr.fill();
        }

        // Top-right badge for Loop mode or multi-voice Overlap count
        if self.live_status.active_voices > 1 {
            let badge = format!("×{}", self.live_status.active_voices);
            let bw = (min_d * 0.26).max(20.0);
            let bh = (min_d * 0.15).max(13.0);
            let bx = w - bw - 5.0;
            let by = if playing { (h * 0.14).max(13.0) } else { 6.0 };
            draw_pill(cr, bx, by, bw, bh, bh / 2.0);
            cr.set_source_rgba(0.18, 0.80, 0.42, 0.94);
            let _ = cr.fill();
            draw_cairo_text(
                cr,
                &badge,
                bx,
                by + 0.5,
                (bh * 0.60).clamp(7.5, 10.5),
                (1.0, 1.0, 1.0),
                true,
                pango::Alignment::Center,
                bw,
            );
        } else if self.mode == SoundboardActionMode::LoopStop {
            let icon_y = if playing { (h * 0.14).max(13.0) } else { 6.0 };
            draw_cairo_text(
                cr,
                "↻",
                w - 22.0,
                icon_y,
                (min_d * 0.135).clamp(9.0, 14.0),
                if playing {
                    (0.24, 0.88, 0.52)
                } else {
                    (0.72, 0.72, 0.84)
                },
                true,
                pango::Alignment::Right,
                16.0,
            );
        }
    }

    fn render_dial_card(&self, cr: &cairo::Context, w: f64, h: f64) {
        let pad_x = 12.0;
        let playing = self.live_status.is_playing;
        let fading = self.live_status.is_fading_out;
        let is_stop_all = self.mode == SoundboardActionMode::StopAll;

        let (ar, ag, ab) = if is_stop_all {
            (0.937, 0.267, 0.267)
        } else if fading {
            (0.98, 0.72, 0.18)
        } else if playing && self.mode == SoundboardActionMode::LoopStop {
            (0.20, 0.86, 0.48)
        } else {
            (0.659, 0.400, 1.0)
        };

        // Top row: Mode badge (left) + Volume% or Active Count (right)
        let top_left = if playing {
            if fading {
                "FADING OUT".to_string()
            } else if self.live_status.active_voices > 1 {
                format!("PLAYING ×{}", self.live_status.active_voices)
            } else if self.mode == SoundboardActionMode::LoopStop {
                "LOOPING".to_string()
            } else {
                "PLAYING".to_string()
            }
        } else {
            self.mode.short_badge().to_string()
        };

        draw_cairo_text(
            cr,
            &top_left,
            pad_x,
            h * 0.10,
            (h * 0.115).clamp(8.5, 11.5),
            (ar, ag, ab),
            true,
            pango::Alignment::Left,
            w * 0.62,
        );

        let top_right = if is_stop_all {
            format!("{} active", self.live_global_active)
        } else {
            format!("{}%", self.volume)
        };
        draw_cairo_text(
            cr,
            &top_right,
            w * 0.55,
            h * 0.09,
            (h * 0.135).clamp(9.5, 14.0),
            (0.92, 0.92, 0.98),
            true,
            pango::Alignment::Right,
            w * 0.45 - pad_x,
        );

        // Middle: Clip title + live audio-reactive equalizer bars when playing
        let title = if is_stop_all {
            "Stop All Audio".to_string()
        } else if self.file_path.trim().is_empty() {
            "No Audio File".to_string()
        } else {
            self.clip_display_name()
        };
        let eq_w = if playing { 26.0 } else { 0.0 };
        let title_sz = (h * 0.17).clamp(11.0, 17.5);
        draw_cairo_text(
            cr,
            &title,
            pad_x,
            h * 0.34,
            title_sz,
            if self.file_path.trim().is_empty() && !is_stop_all {
                (0.62, 0.62, 0.72)
            } else {
                (1.0, 1.0, 1.0)
            },
            true,
            pango::Alignment::Left,
            (w - pad_x * 2.0 - eq_w).max(24.0),
        );

        if playing {
            let level = (self.live_status.level as f64).clamp(0.12, 1.0);
            let phase = (self.live_status.elapsed_secs * 11.0).sin().abs();
            let weights = [
                (level * (0.55 + 0.45 * phase)).clamp(0.18, 1.0),
                (level * (0.85 + 0.15 * (1.0 - phase))).clamp(0.25, 1.0),
                (level * (0.45 + 0.55 * (1.0 - phase))).clamp(0.18, 1.0),
                (level * (0.70 + 0.30 * phase)).clamp(0.20, 1.0),
            ];
            let bar_w = 3.5;
            let gap = 2.5;
            let max_bh = h * 0.24;
            let base_y = h * 0.56;
            let sx = w - pad_x - (weights.len() as f64 * (bar_w + gap) - gap);
            cr.set_source_rgba(ar, ag, ab, 0.96);
            for (i, &wt) in weights.iter().enumerate() {
                let bh = (max_bh * wt).max(3.0);
                draw_pill(
                    cr,
                    sx + i as f64 * (bar_w + gap),
                    base_y - bh,
                    bar_w,
                    bh,
                    1.75,
                );
                let _ = cr.fill();
            }
        }

        // Bottom bar: show volume bar while adjusting volume or idle, progress bar while playing
        let show_vol_bar = !is_stop_all
            && (!playing
                || self
                    .last_volume_adjust_at
                    .map(|t| t.elapsed() < Duration::from_millis(1600))
                    .unwrap_or(false));

        let bar_w = (w - pad_x * 2.0).max(24.0);
        let bar_h = (h * 0.10).clamp(6.0, 10.0);
        let bar_y = h * 0.66;
        let r = bar_h / 2.0;

        if !is_stop_all {
            draw_pill(cr, pad_x, bar_y, bar_w, bar_h, r);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.14);
            let _ = cr.fill();

            let frac = if show_vol_bar {
                self.volume as f64 / 100.0
            } else {
                (self.live_status.progress as f64).clamp(0.0, 1.0)
            };
            if frac > 0.0 {
                let fill_w = (bar_w * frac).max(bar_h).min(bar_w);
                draw_pill(cr, pad_x, bar_y, fill_w, bar_h, r);
                cr.set_source_rgba(ar, ag, ab, 0.95);
                let _ = cr.fill();
            }
        }

        // Footer hint / live time readout
        let footer = if is_stop_all {
            if self.live_global_active > 0 {
                "Press dial to silence all sounds".to_string()
            } else {
                "No sounds playing".to_string()
            }
        } else if playing {
            if let Some(dur) = self.live_status.duration_secs {
                format!(
                    "{} / {}",
                    format_duration(self.live_status.elapsed_secs),
                    format_duration(dur)
                )
            } else {
                format_duration(self.live_status.elapsed_secs)
            }
        } else if let Some(ref err) = self.live_status.last_error {
            err.clone()
        } else if self.file_path.trim().is_empty() {
            "Choose WAV, FLAC, MP3, or M4A".to_string()
        } else {
            "Press to play · Rotate volume".to_string()
        };

        draw_cairo_text(
            cr,
            &footer,
            pad_x,
            h * 0.80,
            (h * 0.105).clamp(7.5, 10.5),
            (0.66, 0.66, 0.78),
            false,
            pango::Alignment::Center,
            w - pad_x * 2.0,
        );
    }
}

impl Drop for SoundboardAction {
    fn drop(&mut self) {
        if self.service_acquired {
            self.audio_service.release();
            self.service_acquired = false;
        }
    }
}

impl BallistaAction for SoundboardAction {
    fn on_load(&mut self, ctx: &mut ActionContext) {
        if !self.service_acquired {
            self.audio_service.acquire();
            self.service_acquired = true;
            if self.audio_service.snapshot().sinks.is_empty() {
                self.audio_service.request_refresh();
            }
        }
        self.sync_from_settings(ctx);
        self.emit_auto_title(ctx);
        ctx.mark_dirty();
    }

    fn on_key_down(&mut self, ctx: &mut ActionContext) {
        self.sync_from_settings(ctx);
        self.last_trigger_at = Some(Instant::now());
        self.engine.trigger(self.build_play_request());
        self.live_status = self.engine.slot_status(&self.slot_key);
        self.live_global_active = self.engine.total_active_voices();
        ctx.mark_dirty();
        ctx.push(HostCommand::RefreshConfigRows);
    }

    fn on_dial_press(&mut self, ctx: &mut ActionContext) {
        self.on_key_down(ctx);
    }

    fn on_dial_rotate(&mut self, ctx: &mut ActionContext, delta: i32) {
        if delta == 0 || self.mode == SoundboardActionMode::StopAll {
            return;
        }
        let next = (self.volume as i32 + delta * 5).clamp(0, 100) as u8;
        if next != self.volume {
            self.volume = next;
            self.last_volume_adjust_at = Some(Instant::now());
            ctx.set_setting("volume", json!(next));
            self.engine.update_slot_volume(&self.slot_key, next);
            ctx.mark_dirty();
            ctx.push(HostCommand::RefreshConfigRows);
        }
    }

    fn tick_interval(&self) -> Option<Duration> {
        if self.mode == SoundboardActionMode::StopAll {
            if self.live_global_active > 0 || self.engine.total_active_voices() > 0 {
                return Some(Duration::from_millis(80));
            }
            return Some(Duration::from_millis(300));
        }

        if self.live_status.is_playing
            || self.engine.has_active_voices(&self.slot_key)
            || self.is_probing()
        {
            return Some(Duration::from_millis(50));
        }

        if let Some(t) = self.last_trigger_at {
            if t.elapsed() < Duration::from_millis(1200) {
                return Some(Duration::from_millis(50));
            }
        }
        if let Some(t) = self.last_volume_adjust_at {
            if t.elapsed() < Duration::from_millis(1800) {
                return Some(Duration::from_millis(100));
            }
        }

        None
    }

    fn on_tick(&mut self, ctx: &mut ActionContext) {
        if self.mode == SoundboardActionMode::StopAll {
            let cur = self.engine.total_active_voices();
            if cur != self.live_global_active {
                self.live_global_active = cur;
                ctx.mark_dirty();
            }
            return;
        }

        // Check if async file metadata probe finished so inspector subtitle updates immediately
        if !self.file_path.is_empty() && self.last_probe_done_path != self.file_path {
            if self.probed_info_for(&self.file_path).is_some() {
                self.last_probe_done_path = self.file_path.clone();
                ctx.push(HostCommand::RefreshConfigRows);
                ctx.mark_dirty();
            }
        }

        let next_status = self.engine.slot_status(&self.slot_key);
        let playing_toggled = next_status.is_playing != self.last_known_playing
            || next_status.is_fading_out != self.live_status.is_fading_out
            || next_status.last_error != self.live_status.last_error;

        let visual_changed = next_status.is_playing
            || playing_toggled
            || next_status.active_voices != self.live_status.active_voices
            || self
                .last_volume_adjust_at
                .map(|t| t.elapsed() < Duration::from_millis(1800))
                .unwrap_or(false);

        self.live_status = next_status;
        self.last_known_playing = self.live_status.is_playing;

        if visual_changed {
            ctx.mark_dirty();
        }
        if playing_toggled {
            ctx.push(HostCommand::RefreshConfigRows);
        }
    }

    fn config_rows(&self, ctx: &ConfigContext) -> Vec<BridgeConfigRow> {
        let mode = SoundboardActionMode::from_str(&ctx.get_str("action_mode", "play_stop"));
        let is_stop_all = mode == SoundboardActionMode::StopAll;
        let file_path = ctx.get_str("file_path", "");
        let fade_mode = FadeMode::from_str(&ctx.get_str("fade_mode", "none"));
        let fade_secs = (ctx.get_f64("fade_secs", DEFAULT_FADE_SECS as f64).round() as i32)
            .clamp(1, 5) as u8;
        let volume = (ctx.get_f64("volume", 100.0).round() as i32).clamp(0, 100) as f64;
        let output_sink = normalize_output_target(&ctx.get_str("output_device", ""));
        let output_label = ctx.get_str("output_device_label", "");

        let slot_key = Self::compute_slot_key(ctx.device_key, ctx.slot);
        let live = self.engine.slot_status(&slot_key);

        // Row 0: File picker button + metadata subtitle
        let mut r0 = make_row(ROW_FILE_PICK, "ButtonRow", "File");
        let has_file = !file_path.trim().is_empty();
        r0.button_label = if has_file {
            "Change Audio...".into()
        } else {
            "Choose Audio...".into()
        };
        r0.suggested = !has_file;
        r0.subtitle = if !has_file {
            "Supports WAV, FLAC, MP3, and M4A (WAV/FLAC recommended for lowest CPU)".into()
        } else {
            let fname = Path::new(&file_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&file_path);
            let mut info_text = if let Some(ref err) = live.last_error {
                format!("{fname} — ⚠ {err}")
            } else if let Some(res) = self.probed_info_for(&file_path) {
                match res {
                    Ok(info) => format!("{fname} · {}", info.summary_badge()),
                    Err(e) => format!("{fname} — ⚠ {e}"),
                }
            } else {
                fname.to_string()
            };
            if live.is_playing {
                if live.is_fading_out {
                    info_text.push_str(" · Fading out");
                } else if live.is_looping {
                    info_text.push_str(" · Looping");
                } else if live.active_voices > 1 {
                    info_text.push_str(&format!(" · Playing ×{}", live.active_voices));
                } else {
                    info_text.push_str(" · Playing");
                }
            }
            info_text
        };
        r0.visible = !is_stop_all;

        // Row 1: Inline Preview Play / Stop button (right next to File button, 1:1 with Elgato!)
        let mut r1 = make_row(ROW_PREVIEW, "ButtonRow", "");
        r1.inline = true;
        r1.button_icon = if live.is_playing {
            "media-playback-stop-symbolic".into()
        } else {
            "media-playback-start-symbolic".into()
        };
        r1.subtitle = if live.is_playing {
            "Stop preview".into()
        } else {
            "Preview sound".into()
        };
        r1.sensitive = has_file;
        r1.visible = !is_stop_all;

        // Row 2: Action playback behavior (Play/Stop, Play/Overlap, Play/Restart, Loop/Stop, Stop All)
        let mut r2 = make_row(ROW_ACTION_MODE, "ComboRow", "Action");
        r2.options = SoundboardActionMode::LABELS
            .iter()
            .map(|s| s.to_string())
            .collect();
        r2.selected = mode.index();

        // Row 3: Fade mode (No Fade / Fade In / Fade Out / Fade In & Out)
        let mut r3 = make_row(ROW_FADE_MODE, "ComboRow", "Fade");
        if is_stop_all {
            r3.options = FadeMode::STOP_ALL_LABELS
                .iter()
                .map(|s| s.to_string())
                .collect();
            r3.selected = if fade_mode.has_fade_out() { 1 } else { 0 };
        } else {
            r3.options = FadeMode::LABELS.iter().map(|s| s.to_string()).collect();
            r3.selected = fade_mode.index();
        }

        // Row 4: Fade Duration (1 to 5 seconds — exact Elgato Soundboard range!)
        let mut r4 = make_row(ROW_FADE_DURATION, "ComboRow", "Fade Duration");
        r4.options = FADE_DURATION_OPTIONS
            .iter()
            .map(|&s| {
                if s == 1 {
                    "1 second".to_string()
                } else {
                    format!("{s} seconds")
                }
            })
            .collect();
        r4.selected = (fade_secs.clamp(1, 5) - 1) as usize;
        r4.visible = if is_stop_all {
            fade_mode.has_fade_out()
        } else {
            fade_mode != FadeMode::None
        };

        // Row 5: Volume slider (0% – 100%)
        let mut r5 = make_row(ROW_VOLUME, "ScaleRow", "Volume");
        r5.min = 0.0;
        r5.max = 100.0;
        r5.step = 1.0;
        r5.digits = 0;
        r5.value = volume;
        r5.visible = !is_stop_all;

        // Row 6: Output audio device routing (Default + all live PipeWire Audio/Sink devices)
        let snap = self.audio_service.snapshot();
        let out_opts = Self::build_output_options(&snap, &output_sink, &output_label);
        let mut r6 = make_row(ROW_OUTPUT, "ComboRow", "Output");
        r6.options = out_opts.iter().map(|(_, lbl)| lbl.clone()).collect();
        r6.selected = out_opts
            .iter()
            .position(|(id, _)| id == &output_sink)
            .unwrap_or(0);
        r6.visible = !is_stop_all;

        // Row 7: Inline Refresh PipeWire outputs button
        let mut r7 = make_row(ROW_REFRESH_OUTPUTS, "ButtonRow", "");
        r7.inline = true;
        r7.button_icon = "view-refresh-symbolic".into();
        r7.subtitle = "Refresh audio output devices".into();
        r7.visible = !is_stop_all;

        vec![r0, r1, r2, r3, r4, r5, r6, r7]
    }

    fn on_config_changed(&mut self, ctx: &mut ActionContext, row_idx: usize, change: ConfigChange) {
        match row_idx {
            ROW_ACTION_MODE => {
                if let Some(sel) = change.selected {
                    let next_mode = SoundboardActionMode::from_index(sel);
                    ctx.set_setting("action_mode", json!(next_mode.as_str()));
                    self.mode = next_mode;
                    self.emit_auto_title(ctx);
                    ctx.push(HostCommand::RefreshConfigRows);
                }
            }
            ROW_FADE_MODE => {
                if let Some(sel) = change.selected {
                    let next_fade = if self.mode == SoundboardActionMode::StopAll {
                        if sel == 1 {
                            FadeMode::FadeOut
                        } else {
                            FadeMode::None
                        }
                    } else {
                        FadeMode::from_index(sel)
                    };
                    ctx.set_setting("fade_mode", json!(next_fade.as_str()));
                    self.fade_mode = next_fade;
                    self.engine
                        .update_slot_fade(&self.slot_key, self.fade_mode, self.fade_secs);
                    ctx.push(HostCommand::RefreshConfigRows);
                }
            }
            ROW_FADE_DURATION => {
                if let Some(sel) = change.selected {
                    if let Some(&secs) = FADE_DURATION_OPTIONS.get(sel) {
                        ctx.set_setting("fade_secs", json!(secs));
                        self.fade_secs = secs;
                        self.engine
                            .update_slot_fade(&self.slot_key, self.fade_mode, self.fade_secs);
                    }
                }
            }
            ROW_VOLUME => {
                if let Some(val) = change.value {
                    let v = (val.round() as i32).clamp(0, 100) as u8;
                    ctx.set_setting("volume", json!(v));
                    self.volume = v;
                    self.engine.update_slot_volume(&self.slot_key, v);
                }
            }
            ROW_OUTPUT => {
                if let Some(sel) = change.selected {
                    let snap = self.audio_service.snapshot();
                    let cur_sink = normalize_output_target(&ctx.get_str("output_device", ""));
                    let cur_lbl = ctx.get_str("output_device_label", "");
                    let opts = Self::build_output_options(&snap, &cur_sink, &cur_lbl);
                    if let Some((node_id, _)) = opts.get(sel).cloned() {
                        let clean_label = if node_id.is_empty() {
                            String::new()
                        } else {
                            snap.sinks
                                .iter()
                                .find(|s| s.node_name == node_id)
                                .map(|s| s.display_name.clone())
                                .unwrap_or_else(|| cur_lbl.clone())
                        };
                        ctx.set_setting("output_device", json!(node_id));
                        ctx.set_setting("output_device_label", json!(clean_label));
                    }
                }
            }
            _ => {}
        }
        self.sync_from_settings(ctx);
        ctx.mark_dirty();
    }

    fn on_button_clicked(&mut self, ctx: &mut ActionContext, row_idx: usize) {
        self.sync_from_settings(ctx);
        match row_idx {
            ROW_FILE_PICK => {
                ctx.push(HostCommand::OpenAudioPicker {
                    setting_key: "file_path".into(),
                });
            }
            ROW_PREVIEW => {
                self.last_trigger_at = Some(Instant::now());
                self.engine.toggle_preview(self.build_play_request());
                self.live_status = self.engine.slot_status(&self.slot_key);
                ctx.mark_dirty();
                ctx.push(HostCommand::RefreshConfigRows);
            }
            ROW_REFRESH_OUTPUTS => {
                self.audio_service.request_refresh();
                ctx.push(HostCommand::RefreshConfigRows);
            }
            _ => {}
        }
    }

    fn render_visual_for_surface(
        &self,
        cr: &cairo::Context,
        w: f64,
        h: f64,
        surface: SlotSurface,
    ) -> bool {
        match surface {
            SlotSurface::Dial => self.render_dial_card(cr, w, h),
            _ => self.render_key_visual(cr, w, h),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::ballista_core::soundboard::decode::{
        decode_clip_to_pcm, is_supported_audio_extension, probe_audio_file, DecodedClip,
        StereoResampler, OUTPUT_CHANNELS, OUTPUT_SAMPLE_RATE,
    };
    use crate::plugins::ballista_core::soundboard::engine::{
        build_pw_play_args, mix_voices_block, parse_pw_play_help, select_backend_order, soft_clip,
        volume_pct_to_gain, ActiveVoice, AudioBackend, PwPlayCaps, MIX_BLOCK_FRAMES,
    };
    use crate::plugins::ballista_core::volume::backend::AudioDeviceEntry;
    use std::collections::HashMap;
    use std::process::Command;

    /// Generates a genuine, valid RIFF PCM 16-bit WAV file in memory (zero external tools needed).
    fn generate_test_wav_bytes(sample_rate: u32, channels: u16, duration_secs: f32) -> Vec<u8> {
        let total_frames = (sample_rate as f32 * duration_secs) as usize;
        let bits_per_sample: u16 = 16;
        let block_align = channels * (bits_per_sample / 8);
        let byte_rate = sample_rate * block_align as u32;
        let data_size = (total_frames * block_align as usize) as u32;

        let mut buf = Vec::with_capacity(44 + data_size as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_size).to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits_per_sample.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_size.to_le_bytes());

        for i in 0..total_frames {
            let t = i as f32 / sample_rate as f32;
            let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.6;
            let sample_i16 = (s * 32767.0) as i16;
            for _ in 0..channels {
                buf.extend_from_slice(&sample_i16.to_le_bytes());
            }
        }
        buf
    }

    fn make_constant_clip(frames: usize, amp: f32) -> Arc<DecodedClip> {
        Arc::new(DecodedClip {
            info: AudioFileInfo {
                format_label: "WAV".into(),
                sample_rate: OUTPUT_SAMPLE_RATE,
                channels: 2,
                duration_secs: Some(frames as f64 / OUTPUT_SAMPLE_RATE as f64),
            },
            samples: vec![amp; frames * OUTPUT_CHANNELS],
        })
    }

    #[test]
    fn supported_extensions_cover_wav_flac_mp3_and_m4a() {
        assert!(is_supported_audio_extension(Path::new("sfx.wav")));
        assert!(is_supported_audio_extension(Path::new("SFX.WAV")));
        assert!(is_supported_audio_extension(Path::new("track.flac")));
        assert!(is_supported_audio_extension(Path::new("horn.mp3")));
        assert!(is_supported_audio_extension(Path::new("voice.m4a")));
        assert!(is_supported_audio_extension(Path::new("VOICE.M4A")));
        assert!(!is_supported_audio_extension(Path::new("image.png")));
        assert!(!is_supported_audio_extension(Path::new("notes.txt")));
    }

    #[test]
    fn decodes_wav_flac_mp3_and_m4a_to_48khz_stereo_pcm() {
        let dir = std::env::temp_dir().join(format!(
            "ballista_sb_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);

        // 1. Real 44.1 kHz mono WAV -> must resample cleanly to 48 kHz stereo!
        let wav_path = dir.join("tone.wav");
        std::fs::write(&wav_path, generate_test_wav_bytes(44_100, 1, 0.25)).unwrap();

        let wav_info = probe_audio_file(&wav_path).expect("probe WAV");
        assert_eq!(wav_info.format_label, "WAV");
        assert_eq!(wav_info.sample_rate, 44_100);
        assert_eq!(wav_info.channels, 1);

        let wav_clip = decode_clip_to_pcm(&wav_path, 48_000 * 10)
            .expect("decode WAV")
            .expect("WAV cached clip");
        assert!(wav_clip.total_frames() > 11_000 && wav_clip.total_frames() < 13_000);
        assert!(wav_clip.samples.iter().any(|&s| s.abs() > 0.2));

        // 2. If ffmpeg is available on host, also generate & verify genuine FLAC, MP3, M4A (AAC) & M4A (ALAC)!
        if Command::new("ffmpeg").arg("-version").output().is_ok() {
            let formats: &[(&str, &[&str], &str)] = &[
                ("tone.flac", &["-c:a", "flac"], "FLAC"),
                ("tone.mp3", &["-c:a", "libmp3lame", "-b:a", "128k"], "MP3"),
                ("tone_aac.m4a", &["-c:a", "aac", "-b:a", "128k"], "M4A (AAC)"),
                ("tone_alac.m4a", &["-c:a", "alac"], "M4A (ALAC)"),
            ];

            for (fname, codec_args, expected_label) in formats {
                let out_path = dir.join(fname);
                let mut cmd = Command::new("ffmpeg");
                cmd.args(["-y", "-v", "error", "-i"])
                    .arg(&wav_path)
                    .args(*codec_args)
                    .arg(&out_path);
                if cmd.status().map(|s| s.success()).unwrap_or(false) {
                    let info = probe_audio_file(&out_path)
                        .unwrap_or_else(|e| panic!("probe {fname} failed: {e}"));
                    assert_eq!(
                        info.format_label, *expected_label,
                        "Format label mismatch for {fname}"
                    );
                    let clip = decode_clip_to_pcm(&out_path, 48_000 * 10)
                        .unwrap_or_else(|e| panic!("decode {fname} failed: {e}"))
                        .unwrap_or_else(|| panic!("{fname} should fit in cache"));
                    assert!(
                        clip.total_frames() > 9_000,
                        "{fname} decoded too few frames: {}",
                        clip.total_frames()
                    );
                    assert!(
                        clip.samples.iter().any(|&s| s.abs() > 0.15),
                        "{fname} decoded silent audio!"
                    );
                }
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resampler_preserves_continuity_from_44100_mono_to_48000_stereo() {
        let mut rs = StereoResampler::new(44_100, 1);
        let mut out = Vec::new();
        // Push 1.0 second in small packets (simulating MP3/AAC frame boundaries)
        for chunk_idx in 0..44 {
            let pkt: Vec<f32> = (0..1000)
                .map(|i| {
                    let idx = chunk_idx * 1000 + i;
                    (2.0 * std::f32::consts::PI * 440.0 * idx as f32 / 44_100.0).sin() * 0.5
                })
                .collect();
            rs.push_interleaved(&pkt, &mut out);
        }
        rs.flush(&mut out);
        let out_frames = out.len() / 2;
        // 44,000 samples @ 44.1 kHz ≈ 47,891 stereo frames @ 48 kHz
        assert!((out_frames as i64 - 47_891).abs() < 50);
        // Mono duplicated identically to L & R
        for pair in out.chunks_exact(2) {
            assert!((pair[0] - pair[1]).abs() < 1e-6);
        }
    }

    #[test]
    fn fade_in_fade_out_and_fade_in_out_envelopes_are_exact() {
        // 4-second clip at constant amplitude 0.5
        let clip = make_constant_clip(OUTPUT_SAMPLE_RATE as usize * 4, 0.5);

        // 1. Fade In (1s)
        let mut v_in = ActiveVoice::from_cached(
            1,
            "k0".into(),
            clip.clone(),
            false,
            FadeMode::FadeIn,
            1,
            100,
        );
        let mut buf = vec![0.0f32; OUTPUT_SAMPLE_RATE as usize * 2]; // 1 second
        v_in.mix_into(&mut buf);
        // Frame 0 starts at 0.0, midpoint (~0.5s) is ~0.25, end of 1s is ~0.5
        assert!(buf[0].abs() < 1e-4);
        let mid = buf[(OUTPUT_SAMPLE_RATE as usize / 2) * 2];
        assert!((mid - 0.25).abs() < 0.01, "FadeIn midpoint was {mid}");
        let end = buf[(OUTPUT_SAMPLE_RATE as usize - 1) * 2];
        assert!((end - 0.50).abs() < 0.01, "FadeIn end was {end}");

        // 2. Fade In & Out on a SHORT clip (0.4s clip with 5s requested -> clamped to 0.2s each!)
        let short_clip = make_constant_clip((OUTPUT_SAMPLE_RATE as usize * 4) / 10, 0.5);
        let mut v_short = ActiveVoice::from_cached(
            2,
            "k1".into(),
            short_clip,
            false,
            FadeMode::FadeInOut,
            5,
            100,
        );
        let mut sbuf = vec![0.0f32; ((OUTPUT_SAMPLE_RATE as usize * 4) / 10) * 2];
        v_short.mix_into(&mut sbuf);
        let peak_mid = sbuf[((OUTPUT_SAMPLE_RATE as usize * 2) / 10) * 2];
        assert!(sbuf[0].abs() < 1e-4);
        assert!(peak_mid > 0.45, "Short FadeInOut peak should reach ~0.5, got {peak_mid}");
        assert!(sbuf[sbuf.len() - 2] < 0.02, "Short FadeInOut tail must ramp to 0");
    }

    #[test]
    fn manual_stop_respects_fade_out_and_double_tap_hard_stops() {
        let clip = make_constant_clip(OUTPUT_SAMPLE_RATE as usize * 10, 0.6);
        let mut v = ActiveVoice::from_cached(
            1,
            "k0".into(),
            clip,
            true, // Loop/Stop mode!
            FadeMode::FadeInOut,
            2, // 2s fade out
            100,
        );

        // Advance past 2s fade-in so voice is at full gain 1.0
        let mut tmp = vec![0.0f32; OUTPUT_SAMPLE_RATE as usize * 2 * 2];
        v.mix_into(&mut tmp);
        assert!(!v.is_fading_out());
        assert!(!v.is_finished());

        // First stop -> begins 2-second fade-out
        v.begin_stop(None);
        assert!(v.is_fading_out());

        // After 1 second of fade-out, still active at ~half amplitude
        let mut one_sec = vec![0.0f32; OUTPUT_SAMPLE_RATE as usize * 2];
        v.mix_into(&mut one_sec);
        assert!(!v.is_finished());
        let tail = one_sec[one_sec.len() - 2];
        assert!((tail - 0.30).abs() < 0.03, "Halfway fade-out should be ~0.30, got {tail}");

        // Second stop while fading -> escalates to 10ms hard stop!
        v.begin_stop(None);
        let mut block = vec![0.0f32; MIX_BLOCK_FRAMES * 2];
        v.mix_into(&mut block);
        assert!(v.is_finished(), "Double-tap hard-stop must finish within 10ms de-click");
    }

    #[test]
    fn loop_mode_wraps_seamlessly_and_overlap_soft_clips_cleanly() {
        // 0.1s clip looped for 0.35s
        let clip = make_constant_clip(OUTPUT_SAMPLE_RATE as usize / 10, 0.7);
        let mut voices = vec![
            ActiveVoice::from_cached(1, "k0".into(), clip.clone(), true, FadeMode::None, 2, 100),
            ActiveVoice::from_cached(2, "k0".into(), clip.clone(), true, FadeMode::None, 2, 100),
        ];
        let mut out = vec![0.0f32; ((OUTPUT_SAMPLE_RATE as usize * 35) / 100) * 2];
        let remaining = mix_voices_block(&mut voices, &mut out);
        assert_eq!(remaining, 2, "Both looping voices must stay alive across 3+ wraps");
        // Combined raw sum is 1.4, soft_clip keeps every sample strictly <= 1.0 without NaN
        for &s in &out {
            assert!(s.is_finite() && s > 0.85 && s <= 1.0);
        }
        assert!((soft_clip(0.5) - 0.5).abs() < 1e-6);
        assert_eq!(volume_pct_to_gain(0), 0.0);
        assert_eq!(volume_pct_to_gain(100), 1.0);
    }

    #[test]
    fn config_rows_match_elgato_parity_and_hide_irrelevant_fields() {
        let mut act = SoundboardAction::new();
        let mut settings = HashMap::new();
        let profiles = vec!["Default".to_string()];

        fn make_cfg<'a>(
            s: &'a HashMap<String, serde_json::Value>,
            profiles: &'a [String],
        ) -> ConfigContext<'a> {
            ConfigContext {
                slot: "key_0",
                surface: SlotSurface::Key,
                settings: s,
                available_profiles: profiles,
                active_profile_name: "Default",
                current_page_idx: 0,
                total_pages: 1,
                current_brightness: 80,
                device_key: "DECK1",
                available_decks: &[],
            }
        }

        // Default state: Play / Stop, No Fade -> Fade Duration hidden!
        let rows = act.config_rows(&make_cfg(&settings, &profiles));
        assert!(rows[ROW_FILE_PICK].visible);
        assert!(rows[ROW_PREVIEW].visible && rows[ROW_PREVIEW].inline && !rows[ROW_PREVIEW].sensitive);
        assert_eq!(rows[ROW_ACTION_MODE].title, "Action");
        assert_eq!(
            rows[ROW_ACTION_MODE].options,
            vec![
                "Play / Stop",
                "Play / Overlap",
                "Play / Restart",
                "Loop / Stop",
                "Stop All Audio",
            ]
        );
        assert_eq!(rows[ROW_FADE_MODE].title, "Fade");
        assert_eq!(
            rows[ROW_FADE_MODE].options,
            vec!["No Fade", "Fade In", "Fade Out", "Fade In & Out"]
        );
        assert!(!rows[ROW_FADE_DURATION].visible);
        assert!(rows[ROW_VOLUME].visible);
        assert_eq!(rows[ROW_VOLUME].value, 100.0);
        assert!(rows[ROW_OUTPUT].visible);
        assert!(rows[ROW_REFRESH_OUTPUTS].visible && rows[ROW_REFRESH_OUTPUTS].inline);

        // Enable Fade In & Out -> Fade Duration (1..5s) appears!
        {
            let mut ctx = ActionContext::new("key_0", &mut settings, &profiles, "Default", 0, 1, 80);
            act.on_config_changed(
                &mut ctx,
                ROW_FADE_MODE,
                ConfigChange {
                    selected: Some(3),
                    ..Default::default()
                },
            );
        }
        let rows_fade = act.config_rows(&make_cfg(&settings, &profiles));
        assert!(rows_fade[ROW_FADE_DURATION].visible);
        assert_eq!(
            rows_fade[ROW_FADE_DURATION].options,
            vec!["1 second", "2 seconds", "3 seconds", "4 seconds", "5 seconds"]
        );

        // Switch Action to Stop All Audio -> File, Preview, Volume, Output hide cleanly!
        {
            let mut ctx = ActionContext::new("key_0", &mut settings, &profiles, "Default", 0, 1, 80);
            act.on_config_changed(
                &mut ctx,
                ROW_ACTION_MODE,
                ConfigChange {
                    selected: Some(4),
                    ..Default::default()
                },
            );
        }
        let rows_stop = act.config_rows(&make_cfg(&settings, &profiles));
        assert!(!rows_stop[ROW_FILE_PICK].visible);
        assert!(!rows_stop[ROW_PREVIEW].visible);
        assert!(!rows_stop[ROW_VOLUME].visible);
        assert!(!rows_stop[ROW_OUTPUT].visible);
        assert!(!rows_stop[ROW_REFRESH_OUTPUTS].visible);
        assert_eq!(rows_stop[ROW_FADE_MODE].options, vec!["Instant Stop", "Fade Out"]);
    }

    #[test]
    fn output_options_preserve_disconnected_saved_sink() {
        let snap = AudioGraphSnapshot {
            sinks: vec![
                AudioDeviceEntry {
                    id: 42,
                    node_name: "alsa_output.headphones".into(),
                    display_name: "Headphones".into(),
                    icon_name: None,
                    volume_pct: 80,
                    muted: false,
                    is_default: true,
                },
                AudioDeviceEntry {
                    id: 55,
                    node_name: "WaveController_sfx_Sink".into(),
                    display_name: "WaveController SFX".into(),
                    icon_name: None,
                    volume_pct: 100,
                    muted: false,
                    is_default: false,
                },
            ],
            ..Default::default()
        };

        let opts = SoundboardAction::build_output_options(
            &snap,
            "bluez_output.old_earbuds",
            "My Earbuds",
        );
        assert_eq!(opts[0].0, "");
        assert!(opts[0].1.starts_with("Default"));
        assert_eq!(opts[1].0, "alsa_output.headphones");
        assert_eq!(opts[2].0, "WaveController_sfx_Sink");
        assert_eq!(opts[3], ("bluez_output.old_earbuds".into(), "My Earbuds (Disconnected)".into()));
    }

    #[test]
    fn dial_rotation_adjusts_volume_and_multi_action_play_sound_roundtrips() {
        use crate::native_sdk::{MultiActionStep, TargetCaps, BALLISTA_CORE_PLUGIN_ID};
        use crate::ui::inspector::selected_action_to_multi_step;
        use crate::ui::sidebar::SelectedAction;

        // Dial rotation adjusts clip volume by ±5% clamped to 0..=100
        let mut act = SoundboardAction::new();
        let mut settings = HashMap::new();
        let profiles = vec!["Default".to_string()];
        {
            let mut ctx = ActionContext::new("dial_0", &mut settings, &profiles, "Default", 0, 1, 80);
            act.on_load(&mut ctx);
            assert_eq!(act.volume, 100);
            act.on_dial_rotate(&mut ctx, -3);
            assert_eq!(act.volume, 85);
            assert_eq!(ctx.get_f64("volume", 0.0) as u8, 85);
            act.on_dial_rotate(&mut ctx, -30);
            assert_eq!(act.volume, 0);
            act.on_dial_rotate(&mut ctx, 30);
            assert_eq!(act.volume, 100);
        }

        // Dragging Soundboard into Multi-Action maps to MultiActionStep::PlaySound
        let sb_sel = SelectedAction {
            plugin_id: BALLISTA_CORE_PLUGIN_ID.into(),
            plugin_name: "Ballista".into(),
            action_id: "ballista.soundboard".into(),
            action_name: "Soundboard".into(),
            icon_name: "ballista-soundboard-symbolic".into(),
            caps: TargetCaps::KEYS_AND_DIALS,
        };
        let step = selected_action_to_multi_step(&sb_sel).expect("Soundboard should map to PlaySound");
        assert!(matches!(
            step,
            MultiActionStep::PlaySound { volume: 100, .. }
        ));
        let json = serde_json::to_string(&step).unwrap();
        let restored: MultiActionStep = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, step);
        assert_eq!(restored.summary(), "Soundboard: (choose audio)");
    }

    #[test]
    fn pw_play_capability_probe_handles_old_and_new_pipewire_versions() {
        // PipeWire >= 1.4 (e.g. 1.6.2): advertises both `-a, --raw` and `-P --properties`
        let pw_1_6_help = "\
pw-play [options] [<file>|-]
  -h, --help                            Show this help
      --latency                         Set node latency (default 100ms)
  -P  --properties                      Set node properties
      --format                          Sample format (default s16)
  -a, --raw                             RAW mode
";
        assert_eq!(
            parse_pw_play_help(pw_1_6_help),
            PwPlayCaps {
                supports_raw: true,
                supports_properties: true,
            }
        );

        // PipeWire 1.0.5 (Ubuntu 24.04 / Linux Mint 22): supports `-P --properties`, NO `--raw`
        let pw_1_0_5_help = "\
pw-play [options] [<file>|-]
  -h, --help                            Show this help
      --media-type                      Set media type (default Audio)
      --latency                         Set node latency (default 100ms)
  -P  --properties                      Set node properties
      --rate                            Sample rate (default 48000)
      --channels                        Number of channels (default 2)
      --format                          Sample format (default s16)
";
        assert_eq!(
            parse_pw_play_help(pw_1_0_5_help),
            PwPlayCaps {
                supports_raw: false,
                supports_properties: true,
            }
        );

        // Minimal / older PipeWire 0.3.x without `-P` or `--raw`
        let pw_0_3_help = "\
pw-play [options] [<file>|-]
  -h, --help                            Show this help
      --rate                            Sample rate (default 48000)
      --channels                        Number of channels (default 2)
      --format                          Sample format (default s16)
";
        assert_eq!(
            parse_pw_play_help(pw_0_3_help),
            PwPlayCaps {
                supports_raw: false,
                supports_properties: false,
            }
        );
    }

    #[test]
    fn pw_play_arg_builder_matches_pipewire_capabilities_and_target_sink() {
        // PipeWire >= 1.4 with default output
        let args_new = build_pw_play_args(
            "",
            PwPlayCaps {
                supports_raw: true,
                supports_properties: true,
            },
        );
        assert_eq!(args_new.first().map(String::as_str), Some("--raw"));
        assert!(args_new.iter().any(|a| a == "-P"));
        assert!(!args_new.iter().any(|a| a == "--target"));
        assert_eq!(args_new.last().map(String::as_str), Some("-"));

        // PipeWire 1.0.5 (Linux Mint 22 / Ubuntu 24.04) with explicit WaveController sink
        let args_1_0 = build_pw_play_args(
            "WaveController_sfx_Sink",
            PwPlayCaps {
                supports_raw: false,
                supports_properties: true,
            },
        );
        assert!(
            !args_1_0.iter().any(|a| a == "--raw"),
            "PipeWire < 1.4 must NOT receive --raw"
        );
        assert!(args_1_0.iter().any(|a| a == "--format=f32"));
        assert!(args_1_0.iter().any(|a| a == "--rate=48000"));
        assert!(args_1_0.iter().any(|a| a == "--channels=2"));
        assert!(args_1_0.windows(2).any(|w| w[0] == "--target" && w[1] == "WaveController_sfx_Sink"));
        assert!(args_1_0.iter().any(|a| a == "-P"));
        assert_eq!(args_1_0.last().map(String::as_str), Some("-"));

        // Older PipeWire without `-P`
        let args_old = build_pw_play_args(
            "",
            PwPlayCaps {
                supports_raw: false,
                supports_properties: false,
            },
        );
        assert!(!args_old.iter().any(|a| a == "--raw"));
        assert!(!args_old.iter().any(|a| a == "-P"));
        assert_eq!(args_old.last().map(String::as_str), Some("-"));
    }

    #[test]
    fn audio_backend_cascade_rotates_and_skips_failed_backends() {
        assert_eq!(
            select_backend_order(AudioBackend::PwPlay, &[false, false, false]),
            vec![AudioBackend::PwPlay, AudioBackend::Pacat, AudioBackend::Aplay]
        );
        // After pw-play fails early -> cascade starts with pacat then aplay
        assert_eq!(
            select_backend_order(AudioBackend::PwPlay, &[true, false, false]),
            vec![AudioBackend::Pacat, AudioBackend::Aplay]
        );
        // When pacat is preferred -> rotates cleanly [pacat, aplay, pw-play]
        assert_eq!(
            select_backend_order(AudioBackend::Pacat, &[false, false, false]),
            vec![AudioBackend::Pacat, AudioBackend::Aplay, AudioBackend::PwPlay]
        );
        // After all backends fail -> empty (terminates cascade cleanly)
        assert_eq!(
            select_backend_order(AudioBackend::PwPlay, &[true, true, true]),
            Vec::<AudioBackend>::new()
        );
    }
}
