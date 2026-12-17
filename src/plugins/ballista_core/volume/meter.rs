use crate::plugins::ballista_core::volume::backend::apply_pdeathsig;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, Default)]
pub struct StereoPeak {
    pub left: f32,
    pub right: f32,
}

impl StereoPeak {
    pub fn max_ch(self) -> f32 {
        self.left.max(self.right)
    }
}

/// Critically damped broadcast VU ballistics matching WaveController's 30 FPS dial feel.
#[derive(Debug, Clone, Default)]
pub struct DialVuAnim {
    pub peak_l: f32,
    pub peak_r: f32,
    pub peak_hold: f32,
    pub peak_hold_at: Option<Instant>,
    pub last_adjust_at: Option<Instant>,
}

impl DialVuAnim {
    pub fn step(&mut self, raw: StereoPeak, live_enabled: bool, muted: bool, now: Instant) {
        if live_enabled && !muted {
            let rl = raw.left.clamp(0.0, 1.0);
            let rr = raw.right.clamp(0.0, 1.0);
            if rl > self.peak_l {
                self.peak_l = (self.peak_l + (rl - self.peak_l) * 0.45).min(1.0);
            } else {
                self.peak_l = (self.peak_l + (rl - self.peak_l) * 0.20).max(0.0);
                if self.peak_l < 0.005 {
                    self.peak_l = 0.0;
                }
            }
            if rr > self.peak_r {
                self.peak_r = (self.peak_r + (rr - self.peak_r) * 0.45).min(1.0);
            } else {
                self.peak_r = (self.peak_r + (rr - self.peak_r) * 0.20).max(0.0);
                if self.peak_r < 0.005 {
                    self.peak_r = 0.0;
                }
            }
            let p = self.peak_l.max(self.peak_r);
            if p >= self.peak_hold {
                self.peak_hold = p;
                self.peak_hold_at = Some(now);
            } else if self
                .peak_hold_at
                .map(|t| now.duration_since(t).as_secs_f32() > 1.2)
                .unwrap_or(true)
            {
                self.peak_hold = (self.peak_hold - 0.03).max(p);
                if self.peak_hold < 0.005 {
                    self.peak_hold = 0.0;
                }
            }
        } else {
            if self.peak_l > 0.0 || self.peak_r > 0.0 {
                self.peak_l = (self.peak_l * 0.86 - 0.006).max(0.0);
                self.peak_r = (self.peak_r * 0.86 - 0.006).max(0.0);
            }
            if self.peak_hold > 0.0 {
                self.peak_hold = (self.peak_hold - 0.04).max(0.0);
            }
        }

        // Expire the 2.0s Live-VU white volume-peek window cleanly so `on_tick()` detects the
        // `Some -> None` transition and emits `DirtyVisual` even when the audio target is silent.
        if !live_enabled {
            self.last_adjust_at = None;
        } else if let Some(t) = self.last_adjust_at {
            if now.saturating_duration_since(t).as_secs_f32() >= 2.0 {
                self.last_adjust_at = None;
            }
        }
    }

    pub fn mark_adjusted(&mut self, now: Instant) {
        self.last_adjust_at = Some(now);
    }

    pub fn is_adjusting(&self, now: Instant) -> bool {
        self.last_adjust_at
            .map(|t| now.saturating_duration_since(t).as_secs_f32() < 2.0)
            .unwrap_or(false)
    }

    pub fn is_active(&self, now: Instant) -> bool {
        self.peak_l > 0.004 || self.peak_r > 0.004 || self.peak_hold > 0.004 || self.is_adjusting(now)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MeterTargetKey {
    pub node_name: String,
    pub is_sink: bool,
}

struct MeterStream {
    stop: AtomicBool,
    peak_l_bits: AtomicU32,
    peak_r_bits: AtomicU32,
    child: Mutex<Option<Child>>,
}

impl MeterStream {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            stop: AtomicBool::new(false),
            peak_l_bits: AtomicU32::new(0.0f32.to_bits()),
            peak_r_bits: AtomicU32::new(0.0f32.to_bits()),
            child: Mutex::new(None),
        })
    }

    fn read_peak(&self) -> StereoPeak {
        StereoPeak {
            left: f32::from_bits(self.peak_l_bits.load(Ordering::Relaxed)),
            right: f32::from_bits(self.peak_r_bits.load(Ordering::Relaxed)),
        }
    }

    fn write_peak(&self, l: f32, r: f32) {
        self.peak_l_bits.store(l.to_bits(), Ordering::Relaxed);
        self.peak_r_bits.store(r.to_bits(), Ordering::Relaxed);
    }

    fn terminate(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.write_peak(0.0, 0.0);
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

struct StreamEntry {
    refs: usize,
    stream: Arc<MeterStream>,
}

/// Shared ref-counted passive PipeWire peak meter service.
/// Multiple tiles targeting the same audio node share a single `pw-record` capture process,
/// and releasing the last lease kills and reaps the subprocess immediately.
pub struct PeakMeterService {
    streams: Mutex<HashMap<MeterTargetKey, StreamEntry>>,
}

static METER_SERVICE_SINGLETON: OnceLock<Arc<PeakMeterService>> = OnceLock::new();

impl PeakMeterService {
    pub fn global() -> Arc<Self> {
        METER_SERVICE_SINGLETON
            .get_or_init(|| {
                Arc::new(Self {
                    streams: Mutex::new(HashMap::new()),
                })
            })
            .clone()
    }

    pub fn acquire(key: MeterTargetKey) -> MeterLease {
        let svc = Self::global();
        let stream = {
            let mut guard = svc.streams.lock().unwrap();
            if let Some(entry) = guard.get_mut(&key) {
                entry.refs += 1;
                entry.stream.clone()
            } else {
                let s = MeterStream::new();
                let s_bg = s.clone();
                let k_bg = key.clone();
                std::thread::Builder::new()
                    .name("ballista-vu-tap".into())
                    .spawn(move || meter_reader_loop(k_bg, s_bg))
                    .ok();
                guard.insert(
                    key.clone(),
                    StreamEntry {
                        refs: 1,
                        stream: s.clone(),
                    },
                );
                s
            }
        };
        MeterLease { svc, key, stream }
    }

    fn release(&self, key: &MeterTargetKey) {
        let to_stop = {
            let mut guard = self.streams.lock().unwrap();
            if let Some(entry) = guard.get_mut(key) {
                entry.refs = entry.refs.saturating_sub(1);
                if entry.refs == 0 {
                    guard.remove(key).map(|e| e.stream)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(stream) = to_stop {
            stream.terminate();
        }
    }
}

/// RAII lease keeping a shared peak meter stream alive while an action tile needs it.
pub struct MeterLease {
    svc: Arc<PeakMeterService>,
    key: MeterTargetKey,
    stream: Arc<MeterStream>,
}

impl MeterLease {
    pub fn key(&self) -> &MeterTargetKey {
        &self.key
    }

    pub fn peak(&self) -> StereoPeak {
        self.stream.read_peak()
    }
}

impl Drop for MeterLease {
    fn drop(&mut self) {
        self.svc.release(&self.key);
    }
}

fn target_hash(key: &MeterTargetKey) -> u64 {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

fn spawn_capture_process(key: &MeterTargetKey) -> Option<Child> {
    let tag = format!("ballista_vu_{:08x}", target_hash(key) & 0xffff_ffff);
    let has_explicit_target = !key.node_name.is_empty() && !key.node_name.starts_with('@');

    // 1. PipeWire-native passive capture via `pw-record` (zero `pw-link` graph surgery)
    let mut pw = Command::new("pw-record");
    pw.args([
        "--raw",
        "--format=s16",
        "--rate=48000",
        "--channels=2",
        "--latency=20ms",
    ]);
    if has_explicit_target {
        pw.arg("--target").arg(&key.node_name);
    }
    let props = if key.is_sink {
        format!(
            "node.name={tag} application.id=org.PulseAudio.pavucontrol node.passive=true stream.capture.sink=true"
        )
    } else {
        format!("node.name={tag} application.id=org.PulseAudio.pavucontrol node.passive=true")
    };
    pw.arg("-P")
        .arg(props)
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    apply_pdeathsig(&mut pw);

    if let Ok(child) = pw.spawn() {
        return Some(child);
    }

    // 2. PulseAudio fallback via `parecord` (GNOME mic icon suppressed via PULSE_PROP)
    let mut pa = Command::new("parecord");
    pa.args([
        "--raw",
        "--format=s16le",
        "--channels=2",
        "--rate=48000",
        "--latency-msec=25",
    ]);
    if has_explicit_target {
        let dev = if key.is_sink {
            format!("{}.monitor", key.node_name)
        } else {
            key.node_name.clone()
        };
        pa.arg(format!("--device={dev}"));
    }
    pa.env("PULSE_PROP", "application.id=org.PulseAudio.pavucontrol")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    apply_pdeathsig(&mut pa);

    pa.spawn().ok()
}

fn meter_reader_loop(key: MeterTargetKey, stream: Arc<MeterStream>) {
    let mut retry_delay_ms = 250u64;

    while !stream.stop.load(Ordering::Relaxed) {
        let Some(mut child) = spawn_capture_process(&key) else {
            std::thread::sleep(Duration::from_millis(retry_delay_ms));
            retry_delay_ms = (retry_delay_ms * 2).min(4000);
            continue;
        };
        retry_delay_ms = 250;

        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            break;
        };

        {
            let mut cg = stream.child.lock().unwrap();
            if stream.stop.load(Ordering::SeqCst) {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            *cg = Some(child);
        }

        // 4096 bytes = 1024 stereo s16 frames ≈ 21.3ms at 48 kHz
        let mut buf = [0u8; 4096];
        let mut smooth_l = 0.0f32;
        let mut smooth_r = 0.0f32;

        while !stream.stop.load(Ordering::Relaxed) {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let usable = n - (n % 4);
                    if usable == 0 {
                        continue;
                    }
                    let mut max_l: i32 = 0;
                    let mut max_r: i32 = 0;
                    for frame in buf[..usable].chunks_exact(4) {
                        let sl = i16::from_le_bytes([frame[0], frame[1]]) as i32;
                        let sr = i16::from_le_bytes([frame[2], frame[3]]) as i32;
                        let al = sl.abs();
                        let ar = sr.abs();
                        if al > max_l {
                            max_l = al;
                        }
                        if ar > max_r {
                            max_r = ar;
                        }
                    }
                    let raw_l = ((max_l as f32 / 32768.0) * 1.35).clamp(0.0, 1.0);
                    let raw_r = ((max_r as f32 / 32768.0) * 1.35).clamp(0.0, 1.0);
                    smooth_l = raw_l.max(smooth_l * 0.80);
                    smooth_r = raw_r.max(smooth_r * 0.80);
                    if smooth_l < 0.004 {
                        smooth_l = 0.0;
                    }
                    if smooth_r < 0.004 {
                        smooth_r = 0.0;
                    }
                    stream.write_peak(smooth_l, smooth_r);
                }
            }
        }

        stream.write_peak(0.0, 0.0);
        if let Some(mut c) = stream.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }

        if !stream.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}
