use crate::core::plugin_bridge::BridgeConfigRow;
use crate::native_sdk::plugin::{
    make_row, ActionContext, BallistaAction, ConfigChange, ConfigContext, HostCommand, SlotSurface,
};
use pangocairo::functions as pc;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const ALL_METRIC_OPTIONS: &[&str] = &[
    "CPU Usage",
    "RAM Usage",
    "CPU Temperature",
    "Disk Usage",
    "GPU Usage",
    "GPU VRAM",
    "GPU Temperature",
    "System Uptime",
];
const BASE_METRIC_IDS: &[usize] = &[0, 1, 2, 3, 7];
const ALL_METRIC_IDS: &[usize] = &[0, 1, 2, 3, 4, 5, 6, 7];
const UPTIME_METRIC_ID: usize = 7;
const STYLE_OPTIONS: &[&str] = &["Percentage", "Live Graph", "Radial Gauge"];
const STORAGE_STYLE_OPTIONS: &[&str] = &["Percentage", "Live Graph", "Radial Gauge", "Usage"];
const USAGE_FORMAT_OPTIONS: &[&str] = &["Used / Total", "Used / Free"];
const REFRESH_OPTIONS: &[&str] = &["0.5s", "1s", "2s", "5s"];
const MAX_HISTORY: usize = 64;

fn is_storage_metric(metric_idx: usize) -> bool {
    metric_idx == 1 || metric_idx == 3
}

fn is_gpu_metric(metric_idx: usize) -> bool {
    (4..=6).contains(&metric_idx)
}

fn is_uptime_metric(metric_idx: usize) -> bool {
    metric_idx == UPTIME_METRIC_ID
}

fn available_metric_ids(has_gpu: bool) -> &'static [usize] {
    if has_gpu {
        ALL_METRIC_IDS
    } else {
        BASE_METRIC_IDS
    }
}

fn metric_label_for_id(metric_id: usize) -> &'static str {
    ALL_METRIC_OPTIONS.get(metric_id).copied().unwrap_or("CPU Usage")
}

fn metric_font_row_captions(metric_id: usize) -> (&'static str, &'static str) {
    match metric_id {
        0 => ("CPU Label", "Percentage"),
        1 => ("RAM Label", "Percentage"),
        2 => ("Temp Label", "Temperature"),
        3 => ("Disk Label", "Percentage"),
        4 => ("GPU Label", "Percentage"),
        5 => ("VRAM Label", "Percentage"),
        6 => ("GPU Temp Label", "Temperature"),
        _ => ("Uptime Label", "Uptime Value"),
    }
}

fn default_label_font_size(surface: SlotSurface, style_idx: usize, is_uptime: bool) -> f64 {
    if is_uptime {
        return if surface == SlotSurface::Dial { 14.0 } else { 15.0 };
    }
    match (surface, style_idx) {
        (SlotSurface::Dial, _) => 15.0,
        (_, 2) => 13.0,
        _ => 15.0,
    }
}

fn default_value_font_size(surface: SlotSurface, style_idx: usize, is_uptime: bool) -> f64 {
    if is_uptime {
        return if surface == SlotSurface::Dial { 30.0 } else { 25.0 };
    }
    match (surface, style_idx) {
        (SlotSurface::Dial, 1) => 18.0,
        (SlotSurface::Dial, 2) => 18.0,
        (SlotSurface::Dial, 3) => 22.0,
        (SlotSurface::Dial, _) => 30.0,
        (_, 1) => 17.0,
        (_, 2) => 21.0,
        (_, 3) => 23.0,
        _ => 28.0,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MountedDisk {
    pub mount_point: String,
    pub short_label: String,
    pub dropdown_label: String,
    pub total_gb: f64,
}

fn unescape_mount_path(raw: &str) -> String {
    raw.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

pub(crate) fn disk_short_label(mount_point: &str) -> String {
    let trimmed = mount_point.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return "DISK".to_string();
    }
    let name = Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("DISK")
        .trim();
    if name.is_empty() {
        return "DISK".to_string();
    }
    let upper = name.to_uppercase();
    if upper.chars().count() > 10 {
        upper.chars().take(10).collect()
    } else {
        upper
    }
}

fn format_gb_value(gb: f64, decimals_under_100: bool) -> String {
    let v = gb.max(0.0);
    if v >= 1000.0 {
        let tb = v / 1024.0;
        if tb >= 10.0 {
            format!("{tb:.1} TB")
        } else {
            format!("{tb:.2} TB")
        }
    } else if v >= 100.0 {
        format!("{v:.0} GB")
    } else if decimals_under_100 {
        format!("{v:.1} GB")
    } else {
        format!("{v:.0} GB")
    }
}

fn format_storage_usage(
    used_gb: f64,
    free_gb: f64,
    total_gb: f64,
    usage_format: usize,
    is_ram: bool,
) -> (String, String, String) {
    let primary = format_gb_value(used_gb, is_ram || used_gb < 10.0);
    if usage_format == 1 {
        // Used / Free
        let free_s = format_gb_value(free_gb, is_ram || free_gb < 10.0);
        let secondary = format!("{free_s} Free");
        let dial_line = format!("{primary} · {free_s} Free");
        (primary, secondary, dial_line)
    } else {
        // Used / Total
        let total_s = format_gb_value(total_gb, false);
        let secondary = format!("/ {total_s}");
        let dial_line = if used_gb >= 1000.0 && total_gb >= 1000.0 {
            format!("{:.1} / {:.1} TB", used_gb / 1024.0, total_gb / 1024.0)
        } else if used_gb < 1000.0 && total_gb < 1000.0 {
            if is_ram {
                format!("{used_gb:.1} / {total_gb:.0} GB")
            } else {
                format!("{used_gb:.0} / {total_gb:.0} GB")
            }
        } else {
            format!("{primary} / {total_s}")
        };
        (primary, secondary, dial_line)
    }
}

fn is_supported_disk_fstype(fstype: &str) -> bool {
    matches!(
        fstype,
        "ext2"
            | "ext3"
            | "ext4"
            | "btrfs"
            | "xfs"
            | "zfs"
            | "ntfs"
            | "ntfs3"
            | "fuseblk"
            | "exfat"
            | "vfat"
            | "f2fs"
            | "jfs"
            | "reiserfs"
            | "nfs"
            | "nfs4"
            | "cifs"
            | "smb3"
            | "fuse.sshfs"
    )
}

fn is_excluded_mount_point(mp: &str) -> bool {
    mp == "/boot"
        || mp.starts_with("/boot/")
        || mp == "/efi"
        || mp.starts_with("/efi/")
        || mp == "/snap"
        || mp.starts_with("/snap/")
        || mp == "/run"
        || mp.starts_with("/run/")
        || mp == "/sys"
        || mp.starts_with("/sys/")
        || mp == "/proc"
        || mp.starts_with("/proc/")
        || mp == "/dev"
        || mp.starts_with("/dev/")
        || mp == "/tmp"
        || mp.starts_with("/tmp/")
        || mp.starts_with("/var/lib/docker")
        || mp.starts_with("/var/lib/containers")
        || mp.starts_with("/var/lib/flatpak")
}

pub(crate) fn parse_proc_mounts_with_probe<F>(mounts_text: &str, mut probe_total_gb: F) -> Vec<MountedDisk>
where
    F: FnMut(&str) -> Option<f64>,
{
    let mut disks: Vec<MountedDisk> = Vec::new();
    let mut seen_mounts: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut seen_devs: std::collections::HashSet<String> = std::collections::HashSet::new();

    // First pass: prioritize root ("/") so btrfs subvolume dedup always anchors to "/"
    let mut entries: Vec<(String, String, String)> = Vec::new();
    for line in mounts_text.lines() {
        let mut parts = line.split_whitespace();
        let Some(dev) = parts.next() else { continue };
        let Some(raw_mp) = parts.next() else { continue };
        let Some(fstype) = parts.next() else { continue };
        if !is_supported_disk_fstype(fstype) {
            continue;
        }
        let mp = unescape_mount_path(raw_mp);
        if is_excluded_mount_point(&mp) {
            continue;
        }
        entries.push((dev.to_string(), mp, fstype.to_string()));
    }
    entries.sort_by(|a, b| {
        let a_root = a.1 == "/";
        let b_root = b.1 == "/";
        b_root.cmp(&a_root).then_with(|| a.1.cmp(&b.1))
    });

    for (dev, mp, _fstype) in entries {
        if !seen_mounts.insert(mp.clone()) {
            continue;
        }
        // Skip duplicate btrfs/bind mounts of the same block device (keep first, e.g. "/")
        if dev.starts_with("/dev/") && !seen_devs.insert(dev.clone()) {
            continue;
        }
        let Some(total_gb) = probe_total_gb(&mp) else {
            continue;
        };
        if total_gb < 0.5 {
            continue;
        }
        let short_label = disk_short_label(&mp);
        let cap_str = format_gb_value(total_gb, false);
        let dropdown_label = if mp == "/" {
            format!("/ ({cap_str})")
        } else {
            let pretty = Path::new(&mp)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&mp);
            format!("{pretty} — {mp} ({cap_str})")
        };
        disks.push(MountedDisk {
            mount_point: mp,
            short_label,
            dropdown_label,
            total_gb,
        });
    }

    if disks.is_empty() {
        let total_gb = probe_total_gb("/").unwrap_or(0.0);
        let dropdown_label = if total_gb > 0.0 {
            format!("/ ({})", format_gb_value(total_gb, false))
        } else {
            "/".to_string()
        };
        disks.push(MountedDisk {
            mount_point: "/".to_string(),
            short_label: "DISK".to_string(),
            dropdown_label,
            total_gb,
        });
    }

    disks
}

fn discover_mounted_disks() -> Vec<MountedDisk> {
    let text = fs::read_to_string("/proc/mounts").unwrap_or_default();
    parse_proc_mounts_with_probe(&text, |mp| read_disk_usage(mp).map(|(_, _, total, _)| total))
}

#[derive(Debug, Clone)]
pub(crate) struct GpuSample {
    pub id: String,
    pub pci_slot: Option<String>,
    pub name: String,
    pub util_pct: Option<f64>,
    pub vram_used_gb: Option<f64>,
    pub vram_total_gb: Option<f64>,
    pub vram_pct: Option<f64>,
    pub temp_c: Option<f64>,
    pub is_discrete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GpuCliBackend {
    None,
    NvidiaSmi,
    Nvtop,
    AmdgpuTop,
}

struct GpuMonitorState {
    sysfs_cards: Vec<SysfsGpuCard>,
    cli_backend: GpuCliBackend,
    cli_samples: Vec<GpuSample>,
    merged_samples: Vec<GpuSample>,
    probe_done: bool,
    last_requested: Option<Instant>,
    last_sysfs_sample: Option<Instant>,
}

struct GpuMonitor {
    state: Mutex<GpuMonitorState>,
    cv: Condvar,
}

static GPU_MONITOR: OnceLock<Arc<GpuMonitor>> = OnceLock::new();

impl GpuMonitor {
    fn global() -> Arc<Self> {
        GPU_MONITOR
            .get_or_init(|| {
                // Fast synchronous Linux sysfs DRM scan (<0.2ms, zero subprocesses) so AMD GPUs
                // are available on Frame 1 at startup.
                let sysfs_cards = discover_sysfs_gpus();
                let mut initial_samples: Vec<GpuSample> =
                    sysfs_cards.iter().map(sample_sysfs_gpu).collect();
                sort_gpus_primary_first(&mut initial_samples);

                let monitor = Arc::new(Self {
                    state: Mutex::new(GpuMonitorState {
                        sysfs_cards,
                        cli_backend: GpuCliBackend::None,
                        cli_samples: Vec::new(),
                        merged_samples: initial_samples,
                        probe_done: false,
                        last_requested: None,
                        last_sysfs_sample: Some(Instant::now()),
                    }),
                    cv: Condvar::new(),
                });

                let mon_bg = monitor.clone();
                std::thread::spawn(move || {
                    mon_bg.run_background_loop();
                });

                monitor
            })
            .clone()
    }

    fn run_background_loop(&self) {
        // Phase 1: One-time CLI backend probe off the GTK main thread.
        // - Always check `nvidia-smi` when present so hybrid AMD-iGPU + NVIDIA-dGPU laptops
        //   automatically discover the discrete NVIDIA GPU alongside sysfs cards.
        // - Fall back to `nvtop -s` (Intel / multi-vendor) and `amdgpu_top -J -n 1` when no
        //   native sysfs or NVIDIA GPU was discovered.
        let has_sysfs = !self.state.lock().unwrap().sysfs_cards.is_empty();
        let mut chosen_backend = GpuCliBackend::None;
        let mut probed_samples: Vec<GpuSample> = Vec::new();

        if command_in_path("nvidia-smi") {
            let nv = poll_nvidia_smi();
            if !nv.is_empty() {
                chosen_backend = GpuCliBackend::NvidiaSmi;
                probed_samples = nv;
            }
        }

        if chosen_backend == GpuCliBackend::None && !has_sysfs {
            if command_in_path("nvtop") {
                let nvt = poll_nvtop();
                if !nvt.is_empty() {
                    chosen_backend = GpuCliBackend::Nvtop;
                    probed_samples = nvt;
                }
            }
            if chosen_backend == GpuCliBackend::None && command_in_path("amdgpu_top") {
                let amdt = poll_amdgpu_top();
                if !amdt.is_empty() {
                    chosen_backend = GpuCliBackend::AmdgpuTop;
                    probed_samples = amdt;
                }
            }
        }

        {
            let mut st = self.state.lock().unwrap();
            st.cli_backend = chosen_backend;
            st.cli_samples = probed_samples;
            st.probe_done = true;
            rebuild_merged_samples(&mut st);
        }

        if chosen_backend == GpuCliBackend::None {
            // Pure sysfs or no GPU: zero background subprocess polling required.
            return;
        }

        let poll_cadence = match chosen_backend {
            GpuCliBackend::AmdgpuTop => Duration::from_millis(1800),
            _ => Duration::from_millis(900),
        };

        // Phase 2: Lazy on-demand background polling (only runs while a GPU metric is active)
        loop {
            let should_poll = {
                let mut st = self.state.lock().unwrap();
                loop {
                    let active = st
                        .last_requested
                        .map(|t| t.elapsed() < Duration::from_secs(6))
                        .unwrap_or(false);
                    if active {
                        break true;
                    }
                    st = self.cv.wait(st).unwrap();
                }
            };

            if should_poll {
                let fresh = match chosen_backend {
                    GpuCliBackend::NvidiaSmi => poll_nvidia_smi(),
                    GpuCliBackend::Nvtop => poll_nvtop(),
                    GpuCliBackend::AmdgpuTop => poll_amdgpu_top(),
                    GpuCliBackend::None => Vec::new(),
                };
                if !fresh.is_empty() {
                    let mut st = self.state.lock().unwrap();
                    st.cli_samples = fresh;
                    rebuild_merged_samples(&mut st);
                }
                std::thread::sleep(poll_cadence);
            }
        }
    }

    fn has_gpu(&self) -> bool {
        !self.state.lock().unwrap().merged_samples.is_empty()
    }

    fn is_probe_done(&self) -> bool {
        self.state.lock().unwrap().probe_done
    }

    fn list_gpus(&self) -> Vec<GpuSample> {
        self.state.lock().unwrap().merged_samples.clone()
    }

    fn gpu_count(&self) -> usize {
        self.state.lock().unwrap().merged_samples.len()
    }

    /// Instant non-blocking GPU sample lookup. Coalesces kernel `sysfs` reads across multiple GPU
    /// tiles via a 380ms TTL and wakes the lazy background thread for CLI backends (`nvidia-smi` etc.).
    fn sample_for(&self, preferred_id: &str) -> Option<GpuSample> {
        let mut st = self.state.lock().unwrap();
        let was_idle = st
            .last_requested
            .map(|t| t.elapsed() >= Duration::from_secs(6))
            .unwrap_or(true);
        st.last_requested = Some(Instant::now());
        if st.cli_backend != GpuCliBackend::None && was_idle {
            self.cv.notify_one();
        }

        if !st.sysfs_cards.is_empty() {
            let stale = st
                .last_sysfs_sample
                .map(|t| t.elapsed() >= Duration::from_millis(380))
                .unwrap_or(true);
            if stale {
                rebuild_merged_samples(&mut st);
                st.last_sysfs_sample = Some(Instant::now());
            }
        }

        if st.merged_samples.is_empty() {
            return None;
        }
        if !preferred_id.is_empty() && preferred_id != "auto" {
            if let Some(found) = st.merged_samples.iter().find(|g| g.id == preferred_id) {
                return Some(found.clone());
            }
        }
        st.merged_samples.first().cloned()
    }
}

fn rebuild_merged_samples(st: &mut GpuMonitorState) {
    let mut combined: Vec<GpuSample> = st.sysfs_cards.iter().map(sample_sysfs_gpu).collect();
    for cli in &st.cli_samples {
        let duplicate = cli.pci_slot.as_deref().map_or(false, |slot| {
            combined
                .iter()
                .any(|existing| existing.pci_slot.as_deref() == Some(slot))
        });
        if !duplicate {
            combined.push(cli.clone());
        }
    }
    sort_gpus_primary_first(&mut combined);
    st.merged_samples = combined;
}

fn sort_gpus_primary_first(gpus: &mut [GpuSample]) {
    gpus.sort_by(|a, b| {
        b.is_discrete
            .cmp(&a.is_discrete)
            .then_with(|| {
                let va = a.vram_total_gb.unwrap_or(0.0);
                let vb = b.vram_total_gb.unwrap_or(0.0);
                vb.partial_cmp(&va).unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.id.cmp(&b.id))
    });
}

pub struct SystemMetricsAction {
    surface: SlotSurface,
    configured_metric_idx: usize,
    metric_idx: usize,
    gpu_id: String,
    disk_mount: String,
    style_idx: usize,
    usage_format: usize,
    refresh_idx: usize,
    auto_heat: bool,
    accent_color: String,
    label_font: String,
    label_font_size: Option<f64>,
    value_font: String,
    value_font_size: Option<f64>,
    prev_cpu_total: u64,
    prev_cpu_idle: u64,
    current_pct: f64,
    display_value: String,
    sub_label: String,
    detail_label: String,
    usage_primary: String,
    usage_secondary: String,
    usage_dial_line: String,
    history: VecDeque<f64>,
    last_rotate_switch: Option<Instant>,
    last_gpu_count: usize,
}

impl SystemMetricsAction {
    pub fn new() -> Self {
        Self {
            surface: SlotSurface::Key,
            configured_metric_idx: 0,
            metric_idx: 0,
            gpu_id: String::new(),
            disk_mount: "/".to_string(),
            style_idx: 0,
            usage_format: 0,
            refresh_idx: 1,
            auto_heat: true,
            accent_color: "#9146ff".to_string(),
            label_font: String::new(),
            label_font_size: None,
            value_font: String::new(),
            value_font_size: None,
            prev_cpu_total: 0,
            prev_cpu_idle: 0,
            current_pct: 0.0,
            display_value: "--%".to_string(),
            sub_label: "CPU".to_string(),
            detail_label: String::new(),
            usage_primary: "--".to_string(),
            usage_secondary: String::new(),
            usage_dial_line: "--".to_string(),
            history: VecDeque::with_capacity(MAX_HISTORY),
            last_rotate_switch: None,
            last_gpu_count: 0,
        }
    }

    fn default_style_for(surface: SlotSurface) -> usize {
        if surface == SlotSurface::Dial {
            1 // Live Graph shines by default on 200x100 widescreen dials!
        } else {
            0 // Percentage by default on square keys
        }
    }

    fn resolve_effective_metric(&self, configured: usize) -> usize {
        let mon = GpuMonitor::global();
        if is_gpu_metric(configured) {
            if mon.has_gpu() || !mon.is_probe_done() {
                configured
            } else {
                0 // Fall back to CPU Usage if GPU telemetry is unavailable on this host
            }
        } else if configured < ALL_METRIC_OPTIONS.len() {
            configured
        } else {
            0
        }
    }

    fn sync_from_settings(&mut self, ctx: &ActionContext) {
        self.surface = ctx.surface;
        let prev_metric = self.metric_idx;
        let prev_gpu = self.gpu_id.clone();
        let prev_disk = self.disk_mount.clone();
        self.configured_metric_idx = ctx.get_usize("metric", 0).min(ALL_METRIC_OPTIONS.len() - 1);
        self.metric_idx = self.resolve_effective_metric(self.configured_metric_idx);
        self.gpu_id = ctx.get_str("gpu_id", "");
        let dm = ctx.get_str("disk_mount", "/");
        self.disk_mount = if dm.trim().is_empty() {
            "/".to_string()
        } else {
            dm
        };
        self.style_idx = ctx
            .get_usize("style", Self::default_style_for(ctx.surface))
            .min(STORAGE_STYLE_OPTIONS.len() - 1);
        self.usage_format = ctx
            .get_usize("usage_format", 0)
            .min(USAGE_FORMAT_OPTIONS.len() - 1);
        self.refresh_idx = ctx.get_usize("refresh", 1).min(REFRESH_OPTIONS.len() - 1);
        self.auto_heat = ctx.get_bool("auto_heat", true);
        self.accent_color = ctx.get_str("accent_color", "#9146ff");
        self.label_font = ctx.get_str("label_font", "");
        let lsz = ctx.get_f64("label_font_size", 0.0);
        self.label_font_size = (lsz >= 6.0).then_some(lsz.clamp(6.0, 48.0));
        self.value_font = ctx.get_str("value_font", "");
        let vsz = ctx.get_f64("value_font_size", 0.0);
        self.value_font_size = (vsz >= 6.0).then_some(vsz.clamp(6.0, 56.0));
        if prev_metric != self.metric_idx
            || prev_gpu != self.gpu_id
            || prev_disk != self.disk_mount
        {
            self.history.clear();
        }
    }

    fn effective_style_idx(&self) -> usize {
        if self.style_idx == 3 && !is_storage_metric(self.metric_idx) {
            0
        } else {
            self.style_idx.min(if is_storage_metric(self.metric_idx) {
                STORAGE_STYLE_OPTIONS.len() - 1
            } else {
                STYLE_OPTIONS.len() - 1
            })
        }
    }

    fn resolve_label_px(&self, default_px: f64, ref_dim: f64) -> f64 {
        match self.label_font_size {
            Some(sz) => (sz * (ref_dim / 100.0)).clamp(6.0, (ref_dim * 0.55).max(10.0)),
            None => default_px,
        }
    }

    fn resolve_value_px(&self, default_px: f64, ref_dim: f64) -> f64 {
        match self.value_font_size {
            Some(sz) => (sz * (ref_dim / 100.0)).clamp(6.0, (ref_dim * 0.72).max(12.0)),
            None => default_px,
        }
    }

    fn sample(&mut self) {
        match self.metric_idx {
            0 => {
                // CPU Usage from /proc/stat + secondary CPU temp readout for Dial card
                self.sub_label = "CPU".to_string();
                if let Some((total, idle)) = read_proc_cpu() {
                    if self.prev_cpu_total > 0 && total > self.prev_cpu_total {
                        let dt = (total - self.prev_cpu_total) as f64;
                        let di = idle.saturating_sub(self.prev_cpu_idle) as f64;
                        let usage = ((1.0 - di / dt) * 100.0).clamp(0.0, 100.0);
                        self.current_pct = usage;
                        self.display_value = format!("{}%", usage.round() as u32);
                    }
                    self.prev_cpu_total = total;
                    self.prev_cpu_idle = idle;
                }
                // Secondary CPU temp readout is only rendered on Dial cards (skip on Keys)
                if self.surface == SlotSurface::Dial {
                    self.detail_label = read_cpu_temp_c()
                        .map(|c| format!("{}°C", c.round() as i32))
                        .unwrap_or_default();
                } else {
                    self.detail_label.clear();
                }
            }
            1 => {
                // RAM Usage from /proc/meminfo
                self.sub_label = "RAM".to_string();
                if let Some((used_gb, free_gb, total_gb, pct)) = read_proc_mem() {
                    self.current_pct = pct;
                    self.display_value = format!("{}%", pct.round() as u32);
                    if total_gb > 0.0 {
                        self.sub_label = format!("RAM {:.1}G", used_gb);
                        self.detail_label = format!("{:.1} / {:.0} GB", used_gb, total_gb);
                        let (up, us, ud) = format_storage_usage(
                            used_gb,
                            free_gb,
                            total_gb,
                            self.usage_format,
                            true,
                        );
                        self.usage_primary = up;
                        self.usage_secondary = us;
                        self.usage_dial_line = ud;
                    }
                }
            }
            2 => {
                // CPU Temperature
                self.sub_label = "TEMP".to_string();
                if let Some(temp_c) = read_cpu_temp_c() {
                    self.current_pct = ((temp_c - 25.0) / 70.0 * 100.0).clamp(0.0, 100.0);
                    self.display_value = format!("{}°C", temp_c.round() as i32);
                    self.detail_label = "CPU Package".to_string();
                } else {
                    self.display_value = "N/A".to_string();
                    self.detail_label = "No Sensor".to_string();
                }
            }
            3 => {
                // Disk Usage for selected mount point via libc::statvfs
                let mount = if self.disk_mount.trim().is_empty() {
                    "/"
                } else {
                    self.disk_mount.as_str()
                };
                self.sub_label = disk_short_label(mount);
                if let Some((used_gb, free_gb, total_gb, pct)) = read_disk_usage(mount) {
                    self.current_pct = pct;
                    self.display_value = format!("{}%", pct.round() as u32);
                    self.detail_label = format!("{:.0} / {:.0} GB", used_gb, total_gb);
                    let (up, us, ud) = format_storage_usage(
                        used_gb,
                        free_gb,
                        total_gb,
                        self.usage_format,
                        false,
                    );
                    self.usage_primary = up;
                    self.usage_secondary = us;
                    self.usage_dial_line = ud;
                } else {
                    self.current_pct = 0.0;
                    self.display_value = "N/A".to_string();
                    self.detail_label = "Unmounted".to_string();
                    self.usage_primary = "N/A".to_string();
                    self.usage_secondary = "Unmounted".to_string();
                    self.usage_dial_line = "Unmounted".to_string();
                }
            }
            4 => {
                // GPU Usage (%) + GPU temp secondary readout on Dial card
                self.sub_label = "GPU".to_string();
                if let Some(gpu) = GpuMonitor::global().sample_for(&self.gpu_id) {
                    if let Some(util) = gpu.util_pct {
                        self.current_pct = util.clamp(0.0, 100.0);
                        self.display_value = format!("{}%", self.current_pct.round() as u32);
                    } else {
                        self.current_pct = 0.0;
                        self.display_value = "N/A".to_string();
                    }
                    self.detail_label = gpu
                        .temp_c
                        .map(|c| format!("{}°C", c.round() as i32))
                        .unwrap_or_else(|| short_gpu_name(&gpu.name));
                } else {
                    self.current_pct = 0.0;
                    self.display_value = "--%".to_string();
                    self.detail_label.clear();
                }
            }
            5 => {
                // GPU VRAM Usage (% + GB used/total)
                self.sub_label = "VRAM".to_string();
                if let Some(gpu) = GpuMonitor::global().sample_for(&self.gpu_id) {
                    if let Some(pct) = gpu.vram_pct {
                        self.current_pct = pct.clamp(0.0, 100.0);
                        self.display_value = format!("{}%", self.current_pct.round() as u32);
                    } else {
                        self.current_pct = 0.0;
                        self.display_value = "N/A".to_string();
                    }
                    if let (Some(used), Some(total)) = (gpu.vram_used_gb, gpu.vram_total_gb) {
                        if total > 0.0 {
                            self.sub_label = format!("VRAM {:.1}G", used);
                            self.detail_label = format!("{:.1} / {:.0} GB", used, total);
                        } else {
                            self.detail_label = short_gpu_name(&gpu.name);
                        }
                    } else {
                        self.detail_label = short_gpu_name(&gpu.name);
                    }
                } else {
                    self.current_pct = 0.0;
                    self.display_value = "--%".to_string();
                    self.detail_label.clear();
                }
            }
            6 => {
                // GPU Temperature (°C)
                self.sub_label = "GPU TEMP".to_string();
                if let Some(gpu) = GpuMonitor::global().sample_for(&self.gpu_id) {
                    if let Some(temp_c) = gpu.temp_c {
                        self.current_pct = ((temp_c - 25.0) / 70.0 * 100.0).clamp(0.0, 100.0);
                        self.display_value = format!("{}°C", temp_c.round() as i32);
                        self.detail_label = short_gpu_name(&gpu.name);
                    } else {
                        self.current_pct = 0.0;
                        self.display_value = "N/A".to_string();
                        self.detail_label = "No Sensor".to_string();
                    }
                } else {
                    self.current_pct = 0.0;
                    self.display_value = "--°C".to_string();
                    self.detail_label.clear();
                }
            }
            _ => {
                // System Uptime from /proc/uptime (fallback: libc::sysinfo)
                self.sub_label = "UPTIME".to_string();
                self.current_pct = 0.0;
                if let Some(secs) = read_system_uptime_secs() {
                    let (primary, secondary) = format_uptime_readout(secs);
                    self.display_value = primary;
                    self.detail_label = secondary;
                } else {
                    self.display_value = "N/A".to_string();
                    self.detail_label.clear();
                }
            }
        }

        if self.history.len() >= MAX_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(self.current_pct);
    }

    fn metric_short_label(&self) -> String {
        match self.metric_idx {
            0 => "CPU".to_string(),
            1 => "RAM".to_string(),
            2 => "TEMP".to_string(),
            3 => disk_short_label(&self.disk_mount),
            4 => "GPU".to_string(),
            5 => "VRAM".to_string(),
            6 => "GPU °C".to_string(),
            _ => "UPTIME".to_string(),
        }
    }

    fn active_rgb(&self) -> (f64, f64, f64) {
        if is_uptime_metric(self.metric_idx) {
            (0.133, 0.773, 0.369) // #22c55e — matches healthy metrics across the deck
        } else if self.auto_heat {
            if self.current_pct >= 85.0 {
                (0.937, 0.267, 0.267) // #ef4444 red
            } else if self.current_pct >= 60.0 {
                (0.961, 0.620, 0.043) // #f59e0b amber
            } else {
                (0.133, 0.773, 0.369) // #22c55e green
            }
        } else {
            parse_hex(&self.accent_color).unwrap_or((0.569, 0.275, 1.0))
        }
    }

    fn render_dial_card(&self, cr: &cairo::Context, w: f64, h: f64) {
        let (ar, ag, ab) = self.active_rgb();
        let metric_short_owned = self.metric_short_label();
        let metric_short = metric_short_owned.as_str();
        let eff_style = self.effective_style_idx();

        let pad_x = 10.0;
        let dot_y = h - 7.5;

        if is_uptime_metric(self.metric_idx) {
            // Dedicated clean widescreen System Uptime card
            let bar_w = 3.5;
            draw_pill(cr, pad_x, 12.0, bar_w, h - 28.0, 2.0);
            cr.set_source_rgba(ar, ag, ab, 0.95);
            let _ = cr.fill();

            let tx = pad_x + 12.0;
            let tw = (w - tx - pad_x).max(40.0);
            let lbl_sz = self.resolve_label_px((h * 0.135).clamp(9.5, 13.5), h);
            draw_cairo_text_with_font(
                cr,
                "UPTIME",
                tx,
                11.0,
                lbl_sz,
                (ar, ag, ab),
                true,
                pango::Alignment::Left,
                tw,
                &self.label_font,
            );
            let def_val_sz = if self.display_value.chars().count() > 7 {
                (h * 0.27).clamp(16.0, 26.0)
            } else {
                (h * 0.32).clamp(18.0, 30.0)
            };
            let val_sz = self.resolve_value_px(def_val_sz, h);
            draw_cairo_text_with_font(
                cr,
                &self.display_value,
                tx,
                h * 0.30,
                val_sz,
                (1.0, 1.0, 1.0),
                true,
                pango::Alignment::Left,
                tw,
                &self.value_font,
            );
            if !self.detail_label.is_empty() {
                draw_cairo_text(
                    cr,
                    &self.detail_label,
                    tx,
                    h * 0.67,
                    (h * 0.125).clamp(9.0, 12.5),
                    (0.70, 0.72, 0.80),
                    false,
                    pango::Alignment::Left,
                    tw,
                );
            }
        } else {
        match eff_style {
            2 => {
                // Widescreen Radial Gauge Left + Rich Telemetry Right (auto-sized to fit cleanly)
                let r = (h * 0.34).clamp(16.0, 36.0);
                let cx = pad_x + r + 8.0;
                let cy = h * 0.48;
                let lw = (h * 0.068).clamp(4.0, 7.0);
                let start_a = 135.0_f64.to_radians();
                let sweep = 270.0_f64.to_radians();

                cr.set_source_rgba(1.0, 1.0, 1.0, 0.12);
                cr.set_line_width(lw);
                cr.set_line_cap(cairo::LineCap::Round);
                cr.arc(cx, cy, r, start_a, start_a + sweep);
                let _ = cr.stroke();

                let frac = (self.current_pct / 100.0).clamp(0.01, 1.0);
                cr.set_source_rgba(ar, ag, ab, 0.98);
                cr.arc(cx, cy, r, start_a, start_a + sweep * frac);
                let _ = cr.stroke();

                let g_sz = (h * 0.18).clamp(10.0, 18.0);
                draw_cairo_text(
                    cr,
                    &self.display_value,
                    cx - r,
                    cy - g_sz * 0.62,
                    g_sz,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    r * 2.0,
                );

                let rx = cx + r + 14.0;
                let rw = (w - rx - pad_x).max(30.0);
                draw_cairo_text(
                    cr,
                    metric_short,
                    rx,
                    h * 0.16,
                    (h * 0.15).clamp(10.0, 15.0),
                    (ar, ag, ab),
                    true,
                    pango::Alignment::Left,
                    rw,
                );
                if !self.detail_label.is_empty() {
                    draw_cairo_text(
                        cr,
                        &self.detail_label,
                        rx,
                        h * 0.42,
                        (h * 0.135).clamp(9.0, 13.5),
                        (0.86, 0.86, 0.94),
                        false,
                        pango::Alignment::Left,
                        rw,
                    );
                }
                let peak = self
                    .history
                    .iter()
                    .copied()
                    .fold(0.0_f64, f64::max)
                    .round() as u32;
                draw_cairo_text(
                    cr,
                    &format!("Peak {}%", peak),
                    rx,
                    h * 0.65,
                    (h * 0.105).clamp(8.0, 11.0),
                    (0.62, 0.62, 0.72),
                    false,
                    pango::Alignment::Left,
                    rw,
                );
            }
            0 => {
                // Widescreen Percentage + Big Bar + Detail Telemetry
                let lbl_sz = self.resolve_label_px((h * 0.145).clamp(10.0, 14.5), h);
                draw_cairo_text_with_font(
                    cr,
                    metric_short,
                    pad_x,
                    h * 0.10,
                    lbl_sz,
                    (ar, ag, ab),
                    true,
                    pango::Alignment::Left,
                    w * 0.40,
                    &self.label_font,
                );
                if !self.detail_label.is_empty() {
                    draw_cairo_text(
                        cr,
                        &self.detail_label,
                        w * 0.35,
                        h * 0.11,
                        (h * 0.125).clamp(9.0, 12.5),
                        (0.75, 0.75, 0.85),
                        false,
                        pango::Alignment::Right,
                        w * 0.65 - pad_x,
                    );
                }
                let val_sz = self.resolve_value_px((h * 0.30).clamp(16.0, 30.0), h);
                draw_cairo_text_with_font(
                    cr,
                    &self.display_value,
                    pad_x,
                    h * 0.46 - val_sz * 0.58,
                    val_sz,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    w - pad_x * 2.0,
                    &self.value_font,
                );

                let bar_h = (h * 0.085).clamp(5.0, 9.0);
                let bar_y = h - bar_h - 16.0;
                let bar_w = (w - pad_x * 2.0).max(20.0);
                let r = bar_h / 2.0;
                draw_pill(cr, pad_x, bar_y, bar_w, bar_h, r);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.14);
                let _ = cr.fill();

                let fill_w = (bar_w * (self.current_pct / 100.0).clamp(0.0, 1.0)).max(bar_h);
                draw_pill(cr, pad_x, bar_y, fill_w.min(bar_w), bar_h, r);
                cr.set_source_rgba(ar, ag, ab, 0.98);
                let _ = cr.fill();
            }
            3 => {
                // Widescreen Usage (Used / Total or Used / Free) + Progress Bar for RAM & Disk
                let lbl_sz = self.resolve_label_px((h * 0.145).clamp(10.0, 14.5), h);
                draw_cairo_text_with_font(
                    cr,
                    metric_short,
                    pad_x,
                    h * 0.10,
                    lbl_sz,
                    (ar, ag, ab),
                    true,
                    pango::Alignment::Left,
                    w * 0.55,
                    &self.label_font,
                );
                draw_cairo_text(
                    cr,
                    &self.display_value,
                    w * 0.55,
                    h * 0.10,
                    (h * 0.135).clamp(9.5, 13.5),
                    (0.75, 0.75, 0.85),
                    true,
                    pango::Alignment::Right,
                    w * 0.45 - pad_x,
                );

                let def_val_sz = if self.usage_dial_line.chars().count() > 14 {
                    (h * 0.185).clamp(11.0, 19.0)
                } else {
                    (h * 0.225).clamp(12.0, 23.0)
                };
                let val_sz = self.resolve_value_px(def_val_sz, h);
                draw_cairo_text_with_font(
                    cr,
                    &self.usage_dial_line,
                    pad_x,
                    h * 0.47 - val_sz * 0.56,
                    val_sz,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    w - pad_x * 2.0,
                    &self.value_font,
                );

                let bar_h = (h * 0.085).clamp(5.0, 9.0);
                let bar_y = h - bar_h - 16.0;
                let bar_w = (w - pad_x * 2.0).max(20.0);
                let r = bar_h / 2.0;
                draw_pill(cr, pad_x, bar_y, bar_w, bar_h, r);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.14);
                let _ = cr.fill();

                let fill_w = (bar_w * (self.current_pct / 100.0).clamp(0.0, 1.0)).max(bar_h);
                draw_pill(cr, pad_x, bar_y, fill_w.min(bar_w), bar_h, r);
                cr.set_source_rgba(ar, ag, ab, 0.98);
                let _ = cr.fill();
            }
            _ => {
                // Widescreen 64-Sample Live Sparkline Graph (auto-sized header to prevent clipping)
                let header_h = (h * 0.28).max(22.0);
                let graph_y = header_h + 2.0;
                let graph_h = (h - graph_y - 14.0).max(18.0);
                let graph_w = (w - pad_x * 2.0).max(24.0);

                // Metric pill + secondary detail on left, big value on right
                draw_cairo_text(
                    cr,
                    metric_short,
                    pad_x,
                    h * 0.06,
                    (h * 0.145).clamp(10.0, 15.0),
                    (ar, ag, ab),
                    true,
                    pango::Alignment::Left,
                    w * 0.28,
                );
                if !self.detail_label.is_empty() {
                    draw_cairo_text(
                        cr,
                        &self.detail_label,
                        pad_x + w * 0.24,
                        h * 0.075,
                        (h * 0.12).clamp(8.5, 12.0),
                        (0.72, 0.72, 0.82),
                        false,
                        pango::Alignment::Left,
                        w * 0.44,
                    );
                }
                draw_cairo_text(
                    cr,
                    &self.display_value,
                    w * 0.62,
                    h * 0.045,
                    (h * 0.18).clamp(11.0, 18.0),
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Right,
                    w * 0.38 - pad_x,
                );

                // Subtle reference gridlines
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
                cr.set_line_width(1.0);
                for frac in [0.25, 0.50, 0.75] {
                    let gy = graph_y + graph_h * frac;
                    cr.move_to(pad_x, gy);
                    cr.line_to(pad_x + graph_w, gy);
                    let _ = cr.stroke();
                }

                // 64-sample sparkline curve
                let n = self.history.len();
                if n >= 2 {
                    let step_x = graph_w / (MAX_HISTORY - 1) as f64;
                    let start_offset = MAX_HISTORY - n;

                    cr.new_path();
                    let first_x = pad_x + start_offset as f64 * step_x;
                    cr.move_to(first_x, graph_y + graph_h);
                    for (i, &val) in self.history.iter().enumerate() {
                        let px = pad_x + (start_offset + i) as f64 * step_x;
                        let py = graph_y + graph_h * (1.0 - (val / 100.0).clamp(0.0, 1.0));
                        cr.line_to(px, py);
                    }
                    let last_x = pad_x + (start_offset + n - 1) as f64 * step_x;
                    cr.line_to(last_x, graph_y + graph_h);
                    cr.close_path();

                    let fill_grad = cairo::LinearGradient::new(0.0, graph_y, 0.0, graph_y + graph_h);
                    fill_grad.add_color_stop_rgba(0.0, ar, ag, ab, 0.46);
                    fill_grad.add_color_stop_rgba(1.0, ar, ag, ab, 0.04);
                    let _ = cr.set_source(&fill_grad);
                    let _ = cr.fill();

                    cr.new_path();
                    let mut tip_y = graph_y + graph_h;
                    for (i, &val) in self.history.iter().enumerate() {
                        let px = pad_x + (start_offset + i) as f64 * step_x;
                        let py = graph_y + graph_h * (1.0 - (val / 100.0).clamp(0.0, 1.0));
                        tip_y = py;
                        if i == 0 {
                            cr.move_to(px, py);
                        } else {
                            cr.line_to(px, py);
                        }
                    }
                    cr.set_source_rgba(ar, ag, ab, 0.98);
                    cr.set_line_width(2.0);
                    cr.set_line_join(cairo::LineJoin::Round);
                    let _ = cr.stroke();

                    // Live tip glow dot
                    cr.set_source_rgb(1.0, 1.0, 1.0);
                    cr.arc(last_x, tip_y, 2.5, 0.0, 2.0 * std::f64::consts::PI);
                    let _ = cr.fill();
                }
            }
        }
        }

        // Bottom metric pager dots (rotate dial to switch CPU / RAM / TEMP / DISK [/ GPU] / UPTIME)
        let avail_ids = available_metric_ids(GpuMonitor::global().has_gpu());
        let dot_count = avail_ids.len();
        let active_pos = avail_ids
            .iter()
            .position(|&id| id == self.metric_idx)
            .unwrap_or(0);
        let dot_gap = if dot_count > 5 { 8.0 } else { 10.0 };
        let total_dots_w = (dot_count.saturating_sub(1)) as f64 * dot_gap;
        let start_dx = (w - total_dots_w) / 2.0;
        for i in 0..dot_count {
            let dx = start_dx + i as f64 * dot_gap;
            if i == active_pos {
                cr.set_source_rgba(ar, ag, ab, 0.98);
                cr.arc(dx, dot_y, 2.7, 0.0, 2.0 * std::f64::consts::PI);
            } else {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.26);
                cr.arc(dx, dot_y, 1.9, 0.0, 2.0 * std::f64::consts::PI);
            }
            let _ = cr.fill();
        }
    }
}

impl BallistaAction for SystemMetricsAction {
    fn on_load(&mut self, ctx: &mut ActionContext) {
        let mon = GpuMonitor::global();
        self.last_gpu_count = mon.list_gpus().len();
        self.sync_from_settings(ctx);
        if self.prev_cpu_total == 0 {
            if let Some((t, i)) = read_proc_cpu() {
                self.prev_cpu_total = t;
                self.prev_cpu_idle = i;
            }
        }
        self.sample();
        ctx.mark_dirty();
    }

    fn on_key_down(&mut self, ctx: &mut ActionContext) {
        if is_uptime_metric(self.metric_idx) {
            self.sample();
            ctx.mark_dirty();
            return;
        }
        let max_styles = if is_storage_metric(self.metric_idx) {
            STORAGE_STYLE_OPTIONS.len()
        } else {
            STYLE_OPTIONS.len()
        };
        self.style_idx = (self.effective_style_idx() + 1) % max_styles;
        ctx.set_setting("style", json!(self.style_idx));
        ctx.push(HostCommand::RefreshConfigRows);
        ctx.mark_dirty();
    }

    fn on_dial_press(&mut self, ctx: &mut ActionContext) {
        self.on_key_down(ctx);
    }

    fn on_dial_rotate(&mut self, ctx: &mut ActionContext, delta: i32) {
        if delta == 0 {
            return;
        }
        // Debounce brisk knob flicks so each turn cleanly steps to the next available metric
        let now = Instant::now();
        if let Some(last) = self.last_rotate_switch {
            if now.duration_since(last) < Duration::from_millis(160) {
                return;
            }
        }
        self.last_rotate_switch = Some(now);
        let avail_ids = available_metric_ids(GpuMonitor::global().has_gpu());
        let cur_pos = avail_ids
            .iter()
            .position(|&id| id == self.metric_idx)
            .unwrap_or(0) as i32;
        let next_pos = (cur_pos + if delta > 0 { 1 } else { -1 })
            .rem_euclid(avail_ids.len() as i32) as usize;
        let next = avail_ids[next_pos];
        self.configured_metric_idx = next;
        self.metric_idx = next;
        self.history.clear();
        ctx.set_setting("metric", json!(next));
        self.sample();
        ctx.push(HostCommand::RefreshConfigRows);
        ctx.mark_dirty();
    }

    fn tick_interval(&self) -> Option<Duration> {
        Some(match self.refresh_idx {
            0 => Duration::from_millis(500),
            1 => Duration::from_secs(1),
            2 => Duration::from_secs(2),
            _ => Duration::from_secs(5),
        })
    }

    fn on_tick(&mut self, ctx: &mut ActionContext) {
        let mon = GpuMonitor::global();
        let cur_gpu_count = mon.gpu_count();
        let mut forced_dirty = false;
        if cur_gpu_count != self.last_gpu_count {
            self.last_gpu_count = cur_gpu_count;
            let resolved = self.resolve_effective_metric(self.configured_metric_idx);
            if resolved != self.metric_idx {
                self.metric_idx = resolved;
                self.history.clear();
                forced_dirty = true;
            }
            ctx.push(HostCommand::RefreshConfigRows);
        } else if mon.is_probe_done() && is_gpu_metric(self.metric_idx) && !mon.has_gpu() {
            self.metric_idx = 0;
            self.history.clear();
            forced_dirty = true;
            ctx.push(HostCommand::RefreshConfigRows);
        }

        let prev_val = self.display_value.clone();
        let prev_sub = self.sub_label.clone();
        let prev_detail = self.detail_label.clone();
        let prev_usage_p = self.usage_primary.clone();
        let prev_usage_s = self.usage_secondary.clone();
        let prev_pct_q = self.current_pct.round() as i32;

        self.sample();

        // Live Graph mode (style_idx == 1) scrolls history on every tick; Percentage, Usage,
        // Radial Gauge, and Uptime modes skip redundant Cairo renders when readouts are unchanged.
        let visual_changed = forced_dirty
            || (self.effective_style_idx() == 1 && !is_uptime_metric(self.metric_idx))
            || self.display_value != prev_val
            || self.sub_label != prev_sub
            || self.detail_label != prev_detail
            || self.usage_primary != prev_usage_p
            || self.usage_secondary != prev_usage_s
            || (self.current_pct.round() as i32) != prev_pct_q;
        if visual_changed {
            ctx.mark_dirty();
        }
    }

    fn config_rows(&self, ctx: &ConfigContext) -> Vec<BridgeConfigRow> {
        let gpus = GpuMonitor::global().list_gpus();
        build_config_rows_with_gpus(ctx, &gpus)
    }

    fn on_config_changed(&mut self, ctx: &mut ActionContext, row_idx: usize, change: ConfigChange) {
        match row_idx {
            0 => {
                if let Some(sel) = change.selected {
                    let avail = available_metric_ids(GpuMonitor::global().has_gpu());
                    let metric_id = avail.get(sel).copied().unwrap_or(0);
                    ctx.set_setting("metric", json!(metric_id));
                }
            }
            1 => {
                if let Some(sel) = change.selected {
                    ctx.set_setting("style", json!(sel));
                }
            }
            2 => {
                if let Some(sel) = change.selected {
                    ctx.set_setting("refresh", json!(sel));
                }
            }
            3 => {
                if let Some(act) = change.active {
                    ctx.set_setting("auto_heat", json!(act));
                }
            }
            4 => {
                if let Some(col) = change.color {
                    ctx.set_setting("accent_color", json!(col));
                }
            }
            5 => {
                if let Some(sel) = change.selected {
                    let gpus = GpuMonitor::global().list_gpus();
                    if sel == 0 {
                        ctx.set_setting("gpu_id", json!(""));
                    } else if let Some(gpu) = gpus.get(sel - 1) {
                        ctx.set_setting("gpu_id", json!(gpu.id));
                    }
                }
            }
            7 => {
                if let Some(font) = change.text {
                    ctx.set_setting("label_font", json!(font.trim()));
                }
            }
            8 => {
                if let Some(val) = change.value {
                    ctx.set_setting("label_font_size", json!(val.clamp(6.0, 48.0)));
                }
            }
            9 => {
                if let Some(font) = change.text {
                    ctx.set_setting("value_font", json!(font.trim()));
                }
            }
            10 => {
                if let Some(val) = change.value {
                    ctx.set_setting("value_font_size", json!(val.clamp(6.0, 56.0)));
                }
            }
            11 => {
                if let Some(sel) = change.selected {
                    let disks = discover_mounted_disks();
                    if let Some(d) = disks.get(sel) {
                        ctx.set_setting("disk_mount", json!(d.mount_point));
                    }
                }
            }
            12 => {
                if let Some(sel) = change.selected {
                    ctx.set_setting("usage_format", json!(sel.min(USAGE_FORMAT_OPTIONS.len() - 1)));
                }
            }
            _ => {}
        }
        self.sync_from_settings(ctx);
        self.sample();
        ctx.push(HostCommand::RefreshConfigRows);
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

        let (ar, ag, ab) = self.active_rgb();
        let min_d = w.min(h).max(24.0);

        let metric_short_owned = self.metric_short_label();
        let metric_short = metric_short_owned.as_str();
        let eff_style = self.effective_style_idx();

        if is_uptime_metric(self.metric_idx) {
            let pad_x = (w * 0.10).max(6.0);
            let tag_sz = self.resolve_label_px((min_d * 0.145).clamp(9.0, 15.0), min_d);
            draw_cairo_text_with_font(
                cr,
                "UPTIME",
                4.0,
                (h * 0.10).max(5.0),
                tag_sz,
                (ar, ag, ab),
                true,
                pango::Alignment::Center,
                w - 8.0,
                &self.label_font,
            );

            let def_val_sz = if self.display_value.chars().count() > 6 {
                (min_d * 0.21).clamp(11.0, 24.0)
            } else {
                (min_d * 0.25).clamp(12.0, 28.0)
            };
            let val_sz = self.resolve_value_px(def_val_sz, min_d);
            draw_cairo_text_with_font(
                cr,
                &self.display_value,
                4.0,
                (h * 0.43) - val_sz * 0.62,
                val_sz,
                (1.0, 1.0, 1.0),
                true,
                pango::Alignment::Center,
                w - 8.0,
                &self.value_font,
            );

            let bar_h = (min_d * 0.065).clamp(4.0, 7.0);
            let bar_y = h - bar_h - (h * 0.11).max(6.0);
            let bar_w = (w - pad_x * 2.0).max(16.0);

            if !self.detail_label.is_empty() {
                let sub_sz = (min_d * 0.105).clamp(8.0, 11.5);
                let sub_y = (bar_y - sub_sz - (h * 0.075).max(5.0)).max(h * 0.56);
                draw_cairo_text(
                    cr,
                    &self.detail_label,
                    4.0,
                    sub_y,
                    sub_sz,
                    (0.72, 0.74, 0.82),
                    false,
                    pango::Alignment::Center,
                    w - 8.0,
                );
            }

            draw_pill(cr, pad_x, bar_y, bar_w, bar_h, bar_h / 2.0);
            cr.set_source_rgba(ar, ag, ab, 0.92);
            let _ = cr.fill();

            return true;
        }

        match eff_style {
            1 => {
                // LIVE SPARKLINE GRAPH (last 32 samples on square key — auto-sized header)
                let pad_x = (w * 0.07).max(5.0);
                let top_h = (h * 0.28).max(18.0);
                let graph_y = top_h + 2.0;
                let graph_h = (h - graph_y - (h * 0.09).max(5.0)).max(16.0);
                let graph_w = (w - pad_x * 2.0).max(16.0);

                cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
                cr.set_line_width(1.0);
                for frac in [0.25, 0.5, 0.75] {
                    let gy = graph_y + graph_h * frac;
                    cr.move_to(pad_x, gy);
                    cr.line_to(pad_x + graph_w, gy);
                    let _ = cr.stroke();
                }

                let skip = self.history.len().saturating_sub(32);
                let n = self.history.len() - skip;
                if n >= 2 {
                    let step_x = graph_w / 31.0;
                    let start_offset = 32 - n;

                    cr.new_path();
                    let first_x = pad_x + start_offset as f64 * step_x;
                    cr.move_to(first_x, graph_y + graph_h);
                    for (i, &val) in self.history.iter().skip(skip).enumerate() {
                        let px = pad_x + (start_offset + i) as f64 * step_x;
                        let py = graph_y + graph_h * (1.0 - (val / 100.0).clamp(0.0, 1.0));
                        cr.line_to(px, py);
                    }
                    let last_x = pad_x + (start_offset + n - 1) as f64 * step_x;
                    cr.line_to(last_x, graph_y + graph_h);
                    cr.close_path();

                    let fill_grad = cairo::LinearGradient::new(0.0, graph_y, 0.0, graph_y + graph_h);
                    fill_grad.add_color_stop_rgba(0.0, ar, ag, ab, 0.48);
                    fill_grad.add_color_stop_rgba(1.0, ar, ag, ab, 0.04);
                    let _ = cr.set_source(&fill_grad);
                    let _ = cr.fill();

                    cr.new_path();
                    for (i, &val) in self.history.iter().skip(skip).enumerate() {
                        let px = pad_x + (start_offset + i) as f64 * step_x;
                        let py = graph_y + graph_h * (1.0 - (val / 100.0).clamp(0.0, 1.0));
                        if i == 0 {
                            cr.move_to(px, py);
                        } else {
                            cr.line_to(px, py);
                        }
                    }
                    cr.set_source_rgba(ar, ag, ab, 0.98);
                    cr.set_line_width((min_d * 0.025).clamp(1.6, 2.8));
                    cr.set_line_join(cairo::LineJoin::Round);
                    let _ = cr.stroke();
                }

                draw_cairo_text(
                    cr,
                    metric_short,
                    pad_x,
                    (h * 0.07).max(4.0),
                    (min_d * 0.145).clamp(9.0, 16.0),
                    (0.76, 0.76, 0.84),
                    false,
                    pango::Alignment::Left,
                    w * 0.45,
                );
                draw_cairo_text(
                    cr,
                    &self.display_value,
                    w - pad_x - w * 0.52,
                    (h * 0.06).max(3.0),
                    (min_d * 0.165).clamp(10.0, 18.0),
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Right,
                    w * 0.52,
                );
            }
            2 => {
                // RADIAL GAUGE (auto-sized to fit cleanly inside/below ring)
                let cx = w / 2.0;
                let cy = h * 0.47;
                let radius = (min_d * 0.34).max(12.0);
                let lw = (min_d * 0.075).clamp(4.0, 9.0);
                let start_a = 135.0_f64.to_radians();
                let sweep = 270.0_f64.to_radians();

                cr.set_source_rgba(1.0, 1.0, 1.0, 0.12);
                cr.set_line_width(lw);
                cr.set_line_cap(cairo::LineCap::Round);
                cr.arc(cx, cy, radius, start_a, start_a + sweep);
                let _ = cr.stroke();

                let frac = (self.current_pct / 100.0).clamp(0.01, 1.0);
                cr.set_source_rgba(ar, ag, ab, 0.96);
                cr.set_line_width(lw);
                cr.set_line_cap(cairo::LineCap::Round);
                cr.arc(cx, cy, radius, start_a, start_a + sweep * frac);
                let _ = cr.stroke();

                let val_sz = (min_d * 0.21).clamp(10.0, 24.0);
                draw_cairo_text(
                    cr,
                    &self.display_value,
                    4.0,
                    cy - val_sz * 0.62,
                    val_sz,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    w - 8.0,
                );

                let tag_sz = (min_d * 0.125).clamp(8.0, 13.0);
                draw_cairo_text(
                    cr,
                    metric_short,
                    4.0,
                    h - tag_sz * 1.65,
                    tag_sz,
                    (0.75, 0.75, 0.85),
                    true,
                    pango::Alignment::Center,
                    w - 8.0,
                );
            }
            3 => {
                // USAGE (RAM & DISK): Stacked Used + Total/Free + Progress Bar
                let pad_x = (w * 0.10).max(6.0);
                let tag_sz = self.resolve_label_px((min_d * 0.145).clamp(9.0, 15.0), min_d);
                draw_cairo_text_with_font(
                    cr,
                    metric_short,
                    4.0,
                    (h * 0.08).max(4.0),
                    tag_sz,
                    (ar, ag, ab),
                    true,
                    pango::Alignment::Center,
                    w - 8.0,
                    &self.label_font,
                );

                let def_val_sz = if self.usage_primary.chars().count() > 6 {
                    (min_d * 0.20).clamp(10.5, 22.0)
                } else {
                    (min_d * 0.23).clamp(11.5, 25.0)
                };
                let val_sz = self.resolve_value_px(def_val_sz, min_d);
                draw_cairo_text_with_font(
                    cr,
                    &self.usage_primary,
                    4.0,
                    (h * 0.42) - val_sz * 0.58,
                    val_sz,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    w - 8.0,
                    &self.value_font,
                );

                let bar_h = (min_d * 0.075).clamp(4.0, 8.0);
                let bar_y = h - bar_h - (h * 0.10).max(5.0);
                let bar_w = (w - pad_x * 2.0).max(16.0);

                if !self.usage_secondary.is_empty() {
                    let sub_sz = (min_d * 0.12).clamp(8.0, 13.0);
                    let sub_y = (bar_y - sub_sz - (h * 0.085).max(5.0)).max(h * 0.56);
                    draw_cairo_text(
                        cr,
                        &self.usage_secondary,
                        4.0,
                        sub_y,
                        sub_sz,
                        (0.76, 0.78, 0.86),
                        false,
                        pango::Alignment::Center,
                        w - 8.0,
                    );
                }

                let r = bar_h / 2.0;
                draw_pill(cr, pad_x, bar_y, bar_w, bar_h, r);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.12);
                let _ = cr.fill();

                let fill_w = (bar_w * (self.current_pct / 100.0).clamp(0.0, 1.0)).max(bar_h);
                draw_pill(cr, pad_x, bar_y, fill_w.min(bar_w), bar_h, r);
                cr.set_source_rgba(ar, ag, ab, 0.96);
                let _ = cr.fill();
            }
            _ => {
                // PERCENTAGE + SLEEK PROGRESS BAR
                let pad_x = (w * 0.10).max(6.0);
                let tag_sz = self.resolve_label_px((min_d * 0.145).clamp(9.0, 15.0), min_d);
                draw_cairo_text_with_font(
                    cr,
                    &self.sub_label,
                    4.0,
                    (h * 0.10).max(5.0),
                    tag_sz,
                    (ar, ag, ab),
                    true,
                    pango::Alignment::Center,
                    w - 8.0,
                    &self.label_font,
                );

                let val_sz = self.resolve_value_px((min_d * 0.28).clamp(13.0, 32.0), min_d);
                draw_cairo_text_with_font(
                    cr,
                    &self.display_value,
                    4.0,
                    (h * 0.50) - val_sz * 0.62,
                    val_sz,
                    (1.0, 1.0, 1.0),
                    true,
                    pango::Alignment::Center,
                    w - 8.0,
                    &self.value_font,
                );

                let bar_h = (min_d * 0.085).clamp(4.0, 9.0);
                let bar_y = h - bar_h - (h * 0.12).max(6.0);
                let bar_w = (w - pad_x * 2.0).max(16.0);
                let r = bar_h / 2.0;

                draw_pill(cr, pad_x, bar_y, bar_w, bar_h, r);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.12);
                let _ = cr.fill();

                let fill_w = (bar_w * (self.current_pct / 100.0).clamp(0.0, 1.0)).max(bar_h);
                draw_pill(cr, pad_x, bar_y, fill_w.min(bar_w), bar_h, r);
                cr.set_source_rgba(ar, ag, ab, 0.96);
                let _ = cr.fill();
            }
        }

        true
    }
}

pub fn draw_pill(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + r, y + r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
    cr.close_path();
}

pub fn draw_cairo_text(
    cr: &cairo::Context,
    text: &str,
    x: f64,
    y: f64,
    px_size: f64,
    rgb: (f64, f64, f64),
    bold: bool,
    align: pango::Alignment,
    width: f64,
) {
    draw_cairo_text_with_font(cr, text, x, y, px_size, rgb, bold, align, width, "");
}

pub fn draw_cairo_text_with_font(
    cr: &cairo::Context,
    text: &str,
    x: f64,
    y: f64,
    px_size: f64,
    rgb: (f64, f64, f64),
    bold: bool,
    align: pango::Alignment,
    width: f64,
    font_desc: &str,
) {
    let layout = pc::create_layout(cr);
    let mut fd = if font_desc.trim().is_empty() {
        let mut d = pango::FontDescription::new();
        d.set_family("Cantarell");
        d.set_weight(if bold {
            pango::Weight::Bold
        } else {
            pango::Weight::Semibold
        });
        d
    } else {
        let mut d = pango::FontDescription::from_string(font_desc.trim());
        if d.family().is_none() {
            d.set_family("Cantarell");
        }
        d
    };
    fd.set_absolute_size(px_size * pango::SCALE as f64);
    layout.set_font_description(Some(&fd));
    layout.set_single_paragraph_mode(true);
    layout.set_ellipsize(pango::EllipsizeMode::End);
    layout.set_alignment(align);
    layout.set_width((width.max(8.0) as i32) * pango::SCALE);
    layout.set_text(text);

    cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
    cr.move_to(x + 1.0, y + 1.0);
    pc::show_layout(cr, &layout);

    cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
    cr.move_to(x, y);
    pc::show_layout(cr, &layout);
    cr.new_path();
}

pub fn parse_hex(hex: &str) -> Option<(f64, f64, f64)> {
    let s = hex.trim_start_matches('#');
    if s.len() >= 6 {
        let r = u8::from_str_radix(&s[0..2], 16).ok()? as f64 / 255.0;
        let g = u8::from_str_radix(&s[2..4], 16).ok()? as f64 / 255.0;
        let b = u8::from_str_radix(&s[4..6], 16).ok()? as f64 / 255.0;
        return Some((r, g, b));
    }
    None
}

fn read_proc_cpu() -> Option<(u64, u64)> {
    let content = fs::read_to_string("/proc/stat").ok()?;
    let line = content.lines().next()?;
    let mut parts = line.split_whitespace();
    if parts.next()? != "cpu" {
        return None;
    }
    let nums: Vec<u64> = parts.filter_map(|p| p.parse::<u64>().ok()).collect();
    if nums.len() < 4 {
        return None;
    }
    let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
    let total: u64 = nums.iter().sum();
    Some((total, idle))
}

fn read_proc_mem() -> Option<(f64, f64, f64, f64)> {
    let content = fs::read_to_string("/proc/meminfo").ok()?;
    let mut total_kb: u64 = 0;
    let mut avail_kb: u64 = 0;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next()?.parse().ok()?;
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next()?.parse().ok()?;
        }
    }
    if total_kb == 0 {
        return None;
    }
    let used_kb = total_kb.saturating_sub(avail_kb);
    let pct = (used_kb as f64 / total_kb as f64 * 100.0).clamp(0.0, 100.0);
    let used_gb = used_kb as f64 / (1024.0 * 1024.0);
    let free_gb = avail_kb as f64 / (1024.0 * 1024.0);
    let total_gb = total_kb as f64 / (1024.0 * 1024.0);
    Some((used_gb, free_gb, total_gb, pct))
}

static CPU_TEMP_SENSOR_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

fn discover_cpu_temp_sensor_path() -> Option<PathBuf> {
    if let Ok(entries) = fs::read_dir("/sys/class/hwmon") {
        let mut fallback: Option<PathBuf> = None;
        for entry in entries.flatten() {
            let dir = entry.path();
            let name = fs::read_to_string(dir.join("name"))
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            let temp_path = dir.join("temp1_input");
            if let Ok(raw) = fs::read_to_string(&temp_path) {
                if let Ok(milli_c) = raw.trim().parse::<f64>() {
                    let c = milli_c / 1000.0;
                    if c > 5.0 && c < 130.0 {
                        if matches!(
                            name.as_str(),
                            "k10temp" | "coretemp" | "zenpower" | "cpu_thermal"
                        ) {
                            return Some(temp_path);
                        }
                        if fallback.is_none()
                            && !matches!(name.as_str(), "amdgpu" | "nouveau" | "i915" | "xe")
                        {
                            fallback = Some(temp_path);
                        }
                    }
                }
            }
        }
        if fallback.is_some() {
            return fallback;
        }
    }
    let tz = PathBuf::from("/sys/class/thermal/thermal_zone0/temp");
    if let Ok(raw) = fs::read_to_string(&tz) {
        if let Ok(milli_c) = raw.trim().parse::<f64>() {
            let c = milli_c / 1000.0;
            if c > 5.0 && c < 130.0 {
                return Some(tz);
            }
        }
    }
    None
}

fn read_cpu_temp_c() -> Option<f64> {
    let path = CPU_TEMP_SENSOR_PATH.get_or_init(discover_cpu_temp_sensor_path).as_ref()?;
    let raw = fs::read_to_string(path).ok()?;
    let c = raw.trim().parse::<f64>().ok()? / 1000.0;
    if (5.0..130.0).contains(&c) {
        Some(c)
    } else {
        None
    }
}

fn read_disk_usage(path: &str) -> Option<(f64, f64, f64, f64)> {
    let c_path = std::ffi::CString::new(path).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 || stat.f_blocks == 0 {
        return None;
    }
    let frsize = stat.f_frsize as f64;
    let total_bytes = stat.f_blocks as f64 * frsize;
    let free_bytes = stat.f_bavail as f64 * frsize;
    // Match `df -h` / GNOME Disks: actual used space excludes ext4 root-reserved blocks
    let used_bytes = (stat.f_blocks.saturating_sub(stat.f_bfree) as f64 * frsize).max(0.0);
    let usable_total = used_bytes + free_bytes;
    let pct = if usable_total > 0.0 {
        (used_bytes / usable_total * 100.0).clamp(0.0, 100.0)
    } else {
        (used_bytes / total_bytes * 100.0).clamp(0.0, 100.0)
    };
    let gb = 1024.0 * 1024.0 * 1024.0;
    Some((used_bytes / gb, free_bytes / gb, total_bytes / gb, pct))
}

fn read_system_uptime_secs() -> Option<u64> {
    if let Ok(content) = fs::read_to_string("/proc/uptime") {
        if let Some(first) = content.split_whitespace().next() {
            if let Ok(secs) = first.parse::<f64>() {
                if secs.is_finite() && secs >= 0.0 {
                    return Some(secs as u64);
                }
            }
        }
    }
    let mut info: libc::sysinfo = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::sysinfo(&mut info) };
    if rc == 0 && info.uptime >= 0 {
        Some(info.uptime as u64)
    } else {
        None
    }
}

fn format_uptime_readout(secs: u64) -> (String, String) {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem_s = secs % 60;

    let primary = if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{rem_s}s")
    };

    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let boot_ts = now.saturating_sub(secs as i64);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&boot_ts, &mut tm) };
    const WDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let wday = WDAYS.get(tm.tm_wday as usize).copied().unwrap_or("");
    let secondary = if days > 0 {
        format!("Up {wday} {:02}:{:02}", tm.tm_hour, tm.tm_min)
    } else if hours > 0 {
        format!("Since {:02}:{:02}", tm.tm_hour, tm.tm_min)
    } else if mins > 0 {
        format!("{mins}m {rem_s:02}s")
    } else {
        "Just booted".to_string()
    };

    (primary, secondary)
}

pub(crate) fn build_config_rows_with_gpus(
    ctx: &ConfigContext,
    gpus: &[GpuSample],
) -> Vec<BridgeConfigRow> {
    let def_style = SystemMetricsAction::default_style_for(ctx.surface);
    let has_gpu = !gpus.is_empty();
    let avail_ids = available_metric_ids(has_gpu);
    let saved_metric_id = ctx.get_usize("metric", 0);
    let selected_pos = avail_ids
        .iter()
        .position(|&id| id == saved_metric_id)
        .unwrap_or(0);
    let active_metric_id = avail_ids[selected_pos];
    let is_uptime = is_uptime_metric(active_metric_id);

    let mut r0 = make_row(0, "ComboRow", "Metric");
    r0.options = avail_ids
        .iter()
        .map(|&id| metric_label_for_id(id).to_string())
        .collect();
    r0.selected = selected_pos;

    let mut rows = vec![r0];

    // Multi-GPU selector: only shown when >1 GPU is detected AND a GPU metric is selected
    if gpus.len() > 1 {
        let primary_name = gpus
            .first()
            .map(|g| short_gpu_name(&g.name))
            .unwrap_or_else(|| "Primary".to_string());
        let saved_gpu_id = ctx.get_str("gpu_id", "");
        let mut gpu_opts = Vec::with_capacity(gpus.len() + 1);
        gpu_opts.push(format!("Auto (Primary: {primary_name})"));
        let mut gpu_sel = 0usize;
        for (i, g) in gpus.iter().enumerate() {
            gpu_opts.push(g.name.clone());
            if !saved_gpu_id.is_empty() && g.id == saved_gpu_id {
                gpu_sel = i + 1;
            }
        }
        let mut r_gpu = make_row(5, "ComboRow", "GPU Device");
        r_gpu.options = gpu_opts;
        r_gpu.selected = gpu_sel;
        r_gpu.visible = is_gpu_metric(active_metric_id);
        rows.push(r_gpu);
    }

    let is_storage = is_storage_metric(active_metric_id);
    let is_disk = active_metric_id == 3;
    let style_opts = if is_storage {
        STORAGE_STYLE_OPTIONS
    } else {
        STYLE_OPTIONS
    };
    let saved_style = ctx.get_usize("style", def_style);
    let active_style = if saved_style == 3 && !is_storage {
        0
    } else {
        saved_style.min(style_opts.len() - 1)
    };

    // Multi-Disk selector: shown whenever Disk Usage is selected
    let disks = discover_mounted_disks();
    let saved_mount = {
        let m = ctx.get_str("disk_mount", "/");
        if m.trim().is_empty() { "/".to_string() } else { m }
    };
    let mut disk_opts: Vec<String> = disks.iter().map(|d| d.dropdown_label.clone()).collect();
    let disk_sel = disks
        .iter()
        .position(|d| d.mount_point == saved_mount)
        .unwrap_or_else(|| {
            if !saved_mount.is_empty() && saved_mount != "/" {
                disk_opts.push(format!("{saved_mount} (Unmounted)"));
                disk_opts.len() - 1
            } else {
                0
            }
        });
    let mut r_disk = make_row(11, "ComboRow", "Disk Drive");
    r_disk.options = disk_opts;
    r_disk.selected = disk_sel;
    r_disk.visible = is_disk;
    rows.push(r_disk);

    let mut r1 = make_row(1, "ComboRow", "Display Style");
    r1.options = style_opts.iter().map(|s| s.to_string()).collect();
    r1.selected = active_style;
    r1.visible = !is_uptime;

    let mut r_usage_fmt = make_row(12, "ComboRow", "Usage Format");
    r_usage_fmt.options = USAGE_FORMAT_OPTIONS.iter().map(|s| s.to_string()).collect();
    r_usage_fmt.selected = ctx
        .get_usize("usage_format", 0)
        .min(USAGE_FORMAT_OPTIONS.len() - 1);
    r_usage_fmt.visible = is_storage && active_style == 3;

    let mut r2 = make_row(2, "ComboRow", "Refresh Interval");
    r2.options = REFRESH_OPTIONS.iter().map(|s| s.to_string()).collect();
    r2.selected = ctx.get_usize("refresh", 1).min(r2.options.len() - 1);

    let mut r3 = make_row(3, "SwitchRow", "Auto Heat Color");
    r3.active = ctx.get_bool("auto_heat", true);
    r3.visible = !is_uptime;

    let mut r4 = make_row(4, "ColorRow", "Accent Color");
    r4.color = ctx.get_str("accent_color", "#9146ff");
    r4.visible = !is_uptime && !r3.active;

    let show_font_rows = is_uptime || active_style == 0 || (is_storage && active_style == 3);
    let (label_caption, base_value_caption) = metric_font_row_captions(active_metric_id);
    let value_caption = if is_storage && active_style == 3 {
        "Usage"
    } else {
        base_value_caption
    };
    let def_lbl_sz = default_label_font_size(ctx.surface, active_style, is_uptime);
    let def_val_sz = default_value_font_size(ctx.surface, active_style, is_uptime);
    let saved_lbl_sz = ctx.get_f64("label_font_size", 0.0);
    let saved_val_sz = ctx.get_f64("value_font_size", 0.0);

    let mut r7 = make_row(7, "FontRow", label_caption);
    r7.text = {
        let s = ctx.get_str("label_font", "");
        if s.trim().is_empty() {
            "Cantarell Bold".to_string()
        } else {
            s
        }
    };
    r7.visible = show_font_rows;

    let mut r8 = make_row(8, "SpinRow", "");
    r8.inline = true;
    r8.min = 6.0;
    r8.max = 48.0;
    r8.step = 1.0;
    r8.digits = 0;
    r8.value = if saved_lbl_sz >= 6.0 {
        saved_lbl_sz.clamp(6.0, 48.0)
    } else {
        def_lbl_sz
    };
    r8.subtitle = format!("{label_caption} font size");
    r8.visible = show_font_rows;

    let mut r9 = make_row(9, "FontRow", value_caption);
    r9.text = {
        let s = ctx.get_str("value_font", "");
        if s.trim().is_empty() {
            "Cantarell Bold".to_string()
        } else {
            s
        }
    };
    r9.visible = show_font_rows;

    let mut r10 = make_row(10, "SpinRow", "");
    r10.inline = true;
    r10.min = 6.0;
    r10.max = 56.0;
    r10.step = 1.0;
    r10.digits = 0;
    r10.value = if saved_val_sz >= 6.0 {
        saved_val_sz.clamp(6.0, 56.0)
    } else {
        def_val_sz
    };
    r10.subtitle = format!("{value_caption} font size");
    r10.visible = show_font_rows;

    rows.push(r1);
    rows.push(r_usage_fmt);
    rows.push(r2);
    rows.push(r3);
    rows.push(r4);
    rows.push(r7);
    rows.push(r8);
    rows.push(r9);
    rows.push(r10);

    if ctx.surface == SlotSurface::Dial {
        let mut r_info = make_row(6, "ActionRow", "Dial Controls");
        r_info.subtitle = if has_gpu {
            "Rotate: Switch Metric (CPU / RAM / Temp / Disk / GPU / Uptime) · Press: Cycle View".into()
        } else {
            "Rotate: Switch Metric (CPU / RAM / Temp / Disk / Uptime) · Press: Cycle View".into()
        };
        rows.push(r_info);
    }
    rows
}

fn short_gpu_name(raw: &str) -> String {
    let mut s = raw.trim();
    for prefix in [
        "NVIDIA GeForce ",
        "NVIDIA ",
        "AMD Radeon ",
        "AMD ",
        "Intel(R) ",
        "Intel ",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            if !rest.trim().is_empty() {
                s = rest.trim();
                break;
            }
        }
    }
    if s.is_empty() {
        "GPU".to_string()
    } else if s.chars().count() > 22 {
        let truncated: String = s.chars().take(21).collect();
        format!("{truncated}…")
    } else {
        s.to_string()
    }
}

fn command_in_path(bin: &str) -> bool {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(bin);
            if cand.is_file() {
                return true;
            }
        }
    }
    false
}

// =========================================================================
// Tier 1: Native Linux DRM sysfs GPU Telemetry (AMD `amdgpu` & DRM drivers)
// =========================================================================

#[derive(Debug, Clone)]
struct SysfsGpuCard {
    id: String,
    pci_slot: Option<String>,
    name: String,
    device_dir: PathBuf,
    temp_path: Option<PathBuf>,
    is_discrete: bool,
}

fn discover_sysfs_gpus() -> Vec<SysfsGpuCard> {
    let mut cards = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return cards;
    };

    let mut card_dirs: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name().to_string_lossy().to_string();
        if let Some(num) = fname.strip_prefix("card") {
            if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                let dev_dir = entry.path().join("device");
                if dev_dir.is_dir() {
                    card_dirs.push((fname, dev_dir));
                }
            }
        }
    }
    card_dirs.sort_by(|a, b| a.0.cmp(&b.0));

    // Read pci.ids once for all cards (avoids reading ~1.5 MB once per DRM device)
    let mut pci_ids_cache: Option<Option<String>> = None;

    for (card_name, dev_dir) in card_dirs {
        let has_busy = dev_dir.join("gpu_busy_percent").is_file();
        let has_vram = dev_dir.join("mem_info_vram_total").is_file()
            && dev_dir.join("mem_info_vram_used").is_file();
        if !has_busy && !has_vram {
            continue;
        }

        let vendor_hex = read_trimmed_hex(&dev_dir.join("vendor"));
        let device_hex = read_trimmed_hex(&dev_dir.join("device"));
        let sub_vendor_hex = read_trimmed_hex(&dev_dir.join("subsystem_vendor"));
        let sub_device_hex = read_trimmed_hex(&dev_dir.join("subsystem_device"));
        let pci_slot = parse_uevent_field(&dev_dir.join("uevent"), "PCI_SLOT_NAME")
            .map(|s| normalize_pci_slot(&s));

        let vram_total_bytes = fs::read_to_string(dev_dir.join("mem_info_vram_total"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        // Discrete GPUs expose >= 1.5 GiB dedicated VRAM; integrated APUs typically expose <= 1 GiB
        let is_discrete = vram_total_bytes >= 1_500_000_000;

        let product_name = fs::read_to_string(dev_dir.join("product_name"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let name = product_name
            .or_else(|| {
                let pci_text = pci_ids_cache
                    .get_or_insert_with(load_pci_ids_text)
                    .as_deref()?;
                lookup_pci_gpu_name(
                    pci_text,
                    vendor_hex.as_deref()?,
                    device_hex.as_deref()?,
                    sub_vendor_hex.as_deref(),
                    sub_device_hex.as_deref(),
                )
            })
            .unwrap_or_else(|| {
                let vendor_lbl = match vendor_hex.as_deref() {
                    Some("1002") => "AMD GPU",
                    Some("10de") => "NVIDIA GPU",
                    Some("8086") => "Intel GPU",
                    _ => "GPU",
                };
                format!("{vendor_lbl} ({card_name})")
            });

        let temp_path = discover_drm_hwmon_temp_path(&dev_dir);

        cards.push(SysfsGpuCard {
            id: format!("drm:{card_name}"),
            pci_slot,
            name,
            device_dir: dev_dir,
            temp_path,
            is_discrete,
        });
    }

    cards
}

fn sample_sysfs_gpu(card: &SysfsGpuCard) -> GpuSample {
    let util_pct = fs::read_to_string(card.device_dir.join("gpu_busy_percent"))
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map(|v| v.clamp(0.0, 100.0));

    let vram_used_bytes = fs::read_to_string(card.device_dir.join("mem_info_vram_used"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());
    let vram_total_bytes = fs::read_to_string(card.device_dir.join("mem_info_vram_total"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());

    let gib = 1024.0 * 1024.0 * 1024.0;
    let (vram_used_gb, vram_total_gb, vram_pct) = match (vram_used_bytes, vram_total_bytes) {
        (Some(used), Some(total)) if total > 0 => {
            let u = used as f64 / gib;
            let t = total as f64 / gib;
            let p = ((used as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
            (Some(u), Some(t), Some(p))
        }
        _ => (None, None, None),
    };

    let temp_c = card.temp_path.as_deref().and_then(|p| {
        let raw = fs::read_to_string(p).ok()?;
        let c = raw.trim().parse::<f64>().ok()? / 1000.0;
        (5.0..135.0).contains(&c).then_some(c)
    });

    GpuSample {
        id: card.id.clone(),
        pci_slot: card.pci_slot.clone(),
        name: card.name.clone(),
        util_pct,
        vram_used_gb,
        vram_total_gb,
        vram_pct,
        temp_c,
        is_discrete: card.is_discrete,
    }
}

fn discover_drm_hwmon_temp_path(dev_dir: &Path) -> Option<PathBuf> {
    let hwmon_root = dev_dir.join("hwmon");
    let entries = fs::read_dir(hwmon_root).ok()?;
    let mut fallback: Option<PathBuf> = None;

    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        for idx in 1..=6 {
            let input_p = dir.join(format!("temp{idx}_input"));
            let Ok(raw) = fs::read_to_string(&input_p) else {
                continue;
            };
            let Ok(milli_c) = raw.trim().parse::<f64>() else {
                continue;
            };
            let c = milli_c / 1000.0;
            if !(5.0..135.0).contains(&c) {
                continue;
            }
            let lbl = fs::read_to_string(dir.join(format!("temp{idx}_label")))
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            if lbl == "edge" || lbl == "gpu" || lbl == "composite" {
                return Some(input_p);
            }
            if fallback.is_none() {
                fallback = Some(input_p);
            }
        }
    }
    fallback
}

fn read_trimmed_hex(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let hex = raw.trim().trim_start_matches("0x").trim_start_matches("0X").to_lowercase();
    if hex.is_empty() { None } else { Some(hex) }
}

fn parse_uevent_field(path: &Path, key: &str) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    let prefix = format!("{key}=");
    for line in content.lines() {
        if let Some(val) = line.strip_prefix(&prefix) {
            let t = val.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn normalize_pci_slot(raw: &str) -> String {
    let lower = raw.trim().to_lowercase();
    // nvidia-smi uses 8-digit domain `00000000:01:00.0`, sysfs uses 4-digit `0000:01:00.0`
    if let Some((dom, rest)) = lower.split_once(':') {
        let short_dom = if dom.len() > 4 {
            &dom[dom.len() - 4..]
        } else {
            dom
        };
        format!("{short_dom}:{rest}")
    } else {
        lower
    }
}

fn load_pci_ids_text() -> Option<String> {
    let paths = [
        "/usr/share/misc/pci.ids",
        "/usr/share/hwdata/pci.ids",
        "/usr/share/pci.ids",
    ];
    paths.iter().find_map(|p| fs::read_to_string(p).ok())
}

/// Resolves a friendly GPU marketing name from cached `pci.ids` text once at startup (zero subprocesses).
fn lookup_pci_gpu_name(
    content: &str,
    vendor: &str,
    device: &str,
    sub_vendor: Option<&str>,
    sub_device: Option<&str>,
) -> Option<String> {

    let mut in_vendor = false;
    let mut in_device = false;
    let mut device_name: Option<String> = None;
    let mut subsys_name: Option<String> = None;
    let target_sub = match (sub_vendor, sub_device) {
        (Some(sv), Some(sd)) => Some(format!("{sv} {sd}")),
        _ => None,
    };

    for line in content.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !line.starts_with('\t') {
            if in_vendor {
                break;
            }
            if let Some(id) = line.split_whitespace().next() {
                if id.eq_ignore_ascii_case(vendor) {
                    in_vendor = true;
                }
            }
        } else if in_vendor && !line.starts_with("\t\t") {
            if in_device {
                break;
            }
            let trimmed = line.trim_start_matches('\t');
            if let Some((id, rest)) = trimmed.split_once("  ") {
                if id.trim().eq_ignore_ascii_case(device) {
                    in_device = true;
                    device_name = Some(extract_marketing_name(rest.trim(), vendor));
                }
            }
        } else if in_device && line.starts_with("\t\t") {
            if let Some(ref ts) = target_sub {
                let trimmed = line.trim_start_matches('\t');
                if let Some((ids, rest)) = trimmed.split_once("  ") {
                    if ids.trim().eq_ignore_ascii_case(ts) {
                        subsys_name = Some(extract_marketing_name(rest.trim(), vendor));
                        break;
                    }
                }
            }
        }
    }

    subsys_name.or(device_name)
}

fn extract_marketing_name(raw: &str, vendor: &str) -> String {
    let clean = if let (Some(l), Some(r)) = (raw.find('['), raw.rfind(']')) {
        if r > l + 2 {
            let inside = raw[l + 1..r].trim();
            if inside.len() >= 4 {
                inside
            } else {
                raw
            }
        } else {
            raw
        }
    } else {
        raw
    };
    let prefix = match vendor {
        "1002" if !clean.starts_with("AMD") => "AMD ",
        "10de" if !clean.starts_with("NVIDIA") => "NVIDIA ",
        "8086" if !clean.starts_with("Intel") => "Intel ",
        _ => "",
    };
    format!("{prefix}{clean}")
}

// =========================================================================
// Tier 2: `nvidia-smi` (bundled with NVIDIA Linux driver)
// =========================================================================

fn poll_nvidia_smi() -> Vec<GpuSample> {
    let Ok(out) = Command::new("nvidia-smi")
        .args([
            "--query-gpu=index,pci.bus_id,name,utilization.gpu,memory.used,memory.total,temperature.gpu",
            "--format=csv,noheader,nounits",
        ])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_nvidia_smi_csv(&text)
}

pub(crate) fn parse_nvidia_smi_csv(csv: &str) -> Vec<GpuSample> {
    let mut gpus = Vec::new();
    for line in csv.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split(',').map(|s| s.trim()).collect();
        if cols.len() < 7 {
            continue;
        }
        let idx = cols[0];
        let pci_slot = if cols[1].is_empty() {
            None
        } else {
            Some(normalize_pci_slot(cols[1]))
        };
        let name = if cols[2].is_empty() {
            format!("NVIDIA GPU {idx}")
        } else {
            cols[2].to_string()
        };
        let util_pct = cols[3].parse::<f64>().ok().map(|v| v.clamp(0.0, 100.0));
        let mem_used_mib = cols[4].parse::<f64>().ok();
        let mem_total_mib = cols[5].parse::<f64>().ok();
        let (vram_used_gb, vram_total_gb, vram_pct) = match (mem_used_mib, mem_total_mib) {
            (Some(u), Some(t)) if t > 0.0 => (
                Some(u / 1024.0),
                Some(t / 1024.0),
                Some((u / t * 100.0).clamp(0.0, 100.0)),
            ),
            _ => (None, None, None),
        };
        let temp_c = cols[6].parse::<f64>().ok().filter(|c| (5.0..135.0).contains(c));

        gpus.push(GpuSample {
            id: format!("nv:{idx}"),
            pci_slot,
            name,
            util_pct,
            vram_used_gb,
            vram_total_gb,
            vram_pct,
            temp_c,
            is_discrete: true,
        });
    }
    sort_gpus_primary_first(&mut gpus);
    gpus
}

// =========================================================================
// Tier 3: `nvtop -s` (universal snapshot JSON: Intel, AMD, NVIDIA, etc.)
// =========================================================================

fn poll_nvtop() -> Vec<GpuSample> {
    let Ok(out) = Command::new("nvtop").arg("-s").output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_nvtop_json(&text)
}

fn parse_numeric_str(val: Option<&Value>) -> Option<f64> {
    let v = val?;
    if let Some(f) = v.as_f64() {
        return Some(f);
    }
    let s = v.as_str()?.trim();
    let num: String = s
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    if num.is_empty() {
        None
    } else {
        num.parse::<f64>().ok()
    }
}

pub(crate) fn parse_nvtop_json(raw: &str) -> Vec<GpuSample> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };

    let gib = 1024.0 * 1024.0 * 1024.0;
    let mut gpus = Vec::new();
    for (i, item) in arr.iter().enumerate() {
        let name = item
            .get("device_name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("GPU {i}"));

        let util_pct = parse_numeric_str(item.get("gpu_util")).map(|v| v.clamp(0.0, 100.0));
        let temp_c = parse_numeric_str(item.get("temp")).filter(|c| (5.0..135.0).contains(c));
        let mem_used_b = parse_numeric_str(item.get("mem_used"));
        let mem_total_b = parse_numeric_str(item.get("mem_total"));
        let mem_util = parse_numeric_str(item.get("mem_util")).map(|v| v.clamp(0.0, 100.0));

        let (vram_used_gb, vram_total_gb, vram_pct) = match (mem_used_b, mem_total_b) {
            (Some(u), Some(t)) if t > 0.0 => (
                Some(u / gib),
                Some(t / gib),
                mem_util.or_else(|| Some((u / t * 100.0).clamp(0.0, 100.0))),
            ),
            _ => (None, None, mem_util),
        };

        if util_pct.is_none() && vram_pct.is_none() && temp_c.is_none() {
            continue;
        }

        let is_discrete = mem_total_b.unwrap_or(0.0) >= 1_500_000_000.0
            && !name.to_lowercase().contains("integrated")
            && !name.to_lowercase().contains("uhd graphics");

        gpus.push(GpuSample {
            id: format!("nvtop:{i}"),
            pci_slot: None,
            name,
            util_pct,
            vram_used_gb,
            vram_total_gb,
            vram_pct,
            temp_c,
            is_discrete,
        });
    }
    sort_gpus_primary_first(&mut gpus);
    gpus
}

// =========================================================================
// Tier 4: `amdgpu_top -J -n 1` (AMD JSON fallback)
// =========================================================================

fn poll_amdgpu_top() -> Vec<GpuSample> {
    let Ok(out) = Command::new("amdgpu_top").args(["-J", "-n", "1"]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_amdgpu_top_json(&text)
}

pub(crate) fn parse_amdgpu_top_json(raw: &str) -> Vec<GpuSample> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(arr) = val.get("devices").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    let mut gpus = Vec::new();
    for (i, dev) in arr.iter().enumerate() {
        let name = dev
            .get("Info")
            .and_then(|info| info.get("DeviceName"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("AMD GPU {i}"));

        let pci_slot = dev
            .get("Info")
            .and_then(|info| info.get("DevicePath"))
            .and_then(|dp| dp.get("pci"))
            .and_then(|v| v.as_str())
            .map(normalize_pci_slot);

        let util_pct = dev
            .get("gpu_activity")
            .and_then(|a| a.get("GFX"))
            .and_then(|g| g.get("value"))
            .and_then(|v| v.as_f64())
            .map(|v| v.clamp(0.0, 100.0));

        let vram_used_mib = dev
            .get("VRAM")
            .and_then(|v| v.get("Total VRAM Usage"))
            .and_then(|x| x.get("value"))
            .and_then(|v| v.as_f64());
        let vram_total_mib = dev
            .get("VRAM")
            .and_then(|v| v.get("Total VRAM"))
            .and_then(|x| x.get("value"))
            .and_then(|v| v.as_f64());

        let (vram_used_gb, vram_total_gb, vram_pct) = match (vram_used_mib, vram_total_mib) {
            (Some(u), Some(t)) if t > 0.0 => (
                Some(u / 1024.0),
                Some(t / 1024.0),
                Some((u / t * 100.0).clamp(0.0, 100.0)),
            ),
            _ => (None, None, None),
        };

        let temp_c = dev
            .get("Sensors")
            .and_then(|s| {
                s.get("Edge Temperature")
                    .or_else(|| s.get("Junction Temperature"))
            })
            .and_then(|t| t.get("value"))
            .and_then(|v| v.as_f64())
            .filter(|c| (5.0..135.0).contains(c));

        if util_pct.is_none() && vram_pct.is_none() && temp_c.is_none() {
            continue;
        }

        let is_discrete = vram_total_mib.unwrap_or(0.0) >= 1536.0;

        gpus.push(GpuSample {
            id: format!("amdtop:{i}"),
            pci_slot,
            name,
            util_pct,
            vram_used_gb,
            vram_total_gb,
            vram_pct,
            temp_c,
            is_discrete,
        });
    }
    sort_gpus_primary_first(&mut gpus);
    gpus
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn parses_nvtop_snapshot_json_cleanly() {
        let sample = r#"[
          {
            "device_name": "AMD Radeon RX 7800 XT",
            "temp": "48C",
            "gpu_util": "37%",
            "mem_util": "11%",
            "mem_total": "17163091968",
            "mem_used": "1808175104"
          }
        ]"#;
        let gpus = parse_nvtop_json(sample);
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].name, "AMD Radeon RX 7800 XT");
        assert_eq!(gpus[0].util_pct, Some(37.0));
        assert_eq!(gpus[0].temp_c, Some(48.0));
        assert_eq!(gpus[0].vram_pct, Some(11.0));
        assert!(gpus[0].vram_total_gb.unwrap() > 15.9);
        assert!(gpus[0].is_discrete);
    }

    #[test]
    fn parses_amdgpu_top_json_cleanly() {
        let sample = r#"{
          "devices": [
            {
              "Info": {
                "DeviceName": "AMD Radeon RX 7800 XT",
                "DevicePath": { "pci": "0000:12:00.0" }
              },
              "VRAM": {
                "Total VRAM": { "unit": "MiB", "value": 16368 },
                "Total VRAM Usage": { "unit": "MiB", "value": 1724 }
              },
              "gpu_activity": {
                "GFX": { "unit": "%", "value": 42 }
              },
              "Sensors": {
                "Edge Temperature": { "unit": "C", "value": 53 }
              }
            }
          ]
        }"#;
        let gpus = parse_amdgpu_top_json(sample);
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].name, "AMD Radeon RX 7800 XT");
        assert_eq!(gpus[0].pci_slot.as_deref(), Some("0000:12:00.0"));
        assert_eq!(gpus[0].util_pct, Some(42.0));
        assert_eq!(gpus[0].temp_c, Some(53.0));
        assert!(gpus[0].vram_pct.unwrap() > 10.0 && gpus[0].vram_pct.unwrap() < 11.0);
        assert!(gpus[0].is_discrete);
    }

    #[test]
    fn parses_nvidia_smi_csv_and_prioritizes_primary_gpu() {
        let csv = "0, 00000000:01:00.0, NVIDIA GeForce RTX 3060, 22, 2048, 12288, 54\n\
                   1, 00000000:02:00.0, NVIDIA GeForce RTX 4090, 81, 12288, 24576, 67\n";
        let gpus = parse_nvidia_smi_csv(csv);
        assert_eq!(gpus.len(), 2);
        // Higher-VRAM primary GPU sorted first
        assert_eq!(gpus[0].name, "NVIDIA GeForce RTX 4090");
        assert_eq!(gpus[0].pci_slot.as_deref(), Some("0000:02:00.0"));
        assert_eq!(gpus[0].util_pct, Some(81.0));
        assert_eq!(gpus[0].vram_pct, Some(50.0));
        assert_eq!(gpus[0].temp_c, Some(67.0));
        assert_eq!(gpus[1].name, "NVIDIA GeForce RTX 3060");
    }

    #[test]
    fn gpu_metrics_and_device_selector_visibility_rules() {
        let profiles = vec!["Default".to_string()];
        fn make_ctx<'a>(
            settings: &'a HashMap<String, Value>,
            profiles: &'a [String],
        ) -> ConfigContext<'a> {
            ConfigContext {
                slot: "key_0",
                surface: SlotSurface::Key,
                settings,
                available_profiles: profiles,
                active_profile_name: "Default",
                current_page_idx: 0,
                total_pages: 1,
                current_brightness: 80,
                device_key: "",
                available_decks: &[],
            }
        }

        // 0 GPUs: GPU metrics completely hidden, System Uptime preserved at end, no GPU Device row
        let empty_settings = HashMap::new();
        let rows_no_gpu = build_config_rows_with_gpus(&make_ctx(&empty_settings, &profiles), &[]);
        assert_eq!(rows_no_gpu[0].options.len(), 5);
        assert_eq!(rows_no_gpu[0].options[4], "System Uptime");
        assert!(!rows_no_gpu.iter().any(|r| r.title == "GPU Device"));

        // 1 GPU: 8 metric options exposed (GPU metrics keep logical IDs 4..=6, Uptime at 7)
        let gpu_a = GpuSample {
            id: "drm:card1".into(),
            pci_slot: Some("0000:12:00.0".into()),
            name: "AMD Radeon RX 7800 XT".into(),
            util_pct: Some(25.0),
            vram_used_gb: Some(4.0),
            vram_total_gb: Some(16.0),
            vram_pct: Some(25.0),
            temp_c: Some(52.0),
            is_discrete: true,
        };
        let mut gpu_metric_settings = HashMap::new();
        gpu_metric_settings.insert("metric".into(), json!(4));
        let rows_one_gpu =
            build_config_rows_with_gpus(&make_ctx(&gpu_metric_settings, &profiles), &[gpu_a.clone()]);
        assert_eq!(rows_one_gpu[0].options.len(), 8);
        assert_eq!(rows_one_gpu[0].options[4], "GPU Usage");
        assert_eq!(rows_one_gpu[0].options[5], "GPU VRAM");
        assert_eq!(rows_one_gpu[0].options[6], "GPU Temperature");
        assert_eq!(rows_one_gpu[0].options[7], "System Uptime");
        assert!(!rows_one_gpu.iter().any(|r| r.title == "GPU Device"));

        // System Uptime (logical ID 7) selects cleanly on both GPU and non-GPU systems and hides style/heat/accent rows
        let mut uptime_settings = HashMap::new();
        uptime_settings.insert("metric".into(), json!(7));
        let rows_uptime_no_gpu = build_config_rows_with_gpus(&make_ctx(&uptime_settings, &profiles), &[]);
        assert_eq!(rows_uptime_no_gpu[0].selected, 4);
        assert!(!rows_uptime_no_gpu.iter().find(|r| r.title == "Display Style").unwrap().visible);
        assert!(!rows_uptime_no_gpu.iter().find(|r| r.title == "Auto Heat Color").unwrap().visible);
        assert!(!rows_uptime_no_gpu.iter().find(|r| r.title == "Accent Color").unwrap().visible);

        // 2 GPUs: GPU Device row hidden when CPU metric selected, visible when GPU metric selected
        let gpu_b = GpuSample {
            id: "drm:card0".into(),
            pci_slot: Some("0000:00:02.0".into()),
            name: "AMD Radeon Integrated".into(),
            util_pct: Some(2.0),
            vram_used_gb: Some(0.2),
            vram_total_gb: Some(0.5),
            vram_pct: Some(40.0),
            temp_c: Some(41.0),
            is_discrete: false,
        };
        let two_gpus = [gpu_a, gpu_b];

        let rows_two_cpu = build_config_rows_with_gpus(&make_ctx(&empty_settings, &profiles), &two_gpus);
        let dev_row_cpu = rows_two_cpu
            .iter()
            .find(|r| r.title == "GPU Device")
            .expect("GPU Device row exists for multi-GPU");
        assert!(!dev_row_cpu.visible);

        let rows_two_gpu =
            build_config_rows_with_gpus(&make_ctx(&gpu_metric_settings, &profiles), &two_gpus);
        let dev_row_gpu = rows_two_gpu
            .iter()
            .find(|r| r.title == "GPU Device")
            .expect("GPU Device row exists for multi-GPU");
        assert!(dev_row_gpu.visible);
        assert_eq!(dev_row_gpu.options.len(), 3);
        assert!(dev_row_gpu.options[0].starts_with("Auto (Primary:"));
    }

    #[test]
    fn gpu_metrics_render_cleanly_on_keys_and_dials() {
        let key_surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 120, 120).unwrap();
        let key_cr = cairo::Context::new(&key_surface).unwrap();
        let dial_surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 100).unwrap();
        let dial_cr = cairo::Context::new(&dial_surface).unwrap();

        for metric in [4, 5, 6, 7] {
            for style in 0..=2 {
                let mut act = SystemMetricsAction::new();
                act.metric_idx = metric;
                act.style_idx = style;
                act.sample();
                act.sample();
                assert!(act.render_visual_for_surface(&key_cr, 120.0, 120.0, SlotSurface::Key));
                assert!(act.render_visual_for_surface(&dial_cr, 200.0, 100.0, SlotSurface::Dial));
            }
        }
    }

    #[test]
    fn uptime_readout_formats_seconds_minutes_hours_and_days() {
        assert_eq!(format_uptime_readout(42).0, "42s");
        assert_eq!(format_uptime_readout(15 * 60 + 5).0, "15m");
        assert_eq!(format_uptime_readout(6 * 3600 + 7 * 60).0, "6h 07m");
        assert_eq!(format_uptime_readout(4 * 86_400 + 12 * 3600 + 30 * 60).0, "4d 12h");
        assert!(read_system_uptime_secs().is_some());
    }

    #[test]
    fn dynamic_metric_font_rows_pair_inline_and_render_custom_typography() {
        use std::collections::HashMap;
        let profiles = vec!["Default".to_string()];
        fn make_ctx<'a>(
            settings: &'a HashMap<String, Value>,
            profiles: &'a [String],
            surface: SlotSurface,
        ) -> ConfigContext<'a> {
            ConfigContext {
                slot: "key:0",
                surface,
                settings,
                available_profiles: profiles,
                active_profile_name: "Default",
                current_page_idx: 0,
                total_pages: 1,
                current_brightness: 80,
                device_key: "",
                available_decks: &[],
            }
        }

        // Dynamic captions adapt per selected metric (CPU -> Percentage, Temp -> Temperature, Uptime -> Uptime Value)
        for (metric_id, want_lbl, want_val) in [
            (0usize, "CPU Label", "Percentage"),
            (1, "RAM Label", "Percentage"),
            (2, "Temp Label", "Temperature"),
            (7, "Uptime Label", "Uptime Value"),
        ] {
            let mut s = HashMap::new();
            s.insert("metric".into(), json!(metric_id));
            let rows = build_config_rows_with_gpus(&make_ctx(&s, &profiles, SlotSurface::Key), &[]);
            let r7 = rows.iter().find(|r| r.index == 7).expect("label font row");
            let r8 = rows.iter().find(|r| r.index == 8).expect("label size row");
            let r9 = rows.iter().find(|r| r.index == 9).expect("value font row");
            let r10 = rows.iter().find(|r| r.index == 10).expect("value size row");
            assert_eq!(r7.row_type, "FontRow");
            assert_eq!(r7.title, want_lbl);
            assert_eq!(r8.row_type, "SpinRow");
            assert!(r8.inline);
            assert_eq!(r9.row_type, "FontRow");
            assert_eq!(r9.title, want_val);
            assert_eq!(r10.row_type, "SpinRow");
            assert!(r10.inline);
        }

        // Persist custom fonts/sizes via on_config_changed and verify rendering on Keys & Dials
        let mut settings = HashMap::new();
        let mut act = SystemMetricsAction::new();
        let mut ctx = ActionContext::new("key:0", &mut settings, &profiles, "Default", 0, 1, 80);
        act.on_config_changed(
            &mut ctx,
            7,
            ConfigChange {
                text: Some("DejaVu Sans Bold".into()),
                ..Default::default()
            },
        );
        act.on_config_changed(
            &mut ctx,
            8,
            ConfigChange {
                value: Some(18.0),
                ..Default::default()
            },
        );
        act.on_config_changed(
            &mut ctx,
            9,
            ConfigChange {
                text: Some("DejaVu Sans Mono Bold".into()),
                ..Default::default()
            },
        );
        act.on_config_changed(
            &mut ctx,
            10,
            ConfigChange {
                value: Some(32.0),
                ..Default::default()
            },
        );
        assert_eq!(act.label_font, "DejaVu Sans Bold");
        assert_eq!(act.label_font_size, Some(18.0));
        assert_eq!(act.value_font, "DejaVu Sans Mono Bold");
        assert_eq!(act.value_font_size, Some(32.0));
        assert!((act.resolve_label_px(14.0, 100.0) - 18.0).abs() < 0.01);
        assert!((act.resolve_value_px(24.0, 100.0) - 32.0).abs() < 0.01);

        let key_surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 120, 120).unwrap();
        let key_cr = cairo::Context::new(&key_surface).unwrap();
        let dial_surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 100).unwrap();
        let dial_cr = cairo::Context::new(&dial_surface).unwrap();
        for style in 0..=2 {
            act.style_idx = style;
            assert!(act.render_visual_for_surface(&key_cr, 120.0, 120.0, SlotSurface::Key));
            assert!(act.render_visual_for_surface(&dial_cr, 200.0, 100.0, SlotSurface::Dial));
        }

        // Font rows are hidden on Live Graph (1) and Radial Gauge (2), visible on Percentage (0) and Usage (3)
        let mut graph_s = HashMap::new();
        graph_s.insert("metric".into(), json!(0));
        graph_s.insert("style".into(), json!(1));
        let graph_rows = build_config_rows_with_gpus(&make_ctx(&graph_s, &profiles, SlotSurface::Key), &[]);
        assert!(!graph_rows.iter().find(|r| r.index == 7).unwrap().visible);
        assert!(!graph_rows.iter().find(|r| r.index == 9).unwrap().visible);

        let mut gauge_s = HashMap::new();
        gauge_s.insert("metric".into(), json!(0));
        gauge_s.insert("style".into(), json!(2));
        let gauge_rows = build_config_rows_with_gpus(&make_ctx(&gauge_s, &profiles, SlotSurface::Key), &[]);
        assert!(!gauge_rows.iter().find(|r| r.index == 7).unwrap().visible);
        assert!(!gauge_rows.iter().find(|r| r.index == 9).unwrap().visible);
    }

    #[test]
    fn ram_and_disk_usage_style_and_multi_disk_discovery_work_cleanly() {
        use std::collections::HashMap;
        let profiles = vec!["Default".to_string()];
        let make_ctx = |settings: &'static HashMap<String, Value>| settings;
        let _ = make_ctx;

        // Parse realistic /proc/mounts including multiple drives, boot/efi, tmpfs, snap, and btrfs subvol dupes
        let fake_mounts = "\
/dev/nvme0n1p2 / ext4 rw,relatime 0 0\n\
/dev/nvme0n1p1 /boot/efi vfat rw,relatime 0 0\n\
tmpfs /run tmpfs rw,nosuid 0 0\n\
/dev/loop0 /snap/core22 squashfs ro 0 0\n\
/dev/nvme1n1p1 /mnt/Games ext4 rw,relatime 0 0\n\
/dev/sda1 /mnt/Stuff ext4 rw,relatime 0 0\n\
/dev/nvme0n1p2 /var/log btrfs rw,subvol=/@log 0 0\n";
        let disks = parse_proc_mounts_with_probe(fake_mounts, |mp| match mp {
            "/" => Some(457.0),
            "/mnt/Games" => Some(469.0),
            "/mnt/Stuff" => Some(916.0),
            _ => Some(10.0),
        });
        assert_eq!(disks.len(), 3);
        assert_eq!(disks[0].mount_point, "/");
        assert_eq!(disks[0].short_label, "DISK");
        assert_eq!(disks[1].mount_point, "/mnt/Games");
        assert_eq!(disks[1].short_label, "GAMES");
        assert_eq!(disks[2].mount_point, "/mnt/Stuff");
        assert_eq!(disks[2].short_label, "STUFF");

        // Usage style (4th option) only appears on RAM (1) and Disk (3), not CPU (0)
        let mut cpu_s = HashMap::new();
        cpu_s.insert("metric".into(), json!(0));
        let cpu_ctx = ConfigContext {
            slot: "key:0",
            surface: SlotSurface::Key,
            settings: &cpu_s,
            available_profiles: &profiles,
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 1,
            current_brightness: 80,
            device_key: "",
            available_decks: &[],
        };
        let cpu_rows = build_config_rows_with_gpus(&cpu_ctx, &[]);
        assert_eq!(cpu_rows.iter().find(|r| r.index == 1).unwrap().options.len(), 3);
        assert!(!cpu_rows.iter().find(|r| r.index == 11).unwrap().visible);
        assert!(!cpu_rows.iter().find(|r| r.index == 12).unwrap().visible);

        let mut disk_s = HashMap::new();
        disk_s.insert("metric".into(), json!(3));
        disk_s.insert("style".into(), json!(3));
        disk_s.insert("usage_format".into(), json!(1));
        let disk_ctx = ConfigContext {
            slot: "key:0",
            surface: SlotSurface::Key,
            settings: &disk_s,
            available_profiles: &profiles,
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 1,
            current_brightness: 80,
            device_key: "",
            available_decks: &[],
        };
        let disk_rows = build_config_rows_with_gpus(&disk_ctx, &[]);
        assert_eq!(disk_rows.iter().find(|r| r.index == 1).unwrap().options.len(), 4);
        assert_eq!(disk_rows.iter().find(|r| r.index == 1).unwrap().options[3], "Usage");
        assert!(disk_rows.iter().find(|r| r.index == 11).unwrap().visible); // Disk Drive
        assert!(disk_rows.iter().find(|r| r.index == 12).unwrap().visible); // Usage Format
        assert!(disk_rows.iter().find(|r| r.index == 7).unwrap().visible); // Font rows visible in Usage mode
        assert_eq!(disk_rows.iter().find(|r| r.index == 9).unwrap().title, "Usage");

        // Formatters & Cairo rendering for Used/Total and Used/Free on both RAM and Disk
        let (p_tot, s_tot, d_tot) = format_storage_usage(374.0, 496.0, 916.0, 0, false);
        assert_eq!(p_tot, "374 GB");
        assert_eq!(s_tot, "/ 916 GB");
        assert_eq!(d_tot, "374 / 916 GB");

        let (p_free, s_free, d_free) = format_storage_usage(374.0, 496.0, 916.0, 1, false);
        assert_eq!(p_free, "374 GB");
        assert_eq!(s_free, "496 GB Free");
        assert_eq!(d_free, "374 GB · 496 GB Free");

        let key_surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 120, 120).unwrap();
        let key_cr = cairo::Context::new(&key_surface).unwrap();
        let dial_surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 100).unwrap();
        let dial_cr = cairo::Context::new(&dial_surface).unwrap();
        for metric in [1usize, 3] {
            for ufmt in [0usize, 1] {
                let mut act = SystemMetricsAction::new();
                act.metric_idx = metric;
                act.style_idx = 3;
                act.usage_format = ufmt;
                act.sample();
                assert!(act.render_visual_for_surface(&key_cr, 120.0, 120.0, SlotSurface::Key));
                assert!(act.render_visual_for_surface(&dial_cr, 200.0, 100.0, SlotSurface::Dial));
            }
        }
    }
}
