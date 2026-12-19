#![allow(deprecated)]

use crate::core::network_deck::{
    discover_network_docks, normalize_endpoint, probe_endpoint, DiscoveredNetworkDock,
};
use crate::core::{autostart, ConnectedDevice, HardwareManager};
use crate::models::{AppTheme, CloseBehavior, DeviceKind, Profile, ProfileStore, WindowState};
use adw::prelude::*;
use adw::{ActionRow, ComboRow, EntryRow, PreferencesGroup, PreferencesPage, PreferencesWindow, SwitchRow};
use gdk_pixbuf::prelude::PixbufLoaderExt;
use gtk::gdk;
use gtk::gio;
use gtk::{Adjustment, Box, Button, Image, ListBox, Orientation, Popover};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const BALLISTA_ICON_SVG: &[u8] =
    include_bytes!("../../resources/icons/hicolor/scalable/apps/io.github.oparada1988.Ballista.svg");
const BALLISTA_GITHUB_URL: &str = "https://github.com/oparada1988/Ballista";
const BALLISTA_DISCORD_URL: &str = "https://discord.gg/KJZVZvxSDE";
const BALLISTA_MARKET_URL: &str = "https://github.com/oparada1988/Ballista-Market";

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
) -> PreferencesWindow {
    let window = PreferencesWindow::builder()
        .title("Preferences")
        .transient_for(parent)
        .modal(true)
        .default_width(660)
        .default_height(560)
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

    // Self-referential holder so row callbacks (Connect / Forget) can re-render the list cleanly
    let refresh_net_list_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

    let refresh_net_list: Rc<dyn Fn()> = {
        let list_box = net_list_box.clone();
        let conn_devs = connected_devices.clone();
        let on_dev_ref = on_devices_refreshed.clone();
        let sync_dd = sync_settings_device_dropdown.clone();
        let disc_docks = discovered_docks.clone();
        let scanning_flag = is_scanning.clone();
        let notice_ref = status_notice.clone();
        let self_cell = refresh_net_list_cell.clone();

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
                dismiss_btn.connect_clicked(move |_| {
                    *n_clr.borrow_mut() = None;
                    if let Some(ref f) = *sc_clr.borrow() {
                        f();
                    }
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
                remove_btn.connect_clicked(move |_| {
                    let mut s = WindowState::load_cached();
                    s.paired_network_decks
                        .retain(|x| normalize_endpoint(x).as_deref() != Some(ep_rem.as_str()));
                    s.save();

                    if let Some(ref cb) = cb_rem {
                        cb();
                    }
                    sync_dd_rem();
                    if let Some(ref f) = *sc_rem.borrow() {
                        f();
                    }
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
                    if let Some(ref f) = *sc_pair.borrow() {
                        f();
                    }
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
        let ref_net_ext = refresh_net_list.clone();
        *slot.borrow_mut() = Some(Rc::new(move || {
            sync_dd_ext();
            ref_net_ext();
        }));
    }

    // Async real LAN scan launcher (used on Scan button click and automatically on Preferences open)
    let start_lan_scan: Rc<dyn Fn()> = {
        let spin_c = scan_spinner.clone();
        let btn_c = scan_button.clone();
        let scanning_c = is_scanning.clone();
        let disc_c = discovered_docks.clone();
        let notice_c = status_notice.clone();
        let ref_c = refresh_net_list.clone();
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
            ref_c();

            let (tx, rx) = async_channel::bounded::<Vec<DiscoveredNetworkDock>>(1);
            std::thread::spawn(move || {
                let found = discover_network_docks();
                let _ = tx.send_blocking(found);
            });

            let spin_done = spin_c.clone();
            let btn_done = btn_c.clone();
            let scanning_done = scanning_c.clone();
            let disc_done = disc_c.clone();
            let ref_done = ref_c.clone();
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
                ref_done();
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
    let ref_list_man = refresh_net_list.clone();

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
            ref_list_man();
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
        let ref_done = ref_list_man.clone();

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

            ref_done();
        });
    });

    // Connect scan button action to real async LAN discovery
    let scan_trigger = start_lan_scan.clone();
    scan_button.connect_clicked(move |_| {
        scan_trigger();
    });

    decks_page.add(&network_group);
    window.add(&decks_page);

    // ===================== Page 2: Profiles (Device-Specific, Interactive) =====================
    let profiles_page = PreferencesPage::builder()
        .title("Profiles")
        .icon_name("view-list-bullet-symbolic")
        .build();

    let dev_profile_group = PreferencesGroup::builder()
        .title("Device Profiles")
        .description("Profiles are device-specific based on hardware key layouts and dial capabilities")
        .build();

    // Device selector dropdown in Profiles tab - ONLY connected hardware
    let dev_select_row = ActionRow::builder()
        .title("Target Device")
        .subtitle("Select hardware model to manage its profiles")
        .build();

    let devs_lock = connected_devices.borrow();
    let target_dev_choices: Vec<(DeviceKind, String)> = if devs_lock.is_empty() {
        vec![(DeviceKind::StreamDeckPlus, "Simulated Stream Deck +".into())]
    } else {
        let mut seen = std::collections::HashSet::new();
        let mut list = Vec::new();
        for d in devs_lock.iter() {
            if seen.insert(d.kind) {
                list.push((d.kind, d.name.clone()));
            }
        }
        list
    };
    drop(devs_lock);

    let target_names: Vec<&str> = target_dev_choices.iter().map(|(_, name)| name.as_str()).collect();
    let target_dev_dropdown = gtk::DropDown::from_strings(&target_names);
    target_dev_dropdown.set_valign(gtk::Align::Center);

    let initial_pos = target_dev_choices.iter().position(|(k, _)| *k == main_window_dev_kind).unwrap_or(0);
    target_dev_dropdown.set_selected(initial_pos as u32);
    dev_select_row.add_suffix(&target_dev_dropdown);
    dev_profile_group.add(&dev_select_row);

    profiles_page.add(&dev_profile_group);

    // Profiles List Group
    let list_group = PreferencesGroup::builder()
        .title("Configured Profiles")
        .build();

    let profiles_list_box = ListBox::new();
    profiles_list_box.add_css_class("boxed-list");
    list_group.add(&profiles_list_box);

    let selected_device_kind = Rc::new(RefCell::new(main_window_dev_kind));

    // Dynamic rendering of the profiles list
    let render_profiles_cell: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

    let render_profiles = {
        let list_box_ref = profiles_list_box.clone();
        let profs_ref = profiles.clone();
        let act_id_ref = active_profile_id.clone();
        let act_by_dev_ref = active_by_device.clone();
        let conn_devs_prof = connected_devices.clone();
        let sel_dev_ref = selected_device_kind.clone();
        let on_update_cb = on_profile_updated.clone();
        let self_cell = render_profiles_cell.clone();

        Rc::new(move || {
            list_box_ref.select_row(None::<&gtk::ListBoxRow>);
            while let Some(child) = list_box_ref.first_child() {
                list_box_ref.remove(&child);
            }

            let cur_dev = *sel_dev_ref.borrow();
            let profs = profs_ref.borrow();

            let matching_indices: Vec<usize> = profs
                .iter()
                .enumerate()
                .filter(|(_, p)| p.device_kind == cur_dev)
                .map(|(i, _)| i)
                .collect();

            let matching_count = matching_indices.len();

            // Resolve the true active profile ID for `cur_dev` without conflating secondary devices
            // with the main window's active device.
            let act_id = if cur_dev == main_window_dev_kind {
                act_id_ref.borrow().clone()
            } else {
                let devs = conn_devs_prof.borrow();
                let act_map = act_by_dev_ref.borrow();
                let mapped = devs
                    .iter()
                    .find(|d| d.kind == cur_dev)
                    .and_then(|d| act_map.get(&d.stable_key()).cloned())
                    .or_else(|| act_map.get(&format!("{cur_dev:?}")).cloned());
                mapped
                    .filter(|mid| matching_indices.iter().any(|&i| profs[i].id == *mid))
                    .or_else(|| matching_indices.first().map(|&i| profs[i].id.clone()))
                    .unwrap_or_default()
            };

            for &idx in &matching_indices {
                let p = &profs[idx];
                let is_active = p.id == act_id;
                let p_id = p.id.clone();
                let p_name = p.name.clone();

                let escaped_name = glib::markup_escape_text(&p.name);
                let row = ActionRow::builder()
                    .title(escaped_name.as_str())
                    .subtitle(if is_active { "Active Profile" } else { "Click to activate" })
                    .icon_name(if is_active { "starred-symbolic" } else { "view-list-bullet-symbolic" })
                    .activatable(true)
                    .build();

                let row_action_box = Box::new(Orientation::Horizontal, 4);
                row_action_box.set_valign(gtk::Align::Center);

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
                let pop_save = popover.clone();
                let entry_save = entry.clone();

                let do_rename = move || {
                    let new_text = entry_save.text().to_string();
                    if !new_text.trim().is_empty() {
                        let mut pr = profs_rename.borrow_mut();
                        if let Some(target) = pr.iter_mut().find(|p| p.id == p_id_rename) {
                            target.name = new_text.trim().to_string();
                        }
                        if cur_dev == main_window_dev_kind {
                            drop(pr);
                            on_update_rename();
                        } else {
                            ProfileStore::save_profiles_async(&pr, &act_by_dev_rename.borrow());
                            drop(pr);
                        }
                        pop_save.popdown();
                        if let Some(ref r) = *self_cell_rename.borrow() {
                            r();
                        }
                    }
                };

                let do_rename_enter = do_rename.clone();
                entry.connect_activate(move |_| {
                    do_rename_enter();
                });
                save_btn.connect_clicked(move |_| {
                    do_rename();
                });

                row_action_box.append(&rename_btn);

                // Delete Button (only if more than 1 profile for this device)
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

                    del_btn.connect_clicked(move |_| {
                        let mut pr = profs_del.borrow_mut();
                        pr.retain(|p| p.id != p_id_del);
                        let fallback_id = pr
                            .iter()
                            .find(|p| p.device_kind == cur_dev)
                            .map(|p| p.id.clone());
                        if cur_dev == main_window_dev_kind {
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
                        if let Some(ref r) = *self_cell_del.borrow() {
                            r();
                        }
                    });
                }
                row_action_box.append(&del_btn);

                row.add_suffix(&row_action_box);

                // Clicking the row activates it without switching the main application window device
                let profs_click = profs_ref.clone();
                let act_id_click = act_id_ref.clone();
                let act_by_dev_click = act_by_dev_ref.clone();
                let devs_click = conn_devs_prof.clone();
                let p_id_click = p_id.clone();
                let on_update_click = on_update_cb.clone();
                let self_cell_click = self_cell.clone();

                row.connect_activated(move |_| {
                    if cur_dev == main_window_dev_kind {
                        *act_id_click.borrow_mut() = p_id_click.clone();
                        on_update_click();
                    } else {
                        let mut map = act_by_dev_click.borrow_mut();
                        let devs = devs_click.borrow();
                        let mut updated_any = false;
                        for d in devs.iter().filter(|d| d.kind == cur_dev) {
                            map.insert(d.stable_key(), p_id_click.clone());
                            updated_any = true;
                        }
                        if !updated_any {
                            map.insert(format!("{cur_dev:?}"), p_id_click.clone());
                        }
                        ProfileStore::save_profiles_async(&profs_click.borrow(), &map);
                    }
                    if let Some(ref r) = *self_cell_click.borrow() {
                        r();
                    }
                });

                list_box_ref.append(&row);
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
            let on_update_add = on_update_cb.clone();
            let self_cell_add = self_cell.clone();

            add_btn.connect_clicked(move |_| {
                let mut pr = profs_add.borrow_mut();
                let count = pr.iter().filter(|p| p.device_kind == cur_dev).count();
                let new_profile = Profile::new_for_device(format!("Profile {}", count + 1), cur_dev);
                let new_id = new_profile.id.clone();
                pr.push(new_profile);
                if cur_dev == main_window_dev_kind {
                    *act_id_add.borrow_mut() = new_id;
                    drop(pr);
                    on_update_add();
                } else {
                    let mut map = act_by_dev_add.borrow_mut();
                    let devs = devs_add.borrow();
                    let mut updated_any = false;
                    for d in devs.iter().filter(|d| d.kind == cur_dev) {
                        map.insert(d.stable_key(), new_id.clone());
                        updated_any = true;
                    }
                    if !updated_any {
                        map.insert(format!("{cur_dev:?}"), new_id);
                    }
                    ProfileStore::save_profiles_async(&pr, &map);
                    drop(pr);
                }
                if let Some(ref r) = *self_cell_add.borrow() {
                    r();
                }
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
    let render_dd = render_profiles.clone();
    target_dev_dropdown.connect_selected_notify(move |dd| {
        let sel = dd.selected() as usize;
        if let Some((kind, _)) = target_choices_clone.get(sel) {
            *sel_dev_dd.borrow_mut() = *kind;
            render_dd();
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
        .title("Troubleshooting & Logs")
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