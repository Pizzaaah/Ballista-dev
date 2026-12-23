use crate::plugins::ballista_core::volume::backend::apply_pdeathsig;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Instant, UNIX_EPOCH};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    CodecParameters, DecoderOptions, CODEC_TYPE_AAC, CODEC_TYPE_ALAC, CODEC_TYPE_FLAC,
    CODEC_TYPE_MP3, CODEC_TYPE_NULL,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Target mixer sample rate (native PipeWire clock rate — zero server resampling).
pub const OUTPUT_SAMPLE_RATE: u32 = 48_000;
/// Interleaved stereo output channel count.
pub const OUTPUT_CHANNELS: usize = 2;
/// Clips up to 30 seconds (~11.5 MB stereo f32) are cached in memory for 0ms repeat/overlap latency.
const MAX_CACHED_CLIP_SECS: f64 = 30.0;
const MAX_CACHED_FRAMES: usize = (OUTPUT_SAMPLE_RATE as usize) * 30;
/// Total LRU RAM budget for decoded soundboard clips (64 MB).
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Streaming chunk size sent from background decoder to mixer (4800 stereo frames = 100ms).
const STREAM_CHUNK_SAMPLES: usize = 4800 * OUTPUT_CHANNELS;

/// Recognized Soundboard file extensions (1:1 with Elgato Stream Deck Soundboard).
pub const SUPPORTED_EXTENSIONS: &[&str] = &["wav", "flac", "mp3", "m4a"];

#[derive(Debug, Clone, PartialEq)]
pub struct AudioFileInfo {
    pub format_label: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_secs: Option<f64>,
}

impl AudioFileInfo {
    pub fn summary_badge(&self) -> String {
        let mut parts = vec![self.format_label.clone()];
        if let Some(dur) = self.duration_secs {
            parts.push(format_duration(dur));
        }
        if self.sample_rate > 0 {
            let khz = self.sample_rate as f64 / 1000.0;
            if (khz - khz.round()).abs() < 0.05 {
                parts.push(format!("{} kHz", khz.round() as u32));
            } else {
                parts.push(format!("{khz:.1} kHz"));
            }
        }
        parts.join(" · ")
    }
}

pub fn format_duration(secs: f64) -> String {
    let clamped = secs.max(0.0);
    if clamped < 60.0 {
        format!("{clamped:.1}s")
    } else {
        let total_s = clamped.round() as u64;
        let m = total_s / 60;
        let s = total_s % 60;
        format!("{m}:{s:02}")
    }
}

pub fn is_supported_audio_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let lower = e.to_ascii_lowercase();
            SUPPORTED_EXTENSIONS.contains(&lower.as_str())
        })
        .unwrap_or(false)
}

#[derive(Debug)]
pub struct DecodedClip {
    pub info: AudioFileInfo,
    /// Interleaved stereo f32 PCM at 48,000 Hz (`samples.len()` is always even).
    pub samples: Vec<f32>,
}

impl DecodedClip {
    pub fn total_frames(&self) -> usize {
        self.samples.len() / OUTPUT_CHANNELS
    }

    fn approx_bytes(&self) -> usize {
        self.samples.len() * std::mem::size_of::<f32>()
    }
}

#[derive(Debug, Clone)]
pub enum PreparedAudio {
    Cached(Arc<DecodedClip>),
    Streaming { path: PathBuf, info: AudioFileInfo },
}

/// Stateful streaming stereo downmixer + linear resampler targeting 48,000 Hz stereo f32.
/// Preserves exact fractional phase and boundary samples across packet boundaries so
/// resampled MP3/WAV/FLAC/M4A packets stitch together with zero clicks or discontinuities.
pub struct StereoResampler {
    src_rate: u32,
    src_channels: usize,
    step: f64,
    phase: f64,
    prev_l: f32,
    prev_r: f32,
    has_prev: bool,
}

impl StereoResampler {
    pub fn new(src_rate: u32, src_channels: usize) -> Self {
        let rate = src_rate.max(1);
        let ch = src_channels.max(1);
        Self {
            src_rate: rate,
            src_channels: ch,
            step: rate as f64 / OUTPUT_SAMPLE_RATE as f64,
            phase: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            has_prev: false,
        }
    }

    #[inline]
    fn frame_to_stereo(frame: &[f32]) -> (f32, f32) {
        const INV_SQRT_2: f32 = std::f32::consts::FRAC_1_SQRT_2;
        match frame.len() {
            0 => (0.0, 0.0),
            1 => (frame[0], frame[0]),
            2 => (frame[0], frame[1]),
            3 => {
                // L, R, C
                let c = frame[2] * INV_SQRT_2;
                ((frame[0] + c) * INV_SQRT_2, (frame[1] + c) * INV_SQRT_2)
            }
            4 | 5 => {
                // FL, FR, RL/C, RR/SL
                let l = (frame[0] + frame[2] * INV_SQRT_2) * INV_SQRT_2;
                let r = (frame[1] + frame[3] * INV_SQRT_2) * INV_SQRT_2;
                (l, r)
            }
            _ => {
                // 5.1 / 7.1 folddown: FL(0), FR(1), C(2), LFE(3), SL(4), SR(5)
                let c = frame[2] * INV_SQRT_2;
                let l = (frame[0] + c + frame[4] * INV_SQRT_2) * 0.58;
                let r = (frame[1] + c + frame[5] * INV_SQRT_2) * 0.58;
                (l, r)
            }
        }
    }

    pub fn push_interleaved(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let ch = self.src_channels;
        let frames = input.len() / ch;
        if frames == 0 {
            return;
        }

        // Fast path: already 48 kHz
        if self.src_rate == OUTPUT_SAMPLE_RATE {
            out.reserve(frames * OUTPUT_CHANNELS);
            if ch == 2 {
                out.extend_from_slice(&input[..frames * 2]);
            } else {
                for f in input[..frames * ch].chunks_exact(ch) {
                    let (l, r) = Self::frame_to_stereo(f);
                    out.push(l);
                    out.push(r);
                }
            }
            return;
        }

        // Convert incoming chunk to stereo frames
        let mut stereo_l = Vec::with_capacity(frames + 1);
        let mut stereo_r = Vec::with_capacity(frames + 1);
        let base_offset: usize;
        if self.has_prev {
            stereo_l.push(self.prev_l);
            stereo_r.push(self.prev_r);
            base_offset = 1;
        } else {
            base_offset = 0;
        }

        for f in input[..frames * ch].chunks_exact(ch) {
            let (l, r) = Self::frame_to_stereo(f);
            stereo_l.push(l);
            stereo_r.push(r);
        }

        let total = stereo_l.len();
        if total < 2 {
            self.prev_l = stereo_l[0];
            self.prev_r = stereo_r[0];
            self.has_prev = true;
            return;
        }

        let mut pos = if self.has_prev { self.phase } else { 0.0 };
        let limit = (total - 1) as f64;
        let est_out = ((limit - pos) / self.step).max(0.0) as usize + 2;
        out.reserve(est_out * OUTPUT_CHANNELS);

        while pos < limit {
            let i0 = pos.floor() as usize;
            let frac = (pos - i0 as f64) as f32;
            let i1 = (i0 + 1).min(total - 1);
            let l = stereo_l[i0] + (stereo_l[i1] - stereo_l[i0]) * frac;
            let r = stereo_r[i0] + (stereo_r[i1] - stereo_r[i0]) * frac;
            out.push(l);
            out.push(r);
            pos += self.step;
        }

        // Carry fractional position relative to the last frame into the next packet
        self.prev_l = stereo_l[total - 1];
        self.prev_r = stereo_r[total - 1];
        self.has_prev = true;
        self.phase = (pos - limit).max(0.0);
        let _ = base_offset;
    }

    pub fn flush(&mut self, out: &mut Vec<f32>) {
        if self.src_rate != OUTPUT_SAMPLE_RATE && self.has_prev && self.phase < 0.5 {
            out.push(self.prev_l);
            out.push(self.prev_r);
        }
        self.has_prev = false;
        self.phase = 0.0;
    }
}

fn codec_and_ext_label(path: &Path, params: &CodecParameters) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match (ext.as_str(), params.codec) {
        ("m4a" | "mp4", CODEC_TYPE_ALAC) => "M4A (ALAC)".to_string(),
        ("m4a" | "mp4", CODEC_TYPE_AAC) => "M4A (AAC)".to_string(),
        ("m4a" | "mp4", _) => "M4A".to_string(),
        ("wav", _) => "WAV".to_string(),
        ("flac", _) | (_, CODEC_TYPE_FLAC) => "FLAC".to_string(),
        ("mp3", _) | (_, CODEC_TYPE_MP3) => "MP3".to_string(),
        (_, CODEC_TYPE_AAC) => "M4A (AAC)".to_string(),
        (_, CODEC_TYPE_ALAC) => "M4A (ALAC)".to_string(),
        _ => {
            if !ext.is_empty() {
                ext.to_ascii_uppercase()
            } else {
                "AUDIO".to_string()
            }
        }
    }
}

fn open_symphonia_reader(
    path: &Path,
) -> Result<
    (
        Box<dyn symphonia::core::formats::FormatReader>,
        u32,
        CodecParameters,
        AudioFileInfo,
    ),
    String,
> {
    let file = File::open(path).map_err(|e| format!("Cannot open audio file: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(&ext.to_ascii_lowercase());
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions {
                enable_gapless: true,
                ..Default::default()
            },
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("Unsupported or invalid audio file: {e}"))?;

    let format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "No decodable audio track found".to_string())?;

    let track_id = track.id;
    let params = track.codec_params.clone();
    let sample_rate = params.sample_rate.unwrap_or(OUTPUT_SAMPLE_RATE);
    let channels = params.channels.map(|c| c.count() as u16).unwrap_or(2);
    let duration_secs = params.n_frames.and_then(|nf| {
        if let Some(tb) = params.time_base {
            let t = tb.calc_time(nf);
            Some(t.seconds as f64 + t.frac)
        } else if sample_rate > 0 {
            Some(nf as f64 / sample_rate as f64)
        } else {
            None
        }
    });

    let info = AudioFileInfo {
        format_label: codec_and_ext_label(path, &params),
        sample_rate,
        channels,
        duration_secs,
    };

    Ok((format, track_id, params, info))
}

/// Fast header-only metadata probe for WAV, FLAC, MP3, and M4A files.
/// Falls back to `ffprobe` if Symphonia encounters an exotic container/codec.
pub fn probe_audio_file(path: &Path) -> Result<AudioFileInfo, String> {
    if !path.exists() {
        return Err("Audio file not found".to_string());
    }
    match open_symphonia_reader(path) {
        Ok((_, _, _, info)) => Ok(info),
        Err(sym_err) => {
            if let Some(info) = probe_with_ffprobe(path) {
                Ok(info)
            } else if !is_supported_audio_extension(path) {
                Err(format!(
                    "Unsupported file type (supported: {})",
                    SUPPORTED_EXTENSIONS.join(", ").to_ascii_uppercase()
                ))
            } else {
                Err(sym_err)
            }
        }
    }
}

fn probe_with_ffprobe(path: &Path) -> Option<AudioFileInfo> {
    let mut cmd = Command::new("ffprobe");
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "a:0",
        "-show_entries",
        "stream=codec_name,sample_rate,channels:format=duration",
        "-of",
        "default=noprint_wrappers=1",
    ])
    .arg(path)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    apply_pdeathsig(&mut cmd);

    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut codec_name = String::new();
    let mut sample_rate = OUTPUT_SAMPLE_RATE;
    let mut channels = 2u16;
    let mut duration = None;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "codec_name" => codec_name = v.trim().to_ascii_uppercase(),
                "sample_rate" => {
                    if let Ok(sr) = v.trim().parse::<u32>() {
                        sample_rate = sr;
                    }
                }
                "channels" => {
                    if let Ok(ch) = v.trim().parse::<u16>() {
                        channels = ch;
                    }
                }
                "duration" => {
                    if let Ok(d) = v.trim().parse::<f64>() {
                        if d.is_finite() && d > 0.0 {
                            duration = Some(d);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or_else(|| "AUDIO".into());
    let format_label = if ext == "M4A" && !codec_name.is_empty() {
        format!("M4A ({codec_name})")
    } else if !ext.is_empty() {
        ext
    } else {
        codec_name
    };
    Some(AudioFileInfo {
        format_label,
        sample_rate,
        channels,
        duration_secs: duration,
    })
}

/// Decodes an entire audio file into 48 kHz interleaved stereo f32 PCM.
/// Returns `Ok(None)` if the audio exceeds `max_frames` (signaling caller to stream instead).
pub fn decode_clip_to_pcm(
    path: &Path,
    max_frames: usize,
) -> Result<Option<DecodedClip>, String> {
    match decode_clip_symphonia(path, max_frames) {
        Ok(res) => Ok(res),
        Err(sym_err) => {
            // Transparent fallback for exotic codecs (e.g. HE-AAC v2 / xHE-AAC inside .m4a)
            match decode_clip_ffmpeg(path, max_frames) {
                Ok(res) => Ok(res),
                Err(_) => Err(sym_err),
            }
        }
    }
}

fn decode_clip_symphonia(
    path: &Path,
    max_frames: usize,
) -> Result<Option<DecodedClip>, String> {
    let (mut format, track_id, params, mut info) = open_symphonia_reader(path)?;

    if let Some(dur) = info.duration_secs {
        if dur > (max_frames as f64 / OUTPUT_SAMPLE_RATE as f64) + 0.5 {
            return Ok(None);
        }
    }

    let mut decoder = symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
        .map_err(|e| format!("Unsupported audio codec: {e}"))?;

    let mut samples: Vec<f32> = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut resampler: Option<StereoResampler> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => {
                if samples.is_empty() {
                    return Err(format!("Error reading audio packets: {e}"));
                }
                break;
            }
        };

        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(_)) => break,
            Err(e) => {
                if samples.is_empty() {
                    return Err(format!("Audio decode error: {e}"));
                }
                break;
            }
        };

        let spec = *decoded.spec();
        let ch = spec.channels.count().max(1);
        let sr = spec.rate.max(1);
        info.sample_rate = sr;
        info.channels = ch as u16;

        let rs = resampler.get_or_insert_with(|| StereoResampler::new(sr, ch));
        let capacity = decoded.capacity() as u64;
        let need_new_buf = sample_buf
            .as_ref()
            .map(|b| b.capacity() < decoded.frames() * ch)
            .unwrap_or(true);
        if need_new_buf {
            sample_buf = Some(SampleBuffer::<f32>::new(capacity, spec));
        }

        if let Some(ref mut sb) = sample_buf {
            sb.copy_interleaved_ref(decoded);
            rs.push_interleaved(sb.samples(), &mut samples);
        }

        if samples.len() / OUTPUT_CHANNELS > max_frames {
            return Ok(None);
        }
    }

    if let Some(ref mut rs) = resampler {
        rs.flush(&mut samples);
    }

    if samples.is_empty() {
        return Err("Audio file contained no playable samples".to_string());
    }

    info.duration_secs = Some((samples.len() / OUTPUT_CHANNELS) as f64 / OUTPUT_SAMPLE_RATE as f64);
    Ok(Some(DecodedClip { info, samples }))
}

fn decode_clip_ffmpeg(path: &Path, max_frames: usize) -> Result<Option<DecodedClip>, String> {
    let mut info = probe_with_ffprobe(path).unwrap_or_else(|| {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| "AUDIO".into());
        AudioFileInfo {
            format_label: ext,
            sample_rate: OUTPUT_SAMPLE_RATE,
            channels: 2,
            duration_secs: None,
        }
    });

    if let Some(dur) = info.duration_secs {
        if dur > (max_frames as f64 / OUTPUT_SAMPLE_RATE as f64) + 0.5 {
            return Ok(None);
        }
    }

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-f", "f32le", "-ac", "2", "-ar", "48000", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    apply_pdeathsig(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("ffmpeg fallback unavailable: {e}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg stdout unavailable".to_string())?;

    let mut samples: Vec<f32> = Vec::new();
    let mut buf = [0u8; 16384];
    let mut leftover = Vec::<u8>::with_capacity(8);

    loop {
        match stdout.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                leftover.extend_from_slice(&buf[..n]);
                let usable = leftover.len() - (leftover.len() % 4);
                samples.reserve(usable / 4);
                for chunk in leftover[..usable].chunks_exact(4) {
                    samples.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                }
                leftover.drain(..usable);
                if samples.len() / OUTPUT_CHANNELS > max_frames {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(None);
                }
            }
            Err(_) => break,
        }
    }

    let _ = child.wait();
    if samples.len() % 2 != 0 {
        samples.pop();
    }
    if samples.is_empty() {
        return Err("ffmpeg produced no playable audio samples".to_string());
    }
    info.duration_secs = Some((samples.len() / OUTPUT_CHANNELS) as f64 / OUTPUT_SAMPLE_RATE as f64);
    Ok(Some(DecodedClip { info, samples }))
}

/// Spawns a bounded background streaming decoder thread for long audio tracks (>30s).
/// Feeds 48 kHz interleaved stereo f32 chunks until EOF (or loops seamlessly when `looping == true`)
/// and exits cleanly when `cancel` is set or the receiver is dropped.
pub fn spawn_stream_decoder(
    path: PathBuf,
    looping: bool,
    cancel: Arc<AtomicBool>,
) -> mpsc::Receiver<Vec<f32>> {
    let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(8);
    std::thread::Builder::new()
        .name("ballista-sb-decode".into())
        .spawn(move || {
            loop {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let ok = stream_once_symphonia(&path, &cancel, &tx)
                    || stream_once_ffmpeg(&path, &cancel, &tx);
                if !ok || !looping || cancel.load(Ordering::Relaxed) {
                    break;
                }
            }
        })
        .ok();
    rx
}

fn stream_once_symphonia(
    path: &Path,
    cancel: &AtomicBool,
    tx: &mpsc::SyncSender<Vec<f32>>,
) -> bool {
    let Ok((mut format, track_id, params, _)) = open_symphonia_reader(path) else {
        return false;
    };
    let Ok(mut decoder) = symphonia::default::get_codecs().make(&params, &DecoderOptions::default())
    else {
        return false;
    };

    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut resampler: Option<StereoResampler> = None;
    let mut out_chunk = Vec::<f32>::with_capacity(STREAM_CHUNK_SAMPLES * 2);
    let mut produced_any = false;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        };

        let spec = *decoded.spec();
        let ch = spec.channels.count().max(1);
        let sr = spec.rate.max(1);
        let rs = resampler.get_or_insert_with(|| StereoResampler::new(sr, ch));
        let need_new = sample_buf
            .as_ref()
            .map(|b| b.capacity() < decoded.frames() * ch)
            .unwrap_or(true);
        if need_new {
            sample_buf = Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
        }
        if let Some(ref mut sb) = sample_buf {
            sb.copy_interleaved_ref(decoded);
            rs.push_interleaved(sb.samples(), &mut out_chunk);
        }

        while out_chunk.len() >= STREAM_CHUNK_SAMPLES {
            let chunk: Vec<f32> = out_chunk.drain(..STREAM_CHUNK_SAMPLES).collect();
            produced_any = true;
            if tx.send(chunk).is_err() {
                return false;
            }
        }
    }

    if let Some(ref mut rs) = resampler {
        rs.flush(&mut out_chunk);
    }
    if !out_chunk.is_empty() && !cancel.load(Ordering::Relaxed) {
        if out_chunk.len() % 2 != 0 {
            out_chunk.pop();
        }
        if !out_chunk.is_empty() {
            produced_any = true;
            let _ = tx.send(out_chunk);
        }
    }
    produced_any
}

fn stream_once_ffmpeg(
    path: &Path,
    cancel: &AtomicBool,
    tx: &mpsc::SyncSender<Vec<f32>>,
) -> bool {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-f", "f32le", "-ac", "2", "-ar", "48000", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    apply_pdeathsig(&mut cmd);

    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };

    let mut buf = [0u8; 16384];
    let mut leftover = Vec::<u8>::with_capacity(8);
    let mut out_chunk = Vec::<f32>::with_capacity(STREAM_CHUNK_SAMPLES * 2);
    let mut produced_any = false;

    while !cancel.load(Ordering::Relaxed) {
        match stdout.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                leftover.extend_from_slice(&buf[..n]);
                let usable = leftover.len() - (leftover.len() % 4);
                for c in leftover[..usable].chunks_exact(4) {
                    out_chunk.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
                }
                leftover.drain(..usable);
                while out_chunk.len() >= STREAM_CHUNK_SAMPLES {
                    let chunk: Vec<f32> = out_chunk.drain(..STREAM_CHUNK_SAMPLES).collect();
                    produced_any = true;
                    if tx.send(chunk).is_err() {
                        let _ = child.kill();
                        let _ = child.wait();
                        return false;
                    }
                }
            }
        }
    }

    if cancel.load(Ordering::Relaxed) {
        let _ = child.kill();
    }
    let _ = child.wait();

    if !out_chunk.is_empty() && !cancel.load(Ordering::Relaxed) {
        if out_chunk.len() % 2 != 0 {
            out_chunk.pop();
        }
        if !out_chunk.is_empty() {
            produced_any = true;
            let _ = tx.send(out_chunk);
        }
    }
    produced_any
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FileStamp {
    path: PathBuf,
    len: u64,
    mtime_ns: u128,
}

fn compute_stamp(path: &Path) -> Result<FileStamp, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Audio file not found: {e}"))?;
    if !meta.is_file() {
        return Err("Selected path is not a regular audio file".to_string());
    }
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok(FileStamp {
        path: path.to_path_buf(),
        len: meta.len(),
        mtime_ns,
    })
}

struct CachedEntry {
    clip: Arc<DecodedClip>,
    last_used: Instant,
    bytes: usize,
}

struct ClipCacheInner {
    entries: HashMap<FileStamp, CachedEntry>,
    total_bytes: usize,
    probed: HashMap<FileStamp, AudioFileInfo>,
}

/// Process-wide bounded LRU cache of decoded soundboard clips (<= 30s each, 64 MB cap)
/// and probed file metadata. Automatically invalidates on file size or mtime changes.
pub struct ClipCache {
    inner: Mutex<ClipCacheInner>,
}

static CLIP_CACHE: OnceLock<ClipCache> = OnceLock::new();

impl ClipCache {
    pub fn global() -> &'static Self {
        CLIP_CACHE.get_or_init(|| Self {
            inner: Mutex::new(ClipCacheInner {
                entries: HashMap::new(),
                total_bytes: 0,
                probed: HashMap::new(),
            }),
        })
    }

    /// Probes metadata (cached by path+len+mtime). Fast header read, never decodes full audio.
    pub fn probe_cached(&self, path: &Path) -> Result<AudioFileInfo, String> {
        let stamp = compute_stamp(path)?;
        {
            let g = self.inner.lock().unwrap();
            if let Some(entry) = g.entries.get(&stamp) {
                return Ok(entry.clip.info.clone());
            }
            if let Some(info) = g.probed.get(&stamp) {
                return Ok(info.clone());
            }
        }
        let info = probe_audio_file(path)?;
        let mut g = self.inner.lock().unwrap();
        if g.probed.len() > 256 {
            g.probed.clear();
        }
        g.probed.insert(stamp, info.clone());
        Ok(info)
    }

    /// Prepares an audio file for playback: returns an instant cached PCM buffer for short clips
    /// (<= 30s) or a zero-bloat streaming handle for long music/ambient tracks (> 30s).
    pub fn prepare(&self, path: &Path) -> Result<PreparedAudio, String> {
        let stamp = compute_stamp(path)?;
        {
            let mut g = self.inner.lock().unwrap();
            if let Some(entry) = g.entries.get_mut(&stamp) {
                entry.last_used = Instant::now();
                return Ok(PreparedAudio::Cached(entry.clip.clone()));
            }
        }

        let probed = self.probe_cached(path)?;
        if let Some(dur) = probed.duration_secs {
            if dur > MAX_CACHED_CLIP_SECS {
                return Ok(PreparedAudio::Streaming {
                    path: path.to_path_buf(),
                    info: probed,
                });
            }
        }

        match decode_clip_to_pcm(path, MAX_CACHED_FRAMES)? {
            Some(clip) => {
                let bytes = clip.approx_bytes();
                let arc = Arc::new(clip);
                let mut g = self.inner.lock().unwrap();
                g.probed.insert(stamp.clone(), arc.info.clone());
                // Evict least-recently-used entries until budget fits
                while g.total_bytes + bytes > MAX_CACHE_BYTES && !g.entries.is_empty() {
                    let oldest_key = g
                        .entries
                        .iter()
                        .min_by_key(|(_, e)| e.last_used)
                        .map(|(k, _)| k.clone());
                    if let Some(k) = oldest_key {
                        if let Some(removed) = g.entries.remove(&k) {
                            g.total_bytes = g.total_bytes.saturating_sub(removed.bytes);
                        }
                    } else {
                        break;
                    }
                }
                if bytes <= MAX_CACHE_BYTES {
                    g.total_bytes += bytes;
                    g.entries.insert(
                        stamp,
                        CachedEntry {
                            clip: arc.clone(),
                            last_used: Instant::now(),
                            bytes,
                        },
                    );
                }
                Ok(PreparedAudio::Cached(arc))
            }
            None => Ok(PreparedAudio::Streaming {
                path: path.to_path_buf(),
                info: probed,
            }),
        }
    }
}
