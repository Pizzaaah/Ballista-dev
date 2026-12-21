use crate::core::plugin_bridge::BridgeConfigRow;
use crate::native_sdk::plugin::{
    ActionContext, ActionDescriptor, BallistaAction, BallistaPlugin, ConfigChange, ConfigContext,
    DeckDeviceInfo, HostCommand, SlotSurface, BALLISTA_CORE_MARKET_ID, BALLISTA_CORE_PLUGIN_ID,
    BALLISTA_CORE_PLUGIN_NAME,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

/// File identity stamp used to detect in-place Market updates of `com_oparada_BallistaCore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreBinaryStamp {
    pub path: PathBuf,
    pub version: String,
    pub len: u64,
    pub mtime_ns: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreDeckCtx {
    pub slot: String,
    pub surface: SlotSurface,
    pub available_profiles: Vec<String>,
    pub active_profile_name: String,
    pub current_page_idx: usize,
    pub total_pages: usize,
    pub current_brightness: u8,
    pub device_key: String,
    pub available_decks: Vec<DeckDeviceInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CoreSlotEvent {
    Load,
    KeyDown,
    KeyUp,
    DialRotate { delta: i32 },
    DialPress,
    DialRelease,
    TouchTap { norm_x: f64, norm_y: f64 },
    TouchStripDialRotate { dial_index: usize, delta: i32 },
    TouchStripDialPress { dial_index: usize, is_down: bool },
    TouchStripSwipe { is_right: bool },
    Tick,
    ConfigChanged { row_idx: usize, change: ConfigChange },
    ButtonClicked { row_idx: usize },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CoreRpcRequest {
    Describe,
    CreateSlot {
        slot_id: u64,
        action_id: String,
    },
    DestroySlot {
        slot_id: u64,
    },
    Dispatch {
        slot_id: u64,
        event: CoreSlotEvent,
        settings: HashMap<String, Value>,
        ctx: CoreDeckCtx,
    },
    ConfigRows {
        slot_id: u64,
        settings: HashMap<String, Value>,
        ctx: CoreDeckCtx,
    },
    Render {
        slot_id: u64,
        width: i32,
        height: i32,
        surface: SlotSurface,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CoreRpcResponse {
    Described {
        actions: Vec<ActionDescriptor>,
    },
    SlotCreated {
        ok: bool,
        tick_interval_ms: Option<u64>,
    },
    Ack,
    Dispatched {
        settings: HashMap<String, Value>,
        commands: Vec<HostCommand>,
        tick_interval_ms: Option<u64>,
    },
    ConfigRows {
        rows: Vec<BridgeConfigRow>,
    },
    Rendered {
        painted: bool,
        width: i32,
        height: i32,
        /// Base64-encoded Cairo ARGB32 premultiplied pixel buffer (`width * height * 4` bytes).
        argb32_b64: String,
    },
    Error {
        message: String,
    },
}

fn ballista_plugins_dir() -> PathBuf {
    let base = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join(".local/share"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("ballista").join("plugins")
}

/// Checks if a Market-installed `com_oparada_BallistaCore` binary is present and executable.
pub fn resolve_installed_core_binary() -> Option<CoreBinaryStamp> {
    resolve_core_binary_in(&ballista_plugins_dir())
}

pub fn resolve_core_binary_in(plugins_dir: &Path) -> Option<CoreBinaryStamp> {
    let plugin_root = plugins_dir.join(BALLISTA_CORE_MARKET_ID);
    let arch_dir = format!("linux-{}", std::env::consts::ARCH);
    let manifest_path = plugin_root.join("manifest.json");
    let mut version = String::new();
    let mut manifest_ep: Option<PathBuf> = None;

    if let Ok(raw) = std::fs::read_to_string(&manifest_path) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(ver) = v.get("version").and_then(|x| x.as_str()) {
                version = ver.trim().to_string();
            }
            if let Some(ep) = v
                .get("entrypoint")
                .and_then(|e| e.get(&arch_dir))
                .and_then(|x| x.as_str())
            {
                let cand = plugin_root.join(ep);
                if cand.is_file() {
                    manifest_ep = Some(cand);
                }
            }
        }
    }

    let bin_path = manifest_ep.unwrap_or_else(|| {
        plugin_root
            .join("bin")
            .join(&arch_dir)
            .join("ballista-core")
    });
    if !bin_path.is_file() {
        return None;
    }

    let meta = std::fs::metadata(&bin_path).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    Some(CoreBinaryStamp {
        path: bin_path,
        version,
        len: meta.len(),
        mtime_ns,
    })
}

struct RpcTransport {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    dead: bool,
}

impl Drop for RpcTransport {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct ExternalCoreClient {
    transport: Mutex<RpcTransport>,
    next_slot_id: AtomicU64,
}

impl ExternalCoreClient {
    fn spawn(bin_path: &Path) -> Result<Arc<Self>, String> {
        let mut cmd = Command::new(bin_path);
        cmd.arg("--rpc")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());

        // Ensure child terminates cleanly if Ballista exits unexpectedly
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn {}: {e}", bin_path.display()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Missing child stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Missing child stdout".to_string())?;

        Ok(Arc::new(Self {
            transport: Mutex::new(RpcTransport {
                child,
                stdin,
                stdout: BufReader::new(stdout),
                dead: false,
            }),
            next_slot_id: AtomicU64::new(1),
        }))
    }

    fn alloc_slot_id(&self) -> u64 {
        self.next_slot_id.fetch_add(1, Ordering::Relaxed)
    }

    fn call(&self, req: &CoreRpcRequest) -> Result<CoreRpcResponse, String> {
        let mut t = self.transport.lock().unwrap();
        if t.dead {
            return Err("External ballista-core process has exited".to_string());
        }
        let line = serde_json::to_string(req).map_err(|e| format!("Serialize RPC error: {e}"))?;
        if let Err(e) = writeln!(t.stdin, "{line}").and_then(|_| t.stdin.flush()) {
            t.dead = true;
            return Err(format!("Write to ballista-core failed: {e}"));
        }
        let mut resp_line = String::new();
        match t.stdout.read_line(&mut resp_line) {
            Ok(0) => {
                t.dead = true;
                Err("ballista-core closed stdout unexpectedly".to_string())
            }
            Ok(_) => serde_json::from_str::<CoreRpcResponse>(resp_line.trim())
                .map_err(|e| format!("Malformed ballista-core response: {e}")),
            Err(e) => {
                t.dead = true;
                Err(format!("Read from ballista-core failed: {e}"))
            }
        }
    }
}

/// Drop-in `BallistaPlugin` backed by the Market-installed `com_oparada_BallistaCore` binary.
pub struct ExternalCorePlugin {
    client: Arc<ExternalCoreClient>,
    descriptors: Vec<ActionDescriptor>,
    #[allow(dead_code)]
    pub stamp: CoreBinaryStamp,
}

impl ExternalCorePlugin {
    pub fn launch(stamp: CoreBinaryStamp) -> Result<Self, String> {
        let client = ExternalCoreClient::spawn(&stamp.path)?;
        let actions = match client.call(&CoreRpcRequest::Describe)? {
            CoreRpcResponse::Described { actions } if !actions.is_empty() => actions,
            CoreRpcResponse::Error { message } => {
                return Err(format!("ballista-core describe error: {message}"));
            }
            other => {
                return Err(format!("Unexpected ballista-core describe response: {other:?}"));
            }
        };
        tracing::info!(
            "Loaded Market Ballista-Core pack v{} ({} actions) from {}",
            if stamp.version.is_empty() { "unknown" } else { &stamp.version },
            actions.len(),
            stamp.path.display()
        );
        Ok(Self {
            client,
            descriptors: actions,
            stamp,
        })
    }
}

impl BallistaPlugin for ExternalCorePlugin {
    fn id(&self) -> &'static str {
        BALLISTA_CORE_PLUGIN_ID
    }

    fn name(&self) -> &'static str {
        BALLISTA_CORE_PLUGIN_NAME
    }

    fn version(&self) -> &'static str {
        crate::native_sdk::BALLISTA_CORE_BASELINE_VERSION
    }

    fn actions(&self) -> Vec<ActionDescriptor> {
        self.descriptors.clone()
    }

    fn create_action(&self, action_id: &str) -> Option<Box<dyn BallistaAction>> {
        let slot_id = self.client.alloc_slot_id();
        match self.client.call(&CoreRpcRequest::CreateSlot {
            slot_id,
            action_id: action_id.to_string(),
        }) {
            Ok(CoreRpcResponse::SlotCreated {
                ok: true,
                tick_interval_ms,
            }) => Some(Box::new(ExternalCoreAction {
                client: self.client.clone(),
                slot_id,
                tick_interval: tick_interval_ms.map(Duration::from_millis),
                frame_cache: Mutex::new(HashMap::new()),
                dirty: Mutex::new(true),
            })),
            _ => None,
        }
    }
}

struct ExternalCoreAction {
    client: Arc<ExternalCoreClient>,
    slot_id: u64,
    tick_interval: Option<Duration>,
    frame_cache: Mutex<HashMap<(i32, i32, SlotSurface), (bool, Option<Vec<u8>>)>>,
    dirty: Mutex<bool>,
}

impl Drop for ExternalCoreAction {
    fn drop(&mut self) {
        let _ = self.client.call(&CoreRpcRequest::DestroySlot {
            slot_id: self.slot_id,
        });
    }
}

impl ExternalCoreAction {
    fn deck_ctx_from_action(ctx: &ActionContext) -> CoreDeckCtx {
        CoreDeckCtx {
            slot: ctx.slot.to_string(),
            surface: ctx.surface,
            available_profiles: ctx.available_profiles.to_vec(),
            active_profile_name: ctx.active_profile_name.to_string(),
            current_page_idx: ctx.current_page_idx,
            total_pages: ctx.total_pages,
            current_brightness: ctx.current_brightness,
            device_key: ctx.device_key.to_string(),
            available_decks: ctx.available_decks.to_vec(),
        }
    }

    fn deck_ctx_from_config(ctx: &ConfigContext) -> CoreDeckCtx {
        CoreDeckCtx {
            slot: ctx.slot.to_string(),
            surface: ctx.surface,
            available_profiles: ctx.available_profiles.to_vec(),
            active_profile_name: ctx.active_profile_name.to_string(),
            current_page_idx: ctx.current_page_idx,
            total_pages: ctx.total_pages,
            current_brightness: ctx.current_brightness,
            device_key: ctx.device_key.to_string(),
            available_decks: ctx.available_decks.to_vec(),
        }
    }

    fn dispatch(&mut self, ctx: &mut ActionContext, event: CoreSlotEvent) {
        let is_interaction = !matches!(event, CoreSlotEvent::Tick);
        let req = CoreRpcRequest::Dispatch {
            slot_id: self.slot_id,
            event,
            settings: ctx.settings.clone(),
            ctx: Self::deck_ctx_from_action(ctx),
        };
        if let Ok(CoreRpcResponse::Dispatched {
            settings,
            commands,
            tick_interval_ms,
        }) = self.client.call(&req)
        {
            let settings_changed = *ctx.settings != settings;
            *ctx.settings = settings;
            self.tick_interval = tick_interval_ms.map(Duration::from_millis);
            let mut marked_dirty = settings_changed && is_interaction;
            for cmd in commands {
                if matches!(
                    cmd,
                    HostCommand::DirtyVisual
                        | HostCommand::SetTitle(_)
                        | HostCommand::SetAutoTitle(_)
                        | HostCommand::SetAutoLabels { .. }
                        | HostCommand::SetLabel { .. }
                        | HostCommand::SetMedia { .. }
                        | HostCommand::SetBackgroundColor(_)
                ) {
                    marked_dirty = true;
                }
                ctx.push(cmd);
            }
            if marked_dirty {
                *self.dirty.lock().unwrap() = true;
                self.frame_cache.lock().unwrap().clear();
            }
        }
    }

    fn blit_argb32(
        cr: &cairo::Context,
        target_w: f64,
        target_h: f64,
        width: i32,
        height: i32,
        bytes: &[u8],
    ) -> bool {
        let expected = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        if bytes.len() != expected || width <= 0 || height <= 0 {
            return false;
        }
        let stride = width * 4;
        if let Ok(surf) = cairo::ImageSurface::create_for_data(
            bytes.to_vec(),
            cairo::Format::ARgb32,
            width,
            height,
            stride,
        ) {
            let _ = cr.save();
            if (target_w - width as f64).abs() > 0.01 || (target_h - height as f64).abs() > 0.01 {
                cr.scale(target_w / width as f64, target_h / height as f64);
            }
            let _ = cr.set_source_surface(&surf, 0.0, 0.0);
            let _ = cr.paint();
            let _ = cr.restore();
            return true;
        }
        false
    }
}

impl BallistaAction for ExternalCoreAction {
    fn on_load(&mut self, ctx: &mut ActionContext) {
        *self.dirty.lock().unwrap() = true;
        self.frame_cache.lock().unwrap().clear();
        self.dispatch(ctx, CoreSlotEvent::Load);
    }

    fn on_key_down(&mut self, ctx: &mut ActionContext) {
        self.dispatch(ctx, CoreSlotEvent::KeyDown);
    }

    fn on_key_up(&mut self, ctx: &mut ActionContext) {
        self.dispatch(ctx, CoreSlotEvent::KeyUp);
    }

    fn on_dial_rotate(&mut self, ctx: &mut ActionContext, delta: i32) {
        self.dispatch(ctx, CoreSlotEvent::DialRotate { delta });
    }

    fn on_dial_press(&mut self, ctx: &mut ActionContext) {
        self.dispatch(ctx, CoreSlotEvent::DialPress);
    }

    fn on_dial_release(&mut self, ctx: &mut ActionContext) {
        self.dispatch(ctx, CoreSlotEvent::DialRelease);
    }

    fn on_touch_tap(&mut self, ctx: &mut ActionContext, norm_x: f64, norm_y: f64) {
        self.dispatch(ctx, CoreSlotEvent::TouchTap { norm_x, norm_y });
    }

    fn on_touch_strip_dial_rotate(
        &mut self,
        ctx: &mut ActionContext,
        dial_index: usize,
        delta: i32,
    ) {
        self.dispatch(
            ctx,
            CoreSlotEvent::TouchStripDialRotate { dial_index, delta },
        );
    }

    fn on_touch_strip_dial_press(
        &mut self,
        ctx: &mut ActionContext,
        dial_index: usize,
        is_down: bool,
    ) {
        self.dispatch(
            ctx,
            CoreSlotEvent::TouchStripDialPress {
                dial_index,
                is_down,
            },
        );
    }

    fn on_touch_strip_swipe(&mut self, ctx: &mut ActionContext, is_right: bool) {
        self.dispatch(ctx, CoreSlotEvent::TouchStripSwipe { is_right });
    }

    fn tick_interval(&self) -> Option<Duration> {
        self.tick_interval
    }

    fn on_tick(&mut self, ctx: &mut ActionContext) {
        self.dispatch(ctx, CoreSlotEvent::Tick);
    }

    fn config_rows(&self, ctx: &ConfigContext) -> Vec<BridgeConfigRow> {
        let req = CoreRpcRequest::ConfigRows {
            slot_id: self.slot_id,
            settings: ctx.settings.clone(),
            ctx: Self::deck_ctx_from_config(ctx),
        };
        if let Ok(CoreRpcResponse::ConfigRows { rows }) = self.client.call(&req) {
            rows
        } else {
            Vec::new()
        }
    }

    fn on_config_changed(&mut self, ctx: &mut ActionContext, row_idx: usize, change: ConfigChange) {
        self.dispatch(ctx, CoreSlotEvent::ConfigChanged { row_idx, change });
    }

    fn on_button_clicked(&mut self, ctx: &mut ActionContext, row_idx: usize) {
        self.dispatch(ctx, CoreSlotEvent::ButtonClicked { row_idx });
    }

    fn render_visual(&self, cr: &cairo::Context, w: f64, h: f64) -> bool {
        let surf = if w > h * 1.35 {
            SlotSurface::Dial
        } else {
            SlotSurface::Key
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
        let iw = (w.round() as i32).clamp(16, 1600);
        let ih = (h.round() as i32).clamp(16, 1600);
        let cache_key = (iw, ih, surface);

        let is_dirty = *self.dirty.lock().unwrap();
        if !is_dirty {
            if let Some((painted, bytes_opt)) = self.frame_cache.lock().unwrap().get(&cache_key) {
                if !*painted {
                    return false;
                }
                if let Some(bytes) = bytes_opt {
                    return Self::blit_argb32(cr, w, h, iw, ih, bytes);
                }
            }
        }

        let req = CoreRpcRequest::Render {
            slot_id: self.slot_id,
            width: iw,
            height: ih,
            surface,
        };
        if let Ok(CoreRpcResponse::Rendered {
            painted,
            width,
            height,
            argb32_b64,
        }) = self.client.call(&req)
        {
            *self.dirty.lock().unwrap() = false;
            if !painted {
                self.frame_cache
                    .lock()
                    .unwrap()
                    .insert(cache_key, (false, None));
                return false;
            }
            if let Some(bytes) = decode_b64(&argb32_b64) {
                let ok = Self::blit_argb32(cr, w, h, width, height, &bytes);
                self.frame_cache
                    .lock()
                    .unwrap()
                    .insert((width, height, surface), (true, Some(bytes)));
                return ok;
            }
        }
        false
    }
}

pub fn decode_b64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_b64_and_core_binary_resolution_work() {
        assert_eq!(decode_b64("SGVsbG8=").as_deref(), Some(b"Hello".as_slice()));
        assert_eq!(decode_b64("").as_deref(), Some(b"".as_slice()));

        let stamp = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("ballista_core_resolve_{stamp}"));
        let arch = format!("linux-{}", std::env::consts::ARCH);
        let pkg = root.join(BALLISTA_CORE_MARKET_ID);
        let bin_dir = pkg.join("bin").join(&arch);
        std::fs::create_dir_all(&bin_dir).unwrap();
        let bin_file = bin_dir.join("ballista-core");
        std::fs::write(&bin_file, b"fake-elf").unwrap();
        std::fs::write(
            pkg.join("manifest.json"),
            format!(
                r#"{{
                    "id": "{BALLISTA_CORE_MARKET_ID}",
                    "version": "1.2.3",
                    "entrypoint": {{ "{arch}": "bin/{arch}/ballista-core" }}
                }}"#
            ),
        )
        .unwrap();

        let resolved = resolve_core_binary_in(&root).expect("should detect core binary");
        assert_eq!(resolved.version, "1.2.3");
        assert_eq!(resolved.path, bin_file);
        assert_eq!(resolved.len, 8);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rpc_protocol_roundtrips_with_sibling_ballista_core_binary_when_present() {
        let bin = PathBuf::from("../Ballista-Core/target/release/ballista-core");
        if !bin.is_file() {
            // Skip live spawn in standalone CI where sibling repo isn't built
            return;
        }
        let meta = std::fs::metadata(&bin).unwrap();
        let stamp = CoreBinaryStamp {
            path: bin,
            version: "1.0.0".into(),
            len: meta.len(),
            mtime_ns: 0,
        };
        let ext = ExternalCorePlugin::launch(stamp).expect("ExternalCorePlugin launch");
        let actions = ext.actions();
        let visible_count = actions.iter().filter(|a| a.show_in_sidebar).count();
        assert_eq!(visible_count, 14);
        assert!(actions.iter().any(|a| a.id == "ballista.key_lights"));

        let mut act = ext
            .create_action("ballista.key_lights")
            .expect("create key_lights via RPC");
        let mut settings = HashMap::new();
        let profiles = vec!["Default".to_string()];
        {
            let mut ctx = ActionContext::new("dial_0", &mut settings, &profiles, "Default", 0, 1, 80);
            act.on_load(&mut ctx);
            act.on_dial_rotate(&mut ctx, 1);
        }
        let cfg = ConfigContext {
            slot: "dial_0",
            surface: SlotSurface::Dial,
            settings: &settings,
            available_profiles: &profiles,
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 1,
            current_brightness: 80,
            device_key: "TEST",
            available_decks: &[],
        };
        assert!(!act.config_rows(&cfg).is_empty());

        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 100).unwrap();
        let cr = cairo::Context::new(&surf).unwrap();
        assert!(act.render_visual_for_surface(&cr, 200.0, 100.0, SlotSurface::Dial));
        // Second call hits the frame cache cleanly
        assert!(act.render_visual_for_surface(&cr, 200.0, 100.0, SlotSurface::Dial));
    }
}
