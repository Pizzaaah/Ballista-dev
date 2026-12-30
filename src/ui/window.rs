use super::asset_picker::{open_icon_picker_dialog, open_wallpaper_picker_dialog};
use super::canvas::{
    Canvas, PageContextCommand, PageContextMenuInfo, SlotContextCommand, SlotContextMenuInfo,
};
use super::dock::{DockManager, DockPanelId};
use super::header::Header;
use super::inspector::{rgba_to_hex, InspectorTarget, PropertyInspector};
use super::settings::{create_settings_window, SmartProfilesSettingsContext};
use super::sidebar::Sidebar;
use super::store::{
    check_cached_plugin_updates, create_store_window_at_category, refresh_plugin_updates_async,
};
use crate::core::{
    ConnectedDevice, FocusEvent, FocusMonitor, FocusedWindow, HardwareEvent, HardwareManager,
    InstalledApp, PluginManager, PowerEvent, PowerMonitor, TrayCommand, TrayController,
};
use crate::models::{
    action_display_label, action_folder_id, is_self_ballista_window,
    match_smart_profile_for_window, normalize_app_token, resolve_default_profile_id, CloseBehavior,
    DeviceKind, KeyAction, KeyAppearance, PageClipboardEntry, Profile, ProfileStore,
    SlotClipboardEntry, TextVerticalAlign, WindowState,
};
use crate::native_sdk::{
    BrightnessOp, ConfigChange, HostCommand, LabelPos, MultiActionStep, NativePluginHost, PageNav,
};
use adw::prelude::*;
use adw::{ApplicationWindow, ToolbarView};
use gtk::gdk::RGBA;
use gtk::Orientation;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

type NativeCommandDispatcher =
    Rc<dyn Fn(String, String, Vec<HostCommand>, Option<HashMap<String, serde_json::Value>>)>;

#[derive(Clone, Default)]
struct VirtualStepVisual {
    /// Per-state cached media `(media_path, icon_scale)` for multi-state plugins (e.g. 0=Unmuted, 1=Muted)
    state_media: HashMap<usize, (Option<String>, Option<u32>)>,
    /// Fallback single-state media when a plugin emits `SetMedia` with `state: None`
    default_media: Option<(Option<String>, Option<u32>)>,
    /// Live active state reported by `BridgeEvent::SetState` (defaults to 0)
    current_state: usize,
    bg_color: Option<String>,
    live_frame: Option<(std::sync::Arc<Vec<u8>>, u32, u32)>,
}

impl VirtualStepVisual {
    fn active_media(&self) -> (Option<String>, Option<u32>) {
        if let Some(m) = self.state_media.get(&self.current_state) {
            return m.clone();
        }
        if let Some(ref m) = self.default_media {
            return m.clone();
        }
        if let Some(m) = self.state_media.get(&0) {
            return m.clone();
        }
        (None, None)
    }
}

struct ActiveSlotTransition {
    dkey: String,
    base_slot: String,
    kind: crate::core::animation::TransitionKind,
    start: std::time::Instant,
    duration_ms: u32,
    width: u32,
    height: u32,
    prev_rgba: std::sync::Arc<Vec<u8>>,
    next_rgba: std::sync::Arc<Vec<u8>>,
    action_uuid: String,
    slot_appearance: KeyAppearance,
    last_hw_push: Option<std::time::Instant>,
    finalize_media_sync: bool,
}

thread_local! {
    /// Tracks the last rendered `(icon_path, icon_scale, file_content_stamp)` per scoped bridge slot
    /// (`"{device_key}::{slot}"`) so unchanged `SetMedia` echoes on page switches become true no-ops,
    /// while atomic in-place card rewrites (new mtime/size/inode) still trigger immediate redraws.
    static BRIDGE_MEDIA_STAMPS: RefCell<HashMap<String, (Option<String>, u32, Option<(u128, u64, u64)>)>> =
        RefCell::new(HashMap::new());
    /// Caches the latest visual output (`SetMedia`, `SetBackgroundColor`, and live `DecodedFrame`)
    /// per virtual Multi-Action bridge slot (`"{device_key}::ma_{parent_slot}_{step_id}"`) so toggling
    /// "Use Action Icon" mirrors static, animated `.gif`/`.webp`/`.apng`, and live-frame plugin icons immediately.
    static MULTI_VIRTUAL_VISUALS: RefCell<HashMap<String, VirtualStepVisual>> =
        RefCell::new(HashMap::new());
    /// Latest full-slot RGBA8888 frame per scoped bridge slot (`"{device_key}::{base_slot}"`),
    /// used as the starting frame for host-driven `set_frame` and `set_media` transitions.
    static LAST_SLOT_RGBA: RefCell<HashMap<String, (std::sync::Arc<Vec<u8>>, u32, u32)>> =
        RefCell::new(HashMap::new());
    /// Active host-driven slot transitions driven at 60 FPS on Studio Canvas and ~30 FPS on hardware.
    static ACTIVE_SLOT_TRANSITIONS: RefCell<HashMap<String, ActiveSlotTransition>> =
        RefCell::new(HashMap::new());
    /// Latest resting live RGBA8888 frame per scoped bridge slot (`"{device_key}::{base_slot}"`)
    /// captured while the Ballista window is hidden/minimized, tagged with the exact `action_uuid`
    /// that produced it so stale frames from a previous page can never overwrite a different action.
    static HIDDEN_LIVE_FRAMES: RefCell<HashMap<String, (String, std::sync::Arc<Vec<u8>>, u32, u32)>> =
        RefCell::new(HashMap::new());
}

fn stash_hidden_live_frame(
    device_key: &str,
    base_slot: &str,
    action_uuid: String,
    rgba: std::sync::Arc<Vec<u8>>,
    width: u32,
    height: u32,
) {
    let key = scoped_bridge_slot(device_key, base_slot);
    HIDDEN_LIVE_FRAMES.with(|m| {
        m.borrow_mut().insert(key, (action_uuid, rgba, width, height));
    });
}

fn clear_device_hidden_live_frames(device_key: &str) {
    let prefix = format!("{device_key}::");
    HIDDEN_LIVE_FRAMES.with(|m| {
        m.borrow_mut().retain(|k, _| !k.starts_with(&prefix));
    });
}

fn drain_device_hidden_live_frames(
    device_key: &str,
) -> Vec<(String, String, std::sync::Arc<Vec<u8>>, u32, u32)> {
    let prefix = format!("{device_key}::");
    let mut out = Vec::new();
    HIDDEN_LIVE_FRAMES.with(|m| {
        let mut map = m.borrow_mut();
        let keys: Vec<String> = map
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in keys {
            if let Some((uuid, rgba, w, h)) = map.remove(&k) {
                if let Some(base_slot) = k.strip_prefix(&prefix) {
                    out.push((base_slot.to_string(), uuid, rgba, w, h));
                }
            }
        }
    });
    out
}

fn clear_slot_transition(scoped_slot: &str) {
    ACTIVE_SLOT_TRANSITIONS.with(|m| {
        m.borrow_mut().remove(scoped_slot);
    });
    LAST_SLOT_RGBA.with(|m| {
        m.borrow_mut().remove(scoped_slot);
    });
    HIDDEN_LIVE_FRAMES.with(|m| {
        m.borrow_mut().remove(scoped_slot);
    });
}

fn clear_device_slot_transitions(device_key: &str) {
    let prefix = format!("{device_key}::");
    ACTIVE_SLOT_TRANSITIONS.with(|m| {
        m.borrow_mut().retain(|k, _| !k.starts_with(&prefix));
    });
    LAST_SLOT_RGBA.with(|m| {
        m.borrow_mut().retain(|k, _| !k.starts_with(&prefix));
    });
}

fn clear_all_slot_transitions() {
    ACTIVE_SLOT_TRANSITIONS.with(|m| m.borrow_mut().clear());
}

// Holds graceful exit callbacks so the updater modal can cleanly shut down or restart Ballista.
thread_local! {
    static RESTART_QUIT_CB: RefCell<Option<Rc<dyn Fn()>>> = RefCell::new(None);
}

/// Request a graceful Ballista shutdown for immediate restart handoff
/// (keeps Stream Deck branding smoothly lit during the brief transition to the new binary).
pub fn request_restart_quit() {
    RESTART_QUIT_CB.with(|cell| {
        if let Some(ref f) = *cell.borrow() {
            f();
        }
    });
}

/// Owns the application window and keeps top-level controllers (tray, power monitor, UI panels)
/// alive for the full lifetime of the GTK application.
#[allow(dead_code)]
pub struct MainWindow {
    pub window: ApplicationWindow,
    pub header: Header,
    pub canvas: Rc<Canvas>,
    pub inspector: Rc<PropertyInspector>,
    pub sidebar: Rc<Sidebar>,
    pub dock_manager: Rc<DockManager>,
    pub profile: Rc<RefCell<Profile>>,
    pub profiles: Rc<RefCell<Vec<Profile>>>,
    pub active_profile_id: Rc<RefCell<String>>,
    pub plugin_manager: Rc<RefCell<PluginManager>>,
    pub native_host: NativePluginHost,
    pub hardware_manager: Rc<RefCell<HardwareManager>>,
    pub connected_devices: Rc<RefCell<Vec<ConnectedDevice>>>,
    pub active_device_idx: Rc<RefCell<usize>>,
    pub tray: Rc<RefCell<TrayController>>,
    pub power_monitor: Rc<RefCell<Option<Rc<PowerMonitor>>>>,
    pub focus_monitor: Rc<RefCell<Option<Rc<FocusMonitor>>>>,
}

impl MainWindow {
    pub fn new(
        app: &adw::Application,
        hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>>,
    ) -> Self {
        let boot_t0 = std::time::Instant::now();

        // Phase 1 — Instant Hardware Boot:
        // Initialize Native Rust Plugin Host FIRST (<1ms) so saved built-in Ballista actions
        // (Clock, System Metrics, Media, Folder, Launcher, etc.) render immediately on hardware boot!
        let state = WindowState::load_cached();

        let profile_store = ProfileStore::load_or_default();
        let native_host = NativePluginHost::new();
        native_host.register_core_plugin();

        let hardware_manager = Rc::new(RefCell::new(HardwareManager::new()));
        hardware_manager.borrow().set_native_host(native_host.clone());
        let devices = hardware_manager.borrow().scan_devices();

        let initially_locked = PowerMonitor::query_screen_locked_now();
        {
            let boot_dev_infos: Vec<crate::native_sdk::DeckDeviceInfo> = {
                let mut model_counts: HashMap<String, usize> = HashMap::new();
                for d in &devices {
                    *model_counts.entry(d.name.clone()).or_insert(0) += 1;
                }
                let mut model_indices: HashMap<String, usize> = HashMap::new();
                devices
                    .iter()
                    .map(|d| {
                        let skey = d.stable_key();
                        let count = *model_counts.get(&d.name).unwrap_or(&1);
                        let display_name = if count > 1 {
                            let idx = model_indices.entry(d.name.clone()).or_insert(0);
                            *idx += 1;
                            format!("{} #{}", d.name, idx)
                        } else {
                            d.name.clone()
                        };
                        let prof = profile_store.active_profile_for(&skey, d.kind);
                        let page_names = (0..prof.pages.len().max(1))
                            .map(|i| prof.page_display_name(i))
                            .collect();
                        let (grid_rows, grid_cols) = d.kind.grid_dimensions();
                        crate::native_sdk::DeckDeviceInfo {
                            device_key: skey,
                            display_name,
                            page_names,
                            has_touchscreen: d.kind.has_touchscreen(),
                            grid_rows,
                            grid_cols,
                        }
                    })
                    .collect()
            };
            native_host.set_available_decks(boot_dev_infos);
        }
        let boot_targets: Vec<_> = devices
            .iter()
            .map(|d| {
                let skey = d.stable_key();
                let prof = profile_store.active_profile_for(&skey, d.kind);
                let bright = state.brightness_for(&skey);
                let p_names: Vec<String> = profile_store
                    .profiles
                    .iter()
                    .filter(|p| p.device_kind == d.kind)
                    .map(|p| p.name.clone())
                    .collect();
                native_host.set_deck_state(
                    &skey,
                    p_names,
                    prof.name.clone(),
                    prof.current_page_idx,
                    prof.pages.len(),
                    bright,
                );
                if let Some(pg) = prof.current_page() {
                    let _ = native_host.sync_page(&skey, pg);
                }
                (d.dev_path.clone(), skey, d.kind, prof, bright)
            })
            .collect();
        if !boot_targets.is_empty() {
            if initially_locked {
                let lock_targets: Vec<_> = boot_targets
                    .iter()
                    .map(|(p, _, kind, _, bright)| (p.clone(), *kind, *bright))
                    .collect();
                hardware_manager
                    .borrow()
                    .fade_to_branding_all_async(lock_targets, false);
            } else {
                hardware_manager.borrow().sync_all_devices_async(boot_targets);
            }
        }
        tracing::info!(
            "Phase-1 boot hardware dispatch queued for {} device(s) (locked={initially_locked}) in {:?}",
            devices.len(),
            boot_t0.elapsed()
        );

        let profiles = Rc::new(RefCell::new(profile_store.profiles));
        let active_by_device = Rc::new(RefCell::new(profile_store.active_by_device));
        let connected_devices = Rc::new(RefCell::new(devices));
        let active_device_idx = Rc::new(RefCell::new(0));

        // Phase 2 — Non-blocking Python StreamController bridge & plugin discovery
        let plugin_manager = Rc::new(RefCell::new(PluginManager::new()));
        native_host.sync_external_editable_labels(
            plugin_manager.borrow().external_editable_labels_snapshot(),
        );

        let initial_dev = connected_devices.borrow().first().cloned();
        let initial_kind = initial_dev
            .as_ref()
            .map(|d| d.kind)
            .unwrap_or(DeviceKind::StreamDeckMK2);
        let initial_dev_key = initial_dev
            .as_ref()
            .map(|d| d.stable_key())
            .unwrap_or_else(|| format!("{initial_kind:?}"));

        let initial_p = {
            let store_view = ProfileStore {
                profiles: profiles.borrow().clone(),
                active_by_device: active_by_device.borrow().clone(),
            };
            store_view.active_profile_for(&initial_dev_key, initial_kind)
        };
        let active_profile_id = Rc::new(RefCell::new(initial_p.id.clone()));
        let profile = Rc::new(RefCell::new(initial_p));

        let window = ApplicationWindow::builder()
            .application(app)
            .title("Ballista - Elgato Controller")
            .default_width(state.window_width)
            .default_height(state.window_height)
            .build();

        window.add_css_class("ballista-main");

        let toolbar_view = ToolbarView::new();

        // 2. Header
        let header = Header::new();
        header.populate_devices(&connected_devices.borrow());
        toolbar_view.add_top_bar(&header.header_bar);

        // 3. Canvas, Inspector & Sidebar managed by the OBS-style DockManager
        let canvas = Rc::new(Canvas::new(initial_kind));
        canvas.set_native_host(native_host.clone());
        canvas.set_active_device_key(&initial_dev_key);

        let inspector = Rc::new(PropertyInspector::new());
        inspector.set_active_device_key(&initial_dev_key);
        {
            let can_prev = canvas.clone();
            inspector.set_live_texture_lookup(move |slot| can_prev.get_live_slot_texture(slot));
        }
        let active_plugin_settings: super::plugin_settings::ActivePluginSettingsRegistry =
            Rc::new(RefCell::new(None));
        let active_step_settings: super::plugin_settings::ActivePluginSettingsRegistry =
            Rc::new(RefCell::new(None));
        let win_plugin_settings = window.clone();
        let insp_plugin_root = inspector.container.clone();
        let pm_plugin_settings = plugin_manager.clone();
        let active_ps_cb = active_plugin_settings.clone();
        let open_plugin_settings: Rc<dyn Fn(String, String)> = Rc::new(move |pid, pname| {
            let parent_win: gtk::Window = insp_plugin_root
                .root()
                .and_downcast::<gtk::Window>()
                .unwrap_or_else(|| win_plugin_settings.clone().upcast());
            super::plugin_settings::open_plugin_settings_dialog(
                &parent_win,
                &pid,
                &pname,
                pm_plugin_settings.clone(),
                active_ps_cb.clone(),
            );
        });
        let open_ps_insp = open_plugin_settings.clone();
        *inspector.on_open_plugin_settings.borrow_mut() = Some(std::boxed::Box::new(move |pid, pname| {
            open_ps_insp(pid, pname);
        }));
        inspector.set_native_host(native_host.clone());

        // Sidebar — shares active drag capabilities with Canvas for real-time drop exclusivity
        let mut sidebar_inner = Sidebar::new();
        sidebar_inner.set_drag_caps_cell(canvas.active_drag_caps.clone());
        let sidebar = Rc::new(sidebar_inner);

        let dock_manager = DockManager::new(
            app,
            &window,
            canvas.clone(),
            inspector.clone(),
            sidebar.clone(),
            profile.clone(),
            &state,
        );
        dock_manager.attach_docks_context_menu(&header.header_bar);

        {
            let dm_w = dock_manager.clone();
            window.connect_default_width_notify(move |_| {
                dm_w.on_main_window_size_changed();
            });
            let dm_h = dock_manager.clone();
            window.connect_default_height_notify(move |_| {
                dm_h.on_main_window_size_changed();
            });
            let dm_max = dock_manager.clone();
            window.connect_maximized_notify(move |_| {
                let dm_idle = dm_max.clone();
                glib::idle_add_local_once(move || {
                    dm_idle.on_main_window_size_changed();
                });
            });
        }

        // Unified Atomic Profile Persistence Helper (syncs active profile back into `profiles` & writes profiles.json)
        let persist_profiles: Rc<dyn Fn()> = {
            let p_cur = profile.clone();
            let profs = profiles.clone();
            let act_map = active_by_device.clone();
            let devs = connected_devices.clone();
            let act_idx = active_device_idx.clone();
            Rc::new(move || {
                let current_p = p_cur.borrow().clone();
                {
                    let mut list = profs.borrow_mut();
                    if let Some(slot) = list.iter_mut().find(|p| p.id == current_p.id) {
                        *slot = current_p.clone();
                    } else {
                        list.push(current_p.clone());
                    }
                }
                {
                    let d_lock = devs.borrow();
                    if let Some(dev) = d_lock.get(*act_idx.borrow()) {
                        act_map
                            .borrow_mut()
                            .insert(dev.stable_key(), current_p.id.clone());
                    }
                }
                ProfileStore::save_profiles_async(&profs.borrow(), &act_map.borrow());
            })
        };

        // Native Linux StatusNotifierItem System Tray (GNOME/KDE/Waybar/Hyprland/XFCE)
        let (tray_tx, tray_rx) = async_channel::unbounded::<TrayCommand>();
        let initial_tray_names: Vec<String> = connected_devices
            .borrow()
            .iter()
            .map(|d| d.name.clone())
            .collect();
        let tray = Rc::new(RefCell::new(TrayController::start(
            tray_tx,
            initial_tray_names,
        )));

        // Full Graceful Quit Helper (triggered by Tray "Quit Ballista", Ctrl+Q, Close Dialog "Quit",
        // or SIGTERM/SIGINT on logout/service stop)
        let power_monitor_cell: Rc<RefCell<Option<Rc<PowerMonitor>>>> = Rc::new(RefCell::new(None));
        let focus_monitor_cell: Rc<RefCell<Option<Rc<FocusMonitor>>>> = Rc::new(RefCell::new(None));
        let smart_profiles_status_hook: Rc<RefCell<Option<Rc<dyn Fn()>>>> =
            Rc::new(RefCell::new(None));
        let sync_smart_profiles_runtime_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> =
            Rc::new(RefCell::new(None));
        let reeval_smart_focus_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> =
            Rc::new(RefCell::new(None));
        let startup_wm_classes: Rc<RefCell<HashMap<String, String>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let manual_override_by_device: Rc<RefCell<HashMap<String, String>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let last_external_focused_window: Rc<RefCell<Option<FocusedWindow>>> =
            Rc::new(RefCell::new(None));
        let syncing_profile_dropdown = Rc::new(Cell::new(false));
        let smart_debounce_timer: Rc<RefCell<Option<glib::SourceId>>> =
            Rc::new(RefCell::new(None));
        let usb_hotplug_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let settings_refresh_hook: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let is_quitting = Rc::new(Cell::new(false));
        let shutdown_transition_done = Rc::new(Cell::new(false));
        let perform_graceful_exit: Rc<dyn Fn(bool, bool)> = {
            let quitting = is_quitting.clone();
            let shut_done = shutdown_transition_done.clone();
            let dm_q = dock_manager.clone();
            let pm_q = plugin_manager.clone();
            let hw_q = hardware_manager.clone();
            let tray_q = tray.clone();
            let power_q = power_monitor_cell.clone();
            let focus_q = focus_monitor_cell.clone();
            let debounce_q = smart_debounce_timer.clone();
            let hotplug_stop_q = usb_hotplug_stop.clone();
            let persist_q = persist_profiles.clone();
            let hold_q = hold_guard.clone();
            let app_q = app.clone();
            Rc::new(move |fade_to_zero_after_hold: bool, call_app_quit: bool| {
                if quitting.replace(true) {
                    return;
                }
                tracing::info!(
                    "Shutting down Ballista cleanly (fade_to_zero={fade_to_zero_after_hold})..."
                );
                hotplug_stop_q.store(true, std::sync::atomic::Ordering::SeqCst);
                if let Some(id) = debounce_q.borrow_mut().take() {
                    id.remove();
                }
                if let Some(fm) = focus_q.borrow_mut().take() {
                    if fm.status().is_active() {
                        fm.set_gnome_quick_toggle_state(false, "Offline");
                    }
                    drop(fm);
                }
                let mut s = WindowState::load_cached();
                dm_q.snapshot_into_window_state(&mut s);
                dm_q.prepare_for_quit();
                s.save();
                WindowState::flush_pending_save();
                persist_q();
                ProfileStore::flush_async_saves();
                if !shut_done.replace(true) {
                    hw_q.borrow().prepare_for_shutdown(fade_to_zero_after_hold);
                } else {
                    hw_q.borrow().shutdown();
                }
                if let Some(ref pm) = *power_q.borrow() {
                    pm.shutdown();
                }
                tray_q.borrow().shutdown();
                pm_q.borrow().bridge.shutdown();
                *hold_q.borrow_mut() = None;
                if call_app_quit {
                    app_q.quit();
                }
            })
        };
        let perform_full_quit: Rc<dyn Fn()> = {
            let exit_cb = perform_graceful_exit.clone();
            Rc::new(move || exit_cb(true, true))
        };
        let perform_restart_quit: Rc<dyn Fn()> = {
            let exit_cb = perform_graceful_exit.clone();
            Rc::new(move || exit_cb(false, true))
        };
        // Expose restart callback so the enclosed updater modal can cleanly restart Ballista.
        RESTART_QUIT_CB.with(|cell| {
            cell.borrow_mut().replace(perform_restart_quit);
        });

        // Handle desktop session logout cleanly when GTK4's xdg-desktop-portal Inhibit monitor
        // receives StateChanged(ENDING) and calls g_application_quit(app) directly (which exits
        // before systemd sends SIGTERM to ballista.service). Leaves Ballista branding lit for GDM.
        {
            let exit_shutdown = perform_graceful_exit.clone();
            let quitting_shutdown = is_quitting.clone();
            app.connect_shutdown(move |_| {
                if !quitting_shutdown.get() {
                    tracing::info!(
                        "Application shutting down (desktop session ended) — running graceful Ballista branding exit"
                    );
                    exit_shutdown(false, false);
                }
            });
        }

        // Defense-in-depth for non-portal Wayland/X11 compositors: if the display server closes
        // before SIGTERM arrives, fade into Ballista branding for the login screen immediately.
        if let Some(display) = gtk::gdk::Display::default() {
            let exit_disp = perform_graceful_exit.clone();
            let quitting_disp = is_quitting.clone();
            display.connect_closed(move |_, is_error| {
                if !quitting_disp.get() {
                    tracing::info!(
                        "Display server connection closed (is_error={is_error}) — running graceful Ballista branding exit"
                    );
                    exit_disp(false, true);
                }
            });
        }

        // Handle SIGTERM / SIGHUP / SIGINT cleanly with ZERO idle polling (async-signal-safe self-pipe -> async_channel):
        // - If PrepareForShutdown already ran Option A (fade -> logo -> 0%), exit immediately.
        // - Otherwise (e.g. desktop logout to GDM or service restart), fade into Ballista branding
        //   and keep it lit for the GDM login screen before closing USB handles.
        {
            use std::sync::atomic::{AtomicI32, Ordering};
            static SIG_PIPE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

            extern "C" fn handle_exit_signal(sig: libc::c_int) {
                let fd = SIG_PIPE_WRITE_FD.load(Ordering::Relaxed);
                if fd >= 0 {
                    let byte: u8 = match sig {
                        libc::SIGINT => b'I',
                        libc::SIGHUP => b'H',
                        _ => b'T',
                    };
                    unsafe {
                        let _ = libc::write(fd, &byte as *const u8 as *const libc::c_void, 1);
                    }
                }
            }

            let mut fds = [-1i32; 2];
            if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } == 0 {
                let read_fd = fds[0];
                let write_fd = fds[1];
                unsafe {
                    let flags = libc::fcntl(write_fd, libc::F_GETFL);
                    if flags >= 0 {
                        libc::fcntl(write_fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                    }
                    SIG_PIPE_WRITE_FD.store(write_fd, Ordering::SeqCst);
                    let mut sa: libc::sigaction = std::mem::zeroed();
                    sa.sa_sigaction = handle_exit_signal as *const () as usize;
                    sa.sa_flags = libc::SA_RESTART;
                    libc::sigemptyset(&mut sa.sa_mask);
                    libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
                    libc::sigaction(libc::SIGHUP, &sa, std::ptr::null_mut());
                    libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
                }

                let (sig_tx, sig_rx) = async_channel::bounded::<u8>(2);
                std::thread::Builder::new()
                    .name("ballista-signal-wait".into())
                    .spawn(move || {
                        let mut byte = 0u8;
                        loop {
                            let n = unsafe {
                                libc::read(read_fd, &mut byte as *mut u8 as *mut libc::c_void, 1)
                            };
                            if n == 1 {
                                let _ = sig_tx.send_blocking(byte);
                                break;
                            } else if n == 0 {
                                break;
                            } else {
                                let err = std::io::Error::last_os_error();
                                if err.kind() == std::io::ErrorKind::Interrupted {
                                    continue;
                                }
                                break;
                            }
                        }
                        unsafe {
                            libc::close(read_fd);
                        }
                    })
                    .ok();

                let exit_sig = perform_graceful_exit.clone();
                glib::spawn_future_local(async move {
                    if let Ok(code) = sig_rx.recv().await {
                        match code {
                            b'I' => {
                                tracing::info!(
                                    "Received SIGINT — running graceful Ballista branding exit"
                                );
                                exit_sig(true, true);
                            }
                            b'H' => {
                                tracing::info!(
                                    "Received SIGHUP — running graceful Ballista branding exit"
                                );
                                exit_sig(false, true);
                            }
                            _ => {
                                tracing::info!(
                                    "Received SIGTERM — running graceful Ballista branding exit"
                                );
                                exit_sig(false, true);
                            }
                        }
                    }
                });
            }
        }

        // Register application keyboard shortcuts (Ctrl+Q Quit, Ctrl+F Search Actions, Ctrl+, Preferences)
        {
            let quit_action = gio::SimpleAction::new("quit", None);
            let quit_cb = perform_full_quit.clone();
            quit_action.connect_activate(move |_, _| {
                quit_cb();
            });
            app.add_action(&quit_action);
            app.set_accels_for_action("app.quit", &["<Primary>q"]);

            let search_action = gio::SimpleAction::new("focus-search", None);
            let dm_search = dock_manager.clone();
            search_action.connect_activate(move |_, _| {
                dm_search.focus_sidebar_search();
            });
            app.add_action(&search_action);
            app.set_accels_for_action("app.focus-search", &["<Primary>f"]);

            let toggle_sidebar_action = gio::SimpleAction::new("toggle-sidebar", None);
            let dm_sb_accel = dock_manager.clone();
            toggle_sidebar_action.connect_activate(move |_, _| {
                let next = !dm_sb_accel.panel_hidden(DockPanelId::Sidebar);
                dm_sb_accel.set_panel_hidden(DockPanelId::Sidebar, next);
            });
            app.add_action(&toggle_sidebar_action);
            app.set_accels_for_action("app.toggle-sidebar", &["<Primary>backslash", "F9"]);

            let toggle_inspector_action = gio::SimpleAction::new("toggle-inspector", None);
            let dm_insp_accel = dock_manager.clone();
            toggle_inspector_action.connect_activate(move |_, _| {
                let next = !dm_insp_accel.panel_hidden(DockPanelId::Inspector);
                dm_insp_accel.set_panel_hidden(DockPanelId::Inspector, next);
            });
            app.add_action(&toggle_inspector_action);
            app.set_accels_for_action(
                "app.toggle-inspector",
                &["<Primary><Shift>backslash", "<Primary>j"],
            );

            let prefs_action = gio::SimpleAction::new("preferences", None);
            let prefs_btn = header.settings_button.clone();
            prefs_action.connect_activate(move |_, _| {
                prefs_btn.emit_clicked();
            });
            app.add_action(&prefs_action);
            app.set_accels_for_action("app.preferences", &["<Primary>comma"]);

            // Escape inside sidebar search clears the filter
            let esc_ctrl = gtk::EventControllerKey::new();
            let search_esc = sidebar.search_entry.clone();
            esc_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == gtk::gdk::Key::Escape && !search_esc.text().is_empty() {
                    search_esc.set_text("");
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            sidebar.search_entry.add_controller(esc_ctrl);
        }

        // Window Close Request: Ask / Minimize to Tray / Quit cleanly
        let win_close = window.clone();
        let dm_close = dock_manager.clone();
        let persist_close = persist_profiles.clone();
        let quit_close = perform_full_quit.clone();
        let is_quitting_close = is_quitting.clone();
        window.connect_close_request(move |_| {
            if is_quitting_close.get() {
                return glib::Propagation::Proceed;
            }
            let mut st = WindowState::load_cached();
            dm_close.snapshot_into_window_state(&mut st);
            st.save();
            persist_close();
            ProfileStore::flush_async_saves();

            match st.close_behavior {
                CloseBehavior::MinimizeToTray => {
                    dm_close.set_floating_windows_visible(false);
                    win_close.set_visible(false);
                    glib::Propagation::Stop
                }
                CloseBehavior::Quit => {
                    quit_close();
                    glib::Propagation::Proceed
                }
                CloseBehavior::Ask => {
                    let remember_cb = gtk::CheckButton::with_label("Remember my choice");
                    remember_cb.set_active(true);
                    remember_cb.set_halign(gtk::Align::Center);
                    remember_cb.set_margin_top(6);

                    let dialog = adw::AlertDialog::builder()
                        .heading("Keep Ballista Running in Background?")
                        .body("Closing the window can hide Ballista to the system tray so your Stream Deck keys, dials, and plugins remain active.")
                        .extra_child(&remember_cb)
                        .build();
                    dialog.add_responses(&[
                        ("cancel", "Cancel"),
                        ("quit", "Quit Ballista"),
                        ("tray", "Keep in Tray"),
                    ]);
                    dialog.set_response_appearance("quit", adw::ResponseAppearance::Destructive);
                    dialog.set_response_appearance("tray", adw::ResponseAppearance::Suggested);
                    dialog.set_default_response(Some("tray"));
                    dialog.set_close_response("cancel");

                    let win_dlg = win_close.clone();
                    let dm_dlg = dm_close.clone();
                    let quit_dlg = quit_close.clone();
                    let rem_dlg = remember_cb.clone();
                    dialog.choose(Some(&win_close), gio::Cancellable::NONE, move |resp| {
                        let remember = rem_dlg.is_active();
                        match resp.as_str() {
                            "tray" => {
                                if remember {
                                    let mut s = WindowState::load_cached();
                                    s.close_behavior = CloseBehavior::MinimizeToTray;
                                    s.save();
                                }
                                dm_dlg.set_floating_windows_visible(false);
                                win_dlg.set_visible(false);
                            }
                            "quit" => {
                                if remember {
                                    let mut s = WindowState::load_cached();
                                    s.close_behavior = CloseBehavior::Quit;
                                    s.save();
                                }
                                quit_dlg();
                            }
                            _ => {}
                        }
                    });
                    glib::Propagation::Stop
                }
            }
        });

        let toast_overlay = adw::ToastOverlay::new();
        toast_overlay.set_child(Some(&dock_manager.root_overlay));
        toolbar_view.set_content(Some(&toast_overlay));
        window.set_content(Some(&toolbar_view));

        let show_toast: Rc<dyn Fn(&str)> = {
            let toast_ref = toast_overlay.clone();
            Rc::new(move |msg: &str| {
                let toast = adw::Toast::new(msg);
                toast.set_timeout(2);
                toast_ref.add_toast(toast);
            })
        };
        let slot_clipboard: Rc<RefCell<Option<SlotClipboardEntry>>> = Rc::new(RefCell::new(None));
        let page_clipboard: Rc<RefCell<Option<PageClipboardEntry>>> = Rc::new(RefCell::new(None));

        // Share live Rc<RefCell<PluginManager>> with Inspector (zero deep cloning on refresh!)
        *inspector.plugin_manager.borrow_mut() = Some(plugin_manager.clone());
        {
            let (apps_tx, apps_rx) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let apps = PluginManager::collect_installed_apps();
                let _ = apps_tx.send_blocking(apps);
            });
            let pm_apps = plugin_manager.clone();
            let insp_apps = inspector.clone();
            let swm_apps = startup_wm_classes.clone();
            glib::spawn_future_local(async move {
                if let Ok(apps) = apps_rx.recv().await {
                    *swm_apps.borrow_mut() = InstalledApp::build_startup_wm_class_map(&apps);
                    insp_apps.populate_installed_apps(&apps);
                    pm_apps.borrow_mut().installed_apps = apps;
                }
            });
        }

        let prof_param = profile.clone();
        let insp_param = inspector.clone();
        let canvas_param = canvas.clone();
        let hw_param = hardware_manager.clone();
        let devs_param = connected_devices.clone();
        let act_param = active_device_idx.clone();
        let pm_param = plugin_manager.clone();
        let persist_param = persist_profiles.clone();

        *inspector.on_parameter_changed.borrow_mut() = Some(std::boxed::Box::new(move |key, val| {
            let target = *insp_param.current_target.borrow();
            let mut appearance_affected = false;
            let mut settings_json = HashMap::new();
            {
                let mut prof = prof_param.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    let action = get_target_mut(page, target);
                    action.parameters.insert(key.clone(), val.clone());
                    let typed_val = if val == "true" {
                        serde_json::Value::Bool(true)
                    } else if val == "false" {
                        serde_json::Value::Bool(false)
                    } else if let Ok(i) = val.parse::<i64>() {
                        serde_json::Value::Number(i.into())
                    } else if let Ok(f) = val.parse::<f64>() {
                        serde_json::Number::from_f64(f)
                            .map(serde_json::Value::Number)
                            .unwrap_or_else(|| serde_json::Value::String(val.clone()))
                    } else {
                        serde_json::Value::String(val.clone())
                    };
                    action.raw_settings.insert(key.clone(), typed_val);
                    settings_json = action.merged_settings_json();

                    // Parameter changes affecting visual display
                    if key == "custom_label" || key == "label" || key == "title" {
                        action.appearance.title = val.clone();
                        for s in action.states.iter_mut() {
                            s.title = val.clone();
                        }
                        appearance_affected = true;
                    } else if key == "show_label" {
                        let show = val.parse::<bool>().unwrap_or(true);
                        action.appearance.show_title = show;
                        for s in action.states.iter_mut() {
                            s.show_title = show;
                        }
                        appearance_affected = true;
                    } else if key == "icon_name" || key == "icon_path" {
                        if let Some(resolved) = crate::ui::canvas::resolve_icon_path(&val, 128) {
                            action.appearance.icon_path = Some(resolved.clone());
                            for s in action.states.iter_mut() {
                                s.icon_path = Some(resolved.clone());
                            }
                        }
                        appearance_affected = true;
                    } else if key == "channel" || key == "server" {
                        if !val.is_empty() && (action.appearance.title.is_empty() || action.appearance.title == action.action_name) {
                            action.appearance.title = val.clone();
                            for s in action.states.iter_mut() {
                                s.title = val.clone();
                            }
                            appearance_affected = true;
                        }
                    }
                }
            }

            // Forward parameter update to StreamController compatibility bridge
            let dkey = active_device_key_for(&devs_param, &act_param, prof_param.borrow().device_kind);
            pm_param.borrow().bridge.update_action_settings(
                &scoped_bridge_slot(&dkey, &format_target_slot(target)),
                settings_json,
            );

            // Immediately re-render canvas and sync hardware for any parameter change
            persist_param();
            let prof = prof_param.borrow();
            canvas_param.render_profile_page(&prof);
            if appearance_affected {
                if let Some(act) = get_target_ref(&prof, target) {
                    insp_param.update_preview_only(act);
                }
            }
            drop(prof);
            Self::sync_hardware(&devs_param, *act_param.borrow(), &hw_param, &prof_param.borrow());
        }));

        // ===================== Native Rust Plugin Host Command Dispatcher =====================
        let deck_sleeping: Rc<RefCell<HashMap<String, bool>>> = Rc::new(RefCell::new(HashMap::new()));
        let system_sleeping = Rc::new(Cell::new(false));
        let screen_locked = Rc::new(Cell::new(initially_locked));
        let gui_stale_while_hidden = Rc::new(Cell::new(false));
        let (multi_ui_tx, multi_ui_rx) =
            async_channel::unbounded::<(String, String, MultiActionStep)>();
        let (fast_tick_tx, fast_tick_rx) = async_channel::bounded::<()>(1);
        let last_hw_slot_sync: Rc<RefCell<HashMap<String, std::time::Instant>>> =
            Rc::new(RefCell::new(HashMap::new()));

        let dispatch_native: NativeCommandDispatcher = {
            let prof_nat = profile.clone();
            let profs_nat = profiles.clone();
            let act_id_nat = active_profile_id.clone();
            let act_by_dev_nat = active_by_device.clone();
            let hdr_nat = header.clone();
            let canvas_nat = canvas.clone();
            let insp_nat = inspector.clone();
            let pm_nat = plugin_manager.clone();
            let nh_nat = native_host.clone();
            let hw_nat = hardware_manager.clone();
            let devs_nat = connected_devices.clone();
            let act_nat = active_device_idx.clone();
            let win_nat = window.clone();
            let persist_nat = persist_profiles.clone();
            let sleep_nat = deck_sleeping.clone();
            let sys_sleep_nat = system_sleeping.clone();
            let stale_nat = gui_stale_while_hidden.clone();
            let multi_tx = multi_ui_tx.clone();
            let fast_tx_nat = fast_tick_tx.clone();
            let last_hw_sync_nat = last_hw_slot_sync.clone();
            let active_step_nat = active_step_settings.clone();
            let sync_prof_dd_nat = syncing_profile_dropdown.clone();
            let manual_ov_nat = manual_override_by_device.clone();
            let last_ext_focus_nat = last_external_focused_window.clone();
            let swm_nat = startup_wm_classes.clone();

            Rc::new(move |device_key, slot, cmds, updated_settings| {
                let target = parse_slot_target(&slot);
                let active_gui_key = active_device_key_for(
                    &devs_nat,
                    &act_nat,
                    prof_nat.borrow().device_kind,
                );
                let is_gui_deck = device_key == active_gui_key;
                let target_dev = devs_nat
                    .borrow()
                    .iter()
                    .find(|d| d.stable_key() == device_key)
                    .cloned();
                let target_kind = target_dev
                    .as_ref()
                    .map(|d| d.kind)
                    .unwrap_or_else(|| prof_nat.borrow().device_kind);

                let mutate_dev_profile = |f: &mut dyn FnMut(&mut Profile)| {
                    if is_gui_deck {
                        let mut prof = prof_nat.borrow_mut();
                        f(&mut prof);
                    } else {
                        let mut prof_list = profs_nat.borrow_mut();
                        if let Some(p_idx) = find_profile_idx_for_device(
                            &prof_list,
                            &act_by_dev_nat.borrow(),
                            &device_key,
                            target_kind,
                        ) {
                            f(&mut prof_list[p_idx]);
                            if prof_list[p_idx].id == prof_nat.borrow().id {
                                *prof_nat.borrow_mut() = prof_list[p_idx].clone();
                            }
                        }
                    }
                };

                let read_dev_profile = || -> Option<Profile> {
                    if is_gui_deck {
                        Some(prof_nat.borrow().clone())
                    } else {
                        let prof_list = profs_nat.borrow();
                        find_profile_idx_for_device(
                            &prof_list,
                            &act_by_dev_nat.borrow(),
                            &device_key,
                            target_kind,
                        )
                        .map(|i| prof_list[i].clone())
                    }
                };

                let persist_target = || {
                    if is_gui_deck {
                        persist_nat();
                    } else {
                        ProfileStore::save_profiles_async(&profs_nat.borrow(), &act_by_dev_nat.borrow());
                    }
                };

                // Dedicated handler for virtual native Multi-Action sub-slots (e.g. `ma_key_0_<step_id>` for Clock)
                if let Some((parent_base_slot, step_id)) =
                    MultiActionStep::parse_virtual_multi_slot(&slot)
                {
                    let parent_target = parse_slot_target(parent_base_slot);
                    let mut step_settings_changed = false;
                    let mut updated_parent_seq: Option<(String, serde_json::Value)> = None;

                    if let Some(settings_map) = updated_settings {
                        mutate_dev_profile(&mut |prof| {
                            if let Some(page) = prof.current_page_mut() {
                                if let Some(act) = match parent_target {
                                    InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                    InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                    InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                                } {
                                    if act.action_id == "ballista.multi_action" {
                                        for seq_key in ["steps", "steps_b"] {
                                            let mut steps_vec: Vec<MultiActionStep> = act
                                                .raw_settings
                                                .get(seq_key)
                                                .and_then(|v| serde_json::from_value(v.clone()).ok())
                                                .unwrap_or_default();
                                            let mut seq_changed = false;
                                            for st in &mut steps_vec {
                                                if let MultiActionStep::PluginAction {
                                                    step_id: sid,
                                                    settings: st_settings,
                                                    ..
                                                } = st
                                                {
                                                    if sid == step_id {
                                                        for (sk, sv) in &settings_map {
                                                            if st_settings.get(sk) != Some(sv) {
                                                                st_settings.insert(sk.clone(), sv.clone());
                                                                seq_changed = true;
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            if seq_changed {
                                                let val = serde_json::to_value(&steps_vec)
                                                    .unwrap_or(serde_json::json!([]));
                                                act.raw_settings
                                                    .insert(seq_key.to_string(), val.clone());
                                                updated_parent_seq =
                                                    Some((seq_key.to_string(), val));
                                                step_settings_changed = true;
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        });
                    }

                    if let Some((seq_key, val)) = updated_parent_seq {
                        let mut upd = HashMap::new();
                        upd.insert(seq_key, val);
                        let _ = nh_nat.update_slot_settings(&device_key, parent_base_slot, upd);
                    }

                    let need_v_persist = step_settings_changed
                        || cmds
                            .iter()
                            .any(|c| matches!(c, HostCommand::PersistSettings));
                    let need_v_rows = cmds
                        .iter()
                        .any(|c| matches!(c, HostCommand::RefreshConfigRows));
                    let need_v_redraw = cmds
                        .iter()
                        .any(|c| matches!(c, HostCommand::DirtyVisual));

                    if need_v_persist {
                        persist_target();
                    }

                    let gui_window_open = win_nat.is_visible() && win_nat.is_mapped();
                    if step_settings_changed && is_gui_deck && gui_window_open {
                        let cur_t = *insp_nat.current_target.borrow();
                        if format_target_slot(cur_t) == parent_base_slot {
                            let prof = prof_nat.borrow();
                            if let Some(act) = get_target_ref(&prof, cur_t) {
                                if act.action_id == "ballista.multi_action" {
                                    insp_nat.render_multi_action_editor(parent_base_slot, act);
                                }
                            }
                        }
                    }

                    if need_v_rows {
                        let canonical_vslot = scoped_bridge_slot(&device_key, &slot);
                        if let Some(rows) = nh_nat.config_rows(&device_key, &slot) {
                            if let Some((ref reg_slot, ref cb)) = *active_step_nat.borrow() {
                                if reg_slot == &canonical_vslot {
                                    cb(&rows);
                                }
                            }
                        }
                    }

                    if need_v_redraw {
                        let is_mirrored = is_multi_action_mirroring_step(
                            &device_key,
                            &active_gui_key,
                            parent_base_slot,
                            step_id,
                            &prof_nat.borrow(),
                            &profs_nat.borrow(),
                            &act_by_dev_nat.borrow(),
                            &devs_nat.borrow(),
                        );
                        if is_mirrored {
                            if is_gui_deck {
                                if gui_window_open {
                                    canvas_nat.redraw_native_slot(parent_base_slot);
                                    insp_nat.redraw_native_preview(parent_base_slot);
                                } else {
                                    stale_nat.set(true);
                                }
                            }
                            let is_deck_sleeping = sleep_nat
                                .borrow()
                                .get(&device_key)
                                .copied()
                                .unwrap_or(false);
                            if !is_deck_sleeping && !sys_sleep_nat.get() {
                                if let (Some(dev), Some(dev_prof)) =
                                    (target_dev.as_ref(), read_dev_profile())
                                {
                                    hw_nat.borrow().sync_single_slot(
                                        &dev.dev_path,
                                        &device_key,
                                        dev.kind,
                                        &dev_prof,
                                        parent_base_slot,
                                    );
                                }
                            }
                        }
                    }
                    return;
                }

                let mut need_persist = false;
                let mut need_full_render = false;
                let mut need_single_redraw = false;
                let mut need_full_hw_sync = false;
                let mut need_refresh_rows = false;
                let mut need_sync_page = false;
                let mut select_slot_after: Option<String> = None;
                let mut extra_redraw_slots: Vec<String> = Vec::new();

                // Apply updated native settings back into KeyAction persistence model (persist only if changed)
                if let Some(settings_map) = updated_settings {
                    let mut changed_any = false;
                    mutate_dev_profile(&mut |prof| {
                        if let Some(page) = prof.current_page_mut() {
                            if let Some(action) = match target {
                                InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                            } {
                                for (k, v) in &settings_map {
                                    if action.raw_settings.get(k) != Some(v) {
                                        changed_any = true;
                                        let val_str = match v {
                                            serde_json::Value::String(s) => s.clone(),
                                            serde_json::Value::Number(n) => n.to_string(),
                                            serde_json::Value::Bool(b) => b.to_string(),
                                            serde_json::Value::Null => String::new(),
                                            other => other.to_string(),
                                        };
                                        action.raw_settings.insert(k.clone(), v.clone());
                                        action.parameters.insert(k.clone(), val_str);
                                    }
                                }
                            }
                        }
                    });
                    if changed_any {
                        need_persist = true;
                    }
                }

                for cmd in cmds {
                    match cmd {
                        HostCommand::PersistSettings => {
                            need_persist = true;
                        }
                        HostCommand::DirtyVisual => {
                            need_single_redraw = true;
                        }
                        HostCommand::SelectSlot(sel_slot) => {
                            select_slot_after = Some(sel_slot);
                        }
                        HostCommand::MirrorSlotSettings {
                            target_slot,
                            updates,
                        } => {
                            let partner_target = if let Some(k) = target_slot
                                .strip_prefix("key_")
                                .and_then(|s| s.parse::<usize>().ok())
                            {
                                Some(InspectorTarget::Key(k))
                            } else if let Some(d) = target_slot
                                .strip_prefix("dial_")
                                .and_then(|s| s.parse::<usize>().ok())
                            {
                                Some(InspectorTarget::Dial(d))
                            } else if target_slot == "touchscreen" {
                                Some(InspectorTarget::Touchscreen)
                            } else {
                                None
                            };
                            if let Some(pt) = partner_target {
                                mutate_dev_profile(&mut |prof| {
                                    if let Some(page) = prof.current_page_mut() {
                                        if let Some(action) = match pt {
                                            InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                            InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                            InspectorTarget::Touchscreen => {
                                                page.touchscreen_action.as_mut()
                                            }
                                        } {
                                            for (k, v) in &updates {
                                                let val_str = match v {
                                                    serde_json::Value::String(s) => s.clone(),
                                                    serde_json::Value::Number(n) => n.to_string(),
                                                    serde_json::Value::Bool(b) => b.to_string(),
                                                    serde_json::Value::Null => String::new(),
                                                    other => other.to_string(),
                                                };
                                                action.raw_settings.insert(k.clone(), v.clone());
                                                action.parameters.insert(k.clone(), val_str);
                                            }
                                        }
                                    }
                                });
                                let _ = nh_nat.update_slot_settings(&device_key, &target_slot, updates);
                                need_persist = true;
                                if !extra_redraw_slots.contains(&target_slot) {
                                    extra_redraw_slots.push(target_slot);
                                }
                            }
                        }
                        HostCommand::RefreshConfigRows => {
                            need_refresh_rows = true;
                        }
                        HostCommand::SetLabel {
                            position,
                            text,
                            font_size,
                            color,
                        } => {
                            let target_surface = match target {
                                InspectorTarget::Key(_) => crate::native_sdk::SlotSurface::Key,
                                InspectorTarget::Dial(_) => crate::native_sdk::SlotSurface::Dial,
                                InspectorTarget::Touchscreen => crate::native_sdk::SlotSurface::Touchscreen,
                            };
                            let align_pos = match position {
                                LabelPos::Top => TextVerticalAlign::Top,
                                LabelPos::Center => TextVerticalAlign::Center,
                                LabelPos::Bottom => TextVerticalAlign::Bottom,
                            };
                            mutate_dev_profile(&mut |prof| {
                                if let Some(page) = prof.current_page_mut() {
                                    if let Some(action) = match target {
                                        InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                        InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                        InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                                    } {
                                        let title_editable = nh_nat.is_title_editable(
                                            &action.plugin_id,
                                            &action.action_id,
                                            target_surface,
                                        );
                                        let apply = |app: &mut KeyAppearance| -> bool {
                                            if title_editable && app.is_slot_custom_override(align_pos) {
                                                return false;
                                            }
                                            let prev_resolved = app.resolved_slot(align_pos);
                                            let prev_show = app.show_title;
                                            let opt = if text.is_empty() { None } else { Some(text.clone()) };
                                            app.promote_legacy_title_to_slots();
                                            app.materialize_all_slot_styles();
                                            match align_pos {
                                                TextVerticalAlign::Top => app.top_label = opt.clone(),
                                                TextVerticalAlign::Center => app.center_label = opt.clone(),
                                                TextVerticalAlign::Bottom => app.bottom_label = opt.clone(),
                                            }
                                            let has_any_labels = app.has_plugin_labels();
                                            let st = app.ensure_slot_style_mut(align_pos);
                                            if opt.is_some() {
                                                st.visible = true;
                                            } else if !title_editable && !has_any_labels {
                                                st.visible = false;
                                            }
                                            if let Some(fs) = font_size {
                                                if fs > 0 {
                                                    st.font_size = fs.max(6);
                                                }
                                            }
                                            if let Some(ref c) = color {
                                                if !c.is_empty() {
                                                    st.text_color = c.clone();
                                                }
                                            }
                                            app.sync_legacy_summary();
                                            app.resolved_slot(align_pos) != prev_resolved
                                                || app.show_title != prev_show
                                        };
                                        let mut any_changed = apply(&mut action.appearance);
                                        let st_i = action.current_state;
                                        if st_i < action.states.len() {
                                            if apply(&mut action.states[st_i]) {
                                                any_changed = true;
                                            }
                                        }
                                        if any_changed {
                                            need_full_render = true;
                                            need_single_redraw = true;
                                        }
                                    }
                                }
                            });
                        }
                        HostCommand::SetTitle(new_title) => {
                            let default_pos = match target {
                                InspectorTarget::Dial(_) => TextVerticalAlign::Center,
                                _ => TextVerticalAlign::Bottom,
                            };
                            mutate_dev_profile(&mut |prof| {
                                if let Some(page) = prof.current_page_mut() {
                                    if let Some(action) = match target {
                                        InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                        InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                        InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                                    } {
                                        let apply = |app: &mut KeyAppearance| {
                                            let pos = if app.raw_slot_text(app.vertical_align).is_some() {
                                                app.vertical_align
                                            } else {
                                                default_pos
                                            };
                                            app.set_slot_text(pos, new_title.clone(), false);
                                            if new_title.is_empty() {
                                                app.set_slot_visible(pos, false);
                                            }
                                        };
                                        apply(&mut action.appearance);
                                        for st in action.states.iter_mut() {
                                            apply(st);
                                        }
                                        need_persist = true;
                                        need_full_render = true;
                                        need_single_redraw = true;
                                    }
                                }
                            });
                        }
                        HostCommand::SetAutoTitle(new_title) => {
                            let auto_pos = match target {
                                InspectorTarget::Dial(_) => TextVerticalAlign::Center,
                                _ => TextVerticalAlign::Bottom,
                            };
                            mutate_dev_profile(&mut |prof| {
                                if let Some(page) = prof.current_page_mut() {
                                    if let Some(action) = match target {
                                        InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                        InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                        InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                                    } {
                                        let apply = |app: &mut KeyAppearance| -> bool {
                                            let before_top = app.resolved_slot(TextVerticalAlign::Top);
                                            let before_cen = app.resolved_slot(TextVerticalAlign::Center);
                                            let before_bot = app.resolved_slot(TextVerticalAlign::Bottom);

                                            app.promote_legacy_title_to_slots();
                                            app.materialize_all_slot_styles();

                                            for pos in [
                                                TextVerticalAlign::Top,
                                                TextVerticalAlign::Center,
                                                TextVerticalAlign::Bottom,
                                            ] {
                                                if app.is_slot_custom_override(pos) {
                                                    continue;
                                                }
                                                let desired = if pos == auto_pos && !new_title.is_empty() {
                                                    Some(new_title.clone())
                                                } else {
                                                    None
                                                };
                                                let was_empty = app.raw_slot_text(pos).is_none();
                                                match pos {
                                                    TextVerticalAlign::Top => app.top_label = desired.clone(),
                                                    TextVerticalAlign::Center => app.center_label = desired.clone(),
                                                    TextVerticalAlign::Bottom => app.bottom_label = desired.clone(),
                                                }
                                                if desired.is_some() && was_empty {
                                                    app.ensure_slot_style_mut(pos).visible = true;
                                                }
                                            }
                                            app.sync_legacy_summary();

                                            app.resolved_slot(TextVerticalAlign::Top) != before_top
                                                || app.resolved_slot(TextVerticalAlign::Center) != before_cen
                                                || app.resolved_slot(TextVerticalAlign::Bottom) != before_bot
                                        };
                                        let mut changed = apply(&mut action.appearance);
                                        for st in action.states.iter_mut() {
                                            changed |= apply(st);
                                        }
                                        if changed {
                                            need_persist = true;
                                            need_full_render = true;
                                            need_single_redraw = true;
                                        }
                                    }
                                }
                            });
                        }
                        HostCommand::SetAutoLabels { top, bottom, title: _ } => {
                            mutate_dev_profile(&mut |prof| {
                                if let Some(page) = prof.current_page_mut() {
                                    if let Some(action) = match target {
                                        InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                        InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                        InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                                    } {
                                        let top_clean = top.clone().filter(|s| !s.is_empty());
                                        let bot_clean = bottom.clone().filter(|s| !s.is_empty());
                                        let apply = |app: &mut KeyAppearance| -> bool {
                                            let before_top = app.resolved_slot(TextVerticalAlign::Top);
                                            let before_cen = app.resolved_slot(TextVerticalAlign::Center);
                                            let before_bot = app.resolved_slot(TextVerticalAlign::Bottom);

                                            app.promote_legacy_title_to_slots();
                                            app.materialize_all_slot_styles();

                                            if !app.is_slot_custom_override(TextVerticalAlign::Top) {
                                                let was_empty = app.top_label.as_deref().map_or(true, str::is_empty);
                                                app.top_label = top_clean.clone();
                                                if top_clean.is_some() && was_empty {
                                                    app.ensure_slot_style_mut(TextVerticalAlign::Top).visible = true;
                                                }
                                            }
                                            if !app.is_slot_custom_override(TextVerticalAlign::Center) {
                                                app.center_label = None;
                                            }
                                            if !app.is_slot_custom_override(TextVerticalAlign::Bottom) {
                                                let was_empty = app.bottom_label.as_deref().map_or(true, str::is_empty);
                                                app.bottom_label = bot_clean.clone();
                                                if bot_clean.is_some() && was_empty {
                                                    app.ensure_slot_style_mut(TextVerticalAlign::Bottom).visible = true;
                                                }
                                            }
                                            app.sync_legacy_summary();

                                            app.resolved_slot(TextVerticalAlign::Top) != before_top
                                                || app.resolved_slot(TextVerticalAlign::Center) != before_cen
                                                || app.resolved_slot(TextVerticalAlign::Bottom) != before_bot
                                        };
                                        let mut changed = apply(&mut action.appearance);
                                        for st in action.states.iter_mut() {
                                            changed |= apply(st);
                                        }
                                        if changed {
                                            need_persist = true;
                                            need_full_render = true;
                                            need_single_redraw = true;
                                        }
                                    }
                                }
                            });
                        }
                        HostCommand::SetMedia { path, icon_name } => {
                            mutate_dev_profile(&mut |prof| {
                                if let Some(page) = prof.current_page_mut() {
                                    if let Some(action) = match target {
                                        InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                        InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                        InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                                    } {
                                        action.appearance.icon_path = path.clone();
                                        for st in action.states.iter_mut() {
                                            st.icon_path = path.clone();
                                        }
                                        if let Some(ref iname) = icon_name {
                                            action.parameters.insert("icon_name".into(), iname.clone());
                                        }
                                        need_persist = true;
                                        need_full_render = true;
                                        need_single_redraw = true;
                                    }
                                }
                            });
                        }
                        HostCommand::SetBackgroundColor(bg) => {
                            mutate_dev_profile(&mut |prof| {
                                if let Some(page) = prof.current_page_mut() {
                                    if let Some(action) = match target {
                                        InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                        InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                        InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                                    } {
                                        action.appearance.bg_color = bg.clone();
                                        for st in action.states.iter_mut() {
                                            st.bg_color = bg.clone();
                                        }
                                        need_persist = true;
                                        need_full_render = true;
                                        need_single_redraw = true;
                                    }
                                }
                            });
                        }
                        HostCommand::EnterFolder {
                            folder_id,
                            folder_name,
                            slide_to_exit,
                        } => {
                            mutate_dev_profile(&mut |prof| {
                                prof.set_folder_swipe_exit(&folder_id, slide_to_exit);
                                prof.enter_folder(&folder_id, &folder_name);
                            });
                            need_persist = true;
                            need_sync_page = true;
                            need_full_render = true;
                            need_full_hw_sync = true;
                        }
                        HostCommand::SetFolderSwipeExit { folder_id, enabled } => {
                            mutate_dev_profile(&mut |prof| {
                                prof.set_folder_swipe_exit(&folder_id, enabled);
                            });
                            need_persist = true;
                        }
                        HostCommand::ExitFolder => {
                            let mut exited = false;
                            mutate_dev_profile(&mut |prof| {
                                exited = prof.exit_folder();
                            });
                            if exited {
                                need_sync_page = true;
                                need_full_render = true;
                                need_full_hw_sync = true;
                            }
                        }
                        HostCommand::SwitchPage {
                            nav,
                            target_device_key,
                        } => {
                            let eff_dkey = target_device_key
                                .filter(|k| !k.is_empty())
                                .unwrap_or_else(|| device_key.clone());
                            if eff_dkey == device_key {
                                let mut changed = false;
                                mutate_dev_profile(&mut |prof| {
                                    changed = match nav {
                                        PageNav::Next { wrap } => prof.next_page_with_wrap(wrap),
                                        PageNav::Prev { wrap } => prof.prev_page_with_wrap(wrap),
                                        PageNav::Index(i) => prof.set_page(i),
                                    };
                                });
                                if changed {
                                    need_persist = true;
                                    need_sync_page = true;
                                    need_full_render = true;
                                    need_full_hw_sync = true;
                                }
                            } else {
                                // Cross-device Go to Page: switch page on the targeted deck without disturbing the source deck!
                                let eff_dev = devs_nat
                                    .borrow()
                                    .iter()
                                    .find(|d| d.stable_key() == eff_dkey)
                                    .cloned();
                                if let Some(ref dest_dev) = eff_dev {
                                    let eff_is_gui = eff_dkey == active_gui_key;
                                    let mut changed = false;
                                    let mut updated_prof: Option<Profile> = None;
                                    if eff_is_gui {
                                        let mut prof = prof_nat.borrow_mut();
                                        changed = match nav {
                                            PageNav::Next { wrap } => prof.next_page_with_wrap(wrap),
                                            PageNav::Prev { wrap } => prof.prev_page_with_wrap(wrap),
                                            PageNav::Index(i) => prof.set_page(i),
                                        };
                                        if changed {
                                            updated_prof = Some(prof.clone());
                                        }
                                    } else {
                                        let mut prof_list = profs_nat.borrow_mut();
                                        if let Some(p_idx) = find_profile_idx_for_device(
                                            &prof_list,
                                            &act_by_dev_nat.borrow(),
                                            &eff_dkey,
                                            dest_dev.kind,
                                        ) {
                                            changed = match nav {
                                                PageNav::Next { wrap } => {
                                                    prof_list[p_idx].next_page_with_wrap(wrap)
                                                }
                                                PageNav::Prev { wrap } => {
                                                    prof_list[p_idx].prev_page_with_wrap(wrap)
                                                }
                                                PageNav::Index(i) => prof_list[p_idx].set_page(i),
                                            };
                                            if changed {
                                                if prof_list[p_idx].id == prof_nat.borrow().id {
                                                    *prof_nat.borrow_mut() = prof_list[p_idx].clone();
                                                }
                                                updated_prof = Some(prof_list[p_idx].clone());
                                            }
                                        }
                                    }
                                    if changed {
                                        if let Some(eff_prof) = updated_prof {
                                            if eff_is_gui {
                                                persist_nat();
                                            } else {
                                                ProfileStore::save_profiles_async(
                                                    &profs_nat.borrow(),
                                                    &act_by_dev_nat.borrow(),
                                                );
                                            }
                                            sync_available_decks_snapshot(
                                                &devs_nat.borrow(),
                                                &profs_nat.borrow(),
                                                &act_by_dev_nat.borrow(),
                                                &active_gui_key,
                                                &prof_nat.borrow(),
                                                &nh_nat,
                                            );
                                            let eff_p_names: Vec<String> = profs_nat
                                                .borrow()
                                                .iter()
                                                .filter(|p| p.device_kind == dest_dev.kind)
                                                .map(|p| p.name.clone())
                                                .collect();
                                            let eff_b = WindowState::load_cached().brightness_for(&eff_dkey);
                                            sync_device_runtime(
                                                &eff_dkey,
                                                &eff_prof,
                                                eff_p_names,
                                                eff_b,
                                                &pm_nat.borrow(),
                                                &nh_nat,
                                            );
                                            let gui_open = win_nat.is_visible() && win_nat.is_mapped();
                                            if eff_is_gui {
                                                if gui_open {
                                                    canvas_nat.render_profile_page(&eff_prof);
                                                    let cur_target = *insp_nat.current_target.borrow();
                                                    insp_nat.set_key_action(get_target_ref(&eff_prof, cur_target));
                                                    insp_nat.sync_page_header(&eff_prof);
                                                } else {
                                                    stale_nat.set(true);
                                                }
                                            }
                                            let eff_sleeping = sleep_nat
                                                .borrow()
                                                .get(&eff_dkey)
                                                .copied()
                                                .unwrap_or(false);
                                            if !eff_sleeping && !sys_sleep_nat.get() {
                                                hw_nat.borrow().sync_hardware_page(
                                                    &dest_dev.dev_path,
                                                    &eff_dkey,
                                                    dest_dev.kind,
                                                    &eff_prof,
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        HostCommand::SwitchProfile(target_name) => {
                            persist_target();
                            let profs_b = profs_nat.borrow();
                            let found = profs_b
                                .iter()
                                .find(|p| p.device_kind == target_kind && p.name == target_name)
                                .cloned();
                            if let Some(next_p) = found {
                                act_by_dev_nat
                                    .borrow_mut()
                                    .insert(device_key.clone(), next_p.id.clone());
                                if is_gui_deck {
                                    *act_id_nat.borrow_mut() = next_p.id.clone();
                                    *prof_nat.borrow_mut() = next_p.clone();
                                }
                                let p_names: Vec<String> = profs_b
                                    .iter()
                                    .filter(|p| p.device_kind == target_kind)
                                    .map(|p| p.name.clone())
                                    .collect();
                                let sel_pos = p_names
                                    .iter()
                                    .position(|n| n == &next_p.name)
                                    .unwrap_or(0);
                                ProfileStore::save_profiles_async(&profs_b, &act_by_dev_nat.borrow());
                                sync_available_decks_snapshot(
                                    &devs_nat.borrow(),
                                    &profs_b,
                                    &act_by_dev_nat.borrow(),
                                    &active_gui_key,
                                    &prof_nat.borrow(),
                                    &nh_nat,
                                );
                                drop(profs_b);
                                // Respect manual profile switch until the user switches to a different app
                                if let Some(ref ext_win) = *last_ext_focus_nat.borrow() {
                                    let tok = normalize_app_token(&ext_win.preferred_link_id());
                                    if !tok.is_empty() {
                                        manual_ov_nat.borrow_mut().insert(device_key.clone(), tok);
                                    }
                                }
                                if is_gui_deck {
                                    sync_prof_dd_nat.set(true);
                                    hdr_nat.update_profiles(&p_names, sel_pos);
                                    sync_prof_dd_nat.set(false);
                                }
                                need_sync_page = true;
                                need_full_render = true;
                                need_full_hw_sync = true;
                            }
                        }
                        HostCommand::SetBrightness(op) => {
                            if let Some(ref dev) = target_dev {
                                let skey = dev.stable_key();
                                let cur = WindowState::load_cached().brightness_for(&skey);
                                let next_b = match op {
                                    BrightnessOp::Set(v) => v.min(100),
                                    BrightnessOp::Delta(d) => (cur as i16 + d).clamp(0, 100) as u8,
                                };
                                let skey_save = skey.clone();
                                WindowState::mutate_debounced(move |ws| {
                                    ws.set_brightness_for(&skey_save, next_b);
                                });
                                let was_sleeping = sleep_nat.borrow().get(&skey).copied().unwrap_or(false);
                                let now_sleeping = next_b == 0;
                                sleep_nat.borrow_mut().insert(skey.clone(), now_sleeping);
                                nh_nat.set_current_brightness(&skey, next_b);
                                let _ = hw_nat.borrow().set_brightness(&dev.dev_path, next_b);
                                if was_sleeping != now_sleeping {
                                    if now_sleeping {
                                        clear_device_slot_transitions(&skey);
                                    }
                                    pm_nat.borrow().bridge.send_device_sleep(&skey, now_sleeping);
                                }
                            }
                        }
                        HostCommand::ToggleSleep => {
                            if let Some(ref dev) = target_dev {
                                let skey = dev.stable_key();
                                let ws = WindowState::load_cached();
                                let was_sleeping =
                                    sleep_nat.borrow().get(&skey).copied().unwrap_or(false);
                                if was_sleeping {
                                    sleep_nat.borrow_mut().insert(skey.clone(), false);
                                    let restored = ws.brightness_for(&skey).max(10);
                                    nh_nat.set_current_brightness(&skey, restored);
                                    let _ = hw_nat.borrow().set_brightness(&dev.dev_path, restored);
                                    pm_nat.borrow().bridge.send_device_sleep(&skey, false);
                                } else {
                                    sleep_nat.borrow_mut().insert(skey.clone(), true);
                                    clear_device_slot_transitions(&skey);
                                    nh_nat.set_current_brightness(&skey, 0);
                                    let _ = hw_nat.borrow().set_brightness(&dev.dev_path, 0);
                                    pm_nat.borrow().bridge.send_device_sleep(&skey, true);
                                }
                            }
                        }
                        HostCommand::OpenAppPicker => {
                            // Open immediately from cached desktop apps (zero main-thread freeze!) and refresh cache off-thread
                            let cached_apps = {
                                let pm_apps = pm_nat.borrow().installed_apps.clone();
                                if !pm_apps.is_empty() {
                                    pm_apps
                                } else {
                                    insp_nat.installed_apps.borrow().clone()
                                }
                            };
                            {
                                let (tx, rx) = async_channel::bounded(1);
                                std::thread::spawn(move || {
                                    let _ = tx.send_blocking(PluginManager::collect_installed_apps());
                                });
                                let pm_bg = pm_nat.clone();
                                let insp_bg = insp_nat.clone();
                                let swm_bg = swm_nat.clone();
                                glib::spawn_future_local(async move {
                                    if let Ok(fresh) = rx.recv().await {
                                        if !fresh.is_empty() {
                                            *swm_bg.borrow_mut() =
                                                InstalledApp::build_startup_wm_class_map(&fresh);
                                            insp_bg.populate_installed_apps(&fresh);
                                            pm_bg.borrow_mut().installed_apps = fresh;
                                        }
                                    }
                                });
                            }
                            let apps = cached_apps;
                            let prof_p = prof_nat.clone();
                            let nh_p = nh_nat.clone();
                            let can_p = canvas_nat.clone();
                            let insp_p = insp_nat.clone();
                            let hw_p = hw_nat.clone();
                            let devs_p = devs_nat.clone();
                            let act_p = act_nat.clone();
                            let persist_p = persist_nat.clone();
                            let dkey_p = device_key.clone();
                            let slot_p = slot.clone();
                            let tgt_p = target;

                            super::inspector::show_app_picker_dialog(&win_nat, &apps, move |picked| {
                                let resolved_icon =
                                    super::canvas::resolve_icon_path(&picked.icon, 128);
                                let mut updates: HashMap<String, serde_json::Value> = HashMap::new();
                                updates.insert("desktop_id".into(), serde_json::json!(picked.desktop_id));
                                updates.insert("desktop_path".into(), serde_json::json!(picked.desktop_path));
                                updates.insert("exec".into(), serde_json::json!(picked.exec));
                                updates.insert("app_name".into(), serde_json::json!(picked.name));
                                updates.insert("icon_name".into(), serde_json::json!(picked.icon));
                                if let Some(ref ip) = resolved_icon {
                                    updates.insert("icon_path".into(), serde_json::json!(ip));
                                }
                                {
                                    let mut prof = prof_p.borrow_mut();
                                    if let Some(page) = prof.current_page_mut() {
                                        let action = get_target_mut(page, tgt_p);
                                        action.parameters.insert("desktop_id".into(), picked.desktop_id.clone());
                                        action.parameters.insert("desktop_path".into(), picked.desktop_path.clone());
                                        action.parameters.insert("exec".into(), picked.exec.clone());
                                        action.parameters.insert("app_name".into(), picked.name.clone());
                                        action.parameters.insert("icon_name".into(), picked.icon.clone());
                                        if let Some(ref ip) = resolved_icon {
                                            action.parameters.insert("icon_path".into(), ip.clone());
                                        }
                                        for (k, v) in &updates {
                                            action.raw_settings.insert(k.clone(), v.clone());
                                        }
                                        action.appearance.title = picked.name.clone();
                                        action.appearance.show_title = true;
                                        action.appearance.custom_title_override = false;
                                        action.appearance.icon_path = resolved_icon.clone();
                                        for st in action.states.iter_mut() {
                                            st.title = picked.name.clone();
                                            st.show_title = true;
                                            st.custom_title_override = false;
                                            st.icon_path = resolved_icon.clone();
                                        }
                                    }
                                }
                                let _ = nh_p.update_slot_settings(&dkey_p, &slot_p, updates);
                                persist_p();
                                let prof = prof_p.borrow();
                                can_p.render_profile_page(&prof);
                                insp_p.set_key_action(get_target_ref(&prof, tgt_p));
                                drop(prof);
                                Self::sync_hardware(&devs_p, *act_p.borrow(), &hw_p, &prof_p.borrow());
                            });
                        }
                        HostCommand::OpenFilePicker { directories_only } => {
                            let dialog = gtk::FileDialog::builder()
                                .title(if directories_only { "Choose Folder" } else { "Choose File" })
                                .modal(true)
                                .build();
                            let prof_f = prof_nat.clone();
                            let nh_f = nh_nat.clone();
                            let can_f = canvas_nat.clone();
                            let insp_f = insp_nat.clone();
                            let hw_f = hw_nat.clone();
                            let devs_f = devs_nat.clone();
                            let act_f = act_nat.clone();
                            let persist_f = persist_nat.clone();
                            let dkey_f = device_key.clone();
                            let slot_f = slot.clone();
                            let tgt_f = target;
                            let apply_chosen = move |res: Result<gio::File, glib::Error>| {
                                if let Ok(file) = res {
                                    if let Some(path) = file.path() {
                                        let p_str = path.to_string_lossy().to_string();
                                        let label = path
                                            .file_name()
                                            .and_then(|n| n.to_str())
                                            .unwrap_or(&p_str)
                                            .to_string();
                                        let mut updates = HashMap::new();
                                        updates.insert("file_path".into(), serde_json::json!(p_str));
                                        {
                                            let mut prof = prof_f.borrow_mut();
                                            if let Some(page) = prof.current_page_mut() {
                                                let action = get_target_mut(page, tgt_f);
                                                action.parameters.insert("file_path".into(), p_str.clone());
                                                action.raw_settings.insert("file_path".into(), serde_json::json!(p_str));
                                                action.appearance.title = label.clone();
                                                action.appearance.show_title = true;
                                                action.appearance.custom_title_override = false;
                                                for st in action.states.iter_mut() {
                                                    st.title = label.clone();
                                                    st.show_title = true;
                                                    st.custom_title_override = false;
                                                }
                                            }
                                        }
                                        let _ = nh_f.update_slot_settings(&dkey_f, &slot_f, updates);
                                        persist_f();
                                        let prof = prof_f.borrow();
                                        can_f.render_profile_page(&prof);
                                        insp_f.set_key_action(get_target_ref(&prof, tgt_f));
                                        drop(prof);
                                        Self::sync_hardware(&devs_f, *act_f.borrow(), &hw_f, &prof_f.borrow());
                                    }
                                }
                            };
                            if directories_only {
                                dialog.select_folder(Some(&win_nat), gio::Cancellable::NONE, apply_chosen);
                            } else {
                                dialog.open(Some(&win_nat), gio::Cancellable::NONE, apply_chosen);
                            }
                        }
                        HostCommand::OpenIconPicker { setting_key } => {
                            let filter = gtk::FileFilter::new();
                            filter.set_name(Some("Images (PNG, SVG, JPG, WebP)"));
                            filter.add_mime_type("image/png");
                            filter.add_mime_type("image/svg+xml");
                            filter.add_mime_type("image/jpeg");
                            filter.add_mime_type("image/webp");
                            let filters = gio::ListStore::new::<gtk::FileFilter>();
                            filters.append(&filter);
                            let dialog = gtk::FileDialog::builder()
                                .title("Choose Custom Icon")
                                .filters(&filters)
                                .modal(true)
                                .build();
                            let prof_f = prof_nat.clone();
                            let nh_f = nh_nat.clone();
                            let can_f = canvas_nat.clone();
                            let insp_f = insp_nat.clone();
                            let hw_f = hw_nat.clone();
                            let devs_f = devs_nat.clone();
                            let act_f = act_nat.clone();
                            let persist_f = persist_nat.clone();
                            let dkey_f = device_key.clone();
                            let slot_f = slot.clone();
                            let tgt_f = target;
                            dialog.open(Some(&win_nat), gio::Cancellable::NONE, move |res| {
                                if let Ok(file) = res {
                                    if let Some(path) = file.path() {
                                        let p_str = path.to_string_lossy().to_string();
                                        let mut updates = HashMap::new();
                                        updates.insert(setting_key.clone(), serde_json::json!(p_str));
                                        {
                                            let mut prof = prof_f.borrow_mut();
                                            if let Some(page) = prof.current_page_mut() {
                                                let action = get_target_mut(page, tgt_f);
                                                action.parameters.insert(setting_key.clone(), p_str.clone());
                                                action.raw_settings.insert(setting_key.clone(), serde_json::json!(p_str));
                                            }
                                        }
                                        let _ = nh_f.update_slot_settings(&dkey_f, &slot_f, updates);
                                        persist_f();
                                        let prof = prof_f.borrow();
                                        can_f.render_profile_page(&prof);
                                        insp_f.set_key_action(get_target_ref(&prof, tgt_f));
                                        drop(prof);
                                        Self::sync_hardware(&devs_f, *act_f.borrow(), &hw_f, &prof_f.borrow());
                                    }
                                }
                            });
                        }
                        HostCommand::OpenAudioPicker { setting_key } => {
                            let audio_filter = gtk::FileFilter::new();
                            audio_filter.set_name(Some("Audio Files (WAV, FLAC, MP3, M4A)"));
                            for pat in [
                                "*.wav", "*.WAV", "*.flac", "*.FLAC", "*.mp3", "*.MP3", "*.m4a",
                                "*.M4A",
                            ] {
                                audio_filter.add_pattern(pat);
                            }
                            for mime in [
                                "audio/wav",
                                "audio/x-wav",
                                "audio/vnd.wave",
                                "audio/flac",
                                "audio/x-flac",
                                "audio/mpeg",
                                "audio/mp3",
                                "audio/mp4",
                                "audio/x-m4a",
                                "audio/aac",
                            ] {
                                audio_filter.add_mime_type(mime);
                            }
                            let all_filter = gtk::FileFilter::new();
                            all_filter.set_name(Some("All Files"));
                            all_filter.add_pattern("*");
                            let filters = gio::ListStore::new::<gtk::FileFilter>();
                            filters.append(&audio_filter);
                            filters.append(&all_filter);
                            let dialog = gtk::FileDialog::builder()
                                .title("Choose Audio File")
                                .filters(&filters)
                                .default_filter(&audio_filter)
                                .modal(true)
                                .build();
                            let prof_f = prof_nat.clone();
                            let nh_f = nh_nat.clone();
                            let can_f = canvas_nat.clone();
                            let insp_f = insp_nat.clone();
                            let hw_f = hw_nat.clone();
                            let devs_f = devs_nat.clone();
                            let act_f = act_nat.clone();
                            let persist_f = persist_nat.clone();
                            let dkey_f = device_key.clone();
                            let slot_f = slot.clone();
                            let tgt_f = target;
                            dialog.open(Some(&win_nat), gio::Cancellable::NONE, move |res| {
                                if let Ok(file) = res {
                                    if let Some(path) = file.path() {
                                        let p_str = path.to_string_lossy().to_string();
                                        let stem = path
                                            .file_stem()
                                            .and_then(|n| n.to_str())
                                            .unwrap_or("")
                                            .trim()
                                            .to_string();
                                        let mut updates = HashMap::new();
                                        updates.insert(setting_key.clone(), serde_json::json!(p_str));
                                        {
                                            let mut prof = prof_f.borrow_mut();
                                            if let Some(page) = prof.current_page_mut() {
                                                let action = get_target_mut(page, tgt_f);
                                                action.parameters.insert(setting_key.clone(), p_str.clone());
                                                action.raw_settings.insert(setting_key.clone(), serde_json::json!(p_str));
                                                if matches!(tgt_f, InspectorTarget::Key(_)) && !stem.is_empty() {
                                                    let apply_auto = |app: &mut KeyAppearance| {
                                                        app.promote_legacy_title_to_slots();
                                                        app.materialize_all_slot_styles();
                                                        if !app.is_slot_custom_override(TextVerticalAlign::Bottom) {
                                                            let was_empty = app.raw_slot_text(TextVerticalAlign::Bottom).is_none();
                                                            app.bottom_label = Some(stem.clone());
                                                            if was_empty {
                                                                app.ensure_slot_style_mut(TextVerticalAlign::Bottom).visible = true;
                                                            }
                                                            app.sync_legacy_summary();
                                                        }
                                                    };
                                                    apply_auto(&mut action.appearance);
                                                    for st in action.states.iter_mut() {
                                                        apply_auto(st);
                                                    }
                                                }
                                            }
                                        }
                                        let _ = nh_f.update_slot_settings(&dkey_f, &slot_f, updates);
                                        persist_f();
                                        let prof = prof_f.borrow();
                                        can_f.render_profile_page(&prof);
                                        insp_f.set_key_action(get_target_ref(&prof, tgt_f));
                                        drop(prof);
                                        Self::sync_hardware(&devs_f, *act_f.borrow(), &hw_f, &prof_f.borrow());
                                    }
                                }
                            });
                        }
                        HostCommand::ExecuteMultiAction { steps } => {
                            let tx_bg = multi_tx.clone();
                            let dkey_bg = device_key.clone();
                            let slot_bg = slot.clone();
                            std::thread::spawn(move || {
                                for step in steps {
                                    match step {
                                        MultiActionStep::Delay { ms } => {
                                            std::thread::sleep(std::time::Duration::from_millis(ms));
                                        }
                                        MultiActionStep::RunCommand { command } => {
                                            crate::plugins::ballista_core::run_command::execute_shell_command(&command, "", false);
                                        }
                                        MultiActionStep::Hotkey { keys } => {
                                            crate::plugins::ballista_core::hotkey::fire_hotkey(&keys);
                                        }
                                        MultiActionStep::TypeText { text, press_enter } => {
                                            crate::plugins::ballista_core::hotkey::fire_type_text(&text, press_enter);
                                        }
                                        MultiActionStep::LaunchApp { desktop_id, .. } => {
                                            crate::plugins::ballista_core::launcher::launch_desktop_app(&desktop_id, "");
                                        }
                                        MultiActionStep::OpenUrl { url } => {
                                            crate::plugins::ballista_core::launcher::open_url_or_path(&url);
                                        }
                                        MultiActionStep::Media { action } => {
                                            crate::plugins::ballista_core::media::trigger_mpris_action(&action);
                                        }
                                        MultiActionStep::PlaySound {
                                            file_path,
                                            volume,
                                            output_device,
                                        } => {
                                            crate::plugins::ballista_core::soundboard::engine::SoundboardEngine::global()
                                                .play_one_shot(&file_path, volume, &output_device);
                                        }
                                        ui_step @ (MultiActionStep::SwitchPage { .. }
                                        | MultiActionStep::Brightness { .. }
                                        | MultiActionStep::TriggerKey { .. }
                                        | MultiActionStep::PluginAction { .. }) => {
                                            let _ = tx_bg.send_blocking((
                                                dkey_bg.clone(),
                                                slot_bg.clone(),
                                                ui_step,
                                            ));
                                        }
                                    }
                                }
                            });
                        }
                    }
                }

                if need_persist {
                    persist_target();
                }

                let is_deck_sleeping = sleep_nat
                    .borrow()
                    .get(&device_key)
                    .copied()
                    .unwrap_or(false);

                let gui_window_open = win_nat.is_visible() && win_nat.is_mapped();

                if need_sync_page {
                    if let Some(dev_prof) = read_dev_profile() {
                        let p_names: Vec<String> = profs_nat
                            .borrow()
                            .iter()
                            .filter(|p| p.device_kind == target_kind)
                            .map(|p| p.name.clone())
                            .collect();
                        let cur_b = WindowState::load_cached().brightness_for(&device_key);
                        sync_device_runtime(
                            &device_key,
                            &dev_prof,
                            p_names,
                            cur_b,
                            &pm_nat.borrow(),
                            &nh_nat,
                        );
                        if is_gui_deck {
                            if gui_window_open {
                                canvas_nat.render_profile_page(&dev_prof);
                                let cur_target = *insp_nat.current_target.borrow();
                                insp_nat.set_key_action(get_target_ref(&dev_prof, cur_target));
                                insp_nat.sync_page_header(&dev_prof);
                            } else {
                                stale_nat.set(true);
                            }
                        }
                        if need_full_hw_sync && !is_deck_sleeping && !sys_sleep_nat.get() {
                            if let Some(ref dev) = target_dev {
                                hw_nat.borrow().sync_hardware_page(
                                    &dev.dev_path,
                                    &device_key,
                                    dev.kind,
                                    &dev_prof,
                                );
                            }
                        }
                    }
                    return;
                }

                if is_gui_deck && need_full_render {
                    if gui_window_open {
                        let prof = prof_nat.borrow();
                        canvas_nat.render_profile_page(&prof);
                        if target == *insp_nat.current_target.borrow() {
                            if let Some(act) = get_target_ref(&prof, target) {
                                insp_nat.update_preview_only(act);
                            }
                        }
                    } else {
                        stale_nat.set(true);
                    }
                }

                if is_gui_deck && need_refresh_rows && gui_window_open {
                    let cur_t = *insp_nat.current_target.borrow();
                    if format_target_slot(cur_t) == slot {
                        // Defer Inspector live-config & Multi-Action container rebuilds to the next
                        // GLib idle tick so native ComboRow/SwitchRow/ButtonRow/ExpanderRow callbacks
                        // finish unwinding GTK4 popover & gesture state before widgets are replaced.
                        let insp_idle = insp_nat.clone();
                        let nh_idle = nh_nat.clone();
                        let prof_idle = prof_nat.clone();
                        let win_idle = win_nat.clone();
                        let devs_idle = devs_nat.clone();
                        let act_idx_idle = act_nat.clone();
                        let dkey_idle = device_key.clone();
                        let slot_idle = slot.clone();
                        glib::idle_add_local_once(move || {
                            if !win_idle.is_visible() || !win_idle.is_mapped() {
                                return;
                            }
                            let prof = prof_idle.borrow();
                            let active_gui_key =
                                active_device_key_for(&devs_idle, &act_idx_idle, prof.device_kind);
                            if active_gui_key != dkey_idle {
                                return;
                            }
                            let cur_t_now = *insp_idle.current_target.borrow();
                            if format_target_slot(cur_t_now) != slot_idle {
                                return;
                            }
                            if let Some(rows) = nh_idle.config_rows(&dkey_idle, &slot_idle) {
                                insp_idle.render_live_config_rows(&slot_idle, &rows);
                            }
                            if let Some(act) = get_target_ref(&prof, cur_t_now) {
                                if act.action_id == "ballista.multi_action" {
                                    insp_idle.render_multi_action_editor(&slot_idle, act);
                                }
                            }
                        });
                    }
                }

                if need_single_redraw {
                    if is_gui_deck {
                        if gui_window_open {
                            canvas_nat.redraw_native_slot(&slot);
                            insp_nat.redraw_native_preview(&slot);
                        } else {
                            stale_nat.set(true);
                        }
                    }
                    if !is_deck_sleeping && !sys_sleep_nat.get() {
                        // Decouple 60 FPS Studio Canvas redraws from physical USB HID cadence (~30 FPS)
                        // during active fast animations so USB packets never backlog; final settled
                        // frames (`!wants_fast_tick`) always upload immediately.
                        let is_animating = nh_nat.wants_fast_tick();
                        let hw_key = format!("{device_key}::{slot}");
                        let now_hw = std::time::Instant::now();
                        let allow_hw = if !is_animating {
                            last_hw_sync_nat.borrow_mut().insert(hw_key, now_hw);
                            true
                        } else {
                            let mut map = last_hw_sync_nat.borrow_mut();
                            let due = map
                                .get(&hw_key)
                                .map(|t| now_hw.duration_since(*t) >= std::time::Duration::from_millis(32))
                                .unwrap_or(true);
                            if due {
                                map.insert(hw_key, now_hw);
                            }
                            due
                        };
                        if allow_hw {
                            if let (Some(dev), Some(dev_prof)) =
                                (target_dev.as_ref(), read_dev_profile())
                            {
                                hw_nat.borrow().sync_single_slot(
                                    &dev.dev_path,
                                    &device_key,
                                    dev.kind,
                                    &dev_prof,
                                    &slot,
                                );
                            }
                        }
                    }
                }

                if !extra_redraw_slots.is_empty() {
                    if is_gui_deck {
                        if gui_window_open {
                            for es in &extra_redraw_slots {
                                canvas_nat.redraw_native_slot(es);
                                insp_nat.redraw_native_preview(es);
                            }
                        } else {
                            stale_nat.set(true);
                        }
                    }
                    if !is_deck_sleeping && !sys_sleep_nat.get() {
                        if let (Some(dev), Some(dev_prof)) =
                            (target_dev.as_ref(), read_dev_profile())
                        {
                            for es in &extra_redraw_slots {
                                hw_nat.borrow().sync_single_slot(
                                    &dev.dev_path,
                                    &device_key,
                                    dev.kind,
                                    &dev_prof,
                                    es,
                                );
                            }
                        }
                    }
                } else if need_full_hw_sync && !is_deck_sleeping && !sys_sleep_nat.get() {
                    if let (Some(dev), Some(dev_prof)) = (target_dev.as_ref(), read_dev_profile()) {
                        hw_nat.borrow().sync_hardware_page(
                            &dev.dev_path,
                            &device_key,
                            dev.kind,
                            &dev_prof,
                        );
                    }
                }

                if nh_nat.wants_fast_tick() {
                    let _ = fast_tx_nat.try_send(());
                }

                if let Some(sel_slot) = select_slot_after {
                    if is_gui_deck && gui_window_open {
                        let can_sel = canvas_nat.clone();
                        let insp_sel = insp_nat.clone();
                        let prof_sel = prof_nat.clone();
                        glib::idle_add_local_once(move || {
                            let next_target = if let Some(k) = sel_slot
                                .strip_prefix("key_")
                                .and_then(|s| s.parse::<usize>().ok())
                            {
                                Some(InspectorTarget::Key(k))
                            } else if let Some(d) = sel_slot
                                .strip_prefix("dial_")
                                .and_then(|s| s.parse::<usize>().ok())
                            {
                                Some(InspectorTarget::Dial(d))
                            } else if sel_slot == "touchscreen" {
                                Some(InspectorTarget::Touchscreen)
                            } else {
                                None
                            };
                            if let Some(nt) = next_target {
                                match nt {
                                    InspectorTarget::Key(k) => can_sel.select_key(k),
                                    InspectorTarget::Dial(d) => can_sel.select_dial_and_touch(d),
                                    InspectorTarget::Touchscreen => {}
                                }
                                insp_sel.set_target(nt);
                                let prof = prof_sel.borrow();
                                insp_sel.set_key_action(get_target_ref(&prof, nt));
                            }
                        });
                    }
                }
            })
        };

        // Wire Folder Breadcrumb Back Button
        {
            let disp_back = dispatch_native.clone();
            let devs_back = connected_devices.clone();
            let act_back = active_device_idx.clone();
            let prof_back = profile.clone();
            canvas.set_folder_back_callback(move || {
                let dkey = active_device_key_for(&devs_back, &act_back, prof_back.borrow().device_kind);
                disp_back(dkey, "folder".into(), vec![HostCommand::ExitFolder], None);
            });
        }

        // Wire Multi-Action Main-Thread Step Receiver (SwitchPage, Brightness, TriggerKey, PluginAction)
        {
            let disp_multi = dispatch_native.clone();
            let prof_multi = profile.clone();
            let profs_multi = profiles.clone();
            let act_by_dev_multi = active_by_device.clone();
            let devs_multi = connected_devices.clone();
            let act_multi = active_device_idx.clone();
            let pm_multi = plugin_manager.clone();
            let nh_multi = native_host.clone();
            let can_multi = canvas.clone();
            glib::spawn_future_local(async move {
                while let Ok((dkey, parent_slot, step)) = multi_ui_rx.recv().await {
                    let is_gui = dkey
                        == active_device_key_for(
                            &devs_multi,
                            &act_multi,
                            prof_multi.borrow().device_kind,
                        );
                    match step {
                        MultiActionStep::SwitchPage { target } => {
                            let nav = match target.as_str() {
                                "next" => PageNav::Next { wrap: false },
                                "prev" => PageNav::Prev { wrap: false },
                                num => PageNav::Index(num.parse::<usize>().unwrap_or(1).saturating_sub(1)),
                            };
                            disp_multi(
                                dkey,
                                "multi".into(),
                                vec![HostCommand::SwitchPage {
                                    nav,
                                    target_device_key: None,
                                }],
                                None,
                            );
                        }
                        MultiActionStep::Brightness { percent } => {
                            disp_multi(
                                dkey,
                                "multi".into(),
                                vec![HostCommand::SetBrightness(BrightnessOp::Set(percent))],
                                None,
                            );
                        }
                        MultiActionStep::TriggerKey { key_index } => {
                            let slot = format!("key_{key_index}");
                            if is_gui {
                                can_multi.pulse_key_press(key_index, 130);
                            }
                            if nh_multi.has_slot(&dkey, &slot) {
                                let (cmds, updated) = nh_multi.handle_key_event(&dkey, &slot, true);
                                disp_multi(dkey.clone(), slot.clone(), cmds, updated);
                                let nh_up = nh_multi.clone();
                                let disp_up = disp_multi.clone();
                                let dkey_up = dkey.clone();
                                glib::timeout_add_local_once(
                                    std::time::Duration::from_millis(100),
                                    move || {
                                        let (cmds2, upd2) = nh_up.handle_key_event(&dkey_up, &slot, false);
                                        disp_up(dkey_up, slot, cmds2, upd2);
                                    },
                                );
                            } else {
                                let dev_kind = devs_multi
                                    .borrow()
                                    .iter()
                                    .find(|d| d.stable_key() == dkey)
                                    .map(|d| d.kind)
                                    .unwrap_or_else(|| prof_multi.borrow().device_kind);
                                let is_bridge = if is_gui {
                                    prof_multi
                                        .borrow()
                                        .current_page()
                                        .and_then(|p| p.keys.get(&key_index))
                                        .map(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
                                        .unwrap_or(false)
                                } else {
                                    let list = profs_multi.borrow();
                                    find_profile_idx_for_device(
                                        &list,
                                        &act_by_dev_multi.borrow(),
                                        &dkey,
                                        dev_kind,
                                    )
                                    .and_then(|i| list[i].current_page())
                                    .and_then(|p| p.keys.get(&key_index))
                                    .map(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
                                    .unwrap_or(false)
                                };
                                if is_bridge {
                                    let scoped = scoped_bridge_slot(&dkey, &slot);
                                    pm_multi.borrow().bridge.send_key_event(&scoped, true);
                                    let pm_up = pm_multi.clone();
                                    glib::timeout_add_local_once(
                                        std::time::Duration::from_millis(110),
                                        move || {
                                            pm_up.borrow().bridge.send_key_event(&scoped, false);
                                        },
                                    );
                                }
                            }
                        }
                        MultiActionStep::PluginAction {
                            step_id,
                            plugin_id,
                            action_id,
                            settings,
                            ..
                        } => {
                            if step_id.is_empty() || plugin_id.is_empty() || action_id.is_empty() {
                                continue;
                            }
                            if nh_multi.is_native_plugin(&plugin_id) {
                                // Clock inside Multi-Action is a live display step: do not toggle
                                // Digital/Analog on press so stacked actions (e.g. Return Home) run cleanly.
                                if action_id == "ballista.clock" {
                                    continue;
                                }
                                let vbase = MultiActionStep::virtual_multi_base_slot(
                                    &parent_slot,
                                    &step_id,
                                );
                                if !nh_multi.has_slot(&dkey, &vbase) {
                                    nh_multi.ensure_virtual_slot(
                                        &dkey,
                                        &vbase,
                                        &plugin_id,
                                        &action_id,
                                        settings,
                                    );
                                }
                                let (cmds, upd) = nh_multi.handle_key_event(&dkey, &vbase, true);
                                disp_multi(dkey.clone(), vbase.clone(), cmds, upd);
                                let nh_up = nh_multi.clone();
                                let disp_up = disp_multi.clone();
                                let dkey_up = dkey.clone();
                                glib::timeout_add_local_once(
                                    std::time::Duration::from_millis(110),
                                    move || {
                                        let (c2, u2) = nh_up.handle_key_event(&dkey_up, &vbase, false);
                                        disp_up(dkey_up, vbase, c2, u2);
                                    },
                                );
                                continue;
                            }
                            let virtual_slot = MultiActionStep::virtual_bridge_slot(
                                &dkey,
                                &parent_slot,
                                &step_id,
                            );
                            let pm = pm_multi.borrow();
                            // If this virtual slot isn't live yet (e.g. first run before sync), register it first
                            if pm.get_live_config_rows(&virtual_slot).is_none() {
                                let dev_kind = devs_multi
                                    .borrow()
                                    .iter()
                                    .find(|d| d.stable_key() == dkey)
                                    .map(|d| d.kind)
                                    .unwrap_or_else(|| prof_multi.borrow().device_kind);
                                pm.bridge.create_action_for_device(
                                    &virtual_slot,
                                    &plugin_id,
                                    &action_id,
                                    settings,
                                    crate::core::plugin_bridge::CreateActionDeviceInfo::from_kind(dev_kind),
                                );
                            }
                            pm.bridge.send_key_event(&virtual_slot, true);
                            drop(pm);
                            let pm_up = pm_multi.clone();
                            glib::timeout_add_local_once(
                                std::time::Duration::from_millis(110),
                                move || {
                                    pm_up.borrow().bridge.send_key_event(&virtual_slot, false);
                                },
                            );
                        }
                        _ => {}
                    }
                }
            });
        }

        // On-demand 60 FPS burst loop for silky-smooth native animations (e.g. Calendar scroll wheel)
        // and future fast native widgets — sleeps completely (0 wakeups) whenever idle.
        {
            let nh_fast = native_host.clone();
            let disp_fast = dispatch_native.clone();
            let sys_sleep_fast = system_sleeping.clone();
            let locked_fast = screen_locked.clone();
            let sleep_decks_fast = deck_sleeping.clone();
            let fast_tick_active = Rc::new(Cell::new(false));
            glib::spawn_future_local(async move {
                while fast_tick_rx.recv().await.is_ok() {
                    if fast_tick_active.get() {
                        continue;
                    }
                    fast_tick_active.set(true);
                    let active_flag = fast_tick_active.clone();
                    let nh_f = nh_fast.clone();
                    let disp_f = disp_fast.clone();
                    let sys_f = sys_sleep_fast.clone();
                    let lock_f = locked_fast.clone();
                    let sleep_f = sleep_decks_fast.clone();
                    glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
                        if sys_f.get() || lock_f.get() || !nh_f.wants_fast_tick() {
                            active_flag.set(false);
                            return glib::ControlFlow::Break;
                        }
                        let sleeping_snap = sleep_f.borrow();
                        for (dev_key, slot, cmds) in nh_f.tick_due() {
                            if sleeping_snap.get(&dev_key).copied().unwrap_or(false) {
                                continue;
                            }
                            let upd = if cmds
                                .iter()
                                .any(|c| matches!(c, crate::native_sdk::HostCommand::PersistSettings))
                            {
                                nh_f.get_slot_settings(&dev_key, &slot)
                            } else {
                                None
                            };
                            disp_f(dev_key, slot, cmds, upd);
                        }
                        if !nh_f.wants_fast_tick() {
                            active_flag.set(false);
                            glib::ControlFlow::Break
                        } else {
                            glib::ControlFlow::Continue
                        }
                    });
                }
            });
        }

        // Native Plugin Periodic Tick Loop (250ms cadence across ALL connected decks simultaneously!)
        {
            let nh_tick = native_host.clone();
            let disp_tick = dispatch_native.clone();
            let sys_sleep_tick = system_sleeping.clone();
            let locked_tick = screen_locked.clone();
            let sleep_decks_tick = deck_sleeping.clone();
            let fast_tx_tick = fast_tick_tx.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
                if sys_sleep_tick.get() || locked_tick.get() {
                    return glib::ControlFlow::Continue;
                }
                let sleeping_snap = sleep_decks_tick.borrow();
                for (dev_key, slot, cmds) in nh_tick.tick_due() {
                    if sleeping_snap.get(&dev_key).copied().unwrap_or(false) {
                        continue;
                    }
                    let upd = if cmds.iter().any(|c| matches!(c, crate::native_sdk::HostCommand::PersistSettings)) {
                        nh_tick.get_slot_settings(&dev_key, &slot)
                    } else {
                        None
                    };
                    disp_tick(dev_key, slot, cmds, upd);
                }
                if nh_tick.wants_fast_tick() {
                    let _ = fast_tx_tick.try_send(());
                }
                glib::ControlFlow::Continue
            });
        }

        // Wire Multi-Action Step Sequence Editor saves (with virtual plugin slot sync + focus-safe updates)
        {
            let prof_ms = profile.clone();
            let nh_ms = native_host.clone();
            let pm_ms = plugin_manager.clone();
            let can_ms = canvas.clone();
            let insp_ms = inspector.clone();
            let hw_ms = hardware_manager.clone();
            let devs_ms = connected_devices.clone();
            let act_ms = active_device_idx.clone();
            let persist_ms = persist_profiles.clone();
            inspector.on_multi_steps_changed.borrow_mut().replace(std::boxed::Box::new(
                move |slot, state_key, mut steps, rebuild_ui| {
                    // Ensure every PluginAction step carries a stable unique step_id
                    for st in &mut steps {
                        if let MultiActionStep::PluginAction { step_id, .. } = st {
                            if step_id.is_empty() {
                                *step_id = MultiActionStep::generate_step_id();
                            }
                        }
                    }

                    let target = parse_slot_target(&slot);
                    let dkey = active_device_key_for(&devs_ms, &act_ms, prof_ms.borrow().device_kind);
                    let steps_val = serde_json::to_value(&steps).unwrap_or(serde_json::json!([]));
                    let mut updates = HashMap::new();
                    updates.insert(state_key.clone(), steps_val.clone());

                    let mut prev_steps: Vec<MultiActionStep> = Vec::new();
                    let mut cleared_icon_source = false;
                    let icon_key = if state_key == "steps_b" {
                        "icon_step_b"
                    } else {
                        "icon_step"
                    };
                    {
                        let mut prof = prof_ms.borrow_mut();
                        if let Some(page) = prof.current_page_mut() {
                            if let Some(act) = match target {
                                InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                            } {
                                prev_steps = act
                                    .raw_settings
                                    .get(&state_key)
                                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                                    .unwrap_or_default();
                                act.raw_settings.insert(state_key.clone(), steps_val);

                                // If the step chosen as "Use Action Icon" was removed, reset cleanly to default Multi-Action icon
                                if let Some(cur_src) = act
                                    .raw_settings
                                    .get(icon_key)
                                    .and_then(|v| v.as_str())
                                    .filter(|s| !s.is_empty())
                                    .map(|s| s.to_string())
                                {
                                    let still_exists = if let Some(app_id) = cur_src.strip_prefix("app:") {
                                        steps.iter().any(|st| matches!(st, MultiActionStep::LaunchApp { desktop_id, .. } if desktop_id == app_id))
                                    } else {
                                        steps.iter().any(|st| matches!(st, MultiActionStep::PluginAction { step_id, .. } if step_id == &cur_src))
                                    };
                                    if !still_exists {
                                        act.raw_settings.remove(icon_key);
                                        if !act.active_appearance().custom_icon_override {
                                            act.appearance.icon_path = None;
                                            act.appearance.bg_color = None;
                                            if !act.appearance.custom_title_override
                                                && act.appearance.title.is_empty()
                                                && !act.appearance.has_plugin_labels()
                                            {
                                                act.appearance.title = "Multi-Action".to_string();
                                                act.appearance.show_title = true;
                                            }
                                            for st in act.states.iter_mut() {
                                                if !st.custom_icon_override {
                                                    st.icon_path = None;
                                                    st.bg_color = None;
                                                    if !st.custom_title_override
                                                        && st.title.is_empty()
                                                        && !st.has_plugin_labels()
                                                    {
                                                        st.title = "Multi-Action".to_string();
                                                        st.show_title = true;
                                                    }
                                                }
                                            }
                                        }
                                        cleared_icon_source = true;
                                    }
                                }
                            }
                        }
                    }

                    if cleared_icon_source {
                        updates.insert(icon_key.to_string(), serde_json::Value::Null);
                    }

                    // Sync added/removed virtual bridge or native slots for PluginAction steps
                    {
                        let pm = pm_ms.borrow();
                        let new_ids: std::collections::HashSet<&str> = steps
                            .iter()
                            .filter_map(|s| match s {
                                MultiActionStep::PluginAction { step_id, .. } => Some(step_id.as_str()),
                                _ => None,
                            })
                            .collect();
                        let old_ids: std::collections::HashSet<&str> = prev_steps
                            .iter()
                            .filter_map(|s| match s {
                                MultiActionStep::PluginAction { step_id, .. } => Some(step_id.as_str()),
                                _ => None,
                            })
                            .collect();
                        for old_id in old_ids.difference(&new_ids) {
                            let vbase = MultiActionStep::virtual_multi_base_slot(&slot, old_id);
                            nh_ms.destroy_slot(&dkey, &vbase);
                            let vslot = MultiActionStep::virtual_bridge_slot(&dkey, &slot, old_id);
                            pm.bridge.destroy_action(&vslot);
                            pm.clear_live_config_rows(&vslot);
                            MULTI_VIRTUAL_VISUALS.with(|m| {
                                m.borrow_mut().remove(&vslot);
                            });
                        }
                        for st in &steps {
                            if let MultiActionStep::PluginAction {
                                step_id,
                                plugin_id,
                                action_id,
                                settings,
                                ..
                            } = st
                            {
                                if !old_ids.contains(step_id.as_str())
                                    && !plugin_id.is_empty()
                                    && !action_id.is_empty()
                                {
                                    if nh_ms.is_native_plugin(plugin_id) {
                                        let vbase = MultiActionStep::virtual_multi_base_slot(
                                            &slot, step_id,
                                        );
                                        nh_ms.ensure_virtual_slot(
                                            &dkey,
                                            &vbase,
                                            plugin_id,
                                            action_id,
                                            settings.clone(),
                                        );
                                    } else {
                                        let vslot = MultiActionStep::virtual_bridge_slot(
                                            &dkey, &slot, step_id,
                                        );
                                        let dev_kind = prof_ms.borrow().device_kind;
                                        pm.bridge.create_action_for_device(
                                            &vslot,
                                            plugin_id,
                                            action_id,
                                            settings.clone(),
                                            crate::core::plugin_bridge::CreateActionDeviceInfo::from_kind(dev_kind),
                                        );
                                    }
                                }
                            }
                        }
                    }

                    let _ = nh_ms.update_slot_settings(&dkey, &slot, updates);
                    persist_ms();
                    let prof = prof_ms.borrow();
                    if cleared_icon_source {
                        can_ms.render_profile_page(&prof);
                        if let Some(act) = get_target_ref(&prof, target) {
                            insp_ms.update_preview_only(act);
                        }
                    } else {
                        can_ms.redraw_native_slot(&slot);
                        insp_ms.redraw_native_preview(&slot);
                    }
                    if rebuild_ui {
                        if let Some(act) = get_target_ref(&prof, target) {
                            insp_ms.render_multi_action_editor(&slot, act);
                        }
                    }
                    // If this Multi-Action currently mirrors a cached live-frame plugin step, re-push it cleanly
                    let mirrored_frame = get_target_ref(&prof, target)
                        .filter(|a| !a.active_appearance().custom_icon_override)
                        .and_then(|a| {
                            let sid = active_multi_icon_step_id(a)?;
                            let vslot = MultiActionStep::virtual_bridge_slot(&dkey, &slot, &sid);
                            let frame = MULTI_VIRTUAL_VISUALS
                                .with(|m| m.borrow().get(&vslot).and_then(|v| v.live_frame.clone()))?;
                            Some((frame, a.active_appearance().clone()))
                        });
                    if let Some(((rgba, w, h), app)) = mirrored_frame {
                        if let Some(tex) = can_ms.update_live_slot_frame(&slot, &rgba, w, h) {
                            insp_ms.update_live_preview_texture(&tex);
                        }
                        let devs = devs_ms.borrow();
                        if let Some(dev) = devs.get(*act_ms.borrow()) {
                            hw_ms.borrow().push_live_frame(
                                &dev.dev_path,
                                dev.kind,
                                &slot,
                                rgba,
                                w,
                                h,
                                Some(app),
                            );
                        }
                    } else {
                        let devs = devs_ms.borrow();
                        if let Some(dev) = devs.get(*act_ms.borrow()) {
                            hw_ms
                                .borrow()
                                .sync_single_slot(&dev.dev_path, &dkey, dev.kind, &prof, &slot);
                        }
                    }
                },
            ));
        }

        // Wire Multi-Action "Use Action Icon" Toggle (mirrors live static/GIF/animated plugin icons, native Cairo widgets like Clock, or App icons)
        {
            let prof_mi = profile.clone();
            let nh_mi = native_host.clone();
            let can_mi = canvas.clone();
            let insp_mi = inspector.clone();
            let hw_mi = hardware_manager.clone();
            let devs_mi = connected_devices.clone();
            let act_mi = active_device_idx.clone();
            let persist_mi = persist_profiles.clone();
            inspector
                .on_multi_icon_toggled
                .borrow_mut()
                .replace(std::boxed::Box::new(move |slot, icon_key, next_source| {
                    let target = parse_slot_target(&slot);
                    let dkey = active_device_key_for(&devs_mi, &act_mi, prof_mi.borrow().device_kind);
                    let mut cached_live_frame: Option<(std::sync::Arc<Vec<u8>>, u32, u32)> = None;
                    let mut native_icon_update: Option<serde_json::Value> = None;

                    {
                        let mut prof = prof_mi.borrow_mut();
                        if let Some(page) = prof.current_page_mut() {
                            if let Some(act) = match target {
                                InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                            } {
                                let target_state_idx = if icon_key == "icon_step_b" { 1 } else { 0 };
                                match next_source {
                                    None => {
                                        act.raw_settings.remove(&icon_key);
                                        native_icon_update = Some(serde_json::Value::Null);
                                        let reset_app = |app: &mut KeyAppearance| {
                                            if !app.custom_icon_override {
                                                app.icon_path = None;
                                                app.bg_color = None;
                                                if !app.custom_title_override
                                                    && app.title.is_empty()
                                                    && !app.has_plugin_labels()
                                                {
                                                    app.title = "Multi-Action".to_string();
                                                    app.show_title = true;
                                                }
                                            }
                                        };
                                        reset_app(&mut act.appearance);
                                        if let Some(st) = act.states.get_mut(target_state_idx) {
                                            reset_app(st);
                                        }
                                    }
                                    Some(ref src) => {
                                        act.raw_settings
                                            .insert(icon_key.clone(), serde_json::json!(src));
                                        native_icon_update = Some(serde_json::json!(src));
                                        let mut resolved_icon: Option<String> = None;
                                        let mut resolved_scale: Option<u32> = None;
                                        let mut resolved_bg: Option<String> = None;
                                        let mut is_native_cairo_step = false;

                                        if let Some(app_desktop_id) = src.strip_prefix("app:") {
                                            let apps = insp_mi.installed_apps.borrow();
                                            if let Some(found) = apps.iter().find(|a| a.desktop_id == app_desktop_id) {
                                                resolved_icon = super::canvas::resolve_icon_path(&found.icon, 128);
                                            }
                                        } else {
                                            let seq_key = if icon_key == "icon_step_b" { "steps_b" } else { "steps" };
                                            let steps: Vec<MultiActionStep> = act
                                                .raw_settings
                                                .get(seq_key)
                                                .and_then(|v| serde_json::from_value(v.clone()).ok())
                                                .unwrap_or_default();

                                            if let Some((pid, aid, st_settings)) =
                                                steps.iter().find_map(|st| match st {
                                                    MultiActionStep::PluginAction {
                                                        step_id,
                                                        plugin_id,
                                                        action_id,
                                                        settings,
                                                        ..
                                                    } if step_id == src
                                                        && nh_mi.is_native_plugin(plugin_id) =>
                                                    {
                                                        Some((
                                                            plugin_id.clone(),
                                                            action_id.clone(),
                                                            settings.clone(),
                                                        ))
                                                    }
                                                    _ => None,
                                                })
                                            {
                                                let vbase = MultiActionStep::virtual_multi_base_slot(
                                                    &slot, src,
                                                );
                                                nh_mi.ensure_virtual_slot(
                                                    &dkey,
                                                    &vbase,
                                                    &pid,
                                                    &aid,
                                                    st_settings,
                                                );
                                                is_native_cairo_step = true;
                                            } else {
                                                let vslot = MultiActionStep::virtual_bridge_slot(&dkey, &slot, src);
                                                if let Some(vis) =
                                                    MULTI_VIRTUAL_VISUALS.with(|m| m.borrow().get(&vslot).cloned())
                                                {
                                                    let (active_media, active_scale) = vis.active_media();
                                                    resolved_bg = vis.bg_color;
                                                    if active_media.is_some() {
                                                        resolved_icon = active_media;
                                                        resolved_scale = active_scale;
                                                    } else if let Some(frame) = vis.live_frame {
                                                        cached_live_frame = Some(frame);
                                                    }
                                                }
                                                // If virtual slot hasn't emitted media/frame yet, fall back cleanly to the step's sidebar icon
                                                if resolved_icon.is_none() && cached_live_frame.is_none() {
                                                    if let Some(icon_hint) = steps.iter().find_map(|st| match st {
                                                        MultiActionStep::PluginAction { step_id, icon_name, .. }
                                                            if step_id == src && !icon_name.is_empty() =>
                                                        {
                                                            Some(icon_name.clone())
                                                        }
                                                        _ => None,
                                                    }) {
                                                        resolved_icon = super::canvas::resolve_icon_path(&icon_hint, 128);
                                                    }
                                                }
                                            }
                                        }

                                        let apply_app = |app: &mut KeyAppearance| {
                                            app.custom_icon_override = false;
                                            app.icon_path = resolved_icon.clone();
                                            if let Some(sc) = resolved_scale {
                                                app.icon_scale = sc;
                                            }
                                            app.bg_color = resolved_bg.clone();
                                            if is_native_cairo_step && !app.custom_title_override {
                                                // Hide default "Multi-Action" text so live Clock date/time renders cleanly
                                                if app.title == "Multi-Action" {
                                                    app.title.clear();
                                                    app.show_title = false;
                                                }
                                            }
                                        };
                                        if target_state_idx == act.current_state {
                                            apply_app(&mut act.appearance);
                                        }
                                        if let Some(st) = act.states.get_mut(target_state_idx) {
                                            apply_app(st);
                                        } else if target_state_idx == 0 {
                                            apply_app(&mut act.appearance);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if let Some(val) = native_icon_update {
                        let mut upd = HashMap::new();
                        upd.insert(icon_key.clone(), val);
                        let _ = nh_mi.update_slot_settings(&dkey, &slot, upd);
                    }

                    persist_mi();
                    let prof = prof_mi.borrow();
                    can_mi.render_profile_page(&prof);
                    can_mi.redraw_native_slot(&slot);
                    if let Some(act) = get_target_ref(&prof, target) {
                        insp_mi.render_multi_action_editor(&slot, act);
                        insp_mi.update_preview_only(act);
                    }
                    insp_mi.redraw_native_preview(&slot);
                    if let Some((rgba, w, h)) = cached_live_frame {
                        if let Some(tex) = can_mi.update_live_slot_frame(&slot, &rgba, w, h) {
                            insp_mi.update_live_preview_texture(&tex);
                        }
                        if let Some(act) = get_target_ref(&prof, target) {
                            let app = act.active_appearance().clone();
                            let devs = devs_mi.borrow();
                            if let Some(dev) = devs.get(*act_mi.borrow()) {
                                hw_mi.borrow().push_live_frame(
                                    &dev.dev_path,
                                    dev.kind,
                                    &slot,
                                    rgba,
                                    w,
                                    h,
                                    Some(app),
                                );
                            }
                        }
                    } else {
                        let devs = devs_mi.borrow();
                        if let Some(dev) = devs.get(*act_mi.borrow()) {
                            hw_mi
                                .borrow()
                                .sync_single_slot(&dev.dev_path, &dkey, dev.kind, &prof, &slot);
                        }
                    }
                }));
        }

        // Wire Multi-Action Plugin Step Settings Configure Modal
        {
            let win_cfg = window.clone();
            let pm_cfg = plugin_manager.clone();
            let nh_cfg = native_host.clone();
            let disp_cfg = dispatch_native.clone();
            let devs_cfg = connected_devices.clone();
            let act_cfg = active_device_idx.clone();
            let prof_cfg = profile.clone();
            let active_step_cfg = active_step_settings.clone();
            inspector
                .on_configure_multi_step
                .borrow_mut()
                .replace(std::boxed::Box::new(move |req| {
                    let dkey = active_device_key_for(
                        &devs_cfg,
                        &act_cfg,
                        prof_cfg.borrow().device_kind,
                    );
                    let virtual_slot = MultiActionStep::virtual_bridge_slot(
                        &dkey,
                        &req.parent_slot,
                        &req.step_id,
                    );
                    if nh_cfg.is_native_plugin(&req.plugin_id) {
                        let vbase = MultiActionStep::virtual_multi_base_slot(
                            &req.parent_slot,
                            &req.step_id,
                        );
                        nh_cfg.ensure_virtual_slot(
                            &dkey,
                            &vbase,
                            &req.plugin_id,
                            &req.action_id,
                            req.settings.clone(),
                        );
                        let initial_rows = nh_cfg.config_rows(&dkey, &vbase).unwrap_or_default();
                        let nh_chg = nh_cfg.clone();
                        let disp_chg = disp_cfg.clone();
                        let dkey_chg = dkey.clone();
                        let vbase_chg = vbase.clone();
                        let on_row_changed: super::plugin_settings::NativeStepRowChangedCb =
                            Rc::new(move |row_idx, selected, active, text, color, value| {
                                let (cmds, updated) = nh_chg.on_config_changed(
                                    &dkey_chg,
                                    &vbase_chg,
                                    row_idx,
                                    ConfigChange {
                                        selected,
                                        active,
                                        text,
                                        value,
                                        color,
                                    },
                                );
                                disp_chg(dkey_chg.clone(), vbase_chg.clone(), cmds, updated);
                            });
                        let nh_btn = nh_cfg.clone();
                        let disp_btn = disp_cfg.clone();
                        let dkey_btn = dkey.clone();
                        let vbase_btn = vbase.clone();
                        let on_button_clicked: super::plugin_settings::NativeStepButtonClickedCb =
                            Rc::new(move |row_idx| {
                                let (cmds, updated) =
                                    nh_btn.on_button_clicked(&dkey_btn, &vbase_btn, row_idx);
                                disp_btn(dkey_btn.clone(), vbase_btn.clone(), cmds, updated);
                            });
                        super::plugin_settings::open_native_action_step_settings_dialog(
                            &win_cfg,
                            &virtual_slot,
                            &req.plugin_name,
                            &req.action_name,
                            initial_rows,
                            on_row_changed,
                            on_button_clicked,
                            pm_cfg.clone(),
                            active_step_cfg.clone(),
                        );
                        return;
                    }
                    // Ensure the live external plugin action instance exists on this virtual slot
                    if pm_cfg.borrow().get_live_config_rows(&virtual_slot).is_none() {
                        let dev_kind = prof_cfg.borrow().device_kind;
                        pm_cfg.borrow().bridge.create_action_for_device(
                            &virtual_slot,
                            &req.plugin_id,
                            &req.action_id,
                            req.settings.clone(),
                            crate::core::plugin_bridge::CreateActionDeviceInfo::from_kind(dev_kind),
                        );
                    }
                    super::plugin_settings::open_action_step_settings_dialog(
                        &win_cfg,
                        &virtual_slot,
                        &req.plugin_name,
                        &req.action_name,
                        pm_cfg.clone(),
                        active_step_cfg.clone(),
                    );
                }));
        }

        let pm_row = plugin_manager.clone();
        let nh_row = native_host.clone();
        let disp_row = dispatch_native.clone();
        let devs_row = connected_devices.clone();
        let act_row = active_device_idx.clone();
        let prof_row = profile.clone();
        inspector.on_config_row_changed.borrow_mut().replace(std::boxed::Box::new(move |slot, index, selected, active, text, color, value| {
            let dkey = active_device_key_for(&devs_row, &act_row, prof_row.borrow().device_kind);
            if nh_row.has_slot(&dkey, &slot) {
                let (cmds, updated) = nh_row.on_config_changed(
                    &dkey,
                    &slot,
                    index,
                    ConfigChange {
                        selected,
                        active,
                        text,
                        value,
                        color,
                    },
                );
                disp_row(dkey, slot, cmds, updated);
            } else {
                pm_row.borrow().bridge.set_action_config_row(
                    &scoped_bridge_slot(&dkey, &slot),
                    index,
                    selected,
                    active,
                    text,
                    color,
                    value,
                );
            }
        }));

        let pm_btn = plugin_manager.clone();
        let nh_btn = native_host.clone();
        let disp_btn = dispatch_native.clone();
        let devs_btn = connected_devices.clone();
        let act_btn = active_device_idx.clone();
        let prof_btn = profile.clone();
        inspector.on_config_button_clicked.borrow_mut().replace(std::boxed::Box::new(move |slot, index| {
            let dkey = active_device_key_for(&devs_btn, &act_btn, prof_btn.borrow().device_kind);
            if nh_btn.has_slot(&dkey, &slot) {
                let (cmds, updated) = nh_btn.on_button_clicked(&dkey, &slot, index);
                disp_btn(dkey, slot, cmds, updated);
            } else {
                pm_btn
                    .borrow()
                    .bridge
                    .trigger_action_config_button(&scoped_bridge_slot(&dkey, &slot), index);
            }
        }));

        // Unified Action Assignment Helper (used by Sidebar click, post-install Sidebar, and Drag & Drop)
        let assign_action: Rc<dyn Fn(InspectorTarget, super::sidebar::SelectedAction, bool)> = {
            let prof_assign = profile.clone();
            let canvas_assign = canvas.clone();
            let insp_assign = inspector.clone();
            let hw_assign = hardware_manager.clone();
            let devs_assign = connected_devices.clone();
            let act_assign = active_device_idx.clone();
            let pm_assign = plugin_manager.clone();
            let nh_assign = native_host.clone();
            let disp_assign = dispatch_native.clone();
            let persist_assign = persist_profiles.clone();

            Rc::new(move |mut target, sel, mut select_in_ui| {
                // Enforce Action Button Type Exclusivity (`TargetCaps`):
                // - Direct drag-and-drop onto an incompatible slot is refused cleanly.
                // - Right-click "Add" auto-targets a compatible slot on the active deck when available.
                let is_native = nh_assign.is_native_plugin(&sel.plugin_id);
                let caps = if is_native {
                    nh_assign.action_caps(&sel.plugin_id, &sel.action_id)
                } else {
                    sel.caps
                };
                let target_surface = match target {
                    InspectorTarget::Key(_) => crate::native_sdk::SlotSurface::Key,
                    InspectorTarget::Dial(_) => crate::native_sdk::SlotSurface::Dial,
                    InspectorTarget::Touchscreen => crate::native_sdk::SlotSurface::Touchscreen,
                };
                if !caps.supports(target_surface) {
                    if select_in_ui {
                        // Direct drag-and-drop onto an incompatible surface: hard reject!
                        return;
                    }
                    // Sidebar right-click "Add": auto-route to the first empty compatible slot if the device supports it
                    let dev_kind = devs_assign
                        .borrow()
                        .get(*act_assign.borrow())
                        .map(|d| d.kind)
                        .unwrap_or(DeviceKind::StreamDeckPlus);
                    let prof = prof_assign.borrow();
                    let redirected = if caps.touch_strip && dev_kind.has_touchscreen() {
                        Some(InspectorTarget::Touchscreen)
                    } else if caps.dials && dev_kind.has_dials() {
                        let d_idx = (0..dev_kind.dial_count())
                            .find(|d| {
                                prof.current_page()
                                    .map(|pg| !pg.dial_actions.contains_key(d))
                                    .unwrap_or(true)
                            })
                            .unwrap_or(0);
                        Some(InspectorTarget::Dial(d_idx))
                    } else if caps.keys && dev_kind.total_keys() > 0 {
                        let k_idx = (0..dev_kind.total_keys())
                            .find(|k| {
                                prof.current_page()
                                    .map(|pg| !pg.keys.contains_key(k))
                                    .unwrap_or(true)
                            })
                            .unwrap_or(0);
                        Some(InspectorTarget::Key(k_idx))
                    } else {
                        None
                    };
                    drop(prof);
                    if let Some(next_target) = redirected {
                        target = next_target;
                        select_in_ui = true;
                    } else {
                        tracing::info!(
                            "Action '{}' requires {:?} which is unavailable on {:?}",
                            sel.action_name,
                            caps,
                            dev_kind
                        );
                        return;
                    }
                }

                let dkey = active_device_key_for(&devs_assign, &act_assign, prof_assign.borrow().device_kind);
                let slot = format_target_slot(target);
                let scoped_slot = scoped_bridge_slot(&dkey, &slot);
                nh_assign.destroy_slot(&dkey, &slot);
                let stamp_prefix = format!("{scoped_slot}#s");
                BRIDGE_MEDIA_STAMPS.with(|m| {
                    m.borrow_mut().retain(|k, _| k != &scoped_slot && !k.starts_with(&stamp_prefix));
                });
                {
                    let pm = pm_assign.borrow();
                    if let Some(old_act) = get_target_ref(&prof_assign.borrow(), target) {
                        if old_act.action_id == "ballista.multi_action" {
                            destroy_multi_action_virtual_slots(&dkey, &slot, old_act, &pm, &nh_assign);
                        }
                    }
                    pm.bridge.destroy_action(&scoped_slot);
                    pm.clear_live_config_rows(&scoped_slot);
                    clear_slot_transition(&scoped_slot);
                }

                let mut action = KeyAction::new(&sel.plugin_id, &sel.plugin_name, &sel.action_id, &sel.action_name);

                if is_native {
                    if let Some(desc) = nh_assign.find_descriptor(&sel.plugin_id, &sel.action_id) {
                        if desc.title_editable.supports(target_surface) {
                            if target_surface == crate::native_sdk::SlotSurface::Dial && sel.action_id == "ballista.hotkey" {
                                action.appearance.title = "Hotkey & Text".to_string();
                                action.appearance.show_title = true;
                                action.appearance.vertical_align = crate::models::TextVerticalAlign::Top;
                            } else {
                                action.appearance.title = desc.default_title.clone();
                                action.appearance.show_title = !desc.default_title.is_empty();
                            }
                        } else {
                            action.appearance.title.clear();
                            action.appearance.show_title = false;
                        }
                        if let Some(st) = action.states.first_mut() {
                            st.title = action.appearance.title.clone();
                            st.show_title = action.appearance.show_title;
                            st.vertical_align = action.appearance.vertical_align;
                        }
                    }
                } else {
                    let action_stem = sel.action_id.split("::").last().unwrap_or(&sel.action_id);
                    let (show_labels, mut states) = {
                        let pm = pm_assign.borrow();
                        let (sl, _) = pm.get_action_label_policy(&sel.plugin_id, &sel.action_id);
                        let st = pm.resolve_action_states(&sel.plugin_id, action_stem);
                        (sl, st)
                    };
                    if !matches!(target, InspectorTarget::Key(_)) && states.len() > 1 {
                        states.truncate(1);
                    }
                    if target == InspectorTarget::Touchscreen {
                        // Touch Strip `icon_path` stores the user's standalone Touch Strip Wallpaper;
                        // never auto-seed it with a plugin's fallback store `icon.png`.
                        for st in &mut states {
                            st.icon_path = None;
                            st.custom_icon_override = false;
                        }
                    }
                    if !states.is_empty() {
                        action.appearance = states[0].clone();
                        action.states = states;
                        action.current_state = 0;
                    } else if show_labels {
                        action.appearance.title = sel.action_name.clone();
                    } else {
                        action.appearance.title.clear();
                        action.appearance.show_title = false;
                        if let Some(st) = action.states.first_mut() {
                            st.title.clear();
                            st.show_title = false;
                        }
                    }
                    if !sel.icon_name.is_empty() {
                        action.parameters.insert("icon_name".into(), sel.icon_name.clone());
                    }
                }

                let merged_settings = action.merged_settings_json();
                let assign_dev_kind = devs_assign
                    .borrow()
                    .get(*act_assign.borrow())
                    .map(|d| d.kind)
                    .unwrap_or_else(|| prof_assign.borrow().device_kind);
                let mut masked_dial_indices: Vec<usize> = Vec::new();
                {
                    let mut prof = prof_assign.borrow_mut();
                    if let Some(page) = prof.current_page_mut() {
                        match target {
                            InspectorTarget::Key(k) => {
                                page.keys.insert(k, action);
                            }
                            InspectorTarget::Dial(d) => {
                                page.dial_actions.insert(d, action);
                            }
                            InspectorTarget::Touchscreen => {
                                // Preserve any user-configured Touch Strip wallpaper & background color
                                if let Some(prev) = page.touchscreen_action.as_ref() {
                                    let prev_app = prev.active_appearance();
                                    if action.appearance.bg_color.is_none() {
                                        action.appearance.bg_color = prev_app.bg_color.clone();
                                    }
                                    if action.appearance.icon_path.is_none() {
                                        action.appearance.icon_path = prev_app.icon_path.clone();
                                    }
                                    if let Some(st) = action.states.first_mut() {
                                        st.bg_color = action.appearance.bg_color.clone();
                                        st.icon_path = action.appearance.icon_path.clone();
                                    }
                                }
                                masked_dial_indices = page.dial_actions.keys().copied().collect();
                                page.touchscreen_action = Some(action);
                            }
                        }
                    }
                }

                // Option A: When a Touch Strip action is assigned, cleanly stop any masked per-dial runtimes
                if target == InspectorTarget::Touchscreen && !masked_dial_indices.is_empty() {
                    let pm = pm_assign.borrow();
                    for d_idx in masked_dial_indices {
                        let d_slot = format!("dial_{d_idx}");
                        let d_scoped = scoped_bridge_slot(&dkey, &d_slot);
                        nh_assign.destroy_slot(&dkey, &d_slot);
                        pm.bridge.destroy_action(&d_scoped);
                        pm.clear_live_config_rows(&d_scoped);
                    }
                }

                if is_native {
                    let emitted = {
                        let prof = prof_assign.borrow();
                        prof.current_page()
                            .map(|pg| nh_assign.sync_page(&dkey, pg))
                            .unwrap_or_default()
                    };
                    for (s, cmds) in emitted {
                        let upd = nh_assign.get_slot_settings(&dkey, &s);
                        disp_assign(dkey.clone(), s, cmds, upd);
                    }
                } else if !sel.plugin_id.is_empty() && sel.plugin_id != "system" {
                    pm_assign.borrow().bridge.create_action_for_device(
                        &scoped_slot,
                        &sel.plugin_id,
                        &sel.action_id,
                        merged_settings,
                        crate::core::plugin_bridge::CreateActionDeviceInfo::from_kind(assign_dev_kind),
                    );
                }

                if select_in_ui {
                    insp_assign.set_target(target);
                    match target {
                        InspectorTarget::Key(k) => canvas_assign.select_key(k),
                        InspectorTarget::Dial(d) => canvas_assign.select_dial_and_touch(d),
                        InspectorTarget::Touchscreen => canvas_assign.select_touchscreen_panoramic(),
                    }
                }

                let prof = prof_assign.borrow();
                canvas_assign.render_profile_page(&prof);
                insp_assign.set_key_action(get_target_ref(&prof, target));
                if target == InspectorTarget::Touchscreen {
                    if let Some(pg) = prof.current_page() {
                        insp_assign.sync_touchscreen_swipe_mode(pg.effective_touchscreen_swipe_mode());
                    }
                }
                insp_assign.highlight_action_settings();
                drop(prof);
                persist_assign();
                Self::sync_hardware(&devs_assign, *act_assign.borrow(), &hw_assign, &prof_assign.borrow());
            })
        };

        // Unified Sidebar Refresh Helper (keeps Store update badge & hot-reloaded Core pack in sync)
        let refresh_sidebar: Rc<dyn Fn()> = {
            let sb_ref = sidebar.clone();
            let pm_ref = plugin_manager.clone();
            let nh_ref = native_host.clone();
            let insp_ref = inspector.clone();
            let assign_ref = assign_action.clone();
            let hdr_ref = header.clone();
            let prof_ref = profile.clone();
            let profs_ref = profiles.clone();
            let act_by_dev_ref = active_by_device.clone();
            let devs_ref = connected_devices.clone();
            let act_idx_ref = active_device_idx.clone();
            let canvas_ref = canvas.clone();
            let hw_ref = hardware_manager.clone();
            let disp_ref = dispatch_native.clone();
            Rc::new(move || {
                let core_reloaded = nh_ref.reload_core_plugin();
                let pm = pm_ref.borrow();
                nh_ref.sync_external_editable_labels(pm.external_editable_labels_snapshot());
                let insp_click = insp_ref.clone();
                let assign_click = assign_ref.clone();
                sb_ref.populate_from_plugins(&pm, &nh_ref, move |sel| {
                    let target = *insp_click.current_target.borrow();
                    assign_click(target, sel, false);
                });
                hdr_ref.set_store_updates(&check_cached_plugin_updates(&pm));
                drop(pm);

                if core_reloaded {
                    // Re-hydrate all mounted Ballista Core actions across every connected deck live
                    let active_dkey = active_device_key_for(
                        &devs_ref,
                        &act_idx_ref,
                        prof_ref.borrow().device_kind,
                    );
                    let mut synced_keys: std::collections::HashSet<String> =
                        std::collections::HashSet::new();
                    {
                        let prof = prof_ref.borrow();
                        if let Some(pg) = prof.current_page() {
                            let emitted = nh_ref.sync_page(&active_dkey, pg);
                            for (s, cmds) in emitted {
                                let upd = nh_ref.get_slot_settings(&active_dkey, &s);
                                disp_ref(active_dkey.clone(), s, cmds, upd);
                            }
                            synced_keys.insert(active_dkey.clone());
                        }
                    }
                    let other_devs: Vec<(String, crate::models::DeviceKind)> = devs_ref
                        .borrow()
                        .iter()
                        .map(|d| (d.stable_key(), d.kind))
                        .filter(|(k, _)| !synced_keys.contains(k))
                        .collect();
                    for (dkey, kind) in other_devs {
                        let maybe_pg = {
                            let all_profs = profs_ref.borrow();
                            let map = act_by_dev_ref.borrow();
                            map.get(&dkey)
                                .and_then(|name| all_profs.iter().find(|p| p.name == *name))
                                .or_else(|| all_profs.iter().find(|p| p.device_kind == kind))
                                .and_then(|p| p.current_page().cloned())
                        };
                        if let Some(pg) = maybe_pg {
                            let emitted = nh_ref.sync_page(&dkey, &pg);
                            for (s, cmds) in emitted {
                                let upd = nh_ref.get_slot_settings(&dkey, &s);
                                disp_ref(dkey.clone(), s, cmds, upd);
                            }
                        }
                    }
                    let prof = prof_ref.borrow();
                    canvas_ref.render_profile_page(&prof);
                    let cur_target = *insp_ref.current_target.borrow();
                    insp_ref.set_key_action(get_target_ref(&prof, cur_target));
                    drop(prof);
                    Self::sync_hardware(
                        &devs_ref,
                        *act_idx_ref.borrow(),
                        &hw_ref,
                        &prof_ref.borrow(),
                    );
                }
            })
        };

        // Wire StreamController Python Bridge Callbacks (plugin_initialized, plugin_settings_rows, set_media, set_label, set_state, set_settings, etc.)
        let (bridge_sender, bridge_receiver) = async_channel::unbounded::<crate::core::plugin_bridge::BridgeEvent>();
        plugin_manager.borrow().bridge.set_event_callback(move |event| {
            let _ = bridge_sender.send_blocking(event);
        });

        // Push live Ballista/system accent color changes to all running native plugins
        {
            let bridge_accent = plugin_manager.borrow().bridge.clone();
            let initial_accent = crate::ui::theme::accent_hex();
            bridge_accent.broadcast_accent_color(&initial_accent);
            crate::ui::theme::connect_accent_color_notify(move || {
                let hex = crate::ui::theme::accent_hex();
                bridge_accent.broadcast_accent_color(&hex);
            });
        }

        let prof_bridge = profile.clone();
        let profs_bridge = profiles.clone();
        let act_by_dev_bridge = active_by_device.clone();
        let canvas_bridge = canvas.clone();
        let insp_bridge = inspector.clone();
        let hw_bridge = hardware_manager.clone();
        let devs_bridge = connected_devices.clone();
        let act_bridge = active_device_idx.clone();
        let pm_bridge = plugin_manager.clone();
        let nh_bridge = native_host.clone();
        let active_ps_bridge = active_plugin_settings.clone();
        let active_step_bridge = active_step_settings.clone();
        let refresh_sidebar_bridge = refresh_sidebar.clone();
        let persist_bridge = persist_profiles.clone();
        let win_bridge = window.clone();
        let stale_bridge = gui_stale_while_hidden.clone();
        let sleep_decks_bridge = deck_sleeping.clone();
        let sys_sleep_bridge = system_sleeping.clone();
        let locked_bridge = screen_locked.clone();

        // Self-terminating 60 FPS Canvas / ~30 FPS Hardware compositor for host-driven
        // `set_frame` and `set_media` transitions (0 idle wakeups when no transitions are active).
        let transition_loop_running = Rc::new(Cell::new(false));
        let ensure_transition_loop: Rc<dyn Fn()> = {
            let running = transition_loop_running.clone();
            let prof_tr = prof_bridge.clone();
            let profs_tr = profs_bridge.clone();
            let act_by_dev_tr = act_by_dev_bridge.clone();
            let canvas_tr = canvas_bridge.clone();
            let insp_tr = insp_bridge.clone();
            let hw_tr = hw_bridge.clone();
            let devs_tr = devs_bridge.clone();
            let act_tr = act_bridge.clone();
            let win_tr = win_bridge.clone();
            let stale_tr = stale_bridge.clone();
            let sleep_decks_tr = sleep_decks_bridge.clone();
            let sys_sleep_tr = sys_sleep_bridge.clone();
            let locked_tr = locked_bridge.clone();

            Rc::new(move || {
                if running.replace(true) {
                    return;
                }
                let running_t = running.clone();
                let prof_t = prof_tr.clone();
                let profs_t = profs_tr.clone();
                let act_by_dev_t = act_by_dev_tr.clone();
                let canvas_t = canvas_tr.clone();
                let insp_t = insp_tr.clone();
                let hw_t = hw_tr.clone();
                let devs_t = devs_tr.clone();
                let act_t = act_tr.clone();
                let win_t = win_tr.clone();
                let stale_t = stale_tr.clone();
                let sleep_decks_t = sleep_decks_tr.clone();
                let sys_sleep_t = sys_sleep_tr.clone();
                let locked_t = locked_tr.clone();

                glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
                    if sys_sleep_t.get() || locked_t.get() {
                        clear_all_slot_transitions();
                        running_t.set(false);
                        return glib::ControlFlow::Break;
                    }

                    let now = std::time::Instant::now();
                    let active_gui_key = active_device_key_for(
                        &devs_t,
                        &act_t,
                        prof_t.borrow().device_kind,
                    );
                    let cur_target = *insp_t.current_target.borrow();
                    let gui_open = win_t.is_visible() && win_t.is_mapped();

                    struct SteppedFrame {
                        canonical_key: String,
                        dkey: String,
                        base_slot: String,
                        width: u32,
                        height: u32,
                        frame_rgba: std::sync::Arc<Vec<u8>>,
                        action_uuid: String,
                        slot_appearance: KeyAppearance,
                        push_hw: bool,
                        completed: bool,
                        finalize_media_sync: bool,
                    }

                    let mut stepped = Vec::new();
                    let still_active = ACTIVE_SLOT_TRANSITIONS.with(|cell| {
                        let mut map = cell.borrow_mut();
                        let mut done_keys = Vec::new();
                        for (k, tr) in map.iter_mut() {
                            let elapsed = now.duration_since(tr.start).as_secs_f32() * 1000.0;
                            let t = (elapsed / tr.duration_ms.max(1) as f32).clamp(0.0, 1.0);
                            let completed = t >= 1.0;
                            let frame_rgba = if completed {
                                tr.next_rgba.clone()
                            } else {
                                std::sync::Arc::new(crate::core::animation::composite_transition_frame(
                                    tr.kind,
                                    &tr.prev_rgba,
                                    &tr.next_rgba,
                                    tr.width,
                                    tr.height,
                                    t,
                                ))
                            };
                            let push_hw = completed
                                || tr
                                    .last_hw_push
                                    .map(|lp| now.duration_since(lp) >= std::time::Duration::from_millis(32))
                                    .unwrap_or(true);
                            if push_hw {
                                tr.last_hw_push = Some(now);
                            }
                            stepped.push(SteppedFrame {
                                canonical_key: k.clone(),
                                dkey: tr.dkey.clone(),
                                base_slot: tr.base_slot.clone(),
                                width: tr.width,
                                height: tr.height,
                                frame_rgba,
                                action_uuid: tr.action_uuid.clone(),
                                slot_appearance: tr.slot_appearance.clone(),
                                push_hw,
                                completed,
                                finalize_media_sync: tr.finalize_media_sync,
                            });
                            if completed {
                                done_keys.push(k.clone());
                            }
                        }
                        for k in done_keys {
                            map.remove(&k);
                        }
                        !map.is_empty()
                    });

                    let mut need_gui_media_finalize = false;
                    let mut finalized_gui_target: Option<InspectorTarget> = None;
                    let hw = hw_t.borrow();
                    for sf in stepped {
                        LAST_SLOT_RGBA.with(|m| {
                            m.borrow_mut().insert(
                                sf.canonical_key.clone(),
                                (sf.frame_rgba.clone(), sf.width, sf.height),
                            );
                        });
                        let is_gui = sf.dkey == active_gui_key;
                        let target = parse_slot_target(&sf.base_slot);
                        if is_gui {
                            if gui_open {
                                if sf.completed && sf.finalize_media_sync {
                                    need_gui_media_finalize = true;
                                    if target == cur_target {
                                        finalized_gui_target = Some(target);
                                    }
                                } else if let Some(tex) = canvas_t.update_live_slot_frame(
                                    &sf.base_slot,
                                    &sf.frame_rgba,
                                    sf.width,
                                    sf.height,
                                ) {
                                    if target == cur_target {
                                        insp_t.update_live_preview_texture(&tex);
                                    }
                                }
                            } else if sf.completed {
                                if sf.finalize_media_sync {
                                    stale_t.set(true);
                                } else {
                                    stash_hidden_live_frame(
                                        &sf.dkey,
                                        &sf.base_slot,
                                        sf.action_uuid.clone(),
                                        sf.frame_rgba.clone(),
                                        sf.width,
                                        sf.height,
                                    );
                                    stale_t.set(true);
                                }
                            }
                        }

                        let deck_is_sleeping = sleep_decks_t
                            .borrow()
                            .get(&sf.dkey)
                            .copied()
                            .unwrap_or(false);
                        if sf.push_hw && !deck_is_sleeping {
                            let target_dev = devs_t
                                .borrow()
                                .iter()
                                .find(|d| d.stable_key() == sf.dkey)
                                .cloned();
                            if let Some(dev) = target_dev {
                                if sf.completed && sf.finalize_media_sync {
                                    let prof_opt = if is_gui {
                                        Some(prof_t.borrow().clone())
                                    } else {
                                        let list = profs_t.borrow();
                                        find_profile_idx_for_device(
                                            &list,
                                            &act_by_dev_t.borrow(),
                                            &sf.dkey,
                                            dev.kind,
                                        )
                                        .map(|idx| list[idx].clone())
                                    };
                                    if let Some(prof) = prof_opt {
                                        hw.sync_single_slot(
                                            &dev.dev_path,
                                            &sf.dkey,
                                            dev.kind,
                                            &prof,
                                            &sf.base_slot,
                                        );
                                    }
                                } else {
                                    hw.push_live_frame_with_region(
                                        &dev.dev_path,
                                        dev.kind,
                                        &sf.base_slot,
                                        sf.frame_rgba,
                                        sf.width,
                                        sf.height,
                                        None,
                                        Some(sf.action_uuid),
                                        Some(sf.slot_appearance),
                                    );
                                }
                            }
                        }
                    }
                    drop(hw);

                    if need_gui_media_finalize && gui_open {
                        let prof = prof_t.borrow();
                        canvas_t.render_profile_page(&prof);
                        if let Some(tgt) = finalized_gui_target {
                            if let Some(act) = get_target_ref(&prof, tgt) {
                                insp_t.update_preview_only(act);
                            }
                        }
                    }

                    if !still_active {
                        running_t.set(false);
                        return glib::ControlFlow::Break;
                    }
                    glib::ControlFlow::Continue
                });
            })
        };

        glib::spawn_future_local(async move {
            while let Ok(first_event) = bridge_receiver.recv().await {
                // Drain any immediately available burst events (e.g. 8x SetMedia + 8x SetLabel + 8x ActionConfigRows
                // emitted on page switch) into a single coalesced UI/hardware/persistence pass.
                let mut batch = Vec::with_capacity(16);
                batch.push(first_event);
                while batch.len() < 64 {
                    match bridge_receiver.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }

                let mut need_sidebar_refresh = false;
                let mut gui_visual_dirty = false;
                let mut gui_preview_dirty = false;
                let mut gui_inspector_full_refresh = false;
                let mut need_persist_gui = false;
                let mut need_persist_bg = false;
                let mut dirty_hw_slots: HashMap<
                    String,
                    (ConnectedDevice, Profile, std::collections::HashSet<String>),
                > = HashMap::new();
                let mut latest_config_rows: HashMap<
                    String,
                    Vec<crate::core::plugin_bridge::BridgeConfigRow>,
                > = HashMap::new();
                let mut latest_live_frames: HashMap<
                    String,
                    (
                        std::sync::Arc<Vec<u8>>,
                        u32,
                        u32,
                        Option<(u16, u16)>,
                        Option<crate::core::plugin_bridge::BridgeTransition>,
                    ),
                > = HashMap::new();
                let mut pending_media_transitions: Vec<(
                    String,
                    String,
                    String,
                    crate::core::animation::TransitionKind,
                    u32,
                    u32,
                    u32,
                    std::sync::Arc<Vec<u8>>,
                    std::sync::Arc<Vec<u8>>,
                    String,
                    KeyAppearance,
                )> = Vec::new();

                for event in batch {
                    let mut apply_bridge_slot_update =
                        |raw_slot: &str, mutator: &mut dyn FnMut(&mut KeyAction) -> bool, push_hw: bool| {
                            let active_gui_key = active_device_key_for(
                                &devs_bridge,
                                &act_bridge,
                                prof_bridge.borrow().device_kind,
                            );
                            let (opt_dkey, base_slot) = split_bridge_slot(raw_slot);
                            if MultiActionStep::is_virtual_multi_slot(base_slot) {
                                return;
                            }
                            let dkey = opt_dkey
                                .map(|s| s.to_string())
                                .unwrap_or_else(|| active_gui_key.clone());
                            let is_gui = dkey == active_gui_key;
                            let target = parse_slot_target(base_slot);
                            let target_dev = devs_bridge
                                .borrow()
                                .iter()
                                .find(|d| d.stable_key() == dkey)
                                .cloned();
                            let target_kind = target_dev
                                .as_ref()
                                .map(|d| d.kind)
                                .unwrap_or_else(|| prof_bridge.borrow().device_kind);

                            let mut updated = false;
                            let mut updated_prof: Option<Profile> = None;

                            if is_gui {
                                let mut prof = prof_bridge.borrow_mut();
                                if let Some(page) = prof.current_page_mut() {
                                    // Cross-page guard: only mutate an existing non-system plugin action on
                                    // the currently active page (never create ghost keys on an empty page!).
                                    let existing = match target {
                                        InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                        InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                        InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                                    };
                                    if let Some(action) = existing {
                                        if !action.plugin_id.is_empty() && action.plugin_id != "system" {
                                            updated = mutator(action);
                                        }
                                    }
                                }
                                if updated && push_hw {
                                    updated_prof = Some(prof.clone());
                                }
                                drop(prof);
                                if updated {
                                    need_persist_gui = true;
                                    if push_hw {
                                        gui_visual_dirty = true;
                                        if target == *insp_bridge.current_target.borrow() {
                                            gui_preview_dirty = true;
                                        }
                                    }
                                }
                            } else {
                                let mut list = profs_bridge.borrow_mut();
                                if let Some(p_idx) = find_profile_idx_for_device(
                                    &list,
                                    &act_by_dev_bridge.borrow(),
                                    &dkey,
                                    target_kind,
                                ) {
                                    if let Some(page) = list[p_idx].current_page_mut() {
                                        let existing = match target {
                                            InspectorTarget::Key(k) => page.keys.get_mut(&k),
                                            InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                                            InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                                        };
                                        if let Some(action) = existing {
                                            if !action.plugin_id.is_empty() && action.plugin_id != "system" {
                                                updated = mutator(action);
                                            }
                                        }
                                    }
                                    if updated && push_hw {
                                        updated_prof = Some(list[p_idx].clone());
                                    }
                                }
                                drop(list);
                                if updated {
                                    need_persist_bg = true;
                                }
                            }

                            if updated && push_hw {
                                if let (Some(dev), Some(prof)) = (target_dev, updated_prof) {
                                    let entry = dirty_hw_slots
                                        .entry(dkey)
                                        .or_insert_with(|| (dev, prof.clone(), std::collections::HashSet::new()));
                                    entry.1 = prof;
                                    entry.2.insert(base_slot.to_string());
                                }
                            }
                        };

                    match event {
                        crate::core::plugin_bridge::BridgeEvent::PluginInitError {
                            plugin_id,
                            error,
                            ..
                        } => {
                            tracing::error!(
                                "Bridge failed to initialize plugin '{}': {}",
                                plugin_id,
                                error
                            );
                            pm_bridge.borrow().set_plugin_init_error(&plugin_id, error);
                        }
                        crate::core::plugin_bridge::BridgeEvent::PluginInitialized {
                            plugin_id,
                            plugin_name,
                            has_settings,
                            actions,
                            ..
                        } => {
                            tracing::info!(
                                "Bridge initialized plugin '{}' ({}) with {} actions (has_settings={})",
                                plugin_name,
                                plugin_id,
                                actions.len(),
                                has_settings
                            );
                            {
                                let mut pm = pm_bridge.borrow_mut();
                                pm.apply_bridge_plugin_metadata(&plugin_id, &plugin_name, has_settings, &actions);
                                pm.bridge.sync_plugin_icon_theme(&plugin_id);
                            }
                            let label_policy_changed = nh_bridge.set_external_plugin_editable_labels(
                                &plugin_id,
                                actions
                                    .iter()
                                    .map(|a| (a.action_id.clone(), a.resolved_editable_labels()))
                                    .collect(),
                            );
                            let has_non_editable_action = actions
                                .iter()
                                .any(|a| !a.resolved_editable_labels());
                            if label_policy_changed || has_non_editable_action {
                                let active_gui_key = active_device_key_for(
                                    &devs_bridge,
                                    &act_bridge,
                                    prof_bridge.borrow().device_kind,
                                );
                                let gui_prof_snap = prof_bridge.borrow().clone();
                                if let Some(page) = gui_prof_snap.current_page() {
                                    let mut affected_slots = Vec::new();
                                    for (k, act) in &page.keys {
                                        if act.plugin_id == plugin_id {
                                            affected_slots.push(format!("key_{k}"));
                                        }
                                    }
                                    for (d, act) in &page.dial_actions {
                                        if act.plugin_id == plugin_id {
                                            affected_slots.push(format!("dial_{d}"));
                                        }
                                    }
                                    if !affected_slots.is_empty() {
                                        gui_visual_dirty = true;
                                        gui_preview_dirty = true;
                                        if label_policy_changed {
                                            gui_inspector_full_refresh = true;
                                        }
                                        if let Some(dev) = devs_bridge
                                            .borrow()
                                            .iter()
                                            .find(|d| d.stable_key() == active_gui_key)
                                            .cloned()
                                        {
                                            let entry = dirty_hw_slots
                                                .entry(active_gui_key.clone())
                                                .or_insert_with(|| {
                                                    (dev, gui_prof_snap.clone(), std::collections::HashSet::new())
                                                });
                                            entry.1 = gui_prof_snap;
                                            for s in affected_slots {
                                                entry.2.insert(s);
                                            }
                                        }
                                    }
                                }
                                let devs = devs_bridge.borrow();
                                let active_map = act_by_dev_bridge.borrow();
                                let all_profs = profs_bridge.borrow();
                                for dev in devs.iter() {
                                    let dkey = dev.stable_key();
                                    if dkey == active_gui_key {
                                        continue;
                                    }
                                    if let Some(p_idx) = find_profile_idx_for_device(
                                        &all_profs,
                                        &active_map,
                                        &dkey,
                                        dev.kind,
                                    ) {
                                        let bg_prof = &all_profs[p_idx];
                                        if let Some(page) = bg_prof.current_page() {
                                            let mut bg_slots = Vec::new();
                                            for (k, act) in &page.keys {
                                                if act.plugin_id == plugin_id {
                                                    bg_slots.push(format!("key_{k}"));
                                                }
                                            }
                                            for (d, act) in &page.dial_actions {
                                                if act.plugin_id == plugin_id {
                                                    bg_slots.push(format!("dial_{d}"));
                                                }
                                            }
                                            if !bg_slots.is_empty() {
                                                let entry = dirty_hw_slots
                                                    .entry(dkey)
                                                    .or_insert_with(|| {
                                                        (dev.clone(), bg_prof.clone(), std::collections::HashSet::new())
                                                    });
                                                entry.1 = bg_prof.clone();
                                                for s in bg_slots {
                                                    entry.2.insert(s);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            // Auto-upgrade any existing saved keys for this plugin that declared multi-state metadata
                            let mut upgraded_active_gui = false;
                            let upgrade_profile_states = |prof: &mut Profile| -> bool {
                                let mut changed = false;
                                for page in &mut prof.pages {
                                    for act in page.keys.values_mut() {
                                        if act.plugin_id != plugin_id {
                                            continue;
                                        }
                                        let stem = act.action_id.rsplit("::").next().unwrap_or(&act.action_id);
                                        if let Some(meta) = actions.iter().find(|a| {
                                            a.action_id == act.action_id
                                                || a.action_id.rsplit("::").next() == Some(stem)
                                        }) {
                                            let desired_len = meta.states.len().max(1);
                                            if desired_len > 1 && act.states.len() < desired_len {
                                                if act.states.is_empty() {
                                                    act.states.push(act.appearance.clone());
                                                }
                                                while act.states.len() < desired_len {
                                                    let mut st_app = crate::models::KeyAppearance::default();
                                                    st_app.title = String::new();
                                                    st_app.show_title = meta.show_labels;
                                                    act.states.push(st_app);
                                                }
                                                changed = true;
                                            }
                                        }
                                    }
                                }
                                changed
                            };
                            if upgrade_profile_states(&mut prof_bridge.borrow_mut()) {
                                upgraded_active_gui = true;
                                need_persist_gui = true;
                            }
                            {
                                let mut list = profs_bridge.borrow_mut();
                                for p in list.iter_mut() {
                                    if upgrade_profile_states(p) {
                                        need_persist_bg = true;
                                    }
                                }
                            }
                            need_sidebar_refresh = true;
                            if upgraded_active_gui {
                                gui_preview_dirty = true;
                            }

                            // If this native plugin just hot-restarted (e.g. after an in-app Store update),
                            // re-register ONLY its active slots across all connected decks so keys/dials
                            // re-render immediately from the new binary with zero app restart.
                            let was_hot_restarted = pm_bridge.borrow().bridge.take_restarted_plugin(&plugin_id);
                            if was_hot_restarted {
                                tracing::info!(
                                    "Hot-restarted plugin '{}' ready — re-syncing active slots across connected decks",
                                    plugin_id
                                );
                                let active_gui_key = active_device_key_for(
                                    &devs_bridge,
                                    &act_bridge,
                                    prof_bridge.borrow().device_kind,
                                );
                                let mut device_profiles: Vec<(String, Profile)> = Vec::new();
                                device_profiles.push((active_gui_key.clone(), prof_bridge.borrow().clone()));
                                {
                                    let devs = devs_bridge.borrow();
                                    let active_map = act_by_dev_bridge.borrow();
                                    let all_profs = profs_bridge.borrow();
                                    for dev in devs.iter() {
                                        let dkey = dev.stable_key();
                                        if dkey == active_gui_key {
                                            continue;
                                        }
                                        if let Some(p_idx) = find_profile_idx_for_device(
                                            &all_profs,
                                            &active_map,
                                            &dkey,
                                            dev.kind,
                                        ) {
                                            device_profiles.push((dkey, all_profs[p_idx].clone()));
                                        }
                                    }
                                }
                                let pm = pm_bridge.borrow();
                                for (dkey, prof) in device_profiles {
                                    let dev_info = crate::core::plugin_bridge::CreateActionDeviceInfo::from_kind(
                                        prof.device_kind,
                                    );
                                    if let Some(page) = prof.current_page() {
                                        for (k, act) in &page.keys {
                                            if act.plugin_id == plugin_id {
                                                let scoped = scoped_bridge_slot(&dkey, &format!("key_{k}"));
                                                let prefix = format!("{scoped}#");
                                                BRIDGE_MEDIA_STAMPS.with(|m| {
                                                    m.borrow_mut().retain(|slot_k, _| !slot_k.starts_with(&prefix));
                                                });
                                                pm.bridge.create_action_for_device(
                                                    &scoped,
                                                    &act.plugin_id,
                                                    &act.action_id,
                                                    act.merged_settings_json(),
                                                    dev_info,
                                                );
                                            }
                                        }
                                        if !page.has_touch_strip_action() {
                                            for (d, act) in &page.dial_actions {
                                                if act.plugin_id == plugin_id {
                                                    let scoped = scoped_bridge_slot(&dkey, &format!("dial_{d}"));
                                                    let prefix = format!("{scoped}#");
                                                    BRIDGE_MEDIA_STAMPS.with(|m| {
                                                        m.borrow_mut().retain(|slot_k, _| !slot_k.starts_with(&prefix));
                                                    });
                                                    pm.bridge.create_action_for_device(
                                                        &scoped,
                                                        &act.plugin_id,
                                                        &act.action_id,
                                                        act.merged_settings_json(),
                                                        dev_info,
                                                    );
                                                }
                                            }
                                        }
                                        if let Some(ref act) = page.touchscreen_action {
                                            if act.plugin_id == plugin_id {
                                                let scoped = scoped_bridge_slot(&dkey, "touchscreen");
                                                let prefix = format!("{scoped}#");
                                                BRIDGE_MEDIA_STAMPS.with(|m| {
                                                    m.borrow_mut().retain(|slot_k, _| !slot_k.starts_with(&prefix));
                                                });
                                                pm.bridge.create_action_for_device(
                                                    &scoped,
                                                    &act.plugin_id,
                                                    &act.action_id,
                                                    act.merged_settings_json(),
                                                    dev_info,
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        crate::core::plugin_bridge::BridgeEvent::PluginSettingsRows { plugin_id, rows } => {
                            pm_bridge.borrow().set_live_plugin_settings_rows(&plugin_id, rows.clone());
                            if let Some((ref open_pid, ref cb)) = *active_ps_bridge.borrow() {
                                if open_pid == &plugin_id {
                                    cb(&rows);
                                }
                            }
                        }
                        crate::core::plugin_bridge::BridgeEvent::DecodedFrame {
                            slot,
                            width,
                            height,
                            region,
                            rgba,
                            transition,
                        } => {
                            let active_gui_key = active_device_key_for(
                                &devs_bridge,
                                &act_bridge,
                                prof_bridge.borrow().device_kind,
                            );
                            let (opt_dkey, base_slot) = split_bridge_slot(&slot);
                            let dkey = opt_dkey.unwrap_or(&active_gui_key);
                            if let Some((parent_base_slot, step_id)) =
                                MultiActionStep::parse_virtual_multi_slot(base_slot)
                            {
                                let vslot = scoped_bridge_slot(dkey, base_slot);
                                MULTI_VIRTUAL_VISUALS.with(|m| {
                                    let mut map = m.borrow_mut();
                                    let entry = map.entry(vslot).or_default();
                                    entry.live_frame = Some((rgba.clone(), width, height));
                                });
                                // Mirror live animation frames onto the parent Multi-Action key when "Use Action Icon" is active!
                                let is_mirrored = is_multi_action_mirroring_step(
                                    dkey,
                                    &active_gui_key,
                                    parent_base_slot,
                                    step_id,
                                    &prof_bridge.borrow(),
                                    &profs_bridge.borrow(),
                                    &act_by_dev_bridge.borrow(),
                                    &devs_bridge.borrow(),
                                );
                                if is_mirrored {
                                    let parent_scoped = scoped_bridge_slot(dkey, parent_base_slot);
                                    latest_live_frames.insert(parent_scoped, (rgba, width, height, region, transition));
                                }
                            } else {
                                latest_live_frames.insert(slot, (rgba, width, height, region, transition));
                            }
                        }
                        crate::core::plugin_bridge::BridgeEvent::SetMedia {
                            slot,
                            media_path,
                            size,
                            state,
                            transition,
                            ..
                        } => {
                            let new_icon = if media_path.is_empty() {
                                None
                            } else {
                                Some(media_path.clone())
                            };
                            let new_pct = size.map(|sz| (sz * 100.0).round().clamp(20.0, 100.0) as u32);
                            let new_stamp = new_icon
                                .as_deref()
                                .and_then(super::canvas::file_content_stamp);
                            let active_gui_key = active_device_key_for(
                                &devs_bridge,
                                &act_bridge,
                                prof_bridge.borrow().device_kind,
                            );
                            let (opt_dkey, base_slot) = split_bridge_slot(&slot);
                            let dkey = opt_dkey.unwrap_or(&active_gui_key).to_string();

                            // Handle virtual Multi-Action step media (cache per-state + mirror active state onto parent key)
                            let (effective_slot, effective_state) = if let Some((parent_base_slot, step_id)) =
                                MultiActionStep::parse_virtual_multi_slot(base_slot)
                            {
                                let vslot = scoped_bridge_slot(&dkey, base_slot);
                                let matches_active_state = MULTI_VIRTUAL_VISUALS.with(|m| {
                                    let mut map = m.borrow_mut();
                                    let entry = map.entry(vslot).or_default();
                                    match state {
                                        Some(st) => {
                                            entry.state_media.insert(st, (new_icon.clone(), new_pct));
                                        }
                                        None => {
                                            entry.default_media = Some((new_icon.clone(), new_pct));
                                        }
                                    }
                                    let active_match = state.is_none() || state == Some(entry.current_state);
                                    if active_match && new_icon.is_some() {
                                        entry.live_frame = None;
                                    }
                                    active_match
                                });
                                let is_mirrored = is_multi_action_mirroring_step(
                                    &dkey,
                                    &active_gui_key,
                                    parent_base_slot,
                                    step_id,
                                    &prof_bridge.borrow(),
                                    &profs_bridge.borrow(),
                                    &act_by_dev_bridge.borrow(),
                                    &devs_bridge.borrow(),
                                );
                                if !is_mirrored || !matches_active_state {
                                    continue;
                                }
                                (scoped_bridge_slot(&dkey, parent_base_slot), None)
                            } else {
                                (slot.clone(), state)
                            };
                            let (_, eff_base) = split_bridge_slot(&effective_slot);
                            if eff_base == "touchscreen" {
                                // Touch Strip actions render via volatile SetFrame; keep `appearance.icon_path`
                                // strictly reserved for the user's Touch Strip wallpaper image.
                                continue;
                            }
                            let base_stamp_key = scoped_bridge_slot(&dkey, eff_base);
                            let requested_tr = transition
                                .as_ref()
                                .and_then(|tr| {
                                    crate::core::animation::TransitionKind::parse(&tr.kind).map(|k| {
                                        (k, k.resolve_duration_ms(tr.duration_ms))
                                    })
                                })
                                .filter(|_| {
                                    new_icon
                                        .as_deref()
                                        .map(|p| !crate::core::animation::GifAnimation::is_animated_media(p))
                                        .unwrap_or(false)
                                });

                            let mut media_transition_snapshot: Option<(
                                Option<String>,
                                u32,
                                Option<String>,
                                u32,
                                String,
                                KeyAppearance,
                            )> = None;

                            let mut did_active_media_change = false;
                            apply_bridge_slot_update(
                                &effective_slot,
                                &mut |action| {
                                    if action.states.is_empty() {
                                        action.states.push(action.appearance.clone());
                                    }
                                    let cur_st = action.current_state.min(action.states.len().saturating_sub(1));
                                    let target_st = match effective_state {
                                        Some(s) if s < action.states.len() => s,
                                        Some(_) => return false,
                                        None => cur_st,
                                    };
                                    // Never overwrite a state where the user explicitly chose a custom icon
                                    if action.states[target_st].custom_icon_override {
                                        return false;
                                    }
                                    let is_active_state = target_st == cur_st;
                                    let target_scale = new_pct.unwrap_or(action.states[target_st].icon_scale);
                                    let stamp_key = format!("{base_stamp_key}#s{target_st}");
                                    let prev_stamp = BRIDGE_MEDIA_STAMPS
                                        .with(|m| m.borrow().get(&stamp_key).cloned());
                                    let state_matches = action.states[target_st].icon_path == new_icon
                                        && action.states[target_st].icon_scale == target_scale;
                                    let same_appearance = state_matches
                                        && (!is_active_state
                                            || (action.appearance.icon_path == new_icon
                                                && action.appearance.icon_scale == target_scale));
                                    let same_file = prev_stamp
                                        .as_ref()
                                        .map(|(p, sc, st)| {
                                            *p == new_icon && *sc == target_scale && *st == new_stamp
                                        })
                                        .unwrap_or(false);
                                    if same_appearance && same_file {
                                        return false;
                                    }
                                    if is_active_state && requested_tr.is_some() {
                                        let eff_surface = match parse_slot_target(&eff_base) {
                                            InspectorTarget::Key(_) => crate::native_sdk::SlotSurface::Key,
                                            InspectorTarget::Dial(_) => crate::native_sdk::SlotSurface::Dial,
                                            InspectorTarget::Touchscreen => crate::native_sdk::SlotSurface::Touchscreen,
                                        };
                                        let allow_custom_title = nh_bridge.is_title_editable(
                                            &action.plugin_id,
                                            &action.action_id,
                                            eff_surface,
                                        );
                                        media_transition_snapshot = Some((
                                            action.states[target_st].icon_path.clone(),
                                            action.states[target_st].icon_scale,
                                            action.states[target_st].bg_color.clone(),
                                            target_scale,
                                            action.uuid.clone(),
                                            action.states[target_st].for_live_frame_overlay(allow_custom_title),
                                        ));
                                    }
                                    action.states[target_st].icon_path = new_icon.clone();
                                    action.states[target_st].icon_scale = target_scale;
                                    if is_active_state {
                                        action.appearance.icon_path = new_icon.clone();
                                        action.appearance.icon_scale = target_scale;
                                        did_active_media_change = true;
                                    }
                                    BRIDGE_MEDIA_STAMPS.with(|m| {
                                        m.borrow_mut().insert(
                                            stamp_key,
                                            (new_icon.clone(), target_scale, new_stamp),
                                        );
                                    });
                                    // Only trigger visible canvas/HW refresh if we modified the active state
                                    is_active_state
                                },
                                requested_tr.is_none(),
                            );

                            if did_active_media_change {
                                latest_live_frames.remove(&effective_slot);
                                if requested_tr.is_none() {
                                    if let Some(dev) = devs_bridge
                                        .borrow()
                                        .iter()
                                        .find(|d| d.stable_key() == dkey)
                                        .cloned()
                                    {
                                        hw_bridge.borrow().clear_live_slot_frame(&dev.dev_path, &eff_base);
                                    }
                                }
                                if let (
                                    Some((tr_kind, tr_dur)),
                                    Some(new_path),
                                    Some((old_icon, old_scale, old_bg, new_scale, action_uuid, mut slot_app)),
                                ) = (requested_tr, new_icon.as_deref(), media_transition_snapshot)
                                {
                                    let target_kind = devs_bridge
                                        .borrow()
                                        .iter()
                                        .find(|d| d.stable_key() == dkey)
                                        .map(|d| d.kind)
                                        .unwrap_or_else(|| prof_bridge.borrow().device_kind);
                                    let (tw, th) = if eff_base.starts_with("dial_") {
                                        (200u32, 100u32)
                                    } else {
                                        target_kind.key_image_size().unwrap_or((120, 120))
                                    };
                                    slot_app.icon_path = new_icon.clone();
                                    slot_app.icon_scale = new_scale;
                                    if let Some(next_vec) = crate::core::animation::decode_static_media_rgba(
                                        new_path,
                                        tw,
                                        th,
                                        new_scale,
                                        old_bg.as_deref(),
                                    ) {
                                        let prev_arc = ACTIVE_SLOT_TRANSITIONS
                                            .with(|m| {
                                                m.borrow().get(&base_stamp_key).map(|tr| {
                                                    let el = tr.start.elapsed().as_secs_f32() * 1000.0;
                                                    let p = (el / tr.duration_ms.max(1) as f32).clamp(0.0, 1.0);
                                                    let cur = crate::core::animation::composite_transition_frame(
                                                        tr.kind,
                                                        &tr.prev_rgba,
                                                        &tr.next_rgba,
                                                        tr.width,
                                                        tr.height,
                                                        p,
                                                    );
                                                    std::sync::Arc::new(crate::core::animation::resize_rgba_buffer(
                                                        &cur, tr.width, tr.height, tw, th,
                                                    ))
                                                })
                                            })
                                            .or_else(|| {
                                                LAST_SLOT_RGBA.with(|m| {
                                                    m.borrow().get(&base_stamp_key).map(|(rgba, pw, ph)| {
                                                        if *pw == tw && *ph == th {
                                                            rgba.clone()
                                                        } else {
                                                            std::sync::Arc::new(
                                                                crate::core::animation::resize_rgba_buffer(
                                                                    rgba, *pw, *ph, tw, th,
                                                                ),
                                                            )
                                                        }
                                                    })
                                                })
                                            })
                                            .or_else(|| {
                                                old_icon.as_deref().and_then(|op| {
                                                    crate::core::animation::decode_static_media_rgba(
                                                        op,
                                                        tw,
                                                        th,
                                                        old_scale,
                                                        old_bg.as_deref(),
                                                    )
                                                    .map(std::sync::Arc::new)
                                                })
                                            })
                                            .unwrap_or_else(|| {
                                                let mut dark = vec![0u8; (tw as usize) * (th as usize) * 4];
                                                for px in dark.chunks_exact_mut(4) {
                                                    px[0] = 0x19;
                                                    px[1] = 0x19;
                                                    px[2] = 0x20;
                                                    px[3] = 255;
                                                }
                                                std::sync::Arc::new(dark)
                                            });
                                        pending_media_transitions.push((
                                            base_stamp_key,
                                            dkey,
                                            eff_base.to_string(),
                                            tr_kind,
                                            tr_dur,
                                            tw,
                                            th,
                                            prev_arc,
                                            std::sync::Arc::new(next_vec),
                                            action_uuid,
                                            slot_app,
                                        ));
                                    } else {
                                        // Decoding failed (e.g. SVG) — fall back to standard immediate refresh
                                        if dkey == active_gui_key {
                                            gui_visual_dirty = true;
                                            if parse_slot_target(eff_base) == *insp_bridge.current_target.borrow() {
                                                gui_preview_dirty = true;
                                            }
                                        }
                                        if let Some(dev) = devs_bridge.borrow().iter().find(|d| d.stable_key() == dkey).cloned() {
                                            let prof_snap = if dkey == active_gui_key {
                                                Some(prof_bridge.borrow().clone())
                                            } else {
                                                let list = profs_bridge.borrow();
                                                find_profile_idx_for_device(
                                                    &list,
                                                    &act_by_dev_bridge.borrow(),
                                                    &dkey,
                                                    dev.kind,
                                                )
                                                .map(|i| list[i].clone())
                                            };
                                            if let Some(p) = prof_snap {
                                                let entry = dirty_hw_slots
                                                    .entry(dkey)
                                                    .or_insert_with(|| (dev, p.clone(), std::collections::HashSet::new()));
                                                entry.1 = p;
                                                entry.2.insert(eff_base.to_string());
                                            }
                                        }
                                    }
                                } else {
                                    // Non-transition SetMedia cancels any stale in-flight transition on this slot
                                    ACTIVE_SLOT_TRANSITIONS.with(|m| {
                                        m.borrow_mut().remove(&base_stamp_key);
                                    });
                                    LAST_SLOT_RGBA.with(|m| {
                                        m.borrow_mut().remove(&base_stamp_key);
                                    });
                                }
                            }
                        }
                        crate::core::plugin_bridge::BridgeEvent::SetLabel {
                            slot,
                            text,
                            position,
                            color,
                            font_size,
                            font_family,
                            state,
                            all_states,
                        } => {
                            let parsed_color = color.as_ref().and_then(parse_bridge_color);
                            let align_pos = match position.as_deref().unwrap_or("bottom") {
                                "top" => TextVerticalAlign::Top,
                                "center" => TextVerticalAlign::Center,
                                _ => TextVerticalAlign::Bottom,
                            };
                            let (opt_lbl_dkey, lbl_base_slot) = split_bridge_slot(&slot);
                            let lbl_target = parse_slot_target(lbl_base_slot);
                            let lbl_surface = match lbl_target {
                                InspectorTarget::Key(_) => crate::native_sdk::SlotSurface::Key,
                                InspectorTarget::Dial(_) => crate::native_sdk::SlotSurface::Dial,
                                InspectorTarget::Touchscreen => crate::native_sdk::SlotSurface::Touchscreen,
                            };
                            let mut any_state_changed = false;
                            let mut active_state_changed = false;
                            apply_bridge_slot_update(
                                &slot,
                                &mut |action| {
                                    let title_editable = nh_bridge.is_title_editable(
                                        &action.plugin_id,
                                        &action.action_id,
                                        lbl_surface,
                                    );
                                    let (show_labels_default, _) = pm_bridge
                                        .borrow()
                                        .get_action_label_policy(&action.plugin_id, &action.action_id);
                                    let (any_ch, act_ch) = action.apply_plugin_label(
                                        align_pos,
                                        &text,
                                        parsed_color.as_deref(),
                                        font_size,
                                        font_family.as_deref(),
                                        state,
                                        all_states,
                                        title_editable,
                                        show_labels_default,
                                    );
                                    any_state_changed |= any_ch;
                                    active_state_changed |= act_ch;
                                    act_ch
                                },
                                true,
                            );
                            // If only an inactive state changed (e.g. pre-populating State 1 while State 0
                            // is active), still persist the profile and refresh the Inspector preview if
                            // this slot is currently selected — with zero Canvas/Hardware flicker.
                            if any_state_changed && !active_state_changed {
                                let active_gui_key = active_device_key_for(
                                    &devs_bridge,
                                    &act_bridge,
                                    prof_bridge.borrow().device_kind,
                                );
                                let is_gui_slot = opt_lbl_dkey
                                    .map(|k| k == active_gui_key)
                                    .unwrap_or(true);
                                if is_gui_slot {
                                    need_persist_gui = true;
                                    if lbl_target == *insp_bridge.current_target.borrow() {
                                        gui_preview_dirty = true;
                                    }
                                } else {
                                    need_persist_bg = true;
                                }
                            }
                        }
                        crate::core::plugin_bridge::BridgeEvent::SetState { slot, state } => {
                            let active_gui_key = active_device_key_for(
                                &devs_bridge,
                                &act_bridge,
                                prof_bridge.borrow().device_kind,
                            );
                            let (opt_dkey, base_slot) = split_bridge_slot(&slot);
                            let dkey = opt_dkey.unwrap_or(&active_gui_key).to_string();
                            if let Some((parent_base_slot, step_id)) =
                                MultiActionStep::parse_virtual_multi_slot(base_slot)
                            {
                                let vslot = scoped_bridge_slot(&dkey, base_slot);
                                let (next_icon, next_pct) = MULTI_VIRTUAL_VISUALS.with(|m| {
                                    let mut map = m.borrow_mut();
                                    let entry = map.entry(vslot).or_default();
                                    entry.current_state = state;
                                    entry.live_frame = None;
                                    entry.active_media()
                                });
                                let is_mirrored = is_multi_action_mirroring_step(
                                    &dkey,
                                    &active_gui_key,
                                    parent_base_slot,
                                    step_id,
                                    &prof_bridge.borrow(),
                                    &profs_bridge.borrow(),
                                    &act_by_dev_bridge.borrow(),
                                    &devs_bridge.borrow(),
                                );
                                if is_mirrored && next_icon.is_some() {
                                    let parent_scoped = scoped_bridge_slot(&dkey, parent_base_slot);
                                    let new_stamp = next_icon
                                        .as_deref()
                                        .and_then(super::canvas::file_content_stamp);
                                    apply_bridge_slot_update(
                                        &parent_scoped,
                                        &mut |action| {
                                            if action.states.is_empty() {
                                                action.states.push(action.appearance.clone());
                                            }
                                            let cur_st = action
                                                .current_state
                                                .min(action.states.len().saturating_sub(1));
                                            if action.states[cur_st].custom_icon_override {
                                                return false;
                                            }
                                            let target_scale =
                                                next_pct.unwrap_or(action.states[cur_st].icon_scale);
                                            let stamp_key = format!("{parent_scoped}#s{cur_st}");
                                            if action.appearance.icon_path == next_icon
                                                && action.appearance.icon_scale == target_scale
                                            {
                                                return false;
                                            }
                                            action.states[cur_st].icon_path = next_icon.clone();
                                            action.states[cur_st].icon_scale = target_scale;
                                            action.appearance.icon_path = next_icon.clone();
                                            action.appearance.icon_scale = target_scale;
                                            BRIDGE_MEDIA_STAMPS.with(|m| {
                                                m.borrow_mut().insert(
                                                    stamp_key,
                                                    (next_icon.clone(), target_scale, new_stamp),
                                                );
                                            });
                                            true
                                        },
                                        true,
                                    );
                                }
                            } else {
                                apply_bridge_slot_update(
                                    &slot,
                                    &mut |action| {
                                        if state < action.states.len() && state != action.current_state {
                                            action.set_active_state(state);
                                            true
                                        } else {
                                            false
                                        }
                                    },
                                    true,
                                );
                            }
                        }
                        crate::core::plugin_bridge::BridgeEvent::SetSettings { slot, settings } => {
                            let active_gui_key = active_device_key_for(
                                &devs_bridge,
                                &act_bridge,
                                prof_bridge.borrow().device_kind,
                            );
                            let (opt_dkey, base_slot) = split_bridge_slot(&slot);
                            if MultiActionStep::is_virtual_multi_slot(base_slot) {
                                let dkey = opt_dkey.unwrap_or(&active_gui_key).to_string();
                                let canonical_slot = scoped_bridge_slot(&dkey, base_slot);
                                let mut updated_native: Option<(String, String, serde_json::Value)> = None;
                                if dkey == active_gui_key {
                                    let mut prof = prof_bridge.borrow_mut();
                                    if let Some(page) = prof.current_page_mut() {
                                        for (&k, act) in page.keys.iter_mut() {
                                            if act.action_id != "ballista.multi_action" {
                                                continue;
                                            }
                                            let key_slot = format!("key_{k}");
                                            for seq_key in ["steps", "steps_b"] {
                                                let mut steps_vec: Vec<MultiActionStep> = act
                                                    .raw_settings
                                                    .get(seq_key)
                                                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                                                    .unwrap_or_default();
                                                let mut step_changed = false;
                                                for st in &mut steps_vec {
                                                    if let MultiActionStep::PluginAction {
                                                        step_id,
                                                        settings: step_settings,
                                                        ..
                                                    } = st
                                                    {
                                                        if MultiActionStep::virtual_bridge_slot(
                                                            &dkey, &key_slot, step_id,
                                                        ) == canonical_slot
                                                        {
                                                            for (sk, sv) in &settings {
                                                                if step_settings.get(sk) != Some(sv) {
                                                                    step_settings
                                                                        .insert(sk.clone(), sv.clone());
                                                                    step_changed = true;
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                if step_changed {
                                                    let val = serde_json::to_value(&steps_vec)
                                                        .unwrap_or(serde_json::json!([]));
                                                    act.raw_settings
                                                        .insert(seq_key.to_string(), val.clone());
                                                    updated_native =
                                                        Some((key_slot.clone(), seq_key.to_string(), val));
                                                    break;
                                                }
                                            }
                                            if updated_native.is_some() {
                                                break;
                                            }
                                        }
                                    }
                                    drop(prof);
                                    if let Some((key_slot, seq_key, val)) = updated_native {
                                        let mut upd = HashMap::new();
                                        upd.insert(seq_key, val);
                                        let _ = nh_bridge.update_slot_settings(&dkey, &key_slot, upd);
                                        need_persist_gui = true;
                                    }
                                }
                            } else {
                                apply_bridge_slot_update(
                                    &slot,
                                    &mut |action| {
                                        let mut changed = false;
                                        for (k, v) in &settings {
                                            if action.raw_settings.get(k) != Some(v) {
                                                changed = true;
                                                let val_str = match v {
                                                    serde_json::Value::String(s) => s.clone(),
                                                    serde_json::Value::Number(n) => n.to_string(),
                                                    serde_json::Value::Bool(b) => b.to_string(),
                                                    serde_json::Value::Null => String::new(),
                                                    other => other.to_string(),
                                                };
                                                action.raw_settings.insert(k.clone(), v.clone());
                                                action.parameters.insert(k.clone(), val_str);
                                            }
                                        }
                                        changed
                                    },
                                    false,
                                );
                            }
                        }
                        crate::core::plugin_bridge::BridgeEvent::SelectIconTheme {
                            plugin_id,
                            pack_id,
                        } => {
                            let pack_opt = (!pack_id.trim().is_empty()).then_some(pack_id.as_str());
                            if let Err(e) = crate::core::asset_packs::AssetPackManager::set_active_theme_for_plugin(
                                &plugin_id,
                                pack_opt,
                            ) {
                                tracing::warn!("Failed to persist plugin icon theme for '{}': {e}", plugin_id);
                            }
                            pm_bridge.borrow().bridge.sync_plugin_icon_theme(&plugin_id);
                            gui_preview_dirty = true;
                        }
                        crate::core::plugin_bridge::BridgeEvent::ActionConfigRows { slot, rows } => {
                            latest_config_rows.insert(slot, rows);
                        }
                        crate::core::plugin_bridge::BridgeEvent::SetBackgroundColor { slot, color } => {
                            let hex_color = parse_bridge_color(&color);
                            let active_gui_key = active_device_key_for(
                                &devs_bridge,
                                &act_bridge,
                                prof_bridge.borrow().device_kind,
                            );
                            let (opt_dkey, base_slot) = split_bridge_slot(&slot);
                            let dkey = opt_dkey.unwrap_or(&active_gui_key).to_string();
                            let effective_slot = if let Some((parent_base_slot, step_id)) =
                                MultiActionStep::parse_virtual_multi_slot(base_slot)
                            {
                                let vslot = scoped_bridge_slot(&dkey, base_slot);
                                MULTI_VIRTUAL_VISUALS.with(|m| {
                                    m.borrow_mut().entry(vslot).or_default().bg_color = hex_color.clone();
                                });
                                let is_mirrored = is_multi_action_mirroring_step(
                                    &dkey,
                                    &active_gui_key,
                                    parent_base_slot,
                                    step_id,
                                    &prof_bridge.borrow(),
                                    &profs_bridge.borrow(),
                                    &act_by_dev_bridge.borrow(),
                                    &devs_bridge.borrow(),
                                );
                                if !is_mirrored {
                                    continue;
                                }
                                scoped_bridge_slot(&dkey, parent_base_slot)
                            } else {
                                slot.clone()
                            };
                            apply_bridge_slot_update(
                                &effective_slot,
                                &mut |action| {
                                    if action.active_appearance().custom_icon_override {
                                        return false;
                                    }
                                    let mut changed = false;
                                    if action.appearance.bg_color != hex_color {
                                        action.appearance.bg_color = hex_color.clone();
                                        changed = true;
                                    }
                                    let cur_st = action.current_state;
                                    if cur_st < action.states.len()
                                        && action.states[cur_st].bg_color != hex_color
                                    {
                                        action.states[cur_st].bg_color = hex_color.clone();
                                        changed = true;
                                    }
                                    changed
                                },
                                true,
                            );
                        }
                        crate::core::plugin_bridge::BridgeEvent::ShowError { slot, duration } => {
                            tracing::warn!("Plugin reported action error on slot {} (duration={}s)", slot, duration);
                        }
                        crate::core::plugin_bridge::BridgeEvent::HideError { slot } => {
                            tracing::debug!("Plugin cleared action error on slot {}", slot);
                        }
                        crate::core::plugin_bridge::BridgeEvent::Notification { title, body, .. } => {
                            tracing::info!("Plugin notification: {} — {}", title, body);
                        }
                        crate::core::plugin_bridge::BridgeEvent::SetBrightness {
                            slot,
                            brightness,
                            delta,
                        } => {
                            let active_gui_key = active_device_key_for(
                                &devs_bridge,
                                &act_bridge,
                                prof_bridge.borrow().device_kind,
                            );
                            let target_dkey = slot
                                .as_deref()
                                .and_then(|s| split_bridge_slot(s).0)
                                .unwrap_or(&active_gui_key)
                                .to_string();
                            let dev_opt = devs_bridge
                                .borrow()
                                .iter()
                                .find(|d| d.stable_key() == target_dkey)
                                .cloned()
                                .or_else(|| devs_bridge.borrow().get(*act_bridge.borrow()).cloned());
                            if let Some(dev) = dev_opt {
                                let skey = dev.stable_key();
                                let cur = WindowState::load_cached().brightness_for(&skey);
                                let next_b = if let Some(b) = brightness {
                                    b.min(100)
                                } else if let Some(d) = delta {
                                    (cur as i16 + d).clamp(0, 100) as u8
                                } else {
                                    cur
                                };
                                let skey_save = skey.clone();
                                WindowState::mutate_debounced(move |ws| {
                                    ws.set_brightness_for(&skey_save, next_b);
                                });
                                nh_bridge.set_current_brightness(&skey, next_b);
                                let _ = hw_bridge.borrow().set_brightness(&dev.dev_path, next_b);
                            }
                        }
                        crate::core::plugin_bridge::BridgeEvent::HighlightDials { slot, dials } => {
                            let active_gui_key = active_device_key_for(
                                &devs_bridge,
                                &act_bridge,
                                prof_bridge.borrow().device_kind,
                            );
                            let matches_gui = slot
                                .as_deref()
                                .and_then(|s| split_bridge_slot(s).0)
                                .map(|dk| dk == active_gui_key)
                                .unwrap_or(true);
                            if matches_gui {
                                canvas_bridge.set_highlighted_dials(&dials);
                            }
                        }
                        crate::core::plugin_bridge::BridgeEvent::SelectSlot { slot } => {
                            let active_gui_key = active_device_key_for(
                                &devs_bridge,
                                &act_bridge,
                                prof_bridge.borrow().device_kind,
                            );
                            let (opt_dkey, base_slot) = split_bridge_slot(&slot);
                            let matches_gui_dev = opt_dkey
                                .map(|dk| dk == active_gui_key)
                                .unwrap_or(true);
                            if matches_gui_dev && win_bridge.is_visible() && win_bridge.is_mapped() {
                                let next_target = if let Some(k) = base_slot
                                    .strip_prefix("key_")
                                    .and_then(|s| s.parse::<usize>().ok())
                                {
                                    Some(InspectorTarget::Key(k))
                                } else if let Some(d) = base_slot
                                    .strip_prefix("dial_")
                                    .and_then(|s| s.parse::<usize>().ok())
                                {
                                    Some(InspectorTarget::Dial(d))
                                } else if base_slot == "touchscreen" {
                                    Some(InspectorTarget::Touchscreen)
                                } else {
                                    None
                                };
                                if let Some(nt) = next_target {
                                    let can_sel = canvas_bridge.clone();
                                    let insp_sel = insp_bridge.clone();
                                    let prof_sel = prof_bridge.clone();
                                    glib::idle_add_local_once(move || {
                                        match nt {
                                            InspectorTarget::Key(k) => can_sel.select_key(k),
                                            InspectorTarget::Dial(d) => can_sel.select_dial_and_touch(d),
                                            InspectorTarget::Touchscreen => {}
                                        }
                                        insp_sel.set_target(nt);
                                        let prof = prof_sel.borrow();
                                        insp_sel.set_key_action(get_target_ref(&prof, nt));
                                    });
                                }
                            }
                        }
                        crate::core::plugin_bridge::BridgeEvent::RequestFilePicker {
                            slot,
                            current_path,
                            title,
                        } => {
                            let dlg_title = if title.trim().is_empty() {
                                "Select Image".to_string()
                            } else {
                                title
                            };
                            let dialog = gtk::FileDialog::builder().title(&dlg_title).build();
                            let filter = gtk::FileFilter::new();
                            filter.set_name(Some("Images (*.png, *.apng, *.jpg, *.jpeg, *.webp, *.gif)"));
                            for mime in [
                                "image/png",
                                "image/apng",
                                "image/jpeg",
                                "image/webp",
                                "image/gif",
                            ] {
                                filter.add_mime_type(mime);
                            }
                            for pat in ["*.png", "*.apng", "*.jpg", "*.jpeg", "*.webp", "*.gif"] {
                                filter.add_pattern(pat);
                            }
                            let filters = gio::ListStore::new::<gtk::FileFilter>();
                            filters.append(&filter);
                            dialog.set_filters(Some(&filters));
                            if !current_path.is_empty() {
                                let p = std::path::Path::new(&current_path);
                                if let Some(parent) = p.parent().filter(|d| d.is_dir()) {
                                    dialog.set_initial_folder(Some(&gio::File::for_path(parent)));
                                }
                            }
                            let pm_pick = pm_bridge.clone();
                            let slot_pick = slot.clone();
                            dialog.open(Some(&win_bridge), gio::Cancellable::NONE, move |res| {
                                let chosen = res
                                    .ok()
                                    .and_then(|f| f.path())
                                    .map(|p| resolve_possible_ellipsis_path(&p.to_string_lossy()));
                                pm_pick.borrow().bridge.send_file_picked(&slot_pick, chosen);
                            });
                        }
                        _ => {}
                    }
                }

                // Apply coalesced ActionConfigRows updates (and cache by action UUID for instant page-switch restore)
                if !latest_config_rows.is_empty() {
                    let active_gui_key = active_device_key_for(
                        &devs_bridge,
                        &act_bridge,
                        prof_bridge.borrow().device_kind,
                    );
                    let cur_target = *insp_bridge.current_target.borrow();
                    let cur_target_slot = format_target_slot(cur_target);
                    let pm = pm_bridge.borrow();
                    for (slot, rows) in latest_config_rows {
                        pm.set_live_config_rows(&slot, rows.clone());
                        let (opt_dkey, base_slot) = split_bridge_slot(&slot);
                        if MultiActionStep::is_virtual_multi_slot(base_slot) {
                            if let Some((ref active_vslot, ref cb)) = *active_step_bridge.borrow() {
                                if active_vslot == &slot {
                                    cb(&rows);
                                }
                            }
                            continue;
                        }
                        let dkey = opt_dkey.unwrap_or(&active_gui_key);
                        let matches_gui_dev = dkey == active_gui_key;
                        let target = parse_slot_target(base_slot);

                        // Cache rows against action UUID so switching back to this page later renders immediately
                        let action_uuid = if matches_gui_dev {
                            get_target_ref(&prof_bridge.borrow(), target).map(|a| a.uuid.clone())
                        } else {
                            let target_kind = devs_bridge
                                .borrow()
                                .iter()
                                .find(|d| d.stable_key() == dkey)
                                .map(|d| d.kind)
                                .unwrap_or_else(|| prof_bridge.borrow().device_kind);
                            let list = profs_bridge.borrow();
                            find_profile_idx_for_device(
                                &list,
                                &act_by_dev_bridge.borrow(),
                                dkey,
                                target_kind,
                            )
                            .and_then(|idx| get_target_ref(&list[idx], target))
                            .map(|a| a.uuid.clone())
                        };
                        if let Some(uuid) = action_uuid {
                            pm.set_cached_uuid_config_rows(&uuid, rows.clone());
                        }

                        if matches_gui_dev && cur_target_slot == base_slot {
                            insp_bridge.render_live_config_rows(base_slot, &rows);
                        }
                    }
                }

                let gui_window_open = win_bridge.is_visible() && win_bridge.is_mapped();

                if need_sidebar_refresh {
                    refresh_sidebar_bridge();
                }

                if gui_visual_dirty {
                    if gui_window_open {
                        let prof = prof_bridge.borrow();
                        canvas_bridge.render_profile_page(&prof);
                        if gui_inspector_full_refresh {
                            let cur_target = *insp_bridge.current_target.borrow();
                            if let Some(act) = get_target_ref(&prof, cur_target) {
                                insp_bridge.set_key_action(Some(act));
                            }
                        } else if gui_preview_dirty {
                            let cur_target = *insp_bridge.current_target.borrow();
                            if let Some(act) = get_target_ref(&prof, cur_target) {
                                insp_bridge.update_preview_only(act);
                            }
                        }
                    } else {
                        stale_bridge.set(true);
                    }
                } else if gui_preview_dirty {
                    if gui_window_open {
                        let prof = prof_bridge.borrow();
                        let cur_target = *insp_bridge.current_target.borrow();
                        if let Some(act) = get_target_ref(&prof, cur_target) {
                            insp_bridge.set_key_action(Some(act));
                        }
                    } else {
                        stale_bridge.set(true);
                    }
                }

                if need_persist_gui {
                    persist_bridge();
                } else if need_persist_bg {
                    ProfileStore::save_profiles_async(
                        &profs_bridge.borrow(),
                        &act_by_dev_bridge.borrow(),
                    );
                }

                // Non-blocking hardware push for ONLY the slots that actually changed
                if !dirty_hw_slots.is_empty() {
                    let hw = hw_bridge.borrow();
                    for (dkey, (dev, prof, slots)) in dirty_hw_slots {
                        if slots.len() > 4 || slots.contains("touchscreen") {
                            hw.sync_hardware_page(&dev.dev_path, &dkey, dev.kind, &prof);
                        } else {
                            for slot_name in slots {
                                hw.sync_single_slot(
                                    &dev.dev_path,
                                    &dkey,
                                    dev.kind,
                                    &prof,
                                    &slot_name,
                                );
                            }
                        }
                    }
                }

                // Start queued host-driven `SetMedia` transitions (60 FPS Canvas / ~30 FPS Hardware)
                let mut started_any_transition = false;
                if !pending_media_transitions.is_empty() {
                    let now = std::time::Instant::now();
                    ACTIVE_SLOT_TRANSITIONS.with(|m| {
                        let mut map = m.borrow_mut();
                        for (
                            canonical_key,
                            dkey,
                            base_slot,
                            kind,
                            duration_ms,
                            width,
                            height,
                            prev_rgba,
                            next_rgba,
                            action_uuid,
                            slot_appearance,
                        ) in pending_media_transitions
                        {
                            map.insert(
                                canonical_key,
                                ActiveSlotTransition {
                                    dkey,
                                    base_slot,
                                    kind,
                                    start: now,
                                    duration_ms,
                                    width,
                                    height,
                                    prev_rgba,
                                    next_rgba,
                                    action_uuid,
                                    slot_appearance,
                                    last_hw_push: None,
                                    finalize_media_sync: true,
                                },
                            );
                            started_any_transition = true;
                        }
                    });
                }

                // High-frequency volatile live frames (SetFrame): zero disk persistence,
                // zero full-page GTK re-render, zero texture-cache churn, direct single-slot USB push.
                // Optional `transition` triggers smooth host-driven 60 FPS Canvas / ~30 FPS HW interpolation.
                if !latest_live_frames.is_empty() {
                    let active_gui_key = active_device_key_for(
                        &devs_bridge,
                        &act_bridge,
                        prof_bridge.borrow().device_kind,
                    );
                    let cur_target = *insp_bridge.current_target.borrow();
                    let hw = hw_bridge.borrow();
                    for (raw_slot, (rgba, width, height, region, transition)) in latest_live_frames {
                        let (opt_dkey, base_slot) = split_bridge_slot(&raw_slot);
                        let dkey = opt_dkey.unwrap_or(&active_gui_key);
                        let is_gui = dkey == active_gui_key;
                        let target = parse_slot_target(base_slot);

                        let target_dev = devs_bridge
                            .borrow()
                            .iter()
                            .find(|d| d.stable_key() == dkey)
                            .cloned();

                        // Cross-page & custom-icon guard: only paint if slot still hosts an active
                        // plugin action AND (for Key/Dial) does NOT have a user-chosen custom icon.
                        // On Touchscreen, `icon_path` is the backdrop wallpaper (never blocks live SetFrame).
                        let target_surface = match target {
                            InspectorTarget::Key(_) => crate::native_sdk::SlotSurface::Key,
                            InspectorTarget::Dial(_) => crate::native_sdk::SlotSurface::Dial,
                            InspectorTarget::Touchscreen => crate::native_sdk::SlotSurface::Touchscreen,
                        };
                        let slot_meta = if is_gui {
                            let prof = prof_bridge.borrow();
                            // Option A: suppress masked dial frames while a Touch Strip action owns the strip
                            if matches!(target, InspectorTarget::Dial(_))
                                && prof.current_page().is_some_and(|p| p.has_touch_strip_action())
                            {
                                None
                            } else {
                                get_target_ref(&prof, target)
                                    .filter(|a| {
                                        !a.plugin_id.is_empty()
                                            && a.plugin_id != "system"
                                            && (target == InspectorTarget::Touchscreen
                                                || !a.active_appearance().custom_icon_override)
                                    })
                                    .map(|a| {
                                        let allow = nh_bridge.is_title_editable(
                                            &a.plugin_id,
                                            &a.action_id,
                                            target_surface,
                                        );
                                        (
                                            a.uuid.clone(),
                                            a.active_appearance().for_live_frame_overlay(allow),
                                        )
                                    })
                            }
                        } else {
                            let target_kind = target_dev
                                .as_ref()
                                .map(|d| d.kind)
                                .unwrap_or_else(|| prof_bridge.borrow().device_kind);
                            let list = profs_bridge.borrow();
                            find_profile_idx_for_device(
                                &list,
                                &act_by_dev_bridge.borrow(),
                                dkey,
                                target_kind,
                            )
                            .and_then(|idx| {
                                if matches!(target, InspectorTarget::Dial(_))
                                    && list[idx]
                                        .current_page()
                                        .is_some_and(|p| p.has_touch_strip_action())
                                {
                                    None
                                } else {
                                    get_target_ref(&list[idx], target)
                                }
                            })
                            .filter(|a| {
                                !a.plugin_id.is_empty()
                                    && a.plugin_id != "system"
                                    && (target == InspectorTarget::Touchscreen
                                        || !a.active_appearance().custom_icon_override)
                            })
                            .map(|a| {
                                let allow = nh_bridge.is_title_editable(
                                    &a.plugin_id,
                                    &a.action_id,
                                    target_surface,
                                );
                                (
                                    a.uuid.clone(),
                                    a.active_appearance().for_live_frame_overlay(allow),
                                )
                            })
                        };
                        let Some((action_uuid, slot_appearance)) = slot_meta else {
                            continue;
                        };

                        let canonical_key = scoped_bridge_slot(dkey, base_slot);
                        let parsed_tr = if region.is_none() {
                            transition.as_ref().and_then(|tr| {
                                crate::core::animation::TransitionKind::parse(&tr.kind).map(|k| {
                                    (k, k.resolve_duration_ms(tr.duration_ms))
                                })
                            })
                        } else {
                            None
                        };

                        if let Some((tr_kind, tr_dur)) = parsed_tr {
                            let prev_rgba = ACTIVE_SLOT_TRANSITIONS
                                .with(|m| {
                                    m.borrow().get(&canonical_key).map(|tr| {
                                        let el = tr.start.elapsed().as_secs_f32() * 1000.0;
                                        let p = (el / tr.duration_ms.max(1) as f32).clamp(0.0, 1.0);
                                        let cur = crate::core::animation::composite_transition_frame(
                                            tr.kind,
                                            &tr.prev_rgba,
                                            &tr.next_rgba,
                                            tr.width,
                                            tr.height,
                                            p,
                                        );
                                        std::sync::Arc::new(crate::core::animation::resize_rgba_buffer(
                                            &cur, tr.width, tr.height, width, height,
                                        ))
                                    })
                                })
                                .or_else(|| {
                                    LAST_SLOT_RGBA.with(|m| {
                                        m.borrow().get(&canonical_key).map(|(prev, pw, ph)| {
                                            if *pw == width && *ph == height {
                                                prev.clone()
                                            } else {
                                                std::sync::Arc::new(
                                                    crate::core::animation::resize_rgba_buffer(
                                                        prev, *pw, *ph, width, height,
                                                    ),
                                                )
                                            }
                                        })
                                    })
                                })
                                .unwrap_or_else(|| {
                                    let mut dark = vec![0u8; (width as usize) * (height as usize) * 4];
                                    for px in dark.chunks_exact_mut(4) {
                                        px[0] = 0x19;
                                        px[1] = 0x19;
                                        px[2] = 0x20;
                                        px[3] = 255;
                                    }
                                    std::sync::Arc::new(dark)
                                });

                            ACTIVE_SLOT_TRANSITIONS.with(|m| {
                                m.borrow_mut().insert(
                                    canonical_key,
                                    ActiveSlotTransition {
                                        dkey: dkey.to_string(),
                                        base_slot: base_slot.to_string(),
                                        kind: tr_kind,
                                        start: std::time::Instant::now(),
                                        duration_ms: tr_dur,
                                        width,
                                        height,
                                        prev_rgba,
                                        next_rgba: rgba,
                                        action_uuid,
                                        slot_appearance,
                                        last_hw_push: None,
                                        finalize_media_sync: false,
                                    },
                                );
                            });
                            started_any_transition = true;
                            continue;
                        }

                        // Direct (non-transition) frame cancels any in-flight transition on this slot
                        ACTIVE_SLOT_TRANSITIONS.with(|m| {
                            m.borrow_mut().remove(&canonical_key);
                        });
                        if region.is_none() {
                            LAST_SLOT_RGBA.with(|m| {
                                m.borrow_mut().insert(canonical_key, (rgba.clone(), width, height));
                            });
                        }

                        if is_gui {
                            if gui_window_open {
                                if let Some(tex) = canvas_bridge.update_live_slot_frame_with_region(
                                    base_slot, &rgba, width, height, region,
                                ) {
                                    if target == cur_target {
                                        insp_bridge.update_live_preview_texture(&tex);
                                    }
                                }
                            } else if region.is_none() {
                                // Window is minimized to tray: ZERO GTK4/GPU texture uploads or
                                // animations on the GUI — stash only the latest full frame tagged
                                // with its `action_uuid` for exact-match resync on window restore.
                                stash_hidden_live_frame(
                                    dkey,
                                    base_slot,
                                    action_uuid.clone(),
                                    rgba.clone(),
                                    width,
                                    height,
                                );
                                stale_bridge.set(true);
                            }
                        }

                        if let Some(dev) = target_dev {
                            hw.push_live_frame_with_region(
                                &dev.dev_path,
                                dev.kind,
                                base_slot,
                                rgba,
                                width,
                                height,
                                region,
                                Some(action_uuid),
                                Some(slot_appearance),
                            );
                        }
                    }
                }
                if started_any_transition {
                    ensure_transition_loop();
                }
            }
        });
        // Initial Canvas Render (Phase-1 parallel hardware boot already lit all connected decks!)
        let (init_w, init_h) = dock_manager.compute_canvas_bounds();
        canvas.update_scale_in_bounds(init_w, init_h);
        canvas.render_profile_page(&profile.borrow());
        canvas.select_key(0);
        let prof_init = profile.borrow();
        inspector.set_key_action(prof_init.current_page().and_then(|p| p.keys.get(&0)));
        inspector.sync_page_header(&prof_init);
        drop(prof_init);

        // Wire canvas button click handlers
        Self::bind_canvas_events(
            &canvas,
            &inspector,
            &profile,
            &plugin_manager,
            &native_host,
            &dispatch_native,
            &connected_devices,
            &active_device_idx,
            &hardware_manager,
        );

        // ===================== Multi-Device Hardware Event Channel Setup =====================
        // Receives `(device_index, HardwareEvent)` from ALL connected Stream Decks simultaneously!
        let (sender, receiver) = async_channel::unbounded::<(usize, HardwareEvent)>();
        let rescan_cb_cell: Rc<RefCell<Option<Rc<dyn Fn(&str, bool) -> usize>>>> =
            Rc::new(RefCell::new(None));
        let last_auto_recovery: Rc<Cell<Option<std::time::Instant>>> = Rc::new(Cell::new(None));

        let canvas_hw = canvas.clone();
        let inspector_hw = inspector.clone();
        let profile_hw = profile.clone();
        let profiles_hw = profiles.clone();
        let active_by_dev_hw = active_by_device.clone();
        let pm_hw = plugin_manager.clone();
        let nh_hw = native_host.clone();
        let disp_hw = dispatch_native.clone();
        let sleep_hw = deck_sleeping.clone();
        let sys_sleep_hw = system_sleeping.clone();
        let locked_hw = screen_locked.clone();
        let rescan_hw_cell = rescan_cb_cell.clone();
        let last_rec_hw = last_auto_recovery.clone();
        let devs_hw = connected_devices.clone();
        let act_hw = active_device_idx.clone();
        let hwm_hw = hardware_manager.clone();
        let persist_hw = persist_profiles.clone();
        let win_hw = window.clone();
        let stale_hw = gui_stale_while_hidden.clone();

        glib::spawn_future_local(async move {
            while let Ok((dev_idx, event)) = receiver.recv().await {
                if let HardwareEvent::DeviceLost { dev_path } = event {
                    if sys_sleep_hw.get() {
                        continue;
                    }
                    let now = std::time::Instant::now();
                    let recently_recovered = last_rec_hw
                        .get()
                        .map(|t| now.duration_since(t) < std::time::Duration::from_secs(3))
                        .unwrap_or(false);
                    if recently_recovered {
                        continue;
                    }
                    last_rec_hw.set(Some(now));
                    tracing::warn!(
                        "Stream Deck USB HID transport lost on {} — scheduling automatic recovery in 500ms",
                        dev_path.display()
                    );
                    let rescan_ref = rescan_hw_cell.clone();
                    let sys_sleep_ref = sys_sleep_hw.clone();
                    glib::timeout_add_local_once(
                        std::time::Duration::from_millis(500),
                        move || {
                            if sys_sleep_ref.get() {
                                return;
                            }
                            if let Some(cb) = rescan_ref.borrow().clone() {
                                let _ = cb("USB HID auto-recovery", true);
                            }
                        },
                    );
                    continue;
                }

                // Block all hardware keys, dials, and touch input while screen is locked or suspending
                if sys_sleep_hw.get() || locked_hw.get() {
                    continue;
                }

                let Some(dev) = devs_hw.borrow().get(dev_idx).cloned() else {
                    continue;
                };
                let dev_key = dev.stable_key();
                let is_active_deck = dev_idx == *act_hw.borrow();

                match event {
                    HardwareEvent::KeyDown { key_index } => {
                        tracing::info!(
                            "Physical Stream Deck Key Down [{}]: key {}",
                            dev.name,
                            key_index
                        );
                        if sleep_hw.borrow().get(&dev_key).copied().unwrap_or(false) {
                            disp_hw(dev_key.clone(), "sleep".into(), vec![HostCommand::ToggleSleep], None);
                            continue;
                        }

                        let prev_target = *inspector_hw.current_target.borrow();
                        let new_target = InspectorTarget::Key(key_index);
                        if is_active_deck {
                            canvas_hw.select_key(key_index);
                            canvas_hw.set_key_pressed(key_index, true);
                            inspector_hw.set_target(new_target);
                        }

                        let slot_str = format!("key_{key_index}");
                        if nh_hw.has_slot(&dev_key, &slot_str) {
                            let (cmds, updated) = nh_hw.handle_key_event(&dev_key, &slot_str, true);
                            disp_hw(dev_key.clone(), slot_str, cmds, updated);
                            if is_active_deck && prev_target != new_target {
                                let prof = profile_hw.borrow();
                                if let Some(page) = prof.current_page() {
                                    inspector_hw.set_key_action(page.keys.get(&key_index));
                                }
                            }
                            continue;
                        }

                        let mut is_plugin_action = false;
                        let mut toggled = false;
                        let mut updated_bg_prof: Option<Profile> = None;

                        if is_active_deck {
                            let mut prof = profile_hw.borrow_mut();
                            if let Some(page) = prof.current_page_mut() {
                                if let Some(action) = page.keys.get_mut(&key_index) {
                                    if !action.plugin_id.is_empty() && action.plugin_id != "system" {
                                        is_plugin_action = true;
                                    } else {
                                        if action.states.len() > 1 {
                                            action.toggle_state();
                                            toggled = true;
                                        }
                                        if action.action_id == "app_launcher.launch" {
                                            if let Some(desktop_id) = action.parameters.get("desktop_id") {
                                                let _ = pm_hw.borrow().launch_app_desktop(desktop_id);
                                            }
                                        }
                                    }
                                }
                            }
                        } else {
                            let mut prof_list = profiles_hw.borrow_mut();
                            if let Some(p_idx) = find_profile_idx_for_device(
                                &prof_list,
                                &active_by_dev_hw.borrow(),
                                &dev_key,
                                dev.kind,
                            ) {
                                if let Some(page) = prof_list[p_idx].current_page_mut() {
                                    if let Some(action) = page.keys.get_mut(&key_index) {
                                        if !action.plugin_id.is_empty() && action.plugin_id != "system" {
                                            is_plugin_action = true;
                                        } else {
                                            if action.states.len() > 1 {
                                                action.toggle_state();
                                                toggled = true;
                                            }
                                            if action.action_id == "app_launcher.launch" {
                                                if let Some(desktop_id) = action.parameters.get("desktop_id") {
                                                    let _ = pm_hw.borrow().launch_app_desktop(desktop_id);
                                                }
                                            }
                                        }
                                    }
                                }
                                if toggled {
                                    updated_bg_prof = Some(prof_list[p_idx].clone());
                                }
                            }
                        }

                        if is_plugin_action {
                            pm_hw
                                .borrow()
                                .bridge
                                .send_key_event(&scoped_bridge_slot(&dev_key, &slot_str), true);
                        }

                        if is_active_deck {
                            let prof = profile_hw.borrow();
                            if toggled {
                                canvas_hw.render_profile_page(&prof);
                                Self::sync_hardware(&devs_hw, *act_hw.borrow(), &hwm_hw, &prof);
                            }
                            if prev_target != new_target || toggled {
                                if let Some(page) = prof.current_page() {
                                    inspector_hw.set_key_action(page.keys.get(&key_index));
                                }
                            }
                        } else if let Some(up) = updated_bg_prof {
                            hwm_hw
                                .borrow()
                                .sync_hardware_page(&dev.dev_path, &dev_key, dev.kind, &up);
                            ProfileStore::save_profiles_async(
                                &profiles_hw.borrow(),
                                &active_by_dev_hw.borrow(),
                            );
                        }
                    }
                    HardwareEvent::KeyUp { key_index } => {
                        tracing::info!(
                            "Physical Stream Deck Key Up [{}]: key {}",
                            dev.name,
                            key_index
                        );
                        if is_active_deck {
                            canvas_hw.set_key_pressed(key_index, false);
                        }
                        let slot_str = format!("key_{key_index}");
                        if nh_hw.has_slot(&dev_key, &slot_str) {
                            let (cmds, updated) = nh_hw.handle_key_event(&dev_key, &slot_str, false);
                            disp_hw(dev_key, slot_str, cmds, updated);
                            continue;
                        }
                        let is_plugin_action = if is_active_deck {
                            profile_hw
                                .borrow()
                                .current_page()
                                .and_then(|p| p.keys.get(&key_index))
                                .map(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
                                .unwrap_or(false)
                        } else {
                            let prof_list = profiles_hw.borrow();
                            find_profile_idx_for_device(
                                &prof_list,
                                &active_by_dev_hw.borrow(),
                                &dev_key,
                                dev.kind,
                            )
                            .and_then(|i| prof_list[i].current_page())
                            .and_then(|p| p.keys.get(&key_index))
                            .map(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
                            .unwrap_or(false)
                        };
                        if is_plugin_action {
                            pm_hw
                                .borrow()
                                .bridge
                                .send_key_event(&scoped_bridge_slot(&dev_key, &slot_str), false);
                        }
                    }
                    HardwareEvent::DialRotate { dial_index, delta } => {
                        tracing::info!(
                            "Physical Stream Deck Dial Rotate [{}]: dial {}, delta {}",
                            dev.name,
                            dial_index,
                            delta
                        );
                        let has_touch_strip = if is_active_deck {
                            profile_hw
                                .borrow()
                                .current_page()
                                .is_some_and(|p| p.has_touch_strip_action())
                        } else {
                            let list = profiles_hw.borrow();
                            find_profile_idx_for_device(
                                &list,
                                &active_by_dev_hw.borrow(),
                                &dev_key,
                                dev.kind,
                            )
                            .and_then(|i| list[i].current_page())
                            .is_some_and(|p| p.has_touch_strip_action())
                        };
                        if has_touch_strip {
                            if nh_hw.has_slot(&dev_key, "touchscreen") {
                                let (cmds, updated) =
                                    nh_hw.handle_touch_strip_dial_rotate(&dev_key, dial_index, delta);
                                disp_hw(dev_key, "touchscreen".into(), cmds, updated);
                            } else {
                                pm_hw.borrow().bridge.send_touch_strip_event(
                                    &scoped_bridge_slot(&dev_key, "touchscreen"),
                                    "dial_turn",
                                    Some(dial_index),
                                    Some(delta),
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                );
                            }
                            continue;
                        }
                        let slot_str = format!("dial_{dial_index}");
                        if nh_hw.has_slot(&dev_key, &slot_str) {
                            let (cmds, updated) = nh_hw.handle_dial_rotate(&dev_key, &slot_str, delta);
                            disp_hw(dev_key, slot_str, cmds, updated);
                        } else {
                            pm_hw.borrow().bridge.send_dial_event(
                                &scoped_bridge_slot(&dev_key, &slot_str),
                                "turn",
                                delta,
                            );
                        }
                    }
                    HardwareEvent::DialPress { dial_index } => {
                        tracing::info!(
                            "Physical Stream Deck Dial Press [{}]: dial {}",
                            dev.name,
                            dial_index
                        );
                        if is_active_deck {
                            canvas_hw.set_dial_pressed(dial_index, true);
                        }
                        let has_touch_strip = if is_active_deck {
                            profile_hw
                                .borrow()
                                .current_page()
                                .is_some_and(|p| p.has_touch_strip_action())
                        } else {
                            let list = profiles_hw.borrow();
                            find_profile_idx_for_device(
                                &list,
                                &active_by_dev_hw.borrow(),
                                &dev_key,
                                dev.kind,
                            )
                            .and_then(|i| list[i].current_page())
                            .is_some_and(|p| p.has_touch_strip_action())
                        };
                        if has_touch_strip {
                            if nh_hw.has_slot(&dev_key, "touchscreen") {
                                let (cmds, updated) =
                                    nh_hw.handle_touch_strip_dial_press(&dev_key, dial_index, true);
                                disp_hw(dev_key, "touchscreen".into(), cmds, updated);
                            } else {
                                pm_hw.borrow().bridge.send_touch_strip_event(
                                    &scoped_bridge_slot(&dev_key, "touchscreen"),
                                    "dial_press",
                                    Some(dial_index),
                                    Some(0),
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                );
                            }
                            continue;
                        }
                        let slot_str = format!("dial_{dial_index}");
                        if nh_hw.has_slot(&dev_key, &slot_str) {
                            let (cmds, updated) = nh_hw.handle_dial_press(&dev_key, &slot_str, true);
                            disp_hw(dev_key, slot_str, cmds, updated);
                        } else {
                            pm_hw.borrow().bridge.send_dial_event(
                                &scoped_bridge_slot(&dev_key, &slot_str),
                                "press",
                                0,
                            );
                        }
                    }
                    HardwareEvent::DialRelease { dial_index } => {
                        tracing::info!(
                            "Physical Stream Deck Dial Release [{}]: dial {}",
                            dev.name,
                            dial_index
                        );
                        if is_active_deck {
                            canvas_hw.set_dial_pressed(dial_index, false);
                        }
                        let has_touch_strip = if is_active_deck {
                            profile_hw
                                .borrow()
                                .current_page()
                                .is_some_and(|p| p.has_touch_strip_action())
                        } else {
                            let list = profiles_hw.borrow();
                            find_profile_idx_for_device(
                                &list,
                                &active_by_dev_hw.borrow(),
                                &dev_key,
                                dev.kind,
                            )
                            .and_then(|i| list[i].current_page())
                            .is_some_and(|p| p.has_touch_strip_action())
                        };
                        if has_touch_strip {
                            if nh_hw.has_slot(&dev_key, "touchscreen") {
                                let (cmds, updated) =
                                    nh_hw.handle_touch_strip_dial_press(&dev_key, dial_index, false);
                                disp_hw(dev_key, "touchscreen".into(), cmds, updated);
                            } else {
                                pm_hw.borrow().bridge.send_touch_strip_event(
                                    &scoped_bridge_slot(&dev_key, "touchscreen"),
                                    "dial_release",
                                    Some(dial_index),
                                    Some(0),
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                );
                            }
                            continue;
                        }
                        let slot_str = format!("dial_{dial_index}");
                        if nh_hw.has_slot(&dev_key, &slot_str) {
                            let (cmds, updated) = nh_hw.handle_dial_press(&dev_key, &slot_str, false);
                            disp_hw(dev_key, slot_str, cmds, updated);
                        } else {
                            pm_hw.borrow().bridge.send_dial_event(
                                &scoped_bridge_slot(&dev_key, &slot_str),
                                "release",
                                0,
                            );
                        }
                    }
                    HardwareEvent::TouchTap { slot, x, y, is_long } => {
                        tracing::info!(
                            "Physical Stream Deck Touch Tap [{}]: slot {}, x {}, y {}, long={}",
                            dev.name,
                            slot,
                            x,
                            y,
                            is_long
                        );
                        if is_active_deck {
                            canvas_hw.pulse_dial_press(slot, 115);
                        }
                        let has_touch_strip = if is_active_deck {
                            profile_hw
                                .borrow()
                                .current_page()
                                .is_some_and(|p| p.has_touch_strip_action())
                        } else {
                            let list = profiles_hw.borrow();
                            find_profile_idx_for_device(
                                &list,
                                &active_by_dev_hw.borrow(),
                                &dev_key,
                                dev.kind,
                            )
                            .and_then(|i| list[i].current_page())
                            .is_some_and(|p| p.has_touch_strip_action())
                        };
                        if has_touch_strip {
                            let (tw, th) = dev.kind.touchscreen_size().unwrap_or((800, 100));
                            let norm_x = (x as f64 / (tw.max(1) as f64)).clamp(0.0, 1.0);
                            let norm_y = (y as f64 / (th.max(1) as f64)).clamp(0.0, 1.0);
                            if nh_hw.has_slot(&dev_key, "touchscreen") {
                                let (cmds, updated) =
                                    nh_hw.handle_touch_tap(&dev_key, "touchscreen", norm_x, norm_y);
                                disp_hw(dev_key, "touchscreen".into(), cmds, updated);
                            } else {
                                pm_hw.borrow().bridge.send_touch_strip_event(
                                    &scoped_bridge_slot(&dev_key, "touchscreen"),
                                    if is_long { "long_tap" } else { "tap" },
                                    Some(slot),
                                    None,
                                    Some(x),
                                    Some(y),
                                    Some(norm_x),
                                    Some(norm_y),
                                    Some(is_long),
                                );
                            }
                            continue;
                        }
                        let slot_str = format!("dial_{slot}");
                        let local_x = (x as f64 - (slot as f64 * 200.0)).clamp(0.0, 200.0);
                        let norm_x = (local_x / 200.0).clamp(0.0, 1.0);
                        let norm_y = (y as f64 / 100.0).clamp(0.0, 1.0);
                        if nh_hw.has_slot(&dev_key, &slot_str) {
                            let (cmds, updated) =
                                nh_hw.handle_touch_tap(&dev_key, &slot_str, norm_x, norm_y);
                            disp_hw(dev_key, slot_str, cmds, updated);
                        } else {
                            pm_hw.borrow().bridge.send_dial_tap(
                                &scoped_bridge_slot(&dev_key, &slot_str),
                                norm_x,
                                norm_y,
                            );
                        }
                    }
                    HardwareEvent::TouchSwipe { is_right } => {
                        tracing::info!(
                            "Physical Stream Deck Touch Swipe [{}]: right={}",
                            dev.name,
                            is_right
                        );
                        let (is_folder_exit, swipe_mode, has_touch_strip) = if is_active_deck {
                            let p = profile_hw.borrow();
                            let pg = p.current_page();
                            (
                                p.is_current_folder_swipe_exit(),
                                pg.map(|g| g.effective_touchscreen_swipe_mode())
                                    .unwrap_or(crate::models::TouchscreenSwipeMode::SwitchPages),
                                pg.is_some_and(|g| g.has_touch_strip_action()),
                            )
                        } else {
                            let list = profiles_hw.borrow();
                            find_profile_idx_for_device(
                                &list,
                                &active_by_dev_hw.borrow(),
                                &dev_key,
                                dev.kind,
                            )
                            .map(|i| {
                                let pg = list[i].current_page();
                                (
                                    list[i].is_current_folder_swipe_exit(),
                                    pg.map(|g| g.effective_touchscreen_swipe_mode())
                                        .unwrap_or(crate::models::TouchscreenSwipeMode::SwitchPages),
                                    pg.is_some_and(|g| g.has_touch_strip_action()),
                                )
                            })
                            .unwrap_or((false, crate::models::TouchscreenSwipeMode::SwitchPages, false))
                        };
                        if !is_folder_exit
                            && swipe_mode == crate::models::TouchscreenSwipeMode::SendToAction
                            && has_touch_strip
                        {
                            if nh_hw.has_slot(&dev_key, "touchscreen") {
                                let (cmds, updated) =
                                    nh_hw.handle_touch_strip_swipe(&dev_key, is_right);
                                disp_hw(dev_key, "touchscreen".into(), cmds, updated);
                            } else {
                                pm_hw.borrow().bridge.send_touch_strip_event(
                                    &scoped_bridge_slot(&dev_key, "touchscreen"),
                                    if is_right { "swipe_right" } else { "swipe_left" },
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                );
                            }
                            continue;
                        }
                        let is_swipe_active = is_folder_exit
                            || swipe_mode == crate::models::TouchscreenSwipeMode::SwitchPages;
                        if is_swipe_active {
                            let p_names: Vec<String> = profiles_hw
                                .borrow()
                                .iter()
                                .filter(|p| p.device_kind == dev.kind)
                                .map(|p| p.name.clone())
                                .collect();
                            let cur_b = WindowState::load_cached().brightness_for(&dev_key);
                            if is_active_deck {
                                let mut p = profile_hw.borrow_mut();
                                let changed = p.handle_touch_swipe(is_right);
                                if !changed {
                                    continue;
                                }
                                let p_imm = p.clone();
                                drop(p);
                                sync_device_runtime(
                                    &dev_key,
                                    &p_imm,
                                    p_names,
                                    cur_b,
                                    &pm_hw.borrow(),
                                    &nh_hw,
                                );
                                if win_hw.is_visible() && win_hw.is_mapped() {
                                    canvas_hw.render_profile_page(&p_imm);
                                    let cur_target = *inspector_hw.current_target.borrow();
                                    inspector_hw.set_key_action(get_target_ref(&p_imm, cur_target));
                                    inspector_hw.sync_page_header(&p_imm);
                                } else {
                                    stale_hw.set(true);
                                }
                                Self::sync_hardware(&devs_hw, *act_hw.borrow(), &hwm_hw, &p_imm);
                                persist_hw();
                            } else {
                                let mut updated_prof: Option<Profile> = None;
                                {
                                    let mut list = profiles_hw.borrow_mut();
                                    if let Some(p_idx) = find_profile_idx_for_device(
                                        &list,
                                        &active_by_dev_hw.borrow(),
                                        &dev_key,
                                        dev.kind,
                                    ) {
                                        if list[p_idx].handle_touch_swipe(is_right) {
                                            updated_prof = Some(list[p_idx].clone());
                                        }
                                    }
                                }
                                if let Some(p_imm) = updated_prof {
                                    sync_device_runtime(
                                        &dev_key,
                                        &p_imm,
                                        p_names,
                                        cur_b,
                                        &pm_hw.borrow(),
                                        &nh_hw,
                                    );
                                    hwm_hw.borrow().sync_hardware_page(
                                        &dev.dev_path,
                                        &dev_key,
                                        dev.kind,
                                        &p_imm,
                                    );
                                    ProfileStore::save_profiles_async(
                                        &profiles_hw.borrow(),
                                        &active_by_dev_hw.borrow(),
                                    );
                                }
                            }
                        }
                    }
                    HardwareEvent::DeviceLost { .. } => {}
                }
            }
        });

        // Start simultaneous USB HID listeners for EVERY connected Stream Deck
        {
            let devs = connected_devices.borrow();
            for (idx, dev) in devs.iter().enumerate() {
                let s = sender.clone();
                hardware_manager.borrow().start_listener(
                    dev.dev_path.clone(),
                    dev.kind,
                    move |event| {
                        let _ = s.send_blocking((idx, event));
                    },
                );
            }
        }

        // ===================== Synchronize Profile & Header =====================
        let sync_all_with_hw = {
            let profs = profiles.clone();
            let act_id = active_profile_id.clone();
            let act_by_dev = active_by_device.clone();
            let p_cur = profile.clone();
            let c_cur = canvas.clone();
            let insp_cur = inspector.clone();
            let pm_cur = plugin_manager.clone();
            let nh_cur = native_host.clone();
            let d_cur = connected_devices.clone();
            let act_idx = active_device_idx.clone();
            let h_cur = hardware_manager.clone();
            let hdr = header.clone();
            let sync_prof_dd = syncing_profile_dropdown.clone();

            Rc::new(move |push_to_hw: bool| {
                let devs = d_cur.borrow();
                let cur_idx = *act_idx.borrow();
                let cur_dev = devs.get(cur_idx).cloned();
                let dev_kind = cur_dev.as_ref().map(|d| d.kind).unwrap_or(DeviceKind::StreamDeckPlus);
                let dev_key = cur_dev
                    .as_ref()
                    .map(|d| d.stable_key())
                    .unwrap_or_else(|| format!("{dev_kind:?}"));
                drop(devs);

                let mut profs_b = profs.borrow_mut();
                let matching_indices: Vec<usize> = profs_b
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.device_kind == dev_kind)
                    .map(|(i, _)| i)
                    .collect();

                let cur_id = act_id.borrow().clone();
                let found_idx = matching_indices
                    .iter()
                    .find(|&&i| profs_b[i].id == cur_id)
                    .copied()
                    .or_else(|| {
                        let mapped = act_by_dev.borrow().get(&dev_key).cloned();
                        mapped.and_then(|mid| matching_indices.iter().find(|&&i| profs_b[i].id == mid).copied())
                    })
                    .or_else(|| matching_indices.first().copied());

                if let Some(target_idx) = found_idx {
                    *act_id.borrow_mut() = profs_b[target_idx].id.clone();
                    *p_cur.borrow_mut() = profs_b[target_idx].clone();
                } else {
                    let new_p = Profile::new_for_device("Default Profile", dev_kind);
                    *act_id.borrow_mut() = new_p.id.clone();
                    *p_cur.borrow_mut() = new_p.clone();
                    profs_b.push(new_p);
                }

                act_by_dev.borrow_mut().insert(dev_key.clone(), act_id.borrow().clone());

                let p_names: Vec<String> = profs_b
                    .iter()
                    .filter(|p| p.device_kind == dev_kind)
                    .map(|p| p.name.clone())
                    .collect();
                let selected_pos = profs_b
                    .iter()
                    .filter(|p| p.device_kind == dev_kind)
                    .position(|p| p.id == *act_id.borrow())
                    .unwrap_or(0);
                ProfileStore::save_profiles_async(&profs_b, &act_by_dev.borrow());
                drop(profs_b);

                c_cur.set_active_device_key(&dev_key);
                insp_cur.set_active_device_key(&dev_key);
                sync_prof_dd.set(true);
                hdr.update_profiles(&p_names, selected_pos);
                sync_prof_dd.set(false);
                let prof = p_cur.borrow();
                sync_available_decks_snapshot(
                    &d_cur.borrow(),
                    &profs.borrow(),
                    &act_by_dev.borrow(),
                    &dev_key,
                    &prof,
                    &nh_cur,
                );
                let cur_b = WindowState::load_cached().brightness_for(&dev_key);
                sync_device_runtime(
                    &dev_key,
                    &prof,
                    p_names,
                    cur_b,
                    &pm_cur.borrow(),
                    &nh_cur,
                );
                c_cur.render_profile_page(&prof);
                let cur_target = *insp_cur.current_target.borrow();
                insp_cur.set_key_action(get_target_ref(&prof, cur_target));
                insp_cur.sync_page_header(&prof);
                if push_to_hw {
                    Self::sync_hardware(&d_cur, cur_idx, &h_cur, &prof);
                }
            })
        };

        let sync_all: Rc<dyn Fn()> = {
            let f = sync_all_with_hw.clone();
            Rc::new(move || f(true))
        };

        // Run initial UI & bridge sync for active device PLUS all background connected decks
        // so EVERY deck has live native + bridge action runtimes immediately from boot!
        sync_all_with_hw(false);
        {
            let devs = connected_devices.borrow();
            let cur_idx = *active_device_idx.borrow();
            let prof_list = profiles.borrow();
            let act_map = active_by_device.borrow();
            let store_snap = ProfileStore {
                profiles: prof_list.clone(),
                active_by_device: act_map.clone(),
            };
            let ws = WindowState::load_cached();
            let pm = plugin_manager.borrow();
            for (idx, d) in devs.iter().enumerate() {
                if idx == cur_idx {
                    continue;
                }
                let skey = d.stable_key();
                let p = store_snap.active_profile_for(&skey, d.kind);
                let p_names: Vec<String> = prof_list
                    .iter()
                    .filter(|pr| pr.device_kind == d.kind)
                    .map(|pr| pr.name.clone())
                    .collect();
                let cur_b = ws.brightness_for(&skey);
                sync_device_runtime(&skey, &p, p_names, cur_b, &pm, &native_host);
            }
        }

        // Connect Header Profile Dropdown switching
        // Defer profile sync to the next GLib idle tick (coalesced) so GTK4 finishes closing
        // `GtkDropDown`'s popover and unwinding `GtkListView` selection/activation before
        // `sync_all` touches the dropdown model, canvas, or inspector (prevents GTK4 SIGSEGV).
        let profs_dd = profiles.clone();
        let act_id_dd = active_profile_id.clone();
        let devs_dd = connected_devices.clone();
        let act_idx_dd = active_device_idx.clone();
        let sync_dd = sync_all.clone();
        let persist_dd = persist_profiles.clone();
        let sync_prof_dd_guard = syncing_profile_dropdown.clone();
        let manual_ov_dd = manual_override_by_device.clone();
        let last_ext_dd = last_external_focused_window.clone();
        let pending_prof_switch: Rc<RefCell<Option<(String, String)>>> =
            Rc::new(RefCell::new(None));
        header.profile_dropdown.connect_selected_notify(move |dd| {
            if sync_prof_dd_guard.get() {
                return;
            }
            let raw_sel = dd.selected();
            if raw_sel == gtk::INVALID_LIST_POSITION {
                return;
            }
            let sel = raw_sel as usize;
            let devs = devs_dd.borrow();
            let cur_idx = *act_idx_dd.borrow();
            let cur_dev = devs.get(cur_idx).cloned();
            let dev_kind = cur_dev
                .as_ref()
                .map(|d| d.kind)
                .unwrap_or(DeviceKind::StreamDeckPlus);
            let dev_key = cur_dev
                .as_ref()
                .map(|d| d.stable_key())
                .unwrap_or_else(|| format!("{dev_kind:?}"));
            drop(devs);

            let profs_b = profs_dd.borrow();
            let matching: Vec<_> = profs_b.iter().filter(|p| p.device_kind == dev_kind).collect();
            let Some(target) = matching.get(sel) else {
                return;
            };
            let target_id = target.id.clone();
            drop(profs_b);

            if target_id == *act_id_dd.borrow() {
                return;
            }

            let should_schedule = pending_prof_switch
                .borrow_mut()
                .replace((dev_key, target_id))
                .is_none();
            if should_schedule {
                let pending_run = pending_prof_switch.clone();
                let act_id_run = act_id_dd.clone();
                let manual_ov_run = manual_ov_dd.clone();
                let last_ext_run = last_ext_dd.clone();
                let persist_run = persist_dd.clone();
                let sync_run = sync_dd.clone();
                glib::idle_add_local_once(move || {
                    let Some((dev_key, target_id)) = pending_run.borrow_mut().take() else {
                        return;
                    };
                    if target_id == *act_id_run.borrow() {
                        return;
                    }
                    if let Some(ref ext_win) = *last_ext_run.borrow() {
                        let tok = normalize_app_token(&ext_win.preferred_link_id());
                        if !tok.is_empty() {
                            manual_ov_run.borrow_mut().insert(dev_key, tok);
                        }
                    }
                    persist_run();
                    *act_id_run.borrow_mut() = target_id;
                    sync_run();
                });
            }
        });

        // ===================== Connect Device Dropdown Switcher =====================
        let canvas_dev = canvas.clone();
        let profile_dev = profile.clone();
        let inspector_dev = inspector.clone();
        let pm_dev = plugin_manager.clone();
        let nh_dev = native_host.clone();
        let disp_dev = dispatch_native.clone();
        let devs_select = connected_devices.clone();
        let hw_dev_switch = hardware_manager.clone();
        let active_idx_switch = active_device_idx.clone();
        let act_id_dev = active_profile_id.clone();
        let act_by_dev_sw = active_by_device.clone();
        let sync_dev_change = sync_all.clone();
        let persist_dev = persist_profiles.clone();
        let dm_dev = dock_manager.clone();
        let syncing_device_dropdown = Rc::new(Cell::new(false));
        let sync_dd_guard = syncing_device_dropdown.clone();
        let pending_dev_switch: Rc<RefCell<Option<usize>>> = Rc::new(RefCell::new(None));

        header.device_dropdown.connect_selected_notify(move |dd| {
            if sync_dd_guard.get() {
                return;
            }
            let raw_sel = dd.selected();
            if raw_sel == gtk::INVALID_LIST_POSITION {
                return;
            }
            let sel_idx = raw_sel as usize;
            if sel_idx == *active_idx_switch.borrow() {
                return;
            }
            let should_schedule = pending_dev_switch
                .borrow_mut()
                .replace(sel_idx)
                .is_none();
            if should_schedule {
                let pending_run = pending_dev_switch.clone();
                let persist_run = persist_dev.clone();
                let devs_run = devs_select.clone();
                let active_idx_run = active_idx_switch.clone();
                let act_by_dev_run = act_by_dev_sw.clone();
                let act_id_run = act_id_dev.clone();
                let canvas_run = canvas_dev.clone();
                let dm_run = dm_dev.clone();
                let inspector_run = inspector_dev.clone();
                let sync_run = sync_dev_change.clone();
                let profile_run = profile_dev.clone();
                let pm_run = pm_dev.clone();
                let nh_run = nh_dev.clone();
                let disp_run = disp_dev.clone();
                let hw_run = hw_dev_switch.clone();
                glib::idle_add_local_once(move || {
                    let Some(sel_idx) = pending_run.borrow_mut().take() else {
                        return;
                    };
                    if sel_idx == *active_idx_run.borrow() {
                        return;
                    }
                    // Save edits on the previous device before switching active canvas view
                    persist_run();
                    let dev_opt = devs_run.borrow().get(sel_idx).cloned();
                    if let Some(dev) = dev_opt {
                        *active_idx_run.borrow_mut() = sel_idx;

                        if let Some(saved_pid) =
                            act_by_dev_run.borrow().get(&dev.stable_key()).cloned()
                        {
                            *act_id_run.borrow_mut() = saved_pid;
                        }

                        // 1. Rebuild canvas grid, touchscreen, and dials for the selected device
                        canvas_run.build_hardware_layout(dev.kind);
                        let (aw, ah) = dm_run.compute_canvas_bounds();
                        canvas_run.update_scale_in_bounds(aw, ah);
                        canvas_run.select_key(0);
                        inspector_run.set_target(InspectorTarget::Key(0));
                        sync_run();

                        // 2. Rebind click events to newly created buttons and dials
                        Self::bind_canvas_events(
                            &canvas_run,
                            &inspector_run,
                            &profile_run,
                            &pm_run,
                            &nh_run,
                            &disp_run,
                            &devs_run,
                            &active_idx_run,
                            &hw_run,
                        );
                    }
                });
            }
        });

        // ===================== Unified Hardware Rescan & Full-Sync Helper =====================
        // Used by System Resume (PrepareForSleep), Tray -> Rescan Hardware, and USB HID auto-recovery.
        let rescan_and_sync_hardware: Rc<dyn Fn(&str, bool) -> usize> = {
            let hw_r = hardware_manager.clone();
            let devs_r = connected_devices.clone();
            let hdr_r = header.clone();
            let tray_r = tray.clone();
            let sender_r = sender.clone();
            let profs_r = profiles.clone();
            let act_id_r = active_profile_id.clone();
            let act_map_r = active_by_device.clone();
            let sync_ui_r = sync_all_with_hw.clone();
            let persist_r = persist_profiles.clone();
            let canvas_r = canvas.clone();
            let dm_r = dock_manager.clone();
            let insp_r = inspector.clone();
            let prof_r = profile.clone();
            let pm_r = plugin_manager.clone();
            let nh_r = native_host.clone();
            let disp_r = dispatch_native.clone();
            let act_idx_r = active_device_idx.clone();
            let sleep_r = deck_sleeping.clone();
            let locked_r = screen_locked.clone();
            let sync_dd_r = syncing_device_dropdown.clone();
            let settings_hook_r = settings_refresh_hook.clone();
            let sync_smart_r = sync_smart_profiles_runtime_cell.clone();

            Rc::new(move |reason: &str, force_reset_transport: bool| -> usize {
                tracing::info!("Re-enumerating Elgato Stream Deck hardware ({reason})...");
                persist_r();

                let prev_stable_key = devs_r
                    .borrow()
                    .get(*act_idx_r.borrow())
                    .map(|d| d.stable_key());

                if force_reset_transport {
                    hw_r.borrow().reset_transport();
                } else {
                    hw_r.borrow().stop_all_listeners();
                    hw_r.borrow().stop_all_animations();
                }

                let new_devs = hw_r.borrow().scan_devices();
                let active_paths: std::collections::HashSet<std::path::PathBuf> =
                    new_devs.iter().map(|d| d.dev_path.clone()).collect();
                hw_r.borrow().prune_stale_handles(&active_paths);
                let restored_idx = prev_stable_key
                    .as_deref()
                    .and_then(|prev_key| new_devs.iter().position(|d| d.stable_key() == prev_key))
                    .unwrap_or(0);

                let tray_names: Vec<String> = new_devs.iter().map(|d| d.name.clone()).collect();
                *devs_r.borrow_mut() = new_devs.clone();
                *act_idx_r.borrow_mut() = restored_idx;

                sync_dd_r.set(true);
                hdr_r.populate_devices(&new_devs);
                if restored_idx < new_devs.len() {
                    hdr_r.device_dropdown.set_selected(restored_idx as u32);
                }
                sync_dd_r.set(false);
                tray_r.borrow().update_devices(tray_names);

                let settings_cb_opt = settings_hook_r.borrow().clone();
                if let Some(cb) = settings_cb_opt {
                    cb();
                }

                if let Some(active_dev) = new_devs.get(restored_idx) {
                    if let Some(saved_pid) = act_map_r.borrow().get(&active_dev.stable_key()).cloned() {
                        *act_id_r.borrow_mut() = saved_pid;
                    }
                    canvas_r.build_hardware_layout(active_dev.kind);
                    let (aw, ah) = dm_r.compute_canvas_bounds();
                    canvas_r.update_scale_in_bounds(aw, ah);
                    Self::bind_canvas_events(
                        &canvas_r,
                        &insp_r,
                        &prof_r,
                        &pm_r,
                        &nh_r,
                        &disp_r,
                        &devs_r,
                        &act_idx_r,
                        &hw_r,
                    );
                }

                // Refresh UI, NativePluginHost slots, and Python bridge WITHOUT redundant sync hardware push
                sync_ui_r(false);

                let active_keys: std::collections::HashSet<String> =
                    new_devs.iter().map(|d| d.stable_key()).collect();
                nh_r.retain_devices(&active_keys);
                {
                    let gui_key = active_device_key_for(&devs_r, &act_idx_r, prof_r.borrow().device_kind);
                    sync_available_decks_snapshot(
                        &new_devs,
                        &profs_r.borrow(),
                        &act_map_r.borrow(),
                        &gui_key,
                        &prof_r.borrow(),
                        &nh_r,
                    );
                }

                let st = WindowState::load_cached();
                let profs_snap = profs_r.borrow().clone();
                let store_snap = ProfileStore {
                    profiles: profs_snap.clone(),
                    active_by_device: act_map_r.borrow().clone(),
                };
                let pm_guard = pm_r.borrow();
                let mut targets = Vec::new();
                for (idx, d) in new_devs.iter().enumerate() {
                    let skey = d.stable_key();
                    let p = store_snap.active_profile_for(&skey, d.kind);
                    let b = if sleep_r.borrow().get(&skey).copied().unwrap_or(false) {
                        0
                    } else {
                        st.brightness_for(&skey)
                    };
                    if idx != restored_idx {
                        let p_names: Vec<String> = profs_snap
                            .iter()
                            .filter(|pr| pr.device_kind == d.kind)
                            .map(|pr| pr.name.clone())
                            .collect();
                        sync_device_runtime(&skey, &p, p_names, b, &pm_guard, &nh_r);
                    }
                    targets.push((d.dev_path.clone(), skey, d.kind, p, b));
                    let s = sender_r.clone();
                    hw_r.borrow().start_listener(d.dev_path.clone(), d.kind, move |ev| {
                        let _ = s.send_blocking((idx, ev));
                    });
                }
                drop(pm_guard);
                if !targets.is_empty() {
                    if locked_r.get() {
                        let brand_targets: Vec<_> = targets
                            .iter()
                            .map(|(p, _, kind, _, b)| (p.clone(), *kind, *b))
                            .collect();
                        hw_r.borrow()
                            .fade_to_branding_all_async(brand_targets, force_reset_transport);
                    } else {
                        let assumed = if force_reset_transport { Some(0) } else { None };
                        hw_r.borrow().fade_in_all_devices_async(targets, assumed);
                    }
                }

                tracing::info!(
                    "Hardware re-enumeration ({reason}) complete: {} device(s) active",
                    new_devs.len()
                );
                let smart_cb_opt = sync_smart_r.borrow().clone();
                if let Some(cb) = smart_cb_opt {
                    cb();
                }
                new_devs.len()
            })
        };
        *rescan_cb_cell.borrow_mut() = Some(rescan_and_sync_hardware.clone());

        // ===================== Wire Native System Tray Events =====================
        {
            let win_tray = window.clone();
            let dm_tray = dock_manager.clone();
            let quit_tray = perform_full_quit.clone();
            let rescan_tray = rescan_and_sync_hardware.clone();

            glib::spawn_future_local(async move {
                while let Ok(cmd) = tray_rx.recv().await {
                    match cmd {
                        TrayCommand::ToggleWindow => {
                            if win_tray.is_visible() {
                                dm_tray.set_floating_windows_visible(false);
                                win_tray.set_visible(false);
                            } else {
                                win_tray.set_visible(true);
                                win_tray.present();
                                dm_tray.set_floating_windows_visible(true);
                            }
                        }
                        TrayCommand::ShowWindow => {
                            win_tray.set_visible(true);
                            win_tray.present();
                            dm_tray.set_floating_windows_visible(true);
                        }
                        TrayCommand::RescanHardware => {
                            let _ = rescan_tray("system tray", true);
                        }
                        TrayCommand::Quit => {
                            quit_tray();
                        }
                    }
                }
            });
        }

        // Resync GUI canvas & latest resting live frames the instant Ballista is restored from tray,
        // and run unified automatic Ballista + Market plugin update checks (when enabled) on every window draw.
        {
            let stale_map = gui_stale_while_hidden.clone();
            let prof_map = profile.clone();
            let profs_map = profiles.clone();
            let act_id_map = active_profile_id.clone();
            let devs_map = connected_devices.clone();
            let act_map = active_device_idx.clone();
            let canvas_map = canvas.clone();
            let insp_map = inspector.clone();
            let dm_map = dock_manager.clone();
            let win_upd_map = window.clone();
            let pm_upd_map = plugin_manager.clone();
            let hdr_upd_map = header.clone();
            let sync_prof_dd_map = syncing_profile_dropdown.clone();
            let last_auto_check: Rc<Cell<Option<std::time::Instant>>> = Rc::new(Cell::new(None));
            window.connect_map(move |_| {
                dm_map.on_window_mapped();
                dm_map.set_floating_windows_visible(true);
                if stale_map.replace(false) {
                    let prof = prof_map.borrow();
                    let active_gui_key = active_device_key_for(&devs_map, &act_map, prof.device_kind);
                    {
                        let profs_b = profs_map.borrow();
                        let cur_id = act_id_map.borrow().clone();
                        let p_names: Vec<String> = profs_b
                            .iter()
                            .filter(|p| p.device_kind == prof.device_kind)
                            .map(|p| p.name.clone())
                            .collect();
                        let sel_pos = profs_b
                            .iter()
                            .filter(|p| p.device_kind == prof.device_kind)
                            .position(|p| p.id == cur_id)
                            .unwrap_or(0);
                        sync_prof_dd_map.set(true);
                        hdr_upd_map.update_profiles(&p_names, sel_pos);
                        sync_prof_dd_map.set(false);
                    }
                    canvas_map.render_profile_page(&prof);
                    let cur_target = *insp_map.current_target.borrow();
                    insp_map.set_key_action(get_target_ref(&prof, cur_target));
                    insp_map.sync_page_header(&prof);

                    let stashed = drain_device_hidden_live_frames(&active_gui_key);
                    for (base_slot, stashed_uuid, rgba, width, height) in stashed {
                        let target = parse_slot_target(&base_slot);
                        let valid = get_target_ref(&prof, target)
                            .map(|a| {
                                a.uuid == stashed_uuid
                                    && !a.plugin_id.is_empty()
                                    && a.plugin_id != "system"
                                    && (target == InspectorTarget::Touchscreen
                                        || !a.active_appearance().custom_icon_override)
                            })
                            .unwrap_or(false);
                        if valid {
                            if let Some(tex) =
                                canvas_map.update_live_slot_frame(&base_slot, &rgba, width, height)
                            {
                                if target == cur_target {
                                    insp_map.update_live_preview_texture(&tex);
                                }
                            }
                        }
                    }
                }

                // Automatic update checks on every window draw (cold launch + restore from tray),
                // gated strictly by `Automatic update check` with a 60s cooldown and zero tray polling.
                let force_test_check = std::env::var("BALLISTA_FAKE_VERSION")
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false);
                if force_test_check || WindowState::load_cached().auto_update_check {
                    let within_cooldown = !force_test_check
                        && last_auto_check
                            .get()
                            .map(|t| t.elapsed() < std::time::Duration::from_secs(60))
                            .unwrap_or(false);
                    if !within_cooldown {
                        last_auto_check.set(Some(std::time::Instant::now()));
                        let win_u = win_upd_map.clone();
                        let pm_u = pm_upd_map.clone();
                        let hdr_u = hdr_upd_map.clone();
                        glib::timeout_add_local_once(
                            std::time::Duration::from_millis(600),
                            move || {
                                if !win_u.is_visible() {
                                    return;
                                }
                                if !force_test_check && !WindowState::load_cached().auto_update_check
                                {
                                    return;
                                }
                                crate::ui::updater::check_for_update_on_startup(&win_u);
                                refresh_plugin_updates_async(pm_u, move |updates| {
                                    hdr_u.set_store_updates(&updates);
                                });
                            },
                        );
                    }
                }
            });
        }

        // ===================== System Power (Suspend/Shutdown) & Lock Screen Monitor =====================
        {
            let hw_pwr = hardware_manager.clone();
            let devs_pwr = connected_devices.clone();
            let prof_pwr = profile.clone();
            let profs_pwr = profiles.clone();
            let act_map_pwr = active_by_device.clone();
            let nh_pwr = native_host.clone();
            let pm_pwr = plugin_manager.clone();
            let disp_pwr = dispatch_native.clone();
            let sleep_decks_pwr = deck_sleeping.clone();
            let persist_pwr = persist_profiles.clone();
            let sys_sleep_pwr = system_sleeping.clone();
            let locked_pwr = screen_locked.clone();
            let shut_done_pwr = shutdown_transition_done.clone();
            let rescan_pwr = rescan_and_sync_hardware.clone();
            let pm_cell_cb = power_monitor_cell.clone();
            let reeval_smart_pwr = reeval_smart_focus_cell.clone();
            let exit_pwr = perform_graceful_exit.clone();
            let quitting_pwr = is_quitting.clone();
            let expected_before_sleep = Rc::new(Cell::new(connected_devices.borrow().len()));
            let resume_gen = Rc::new(Cell::new(0u64));

            let monitor = Rc::new(PowerMonitor::start(initially_locked, move |ev| match ev {
                PowerEvent::ScreenLocked => {
                    locked_pwr.set(true);
                    if sys_sleep_pwr.get() {
                        return;
                    }
                    clear_all_slot_transitions();
                    let devs = devs_pwr.borrow().clone();
                    {
                        let pm = pm_pwr.borrow();
                        for d in &devs {
                            pm.bridge.send_device_sleep(&d.stable_key(), true);
                        }
                    }
                    let st = WindowState::load_cached();
                    let brand_targets: Vec<_> = devs
                        .iter()
                        .map(|d| {
                            let skey = d.stable_key();
                            let b = if sleep_decks_pwr.borrow().get(&skey).copied().unwrap_or(false)
                            {
                                0
                            } else {
                                st.brightness_for(&skey)
                            };
                            (d.dev_path.clone(), d.kind, b)
                        })
                        .collect();
                    tracing::info!(
                        "Screen locked — blocking Stream Deck input and fading {} device(s) to Ballista branding",
                        brand_targets.len()
                    );
                    if !brand_targets.is_empty() {
                        hw_pwr
                            .borrow()
                            .fade_to_branding_all_async(brand_targets, false);
                    } else {
                        hw_pwr.borrow().set_branding_locked(true);
                    }
                }
                PowerEvent::ScreenUnlocked => {
                    locked_pwr.set(false);
                    if sys_sleep_pwr.get() {
                        return;
                    }
                    {
                        let devs = devs_pwr.borrow().clone();
                        let pm = pm_pwr.borrow();
                        let sleep_map = sleep_decks_pwr.borrow();
                        for d in &devs {
                            let skey = d.stable_key();
                            if !sleep_map.get(&skey).copied().unwrap_or(false) {
                                pm.bridge.send_device_sleep(&skey, false);
                            }
                        }
                    }
                    // Immediately advance due native plugin ticks (Clock, System Metrics, Media)
                    // BEFORE fading in so unlocked decks display the exact current time on frame 1!
                    for (dev_key, slot, cmds) in nh_pwr.tick_due() {
                        let upd = if cmds.iter().any(|c| matches!(c, crate::native_sdk::HostCommand::PersistSettings)) {
                            nh_pwr.get_slot_settings(&dev_key, &slot)
                        } else {
                            None
                        };
                        disp_pwr(dev_key, slot, cmds, upd);
                    }

                    let devs = devs_pwr.borrow().clone();
                    let st = WindowState::load_cached();
                    let active_gui_prof = prof_pwr.borrow().clone();
                    let mut profs_snap = profs_pwr.borrow().clone();
                    if let Some(slot) = profs_snap.iter_mut().find(|p| p.id == active_gui_prof.id) {
                        *slot = active_gui_prof;
                    }
                    let store_snap = ProfileStore {
                        profiles: profs_snap,
                        active_by_device: act_map_pwr.borrow().clone(),
                    };
                    let targets: Vec<_> = devs
                        .iter()
                        .map(|d| {
                            let skey = d.stable_key();
                            let p = store_snap.active_profile_for(&skey, d.kind);
                            let b = if sleep_decks_pwr.borrow().get(&skey).copied().unwrap_or(false)
                            {
                                0
                            } else {
                                st.brightness_for(&skey)
                            };
                            (d.dev_path.clone(), skey, d.kind, p, b)
                        })
                        .collect();
                    tracing::info!(
                        "Screen unlocked — fading {} device(s) back into live Action UI",
                        targets.len()
                    );
                    if !targets.is_empty() {
                        hw_pwr.borrow().fade_in_all_devices_async(targets, None);
                    } else {
                        hw_pwr.borrow().set_branding_locked(false);
                    }

                    // Re-evaluate Smart Profiles once the unlock fade-in settles
                    let reeval_unlock = reeval_smart_pwr.clone();
                    let locked_unlock = locked_pwr.clone();
                    let sleep_unlock = sys_sleep_pwr.clone();
                    glib::timeout_add_local_once(
                        std::time::Duration::from_millis(400),
                        move || {
                            if locked_unlock.get() || sleep_unlock.get() {
                                return;
                            }
                            let cb_opt = reeval_unlock.borrow().clone();
                            if let Some(cb) = cb_opt {
                                cb();
                            }
                        },
                    );
                }
                PowerEvent::ShuttingDown => {
                    resume_gen.set(resume_gen.get().wrapping_add(1));
                    sys_sleep_pwr.set(true);
                    locked_pwr.set(true);
                    tracing::info!(
                        "System preparing for shutdown/reboot — fading {} device(s) to Ballista branding -> 0%...",
                        devs_pwr.borrow().len()
                    );
                    persist_pwr();
                    ProfileStore::flush_async_saves();
                    if !shut_done_pwr.replace(true) {
                        hw_pwr.borrow().prepare_for_shutdown(true);
                    }
                    if let Some(ref pm) = *pm_cell_cb.borrow() {
                        pm.release_shutdown_inhibitor();
                        pm.release_sleep_inhibitor();
                    }
                }
                PowerEvent::SessionEnding => {
                    if !quitting_pwr.get() {
                        tracing::info!(
                            "Desktop session ending (systemd-logind) — running graceful Ballista branding exit"
                        );
                        exit_pwr(false, true);
                    }
                }
                PowerEvent::Suspending => {
                    resume_gen.set(resume_gen.get().wrapping_add(1));
                    clear_all_slot_transitions();
                    let devs = devs_pwr.borrow().clone();
                    {
                        let pm = pm_pwr.borrow();
                        for d in &devs {
                            pm.bridge.send_device_sleep(&d.stable_key(), true);
                        }
                    }
                    let dev_count = devs.len();
                    expected_before_sleep.set(dev_count);
                    sys_sleep_pwr.set(true);
                    tracing::info!(
                        "System preparing for suspend — fading {} device(s) to Ballista branding -> 0% and releasing USB HID handles...",
                        dev_count
                    );
                    persist_pwr();
                    ProfileStore::flush_async_saves();
                    hw_pwr.borrow().prepare_for_suspend();
                    if let Some(ref pm) = *pm_cell_cb.borrow() {
                        pm.release_sleep_inhibitor();
                    }
                }
                PowerEvent::Resumed => {
                    let cur_gen = resume_gen.get().wrapping_add(1);
                    resume_gen.set(cur_gen);
                    sys_sleep_pwr.set(true);
                    tracing::info!(
                        "System resumed from sleep/suspend — scheduling Stream Deck restoration..."
                    );
                    if let Some(ref pm) = *pm_cell_cb.borrow() {
                        pm.acquire_sleep_inhibitor();
                    }

                    let rescan_1 = rescan_pwr.clone();
                    let sys_sleep_1 = sys_sleep_pwr.clone();
                    let locked_1 = locked_pwr.clone();
                    let pm_cell_1 = pm_cell_cb.clone();
                    let pm_1 = pm_pwr.clone();
                    let devs_1 = devs_pwr.clone();
                    let sleep_1 = sleep_decks_pwr.clone();
                    let gen_1 = resume_gen.clone();
                    let expected = expected_before_sleep.get();

                    // Pass 1 (+750ms): Allow USB root hubs to settle, recreate libusb context,
                    // check whether GNOME woke onto the Lock Screen, and fade in branding or Action UI
                    glib::timeout_add_local_once(
                        std::time::Duration::from_millis(750),
                        move || {
                            if gen_1.get() != cur_gen {
                                return;
                            }
                            if let Some(ref pm) = *pm_cell_1.borrow() {
                                let is_locked = pm.is_screen_locked();
                                locked_1.set(is_locked);
                                tracing::info!(
                                    "Resume pass 1 screen lock state: locked={is_locked}"
                                );
                            }
                            sys_sleep_1.set(false);
                            let found = rescan_1("system resume", true);
                            if !locked_1.get() {
                                let devs = devs_1.borrow().clone();
                                let pm = pm_1.borrow();
                                let sleep_map = sleep_1.borrow();
                                for d in &devs {
                                    let skey = d.stable_key();
                                    if !sleep_map.get(&skey).copied().unwrap_or(false) {
                                        pm.bridge.send_device_sleep(&skey, false);
                                    }
                                }
                            }
                            if found < expected {
                                tracing::info!(
                                    "Resume pass 1 found {found}/{expected} Stream Deck(s) — scheduling follow-up scan in 2.0s..."
                                );
                                let rescan_2 = rescan_1.clone();
                                let sys_sleep_2 = sys_sleep_1.clone();
                                let gen_2 = gen_1.clone();
                                glib::timeout_add_local_once(
                                    std::time::Duration::from_millis(2000),
                                    move || {
                                        if gen_2.get() != cur_gen || sys_sleep_2.get() {
                                            return;
                                        }
                                        let found2 = rescan_2("system resume retry", true);
                                        if found2 < expected {
                                            tracing::info!(
                                                "Resume pass 2 found {found2}/{expected} Stream Deck(s) — scheduling final scan in 3.0s..."
                                            );
                                            let rescan_3 = rescan_2.clone();
                                            let sys_sleep_3 = sys_sleep_2.clone();
                                            let gen_3 = gen_2.clone();
                                            glib::timeout_add_local_once(
                                                std::time::Duration::from_millis(3000),
                                                move || {
                                                    if gen_3.get() != cur_gen || sys_sleep_3.get() {
                                                        return;
                                                    }
                                                    let _ = rescan_3(
                                                        "system resume final retry",
                                                        true,
                                                    );
                                                },
                                            );
                                        }
                                    },
                                );
                            }
                        },
                    );
                }
            }));
            *power_monitor_cell.borrow_mut() = Some(monitor);
        }

        // ===================== Smart Profiles Focus Monitor & Multi-Deck Switching Engine =====================
        {
            let apply_smart_profiles_for_window: Rc<dyn Fn(FocusedWindow)> = {
                let prof_sm = profile.clone();
                let profs_sm = profiles.clone();
                let act_id_sm = active_profile_id.clone();
                let act_by_dev_sm = active_by_device.clone();
                let devs_sm = connected_devices.clone();
                let act_idx_sm = active_device_idx.clone();
                let swm_sm = startup_wm_classes.clone();
                let manual_ov_sm = manual_override_by_device.clone();
                let last_ext_sm = last_external_focused_window.clone();
                let sleep_decks_sm = deck_sleeping.clone();
                let locked_sm = screen_locked.clone();
                let sys_sleep_sm = system_sleeping.clone();
                let pm_sm = plugin_manager.clone();
                let nh_sm = native_host.clone();
                let hw_sm = hardware_manager.clone();
                let win_sm = window.clone();
                let hdr_sm = header.clone();
                let canvas_sm = canvas.clone();
                let insp_sm = inspector.clone();
                let stale_sm = gui_stale_while_hidden.clone();
                let sync_prof_dd_sm = syncing_profile_dropdown.clone();
                let fm_sm = focus_monitor_cell.clone();

                Rc::new(move |focused: FocusedWindow| {
                    // Self-focus immunity: focusing Ballista Studio never triggers switches or clears overrides
                    if is_self_ballista_window(&focused.wm_class, &focused.app_id) {
                        return;
                    }

                    if focused.is_empty() {
                        *last_ext_sm.borrow_mut() = None;
                    } else {
                        *last_ext_sm.borrow_mut() = Some(focused.clone());
                    }

                    let is_locked = locked_sm.get();
                    let is_sys_sleeping = sys_sleep_sm.get();
                    if is_locked || is_sys_sleeping {
                        return;
                    }

                    let ws = WindowState::load_cached();
                    let global_paused = ws.smart_profiles_global_paused;

                    // Sync any pending GUI deck edits into `profiles` in memory ONLY (zero disk write on Alt-Tab)
                    {
                        let gui_p = prof_sm.borrow().clone();
                        let mut list = profs_sm.borrow_mut();
                        if let Some(slot) = list.iter_mut().find(|p| p.id == gui_p.id) {
                            *slot = gui_p;
                        }
                    }

                    let devs = devs_sm.borrow().clone();
                    let cur_gui_idx = *act_idx_sm.borrow();
                    let swm_snap = swm_sm.borrow().clone();
                    let mut best_matched_subtitle: Option<String> = None;
                    let mut any_deck_changed = false;

                    // Evaluate every connected physical deck, or the active Simulated Deck when no
                    // physical USB hardware is attached (e.g., offline layout authoring or VM testing).
                    let eval_targets: Vec<(String, DeviceKind, Option<std::path::PathBuf>, bool)> =
                        if devs.is_empty() {
                            let sim_kind = prof_sm.borrow().device_kind;
                            vec![(format!("{sim_kind:?}"), sim_kind, None, true)]
                        } else {
                            devs.iter()
                                .enumerate()
                                .map(|(idx, dev)| {
                                    (
                                        dev.stable_key(),
                                        dev.kind,
                                        Some(dev.dev_path.clone()),
                                        idx == cur_gui_idx,
                                    )
                                })
                                .collect()
                        };

                    for (skey, dev_kind, dev_path, is_gui_deck) in eval_targets {
                        let smart_enabled = ws.smart_profiles_enabled_for(&skey);
                        let return_to_default = ws.smart_profiles_return_to_default_for(&skey);
                        let is_deck_sleeping =
                            sleep_decks_sm.borrow().get(&skey).copied().unwrap_or(false);

                        let current_profile_id = if is_gui_deck {
                            act_id_sm.borrow().clone()
                        } else if let Some(pid) = act_by_dev_sm.borrow().get(&skey).cloned() {
                            pid
                        } else {
                            let list = profs_sm.borrow();
                            find_profile_idx_for_device(
                                &list,
                                &act_by_dev_sm.borrow(),
                                &skey,
                                dev_kind,
                            )
                            .and_then(|pi| list.get(pi).map(|p| p.id.clone()))
                            .unwrap_or_default()
                        };

                        let manual_ov = manual_ov_sm.borrow().get(&skey).cloned();
                        let outcome = evaluate_smart_profile_switch(
                            &profs_sm.borrow(),
                            dev_kind,
                            &current_profile_id,
                            &focused,
                            &swm_snap,
                            smart_enabled,
                            global_paused,
                            return_to_default,
                            is_deck_sleeping,
                            is_locked,
                            is_sys_sleeping,
                            manual_ov.as_deref(),
                        );

                        if outcome.clear_manual_override {
                            manual_ov_sm.borrow_mut().remove(&skey);
                        }

                        if let Some(ref mname) = outcome.matched_profile_name {
                            if is_gui_deck || best_matched_subtitle.is_none() {
                                best_matched_subtitle = Some(mname.clone());
                            }
                        }

                        if let SmartSwitchDecision::SwitchTo {
                            profile_id,
                            opening_page,
                        } = outcome.decision
                        {
                            let next_p_opt = {
                                let mut profs_b = profs_sm.borrow_mut();
                                if let Some(p) = profs_b
                                    .iter_mut()
                                    .find(|p| p.id == profile_id && p.device_kind == dev_kind)
                                {
                                    if let Some(pg_idx) = opening_page {
                                        let _ = p.set_page(pg_idx);
                                    }
                                    Some(p.clone())
                                } else {
                                    None
                                }
                            };

                            if let Some(next_p) = next_p_opt {
                                any_deck_changed = true;
                                act_by_dev_sm
                                    .borrow_mut()
                                    .insert(skey.clone(), next_p.id.clone());
                                if is_gui_deck {
                                    *act_id_sm.borrow_mut() = next_p.id.clone();
                                    *prof_sm.borrow_mut() = next_p.clone();
                                }

                                let (p_names, sel_pos) = {
                                    let profs_b = profs_sm.borrow();
                                    let names: Vec<String> = profs_b
                                        .iter()
                                        .filter(|p| p.device_kind == dev_kind)
                                        .map(|p| p.name.clone())
                                        .collect();
                                    let pos = profs_b
                                        .iter()
                                        .filter(|p| p.device_kind == dev_kind)
                                        .position(|p| p.id == next_p.id)
                                        .unwrap_or(0);
                                    (names, pos)
                                };

                                let cur_b = ws.brightness_for(&skey);
                                sync_device_runtime(
                                    &skey,
                                    &next_p,
                                    p_names.clone(),
                                    cur_b,
                                    &pm_sm.borrow(),
                                    &nh_sm,
                                );
                                if let Some(ref path) = dev_path {
                                    hw_sm.borrow().sync_hardware_page(
                                        path,
                                        &skey,
                                        dev_kind,
                                        &next_p,
                                    );
                                }

                                if is_gui_deck {
                                    let gui_open = win_sm.is_visible() && win_sm.is_mapped();
                                    if gui_open {
                                        sync_prof_dd_sm.set(true);
                                        hdr_sm.update_profiles(&p_names, sel_pos);
                                        sync_prof_dd_sm.set(false);
                                        canvas_sm.render_profile_page(&next_p);
                                        let cur_target = *insp_sm.current_target.borrow();
                                        insp_sm.set_key_action(get_target_ref(&next_p, cur_target));
                                        insp_sm.sync_page_header(&next_p);
                                    } else {
                                        stale_sm.set(true);
                                    }
                                }

                                tracing::info!(
                                    "Smart Profile switched deck '{}' -> '{}' (app='{}', opening_page={:?})",
                                    skey,
                                    next_p.name,
                                    focused.preferred_link_id(),
                                    opening_page.map(|i| i + 1),
                                );
                            }
                        }
                    }

                    if any_deck_changed {
                        let gui_key = active_device_key_for(
                            &devs_sm,
                            &act_idx_sm,
                            prof_sm.borrow().device_kind,
                        );
                        sync_available_decks_snapshot(
                            &devs_sm.borrow(),
                            &profs_sm.borrow(),
                            &act_by_dev_sm.borrow(),
                            &gui_key,
                            &prof_sm.borrow(),
                            &nh_sm,
                        );
                    }

                    // Keep GNOME Quick Settings "Ballista" pill subtitle synchronized
                    let any_connected_enabled = if devs.is_empty() {
                        ws.any_smart_profiles_enabled()
                    } else {
                        devs.iter()
                            .any(|d| ws.smart_profiles_enabled_for(&d.stable_key()))
                    };
                    let fm_opt = fm_sm.borrow().clone();
                    if let Some(fm) = fm_opt {
                        if fm.status().is_active() {
                            if global_paused {
                                fm.set_gnome_quick_toggle_state(false, "Paused");
                            } else if any_connected_enabled {
                                let sub = best_matched_subtitle
                                    .as_deref()
                                    .unwrap_or("Smart Profiles");
                                fm.set_gnome_quick_toggle_state(true, sub);
                            } else {
                                fm.set_gnome_quick_toggle_state(false, "Off");
                            }
                        }
                    }
                })
            };

            let sync_smart_profiles_runtime: Rc<dyn Fn()> = {
                let devs_rt = connected_devices.clone();
                let fm_rt = focus_monitor_cell.clone();
                let last_ext_rt = last_external_focused_window.clone();
                let profs_rt = profiles.clone();
                let act_idx_rt = active_device_idx.clone();
                let swm_rt = startup_wm_classes.clone();

                Rc::new(move || {
                    let ws = WindowState::load_cached();
                    let devs = devs_rt.borrow().clone();
                    let any_connected_enabled = if devs.is_empty() {
                        ws.any_smart_profiles_enabled()
                    } else {
                        devs.iter()
                            .any(|d| ws.smart_profiles_enabled_for(&d.stable_key()))
                    };
                    let should_monitor = any_connected_enabled && !ws.smart_profiles_global_paused;

                    let fm_opt = fm_rt.borrow().clone();
                    if let Some(fm) = fm_opt {
                        fm.set_monitoring_active(should_monitor);
                        if fm.status().is_active() {
                            if ws.smart_profiles_global_paused {
                                fm.set_gnome_quick_toggle_state(false, "Paused");
                            } else if any_connected_enabled {
                                // Show currently matched profile name if known, otherwise "Smart Profiles"
                                let cur_gui_idx = *act_idx_rt.borrow();
                                let subtitle = last_ext_rt.borrow().as_ref().and_then(|win| {
                                    let profs_b = profs_rt.borrow();
                                    let swm_b = swm_rt.borrow();
                                    devs.get(cur_gui_idx)
                                        .and_then(|d| {
                                            ws.smart_profiles_enabled_for(&d.stable_key())
                                                .then(|| {
                                                    match_smart_profile_for_window(
                                                        &profs_b,
                                                        d.kind,
                                                        &win.wm_class,
                                                        &win.app_id,
                                                        &swm_b,
                                                    )
                                                    .map(|p| p.name.clone())
                                                })
                                                .flatten()
                                        })
                                        .or_else(|| {
                                            devs.iter().find_map(|d| {
                                                ws.smart_profiles_enabled_for(&d.stable_key())
                                                    .then(|| {
                                                        match_smart_profile_for_window(
                                                            &profs_b,
                                                            d.kind,
                                                            &win.wm_class,
                                                            &win.app_id,
                                                            &swm_b,
                                                        )
                                                        .map(|p| p.name.clone())
                                                    })
                                                    .flatten()
                                            })
                                        })
                                });
                                fm.set_gnome_quick_toggle_state(
                                    true,
                                    subtitle.as_deref().unwrap_or("Smart Profiles"),
                                );
                            } else {
                                fm.set_gnome_quick_toggle_state(false, "Off");
                            }
                        }
                    }
                })
            };
            *sync_smart_profiles_runtime_cell.borrow_mut() =
                Some(sync_smart_profiles_runtime.clone());

            let reeval_smart_focus: Rc<dyn Fn()> = {
                let fm_ev = focus_monitor_cell.clone();
                let apply_ev = apply_smart_profiles_for_window.clone();
                let devs_ev = connected_devices.clone();
                Rc::new(move || {
                    let ws = WindowState::load_cached();
                    if ws.smart_profiles_global_paused {
                        return;
                    }
                    let devs = devs_ev.borrow();
                    let any_enabled = if devs.is_empty() {
                        ws.any_smart_profiles_enabled()
                    } else {
                        devs.iter()
                            .any(|d| ws.smart_profiles_enabled_for(&d.stable_key()))
                    };
                    drop(devs);
                    if !any_enabled {
                        return;
                    }
                    let fm_opt = fm_ev.borrow().clone();
                    if let Some(fm) = fm_opt {
                        if let Some(win) = fm.query_focused_window() {
                            apply_ev(win);
                        }
                    }
                })
            };
            *reeval_smart_focus_cell.borrow_mut() = Some(reeval_smart_focus.clone());

            let debounce_cb = smart_debounce_timer.clone();
            let apply_cb = apply_smart_profiles_for_window.clone();
            let sync_rt_cb = sync_smart_profiles_runtime.clone();
            let reeval_cb = reeval_smart_focus.clone();
            let status_hook_cb = smart_profiles_status_hook.clone();
            let devs_cb = connected_devices.clone();
            let act_idx_cb = active_device_idx.clone();
            let prof_cb = profile.clone();
            let pending_empty_focus = Rc::new(Cell::new(false));

            let monitor = FocusMonitor::start(move |ev| match ev {
                FocusEvent::WindowFocused(win) => {
                    // Self-focus immunity: ignore Ballista Studio focus completely
                    // (only cancel a queued transient empty blip so opening Ballista never falls back to Default)
                    if is_self_ballista_window(&win.wm_class, &win.app_id) {
                        if pending_empty_focus.replace(false) {
                            if let Some(id) = debounce_cb.borrow_mut().take() {
                                id.remove();
                            }
                        }
                        return;
                    }

                    // 200ms debounce: coalesces rapid Alt-Tab / Overview focus blips & transient empty drops
                    if let Some(old) = debounce_cb.borrow_mut().take() {
                        old.remove();
                    }
                    pending_empty_focus.set(win.is_empty());

                    let timer_slot = debounce_cb.clone();
                    let pending_flag = pending_empty_focus.clone();
                    let apply_run = apply_cb.clone();
                    let id = glib::timeout_add_local_once(
                        std::time::Duration::from_millis(200),
                        move || {
                            *timer_slot.borrow_mut() = None;
                            pending_flag.set(false);
                            apply_run(win);
                        },
                    );
                    *debounce_cb.borrow_mut() = Some(id);
                }
                FocusEvent::QuickToggleToggled(enabled) => {
                    if enabled {
                        let need_enable_active_deck = !WindowState::load_cached()
                            .any_smart_profiles_enabled()
                            && !devs_cb.borrow().is_empty();
                        let active_dkey = need_enable_active_deck.then(|| {
                            active_device_key_for(
                                &devs_cb,
                                &act_idx_cb,
                                prof_cb.borrow().device_kind,
                            )
                        });
                        WindowState::mutate_debounced(move |s| {
                            s.smart_profiles_global_paused = false;
                            if let Some(dk) = active_dkey {
                                s.set_smart_profiles_enabled_for(&dk, true);
                            }
                        });
                    } else {
                        if let Some(id) = debounce_cb.borrow_mut().take() {
                            id.remove();
                        }
                        pending_empty_focus.set(false);
                        WindowState::mutate_debounced(|s| {
                            s.smart_profiles_global_paused = true;
                        });
                    }
                    sync_rt_cb();
                    if enabled {
                        reeval_cb();
                    }
                    let hook_opt = status_hook_cb.borrow().clone();
                    if let Some(hook) = hook_opt {
                        hook();
                    }
                }
                FocusEvent::StatusChanged(status) => {
                    tracing::info!("Smart Profiles FocusMonitor status changed: {:?}", status);
                    sync_rt_cb();
                    if status.is_active() {
                        reeval_cb();
                    }
                    let hook_opt = status_hook_cb.borrow().clone();
                    if let Some(hook) = hook_opt {
                        hook();
                    }
                }
                FocusEvent::ShowQuickToggleChanged(_) => {
                    let hook_opt = status_hook_cb.borrow().clone();
                    if let Some(hook) = hook_opt {
                        hook();
                    }
                }
            });

            *focus_monitor_cell.borrow_mut() = Some(monitor);
            sync_smart_profiles_runtime();
        }

        // ===================== Automatic USB Stream Deck Hotplug Monitor =====================
        {
            let (hotplug_tx, hotplug_rx) = async_channel::bounded::<()>(4);
            HardwareManager::start_usb_hotplug_monitor(usb_hotplug_stop.clone(), move || {
                let _ = hotplug_tx.try_send(());
            });

            let rescan_hp = rescan_and_sync_hardware.clone();
            let sys_sleep_hp = system_sleeping.clone();
            glib::spawn_future_local(async move {
                while hotplug_rx.recv().await.is_ok() {
                    if sys_sleep_hp.get() {
                        continue;
                    }
                    let _ = rescan_hp("USB hotplug", false);
                }
            });
        }

        // ===================== Connect Header Actions =====================
        let win_clone1 = window.clone();
        let hw_settings = hardware_manager.clone();
        let devs_settings = connected_devices.clone();
        let active_idx_settings = active_device_idx.clone();
        let profiles_settings = profiles.clone();
        let active_prof_id_settings = active_profile_id.clone();
        let active_by_dev_settings = active_by_device.clone();
        let sync_settings = sync_all.clone();
        let rescan_settings = rescan_and_sync_hardware.clone();
        let settings_hook_open = settings_refresh_hook.clone();
        let smart_hook_open = smart_profiles_status_hook.clone();
        let fm_settings = focus_monitor_cell.clone();
        let sync_smart_settings = sync_smart_profiles_runtime_cell.clone();
        let reeval_smart_settings = reeval_smart_focus_cell.clone();
        let pm_settings_upd = plugin_manager.clone();
        let hdr_settings_upd = header.clone();
        let persist_settings_open = persist_profiles.clone();

        header.settings_button.connect_clicked(move |_| {
            // Flush any active in-memory edits into `profiles` before Preferences reads or switches profiles.
            persist_settings_open();
            let cur_idx = *active_idx_settings.borrow();
            let rescan_cb = {
                let r = rescan_settings.clone();
                Rc::new(move || {
                    let _ = r("network device refresh", false);
                })
            };
            let plugin_upd_cb: Rc<
                dyn Fn(std::boxed::Box<dyn Fn(Vec<super::store::PluginUpdateSummary>)>),
            > = {
                let pm_cb = pm_settings_upd.clone();
                let hdr_cb = hdr_settings_upd.clone();
                Rc::new(move |done_cb| {
                    let hdr_inner = hdr_cb.clone();
                    refresh_plugin_updates_async(pm_cb.clone(), move |updates| {
                        hdr_inner.set_store_updates(&updates);
                        done_cb(updates);
                    });
                })
            };
            let on_smart_changed: Rc<dyn Fn()> = {
                let sync_cell = sync_smart_settings.clone();
                let reeval_cell = reeval_smart_settings.clone();
                Rc::new(move || {
                    let sync_opt = sync_cell.borrow().clone();
                    if let Some(cb) = sync_opt {
                        cb();
                    }
                    let reeval_opt = reeval_cell.borrow().clone();
                    if let Some(cb) = reeval_opt {
                        cb();
                    }
                })
            };
            let smart_ctx = SmartProfilesSettingsContext {
                focus_monitor: fm_settings.clone(),
                plugin_manager: pm_settings_upd.clone(),
                on_smart_settings_changed: on_smart_changed,
                status_refresh_slot: smart_hook_open.clone(),
            };
            let settings_win = create_settings_window(
                &win_clone1,
                hw_settings.clone(),
                devs_settings.clone(),
                cur_idx,
                profiles_settings.clone(),
                active_prof_id_settings.clone(),
                active_by_dev_settings.clone(),
                sync_settings.clone(),
                Some(rescan_cb),
                Some(settings_hook_open.clone()),
                Some(plugin_upd_cb),
                Some(smart_ctx),
            );
            let hook_clear = settings_hook_open.clone();
            let smart_hook_clear = smart_hook_open.clone();
            settings_win.connect_close_request(move |_| {
                *hook_clear.borrow_mut() = None;
                *smart_hook_clear.borrow_mut() = None;
                glib::Propagation::Proceed
            });
            settings_win.present();
        });

        // Store Window launcher helper (optional direct jump to "Icons & Wallpapers")
        let open_store_window_with_cat: Rc<dyn Fn(Option<&'static str>)> = {
            let win_clone2 = window.clone();
            let pm_store = plugin_manager.clone();
            let refresh_sidebar_store = refresh_sidebar.clone();
            let open_ps_store = open_plugin_settings.clone();
            let hdr_store = header.clone();
            Rc::new(move |initial_cat: Option<&'static str>| {
                let on_installed: Rc<dyn Fn()> = {
                    let ref_sb = refresh_sidebar_store.clone();
                    let pm_sync = pm_store.clone();
                    Rc::new(move || {
                        ref_sb();
                        pm_sync.borrow().bridge.sync_all_plugin_icon_themes();
                    })
                };
                let on_updates_cb: Rc<dyn Fn(Vec<super::store::PluginUpdateSummary>)> = {
                    let hdr_live = hdr_store.clone();
                    Rc::new(move |updates| {
                        hdr_live.set_store_updates(&updates);
                    })
                };
                let store_win = create_store_window_at_category(
                    &win_clone2,
                    pm_store.clone(),
                    on_installed,
                    open_ps_store.clone(),
                    Some(on_updates_cb),
                    initial_cat,
                );
                hdr_store.set_store_updates(&check_cached_plugin_updates(&pm_store.borrow()));
                let hdr_close = hdr_store.clone();
                let pm_close = pm_store.clone();
                store_win.connect_close_request(move |_| {
                    hdr_close.set_store_updates(&check_cached_plugin_updates(&pm_close.borrow()));
                    pm_close.borrow().bridge.sync_all_plugin_icon_themes();
                    glib::Propagation::Proceed
                });
                store_win.present();
            })
        };
        let open_store_assets: Rc<dyn Fn()> = {
            let opener = open_store_window_with_cat.clone();
            Rc::new(move || opener(Some("Icons & Wallpapers")))
        };

        {
            let opener = open_store_window_with_cat.clone();
            header.store_button.connect_clicked(move |_| {
                opener(None);
            });
        }

        // ===================== Connect Pagination Actions =====================
        let prof_page_add = profile.clone();
        let profs_page_add = profiles.clone();
        let active_by_device_page_add = active_by_device.clone();
        let canvas_page_add = canvas.clone();
        let insp_page_add = inspector.clone();
        let pm_page_add = plugin_manager.clone();
        let nh_page_add = native_host.clone();
        let hw_page_add = hardware_manager.clone();
        let devs_page_add = connected_devices.clone();
        let act_page_add = active_device_idx.clone();
        let disp_page_add = dispatch_native.clone();
        let persist_page_add = persist_profiles.clone();

        canvas.add_page_btn.connect_clicked(move |_| {
            let added = {
                let mut p = prof_page_add.borrow_mut();
                p.add_page().is_some()
            };
            if !added {
                return;
            }
            let p = prof_page_add.borrow();
            let dkey = active_device_key_for(&devs_page_add, &act_page_add, p.device_kind);
            let p_names: Vec<String> = profs_page_add
                .borrow()
                .iter()
                .filter(|pr| pr.device_kind == p.device_kind)
                .map(|pr| pr.name.clone())
                .collect();
            let cur_b = WindowState::load_cached().brightness_for(&dkey);
            sync_available_decks_snapshot(
                &devs_page_add.borrow(),
                &profs_page_add.borrow(),
                &active_by_device_page_add.borrow(),
                &dkey,
                &p,
                &nh_page_add,
            );
            sync_device_runtime(&dkey, &p, p_names, cur_b, &pm_page_add.borrow(), &nh_page_add);
            canvas_page_add.render_profile_page(&p);
            let cur_target = *insp_page_add.current_target.borrow();
            insp_page_add.set_key_action(get_target_ref(&p, cur_target));
            insp_page_add.sync_page_header(&p);
            Self::sync_hardware(&devs_page_add, *act_page_add.borrow(), &hw_page_add, &p);
            drop(p);
            persist_page_add();
            for (dk, sl, cmds) in nh_page_add.refresh_action_across_decks("ballista.deck_control") {
                disp_page_add(dk, sl, cmds, None);
            }
        });

        let prof_page_sel = profile.clone();
        let profs_page_sel = profiles.clone();
        let canvas_page_sel = canvas.clone();
        let insp_page_sel = inspector.clone();
        let pm_page_sel = plugin_manager.clone();
        let nh_page_sel = native_host.clone();
        let hw_page_sel = hardware_manager.clone();
        let devs_page_sel = connected_devices.clone();
        let act_page_sel = active_device_idx.clone();
        let persist_page_sel = persist_profiles.clone();

        canvas.set_page_callback(move |page_idx| {
            let changed = {
                let mut p = prof_page_sel.borrow_mut();
                p.set_active_page(page_idx)
            };
            if !changed {
                return;
            }
            let p = prof_page_sel.borrow();
            let dkey = active_device_key_for(&devs_page_sel, &act_page_sel, p.device_kind);
            let p_names: Vec<String> = profs_page_sel
                .borrow()
                .iter()
                .filter(|pr| pr.device_kind == p.device_kind)
                .map(|pr| pr.name.clone())
                .collect();
            let cur_b = WindowState::load_cached().brightness_for(&dkey);
            sync_device_runtime(&dkey, &p, p_names, cur_b, &pm_page_sel.borrow(), &nh_page_sel);
            canvas_page_sel.render_profile_page(&p);
            let cur_target = *insp_page_sel.current_target.borrow();
            insp_page_sel.set_key_action(get_target_ref(&p, cur_target));
            insp_page_sel.sync_page_header(&p);
            Self::sync_hardware(&devs_page_sel, *act_page_sel.borrow(), &hw_page_sel, &p);
            drop(p);
            persist_page_sel();
        });

        // Elgato-Style Page Chip Right-Click Context Menu: Duplicate, Delete, Copy, Paste
        // + External Cogwheel Button for Active Page Configuration
        {
            let sync_deck_control_after_page_change = Rc::new(
                |dkey: &str,
                 prof_rc: &Rc<RefCell<Profile>>,
                 profs_rc: &Rc<RefCell<Vec<Profile>>>,
                 active_by_dev_rc: &Rc<RefCell<HashMap<String, String>>>,
                 devs_rc: &Rc<RefCell<Vec<ConnectedDevice>>>,
                 insp_rc: &Rc<PropertyInspector>,
                 nh_rc: &NativePluginHost,
                 disp_rc: &NativeCommandDispatcher,
                 persist_rc: &Rc<dyn Fn()>| {
                    for (dk, sl, cmds) in
                        nh_rc.refresh_action_across_decks("ballista.deck_control")
                    {
                        disp_rc(dk, sl, cmds, None);
                    }
                    let decks_snap = nh_rc.available_decks_snapshot();
                    let bg_changed = sync_go_to_page_labels_across_profiles(
                        &devs_rc.borrow(),
                        dkey,
                        &mut prof_rc.borrow_mut(),
                        &mut profs_rc.borrow_mut(),
                        &active_by_dev_rc.borrow(),
                        &decks_snap,
                    );
                    if bg_changed {
                        persist_rc();
                    }
                    let cur_target = *insp_rc.current_target.borrow();
                    let cur_slot = format_target_slot(cur_target);
                    let p = prof_rc.borrow();
                    if let Some(act) = get_target_ref(&p, cur_target) {
                        if act.action_id == "ballista.deck_control" {
                            if let Some(rows) = nh_rc.config_rows(dkey, &cur_slot) {
                                insp_rc.render_live_config_rows(&cur_slot, &rows);
                            }
                        } else if act.action_id == "ballista.multi_action" {
                            insp_rc.render_multi_action_editor(&cur_slot, act);
                        }
                    }
                },
            );

            // External Cogwheel Button: Page Configuration for the currently active page
            {
                let prof_cfg_btn = profile.clone();
                let profs_cfg_btn = profiles.clone();
                let active_by_dev_cfg_btn = active_by_device.clone();
                let canvas_cfg_btn = canvas.clone();
                let insp_cfg_btn = inspector.clone();
                let hw_cfg_btn = hardware_manager.clone();
                let nh_cfg_btn = native_host.clone();
                let devs_cfg_btn = connected_devices.clone();
                let act_cfg_btn = active_device_idx.clone();
                let disp_cfg_btn = dispatch_native.clone();
                let persist_cfg_btn = persist_profiles.clone();
                let toast_cfg_btn = show_toast.clone();
                let win_cfg_btn = window.clone();
                let sync_dc_cfg_btn = sync_deck_control_after_page_change.clone();
                let open_store_cfg_btn = open_store_assets.clone();

                canvas.page_config_btn.connect_clicked(move |_| {
                    canvas_cfg_btn.page_context_popover.popdown();
                    canvas_cfg_btn.slot_context_popover.popdown();

                    let (
                        page_idx,
                        expected_prof_id,
                        expected_folder_ids,
                        in_folder,
                        dev_kind,
                        cur_name,
                        cur_hide_name_label,
                        cur_wp_path,
                        cur_wp_mode,
                        cur_wp_dim,
                        has_touch_override,
                    ) = {
                        let p = prof_cfg_btn.borrow();
                        let page_idx = p.active_page_idx();
                        if page_idx >= p.active_pages_len() {
                            return;
                        }
                        let (wp_path, wp_mode, wp_dim) = p.active_page_wallpaper(page_idx);
                        let touch_ov = p
                            .active_page_ref(page_idx)
                            .is_some_and(|pg| pg.has_explicit_touch_strip_backdrop());
                        (
                            page_idx,
                            p.id.clone(),
                            p.folder_stack
                                .iter()
                                .map(|(fid, _)| fid.clone())
                                .collect::<Vec<_>>(),
                            p.is_in_folder(),
                            p.device_kind,
                            p.active_page_custom_name(page_idx).unwrap_or_default(),
                            p.active_page_hide_name_label(page_idx),
                            wp_path,
                            wp_mode,
                            wp_dim,
                            touch_ov,
                        )
                    };

                    let prof_cfg = prof_cfg_btn.clone();
                    let profs_cfg = profs_cfg_btn.clone();
                    let active_by_dev_cfg = active_by_dev_cfg_btn.clone();
                    let canvas_cfg = canvas_cfg_btn.clone();
                    let insp_cfg = insp_cfg_btn.clone();
                    let hw_cfg = hw_cfg_btn.clone();
                    let nh_cfg = nh_cfg_btn.clone();
                    let devs_cfg = devs_cfg_btn.clone();
                    let act_cfg = act_cfg_btn.clone();
                    let disp_cfg = disp_cfg_btn.clone();
                    let persist_cfg = persist_cfg_btn.clone();
                    let toast_cfg = toast_cfg_btn.clone();
                    let sync_dc_cfg = sync_dc_cfg_btn.clone();

                    show_configure_page_dialog(
                        &win_cfg_btn,
                        dev_kind,
                        page_idx,
                        in_folder,
                        &cur_name,
                        cur_hide_name_label,
                        cur_wp_path,
                        cur_wp_mode,
                        cur_wp_dim,
                        has_touch_override,
                        open_store_cfg_btn.clone(),
                        move |res| {
                            let clamped_name: String =
                                res.name.trim().chars().take(32).collect();
                            let cleared_wp = res.wallpaper_path.is_none();
                            let hide_label = res.hide_name_label;
                            let (
                                name_changed,
                                hide_changed,
                                wp_changed,
                                is_active_page,
                                final_name,
                            ) = {
                                let mut p = prof_cfg.borrow_mut();
                                let cur_folders: Vec<String> = p
                                    .folder_stack
                                    .iter()
                                    .map(|(fid, _)| fid.clone())
                                    .collect();
                                if p.id != expected_prof_id
                                    || cur_folders != expected_folder_ids
                                    || page_idx >= p.active_pages_len()
                                {
                                    return;
                                }
                                let nc = p.rename_page_at(page_idx, &clamped_name);
                                let hc = p.set_page_hide_name_label_at(page_idx, hide_label);
                                let wc = p.set_page_wallpaper_at(
                                    page_idx,
                                    res.wallpaper_path,
                                    res.wallpaper_mode,
                                    res.wallpaper_dim,
                                );
                                let active_pg = p.active_page_idx() == page_idx;
                                (nc, hc, wc, active_pg, p.active_page_display_name(page_idx))
                            };
                            if !name_changed && !hide_changed && !wp_changed {
                                return;
                            }
                            let dkey = {
                                let p = prof_cfg.borrow();
                                let dkey = active_device_key_for(
                                    &devs_cfg,
                                    &act_cfg,
                                    p.device_kind,
                                );
                                sync_available_decks_snapshot(
                                    &devs_cfg.borrow(),
                                    &profs_cfg.borrow(),
                                    &active_by_dev_cfg.borrow(),
                                    &dkey,
                                    &p,
                                    &nh_cfg,
                                );
                                canvas_cfg.render_profile_page(&p);
                                canvas_cfg.refresh_page_metadata(&p);
                                insp_cfg.sync_page_header(&p);
                                if is_active_page
                                    && (wp_changed || (name_changed && p.device_kind.has_info_screen()))
                                {
                                    Self::sync_hardware(
                                        &devs_cfg,
                                        *act_cfg.borrow(),
                                        &hw_cfg,
                                        &p,
                                    );
                                }
                                dkey
                            };
                            persist_cfg();
                            if name_changed {
                                sync_dc_cfg(
                                    &dkey,
                                    &prof_cfg,
                                    &profs_cfg,
                                    &active_by_dev_cfg,
                                    &devs_cfg,
                                    &insp_cfg,
                                    &nh_cfg,
                                    &disp_cfg,
                                    &persist_cfg,
                                );
                            }
                            let msg = match (name_changed, hide_changed, wp_changed) {
                                (true, _, true) => format!(
                                    "Updated Page {} (\"{final_name}\") and wallpaper",
                                    page_idx + 1
                                ),
                                (true, _, false) => format!(
                                    "Page {} renamed to \"{final_name}\"",
                                    page_idx + 1
                                ),
                                (false, true, true) => {
                                    format!("Updated Page {} label & wallpaper", page_idx + 1)
                                }
                                (false, true, false) if hide_label => {
                                    format!("Page {} label hidden", page_idx + 1)
                                }
                                (false, true, false) => {
                                    format!("Page {} label shown", page_idx + 1)
                                }
                                (false, false, true) if cleared_wp => {
                                    format!("Page {} wallpaper cleared", page_idx + 1)
                                }
                                (false, false, true) => {
                                    format!("Page {} wallpaper updated", page_idx + 1)
                                }
                                (false, false, false) => return,
                            };
                            toast_cfg(&msg);
                        },
                    );
                });
            }

            let prof_pctx_q = profile.clone();
            let pclip_q = page_clipboard.clone();
            let canvas_pctx_q = canvas.clone();

            let prof_pctx = profile.clone();
            let profs_pctx = profiles.clone();
            let active_by_dev_pctx = active_by_device.clone();
            let canvas_pctx = canvas.clone();
            let insp_pctx = inspector.clone();
            let pm_pctx = plugin_manager.clone();
            let nh_pctx = native_host.clone();
            let hw_pctx = hardware_manager.clone();
            let devs_pctx = connected_devices.clone();
            let act_pctx = active_device_idx.clone();
            let disp_pctx = dispatch_native.clone();
            let persist_pctx = persist_profiles.clone();
            let pclip_cmd = page_clipboard.clone();
            let toast_pctx = show_toast.clone();
            let sync_dc_pctx = sync_deck_control_after_page_change.clone();

            canvas.set_page_context_callbacks(
                move |page_idx| {
                    let prof = prof_pctx_q.borrow();
                    let total = prof.active_pages_len();
                    let valid = page_idx < total;

                    let can_rearrange = valid && total > 1;
                    let is_rearranging = can_rearrange && canvas_pctx_q.is_page_rearrange_mode();
                    let rearrange_tooltip = if valid && total <= 1 {
                        Some("Add at least 2 pages to rearrange".to_string())
                    } else if is_rearranging {
                        Some("Finish rearranging pages (Esc)".to_string())
                    } else {
                        Some("Drag page chips to reorder (or Shift+Drag anytime)".to_string())
                    };

                    let can_duplicate = valid && total < 10;
                    let duplicate_tooltip = if valid && total >= 10 {
                        Some("Maximum of 10 pages reached".to_string())
                    } else {
                        None
                    };

                    let can_delete = valid && total > 1;
                    let delete_tooltip = if valid && total <= 1 {
                        Some("Cannot delete the only remaining page".to_string())
                    } else {
                        None
                    };

                    let clip_b = pclip_q.borrow();
                    let can_paste = valid && clip_b.is_some();
                    let paste_label = match clip_b.as_ref() {
                        Some(entry) => {
                            let mut chars = entry.source_name.chars();
                            let short: String = chars.by_ref().take(20).collect();
                            let display = if chars.next().is_some() {
                                format!("{short}…")
                            } else {
                                short
                            };
                            format!("Paste \"{display}\"")
                        }
                        None => "Paste".to_string(),
                    };

                    PageContextMenuInfo {
                        can_rearrange,
                        is_rearranging,
                        rearrange_tooltip,
                        can_duplicate,
                        duplicate_tooltip,
                        can_delete,
                        delete_tooltip,
                        can_copy: valid,
                        can_paste,
                        paste_label,
                        paste_tooltip: None,
                    }
                },
                move |page_idx, cmd| {
                    match cmd {
                        PageContextCommand::ToggleRearrange => {
                            let next = !canvas_pctx.is_page_rearrange_mode();
                            canvas_pctx.set_page_rearrange_mode(next);
                        }
                        PageContextCommand::Duplicate => {
                            let (src_name, new_idx) = {
                                let mut p = prof_pctx.borrow_mut();
                                let src = p.active_page_display_name(page_idx);
                                (src, p.duplicate_page_at(page_idx))
                            };
                            let Some(new_idx) = new_idx else {
                                return;
                            };
                            let dkey = {
                                let p = prof_pctx.borrow();
                                let dkey = active_device_key_for(
                                    &devs_pctx,
                                    &act_pctx,
                                    p.device_kind,
                                );
                                let p_names: Vec<String> = profs_pctx
                                    .borrow()
                                    .iter()
                                    .filter(|pr| pr.device_kind == p.device_kind)
                                    .map(|pr| pr.name.clone())
                                    .collect();
                                let cur_b = WindowState::load_cached().brightness_for(&dkey);
                                sync_available_decks_snapshot(
                                    &devs_pctx.borrow(),
                                    &profs_pctx.borrow(),
                                    &active_by_dev_pctx.borrow(),
                                    &dkey,
                                    &p,
                                    &nh_pctx,
                                );
                                sync_device_runtime(
                                    &dkey,
                                    &p,
                                    p_names,
                                    cur_b,
                                    &pm_pctx.borrow(),
                                    &nh_pctx,
                                );
                                canvas_pctx.invalidate_page_render_cache();
                                canvas_pctx.render_profile_page(&p);
                                let cur_target = *insp_pctx.current_target.borrow();
                                insp_pctx.set_key_action(get_target_ref(&p, cur_target));
                                insp_pctx.sync_page_header(&p);
                                Self::sync_hardware(
                                    &devs_pctx,
                                    *act_pctx.borrow(),
                                    &hw_pctx,
                                    &p,
                                );
                                dkey
                            };
                            persist_pctx();
                            sync_dc_pctx(
                                &dkey,
                                &prof_pctx,
                                &profs_pctx,
                                &active_by_dev_pctx,
                                &devs_pctx,
                                &insp_pctx,
                                &nh_pctx,
                                &disp_pctx,
                                &persist_pctx,
                            );
                            toast_pctx(&format!(
                                "Duplicated \"{src_name}\" to Page {}",
                                new_idx + 1
                            ));
                        }
                        PageContextCommand::Delete => {
                            let (del_name, was_active, removed) = {
                                let mut p = prof_pctx.borrow_mut();
                                let name = p.active_page_display_name(page_idx);
                                let was_act = page_idx == p.active_page_idx();
                                let ok = p.remove_page_at(page_idx);
                                (name, was_act, ok)
                            };
                            if !removed {
                                return;
                            }
                            let dkey = {
                                let p = prof_pctx.borrow();
                                let dkey = active_device_key_for(
                                    &devs_pctx,
                                    &act_pctx,
                                    p.device_kind,
                                );
                                let p_names: Vec<String> = profs_pctx
                                    .borrow()
                                    .iter()
                                    .filter(|pr| pr.device_kind == p.device_kind)
                                    .map(|pr| pr.name.clone())
                                    .collect();
                                let cur_b = WindowState::load_cached().brightness_for(&dkey);
                                sync_available_decks_snapshot(
                                    &devs_pctx.borrow(),
                                    &profs_pctx.borrow(),
                                    &active_by_dev_pctx.borrow(),
                                    &dkey,
                                    &p,
                                    &nh_pctx,
                                );
                                if was_active {
                                    sync_device_runtime(
                                        &dkey,
                                        &p,
                                        p_names,
                                        cur_b,
                                        &pm_pctx.borrow(),
                                        &nh_pctx,
                                    );
                                    canvas_pctx.invalidate_page_render_cache();
                                } else {
                                    nh_pctx.set_deck_state(
                                        &dkey,
                                        p_names,
                                        p.name.clone(),
                                        p.active_page_idx(),
                                        p.active_pages_len(),
                                        cur_b,
                                    );
                                }
                                canvas_pctx.render_profile_page(&p);
                                if was_active {
                                    let cur_target = *insp_pctx.current_target.borrow();
                                    insp_pctx.set_key_action(get_target_ref(&p, cur_target));
                                }
                                insp_pctx.sync_page_header(&p);
                                if was_active {
                                    Self::sync_hardware(
                                        &devs_pctx,
                                        *act_pctx.borrow(),
                                        &hw_pctx,
                                        &p,
                                    );
                                }
                                dkey
                            };
                            persist_pctx();
                            sync_dc_pctx(
                                &dkey,
                                &prof_pctx,
                                &profs_pctx,
                                &active_by_dev_pctx,
                                &devs_pctx,
                                &insp_pctx,
                                &nh_pctx,
                                &disp_pctx,
                                &persist_pctx,
                            );
                            toast_pctx(&format!("Deleted \"{del_name}\""));
                        }
                        PageContextCommand::Copy => {
                            let entry_opt = prof_pctx.borrow().copy_page_at(page_idx);
                            if let Some(entry) = entry_opt {
                                let label = entry.source_name.clone();
                                *pclip_cmd.borrow_mut() = Some(entry);
                                toast_pctx(&format!("Copied \"{label}\""));
                            }
                        }
                        PageContextCommand::Paste => {
                            let Some(entry) = pclip_cmd.borrow().clone() else {
                                return;
                            };
                            let src_name = entry.source_name.clone();
                            let (dst_name, pasted) = {
                                let mut p = prof_pctx.borrow_mut();
                                let dst = p.active_page_display_name(page_idx);
                                let ok = p.paste_page_at(page_idx, &entry);
                                (dst, ok)
                            };
                            if !pasted {
                                return;
                            }
                            let dkey = {
                                let p = prof_pctx.borrow();
                                let dkey = active_device_key_for(
                                    &devs_pctx,
                                    &act_pctx,
                                    p.device_kind,
                                );
                                let p_names: Vec<String> = profs_pctx
                                    .borrow()
                                    .iter()
                                    .filter(|pr| pr.device_kind == p.device_kind)
                                    .map(|pr| pr.name.clone())
                                    .collect();
                                let cur_b = WindowState::load_cached().brightness_for(&dkey);
                                sync_available_decks_snapshot(
                                    &devs_pctx.borrow(),
                                    &profs_pctx.borrow(),
                                    &active_by_dev_pctx.borrow(),
                                    &dkey,
                                    &p,
                                    &nh_pctx,
                                );
                                sync_device_runtime(
                                    &dkey,
                                    &p,
                                    p_names,
                                    cur_b,
                                    &pm_pctx.borrow(),
                                    &nh_pctx,
                                );
                                canvas_pctx.invalidate_page_render_cache();
                                canvas_pctx.render_profile_page(&p);
                                let cur_target = *insp_pctx.current_target.borrow();
                                insp_pctx.set_key_action(get_target_ref(&p, cur_target));
                                insp_pctx.sync_page_header(&p);
                                Self::sync_hardware(
                                    &devs_pctx,
                                    *act_pctx.borrow(),
                                    &hw_pctx,
                                    &p,
                                );
                                dkey
                            };
                            persist_pctx();
                            sync_dc_pctx(
                                &dkey,
                                &prof_pctx,
                                &profs_pctx,
                                &active_by_dev_pctx,
                                &devs_pctx,
                                &insp_pctx,
                                &nh_pctx,
                                &disp_pctx,
                                &persist_pctx,
                            );
                            toast_pctx(&format!("Pasted \"{src_name}\" onto {dst_name}"));
                        }
                    }
                },
            );

            // Wire Drag-and-Drop Page Rearrangement (Shift+Drag or Rearrange Pages Mode)
            {
                let prof_pmv = profile.clone();
                let profs_pmv = profiles.clone();
                let active_by_dev_pmv = active_by_device.clone();
                let canvas_pmv = canvas.clone();
                let insp_pmv = inspector.clone();
                let nh_pmv = native_host.clone();
                let hw_pmv = hardware_manager.clone();
                let devs_pmv = connected_devices.clone();
                let act_pmv = active_device_idx.clone();
                let disp_pmv = dispatch_native.clone();
                let persist_pmv = persist_profiles.clone();
                let toast_pmv = show_toast.clone();
                let sync_dc_pmv = sync_deck_control_after_page_change.clone();

                canvas.set_page_moved_callback(move |from_idx, to_idx| {
                    let (
                        moved_name,
                        was_in_folder,
                        active_idx_changed,
                        reordered_prof_id,
                        page_count,
                        dev_kind,
                    ) = {
                        let mut p = prof_pmv.borrow_mut();
                        let name = p.active_page_display_name(from_idx);
                        let in_folder = p.is_in_folder();
                        let prev_active = p.active_page_idx();
                        if !p.move_page(from_idx, to_idx) {
                            return;
                        }
                        let next_active = p.active_page_idx();
                        (
                            name,
                            in_folder,
                            prev_active != next_active,
                            p.id.clone(),
                            p.pages.len(),
                            p.device_kind,
                        )
                    };

                    let dkey = active_device_key_for(&devs_pmv, &act_pmv, dev_kind);

                    // Remap 1-based Go to Page & Multi-Action SwitchPage references for top-level page moves
                    if !was_in_folder {
                        let mut p_mut = prof_pmv.borrow_mut();
                        crate::models::remap_page_references_in_profile(
                            &mut p_mut,
                            &reordered_prof_id,
                            &dkey,
                            from_idx,
                            to_idx,
                            page_count,
                        );
                        let mut list = profs_pmv.borrow_mut();
                        for prof_item in list.iter_mut() {
                            if prof_item.id == reordered_prof_id {
                                *prof_item = p_mut.clone();
                            } else {
                                crate::models::remap_page_references_in_profile(
                                    prof_item,
                                    &reordered_prof_id,
                                    &dkey,
                                    from_idx,
                                    to_idx,
                                    page_count,
                                );
                            }
                        }
                        drop(list);
                        drop(p_mut);
                        nh_pmv.remap_live_page_references(&dkey, from_idx, to_idx, page_count);
                    }

                    {
                        let p = prof_pmv.borrow();
                        let p_names: Vec<String> = profs_pmv
                            .borrow()
                            .iter()
                            .filter(|pr| pr.device_kind == p.device_kind)
                            .map(|pr| pr.name.clone())
                            .collect();
                        let cur_b = WindowState::load_cached().brightness_for(&dkey);
                        sync_available_decks_snapshot(
                            &devs_pmv.borrow(),
                            &profs_pmv.borrow(),
                            &active_by_dev_pmv.borrow(),
                            &dkey,
                            &p,
                            &nh_pmv,
                        );
                        nh_pmv.set_deck_state(
                            &dkey,
                            p_names,
                            p.name.clone(),
                            p.active_page_idx(),
                            p.active_pages_len(),
                            cur_b,
                        );
                        canvas_pmv.render_profile_page(&p);
                        canvas_pmv.refresh_page_metadata(&p);
                        insp_pmv.sync_page_header(&p);
                        if active_idx_changed && p.device_kind.has_info_screen() {
                            Self::sync_hardware(&devs_pmv, *act_pmv.borrow(), &hw_pmv, &p);
                        }
                    }

                    persist_pmv();
                    sync_dc_pmv(
                        &dkey,
                        &prof_pmv,
                        &profs_pmv,
                        &active_by_dev_pmv,
                        &devs_pmv,
                        &insp_pmv,
                        &nh_pmv,
                        &disp_pmv,
                        &persist_pmv,
                    );
                    toast_pmv(&format!("Moved \"{moved_name}\" to Page {}", to_idx + 1));
                });
            }
        }

        // ===================== Connect Inspector Controls =====================

        // 1. Title Entry Changed
        let prof_title = profile.clone();
        let canvas_title = canvas.clone();
        let insp_target_title = inspector.current_target.clone();
        let hw_title = hardware_manager.clone();
        let devs_title = connected_devices.clone();
        let act_title = active_device_idx.clone();
        let insp_updating_title = inspector.is_updating.clone();
        let persist_title = persist_profiles.clone();

        let insp_ui_title = inspector.clone();
        let nh_title = native_host.clone();
        let title_hw_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        inspector.title_entry.buffer().connect_changed(move |buf| {
            if insp_updating_title.get() {
                return;
            }
            let target = *insp_target_title.borrow();
            let text = buf
                .text(&buf.start_iter(), &buf.end_iter(), false)
                .to_string();
            let st = insp_ui_title.selected_state_idx.get();
            let pos = insp_ui_title.selected_label_pos.get();
            let mut updated_app: Option<KeyAppearance> = None;
            let mut folder_sync: Option<String> = None;
            {
                let mut prof = prof_title.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    mutate_target_appearance(page, target, st, |app| {
                        let was_empty = app.raw_slot_text(pos).is_none();
                        app.vertical_align = pos;
                        app.set_slot_text(pos, text.clone(), true);
                        if was_empty && !text.is_empty() && !app.resolved_slot(pos).visible {
                            app.set_slot_visible(pos, true);
                        }
                        updated_app = Some(app.clone());
                    });
                    if let Some(act) = match target {
                        InspectorTarget::Key(k) => page.keys.get_mut(&k),
                        InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                        InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                    } {
                        if act.action_id == "ballista.folder" {
                            let summary = act.active_appearance().title.trim().to_string();
                            let clean = if summary.is_empty() {
                                "Folder".to_string()
                            } else {
                                summary
                            };
                            act.raw_settings
                                .insert("folder_name".into(), serde_json::json!(clean));
                            act.parameters.insert("folder_name".into(), clean.clone());
                            folder_sync = Some(clean);
                        }
                    }
                }
            }
            if let Some(fname) = folder_sync {
                let dkey = active_device_key_for(&devs_title, &act_title, prof_title.borrow().device_kind);
                let slot = format_target_slot(target);
                let mut upd = HashMap::new();
                upd.insert("folder_name".into(), serde_json::json!(fname));
                let _ = nh_title.update_slot_settings(&dkey, &slot, upd);
            }
            persist_title();
            if let Some(ref app_snap) = updated_app {
                insp_ui_title.is_updating.set(true);
                insp_ui_title.sync_label_controls(app_snap, false);
                insp_ui_title.is_updating.set(false);
                insp_ui_title.refresh_preview_labels(Some(app_snap), true);
            }
            if !text.is_empty() {
                insp_ui_title.mark_assigned();
            }
            let prof = prof_title.borrow();
            canvas_title.render_profile_page(&prof);
            drop(prof);
            // Debounce hardware single-slot push while typing so rapid keystrokes never saturate USB HID
            if let Some(old) = title_hw_timer.borrow_mut().take() {
                old.remove();
            }
            let t_slot = title_hw_timer.clone();
            let devs_t = devs_title.clone();
            let act_t = act_title.clone();
            let hw_t = hw_title.clone();
            let prof_t = prof_title.clone();
            let src = glib::timeout_add_local_once(std::time::Duration::from_millis(90), move || {
                *t_slot.borrow_mut() = None;
                Self::sync_hardware_target(&devs_t, *act_t.borrow(), &hw_t, &prof_t.borrow(), target);
            });
            *title_hw_timer.borrow_mut() = Some(src);
        });

        // 1b. Per-Position Label Visibility Toggle (Hide / Show selected position's label)
        let prof_title_toggle = profile.clone();
        let canvas_title_toggle = canvas.clone();
        let insp_title_toggle = inspector.clone();
        let hw_title_toggle = hardware_manager.clone();
        let devs_title_toggle = connected_devices.clone();
        let act_title_toggle = active_device_idx.clone();
        let persist_title_toggle = persist_profiles.clone();

        inspector.title_toggle_btn.connect_clicked(move |_btn| {
            let target = *insp_title_toggle.current_target.borrow();
            let st = insp_title_toggle.selected_state_idx.get();
            let pos = insp_title_toggle.selected_label_pos.get();
            let mut updated_app: Option<KeyAppearance> = None;
            {
                let mut prof = prof_title_toggle.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    mutate_target_appearance(page, target, st, |app| {
                        let next_vis = !app.resolved_slot(pos).visible;
                        app.set_slot_visible_by_user(pos, next_vis);
                        updated_app = Some(app.clone());
                    });
                }
            }
            persist_title_toggle();

            if let Some(ref app_snap) = updated_app {
                insp_title_toggle.is_updating.set(true);
                insp_title_toggle.sync_label_controls(app_snap, false);
                insp_title_toggle.is_updating.set(false);
                insp_title_toggle.refresh_preview_labels(Some(app_snap), true);
            }

            let prof = prof_title_toggle.borrow();
            canvas_title_toggle.render_profile_page(&prof);
            drop(prof);
            Self::sync_hardware_target(&devs_title_toggle, *act_title_toggle.borrow(), &hw_title_toggle, &prof_title_toggle.borrow(), target);
        });

        // 2. Font Dialog Button (Per-Position Typography)
        let prof_font = profile.clone();
        let canvas_font = canvas.clone();
        let insp_font = inspector.clone();
        let hw_font = hardware_manager.clone();
        let devs_font = connected_devices.clone();
        let act_font = active_device_idx.clone();
        let persist_font = persist_profiles.clone();

        inspector.font_picker_btn.connect_font_changed(move |font_spec| {
            if insp_font.is_updating.get() {
                return;
            }
            let target = *insp_font.current_target.borrow();
            let st = insp_font.selected_state_idx.get();
            let pos = insp_font.selected_label_pos.get();
            let mut updated_app: Option<KeyAppearance> = None;
            {
                let mut prof = prof_font.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    mutate_target_appearance(page, target, st, |app| {
                        let cur_sz = app.resolved_slot(pos).font_size.max(6);
                        app.set_slot_font(pos, font_spec.clone(), cur_sz);
                        updated_app = Some(app.clone());
                    });
                }
            }
            persist_font();
            if let Some(ref app_snap) = updated_app {
                insp_font.refresh_preview_labels(Some(app_snap), true);
            }

            let prof = prof_font.borrow();
            canvas_font.render_profile_page(&prof);
            drop(prof);
            Self::sync_hardware_target(&devs_font, *act_font.borrow(), &hw_font, &prof_font.borrow(), target);
        });

        // 3. Font Size Stepper (Per-Position)
        let prof_spin = profile.clone();
        let canvas_spin = canvas.clone();
        let insp_spin = inspector.clone();
        let hw_spin = hardware_manager.clone();
        let devs_spin = connected_devices.clone();
        let act_spin = active_device_idx.clone();
        let persist_spin = persist_profiles.clone();

        inspector.font_size_spin.connect_value_changed(move |spin| {
            if insp_spin.is_updating.get() {
                return;
            }
            let target = *insp_spin.current_target.borrow();
            let st = insp_spin.selected_state_idx.get();
            let pos = insp_spin.selected_label_pos.get();
            let sz = spin.value() as u32;
            let mut updated_app: Option<KeyAppearance> = None;
            {
                let mut prof = prof_spin.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    mutate_target_appearance(page, target, st, |app| {
                        app.set_slot_font_size(pos, sz);
                        updated_app = Some(app.clone());
                    });
                }
            }
            persist_spin();
            if let Some(ref app_snap) = updated_app {
                insp_spin.refresh_preview_labels(Some(app_snap), true);
            }
            let prof = prof_spin.borrow();
            canvas_spin.render_profile_page(&prof);
            drop(prof);
            Self::sync_hardware_target(&devs_spin, *act_spin.borrow(), &hw_spin, &prof_spin.borrow(), target);
        });

        // 4. Button Color Picker
        let prof_bg = profile.clone();
        let canvas_bg = canvas.clone();
        let insp_target_bg = inspector.current_target.clone();
        let hw_bg = hardware_manager.clone();
        let devs_bg = connected_devices.clone();
        let act_bg = active_device_idx.clone();
        let insp_updating_bg = inspector.is_updating.clone();
        let insp_bg_state = inspector.clone();
        let persist_bg = persist_profiles.clone();

        inspector.btn_color_picker.connect_rgba_notify(move |cp| {
            if insp_updating_bg.get() {
                return;
            }
            let target = *insp_target_bg.borrow();
            let st = insp_bg_state.selected_state_idx.get();
            let hex = rgba_to_hex(&cp.rgba());
            {
                let mut prof = prof_bg.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    mutate_target_appearance(page, target, st, |app| app.bg_color = Some(hex.clone()));
                }
            }
            insp_bg_state.apply_preview_bg_color(Some(&hex));
            persist_bg();
            let prof = prof_bg.borrow();
            canvas_bg.render_profile_page(&prof);
            drop(prof);
            Self::sync_hardware_target(&devs_bg, *act_bg.borrow(), &hw_bg, &prof_bg.borrow(), target);
        });

        // 5. Button Color Reset
        let prof_bg_rst = profile.clone();
        let canvas_bg_rst = canvas.clone();
        let insp_bg_rst = inspector.clone();
        let hw_bg_rst = hardware_manager.clone();
        let devs_bg_rst = connected_devices.clone();
        let act_bg_rst = active_device_idx.clone();
        let persist_bg_rst = persist_profiles.clone();

        inspector.btn_color_reset.connect_clicked(move |_| {
            let target = *insp_bg_rst.current_target.borrow();
            let st = insp_bg_rst.selected_state_idx.get();
            {
                let mut prof = prof_bg_rst.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    mutate_target_appearance(page, target, st, |app| app.bg_color = None);
                }
            }
            persist_bg_rst();
            insp_bg_rst.is_updating.set(true);
            insp_bg_rst.btn_color_picker.set_rgba(&RGBA::new(0.098, 0.098, 0.125, 1.0));
            insp_bg_rst.is_updating.set(false);
            insp_bg_rst.apply_preview_bg_color(None);

            let prof = prof_bg_rst.borrow();
            canvas_bg_rst.render_profile_page(&prof);
            drop(prof);
            Self::sync_hardware_target(&devs_bg_rst, *act_bg_rst.borrow(), &hw_bg_rst, &prof_bg_rst.borrow(), target);
        });

        // 5b. Per-Slot Plugin Icon Theme Color Picker & Reset (visible only when a plugin icon theme is active)
        {
            let prof_tc = profile.clone();
            let pm_tc = plugin_manager.clone();
            let devs_tc = connected_devices.clone();
            let act_tc = active_device_idx.clone();
            let insp_tc = inspector.clone();
            let persist_tc = persist_profiles.clone();

            inspector.theme_color_picker.connect_rgba_notify(move |cp| {
                if insp_tc.is_updating.get() {
                    return;
                }
                let target = *insp_tc.current_target.borrow();
                let hex = rgba_to_hex(&cp.rgba());
                let updated_settings = {
                    let mut prof = prof_tc.borrow_mut();
                    let act_opt = prof.current_page_mut().and_then(|page| match target {
                        InspectorTarget::Key(k) => page.keys.get_mut(&k),
                        InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                        InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                    });
                    if let Some(act) = act_opt {
                        act.theme_color = Some(hex);
                        Some(act.merged_settings_json())
                    } else {
                        None
                    }
                };
                if let Some(settings_json) = updated_settings {
                    persist_tc();
                    let dkey = active_device_key_for(&devs_tc, &act_tc, prof_tc.borrow().device_kind);
                    pm_tc.borrow().bridge.update_action_settings(
                        &scoped_bridge_slot(&dkey, &format_target_slot(target)),
                        settings_json,
                    );
                }
            });

            let prof_tcr = profile.clone();
            let pm_tcr = plugin_manager.clone();
            let devs_tcr = connected_devices.clone();
            let act_tcr = active_device_idx.clone();
            let insp_tcr = inspector.clone();
            let persist_tcr = persist_profiles.clone();

            inspector.theme_color_reset.connect_clicked(move |_| {
                let target = *insp_tcr.current_target.borrow();
                let updated_settings = {
                    let mut prof = prof_tcr.borrow_mut();
                    let act_opt = prof.current_page_mut().and_then(|page| match target {
                        InspectorTarget::Key(k) => page.keys.get_mut(&k),
                        InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                        InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                    });
                    if let Some(act) = act_opt {
                        act.theme_color = None;
                        Some(act.merged_settings_json())
                    } else {
                        None
                    }
                };
                if let Some(settings_json) = updated_settings {
                    persist_tcr();
                    insp_tcr.is_updating.set(true);
                    insp_tcr.theme_color_picker.set_rgba(&RGBA::new(0.569, 0.275, 1.0, 1.0));
                    insp_tcr.is_updating.set(false);
                    let dkey = active_device_key_for(&devs_tcr, &act_tcr, prof_tcr.borrow().device_kind);
                    pm_tcr.borrow().bridge.update_action_settings(
                        &scoped_bridge_slot(&dkey, &format_target_slot(target)),
                        settings_json,
                    );
                }
            });
        }

        // 6. Text Color Picker
        let prof_fg = profile.clone();
        let canvas_fg = canvas.clone();
        let insp_target_fg = inspector.current_target.clone();
        let hw_fg = hardware_manager.clone();
        let devs_fg = connected_devices.clone();
        let act_fg = active_device_idx.clone();
        let insp_updating_fg = inspector.is_updating.clone();
        let insp_fg_state = inspector.clone();
        let persist_fg = persist_profiles.clone();

        inspector.text_color_picker.connect_rgba_notify(move |cp| {
            if insp_updating_fg.get() {
                return;
            }
            let target = *insp_target_fg.borrow();
            let st = insp_fg_state.selected_state_idx.get();
            let pos = insp_fg_state.selected_label_pos.get();
            let hex = rgba_to_hex(&cp.rgba());
            let mut updated_app: Option<KeyAppearance> = None;
            {
                let mut prof = prof_fg.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    mutate_target_appearance(page, target, st, |app| {
                        app.set_slot_text_color(pos, hex.clone());
                        updated_app = Some(app.clone());
                    });
                }
            }
            persist_fg();
            if let Some(ref app_snap) = updated_app {
                insp_fg_state.refresh_preview_labels(Some(app_snap), true);
            }
            let prof = prof_fg.borrow();
            canvas_fg.render_profile_page(&prof);
            drop(prof);
            Self::sync_hardware_target(&devs_fg, *act_fg.borrow(), &hw_fg, &prof_fg.borrow(), target);
        });

        // 7. Browse Icon File Dialog (Supporting PNG, SVG, JPG, GIF, WebP)
        let prof_icon = profile.clone();
        let canvas_icon = canvas.clone();
        let insp_icon = inspector.clone();
        let hw_icon = hardware_manager.clone();
        let devs_icon = connected_devices.clone();
        let act_icon = active_device_idx.clone();
        let win_icon = window.clone();
        let persist_icon = persist_profiles.clone();
        let pm_icon = plugin_manager.clone();
        let nh_icon = native_host.clone();
        let open_store_icon = open_store_assets.clone();

        inspector.browse_icon_btn.connect_clicked(move |_| {
            let target = *insp_icon.current_target.borrow();
            let dialog_title = match target {
                InspectorTarget::Touchscreen => "Choose Touch Strip Wallpaper".to_string(),
                InspectorTarget::Dial(d) => format!("Choose Dial {} Card Icon", d + 1),
                InspectorTarget::Key(k) => format!("Choose Key {} Icon", k + 1),
            };

            let (ctx_plugin_id, ctx_plugin_name) = {
                let p = prof_icon.borrow();
                p.current_page()
                    .and_then(|pg| match target {
                        InspectorTarget::Key(k) => pg.keys.get(&k),
                        InspectorTarget::Dial(d) => pg.dial_actions.get(&d),
                        InspectorTarget::Touchscreen => pg.touchscreen_action.as_ref(),
                    })
                    .filter(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
                    .map(|a| (Some(a.plugin_id.clone()), Some(a.plugin_name.clone())))
                    .unwrap_or((None, None))
            };

            let apply_selected_path: Rc<dyn Fn(String)> = {
                let prof_c = prof_icon.clone();
                let can_c = canvas_icon.clone();
                let insp_c = insp_icon.clone();
                let hw_c = hw_icon.clone();
                let devs_c = devs_icon.clone();
                let act_c = act_icon.clone();
                let nh_c = nh_icon.clone();
                let persist_c = persist_icon.clone();
                Rc::new(move |raw_str: String| {
                    let path_str = resolve_possible_ellipsis_path(&raw_str);
                    let st = insp_c.selected_state_idx.get();
                    {
                        let mut p = prof_c.borrow_mut();
                        if let Some(page) = p.current_page_mut() {
                            let is_plugin_action = match target {
                                InspectorTarget::Key(k) => page
                                    .keys
                                    .get(&k)
                                    .map(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
                                    .unwrap_or(false),
                                InspectorTarget::Dial(d) => page
                                    .dial_actions
                                    .get(&d)
                                    .map(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
                                    .unwrap_or(false),
                                InspectorTarget::Touchscreen => page
                                    .touchscreen_action
                                    .as_ref()
                                    .map(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
                                    .unwrap_or(false),
                            };
                            mutate_target_appearance(page, target, st, |app| {
                                app.icon_path = Some(path_str.clone());
                                // On Touchscreen, `icon_path` is the backdrop wallpaper underneath live SetFrame content
                                if target != InspectorTarget::Touchscreen {
                                    app.custom_icon_override = true;
                                    // Clear plugin-managed bg tint & auto-labels so custom icon renders cleanly
                                    if is_plugin_action {
                                        app.bg_color = None;
                                        if !app.custom_title_override {
                                            app.title.clear();
                                            app.top_label = None;
                                            app.center_label = None;
                                            app.bottom_label = None;
                                        }
                                    }
                                }
                            });
                            let act_mut = get_target_mut(page, target);
                            if act_mut.action_id == "ballista.multi_action" {
                                act_mut.raw_settings.remove("icon_step");
                                act_mut.raw_settings.remove("icon_step_b");
                                let dkey = active_device_key_for(&devs_c, &act_c, p.device_kind);
                                let slot = format_target_slot(target);
                                let mut upd = HashMap::new();
                                upd.insert("icon_step".into(), serde_json::Value::Null);
                                upd.insert("icon_step_b".into(), serde_json::Value::Null);
                                let _ = nh_c.update_slot_settings(&dkey, &slot, upd);
                            }
                        }
                    }
                    persist_c();
                    insp_c.mark_assigned();
                    let p = prof_c.borrow();
                    let act_opt = p.current_page().and_then(|pg| match target {
                        InspectorTarget::Key(k) => pg.keys.get(&k),
                        InspectorTarget::Dial(d) => pg.dial_actions.get(&d),
                        InspectorTarget::Touchscreen => pg.touchscreen_action.as_ref(),
                    });
                    insp_c.set_key_action(act_opt);
                    can_c.render_profile_page(&p);
                    drop(p);
                    Self::sync_hardware_target(&devs_c, *act_c.borrow(), &hw_c, &prof_c.borrow(), target);
                })
            };

            if target == InspectorTarget::Touchscreen {
                let apply_wp = apply_selected_path.clone();
                open_wallpaper_picker_dialog(
                    &win_icon,
                    &dialog_title,
                    Some("touch_strip"),
                    Rc::new(move |path, _target_hint| apply_wp(path)),
                    open_store_icon.clone(),
                );
            } else {
                let pm_th = pm_icon.clone();
                let insp_th = insp_icon.clone();
                let on_apply_theme: Rc<dyn Fn(String, Option<String>)> = Rc::new(move |pid, pack_opt| {
                    if let Err(e) = crate::core::asset_packs::AssetPackManager::set_active_theme_for_plugin(
                        &pid,
                        pack_opt.as_deref(),
                    ) {
                        tracing::warn!("Failed to apply plugin icon theme for '{}': {e}", pid);
                    }
                    pm_th.borrow().bridge.sync_plugin_icon_theme(&pid);
                    insp_th.theme_color_row.set_visible(pack_opt.is_some());
                });
                open_icon_picker_dialog(
                    &win_icon,
                    &dialog_title,
                    ctx_plugin_id,
                    ctx_plugin_name,
                    apply_selected_path,
                    on_apply_theme,
                    open_store_icon.clone(),
                );
            }
        });

        // 8. Clear / Restore Default Icon
        let prof_rst_icon = profile.clone();
        let canvas_rst_icon = canvas.clone();
        let insp_rst_icon = inspector.clone();
        let hw_rst_icon = hardware_manager.clone();
        let devs_rst_icon = connected_devices.clone();
        let act_rst_icon = active_device_idx.clone();
        let pm_rst_icon = plugin_manager.clone();
        let nh_rst_icon = native_host.clone();
        let persist_rst_icon = persist_profiles.clone();

        inspector.clear_icon_btn.connect_clicked(move |_| {
            let target = *insp_rst_icon.current_target.borrow();
            let st = insp_rst_icon.selected_state_idx.get();
            let mut is_plugin_action = false;
            {
                let mut p = prof_rst_icon.borrow_mut();
                if let Some(page) = p.current_page_mut() {
                    is_plugin_action = match target {
                        InspectorTarget::Key(k) => page
                            .keys
                            .get(&k)
                            .map(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
                            .unwrap_or(false),
                        InspectorTarget::Dial(d) => page
                            .dial_actions
                            .get(&d)
                            .map(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
                            .unwrap_or(false),
                        InspectorTarget::Touchscreen => page
                            .touchscreen_action
                            .as_ref()
                            .map(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
                            .unwrap_or(false),
                    };
                    mutate_target_appearance(page, target, st, |app| {
                        app.icon_path = None;
                        app.custom_icon_override = false;
                    });
                    let act_mut = get_target_mut(page, target);
                    if act_mut.action_id == "ballista.multi_action" {
                        act_mut.raw_settings.remove("icon_step");
                        act_mut.raw_settings.remove("icon_step_b");
                        act_mut.appearance.bg_color = None;
                        if !act_mut.appearance.custom_title_override
                            && act_mut.appearance.title.is_empty()
                            && !act_mut.appearance.has_plugin_labels()
                        {
                            act_mut.appearance.title = "Multi-Action".to_string();
                            act_mut.appearance.show_title = true;
                        }
                        for s in act_mut.states.iter_mut() {
                            s.bg_color = None;
                            if !s.custom_title_override
                                && s.title.is_empty()
                                && !s.has_plugin_labels()
                            {
                                s.title = "Multi-Action".to_string();
                                s.show_title = true;
                            }
                        }
                        let dkey = active_device_key_for(&devs_rst_icon, &act_rst_icon, p.device_kind);
                        let slot = format_target_slot(target);
                        let mut upd = HashMap::new();
                        upd.insert("icon_step".into(), serde_json::Value::Null);
                        upd.insert("icon_step_b".into(), serde_json::Value::Null);
                        let _ = nh_rst_icon.update_slot_settings(&dkey, &slot, upd);
                    }
                }
            }
            persist_rst_icon();
            let p = prof_rst_icon.borrow();
            let act_opt = p.current_page().and_then(|pg| match target {
                InspectorTarget::Key(k) => pg.keys.get(&k),
                InspectorTarget::Dial(d) => pg.dial_actions.get(&d),
                InspectorTarget::Touchscreen => pg.touchscreen_action.as_ref(),
            });
            insp_rst_icon.set_key_action(act_opt);
            canvas_rst_icon.render_profile_page(&p);
            let dev_kind = p.device_kind;
            drop(p);
            if is_plugin_action {
                let dkey = active_device_key_for(&devs_rst_icon, &act_rst_icon, dev_kind);
                let slot = format_target_slot(target);
                let scoped_slot = scoped_bridge_slot(&dkey, &slot);
                BRIDGE_MEDIA_STAMPS.with(|m| {
                    m.borrow_mut().remove(&format!("{scoped_slot}#s{st}"));
                });
                pm_rst_icon.borrow().bridge.refresh_slot(&scoped_slot);
            }
            Self::sync_hardware_target(&devs_rst_icon, *act_rst_icon.borrow(), &hw_rst_icon, &prof_rst_icon.borrow(), target);
        });

        // 9. Icon Scale Stepper (20% to 100%)
        let prof_scale = profile.clone();
        let canvas_scale = canvas.clone();
        let insp_scale = inspector.clone();
        let hw_scale = hardware_manager.clone();
        let devs_scale = connected_devices.clone();
        let act_scale = active_device_idx.clone();
        let persist_scale = persist_profiles.clone();

        inspector.icon_scale_spin.connect_value_changed(move |spin| {
            if insp_scale.is_updating.get() {
                return;
            }
            let target = *insp_scale.current_target.borrow();
            let st = insp_scale.selected_state_idx.get();
            let val = spin.value() as u32;
            {
                let mut prof = prof_scale.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    mutate_target_appearance(page, target, st, |app| app.icon_scale = val);
                }
            }
            persist_scale();

            let prof = prof_scale.borrow();
            let act_opt = prof.current_page().and_then(|pg| match target {
                InspectorTarget::Key(k) => pg.keys.get(&k),
                InspectorTarget::Dial(d) => pg.dial_actions.get(&d),
                InspectorTarget::Touchscreen => pg.touchscreen_action.as_ref(),
            });
            if let Some(act) = act_opt {
                insp_scale.update_preview_only(act);
            }
            canvas_scale.render_profile_page(&prof);
            drop(prof);
            Self::sync_hardware_target(&devs_scale, *act_scale.borrow(), &hw_scale, &prof_scale.borrow(), target);
        });

        // 9. Position Buttons (Top, Center, Bottom)
        let connect_pos = |btn: &gtk::Button,
                           pos: TextVerticalAlign,
                           prof: Rc<RefCell<Profile>>,
                           target_ref: Rc<RefCell<InspectorTarget>>,
                           insp: Rc<PropertyInspector>,
                           persist: Rc<dyn Fn()>| {
            btn.connect_clicked(move |_| {
                let target = *target_ref.borrow();
                let st = insp.selected_state_idx.get();
                insp.selected_label_pos.set(pos);
                let mut snapshot: Option<KeyAppearance> = None;
                let mut changed_existing = false;
                {
                    let mut p = prof.borrow_mut();
                    if let Some(page) = p.current_page_mut() {
                        let existing = match target {
                            InspectorTarget::Key(k) => page.keys.get_mut(&k),
                            InspectorTarget::Dial(d) => page.dial_actions.get_mut(&d),
                            InspectorTarget::Touchscreen => page.touchscreen_action.as_mut(),
                        };
                        if let Some(act) = existing {
                            let apply = |app: &mut KeyAppearance| {
                                app.promote_legacy_title_to_slots();
                                app.vertical_align = pos;
                            };
                            if act.states.is_empty() {
                                act.states.push(act.appearance.clone());
                            }
                            let idx = st.min(act.states.len() - 1);
                            apply(&mut act.states[idx]);
                            if idx == act.current_state {
                                apply(&mut act.appearance);
                            }
                            snapshot = Some(act.states[idx].clone());
                            changed_existing = true;
                        }
                    }
                }
                if changed_existing {
                    persist();
                }
                let app_view = snapshot.unwrap_or_else(|| KeyAppearance {
                    vertical_align: pos,
                    ..Default::default()
                });
                insp.is_updating.set(true);
                insp.sync_label_controls(&app_view, true);
                insp.is_updating.set(false);
            });
        };

        connect_pos(&inspector.pos_top_btn, TextVerticalAlign::Top, profile.clone(), inspector.current_target.clone(), inspector.clone(), persist_profiles.clone());
        connect_pos(&inspector.pos_mid_btn, TextVerticalAlign::Center, profile.clone(), inspector.current_target.clone(), inspector.clone(), persist_profiles.clone());
        connect_pos(&inspector.pos_bot_btn, TextVerticalAlign::Bottom, profile.clone(), inspector.current_target.clone(), inspector.clone(), persist_profiles.clone());

        // 10. Multi-State Selector Radio Buttons (State 0 / State 1)
        let prof_state = profile.clone();
        let canvas_state = canvas.clone();
        let insp_state = inspector.clone();
        let hw_state = hardware_manager.clone();
        let devs_state = connected_devices.clone();
        let act_state = active_device_idx.clone();
        let persist_state = persist_profiles.clone();

        let handle_state_toggle = move |target_state: usize| {
            if insp_state.is_updating.get() {
                return;
            }
            let target = *insp_state.current_target.borrow();
            insp_state.selected_state_idx.set(target_state);

            {
                let mut prof = prof_state.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    let action = get_target_mut(page, target);
                    action.set_active_state(target_state);
                }
            }
            persist_state();

            let prof = prof_state.borrow();
            canvas_state.render_profile_page(&prof);
            if let Some(page) = prof.current_page() {
                let act = match target {
                    InspectorTarget::Key(k) => page.keys.get(&k),
                    InspectorTarget::Dial(d) => page.dial_actions.get(&d),
                    InspectorTarget::Touchscreen => page.touchscreen_action.as_ref(),
                };
                insp_state.set_key_action(act);
            }
            drop(prof);
            Self::sync_hardware(&devs_state, *act_state.borrow(), &hw_state, &prof_state.borrow());
        };

        let h0 = handle_state_toggle.clone();
        inspector.radio_state_0.connect_toggled(move |btn| {
            if btn.is_active() {
                h0(0);
            }
        });

        let h1 = handle_state_toggle;
        inspector.radio_state_1.connect_toggled(move |btn| {
            if btn.is_active() {
                h1(1);
            }
        });

        // App Dropdown Selection
        let prof_app_dd = profile.clone();
        let canvas_app_dd = canvas.clone();
        let insp_app_dd = inspector.clone();
        let hw_app = hardware_manager.clone();
        let devs_app = connected_devices.clone();
        let act_app = active_device_idx.clone();
        let pm_app_dd = plugin_manager.clone();
        let persist_app_dd = persist_profiles.clone();

        inspector.app_dropdown.connect_selected_notify(move |dd| {
            if insp_app_dd.is_updating.get() {
                return;
            }
            let sel_idx = dd.selected() as usize;
            let target = *insp_app_dd.current_target.borrow();

            // Guard: Only update if the target action is explicitly the built-in App Launcher action!
            {
                let prof = prof_app_dd.borrow();
                let current_act = get_target_ref(&prof, target);
                let is_builtin_app_launcher =
                    current_act.map_or(false, |a| a.action_id == "app_launcher.launch");
                if !is_builtin_app_launcher {
                    return;
                }
            }

            let apps = insp_app_dd.installed_apps.borrow();
            if let Some(app) = apps.get(sel_idx) {
                let app_name = app.name.clone();
                let app_icon = app.icon.clone();
                let resolved_icon = crate::ui::canvas::resolve_icon_path(&app_icon, 128);

                let settings_json = {
                    let mut prof = prof_app_dd.borrow_mut();
                    if let Some(page) = prof.current_page_mut() {
                        let action = get_target_mut(page, target);
                        action.parameters.insert("desktop_id".into(), app.desktop_id.clone());
                        action.parameters.insert("app_name".into(), app.name.clone());
                        action.parameters.insert("icon_name".into(), app.icon.clone());
                        if let Some(ref rip) = resolved_icon {
                            action.parameters.insert("icon_path".into(), rip.clone());
                        } else {
                            action.parameters.remove("icon_path");
                        }

                        // Update action.appearance to the chosen app's label and icon
                        let label_pos = match target {
                            InspectorTarget::Dial(_) => TextVerticalAlign::Center,
                            _ => TextVerticalAlign::Bottom,
                        };
                        action.appearance.set_slot_text(label_pos, app_name.clone(), false);
                        action.appearance.icon_path = resolved_icon.clone();

                        // Synchronize all states so active_appearance() immediately displays the app icon & label
                        for state in action.states.iter_mut() {
                            state.set_slot_text(label_pos, app_name.clone(), false);
                            state.icon_path = resolved_icon.clone();
                        }
                        if action.states.is_empty() {
                            action.states.push(action.appearance.clone());
                        }
                        action.merged_settings_json()
                    } else {
                        HashMap::new()
                    }
                };
                persist_app_dd();

                // Notify bridge if relevant
                let dkey = active_device_key_for(&devs_app, &act_app, prof_app_dd.borrow().device_kind);
                pm_app_dd.borrow().bridge.update_action_settings(
                    &scoped_bridge_slot(&dkey, &format_target_slot(target)),
                    settings_json,
                );

                insp_app_dd.is_updating.set(true);
                insp_app_dd.set_label_text(&app_name);
                insp_app_dd.is_updating.set(false);

                let prof = prof_app_dd.borrow();
                canvas_app_dd.render_profile_page(&prof);
                insp_app_dd.set_key_action(get_target_ref(&prof, target));
                drop(prof);
                Self::sync_hardware(&devs_app, *act_app.borrow(), &hw_app, &prof_app_dd.borrow());
            }
        });

        // App Arguments Entry Changed
        let prof_args = profile.clone();
        let insp_args = inspector.clone();
        let persist_args = persist_profiles.clone();
        inspector.args_entry.connect_changed(move |entry| {
            if insp_args.is_updating.get() {
                return;
            }
            let target = *insp_args.current_target.borrow();
            {
                let mut prof = prof_args.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    let action = get_target_mut(page, target);
                    action.parameters.insert("args".into(), entry.text().to_string());
                }
            }
            persist_args();
        });

        // Touch Strip Swipe Dropdown Selection (stored on Page so it NEVER overwrites an assigned plugin's action_id)
        let prof_swipe_dd = profile.clone();
        let insp_swipe_dd = inspector.clone();
        let persist_swipe_dd = persist_profiles.clone();
        inspector.swipe_dropdown.connect_selected_notify(move |dd| {
            if insp_swipe_dd.is_updating.get() {
                return;
            }
            let sel = dd.selected();
            let mode = match sel {
                1 => crate::models::TouchscreenSwipeMode::Disabled,
                2 => crate::models::TouchscreenSwipeMode::SendToAction,
                _ => crate::models::TouchscreenSwipeMode::SwitchPages,
            };
            {
                let mut prof = prof_swipe_dd.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    page.touchscreen_swipe_mode = Some(mode);
                    // Keep legacy system placeholder coherent when no Touch Strip plugin is installed
                    if !page.has_touch_strip_action() {
                        if let Some(ref mut act) = page.touchscreen_action {
                            if act.plugin_id == "system" {
                                act.action_id = if mode == crate::models::TouchscreenSwipeMode::Disabled {
                                    "disabled".into()
                                } else {
                                    "switch_pages".into()
                                };
                            }
                        }
                    }
                }
            }
            persist_swipe_dd();
        });

        // Delete (Clear Action) Button
        let prof_del_key = profile.clone();
        let profs_del_key = profiles.clone();
        let canvas_del_key = canvas.clone();
        let insp_del_key = inspector.clone();
        let hw_del = hardware_manager.clone();
        let devs_del = connected_devices.clone();
        let act_del = active_device_idx.clone();
        let pm_del_key = plugin_manager.clone();
        let nh_del_key = native_host.clone();
        let persist_del = persist_profiles.clone();

        inspector.delete_button.connect_clicked(move |_| {
            let target = *insp_del_key.current_target.borrow();
            // Protect a Folder's internal Back navigation key from accidental deletion
            let is_protected_back = {
                let prof = prof_del_key.borrow();
                get_target_ref(&prof, target)
                    .map(|a| a.action_id == "ballista.folder_back")
                    .unwrap_or(false)
            };
            if is_protected_back {
                return;
            }
            let dkey = active_device_key_for(&devs_del, &act_del, prof_del_key.borrow().device_kind);
            let slot = format_target_slot(target);
            let scoped_slot = scoped_bridge_slot(&dkey, &slot);
            nh_del_key.destroy_slot(&dkey, &slot);
            let stamp_prefix = format!("{scoped_slot}#s");
            BRIDGE_MEDIA_STAMPS.with(|m| {
                m.borrow_mut()
                    .retain(|k, _| k != &scoped_slot && !k.starts_with(&stamp_prefix));
            });
            let deleted_folder_id = {
                let pm = pm_del_key.borrow();
                let mut old_fid = None;
                if let Some(old_act) = get_target_ref(&prof_del_key.borrow(), target) {
                    if old_act.action_id == "ballista.multi_action" {
                        destroy_multi_action_virtual_slots(&dkey, &slot, old_act, &pm, &nh_del_key);
                    }
                    old_fid = action_folder_id(old_act);
                }
                pm.bridge.destroy_action(&scoped_slot);
                pm.clear_live_config_rows(&scoped_slot);
                clear_slot_transition(&scoped_slot);
                old_fid
            };
            let mut restored_dials_after_strip_delete = false;
            {
                let mut prof = prof_del_key.borrow_mut();
                if let Some(page) = prof.current_page_mut() {
                    match target {
                        InspectorTarget::Key(k) => { page.keys.remove(&k); },
                        InspectorTarget::Dial(d) => { page.dial_actions.remove(&d); },
                        InspectorTarget::Touchscreen => {
                            let was_strip = page.has_touch_strip_action();
                            if was_strip {
                                page.clear_touch_strip_action_preserving_wallpaper();
                                restored_dials_after_strip_delete = !page.dial_actions.is_empty();
                            } else {
                                page.touchscreen_action = None;
                            }
                        }
                    }
                }
                if let Some(ref fid) = deleted_folder_id {
                    prof.prune_folder_tree_if_unreferenced(fid);
                }
            }
            if target == InspectorTarget::Touchscreen {
                canvas_del_key.set_highlighted_dials(&[]);
            }
            if restored_dials_after_strip_delete {
                let prof_snap = prof_del_key.borrow().clone();
                let p_names: Vec<String> = profs_del_key
                    .borrow()
                    .iter()
                    .filter(|p| p.device_kind == prof_snap.device_kind)
                    .map(|p| p.name.clone())
                    .collect();
                let cur_b = WindowState::load_cached().brightness_for(&dkey);
                sync_device_runtime(
                    &dkey,
                    &prof_snap,
                    p_names,
                    cur_b,
                    &pm_del_key.borrow(),
                    &nh_del_key,
                );
            }
            persist_del();
            let prof = prof_del_key.borrow();
            canvas_del_key.render_profile_page(&prof);
            insp_del_key.set_key_action(get_target_ref(&prof, target));
            if target == InspectorTarget::Touchscreen {
                if let Some(pg) = prof.current_page() {
                    insp_del_key.sync_touchscreen_swipe_mode(pg.effective_touchscreen_swipe_mode());
                }
            }
            drop(prof);
            Self::sync_hardware(&devs_del, *act_del.borrow(), &hw_del, &prof_del_key.borrow());
        });

        // Cross-device Copy & Paste helpers for Keys and Dials (supports full folder trees & Multi-Actions)
        let copy_target_slot: Rc<dyn Fn(InspectorTarget) -> bool> = {
            let prof_cp = profile.clone();
            let nh_cp = native_host.clone();
            let pm_cp = plugin_manager.clone();
            let clip_cp = slot_clipboard.clone();
            let toast_cp = show_toast.clone();
            Rc::new(move |target: InspectorTarget| {
                let prof = prof_cp.borrow();
                let act = get_target_ref(&prof, target);
                if !can_copy_target(target, act) {
                    return false;
                }
                let act = act.unwrap();
                let caps = resolve_action_caps(&act.plugin_id, &act.action_id, &nh_cp, &pm_cp.borrow());
                let entry = prof.copy_slot_action(act, caps);
                let label = action_display_label(act);
                let is_folder = act.action_id == "ballista.folder";
                *clip_cp.borrow_mut() = Some(entry);
                if is_folder {
                    toast_cp(&format!("Copied folder \"{label}\""));
                } else {
                    toast_cp(&format!("Copied \"{label}\""));
                }
                true
            })
        };

        let paste_target_slot: Rc<dyn Fn(InspectorTarget) -> bool> = {
            let prof_ps = profile.clone();
            let canvas_ps = canvas.clone();
            let insp_ps = inspector.clone();
            let hw_ps = hardware_manager.clone();
            let devs_ps = connected_devices.clone();
            let act_ps = active_device_idx.clone();
            let pm_ps = plugin_manager.clone();
            let nh_ps = native_host.clone();
            let disp_ps = dispatch_native.clone();
            let persist_ps = persist_profiles.clone();
            let clip_ps = slot_clipboard.clone();
            let toast_ps = show_toast.clone();

            Rc::new(move |target: InspectorTarget| {
                let Some(entry) = clip_ps.borrow().clone() else {
                    return false;
                };

                let dev_kind = devs_ps
                    .borrow()
                    .get(*act_ps.borrow())
                    .map(|d| d.kind)
                    .unwrap_or_else(|| prof_ps.borrow().device_kind);

                let check = {
                    let prof = prof_ps.borrow();
                    if matches!(target, InspectorTarget::Dial(_))
                        && prof.current_page().is_some_and(|p| p.has_touch_strip_action())
                    {
                        Err("Dials are controlled by the active Touch Strip action")
                    } else {
                        can_paste_target(
                            target,
                            dev_kind,
                            get_target_ref(&prof, target),
                            Some(&entry),
                        )
                    }
                };
                if let Err(reason) = check {
                    toast_ps(reason);
                    return false;
                }

                // 1. Cleanly tear down any existing action currently occupying the destination slot
                let dkey = active_device_key_for(&devs_ps, &act_ps, dev_kind);
                let slot = format_target_slot(target);
                let scoped_slot = scoped_bridge_slot(&dkey, &slot);
                nh_ps.destroy_slot(&dkey, &slot);
                let stamp_prefix = format!("{scoped_slot}#s");
                BRIDGE_MEDIA_STAMPS.with(|m| {
                    m.borrow_mut()
                        .retain(|k, _| k != &scoped_slot && !k.starts_with(&stamp_prefix));
                });

                let (old_folder_id, old_was_gif) = {
                    let pm = pm_ps.borrow();
                    let prof = prof_ps.borrow();
                    let old_act = get_target_ref(&prof, target);
                    let mut old_fid = None;
                    let mut was_gif = false;
                    if let Some(old) = old_act {
                        if old.action_id == "ballista.multi_action" {
                            destroy_multi_action_virtual_slots(&dkey, &slot, old, &pm, &nh_ps);
                        }
                        old_fid = action_folder_id(old);
                        was_gif = old
                            .active_appearance()
                            .icon_path
                            .as_deref()
                            .map(crate::core::animation::GifAnimation::is_animated_media)
                            .unwrap_or(false);
                    }
                    pm.bridge.destroy_action(&scoped_slot);
                    pm.clear_live_config_rows(&scoped_slot);
                    clear_slot_transition(&scoped_slot);
                    (old_fid, was_gif)
                };

                // 2. Materialize cloned action (fresh UUID, fresh Multi-Action step IDs, deep-cloned folder tree)
                let mut masked_dial_indices: Vec<usize> = Vec::new();
                let pasted_clone = {
                    let mut prof = prof_ps.borrow_mut();
                    let mut pasted = prof.materialize_clipboard_action(&entry);
                    if let Some(page) = prof.current_page_mut() {
                        match target {
                            InspectorTarget::Key(k) => {
                                page.keys.insert(k, pasted.clone());
                            }
                            InspectorTarget::Dial(d) => {
                                page.dial_actions.insert(d, pasted.clone());
                            }
                            InspectorTarget::Touchscreen => {
                                if let Some(prev) = page.touchscreen_action.as_ref() {
                                    let prev_app = prev.active_appearance();
                                    if pasted.appearance.bg_color.is_none() {
                                        pasted.appearance.bg_color = prev_app.bg_color.clone();
                                    }
                                    if pasted.appearance.icon_path.is_none() {
                                        pasted.appearance.icon_path = prev_app.icon_path.clone();
                                    }
                                    if let Some(st) = pasted.states.first_mut() {
                                        st.bg_color = pasted.appearance.bg_color.clone();
                                        st.icon_path = pasted.appearance.icon_path.clone();
                                    }
                                }
                                masked_dial_indices = page.dial_actions.keys().copied().collect();
                                page.touchscreen_action = Some(pasted.clone());
                            }
                        }
                    }
                    if let Some(ref old_fid) = old_folder_id {
                        prof.prune_folder_tree_if_unreferenced(old_fid);
                    }
                    pasted
                };

                if target == InspectorTarget::Touchscreen && !masked_dial_indices.is_empty() {
                    let pm = pm_ps.borrow();
                    for d_idx in masked_dial_indices {
                        let d_slot = format!("dial_{d_idx}");
                        let d_scoped = scoped_bridge_slot(&dkey, &d_slot);
                        nh_ps.destroy_slot(&dkey, &d_slot);
                        pm.bridge.destroy_action(&d_scoped);
                        pm.clear_live_config_rows(&d_scoped);
                    }
                }

                // 3. Rebind live native or external plugin runtime on the destination device
                if nh_ps.is_native_plugin(&pasted_clone.plugin_id) {
                    let emitted = {
                        let prof = prof_ps.borrow();
                        prof.current_page()
                            .map(|pg| nh_ps.sync_page(&dkey, pg))
                            .unwrap_or_default()
                    };
                    for (s, cmds) in emitted {
                        let upd = nh_ps.get_slot_settings(&dkey, &s);
                        disp_ps(dkey.clone(), s, cmds, upd);
                    }
                    if pasted_clone.action_id == "ballista.multi_action" {
                        sync_multi_action_virtual_slots(&dkey, &slot, &pasted_clone, dev_kind, &pm_ps.borrow(), &nh_ps);
                    }
                } else if !pasted_clone.plugin_id.is_empty() && pasted_clone.plugin_id != "system" {
                    pm_ps.borrow().bridge.create_action_for_device(
                        &scoped_slot,
                        &pasted_clone.plugin_id,
                        &pasted_clone.action_id,
                        pasted_clone.merged_settings_json(),
                        crate::core::plugin_bridge::CreateActionDeviceInfo::from_kind(dev_kind),
                    );
                }

                // 4. Select destination slot, refresh UI, persist profiles.json, and push to hardware
                insp_ps.set_target(target);
                match target {
                    InspectorTarget::Key(k) => canvas_ps.select_key(k),
                    InspectorTarget::Dial(d) => canvas_ps.select_dial_and_touch(d),
                    InspectorTarget::Touchscreen => canvas_ps.select_touchscreen_panoramic(),
                }
                let prof = prof_ps.borrow();
                canvas_ps.render_profile_page(&prof);
                insp_ps.set_key_action(get_target_ref(&prof, target));
                drop(prof);
                persist_ps();
                if old_was_gif {
                    Self::sync_hardware(&devs_ps, *act_ps.borrow(), &hw_ps, &prof_ps.borrow());
                } else {
                    Self::sync_hardware_target(
                        &devs_ps,
                        *act_ps.borrow(),
                        &hw_ps,
                        &prof_ps.borrow(),
                        target,
                    );
                }

                let label = action_display_label(&pasted_clone);
                if pasted_clone.action_id == "ballista.folder" {
                    toast_ps(&format!("Pasted folder \"{label}\""));
                } else {
                    toast_ps(&format!("Pasted \"{label}\""));
                }
                true
            })
        };

        // Wire Right-Click Context Menu on Canvas Keys, Touch Strip Segments, and Rotary Dials
        {
            let prof_ctx = profile.clone();
            let canvas_ctx = canvas.clone();
            let insp_ctx = inspector.clone();
            let devs_ctx = connected_devices.clone();
            let act_ctx = active_device_idx.clone();
            let clip_ctx = slot_clipboard.clone();

            let copy_ctx = copy_target_slot.clone();
            let paste_ctx = paste_target_slot.clone();
            let insp_ctx_cmd = inspector.clone();

            let prof_ctx_cmd = profile.clone();
            canvas.set_slot_context_callbacks(
                move |raw_target| {
                    let target = if matches!(raw_target, InspectorTarget::Dial(_))
                        && prof_ctx
                            .borrow()
                            .current_page()
                            .is_some_and(|p| p.has_touch_strip_action())
                    {
                        InspectorTarget::Touchscreen
                    } else {
                        raw_target
                    };
                    // Highlight & inspect the right-clicked slot cleanly so context target is unmistakable
                    let prev_target = *insp_ctx.current_target.borrow();
                    canvas_ctx.container.grab_focus();
                    if prev_target != target {
                        insp_ctx.set_target(target);
                        match target {
                            InspectorTarget::Key(k) => canvas_ctx.select_key(k),
                            InspectorTarget::Dial(d) => canvas_ctx.select_dial_and_touch(d),
                            InspectorTarget::Touchscreen => canvas_ctx.select_touchscreen_panoramic(),
                        }
                    }

                    let dev_kind = devs_ctx
                        .borrow()
                        .get(*act_ctx.borrow())
                        .map(|d| d.kind)
                        .unwrap_or_else(|| prof_ctx.borrow().device_kind);
                    let prof = prof_ctx.borrow();
                    let dest_act = get_target_ref(&prof, target);
                    if prev_target != target {
                        insp_ctx.set_key_action(dest_act);
                        if target == InspectorTarget::Touchscreen {
                            if let Some(pg) = prof.current_page() {
                                insp_ctx.sync_touchscreen_swipe_mode(pg.effective_touchscreen_swipe_mode());
                            }
                        }
                    }

                    let clip_b = clip_ctx.borrow();
                    let paste_check =
                        can_paste_target(target, dev_kind, dest_act, clip_b.as_ref());
                    let paste_label = match clip_b.as_ref() {
                        Some(entry) => {
                            format!("Paste \"{}\"", action_display_label(&entry.action))
                        }
                        None => "Paste".to_string(),
                    };
                    let paste_tooltip = match (&paste_check, clip_b.as_ref()) {
                        (Err(reason), Some(_)) => Some((*reason).to_string()),
                        _ => None,
                    };

                    SlotContextMenuInfo {
                        can_copy: can_copy_target(target, dest_act),
                        can_paste: paste_check.is_ok(),
                        paste_label,
                        paste_tooltip,
                        can_delete: can_keyboard_delete_target(target, dest_act),
                    }
                },
                move |raw_target, cmd| {
                    let target = if matches!(raw_target, InspectorTarget::Dial(_))
                        && prof_ctx_cmd
                            .borrow()
                            .current_page()
                            .is_some_and(|p| p.has_touch_strip_action())
                    {
                        InspectorTarget::Touchscreen
                    } else {
                        raw_target
                    };
                    match cmd {
                        SlotContextCommand::Copy => {
                            copy_ctx(target);
                        }
                        SlotContextCommand::Paste => {
                            paste_ctx(target);
                        }
                        SlotContextCommand::Delete => {
                            insp_ctx_cmd.set_target(target);
                            if insp_ctx_cmd.delete_button.is_sensitive() {
                                insp_ctx_cmd.delete_button.emit_clicked();
                            }
                        }
                    }
                },
            );
        }

        // Keyboard Shortcuts: Ctrl+C Copy, Ctrl+V Paste, and Delete / BackSpace for the highlighted Key or Dial
        // (safely ignored whenever any text entry / spinbox / search field has keyboard focus)
        {
            let key_ctrl = gtk::EventControllerKey::new();
            let win_kb = window.clone();
            let insp_kb = inspector.clone();
            let prof_kb = profile.clone();
            let copy_kb = copy_target_slot.clone();
            let paste_kb = paste_target_slot.clone();
            key_ctrl.connect_key_pressed(move |_ctrl, keyval, _keycode, state| {
                if is_text_input_focused(&win_kb) {
                    return glib::Propagation::Proceed;
                }
                let target = *insp_kb.current_target.borrow();
                if is_copy_shortcut(keyval, state) {
                    if copy_kb(target) {
                        return glib::Propagation::Stop;
                    }
                    return glib::Propagation::Proceed;
                }
                if is_paste_shortcut(keyval, state) {
                    if paste_kb(target) {
                        return glib::Propagation::Stop;
                    }
                    return glib::Propagation::Proceed;
                }
                if !is_delete_shortcut(keyval, state) {
                    return glib::Propagation::Proceed;
                }
                let eligible = {
                    let prof = prof_kb.borrow();
                    can_keyboard_delete_target(target, get_target_ref(&prof, target))
                };
                if eligible && insp_kb.delete_button.is_sensitive() {
                    insp_kb.delete_button.emit_clicked();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            window.add_controller(key_ctrl);
        }

        // Page Rearrange Keyboard Controls:
        // - Hold Shift while hovering the page pill to wake up gentle jiggle + Shift+Drag; releasing Shift closes it.
        // - Press Escape to exit persistent Rearrange Pages mode.
        {
            let rearrange_key_ctrl = gtk::EventControllerKey::new();
            rearrange_key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);

            let win_rk = window.clone();
            let canvas_rk = canvas.clone();
            rearrange_key_ctrl.connect_key_pressed(move |_ctrl, keyval, _keycode, _state| {
                if keyval == gtk::gdk::Key::Escape
                    && !is_text_input_focused(&win_rk)
                    && canvas_rk.is_page_rearrange_mode()
                {
                    canvas_rk.set_page_rearrange_mode(false);
                    return glib::Propagation::Stop;
                }
                if matches!(keyval, gtk::gdk::Key::Shift_L | gtk::gdk::Key::Shift_R)
                    && !is_text_input_focused(&win_rk)
                {
                    canvas_rk.set_page_shift_held(true);
                }
                glib::Propagation::Proceed
            });

            let canvas_rk_rel = canvas.clone();
            rearrange_key_ctrl.connect_key_released(move |_ctrl, keyval, _keycode, _state| {
                if matches!(keyval, gtk::gdk::Key::Shift_L | gtk::gdk::Key::Shift_R) {
                    canvas_rk_rel.set_page_shift_held(false);
                }
            });

            window.add_controller(rearrange_key_ctrl);

            // Prevent stuck Shift state if the user Alt-Tabs away while holding Shift
            let canvas_focus = canvas.clone();
            window.connect_is_active_notify(move |win| {
                if !win.is_active() {
                    canvas_focus.set_page_shift_held(false);
                }
            });
        }

        // Populate Dynamic Sidebar using unified helper
        refresh_sidebar();

        // Wire Drag and Drop from Sidebar onto Canvas Keys, Dials, and Touchscreen
        let assign_drop = assign_action.clone();
        canvas.set_action_dropped_callback(move |target, sel| {
            assign_drop(target, sel, true);
        });

        // Wire Canvas Drag-and-Drop Move / Swap between Buttons & Dials
        {
            let prof_mv = profile.clone();
            let canvas_mv = canvas.clone();
            let insp_mv = inspector.clone();
            let hw_mv = hardware_manager.clone();
            let devs_mv = connected_devices.clone();
            let act_mv = active_device_idx.clone();
            let pm_mv = plugin_manager.clone();
            let nh_mv = native_host.clone();
            let disp_mv = dispatch_native.clone();
            let persist_mv = persist_profiles.clone();

            canvas.set_slot_moved_callback(move |from, to| {
                if from == to
                    || matches!(from, InspectorTarget::Touchscreen)
                    || matches!(to, InspectorTarget::Touchscreen)
                {
                    return;
                }

                let from_slot = format_target_slot(from);
                let to_slot = format_target_slot(to);

                let from_surface = match from {
                    InspectorTarget::Key(_) => crate::native_sdk::SlotSurface::Key,
                    InspectorTarget::Dial(_) => crate::native_sdk::SlotSurface::Dial,
                    InspectorTarget::Touchscreen => crate::native_sdk::SlotSurface::Touchscreen,
                };
                let to_surface = match to {
                    InspectorTarget::Key(_) => crate::native_sdk::SlotSurface::Key,
                    InspectorTarget::Dial(_) => crate::native_sdk::SlotSurface::Dial,
                    InspectorTarget::Touchscreen => crate::native_sdk::SlotSurface::Touchscreen,
                };

                // 1. Mutate profile page cleanly (Move if destination empty, Swap if occupied) with TargetCaps check
                let (moved_to_action, swapped_from_action) = {
                    let mut prof = prof_mv.borrow_mut();
                    let Some(page) = prof.current_page_mut() else {
                        return;
                    };
                    let src_caps = match from {
                        InspectorTarget::Key(k) => page.keys.get(&k),
                        InspectorTarget::Dial(d) => page.dial_actions.get(&d),
                        InspectorTarget::Touchscreen => None,
                    }
                    .map(|a| nh_mv.action_caps(&a.plugin_id, &a.action_id));
                    if let Some(sc) = src_caps {
                        if !sc.supports(to_surface) {
                            return;
                        }
                    } else {
                        return;
                    }
                    let dst_caps = match to {
                        InspectorTarget::Key(k) => page.keys.get(&k),
                        InspectorTarget::Dial(d) => page.dial_actions.get(&d),
                        InspectorTarget::Touchscreen => None,
                    }
                    .map(|a| nh_mv.action_caps(&a.plugin_id, &a.action_id));
                    if let Some(dc) = dst_caps {
                        if !dc.supports(from_surface) {
                            return;
                        }
                    }

                    let src_act = match from {
                        InspectorTarget::Key(k) => page.keys.remove(&k),
                        InspectorTarget::Dial(d) => page.dial_actions.remove(&d),
                        InspectorTarget::Touchscreen => None,
                    };
                    let Some(src_act) = src_act else {
                        return;
                    };
                    let dst_act = match to {
                        InspectorTarget::Key(k) => page.keys.remove(&k),
                        InspectorTarget::Dial(d) => page.dial_actions.remove(&d),
                        InspectorTarget::Touchscreen => None,
                    };

                    let moved_clone = src_act.clone();
                    match to {
                        InspectorTarget::Key(k) => {
                            page.keys.insert(k, src_act);
                        }
                        InspectorTarget::Dial(d) => {
                            page.dial_actions.insert(d, src_act);
                        }
                        InspectorTarget::Touchscreen => {}
                    }

                    let swapped_clone = dst_act.clone();
                    if let Some(swapped) = dst_act {
                        match from {
                            InspectorTarget::Key(k) => {
                                page.keys.insert(k, swapped);
                            }
                            InspectorTarget::Dial(d) => {
                                page.dial_actions.insert(d, swapped);
                            }
                            InspectorTarget::Touchscreen => {}
                        }
                    }
                    (moved_clone, swapped_clone)
                };

                // 2. Granular runtime teardown ONLY on the 2 affected slots (zero disruption to other keys or decks!)
                let dkey = active_device_key_for(&devs_mv, &act_mv, prof_mv.borrow().device_kind);
                let from_scoped = scoped_bridge_slot(&dkey, &from_slot);
                let to_scoped = scoped_bridge_slot(&dkey, &to_slot);
                nh_mv.destroy_slot(&dkey, &from_slot);
                nh_mv.destroy_slot(&dkey, &to_slot);
                {
                    let pm = pm_mv.borrow();
                    if moved_to_action.action_id == "ballista.multi_action" {
                        destroy_multi_action_virtual_slots(&dkey, &from_slot, &moved_to_action, &pm, &nh_mv);
                    }
                    if let Some(ref swapped) = swapped_from_action {
                        if swapped.action_id == "ballista.multi_action" {
                            destroy_multi_action_virtual_slots(&dkey, &to_slot, swapped, &pm, &nh_mv);
                        }
                    }
                    pm.bridge.destroy_action(&from_scoped);
                    pm.clear_live_config_rows(&from_scoped);
                    clear_slot_transition(&from_scoped);
                    pm.bridge.destroy_action(&to_scoped);
                    pm.clear_live_config_rows(&to_scoped);
                    clear_slot_transition(&to_scoped);
                }

                // 3. Rebind native plugin slots (diff-based) + external StreamController slots if applicable
                let emitted = {
                    let prof = prof_mv.borrow();
                    prof.current_page()
                        .map(|pg| nh_mv.sync_page(&dkey, pg))
                        .unwrap_or_default()
                };
                for (s, cmds) in emitted {
                    let upd = nh_mv.get_slot_settings(&dkey, &s);
                    disp_mv(dkey.clone(), s, cmds, upd);
                }

                let move_dev_kind = prof_mv.borrow().device_kind;
                let rebind_external = |slot: &str, act: &KeyAction| {
                    if act.action_id == "ballista.multi_action" {
                        sync_multi_action_virtual_slots(&dkey, slot, act, move_dev_kind, &pm_mv.borrow(), &nh_mv);
                    } else if !act.plugin_id.is_empty()
                        && act.plugin_id != "system"
                        && !nh_mv.is_native_plugin(&act.plugin_id)
                    {
                        pm_mv.borrow().bridge.create_action_for_device(
                            &scoped_bridge_slot(&dkey, slot),
                            &act.plugin_id,
                            &act.action_id,
                            act.merged_settings_json(),
                            crate::core::plugin_bridge::CreateActionDeviceInfo::from_kind(move_dev_kind),
                        );
                    }
                };
                rebind_external(&to_slot, &moved_to_action);
                if let Some(ref swapped) = swapped_from_action {
                    rebind_external(&from_slot, swapped);
                }

                // 4. Follow selection to the destination slot, refresh UI, persist, and sync hardware
                insp_mv.set_target(to);
                match to {
                    InspectorTarget::Key(k) => canvas_mv.select_key(k),
                    InspectorTarget::Dial(d) => canvas_mv.select_dial_and_touch(d),
                    InspectorTarget::Touchscreen => canvas_mv.select_touchscreen_panoramic(),
                }

                let prof = prof_mv.borrow();
                canvas_mv.render_profile_page(&prof);
                insp_mv.set_key_action(get_target_ref(&prof, to));
                drop(prof);
                persist_mv();
                Self::sync_hardware(&devs_mv, *act_mv.borrow(), &hw_mv, &prof_mv.borrow());
            });
        }

        Self {
            window,
            header,
            canvas,
            inspector,
            sidebar,
            dock_manager,
            profile,
            profiles,
            active_profile_id,
            plugin_manager,
            native_host,
            hardware_manager,
            connected_devices,
            active_device_idx,
            tray,
            power_monitor: power_monitor_cell,
            focus_monitor: focus_monitor_cell,
        }
    }

    pub fn show_and_present(&self) {
        self.window.set_visible(true);
        self.window.present();
    }

    /// Syncs active profile page to physical hardware keys
    pub fn sync_hardware(
        devices: &Rc<RefCell<Vec<ConnectedDevice>>>,
        active_idx: usize,
        hw: &Rc<RefCell<HardwareManager>>,
        profile: &Profile,
    ) {
        let devs = devices.borrow();
        if let Some(dev) = devs.get(active_idx) {
            hw.borrow()
                .sync_hardware_page(&dev.dev_path, &dev.stable_key(), dev.kind, profile);
        }
    }

    /// Syncs a single edited Key or Dial slot directly to hardware (falling back to full page sync
    /// only for Touchscreen wallpaper edits or animated `.gif` key icons).
    pub fn sync_hardware_target(
        devices: &Rc<RefCell<Vec<ConnectedDevice>>>,
        active_idx: usize,
        hw: &Rc<RefCell<HardwareManager>>,
        profile: &Profile,
        target: InspectorTarget,
    ) {
        let devs = devices.borrow();
        if let Some(dev) = devs.get(active_idx) {
            match target {
                InspectorTarget::Touchscreen => {
                    hw.borrow().sync_hardware_page(&dev.dev_path, &dev.stable_key(), dev.kind, profile);
                }
                InspectorTarget::Key(k) => {
                    let is_gif = profile
                        .current_page()
                        .and_then(|p| p.keys.get(&k))
                        .and_then(|a| a.active_appearance().icon_path.as_deref())
                        .map(crate::core::animation::GifAnimation::is_animated_media)
                        .unwrap_or(false);
                    if is_gif {
                        hw.borrow().sync_hardware_page(&dev.dev_path, &dev.stable_key(), dev.kind, profile);
                    } else {
                        hw.borrow().sync_single_slot(
                            &dev.dev_path,
                            &dev.stable_key(),
                            dev.kind,
                            profile,
                            &format!("key_{k}"),
                        );
                    }
                }
                InspectorTarget::Dial(d) => {
                    hw.borrow().sync_single_slot(
                        &dev.dev_path,
                        &dev.stable_key(),
                        dev.kind,
                        profile,
                        &format!("dial_{d}"),
                    );
                }
            }
        }
    }

    /// Binds click events for key buttons, touchscreen segments, and dials
    pub fn bind_canvas_events(
        canvas: &Rc<Canvas>,
        inspector: &Rc<PropertyInspector>,
        profile: &Rc<RefCell<Profile>>,
        plugin_manager: &Rc<RefCell<PluginManager>>,
        native_host: &NativePluginHost,
        dispatch_native: &NativeCommandDispatcher,
        devices: &Rc<RefCell<Vec<ConnectedDevice>>>,
        active_device_idx: &Rc<RefCell<usize>>,
        hw: &Rc<RefCell<HardwareManager>>,
    ) {
        let keys = canvas.key_buttons.borrow();
        for (idx, btn) in keys.iter().enumerate() {
            let can_ref = canvas.clone();
            let insp_ref = inspector.clone();
            let prof_ref = profile.clone();
            let devs_ref = devices.clone();
            let act_dev_ref = active_device_idx.clone();
            let hw_ref = hw.clone();
            let pm_can = plugin_manager.clone();
            let nh_can = native_host.clone();
            let disp_can = dispatch_native.clone();

            // Dedicated GestureClick (Capture phase):
            // - Single-click selects the key cleanly for editing without accidentally firing actions
            // - Double-click fires the key action with a tactile press-in / spring-back animation
            let key_click = gtk::GestureClick::new();
            key_click.set_button(1);
            key_click.set_propagation_phase(gtk::PropagationPhase::Capture);
            key_click.connect_pressed(move |_gesture, n_press, _x, _y| {
                let prev_target = *insp_ref.current_target.borrow();
                let new_target = InspectorTarget::Key(idx);
                if prev_target == new_target && n_press == 1 {
                    return;
                }
                can_ref.container.grab_focus();
                can_ref.select_key(idx);
                insp_ref.set_target(new_target);

                let mut toggled = false;
                if n_press == 2 {
                    // Double-click triggers the action + plays tactile push-in / spring-back animation
                    can_ref.pulse_key_press(idx, 135);

                    let dkey = active_device_key_for(&devs_ref, &act_dev_ref, prof_ref.borrow().device_kind);
                    let slot_str = format!("key_{idx}");
                    if nh_can.has_slot(&dkey, &slot_str) {
                        let (cmds, updated) = nh_can.handle_key_event(&dkey, &slot_str, true);
                        disp_can(dkey.clone(), slot_str.clone(), cmds, updated);
                        let nh_up = nh_can.clone();
                        let disp_up = disp_can.clone();
                        let dkey_up = dkey.clone();
                        glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
                            let (c2, u2) = nh_up.handle_key_event(&dkey_up, &slot_str, false);
                            disp_up(dkey_up, slot_str, c2, u2);
                        });
                        return;
                    }

                    let mut is_plugin_action = false;
                    {
                        let mut prof = prof_ref.borrow_mut();
                        if let Some(page) = prof.current_page_mut() {
                            if let Some(act) = page.keys.get_mut(&idx) {
                                if !act.plugin_id.is_empty() && act.plugin_id != "system" {
                                    is_plugin_action = true;
                                } else {
                                    if act.states.len() > 1 {
                                        act.toggle_state();
                                        toggled = true;
                                    }
                                    if act.action_id == "app_launcher.launch" {
                                        if let Some(did) = act.parameters.get("desktop_id") {
                                            let _ = pm_can.borrow().launch_app_desktop(did);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if is_plugin_action {
                        let scoped = scoped_bridge_slot(&dkey, &slot_str);
                        pm_can.borrow().bridge.send_key_event(&scoped, true);
                        let pm_up = pm_can.clone();
                        glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
                            pm_up.borrow().bridge.send_key_event(&scoped, false);
                        });
                    }
                }

                let prof = prof_ref.borrow();
                if toggled {
                    can_ref.render_profile_page(&prof);
                    Self::sync_hardware(&devs_ref, *act_dev_ref.borrow(), &hw_ref, &prof);
                }
                if prev_target != new_target || toggled {
                    if let Some(page) = prof.current_page() {
                        let act = page.keys.get(&idx);
                        insp_ref.set_key_action(act);
                        if let Some(a) = act.filter(|a| !a.active_appearance().custom_icon_override) {
                            if let Some(sid) = active_multi_icon_step_id(a) {
                                let dkey = active_device_key_for(&devs_ref, &act_dev_ref, prof.device_kind);
                                let vslot = MultiActionStep::virtual_bridge_slot(&dkey, &format!("key_{idx}"), &sid);
                                let cached = MULTI_VIRTUAL_VISUALS
                                    .with(|m| m.borrow().get(&vslot).and_then(|v| v.live_frame.clone()));
                                if let Some((rgba, w, h)) = cached {
                                    if w > 0 && h > 0 && rgba.len() == (w as usize) * (h as usize) * 4 {
                                        use gtk::prelude::Cast;
                                        let bytes = glib::Bytes::from(&rgba[..]);
                                        let tex: gtk::gdk::Texture = gtk::gdk::MemoryTexture::new(
                                            w as i32,
                                            h as i32,
                                            gtk::gdk::MemoryFormat::R8g8b8a8,
                                            &bytes,
                                            (w * 4) as usize,
                                        )
                                        .upcast();
                                        insp_ref.update_live_preview_texture(&tex);
                                    }
                                }
                            }
                        }
                    }
                }
            });
            btn.add_controller(key_click);
        }

        // Rotary Dials Click:
        // When a panoramic Touch Strip action owns the strip (Option A), clicking a dial selects
        // the Touch Strip action itself; otherwise selects that individual Dial & Card.
        let can_dial = canvas.clone();
        let insp_dial = inspector.clone();
        let prof_dial = profile.clone();
        canvas.set_dial_click_callback(move |dial_idx| {
            can_dial.container.grab_focus();
            let prof = prof_dial.borrow();
            if let Some(page) = prof.current_page() {
                if page.has_touch_strip_action() {
                    can_dial.select_touchscreen_panoramic();
                    insp_dial.set_target(InspectorTarget::Touchscreen);
                    insp_dial.set_key_action(page.touchscreen_action.as_ref());
                    insp_dial.sync_touchscreen_swipe_mode(page.effective_touchscreen_swipe_mode());
                } else {
                    can_dial.select_dial_and_touch(dial_idx);
                    insp_dial.set_target(InspectorTarget::Dial(dial_idx));
                    insp_dial.set_key_action(page.dial_actions.get(&dial_idx));
                }
            }
        });

        // Rotary Dials Double-Click: tactile circular press pulse + native or bridge press/release
        let can_dial_press = canvas.clone();
        let pm_dial_press = plugin_manager.clone();
        let nh_dial_press = native_host.clone();
        let disp_dial_press = dispatch_native.clone();
        let devs_dial_press = devices.clone();
        let act_dial_press = active_device_idx.clone();
        let prof_dial_press = profile.clone();
        canvas.set_dial_press_callback(move |dial_idx| {
            can_dial_press.pulse_dial_press(dial_idx, 135);
            let prof_b = prof_dial_press.borrow();
            let dkey = active_device_key_for(&devs_dial_press, &act_dial_press, prof_b.device_kind);
            let has_touch_strip = prof_b
                .current_page()
                .is_some_and(|p| p.has_touch_strip_action());
            drop(prof_b);
            if has_touch_strip {
                if nh_dial_press.has_slot(&dkey, "touchscreen") {
                    let (cmds, updated) =
                        nh_dial_press.handle_touch_strip_dial_press(&dkey, dial_idx, true);
                    disp_dial_press(dkey.clone(), "touchscreen".into(), cmds, updated);
                    let nh_up = nh_dial_press.clone();
                    let disp_up = disp_dial_press.clone();
                    let dkey_up = dkey.clone();
                    glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
                        let (c2, u2) = nh_up.handle_touch_strip_dial_press(&dkey_up, dial_idx, false);
                        disp_up(dkey_up, "touchscreen".into(), c2, u2);
                    });
                } else {
                    let scoped = scoped_bridge_slot(&dkey, "touchscreen");
                    pm_dial_press.borrow().bridge.send_touch_strip_event(
                        &scoped,
                        "dial_press",
                        Some(dial_idx),
                        Some(0),
                        None,
                        None,
                        None,
                        None,
                        None,
                    );
                    let pm_up = pm_dial_press.clone();
                    glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
                        pm_up.borrow().bridge.send_touch_strip_event(
                            &scoped,
                            "dial_release",
                            Some(dial_idx),
                            Some(0),
                            None,
                            None,
                            None,
                            None,
                            None,
                        );
                    });
                }
                return;
            }
            let slot_str = format!("dial_{dial_idx}");
            if nh_dial_press.has_slot(&dkey, &slot_str) {
                let (cmds, updated) = nh_dial_press.handle_dial_press(&dkey, &slot_str, true);
                disp_dial_press(dkey.clone(), slot_str.clone(), cmds, updated);
                let nh_up = nh_dial_press.clone();
                let disp_up = disp_dial_press.clone();
                let dkey_up = dkey.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
                    let (c2, u2) = nh_up.handle_dial_press(&dkey_up, &slot_str, false);
                    disp_up(dkey_up, slot_str, c2, u2);
                });
            } else {
                let scoped = scoped_bridge_slot(&dkey, &slot_str);
                pm_dial_press.borrow().bridge.send_dial_event(&scoped, "press", 0);
                let pm_up = pm_dial_press.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
                    pm_up.borrow().bridge.send_dial_event(&scoped, "release", 0);
                });
            }
        });

        // Touchscreen Capsule Click:
        // "when the touchscreen is clicks, no matter where, the whole screen is selected as one whole button"
        let can_capsule = canvas.clone();
        let insp_capsule = inspector.clone();
        let prof_capsule = profile.clone();
        canvas.set_touch_capsule_click_callback(move || {
            can_capsule.container.grab_focus();
            can_capsule.select_touchscreen_panoramic();
            insp_capsule.set_target(InspectorTarget::Touchscreen);
            let prof = prof_capsule.borrow();
            if let Some(page) = prof.current_page() {
                insp_capsule.set_key_action(page.touchscreen_action.as_ref());
                insp_capsule.sync_touchscreen_swipe_mode(page.effective_touchscreen_swipe_mode());
            }
        });

        // Touchscreen Capsule Double-Click: software Touch Tap for testing Touch Strip actions in GUI
        let pm_strip_tap = plugin_manager.clone();
        let nh_strip_tap = native_host.clone();
        let disp_strip_tap = dispatch_native.clone();
        let devs_strip_tap = devices.clone();
        let act_strip_tap = active_device_idx.clone();
        let prof_strip_tap = profile.clone();
        canvas.set_touch_strip_tap_callback(move |norm_x, norm_y| {
            let prof_b = prof_strip_tap.borrow();
            if !prof_b
                .current_page()
                .is_some_and(|p| p.has_touch_strip_action())
            {
                return;
            }
            let kind = prof_b.device_kind;
            let dkey = active_device_key_for(&devs_strip_tap, &act_strip_tap, kind);
            drop(prof_b);
            let (tw, th) = kind.touchscreen_size().unwrap_or((800, 100));
            let px = (norm_x * tw as f64).round().clamp(0.0, tw.saturating_sub(1) as f64) as u16;
            let py = (norm_y * th as f64).round().clamp(0.0, th.saturating_sub(1) as f64) as u16;
            let dial_slot = ((px / 200) as usize).min(kind.dial_count().saturating_sub(1));
            if nh_strip_tap.has_slot(&dkey, "touchscreen") {
                let (cmds, updated) =
                    nh_strip_tap.handle_touch_tap(&dkey, "touchscreen", norm_x, norm_y);
                disp_strip_tap(dkey, "touchscreen".into(), cmds, updated);
            } else {
                pm_strip_tap.borrow().bridge.send_touch_strip_event(
                    &scoped_bridge_slot(&dkey, "touchscreen"),
                    "tap",
                    Some(dial_slot),
                    None,
                    Some(px),
                    Some(py),
                    Some(norm_x),
                    Some(norm_y),
                    Some(false),
                );
            }
        });

        if let Some(ref touch_overlay) = *canvas.touch_overlay.borrow() {
            let swipe_gesture = gtk::GestureSwipe::new();
            let prof_swipe = profile.clone();
            let can_swipe = canvas.clone();
            let insp_swipe = inspector.clone();
            let pm_swipe = plugin_manager.clone();
            let nh_swipe = native_host.clone();
            let disp_swipe = dispatch_native.clone();
            let hw_swipe = hw.clone();
            let devs_swipe = devices.clone();
            let act_swipe = active_device_idx.clone();
            swipe_gesture.connect_swipe(move |_g, vx, _vy| {
                let is_right = if vx > 50.0 {
                    true
                } else if vx < -50.0 {
                    false
                } else {
                    return;
                };
                let (is_folder_exit, swipe_mode, has_touch_strip, dev_kind) = {
                    let p = prof_swipe.borrow();
                    let pg = p.current_page();
                    (
                        p.is_current_folder_swipe_exit(),
                        pg.map(|g| g.effective_touchscreen_swipe_mode())
                            .unwrap_or(crate::models::TouchscreenSwipeMode::SwitchPages),
                        pg.is_some_and(|g| g.has_touch_strip_action()),
                        p.device_kind,
                    )
                };
                if !is_folder_exit
                    && swipe_mode == crate::models::TouchscreenSwipeMode::SendToAction
                    && has_touch_strip
                {
                    let dkey = active_device_key_for(&devs_swipe, &act_swipe, dev_kind);
                    if nh_swipe.has_slot(&dkey, "touchscreen") {
                        let (cmds, updated) = nh_swipe.handle_touch_strip_swipe(&dkey, is_right);
                        disp_swipe(dkey, "touchscreen".into(), cmds, updated);
                    } else {
                        pm_swipe.borrow().bridge.send_touch_strip_event(
                            &scoped_bridge_slot(&dkey, "touchscreen"),
                            if is_right { "swipe_right" } else { "swipe_left" },
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                        );
                    }
                    return;
                }
                let is_swipe_active = is_folder_exit
                    || swipe_mode == crate::models::TouchscreenSwipeMode::SwitchPages;
                if !is_swipe_active {
                    return;
                }

                let mut p = prof_swipe.borrow_mut();
                if !p.handle_touch_swipe(is_right) {
                    return;
                }
                let p_imm = p.clone();
                drop(p);
                let dkey = active_device_key_for(&devs_swipe, &act_swipe, p_imm.device_kind);
                let cur_b = WindowState::load_cached().brightness_for(&dkey);
                sync_device_runtime(
                    &dkey,
                    &p_imm,
                    vec![p_imm.name.clone()],
                    cur_b,
                    &pm_swipe.borrow(),
                    &nh_swipe,
                );
                can_swipe.render_profile_page(&p_imm);
                let cur_target = *insp_swipe.current_target.borrow();
                insp_swipe.set_key_action(get_target_ref(&p_imm, cur_target));
                insp_swipe.sync_page_header(&p_imm);
                Self::sync_hardware(&devs_swipe, *act_swipe.borrow(), &hw_swipe, &p_imm);
            });
            touch_overlay.add_controller(swipe_gesture);
        }

        let pm_rot = plugin_manager.clone();
        let nh_rot = native_host.clone();
        let disp_rot = dispatch_native.clone();
        let devs_rot = devices.clone();
        let act_rot = active_device_idx.clone();
        let prof_rot = profile.clone();
        canvas.set_dial_rotate_callback(move |dial_idx, delta| {
            tracing::info!("Software Dial Rotate: dial {}, delta {}", dial_idx, delta);
            let prof_b = prof_rot.borrow();
            let dkey = active_device_key_for(&devs_rot, &act_rot, prof_b.device_kind);
            let has_touch_strip = prof_b
                .current_page()
                .is_some_and(|p| p.has_touch_strip_action());
            drop(prof_b);
            if has_touch_strip {
                if nh_rot.has_slot(&dkey, "touchscreen") {
                    let (cmds, updated) =
                        nh_rot.handle_touch_strip_dial_rotate(&dkey, dial_idx, delta);
                    disp_rot(dkey, "touchscreen".into(), cmds, updated);
                } else {
                    pm_rot.borrow().bridge.send_touch_strip_event(
                        &scoped_bridge_slot(&dkey, "touchscreen"),
                        "dial_turn",
                        Some(dial_idx),
                        Some(delta),
                        None,
                        None,
                        None,
                        None,
                        None,
                    );
                }
                return;
            }
            let slot_str = format!("dial_{dial_idx}");
            if nh_rot.has_slot(&dkey, &slot_str) {
                let (cmds, updated) = nh_rot.handle_dial_rotate(&dkey, &slot_str, delta);
                disp_rot(dkey, slot_str, cmds, updated);
            } else {
                pm_rot
                    .borrow()
                    .bridge
                    .send_dial_event(&scoped_bridge_slot(&dkey, &slot_str), "turn", delta);
            }
        });
    }
}

fn get_target_ref(profile: &Profile, target: InspectorTarget) -> Option<&KeyAction> {
    let page = profile.current_page()?;
    match target {
        InspectorTarget::Key(k) => page.keys.get(&k),
        InspectorTarget::Dial(d) => page.dial_actions.get(&d),
        InspectorTarget::Touchscreen => page.touchscreen_action.as_ref(),
    }
}

fn parse_bridge_color(color: &serde_json::Value) -> Option<String> {
    if let Some(arr) = color.as_array() {
        if arr.len() >= 3 {
            let r = arr[0].as_u64().unwrap_or(0).min(255) as u8;
            let g = arr[1].as_u64().unwrap_or(0).min(255) as u8;
            let b = arr[2].as_u64().unwrap_or(0).min(255) as u8;
            return Some(format!("#{:02X}{:02X}{:02X}", r, g, b));
        }
    } else if let Some(s) = color.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn active_device_key_for(
    devices: &Rc<RefCell<Vec<ConnectedDevice>>>,
    active_idx: &Rc<RefCell<usize>>,
    fallback_kind: DeviceKind,
) -> String {
    devices
        .borrow()
        .get(*active_idx.borrow())
        .map(|d| d.stable_key())
        .unwrap_or_else(|| format!("{fallback_kind:?}"))
}

fn find_profile_idx_for_device(
    profiles: &[Profile],
    active_by_device: &HashMap<String, String>,
    device_key: &str,
    dev_kind: DeviceKind,
) -> Option<usize> {
    active_by_device
        .get(device_key)
        .and_then(|pid| {
            profiles
                .iter()
                .position(|p| p.id == *pid && p.device_kind == dev_kind)
        })
        .or_else(|| profiles.iter().position(|p| p.device_kind == dev_kind))
}

fn scoped_bridge_slot(device_key: &str, slot: &str) -> String {
    format!("{device_key}::{slot}")
}

fn split_bridge_slot(raw: &str) -> (Option<&str>, &str) {
    if let Some((dkey, base)) = raw.split_once("::") {
        (Some(dkey), base)
    } else {
        (None, raw)
    }
}

fn active_multi_icon_step_id(act: &KeyAction) -> Option<String> {
    if act.action_id != "ballista.multi_action" {
        return None;
    }
    let is_two_state = act
        .raw_settings
        .get("mode")
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0)
        == 1;
    let icon_key = if is_two_state && act.current_state == 1 {
        "icon_step_b"
    } else {
        "icon_step"
    };
    act.raw_settings
        .get(icon_key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && !s.starts_with("app:"))
        .map(|s| s.to_string())
}

fn is_multi_action_mirroring_step(
    device_key: &str,
    active_gui_key: &str,
    parent_base_slot: &str,
    step_id: &str,
    gui_profile: &Profile,
    profiles: &[Profile],
    active_by_device: &HashMap<String, String>,
    devices: &[ConnectedDevice],
) -> bool {
    let target = parse_slot_target(parent_base_slot);
    let act_opt = if device_key == active_gui_key {
        get_target_ref(gui_profile, target)
    } else {
        let dev_kind = devices
            .iter()
            .find(|d| d.stable_key() == device_key)
            .map(|d| d.kind)
            .unwrap_or(gui_profile.device_kind);
        find_profile_idx_for_device(profiles, active_by_device, device_key, dev_kind)
            .and_then(|idx| profiles.get(idx))
            .and_then(|p| get_target_ref(p, target))
    };
    act_opt
        .filter(|a| !a.active_appearance().custom_icon_override)
        .and_then(active_multi_icon_step_id)
        .as_deref()
        == Some(step_id)
}

fn sync_multi_action_virtual_slots(
    device_key: &str,
    parent_slot: &str,
    act: &KeyAction,
    device_kind: DeviceKind,
    pm: &PluginManager,
    native_host: &NativePluginHost,
) {
    let merged = act.merged_settings_json();
    let dev_info = crate::core::plugin_bridge::CreateActionDeviceInfo::from_kind(device_kind);
    for seq_key in ["steps", "steps_b"] {
        let steps: Vec<MultiActionStep> = merged
            .get(seq_key)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        for st in steps {
            if let MultiActionStep::PluginAction {
                step_id,
                plugin_id,
                action_id,
                settings,
                ..
            } = st
            {
                if !step_id.is_empty() && !plugin_id.is_empty() && !action_id.is_empty() {
                    if native_host.is_native_plugin(&plugin_id) {
                        let vbase = MultiActionStep::virtual_multi_base_slot(parent_slot, &step_id);
                        native_host.ensure_virtual_slot(
                            device_key,
                            &vbase,
                            &plugin_id,
                            &action_id,
                            settings,
                        );
                    } else {
                        let vslot = MultiActionStep::virtual_bridge_slot(device_key, parent_slot, &step_id);
                        pm.bridge.create_action_for_device(&vslot, &plugin_id, &action_id, settings, dev_info);
                    }
                }
            }
        }
    }
}

fn destroy_multi_action_virtual_slots(
    device_key: &str,
    parent_slot: &str,
    act: &KeyAction,
    pm: &PluginManager,
    native_host: &NativePluginHost,
) {
    let merged = act.merged_settings_json();
    for seq_key in ["steps", "steps_b"] {
        let steps: Vec<MultiActionStep> = merged
            .get(seq_key)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        for st in steps {
            if let MultiActionStep::PluginAction {
                step_id,
                plugin_id,
                ..
            } = st
            {
                if !step_id.is_empty() {
                    if native_host.is_native_plugin(&plugin_id) {
                        let vbase = MultiActionStep::virtual_multi_base_slot(parent_slot, &step_id);
                        native_host.destroy_slot(device_key, &vbase);
                    } else {
                        let vslot = MultiActionStep::virtual_bridge_slot(device_key, parent_slot, &step_id);
                        pm.bridge.destroy_action(&vslot);
                        pm.clear_live_config_rows(&vslot);
                        MULTI_VIRTUAL_VISUALS.with(|m| {
                            m.borrow_mut().remove(&vslot);
                        });
                    }
                }
            }
        }
    }
}

fn sync_available_decks_snapshot(
    devices: &[ConnectedDevice],
    profiles: &[Profile],
    active_by_device: &HashMap<String, String>,
    gui_device_key: &str,
    gui_profile: &Profile,
    native_host: &NativePluginHost,
) {
    let mut model_counts: HashMap<String, usize> = HashMap::new();
    for d in devices {
        *model_counts.entry(d.name.clone()).or_insert(0) += 1;
    }
    let mut model_indices: HashMap<String, usize> = HashMap::new();
    let mut infos = Vec::with_capacity(devices.len());
    for d in devices {
        let skey = d.stable_key();
        let count = *model_counts.get(&d.name).unwrap_or(&1);
        let display_name = if count > 1 {
            let idx = model_indices.entry(d.name.clone()).or_insert(0);
            *idx += 1;
            format!("{} #{}", d.name, idx)
        } else {
            d.name.clone()
        };
        let prof_ref: Option<&Profile> = if skey == gui_device_key {
            Some(gui_profile)
        } else {
            find_profile_idx_for_device(profiles, active_by_device, &skey, d.kind)
                .and_then(|idx| profiles.get(idx))
        };
        let page_names: Vec<String> = match prof_ref {
            Some(p) if !p.pages.is_empty() => (0..p.pages.len())
                .map(|i| p.page_display_name(i))
                .collect(),
            _ => vec!["Page 1".to_string()],
        };
        let (grid_rows, grid_cols) = d.kind.grid_dimensions();
        infos.push(crate::native_sdk::DeckDeviceInfo {
            device_key: skey,
            display_name,
            page_names,
            has_touchscreen: d.kind.has_touchscreen(),
            grid_rows,
            grid_cols,
        });
    }
    native_host.set_available_decks(infos);
}

fn sync_go_to_page_labels_in_page(
    page: &mut crate::models::Page,
    owner_device_key: &str,
    decks: &[crate::native_sdk::DeckDeviceInfo],
) -> bool {
    let mut changed = false;
    for action in page.keys.values_mut() {
        if action.action_id != "ballista.deck_control" {
            continue;
        }
        let merged = action.merged_settings_json();
        let mode = merged
            .get("mode")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0);
        if mode != 2 {
            continue;
        }
        let target_dev_key = merged
            .get("target_device_key")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let eff_key = if target_dev_key.is_empty() {
            owner_device_key
        } else {
            target_dev_key
        };
        let Some(deck_info) = decks.iter().find(|d| d.device_key == eff_key) else {
            continue;
        };
        let target_page = merged
            .get("target_page")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(1.0)
            .round()
            .max(1.0) as usize;
        let page_idx = target_page
            .saturating_sub(1)
            .min(deck_info.page_names.len().saturating_sub(1));
        let page_label = deck_info
            .page_names
            .get(page_idx)
            .cloned()
            .unwrap_or_else(|| format!("Page {target_page}"));
        let dev_label = deck_info.display_name.clone();
        let top_opt = Some(dev_label);
        let bot_opt = Some(page_label);

        let sync_one = |app: &mut KeyAppearance| -> bool {
            let before_top = app.top_label.clone();
            let before_cen = app.center_label.clone();
            let before_bot = app.bottom_label.clone();
            let before_title = app.title.clone();
            if !app.is_slot_custom_override(TextVerticalAlign::Top) {
                app.top_label = top_opt.clone();
            }
            if !app.is_slot_custom_override(TextVerticalAlign::Center) {
                app.center_label = None;
            }
            if !app.is_slot_custom_override(TextVerticalAlign::Bottom) {
                app.bottom_label = bot_opt.clone();
            }
            app.sync_legacy_summary();
            app.top_label != before_top
                || app.center_label != before_cen
                || app.bottom_label != before_bot
                || app.title != before_title
        };
        if sync_one(&mut action.appearance) {
            changed = true;
        }
        for st in action.states.iter_mut() {
            if sync_one(st) {
                changed = true;
            }
        }
    }
    changed
}

fn sync_go_to_page_labels_in_profile(
    profile: &mut Profile,
    owner_device_key: &str,
    decks: &[crate::native_sdk::DeckDeviceInfo],
) -> bool {
    let mut changed = false;
    for page in &mut profile.pages {
        changed |= sync_go_to_page_labels_in_page(page, owner_device_key, decks);
    }
    for folder in profile.folders.values_mut() {
        changed |= sync_go_to_page_labels_in_page(folder, owner_device_key, decks);
    }
    for extra_pages in profile.folder_extra_pages.values_mut() {
        for pg in extra_pages {
            changed |= sync_go_to_page_labels_in_page(pg, owner_device_key, decks);
        }
    }
    changed
}

fn sync_go_to_page_labels_across_profiles(
    devices: &[ConnectedDevice],
    gui_device_key: &str,
    gui_profile: &mut Profile,
    profiles: &mut [Profile],
    active_by_device: &HashMap<String, String>,
    decks: &[crate::native_sdk::DeckDeviceInfo],
) -> bool {
    let mut changed = sync_go_to_page_labels_in_profile(gui_profile, gui_device_key, decks);
    for dev in devices {
        let skey = dev.stable_key();
        if let Some(p_idx) = find_profile_idx_for_device(profiles, active_by_device, &skey, dev.kind)
        {
            if profiles[p_idx].id == gui_profile.id {
                if changed {
                    profiles[p_idx] = gui_profile.clone();
                }
            } else {
                changed |= sync_go_to_page_labels_in_profile(&mut profiles[p_idx], &skey, decks);
            }
        }
    }
    changed
}

fn sync_device_runtime(
    device_key: &str,
    profile: &Profile,
    available_profiles: Vec<String>,
    brightness: u8,
    pm: &PluginManager,
    native_host: &NativePluginHost,
) {
    native_host.set_deck_state(
        device_key,
        available_profiles,
        profile.name.clone(),
        profile.active_page_idx(),
        profile.active_pages_len(),
        brightness,
    );
    pm.bridge.clear_device_actions(device_key);
    pm.clear_device_live_config_rows(device_key);
    clear_device_slot_transitions(device_key);
    clear_device_hidden_live_frames(device_key);
    let stamp_prefix = format!("{device_key}::");
    BRIDGE_MEDIA_STAMPS.with(|m| {
        m.borrow_mut().retain(|k, _| !k.starts_with(&stamp_prefix));
    });
    MULTI_VIRTUAL_VISUALS.with(|m| {
        m.borrow_mut().retain(|k, _| !k.starts_with(&stamp_prefix));
    });
    let dev_info = crate::core::plugin_bridge::CreateActionDeviceInfo::from_kind(profile.device_kind);
    if let Some(page) = profile.current_page() {
        let _ = native_host.sync_page(device_key, page);
        for (k, act) in &page.keys {
            if act.action_id == "ballista.multi_action" {
                sync_multi_action_virtual_slots(device_key, &format!("key_{k}"), act, profile.device_kind, pm, native_host);
            } else if !act.plugin_id.is_empty()
                && act.plugin_id != "system"
                && !native_host.is_native_plugin(&act.plugin_id)
            {
                let scoped = scoped_bridge_slot(device_key, &format!("key_{k}"));
                let states_slice: Vec<&crate::models::KeyAppearance> = if act.states.is_empty() {
                    vec![&act.appearance]
                } else {
                    act.states.iter().collect()
                };
                BRIDGE_MEDIA_STAMPS.with(|m| {
                    let mut map = m.borrow_mut();
                    for (si, app) in states_slice.iter().enumerate() {
                        let stamp = app
                            .icon_path
                            .as_deref()
                            .and_then(super::canvas::file_content_stamp);
                        map.insert(format!("{scoped}#s{si}"), (app.icon_path.clone(), app.icon_scale, stamp));
                    }
                });
                pm.bridge.create_action_for_device(
                    &scoped,
                    &act.plugin_id,
                    &act.action_id,
                    act.merged_settings_json(),
                    dev_info,
                );
            }
        }
        let has_touch_strip = page.has_touch_strip_action();
        if !has_touch_strip {
            for (d, act) in &page.dial_actions {
                if !act.plugin_id.is_empty()
                    && act.plugin_id != "system"
                    && !native_host.is_native_plugin(&act.plugin_id)
                {
                    let scoped = scoped_bridge_slot(device_key, &format!("dial_{d}"));
                    let app = act.active_appearance();
                    let stamp = app
                        .icon_path
                        .as_deref()
                        .and_then(super::canvas::file_content_stamp);
                    BRIDGE_MEDIA_STAMPS.with(|m| {
                        m.borrow_mut()
                            .insert(format!("{scoped}#s0"), (app.icon_path.clone(), app.icon_scale, stamp));
                    });
                    pm.bridge.create_action_for_device(
                        &scoped,
                        &act.plugin_id,
                        &act.action_id,
                        act.merged_settings_json(),
                        dev_info,
                    );
                }
            }
        }
        if let Some(ref act) = page.touchscreen_action {
            if !act.plugin_id.is_empty()
                && act.plugin_id != "system"
                && !native_host.is_native_plugin(&act.plugin_id)
            {
                let scoped = scoped_bridge_slot(device_key, "touchscreen");
                let app = act.active_appearance();
                let stamp = app
                    .icon_path
                    .as_deref()
                    .and_then(super::canvas::file_content_stamp);
                BRIDGE_MEDIA_STAMPS.with(|m| {
                    m.borrow_mut()
                        .insert(format!("{scoped}#s0"), (app.icon_path.clone(), app.icon_scale, stamp));
                });
                pm.bridge.create_action_for_device(
                    &scoped,
                    &act.plugin_id,
                    &act.action_id,
                    act.merged_settings_json(),
                    dev_info,
                );
            }
        }
    }
}

struct ConfigurePageResult {
    name: String,
    hide_name_label: bool,
    wallpaper_path: Option<String>,
    wallpaper_mode: crate::models::PageWallpaperMode,
    wallpaper_dim: u8,
}

#[allow(clippy::too_many_arguments)]
fn show_configure_page_dialog<F: Fn(ConfigurePageResult) + 'static>(
    parent: &adw::ApplicationWindow,
    kind: DeviceKind,
    page_idx: usize,
    in_folder: bool,
    current_name: &str,
    current_hide_name_label: bool,
    current_wallpaper: Option<String>,
    current_mode: crate::models::PageWallpaperMode,
    current_dim: u8,
    has_touch_strip_override: bool,
    on_open_store_assets: Rc<dyn Fn()>,
    on_save: F,
) {
    let page_num = page_idx + 1;
    let heading_text = if in_folder {
        format!("Configure Folder Page {page_num}")
    } else {
        format!("Configure Page {page_num}")
    };

    let dialog = adw::Dialog::builder()
        .title(&heading_text)
        .content_width(450)
        .build();

    let root = gtk::Box::new(Orientation::Vertical, 14);
    root.add_css_class("app-picker-root");

    // Header Row
    let header_row = gtk::Box::new(Orientation::Horizontal, 8);
    let heading = gtk::Label::new(Some(&heading_text));
    heading.add_css_class("title-3");
    heading.set_xalign(0.0);
    heading.set_hexpand(true);

    let close_btn = gtk::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("flat");
    close_btn.add_css_class("circular");
    let dlg_close = dialog.clone();
    close_btn.connect_clicked(move |_| {
        dlg_close.close();
    });
    header_row.append(&heading);
    header_row.append(&close_btn);
    root.append(&header_row);

    // Settings Group 1: Page Name
    let group = adw::PreferencesGroup::new();

    let name_row = adw::EntryRow::builder()
        .title("Page Name")
        .text(current_name)
        .show_apply_button(false)
        .build();

    {
        let clamping = Rc::new(Cell::new(false));
        let clamp_flag = clamping.clone();
        name_row.connect_changed(move |row| {
            if clamp_flag.get() {
                return;
            }
            let text = row.text();
            if text.chars().count() > 32 {
                let truncated: String = text.chars().take(32).collect();
                clamp_flag.set(true);
                row.set_text(&truncated);
                row.set_position(-1);
                clamp_flag.set(false);
            }
        });
    }

    let hide_name_row = adw::SwitchRow::builder()
        .title("Hide Page Name")
        .subtitle("Hide the title above the deck grid (still shown in tooltips & actions)")
        .active(current_hide_name_label)
        .build();

    group.add(&name_row);
    group.add(&hide_name_row);
    root.append(&group);

    let hint = gtk::Label::new(Some(
        "Leave Page Name blank to use default \"Page N\" numbering.",
    ));
    hint.add_css_class("dim-label");
    hint.add_css_class("caption");
    hint.set_xalign(0.0);
    hint.set_margin_start(4);
    root.append(&hint);

    // Pending wallpaper state (applied transactionally on Save)
    let pending_wp_path: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(current_wallpaper));
    let pending_wp_mode: Rc<Cell<crate::models::PageWallpaperMode>> =
        Rc::new(Cell::new(if kind.has_touchscreen() {
            current_mode
        } else {
            crate::models::PageWallpaperMode::GridOnly
        }));
    let pending_wp_dim: Rc<Cell<u8>> = Rc::new(Cell::new(current_dim.min(80)));

    // Settings Group 2: Page Wallpaper (visual decks only; hidden on Stream Deck Pedal)
    if kind.is_visual() {
        let wp_group = adw::PreferencesGroup::builder()
            .title("Page Wallpaper")
            .build();

        let preview_pic = gtk::Picture::new();
        preview_pic.set_can_shrink(true);
        preview_pic.set_content_fit(gtk::ContentFit::Contain);
        preview_pic.set_halign(gtk::Align::Center);
        preview_pic.set_visible(false);

        let preview_wrap = gtk::Box::new(Orientation::Vertical, 0);
        preview_wrap.set_halign(gtk::Align::Center);
        preview_wrap.set_margin_top(2);
        preview_wrap.set_margin_bottom(2);
        preview_wrap.append(&preview_pic);

        let wp_file_row = adw::ActionRow::builder()
            .title("Wallpaper Image")
            .subtitle("None (default black)")
            .build();

        let choose_btn = gtk::Button::with_label("Choose…");
        choose_btn.set_valign(gtk::Align::Center);

        let clear_btn = gtk::Button::from_icon_name("user-trash-symbolic");
        clear_btn.add_css_class("flat");
        clear_btn.set_valign(gtk::Align::Center);
        clear_btn.set_tooltip_text(Some("Clear page wallpaper"));

        let file_btn_box = gtk::Box::new(Orientation::Horizontal, 6);
        file_btn_box.set_valign(gtk::Align::Center);
        file_btn_box.append(&choose_btn);
        file_btn_box.append(&clear_btn);
        wp_file_row.add_suffix(&file_btn_box);

        wp_group.add(&wp_file_row);

        // Optional Extend to Touch Strip switch (Stream Deck + & Stream Deck + XL only).
        // Auto-configured from filename / dimensions when a wallpaper is chosen, while still
        // letting users override arbitrary images (e.g. generic 16:9 wallpapers) in one click.
        let extend_row_opt = if kind.has_touchscreen() {
            let srow = adw::SwitchRow::builder()
                .title("Extend to Touch Strip")
                .active(
                    pending_wp_mode.get()
                        == crate::models::PageWallpaperMode::GridAndTouchStrip,
                )
                .build();
            wp_group.add(&srow);
            Some(srow)
        } else {
            None
        };
        let syncing_extend_switch = Rc::new(Cell::new(false));
        let detection_note: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

        // Background Dim slider (0%..80%)
        let dim_row = adw::ActionRow::builder()
            .title("Background Dim")
            .subtitle("Darken wallpaper behind keys for better text legibility")
            .build();

        let dim_adj = gtk::Adjustment::new(
            pending_wp_dim.get() as f64,
            0.0,
            80.0,
            5.0,
            10.0,
            0.0,
        );
        let dim_scale = gtk::Scale::new(Orientation::Horizontal, Some(&dim_adj));
        dim_scale.set_draw_value(false);
        dim_scale.set_size_request(130, -1);
        dim_scale.set_valign(gtk::Align::Center);

        let dim_lbl = gtk::Label::new(Some(&format!("{}%", pending_wp_dim.get())));
        dim_lbl.add_css_class("dim-label");
        dim_lbl.add_css_class("caption");
        dim_lbl.set_width_chars(4);
        dim_lbl.set_xalign(1.0);
        dim_lbl.set_valign(gtk::Align::Center);

        let dim_box = gtk::Box::new(Orientation::Horizontal, 6);
        dim_box.set_valign(gtk::Align::Center);
        dim_box.append(&dim_scale);
        dim_box.append(&dim_lbl);
        dim_row.add_suffix(&dim_box);
        wp_group.add(&dim_row);

        let dims_hint = gtk::Label::new(None);
        dims_hint.add_css_class("dim-label");
        dims_hint.add_css_class("caption");
        dims_hint.set_xalign(0.0);
        dims_hint.set_wrap(true);
        dims_hint.set_margin_start(4);

        let refresh_wp_ui: Rc<dyn Fn()> = {
            let wp_path_r = pending_wp_path.clone();
            let wp_mode_r = pending_wp_mode.clone();
            let wp_dim_r = pending_wp_dim.clone();
            let file_row_r = wp_file_row.clone();
            let clear_r = clear_btn.clone();
            let dim_row_r = dim_row.clone();
            let dim_lbl_r = dim_lbl.clone();
            let prev_pic_r = preview_pic.clone();
            let prev_wrap_r = preview_wrap.clone();
            let dims_hint_r = dims_hint.clone();
            let ext_row_r = extend_row_opt.clone();
            let det_note_r = detection_note.clone();

            Rc::new(move || {
                let mode = wp_mode_r.get();
                let dim = wp_dim_r.get();
                let path_opt = wp_path_r.borrow().clone();
                let has_wallpaper = path_opt.is_some();

                if let Some(ref srow) = ext_row_r {
                    srow.set_sensitive(has_wallpaper);
                    let sub = match mode {
                        crate::models::PageWallpaperMode::GridAndTouchStrip => {
                            "Spans the button grid and Touch Strip as one image"
                        }
                        crate::models::PageWallpaperMode::GridOnly => {
                            "Restricts wallpaper to the button grid only"
                        }
                    };
                    srow.set_subtitle(sub);
                }

                let mut hint_lines: Vec<String> = Vec::new();
                if let Some(note) = det_note_r.borrow().as_ref() {
                    hint_lines.push(note.clone());
                }
                if let Some(layout) = crate::core::animation::DeckWallpaperLayout::for_device(kind, mode) {
                    let (w1, h1, w2, h2) = layout.recommended_dimensions();
                    let scope = match (kind.has_touchscreen(), mode) {
                        (true, crate::models::PageWallpaperMode::GridAndTouchStrip) => {
                            "Buttons + Touch Strip"
                        }
                        _ => "Button Grid",
                    };
                    hint_lines.push(format!(
                        "{scope} — Recommended: {w1}×{h1} px (2×: {w2}×{h2}) • PNG, JPEG, GIF, WebP"
                    ));
                }
                if kind.has_touchscreen()
                    && has_wallpaper
                    && mode == crate::models::PageWallpaperMode::GridAndTouchStrip
                    && has_touch_strip_override
                {
                    hint_lines.push(
                        "Note: This page has a custom Touch Strip background/wallpaper that overrides the Touch Strip area."
                            .to_string(),
                    );
                }
                dims_hint_r.set_text(&hint_lines.join("\n"));

                dim_lbl_r.set_text(&format!("{dim}%"));

                if let Some(ref p) = path_opt {
                    let fname = std::path::Path::new(p)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(p.as_str());
                    let is_anim = crate::core::animation::GifAnimation::may_be_animated(p)
                        && crate::core::animation::GifAnimation::is_animated_media(p);
                    let subtitle = if !std::path::Path::new(p).exists() {
                        format!("{fname} (file missing)")
                    } else if is_anim {
                        format!("{fname} • Animated")
                    } else {
                        fname.to_string()
                    };
                    file_row_r.set_subtitle(&subtitle);
                    clear_r.set_sensitive(true);
                    dim_row_r.set_sensitive(true);

                    if let Some((rgba, pw, ph)) =
                        crate::core::animation::render_page_wallpaper_preview_rgba(
                            p, kind, mode, dim, 380, 150,
                        )
                    {
                        let bytes = glib::Bytes::from_owned(rgba);
                        let tex = gtk::gdk::MemoryTexture::new(
                            pw as i32,
                            ph as i32,
                            gtk::gdk::MemoryFormat::R8g8b8a8,
                            &bytes,
                            (pw * 4) as usize,
                        );
                        prev_pic_r.set_size_request(pw as i32, ph as i32);
                        prev_pic_r.set_paintable(Some(&tex));
                        prev_pic_r.set_visible(true);
                        prev_wrap_r.set_visible(true);
                    } else {
                        prev_pic_r.set_visible(false);
                        prev_wrap_r.set_visible(false);
                    }
                } else {
                    file_row_r.set_subtitle("None (default black)");
                    clear_r.set_sensitive(false);
                    dim_row_r.set_sensitive(false);
                    prev_pic_r.set_paintable(gtk::gdk::Paintable::NONE);
                    prev_pic_r.set_visible(false);
                    prev_wrap_r.set_visible(false);
                }
            })
        };

        refresh_wp_ui();

        if let Some(ref srow) = extend_row_opt {
            let mode_c = pending_wp_mode.clone();
            let sync_flag = syncing_extend_switch.clone();
            let det_note_c = detection_note.clone();
            let refresh_c = refresh_wp_ui.clone();
            srow.connect_active_notify(move |row| {
                if sync_flag.get() {
                    return;
                }
                let m = if row.is_active() {
                    crate::models::PageWallpaperMode::GridAndTouchStrip
                } else {
                    crate::models::PageWallpaperMode::GridOnly
                };
                *det_note_c.borrow_mut() = None;
                mode_c.set(m);
                refresh_c();
            });
        }

        {
            let dim_c = pending_wp_dim.clone();
            let refresh_c = refresh_wp_ui.clone();
            dim_adj.connect_value_changed(move |adj| {
                let v = (adj.value().round() as u8).min(80);
                if dim_c.get() != v {
                    dim_c.set(v);
                    refresh_c();
                }
            });
        }

        {
            let wp_c = pending_wp_path.clone();
            let det_note_c = detection_note.clone();
            let refresh_c = refresh_wp_ui.clone();
            clear_btn.connect_clicked(move |_| {
                *wp_c.borrow_mut() = None;
                *det_note_c.borrow_mut() = None;
                refresh_c();
            });
        }

        {
            let parent_pick = parent.clone();
            let wp_c = pending_wp_path.clone();
            let mode_c = pending_wp_mode.clone();
            let ext_row_c = extend_row_opt.clone();
            let sync_flag_c = syncing_extend_switch.clone();
            let det_note_c = detection_note.clone();
            let refresh_c = refresh_wp_ui.clone();
            let open_store_wp = on_open_store_assets.clone();
            choose_btn.connect_clicked(move |_| {
                let wp_done = wp_c.clone();
                let mode_done = mode_c.clone();
                let ext_row_done = ext_row_c.clone();
                let sync_flag_done = sync_flag_c.clone();
                let det_note_done = det_note_c.clone();
                let refresh_done = refresh_c.clone();
                open_wallpaper_picker_dialog(
                    &parent_pick,
                    "Choose Page Wallpaper",
                    None,
                    Rc::new(move |raw_str, target_hint| {
                        let resolved = resolve_possible_ellipsis_path(&raw_str);
                        let detected = crate::core::animation::detect_page_wallpaper_mode(
                            kind,
                            &resolved,
                            has_touch_strip_override,
                        );
                        let chosen_mode = match target_hint.as_deref() {
                            Some("full_deck") if kind.has_touchscreen() => {
                                crate::models::PageWallpaperMode::GridAndTouchStrip
                            }
                            Some("keys_only") => crate::models::PageWallpaperMode::GridOnly,
                            _ => detected.mode,
                        };
                        mode_done.set(chosen_mode);
                        if let Some(ref srow) = ext_row_done {
                            sync_flag_done.set(true);
                            srow.set_active(
                                chosen_mode == crate::models::PageWallpaperMode::GridAndTouchStrip,
                            );
                            sync_flag_done.set(false);
                        }
                        *det_note_done.borrow_mut() = detected.detection_summary();
                        *wp_done.borrow_mut() = Some(resolved);
                        refresh_done();
                    }),
                    open_store_wp.clone(),
                );
            });
        }

        root.append(&wp_group);
        root.append(&preview_wrap);
        root.append(&dims_hint);
    }

    // Footer Actions
    let footer = gtk::Box::new(Orientation::Horizontal, 8);
    footer.set_halign(gtk::Align::End);
    footer.set_margin_top(4);

    let cancel_btn = gtk::Button::with_label("Cancel");
    let dlg_cancel = dialog.clone();
    cancel_btn.connect_clicked(move |_| {
        dlg_cancel.close();
    });

    let save_btn = gtk::Button::with_label("Save");
    save_btn.add_css_class("suggested-action");

    let on_save_rc = Rc::new(on_save);
    let do_save: Rc<dyn Fn()> = {
        let name_s = name_row.clone();
        let hide_s = hide_name_row.clone();
        let wp_s = pending_wp_path.clone();
        let mode_s = pending_wp_mode.clone();
        let dim_s = pending_wp_dim.clone();
        let dlg_s = dialog.clone();
        let cb_s = on_save_rc.clone();
        Rc::new(move || {
            let result = ConfigurePageResult {
                name: name_s.text().to_string(),
                hide_name_label: hide_s.is_active(),
                wallpaper_path: wp_s.borrow().clone(),
                wallpaper_mode: mode_s.get(),
                wallpaper_dim: dim_s.get(),
            };
            dlg_s.close();
            cb_s(result);
        })
    };

    {
        let save_click = do_save.clone();
        save_btn.connect_clicked(move |_| save_click());
    }
    {
        let save_enter = do_save.clone();
        name_row.connect_entry_activated(move |_| save_enter());
    }

    footer.append(&cancel_btn);
    footer.append(&save_btn);
    root.append(&footer);

    dialog.set_child(Some(&root));
    dialog.present(Some(parent));

    let name_focus = name_row.clone();
    glib::idle_add_local_once(move || {
        name_focus.grab_focus();
        name_focus.select_region(0, -1);
    });
}

fn get_target_mut(page: &mut crate::models::Page, target: InspectorTarget) -> &mut KeyAction {
    match target {
        InspectorTarget::Key(k) => page.get_or_create_key(k),
        InspectorTarget::Dial(d) => page.get_or_create_dial(d),
        InspectorTarget::Touchscreen => page.get_or_create_touchscreen(),
    }
}

fn mutate_target_appearance<F>(page: &mut crate::models::Page, target: InspectorTarget, state_idx: usize, f: F)
where
    F: FnOnce(&mut KeyAppearance),
{
    let action = get_target_mut(page, target);
    let app = action.state_appearance_mut(state_idx);
    f(app);
    action.appearance = action.active_appearance().clone();
}

pub fn parse_slot_target(slot: &str) -> InspectorTarget {
    if let Some(rest) = slot.strip_prefix("key_") {
        if let Ok(idx) = rest.parse::<usize>() {
            return InspectorTarget::Key(idx);
        }
    } else if let Some(rest) = slot.strip_prefix("dial_") {
        if let Ok(idx) = rest.parse::<usize>() {
            return InspectorTarget::Dial(idx);
        }
    }
    InspectorTarget::Touchscreen
}

pub fn format_target_slot(target: InspectorTarget) -> String {
    match target {
        InspectorTarget::Key(k) => format!("key_{k}"),
        InspectorTarget::Dial(d) => format!("dial_{d}"),
        InspectorTarget::Touchscreen => "touchscreen".into(),
    }
}

pub fn resolve_possible_ellipsis_path(path_str: &str) -> String {
    if std::path::Path::new(path_str).exists() {
        return path_str.to_string();
    }
    if !path_str.contains("...") && !path_str.contains('…') {
        return path_str.to_string();
    }
    let p = std::path::Path::new(path_str);
    if let (Some(parent), Some(file_name)) = (p.parent(), p.file_name()) {
        let name = file_name.to_string_lossy();
        let sep = if name.contains("...") { "..." } else { "…" };
        let parts: Vec<&str> = name.split(sep).collect();
        if parts.len() == 2 {
            let prefix = parts[0].trim();
            let suffix = parts[1].trim();
            let match_prefix = if prefix.len() > 10 { &prefix[..10] } else { prefix };
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let cand_name = entry.file_name().to_string_lossy().to_string();
                    if cand_name.starts_with(match_prefix) && cand_name.ends_with(suffix) {
                        return entry.path().to_string_lossy().to_string();
                    }
                }
            }
        }
    }
    path_str.to_string()
}

fn resolve_action_caps(
    plugin_id: &str,
    action_id: &str,
    nh: &NativePluginHost,
    pm: &PluginManager,
) -> crate::native_sdk::TargetCaps {
    if nh.is_native_plugin(plugin_id) {
        return nh.action_caps(plugin_id, action_id);
    }
    pm.plugins
        .get(plugin_id)
        .and_then(|p| p.actions.iter().find(|a| a.id == action_id))
        .and_then(|a| a.caps)
        .unwrap_or(crate::native_sdk::TargetCaps::KEYS_AND_DIALS)
}

fn is_copy_shortcut(keyval: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
    let blocked_mods = gtk::gdk::ModifierType::ALT_MASK
        | gtk::gdk::ModifierType::SUPER_MASK
        | gtk::gdk::ModifierType::META_MASK
        | gtk::gdk::ModifierType::SHIFT_MASK;
    state.contains(gtk::gdk::ModifierType::CONTROL_MASK)
        && !state.intersects(blocked_mods)
        && matches!(keyval, gtk::gdk::Key::c | gtk::gdk::Key::C)
}

fn is_paste_shortcut(keyval: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
    let blocked_mods = gtk::gdk::ModifierType::ALT_MASK
        | gtk::gdk::ModifierType::SUPER_MASK
        | gtk::gdk::ModifierType::META_MASK
        | gtk::gdk::ModifierType::SHIFT_MASK;
    state.contains(gtk::gdk::ModifierType::CONTROL_MASK)
        && !state.intersects(blocked_mods)
        && matches!(keyval, gtk::gdk::Key::v | gtk::gdk::Key::V)
}

fn can_copy_target(target: InspectorTarget, action: Option<&KeyAction>) -> bool {
    match (target, action) {
        (InspectorTarget::Key(_) | InspectorTarget::Dial(_), Some(act)) => {
            act.action_id != "ballista.folder_back"
        }
        (InspectorTarget::Touchscreen, Some(act)) => {
            !act.plugin_id.is_empty() && act.plugin_id != "system"
        }
        _ => false,
    }
}

fn can_paste_target(
    target: InspectorTarget,
    device_kind: DeviceKind,
    dest_action: Option<&KeyAction>,
    clipboard: Option<&SlotClipboardEntry>,
) -> Result<(), &'static str> {
    let surface = match target {
        InspectorTarget::Key(k) => {
            if k >= device_kind.total_keys() {
                return Err("Selected key is not available on this device");
            }
            crate::native_sdk::SlotSurface::Key
        }
        InspectorTarget::Dial(d) => {
            if d >= device_kind.dial_count() {
                return Err("Selected dial is not available on this device");
            }
            crate::native_sdk::SlotSurface::Dial
        }
        InspectorTarget::Touchscreen => {
            if !device_kind.has_touchscreen() {
                return Err("This device does not have a Touch Strip");
            }
            crate::native_sdk::SlotSurface::Touchscreen
        }
    };

    let Some(entry) = clipboard else {
        return Err("Nothing copied yet");
    };
    if dest_action
        .map(|a| a.action_id == "ballista.folder_back")
        .unwrap_or(false)
    {
        return Err("Folder Back key cannot be overwritten");
    }
    if !entry.caps.supports(surface) {
        return match surface {
            crate::native_sdk::SlotSurface::Dial => {
                Err("This action can only be placed on a Key")
            }
            crate::native_sdk::SlotSurface::Key => {
                Err("This action can only be placed on a Dial")
            }
            crate::native_sdk::SlotSurface::Touchscreen => {
                Err("Only Touch Strip actions can be pasted onto the Touch Strip")
            }
        };
    }
    Ok(())
}

fn is_delete_shortcut(keyval: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
    let blocked_mods = gtk::gdk::ModifierType::CONTROL_MASK
        | gtk::gdk::ModifierType::ALT_MASK
        | gtk::gdk::ModifierType::SUPER_MASK
        | gtk::gdk::ModifierType::META_MASK;
    if state.intersects(blocked_mods) {
        return false;
    }
    matches!(
        keyval,
        gtk::gdk::Key::Delete | gtk::gdk::Key::KP_Delete | gtk::gdk::Key::BackSpace
    )
}

fn is_text_input_focused(window: &adw::ApplicationWindow) -> bool {
    let mut cur = gtk::prelude::GtkWindowExt::focus(window);
    while let Some(w) = cur {
        if w.is::<gtk::Editable>()
            || w.is::<gtk::Text>()
            || w.is::<gtk::TextView>()
            || w.is::<gtk::SpinButton>()
            || w.is::<adw::EntryRow>()
            || w.is::<adw::PasswordEntryRow>()
        {
            return true;
        }
        cur = w.parent();
    }
    false
}

fn can_keyboard_delete_target(target: InspectorTarget, action: Option<&KeyAction>) -> bool {
    match (target, action) {
        (InspectorTarget::Key(_) | InspectorTarget::Dial(_), Some(act)) => {
            act.action_id != "ballista.folder_back"
        }
        (InspectorTarget::Touchscreen, Some(act)) => {
            !act.plugin_id.is_empty() && act.plugin_id != "system"
        }
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SmartSwitchOutcome {
    clear_manual_override: bool,
    decision: SmartSwitchDecision,
    matched_profile_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SmartSwitchDecision {
    NoChange,
    SwitchTo {
        profile_id: String,
        opening_page: Option<usize>,
    },
}

/// Pure, unit-testable Smart Profile switching decision engine evaluated independently per deck.
#[allow(clippy::too_many_arguments)]
fn evaluate_smart_profile_switch(
    profiles: &[Profile],
    device_kind: DeviceKind,
    current_profile_id: &str,
    focused: &FocusedWindow,
    startup_wm_classes: &HashMap<String, String>,
    smart_enabled: bool,
    global_paused: bool,
    return_to_default: bool,
    deck_sleeping: bool,
    screen_locked: bool,
    sys_sleeping: bool,
    manual_override_app: Option<&str>,
) -> SmartSwitchOutcome {
    if !smart_enabled
        || global_paused
        || deck_sleeping
        || screen_locked
        || sys_sleeping
        || is_self_ballista_window(&focused.wm_class, &focused.app_id)
    {
        return SmartSwitchOutcome {
            clear_manual_override: false,
            decision: SmartSwitchDecision::NoChange,
            matched_profile_name: None,
        };
    }

    let focus_token = normalize_app_token(&focused.preferred_link_id());
    let mut clear_manual_override = false;
    if let Some(ov_app) = manual_override_app {
        if !focus_token.is_empty() && ov_app == focus_token {
            return SmartSwitchOutcome {
                clear_manual_override: false,
                decision: SmartSwitchDecision::NoChange,
                matched_profile_name: None,
            };
        }
        clear_manual_override = true;
    }

    if let Some(matched) = match_smart_profile_for_window(
        profiles,
        device_kind,
        &focused.wm_class,
        &focused.app_id,
        startup_wm_classes,
    ) {
        let matched_name = Some(matched.name.clone());
        if matched.id == current_profile_id {
            return SmartSwitchOutcome {
                clear_manual_override,
                decision: SmartSwitchDecision::NoChange,
                matched_profile_name: matched_name,
            };
        }
        return SmartSwitchOutcome {
            clear_manual_override,
            decision: SmartSwitchDecision::SwitchTo {
                profile_id: matched.id.clone(),
                opening_page: matched.effective_opening_page(),
            },
            matched_profile_name: matched_name,
        };
    }

    if return_to_default {
        if let Some(default_id) = resolve_default_profile_id(profiles, device_kind) {
            if default_id != current_profile_id {
                return SmartSwitchOutcome {
                    clear_manual_override,
                    decision: SmartSwitchDecision::SwitchTo {
                        profile_id: default_id,
                        opening_page: None,
                    },
                    matched_profile_name: None,
                };
            }
        }
    }

    SmartSwitchOutcome {
        clear_manual_override,
        decision: SmartSwitchDecision::NoChange,
        matched_profile_name: None,
    }
}

#[cfg(test)]
mod keyboard_delete_tests {
    use super::*;

    #[test]
    fn delete_and_backspace_shortcuts_respect_modifiers() {
        let none = gtk::gdk::ModifierType::empty();
        assert!(is_delete_shortcut(gtk::gdk::Key::Delete, none));
        assert!(is_delete_shortcut(gtk::gdk::Key::KP_Delete, none));
        assert!(is_delete_shortcut(gtk::gdk::Key::BackSpace, none));
        assert!(!is_delete_shortcut(gtk::gdk::Key::a, none));
        assert!(!is_delete_shortcut(
            gtk::gdk::Key::Delete,
            gtk::gdk::ModifierType::CONTROL_MASK
        ));
        assert!(!is_delete_shortcut(
            gtk::gdk::Key::BackSpace,
            gtk::gdk::ModifierType::ALT_MASK
        ));
    }

    #[test]
    fn keyboard_delete_allows_keys_and_dials_only_and_protects_folder_back() {
        let scene = KeyAction::new(
            "com_oparada_BallistaOBS",
            "OBS Studio",
            "com_oparada_BallistaOBS::SceneAction",
            "Scene",
        );
        let folder_back = KeyAction::new("ballista", "Ballista", "ballista.folder_back", "Back");
        let system_strip = KeyAction::new("system", "System", "touchscreen", "");

        assert!(can_keyboard_delete_target(InspectorTarget::Key(0), Some(&scene)));
        assert!(can_keyboard_delete_target(InspectorTarget::Dial(1), Some(&scene)));
        assert!(can_keyboard_delete_target(InspectorTarget::Touchscreen, Some(&scene)));
        assert!(!can_keyboard_delete_target(InspectorTarget::Touchscreen, Some(&system_strip)));
        assert!(!can_keyboard_delete_target(InspectorTarget::Key(0), None));
        assert!(!can_keyboard_delete_target(InspectorTarget::Key(0), Some(&folder_back)));
    }

    #[test]
    fn virtual_step_visual_tracks_per_state_media_and_live_state_switches() {
        let mut vis = VirtualStepVisual::default();
        // Multi-state plugin (e.g. Discord Mute) registers State 0 (unmuted) then State 1 (muted) on boot
        vis.state_media
            .insert(0, (Some("/tmp/unmuted.png".into()), Some(100)));
        vis.state_media
            .insert(1, (Some("/tmp/muted.png".into()), Some(100)));

        // Current state defaults to 0 -> must resolve Unmuted (NEVER overwritten by State 1!)
        assert_eq!(vis.active_media(), (Some("/tmp/unmuted.png".into()), Some(100)));

        // Live SetState(1) flips cleanly to Muted
        vis.current_state = 1;
        assert_eq!(vis.active_media(), (Some("/tmp/muted.png".into()), Some(100)));

        // Live SetState(0) flips back to Unmuted
        vis.current_state = 0;
        assert_eq!(vis.active_media(), (Some("/tmp/unmuted.png".into()), Some(100)));
    }

    #[test]
    fn copy_and_paste_shortcuts_respect_modifiers() {
        let ctrl = gtk::gdk::ModifierType::CONTROL_MASK;
        let none = gtk::gdk::ModifierType::empty();
        assert!(is_copy_shortcut(gtk::gdk::Key::c, ctrl));
        assert!(is_copy_shortcut(gtk::gdk::Key::C, ctrl));
        assert!(!is_copy_shortcut(gtk::gdk::Key::c, none));
        assert!(!is_copy_shortcut(
            gtk::gdk::Key::c,
            ctrl | gtk::gdk::ModifierType::SHIFT_MASK
        ));
        assert!(!is_copy_shortcut(
            gtk::gdk::Key::c,
            ctrl | gtk::gdk::ModifierType::ALT_MASK
        ));

        assert!(is_paste_shortcut(gtk::gdk::Key::v, ctrl));
        assert!(is_paste_shortcut(gtk::gdk::Key::V, ctrl));
        assert!(!is_paste_shortcut(gtk::gdk::Key::v, none));
        assert!(!is_paste_shortcut(
            gtk::gdk::Key::v,
            ctrl | gtk::gdk::ModifierType::SHIFT_MASK
        ));
    }

    #[test]
    fn copy_and_paste_target_rules_support_occupied_and_empty_and_enforce_guards() {
        let prof = Profile::new_for_device("Src", DeviceKind::StreamDeckXL);
        let obs_scene = KeyAction::new(
            "com_oparada_BallistaOBS",
            "OBS Studio",
            "com_oparada_BallistaOBS::SceneAction",
            "Scene",
        );
        let folder_back = KeyAction::new("ballista", "Ballista", "ballista.folder_back", "Back");
        let existing_key = KeyAction::new("test", "Test", "existing", "Old");

        // Copy rules
        let system_strip = KeyAction::new("system", "System", "touchscreen", "");
        let touch_pulse = KeyAction::new(
            "com_oparada_TouchBarInfo",
            "TouchPulse",
            "com_oparada_TouchBarInfo::TouchBarInfoAction",
            "TouchPulse",
        );
        assert!(can_copy_target(InspectorTarget::Key(0), Some(&obs_scene)));
        assert!(can_copy_target(InspectorTarget::Dial(1), Some(&obs_scene)));
        assert!(can_copy_target(InspectorTarget::Touchscreen, Some(&touch_pulse)));
        assert!(!can_copy_target(InspectorTarget::Touchscreen, Some(&system_strip)));
        assert!(!can_copy_target(InspectorTarget::Key(0), None));
        assert!(!can_copy_target(InspectorTarget::Key(0), Some(&folder_back)));

        let dual_clip = prof.copy_slot_action(&obs_scene, crate::native_sdk::TargetCaps::KEYS_AND_DIALS);
        let key_only_clip = prof.copy_slot_action(&obs_scene, crate::native_sdk::TargetCaps::KEYS_ONLY);
        let dial_only_clip = prof.copy_slot_action(&obs_scene, crate::native_sdk::TargetCaps::DIALS_ONLY);
        let strip_only_clip =
            prof.copy_slot_action(&touch_pulse, crate::native_sdk::TargetCaps::TOUCH_STRIP_ONLY);

        // Touch Strip clipboard pastes ONLY onto touchscreen devices and rejects keys/dials/non-touch decks
        assert!(can_paste_target(
            InspectorTarget::Touchscreen,
            DeviceKind::StreamDeckPlus,
            None,
            Some(&strip_only_clip),
        )
        .is_ok());
        assert!(can_paste_target(
            InspectorTarget::Touchscreen,
            DeviceKind::StreamDeckPlusXL,
            None,
            Some(&strip_only_clip),
        )
        .is_ok());
        assert!(can_paste_target(
            InspectorTarget::Touchscreen,
            DeviceKind::StreamDeckXL,
            None,
            Some(&strip_only_clip),
        )
        .is_err());
        assert!(can_paste_target(
            InspectorTarget::Touchscreen,
            DeviceKind::StreamDeckPlus,
            None,
            Some(&dual_clip),
        )
        .is_err());
        assert!(can_paste_target(
            InspectorTarget::Dial(0),
            DeviceKind::StreamDeckPlus,
            None,
            Some(&strip_only_clip),
        )
        .is_err());

        // Paste succeeds on both EMPTY and OCCUPIED keys and dials across devices
        assert!(can_paste_target(
            InspectorTarget::Key(3),
            DeviceKind::StreamDeckPlus,
            None,
            Some(&dual_clip),
        )
        .is_ok());
        assert!(can_paste_target(
            InspectorTarget::Key(3),
            DeviceKind::StreamDeckPlus,
            Some(&existing_key),
            Some(&dual_clip),
        )
        .is_ok());
        assert!(can_paste_target(
            InspectorTarget::Dial(2),
            DeviceKind::StreamDeckPlus,
            Some(&existing_key),
            Some(&dual_clip),
        )
        .is_ok());

        // Guards: folder_back, TargetCaps exclusivity, device bounds, empty clipboard
        assert!(can_paste_target(
            InspectorTarget::Key(0),
            DeviceKind::StreamDeckPlus,
            Some(&folder_back),
            Some(&dual_clip),
        )
        .is_err());
        assert!(can_paste_target(
            InspectorTarget::Dial(0),
            DeviceKind::StreamDeckPlus,
            None,
            Some(&key_only_clip),
        )
        .is_err());
        assert!(can_paste_target(
            InspectorTarget::Key(0),
            DeviceKind::StreamDeckPlus,
            None,
            Some(&dial_only_clip),
        )
        .is_err());
        assert!(can_paste_target(
            InspectorTarget::Key(25),
            DeviceKind::StreamDeckPlus,
            None,
            Some(&dual_clip),
        )
        .is_err());
        assert!(can_paste_target(
            InspectorTarget::Dial(0),
            DeviceKind::StreamDeckXL,
            None,
            Some(&dual_clip),
        )
        .is_err());
        assert!(can_paste_target(
            InspectorTarget::Key(0),
            DeviceKind::StreamDeckXL,
            None,
            None,
        )
        .is_err());
    }

    #[test]
    fn hidden_live_frames_are_device_scoped_cleared_on_page_switch_and_uuid_tagged() {
        let frame_obs = std::sync::Arc::new(vec![10u8; 16]);
        let frame_xl = std::sync::Arc::new(vec![20u8; 16]);

        stash_hidden_live_frame("DECK_PLUS", "key_0", "uuid-obs-scene".into(), frame_obs.clone(), 2, 2);
        stash_hidden_live_frame("DECK_XL", "key_0", "uuid-xl-key".into(), frame_xl.clone(), 2, 2);

        // Clearing DECK_PLUS (as sync_device_runtime does on TouchSwipe / SwitchPage)
        // must drop DECK_PLUS's stale frames without disturbing DECK_XL.
        clear_device_hidden_live_frames("DECK_PLUS");
        assert!(drain_device_hidden_live_frames("DECK_PLUS").is_empty());

        let xl_frames = drain_device_hidden_live_frames("DECK_XL");
        assert_eq!(xl_frames.len(), 1);
        assert_eq!(xl_frames[0].0, "key_0");
        assert_eq!(xl_frames[0].1, "uuid-xl-key");

        // Re-stash with UUID and verify slot-level clear_slot_transition also removes it
        stash_hidden_live_frame("DECK_PLUS", "key_1", "uuid-p2".into(), frame_obs, 2, 2);
        clear_slot_transition(&scoped_bridge_slot("DECK_PLUS", "key_1"));
        assert!(drain_device_hidden_live_frames("DECK_PLUS").is_empty());
    }

    #[test]
    fn smart_profile_switch_matches_linked_app_and_opening_page() {
        let mut default_p = Profile::new_for_device("Default Profile", DeviceKind::StreamDeckPlus);
        default_p.is_default = true;

        let mut obs_p = Profile::new_for_device("OBS Studio", DeviceKind::StreamDeckPlus);
        obs_p.add_page();
        obs_p.add_page();
        obs_p.set_linked_app(Some("com.obsproject.Studio".into()), Some("OBS Studio".into()));
        obs_p.smart_opening_page = Some(1);

        let profiles = vec![default_p.clone(), obs_p.clone()];
        let swm = HashMap::new();
        let obs_win = FocusedWindow {
            wm_class: "obs".into(),
            title: "OBS 30".into(),
            app_id: "com.obsproject.Studio.desktop".into(),
        };

        // Switching from Default into OBS triggers SwitchTo with opening_page = Some(1)
        let out = evaluate_smart_profile_switch(
            &profiles,
            DeviceKind::StreamDeckPlus,
            &default_p.id,
            &obs_win,
            &swm,
            true,
            false,
            true,
            false,
            false,
            false,
            None,
        );
        assert_eq!(
            out.decision,
            SmartSwitchDecision::SwitchTo {
                profile_id: obs_p.id.clone(),
                opening_page: Some(1),
            }
        );
        assert_eq!(out.matched_profile_name.as_deref(), Some("OBS Studio"));
        assert!(!out.clear_manual_override);

        // Already on OBS profile -> NoChange (preserves current page) while preserving matched subtitle
        let already = evaluate_smart_profile_switch(
            &profiles,
            DeviceKind::StreamDeckPlus,
            &obs_p.id,
            &obs_win,
            &swm,
            true,
            false,
            true,
            false,
            false,
            false,
            None,
        );
        assert_eq!(already.decision, SmartSwitchDecision::NoChange);
        assert_eq!(already.matched_profile_name.as_deref(), Some("OBS Studio"));
    }

    #[test]
    fn smart_profile_switch_return_to_default_and_self_focus_immunity() {
        let mut default_p = Profile::new_for_device("Default Profile", DeviceKind::StreamDeckPlus);
        default_p.is_default = true;
        let mut obs_p = Profile::new_for_device("OBS Studio", DeviceKind::StreamDeckPlus);
        obs_p.set_linked_app(Some("com.obsproject.Studio".into()), Some("OBS Studio".into()));
        let profiles = vec![default_p.clone(), obs_p.clone()];
        let swm = HashMap::new();

        // Focusing Ballista itself must NEVER fall back to Default even with return_to_default = true
        let ballista_win = FocusedWindow {
            wm_class: "ballista".into(),
            title: "Ballista Studio".into(),
            app_id: "io.github.oparada1988.Ballista.desktop".into(),
        };
        let self_out = evaluate_smart_profile_switch(
            &profiles,
            DeviceKind::StreamDeckPlus,
            &obs_p.id,
            &ballista_win,
            &swm,
            true,
            false,
            true,
            false,
            false,
            false,
            None,
        );
        assert_eq!(self_out.decision, SmartSwitchDecision::NoChange);

        // Unlinked app with return_to_default = true falls back to Default Profile
        let notes_win = FocusedWindow {
            wm_class: "gnome-text-editor".into(),
            title: "Notes".into(),
            app_id: "org.gnome.TextEditor.desktop".into(),
        };
        let ret_on = evaluate_smart_profile_switch(
            &profiles,
            DeviceKind::StreamDeckPlus,
            &obs_p.id,
            &notes_win,
            &swm,
            true,
            false,
            true,
            false,
            false,
            false,
            None,
        );
        assert_eq!(
            ret_on.decision,
            SmartSwitchDecision::SwitchTo {
                profile_id: default_p.id.clone(),
                opening_page: None,
            }
        );

        // Unlinked app with return_to_default = false stays on OBS profile
        let ret_off = evaluate_smart_profile_switch(
            &profiles,
            DeviceKind::StreamDeckPlus,
            &obs_p.id,
            &notes_win,
            &swm,
            true,
            false,
            false,
            false,
            false,
            false,
            None,
        );
        assert_eq!(ret_off.decision, SmartSwitchDecision::NoChange);
    }

    #[test]
    fn smart_profile_switch_respects_manual_override_and_clears_on_app_change() {
        let mut default_p = Profile::new_for_device("Default Profile", DeviceKind::StreamDeckPlus);
        default_p.is_default = true;
        let mut obs_p = Profile::new_for_device("OBS Studio", DeviceKind::StreamDeckPlus);
        obs_p.set_linked_app(Some("com.obsproject.Studio".into()), Some("OBS Studio".into()));
        let mut code_p = Profile::new_for_device("VS Code", DeviceKind::StreamDeckPlus);
        code_p.set_linked_app(Some("code".into()), Some("Visual Studio Code".into()));
        let profiles = vec![default_p.clone(), obs_p.clone(), code_p.clone()];
        let swm = HashMap::new();

        let obs_win = FocusedWindow {
            wm_class: "obs".into(),
            title: "OBS".into(),
            app_id: "com.obsproject.Studio.desktop".into(),
        };
        // User manually switched to Default while OBS is focused -> override holds while still in OBS
        let held = evaluate_smart_profile_switch(
            &profiles,
            DeviceKind::StreamDeckPlus,
            &default_p.id,
            &obs_win,
            &swm,
            true,
            false,
            true,
            false,
            false,
            false,
            Some("com.obsproject.studio"),
        );
        assert_eq!(held.decision, SmartSwitchDecision::NoChange);
        assert!(!held.clear_manual_override);

        // User Alt-Tabs to VS Code -> override clears and switches to VS Code profile
        let code_win = FocusedWindow {
            wm_class: "code".into(),
            title: "Ballista - VS Code".into(),
            app_id: "code.desktop".into(),
        };
        let cleared = evaluate_smart_profile_switch(
            &profiles,
            DeviceKind::StreamDeckPlus,
            &default_p.id,
            &code_win,
            &swm,
            true,
            false,
            true,
            false,
            false,
            false,
            Some("com.obsproject.studio"),
        );
        assert!(cleared.clear_manual_override);
        assert_eq!(
            cleared.decision,
            SmartSwitchDecision::SwitchTo {
                profile_id: code_p.id,
                opening_page: None,
            }
        );
    }

    #[test]
    fn smart_profile_switch_respects_power_sleep_pause_and_multi_deck_independence() {
        let mut plus_default = Profile::new_for_device("Default+", DeviceKind::StreamDeckPlus);
        plus_default.is_default = true;
        let mut plus_obs = Profile::new_for_device("OBS+", DeviceKind::StreamDeckPlus);
        plus_obs.set_linked_app(Some("com.obsproject.Studio".into()), Some("OBS Studio".into()));

        let mut xl_default = Profile::new_for_device("Default XL", DeviceKind::StreamDeckXL);
        xl_default.is_default = true;
        let mut xl_obs = Profile::new_for_device("OBS XL", DeviceKind::StreamDeckXL);
        xl_obs.set_linked_app(Some("com.obsproject.Studio".into()), Some("OBS Studio".into()));

        let profiles = vec![
            plus_default.clone(),
            plus_obs.clone(),
            xl_default.clone(),
            xl_obs.clone(),
        ];
        let swm = HashMap::new();
        let obs_win = FocusedWindow {
            wm_class: "obs".into(),
            title: "OBS".into(),
            app_id: "com.obsproject.Studio.desktop".into(),
        };

        // Disabled deck, globally paused, sleeping deck, locked screen, or system suspend all yield NoChange
        for (enabled, paused, deck_sleep, locked, sys_sleep) in [
            (false, false, false, false, false),
            (true, true, false, false, false),
            (true, false, true, false, false),
            (true, false, false, true, false),
            (true, false, false, false, true),
        ] {
            let res = evaluate_smart_profile_switch(
                &profiles,
                DeviceKind::StreamDeckPlus,
                &plus_default.id,
                &obs_win,
                &swm,
                enabled,
                paused,
                true,
                deck_sleep,
                locked,
                sys_sleep,
                None,
            );
            assert_eq!(res.decision, SmartSwitchDecision::NoChange);
        }

        // Multi-deck independence: Stream Deck + enabled switches to OBS+, XL disabled stays on Default XL
        let plus_res = evaluate_smart_profile_switch(
            &profiles,
            DeviceKind::StreamDeckPlus,
            &plus_default.id,
            &obs_win,
            &swm,
            true,
            false,
            true,
            false,
            false,
            false,
            None,
        );
        let xl_res = evaluate_smart_profile_switch(
            &profiles,
            DeviceKind::StreamDeckXL,
            &xl_default.id,
            &obs_win,
            &swm,
            false,
            false,
            true,
            false,
            false,
            false,
            None,
        );
        assert_eq!(
            plus_res.decision,
            SmartSwitchDecision::SwitchTo {
                profile_id: plus_obs.id,
                opening_page: None,
            }
        );
        assert_eq!(xl_res.decision, SmartSwitchDecision::NoChange);
    }
}
