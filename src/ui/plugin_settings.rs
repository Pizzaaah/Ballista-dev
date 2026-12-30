#![allow(deprecated)]

use crate::core::plugin_bridge::BridgeConfigRow;
use crate::core::PluginManager;
use crate::ui::inspector::{hex_to_rgba, rgba_to_hex};
use adw::prelude::*;
use adw::{
    ActionRow, ComboRow, EntryRow, HeaderBar, PasswordEntryRow, PreferencesGroup,
    SpinRow, SwitchRow, ToolbarView, Window,
};
use gtk::{Box, Button, ColorDialog, ColorDialogButton, Label, Orientation, Scale, ScrolledWindow};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub type ActivePluginSettingsRegistry =
    Rc<RefCell<Option<(String, std::boxed::Box<dyn Fn(&[BridgeConfigRow])>)>>>;

pub type NativeStepRowChangedCb = Rc<
    dyn Fn(
        usize,
        Option<usize>,
        Option<bool>,
        Option<String>,
        Option<String>,
        Option<f64>,
    ),
>;

pub type NativeStepButtonClickedCb = Rc<dyn Fn(usize)>;

#[derive(Clone)]
enum SettingsDialogTarget {
    PluginGlobal {
        plugin_id: String,
    },
    ActionSlot {
        virtual_slot: String,
    },
    NativeActionSlot {
        virtual_slot: String,
        initial_rows: Vec<BridgeConfigRow>,
        on_row_changed: NativeStepRowChangedCb,
        on_button_clicked: NativeStepButtonClickedCb,
    },
}

enum HostSettingsRow {
    Action(ActionRow),
    Entry(EntryRow),
}

impl HostSettingsRow {
    fn add_suffix(&self, widget: &impl IsA<gtk::Widget>) {
        match self {
            Self::Action(row) => row.add_suffix(widget),
            Self::Entry(row) => row.add_suffix(widget),
        }
    }
}

/// In Adwaita `PreferencesGroup` modals, an inline `ButtonRow` attaches cleanly as a suffix
/// onto the preceding row (capped at 1 inline suffix per row).
fn compute_inline_suffix_buttons(rows: &[BridgeConfigRow]) -> Vec<bool> {
    let mut flags = Vec::with_capacity(rows.len());
    let mut host_available = false;
    for row in rows {
        if row.inline && row.row_type == "ButtonRow" && host_available {
            flags.push(true);
            host_available = false;
        } else {
            flags.push(false);
            host_available = true;
        }
    }
    flags
}

pub fn open_plugin_settings_dialog(
    parent: &impl IsA<gtk::Window>,
    plugin_id: &str,
    plugin_name: &str,
    plugin_manager: Rc<RefCell<PluginManager>>,
    active_dialog_cb: ActivePluginSettingsRegistry,
) {
    open_live_settings_dialog(
        parent,
        SettingsDialogTarget::PluginGlobal {
            plugin_id: plugin_id.to_string(),
        },
        &format!("{plugin_name} Settings"),
        &format!("{plugin_name} Settings"),
        "Changes apply immediately to the live plugin instance",
        "This plugin does not expose any global configuration settings.",
        plugin_manager,
        active_dialog_cb,
    );
}

pub fn open_action_step_settings_dialog(
    parent: &impl IsA<gtk::Window>,
    virtual_slot: &str,
    plugin_name: &str,
    action_name: &str,
    plugin_manager: Rc<RefCell<PluginManager>>,
    active_dialog_cb: ActivePluginSettingsRegistry,
) {
    let title = if plugin_name.is_empty() {
        format!("{action_name} Settings")
    } else {
        format!("{plugin_name}: {action_name}")
    };
    open_live_settings_dialog(
        parent,
        SettingsDialogTarget::ActionSlot {
            virtual_slot: virtual_slot.to_string(),
        },
        &title,
        action_name,
        "Changes save automatically to this Multi-Action step",
        "This action does not expose any configurable settings.",
        plugin_manager,
        active_dialog_cb,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn open_native_action_step_settings_dialog(
    parent: &impl IsA<gtk::Window>,
    virtual_slot: &str,
    plugin_name: &str,
    action_name: &str,
    initial_rows: Vec<BridgeConfigRow>,
    on_row_changed: NativeStepRowChangedCb,
    on_button_clicked: NativeStepButtonClickedCb,
    plugin_manager: Rc<RefCell<PluginManager>>,
    active_dialog_cb: ActivePluginSettingsRegistry,
) {
    let title = if plugin_name.is_empty() {
        format!("{action_name} Settings")
    } else {
        format!("{plugin_name}: {action_name}")
    };
    open_live_settings_dialog(
        parent,
        SettingsDialogTarget::NativeActionSlot {
            virtual_slot: virtual_slot.to_string(),
            initial_rows,
            on_row_changed,
            on_button_clicked,
        },
        &title,
        action_name,
        "Changes save automatically to this Multi-Action step",
        "This action does not expose any configurable settings.",
        plugin_manager,
        active_dialog_cb,
    );
}

#[allow(clippy::too_many_arguments)]
fn open_live_settings_dialog(
    parent: &impl IsA<gtk::Window>,
    target: SettingsDialogTarget,
    window_title: &str,
    group_title: &str,
    group_desc: &str,
    empty_msg: &str,
    plugin_manager: Rc<RefCell<PluginManager>>,
    active_dialog_cb: ActivePluginSettingsRegistry,
) {
    let window = Window::builder()
        .title(window_title)
        .transient_for(parent)
        .modal(true)
        .default_width(580)
        .default_height(460)
        .build();

    window.add_css_class("ballista-modal");
    window.add_css_class("ballista-midnight-window");

    // Allow Escape key to dismiss settings modals cleanly
    {
        let key_ctrl = gtk::EventControllerKey::new();
        let win_esc = window.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                win_esc.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key_ctrl);
    }

    let toolbar_view = ToolbarView::new();

    let header = HeaderBar::new();
    header.add_css_class("ballista-headerbar");
    let close_btn = Button::with_label("Done");
    close_btn.add_css_class("suggested-action");
    let win_close_btn = window.clone();
    close_btn.connect_clicked(move |_| {
        win_close_btn.close();
    });
    header.pack_end(&close_btn);
    toolbar_view.add_top_bar(&header);

    let scrolled = ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .build();

    let group_holder = Box::new(Orientation::Vertical, 12);
    group_holder.set_margin_top(16);
    group_holder.set_margin_bottom(16);
    group_holder.set_margin_start(16);
    group_holder.set_margin_end(16);

    let loading_lbl = Label::new(Some("Loading settings..."));
    loading_lbl.add_css_class("dim-label");
    loading_lbl.set_margin_top(24);
    group_holder.append(&loading_lbl);

    let content_wrapper = Box::new(Orientation::Vertical, 0);
    content_wrapper.append(&group_holder);
    scrolled.set_child(Some(&content_wrapper));
    toolbar_view.set_content(Some(&scrolled));
    window.set_content(Some(&toolbar_view));

    // Track currently rendered rows & widget handles for flicker-free in-place updates
    let rendered_rows: Rc<RefCell<Vec<BridgeConfigRow>>> = Rc::new(RefCell::new(Vec::new()));
    let rendered_widgets: Rc<RefCell<Vec<gtk::Widget>>> = Rc::new(RefCell::new(Vec::new()));
    let is_syncing: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let registry_key = match &target {
        SettingsDialogTarget::PluginGlobal { plugin_id } => plugin_id.clone(),
        SettingsDialogTarget::ActionSlot { virtual_slot }
        | SettingsDialogTarget::NativeActionSlot { virtual_slot, .. } => virtual_slot.clone(),
    };
    let target_render = target.clone();
    let group_title_str = group_title.to_string();
    let group_desc_str = group_desc.to_string();
    let empty_msg_str = empty_msg.to_string();
    let pm_render = plugin_manager.clone();
    let holder_ref = group_holder.clone();
    let rendered_rows_ref = rendered_rows.clone();
    let rendered_widgets_ref = rendered_widgets.clone();
    let syncing_ref = is_syncing.clone();

    let send_row_change = Rc::new(
        move |pm: &Rc<RefCell<PluginManager>>,
              tgt: &SettingsDialogTarget,
              row_idx: usize,
              selected: Option<usize>,
              active: Option<bool>,
              text: Option<String>,
              color: Option<String>,
              value: Option<f64>| {
            match tgt {
                SettingsDialogTarget::PluginGlobal { plugin_id } => {
                    pm.borrow().bridge.set_plugin_settings_row(
                        plugin_id, row_idx, selected, active, text, color, value,
                    );
                }
                SettingsDialogTarget::ActionSlot { virtual_slot } => {
                    pm.borrow().bridge.set_action_config_row(
                        virtual_slot,
                        row_idx,
                        selected,
                        active,
                        text,
                        color,
                        value,
                    );
                }
                SettingsDialogTarget::NativeActionSlot { on_row_changed, .. } => {
                    on_row_changed(row_idx, selected, active, text, color, value);
                }
            }
        },
    );

    let send_button_trigger = Rc::new(
        move |pm: &Rc<RefCell<PluginManager>>, tgt: &SettingsDialogTarget, row_idx: usize| {
            match tgt {
                SettingsDialogTarget::PluginGlobal { plugin_id } => {
                    pm.borrow().bridge.trigger_plugin_settings_button(plugin_id, row_idx);
                }
                SettingsDialogTarget::ActionSlot { virtual_slot } => {
                    pm.borrow().bridge.trigger_action_config_button(virtual_slot, row_idx);
                }
                SettingsDialogTarget::NativeActionSlot {
                    on_button_clicked, ..
                } => {
                    on_button_clicked(row_idx);
                }
            }
        },
    );

    let render_rows = Rc::new(move |rows: &[BridgeConfigRow]| {
        let visible_rows: Vec<BridgeConfigRow> = rows.iter().filter(|r| r.visible).cloned().collect();
        let inline_flags = compute_inline_suffix_buttons(&visible_rows);

        // Check if we can update in-place without destroying focused text entries / buttons
        let can_patch = {
            let prev = rendered_rows_ref.borrow();
            let widgets = rendered_widgets_ref.borrow();
            prev.len() == visible_rows.len()
                && widgets.len() == visible_rows.len()
                && !visible_rows.is_empty()
                && prev.iter().zip(visible_rows.iter()).all(|(a, b)| {
                    a.index == b.index
                        && a.row_type == b.row_type
                        && a.title == b.title
                        && a.inline == b.inline
                })
        };

        if can_patch {
            syncing_ref.set(true);
            let widgets = rendered_widgets_ref.borrow();
            for ((row, widget), &is_inline) in visible_rows
                .iter()
                .zip(widgets.iter())
                .zip(inline_flags.iter())
            {
                widget.set_sensitive(row.sensitive);
                match row.row_type.as_str() {
                    "EntryRow" => {
                        if let Some(er) = widget.downcast_ref::<EntryRow>() {
                            er.set_editable(row.editable);
                            if !er.has_focus() && er.text().as_str() != row.text {
                                er.set_text(&row.text);
                            }
                        }
                    }
                    "PasswordRow" => {
                        if let Some(pr) = widget.downcast_ref::<PasswordEntryRow>() {
                            pr.set_editable(row.editable);
                            if !pr.has_focus() && pr.text().as_str() != row.text {
                                pr.set_text(&row.text);
                            }
                        }
                    }
                    "SwitchRow" => {
                        if let Some(sr) = widget.downcast_ref::<SwitchRow>() {
                            if sr.is_active() != row.active {
                                sr.set_active(row.active);
                            }
                        }
                    }
                    "ComboRow" => {
                        if let Some(cr) = widget.downcast_ref::<ComboRow>() {
                            let prev_opts = rendered_rows_ref
                                .borrow()
                                .iter()
                                .find(|r| r.index == row.index)
                                .map(|r| r.options.clone())
                                .unwrap_or_default();
                            if prev_opts != row.options {
                                let str_opts: Vec<&str> = row.options.iter().map(|s| s.as_str()).collect();
                                let model = gtk::StringList::new(&str_opts);
                                cr.set_model(Some(&model));
                                cr.set_enable_search(row.options.len() > 8);
                            }
                            if row.selected < row.options.len() && cr.selected() as usize != row.selected {
                                cr.set_selected(row.selected as u32);
                            }
                        }
                    }
                    "SpinRow" => {
                        if let Some(sp) = widget.downcast_ref::<SpinRow>() {
                            if !sp.has_focus() && (sp.value() - row.value).abs() > 1e-6 {
                                sp.set_value(row.value);
                            }
                        }
                    }
                    "ScaleRow" => {
                        if let Some(scale) = widget.downcast_ref::<Scale>() {
                            if (scale.value() - row.value).abs() > 1e-6 {
                                scale.set_value(row.value);
                            }
                        }
                    }
                    "ColorRow" => {
                        if let Some(cb) = widget.downcast_ref::<ColorDialogButton>() {
                            cb.set_rgba(&hex_to_rgba(&row.color));
                        }
                    }
                    "ButtonRow" => {
                        if let Some(btn) = widget.downcast_ref::<Button>() {
                            btn.set_sensitive(row.sensitive);
                            if !row.button_label.is_empty() {
                                btn.set_label(&row.button_label);
                            }
                            if row.suggested {
                                btn.add_css_class("suggested-action");
                            } else {
                                btn.remove_css_class("suggested-action");
                            }
                            if is_inline {
                                btn.set_tooltip_text((!row.subtitle.is_empty()).then_some(row.subtitle.as_str()));
                            } else if let Some(ar) = btn
                                .ancestor(ActionRow::static_type())
                                .and_then(|w| w.downcast::<ActionRow>().ok())
                            {
                                ar.set_subtitle(&glib::markup_escape_text(&row.subtitle));
                            }
                        }
                    }
                    "ActionRow" => {
                        if let Some(ar) = widget.downcast_ref::<ActionRow>() {
                            ar.set_subtitle(&glib::markup_escape_text(&row.subtitle));
                        }
                    }
                    _ => {}
                }
            }
            *rendered_rows_ref.borrow_mut() = visible_rows;
            syncing_ref.set(false);
            return;
        }

        // Full rebuild of PreferencesGroup
        while let Some(child) = holder_ref.first_child() {
            holder_ref.remove(&child);
        }
        rendered_widgets_ref.borrow_mut().clear();

        if visible_rows.is_empty() {
            let empty = Label::new(Some(&empty_msg_str));
            empty.add_css_class("dim-label");
            empty.set_margin_top(28);
            empty.set_wrap(true);
            holder_ref.append(&empty);
            *rendered_rows_ref.borrow_mut() = Vec::new();
            return;
        }

        let group = PreferencesGroup::new();
        group.set_title(&group_title_str);
        group.set_description(Some(&group_desc_str));

        syncing_ref.set(true);
        let mut last_host_row: Option<HostSettingsRow> = None;

        for (vis_idx, row) in visible_rows.iter().enumerate() {
            let is_inline = inline_flags[vis_idx];
            let tgt_cb = target_render.clone();
            let row_idx = row.index;
            let pm_cb = pm_render.clone();
            let sync_guard = syncing_ref.clone();
            let send_change = send_row_change.clone();
            let send_btn = send_button_trigger.clone();

            match row.row_type.as_str() {
                "EntryRow" => {
                    let er = EntryRow::new();
                    er.set_title(&glib::markup_escape_text(&row.title));
                    er.set_text(&row.text);
                    er.set_editable(row.editable);
                    er.set_sensitive(row.sensitive);

                    er.connect_changed(move |e| {
                        if sync_guard.get() {
                            return;
                        }
                        let txt = e.text().to_string();
                        send_change(&pm_cb, &tgt_cb, row_idx, None, None, Some(txt), None, None);
                    });

                    group.add(&er);
                    last_host_row = Some(HostSettingsRow::Entry(er.clone()));
                    rendered_widgets_ref.borrow_mut().push(er.upcast());
                }
                "PasswordRow" => {
                    let pr = PasswordEntryRow::new();
                    pr.set_title(&glib::markup_escape_text(&row.title));
                    pr.set_text(&row.text);
                    pr.set_editable(row.editable);
                    pr.set_sensitive(row.sensitive);

                    pr.connect_changed(move |e| {
                        if sync_guard.get() {
                            return;
                        }
                        let txt = e.text().to_string();
                        send_change(&pm_cb, &tgt_cb, row_idx, None, None, Some(txt), None, None);
                    });

                    group.add(&pr);
                    last_host_row = Some(HostSettingsRow::Entry(pr.clone().upcast::<EntryRow>()));
                    rendered_widgets_ref.borrow_mut().push(pr.upcast());
                }
                "SwitchRow" => {
                    let sr = SwitchRow::new();
                    sr.set_title(&glib::markup_escape_text(&row.title));
                    if !row.subtitle.is_empty() {
                        sr.set_subtitle(&glib::markup_escape_text(&row.subtitle));
                    }
                    sr.set_active(row.active);
                    sr.set_sensitive(row.sensitive);

                    sr.connect_active_notify(move |s| {
                        if sync_guard.get() {
                            return;
                        }
                        send_change(
                            &pm_cb,
                            &tgt_cb,
                            row_idx,
                            None,
                            Some(s.is_active()),
                            None,
                            None,
                            None,
                        );
                    });

                    group.add(&sr);
                    last_host_row = Some(HostSettingsRow::Action(sr.clone().upcast::<ActionRow>()));
                    rendered_widgets_ref.borrow_mut().push(sr.upcast());
                }
                "ComboRow" => {
                    let str_opts: Vec<&str> = row.options.iter().map(|s| s.as_str()).collect();
                    let model = gtk::StringList::new(&str_opts);
                    let search_expr = gtk::PropertyExpression::new(
                        gtk::StringObject::static_type(),
                        gtk::Expression::NONE,
                        "string",
                    );
                    let cr = ComboRow::new();
                    cr.set_title(&glib::markup_escape_text(&row.title));
                    if !row.subtitle.is_empty() {
                        cr.set_subtitle(&glib::markup_escape_text(&row.subtitle));
                    }
                    cr.set_expression(Some(&search_expr));
                    cr.set_enable_search(row.options.len() > 8);
                    if cr.find_property("search-match-mode").is_some() {
                        cr.set_property("search-match-mode", gtk::StringFilterMatchMode::Substring);
                    }
                    cr.set_model(Some(&model));
                    if row.selected < row.options.len() {
                        cr.set_selected(row.selected as u32);
                    }
                    cr.set_sensitive(row.sensitive);

                    cr.connect_selected_notify(move |c| {
                        if sync_guard.get() {
                            return;
                        }
                        let raw_sel = c.selected();
                        if raw_sel == gtk::INVALID_LIST_POSITION {
                            return;
                        }
                        send_change(
                            &pm_cb,
                            &tgt_cb,
                            row_idx,
                            Some(raw_sel as usize),
                            None,
                            None,
                            None,
                            None,
                        );
                    });

                    group.add(&cr);
                    last_host_row = Some(HostSettingsRow::Action(cr.clone().upcast::<ActionRow>()));
                    rendered_widgets_ref.borrow_mut().push(cr.upcast());
                }
                "SpinRow" => {
                    let step = if row.step > 0.0 { row.step } else { 1.0 };
                    let max_v = if row.max > row.min { row.max } else { row.min + 100.0 };
                    let adj = gtk::Adjustment::new(row.value, row.min, max_v, step, step * 5.0, 0.0);
                    let sp = SpinRow::new(Some(&adj), step, row.digits);
                    sp.set_title(&glib::markup_escape_text(&row.title));
                    if !row.subtitle.is_empty() {
                        sp.set_subtitle(&glib::markup_escape_text(&row.subtitle));
                    }
                    sp.set_sensitive(row.sensitive);

                    sp.connect_value_notify(move |s| {
                        if sync_guard.get() {
                            return;
                        }
                        send_change(
                            &pm_cb,
                            &tgt_cb,
                            row_idx,
                            None,
                            None,
                            None,
                            None,
                            Some(s.value()),
                        );
                    });

                    group.add(&sp);
                    last_host_row = Some(HostSettingsRow::Action(sp.clone().upcast::<ActionRow>()));
                    rendered_widgets_ref.borrow_mut().push(sp.upcast());
                }
                "ScaleRow" => {
                    let ar = ActionRow::new();
                    ar.set_title(&glib::markup_escape_text(&row.title));
                    if !row.subtitle.is_empty() {
                        ar.set_subtitle(&glib::markup_escape_text(&row.subtitle));
                    }
                    let step = if row.step > 0.0 { row.step } else { 1.0 };
                    let max_v = if row.max > row.min { row.max } else { row.min + 100.0 };
                    let scale = Scale::with_range(Orientation::Horizontal, row.min, max_v, step);
                    scale.set_value(row.value);
                    scale.set_digits(row.digits as i32);
                    scale.set_draw_value(true);
                    scale.set_size_request(200, -1);
                    scale.set_valign(gtk::Align::Center);
                    scale.set_sensitive(row.sensitive);

                    scale.connect_value_changed(move |s| {
                        if sync_guard.get() {
                            return;
                        }
                        send_change(
                            &pm_cb,
                            &tgt_cb,
                            row_idx,
                            None,
                            None,
                            None,
                            None,
                            Some(s.value()),
                        );
                    });

                    ar.add_suffix(&scale);
                    group.add(&ar);
                    last_host_row = Some(HostSettingsRow::Action(ar));
                    rendered_widgets_ref.borrow_mut().push(scale.upcast());
                }
                "ColorRow" => {
                    let ar = ActionRow::new();
                    ar.set_title(&glib::markup_escape_text(&row.title));
                    if !row.subtitle.is_empty() {
                        ar.set_subtitle(&glib::markup_escape_text(&row.subtitle));
                    }
                    let dlg = ColorDialog::builder().with_alpha(false).build();
                    let cb = ColorDialogButton::new(Some(dlg));
                    cb.set_rgba(&hex_to_rgba(&row.color));
                    cb.set_valign(gtk::Align::Center);
                    cb.set_sensitive(row.sensitive);

                    cb.connect_rgba_notify(move |c| {
                        if sync_guard.get() {
                            return;
                        }
                        let hex = rgba_to_hex(&c.rgba());
                        send_change(&pm_cb, &tgt_cb, row_idx, None, None, None, Some(hex), None);
                    });

                    ar.add_suffix(&cb);
                    group.add(&ar);
                    last_host_row = Some(HostSettingsRow::Action(ar));
                    rendered_widgets_ref.borrow_mut().push(cb.upcast());
                }
                "ButtonRow" => {
                    let btn = if !row.button_label.is_empty() {
                        Button::with_label(&row.button_label)
                    } else if !row.button_icon.is_empty() {
                        Button::from_icon_name(&row.button_icon)
                    } else {
                        Button::with_label("Run")
                    };
                    btn.set_valign(gtk::Align::Center);
                    btn.set_sensitive(row.sensitive);
                    if row.suggested {
                        btn.add_css_class("suggested-action");
                    }

                    btn.connect_clicked(move |_| {
                        send_btn(&pm_cb, &tgt_cb, row_idx);
                    });

                    if is_inline {
                        if let Some(host) = last_host_row.take() {
                            if !row.subtitle.is_empty() {
                                btn.set_tooltip_text(Some(&row.subtitle));
                            }
                            host.add_suffix(&btn);
                            rendered_widgets_ref.borrow_mut().push(btn.upcast());
                            continue;
                        }
                    }

                    let ar = ActionRow::new();
                    ar.set_title(&glib::markup_escape_text(&row.title));
                    if !row.subtitle.is_empty() {
                        ar.set_subtitle(&glib::markup_escape_text(&row.subtitle));
                    }
                    ar.add_suffix(&btn);
                    group.add(&ar);
                    last_host_row = Some(HostSettingsRow::Action(ar));
                    rendered_widgets_ref.borrow_mut().push(btn.upcast());
                }
                _ => {
                    let ar = ActionRow::new();
                    ar.set_title(&glib::markup_escape_text(&row.title));
                    if !row.subtitle.is_empty() {
                        ar.set_subtitle(&glib::markup_escape_text(&row.subtitle));
                    }
                    group.add(&ar);
                    last_host_row = Some(HostSettingsRow::Action(ar.clone()));
                    rendered_widgets_ref.borrow_mut().push(ar.upcast());
                }
            }
        }

        holder_ref.append(&group);
        *rendered_rows_ref.borrow_mut() = visible_rows;
        syncing_ref.set(false);
    });

    // Register live callback so incoming BridgeEvent / native action changes update this dialog
    // cleanly on the next GLib idle tick (coalesced), never mutating ComboRow models or removing
    // dialog widgets synchronously inside their own signal/popover unwind paths.
    let render_for_registry = render_rows.clone();
    let pending_live_rows: Rc<RefCell<Option<Vec<BridgeConfigRow>>>> =
        Rc::new(RefCell::new(None));
    let dialog_alive = Rc::new(Cell::new(true));
    let alive_reg = dialog_alive.clone();
    let pending_reg = pending_live_rows.clone();
    *active_dialog_cb.borrow_mut() = Some((
        registry_key,
        std::boxed::Box::new(move |rows: &[BridgeConfigRow]| {
            if !alive_reg.get() {
                return;
            }
            let should_schedule = pending_reg
                .borrow_mut()
                .replace(rows.to_vec())
                .is_none();
            if should_schedule {
                let pending_idle = pending_reg.clone();
                let alive_idle = alive_reg.clone();
                let render_idle = render_for_registry.clone();
                glib::idle_add_local_once(move || {
                    let next_rows = pending_idle.borrow_mut().take();
                    if !alive_idle.get() {
                        return;
                    }
                    if let Some(r) = next_rows {
                        render_idle(&r);
                    }
                });
            }
        }),
    ));

    // Clear registry entry and cancel pending idle redraws on window close
    let reg_close = active_dialog_cb.clone();
    let alive_close = dialog_alive.clone();
    let pending_close = pending_live_rows.clone();
    window.connect_close_request(move |_| {
        alive_close.set(false);
        *pending_close.borrow_mut() = None;
        *reg_close.borrow_mut() = None;
        glib::Propagation::Proceed
    });

    // Immediately render cached rows if available, and request fresh live rows from the bridge
    match &target {
        SettingsDialogTarget::PluginGlobal { plugin_id } => {
            if let Some(cached) = plugin_manager.borrow().get_live_plugin_settings_rows(plugin_id) {
                render_rows(&cached);
            }
            plugin_manager.borrow().bridge.get_plugin_settings_rows(plugin_id);
        }
        SettingsDialogTarget::ActionSlot { virtual_slot } => {
            if let Some(cached) = plugin_manager.borrow().get_live_config_rows(virtual_slot) {
                render_rows(&cached);
            }
            plugin_manager.borrow().bridge.get_action_config_rows(virtual_slot);
        }
        SettingsDialogTarget::NativeActionSlot { initial_rows, .. } => {
            render_rows(initial_rows);
        }
    }

    window.present();
}
