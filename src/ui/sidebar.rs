use crate::core::PluginManager;
use crate::models::WindowState;
use crate::native_sdk::TargetCaps;
use gtk::prelude::*;
use gtk::{
    Box, Button, Image, Label, ListBox, Orientation, Revealer, RevealerTransitionType,
    ScrolledWindow, SearchEntry,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct SelectedAction {
    pub plugin_id: String,
    pub plugin_name: String,
    pub action_id: String,
    pub action_name: String,
    pub icon_name: String,
    #[serde(default)]
    pub caps: TargetCaps,
}

struct SidebarCategoryEntry {
    group_box: Box,
    revealer: Revealer,
    arrow: Image,
    plugin_id: String,
    rows: Vec<(Box, String)>,
}

pub struct Sidebar {
    pub container: Box,
    pub search_entry: SearchEntry,
    pub list_box: ListBox,
    categories: Rc<RefCell<Vec<SidebarCategoryEntry>>>,
    empty_search_label: Label,
    pub active_drag_caps: Rc<Cell<Option<TargetCaps>>>,
}

impl Sidebar {
    pub fn new() -> Self {
        let container = Box::new(Orientation::Vertical, 6);
        container.add_css_class("action-sidebar");
        container.set_hexpand(false);
        container.set_size_request(240, -1);

        // Search Bar at Top
        let search_box = Box::new(Orientation::Horizontal, 4);
        search_box.set_margin_top(8);
        search_box.set_margin_bottom(6);
        search_box.set_margin_start(10);
        search_box.set_margin_end(10);

        let search_entry = SearchEntry::new();
        search_entry.set_placeholder_text(Some("Search actions..."));
        search_entry.set_hexpand(true);
        search_box.append(&search_entry);
        container.append(&search_box);

        // Actions Scrolled Window
        let scrolled = ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .build();

        let list_box = ListBox::new();
        list_box.set_selection_mode(gtk::SelectionMode::None);

        let empty_search_label = Label::new(Some("No matching actions"));
        empty_search_label.add_css_class("dim-label");
        empty_search_label.set_margin_top(24);
        empty_search_label.set_halign(gtk::Align::Center);
        empty_search_label.set_visible(false);

        let list_wrap = Box::new(Orientation::Vertical, 0);
        list_wrap.append(&list_box);
        list_wrap.append(&empty_search_label);

        scrolled.set_child(Some(&list_wrap));
        container.append(&scrolled);

        let categories: Rc<RefCell<Vec<SidebarCategoryEntry>>> = Rc::new(RefCell::new(Vec::new()));

        // Wire search filtering: hides empty category headers, shows empty state,
        // and restores persisted collapsed state when cleared
        let cats_search = categories.clone();
        let empty_lbl_search = empty_search_label.clone();
        search_entry.connect_search_changed(move |entry| {
            Self::apply_search_filter(&cats_search.borrow(), &empty_lbl_search, entry.text().as_str());
        });

        Self {
            container,
            search_entry,
            list_box,
            categories,
            empty_search_label,
            active_drag_caps: Rc::new(Cell::new(None)),
        }
    }

    fn apply_search_filter(
        categories: &[SidebarCategoryEntry],
        empty_label: &Label,
        raw_query: &str,
    ) {
        let q = raw_query.trim().to_lowercase();
        if q.is_empty() {
            let saved = WindowState::load_cached();
            for cat in categories {
                cat.group_box.set_visible(true);
                for (row, _) in &cat.rows {
                    row.set_visible(true);
                }
                let expanded = !saved.is_sidebar_plugin_collapsed(&cat.plugin_id);
                cat.revealer.set_reveal_child(expanded);
                cat.arrow.set_icon_name(Some(if expanded {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            }
            empty_label.set_visible(false);
        } else {
            let mut total_matches = 0usize;
            for cat in categories {
                let mut cat_matches = 0usize;
                for (row, search_text) in &cat.rows {
                    let matched = search_text.contains(&q);
                    row.set_visible(matched);
                    if matched {
                        cat_matches += 1;
                    }
                }
                if cat_matches > 0 {
                    cat.group_box.set_visible(true);
                    cat.revealer.set_reveal_child(true);
                    cat.arrow.set_icon_name(Some("pan-down-symbolic"));
                    total_matches += cat_matches;
                } else {
                    cat.group_box.set_visible(false);
                }
            }
            empty_label.set_visible(total_matches == 0);
        }
    }

    pub fn set_drag_caps_cell(&mut self, cell: Rc<Cell<Option<TargetCaps>>>) {
        self.active_drag_caps = cell;
    }

    pub fn populate_from_plugins<F>(
        &self,
        plugin_manager: &PluginManager,
        native_host: &crate::native_sdk::NativePluginHost,
        on_action_selected: F,
    ) where
        F: Fn(SelectedAction) + 'static + Clone,
    {
        // Clear existing rows
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }
        self.categories.borrow_mut().clear();

        // Load saved collapse states once for the entire sidebar build
        let saved_state = WindowState::load_cached();

        // 1. Native Rust Ballista Built-In Plugins ("Ballista" core suite + any future native plugins)
        for (plugin_id, plugin_name, descriptors) in native_host.list_plugins() {
            let mut visible_actions: Vec<(&str, &str, &str, Option<TargetCaps>)> = descriptors
                .iter()
                .filter(|d| d.show_in_sidebar)
                .map(|d| (d.id.as_str(), d.name.as_str(), d.icon_name.as_str(), Some(d.caps)))
                .collect();
            visible_actions.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));

            if !visible_actions.is_empty() {
                self.append_collapsible_category(
                    &plugin_name,
                    &plugin_id,
                    &visible_actions,
                    &saved_state,
                    on_action_selected.clone(),
                );
            }
        }

        // 2. Dynamically Discovered StreamController / External Plugins
        //    (Exclude `com_oparada_BallistaCore` since it overrides the built-in `BALLISTA` suite above)
        let mut sorted_plugins: Vec<(&String, &crate::core::plugin_manager::DiscoveredPlugin)> =
            plugin_manager
                .plugins
                .iter()
                .filter(|(pid, _)| pid.as_str() != crate::native_sdk::BALLISTA_CORE_MARKET_ID)
                .collect();
        if sorted_plugins.is_empty() {
            let empty_hint = Box::new(Orientation::Vertical, 8);
            empty_hint.set_margin_top(16);
            empty_hint.set_margin_start(16);
            empty_hint.set_margin_end(16);

            let hint_label = Label::new(Some(
                "No external plugins installed.\nClick the Store icon above to install plugins!",
            ));
            hint_label.set_wrap(true);
            hint_label.add_css_class("dim-label");
            hint_label.set_xalign(0.0);
            empty_hint.append(&hint_label);

            self.list_box.append(&empty_hint);
        } else {
            sorted_plugins.sort_by(|a, b| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()));
            for (plugin_id, plugin) in sorted_plugins {
                let mut actions_tuples: Vec<(&str, &str, &str, Option<TargetCaps>)> = plugin
                    .actions
                    .iter()
                    .map(|a| (a.id.as_str(), a.name.as_str(), a.icon_name_or_file.as_str(), a.caps))
                    .collect();
                actions_tuples.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));

                self.append_collapsible_category(
                    &plugin.name,
                    plugin_id,
                    &actions_tuples,
                    &saved_state,
                    on_action_selected.clone(),
                );
            }
        }

        // Re-apply active search query seamlessly if sidebar was refreshed mid-search
        let active_q = self.search_entry.text();
        if !active_q.trim().is_empty() {
            Self::apply_search_filter(&self.categories.borrow(), &self.empty_search_label, active_q.as_str());
        } else {
            self.empty_search_label.set_visible(false);
        }
    }

    fn append_collapsible_category<F>(
        &self,
        category_name: &str,
        plugin_id: &str,
        actions: &[(&str, &str, &str, Option<TargetCaps>)],
        saved_state: &WindowState,
        on_action_selected: F,
    ) where
        F: Fn(SelectedAction) + 'static + Clone,
    {
        let group_box = Box::new(Orientation::Vertical, 2);
        group_box.add_css_class("sidebar-category-group");

        // Clickable Collapsible Header Button with Arrow
        let header_btn = Button::new();
        header_btn.add_css_class("sidebar-category-btn");
        header_btn.add_css_class("flat");

        let header_content = Box::new(Orientation::Horizontal, 8);
        header_content.set_margin_start(10);
        header_content.set_margin_end(10);
        header_content.set_margin_top(7);
        header_content.set_margin_bottom(7);

        let initial_expanded = !saved_state.is_sidebar_plugin_collapsed(plugin_id);

        let arrow_icon = Image::from_icon_name(if initial_expanded {
            "pan-down-symbolic"
        } else {
            "pan-end-symbolic"
        });
        arrow_icon.set_pixel_size(12);
        arrow_icon.add_css_class("sidebar-category-arrow");

        let title_label = Label::new(Some(category_name));
        title_label.set_xalign(0.0);
        title_label.set_hexpand(true);
        title_label.set_ellipsize(pango::EllipsizeMode::End);
        title_label.add_css_class("sidebar-category-title");

        let count_badge = Label::new(Some(&format!("{}", actions.len())));
        count_badge.add_css_class("sidebar-category-badge");

        header_content.append(&arrow_icon);
        header_content.append(&title_label);
        header_content.append(&count_badge);
        header_btn.set_child(Some(&header_content));

        // Revealer for smooth expand / collapse animation (restores persisted state)
        let revealer = Revealer::new();
        revealer.set_transition_type(RevealerTransitionType::SlideDown);
        revealer.set_reveal_child(initial_expanded);

        let actions_box = Box::new(Orientation::Vertical, 2);
        actions_box.set_margin_start(4);
        actions_box.set_margin_end(4);
        actions_box.set_margin_bottom(4);

        let mut cat_rows: Vec<(Box, String)> = Vec::with_capacity(actions.len());
        for (action_id, action_name, icon_name, explicit_caps) in actions {
            let caps = explicit_caps.unwrap_or(TargetCaps::KEYS_AND_DIALS);
            let row = Box::new(Orientation::Horizontal, 10);
            row.add_css_class("action-row");

            let icon = if std::path::Path::new(icon_name).exists() {
                if icon_name.ends_with("-symbolic.svg") {
                    let gfile = gtk::gio::File::for_path(icon_name);
                    let paintable = gtk::IconPaintable::for_file(&gfile, 18, 1);
                    let img = Image::from_paintable(Some(&paintable));
                    img.set_pixel_size(18);
                    img
                } else {
                    let img = Image::from_file(icon_name);
                    img.set_pixel_size(18);
                    img
                }
            } else {
                let img = Image::from_icon_name(icon_name);
                img.set_pixel_size(18);
                img
            };

            let label_box = Box::new(Orientation::Vertical, 1);
            label_box.set_hexpand(true);
            let title = Label::new(Some(action_name));
            title.set_xalign(0.0);
            title.set_ellipsize(pango::EllipsizeMode::End);
            title.add_css_class("heading");

            let sub = Label::new(Some(category_name));
            sub.set_xalign(0.0);
            sub.set_ellipsize(pango::EllipsizeMode::End);
            sub.add_css_class("dim-label");

            label_box.append(&title);
            label_box.append(&sub);
            row.append(&icon);
            row.append(&label_box);

            // Surface Exclusivity Badge for Native & Touch Strip Actions (KEY / DIAL / KEY · DIAL / TOUCH STRIP)
            if let Some(native_caps) = explicit_caps {
                let badge = Label::new(Some(native_caps.badge_label()));
                badge.add_css_class("cap-badge");
                if native_caps.touch_strip && !native_caps.keys && !native_caps.dials {
                    badge.add_css_class("cap-badge-touch");
                    badge.set_tooltip_text(Some("Touch Strip Exclusive — drag onto the Stream Deck + Touch Strip"));
                } else if native_caps.keys && native_caps.dials {
                    badge.add_css_class("cap-badge-both");
                    badge.set_tooltip_text(Some("Works on LCD Keys & Rotary Dials (adapts layout)"));
                } else if native_caps.dials {
                    badge.add_css_class("cap-badge-dial");
                    badge.set_tooltip_text(Some("Dial Exclusive — drag onto a Stream Deck + Dial or Touch Strip"));
                } else if native_caps.touch_strip {
                    badge.add_css_class("cap-badge-touch");
                    badge.set_tooltip_text(Some("Supports Stream Deck + Panoramic Touch Strip"));
                } else {
                    badge.add_css_class("cap-badge-key");
                    badge.set_tooltip_text(Some("Key Exclusive — drag onto an LCD Key"));
                }
                badge.set_valign(gtk::Align::Center);
                row.append(&badge);
            }

            row.set_cursor_from_name(Some("grab"));

            let sel_action = SelectedAction {
                plugin_id: plugin_id.to_string(),
                plugin_name: category_name.to_string(),
                action_id: action_id.to_string(),
                action_name: action_name.to_string(),
                icon_name: icon_name.to_string(),
                caps,
            };

            // 1. Drag and Drop: Allow dragging action item onto compatible Key, Dial, or Touch slots
            let drag_source = gtk::DragSource::new();
            drag_source.set_actions(gtk::gdk::DragAction::COPY);
            let drag_data = sel_action.clone();
            drag_source.connect_prepare(move |_src, _x, _y| {
                let json = serde_json::to_string(&drag_data).unwrap_or_default();
                Some(gtk::gdk::ContentProvider::for_value(&json.to_value()))
            });

            // Render the compact 44x44 Midnight drag chip lazily on drag start (avoids wasted startup Cairo renders)
            let icon_drag_begin = icon_name.to_string();
            let drag_caps_begin = self.active_drag_caps.clone();
            drag_source.connect_drag_begin(move |src, _drag| {
                drag_caps_begin.set(Some(caps));
                let tex = if std::path::Path::new(&icon_drag_begin).exists() {
                    crate::ui::canvas::create_drag_chip_texture(Some(&icon_drag_begin), None)
                } else {
                    crate::ui::canvas::create_drag_chip_texture(None, Some(&icon_drag_begin))
                };
                if let Some(t) = tex {
                    let paintable: gtk::gdk::Paintable = t.upcast();
                    src.set_icon(Some(&paintable), 22, 22);
                }
            });

            let drag_caps_end = self.active_drag_caps.clone();
            drag_source.connect_drag_end(move |_src, _drag, _del| {
                drag_caps_end.set(None);
            });

            let drag_caps_cancel = self.active_drag_caps.clone();
            drag_source.connect_drag_cancel(move |_src, _drag, _reason| {
                drag_caps_cancel.set(None);
                true
            });

            row.add_controller(drag_source);

            // 2. Right-Click Context Menu: target-aware Add label
            let right_click = gtk::GestureClick::new();
            right_click.set_button(3); // Secondary button (right-click)

            let popover = gtk::Popover::new();
            popover.set_has_arrow(true);
            popover.add_css_class("menu");

            let pop_box = Box::new(Orientation::Vertical, 2);
            pop_box.set_margin_top(4);
            pop_box.set_margin_bottom(4);
            pop_box.set_margin_start(4);
            pop_box.set_margin_end(4);

            let add_label = if caps.keys && caps.dials {
                "Add to Selected Slot"
            } else if caps.dials {
                "Add to Dial"
            } else {
                "Add to Key"
            };
            let add_item_btn = Button::with_label(add_label);
            add_item_btn.add_css_class("flat");
            let pop_weak = popover.downgrade();
            let cb = on_action_selected.clone();
            let sel_menu = sel_action.clone();
            add_item_btn.connect_clicked(move |_| {
                if let Some(p) = pop_weak.upgrade() {
                    p.popdown();
                }
                cb(sel_menu.clone());
            });
            pop_box.append(&add_item_btn);
            popover.set_child(Some(&pop_box));
            popover.set_parent(&row);
            // Cleanly unparent popover before row disposal so GTK4 doesn't log child-widget warnings
            let pop_cleanup = popover.downgrade();
            row.connect_destroy(move |_| {
                if let Some(p) = pop_cleanup.upgrade() {
                    p.unparent();
                }
            });

            let pop_show = popover.clone();
            right_click.connect_pressed(move |g, _n, x, y| {
                g.set_state(gtk::EventSequenceState::Claimed);
                let rect = gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1);
                pop_show.set_pointing_to(Some(&rect));
                pop_show.popup();
            });
            row.add_controller(right_click);

            actions_box.append(&row);

            cat_rows.push((
                row,
                format!("{} {}", category_name.to_lowercase(), action_name.to_lowercase()),
            ));
        }

        revealer.set_child(Some(&actions_box));

        // Connect Header Click to toggle Revealer, Arrow, and persist collapsed state (debounced)
        let rev_toggle = revealer.clone();
        let arrow_toggle = arrow_icon.clone();
        let pid_toggle = plugin_id.to_string();
        header_btn.connect_clicked(move |_| {
            let will_reveal = !rev_toggle.reveals_child();
            rev_toggle.set_reveal_child(will_reveal);
            arrow_toggle.set_icon_name(Some(if will_reveal {
                "pan-down-symbolic"
            } else {
                "pan-end-symbolic"
            }));
            let pid = pid_toggle.clone();
            WindowState::mutate_debounced(move |ws| {
                ws.set_sidebar_plugin_collapsed(&pid, !will_reveal);
            });
        });

        group_box.append(&header_btn);
        group_box.append(&revealer);
        self.list_box.append(&group_box);
        self.categories.borrow_mut().push(SidebarCategoryEntry {
            group_box,
            revealer,
            arrow: arrow_icon,
            plugin_id: plugin_id.to_string(),
            rows: cat_rows,
        });
    }
}
