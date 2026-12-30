#![allow(deprecated)]

use crate::core::focus_monitor::{
    enable_gnome_extension, enable_gnome_user_extensions, install_gnome_extension_hybrid,
};
use crate::core::network_deck::{
    discover_network_docks, normalize_endpoint, probe_endpoint, DiscoveredNetworkDock,
};
use crate::core::{
    autostart, ConnectedDevice, DesktopBackend, ExtensionInstallOutcome, FocusMonitor,
    FocusMonitorStatus, HardwareManager, InstalledApp, PluginManager,
};
use crate::models::{
    ensure_default_profile_for_device, is_self_ballista_window, resolve_default_profile_id,
    set_default_profile, AppTheme, CloseBehavior, DeviceKind, Profile, ProfileStore, WindowState,
};
use adw::prelude::*;
use adw::{
    ActionRow, ComboRow, EntryRow, ExpanderRow, PreferencesGroup, PreferencesPage,
    PreferencesWindow, SwitchRow, Toast,
};
use gdk_pixbuf::prelude::PixbufLoaderExt;
use gtk::gdk;
use gtk::gio;
use gtk::{
    Adjustment, Box, Button, Image, Label, ListBox, Orientation, Popover, ScrolledWindow,
    SearchEntry, Spinner,
};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone)]
pub struct SmartProfilesSettingsContext {
    pub focus_monitor: Rc<RefCell<Option<Rc<FocusMonitor>>>>,
    pub plugin_manager: Rc<RefCell<PluginManager>>,
    pub on_smart_settings_changed: Rc<dyn Fn()>,
    pub status_refresh_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

const BALLISTA_ICON_SVG: &[u8] =
    include_bytes!("../../resources/icons/hicolor/scalable/apps/io.github.oparada1988.Ballista.svg");
const BALLISTA_GITHUB_URL: &str = "https://github.com/oparada1988/Ballista";
const BALLISTA_DISCORD_URL: &str = "https://discord.gg/KJZVZvxSDE";
const BALLISTA_MARKET_URL: &str = "https://github.com/oparada1988/Ballista-Market";

/// Defers destructive GTK4 container rebuilds (`ListBox::remove`, `Box::remove`) to the next
/// GLib main-loop idle tick, coalescing multiple requests within the same event turn.
/// Destroying widgets synchronously inside their own `clicked`, `activate`, `notify::active`,
/// or `Popover` child handlers can free `GObject`s while GTK4 is still unwinding gesture,
/// popdown, and focus-restoration paths (SIGSEGV in `g_type_check_instance_is_fundamentally_a`).
fn schedule_deferred_rebuild(
    cell: &Rc<RefCell<Option<Rc<dyn Fn()>>>>,
    pending: &Rc<Cell<bool>>,
) {
    if pending.replace(true) {
        return;
    }
    let cell_c = cell.clone();
    let pending_c = pending.clone();
    glib::idle_add_local_once(move || {
        pending_c.set(false);
        let f_opt = cell_c.borrow().clone();
        if let Some(f) = f_opt {
            f();
        }
    });
}

/// Formats Ballista's `stable.beta.alpha` version string into `(version, stage_label)`.
/// Example: `0.1.0` -> `("0.1.0", "Beta 1")`.
fn format_ballista_version(raw: &str) -> (String, String) {
    let clean = raw.trim();
    let mut parts = clean.split('.').filter_map(|p| p.parse::<u32>().ok());
    let stable = parts.next().unwrap_or(0);
    let beta = parts.next().unwrap_or(0);
    let alpha = parts.next().unwrap_or(0);

    let stage = if stable > 0 {
        if beta > 0 && alpha > 0 {
            format!("Stable {stable} · Beta {beta} · Alpha {alpha}")
        } else if beta > 0 {
            format!("Stable {stable} · Beta {beta}")
        } else if alpha > 0 {
            format!("Stable {stable} · Alpha {alpha}")
        } else {
            "Stable".to_string()
        }
    } else if beta > 0 {
        if alpha > 0 {
            format!("Beta {beta} · Alpha {alpha}")
        } else {
            format!("Beta {beta}")
        }
    } else if alpha > 0 {
        format!("Alpha {alpha}")
    } else {
        "Pre-Alpha".to_string()
    };

    (format!("{stable}.{beta}.{alpha}"), stage)
}

fn load_ballista_about_icon(display_px: i32) -> Image {
    let render_px = (display_px * 2).max(96);
    let loader = gdk_pixbuf::PixbufLoader::with_mime_type("image/svg+xml")
        .unwrap_or_else(|_| gdk_pixbuf::PixbufLoader::new());
    loader.set_size(render_px, render_px);
    if loader.write(BALLISTA_ICON_SVG).is_ok() && loader.close().is_ok() {
        if let Some(pb) = loader.pixbuf() {
            let tex = gdk::Texture::for_pixbuf(&pb);
            let img = Image::from_paintable(Some(&tex));
            img.set_pixel_size(display_px);
            return img;
        }
    }
    let fallback = Image::from_icon_name("io.github.oparada1988.Ballista");
    fallback.set_pixel_size(display_px);
    fallback
}

fn build_device_display_labels(devs: &[ConnectedDevice]) -> Vec<String> {
    if devs.is_empty() {
        return vec!["No Devices Detected (Simulated)".into()];
    }
    let mut model_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for d in devs {
        *model_counts.entry(d.name.clone()).or_insert(0) += 1;
    }
    let mut model_indices: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut labels = Vec::with_capacity(devs.len());
    for d in devs {
        let count = *model_counts.get(&d.name).unwrap_or(&1);
        if count > 1 {
            let idx = model_indices.entry(d.name.clone()).or_insert(0);
            *idx += 1;
            labels.push(format!("{} #{}", d.name, idx));
        } else {
            labels.push(d.name.clone());
        }
    }
    labels
}

pub fn create_settings_window(
    parent: &impl IsA<gtk::Window>,
    hardware_manager: Rc<RefCell<HardwareManager>>,
    connected_devices: Rc<RefCell<Vec<ConnectedDevice>>>,
    active_device_idx: usize,
    profiles: Rc<RefCell<Vec<Profile>>>,
    active_profile_id: Rc<RefCell<String>>,
    active_by_device: Rc<RefCell<std::collections::HashMap<String, String>>>,
    on_profile_updated: Rc<dyn Fn()>,
    on_devices_refreshed: Option<Rc<dyn Fn()>>,
    external_refresh_slot: Option<Rc<RefCell<Option<Rc<dyn Fn()>>>>>,
    on_check_plugin_updates: Option<
        Rc<dyn Fn(std::boxed::Box<dyn Fn(Vec<crate::ui::store::PluginUpdateSummary>)>)>,
    >,
    smart_ctx: Option<SmartProfilesSettingsContext>,
) -> PreferencesWindow {
    let window = PreferencesWindow::builder()
        .title("Preferences")
        .transient_for(parent)
        .modal(true)
        .default_width(680)
        .default_height(640)
        .build();

    window.add_css_class("ballista-modal");
    window.add_css_class("ballista-midnight-window");

    // ===================== Page 1: Decks =====================
    let decks_page = PreferencesPage::builder()
        .title("Decks")
        .icon_name("input-gaming-symbolic")
        .build();

    let hardware_group = PreferencesGroup::builder()
        .title("Hardware Configuration")
        .description("Adjust connected Stream Deck parameters in real-time")
        .build();

    let devs = connected_devices.borrow();
    let initial_idx = if active_device_idx < devs.len() { active_device_idx } else { 0 };
    let initial_dev = devs.get(initial_idx).cloned();
    let dev_names = build_device_display_labels(&devs);
    let main_window_dev_kind = initial_dev.as_ref().map(|d| d.kind).unwrap_or(DeviceKind::StreamDeckPlus);
    drop(devs);

    // 1. Device Selection Dropdown (Actual connected hardware)
    // Settings has its OWN target device selection; it does NOT alter the main studio GUI canvas!
    let dev_row = ActionRow::builder()
        .title("Stream Deck Device")
        .subtitle("Active hardware controller")
        .build();
    let dev_names_str: Vec<&str> = dev_names.iter().map(|s| s.as_str()).collect();
    let dev_dropdown = gtk::DropDown::from_strings(&dev_names_str);
    dev_dropdown.set_valign(gtk::Align::Center);
    if initial_idx < dev_names.len() {
        dev_dropdown.set_selected(initial_idx as u32);
    }
    dev_row.add_suffix(&dev_dropdown);
    hardware_group.add(&dev_row);

    // Settings-local device path & stable key tracker for brightness and name
    let settings_device_path = Rc::new(RefCell::new(initial_dev.as_ref().map(|d| d.dev_path.clone())));
    let settings_device_key = Rc::new(RefCell::new(initial_dev.as_ref().map(|d| d.stable_key())));

    // 2. Custom Device Name Entry (Matching Mockup)
    let initial_name = initial_dev
        .as_ref()
        .map(|d| d.name.as_str())
        .unwrap_or("No Device Connected");
    let name_row = EntryRow::builder()
        .title("Device Name")
        .text(initial_name)
        .show_apply_button(true)
        .sensitive(initial_dev.is_some())
        .build();
    hardware_group.add(&name_row);

    // Save custom device name on apply
    let dev_key_name = settings_device_key.clone();
    let cb_name = on_devices_refreshed.clone();
    name_row.connect_apply(move |row| {
        let new_name = row.text().trim().to_string();
        if let Some(ref skey) = *dev_key_name.borrow() {
            let mut s = WindowState::load_cached();
            s.set_name_for(skey, &new_name);
            s.save();

            if let Some(ref cb) = cb_name {
                cb();
            }
        }
    });

    // 3. Brightness Adjustment Slider (persisted per device in WindowState::device_brightness)
    let initial_bright = initial_dev
        .as_ref()
        .map(|d| WindowState::load_cached().brightness_for(&d.stable_key()) as f64)
        .unwrap_or(80.0);
    let brightness_adj = Adjustment::new(initial_bright, 0.0, 100.0, 5.0, 10.0, 0.0);
    let syncing_bright = Rc::new(std::cell::Cell::new(false));

    let brightness_row = ActionRow::builder()
        .title("Brightness")
        .subtitle("Adjust physical hardware backlight intensity")
        .build();

    let bright_box = Box::new(Orientation::Horizontal, 10);
    bright_box.set_valign(gtk::Align::Center);
    bright_box.set_hexpand(true);

    let icon_dim = Image::from_icon_name("display-brightness-low-symbolic");
    icon_dim.set_pixel_size(18);
    icon_dim.add_css_class("dim-label");

    let scale = gtk::Scale::builder()
        .orientation(Orientation::Horizontal)
        .adjustment(&brightness_adj)
        .hexpand(true)
        .draw_value(false)
        .sensitive(initial_dev.is_some())
        .build();
    scale.set_size_request(220, -1);

    let icon_bright = Image::from_icon_name("display-brightness-high-symbolic");
    icon_bright.set_pixel_size(18);
    icon_bright.add_css_class("dim-label");

    // Shared helper to sync Settings-local device fields for a given dropdown index.
    // DOES NOT touch the main application GUI device or canvas.
    let sync_selected_device_fields: Rc<dyn Fn(usize)> = {
        let act_path_for_dev = settings_device_path.clone();
        let act_key_for_dev = settings_device_key.clone();
        let conn_devs_for_dd = connected_devices.clone();
        let name_row_clone = name_row.clone();
        let scale_clone = scale.clone();
        let bright_adj_dd = brightness_adj.clone();
        let sync_bright_dd = syncing_bright.clone();
        Rc::new(move |new_idx: usize| {
            let devs = conn_devs_for_dd.borrow();
            if let Some(dev) = devs.get(new_idx) {
                *act_path_for_dev.borrow_mut() = Some(dev.dev_path.clone());
                let skey = dev.stable_key();
                *act_key_for_dev.borrow_mut() = Some(skey.clone());
                name_row_clone.set_sensitive(true);
                name_row_clone.set_text(&dev.name);
                scale_clone.set_sensitive(true);
                let saved_b = WindowState::load_cached().brightness_for(&skey) as f64;
                sync_bright_dd.set(true);
                bright_adj_dd.set_value(saved_b);
                sync_bright_dd.set(false);
            } else {
                *act_path_for_dev.borrow_mut() = None;
                *act_key_for_dev.borrow_mut() = None;
                name_row_clone.set_sensitive(false);
                name_row_clone.set_text("No Device Connected");
                scale_clone.set_sensitive(false);
            }
        })
    };

    {
        let sync_fields = sync_selected_device_fields.clone();
        dev_dropdown.connect_selected_notify(move |dd| {
            sync_fields(dd.selected() as usize);
        });
    }

    let hw_bright = hardware_manager.clone();
    let dev_bright = settings_device_path.clone();
    let dev_key_bright = settings_device_key.clone();
    let sync_bright_chg = syncing_bright.clone();
    brightness_adj.connect_value_changed(move |adj| {
        if sync_bright_chg.get() {
            return;
        }
        let val = adj.value() as u8;
        if let Some(ref path) = *dev_bright.borrow() {
            let _ = hw_bright.borrow().set_brightness(path, val);
        }
        if let Some(ref skey) = *dev_key_bright.borrow() {
            let skey_owned = skey.clone();
            WindowState::mutate_debounced(move |st| {
                st.set_brightness_for(&skey_owned, val);
            });
        }
    });

    bright_box.append(&icon_dim);
    bright_box.append(&scale);
    bright_box.append(&icon_bright);
    brightness_row.add_suffix(&bright_box);
    hardware_group.add(&brightness_row);

    decks_page.add(&hardware_group);

    // ===================== Network Devices Group =====================
    let network_group = PreferencesGroup::builder()
        .title("Network Devices")
        .description("Discover and pair Stream Decks connected via network dock or satellite")
        .build();

    let scan_row = ActionRow::builder()
        .title("Scan for Network Devices")
        .subtitle("Probe local subnet for network docks (TCP 5343)")
        .build();

    let scan_box = Box::new(Orientation::Horizontal, 8);
    scan_box.set_valign(gtk::Align::Center);

    let scan_spinner = gtk::Spinner::new();
    scan_spinner.set_visible(false);

    let scan_button = Button::with_label("Scan");
    scan_button.add_css_class("suggested-action");

    scan_box.append(&scan_spinner);
    scan_box.append(&scan_button);
    scan_row.add_suffix(&scan_box);
    network_group.add(&scan_row);

    // Manual Add Row
    let manual_row = ActionRow::builder()
        .title("Add Device Manually")
        .subtitle("Enter IP address and port (e.g., 192.168.1.50:5343)")
        .build();

    let manual_box = Box::new(Orientation::Horizontal, 8);
    manual_box.set_valign(gtk::Align::Center);

    let manual_entry = gtk::Entry::builder()
        .placeholder_text("192.168.1.50:5343")
        .width_chars(20)
        .build();

    let manual_spinner = gtk::Spinner::new();
    manual_spinner.set_visible(false);

    let add_button = Button::with_label("Connect");
    add_button.add_css_class("flat");

    manual_box.append(&manual_entry);
    manual_box.append(&manual_spinner);
    manual_box.append(&add_button);
    manual_row.add_suffix(&manual_box);
    network_group.add(&manual_row);

    // Discovered / Connected list box
    let net_list_box = ListBox::new();
    net_list_box.add_css_class("boxed-list");
    network_group.add(&net_list_box);

    let discovered_docks: Rc<RefCell<Vec<DiscoveredNetworkDock>>> = Rc::new(RefCell::new(Vec::new()));
    let is_scanning = Rc::new(Cell::new(false));
    let status_notice: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    // Shared helper to refresh the Settings-local Device dropdown from `connected_devices`
    let sync_settings_device_dropdown: Rc<dyn Fn()> = {
        let conn_devs = connected_devices.clone();
        let dev_dd = dev_dropdown.clone();
        let sel_key = settings_device_key.clone();
        let sync_fields = sync_selected_device_fields.clone();
        Rc::new(move || {
            let devs = conn_devs.borrow();
            let prev_key = sel_key.borrow().clone();
            let labels = build_device_display_labels(&devs);
            let next_idx = prev_key
                .as_deref()
                .and_then(|pk| devs.iter().position(|d| d.stable_key() == pk))
                .unwrap_or(0);
            drop(devs);

            let str_refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
            let str_list = gtk::StringList::new(&str_refs);
            dev_dd.set_model(Some(&str_list));
            if next_idx < labels.len() {
                dev_dd.set_selected(next_idx as u32);
            }
            // Always refresh path/key/name/brightness even if selected index stayed 0
            sync_fields(next_idx);
        })
    };

    // Self-referential holder so row callbacks (Connect / Forget) can re-render the list safely
    // on the next main-loop idle tick without destroying widgets mid-signal.
    let refresh_net_list_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let refresh_net_list_pending = Rc::new(Cell::new(false));

    let refresh_net_list: Rc<dyn Fn()> = {
        let list_box = net_list_box.clone();
        let conn_devs = connected_devices.clone();
        let on_dev_ref = on_devices_refreshed.clone();
        let sync_dd = sync_settings_device_dropdown.clone();
        let disc_docks = discovered_docks.clone();
        let scanning_flag = is_scanning.clone();
        let notice_ref = status_notice.clone();
        let self_cell = refresh_net_list_cell.clone();
        let self_pending = refresh_net_list_pending.clone();

        Rc::new(move || {
            while let Some(child) = list_box.first_child() {
                list_box.remove(&child);
            }

            let st = WindowState::load_cached();
            let paired_endpoints: Vec<String> = st
                .paired_network_decks
                .iter()
                .filter_map(|e| normalize_endpoint(e))
                .collect();
            let discovered = disc_docks.borrow().clone();

            // 1. Optional error / status notice banner (e.g. failed manual connect)
            if let Some(ref msg) = *notice_ref.borrow() {
                let notice_row = ActionRow::builder()
                    .title("Connection Unreachable")
                    .subtitle(msg)
                    .icon_name("dialog-warning-symbolic")
                    .build();
                let dismiss_btn = Button::from_icon_name("window-close-symbolic");
                dismiss_btn.add_css_class("flat");
                dismiss_btn.set_valign(gtk::Align::Center);
                let n_clr = notice_ref.clone();
                let sc_clr = self_cell.clone();
                let sp_clr = self_pending.clone();
                dismiss_btn.connect_clicked(move |_| {
                    *n_clr.borrow_mut() = None;
                    schedule_deferred_rebuild(&sc_clr, &sp_clr);
                });
                notice_row.add_suffix(&dismiss_btn);
                list_box.append(&notice_row);
            }

            // 2. Paired Network Docks (always show truthful live status: Paired / Idle / Offline)
            for ep_str in &paired_endpoints {
                let net_path = PathBuf::from(format!("net://{ep_str}"));
                let devs = conn_devs.borrow();
                let matched_dev = devs.iter().find(|d| d.dev_path == net_path).cloned();
                drop(devs);

                let matched_disc = discovered.iter().find(|d| &d.endpoint == ep_str);
                let (subtitle, badge_text, badge_css) = if let Some(dev) = matched_dev {
                    let serial_str = dev.serial.as_deref().unwrap_or("N/A");
                    (
                        format!(
                            "Docked: {} · S/N: {} · Active in Device Selector",
                            dev.name, serial_str
                        ),
                        "Paired",
                        "success",
                    )
                } else if matched_disc.is_some() {
                    (
                        "Online on LAN · No Stream Deck docked".to_string(),
                        "Idle",
                        "dim-label",
                    )
                } else {
                    (
                        "Offline · Not detected on LAN".to_string(),
                        "Offline",
                        "dim-label",
                    )
                };

                let row = ActionRow::builder()
                    .title(format!("Elgato Network Dock ({ep_str})"))
                    .subtitle(subtitle)
                    .icon_name("network-wired-symbolic")
                    .build();

                let btn_box = Box::new(Orientation::Horizontal, 6);
                btn_box.set_valign(gtk::Align::Center);

                let badge = gtk::Label::new(Some(badge_text));
                badge.add_css_class(badge_css);
                btn_box.append(&badge);

                let remove_btn = Button::from_icon_name("user-trash-symbolic");
                remove_btn.add_css_class("flat");
                remove_btn.set_tooltip_text(Some("Disconnect & Forget Device"));

                let ep_rem = ep_str.clone();
                let cb_rem = on_dev_ref.clone();
                let sync_dd_rem = sync_dd.clone();
                let sc_rem = self_cell.clone();
                let sp_rem = self_pending.clone();
                remove_btn.connect_clicked(move |_| {
                    let mut s = WindowState::load_cached();
                    s.paired_network_decks
                        .retain(|x| normalize_endpoint(x).as_deref() != Some(ep_rem.as_str()));
                    s.save();

                    if let Some(ref cb) = cb_rem {
                        cb();
                    }
                    sync_dd_rem();
                    schedule_deferred_rebuild(&sc_rem, &sp_rem);
                });

                btn_box.append(&remove_btn);
                row.add_suffix(&btn_box);
                list_box.append(&row);
            }

            // 3. Unpaired Live Network Docks discovered on LAN via CORA scan
            let mut unpaired_count = 0usize;
            for dock in &discovered {
                if paired_endpoints.iter().any(|p| p == &dock.endpoint) {
                    continue;
                }
                unpaired_count += 1;
                let subtitle = if dock.kind.is_some() {
                    match dock.serial.as_deref() {
                        Some(sn) => format!("Discovered on LAN · {} · S/N: {}", dock.model_name, sn),
                        None => format!("Discovered on LAN · {}", dock.model_name),
                    }
                } else {
                    "Discovered on LAN · No Stream Deck currently docked".to_string()
                };

                let row = ActionRow::builder()
                    .title(format!("Elgato Network Dock ({})", dock.endpoint))
                    .subtitle(subtitle)
                    .icon_name("network-wired-symbolic")
                    .build();

                let pair_btn = Button::with_label("Connect");
                pair_btn.add_css_class("suggested-action");
                pair_btn.set_valign(gtk::Align::Center);

                let ep_pair = dock.endpoint.clone();
                let cb_pair = on_dev_ref.clone();
                let sync_dd_pair = sync_dd.clone();
                let sc_pair = self_cell.clone();
                let sp_pair = self_pending.clone();
                let n_pair = notice_ref.clone();
                pair_btn.connect_clicked(move |_| {
                    *n_pair.borrow_mut() = None;
                    let mut s = WindowState::load_cached();
                    if !s
                        .paired_network_decks
                        .iter()
                        .any(|x| normalize_endpoint(x).as_deref() == Some(ep_pair.as_str()))
                    {
                        s.paired_network_decks.push(ep_pair.clone());
                        s.save();
                    }
                    if let Some(ref cb) = cb_pair {
                        cb();
                    }
                    sync_dd_pair();
                    schedule_deferred_rebuild(&sc_pair, &sp_pair);
                });

                row.add_suffix(&pair_btn);
                list_box.append(&row);
            }

            // 4. Honest Empty State when nothing is paired and nothing answered on LAN
            if paired_endpoints.is_empty() && unpaired_count == 0 {
                let (title, subtitle, icon) = if scanning_flag.get() {
                    (
                        "Scanning local network...",
                        "Probing LAN subnets for Elgato Network Docks (TCP 5343)",
                        "network-wired-acquiring-symbolic",
                    )
                } else {
                    (
                        "No network docks detected",
                        "Connect an Elgato Network Dock to your network and click Scan, or enter its IP above",
                        "network-wired-disconnected-symbolic",
                    )
                };
                let empty_row = ActionRow::builder()
                    .title(title)
                    .subtitle(subtitle)
                    .icon_name(icon)
                    .build();
                empty_row.set_activatable(false);
                list_box.append(&empty_row);
            }
        })
    };
    *refresh_net_list_cell.borrow_mut() = Some(refresh_net_list.clone());

    // Register external hotplug refresh hook so Preferences updates live when USB devices are plugged/unplugged
    if let Some(ref slot) = external_refresh_slot {
        let sync_dd_ext = sync_settings_device_dropdown.clone();
        let net_cell_ext = refresh_net_list_cell.clone();
        let net_pend_ext = refresh_net_list_pending.clone();
        *slot.borrow_mut() = Some(Rc::new(move || {
            sync_dd_ext();
            schedule_deferred_rebuild(&net_cell_ext, &net_pend_ext);
        }));
    }

    // Async real LAN scan launcher (used on Scan button click and automatically on Preferences open)
    let start_lan_scan: Rc<dyn Fn()> = {
        let spin_c = scan_spinner.clone();
        let btn_c = scan_button.clone();
        let scanning_c = is_scanning.clone();
        let disc_c = discovered_docks.clone();
        let notice_c = status_notice.clone();
        let net_cell_c = refresh_net_list_cell.clone();
        let net_pend_c = refresh_net_list_pending.clone();
        let cb_c = on_devices_refreshed.clone();
        let sync_dd_c = sync_settings_device_dropdown.clone();

        Rc::new(move || {
            if scanning_c.get() {
                return;
            }
            scanning_c.set(true);
            *notice_c.borrow_mut() = None;
            spin_c.set_visible(true);
            spin_c.start();
            btn_c.set_sensitive(false);
            schedule_deferred_rebuild(&net_cell_c, &net_pend_c);

            let (tx, rx) = async_channel::bounded::<Vec<DiscoveredNetworkDock>>(1);
            std::thread::spawn(move || {
                let found = discover_network_docks();
                let _ = tx.send_blocking(found);
            });

            let spin_done = spin_c.clone();
            let btn_done = btn_c.clone();
            let scanning_done = scanning_c.clone();
            let disc_done = disc_c.clone();
            let net_cell_done = net_cell_c.clone();
            let net_pend_done = net_pend_c.clone();
            let cb_done = cb_c.clone();
            let sync_dd_done = sync_dd_c.clone();

            glib::spawn_future_local(async move {
                if let Ok(found) = rx.recv().await {
                    *disc_done.borrow_mut() = found;
                }
                scanning_done.set(false);
                spin_done.stop();
                spin_done.set_visible(false);
                btn_done.set_sensitive(true);

                // If any paired docks exist, refresh hardware state so offline/online changes sync
                if !WindowState::load_cached().paired_network_decks.is_empty() {
                    if let Some(ref cb) = cb_done {
                        cb();
                    }
                    sync_dd_done();
                }
                schedule_deferred_rebuild(&net_cell_done, &net_pend_done);
            });
        })
    };

    // Kick off a live LAN scan immediately when Preferences opens (never shows stale hardcoded IPs)
    start_lan_scan();

    // Hook up manual Add / Connect button (probes endpoint first — never pairs dead IPs blindly)
    let man_entry_clone = manual_entry.clone();
    let add_btn_clone = add_button.clone();
    let spin_man = manual_spinner.clone();
    let cb_man = on_devices_refreshed.clone();
    let sync_dd_man = sync_settings_device_dropdown.clone();
    let disc_man = discovered_docks.clone();
    let notice_man = status_notice.clone();
    let net_cell_man = refresh_net_list_cell.clone();
    let net_pend_man = refresh_net_list_pending.clone();

    {
        let btn_enter = add_button.clone();
        manual_entry.connect_activate(move |_| {
            if btn_enter.is_sensitive() {
                btn_enter.emit_clicked();
            }
        });
    }

    add_button.connect_clicked(move |_| {
        let Some(target_ep) = normalize_endpoint(&man_entry_clone.text()) else {
            *notice_man.borrow_mut() = Some(
                "Enter a valid host or IP address (e.g., 192.168.1.50 or 192.168.1.50:5343).".into(),
            );
            schedule_deferred_rebuild(&net_cell_man, &net_pend_man);
            return;
        };

        add_btn_clone.set_sensitive(false);
        spin_man.set_visible(true);
        spin_man.start();
        *notice_man.borrow_mut() = None;

        let (tx, rx) = async_channel::bounded::<Option<DiscoveredNetworkDock>>(1);
        let probe_ep = target_ep.clone();
        std::thread::spawn(move || {
            let res = probe_endpoint(&probe_ep, Duration::from_millis(800));
            let _ = tx.send_blocking(res);
        });

        let entry_done = man_entry_clone.clone();
        let btn_done = add_btn_clone.clone();
        let spin_done = spin_man.clone();
        let cb_done = cb_man.clone();
        let sync_dd_done = sync_dd_man.clone();
        let disc_done = disc_man.clone();
        let notice_done = notice_man.clone();
        let net_cell_done = net_cell_man.clone();
        let net_pend_done = net_pend_man.clone();

        glib::spawn_future_local(async move {
            let probe_res = rx.recv().await.ok().flatten();
            spin_done.stop();
            spin_done.set_visible(false);
            btn_done.set_sensitive(true);

            if let Some(dock) = probe_res {
                entry_done.set_text("");
                {
                    let mut list = disc_done.borrow_mut();
                    list.retain(|d| d.endpoint != dock.endpoint);
                    list.push(dock.clone());
                }
                let mut s = WindowState::load_cached();
                if !s
                    .paired_network_decks
                    .iter()
                    .any(|x| normalize_endpoint(x).as_deref() == Some(dock.endpoint.as_str()))
                {
                    s.paired_network_decks.push(dock.endpoint.clone());
                    s.save();
                }
                if let Some(ref cb) = cb_done {
                    cb();
                }
                sync_dd_done();
            } else {
                *notice_done.borrow_mut() = Some(format!(
                    "Could not reach {target_ep}. Ensure the Network Dock is powered on and connected to your LAN."
                ));
            }

            schedule_deferred_rebuild(&net_cell_done, &net_pend_done);
        });
    });

    // Connect scan button action to real async LAN discovery
    let scan_trigger = start_lan_scan.clone();
    scan_button.connect_clicked(move |_| {
        scan_trigger();
    });

    decks_page.add(&network_group);
    window.add(&decks_page);

    // ===================== Page 2: Profiles (Device-Specific + Smart Profiles) =====================
    let profiles_page = PreferencesPage::builder()
        .title("Profiles")
        .icon_name("view-list-bullet-symbolic")
        .build();

    let dev_profile_group = PreferencesGroup::builder()
        .title("Device Profiles")
        .description("Profiles are device-specific based on hardware key layouts and dial capabilities")
        .build();

    // Device selector dropdown in Profiles tab — tracks each connected deck individually
    // so Smart Profile settings persist cleanly per physical device.
    let dev_select_row = ActionRow::builder()
        .title("Target Device")
        .subtitle("Select hardware model to manage its profiles")
        .build();

    let target_dev_choices: Vec<(DeviceKind, String, String)> = {
        let devs_lock = connected_devices.borrow();
        if devs_lock.is_empty() {
            vec![(
                main_window_dev_kind,
                format!("{main_window_dev_kind:?}"),
                format!("Simulated {}", main_window_dev_kind.name()),
            )]
        } else {
            let labels = build_device_display_labels(&devs_lock);
            devs_lock
                .iter()
                .zip(labels.into_iter())
                .map(|(d, lbl)| (d.kind, d.stable_key(), lbl))
                .collect()
        }
    };

    let target_names: Vec<&str> = target_dev_choices
        .iter()
        .map(|(_, _, label)| label.as_str())
        .collect();
    let target_dev_dropdown = gtk::DropDown::from_strings(&target_names);
    target_dev_dropdown.set_valign(gtk::Align::Center);

    let main_window_dev_key = initial_dev
        .as_ref()
        .map(|d| d.stable_key())
        .unwrap_or_else(|| format!("{main_window_dev_kind:?}"));
    let initial_pos = target_dev_choices
        .iter()
        .position(|(_, skey, _)| *skey == main_window_dev_key)
        .unwrap_or(0);
    target_dev_dropdown.set_selected(initial_pos as u32);
    dev_select_row.add_suffix(&target_dev_dropdown);
    dev_profile_group.add(&dev_select_row);

    profiles_page.add(&dev_profile_group);

    let selected_device_kind = Rc::new(RefCell::new(
        target_dev_choices
            .get(initial_pos)
            .map(|(k, _, _)| *k)
            .unwrap_or(main_window_dev_kind),
    ));
    let selected_device_key = Rc::new(RefCell::new(
        target_dev_choices
            .get(initial_pos)
            .map(|(_, sk, _)| sk.clone())
            .unwrap_or_else(|| main_window_dev_key.clone()),
    ));

    // ---- Smart Profiles Group ----
    let smart_group = PreferencesGroup::builder()
        .title("Smart Profiles")
        .description("Automatically switch to a profile when its linked application gains window focus")
        .build();

    let auto_switch_row = SwitchRow::builder()
        .title("Automatic Profile Switching")
        .subtitle("Switch this deck's active profile when a linked application is focused")
        .build();
    let return_default_row = SwitchRow::builder()
        .title("Return to Default Profile")
        .subtitle("Automatically fall back to the Default Profile for unlinked apps")
        .build();

    let monitor_row = ActionRow::builder()
        .title("Window Focus Monitor")
        .subtitle("Checking desktop window focus backend…")
        .build();
    let monitor_prefix_icon = Image::from_icon_name("computer-symbolic");
    monitor_prefix_icon.set_pixel_size(18);
    monitor_prefix_icon.add_css_class("dim-label");
    monitor_row.add_prefix(&monitor_prefix_icon);

    let monitor_suffix_box = Box::new(Orientation::Horizontal, 8);
    monitor_suffix_box.set_valign(gtk::Align::Center);
    monitor_row.add_suffix(&monitor_suffix_box);

    smart_group.add(&auto_switch_row);
    smart_group.add(&return_default_row);
    smart_group.add(&monitor_row);

    let is_gnome_wayland = smart_ctx
        .as_ref()
        .and_then(|ctx| {
            ctx.focus_monitor
                .borrow()
                .as_ref()
                .map(|fm| fm.backend().requires_gnome_extension())
        })
        .unwrap_or_else(|| DesktopBackend::detect().requires_gnome_extension());

    let quick_toggle_row: Option<SwitchRow> = if is_gnome_wayland {
        let row = SwitchRow::builder()
            .title("Show in GNOME Quick Settings")
            .subtitle("Display the Ballista quick toggle pill in GNOME's system menu")
            .active(true)
            .build();
        smart_group.add(&row);
        Some(row)
    } else {
        None
    };

    profiles_page.add(&smart_group);

    let syncing_smart_ui = Rc::new(Cell::new(false));
    let smart_installing = Rc::new(Cell::new(false));
    let refresh_smart_ui_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let refresh_smart_ui_pending = Rc::new(Cell::new(false));

    let refresh_smart_ui: Rc<dyn Fn()> = {
        let auto_sw = auto_switch_row.clone();
        let ret_sw = return_default_row.clone();
        let mon_row = monitor_row.clone();
        let mon_box = monitor_suffix_box.clone();
        let qt_row = quick_toggle_row.clone();
        let sel_key_ref = selected_device_key.clone();
        let syncing_flag = syncing_smart_ui.clone();
        let installing_flag = smart_installing.clone();
        let smart_ctx_r = smart_ctx.clone();
        let win_toast_weak = window.downgrade();
        let self_refresh_cell = refresh_smart_ui_cell.clone();
        let self_refresh_pending = refresh_smart_ui_pending.clone();

        Rc::new(move || {
            let status = smart_ctx_r
                .as_ref()
                .and_then(|ctx| ctx.focus_monitor.borrow().as_ref().map(|fm| fm.status()))
                .unwrap_or_else(|| FocusMonitorStatus::Unsupported("Unavailable".into()));

            let operational = status.is_operational();
            let ws = WindowState::load_cached();
            let dev_key = sel_key_ref.borrow().clone();
            let dev_enabled = ws.smart_profiles_enabled_for(&dev_key);
            let dev_return_def = ws.smart_profiles_return_to_default_for(&dev_key);
            let globally_paused = ws.smart_profiles_global_paused;

            syncing_flag.set(true);

            // 1. Automatic Profile Switching switch
            auto_sw.set_sensitive(operational);
            auto_sw.set_active(operational && dev_enabled && !globally_paused);
            let auto_sub = match &status {
                FocusMonitorStatus::Active { .. } | FocusMonitorStatus::ReadyToEnable { .. } => {
                    if dev_enabled && globally_paused {
                        "Paused from GNOME Quick Settings — toggle on to resume".to_string()
                    } else {
                        "Switch this deck's active profile when a linked application is focused"
                            .to_string()
                    }
                }
                FocusMonitorStatus::GnomeNotInstalled => {
                    "Install the GNOME Shell extension below to enable focus-based switching"
                        .to_string()
                }
                FocusMonitorStatus::GnomeInstalledPendingLogout => {
                    "Log out and back in once to activate the GNOME Shell extension".to_string()
                }
                FocusMonitorStatus::GnomeUserExtensionsDisabled => {
                    "Enable GNOME User Extensions below to activate focus-based switching"
                        .to_string()
                }
                FocusMonitorStatus::GnomeInstalledDisabled => {
                    "Enable the GNOME Shell extension below to activate focus-based switching"
                        .to_string()
                }
                FocusMonitorStatus::GnomeUpdateRequired(_) => {
                    "Update the GNOME Shell extension below to restore focus-based switching"
                        .to_string()
                }
                FocusMonitorStatus::Unsupported(name) => {
                    format!("Window focus monitoring is not supported on {name}")
                }
            };
            auto_sw.set_subtitle(&auto_sub);

            // 2. Return to Default Profile switch
            ret_sw.set_sensitive(operational);
            ret_sw.set_active(dev_return_def);

            // 3. GNOME Quick Settings visibility switch (GNOME Wayland only)
            if let Some(ref qt) = qt_row {
                let gnome_active = status.is_active();
                qt.set_sensitive(gnome_active);
                if gnome_active {
                    if let Some((visible, _)) = smart_ctx_r
                        .as_ref()
                        .and_then(|ctx| {
                            ctx.focus_monitor
                                .borrow()
                                .as_ref()
                                .and_then(|fm| fm.get_gnome_quick_toggle_state())
                        })
                    {
                        qt.set_active(visible);
                    }
                }
            }

            syncing_flag.set(false);

            // 4. Window Focus Monitor dynamic row
            while let Some(child) = mon_box.first_child() {
                mon_box.remove(&child);
            }
            mon_row.set_tooltip_text(None);

            let make_status_pill = |text: &str, variant_class: &str| -> Label {
                let lbl = Label::new(Some(text));
                lbl.add_css_class("smart-status-pill");
                lbl.add_css_class(variant_class);
                lbl.set_valign(gtk::Align::Center);
                lbl
            };

            let spawn_gnome_install = |btn_label: &str| -> Button {
                let btn = Button::new();
                btn.add_css_class("suggested-action");
                btn.add_css_class("smart-install-btn");
                btn.set_valign(gtk::Align::Center);

                let content = Box::new(Orientation::Horizontal, 6);
                content.set_halign(gtk::Align::Center);
                if installing_flag.get() {
                    let spin = Spinner::new();
                    spin.set_spinning(true);
                    content.append(&spin);
                    content.append(&Label::new(Some("Installing…")));
                    btn.set_sensitive(false);
                } else {
                    let ico = Image::from_icon_name("folder-download-symbolic");
                    ico.set_pixel_size(14);
                    content.append(&ico);
                    content.append(&Label::new(Some(btn_label)));
                }
                btn.set_child(Some(&content));

                let inst_flag = installing_flag.clone();
                let ctx_inst = smart_ctx_r.clone();
                let toast_win = win_toast_weak.clone();
                let refresh_done = self_refresh_cell.clone();
                let refresh_done_pend = self_refresh_pending.clone();
                btn.connect_clicked(move |b| {
                    if inst_flag.replace(true) {
                        return;
                    }
                    b.set_sensitive(false);
                    schedule_deferred_rebuild(&refresh_done, &refresh_done_pend);
                    let (tx, rx) = async_channel::bounded::<ExtensionInstallOutcome>(1);
                    std::thread::spawn(move || {
                        let _ = tx.send_blocking(install_gnome_extension_hybrid());
                    });
                    let inst_end = inst_flag.clone();
                    let ctx_end = ctx_inst.clone();
                    let toast_end = toast_win.clone();
                    let refresh_end = refresh_done.clone();
                    let refresh_end_pend = refresh_done_pend.clone();
                    glib::spawn_future_local(async move {
                        let outcome = rx.recv().await.unwrap_or_else(|_| {
                            ExtensionInstallOutcome::Failed("Installer thread exited".into())
                        });
                        inst_end.set(false);
                        if let Some(ref ctx) = ctx_end {
                            let fm_opt = ctx.focus_monitor.borrow().clone();
                            if let Some(fm) = fm_opt {
                                let _ = fm.refresh_status();
                            }
                        }
                        match outcome {
                            ExtensionInstallOutcome::ActivatedLive => {
                                if let Some(ref ctx) = ctx_end {
                                    (ctx.on_smart_settings_changed)();
                                }
                                if let Some(w) = toast_end.upgrade() {
                                    w.add_toast(Toast::new(
                                        "Ballista GNOME extension installed and activated",
                                    ));
                                }
                            }
                            ExtensionInstallOutcome::InstalledNeedsLogout => {
                                if let Some(w) = toast_end.upgrade() {
                                    w.add_toast(Toast::new(
                                        "Extension installed — log out and back in once to activate",
                                    ));
                                }
                            }
                            ExtensionInstallOutcome::Cancelled => {
                                if let Some(w) = toast_end.upgrade() {
                                    w.add_toast(Toast::new("Extension installation cancelled"));
                                }
                            }
                            ExtensionInstallOutcome::Failed(err) => {
                                tracing::warn!("GNOME extension install failed: {err}");
                                if let Some(w) = toast_end.upgrade() {
                                    w.add_toast(Toast::new(&err));
                                }
                            }
                        }
                        schedule_deferred_rebuild(&refresh_end, &refresh_end_pend);
                    });
                });
                btn
            };

            match &status {
                FocusMonitorStatus::Active {
                    backend_label,
                    detail,
                } => {
                    mon_row.set_subtitle(&format!("{backend_label} · {detail}"));
                    mon_box.append(&make_status_pill("● Active", "smart-status-active"));
                }
                FocusMonitorStatus::ReadyToEnable {
                    backend_label,
                    detail,
                } => {
                    mon_row.set_subtitle(&format!("{backend_label} · {detail}"));
                    mon_box.append(&make_status_pill("Ready", "smart-status-ready"));
                }
                FocusMonitorStatus::GnomeNotInstalled => {
                    mon_row.set_subtitle(
                        "GNOME Wayland · Shell extension required for window focus tracking",
                    );
                    mon_box.append(&spawn_gnome_install("Install Extension"));
                }
                FocusMonitorStatus::GnomeInstalledPendingLogout => {
                    mon_row.set_subtitle(
                        "GNOME Wayland · Installed locally — log out and back in once to load",
                    );
                    mon_box.append(&make_status_pill(
                        "Log Out to Activate",
                        "smart-status-warning",
                    ));
                }
                FocusMonitorStatus::GnomeUserExtensionsDisabled => {
                    mon_row.set_subtitle(
                        "GNOME Wayland · GNOME User Extensions are currently turned off",
                    );
                    let btn = Button::with_label("Enable");
                    btn.add_css_class("suggested-action");
                    btn.add_css_class("smart-install-btn");
                    btn.set_valign(gtk::Align::Center);
                    let ctx_en = smart_ctx_r.clone();
                    let toast_en = win_toast_weak.clone();
                    let refresh_en = self_refresh_cell.clone();
                    let refresh_en_pend = self_refresh_pending.clone();
                    btn.connect_clicked(move |b| {
                        b.set_sensitive(false);
                        let res = enable_gnome_user_extensions()
                            .and_then(|_| enable_gnome_extension().map(|_| ()));
                        if let Some(ref ctx) = ctx_en {
                            let fm_opt = ctx.focus_monitor.borrow().clone();
                            if let Some(fm) = fm_opt {
                                let _ = fm.refresh_status();
                            }
                            (ctx.on_smart_settings_changed)();
                        }
                        if let Some(w) = toast_en.upgrade() {
                            if let Err(err) = res {
                                w.add_toast(Toast::new(&err));
                            } else {
                                w.add_toast(Toast::new("GNOME User Extensions enabled"));
                            }
                        }
                        schedule_deferred_rebuild(&refresh_en, &refresh_en_pend);
                    });
                    mon_box.append(&btn);
                }
                FocusMonitorStatus::GnomeInstalledDisabled => {
                    mon_row.set_subtitle(
                        "GNOME Wayland · Extension installed — click to enable immediately",
                    );
                    let btn = Button::with_label("Enable Extension");
                    btn.add_css_class("suggested-action");
                    btn.add_css_class("smart-install-btn");
                    btn.set_valign(gtk::Align::Center);
                    let ctx_en = smart_ctx_r.clone();
                    let toast_en = win_toast_weak.clone();
                    let refresh_en = self_refresh_cell.clone();
                    let refresh_en_pend = self_refresh_pending.clone();
                    btn.connect_clicked(move |b| {
                        b.set_sensitive(false);
                        match enable_gnome_extension() {
                            Ok(true) => {
                                if let Some(ref ctx) = ctx_en {
                                    let fm_opt = ctx.focus_monitor.borrow().clone();
                                    if let Some(fm) = fm_opt {
                                        let _ = fm.refresh_status();
                                    }
                                    (ctx.on_smart_settings_changed)();
                                }
                                if let Some(w) = toast_en.upgrade() {
                                    w.add_toast(Toast::new("Ballista GNOME extension enabled"));
                                }
                            }
                            Ok(false) => {
                                if let Some(w) = toast_en.upgrade() {
                                    w.add_toast(Toast::new(
                                        "GNOME Shell could not enable the extension yet",
                                    ));
                                }
                            }
                            Err(err) => {
                                if let Some(w) = toast_en.upgrade() {
                                    w.add_toast(Toast::new(&err));
                                }
                            }
                        }
                        schedule_deferred_rebuild(&refresh_en, &refresh_en_pend);
                    });
                    mon_box.append(&btn);
                }
                FocusMonitorStatus::GnomeUpdateRequired(err) => {
                    mon_row.set_subtitle(
                        "GNOME Wayland · Extension needs an update for this GNOME Shell version",
                    );
                    mon_row.set_tooltip_text(Some(err));
                    mon_box.append(&make_status_pill("Update Required", "smart-status-warning"));
                    mon_box.append(&spawn_gnome_install("Reinstall"));
                }
                FocusMonitorStatus::Unsupported(name) => {
                    mon_row.set_subtitle(&format!(
                        "{name} · Automatic window focus detection is unavailable"
                    ));
                    mon_box.append(&make_status_pill("Unsupported", "smart-status-muted"));
                }
            }
        })
    };
    *refresh_smart_ui_cell.borrow_mut() = Some(refresh_smart_ui.clone());

    let schedule_refresh_smart_ui: Rc<dyn Fn()> = {
        let cell = refresh_smart_ui_cell.clone();
        let pend = refresh_smart_ui_pending.clone();
        Rc::new(move || {
            schedule_deferred_rebuild(&cell, &pend);
        })
    };

    // Wire live D-Bus status updates into Preferences -> Profiles (always deferred to idle)
    if let Some(ref ctx) = smart_ctx {
        // Trigger a fresh status probe on Preferences open in case extension state changed externally
        if let Some(fm) = ctx.focus_monitor.borrow().clone() {
            let _ = fm.refresh_status();
        }
        *ctx.status_refresh_slot.borrow_mut() = Some(schedule_refresh_smart_ui.clone());
    }

    // Connect Smart Profiles switches
    {
        let syncing = syncing_smart_ui.clone();
        let sel_key = selected_device_key.clone();
        let ctx_sw = smart_ctx.clone();
        let sched_sw = schedule_refresh_smart_ui.clone();
        auto_switch_row.connect_active_notify(move |sw| {
            if syncing.get() {
                return;
            }
            let enabled = sw.is_active();
            let dk = sel_key.borrow().clone();
            WindowState::mutate_debounced(move |s| {
                s.set_smart_profiles_enabled_for(&dk, enabled);
                if enabled {
                    s.smart_profiles_global_paused = false;
                }
            });
            if let Some(ref ctx) = ctx_sw {
                (ctx.on_smart_settings_changed)();
            }
            sched_sw();
        });
    }
    {
        let syncing = syncing_smart_ui.clone();
        let sel_key = selected_device_key.clone();
        let ctx_sw = smart_ctx.clone();
        return_default_row.connect_active_notify(move |sw| {
            if syncing.get() {
                return;
            }
            let enabled = sw.is_active();
            let dk = sel_key.borrow().clone();
            WindowState::mutate_debounced(move |s| {
                s.set_smart_profiles_return_to_default_for(&dk, enabled);
            });
            if let Some(ref ctx) = ctx_sw {
                (ctx.on_smart_settings_changed)();
            }
        });
    }
    if let Some(ref qt_row) = quick_toggle_row {
        let syncing = syncing_smart_ui.clone();
        let ctx_qt = smart_ctx.clone();
        qt_row.connect_active_notify(move |sw| {
            if syncing.get() {
                return;
            }
            let visible = sw.is_active();
            if let Some(ref ctx) = ctx_qt {
                if let Some(fm) = ctx.focus_monitor.borrow().clone() {
                    fm.set_gnome_show_quick_toggle(visible);
                }
            }
        });
    }

    refresh_smart_ui();

    // ---- Configured Profiles List Group (Expandable Smart Profile Cards) ----
    let list_group = PreferencesGroup::builder()
        .title("Configured Profiles")
        .description(
            "Expand any profile to link an application, set its opening page, or mark it as Default",
        )
        .build();

    let profiles_list_box = ListBox::new();
    profiles_list_box.add_css_class("boxed-list");
    list_group.add(&profiles_list_box);

    let expanded_profile_ids: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));
    let render_profiles_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let render_profiles_pending = Rc::new(Cell::new(false));

    // Cache installed desktop apps for fast Application Picker filtering (fallback async scan if empty)
    let cached_apps_for_picker: Rc<RefCell<Vec<InstalledApp>>> = Rc::new(RefCell::new(
        smart_ctx
            .as_ref()
            .map(|ctx| ctx.plugin_manager.borrow().installed_apps.clone())
            .unwrap_or_default(),
    ));
    if cached_apps_for_picker.borrow().is_empty() {
        let (tx, rx) = async_channel::bounded::<Vec<InstalledApp>>(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(PluginManager::collect_installed_apps());
        });
        let apps_slot = cached_apps_for_picker.clone();
        let ctx_apps = smart_ctx.clone();
        glib::spawn_future_local(async move {
            if let Ok(fresh) = rx.recv().await {
                *apps_slot.borrow_mut() = fresh.clone();
                if let Some(ref ctx) = ctx_apps {
                    ctx.plugin_manager.borrow_mut().installed_apps = fresh;
                }
            }
        });
    }

    let render_profiles = {
        let list_box_ref = profiles_list_box.clone();
        let profs_ref = profiles.clone();
        let act_id_ref = active_profile_id.clone();
        let act_by_dev_ref = active_by_device.clone();
        let conn_devs_prof = connected_devices.clone();
        let sel_dev_ref = selected_device_kind.clone();
        let sel_key_ref = selected_device_key.clone();
        let main_dev_key_ref = main_window_dev_key.clone();
        let on_update_cb = on_profile_updated.clone();
        let self_cell = render_profiles_cell.clone();
        let self_pending = render_profiles_pending.clone();
        let expanded_ids_ref = expanded_profile_ids.clone();
        let apps_picker_ref = cached_apps_for_picker.clone();
        let smart_ctx_list = smart_ctx.clone();

        Rc::new(move || {
            list_box_ref.select_row(None::<&gtk::ListBoxRow>);
            while let Some(child) = list_box_ref.first_child() {
                list_box_ref.remove(&child);
            }

            let cur_dev = *sel_dev_ref.borrow();
            let cur_dev_key = sel_key_ref.borrow().clone();
            let is_main_gui_deck = cur_dev_key == main_dev_key_ref;
            let profs = profs_ref.borrow();

            let matching_indices: Vec<usize> = profs
                .iter()
                .enumerate()
                .filter(|(_, p)| p.device_kind == cur_dev)
                .map(|(i, _)| i)
                .collect();

            let matching_count = matching_indices.len();
            let default_prof_id = resolve_default_profile_id(&profs, cur_dev);

            // Resolve the active profile ID for this specific physical deck
            let act_id = if is_main_gui_deck {
                act_id_ref.borrow().clone()
            } else {
                let act_map = act_by_dev_ref.borrow();
                act_map
                    .get(&cur_dev_key)
                    .cloned()
                    .or_else(|| act_map.get(&format!("{cur_dev:?}")).cloned())
                    .filter(|mid| matching_indices.iter().any(|&i| profs[i].id == *mid))
                    .or_else(|| matching_indices.first().map(|&i| profs[i].id.clone()))
                    .unwrap_or_default()
            };

            let make_badge = |text: &str, variant: &str| -> Label {
                let lbl = Label::new(Some(text));
                lbl.add_css_class("smart-badge");
                lbl.add_css_class(variant);
                lbl.set_valign(gtk::Align::Center);
                lbl
            };

            for &idx in &matching_indices {
                let p = &profs[idx];
                let is_active = p.id == act_id;
                let is_default = default_prof_id.as_deref() == Some(p.id.as_str());
                let is_smart = p.has_smart_link();
                let p_id = p.id.clone();
                let p_name = p.name.clone();
                let page_count = p.pages.len().max(1);
                let page_count_label = if page_count == 1 {
                    "1 Page".to_string()
                } else {
                    format!("{page_count} Pages")
                };

                let escaped_name = glib::markup_escape_text(&p.name);
                let subtitle_markup = if let Some(ref linked_id) = p.linked_app_id {
                    let esc_id = glib::markup_escape_text(linked_id);
                    format!("Auto-switches for <tt>{esc_id}</tt> · {page_count_label}")
                } else if is_default {
                    format!("Fallback when no linked app is focused · {page_count_label}")
                } else {
                    format!("Manual profile · Not linked to an application · {page_count_label}")
                };

                let expander = ExpanderRow::builder()
                    .title(escaped_name.as_str())
                    .subtitle(subtitle_markup.as_str())
                    .expanded(expanded_ids_ref.borrow().contains(&p_id))
                    .build();

                let prefix_icon = Image::from_icon_name(if is_default {
                    "starred-symbolic"
                } else if is_smart {
                    "application-x-executable-symbolic"
                } else {
                    "view-list-bullet-symbolic"
                });
                prefix_icon.set_pixel_size(16);
                prefix_icon.add_css_class(if is_default {
                    "smart-profile-icon-default"
                } else if is_smart {
                    "smart-profile-icon-linked"
                } else {
                    "smart-profile-icon-manual"
                });
                expander.add_prefix(&prefix_icon);

                {
                    let exp_ids = expanded_ids_ref.clone();
                    let pid_exp = p_id.clone();
                    expander.connect_expanded_notify(move |row| {
                        if row.is_expanded() {
                            exp_ids.borrow_mut().insert(pid_exp.clone());
                        } else {
                            exp_ids.borrow_mut().remove(&pid_exp);
                        }
                    });
                }

                // Suffix pills + Activate / Rename / Delete buttons
                let suffix_box = Box::new(Orientation::Horizontal, 6);
                suffix_box.set_valign(gtk::Align::Center);

                if is_default {
                    suffix_box.append(&make_badge("Default", "smart-badge-default"));
                }
                if is_active {
                    suffix_box.append(&make_badge("Active", "smart-badge-active"));
                }
                if is_smart {
                    suffix_box.append(&make_badge("Smart", "smart-badge-smart"));
                }

                if !is_active {
                    let activate_btn = Button::with_label("Activate");
                    activate_btn.add_css_class("flat");
                    activate_btn.add_css_class("smart-activate-btn");
                    activate_btn.set_valign(gtk::Align::Center);
                    activate_btn.set_tooltip_text(Some("Switch this deck to this profile now"));

                    let profs_act = profs_ref.clone();
                    let act_id_act = act_id_ref.clone();
                    let act_by_dev_act = act_by_dev_ref.clone();
                    let p_id_act = p_id.clone();
                    let dk_act = cur_dev_key.clone();
                    let on_update_act = on_update_cb.clone();
                    let self_cell_act = self_cell.clone();
                    let self_pend_act = self_pending.clone();

                    activate_btn.connect_clicked(move |_| {
                        if is_main_gui_deck {
                            *act_id_act.borrow_mut() = p_id_act.clone();
                            on_update_act();
                        } else {
                            let mut map = act_by_dev_act.borrow_mut();
                            map.insert(dk_act.clone(), p_id_act.clone());
                            ProfileStore::save_profiles_async(&profs_act.borrow(), &map);
                        }
                        schedule_deferred_rebuild(&self_cell_act, &self_pend_act);
                    });
                    suffix_box.append(&activate_btn);
                }

                // Rename Button with Popover managed safely by MenuButton
                let rename_btn = gtk::MenuButton::new();
                rename_btn.set_icon_name("document-edit-symbolic");
                rename_btn.add_css_class("flat");
                rename_btn.set_tooltip_text(Some("Rename Profile"));

                let popover = Popover::new();
                let pop_box = Box::new(Orientation::Horizontal, 8);
                pop_box.set_margin_top(8);
                pop_box.set_margin_bottom(8);
                pop_box.set_margin_start(8);
                pop_box.set_margin_end(8);

                let entry = gtk::Entry::new();
                entry.set_text(&p_name);
                let save_btn = Button::with_label("Save");
                save_btn.add_css_class("suggested-action");

                pop_box.append(&entry);
                pop_box.append(&save_btn);
                popover.set_child(Some(&pop_box));
                rename_btn.set_popover(Some(&popover));

                let profs_rename = profs_ref.clone();
                let act_by_dev_rename = act_by_dev_ref.clone();
                let p_id_rename = p_id.clone();
                let on_update_rename = on_update_cb.clone();
                let self_cell_rename = self_cell.clone();
                let self_pend_rename = self_pending.clone();
                let pop_save = popover.clone();
                let entry_save = entry.clone();

                let do_rename = move || {
                    let new_text = entry_save.text().to_string();
                    if !new_text.trim().is_empty() {
                        let mut pr = profs_rename.borrow_mut();
                        if let Some(target) = pr.iter_mut().find(|p| p.id == p_id_rename) {
                            target.name = new_text.trim().to_string();
                        }
                        if is_main_gui_deck && is_active {
                            drop(pr);
                            on_update_rename();
                        } else {
                            ProfileStore::save_profiles_async(&pr, &act_by_dev_rename.borrow());
                            drop(pr);
                        }
                        pop_save.popdown();
                        schedule_deferred_rebuild(&self_cell_rename, &self_pend_rename);
                    }
                };

                let do_rename_enter = do_rename.clone();
                entry.connect_activate(move |_| {
                    do_rename_enter();
                });
                save_btn.connect_clicked(move |_| {
                    do_rename();
                });
                suffix_box.append(&rename_btn);

                // Delete Button (disabled if this is the only profile for the device)
                let del_btn = Button::from_icon_name("user-trash-symbolic");
                del_btn.add_css_class("flat");
                del_btn.set_tooltip_text(Some("Delete Profile"));

                if matching_count <= 1 {
                    del_btn.set_sensitive(false);
                    del_btn.set_tooltip_text(Some("Cannot delete the only profile for this device"));
                } else {
                    let profs_del = profs_ref.clone();
                    let p_id_del = p_id.clone();
                    let act_id_del = act_id_ref.clone();
                    let act_by_dev_del = act_by_dev_ref.clone();
                    let on_update_del = on_update_cb.clone();
                    let self_cell_del = self_cell.clone();
                    let self_pend_del = self_pending.clone();
                    let exp_del = expanded_ids_ref.clone();
                    let ctx_del = smart_ctx_list.clone();

                    del_btn.connect_clicked(move |_| {
                        exp_del.borrow_mut().remove(&p_id_del);
                        let mut pr = profs_del.borrow_mut();
                        pr.retain(|p| p.id != p_id_del);
                        ensure_default_profile_for_device(&mut pr, cur_dev);
                        let fallback_id = resolve_default_profile_id(&pr, cur_dev);
                        if is_main_gui_deck {
                            if *act_id_del.borrow() == p_id_del {
                                if let Some(ref next_id) = fallback_id {
                                    *act_id_del.borrow_mut() = next_id.clone();
                                }
                            }
                            drop(pr);
                            on_update_del();
                        } else {
                            if let Some(ref next_id) = fallback_id {
                                let mut map = act_by_dev_del.borrow_mut();
                                for v in map.values_mut() {
                                    if *v == p_id_del {
                                        *v = next_id.clone();
                                    }
                                }
                            }
                            ProfileStore::save_profiles_async(&pr, &act_by_dev_del.borrow());
                            drop(pr);
                        }
                        if let Some(ref ctx) = ctx_del {
                            (ctx.on_smart_settings_changed)();
                        }
                        schedule_deferred_rebuild(&self_cell_del, &self_pend_del);
                    });
                }
                suffix_box.append(&del_btn);
                expander.add_suffix(&suffix_box);

                // ---- Expanded Child 1: Linked Application + Pick Open Window ----
                let app_row = ActionRow::builder()
                    .title("Application")
                    .subtitle("Auto-switch when this app is focused")
                    .build();

                let app_controls = Box::new(Orientation::Horizontal, 6);
                app_controls.set_valign(gtk::Align::Center);

                let app_picker_btn = gtk::MenuButton::new();
                app_picker_btn.add_css_class("smart-app-picker-btn");
                app_picker_btn.set_valign(gtk::Align::Center);

                let picker_btn_box = Box::new(Orientation::Horizontal, 6);
                picker_btn_box.set_valign(gtk::Align::Center);
                if is_smart {
                    let dot = Box::new(Orientation::Horizontal, 0);
                    dot.add_css_class("smart-app-dot");
                    dot.set_valign(gtk::Align::Center);
                    picker_btn_box.append(&dot);
                }
                let linked_display = p
                    .linked_app_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .or(p.linked_app_id.as_deref())
                    .unwrap_or("None");
                let picker_lbl = Label::new(Some(linked_display));
                picker_lbl.set_max_width_chars(18);
                picker_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
                picker_btn_box.append(&picker_lbl);
                let arrow_ico = Image::from_icon_name("pan-down-symbolic");
                arrow_ico.set_pixel_size(12);
                picker_btn_box.append(&arrow_ico);
                app_picker_btn.set_child(Some(&picker_btn_box));

                let app_popover = Popover::new();
                app_popover.set_width_request(320);
                let app_pop_vbox = Box::new(Orientation::Vertical, 8);
                app_pop_vbox.set_margin_top(10);
                app_pop_vbox.set_margin_bottom(10);
                app_pop_vbox.set_margin_start(10);
                app_pop_vbox.set_margin_end(10);

                let app_search = SearchEntry::new();
                app_search.set_placeholder_text(Some("Search installed apps or enter app ID…"));
                app_search.add_css_class("smart-popover-search");
                app_pop_vbox.append(&app_search);

                let app_scroll = ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .vscrollbar_policy(gtk::PolicyType::Automatic)
                    .min_content_height(240)
                    .max_content_height(300)
                    .build();
                let app_list = ListBox::new();
                app_list.set_selection_mode(gtk::SelectionMode::None);
                app_list.add_css_class("smart-popover-list");
                app_scroll.set_child(Some(&app_list));
                app_pop_vbox.append(&app_scroll);
                app_popover.set_child(Some(&app_pop_vbox));
                app_picker_btn.set_popover(Some(&app_popover));

                // Helper to apply linked app update cleanly without collapsing this row
                let apply_linked_app: Rc<dyn Fn(Option<String>, Option<String>)> = {
                    let profs_la = profs_ref.clone();
                    let act_by_dev_la = act_by_dev_ref.clone();
                    let p_id_la = p_id.clone();
                    let on_upd_la = on_update_cb.clone();
                    let self_la = self_cell.clone();
                    let self_pend_la = self_pending.clone();
                    let ctx_la = smart_ctx_list.clone();
                    Rc::new(move |app_id: Option<String>, app_name: Option<String>| {
                        {
                            let mut pr = profs_la.borrow_mut();
                            if let Some(target) = pr.iter_mut().find(|pr_i| pr_i.id == p_id_la) {
                                target.set_linked_app(app_id, app_name);
                            }
                            if is_main_gui_deck && is_active {
                                drop(pr);
                                on_upd_la();
                            } else {
                                ProfileStore::save_profiles_async(&pr, &act_by_dev_la.borrow());
                                drop(pr);
                            }
                        }
                        if let Some(ref ctx) = ctx_la {
                            (ctx.on_smart_settings_changed)();
                        }
                        schedule_deferred_rebuild(&self_la, &self_pend_la);
                    })
                };

                let populate_app_list: Rc<dyn Fn(&str)> = {
                    let list_ref = app_list.clone();
                    let apps_src = apps_picker_ref.clone();
                    let pop_ref = app_popover.clone();
                    let apply_ref = apply_linked_app.clone();
                    Rc::new(move |query: &str| {
                        while let Some(child) = list_ref.first_child() {
                            list_ref.remove(&child);
                        }
                        let q = query.trim().to_ascii_lowercase();

                        // Always offer "None (Unlink Application)" when query is empty or matches "none"
                        if q.is_empty() || "none".contains(&q) || "unlink".contains(&q) {
                            let none_btn = Button::new();
                            none_btn.add_css_class("flat");
                            none_btn.add_css_class("smart-popover-row");
                            let row_box = Box::new(Orientation::Horizontal, 8);
                            let ico = Image::from_icon_name("window-close-symbolic");
                            ico.set_pixel_size(16);
                            ico.add_css_class("dim-label");
                            let lbl = Label::new(Some("None (Unlink Application)"));
                            lbl.set_halign(gtk::Align::Start);
                            row_box.append(&ico);
                            row_box.append(&lbl);
                            none_btn.set_child(Some(&row_box));
                            let pop_c = pop_ref.clone();
                            let apply_c = apply_ref.clone();
                            none_btn.connect_clicked(move |_| {
                                pop_c.popdown();
                                apply_c(None, None);
                            });
                            list_ref.append(&none_btn);
                        }

                        let apps = apps_src.borrow();
                        let mut shown = 0usize;
                        for app in apps.iter() {
                            if is_self_ballista_window(&app.desktop_id, &app.desktop_id) {
                                continue;
                            }
                            let clean_id = app
                                .desktop_id
                                .strip_suffix(".desktop")
                                .unwrap_or(&app.desktop_id);
                            if !q.is_empty()
                                && !app.name.to_ascii_lowercase().contains(&q)
                                && !clean_id.to_ascii_lowercase().contains(&q)
                                && !app
                                    .startup_wm_class
                                    .as_deref()
                                    .unwrap_or("")
                                    .to_ascii_lowercase()
                                    .contains(&q)
                            {
                                continue;
                            }
                            let btn = Button::new();
                            btn.add_css_class("flat");
                            btn.add_css_class("smart-popover-row");
                            let hbox = Box::new(Orientation::Horizontal, 8);
                            let ico = if !app.icon.is_empty() && Path::new(&app.icon).is_file() {
                                Image::from_file(&app.icon)
                            } else if !app.icon.is_empty() {
                                Image::from_icon_name(&app.icon)
                            } else {
                                Image::from_icon_name("application-x-executable-symbolic")
                            };
                            ico.set_pixel_size(20);
                            hbox.append(&ico);

                            let text_v = Box::new(Orientation::Vertical, 1);
                            text_v.set_hexpand(true);
                            let name_lbl = Label::new(Some(&app.name));
                            name_lbl.set_halign(gtk::Align::Start);
                            name_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
                            let id_lbl = Label::new(Some(clean_id));
                            id_lbl.set_halign(gtk::Align::Start);
                            id_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
                            id_lbl.add_css_class("smart-popover-appid");
                            text_v.append(&name_lbl);
                            text_v.append(&id_lbl);
                            hbox.append(&text_v);
                            btn.set_child(Some(&hbox));

                            let pop_c = pop_ref.clone();
                            let apply_c = apply_ref.clone();
                            let cid = clean_id.to_string();
                            let cname = app.name.clone();
                            btn.connect_clicked(move |_| {
                                pop_c.popdown();
                                apply_c(Some(cid.clone()), Some(cname.clone()));
                            });
                            list_ref.append(&btn);
                            shown += 1;
                            if shown >= 80 {
                                break;
                            }
                        }

                        // Allow custom WM_CLASS / app ID entry directly from search text
                        let raw_q = query.trim();
                        if !raw_q.is_empty() {
                            let custom_btn = Button::new();
                            custom_btn.add_css_class("flat");
                            custom_btn.add_css_class("smart-popover-row");
                            let hbox = Box::new(Orientation::Horizontal, 8);
                            let ico = Image::from_icon_name("list-add-symbolic");
                            ico.set_pixel_size(16);
                            let lbl = Label::new(Some(&format!("Use custom app ID \"{raw_q}\"")));
                            lbl.set_halign(gtk::Align::Start);
                            lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
                            hbox.append(&ico);
                            hbox.append(&lbl);
                            custom_btn.set_child(Some(&hbox));

                            let pop_c = pop_ref.clone();
                            let apply_c = apply_ref.clone();
                            let custom_id = raw_q.to_string();
                            custom_btn.connect_clicked(move |_| {
                                pop_c.popdown();
                                apply_c(Some(custom_id.clone()), Some(custom_id.clone()));
                            });
                            list_ref.append(&custom_btn);
                        }
                    })
                };

                {
                    let pop_fn = populate_app_list.clone();
                    app_search.connect_search_changed(move |se| {
                        pop_fn(&se.text());
                    });
                }
                {
                    let pop_fn = populate_app_list.clone();
                    let se_ref = app_search.clone();
                    app_popover.connect_visible_notify(move |pop| {
                        if pop.is_visible() {
                            se_ref.set_text("");
                            pop_fn("");
                        }
                    });
                }

                app_controls.append(&app_picker_btn);

                // Pick Open Window MenuButton + live Popover
                let pick_win_btn = gtk::MenuButton::new();
                pick_win_btn.add_css_class("smart-pick-window-btn");
                pick_win_btn.set_valign(gtk::Align::Center);
                let pick_btn_box = Box::new(Orientation::Horizontal, 5);
                let pick_ico = Image::from_icon_name("find-location-symbolic");
                pick_ico.set_pixel_size(14);
                pick_btn_box.append(&pick_ico);
                pick_btn_box.append(&Label::new(Some("Pick Open Window")));
                pick_win_btn.set_child(Some(&pick_btn_box));

                let pick_popover = Popover::new();
                pick_popover.set_width_request(320);
                let pick_vbox = Box::new(Orientation::Vertical, 6);
                pick_vbox.set_margin_top(10);
                pick_vbox.set_margin_bottom(10);
                pick_vbox.set_margin_start(10);
                pick_vbox.set_margin_end(10);

                let pick_hdr = Label::new(Some("Currently Open Windows"));
                pick_hdr.set_halign(gtk::Align::Start);
                pick_hdr.add_css_class("heading");
                pick_vbox.append(&pick_hdr);

                let pick_scroll = ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .vscrollbar_policy(gtk::PolicyType::Automatic)
                    .min_content_height(140)
                    .max_content_height(260)
                    .build();
                let pick_list = ListBox::new();
                pick_list.set_selection_mode(gtk::SelectionMode::None);
                pick_list.add_css_class("smart-popover-list");
                pick_scroll.set_child(Some(&pick_list));
                pick_vbox.append(&pick_scroll);
                pick_popover.set_child(Some(&pick_vbox));
                pick_win_btn.set_popover(Some(&pick_popover));

                {
                    let list_ref = pick_list.clone();
                    let pop_ref = pick_popover.clone();
                    let ctx_pick = smart_ctx_list.clone();
                    let apply_pick = apply_linked_app.clone();
                    pick_popover.connect_visible_notify(move |pop| {
                        if !pop.is_visible() {
                            return;
                        }
                        while let Some(child) = list_ref.first_child() {
                            list_ref.remove(&child);
                        }
                        let (windows, is_active) = ctx_pick
                            .as_ref()
                            .and_then(|ctx| {
                                ctx.focus_monitor
                                    .borrow()
                                    .as_ref()
                                    .map(|fm| (fm.list_open_windows(), fm.status().is_active()))
                            })
                            .unwrap_or_default();

                        if windows.is_empty() {
                            let msg = if !is_active {
                                "Enable Automatic Profile Switching above to inspect open windows."
                            } else {
                                "No other open desktop windows detected right now."
                            };
                            let empty_lbl = Label::new(Some(msg));
                            empty_lbl.set_wrap(true);
                            empty_lbl.set_xalign(0.0);
                            empty_lbl.add_css_class("dim-label");
                            empty_lbl.set_margin_top(8);
                            empty_lbl.set_margin_bottom(8);
                            empty_lbl.set_margin_start(4);
                            empty_lbl.set_margin_end(4);
                            list_ref.append(&empty_lbl);
                            return;
                        }

                        for win in windows {
                            let link_id = win.preferred_link_id();
                            let disp_name = win.display_name();
                            let btn = Button::new();
                            btn.add_css_class("flat");
                            btn.add_css_class("smart-popover-row");

                            let tv = Box::new(Orientation::Vertical, 1);
                            tv.set_hexpand(true);
                            let title_text = if !win.title.trim().is_empty()
                                && !win.title.eq_ignore_ascii_case(&disp_name)
                            {
                                format!("{disp_name} — {}", win.title.trim())
                            } else {
                                disp_name.clone()
                            };
                            let top = Label::new(Some(&title_text));
                            top.set_halign(gtk::Align::Start);
                            top.set_ellipsize(gtk::pango::EllipsizeMode::End);
                            let sub = Label::new(Some(&link_id));
                            sub.set_halign(gtk::Align::Start);
                            sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
                            sub.add_css_class("smart-popover-appid");
                            tv.append(&top);
                            tv.append(&sub);
                            btn.set_child(Some(&tv));

                            let pop_c = pop_ref.clone();
                            let apply_c = apply_pick.clone();
                            btn.connect_clicked(move |_| {
                                pop_c.popdown();
                                apply_c(Some(link_id.clone()), Some(disp_name.clone()));
                            });
                            list_ref.append(&btn);
                        }
                    });
                }

                app_controls.append(&pick_win_btn);
                app_row.add_suffix(&app_controls);
                expander.add_row(&app_row);

                // ---- Expanded Child 2: Opening Page ----
                let opening_page_row = ActionRow::builder()
                    .title("Opening Page")
                    .subtitle("Choose which page to display when this profile activates")
                    .build();

                let mut page_options: Vec<String> = Vec::with_capacity(page_count + 1);
                page_options.push("Last Used".to_string());
                for pi in 0..page_count {
                    let display = p.page_display_name(pi);
                    let default_lbl = format!("Page {}", pi + 1);
                    if display == default_lbl {
                        page_options.push(default_lbl);
                    } else {
                        page_options.push(format!("{default_lbl} · {display}"));
                    }
                }
                let page_opt_refs: Vec<&str> = page_options.iter().map(String::as_str).collect();
                let page_dd = gtk::DropDown::from_strings(&page_opt_refs);
                page_dd.set_valign(gtk::Align::Center);
                let initial_open_sel = p.effective_opening_page().map(|i| i + 1).unwrap_or(0);
                page_dd.set_selected(initial_open_sel as u32);

                {
                    let profs_op = profs_ref.clone();
                    let act_by_dev_op = act_by_dev_ref.clone();
                    let p_id_op = p_id.clone();
                    let on_upd_op = on_update_cb.clone();
                    page_dd.connect_selected_notify(move |dd| {
                        let raw_sel = dd.selected();
                        if raw_sel == gtk::INVALID_LIST_POSITION {
                            return;
                        }
                        let sel = raw_sel as usize;
                        let next_open = if sel == 0 { None } else { Some(sel - 1) };
                        let mut pr = profs_op.borrow_mut();
                        let mut changed = false;
                        if let Some(target) = pr.iter_mut().find(|pr_i| pr_i.id == p_id_op) {
                            if target.smart_opening_page != next_open {
                                target.smart_opening_page = next_open;
                                changed = true;
                            }
                        }
                        if changed {
                            if is_main_gui_deck && is_active {
                                drop(pr);
                                on_upd_op();
                            } else {
                                ProfileStore::save_profiles_async(&pr, &act_by_dev_op.borrow());
                                drop(pr);
                            }
                        }
                    });
                }
                opening_page_row.add_suffix(&page_dd);
                expander.add_row(&opening_page_row);

                // ---- Expanded Child 3: Make Default Profile ----
                let default_sw_row = SwitchRow::builder()
                    .title("Make Default Profile")
                    .subtitle("Use this profile as the fallback for unlinked windows")
                    .active(is_default)
                    .sensitive(!is_default)
                    .build();
                if is_default {
                    default_sw_row.set_tooltip_text(Some(
                        "Enable Make Default Profile on another profile to switch the fallback",
                    ));
                } else {
                    let profs_def = profs_ref.clone();
                    let act_by_dev_def = act_by_dev_ref.clone();
                    let p_id_def = p_id.clone();
                    let on_upd_def = on_update_cb.clone();
                    let self_def = self_cell.clone();
                    let self_pend_def = self_pending.clone();
                    let ctx_def = smart_ctx_list.clone();
                    default_sw_row.connect_active_notify(move |sw| {
                        if !sw.is_active() {
                            return;
                        }
                        {
                            let mut pr = profs_def.borrow_mut();
                            set_default_profile(&mut pr, &p_id_def);
                            if is_main_gui_deck {
                                drop(pr);
                                on_upd_def();
                            } else {
                                ProfileStore::save_profiles_async(&pr, &act_by_dev_def.borrow());
                                drop(pr);
                            }
                        }
                        if let Some(ref ctx) = ctx_def {
                            (ctx.on_smart_settings_changed)();
                        }
                        schedule_deferred_rebuild(&self_def, &self_pend_def);
                    });
                }
                expander.add_row(&default_sw_row);

                list_box_ref.append(&expander);
            }

            drop(profs);

            // Add Profile Action Row at bottom
            let add_row = ActionRow::builder()
                .title("Add New Profile")
                .subtitle("Create an additional layout configuration for this device")
                .build();

            let add_btn = Button::from_icon_name("list-add-symbolic");
            add_btn.add_css_class("flat");
            add_btn.set_valign(gtk::Align::Center);
            add_btn.set_tooltip_text(Some("Create New Profile"));

            let profs_add = profs_ref.clone();
            let act_id_add = act_id_ref.clone();
            let act_by_dev_add = act_by_dev_ref.clone();
            let devs_add = conn_devs_prof.clone();
            let dk_add = cur_dev_key.clone();
            let on_update_add = on_update_cb.clone();
            let self_cell_add = self_cell.clone();
            let self_pend_add = self_pending.clone();
            let exp_add = expanded_ids_ref.clone();

            add_btn.connect_clicked(move |_| {
                let mut pr = profs_add.borrow_mut();
                let count = pr.iter().filter(|p| p.device_kind == cur_dev).count();
                let new_profile = Profile::new_for_device(format!("Profile {}", count + 1), cur_dev);
                let new_id = new_profile.id.clone();
                pr.push(new_profile);
                ensure_default_profile_for_device(&mut pr, cur_dev);
                exp_add.borrow_mut().insert(new_id.clone());
                if is_main_gui_deck {
                    *act_id_add.borrow_mut() = new_id;
                    drop(pr);
                    on_update_add();
                } else {
                    let mut map = act_by_dev_add.borrow_mut();
                    let devs = devs_add.borrow();
                    if devs.iter().any(|d| d.stable_key() == dk_add) {
                        map.insert(dk_add.clone(), new_id.clone());
                    } else {
                        map.insert(format!("{cur_dev:?}"), new_id);
                    }
                    ProfileStore::save_profiles_async(&pr, &map);
                    drop(pr);
                }
                schedule_deferred_rebuild(&self_cell_add, &self_pend_add);
            });

            add_row.add_suffix(&add_btn);
            list_box_ref.append(&add_row);
        })
    };
    *render_profiles_cell.borrow_mut() = Some(render_profiles.clone());

    // Initial render
    render_profiles();

    // When target device dropdown changes in Settings:
    let target_choices_clone = target_dev_choices.clone();
    let sel_dev_dd = selected_device_kind.clone();
    let sel_key_dd = selected_device_key.clone();
    let render_cell_dd = render_profiles_cell.clone();
    let render_pend_dd = render_profiles_pending.clone();
    let sched_smart_dd = schedule_refresh_smart_ui.clone();
    target_dev_dropdown.connect_selected_notify(move |dd| {
        let sel = dd.selected() as usize;
        if let Some((kind, skey, _)) = target_choices_clone.get(sel) {
            *sel_dev_dd.borrow_mut() = *kind;
            *sel_key_dd.borrow_mut() = skey.clone();
            sched_smart_dd();
            schedule_deferred_rebuild(&render_cell_dd, &render_pend_dd);
        }
    });

    profiles_page.add(&list_group);
    window.add(&profiles_page);

    // ===================== Page 3: System (Matching Mockup) =====================
    let system_page = PreferencesPage::builder()
        .title("System")
        .icon_name("preferences-system-symbolic")
        .build();

    let appearance_group = PreferencesGroup::builder()
        .title("Appearance")
        .description("Choose between Midnight Dark and your desktop system theme")
        .build();

    let theme_options = gtk::StringList::new(&[
        "Midnight Dark",
        "Follow System",
    ]);
    let initial_theme_idx = match WindowState::load_cached().app_theme {
        AppTheme::MidnightDark => 0,
        AppTheme::System => 1,
    };
    let theme_row = ComboRow::builder()
        .title("Application Theme")
        .subtitle("Midnight Dark follows your system accent color; Follow System matches your desktop light or dark style")
        .model(&theme_options)
        .selected(initial_theme_idx)
        .build();
    theme_row.connect_selected_notify(|row| {
        let theme = match row.selected() {
            1 => AppTheme::System,
            _ => AppTheme::MidnightDark,
        };
        let mut st = WindowState::load_cached();
        st.app_theme = theme;
        st.save();
        crate::ui::theme::apply_theme(theme);
    });
    appearance_group.add(&theme_row);
    system_page.add(&appearance_group);

    let system_group = PreferencesGroup::builder()
        .title("System Integration")
        .description("Configure instant desktop login startup and background tray behavior")
        .build();

    let autostart_row = SwitchRow::builder()
        .title("Start on login")
        .subtitle("Launch Ballista background service automatically as soon as your desktop session starts")
        .active(autostart::is_autostart_enabled())
        .build();
    let reverting_autostart = Rc::new(Cell::new(false));
    {
        let rev_flag = reverting_autostart.clone();
        autostart_row.connect_active_notify(move |sw| {
            if rev_flag.get() {
                return;
            }
            let desired = sw.is_active();
            sw.set_sensitive(false);
            let (tx, rx) = async_channel::bounded::<Result<(), String>>(1);
            std::thread::spawn(move || {
                let _ = tx.send_blocking(autostart::set_autostart_enabled(desired));
            });
            let sw_done = sw.clone();
            let rev_done = rev_flag.clone();
            glib::spawn_future_local(async move {
                if let Ok(Err(e)) = rx.recv().await {
                    tracing::warn!("Failed to update autostart setting: {e}");
                    rev_done.set(true);
                    sw_done.set_active(!desired);
                    rev_done.set(false);
                }
                sw_done.set_sensitive(true);
            });
        });
    }
    system_group.add(&autostart_row);

    let close_options = gtk::StringList::new(&[
        "Ask Every Time",
        "Keep Running in Tray",
        "Quit Ballista",
    ]);
    let initial_close_idx = match WindowState::load_cached().close_behavior {
        CloseBehavior::Ask => 0,
        CloseBehavior::MinimizeToTray => 1,
        CloseBehavior::Quit => 2,
    };
    let close_behavior_row = ComboRow::builder()
        .title("When Closing Window")
        .subtitle("Choose whether closing the window hides Ballista to the system tray or quits completely")
        .model(&close_options)
        .selected(initial_close_idx)
        .build();
    close_behavior_row.connect_selected_notify(|row| {
        let behavior = match row.selected() {
            1 => CloseBehavior::MinimizeToTray,
            2 => CloseBehavior::Quit,
            _ => CloseBehavior::Ask,
        };
        let mut st = WindowState::load_cached();
        st.close_behavior = behavior;
        st.save();
    });
    system_group.add(&close_behavior_row);

    let autoupdate_row = SwitchRow::builder()
        .title("Automatic update check")
        .subtitle("Check for Ballista and plugin updates when the window opens")
        .active(WindowState::load_cached().auto_update_check)
        .build();
    autoupdate_row.connect_active_notify(|sw| {
        let mut st = WindowState::load_cached();
        st.auto_update_check = sw.is_active();
        st.save();
    });
    system_group.add(&autoupdate_row);

    system_page.add(&system_group);

    let storage_group = PreferencesGroup::builder()
        .title("Plugin Storage")
        .description("Freedesktop StreamController and Ballista plugin location")
        .build();

    let path_row = ActionRow::builder()
        .title("Installed Plugins Directory")
        .subtitle("~/.local/share/ballista/plugins/")
        .icon_name("folder-symbolic")
        .build();

    let open_folder_btn = Button::with_label("Open Folder");
    open_folder_btn.set_valign(gtk::Align::Center);
    open_folder_btn.add_css_class("flat");
    {
        let win_open = window.clone();
        open_folder_btn.connect_clicked(move |_| {
            let path = shellexpand_plugins_dir();
            let _ = std::fs::create_dir_all(&path);
            gtk::FileLauncher::new(Some(&gio::File::for_path(&path)))
                .launch(Some(&win_open), gio::Cancellable::NONE, |_| {});
        });
    }
    path_row.add_suffix(&open_folder_btn);
    storage_group.add(&path_row);

    system_page.add(&storage_group);

    let logs_group = PreferencesGroup::builder()
        .title("Troubleshooting &amp; Logs")
        .description("Share Ballista and plugin diagnostic logs when reporting issues")
        .build();

    let logs_row = ActionRow::builder()
        .title("Application Logs")
        .subtitle("~/.local/share/ballista/logs/")
        .icon_name("text-x-generic-symbolic")
        .build();

    let open_logs_btn = Button::with_label("Open Logs Folder");
    open_logs_btn.set_valign(gtk::Align::Center);
    open_logs_btn.add_css_class("flat");
    open_logs_btn.set_tooltip_text(Some("Open Ballista logs directory in your file manager"));
    {
        let win_logs = window.clone();
        open_logs_btn.connect_clicked(move |_| {
            let path = crate::core::logging::ensure_logs_dir();
            gtk::FileLauncher::new(Some(&gio::File::for_path(&path)))
                .launch(Some(&win_logs), gio::Cancellable::NONE, |_| {});
        });
    }
    logs_row.add_suffix(&open_logs_btn);
    logs_group.add(&logs_row);

    system_page.add(&logs_group);
    window.add(&system_page);

    // ===================== Page 4: About =====================
    let about_page = PreferencesPage::builder()
        .title("About")
        .icon_name("help-about-symbolic")
        .build();

    let (ver_num, ver_stage) = format_ballista_version(env!("CARGO_PKG_VERSION"));
    let version_badge_text = format!("{ver_num} ({ver_stage})");

    // Centered Hero Header with Application Icon
    let hero_group = PreferencesGroup::new();
    let hero_box = Box::new(Orientation::Vertical, 8);
    hero_box.set_halign(gtk::Align::Center);
    hero_box.set_margin_top(10);
    hero_box.set_margin_bottom(8);

    let app_icon = load_ballista_about_icon(96);
    app_icon.set_halign(gtk::Align::Center);
    hero_box.append(&app_icon);

    let app_title = gtk::Label::new(Some("Ballista"));
    app_title.add_css_class("about-app-title");
    app_title.set_halign(gtk::Align::Center);
    app_title.set_margin_top(4);
    hero_box.append(&app_title);

    let app_subtitle = gtk::Label::new(Some("Native Linux Elgato Stream Deck Studio"));
    app_subtitle.add_css_class("dim-label");
    app_subtitle.set_halign(gtk::Align::Center);
    hero_box.append(&app_subtitle);

    let ver_pill = gtk::Label::new(Some(&version_badge_text));
    ver_pill.add_css_class("about-version-pill");
    ver_pill.set_halign(gtk::Align::Center);
    ver_pill.set_margin_top(4);
    hero_box.append(&ver_pill);

    hero_group.add(&hero_box);
    about_page.add(&hero_group);

    // Application Details Group
    let details_group = PreferencesGroup::builder()
        .title("Application Details")
        .build();

    let version_row = ActionRow::builder()
        .title("Version")
        .subtitle("Release format: stable.beta.alpha")
        .icon_name("dialog-information-symbolic")
        .build();
    let version_value_lbl = gtk::Label::new(Some(&version_badge_text));
    version_value_lbl.set_selectable(true);
    version_value_lbl.add_css_class("about-version-value");
    version_value_lbl.set_valign(gtk::Align::Center);
    version_row.add_suffix(&version_value_lbl);
    details_group.add(&version_row);

    let update_row = ActionRow::builder()
        .title("Software Updates")
        .subtitle("Check GitHub for newer Ballista and plugin releases")
        .icon_name("software-update-available-symbolic")
        .build();
    let update_box = Box::new(Orientation::Horizontal, 8);
    update_box.set_valign(gtk::Align::Center);
    let update_spinner = gtk::Spinner::new();
    update_spinner.set_visible(false);
    let check_updates_btn = Button::with_label("Check for Updates");
    check_updates_btn.add_css_class("flat");
    update_box.append(&update_spinner);
    update_box.append(&check_updates_btn);
    update_row.add_suffix(&update_box);
    {
        let win_upd = window.clone();
        let row_upd = update_row.clone();
        let spin_upd = update_spinner.clone();
        let btn_upd = check_updates_btn.clone();
        let check_plugins_cb = on_check_plugin_updates.clone();
        check_updates_btn.connect_clicked(move |_| {
            btn_upd.set_sensitive(false);
            spin_upd.set_visible(true);
            spin_upd.start();
            row_upd.set_subtitle("Checking for Ballista and plugin updates...");

            let app_result: Rc<RefCell<Option<crate::ui::updater::ManualCheckStatus>>> =
                Rc::new(RefCell::new(None));
            let plugin_result: Rc<RefCell<Option<usize>>> =
                Rc::new(RefCell::new(if check_plugins_cb.is_some() { None } else { Some(0) }));

            let finish_if_ready: Rc<dyn Fn()> = {
                let app_res = app_result.clone();
                let plug_res = plugin_result.clone();
                let win_toast = win_upd.clone();
                let row_done = row_upd.clone();
                let spin_done = spin_upd.clone();
                let btn_done = btn_upd.clone();
                Rc::new(move || {
                    let (Some(app_status), Some(plugin_count)) =
                        (app_res.borrow().clone(), *plug_res.borrow())
                    else {
                        return;
                    };
                    spin_done.stop();
                    spin_done.set_visible(false);
                    btn_done.set_sensitive(true);

                    let plugin_suffix = if plugin_count == 1 {
                        Some("1 plugin update available in Store".to_string())
                    } else if plugin_count > 1 {
                        Some(format!("{plugin_count} plugin updates available in Store"))
                    } else {
                        None
                    };

                    match app_status {
                        crate::ui::updater::ManualCheckStatus::UpdateAvailable(ver) => {
                            let msg = match plugin_suffix {
                                Some(ps) => format!("Ballista {ver} is available · {ps}"),
                                None => format!("Ballista {ver} is available"),
                            };
                            row_done.set_subtitle(&msg);
                        }
                        crate::ui::updater::ManualCheckStatus::UpToDate(ver) => {
                            let msg = match plugin_suffix {
                                Some(ps) => format!("Ballista {ver} is up to date · {ps}"),
                                None => format!("Ballista {ver} and all plugins are up to date"),
                            };
                            row_done.set_subtitle(&msg);
                            win_toast.add_toast(adw::Toast::new(&msg));
                        }
                        crate::ui::updater::ManualCheckStatus::Error(err) => {
                            let msg = match plugin_suffix {
                                Some(ps) => format!("{err} · {ps}"),
                                None => err,
                            };
                            row_done.set_subtitle(&msg);
                            win_toast.add_toast(adw::Toast::new(&msg));
                        }
                    }
                })
            };

            {
                let app_res = app_result.clone();
                let finish = finish_if_ready.clone();
                crate::ui::updater::check_for_update_interactive(&win_upd, move |status| {
                    *app_res.borrow_mut() = Some(status);
                    finish();
                });
            }

            if let Some(ref run_plugin_check) = check_plugins_cb {
                let plug_res = plugin_result.clone();
                let finish = finish_if_ready.clone();
                run_plugin_check(std::boxed::Box::new(move |updates| {
                    *plug_res.borrow_mut() = Some(updates.len());
                    finish();
                }));
            }
        });
    }
    details_group.add(&update_row);

    let license_row = ActionRow::builder()
        .title("License")
        .subtitle("GNU General Public License v3.0 or later")
        .icon_name("text-x-generic-symbolic")
        .build();
    let license_value_lbl = gtk::Label::new(Some("GPL-3.0-or-later"));
    license_value_lbl.add_css_class("dim-label");
    license_value_lbl.set_valign(gtk::Align::Center);
    license_row.add_suffix(&license_value_lbl);
    details_group.add(&license_row);

    about_page.add(&details_group);

    // Project & Community Links Group
    let links_group = PreferencesGroup::builder()
        .title("Links")
        .build();

    let make_link_row = |title: &str, subtitle: &str, icon: &str, url: &'static str| {
        let row = ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .icon_name(icon)
            .activatable(true)
            .build();
        let ext_icon = Image::from_icon_name("adw-external-link-symbolic");
        ext_icon.add_css_class("dim-label");
        ext_icon.set_valign(gtk::Align::Center);
        row.add_suffix(&ext_icon);

        let win_ref = window.clone();
        row.connect_activated(move |_| {
            gtk::UriLauncher::new(url).launch(Some(&win_ref), gio::Cancellable::NONE, |_| {});
        });
        row
    };

    links_group.add(&make_link_row(
        "GitHub Repository",
        BALLISTA_GITHUB_URL,
        "web-browser-symbolic",
        BALLISTA_GITHUB_URL,
    ));
    links_group.add(&make_link_row(
        "Ballista Market",
        BALLISTA_MARKET_URL,
        "system-software-install-symbolic",
        BALLISTA_MARKET_URL,
    ));
    links_group.add(&make_link_row(
        "Discord Community",
        BALLISTA_DISCORD_URL,
        "user-available-symbolic",
        BALLISTA_DISCORD_URL,
    ));

    about_page.add(&links_group);
    window.add(&about_page);

    // Break self-referential rebuild closure cycles and cancel any queued deferred rebuilds
    // when Preferences closes so closed windows never leak or rebuild destroyed widgets.
    {
        let net_cell_clr = refresh_net_list_cell.clone();
        let smart_cell_clr = refresh_smart_ui_cell.clone();
        let prof_cell_clr = render_profiles_cell.clone();
        let ext_slot_clr = external_refresh_slot.clone();
        let smart_slot_clr = smart_ctx.as_ref().map(|c| c.status_refresh_slot.clone());
        window.connect_destroy(move |_| {
            *net_cell_clr.borrow_mut() = None;
            *smart_cell_clr.borrow_mut() = None;
            *prof_cell_clr.borrow_mut() = None;
            if let Some(ref slot) = ext_slot_clr {
                *slot.borrow_mut() = None;
            }
            if let Some(ref slot) = smart_slot_clr {
                *slot.borrow_mut() = None;
            }
        });
    }

    window
}

fn shellexpand_plugins_dir() -> String {
    glib::user_data_dir()
        .join("ballista")
        .join("plugins")
        .to_string_lossy()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::format_ballista_version;
    use crate::ui::updater::is_newer_version;

    #[test]
    fn formats_stable_beta_alpha_versions() {
        assert_eq!(
            format_ballista_version("0.1.0"),
            ("0.1.0".to_string(), "Beta 1".to_string())
        );
        assert_eq!(
            format_ballista_version("0.0.1"),
            ("0.0.1".to_string(), "Alpha 1".to_string())
        );
        assert_eq!(
            format_ballista_version("1.0.0"),
            ("1.0.0".to_string(), "Stable".to_string())
        );
        assert_eq!(
            format_ballista_version("0.2.3"),
            ("0.2.3".to_string(), "Beta 2 · Alpha 3".to_string())
        );
    }

    #[test]
    fn semver_update_check_only_prompts_when_remote_is_strictly_newer() {
        assert!(is_newer_version("0.1.2", "0.1.1"));
        assert!(is_newer_version("0.2.0", "0.1.9"));
        assert!(is_newer_version("1.0.0", "0.9.9"));
        assert!(is_newer_version("v0.1.3", "0.1.2"));

        // Equal or older remote versions must NEVER prompt a downgrade
        assert!(!is_newer_version("0.1.2", "0.1.2"));
        assert!(!is_newer_version("0.1.1", "0.1.2"));
        assert!(!is_newer_version("0.0.9", "0.1.2"));
        assert!(!is_newer_version("", "0.1.2"));
        assert!(!is_newer_version("not-a-version", "0.1.2"));
    }
}