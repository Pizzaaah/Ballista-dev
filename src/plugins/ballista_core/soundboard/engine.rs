use crate::plugins::ballista_core::soundboard::decode::{
    spawn_stream_decoder, ClipCache, DecodedClip, PreparedAudio, OUTPUT_CHANNELS,
    OUTPUT_SAMPLE_RATE,
};
use crate::plugins::ballista_core::volume::backend::{apply_pdeathsig, DEFAULT_SINK_TOKEN};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 480 stereo frames = 10ms per real-time mix block at 48 kHz.
pub const MIX_BLOCK_FRAMES: usize = 480;
/// 10ms anti-click de-pop ramp on hard stops & restarts.
pub const DECLICK_FRAMES: u64 = 480;
/// Keep an output pipe warm briefly between rapid taps, then exit cleanly (0 idle processes).
const IDLE_BUS_SHUTDOWN_MS: u64 = 1500;
/// Safety cap on stacked overlapping voices per slot.
const MAX_OVERLAP_VOICES_PER_SLOT: usize = 16;

/// Playback trigger behaviors — 1:1 parity with Elgato Stream Deck Soundboard
/// plus a dedicated `StopAll` panic-button mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundboardActionMode {
    PlayStop,
    PlayOverlap,
    PlayRestart,
    LoopStop,
    StopAll,
}

impl SoundboardActionMode {
    pub const LABELS: &'static [&'static str] = &[
        "Play / Stop",
        "Play / Overlap",
        "Play / Restart",
        "Loop / Stop",
        "Stop All Audio",
    ];

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "play_overlap" | "overlap" | "1" => Self::PlayOverlap,
            "play_restart" | "restart" | "2" => Self::PlayRestart,
            "loop_stop" | "loop" | "3" => Self::LoopStop,
            "stop_all" | "stop" | "4" => Self::StopAll,
            _ => Self::PlayStop,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::PlayOverlap,
            2 => Self::PlayRestart,
            3 => Self::LoopStop,
            4 => Self::StopAll,
            _ => Self::PlayStop,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::PlayStop => 0,
            Self::PlayOverlap => 1,
            Self::PlayRestart => 2,
            Self::LoopStop => 3,
            Self::StopAll => 4,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::PlayStop => "play_stop",
            Self::PlayOverlap => "play_overlap",
            Self::PlayRestart => "play_restart",
            Self::LoopStop => "loop_stop",
            Self::StopAll => "stop_all",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            Self::PlayStop => "PLAY",
            Self::PlayOverlap => "OVERLAP",
            Self::PlayRestart => "RESTART",
            Self::LoopStop => "LOOP",
            Self::StopAll => "STOP ALL",
        }
    }
}

/// Volume fade envelope options — 1:1 parity with Elgato Stream Deck Soundboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FadeMode {
    None,
    FadeIn,
    FadeOut,
    FadeInOut,
}

impl FadeMode {
    pub const LABELS: &'static [&'static str] = &[
        "No Fade",
        "Fade In",
        "Fade Out",
        "Fade In & Out",
    ];

    pub const STOP_ALL_LABELS: &'static [&'static str] = &["Instant Stop", "Fade Out"];

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "fade_in" | "in" | "1" => Self::FadeIn,
            "fade_out" | "out" | "2" => Self::FadeOut,
            "fade_in_out" | "in_out" | "both" | "3" => Self::FadeInOut,
            _ => Self::None,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::FadeIn,
            2 => Self::FadeOut,
            3 => Self::FadeInOut,
            _ => Self::None,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::None => 0,
            Self::FadeIn => 1,
            Self::FadeOut => 2,
            Self::FadeInOut => 3,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::FadeIn => "fade_in",
            Self::FadeOut => "fade_out",
            Self::FadeInOut => "fade_in_out",
        }
    }

    pub fn has_fade_in(self) -> bool {
        matches!(self, Self::FadeIn | Self::FadeInOut)
    }

    pub fn has_fade_out(self) -> bool {
        matches!(self, Self::FadeOut | Self::FadeInOut)
    }
}

/// Allowed Elgato Soundboard fade durations (1 to 5 seconds).
pub const FADE_DURATION_OPTIONS: &[u8] = &[1, 2, 3, 4, 5];
pub const DEFAULT_FADE_SECS: u8 = 2;

/// Perceptual volume curve (`0..=100` -> `0.0..=1.0`), smooth at all slider positions.
#[inline]
pub fn volume_pct_to_gain(volume_pct: u8) -> f32 {
    let clamped = volume_pct.min(100);
    if clamped == 0 {
        0.0
    } else if clamped == 100 {
        1.0
    } else {
        (clamped as f32 / 100.0).powf(1.6)
    }
}

/// Bit-transparent below ±0.85, gentle asymptotic soft-clipper above ±0.85 so overlapping
/// voices never harshly digitally clip.
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.85 {
        x
    } else {
        let knee = 0.85 + 0.15 * ((a - 0.85) / 0.15).tanh();
        knee.copysign(x)
    }
}

/// Canonicalizes an output device setting (`""` / `"default"` / `"@DEFAULT_AUDIO_SINK@"` -> `""`).
pub fn normalize_output_target(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed == DEFAULT_SINK_TOKEN
        || trimmed == "@DEFAULT_SINK@"
    {
        String::new()
    } else {
        trimmed.to_string()
    }
}

#[derive(Debug, Clone)]
pub struct PlayRequest {
    pub slot_key: String,
    pub file_path: PathBuf,
    pub mode: SoundboardActionMode,
    pub fade_mode: FadeMode,
    pub fade_secs: u8,
    pub volume_pct: u8,
    pub output_sink: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlotPlaybackStatus {
    pub active_voices: usize,
    pub is_playing: bool,
    pub is_fading_out: bool,
    pub is_looping: bool,
    pub progress: f32,
    pub elapsed_secs: f64,
    pub duration_secs: Option<f64>,
    pub level: f32,
    pub last_error: Option<String>,
}

enum VoiceSource {
    Cached {
        clip: Arc<DecodedClip>,
        frame_pos: usize,
    },
    Streamed {
        rx: mpsc::Receiver<Vec<f32>>,
        cur_chunk: Vec<f32>,
        cur_idx: usize,
        cancel: Arc<AtomicBool>,
        eof: bool,
    },
}

impl Drop for VoiceSource {
    fn drop(&mut self) {
        if let Self::Streamed { cancel, .. } = self {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum StopEnvelope {
    Running,
    FadingOut {
        start_gain: f32,
        remaining: u64,
        total: u64,
    },
    HardStopping {
        start_gain: f32,
        remaining: u64,
        total: u64,
    },
}

/// A single active audio voice inside the real-time mixer.
pub(crate) struct ActiveVoice {
    pub id: u64,
    pub slot_key: String,
    source: VoiceSource,
    looping: bool,
    fade_mode: FadeMode,
    fade_secs: u8,
    clip_total_frames: Option<u64>,
    fade_in_frames: u64,
    natural_fade_out_frames: u64,
    frames_played_total: u64,
    frame_in_clip: u64,
    target_vol: f32,
    smooth_vol: f32,
    last_env_gain: f32,
    stop_env: StopEnvelope,
    finished: bool,
    recent_peak: f32,
}

impl ActiveVoice {
    pub(crate) fn from_cached(
        id: u64,
        slot_key: String,
        clip: Arc<DecodedClip>,
        looping: bool,
        fade_mode: FadeMode,
        fade_secs: u8,
        volume_pct: u8,
    ) -> Self {
        let total = clip.total_frames() as u64;
        Self::new_inner(
            id,
            slot_key,
            VoiceSource::Cached { clip, frame_pos: 0 },
            Some(total),
            looping,
            fade_mode,
            fade_secs,
            volume_pct,
        )
    }

    pub(crate) fn from_streamed(
        id: u64,
        slot_key: String,
        path: PathBuf,
        duration_secs: Option<f64>,
        looping: bool,
        fade_mode: FadeMode,
        fade_secs: u8,
        volume_pct: u8,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let rx = spawn_stream_decoder(path, looping, cancel.clone());
        let total_frames = duration_secs.map(|d| (d.max(0.0) * OUTPUT_SAMPLE_RATE as f64).round() as u64);
        Self::new_inner(
            id,
            slot_key,
            VoiceSource::Streamed {
                rx,
                cur_chunk: Vec::new(),
                cur_idx: 0,
                cancel,
                eof: false,
            },
            total_frames,
            looping,
            fade_mode,
            fade_secs,
            volume_pct,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_inner(
        id: u64,
        slot_key: String,
        source: VoiceSource,
        clip_total_frames: Option<u64>,
        looping: bool,
        fade_mode: FadeMode,
        fade_secs: u8,
        volume_pct: u8,
    ) -> Self {
        let clamped_secs = fade_secs.clamp(1, 5) as u64;
        let raw_fade_frames = clamped_secs * OUTPUT_SAMPLE_RATE as u64;

        let fade_in_frames = if fade_mode.has_fade_in() {
            if !looping {
                if let Some(total) = clip_total_frames {
                    if fade_mode == FadeMode::FadeInOut {
                        raw_fade_frames.min(total / 2)
                    } else {
                        raw_fade_frames.min(total)
                    }
                } else {
                    raw_fade_frames
                }
            } else {
                raw_fade_frames
            }
        } else {
            0
        };

        let natural_fade_out_frames = if !looping && fade_mode.has_fade_out() {
            if let Some(total) = clip_total_frames {
                if fade_mode == FadeMode::FadeInOut {
                    raw_fade_frames.min(total / 2)
                } else {
                    raw_fade_frames.min(total)
                }
            } else {
                0
            }
        } else {
            0
        };

        let target_vol = volume_pct_to_gain(volume_pct);
        Self {
            id,
            slot_key,
            source,
            looping,
            fade_mode,
            fade_secs: fade_secs.clamp(1, 5),
            clip_total_frames,
            fade_in_frames,
            natural_fade_out_frames,
            frames_played_total: 0,
            frame_in_clip: 0,
            target_vol,
            smooth_vol: target_vol,
            last_env_gain: if fade_in_frames > 0 { 0.0 } else { 1.0 },
            stop_env: StopEnvelope::Running,
            finished: false,
            recent_peak: 0.0,
        }
    }

    pub(crate) fn set_volume_pct(&mut self, volume_pct: u8) {
        self.target_vol = volume_pct_to_gain(volume_pct);
    }

    pub(crate) fn set_fade_config(&mut self, fade_mode: FadeMode, fade_secs: u8) {
        self.fade_mode = fade_mode;
        self.fade_secs = fade_secs.clamp(1, 5);
        if !self.looping && fade_mode.has_fade_out() {
            let raw = self.fade_secs as u64 * OUTPUT_SAMPLE_RATE as u64;
            if let Some(total) = self.clip_total_frames {
                self.natural_fade_out_frames = if fade_mode == FadeMode::FadeInOut {
                    raw.min(total / 2)
                } else {
                    raw.min(total)
                };
            }
        } else {
            self.natural_fade_out_frames = 0;
        }
    }

    /// Requests a graceful stop: uses Fade Out (1–5s) when configured, or 10ms anti-click ramp.
    /// Calling again while already fading out escalates immediately to a 10ms hard stop.
    pub(crate) fn begin_stop(&mut self, override_fade_out_secs: Option<u8>) {
        match self.stop_env {
            StopEnvelope::Running => {
                let fade_frames = if let Some(secs) = override_fade_out_secs {
                    if secs > 0 {
                        secs.clamp(1, 5) as u64 * OUTPUT_SAMPLE_RATE as u64
                    } else {
                        0
                    }
                } else if self.fade_mode.has_fade_out() {
                    self.fade_secs.clamp(1, 5) as u64 * OUTPUT_SAMPLE_RATE as u64
                } else {
                    0
                };

                if fade_frames > DECLICK_FRAMES {
                    self.stop_env = StopEnvelope::FadingOut {
                        start_gain: self.last_env_gain.max(0.001),
                        remaining: fade_frames,
                        total: fade_frames,
                    };
                } else {
                    self.stop_env = StopEnvelope::HardStopping {
                        start_gain: self.last_env_gain,
                        remaining: DECLICK_FRAMES,
                        total: DECLICK_FRAMES,
                    };
                }
            }
            StopEnvelope::FadingOut { .. } => {
                self.begin_hard_stop();
            }
            StopEnvelope::HardStopping { .. } => {}
        }
    }

    pub(crate) fn begin_hard_stop(&mut self) {
        if !matches!(self.stop_env, StopEnvelope::HardStopping { .. }) {
            self.stop_env = StopEnvelope::HardStopping {
                start_gain: self.last_env_gain,
                remaining: DECLICK_FRAMES,
                total: DECLICK_FRAMES,
            };
        }
    }

    pub(crate) fn is_fading_out(&self) -> bool {
        matches!(self.stop_env, StopEnvelope::FadingOut { .. })
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.finished
    }

    pub(crate) fn progress(&self) -> f32 {
        if let Some(total) = self.clip_total_frames {
            if total > 0 {
                return ((self.frame_in_clip % total) as f32 / total as f32).clamp(0.0, 1.0);
            }
        }
        0.0
    }

    pub(crate) fn elapsed_secs(&self) -> f64 {
        if let Some(total) = self.clip_total_frames {
            if total > 0 && self.looping {
                return (self.frame_in_clip % total) as f64 / OUTPUT_SAMPLE_RATE as f64;
            }
        }
        self.frame_in_clip as f64 / OUTPUT_SAMPLE_RATE as f64
    }

    pub(crate) fn duration_secs(&self) -> Option<f64> {
        self.clip_total_frames
            .filter(|&t| t > 0)
            .map(|t| t as f64 / OUTPUT_SAMPLE_RATE as f64)
    }

    #[inline]
    fn next_raw_stereo(&mut self) -> Option<(f32, f32)> {
        match &mut self.source {
            VoiceSource::Cached { clip, frame_pos } => {
                let total = clip.total_frames();
                if total == 0 {
                    self.finished = true;
                    return None;
                }
                if *frame_pos >= total {
                    if self.looping {
                        *frame_pos = 0;
                        self.frame_in_clip = 0;
                    } else {
                        self.finished = true;
                        return None;
                    }
                }
                let base = *frame_pos * OUTPUT_CHANNELS;
                let l = clip.samples[base];
                let r = clip.samples[base + 1];
                *frame_pos += 1;
                self.frame_in_clip = *frame_pos as u64;
                Some((l, r))
            }
            VoiceSource::Streamed {
                rx,
                cur_chunk,
                cur_idx,
                eof,
                ..
            } => {
                while *cur_idx + 1 >= cur_chunk.len() {
                    if *eof {
                        self.finished = true;
                        return None;
                    }
                    match rx.try_recv() {
                        Ok(next) => {
                            *cur_chunk = next;
                            *cur_idx = 0;
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            // Brief decoder catch-up: wait up to 40ms before emitting silence
                            match rx.recv_timeout(Duration::from_millis(40)) {
                                Ok(next) => {
                                    *cur_chunk = next;
                                    *cur_idx = 0;
                                }
                                Err(mpsc::RecvTimeoutError::Disconnected) => {
                                    *eof = true;
                                    self.finished = true;
                                    return None;
                                }
                                Err(mpsc::RecvTimeoutError::Timeout) => {
                                    return Some((0.0, 0.0));
                                }
                            }
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            *eof = true;
                            self.finished = true;
                            return None;
                        }
                    }
                }
                let l = cur_chunk[*cur_idx];
                let r = cur_chunk[*cur_idx + 1];
                *cur_idx += 2;
                self.frame_in_clip += 1;
                if let Some(total) = self.clip_total_frames {
                    if self.looping && total > 0 && self.frame_in_clip >= total {
                        self.frame_in_clip %= total;
                    }
                }
                Some((l, r))
            }
        }
    }

    /// Mixes up to `frames` stereo frames into `accum` (len = `frames * 2`), updating peak telemetry.
    pub(crate) fn mix_into(&mut self, accum: &mut [f32]) {
        if self.finished {
            self.recent_peak = 0.0;
            return;
        }
        let frames = accum.len() / OUTPUT_CHANNELS;
        let vol_slew = 1.0 / (DECLICK_FRAMES as f32);
        let mut block_peak = 0.0f32;

        for f in 0..frames {
            let Some((sl, sr)) = self.next_raw_stereo() else {
                break;
            };

            // Compute envelope gain (Fade In / natural Fade Out / manual Stop Fade Out / De-click)
            let env_gain = match &mut self.stop_env {
                StopEnvelope::Running => {
                    let fi = if self.fade_in_frames > 0 && self.frames_played_total < self.fade_in_frames {
                        self.frames_played_total as f32 / self.fade_in_frames as f32
                    } else {
                        1.0
                    };
                    let fo = if !self.looping && self.natural_fade_out_frames > 0 {
                        if let Some(total) = self.clip_total_frames {
                            let rem = total.saturating_sub(self.frames_played_total);
                            if rem < self.natural_fade_out_frames {
                                rem as f32 / self.natural_fade_out_frames as f32
                            } else {
                                1.0
                            }
                        } else {
                            1.0
                        }
                    } else {
                        1.0
                    };
                    fi.min(fo)
                }
                StopEnvelope::FadingOut {
                    start_gain,
                    remaining,
                    total,
                }
                | StopEnvelope::HardStopping {
                    start_gain,
                    remaining,
                    total,
                } => {
                    if *remaining == 0 {
                        self.finished = true;
                        break;
                    }
                    *remaining -= 1;
                    let g = *start_gain * (*remaining as f32 / (*total).max(1) as f32);
                    if *remaining == 0 {
                        self.finished = true;
                    }
                    g
                }
            };

            self.last_env_gain = env_gain;
            self.frames_played_total += 1;

            // Smooth volume slew (10ms) prevents clicks when dragging Volume or rotating Dial
            let diff = self.target_vol - self.smooth_vol;
            if diff.abs() <= vol_slew {
                self.smooth_vol = self.target_vol;
            } else {
                self.smooth_vol += vol_slew.copysign(diff);
            }

            let gain = env_gain * self.smooth_vol;
            let ol = sl * gain;
            let or = sr * gain;
            accum[f * 2] += ol;
            accum[f * 2 + 1] += or;

            let p = ol.abs().max(or.abs());
            if p > block_peak {
                block_peak = p;
            }
            if self.finished {
                break;
            }
        }

        self.recent_peak = (block_peak * 1.35).clamp(0.0, 1.0);
    }
}

/// Mixes all active voices into `out_samples` (interleaved stereo f32) with gentle soft-clipping,
/// removes completed voices, and returns the count of still-active voices.
pub(crate) fn mix_voices_block(voices: &mut Vec<ActiveVoice>, out_samples: &mut [f32]) -> usize {
    out_samples.fill(0.0);
    for v in voices.iter_mut() {
        v.mix_into(out_samples);
    }
    for s in out_samples.iter_mut() {
        *s = soft_clip(*s);
    }
    voices.retain(|v| !v.is_finished());
    voices.len()
}

/// Maximum bytes retained from an audio backend's stderr for diagnostics.
const MAX_CAPTURED_STDERR_BYTES: usize = 1024;
/// Thresholds below which a non-zero subprocess exit is treated as a startup/compatibility
/// failure (triggering immediate fallback) rather than a transient mid-stream drop.
const EARLY_EXIT_WINDOW: Duration = Duration::from_secs(2);
const EARLY_EXIT_MAX_BLOCKS: u64 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AudioBackend {
    PwPlay,
    Pacat,
    Aplay,
}

impl AudioBackend {
    pub(crate) const ORDER: [Self; 3] = [Self::PwPlay, Self::Pacat, Self::Aplay];

    pub(crate) fn index(self) -> usize {
        match self {
            Self::PwPlay => 0,
            Self::Pacat => 1,
            Self::Aplay => 2,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::PwPlay => "pw-play",
            Self::Pacat => "pacat",
            Self::Aplay => "aplay",
        }
    }
}

/// Returns candidate audio backends starting from `preferred`, rotated through `ORDER`,
/// omitting any backends already marked failed during the current playback attempt.
pub(crate) fn select_backend_order(
    preferred: AudioBackend,
    failed: &[bool; 3],
) -> Vec<AudioBackend> {
    let start = preferred.index();
    let mut order = Vec::with_capacity(AudioBackend::ORDER.len());
    for offset in 0..AudioBackend::ORDER.len() {
        let b = AudioBackend::ORDER[(start + offset) % AudioBackend::ORDER.len()];
        if !failed[b.index()] {
            order.push(b);
        }
    }
    order
}

/// Probed CLI capabilities of the host's `pw-play` binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PwPlayCaps {
    pub supports_raw: bool,
    pub supports_properties: bool,
}

/// Parses `pw-play --help` output to detect CLI compatibility across PipeWire versions.
///
/// PipeWire >= 1.4 introduced `-a, --raw` and requires `--raw` when reading raw PCM from
/// stdin (`-`). Earlier PipeWire releases (e.g., 1.0.5 on Ubuntu 24.04 / Linux Mint 22)
/// reject `--raw` as an unrecognized option and treat `-` as raw PCM automatically.
pub(crate) fn parse_pw_play_help(help_text: &str) -> PwPlayCaps {
    let mut supports_raw = false;
    let mut supports_properties = false;
    for token in help_text.split(|c: char| c.is_whitespace() || c == ',' || c == '|' || c == '=') {
        match token {
            "--raw" => supports_raw = true,
            "--properties" | "-P" => supports_properties = true,
            _ => {}
        }
    }
    PwPlayCaps {
        supports_raw,
        supports_properties,
    }
}

/// Builds the `pw-play` CLI argument list tailored to the host's probed capabilities.
pub(crate) fn build_pw_play_args(target_sink: &str, caps: PwPlayCaps) -> Vec<String> {
    let mut args = Vec::with_capacity(14);
    if caps.supports_raw {
        args.push("--raw".into());
    }
    args.extend([
        "--format=f32".into(),
        "--rate=48000".into(),
        "--channels=2".into(),
        "--latency=20ms".into(),
        "--media-type=Audio".into(),
        "--media-category=Playback".into(),
        "--media-role=Music".into(),
    ]);
    if !target_sink.is_empty() {
        args.push("--target".into());
        args.push(target_sink.into());
    }
    if caps.supports_properties {
        args.push("-P".into());
        args.push(
            "{ node.name = \"ballista_soundboard\", application.name = \"Ballista Soundboard\", application.icon-name = \"io.github.oparada1988.Ballista\", media.name = \"Soundboard\" }".into(),
        );
    }
    args.push("-".into());
    args
}

static PW_PLAY_CAPS_CACHE: Mutex<Option<PwPlayCaps>> = Mutex::new(None);

fn probe_pw_play_caps() -> PwPlayCaps {
    if let Some(cached) = *PW_PLAY_CAPS_CACHE.lock().unwrap() {
        return cached;
    }
    match Command::new("pw-play")
        .arg("--help")
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) => {
            let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
            if !out.stderr.is_empty() {
                combined.push('\n');
                combined.push_str(&String::from_utf8_lossy(&out.stderr));
            }
            let parsed = parse_pw_play_help(&combined);
            tracing::info!(
                "Soundboard: probed pw-play capabilities (supports_raw={}, supports_properties={})",
                parsed.supports_raw,
                parsed.supports_properties
            );
            *PW_PLAY_CAPS_CACHE.lock().unwrap() = Some(parsed);
            parsed
        }
        Err(e) => {
            tracing::debug!("Soundboard: pw-play --help probe failed: {e}");
            PwPlayCaps {
                supports_raw: false,
                supports_properties: false,
            }
        }
    }
}

fn set_stderr_nonblocking(child: &Child) {
    if let Some(ref err) = child.stderr {
        let fd = err.as_raw_fd();
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
    }
}

struct OutputChild {
    backend: AudioBackend,
    child: Child,
    spawned_at: Instant,
    blocks_written: u64,
    stderr_buf: Vec<u8>,
}

impl OutputChild {
    fn new(backend: AudioBackend, child: Child) -> Self {
        set_stderr_nonblocking(&child);
        Self {
            backend,
            child,
            spawned_at: Instant::now(),
            blocks_written: 0,
            stderr_buf: Vec::new(),
        }
    }

    fn drain_stderr(&mut self) {
        let Some(ref mut err) = self.child.stderr else {
            return;
        };
        let mut tmp = [0u8; 512];
        loop {
            match err.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => {
                    if self.stderr_buf.len() < MAX_CAPTURED_STDERR_BYTES {
                        let remaining = MAX_CAPTURED_STDERR_BYTES - self.stderr_buf.len();
                        self.stderr_buf.extend_from_slice(&tmp[..n.min(remaining)]);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }

    fn stderr_summary(&self) -> String {
        let raw = String::from_utf8_lossy(&self.stderr_buf);
        raw.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

struct ReapedChild {
    backend: AudioBackend,
    status: Option<ExitStatus>,
    elapsed: Duration,
    blocks_written: u64,
    stderr: String,
}

impl ReapedChild {
    fn is_early_failure(&self) -> bool {
        let non_zero = self.status.map(|s| !s.success()).unwrap_or(true);
        non_zero
            && (self.elapsed < EARLY_EXIT_WINDOW || self.blocks_written <= EARLY_EXIT_MAX_BLOCKS)
    }

    fn describe(&self) -> String {
        let status_str = match self.status {
            Some(s) => s.to_string(),
            None => "terminated".to_string(),
        };
        if self.stderr.is_empty() {
            format!("{} exited ({})", self.backend.label(), status_str)
        } else {
            format!(
                "{} exited ({}): {}",
                self.backend.label(),
                status_str,
                self.stderr
            )
        }
    }
}

fn write_audio_block(oc: &mut OutputChild, raw_bytes: &[u8]) -> bool {
    // Periodic non-blocking stderr drain so pipe buffers can never stall long streams
    if oc.blocks_written % 50 == 0 {
        oc.drain_stderr();
    }
    // Catch immediate or asynchronous subprocess exits even before the kernel pipe fills
    if let Ok(Some(_)) = oc.child.try_wait() {
        return false;
    }
    let ok = oc
        .child
        .stdin
        .as_mut()
        .map(|st| st.write_all(raw_bytes).is_ok())
        .unwrap_or(false);
    if ok {
        oc.blocks_written = oc.blocks_written.saturating_add(1);
    }
    ok
}

struct BusState {
    voices: Vec<ActiveVoice>,
    worker_running: bool,
    preferred_backend: AudioBackend,
}

struct OutputBus {
    sink_name: String,
    slot_errors: Arc<Mutex<HashMap<String, String>>>,
    state: Mutex<BusState>,
}

impl OutputBus {
    fn new(sink_name: String, slot_errors: Arc<Mutex<HashMap<String, String>>>) -> Arc<Self> {
        Arc::new(Self {
            sink_name,
            slot_errors,
            state: Mutex::new(BusState {
                voices: Vec::new(),
                worker_running: false,
                preferred_backend: AudioBackend::PwPlay,
            }),
        })
    }

    fn sink_display(&self) -> &str {
        if self.sink_name.is_empty() {
            "<default>"
        } else {
            self.sink_name.as_str()
        }
    }

    fn fail_all_voices(&self, err_msg: &str) {
        let affected_slots: HashSet<String> = {
            let mut g = self.state.lock().unwrap();
            let slots = g.voices.iter().map(|v| v.slot_key.clone()).collect();
            g.voices.clear();
            g.worker_running = false;
            // Reset preference so a fresh retry after fixing the audio daemon starts from pw-play
            g.preferred_backend = AudioBackend::PwPlay;
            slots
        };
        if !affected_slots.is_empty() {
            let mut errs = self.slot_errors.lock().unwrap();
            for slot in affected_slots {
                errs.insert(slot, err_msg.to_string());
            }
        }
    }

    fn ensure_worker(self: &Arc<Self>) {
        let mut g = self.state.lock().unwrap();
        if !g.worker_running {
            g.worker_running = true;
            let bus = self.clone();
            std::thread::Builder::new()
                .name("ballista-sb-mixer".into())
                .spawn(move || bus.worker_loop())
                .ok();
        }
    }

    fn worker_loop(self: Arc<Self>) {
        let mut child_opt: Option<OutputChild> = None;
        let mut failed_backends = [false; 3];
        let mut mix_f32 = vec![0.0f32; MIX_BLOCK_FRAMES * OUTPUT_CHANNELS];
        let mut raw_bytes = vec![0u8; MIX_BLOCK_FRAMES * OUTPUT_CHANNELS * 4];
        let mut idle_since: Option<Instant> = None;
        let block_dur = Duration::from_secs_f64(MIX_BLOCK_FRAMES as f64 / OUTPUT_SAMPLE_RATE as f64);

        loop {
            let active_count = {
                let mut g = self.state.lock().unwrap();
                if g.voices.is_empty() {
                    0
                } else {
                    mix_voices_block(&mut g.voices, &mut mix_f32);
                    g.voices.len().max(1) // at least this block had audio!
                }
            };

            let has_voices_now = {
                let g = self.state.lock().unwrap();
                !g.voices.is_empty()
            };

            if active_count == 0 && !has_voices_now {
                if let Some(t0) = idle_since {
                    if t0.elapsed() >= Duration::from_millis(IDLE_BUS_SHUTDOWN_MS) {
                        // Shut down cleanly with zero idle processes
                        reap_output_child(&mut child_opt);
                        let mut g = self.state.lock().unwrap();
                        if g.voices.is_empty() {
                            g.worker_running = false;
                            return;
                        } else {
                            idle_since = None;
                            continue;
                        }
                    }
                } else {
                    idle_since = Some(Instant::now());
                }
                // Write a quiet frame if pipe is warm so PipeWire doesn't underrun during brief tap gap
                if let Some(ref mut oc) = child_opt {
                    raw_bytes.fill(0);
                    if !write_audio_block(oc, &raw_bytes) {
                        if let Some(reaped) = reap_output_child(&mut child_opt) {
                            if reaped.is_early_failure() {
                                failed_backends[reaped.backend.index()] = true;
                                let next_candidates =
                                    select_backend_order(reaped.backend, &failed_backends);
                                if let Some(&next_b) = next_candidates.first() {
                                    tracing::warn!(
                                        "Soundboard: {} during idle keepalive (sink={}) — switching preference to '{}'",
                                        reaped.describe(),
                                        self.sink_display(),
                                        next_b.label()
                                    );
                                    self.state.lock().unwrap().preferred_backend = next_b;
                                } else {
                                    tracing::warn!(
                                        "Soundboard: {} during idle keepalive (sink={})",
                                        reaped.describe(),
                                        self.sink_display()
                                    );
                                }
                            } else {
                                tracing::debug!(
                                    "Soundboard: warm output pipe closed while idle ({})",
                                    reaped.describe()
                                );
                            }
                        }
                    }
                } else {
                    std::thread::sleep(block_dur);
                }
                continue;
            }

            idle_since = None;

            // Pack interleaved f32le bytes
            for (i, &s) in mix_f32.iter().enumerate() {
                let b = s.to_le_bytes();
                let off = i * 4;
                raw_bytes[off..off + 4].copy_from_slice(&b);
            }

            // Write audio block, automatically failing over across backends (pw-play -> pacat -> aplay)
            // if a backend fails to spawn or exits immediately with an error.
            let mut attempts = 0usize;
            let mut wrote_block = false;
            let mut last_failure: Option<String> = None;

            while attempts <= AudioBackend::ORDER.len() {
                attempts += 1;

                if child_opt.is_none() {
                    let preferred = self.state.lock().unwrap().preferred_backend;
                    match spawn_next_audio_output(&self.sink_name, preferred, &mut failed_backends)
                    {
                        Ok(oc) => {
                            self.state.lock().unwrap().preferred_backend = oc.backend;
                            child_opt = Some(oc);
                        }
                        Err(err) => {
                            last_failure = Some(err);
                            break;
                        }
                    }
                }

                if let Some(ref mut oc) = child_opt {
                    if write_audio_block(oc, &raw_bytes) {
                        // Once a backend has streamed healthily past startup, clear prior transient marks
                        if oc.blocks_written > EARLY_EXIT_MAX_BLOCKS
                            && oc.spawned_at.elapsed() >= EARLY_EXIT_WINDOW
                        {
                            failed_backends = [false; 3];
                        }
                        wrote_block = true;
                        break;
                    }
                }

                if let Some(reaped) = reap_output_child(&mut child_opt) {
                    let desc = reaped.describe();
                    if reaped.is_early_failure() {
                        failed_backends[reaped.backend.index()] = true;
                        last_failure = Some(desc.clone());
                        let next_candidates =
                            select_backend_order(reaped.backend, &failed_backends);
                        if let Some(&next_b) = next_candidates.first() {
                            tracing::warn!(
                                "Soundboard: {} (sink={}) — falling back to '{}'",
                                desc,
                                self.sink_display(),
                                next_b.label()
                            );
                            self.state.lock().unwrap().preferred_backend = next_b;
                        } else {
                            tracing::warn!(
                                "Soundboard: {} (sink={}) — no fallback audio backends remaining",
                                desc,
                                self.sink_display()
                            );
                            break;
                        }
                    } else {
                        tracing::warn!(
                            "Soundboard: {} after {:.1}s (sink={}) — respawning",
                            desc,
                            reaped.elapsed.as_secs_f32(),
                            self.sink_display()
                        );
                        last_failure = Some(desc);
                    }
                }
            }

            if !wrote_block && child_opt.is_none() {
                let reason = last_failure.unwrap_or_else(|| {
                    "No audio playback backend (pw-play / pacat / aplay) available".into()
                });
                tracing::warn!(
                    "Soundboard: audio playback failed on sink={} ({})",
                    self.sink_display(),
                    reason
                );
                self.fail_all_voices(&format!("Audio output failed: {reason}"));
                return;
            }
        }
    }
}

fn reap_output_child(child_opt: &mut Option<OutputChild>) -> Option<ReapedChild> {
    let mut oc = child_opt.take()?;
    // Close stdin first so pw-play / pacat drains its final 20ms gracefully without a pop
    drop(oc.child.stdin.take());
    let deadline = Instant::now() + Duration::from_millis(250);
    let mut status = None;
    loop {
        oc.drain_stderr();
        match oc.child.try_wait() {
            Ok(Some(st)) => {
                status = Some(st);
                break;
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => break,
        }
    }
    if status.is_none() {
        let _ = oc.child.kill();
        if let Ok(st) = oc.child.wait() {
            status = Some(st);
        }
    }
    oc.drain_stderr();
    Some(ReapedChild {
        backend: oc.backend,
        status,
        elapsed: oc.spawned_at.elapsed(),
        blocks_written: oc.blocks_written,
        stderr: oc.stderr_summary(),
    })
}

fn spawn_backend(backend: AudioBackend, target_sink: &str) -> Result<OutputChild, String> {
    let has_target = !target_sink.is_empty();
    let sink_display = if has_target { target_sink } else { "<default>" };

    match backend {
        AudioBackend::PwPlay => {
            // 1. Native PipeWire playback (`pw-play`) — shows as "Ballista Soundboard" in WaveController & GNOME Sound
            let caps = probe_pw_play_caps();
            let args = build_pw_play_args(target_sink, caps);
            let mut pw = Command::new("pw-play");
            pw.args(&args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            apply_pdeathsig(&mut pw);
            let child = pw.spawn().map_err(|e| e.to_string())?;
            tracing::info!(
                "Soundboard: started audio output backend=pw-play (raw={}, properties={}, sink={})",
                caps.supports_raw,
                caps.supports_properties,
                sink_display
            );
            Ok(OutputChild::new(AudioBackend::PwPlay, child))
        }
        AudioBackend::Pacat => {
            // 2. PulseAudio / pipewire-pulse fallback (`pacat`)
            let mut pa = Command::new("pacat");
            pa.args([
                "--playback",
                "--raw",
                "--format=float32le",
                "--rate=48000",
                "--channels=2",
                "--latency-msec=25",
            ]);
            if has_target {
                pa.arg(format!("--device={target_sink}"));
            }
            pa.env(
                "PULSE_PROP",
                "application.name='Ballista Soundboard' application.icon-name=io.github.oparada1988.Ballista",
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
            apply_pdeathsig(&mut pa);
            let child = pa.spawn().map_err(|e| e.to_string())?;
            tracing::info!(
                "Soundboard: started audio output backend=pacat (sink={})",
                sink_display
            );
            Ok(OutputChild::new(AudioBackend::Pacat, child))
        }
        AudioBackend::Aplay => {
            // 3. Direct ALSA fallback (`aplay`)
            let mut al = Command::new("aplay");
            al.args(["-q", "-t", "raw", "-f", "FLOAT_LE", "-r", "48000", "-c", "2"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            apply_pdeathsig(&mut al);
            let child = al.spawn().map_err(|e| e.to_string())?;
            tracing::info!(
                "Soundboard: started audio output backend=aplay (sink={})",
                sink_display
            );
            Ok(OutputChild::new(AudioBackend::Aplay, child))
        }
    }
}

fn spawn_next_audio_output(
    target_sink: &str,
    preferred: AudioBackend,
    failed: &mut [bool; 3],
) -> Result<OutputChild, String> {
    let mut last_err = None;
    for backend in select_backend_order(preferred, failed) {
        match spawn_backend(backend, target_sink) {
            Ok(oc) => return Ok(oc),
            Err(err) => {
                failed[backend.index()] = true;
                tracing::debug!(
                    "Soundboard: failed to spawn audio backend '{}': {}",
                    backend.label(),
                    err
                );
                last_err = Some(format!("{}: {}", backend.label(), err));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        "No audio playback backend (pw-play / pacat / aplay) available".into()
    }))
}

/// Process-global Soundboard audio engine managing per-sink real-time mixers,
/// polyphonic overlapping voices, fades, and live playback telemetry across all Stream Decks.
pub struct SoundboardEngine {
    buses: Mutex<HashMap<String, Arc<OutputBus>>>,
    slot_errors: Arc<Mutex<HashMap<String, String>>>,
    slot_generations: Mutex<HashMap<String, u64>>,
    pending_slots: Mutex<HashSet<String>>,
    next_voice_id: AtomicU64,
}

static ENGINE_SINGLETON: OnceLock<Arc<SoundboardEngine>> = OnceLock::new();

impl SoundboardEngine {
    pub fn global() -> Arc<Self> {
        ENGINE_SINGLETON
            .get_or_init(|| {
                Arc::new(Self {
                    buses: Mutex::new(HashMap::new()),
                    slot_errors: Arc::new(Mutex::new(HashMap::new())),
                    slot_generations: Mutex::new(HashMap::new()),
                    pending_slots: Mutex::new(HashSet::new()),
                    next_voice_id: AtomicU64::new(1),
                })
            })
            .clone()
    }

    fn get_or_create_bus(&self, sink: &str) -> Arc<OutputBus> {
        let mut g = self.buses.lock().unwrap();
        g.entry(sink.to_string())
            .or_insert_with(|| OutputBus::new(sink.to_string(), self.slot_errors.clone()))
            .clone()
    }

    fn bump_generation(&self, slot_key: &str) -> u64 {
        let mut g = self.slot_generations.lock().unwrap();
        let entry = g.entry(slot_key.to_string()).or_insert(0);
        *entry = entry.wrapping_add(1);
        *entry
    }

    fn is_current_generation(&self, slot_key: &str, generation: u64) -> bool {
        self.slot_generations
            .lock()
            .unwrap()
            .get(slot_key)
            .copied()
            .unwrap_or(0)
            == generation
    }

    fn set_slot_error(&self, slot_key: &str, err: Option<String>) {
        let mut g = self.slot_errors.lock().unwrap();
        match err {
            Some(msg) => {
                g.insert(slot_key.to_string(), msg);
            }
            None => {
                g.remove(slot_key);
            }
        }
    }

    /// Triggers a Soundboard action according to its configured Elgato behavior mode
    /// (`PlayStop`, `PlayOverlap`, `PlayRestart`, `LoopStop`, or `StopAll`).
    pub fn trigger(self: &Arc<Self>, req: PlayRequest) {
        if req.mode == SoundboardActionMode::StopAll {
            let fade_secs = if req.fade_mode.has_fade_out() {
                Some(req.fade_secs.clamp(1, 5))
            } else {
                Some(0)
            };
            self.stop_all(fade_secs);
            return;
        }

        if req.file_path.as_os_str().is_empty() {
            self.set_slot_error(&req.slot_key, Some("No audio file selected".into()));
            return;
        }

        let has_active = self.has_active_voices(&req.slot_key)
            || self.pending_slots.lock().unwrap().contains(&req.slot_key);
        match req.mode {
            SoundboardActionMode::PlayStop | SoundboardActionMode::LoopStop => {
                if has_active {
                    self.bump_generation(&req.slot_key);
                    self.pending_slots.lock().unwrap().remove(&req.slot_key);
                    self.stop_slot(&req.slot_key, None);
                    return;
                }
            }
            SoundboardActionMode::PlayRestart => {
                if has_active {
                    self.hard_stop_slot(&req.slot_key);
                }
            }
            SoundboardActionMode::PlayOverlap => {}
            SoundboardActionMode::StopAll => unreachable!(),
        }

        let generation = self.bump_generation(&req.slot_key);
        self.pending_slots
            .lock()
            .unwrap()
            .insert(req.slot_key.clone());
        self.set_slot_error(&req.slot_key, None);

        let eng = self.clone();
        std::thread::Builder::new()
            .name("ballista-sb-load".into())
            .spawn(move || {
                let prepared = match ClipCache::global().prepare(&req.file_path) {
                    Ok(p) => p,
                    Err(e) => {
                        tracing::warn!(
                            "Soundboard failed to load '{}': {e}",
                            req.file_path.display()
                        );
                        if eng.is_current_generation(&req.slot_key, generation) {
                            eng.pending_slots.lock().unwrap().remove(&req.slot_key);
                            eng.set_slot_error(&req.slot_key, Some(e));
                        }
                        return;
                    }
                };
                if !eng.is_current_generation(&req.slot_key, generation) {
                    return;
                }
                eng.pending_slots.lock().unwrap().remove(&req.slot_key);
                eng.enqueue_prepared(req, prepared);
            })
            .ok();
    }

    /// Triggers a preview play/stop toggle from the Property Inspector UI.
    pub fn toggle_preview(self: &Arc<Self>, mut req: PlayRequest) {
        if self.has_active_voices(&req.slot_key) {
            self.bump_generation(&req.slot_key);
            self.stop_slot(&req.slot_key, None);
        } else {
            if req.mode == SoundboardActionMode::StopAll {
                self.stop_all(if req.fade_mode.has_fade_out() {
                    Some(req.fade_secs.clamp(1, 5))
                } else {
                    Some(0)
                });
                return;
            }
            req.mode = if req.mode == SoundboardActionMode::LoopStop {
                SoundboardActionMode::LoopStop
            } else {
                SoundboardActionMode::PlayStop
            };
            self.trigger(req);
        }
    }

    fn enqueue_prepared(&self, req: PlayRequest, prepared: PreparedAudio) {
        let sink = normalize_output_target(&req.output_sink);
        let bus = self.get_or_create_bus(&sink);
        let voice_id = self.next_voice_id.fetch_add(1, Ordering::Relaxed);
        let looping = req.mode == SoundboardActionMode::LoopStop;

        let voice = match prepared {
            PreparedAudio::Cached(clip) => ActiveVoice::from_cached(
                voice_id,
                req.slot_key.clone(),
                clip,
                looping,
                req.fade_mode,
                req.fade_secs,
                req.volume_pct,
            ),
            PreparedAudio::Streaming { path, info } => ActiveVoice::from_streamed(
                voice_id,
                req.slot_key.clone(),
                path,
                info.duration_secs,
                looping,
                req.fade_mode,
                req.fade_secs,
                req.volume_pct,
            ),
        };

        {
            let mut g = bus.state.lock().unwrap();
            if req.mode == SoundboardActionMode::PlayOverlap {
                let mut count = g.voices.iter().filter(|v| v.slot_key == req.slot_key).count();
                if count >= MAX_OVERLAP_VOICES_PER_SLOT {
                    for v in g.voices.iter_mut() {
                        if v.slot_key == req.slot_key && count >= MAX_OVERLAP_VOICES_PER_SLOT {
                            v.begin_hard_stop();
                            count -= 1;
                        }
                    }
                }
            }
            g.voices.push(voice);
        }
        bus.ensure_worker();
    }

    /// Stops all active voices belonging to `slot_key` (respecting Fade Out unless overridden).
    pub fn stop_slot(&self, slot_key: &str, override_fade_out_secs: Option<u8>) {
        let buses: Vec<Arc<OutputBus>> = self.buses.lock().unwrap().values().cloned().collect();
        for bus in buses {
            let mut g = bus.state.lock().unwrap();
            for v in g.voices.iter_mut() {
                if v.slot_key == slot_key {
                    v.begin_stop(override_fade_out_secs);
                }
            }
        }
    }

    /// Immediately hard-stops (10ms anti-click) all voices for `slot_key`.
    pub fn hard_stop_slot(&self, slot_key: &str) {
        let buses: Vec<Arc<OutputBus>> = self.buses.lock().unwrap().values().cloned().collect();
        for bus in buses {
            let mut g = bus.state.lock().unwrap();
            for v in g.voices.iter_mut() {
                if v.slot_key == slot_key {
                    v.begin_hard_stop();
                }
            }
        }
    }

    /// Stops ALL active soundboard voices across every key and output bus.
    pub fn stop_all(&self, fade_out_secs: Option<u8>) {
        // Bump all slot generations to cancel any in-flight cold decodes
        {
            let mut gens = self.slot_generations.lock().unwrap();
            for v in gens.values_mut() {
                *v = v.wrapping_add(1);
            }
        }
        self.pending_slots.lock().unwrap().clear();
        let buses: Vec<Arc<OutputBus>> = self.buses.lock().unwrap().values().cloned().collect();
        for bus in buses {
            let mut g = bus.state.lock().unwrap();
            for v in g.voices.iter_mut() {
                v.begin_stop(fade_out_secs);
            }
        }
    }

    /// Live-updates volume on all currently playing voices for `slot_key` (smoothly slewed!).
    pub fn update_slot_volume(&self, slot_key: &str, volume_pct: u8) {
        let buses: Vec<Arc<OutputBus>> = self.buses.lock().unwrap().values().cloned().collect();
        for bus in buses {
            let mut g = bus.state.lock().unwrap();
            for v in g.voices.iter_mut() {
                if v.slot_key == slot_key {
                    v.set_volume_pct(volume_pct);
                }
            }
        }
    }

    /// Live-updates fade configuration on all currently playing voices for `slot_key`.
    pub fn update_slot_fade(&self, slot_key: &str, fade_mode: FadeMode, fade_secs: u8) {
        let buses: Vec<Arc<OutputBus>> = self.buses.lock().unwrap().values().cloned().collect();
        for bus in buses {
            let mut g = bus.state.lock().unwrap();
            for v in g.voices.iter_mut() {
                if v.slot_key == slot_key {
                    v.set_fade_config(fade_mode, fade_secs);
                }
            }
        }
    }

    pub fn has_active_voices(&self, slot_key: &str) -> bool {
        let buses: Vec<Arc<OutputBus>> = self.buses.lock().unwrap().values().cloned().collect();
        for bus in buses {
            let g = bus.state.lock().unwrap();
            if g.voices
                .iter()
                .any(|v| v.slot_key == slot_key && !v.is_finished())
            {
                return true;
            }
        }
        false
    }

    /// Returns total active voices across ALL soundboard slots (used by `Stop All Audio` indicator).
    pub fn total_active_voices(&self) -> usize {
        let buses: Vec<Arc<OutputBus>> = self.buses.lock().unwrap().values().cloned().collect();
        let mut total = 0usize;
        for bus in buses {
            let g = bus.state.lock().unwrap();
            total += g.voices.iter().filter(|v| !v.is_finished()).count();
        }
        total
    }

    /// Returns live playback status, progress, and peak level for `slot_key`.
    pub fn slot_status(&self, slot_key: &str) -> SlotPlaybackStatus {
        let buses: Vec<Arc<OutputBus>> = self.buses.lock().unwrap().values().cloned().collect();
        let mut status = SlotPlaybackStatus::default();
        let mut newest_id = 0u64;

        for bus in buses {
            let g = bus.state.lock().unwrap();
            for v in &g.voices {
                if v.slot_key != slot_key || v.is_finished() {
                    continue;
                }
                status.active_voices += 1;
                status.is_playing = true;
                if v.looping {
                    status.is_looping = true;
                }
                if v.recent_peak > status.level {
                    status.level = v.recent_peak;
                }
                if v.id >= newest_id {
                    newest_id = v.id;
                    status.is_fading_out = v.is_fading_out();
                    status.progress = v.progress();
                    status.elapsed_secs = v.elapsed_secs();
                    status.duration_secs = v.duration_secs();
                }
            }
        }

        status.last_error = self.slot_errors.lock().unwrap().get(slot_key).cloned();
        status
    }

    /// Fires a one-shot audio clip (used by Multi-Action `PlaySound` steps).
    pub fn play_one_shot(self: &Arc<Self>, file_path: &str, volume_pct: u8, output_sink: &str) {
        let trimmed = file_path.trim();
        if trimmed.is_empty() {
            return;
        }
        let unique_slot = format!(
            "__multi_sound_{}",
            self.next_voice_id.fetch_add(1, Ordering::Relaxed)
        );
        self.trigger(PlayRequest {
            slot_key: unique_slot,
            file_path: PathBuf::from(trimmed),
            mode: SoundboardActionMode::PlayOverlap,
            fade_mode: FadeMode::None,
            fade_secs: DEFAULT_FADE_SECS,
            volume_pct,
            output_sink: output_sink.to_string(),
        });
    }
}
