use crate::core::ConnectedDevice;
use crate::ui::store::{format_store_updates_tooltip, PluginUpdateSummary};
use adw::HeaderBar;
use gtk::prelude::*;
use gtk::{Box, Button, DropDown, Image, Label, Orientation, Overlay, StringList};

#[derive(Clone)]
pub struct Header {
    pub header_bar: HeaderBar,
    pub device_dropdown: DropDown,
    pub profile_dropdown: DropDown,
    pub store_button: Button,
    pub store_badge: Label,
    pub settings_button: Button,
}

impl Header {
    pub fn new() -> Self {
        let header_bar = HeaderBar::new();
        header_bar.add_css_class("ballista-headerbar");
        header_bar.set_show_title(false);

        // Left Controls: Device & Profile dropdowns
        let left_box = Box::new(Orientation::Horizontal, 8);
        left_box.set_margin_start(4);

        let initial_devices = StringList::new(&["Scanning Devices..."]);
        let device_dropdown = DropDown::new(Some(initial_devices), Option::<gtk::Expression>::None);
        device_dropdown.add_css_class("device-dropdown");
        device_dropdown.set_tooltip_text(Some("Select Hardware Device"));

        let profiles = StringList::new(&["Loading..."]);
        let profile_dropdown = DropDown::new(Some(profiles), Option::<gtk::Expression>::None);
        profile_dropdown.add_css_class("profile-dropdown");
        profile_dropdown.set_tooltip_text(Some("Select Active Profile"));

        left_box.append(&device_dropdown);
        left_box.append(&profile_dropdown);
        header_bar.pack_start(&left_box);

        // Right Controls: Store & Settings
        let right_box = Box::new(Orientation::Horizontal, 4);
        right_box.set_margin_end(4);

        if let Some(display) = gtk::gdk::Display::default() {
            let icon_theme = gtk::IconTheme::for_display(&display);
            let mut icon_dirs = vec![
                glib::user_data_dir().join("ballista").join("icons"),
                std::path::PathBuf::from("/usr/local/share/ballista/icons"),
                std::path::PathBuf::from("/usr/share/ballista/icons"),
                std::path::PathBuf::from("resources/icons"),
            ];
            if let Ok(exe) = std::env::current_exe() {
                if let Some(exe_dir) = exe.parent() {
                    icon_dirs.push(exe_dir.join("resources").join("icons"));
                    icon_dirs.push(exe_dir.join("..").join("share").join("ballista").join("icons"));
                    icon_dirs.push(exe_dir.join("..").join("..").join("resources").join("icons"));
                }
            }
            for dir in icon_dirs {
                if dir.exists() {
                    icon_theme.add_search_path(&dir);
                }
            }
        }

        let store_icon = Image::from_icon_name("store-badge-symbolic");
        store_icon.set_pixel_size(16);
        store_icon.set_halign(gtk::Align::Center);
        store_icon.set_valign(gtk::Align::Center);

        let store_badge = Label::new(None);
        store_badge.add_css_class("store-update-count-badge");
        store_badge.set_halign(gtk::Align::End);
        store_badge.set_valign(gtk::Align::Start);
        store_badge.set_can_target(false);
        store_badge.set_visible(false);

        let store_overlay = Overlay::new();
        store_overlay.set_size_request(32, 32);
        store_overlay.set_child(Some(&store_icon));
        store_overlay.add_overlay(&store_badge);

        let store_button = Button::new();
        store_button.set_child(Some(&store_overlay));
        store_button.set_tooltip_text(Some("Ballista Market"));
        store_button.add_css_class("flat");
        store_button.add_css_class("header-store-btn");

        let settings_button = Button::from_icon_name("emblem-system-symbolic");
        settings_button.set_tooltip_text(Some("Preferences & Settings"));
        settings_button.add_css_class("flat");

        right_box.append(&store_button);
        right_box.append(&settings_button);
        header_bar.pack_end(&right_box);

        Self {
            header_bar,
            device_dropdown,
            profile_dropdown,
            store_button,
            store_badge,
            settings_button,
        }
    }

    /// Updates the headerbar Store icon tint, numeric badge, and hover tooltip
    /// based on currently available plugin updates from Ballista Market.
    pub fn set_store_updates(&self, updates: &[PluginUpdateSummary]) {
        if updates.is_empty() {
            self.store_button.remove_css_class("has-updates");
            self.store_badge.set_label("");
            self.store_badge.set_visible(false);
            self.store_button
                .set_tooltip_text(Some("Ballista Market"));
        } else {
            self.store_button.add_css_class("has-updates");
            let count_text = if updates.len() > 9 {
                "9+".to_string()
            } else {
                updates.len().to_string()
            };
            self.store_badge.set_label(&count_text);
            self.store_badge.set_visible(true);
            let tooltip = format_store_updates_tooltip(updates);
            self.store_button.set_tooltip_text(Some(&tooltip));
        }
    }

    pub fn populate_devices(&self, devices: &[ConnectedDevice]) {
        let mut names: Vec<String> = Vec::new();
        if devices.is_empty() {
            names.push("No Devices Detected (Simulated)".into());
        } else {
            // Count device occurrences to cleanly disambiguate only if multiple of identical model are attached
            let mut model_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
            for d in devices {
                *model_counts.entry(d.name.clone()).or_insert(0) += 1;
            }
            let mut model_indices: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
            for d in devices {
                let count = *model_counts.get(&d.name).unwrap_or(&1);
                if count > 1 {
                    let idx = model_indices.entry(d.name.clone()).or_insert(0);
                    *idx += 1;
                    names.push(format!("{} #{}", d.name, idx));
                } else {
                    names.push(d.name.clone());
                }
            }
        }

        if !dropdown_string_list_matches(&self.device_dropdown, &names) {
            let str_refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
            let list = StringList::new(&str_refs);
            self.device_dropdown.set_model(Some(&list));
        }
    }

    pub fn update_profiles(&self, names: &[String], selected_idx: usize) {
        if !dropdown_string_list_matches(&self.profile_dropdown, names) {
            let str_refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
            let list = StringList::new(&str_refs);
            self.profile_dropdown.set_model(Some(&list));
        }
        let target_pos = selected_idx as u32;
        if selected_idx < names.len() && self.profile_dropdown.selected() != target_pos {
            self.profile_dropdown.set_selected(target_pos);
        }
    }
}

/// Returns `true` when `dd`'s current `StringList` model already contains the exact same strings
/// in the exact same order, avoiding unnecessary `GtkDropDown::set_model` swaps (which tear down
/// internal `GtkSingleSelection` / popover `GtkListView` state).
fn dropdown_string_list_matches(dd: &DropDown, expected: &[String]) -> bool {
    let Some(model) = dd.model() else {
        return false;
    };
    let Some(list) = model.downcast_ref::<StringList>() else {
        return false;
    };
    if list.n_items() as usize != expected.len() {
        return false;
    }
    expected
        .iter()
        .enumerate()
        .all(|(i, want)| list.string(i as u32).as_deref() == Some(want.as_str()))
}
