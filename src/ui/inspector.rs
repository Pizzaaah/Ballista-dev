use crate::core::{ActionSettingType, InstalledApp, PluginManager};
use crate::models::{KeyAction, TextVerticalAlign};
use crate::ui::font_picker::FontPickerButton;
use adw::prelude::*;
use gtk::gdk::RGBA;
use gtk::{
    Box, Button, CenterBox, CheckButton, ColorDialog, ColorDialogButton, DropDown, Entry, Label,
    Orientation, Overlay, Picture, SpinButton, Stack, StringList, Switch,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorTarget {
    Key(usize),
    Dial(usize),
    Touchscreen,
}

#[derive(Debug, Clone)]
pub struct MultiStepConfigureReq {
    pub parent_slot: String,
    pub step_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub action_id: String,
    pub action_name: String,
    pub settings: std::collections::HashMap<String, serde_json::Value>,
}

const MULTI_REORDER_PREFIX: &str = "__multi_reorder__:";

struct ActiveHotkeyCapture {
    id: u64,
    root: gtk::Widget,
    key_ctrl: gtk::EventControllerKey,
    focus_handler: Option<(gtk::Window, glib::SignalHandlerId)>,
    restore_ui: Rc<dyn Fn()>,
}

thread_local! {
    static NEXT_HOTKEY_CAPTURE_ID: Cell<u64> = const { Cell::new(1) };
    static ACTIVE_HOTKEY_CAPTURE: RefCell<Option<ActiveHotkeyCapture>> = const { RefCell::new(None) };
}

fn finish_hotkey_capture_session(defer_remove_controller: bool) {
    let prev = ACTIVE_HOTKEY_CAPTURE.with(|cell| cell.borrow_mut().take());
    if let Some(cap) = prev {
        if let Some((win, sig_id)) = cap.focus_handler {
            win.disconnect(sig_id);
        }
        (cap.restore_ui)();
        if defer_remove_controller {
            let root = cap.root;
            let ctrl = cap.key_ctrl;
            glib::idle_add_local_once(move || {
                root.remove_controller(&ctrl);
            });
        } else {
            cap.root.remove_controller(&cap.key_ctrl);
        }
    }
}

fn active_hotkey_capture_id() -> Option<u64> {
    ACTIVE_HOTKEY_CAPTURE.with(|cell| cell.borrow().as_ref().map(|c| c.id))
}

fn is_gdk_modifier(key: gtk::gdk::Key) -> bool {
    matches!(
        key,
        gtk::gdk::Key::Control_L
            | gtk::gdk::Key::Control_R
            | gtk::gdk::Key::Shift_L
            | gtk::gdk::Key::Shift_R
            | gtk::gdk::Key::Alt_L
            | gtk::gdk::Key::Alt_R
            | gtk::gdk::Key::Meta_L
            | gtk::gdk::Key::Meta_R
            | gtk::gdk::Key::Super_L
            | gtk::gdk::Key::Super_R
            | gtk::gdk::Key::ISO_Level3_Shift
    )
}

fn gdk_key_to_token(key: gtk::gdk::Key) -> Option<&'static str> {
    use gtk::gdk::Key;
    match key {
        Key::Escape => Some("Esc"),
        Key::Return => Some("Enter"),
        Key::Tab | Key::ISO_Left_Tab => Some("Tab"),
        Key::BackSpace => Some("Backspace"),
        Key::space => Some("Space"),
        Key::Home => Some("Home"),
        Key::End => Some("End"),
        Key::Up => Some("Up"),
        Key::Down => Some("Down"),
        Key::Left => Some("Left"),
        Key::Right => Some("Right"),
        Key::Page_Up => Some("PageUp"),
        Key::Page_Down => Some("PageDown"),
        Key::Insert => Some("Insert"),
        Key::Delete => Some("Delete"),
        Key::Num_Lock => Some("NumLock"),
        Key::KP_0 | Key::KP_Insert => Some("Numpad0"),
        Key::KP_1 | Key::KP_End => Some("Numpad1"),
        Key::KP_2 | Key::KP_Down => Some("Numpad2"),
        Key::KP_3 | Key::KP_Page_Down => Some("Numpad3"),
        Key::KP_4 | Key::KP_Left => Some("Numpad4"),
        Key::KP_5 | Key::KP_Begin => Some("Numpad5"),
        Key::KP_6 | Key::KP_Right => Some("Numpad6"),
        Key::KP_7 | Key::KP_Home => Some("Numpad7"),
        Key::KP_8 | Key::KP_Up => Some("Numpad8"),
        Key::KP_9 | Key::KP_Page_Up => Some("Numpad9"),
        Key::KP_Add => Some("Numpad+"),
        Key::KP_Subtract => Some("Numpad-"),
        Key::KP_Multiply => Some("Numpad*"),
        Key::KP_Divide => Some("Numpad/"),
        Key::KP_Decimal | Key::KP_Delete => Some("Numpad."),
        Key::KP_Enter => Some("NumpadEnter"),
        Key::KP_Equal => Some("Numpad="),
        Key::KP_Separator => Some("Numpad,"),
        Key::F1 => Some("F1"),
        Key::F2 => Some("F2"),
        Key::F3 => Some("F3"),
        Key::F4 => Some("F4"),
        Key::F5 => Some("F5"),
        Key::F6 => Some("F6"),
        Key::F7 => Some("F7"),
        Key::F8 => Some("F8"),
        Key::F9 => Some("F9"),
        Key::F10 => Some("F10"),
        Key::F11 => Some("F11"),
        Key::F12 => Some("F12"),
        Key::F13 => Some("F13"),
        Key::F14 => Some("F14"),
        Key::F15 => Some("F15"),
        Key::F16 => Some("F16"),
        Key::F17 => Some("F17"),
        Key::F18 => Some("F18"),
        Key::F19 => Some("F19"),
        Key::F20 => Some("F20"),
        Key::AudioMute => Some("Mute"),
        Key::AudioLowerVolume => Some("VolumeDown"),
        Key::AudioRaiseVolume => Some("VolumeUp"),
        Key::AudioPlay => Some("PlayPause"),
        Key::AudioNext => Some("Next"),
        Key::AudioPrev => Some("Prev"),
        Key::Print => Some("Print"),
        _ => None,
    }
}

/// Wires an interactive "Capture Key" button to an `Entry` field.
/// While active, installs a root-level `Capture`-phase `EventControllerKey` that intercepts
/// physical key presses (including Numpad `KEY_KP*`, `Esc`, `Tab`, `Delete`, and modifier chords),
/// previews held modifiers live, and auto-cancels cleanly on second click, slot switch, or blur.
fn attach_hotkey_capture(entry: &Entry, btn: &Button, compact: bool) {
    let my_id = NEXT_HOTKEY_CAPTURE_ID.with(|c| {
        let id = c.get();
        c.set(id + 1);
        id
    });

    let set_idle_ui: Rc<dyn Fn()> = {
        let b = btn.clone();
        Rc::new(move || {
            b.remove_css_class("hotkey-capturing");
            if compact {
                b.set_icon_name("input-keyboard-symbolic");
                b.set_tooltip_text(Some("Capture Key"));
            } else {
                let inner = Box::new(Orientation::Horizontal, 5);
                inner.set_halign(gtk::Align::Center);
                let ico = gtk::Image::from_icon_name("input-keyboard-symbolic");
                ico.set_pixel_size(14);
                let lbl = Label::new(Some("Capture Key"));
                inner.append(&ico);
                inner.append(&lbl);
                b.set_child(Some(&inner));
                b.set_tooltip_text(Some("Click and press any keyboard key or shortcut"));
            }
        })
    };
    set_idle_ui();

    let set_listening_ui: Rc<dyn Fn(&str)> = {
        let b = btn.clone();
        Rc::new(move |preview: &str| {
            b.add_css_class("hotkey-capturing");
            let text = if preview.is_empty() {
                "Press key…"
            } else {
                preview
            };
            if compact {
                b.set_label(if preview.is_empty() { "…" } else { preview });
                b.set_tooltip_text(Some("Listening — press any key or click to cancel"));
            } else {
                b.set_label(text);
                b.set_tooltip_text(Some("Listening — press any key or click to cancel"));
            }
        })
    };

    {
        let entry_c = entry.clone();
        let btn_c = btn.clone();
        let idle_c = set_idle_ui.clone();
        let listen_c = set_listening_ui.clone();
        btn.connect_clicked(move |_| {
            if active_hotkey_capture_id() == Some(my_id) {
                finish_hotkey_capture_session(false);
                return;
            }
            finish_hotkey_capture_session(false);

            let Some(root) = btn_c.root() else {
                return;
            };
            let root_widget: gtk::Widget = root.clone().upcast();
            listen_c("");

            let key_ctrl = gtk::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);

            let finished = Rc::new(Cell::new(false));
            {
                let finished_p = finished.clone();
                let entry_p = entry_c.clone();
                let listen_p = listen_c.clone();
                key_ctrl.connect_key_pressed(move |_, keyval, keycode, state| {
                    if finished_p.get() {
                        return glib::Propagation::Proceed;
                    }
                    let evdev = keycode.saturating_sub(8) as u16;
                    let mut ctrl = state.contains(gtk::gdk::ModifierType::CONTROL_MASK);
                    let mut shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
                    let mut alt = state.contains(gtk::gdk::ModifierType::ALT_MASK);
                    let mut super_key = state.contains(gtk::gdk::ModifierType::SUPER_MASK)
                        || state.contains(gtk::gdk::ModifierType::META_MASK);

                    if crate::plugins::ballista_core::hotkey::is_evdev_modifier(evdev)
                        || is_gdk_modifier(keyval)
                    {
                        match evdev {
                            29 | 97 => ctrl = true,
                            42 | 54 => shift = true,
                            56 | 100 => alt = true,
                            125 | 126 => super_key = true,
                            _ => match keyval {
                                gtk::gdk::Key::Control_L | gtk::gdk::Key::Control_R => ctrl = true,
                                gtk::gdk::Key::Shift_L | gtk::gdk::Key::Shift_R => shift = true,
                                gtk::gdk::Key::Alt_L | gtk::gdk::Key::Alt_R => alt = true,
                                gtk::gdk::Key::Super_L
                                | gtk::gdk::Key::Super_R
                                | gtk::gdk::Key::Meta_L
                                | gtk::gdk::Key::Meta_R => super_key = true,
                                _ => {}
                            },
                        }
                        let preview = crate::plugins::ballista_core::hotkey::format_captured_chord(
                            ctrl, shift, alt, super_key, None,
                        );
                        listen_p(&preview);
                        return glib::Propagation::Stop;
                    }

                    let token = crate::plugins::ballista_core::hotkey::evdev_keycode_to_token(evdev)
                        .or_else(|| gdk_key_to_token(keyval));
                    if let Some(tok) = token {
                        finished_p.set(true);
                        let combo = crate::plugins::ballista_core::hotkey::format_captured_chord(
                            ctrl,
                            shift,
                            alt,
                            super_key,
                            Some(tok),
                        );
                        finish_hotkey_capture_session(true);
                        entry_p.set_text(&combo);
                    }
                    glib::Propagation::Stop
                });
            }

            {
                let finished_r = finished.clone();
                let listen_r = listen_c.clone();
                key_ctrl.connect_key_released(move |_, keyval, keycode, state| {
                    if finished_r.get() {
                        return;
                    }
                    let evdev = keycode.saturating_sub(8) as u16;
                    if !crate::plugins::ballista_core::hotkey::is_evdev_modifier(evdev)
                        && !is_gdk_modifier(keyval)
                    {
                        return;
                    }
                    let mut ctrl = state.contains(gtk::gdk::ModifierType::CONTROL_MASK);
                    let mut shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
                    let mut alt = state.contains(gtk::gdk::ModifierType::ALT_MASK);
                    let mut super_key = state.contains(gtk::gdk::ModifierType::SUPER_MASK)
                        || state.contains(gtk::gdk::ModifierType::META_MASK);
                    match evdev {
                        29 | 97 => ctrl = false,
                        42 | 54 => shift = false,
                        56 | 100 => alt = false,
                        125 | 126 => super_key = false,
                        _ => {}
                    }
                    let preview = crate::plugins::ballista_core::hotkey::format_captured_chord(
                        ctrl, shift, alt, super_key, None,
                    );
                    listen_r(&preview);
                });
            }

            root_widget.add_controller(key_ctrl.clone());

            let focus_handler = root.downcast::<gtk::Window>().ok().map(|win| {
                let sig = win.connect_is_active_notify(move |w| {
                    if !w.is_active() && active_hotkey_capture_id() == Some(my_id) {
                        finish_hotkey_capture_session(false);
                    }
                });
                (win, sig)
            });

            ACTIVE_HOTKEY_CAPTURE.with(|cell| {
                *cell.borrow_mut() = Some(ActiveHotkeyCapture {
                    id: my_id,
                    root: root_widget,
                    key_ctrl,
                    focus_handler,
                    restore_ui: idle_c.clone(),
                });
            });
        });
    }

    btn.connect_unmap(move |_| {
        if active_hotkey_capture_id() == Some(my_id) {
            finish_hotkey_capture_session(false);
        }
    });
}

/// Maps a sidebar action dragged by the user into an executable `MultiActionStep`.
/// Returns `None` for recursive (`ballista.multi_action`), folder, or non-triggerable/dial-only actions.
pub fn selected_action_to_multi_step(
    sel: &crate::ui::sidebar::SelectedAction,
) -> Option<crate::native_sdk::MultiActionStep> {
    use crate::native_sdk::{MultiActionStep, BALLISTA_CORE_PLUGIN_ID};

    if sel.plugin_id == BALLISTA_CORE_PLUGIN_ID || sel.plugin_id == "system" {
        match sel.action_id.as_str() {
            "ballista.run_command" => Some(MultiActionStep::RunCommand {
                command: String::new(),
            }),
            "ballista.hotkey" => Some(MultiActionStep::Hotkey {
                keys: "Ctrl+Shift+M".into(),
            }),
            "ballista.launcher" | "app_launcher.launch" => Some(MultiActionStep::LaunchApp {
                desktop_id: String::new(),
                app_name: String::new(),
            }),
            "ballista.media" => Some(MultiActionStep::Media {
                action: "play_pause".into(),
            }),
            "ballista.soundboard" => Some(MultiActionStep::PlaySound {
                file_path: String::new(),
                volume: 100,
                output_device: String::new(),
            }),
            "ballista.deck_control" => Some(MultiActionStep::SwitchPage {
                target: "next".into(),
            }),
            "ballista.clock" => Some(MultiActionStep::PluginAction {
                step_id: MultiActionStep::generate_step_id(),
                plugin_id: sel.plugin_id.clone(),
                plugin_name: sel.plugin_name.clone(),
                action_id: sel.action_id.clone(),
                action_name: sel.action_name.clone(),
                icon_name: sel.icon_name.clone(),
                settings: std::collections::HashMap::new(),
            }),
            _ => None,
        }
    } else if sel.caps.keys && !sel.plugin_id.is_empty() && !sel.action_id.is_empty() {
        Some(MultiActionStep::PluginAction {
            step_id: MultiActionStep::generate_step_id(),
            plugin_id: sel.plugin_id.clone(),
            plugin_name: sel.plugin_name.clone(),
            action_id: sel.action_id.clone(),
            action_name: sel.action_name.clone(),
            icon_name: sel.icon_name.clone(),
            settings: std::collections::HashMap::new(),
        })
    } else {
        None
    }
}

fn label_scroll_height_for_lines(lines: i32) -> (i32, gtk::PolicyType) {
    match lines.max(1) {
        1 => (34, gtk::PolicyType::Never),
        2 => (54, gtk::PolicyType::Never),
        3 => (74, gtk::PolicyType::Never),
        _ => (74, gtk::PolicyType::Automatic),
    }
}

pub struct PropertyInspector {
    pub container: Box,
    pub header_box: CenterBox,
    pub title_label: Label,
    pub has_assigned_action: Rc<Cell<bool>>,
    pub plugin_settings_button: Button,
    pub delete_button: Button,
    pub stack: Stack,
    pub tab_appearance_btn: Button,
    pub tab_action_btn: Button,
    pub title_entry: gtk::TextView,
    pub title_toggle_btn: Button,
    pub font_picker_btn: FontPickerButton,
    pub font_size_spin: SpinButton,
    pub btn_color_caption: Label,
    pub btn_color_picker: ColorDialogButton,
    pub btn_color_reset: Button,
    pub theme_color_row: Box,
    pub theme_color_picker: ColorDialogButton,
    pub theme_color_reset: Button,
    pub text_color_picker: ColorDialogButton,
    pub icon_caption: Label,
    pub browse_icon_btn: Button,
    pub clear_icon_btn: Button,
    pub icon_scale_spin: SpinButton,
    pub pos_top_btn: Button,
    pub pos_mid_btn: Button,
    pub pos_bot_btn: Button,
    pos_top_dot: Box,
    pos_mid_dot: Box,
    pos_bot_dot: Box,
    pub title_row: Box,
    pub font_row: Box,
    pub btn_color_row: Box,
    pub icon_row: Box,
    pub scale_row: Box,
    pub scale_caption: Label,
    pub selected_label_pos: Rc<Cell<TextVerticalAlign>>,
    pub app_row: Box,
    pub args_row: Box,
    pub args_entry: Entry,
    pub empty_action_label: Label,
    pub action_info_box: Box,
    pub action_info_name: Label,
    pub action_info_desc: Label,
    pub dynamic_settings_box: Box,
    pub multi_action_box: Box,
    pub multi_active_seq: Rc<Cell<usize>>,
    pub on_multi_steps_changed: Rc<
        RefCell<
            Option<
                std::boxed::Box<dyn Fn(String, String, Vec<crate::native_sdk::MultiActionStep>, bool)>,
            >,
        >,
    >,
    pub on_configure_multi_step:
        Rc<RefCell<Option<std::boxed::Box<dyn Fn(MultiStepConfigureReq)>>>>,
    pub on_multi_icon_toggled:
        Rc<RefCell<Option<std::boxed::Box<dyn Fn(String, String, Option<String>)>>>>,
    pub swipe_row: Box,
    pub swipe_dropdown: DropDown,
    pub app_dropdown: DropDown,
    pub preview_tile: Overlay,
    pub preview_sizer: Box,
    pub preview_native_da: gtk::DrawingArea,
    pub preview_label_da: gtk::DrawingArea,
    pub preview_label_state: Rc<RefCell<Option<(crate::models::KeyAppearance, bool)>>>,
    pub preview_icon: Picture,
    pub center_content: Box,
    pub stack_clamp: adw::Clamp,
    compact_layout: Cell<bool>,
    pub left_preview_col: Box,
    pub state_dots_box: Box,
    pub radio_state_0: CheckButton,
    pub radio_state_1: CheckButton,
    pub selected_state_idx: Rc<Cell<usize>>,
    pub is_updating: Rc<Cell<bool>>,
    pub current_target: Rc<RefCell<InspectorTarget>>,
    pub installed_apps: Rc<RefCell<Vec<InstalledApp>>>,
    pub active_preview_anim: Rc<RefCell<Option<glib::SourceId>>>,
    pub preview_anim_gen: Rc<Cell<u64>>,
    pub current_plugin_id: Rc<RefCell<Option<String>>>,
    pub current_plugin_name: Rc<RefCell<Option<String>>>,
    pub on_open_plugin_settings: Rc<RefCell<Option<std::boxed::Box<dyn Fn(String, String)>>>>,
    pub plugin_manager: Rc<RefCell<Option<Rc<RefCell<PluginManager>>>>>,
    pub native_host: Rc<RefCell<Option<crate::native_sdk::NativePluginHost>>>,
    pub active_device_key: Rc<RefCell<String>>,
    pub on_parameter_changed: Rc<RefCell<Option<std::boxed::Box<dyn Fn(String, String)>>>>,
    pub on_config_row_changed: Rc<RefCell<Option<std::boxed::Box<dyn Fn(String, usize, Option<usize>, Option<bool>, Option<String>, Option<String>, Option<f64>)>>>>,
    pub on_config_button_clicked: Rc<RefCell<Option<std::boxed::Box<dyn Fn(String, usize)>>>>,
    pub rendered_live_slot: Rc<RefCell<Option<String>>>,
    pub rendered_live_rows: Rc<RefCell<Vec<crate::core::plugin_bridge::BridgeConfigRow>>>,
    pub rendered_live_widgets: Rc<RefCell<Vec<gtk::Widget>>>,
    pub rendered_font_pickers: Rc<RefCell<std::collections::HashMap<usize, FontPickerButton>>>,
    pub is_live_syncing: Rc<Cell<bool>>,
    pub preview_css_provider: gtk::CssProvider,
    pub last_preview_css: Rc<RefCell<String>>,
    pub live_texture_lookup:
        Rc<RefCell<Option<std::boxed::Box<dyn Fn(&str) -> Option<gtk::gdk::Texture>>>>>,
}

pub fn rgba_to_hex(rgba: &RGBA) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        (rgba.red() * 255.0).round() as u8,
        (rgba.green() * 255.0).round() as u8,
        (rgba.blue() * 255.0).round() as u8
    )
}

pub fn hex_to_rgba(hex: &str) -> RGBA {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6 {
        let r = u8::from_str_radix(&clean[0..2], 16).unwrap_or(25);
        let g = u8::from_str_radix(&clean[2..4], 16).unwrap_or(25);
        let b = u8::from_str_radix(&clean[4..6], 16).unwrap_or(32);
        RGBA::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)
    } else if clean.len() == 8 {
        let r = u8::from_str_radix(&clean[0..2], 16).unwrap_or(25);
        let g = u8::from_str_radix(&clean[2..4], 16).unwrap_or(25);
        let b = u8::from_str_radix(&clean[4..6], 16).unwrap_or(32);
        let a = u8::from_str_radix(&clean[6..8], 16).unwrap_or(255);
        RGBA::new(
            r as f32 / 255.0,
            g as f32 / 255.0,
            b as f32 / 255.0,
            a as f32 / 255.0,
        )
    } else {
        RGBA::new(0.098, 0.098, 0.125, 1.0)
    }
}

fn make_row_subtitle_label(text: &str) -> Label {
    let sub = Label::new(Some(text));
    sub.add_css_class("dim-label");
    sub.add_css_class("inspector-row-subtitle");
    sub.set_xalign(0.0);
    sub.set_halign(gtk::Align::Fill);
    sub.set_hexpand(true);
    sub.set_wrap(true);
    sub.set_wrap_mode(pango::WrapMode::WordChar);
    sub.set_visible(!text.is_empty());
    sub
}

/// Keeps closed `gtk::DropDown` buttons locked to a clean ellipsized width so long server,
/// channel, or scene names never stretch the inspector column horizontally, while allowing
/// the control to shrink and expand fluidly with available width.
fn apply_ellipsized_dropdown_factory(dd: &DropDown, max_chars: i32) {
    let make_factory = |ellipsize_chars: Option<i32>| {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk::ListItem>() {
                let lbl = Label::new(None);
                lbl.set_xalign(0.0);
                if let Some(mc) = ellipsize_chars {
                    lbl.set_hexpand(true);
                    lbl.set_ellipsize(pango::EllipsizeMode::End);
                    lbl.set_width_chars(1);
                    lbl.set_max_width_chars(mc);
                }
                item.set_child(Some(&lbl));
            }
        });
        factory.connect_bind(|_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk::ListItem>() {
                if let (Some(lbl), Some(str_obj)) = (
                    item.child().and_then(|c| c.downcast::<Label>().ok()),
                    item.item().and_then(|o| o.downcast::<gtk::StringObject>().ok()),
                ) {
                    lbl.set_text(&str_obj.string());
                }
            }
        });
        factory
    };
    dd.set_factory(Some(&make_factory(Some(max_chars))));
    dd.set_list_factory(Some(&make_factory(None)));
}

fn patch_row_subtitle(widget: &gtk::Widget, subtitle: &str) {
    if let Some(sub) = widget
        .parent()
        .and_then(|p| p.next_sibling())
        .and_then(|w| w.downcast::<Label>().ok())
    {
        if sub.text().as_str() != subtitle {
            sub.set_text(subtitle);
        }
        sub.set_visible(!subtitle.is_empty());
    }
}

impl PropertyInspector {
    pub fn new() -> Self {
        let container = Box::new(Orientation::Vertical, 10);
        container.add_css_class("property-inspector");
        container.set_focusable(true);

        // Top Header: [ Slot / Action Title ]   [   Page Name   🔓/🔒 ]   [ ⚙  🗑 ]
        let header_box = CenterBox::new();
        header_box.set_hexpand(true);

        let title_label = Label::new(Some("Select a key to configure"));
        title_label.add_css_class("inspector-header");
        title_label.set_xalign(0.0);
        title_label.set_valign(gtk::Align::Center);
        title_label.set_ellipsize(pango::EllipsizeMode::End);
        title_label.set_margin_end(12);

        let current_plugin_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let current_plugin_name: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let on_open_plugin_settings: Rc<RefCell<Option<std::boxed::Box<dyn Fn(String, String)>>>> = Rc::new(RefCell::new(None));

        let plugin_settings_button = Button::from_icon_name("preferences-system-symbolic");
        plugin_settings_button.set_tooltip_text(Some("Plugin Settings"));
        plugin_settings_button.add_css_class("flat");
        plugin_settings_button.set_visible(false);

        let cur_pid_btn = current_plugin_id.clone();
        let cur_pname_btn = current_plugin_name.clone();
        let on_open_cb_btn = on_open_plugin_settings.clone();
        plugin_settings_button.connect_clicked(move |_| {
            if let Some(ref pid) = *cur_pid_btn.borrow() {
                let pname = cur_pname_btn.borrow().clone().unwrap_or_else(|| "Plugin".into());
                if let Some(ref cb) = *on_open_cb_btn.borrow() {
                    cb(pid.clone(), pname);
                }
            }
        });

        let delete_button = Button::from_icon_name("user-trash-symbolic");
        delete_button.set_tooltip_text(Some("Clear Action (Delete / Backspace)"));
        delete_button.add_css_class("flat");
        delete_button.set_sensitive(false);

        let header_end_box = Box::new(Orientation::Horizontal, 6);
        header_end_box.set_valign(gtk::Align::Center);
        header_end_box.set_margin_start(12);
        header_end_box.append(&plugin_settings_button);
        header_end_box.append(&delete_button);

        header_box.set_start_widget(Some(&title_label));
        header_box.set_end_widget(Some(&header_end_box));
        container.append(&header_box);

        // Segmented Tab Switcher: Centered horizontally across the entire inspector
        let tab_box_wrapper = Box::new(Orientation::Horizontal, 0);
        tab_box_wrapper.set_halign(gtk::Align::Center);
        tab_box_wrapper.set_margin_top(2);
        tab_box_wrapper.set_margin_bottom(8);

        let tab_box = Box::new(Orientation::Horizontal, 4);
        tab_box.add_css_class("inspector-tab-pill");
        tab_box.set_halign(gtk::Align::Center);

        let tab_appearance_btn = Button::with_label("Appearance");
        tab_appearance_btn.add_css_class("flat");

        let tab_action_btn = Button::with_label("Action Settings");
        tab_action_btn.add_css_class("flat");

        tab_box.append(&tab_appearance_btn);
        tab_box.append(&tab_action_btn);
        tab_box_wrapper.append(&tab_box);
        container.append(&tab_box_wrapper);

        // Center Content Box: Keeps preview and settings grouped and centered horizontally on resize
        let center_content = Box::new(Orientation::Horizontal, 28);
        center_content.set_halign(gtk::Align::Center);
        center_content.set_valign(gtk::Align::Start);
        center_content.set_margin_top(2);
        center_content.set_margin_bottom(12);

        // Left Preview Column
        let left_preview_col = Box::new(Orientation::Vertical, 8);
        left_preview_col.set_halign(gtk::Align::Start);
        left_preview_col.set_valign(gtk::Align::Start);
        left_preview_col.set_vexpand(false);

        let preview_tile = Overlay::new();
        preview_tile.add_css_class("inspector-preview-tile");
        preview_tile.add_css_class("inspector-key-tile");
        preview_tile.set_size_request(80, 80);
        preview_tile.set_overflow(gtk::Overflow::Hidden);
        preview_tile.set_halign(gtk::Align::Center);
        preview_tile.set_valign(gtk::Align::Center);
        preview_tile.set_vexpand(false);
        preview_tile.set_hexpand(false);

        let preview_sizer = Box::new(Orientation::Vertical, 0);
        preview_sizer.set_size_request(78, 78);
        preview_sizer.set_hexpand(false);
        preview_sizer.set_vexpand(false);
        preview_sizer.set_can_target(false);

        let native_host: Rc<RefCell<Option<crate::native_sdk::NativePluginHost>>> =
            Rc::new(RefCell::new(None));
        let active_device_key: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
        let current_target_rc: Rc<RefCell<InspectorTarget>> =
            Rc::new(RefCell::new(InspectorTarget::Key(0)));

        let preview_native_da = gtk::DrawingArea::new();
        preview_native_da.set_hexpand(true);
        preview_native_da.set_vexpand(true);
        let preview_label_state: Rc<RefCell<Option<(crate::models::KeyAppearance, bool)>>> =
            Rc::new(RefCell::new(None));

        preview_native_da.set_halign(gtk::Align::Fill);
        preview_native_da.set_valign(gtk::Align::Fill);
        preview_native_da.set_visible(false);
        preview_native_da.set_can_target(false);
        {
            let nh_prev = native_host.clone();
            let dkey_prev = active_device_key.clone();
            let tgt_prev = current_target_rc.clone();
            let lbl_st_prev = preview_label_state.clone();
            preview_native_da.set_draw_func(move |_area, cr, width, height| {
                if width <= 0 || height <= 0 {
                    return;
                }
                let slot = match *tgt_prev.borrow() {
                    InspectorTarget::Key(k) => format!("key_{k}"),
                    InspectorTarget::Dial(d) => format!("dial_{d}"),
                    InspectorTarget::Touchscreen => "touchscreen".to_string(),
                };
                let has_lbl = lbl_st_prev
                    .borrow()
                    .as_ref()
                    .map(|(app, allow_c)| {
                        (*allow_c || app.has_plugin_labels()) && app.has_any_visible_label()
                    })
                    .unwrap_or(false);
                if let Some(ref host) = *nh_prev.borrow() {
                    let dkey = dkey_prev.borrow();
                    let _ = crate::native_sdk::with_render_label_visibility(has_lbl, || {
                        host.render_slot_visual(&dkey, &slot, cr, width as f64, height as f64)
                    });
                }
            });
        }

        let preview_icon = Picture::new();
        preview_icon.set_can_shrink(true);
        preview_icon.set_content_fit(gtk::ContentFit::Contain);
        preview_icon.set_halign(gtk::Align::Fill);
        preview_icon.set_valign(gtk::Align::Fill);
        preview_icon.set_hexpand(true);
        preview_icon.set_vexpand(true);
        preview_icon.set_visible(false);
        preview_icon.set_can_target(false);

        let preview_label_da = gtk::DrawingArea::new();
        preview_label_da.set_hexpand(true);
        preview_label_da.set_vexpand(true);
        preview_label_da.set_halign(gtk::Align::Fill);
        preview_label_da.set_valign(gtk::Align::Fill);
        preview_label_da.set_visible(false);
        preview_label_da.set_can_target(false);
        {
            let state_draw = preview_label_state.clone();
            preview_label_da.set_draw_func(move |_area, cr, width, height| {
                if width <= 0 || height <= 0 {
                    return;
                }
                if let Some((ref app, allow_custom)) = *state_draw.borrow() {
                    crate::core::hardware::draw_key_appearance_labels_filtered(
                        cr,
                        width as f64,
                        height as f64,
                        app,
                        0.0,
                        allow_custom,
                    );
                }
            });
        }

        preview_tile.set_child(Some(&preview_sizer));
        preview_tile.add_overlay(&preview_native_da);
        preview_tile.add_overlay(&preview_icon);
        preview_tile.add_overlay(&preview_label_da);

        // State dots
        let state_dots_box = Box::new(Orientation::Horizontal, 6);
        state_dots_box.set_halign(gtk::Align::Center);
        let radio_state_0 = CheckButton::builder().active(true).build();
        let radio_state_1 = CheckButton::builder().group(&radio_state_0).build();
        state_dots_box.append(&radio_state_0);
        state_dots_box.append(&radio_state_1);

        left_preview_col.append(&preview_tile);
        left_preview_col.append(&state_dots_box);
        center_content.append(&left_preview_col);

        // Settings Stack Column — locked to a consistent width across all plugins, actions & tabs
        // so the [Preview | Settings] group stays dead-center with zero horizontal jumping.
        let stack = Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_hhomogeneous(true);
        stack.set_vhomogeneous(false);
        stack.set_size_request(440, -1);
        stack.set_halign(gtk::Align::Start);
        stack.set_valign(gtk::Align::Start);

        // ===================== Tab 1: Appearance Page =====================
        let appearance_box = Box::new(Orientation::Vertical, 8);
        appearance_box.set_halign(gtk::Align::Fill);
        appearance_box.set_hexpand(true);

        // 1. Label row: text entry + per-position visibility eye + Top / Center / Bottom selector
        let title_row = Box::new(Orientation::Horizontal, 10);
        title_row.set_hexpand(true);
        title_row.set_margin_bottom(4);
        let title_caption = Label::new(Some("Label:"));
        title_caption.add_css_class("inspector-caption");
        title_caption.set_xalign(0.0);
        title_caption.set_valign(gtk::Align::Start);
        title_caption.set_margin_top(7);

        let label_controls_col = Box::new(Orientation::Vertical, 6);
        label_controls_col.set_hexpand(true);

        let label_input_row = Box::new(Orientation::Horizontal, 8);
        label_input_row.set_hexpand(true);
        let title_entry = gtk::TextView::new();
        title_entry.add_css_class("inspector-label-textview");
        title_entry.set_wrap_mode(gtk::WrapMode::None);
        title_entry.set_accepts_tab(false);
        title_entry.set_vexpand(false);
        title_entry.set_top_margin(7);
        title_entry.set_bottom_margin(7);
        title_entry.set_left_margin(10);
        title_entry.set_right_margin(10);

        let title_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(false)
            .min_content_height(34)
            .max_content_height(34)
            .hexpand(true)
            .vexpand(false)
            .valign(gtk::Align::Start)
            .child(&title_entry)
            .build();
        title_scroll.add_css_class("inspector-label-scroll");
        title_scroll.set_size_request(-1, 34);
        title_scroll.set_tooltip_text(Some(
            "Edit the selected position's label — Top, Center, and Bottom can all be set at the same time",
        ));

        {
            let scroll_resize = title_scroll.clone();
            let last_lines = Rc::new(Cell::new(1i32));
            title_entry.buffer().connect_changed(move |buf| {
                let lines = buf.line_count().max(1);
                if last_lines.replace(lines) != lines {
                    let (h, vpol) = label_scroll_height_for_lines(lines);
                    scroll_resize.set_vscrollbar_policy(vpol);
                    scroll_resize.set_min_content_height(h);
                    scroll_resize.set_max_content_height(h);
                    scroll_resize.set_size_request(-1, h);
                }
            });
        }

        let title_toggle_btn = Button::from_icon_name("view-reveal-symbolic");
        title_toggle_btn.add_css_class("flat");
        title_toggle_btn.set_valign(gtk::Align::Start);
        title_toggle_btn.set_tooltip_text(Some("Hide Bottom Label"));

        label_input_row.append(&title_scroll);
        label_input_row.append(&title_toggle_btn);

        let make_pos_slot_btn = |caption: &str| -> (Button, Box) {
            let btn = Button::new();
            btn.add_css_class("label-slot-btn");
            let inner = Box::new(Orientation::Horizontal, 5);
            inner.set_halign(gtk::Align::Center);
            let lbl = Label::new(Some(caption));
            let dot = Box::new(Orientation::Horizontal, 0);
            dot.add_css_class("label-slot-dot");
            dot.set_valign(gtk::Align::Center);
            dot.set_visible(false);
            inner.append(&lbl);
            inner.append(&dot);
            btn.set_child(Some(&inner));
            (btn, dot)
        };

        let pos_btns_row = Box::new(Orientation::Horizontal, 8);
        let (pos_top_btn, pos_top_dot) = make_pos_slot_btn("Top");
        let (pos_mid_btn, pos_mid_dot) = make_pos_slot_btn("Center");
        let (pos_bot_btn, pos_bot_dot) = make_pos_slot_btn("Bottom");
        pos_bot_btn.add_css_class("suggested-action");

        pos_btns_row.append(&pos_top_btn);
        pos_btns_row.append(&pos_mid_btn);
        pos_btns_row.append(&pos_bot_btn);

        label_controls_col.append(&label_input_row);
        label_controls_col.append(&pos_btns_row);

        title_row.append(&title_caption);
        title_row.append(&label_controls_col);
        appearance_box.append(&title_row);

        // 2. Font Row: per-position Font family, Font size, and Text color
        let font_row = Box::new(Orientation::Horizontal, 10);
        font_row.set_hexpand(true);
        let font_caption = Label::new(Some("Font:"));
        font_caption.add_css_class("inspector-caption");
        font_caption.set_xalign(0.0);

        let font_controls_box = Box::new(Orientation::Horizontal, 6);
        font_controls_box.set_hexpand(true);

        let font_picker_btn = FontPickerButton::new("Select Key Font");

        let font_size_spin = SpinButton::with_range(6.0, 48.0, 1.0);
        font_size_spin.set_value(11.0);
        font_size_spin.set_tooltip_text(Some("Font Size in pt"));

        let fg_dialog = ColorDialog::builder().with_alpha(false).build();
        let text_color_picker = ColorDialogButton::new(Some(fg_dialog));
        text_color_picker.set_rgba(&RGBA::new(1.0, 1.0, 1.0, 1.0));
        text_color_picker.set_tooltip_text(Some("Text Color"));

        font_controls_box.append(font_picker_btn.widget());
        font_controls_box.append(&font_size_spin);
        font_controls_box.append(&text_color_picker);

        font_row.append(&font_caption);
        font_row.append(&font_controls_box);
        appearance_box.append(&font_row);

        // 3. Button Color Row (Pre-configured chips removed per user request)
        let btn_color_row = Box::new(Orientation::Horizontal, 10);
        btn_color_row.set_hexpand(true);
        let btn_color_caption = Label::new(Some("Button Color:"));
        btn_color_caption.add_css_class("inspector-caption");
        btn_color_caption.set_wrap(true);
        btn_color_caption.set_xalign(0.0);

        let bg_dialog = ColorDialog::builder().with_alpha(false).build();
        let btn_color_picker = ColorDialogButton::new(Some(bg_dialog));
        btn_color_picker.set_rgba(&RGBA::new(0.098, 0.098, 0.125, 1.0));

        let btn_color_reset = Button::with_label("Reset Color");
        btn_color_reset.add_css_class("flat");
        btn_color_reset.set_tooltip_text(Some("Restore default key color"));

        btn_color_row.append(&btn_color_caption);
        btn_color_row.append(&btn_color_picker);
        btn_color_row.append(&btn_color_reset);
        appearance_box.append(&btn_color_row);

        // 3b. Conditional Theme Color Row (shown only when a Plugin-Exclusive Icon Theme is active)
        let theme_color_row = Box::new(Orientation::Horizontal, 10);
        theme_color_row.set_hexpand(true);
        theme_color_row.set_visible(false);
        let theme_color_caption = Label::new(Some("Theme Color:"));
        theme_color_caption.add_css_class("inspector-caption");
        theme_color_caption.set_wrap(true);
        theme_color_caption.set_xalign(0.0);

        let tc_dialog = ColorDialog::builder().with_alpha(false).build();
        let theme_color_picker = ColorDialogButton::new(Some(tc_dialog));
        theme_color_picker.set_rgba(&RGBA::new(0.569, 0.275, 1.0, 1.0));
        theme_color_picker.set_tooltip_text(Some("Recolor this slot's plugin icon theme accent"));

        let theme_color_reset = Button::with_label("Reset Theme Color");
        theme_color_reset.add_css_class("flat");
        theme_color_reset.set_tooltip_text(Some("Restore default icon theme color for this slot"));

        theme_color_row.append(&theme_color_caption);
        theme_color_row.append(&theme_color_picker);
        theme_color_row.append(&theme_color_reset);
        appearance_box.append(&theme_color_row);

        // 6. Icon Row
        let icon_row = Box::new(Orientation::Horizontal, 10);
        icon_row.set_hexpand(true);
        let icon_caption = Label::new(Some("Icon:"));
        icon_caption.add_css_class("inspector-caption");
        icon_caption.set_xalign(0.0);
        let browse_icon_btn = Button::with_label("Browse Icon...");
        let clear_icon_btn = Button::with_label("Remove Icon");
        clear_icon_btn.add_css_class("flat");

        icon_row.append(&icon_caption);
        icon_row.append(&browse_icon_btn);
        icon_row.append(&clear_icon_btn);
        appearance_box.append(&icon_row);

        // 7. Icon Scale Row (20% - 200%)
        let scale_row = Box::new(Orientation::Horizontal, 10);
        scale_row.set_hexpand(true);
        let scale_caption = Label::new(Some("Icon Scale:"));
        scale_caption.add_css_class("inspector-caption");
        scale_caption.set_wrap(true);
        scale_caption.set_xalign(0.0);

        let icon_scale_spin = SpinButton::with_range(20.0, 200.0, 5.0);
        icon_scale_spin.set_value(100.0);
        icon_scale_spin.set_tooltip_text(Some("Icon / Wallpaper scale percentage (20% to 200%)"));

        scale_row.append(&scale_caption);
        scale_row.append(&icon_scale_spin);
        appearance_box.append(&scale_row);

        stack.add_named(&appearance_box, Some("appearance"));

        // ===================== Tab 2: Action Settings Page =====================
        let action_box = Box::new(Orientation::Vertical, 8);
        action_box.set_halign(gtk::Align::Fill);
        action_box.set_hexpand(true);

        let empty_action_label = Label::new(Some("No action assigned to this key.\nDrag and drop an action from the library to configure it."));
        empty_action_label.set_wrap(true);
        empty_action_label.set_wrap_mode(pango::WrapMode::WordChar);
        empty_action_label.set_max_width_chars(46);
        empty_action_label.set_justify(gtk::Justification::Center);
        empty_action_label.set_halign(gtk::Align::Center);
        empty_action_label.set_margin_top(14);
        empty_action_label.set_margin_bottom(14);
        empty_action_label.add_css_class("dim-label");
        action_box.append(&empty_action_label);

        // Target Application Dropdown for AppLauncher
        let app_row = Box::new(Orientation::Horizontal, 10);
        app_row.set_hexpand(true);
        app_row.set_visible(false);
        let app_caption = Label::new(Some("Application:"));
        app_caption.add_css_class("inspector-caption");
        app_caption.set_wrap(true);
        app_caption.set_xalign(0.0);

        let dummy_list = StringList::new(&["Loading Applications..."]);
        let app_dropdown = DropDown::new(Some(dummy_list), Option::<gtk::Expression>::None);
        app_dropdown.set_hexpand(true);
        apply_ellipsized_dropdown_factory(&app_dropdown, 30);

        app_row.append(&app_caption);
        app_row.append(&app_dropdown);
        action_box.append(&app_row);

        // Parameter 2: Extra Launch arguments
        let args_row = Box::new(Orientation::Horizontal, 10);
        args_row.set_hexpand(true);
        args_row.set_visible(false);
        let args_caption = Label::new(Some("Arguments:"));
        args_caption.add_css_class("inspector-caption");
        args_caption.set_wrap(true);
        args_caption.set_xalign(0.0);

        let args_entry = Entry::new();
        args_entry.set_placeholder_text(Some("Optional command line flags..."));
        args_entry.set_hexpand(true);
        args_entry.set_width_chars(8);

        args_row.append(&args_caption);
        args_row.append(&args_entry);
        action_box.append(&args_row);

        // Action info row for actions with no extra settings (unified flat layout matching Appearance)
        let action_info_box = Box::new(Orientation::Vertical, 10);
        action_info_box.set_visible(false);
        action_info_box.set_halign(gtk::Align::Fill);
        action_info_box.set_hexpand(true);

        let info_name_row = Box::new(Orientation::Horizontal, 10);
        info_name_row.set_hexpand(true);
        let info_name_caption = Label::new(Some("Action:"));
        info_name_caption.add_css_class("inspector-caption");
        info_name_caption.set_xalign(0.0);
        info_name_caption.set_valign(gtk::Align::Start);

        let action_info_name = Label::new(None);
        action_info_name.set_xalign(0.0);
        action_info_name.set_valign(gtk::Align::Start);
        action_info_name.set_hexpand(true);
        action_info_name.set_wrap(true);
        action_info_name.set_wrap_mode(pango::WrapMode::WordChar);
        action_info_name.add_css_class("heading");

        info_name_row.append(&info_name_caption);
        info_name_row.append(&action_info_name);
        action_info_box.append(&info_name_row);

        let info_desc_row = Box::new(Orientation::Horizontal, 10);
        info_desc_row.set_hexpand(true);
        let info_desc_caption = Label::new(Some("Description:"));
        info_desc_caption.add_css_class("inspector-caption");
        info_desc_caption.set_wrap(true);
        info_desc_caption.set_xalign(0.0);
        info_desc_caption.set_valign(gtk::Align::Start);

        let action_info_desc = Label::new(None);
        action_info_desc.set_xalign(0.0);
        action_info_desc.set_valign(gtk::Align::Start);
        action_info_desc.set_hexpand(true);
        action_info_desc.set_wrap(true);
        action_info_desc.set_wrap_mode(pango::WrapMode::WordChar);
        action_info_desc.add_css_class("dim-label");

        info_desc_row.append(&info_desc_caption);
        info_desc_row.append(&action_info_desc);
        action_info_box.append(&info_desc_row);

        action_box.append(&action_info_box);

        // Dynamic Action Settings Container (unified flat layout matching Appearance)
        let dynamic_settings_box = Box::new(Orientation::Vertical, 10);
        dynamic_settings_box.set_visible(false);
        dynamic_settings_box.set_halign(gtk::Align::Fill);
        dynamic_settings_box.set_hexpand(true);
        action_box.append(&dynamic_settings_box);

        // Native Multi-Action Step Sequence Editor Container
        let multi_action_box = Box::new(Orientation::Vertical, 8);
        multi_action_box.set_visible(false);
        multi_action_box.set_halign(gtk::Align::Fill);
        multi_action_box.set_hexpand(true);
        multi_action_box.set_margin_top(6);
        action_box.append(&multi_action_box);

        let multi_active_seq = Rc::new(Cell::new(0usize));
        let on_multi_steps_changed: Rc<
            RefCell<
                Option<
                    std::boxed::Box<
                        dyn Fn(String, String, Vec<crate::native_sdk::MultiActionStep>, bool),
                    >,
                >,
            >,
        > = Rc::new(RefCell::new(None));
        let on_configure_multi_step: Rc<
            RefCell<Option<std::boxed::Box<dyn Fn(MultiStepConfigureReq)>>>,
        > = Rc::new(RefCell::new(None));
        let on_multi_icon_toggled: Rc<
            RefCell<Option<std::boxed::Box<dyn Fn(String, String, Option<String>)>>>,
        > = Rc::new(RefCell::new(None));

        let on_parameter_changed: Rc<RefCell<Option<std::boxed::Box<dyn Fn(String, String)>>>> = Rc::new(RefCell::new(None));
        let on_config_row_changed: Rc<RefCell<Option<std::boxed::Box<dyn Fn(String, usize, Option<usize>, Option<bool>, Option<String>, Option<String>, Option<f64>)>>>> = Rc::new(RefCell::new(None));
        let on_config_button_clicked: Rc<RefCell<Option<std::boxed::Box<dyn Fn(String, usize)>>>> = Rc::new(RefCell::new(None));

        // Parameter 3: Touch Strip Swipe Setting (Official Stream Deck + model)
        let swipe_row = Box::new(Orientation::Vertical, 6);
        swipe_row.set_visible(false);

        let swipe_header_row = Box::new(Orientation::Horizontal, 10);
        swipe_header_row.set_hexpand(true);
        let swipe_caption = Label::new(Some("Swipe Action:"));
        swipe_caption.add_css_class("inspector-caption");
        swipe_caption.set_wrap(true);
        swipe_caption.set_xalign(0.0);

        let swipe_list = StringList::new(&[
            "Switch Pages (Default)",
            "Disabled",
            "Send to Touch Strip Action",
        ]);
        let swipe_dropdown = DropDown::new(Some(swipe_list), Option::<gtk::Expression>::None);
        swipe_dropdown.set_hexpand(true);
        apply_ellipsized_dropdown_factory(&swipe_dropdown, 32);
        swipe_header_row.append(&swipe_caption);
        swipe_header_row.append(&swipe_dropdown);

        let swipe_info_label = Label::new(Some("Swipe Left / Right to switch pages, or forward swipes to an active Touch Strip action"));
        swipe_info_label.set_xalign(0.0);
        swipe_info_label.set_wrap(true);
        swipe_info_label.set_wrap_mode(pango::WrapMode::WordChar);
        swipe_info_label.set_hexpand(true);
        swipe_info_label.add_css_class("dim-label");
        swipe_info_label.add_css_class("inspector-row-subtitle");

        swipe_row.append(&swipe_header_row);
        swipe_row.append(&swipe_info_label);
        action_box.append(&swipe_row);

        stack.add_named(&action_box, Some("action_settings"));

        let stack_clamp = adw::Clamp::builder()
            .maximum_size(460)
            .tightening_threshold(460)
            .child(&stack)
            .build();
        stack_clamp.set_halign(gtk::Align::Start);
        stack_clamp.set_valign(gtk::Align::Start);
        center_content.append(&stack_clamp);
        container.append(&center_content);

        // Connect Tab switching
        let stack_clone1 = stack.clone();
        let tab_app_clone = tab_appearance_btn.clone();
        let tab_act_clone = tab_action_btn.clone();
        tab_appearance_btn.connect_clicked(move |_| {
            stack_clone1.set_visible_child_name("appearance");
            tab_app_clone.add_css_class("suggested-action");
            tab_act_clone.remove_css_class("suggested-action");
        });

        let stack_clone2 = stack.clone();
        let tab_app_clone2 = tab_appearance_btn.clone();
        let tab_act_clone2 = tab_action_btn.clone();
        tab_action_btn.connect_clicked(move |_| {
            stack_clone2.set_visible_child_name("action_settings");
            tab_act_clone2.add_css_class("suggested-action");
            tab_app_clone2.remove_css_class("suggested-action");
        });

        // Set default tab to Action Settings
        stack.set_visible_child_name("action_settings");
        tab_action_btn.add_css_class("suggested-action");

        let preview_css_provider = gtk::CssProvider::new();
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &preview_css_provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2,
            );
        }

        Self {
            container,
            header_box,
            title_label,
            has_assigned_action: Rc::new(Cell::new(false)),
            plugin_settings_button,
            delete_button,
            stack,
            tab_appearance_btn,
            tab_action_btn,
            title_entry,
            title_toggle_btn,
            font_picker_btn,
            font_size_spin,
            btn_color_caption,
            btn_color_picker,
            btn_color_reset,
            theme_color_row,
            theme_color_picker,
            theme_color_reset,
            text_color_picker,
            icon_caption,
            browse_icon_btn,
            clear_icon_btn,
            icon_scale_spin,
            pos_top_btn,
            pos_mid_btn,
            pos_bot_btn,
            pos_top_dot,
            pos_mid_dot,
            pos_bot_dot,
            title_row,
            font_row,
            btn_color_row,
            icon_row,
            scale_row,
            scale_caption,
            selected_label_pos: Rc::new(Cell::new(TextVerticalAlign::Bottom)),
            app_row,
            args_row,
            args_entry,
            empty_action_label,
            action_info_box,
            action_info_name,
            action_info_desc,
            dynamic_settings_box,
            multi_action_box,
            multi_active_seq,
            on_multi_steps_changed,
            on_configure_multi_step,
            on_multi_icon_toggled,
            swipe_row,
            swipe_dropdown,
            app_dropdown,
            preview_tile,
            preview_sizer,
            preview_native_da,
            preview_label_da,
            preview_label_state,
            preview_icon,
            center_content,
            stack_clamp,
            compact_layout: Cell::new(false),
            left_preview_col,
            state_dots_box,
            radio_state_0,
            radio_state_1,
            selected_state_idx: Rc::new(Cell::new(0)),
            is_updating: Rc::new(Cell::new(false)),
            current_target: current_target_rc,
            installed_apps: Rc::new(RefCell::new(Vec::new())),
            active_preview_anim: Rc::new(RefCell::new(None)),
            preview_anim_gen: Rc::new(Cell::new(0)),
            current_plugin_id,
            current_plugin_name,
            on_open_plugin_settings,
            plugin_manager: Rc::new(RefCell::new(None)),
            native_host,
            active_device_key,
            on_parameter_changed,
            on_config_row_changed,
            on_config_button_clicked,
            rendered_live_slot: Rc::new(RefCell::new(None)),
            rendered_live_rows: Rc::new(RefCell::new(Vec::new())),
            rendered_live_widgets: Rc::new(RefCell::new(Vec::new())),
            rendered_font_pickers: Rc::new(RefCell::new(std::collections::HashMap::new())),
            is_live_syncing: Rc::new(Cell::new(false)),
            preview_css_provider,
            last_preview_css: Rc::new(RefCell::new(String::new())),
            live_texture_lookup: Rc::new(RefCell::new(None)),
        }
    }

    /// Registers a lookup callback that fetches the Canvas's current live `SetFrame` GPU texture
    /// for a given base slot (`key_N`, `dial_N`, `touchscreen`) so selecting or editing a live
    /// plugin slot keeps showing its live rendered card instead of reverting to the sidebar icon.
    pub fn set_live_texture_lookup<F>(&self, cb: F)
    where
        F: Fn(&str) -> Option<gtk::gdk::Texture> + 'static,
    {
        *self.live_texture_lookup.borrow_mut() = Some(std::boxed::Box::new(cb));
    }

    fn lookup_live_preview_texture(&self, base_slot: &str) -> Option<gtk::gdk::Texture> {
        self.live_texture_lookup
            .borrow()
            .as_ref()
            .and_then(|cb| cb(base_slot))
    }

    pub fn cancel_hotkey_capture() {
        finish_hotkey_capture_session(false);
    }

    /// Switches between wide horizontal layout (preview beside form, ideal for Bottom/Top docks)
    /// and compact vertical layout (preview stacked above form, scaling fluidly to available width
    /// for Left/Right or narrow Floating docks).
    pub fn set_compact_layout(&self, compact: bool) {
        if self.compact_layout.replace(compact) == compact {
            return;
        }
        if compact {
            self.center_content.set_orientation(Orientation::Vertical);
            self.center_content.set_spacing(12);
            self.center_content.set_halign(gtk::Align::Fill);
            self.center_content.set_hexpand(true);
            self.center_content.set_margin_start(6);
            self.center_content.set_margin_end(6);
            self.left_preview_col.set_halign(gtk::Align::Center);
            self.stack_clamp.set_maximum_size(640);
            self.stack_clamp.set_tightening_threshold(420);
            self.stack_clamp.set_halign(gtk::Align::Fill);
            self.stack_clamp.set_hexpand(true);
            self.stack.set_size_request(-1, -1);
            self.stack.set_halign(gtk::Align::Fill);
            self.stack.set_hexpand(true);
            self.container.add_css_class("inspector-compact");
        } else {
            self.center_content.set_orientation(Orientation::Horizontal);
            self.center_content.set_spacing(28);
            self.center_content.set_halign(gtk::Align::Center);
            self.center_content.set_hexpand(false);
            self.center_content.set_margin_start(0);
            self.center_content.set_margin_end(0);
            self.left_preview_col.set_halign(gtk::Align::Start);
            self.stack_clamp.set_maximum_size(460);
            self.stack_clamp.set_tightening_threshold(460);
            self.stack_clamp.set_halign(gtk::Align::Start);
            self.stack_clamp.set_hexpand(false);
            self.stack.set_size_request(440, -1);
            self.stack.set_halign(gtk::Align::Start);
            self.stack.set_hexpand(false);
            self.container.remove_css_class("inspector-compact");
        }
    }

    pub fn apply_preview_bg_color(&self, bg_hex: Option<&str>) {
        let css = if let Some(hex) = bg_hex.filter(|s| !s.trim().is_empty()) {
            format!(".inspector-preview-tile {{ background-color: {}; }}\n", hex.trim())
        } else {
            String::new()
        };
        let mut prev = self.last_preview_css.borrow_mut();
        if *prev != css {
            self.preview_css_provider.load_from_data(&css);
            *prev = css;
        }
    }

    pub fn label_text(&self) -> String {
        let buf = self.title_entry.buffer();
        buf.text(&buf.start_iter(), &buf.end_iter(), false)
            .to_string()
    }

    pub fn set_label_text(&self, text: &str) {
        self.title_entry.buffer().set_text(text);
    }

    /// Synchronizes the `Label:` text box, per-position visibility eye icon, `Top`/`Center`/`Bottom`
    /// selector, and `Font:` controls (`Font`, `Size`, `Color`) to the currently selected position.
    pub fn sync_label_controls(&self, app: &crate::models::KeyAppearance, force_entry: bool) {
        let pos = self.selected_label_pos.get();
        let slot = app.resolved_slot(pos);

        self.pos_top_btn.remove_css_class("suggested-action");
        self.pos_mid_btn.remove_css_class("suggested-action");
        self.pos_bot_btn.remove_css_class("suggested-action");
        match pos {
            TextVerticalAlign::Top => self.pos_top_btn.add_css_class("suggested-action"),
            TextVerticalAlign::Center => self.pos_mid_btn.add_css_class("suggested-action"),
            TextVerticalAlign::Bottom => self.pos_bot_btn.add_css_class("suggested-action"),
        }

        for (slot_pos, slot_name, btn, dot) in [
            (TextVerticalAlign::Top, "Top", &self.pos_top_btn, &self.pos_top_dot),
            (TextVerticalAlign::Center, "Center", &self.pos_mid_btn, &self.pos_mid_dot),
            (TextVerticalAlign::Bottom, "Bottom", &self.pos_bot_btn, &self.pos_bot_dot),
        ] {
            let resolved = app.resolved_slot(slot_pos);
            let (state, tip) = describe_label_slot_indicator(slot_name, &resolved);
            dot.remove_css_class("label-slot-dot-active");
            dot.remove_css_class("label-slot-dot-hidden");
            match state {
                LabelSlotIndicator::Empty => dot.set_visible(false),
                LabelSlotIndicator::Active => {
                    dot.add_css_class("label-slot-dot-active");
                    dot.set_visible(true);
                }
                LabelSlotIndicator::Hidden => {
                    dot.add_css_class("label-slot-dot-hidden");
                    dot.set_visible(true);
                }
            }
            btn.set_tooltip_text(Some(&tip));
        }

        if (force_entry || !self.title_entry.has_focus())
            && self.label_text() != slot.text
        {
            self.set_label_text(&slot.text);
        }

        let pos_name = match pos {
            TextVerticalAlign::Top => "Top",
            TextVerticalAlign::Center => "Center",
            TextVerticalAlign::Bottom => "Bottom",
        };
        if slot.visible {
            self.title_toggle_btn.set_icon_name("view-reveal-symbolic");
            self.title_toggle_btn
                .set_tooltip_text(Some(&format!("Hide {pos_name} Label")));
        } else {
            self.title_toggle_btn.set_icon_name("view-conceal-symbolic");
            self.title_toggle_btn
                .set_tooltip_text(Some(&format!("Show {pos_name} Label")));
        }

        let fam = if slot.font_family.is_empty() {
            "Cantarell Bold"
        } else {
            slot.font_family.as_str()
        };
        self.font_picker_btn.set_font_spec(fam);
        self.font_size_spin.set_value(slot.font_size.max(6) as f64);
        self.text_color_picker
            .set_rgba(&hex_to_rgba(&slot.text_color));
    }

    /// Updates the Inspector preview tile's Cairo 3-slot label overlay.
    pub fn refresh_preview_labels(
        &self,
        app: Option<&crate::models::KeyAppearance>,
        allow_custom_title: bool,
    ) {
        let should_show = match app {
            Some(a) => {
                if allow_custom_title {
                    a.has_any_visible_label()
                } else {
                    a.has_plugin_labels() && a.has_any_visible_label()
                }
            }
            None => false,
        };
        *self.preview_label_state.borrow_mut() = app.cloned().map(|a| (a, allow_custom_title));
        self.preview_label_da.set_visible(should_show);
        if should_show {
            self.preview_label_da.queue_draw();
        }
        if self.preview_native_da.is_visible() {
            self.preview_native_da.queue_draw();
        }
    }

    /// Synchronizes inspector page-level state (touch strip swipe mode) from `profile`.
    pub fn sync_page_header(&self, profile: &crate::models::Profile) {
        if let Some(pg) = profile.current_page() {
            self.sync_touchscreen_swipe_mode(pg.effective_touchscreen_swipe_mode());
        }
    }

    pub fn set_target(&self, target: InspectorTarget) {
        *self.current_target.borrow_mut() = target;
        self.preview_tile.remove_css_class("inspector-key-tile");
        self.preview_tile.remove_css_class("inspector-dial-tile");
        self.preview_tile.remove_css_class("inspector-touch-tile");
        match target {
            InspectorTarget::Key(k) => {
                self.title_label.set_text(&format!("Stream Deck Key {}", k + 1));
                self.tab_appearance_btn.set_label("Appearance");
                self.tab_action_btn.set_label("Action Settings");
                self.left_preview_col.set_visible(true);
                self.title_row.set_visible(true);
                self.font_row.set_visible(true);
                self.btn_color_row.set_visible(true);
                self.btn_color_caption.set_text("Button Color:");
                self.icon_row.set_visible(true);
                self.icon_caption.set_text("Icon:");
                self.browse_icon_btn.set_label("Browse Icon...");
                self.clear_icon_btn.set_label("Remove Icon");
                self.scale_row.set_visible(true);
                self.scale_caption.set_text("Icon Scale:");
                self.swipe_row.set_visible(false);
                self.state_dots_box.set_visible(false);
                self.preview_tile.add_css_class("inspector-key-tile");
                self.preview_tile.set_size_request(80, 80);
                self.preview_sizer.set_size_request(78, 78);
            }
            InspectorTarget::Dial(d) => {
                self.title_label.set_text(&format!("Stream Deck + Dial {} & Card {}", d + 1, d + 1));
                self.tab_appearance_btn.set_label("Appearance");
                self.tab_action_btn.set_label("Action Settings");
                self.left_preview_col.set_visible(true);
                self.title_row.set_visible(true);
                self.font_row.set_visible(true);
                self.btn_color_row.set_visible(true);
                self.btn_color_caption.set_text("Card Color:");
                self.icon_row.set_visible(true);
                self.icon_caption.set_text("Card Icon:");
                self.browse_icon_btn.set_label("Browse Icon...");
                self.clear_icon_btn.set_label("Remove Icon");
                self.scale_row.set_visible(true);
                self.scale_caption.set_text("Card Icon Scale:");
                self.swipe_row.set_visible(false);
                self.state_dots_box.set_visible(false);
                self.preview_tile.add_css_class("inspector-dial-tile");
                self.preview_tile.set_size_request(160, 80);
                self.preview_sizer.set_size_request(158, 78);
            }
            InspectorTarget::Touchscreen => {
                self.title_label.set_text("Stream Deck + Touch Strip");
                self.tab_appearance_btn.set_label("Wallpaper");
                self.tab_action_btn.set_label("Swipe Action");
                // Touch Strip has no preview tile; strip is already displayed directly above on canvas
                self.left_preview_col.set_visible(false);
                // Strictly 2 settings for Touch Strip:
                self.title_row.set_visible(false);
                self.font_row.set_visible(false);
                self.btn_color_row.set_visible(true);
                self.btn_color_caption.set_text("Background Color:");
                self.theme_color_row.set_visible(false);
                self.icon_row.set_visible(true);
                self.icon_caption.set_text("Wallpaper Image:");
                self.browse_icon_btn.set_label("Browse Wallpaper...");
                self.clear_icon_btn.set_label("Remove Wallpaper");
                // Wallpaper covers the full 800x100 strip; scale stepper is hidden
                self.scale_row.set_visible(false);
                self.app_row.set_visible(false);
                self.args_row.set_visible(false);
                self.swipe_row.set_visible(true);
                self.state_dots_box.set_visible(false);
                self.refresh_preview_labels(None, false);
                self.preview_tile.add_css_class("inspector-touch-tile");
                self.preview_tile.set_size_request(160, 24);
            }
        }
    }

    pub fn populate_installed_apps(&self, apps: &[InstalledApp]) {
        *self.installed_apps.borrow_mut() = apps.to_vec();
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        let list = StringList::new(&names);
        self.app_dropdown.set_model(Some(&list));
    }

    pub fn highlight_action_settings(&self) {
        self.stack.set_visible_child_name("action_settings");
        self.tab_action_btn.add_css_class("suggested-action");
        self.tab_appearance_btn.remove_css_class("suggested-action");
    }

    pub fn sync_touchscreen_swipe_mode(&self, mode: crate::models::TouchscreenSwipeMode) {
        let prev = self.is_updating.get();
        self.is_updating.set(true);
        let sel = match mode {
            crate::models::TouchscreenSwipeMode::SwitchPages => 0,
            crate::models::TouchscreenSwipeMode::Disabled => 1,
            crate::models::TouchscreenSwipeMode::SendToAction => 2,
        };
        self.swipe_dropdown.set_selected(sel);
        self.is_updating.set(prev);
    }

    pub fn set_key_action(&self, action: Option<&KeyAction>) {
        self.is_updating.set(true);

        if let Some(act) = action {
            let target = *self.current_target.borrow();
            match target {
                InspectorTarget::Touchscreen => {
                    let is_strip_plugin = !act.plugin_id.is_empty() && act.plugin_id != "system";
                    if is_strip_plugin {
                        if act.plugin_name.eq_ignore_ascii_case(&act.action_name)
                            || act.action_name.is_empty()
                        {
                            self.title_label.set_text(&act.plugin_name);
                        } else {
                            self.title_label
                                .set_text(&format!("{}: {}", act.plugin_name, act.action_name));
                        }
                        self.tab_action_btn.set_label("Action");
                    } else {
                        self.title_label.set_text("Stream Deck + Touch Strip");
                        self.tab_action_btn.set_label("Swipe Action");
                    }
                }
                InspectorTarget::Dial(d) => {
                    self.title_label.set_text(&format!("Stream Deck + Dial {} & Card {}", d + 1, d + 1));
                }
                InspectorTarget::Key(k) => {
                    if act.action_id == "custom" || act.action_name.is_empty() {
                        self.title_label.set_text(&format!("Stream Deck Key {}", k + 1));
                    } else {
                        self.title_label.set_text(&format!("{}: {}", act.plugin_name, act.action_name));
                    }
                }
            }
            self.has_assigned_action.set(true);
            self.delete_button.set_sensitive(true);

            let is_native_for_settings = self
                .native_host
                .borrow()
                .as_ref()
                .map(|h| h.is_native_plugin(&act.plugin_id))
                .unwrap_or(false);
            let external_has_settings = self
                .plugin_manager
                .borrow()
                .as_ref()
                .and_then(|pm_rc| pm_rc.try_borrow().ok())
                .and_then(|pm| {
                    pm.plugin_has_settings
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&act.plugin_id).copied())
                })
                .unwrap_or(true);

            if !act.plugin_id.is_empty()
                && act.plugin_id != "system"
                && !is_native_for_settings
                && external_has_settings
            {
                *self.current_plugin_id.borrow_mut() = Some(act.plugin_id.clone());
                *self.current_plugin_name.borrow_mut() = Some(act.plugin_name.clone());
                self.plugin_settings_button.set_tooltip_text(Some(&format!("{} Settings", act.plugin_name)));
                self.plugin_settings_button.set_visible(true);
            } else {
                *self.current_plugin_id.borrow_mut() = None;
                *self.current_plugin_name.borrow_mut() = None;
                self.plugin_settings_button.set_visible(false);
            }

            self.empty_action_label.set_visible(false);

            let is_builtin_app_launcher = act.action_id == "app_launcher.launch";
            if is_builtin_app_launcher {
                self.app_row.set_visible(true);
                self.args_row.set_visible(true);
                self.action_info_box.set_visible(false);
                self.dynamic_settings_box.set_visible(false);
                *self.rendered_live_slot.borrow_mut() = None;
                self.rendered_live_rows.borrow_mut().clear();
                self.rendered_live_widgets.borrow_mut().clear();
self.rendered_font_pickers.borrow_mut().clear();

                // Select current application in dropdown
                if let Some(did) = act.parameters.get("desktop_id") {
                    let apps = self.installed_apps.borrow();
                    if let Some(pos) = apps.iter().position(|a| &a.desktop_id == did) {
                        self.app_dropdown.set_selected(pos as u32);
                    }
                }
                if let Some(args) = act.parameters.get("args") {
                    self.args_entry.set_text(args);
                } else {
                    self.args_entry.set_text("");
                }
            } else if !act.plugin_id.is_empty() && act.plugin_id != "system" {
                self.app_row.set_visible(false);
                self.args_row.set_visible(false);

                let target = *self.current_target.borrow();
                let slot = match target {
                    InspectorTarget::Key(k) => format!("key_{k}"),
                    InspectorTarget::Dial(d) => format!("dial_{d}"),
                    InspectorTarget::Touchscreen => "touchscreen".into(),
                };

                let is_native = self
                    .native_host
                    .borrow()
                    .as_ref()
                    .map(|h| h.is_native_plugin(&act.plugin_id))
                    .unwrap_or(false);

                let active_dkey = self.active_device_key.borrow().clone();
                let mut used_uuid_cache = false;
                let pm_rc_opt = self.plugin_manager.borrow().clone();
                let live_rows = if is_native {
                    self.native_host
                        .borrow()
                        .as_ref()
                        .and_then(|h| h.config_rows(&active_dkey, &slot))
                } else if let Some(pm) = pm_rc_opt.as_ref().and_then(|r| r.try_borrow().ok()) {
                    pm.get_live_config_rows(&format!("{active_dkey}::{slot}"))
                        .or_else(|| pm.get_live_config_rows(&slot))
                        .or_else(|| {
                            let cached = pm.get_cached_uuid_config_rows(&act.uuid);
                            if cached.is_some() {
                                used_uuid_cache = true;
                            }
                            cached
                        })
                } else {
                    None
                };

                if let Some(ref rows) = live_rows {
                    self.action_info_name.set_text(&act.action_name);
                    let desc = if is_native {
                        self.native_host
                            .borrow()
                            .as_ref()
                            .and_then(|h| h.find_descriptor(&act.plugin_id, &act.action_id))
                            .map(|d| d.description)
                            .unwrap_or_else(|| {
                                get_action_description(&act.action_id, &act.action_name, &act.plugin_name)
                            })
                    } else {
                        get_action_description(&act.action_id, &act.action_name, &act.plugin_name)
                    };
                    self.action_info_desc.set_text(&desc);
                    self.render_live_config_rows(&slot, rows);
                    if used_uuid_cache {
                        // Refresh in background so any server-side updates patch in-place cleanly
                        if let Some(pm) = pm_rc_opt.as_ref().and_then(|r| r.try_borrow().ok()) {
                            let scoped_slot = if active_dkey.is_empty() {
                                slot.clone()
                            } else {
                                format!("{active_dkey}::{slot}")
                            };
                            pm.bridge.get_action_config_rows(&scoped_slot);
                        }
                    }
                } else {
                    *self.rendered_live_slot.borrow_mut() = None;
                    self.rendered_live_rows.borrow_mut().clear();
                    self.rendered_live_widgets.borrow_mut().clear();
self.rendered_font_pickers.borrow_mut().clear();
                    // Trigger live config row fetch from compatibility bridge / native plugin host
                    if let Some(pm) = pm_rc_opt.as_ref().and_then(|r| r.try_borrow().ok()) {
                        let scoped_slot = if active_dkey.is_empty() {
                            slot.clone()
                        } else {
                            format!("{active_dkey}::{slot}")
                        };
                        pm.bridge.get_action_config_rows(&scoped_slot);
                    }

                    // Seamless check: does this action have real interactive settings?
                    let config_rows = if let Some(pm) = pm_rc_opt.as_ref().and_then(|r| r.try_borrow().ok()) {
                        pm.get_action_config_rows(&act.plugin_id, &act.action_id)
                    } else {
                        Vec::new()
                    };

                    if !config_rows.is_empty() {
                        // Action HAS settings: hide info box, display actual action settings rows in unified flat layout matching Appearance tab
                        self.action_info_box.set_visible(false);

                        while let Some(child) = self.dynamic_settings_box.first_child() {
                            self.dynamic_settings_box.remove(&child);
                        }

                        for row in &config_rows {
                            let row_box = Box::new(Orientation::Horizontal, 10);
                            row_box.set_hexpand(true);
                            let mut subtitle_below: Option<Label> = None;

                            let caption_text =
                                crate::core::plugin_bridge::format_inspector_caption(row.title());
                            let caption = Label::new(Some(&caption_text));
                            caption.add_css_class("inspector-caption");
                            caption.set_wrap(true);
                            caption.set_wrap_mode(pango::WrapMode::WordChar);
                            caption.set_xalign(0.0);
                            row_box.append(&caption);

                            match &row.setting_type {
                                ActionSettingType::Combo { title: _, subtitle: _, options, default_idx } => {
                                    let str_opts: Vec<&str> = options.iter().map(|s| s.as_str()).collect();
                                    let model = gtk::StringList::new(&str_opts);
                                    let dropdown = DropDown::new(Some(model), Option::<gtk::Expression>::None);
                                    dropdown.set_hexpand(true);
                                    apply_ellipsized_dropdown_factory(&dropdown, 30);

                                    if let Some(saved) = act.parameters.get(&row.key) {
                                        if let Some(idx) = options.iter().position(|o| o == saved) {
                                            dropdown.set_selected(idx as u32);
                                        }
                                    } else {
                                        dropdown.set_selected(*default_idx);
                                    }

                                    let on_param = self.on_parameter_changed.clone();
                                    let param_key = row.key.clone();
                                    let opts_clone = options.clone();
                                    dropdown.connect_selected_notify(move |dd| {
                                        let raw_sel = dd.selected();
                                        if raw_sel == gtk::INVALID_LIST_POSITION {
                                            return;
                                        }
                                        let idx = raw_sel as usize;
                                        if idx < opts_clone.len() {
                                            if let Some(ref cb) = *on_param.borrow() {
                                                cb(param_key.clone(), opts_clone[idx].clone());
                                            }
                                        }
                                    });

                                    row_box.append(&dropdown);
                                }
                                ActionSettingType::Switch { title: _, subtitle, default_active } => {
                                    let active = act.parameters.get(&row.key)
                                        .and_then(|v| v.parse::<bool>().ok())
                                        .unwrap_or(*default_active);

                                    let sw = Switch::new();
                                    sw.set_active(active);
                                    sw.set_valign(gtk::Align::Center);

                                    let on_param = self.on_parameter_changed.clone();
                                    let param_key = row.key.clone();
                                    sw.connect_active_notify(move |s| {
                                        let val = s.is_active();
                                        if let Some(ref cb) = *on_param.borrow() {
                                            cb(param_key.clone(), val.to_string());
                                        }
                                    });

                                    row_box.append(&sw);

                                    if !subtitle.is_empty() {
                                        subtitle_below = Some(make_row_subtitle_label(subtitle));
                                    }
                                }
                                ActionSettingType::Text { title: _, subtitle: _, default_text } => {
                                    let text = act.parameters.get(&row.key).cloned().unwrap_or_else(|| default_text.clone());
                                    let entry = Entry::new();
                                    entry.set_text(&text);
                                    entry.set_hexpand(true);
                                    entry.set_width_chars(8);

                                    let on_param = self.on_parameter_changed.clone();
                                    let param_key = row.key.clone();
                                    entry.connect_changed(move |e| {
                                        let val = e.text().to_string();
                                        if let Some(ref cb) = *on_param.borrow() {
                                            cb(param_key.clone(), val);
                                        }
                                    });

                                    row_box.append(&entry);
                                }
                                ActionSettingType::Spin { title: _, subtitle: _, min, max, step, default_val } => {
                                    let val = act.parameters.get(&row.key)
                                        .and_then(|v| v.parse::<f64>().ok())
                                        .unwrap_or(*default_val);

                                    let spin = SpinButton::with_range(*min, *max, *step);
                                    spin.set_value(val);
                                    spin.set_size_request(100, -1);

                                    let on_param = self.on_parameter_changed.clone();
                                    let param_key = row.key.clone();
                                    spin.connect_value_changed(move |s| {
                                        let val = s.value();
                                        if let Some(ref cb) = *on_param.borrow() {
                                            cb(param_key.clone(), val.to_string());
                                        }
                                    });

                                    row_box.append(&spin);
                                }
                            }

                            if let Some(sub_lbl) = subtitle_below {
                                let row_wrapper = Box::new(Orientation::Vertical, 3);
                                row_wrapper.append(&row_box);
                                row_wrapper.append(&sub_lbl);
                                self.dynamic_settings_box.append(&row_wrapper);
                            } else {
                                self.dynamic_settings_box.append(&row_box);
                            }
                        }

                        self.dynamic_settings_box.set_visible(true);
                    } else {
                        // Action has NO interactive settings (e.g. Mute, Deafen)
                        // Display the unified flat summary rows
                        self.dynamic_settings_box.set_visible(false);

                        self.action_info_name.set_text(&act.action_name);
                        let desc = if let Some(err) = self
                            .plugin_manager
                            .borrow()
                            .as_ref()
                            .and_then(|pm_rc| pm_rc.try_borrow().ok())
                            .and_then(|pm| pm.get_plugin_init_error(&act.plugin_id))
                        {
                            format!("Plugin failed to load: {err}")
                        } else {
                            get_action_description(&act.action_id, &act.action_name, &act.plugin_name)
                        };
                        self.action_info_desc.set_text(&desc);

                        self.action_info_box.set_visible(true);
                    }
                }
            } else {
                self.app_row.set_visible(false);
                self.args_row.set_visible(false);
                self.action_info_box.set_visible(false);
                self.dynamic_settings_box.set_visible(false);
            }

            // Dedicated Interactive Step Editor for Native Multi-Action
            if act.action_id == "ballista.multi_action" {
                let target = *self.current_target.borrow();
                let slot = match target {
                    InspectorTarget::Key(k) => format!("key_{k}"),
                    InspectorTarget::Dial(d) => format!("dial_{d}"),
                    InspectorTarget::Touchscreen => "touchscreen".into(),
                };
                self.render_multi_action_editor(&slot, act);
                self.multi_action_box.set_visible(true);
            } else {
                self.multi_action_box.set_visible(false);
            }

            let cur_target = *self.current_target.borrow();
            if matches!(cur_target, InspectorTarget::Key(_)) && act.states.len() > 1 {
                self.state_dots_box.set_visible(true);
                let st = act.current_state.min(act.states.len() - 1);
                self.selected_state_idx.set(st);
                if st == 0 {
                    self.radio_state_0.set_active(true);
                } else {
                    self.radio_state_1.set_active(true);
                }
                let state_labels = self
                    .plugin_manager
                    .borrow()
                    .as_ref()
                    .and_then(|pm_rc| pm_rc.try_borrow().ok())
                    .map(|pm| pm.get_action_states_meta(&act.plugin_id, &act.action_id))
                    .unwrap_or_default();
                let tip0 = state_labels
                    .first()
                    .filter(|s| !s.label.is_empty())
                    .map(|s| format!("State 1 — {}", s.label))
                    .unwrap_or_else(|| "State 1".into());
                let tip1 = state_labels
                    .get(1)
                    .filter(|s| !s.label.is_empty())
                    .map(|s| format!("State 2 — {}", s.label))
                    .unwrap_or_else(|| "State 2".into());
                self.radio_state_0.set_tooltip_text(Some(&tip0));
                self.radio_state_1.set_tooltip_text(Some(&tip1));
            } else {
                self.state_dots_box.set_visible(false);
                self.selected_state_idx.set(0);
            }

            let app = act.active_appearance();

            let surface = match target {
                InspectorTarget::Key(_) => crate::native_sdk::SlotSurface::Key,
                InspectorTarget::Dial(_) => crate::native_sdk::SlotSurface::Dial,
                InspectorTarget::Touchscreen => crate::native_sdk::SlotSurface::Touchscreen,
            };
            let title_editable = if target == InspectorTarget::Touchscreen {
                false
            } else {
                self.native_host
                    .borrow()
                    .as_ref()
                    .map(|h| h.is_title_editable(&act.plugin_id, &act.action_id, surface))
                    .unwrap_or(true)
            };
            self.title_row.set_visible(title_editable);
            self.font_row.set_visible(title_editable);

            self.selected_label_pos.set(app.vertical_align);
            self.sync_label_controls(app, true);

            // Icon Scale
            self.icon_scale_spin.set_value(app.icon_scale as f64);

            // Update Button Color picker & preview tile background
            if let Some(ref bg) = app.bg_color {
                self.btn_color_picker.set_rgba(&hex_to_rgba(bg));
            } else {
                self.btn_color_picker.set_rgba(&RGBA::new(0.098, 0.098, 0.125, 1.0));
            }
            self.apply_preview_bg_color(app.bg_color.as_deref());

            // Show per-slot Theme Color row ONLY when a Plugin-Exclusive Icon Theme is active for this plugin
            let has_plugin_theme = target != InspectorTarget::Touchscreen
                && !act.plugin_id.is_empty()
                && act.plugin_id != "system"
                && !app.custom_icon_override
                && crate::core::asset_packs::AssetPackManager::active_theme_for_plugin(&act.plugin_id).is_some();
            self.theme_color_row.set_visible(has_plugin_theme);
            if has_plugin_theme {
                if let Some(ref tc) = act.theme_color {
                    self.theme_color_picker.set_rgba(&hex_to_rgba(tc));
                } else {
                    self.theme_color_picker.set_rgba(&RGBA::new(0.569, 0.275, 1.0, 1.0));
                }
            }

            if target == InspectorTarget::Touchscreen {
                if act.plugin_id == "system" && act.action_id == "disabled" {
                    self.swipe_dropdown.set_selected(1);
                }
            }

            let preview_gen_now = self.preview_anim_gen.get().wrapping_add(1);
            self.preview_anim_gen.set(preview_gen_now);
            if let Some(src) = self.active_preview_anim.borrow_mut().take() {
                src.remove();
            }

            // Update Preview tile with bounded texture scaling (2:1 for dials, 1:1 for keys; 20%–200%)
            let clamped_scale = app.icon_scale.clamp(20, 200);
            let scale_pct = (clamped_scale as f64) / 100.0;
            let (base_w, base_h, radius) = match target {
                InspectorTarget::Touchscreen => (158, 22, 6.0),
                InspectorTarget::Dial(_) => (158, 78, 8.0),
                InspectorTarget::Key(_) => (78, 78, 10.0),
            };
            let icon_w = ((base_w as f64 * scale_pct.min(1.0)) as i32).max(12);
            let icon_h = ((base_h as f64 * scale_pct.min(1.0)) as i32).max(12);
            let pad_x = if clamped_scale < 100 {
                ((base_w as f64 * (1.0 - scale_pct)) / 2.0).round() as i32
            } else {
                0
            };
            let pad_y = if clamped_scale < 100 {
                ((base_h as f64 * (1.0 - scale_pct)) / 2.0).round() as i32
            } else {
                0
            };
            self.preview_icon.set_margin_start(pad_x);
            self.preview_icon.set_margin_end(pad_x);
            self.preview_icon.set_margin_top(pad_y);
            self.preview_icon.set_margin_bottom(pad_y);
            self.preview_icon.set_size_request(-1, -1);

            let mut icon_path = app.icon_path.as_deref();
            let mut icon_name = act.parameters.get("icon_name").map(|s| s.as_str())
                .or_else(|| match act.action_id.as_str() {
                    "system.hotkey" => Some("input-keyboard-symbolic"),
                    "system.url" => Some("web-browser-symbolic"),
                    "system.terminal" => Some("utilities-terminal-symbolic"),
                    "app_launcher.launch" => Some("system-run"),
                    _ => None,
                });

            // For App Launcher actions: ignore generic placeholder icons if an app has been configured
            if act.action_id.contains("AppLauncher") || act.action_id == "app_launcher.launch" {
                if let Some(p) = act.parameters.get("icon_path").filter(|s| !s.is_empty()) {
                    if !p.ends_with("action_launch.png") && !p.ends_with("default_app.png") {
                        icon_path = Some(p.as_str());
                    }
                } else if let Some(p) = icon_path {
                    if p.ends_with("action_launch.png") || p.ends_with("default_app.png") {
                        icon_path = None;
                    }
                }
                if let Some(inm) = act.parameters.get("icon_name").filter(|s| !s.is_empty()) {
                    icon_name = Some(inm.as_str());
                }
            }

            let target_slot_str = match target {
                InspectorTarget::Key(k) => format!("key_{k}"),
                InspectorTarget::Dial(d) => format!("dial_{d}"),
                InspectorTarget::Touchscreen => "touchscreen".into(),
            };
            let has_custom_path = icon_path
                .filter(|p| !p.is_empty() && std::path::Path::new(p).exists())
                .is_some();
            let active_dkey = self.active_device_key.borrow().clone();
            let show_native_prev = !has_custom_path
                && self
                    .native_host
                    .borrow()
                    .as_ref()
                    .map(|h| h.is_native_plugin(&act.plugin_id) && h.has_slot(&active_dkey, &target_slot_str))
                    .unwrap_or(false);

            self.preview_native_da.set_visible(show_native_prev);
            if show_native_prev {
                self.preview_native_da.queue_draw();
                self.preview_icon.set_visible(false);
            } else if !has_custom_path && !app.custom_icon_override {
                if let Some(live_tex) = self.lookup_live_preview_texture(&target_slot_str) {
                    self.preview_icon.set_overflow(gtk::Overflow::Hidden);
                    self.preview_icon.set_paintable(Some(&live_tex));
                    self.preview_icon.set_visible(true);
                } else if let Some(paintable) = crate::ui::canvas::lookup_scaled_icon_paintable(None, icon_name, base_w, base_h, clamped_scale, radius) {
                    self.preview_icon.set_paintable(Some(&paintable));
                    self.preview_icon.set_visible(true);
                } else {
                    self.preview_icon.set_visible(false);
                }
            } else if let Some(icon) = icon_path {
                if std::path::Path::new(icon).exists() {
                    if crate::core::animation::GifAnimation::is_animated_media(icon) {
                        if let Some(texture) = crate::ui::canvas::create_rounded_texture(icon, icon_w, icon_h, radius, true) {
                            self.preview_icon.set_paintable(Some(&texture));
                        }

                        let (sender, receiver) = async_channel::bounded::<Vec<crate::core::animation::RawGifFrame>>(1);
                        let pic_clone = self.preview_icon.clone();
                        let active_anim = self.active_preview_anim.clone();
                        let gen_cell = self.preview_anim_gen.clone();

                        glib::spawn_future_local(async move {
                            if let Ok(raw_frames) = receiver.recv().await {
                                if gen_cell.get() != preview_gen_now {
                                    return;
                                }
                                if raw_frames.len() > 1 {
                                    use gtk::prelude::Cast;
                                    let mut textures: Vec<(gtk::gdk::Texture, u32)> = Vec::with_capacity(raw_frames.len());
                                    for f in raw_frames {
                                        let bytes = glib::Bytes::from_owned(f.rgba);
                                        let texture = gtk::gdk::MemoryTexture::new(
                                            f.width as i32,
                                            f.height as i32,
                                            gtk::gdk::MemoryFormat::R8g8b8a8,
                                            &bytes,
                                            (f.width * 4) as usize,
                                        );
                                        textures.push((texture.upcast(), f.delay_ms));
                                    }

                                    let frames_rc = std::rc::Rc::new(textures);
                                    let frame_idx = std::rc::Rc::new(std::cell::Cell::new(0));
                                    let delay = frames_rc[0].1.max(30);

                                    let pic_anim = pic_clone.clone();
                                    let frames_anim = frames_rc.clone();
                                    let idx_anim = frame_idx.clone();
                                    let gen_tick = gen_cell.clone();

                                    let source_id = glib::timeout_add_local(
                                        std::time::Duration::from_millis(delay as u64),
                                        move || {
                                            if gen_tick.get() != preview_gen_now {
                                                return glib::ControlFlow::Break;
                                            }
                                            if !pic_anim.is_mapped() {
                                                return glib::ControlFlow::Continue;
                                            }
                                            let next_i = (idx_anim.get() + 1) % frames_anim.len();
                                            idx_anim.set(next_i);
                                            pic_anim.set_paintable(Some(&frames_anim[next_i].0));
                                            glib::ControlFlow::Continue
                                        }
                                    );

                                    if let Some(old) = active_anim.borrow_mut().replace(source_id) {
                                        old.remove();
                                    }
                                }
                            }
                        });

                        let path_clone = icon.to_string();
                        let rw = icon_w as u32;
                        let rh = icon_h as u32;
                        let r_clone = radius;
                        std::thread::spawn(move || {
                            if let Some(raw_frames) = crate::core::animation::GifAnimation::load_rect_animation_raw(&path_clone, rw, rh, r_clone) {
                                let _ = sender.send_blocking(raw_frames);
                            }
                        });
                    } else if let Some(paintable) = crate::ui::canvas::lookup_scaled_icon_paintable(Some(icon), icon_name, base_w, base_h, clamped_scale, radius) {
                        self.preview_icon.set_paintable(Some(&paintable));
                    } else {
                        self.preview_icon.set_filename(Some(icon));
                    }
                    self.preview_icon.set_visible(true);
                } else if let Some(paintable) = crate::ui::canvas::lookup_scaled_icon_paintable(None, icon_name, base_w, base_h, clamped_scale, radius) {
                    self.preview_icon.set_paintable(Some(&paintable));
                    self.preview_icon.set_visible(true);
                } else {
                    self.preview_icon.set_visible(false);
                }
            } else if let Some(paintable) = crate::ui::canvas::lookup_rect_paintable(None, icon_name, icon_w, icon_h, radius) {
                self.preview_icon.set_paintable(Some(&paintable));
                self.preview_icon.set_visible(true);
            } else {
                self.preview_icon.set_visible(false);
            }
            self.refresh_preview_labels(Some(app), title_editable);
        } else {
            self.theme_color_row.set_visible(false);
            self.preview_anim_gen.set(self.preview_anim_gen.get().wrapping_add(1));
            if let Some(src) = self.active_preview_anim.borrow_mut().take() {
                src.remove();
            }
            *self.rendered_live_slot.borrow_mut() = None;
            self.rendered_live_rows.borrow_mut().clear();
            self.rendered_live_widgets.borrow_mut().clear();
self.rendered_font_pickers.borrow_mut().clear();
            let target = *self.current_target.borrow();
            self.preview_tile.remove_css_class("inspector-key-tile");
            self.preview_tile.remove_css_class("inspector-dial-tile");
            self.preview_tile.remove_css_class("inspector-touch-tile");
            match target {
                InspectorTarget::Touchscreen => {
                    self.title_label.set_text("Stream Deck + Touch Strip");
                    self.tab_action_btn.set_label("Swipe Action");
                    self.preview_tile.add_css_class("inspector-touch-tile");
                    self.preview_tile.set_size_request(160, 24);
                    self.preview_sizer.set_size_request(158, 22);
                }
                InspectorTarget::Dial(d) => {
                    self.title_label.set_text(&format!("Stream Deck + Dial {} & Card {}", d + 1, d + 1));
                    self.preview_tile.add_css_class("inspector-dial-tile");
                    self.preview_tile.set_size_request(160, 80);
                    self.preview_sizer.set_size_request(158, 78);
                }
                InspectorTarget::Key(k) => {
                    self.title_label.set_text(&format!("Empty Key Slot {}", k + 1));
                    self.preview_tile.add_css_class("inspector-key-tile");
                    self.preview_tile.set_size_request(80, 80);
                    self.preview_sizer.set_size_request(78, 78);
                }
            }
            self.has_assigned_action.set(false);
            self.delete_button.set_sensitive(false);
            let show_title_controls = target != InspectorTarget::Touchscreen;
            self.title_row.set_visible(show_title_controls);
            self.font_row.set_visible(show_title_controls);
            *self.current_plugin_id.borrow_mut() = None;
            *self.current_plugin_name.borrow_mut() = None;
            self.plugin_settings_button.set_visible(false);

            self.state_dots_box.set_visible(false);
            self.empty_action_label.set_visible(true);
            self.app_row.set_visible(false);
            self.args_row.set_visible(false);
            self.action_info_box.set_visible(false);
            self.dynamic_settings_box.set_visible(false);
            self.multi_action_box.set_visible(false);
            let default_pos = match target {
                InspectorTarget::Dial(_) => TextVerticalAlign::Center,
                _ => TextVerticalAlign::Bottom,
            };
            self.selected_label_pos.set(default_pos);
            let default_app = crate::models::KeyAppearance {
                vertical_align: default_pos,
                ..Default::default()
            };
            self.sync_label_controls(&default_app, true);
            self.preview_native_da.set_visible(false);
            self.preview_icon.set_visible(false);
            self.refresh_preview_labels(None, false);
            self.btn_color_picker.set_rgba(&RGBA::new(0.098, 0.098, 0.125, 1.0));
            self.apply_preview_bg_color(None);
            self.icon_scale_spin.set_value(100.0);
            self.swipe_dropdown.set_selected(0);
        }

        self.is_updating.set(false);
    }

    /// Zero-allocation live frame preview refresh for animated plugins (reuses the exact GPU texture
    /// already created for the canvas slot).
    pub fn update_live_preview_texture(&self, texture: &gtk::gdk::Texture) {
        if self.preview_native_da.is_visible() {
            self.preview_native_da.set_visible(false);
        }
        self.preview_icon.set_overflow(gtk::Overflow::Hidden);
        self.preview_icon.set_paintable(Some(texture));
        if !self.preview_icon.is_visible() {
            self.preview_icon.set_visible(true);
        }
    }

    /// Lightweight visual-only preview refresh (called on bridge SetMedia/SetLabel/SetBackgroundColor)
    /// without tearing down or resetting dynamic_settings_box!
    pub fn update_preview_only(&self, act: &KeyAction) {
        self.is_updating.set(true);
        let target = *self.current_target.borrow();
        if matches!(target, InspectorTarget::Key(_)) && act.states.len() > 1 {
            self.state_dots_box.set_visible(true);
            let st = act.current_state.min(act.states.len() - 1);
            self.selected_state_idx.set(st);
            if st == 0 {
                self.radio_state_0.set_active(true);
            } else {
                self.radio_state_1.set_active(true);
            }
        } else {
            self.state_dots_box.set_visible(false);
        }
        let app = act.active_appearance();

        self.sync_label_controls(app, false);

        if let Some(ref bg) = app.bg_color {
            self.btn_color_picker.set_rgba(&hex_to_rgba(bg));
        } else {
            self.btn_color_picker.set_rgba(&RGBA::new(0.098, 0.098, 0.125, 1.0));
        }
        self.apply_preview_bg_color(app.bg_color.as_deref());

        let clamped_scale = app.icon_scale.clamp(20, 200);
        let scale_pct = (clamped_scale as f64) / 100.0;
        let (base_w, base_h, radius) = match target {
            InspectorTarget::Touchscreen => (160, 24, 6.0),
            InspectorTarget::Dial(_) => (160, 80, 8.0),
            InspectorTarget::Key(_) => (80, 80, 10.0),
        };
        let pad_x = if clamped_scale < 100 {
            ((base_w as f64 * (1.0 - scale_pct)) / 2.0).round() as i32
        } else {
            0
        };
        let pad_y = if clamped_scale < 100 {
            ((base_h as f64 * (1.0 - scale_pct)) / 2.0).round() as i32
        } else {
            0
        };
        self.preview_icon.set_margin_start(pad_x);
        self.preview_icon.set_margin_end(pad_x);
        self.preview_icon.set_margin_top(pad_y);
        self.preview_icon.set_margin_bottom(pad_y);
        self.preview_icon.set_size_request(-1, -1);

        let icon_path = app.icon_path.as_deref();
        let icon_name = act.parameters.get("icon_name").map(|s| s.as_str());

        let target_slot_str = match target {
            InspectorTarget::Key(k) => format!("key_{k}"),
            InspectorTarget::Dial(d) => format!("dial_{d}"),
            InspectorTarget::Touchscreen => "touchscreen".into(),
        };
        let has_custom_path = icon_path
            .filter(|p| !p.is_empty() && std::path::Path::new(p).exists())
            .is_some();
        let active_dkey = self.active_device_key.borrow().clone();
        let show_native_prev = !has_custom_path
            && self
                .native_host
                .borrow()
                .as_ref()
                .map(|h| h.is_native_plugin(&act.plugin_id) && h.has_slot(&active_dkey, &target_slot_str))
                .unwrap_or(false);

        self.preview_native_da.set_visible(show_native_prev);
        if show_native_prev {
            self.preview_native_da.queue_draw();
            self.preview_icon.set_visible(false);
        } else if !has_custom_path && !app.custom_icon_override {
            if let Some(live_tex) = self.lookup_live_preview_texture(&target_slot_str) {
                self.preview_icon.set_overflow(gtk::Overflow::Hidden);
                self.preview_icon.set_paintable(Some(&live_tex));
                self.preview_icon.set_visible(true);
            } else if let Some(paintable) = crate::ui::canvas::lookup_scaled_icon_paintable(None, icon_name, base_w, base_h, clamped_scale, radius) {
                self.preview_icon.set_paintable(Some(&paintable));
                self.preview_icon.set_visible(true);
            } else {
                self.preview_icon.set_visible(false);
            }
        } else if let Some(icon) = icon_path.filter(|p| !p.is_empty() && std::path::Path::new(p).exists()) {
            if let Some(paintable) = crate::ui::canvas::lookup_scaled_icon_paintable(Some(icon), icon_name, base_w, base_h, clamped_scale, radius) {
                self.preview_icon.set_paintable(Some(&paintable));
            } else {
                self.preview_icon.set_filename(Some(icon));
            }
            self.preview_icon.set_visible(true);
        } else if let Some(paintable) = crate::ui::canvas::lookup_scaled_icon_paintable(None, icon_name, base_w, base_h, clamped_scale, radius) {
            self.preview_icon.set_paintable(Some(&paintable));
            self.preview_icon.set_visible(true);
        } else {
            self.preview_icon.set_visible(false);
        }

        let surface = match target {
            InspectorTarget::Key(_) => crate::native_sdk::SlotSurface::Key,
            InspectorTarget::Dial(_) => crate::native_sdk::SlotSurface::Dial,
            InspectorTarget::Touchscreen => crate::native_sdk::SlotSurface::Touchscreen,
        };
        let title_editable = if target == InspectorTarget::Touchscreen {
            false
        } else {
            self.native_host
                .borrow()
                .as_ref()
                .map(|h| h.is_title_editable(&act.plugin_id, &act.action_id, surface))
                .unwrap_or(true)
        };

        self.sync_label_controls(app, false);
        self.refresh_preview_labels(Some(app), title_editable);
        self.is_updating.set(false);
    }

    pub fn render_live_config_rows(&self, slot: &str, rows: &[crate::core::plugin_bridge::BridgeConfigRow]) {
        let visible_rows: Vec<crate::core::plugin_bridge::BridgeConfigRow> =
            rows.iter().filter(|r| r.visible).cloned().collect();

        let has_interactive = visible_rows.iter().any(|r| {
            matches!(
                r.row_type.as_str(),
                "ComboRow"
                    | "SwitchRow"
                    | "EntryRow"
                    | "HotkeyRow"
                    | "PasswordRow"
                    | "SpinRow"
                    | "ScaleRow"
                    | "ColorRow"
                    | "ButtonRow"
                    | "CalloutRow"
                    | "ExpanderRow"
                    | "FontRow"
                    | "SegmentedRow"
                    | "SectionHeader"
            )
        });

        if !has_interactive {
            while let Some(child) = self.dynamic_settings_box.first_child() {
                self.dynamic_settings_box.remove(&child);
            }
            *self.rendered_live_slot.borrow_mut() = Some(slot.to_string());
            self.rendered_live_rows.borrow_mut().clear();
            self.rendered_live_widgets.borrow_mut().clear();
self.rendered_font_pickers.borrow_mut().clear();
            self.dynamic_settings_box.set_visible(false);
            // If plugin returned an informational ActionRow, display its title & subtitle cleanly
            if let Some(info_row) = visible_rows.first() {
                if !info_row.title.is_empty() {
                    self.action_info_name.set_text(&info_row.title);
                }
                if !info_row.subtitle.is_empty() {
                    self.action_info_desc.set_text(&info_row.subtitle);
                }
            }
            self.action_info_box.set_visible(true);
            return;
        }

        let inline_flags = crate::core::plugin_bridge::compute_inline_attachments(&visible_rows);

        // Smart in-place patch check: avoid destroying widgets (losing Entry focus / Scale drag!) when structure matches
        let can_patch = {
            let prev_slot = self.rendered_live_slot.borrow();
            let prev_rows = self.rendered_live_rows.borrow();
            let prev_widgets = self.rendered_live_widgets.borrow();
            prev_slot.as_deref() == Some(slot)
                && prev_rows.len() == visible_rows.len()
                && prev_widgets.len() == visible_rows.len()
                && prev_rows.iter().zip(visible_rows.iter()).all(|(a, b)| {
                    a.index == b.index
                        && a.row_type == b.row_type
                        && a.title == b.title
                        && a.depth == b.depth
                        && a.expanded == b.expanded
                        && a.inline == b.inline
                        && (a.row_type != "SegmentedRow" || a.options == b.options)
                        && (a.row_type != "CalloutRow"
                            || (a.button_icon == b.button_icon && a.button_label == b.button_label))
                })
        };

        if can_patch {
            self.is_live_syncing.set(true);
            let prev_rows = self.rendered_live_rows.borrow().clone();
            let widgets = self.rendered_live_widgets.borrow();
            for (((prev, row), widget), &is_inline) in prev_rows
                .iter()
                .zip(visible_rows.iter())
                .zip(widgets.iter())
                .zip(inline_flags.iter())
            {
                widget.set_sensitive(row.sensitive);
                match row.row_type.as_str() {
                    "ComboRow" => {
                        if let Some(dd) = widget.downcast_ref::<DropDown>() {
                            if prev.options != row.options {
                                let str_opts: Vec<&str> = row.options.iter().map(|s| s.as_str()).collect();
                                let model = gtk::StringList::new(&str_opts);
                                dd.set_model(Some(&model));
                                dd.set_enable_search(row.options.len() > 8);
                            }
                            if row.selected < row.options.len() && dd.selected() as usize != row.selected {
                                dd.set_selected(row.selected as u32);
                            }
                        }
                    }
                    "SwitchRow" => {
                        if let Some(sw) = widget.downcast_ref::<Switch>() {
                            if sw.is_active() != row.active {
                                sw.set_active(row.active);
                            }
                            if is_inline {
                                sw.set_tooltip_text((!row.subtitle.is_empty()).then_some(row.subtitle.as_str()));
                            } else {
                                patch_row_subtitle(widget, &row.subtitle);
                            }
                        }
                    }
                    "EntryRow" => {
                        if let Some(entry) = widget.downcast_ref::<Entry>() {
                            entry.set_editable(row.editable);
                            if !entry.has_focus() && entry.text().as_str() != row.text {
                                entry.set_text(&row.text);
                            }
                        }
                    }
                    "HotkeyRow" => {
                        if let Some(hb) = widget.downcast_ref::<Box>() {
                            if let Some(first) = hb.first_child() {
                                if let Some(entry) = first.downcast_ref::<Entry>() {
                                    entry.set_editable(row.editable);
                                    if !entry.has_focus() && entry.text().as_str() != row.text {
                                        entry.set_text(&row.text);
                                    }
                                }
                            }
                        }
                    }
                    "PasswordRow" => {
                        if let Some(pe) = widget.downcast_ref::<gtk::PasswordEntry>() {
                            pe.set_editable(row.editable);
                            if !pe.has_focus() && pe.text().as_str() != row.text {
                                pe.set_text(&row.text);
                            }
                        }
                    }
                    "SpinRow" => {
                        if let Some(spin) = widget.downcast_ref::<SpinButton>() {
                            if !spin.has_focus() && (spin.value() - row.value).abs() > 1e-6 {
                                spin.set_value(row.value);
                            }
                        }
                    }
                    "ScaleRow" => {
                        if let Some(scale) = widget.downcast_ref::<gtk::Scale>() {
                            if (scale.value() - row.value).abs() > 1e-6 {
                                scale.set_value(row.value);
                            }
                        }
                    }
                    "ColorRow" => {
                        if let Some(cb) = widget.downcast_ref::<ColorDialogButton>() {
                            if prev.color != row.color {
                                cb.set_rgba(&hex_to_rgba(&row.color));
                            }
                            if is_inline {
                                cb.set_tooltip_text((!row.subtitle.is_empty()).then_some(row.subtitle.as_str()));
                            } else {
                                patch_row_subtitle(widget, &row.subtitle);
                            }
                        }
                    }
                    "ButtonRow" => {
                        if let Some(btn) = widget.downcast_ref::<Button>() {
                            if !row.button_label.is_empty() {
                                btn.set_label(&row.button_label);
                            } else if !row.button_icon.is_empty()
                                && prev.button_icon != row.button_icon
                            {
                                btn.set_icon_name(&row.button_icon);
                            }
                            if row.suggested {
                                btn.add_css_class("suggested-action");
                                btn.remove_css_class("flat");
                            } else {
                                btn.remove_css_class("suggested-action");
                                btn.add_css_class("flat");
                            }
                            if is_inline {
                                btn.set_tooltip_text((!row.subtitle.is_empty()).then_some(row.subtitle.as_str()));
                            } else {
                                patch_row_subtitle(widget, &row.subtitle);
                            }
                        }
                    }
                    "FontRow" => {
                        if let Some(fp) = self.rendered_font_pickers.borrow().get(&row.index) {
                            if prev.text != row.text && !row.text.is_empty() {
                                fp.set_font_spec(&row.text);
                            }
                            if is_inline {
                                fp.set_tooltip_text((!row.subtitle.is_empty()).then_some(row.subtitle.as_str()));
                            } else {
                                patch_row_subtitle(widget, &row.subtitle);
                            }
                        }
                    }
                    "SegmentedRow" => {
                        if let Some(seg_box) = widget.downcast_ref::<Box>() {
                            let mut child = seg_box.first_child();
                            let mut idx = 0usize;
                            while let Some(c) = child {
                                if let Some(tb) = c.downcast_ref::<gtk::ToggleButton>() {
                                    let want = idx == row.selected;
                                    if tb.is_active() != want {
                                        tb.set_active(want);
                                    }
                                }
                                child = c.next_sibling();
                                idx += 1;
                            }
                            if is_inline {
                                seg_box.set_tooltip_text((!row.subtitle.is_empty()).then_some(row.subtitle.as_str()));
                            } else {
                                patch_row_subtitle(widget, &row.subtitle);
                            }
                        }
                    }
                    "ExpanderRow" | "SectionHeader" => {}
                    "CalloutRow" => {
                        if let Some(lbl) = widget.downcast_ref::<Label>() {
                            if lbl.text().as_str() != row.subtitle {
                                lbl.set_text(&row.subtitle);
                            }
                        }
                    }
                    _ => {
                        if let Some(lbl) = widget.downcast_ref::<Label>() {
                            if lbl.text().as_str() != row.subtitle {
                                lbl.set_text(&row.subtitle);
                            }
                        }
                    }
                }
            }
            drop(widgets);
            *self.rendered_live_rows.borrow_mut() = visible_rows;
            self.is_live_syncing.set(false);
            self.action_info_box.set_visible(false);
            self.dynamic_settings_box.set_visible(true);
            return;
        }

        // Full rebuild for new slot or structural row change
        while let Some(child) = self.dynamic_settings_box.first_child() {
            self.dynamic_settings_box.remove(&child);
        }
        self.rendered_live_widgets.borrow_mut().clear();
self.rendered_font_pickers.borrow_mut().clear();

        self.action_info_box.set_visible(false);
        self.is_live_syncing.set(true);

        let mut last_host_box: Option<Box> = None;

        for (vis_idx, row) in visible_rows.iter().enumerate() {
            let slot_clone = slot.to_string();
            let row_idx = row.index;

            if row.row_type == "CalloutRow" {
                last_host_box = None;
                let card = Box::new(Orientation::Horizontal, 12);
                card.add_css_class("inspector-callout-card");
                card.set_hexpand(true);
                card.set_valign(gtk::Align::Center);

                if !row.button_icon.is_empty() {
                    let ico_wrap = Box::new(Orientation::Horizontal, 0);
                    ico_wrap.add_css_class("inspector-callout-icon-box");
                    ico_wrap.set_valign(gtk::Align::Center);
                    let ico = gtk::Image::from_icon_name(&row.button_icon);
                    ico.set_pixel_size(32);
                    ico.set_valign(gtk::Align::Center);
                    ico.set_halign(gtk::Align::Center);
                    ico_wrap.append(&ico);
                    card.append(&ico_wrap);
                }

                let text_col = Box::new(Orientation::Vertical, 2);
                text_col.set_hexpand(true);
                text_col.set_valign(gtk::Align::Center);

                let title_lbl = Label::new(Some(&row.title));
                title_lbl.add_css_class("inspector-callout-title");
                title_lbl.set_xalign(0.0);
                title_lbl.set_wrap(true);
                title_lbl.set_wrap_mode(pango::WrapMode::WordChar);
                text_col.append(&title_lbl);

                let sub_lbl = Label::new(Some(&row.subtitle));
                sub_lbl.add_css_class("inspector-callout-subtitle");
                sub_lbl.set_xalign(0.0);
                sub_lbl.set_wrap(true);
                sub_lbl.set_wrap_mode(pango::WrapMode::WordChar);
                sub_lbl.set_max_width_chars(38);
                sub_lbl.set_visible(!row.subtitle.is_empty());
                text_col.append(&sub_lbl);

                card.append(&text_col);

                if !row.button_label.is_empty() {
                    let btn = Button::with_label(&row.button_label);
                    btn.set_valign(gtk::Align::Center);
                    btn.set_sensitive(row.sensitive);
                    if row.suggested {
                        btn.add_css_class("suggested-action");
                    } else {
                        btn.add_css_class("inspector-callout-btn");
                    }
                    let on_btn = self.on_config_button_clicked.clone();
                    btn.connect_clicked(move |_| {
                        if let Some(ref cb) = *on_btn.borrow() {
                            cb(slot_clone.clone(), row_idx);
                        }
                    });
                    card.append(&btn);
                }

                self.dynamic_settings_box.append(&card);
                self.rendered_live_widgets.borrow_mut().push(sub_lbl.upcast());
                continue;
            }

            if row.row_type == "ExpanderRow" {
                last_host_box = None;
                let exp_btn = Button::new();
                exp_btn.add_css_class("flat");
                exp_btn.add_css_class("inspector-expander-row");
                exp_btn.set_hexpand(true);
                exp_btn.set_sensitive(row.sensitive);
                if row.depth > 0 {
                    exp_btn.set_margin_start((row.depth as i32) * 14);
                }

                let inner = Box::new(Orientation::Horizontal, 8);
                let arrow = gtk::Image::from_icon_name(if row.expanded {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                });
                arrow.set_pixel_size(12);
                arrow.set_valign(gtk::Align::Center);

                let text_col = Box::new(Orientation::Vertical, 1);
                text_col.set_hexpand(true);
                let t_lbl = Label::new(Some(&row.title));
                t_lbl.set_xalign(0.0);
                t_lbl.add_css_class("heading");
                text_col.append(&t_lbl);
                if !row.subtitle.is_empty() {
                    let s_lbl = Label::new(Some(&row.subtitle));
                    s_lbl.set_xalign(0.0);
                    s_lbl.add_css_class("dim-label");
                    s_lbl.add_css_class("caption");
                    s_lbl.set_ellipsize(pango::EllipsizeMode::End);
                    s_lbl.set_max_width_chars(44);
                    text_col.append(&s_lbl);
                }

                inner.append(&arrow);
                inner.append(&text_col);
                exp_btn.set_child(Some(&inner));

                let next_expanded = !row.expanded;
                let on_row_changed = self.on_config_row_changed.clone();
                let sync_flag = self.is_live_syncing.clone();
                exp_btn.connect_clicked(move |_| {
                    if sync_flag.get() {
                        return;
                    }
                    if let Some(ref cb) = *on_row_changed.borrow() {
                        cb(
                            slot_clone.clone(),
                            row_idx,
                            None,
                            Some(next_expanded),
                            None,
                            None,
                            None,
                        );
                    }
                });

                self.dynamic_settings_box.append(&exp_btn);
                self.rendered_live_widgets.borrow_mut().push(exp_btn.upcast());
                continue;
            }

            if row.row_type == "SectionHeader" {
                last_host_box = None;
                let hdr = Label::new(Some(&row.title));
                hdr.set_xalign(0.0);
                hdr.add_css_class("inspector-section-header");
                if row.depth > 0 {
                    hdr.set_margin_start((row.depth as i32) * 14);
                }
                self.dynamic_settings_box.append(&hdr);
                self.rendered_live_widgets.borrow_mut().push(hdr.upcast());
                continue;
            }

            let is_inline = inline_flags[vis_idx];
            let row_box = if is_inline {
                last_host_box
                    .clone()
                    .unwrap_or_else(|| Box::new(Orientation::Horizontal, 10))
            } else {
                let b = Box::new(Orientation::Horizontal, 10);
                b.set_hexpand(true);
                if row.depth > 0 {
                    b.set_margin_start((row.depth as i32) * 14);
                }
                b
            };
            let mut subtitle_below: Option<Label> = None;

            let caption_text = crate::core::plugin_bridge::format_inspector_caption(&row.title);
            if is_inline {
                if !caption_text.is_empty() {
                    let inline_caption = Label::new(Some(&caption_text));
                    inline_caption.set_margin_start(4);
                    inline_caption.set_xalign(0.0);
                    inline_caption.set_valign(gtk::Align::Center);
                    row_box.append(&inline_caption);
                }
            } else {
                let caption = Label::new(Some(&caption_text));
                caption.add_css_class("inspector-caption");
                caption.set_xalign(0.0);
                caption.set_wrap(true);
                caption.set_wrap_mode(pango::WrapMode::WordChar);
                caption.set_max_width_chars(18);
                row_box.append(&caption);
            }

            let sync_flag = self.is_live_syncing.clone();

            match row.row_type.as_str() {
                "ComboRow" => {
                    let str_opts: Vec<&str> = row.options.iter().map(|s| s.as_str()).collect();
                    let model = gtk::StringList::new(&str_opts);
                    let search_expr = gtk::PropertyExpression::new(
                        gtk::StringObject::static_type(),
                        gtk::Expression::NONE,
                        "string",
                    );
                    let dd = DropDown::new(Some(model), Some(search_expr));
                    dd.set_hexpand(true);
                    apply_ellipsized_dropdown_factory(&dd, if is_inline { 18 } else { 30 });
                    dd.set_enable_search(row.options.len() > 8);
                    dd.set_sensitive(row.sensitive);
                    if row.selected < row.options.len() {
                        dd.set_selected(row.selected as u32);
                    }

                    let on_row_changed = self.on_config_row_changed.clone();
                    dd.connect_selected_notify(move |combo| {
                        if sync_flag.get() {
                            return;
                        }
                        let raw_sel = combo.selected();
                        if raw_sel == gtk::INVALID_LIST_POSITION {
                            return;
                        }
                        let sel = raw_sel as usize;
                        if let Some(ref cb) = *on_row_changed.borrow() {
                            cb(slot_clone.clone(), row_idx, Some(sel), None, None, None, None);
                        }
                    });

                    row_box.append(&dd);
                    self.rendered_live_widgets.borrow_mut().push(dd.upcast());
                }
                "SwitchRow" => {
                    let sw = Switch::new();
                    sw.set_active(row.active);
                    sw.set_valign(gtk::Align::Center);
                    sw.set_sensitive(row.sensitive);
                    if is_inline && !row.subtitle.is_empty() {
                        sw.set_tooltip_text(Some(&row.subtitle));
                    }

                    let on_row_changed = self.on_config_row_changed.clone();
                    sw.connect_active_notify(move |s| {
                        if sync_flag.get() {
                            return;
                        }
                        let act = s.is_active();
                        if let Some(ref cb) = *on_row_changed.borrow() {
                            cb(slot_clone.clone(), row_idx, None, Some(act), None, None, None);
                        }
                    });

                    row_box.append(&sw);
                    self.rendered_live_widgets.borrow_mut().push(sw.upcast());

                    if !is_inline {
                        subtitle_below = Some(make_row_subtitle_label(&row.subtitle));
                    }
                }
                "EntryRow" => {
                    let entry = Entry::new();
                    entry.set_text(&row.text);
                    if !row.subtitle.is_empty() {
                        entry.set_placeholder_text(Some(&row.subtitle));
                        entry.set_tooltip_text(Some(&row.subtitle));
                    }
                    entry.set_editable(row.editable);
                    entry.set_sensitive(row.sensitive);
                    entry.set_hexpand(true);
                    entry.set_width_chars(8);

                    let on_row_changed = self.on_config_row_changed.clone();
                    entry.connect_changed(move |e| {
                        if sync_flag.get() {
                            return;
                        }
                        let val = e.text().to_string();
                        if let Some(ref cb) = *on_row_changed.borrow() {
                            cb(slot_clone.clone(), row_idx, None, None, Some(val), None, None);
                        }
                    });

                    row_box.append(&entry);
                    self.rendered_live_widgets.borrow_mut().push(entry.upcast());
                }
                "HotkeyRow" => {
                    let hk_box = Box::new(Orientation::Horizontal, 6);
                    hk_box.set_hexpand(true);
                    hk_box.set_sensitive(row.sensitive);

                    let entry = Entry::new();
                    entry.set_text(&row.text);
                    if !row.subtitle.is_empty() {
                        entry.set_placeholder_text(Some(&row.subtitle));
                        entry.set_tooltip_text(Some(&row.subtitle));
                    }
                    entry.set_editable(row.editable);
                    entry.set_hexpand(true);
                    entry.set_width_chars(6);

                    let on_row_changed = self.on_config_row_changed.clone();
                    entry.connect_changed(move |e| {
                        if sync_flag.get() {
                            return;
                        }
                        let val = e.text().to_string();
                        if let Some(ref cb) = *on_row_changed.borrow() {
                            cb(slot_clone.clone(), row_idx, None, None, Some(val), None, None);
                        }
                    });

                    let capture_btn = Button::new();
                    capture_btn.add_css_class("hotkey-capture-btn");
                    capture_btn.set_valign(gtk::Align::Center);
                    capture_btn.set_focus_on_click(false);
                    attach_hotkey_capture(&entry, &capture_btn, is_inline);

                    hk_box.append(&entry);
                    hk_box.append(&capture_btn);
                    row_box.append(&hk_box);
                    self.rendered_live_widgets.borrow_mut().push(hk_box.upcast());
                }
                "PasswordRow" => {
                    let entry = gtk::PasswordEntry::new();
                    entry.set_text(&row.text);
                    entry.set_show_peek_icon(true);
                    entry.set_editable(row.editable);
                    entry.set_sensitive(row.sensitive);
                    entry.set_hexpand(true);
                    entry.set_width_chars(8);

                    let on_row_changed = self.on_config_row_changed.clone();
                    entry.connect_changed(move |e| {
                        if sync_flag.get() {
                            return;
                        }
                        let val = e.text().to_string();
                        if let Some(ref cb) = *on_row_changed.borrow() {
                            cb(slot_clone.clone(), row_idx, None, None, Some(val), None, None);
                        }
                    });

                    row_box.append(&entry);
                    self.rendered_live_widgets.borrow_mut().push(entry.upcast());
                }
                "SpinRow" => {
                    let step = if row.step > 0.0 { row.step } else { 1.0 };
                    let max_v = if row.max > row.min { row.max } else { row.min + 100.0 };
                    let spin = SpinButton::with_range(row.min, max_v, step);
                    spin.set_digits(row.digits);
                    spin.set_value(row.value);
                    spin.set_sensitive(row.sensitive);
                    spin.set_size_request(110, -1);
                    if is_inline && !row.subtitle.is_empty() {
                        spin.set_tooltip_text(Some(&row.subtitle));
                    }

                    let on_row_changed = self.on_config_row_changed.clone();
                    spin.connect_value_changed(move |s| {
                        if sync_flag.get() {
                            return;
                        }
                        let val = s.value();
                        if let Some(ref cb) = *on_row_changed.borrow() {
                            cb(slot_clone.clone(), row_idx, None, None, None, None, Some(val));
                        }
                    });

                    row_box.append(&spin);
                    self.rendered_live_widgets.borrow_mut().push(spin.upcast());
                }
                "ScaleRow" => {
                    let step = if row.step > 0.0 { row.step } else { 1.0 };
                    let max_v = if row.max > row.min { row.max } else { row.min + 100.0 };
                    let scale = gtk::Scale::with_range(Orientation::Horizontal, row.min, max_v, step);
                    scale.set_digits(row.digits as i32);
                    scale.set_draw_value(true);
                    scale.set_value_pos(gtk::PositionType::Right);
                    scale.set_value(row.value);
                    scale.set_sensitive(row.sensitive);
                    scale.set_hexpand(true);
                    scale.set_size_request(80, -1);
                    scale.set_valign(gtk::Align::Center);

                    let on_row_changed = self.on_config_row_changed.clone();
                    scale.connect_value_changed(move |s| {
                        if sync_flag.get() {
                            return;
                        }
                        let val = s.value();
                        if let Some(ref cb) = *on_row_changed.borrow() {
                            cb(slot_clone.clone(), row_idx, None, None, None, None, Some(val));
                        }
                    });

                    row_box.append(&scale);
                    self.rendered_live_widgets.borrow_mut().push(scale.upcast());
                }
                "ColorRow" => {
                    let bg_dialog = ColorDialog::builder().with_alpha(false).build();
                    let color_btn = ColorDialogButton::new(Some(bg_dialog));
                    color_btn.set_rgba(&hex_to_rgba(&row.color));
                    color_btn.set_valign(gtk::Align::Center);
                    color_btn.set_sensitive(row.sensitive);
                    if is_inline && !row.subtitle.is_empty() {
                        color_btn.set_tooltip_text(Some(&row.subtitle));
                    }

                    let on_row_changed = self.on_config_row_changed.clone();
                    color_btn.connect_rgba_notify(move |cb_btn| {
                        if sync_flag.get() {
                            return;
                        }
                        let rgba = cb_btn.rgba();
                        let hex = rgba_to_hex(&rgba);
                        if let Some(ref cb) = *on_row_changed.borrow() {
                            cb(slot_clone.clone(), row_idx, None, None, None, Some(hex), None);
                        }
                    });

                    row_box.append(&color_btn);
                    self.rendered_live_widgets.borrow_mut().push(color_btn.upcast());

                    if !is_inline {
                        subtitle_below = Some(make_row_subtitle_label(&row.subtitle));
                    }
                }
                "ButtonRow" => {
                    let btn = if !row.button_label.is_empty() {
                        Button::with_label(&row.button_label)
                    } else if !row.button_icon.is_empty() {
                        Button::from_icon_name(&row.button_icon)
                    } else {
                        Button::with_label("Refresh")
                    };
                    btn.set_valign(gtk::Align::Center);
                    btn.set_sensitive(row.sensitive);
                    if row.suggested {
                        btn.add_css_class("suggested-action");
                    } else {
                        btn.add_css_class("flat");
                    }
                    if is_inline && !row.subtitle.is_empty() {
                        btn.set_tooltip_text(Some(&row.subtitle));
                    }

                    let on_btn = self.on_config_button_clicked.clone();
                    btn.connect_clicked(move |_| {
                        if let Some(ref cb) = *on_btn.borrow() {
                            cb(slot_clone.clone(), row_idx);
                        }
                    });

                    row_box.append(&btn);
                    self.rendered_live_widgets.borrow_mut().push(btn.upcast());

                    if !is_inline {
                        subtitle_below = Some(make_row_subtitle_label(&row.subtitle));
                    }
                }
                "FontRow" => {
                    let font_picker = FontPickerButton::new("Select Font");
                    let init_spec = if row.text.trim().is_empty() {
                        "Cantarell Bold"
                    } else {
                        row.text.trim()
                    };
                    font_picker.set_font_spec(init_spec);
                    font_picker.set_sensitive(row.sensitive);
                    if is_inline && !row.subtitle.is_empty() {
                        font_picker.set_tooltip_text(Some(&row.subtitle));
                    }

                    let on_row_changed = self.on_config_row_changed.clone();
                    font_picker.connect_font_changed(move |val| {
                        if sync_flag.get() {
                            return;
                        }
                        if let Some(ref cb) = *on_row_changed.borrow() {
                            cb(slot_clone.clone(), row_idx, None, None, Some(val), None, None);
                        }
                    });

                    let btn_widget = font_picker.widget().clone();
                    row_box.append(&btn_widget);
                    self.rendered_font_pickers
                        .borrow_mut()
                        .insert(row.index, font_picker);
                    self.rendered_live_widgets
                        .borrow_mut()
                        .push(btn_widget.upcast());

                    if !is_inline {
                        subtitle_below = Some(make_row_subtitle_label(&row.subtitle));
                    }
                }
                "SegmentedRow" => {
                    let seg_box = Box::new(Orientation::Horizontal, 0);
                    seg_box.add_css_class("linked");
                    seg_box.set_sensitive(row.sensitive);
                    if is_inline && !row.subtitle.is_empty() {
                        seg_box.set_tooltip_text(Some(&row.subtitle));
                    }
                    let mut first_btn: Option<gtk::ToggleButton> = None;
                    for (opt_i, opt_label) in row.options.iter().enumerate() {
                        let tb = gtk::ToggleButton::with_label(opt_label);
                        if let Some(ref group_btn) = first_btn {
                            tb.set_group(Some(group_btn));
                        } else {
                            first_btn = Some(tb.clone());
                        }
                        tb.set_active(opt_i == row.selected);
                        let on_row_changed = self.on_config_row_changed.clone();
                        let s_cl = slot_clone.clone();
                        let sf = sync_flag.clone();
                        tb.connect_toggled(move |b| {
                            if sf.get() || !b.is_active() {
                                return;
                            }
                            if let Some(ref cb) = *on_row_changed.borrow() {
                                cb(s_cl.clone(), row_idx, Some(opt_i), None, None, None, None);
                            }
                        });
                        seg_box.append(&tb);
                    }
                    row_box.append(&seg_box);
                    self.rendered_live_widgets.borrow_mut().push(seg_box.upcast());

                    if !is_inline {
                        subtitle_below = Some(make_row_subtitle_label(&row.subtitle));
                    }
                }
                _ => {
                    let sub = Label::new(Some(&row.subtitle));
                    sub.add_css_class("dim-label");
                    sub.set_xalign(0.0);
                    sub.set_valign(gtk::Align::Center);
                    sub.set_wrap(true);
                    sub.set_wrap_mode(pango::WrapMode::WordChar);
                    sub.set_max_width_chars(36);
                    row_box.append(&sub);
                    self.rendered_live_widgets.borrow_mut().push(sub.upcast());
                }
            }

            if !is_inline {
                if let Some(sub_lbl) = subtitle_below {
                    let row_wrapper = Box::new(Orientation::Vertical, 3);
                    row_wrapper.append(&row_box);
                    row_wrapper.append(&sub_lbl);
                    self.dynamic_settings_box.append(&row_wrapper);
                } else {
                    self.dynamic_settings_box.append(&row_box);
                }
                last_host_box = Some(row_box);
            } else {
                // Hard cap: at most 1 inline companion per row
                last_host_box = None;
            }
        }

        *self.rendered_live_slot.borrow_mut() = Some(slot.to_string());
        *self.rendered_live_rows.borrow_mut() = visible_rows;
        self.is_live_syncing.set(false);
        self.dynamic_settings_box.set_visible(true);
    }

    pub fn set_native_host(&self, host: crate::native_sdk::NativePluginHost) {
        *self.native_host.borrow_mut() = Some(host);
    }

    pub fn set_active_device_key(&self, key: &str) {
        *self.active_device_key.borrow_mut() = key.to_string();
    }

    pub fn redraw_native_preview(&self, slot: &str) {
        let cur_slot = match *self.current_target.borrow() {
            InspectorTarget::Key(k) => format!("key_{k}"),
            InspectorTarget::Dial(d) => format!("dial_{d}"),
            InspectorTarget::Touchscreen => "touchscreen".to_string(),
        };
        if cur_slot == slot && self.preview_native_da.is_visible() {
            self.preview_native_da.queue_draw();
        }
    }

    /// Renders the interactive Multi-Action Step Sequence Editor inside `self.multi_action_box`.
    pub fn render_multi_action_editor(&self, slot: &str, act: &KeyAction) {
        use crate::native_sdk::MultiActionStep;

        while let Some(child) = self.multi_action_box.first_child() {
            self.multi_action_box.remove(&child);
        }

        let merged = act.merged_settings_json();
        let is_two_state = merged
            .get("mode")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .unwrap_or(0)
            == 1;

        let active_seq = if is_two_state {
            self.multi_active_seq.get().min(1)
        } else {
            0
        };
        let state_key = if active_seq == 1 {
            "steps_b".to_string()
        } else {
            "steps".to_string()
        };
        let icon_key = if active_seq == 1 {
            "icon_step_b".to_string()
        } else {
            "icon_step".to_string()
        };
        let active_icon_source: Option<String> = merged
            .get(&icon_key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        // Optional Sequence 1 / Sequence 2 switcher when in Two-State Toggle mode
        if is_two_state {
            let seq_row = Box::new(Orientation::Horizontal, 6);
            let seq_lbl = Label::new(Some("Sequence:"));
            seq_lbl.set_size_request(100, -1);
            seq_lbl.set_xalign(0.0);

            let btn_s1 = Button::with_label("State 1");
            let btn_s2 = Button::with_label("State 2");
            if active_seq == 0 {
                btn_s1.add_css_class("suggested-action");
                btn_s2.add_css_class("flat");
            } else {
                btn_s1.add_css_class("flat");
                btn_s2.add_css_class("suggested-action");
            }
            let seq_cell_1 = self.multi_active_seq.clone();
            let cb_1 = self.on_multi_steps_changed.clone();
            let slot_1 = slot.to_string();
            let steps_a_cur: Vec<MultiActionStep> = merged
                .get("steps")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let steps_b_cur: Vec<MultiActionStep> = merged
                .get("steps_b")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let sa_1 = steps_a_cur.clone();
            btn_s1.connect_clicked(move |_| {
                seq_cell_1.set(0);
                if let Some(ref cb) = *cb_1.borrow() {
                    cb(slot_1.clone(), "steps".to_string(), sa_1.clone(), true);
                }
            });
            let seq_cell_2 = self.multi_active_seq.clone();
            let cb_2 = self.on_multi_steps_changed.clone();
            let slot_2 = slot.to_string();
            let sb_2 = steps_b_cur.clone();
            btn_s2.connect_clicked(move |_| {
                seq_cell_2.set(1);
                if let Some(ref cb) = *cb_2.borrow() {
                    cb(slot_2.clone(), "steps_b".to_string(), sb_2.clone(), true);
                }
            });

            seq_row.append(&seq_lbl);
            seq_row.append(&btn_s1);
            seq_row.append(&btn_s2);
            self.multi_action_box.append(&seq_row);
        }

        let steps: Vec<MultiActionStep> = merged
            .get(&state_key)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let live_steps = Rc::new(RefCell::new(steps.clone()));

        // Inline rejection notice label (hidden unless user drops an unsupported/recursive action)
        let drop_status_lbl = Label::new(None);
        drop_status_lbl.add_css_class("dim-label");
        drop_status_lbl.set_xalign(0.0);
        drop_status_lbl.set_visible(false);

        let show_drop_notice = {
            let lbl_ref = drop_status_lbl.clone();
            Rc::new(move |msg: &str| {
                lbl_ref.set_text(msg);
                lbl_ref.set_visible(true);
                let lbl_hide = lbl_ref.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(2800), move || {
                    lbl_hide.set_visible(false);
                });
            })
        };

        // Shared drop payload processor: supports BOTH sidebar action drops & card drag-to-reorder!
        let handle_drop_payload = {
            let live_ref = live_steps.clone();
            let cb_ref = self.on_multi_steps_changed.clone();
            let slot_s = slot.to_string();
            let key_s = state_key.clone();
            let notice_fn = show_drop_notice.clone();
            Rc::new(move |payload: &str, insert_at: Option<usize>| -> bool {
                if let Some(rest) = payload.strip_prefix(MULTI_REORDER_PREFIX) {
                    if let Ok(from_idx) = rest.trim().parse::<usize>() {
                        let next = {
                            let mut st = live_ref.borrow_mut();
                            if from_idx >= st.len() {
                                return false;
                            }
                            let target_idx = insert_at
                                .unwrap_or_else(|| st.len().saturating_sub(1))
                                .min(st.len().saturating_sub(1));
                            if from_idx == target_idx {
                                return true;
                            }
                            let item = st.remove(from_idx);
                            let clamped = target_idx.min(st.len());
                            st.insert(clamped, item);
                            st.clone()
                        };
                        if let Some(ref cb) = *cb_ref.borrow() {
                            cb(slot_s.clone(), key_s.clone(), next, true);
                        }
                        return true;
                    }
                    return false;
                }

                if let Ok(sel) = serde_json::from_str::<crate::ui::sidebar::SelectedAction>(payload) {
                    if let Some(new_step) = selected_action_to_multi_step(&sel) {
                        let next = {
                            let mut st = live_ref.borrow_mut();
                            match insert_at {
                                Some(pos) if pos <= st.len() => st.insert(pos, new_step),
                                _ => st.push(new_step),
                            }
                            st.clone()
                        };
                        if let Some(ref cb) = *cb_ref.borrow() {
                            cb(slot_s.clone(), key_s.clone(), next, true);
                        }
                        return true;
                    } else {
                        notice_fn(&format!(
                            "\"{}\" cannot be added inside a Multi-Action.",
                            sel.action_name
                        ));
                        return false;
                    }
                }
                false
            })
        };

        // Helper creating an invisible fixed-size rail slot so all 5 right-side columns stay pixel-aligned
        let make_rail_spacer = || -> Box {
            let sp = Box::new(Orientation::Horizontal, 0);
            sp.set_size_request(28, 28);
            sp.set_can_target(false);
            sp
        };

        // Render ordered step cards (each supports drag-to-reorder, drop-to-insert, & fixed 5-column rail)
        for (idx, step) in steps.iter().enumerate() {
            let card = Box::new(Orientation::Horizontal, 6);
            card.add_css_class("multi-step-card");
            card.set_halign(gtk::Align::Fill);
            card.set_hexpand(true);

            // Drag handle for drag-to-reorder
            let drag_handle = gtk::Image::from_icon_name("list-drag-handle-symbolic");
            drag_handle.add_css_class("multi-step-drag-handle");
            drag_handle.set_pixel_size(14);
            drag_handle.set_valign(gtk::Align::Center);
            drag_handle.set_tooltip_text(Some("Drag to reorder step"));
            drag_handle.set_cursor_from_name(Some("grab"));

            let drag_src = gtk::DragSource::new();
            drag_src.set_actions(gtk::gdk::DragAction::MOVE);
            drag_src.connect_prepare(move |_src, _x, _y| {
                let payload = format!("{MULTI_REORDER_PREFIX}{idx}");
                Some(gtk::gdk::ContentProvider::for_value(&payload.to_value()))
            });
            card.add_controller(drag_src);

            // DropTarget on each step card: reorder step OR insert sidebar action right at `idx`
            let card_drop = gtk::DropTarget::new(
                String::static_type(),
                gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE,
            );
            {
                let c_enter = card.clone();
                card_drop.connect_enter(move |t, _x, _y| {
                    c_enter.add_css_class("drop-hover");
                    let offered = t.current_drop().map(|d| d.actions()).unwrap_or(gtk::gdk::DragAction::COPY);
                    if offered.contains(gtk::gdk::DragAction::MOVE) && !offered.contains(gtk::gdk::DragAction::COPY) {
                        gtk::gdk::DragAction::MOVE
                    } else {
                        gtk::gdk::DragAction::COPY
                    }
                });
                let c_leave = card.clone();
                card_drop.connect_leave(move |_t| {
                    c_leave.remove_css_class("drop-hover");
                });
                let c_drop = card.clone();
                let handler = handle_drop_payload.clone();
                card_drop.connect_drop(move |_t, val, _x, _y| {
                    c_drop.remove_css_class("drop-hover");
                    if let Ok(payload) = val.get::<String>() {
                        handler(&payload, Some(idx))
                    } else {
                        false
                    }
                });
            }
            card.add_controller(card_drop);

            let badge = Label::new(Some(&format!("{}", idx + 1)));
            badge.add_css_class("multi-step-badge");
            badge.set_valign(gtk::Align::Center);

            card.append(&drag_handle);
            card.append(&badge);

            // Uniform expanding middle content box so every row's right action rail aligns identically
            let content_box = Box::new(Orientation::Horizontal, 6);
            content_box.set_hexpand(true);
            content_box.set_halign(gtk::Align::Fill);
            content_box.set_valign(gtk::Align::Center);

            let mut use_icon_widget: Option<Button> = None;
            let mut cfg_btn_widget: Option<Button> = None;

            // Inline editor tailored to the step kind
            match step {
                MultiActionStep::Delay { ms } => {
                    let lbl = Label::new(Some("Delay (ms):"));
                    lbl.set_valign(gtk::Align::Center);
                    let spin = SpinButton::with_range(50.0, 60000.0, 50.0);
                    spin.set_value(*ms as f64);
                    spin.set_size_request(104, -1);
                    let live_c = live_steps.clone();
                    let cb = self.on_multi_steps_changed.clone();
                    let s_str = slot.to_string();
                    let k_str = state_key.clone();
                    spin.connect_value_changed(move |sp| {
                        let next = {
                            let mut st = live_c.borrow_mut();
                            if let Some(MultiActionStep::Delay { ms }) = st.get_mut(idx) {
                                *ms = sp.value().round().max(10.0) as u64;
                            }
                            st.clone()
                        };
                        if let Some(ref f) = *cb.borrow() {
                            f(s_str.clone(), k_str.clone(), next, false);
                        }
                    });
                    content_box.append(&lbl);
                    content_box.append(&spin);
                }
                MultiActionStep::RunCommand { command } => {
                    let entry = Entry::new();
                    entry.set_placeholder_text(Some("Shell command..."));
                    entry.set_text(command);
                    entry.set_size_request(120, -1);
                    entry.set_hexpand(true);
                    entry.set_halign(gtk::Align::Fill);
                    let live_c = live_steps.clone();
                    let cb = self.on_multi_steps_changed.clone();
                    let s_str = slot.to_string();
                    let k_str = state_key.clone();
                    entry.connect_changed(move |e| {
                        let next = {
                            let mut st = live_c.borrow_mut();
                            if let Some(MultiActionStep::RunCommand { command }) = st.get_mut(idx) {
                                *command = e.text().to_string();
                            }
                            st.clone()
                        };
                        if let Some(ref f) = *cb.borrow() {
                            f(s_str.clone(), k_str.clone(), next, false);
                        }
                    });
                    content_box.append(&entry);
                }
                MultiActionStep::Hotkey { keys } => {
                    let mode_btn = Button::with_label("Key");
                    mode_btn.add_css_class("flat");
                    mode_btn.set_tooltip_text(Some("Switch to Type Text"));
                    {
                        let live_c = live_steps.clone();
                        let cb = self.on_multi_steps_changed.clone();
                        let s_str = slot.to_string();
                        let k_str = state_key.clone();
                        mode_btn.connect_clicked(move |_| {
                            let next = {
                                let mut st = live_c.borrow_mut();
                                if let Some(slot_step) = st.get_mut(idx) {
                                    *slot_step = MultiActionStep::TypeText {
                                        text: String::new(),
                                        press_enter: true,
                                    };
                                }
                                st.clone()
                            };
                            if let Some(ref f) = *cb.borrow() {
                                f(s_str.clone(), k_str.clone(), next, true);
                            }
                        });
                    }
                    let entry = Entry::new();
                    entry.set_placeholder_text(Some("Ctrl+Shift+M or Numpad1"));
                    entry.set_text(keys);
                    entry.set_size_request(100, -1);
                    entry.set_hexpand(true);
                    let live_c = live_steps.clone();
                    let cb = self.on_multi_steps_changed.clone();
                    let s_str = slot.to_string();
                    let k_str = state_key.clone();
                    entry.connect_changed(move |e| {
                        let next = {
                            let mut st = live_c.borrow_mut();
                            if let Some(MultiActionStep::Hotkey { keys }) = st.get_mut(idx) {
                                *keys = e.text().to_string();
                            }
                            st.clone()
                        };
                        if let Some(ref f) = *cb.borrow() {
                            f(s_str.clone(), k_str.clone(), next, false);
                        }
                    });
                    let capture_btn = Button::new();
                    capture_btn.add_css_class("hotkey-capture-btn");
                    capture_btn.add_css_class("hotkey-capture-compact");
                    capture_btn.set_valign(gtk::Align::Center);
                    capture_btn.set_focus_on_click(false);
                    attach_hotkey_capture(&entry, &capture_btn, true);

                    content_box.append(&mode_btn);
                    content_box.append(&entry);
                    content_box.append(&capture_btn);
                }
                MultiActionStep::TypeText { text, .. } => {
                    let mode_btn = Button::with_label("Text");
                    mode_btn.add_css_class("flat");
                    mode_btn.set_tooltip_text(Some("Switch to Hotkey"));
                    {
                        let live_c = live_steps.clone();
                        let cb = self.on_multi_steps_changed.clone();
                        let s_str = slot.to_string();
                        let k_str = state_key.clone();
                        mode_btn.connect_clicked(move |_| {
                            let next = {
                                let mut st = live_c.borrow_mut();
                                if let Some(slot_step) = st.get_mut(idx) {
                                    *slot_step = MultiActionStep::Hotkey {
                                        keys: "Ctrl+Shift+M".into(),
                                    };
                                }
                                st.clone()
                            };
                            if let Some(ref f) = *cb.borrow() {
                                f(s_str.clone(), k_str.clone(), next, true);
                            }
                        });
                    }
                    let entry = Entry::new();
                    entry.set_placeholder_text(Some("Text snippet to type..."));
                    entry.set_text(text);
                    entry.set_size_request(100, -1);
                    entry.set_hexpand(true);
                    let live_c = live_steps.clone();
                    let cb = self.on_multi_steps_changed.clone();
                    let s_str = slot.to_string();
                    let k_str = state_key.clone();
                    entry.connect_changed(move |e| {
                        let next = {
                            let mut st = live_c.borrow_mut();
                            if let Some(MultiActionStep::TypeText { text, .. }) = st.get_mut(idx) {
                                *text = e.text().to_string();
                            }
                            st.clone()
                        };
                        if let Some(ref f) = *cb.borrow() {
                            f(s_str.clone(), k_str.clone(), next, false);
                        }
                    });
                    content_box.append(&mode_btn);
                    content_box.append(&entry);
                }
                MultiActionStep::LaunchApp { app_name, desktop_id } => {
                    let mode_btn = Button::with_label("App");
                    mode_btn.add_css_class("flat");
                    mode_btn.set_tooltip_text(Some("Switch to Website URL"));
                    {
                        let live_c = live_steps.clone();
                        let cb = self.on_multi_steps_changed.clone();
                        let s_str = slot.to_string();
                        let k_str = state_key.clone();
                        mode_btn.connect_clicked(move |_| {
                            let next = {
                                let mut st = live_c.borrow_mut();
                                if let Some(slot_step) = st.get_mut(idx) {
                                    *slot_step = MultiActionStep::OpenUrl {
                                        url: "https://".into(),
                                    };
                                }
                                st.clone()
                            };
                            if let Some(ref f) = *cb.borrow() {
                                f(s_str.clone(), k_str.clone(), next, true);
                            }
                        });
                    }
                    let btn_label = if !app_name.is_empty() {
                        app_name.clone()
                    } else if !desktop_id.is_empty() {
                        desktop_id.clone()
                    } else {
                        "Choose Application...".to_string()
                    };
                    let pick_btn = Button::with_label(&btn_label);
                    pick_btn.set_size_request(100, -1);
                    pick_btn.set_hexpand(true);
                    let apps_ref = self.installed_apps.clone();
                    let live_c = live_steps.clone();
                    let cb = self.on_multi_steps_changed.clone();
                    let s_str = slot.to_string();
                    let k_str = state_key.clone();
                    let anchor = self.container.clone();
                    pick_btn.connect_clicked(move |_| {
                        let apps = apps_ref.borrow().clone();
                        let live_inner = live_c.clone();
                        let cb_inner = cb.clone();
                        let s_inner = s_str.clone();
                        let k_inner = k_str.clone();
                        show_app_picker_dialog(&anchor, &apps, move |picked| {
                            let next = {
                                let mut st = live_inner.borrow_mut();
                                if let Some(MultiActionStep::LaunchApp { desktop_id, app_name }) =
                                    st.get_mut(idx)
                                {
                                    *desktop_id = picked.desktop_id.clone();
                                    *app_name = picked.name.clone();
                                }
                                st.clone()
                            };
                            if let Some(ref f) = *cb_inner.borrow() {
                                f(s_inner.clone(), k_inner.clone(), next, true);
                            }
                        });
                    });
                    content_box.append(&mode_btn);
                    content_box.append(&pick_btn);

                    // "Use Action Icon" toggle for Launch App steps
                    let source_id = if desktop_id.is_empty() {
                        None
                    } else {
                        Some(format!("app:{desktop_id}"))
                    };
                    let is_active_icon =
                        source_id.is_some() && active_icon_source.as_deref() == source_id.as_deref();
                    let icon_btn = Button::from_icon_name("image-x-generic-symbolic");
                    icon_btn.add_css_class("flat");
                    icon_btn.add_css_class("multi-rail-btn");
                    icon_btn.set_valign(gtk::Align::Center);
                    icon_btn.set_sensitive(source_id.is_some());
                    if is_active_icon {
                        icon_btn.add_css_class("multi-icon-active");
                        card.add_css_class("icon-source-active");
                        icon_btn.set_tooltip_text(Some(
                            "Using this app's icon — click to restore default Multi-Action icon",
                        ));
                    } else if source_id.is_some() {
                        icon_btn.set_tooltip_text(Some("Use this app's icon on the Multi-Action key"));
                    } else {
                        icon_btn.set_tooltip_text(Some("Choose an application first to use its icon"));
                    }
                    if let Some(src_id) = source_id {
                        let cb_ico = self.on_multi_icon_toggled.clone();
                        let s_str = slot.to_string();
                        let ik_str = icon_key.clone();
                        icon_btn.connect_clicked(move |_| {
                            let next_src = if is_active_icon {
                                None
                            } else {
                                Some(src_id.clone())
                            };
                            if let Some(ref f) = *cb_ico.borrow() {
                                f(s_str.clone(), ik_str.clone(), next_src);
                            }
                        });
                    }
                    use_icon_widget = Some(icon_btn);
                }
                MultiActionStep::OpenUrl { url } => {
                    let mode_btn = Button::with_label("URL");
                    mode_btn.add_css_class("flat");
                    mode_btn.set_tooltip_text(Some("Switch to Launch Application"));
                    {
                        let live_c = live_steps.clone();
                        let cb = self.on_multi_steps_changed.clone();
                        let s_str = slot.to_string();
                        let k_str = state_key.clone();
                        mode_btn.connect_clicked(move |_| {
                            let next = {
                                let mut st = live_c.borrow_mut();
                                if let Some(slot_step) = st.get_mut(idx) {
                                    *slot_step = MultiActionStep::LaunchApp {
                                        desktop_id: String::new(),
                                        app_name: String::new(),
                                    };
                                }
                                st.clone()
                            };
                            if let Some(ref f) = *cb.borrow() {
                                f(s_str.clone(), k_str.clone(), next, true);
                            }
                        });
                    }
                    let entry = Entry::new();
                    entry.set_placeholder_text(Some("https://..."));
                    entry.set_text(url);
                    entry.set_size_request(100, -1);
                    entry.set_hexpand(true);
                    let live_c = live_steps.clone();
                    let cb = self.on_multi_steps_changed.clone();
                    let s_str = slot.to_string();
                    let k_str = state_key.clone();
                    entry.connect_changed(move |e| {
                        let next = {
                            let mut st = live_c.borrow_mut();
                            if let Some(MultiActionStep::OpenUrl { url }) = st.get_mut(idx) {
                                *url = e.text().to_string();
                            }
                            st.clone()
                        };
                        if let Some(ref f) = *cb.borrow() {
                            f(s_str.clone(), k_str.clone(), next, false);
                        }
                    });
                    content_box.append(&mode_btn);
                    content_box.append(&entry);
                }
                MultiActionStep::Media { action } => {
                    let opts = ["play_pause", "play", "pause", "next", "previous", "stop"];
                    let labels = ["Play / Pause", "Play", "Pause", "Next Track", "Previous Track", "Stop"];
                    let dd = DropDown::new(Some(StringList::new(&labels)), Option::<gtk::Expression>::None);
                    dd.set_size_request(120, -1);
                    dd.set_hexpand(true);
                    dd.set_halign(gtk::Align::Fill);
                    if let Some(pos) = opts.iter().position(|o| *o == action.as_str()) {
                        dd.set_selected(pos as u32);
                    }
                    let live_c = live_steps.clone();
                    let cb = self.on_multi_steps_changed.clone();
                    let s_str = slot.to_string();
                    let k_str = state_key.clone();
                    dd.connect_selected_notify(move |d| {
                        let sel = d.selected() as usize;
                        if let Some(&val) = opts.get(sel) {
                            let next = {
                                let mut st = live_c.borrow_mut();
                                if let Some(MultiActionStep::Media { action }) = st.get_mut(idx) {
                                    *action = val.to_string();
                                }
                                st.clone()
                            };
                            if let Some(ref f) = *cb.borrow() {
                                f(s_str.clone(), k_str.clone(), next, false);
                            }
                        }
                    });
                    content_box.append(&dd);
                }
                MultiActionStep::PlaySound {
                    file_path,
                    volume,
                    ..
                } => {
                    let btn_label = std::path::Path::new(file_path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| "Choose Audio...".to_string());
                    let pick_btn = Button::with_label(&btn_label);
                    pick_btn.set_size_request(100, -1);
                    pick_btn.set_hexpand(true);
                    pick_btn.set_tooltip_text(Some(if file_path.is_empty() {
                        "Choose WAV, FLAC, MP3, or M4A audio file"
                    } else {
                        file_path.as_str()
                    }));
                    {
                        let live_c = live_steps.clone();
                        let cb = self.on_multi_steps_changed.clone();
                        let s_str = slot.to_string();
                        let k_str = state_key.clone();
                        let anchor = self.container.clone();
                        pick_btn.connect_clicked(move |_| {
                            let audio_filter = gtk::FileFilter::new();
                            audio_filter.set_name(Some("Audio Files (WAV, FLAC, MP3, M4A)"));
                            for pat in [
                                "*.wav", "*.WAV", "*.flac", "*.FLAC", "*.mp3", "*.MP3", "*.m4a",
                                "*.M4A",
                            ] {
                                audio_filter.add_pattern(pat);
                            }
                            let all_filter = gtk::FileFilter::new();
                            all_filter.set_name(Some("All Files"));
                            all_filter.add_pattern("*");
                            let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
                            filters.append(&audio_filter);
                            filters.append(&all_filter);
                            let dialog = gtk::FileDialog::builder()
                                .title("Choose Audio File")
                                .filters(&filters)
                                .default_filter(&audio_filter)
                                .modal(true)
                                .build();
                            let win = anchor
                                .root()
                                .and_then(|r| r.downcast::<gtk::Window>().ok());
                            let live_inner = live_c.clone();
                            let cb_inner = cb.clone();
                            let s_inner = s_str.clone();
                            let k_inner = k_str.clone();
                            dialog.open(win.as_ref(), gtk::gio::Cancellable::NONE, move |res| {
                                if let Ok(file) = res {
                                    if let Some(path) = file.path() {
                                        let p_str = path.to_string_lossy().to_string();
                                        let next = {
                                            let mut st = live_inner.borrow_mut();
                                            if let Some(MultiActionStep::PlaySound {
                                                file_path,
                                                ..
                                            }) = st.get_mut(idx)
                                            {
                                                *file_path = p_str;
                                            }
                                            st.clone()
                                        };
                                        if let Some(ref f) = *cb_inner.borrow() {
                                            f(s_inner.clone(), k_inner.clone(), next, true);
                                        }
                                    }
                                }
                            });
                        });
                    }
                    let vol_spin = SpinButton::with_range(0.0, 100.0, 5.0);
                    vol_spin.set_value(*volume as f64);
                    vol_spin.set_size_request(76, -1);
                    vol_spin.set_tooltip_text(Some("Sound volume (%)"));
                    {
                        let live_c = live_steps.clone();
                        let cb = self.on_multi_steps_changed.clone();
                        let s_str = slot.to_string();
                        let k_str = state_key.clone();
                        vol_spin.connect_value_changed(move |sp| {
                            let next = {
                                let mut st = live_c.borrow_mut();
                                if let Some(MultiActionStep::PlaySound { volume, .. }) =
                                    st.get_mut(idx)
                                {
                                    *volume = (sp.value().round() as i32).clamp(0, 100) as u8;
                                }
                                st.clone()
                            };
                            if let Some(ref f) = *cb.borrow() {
                                f(s_str.clone(), k_str.clone(), next, false);
                            }
                        });
                    }
                    content_box.append(&pick_btn);
                    content_box.append(&vol_spin);
                }
                MultiActionStep::SwitchPage { target } => {
                    let mode_btn = Button::with_label("Page");
                    mode_btn.add_css_class("flat");
                    mode_btn.set_tooltip_text(Some("Switch to Set Brightness"));
                    {
                        let live_c = live_steps.clone();
                        let cb = self.on_multi_steps_changed.clone();
                        let s_str = slot.to_string();
                        let k_str = state_key.clone();
                        mode_btn.connect_clicked(move |_| {
                            let next = {
                                let mut st = live_c.borrow_mut();
                                if let Some(slot_step) = st.get_mut(idx) {
                                    *slot_step = MultiActionStep::Brightness { percent: 80 };
                                }
                                st.clone()
                            };
                            if let Some(ref f) = *cb.borrow() {
                                f(s_str.clone(), k_str.clone(), next, true);
                            }
                        });
                    }
                    let active_dkey = self.active_device_key.borrow().clone();
                    let created_pages: Vec<String> = self
                        .native_host
                        .borrow()
                        .as_ref()
                        .map(|h| h.page_names_for(&active_dkey))
                        .unwrap_or_else(|| vec!["Page 1".to_string()]);
                    let mut opts: Vec<String> = vec!["next".to_string(), "prev".to_string()];
                    let mut labels: Vec<String> =
                        vec!["Next Page".to_string(), "Previous Page".to_string()];
                    for (pi, pname) in created_pages.iter().enumerate() {
                        opts.push(format!("{}", pi + 1));
                        labels.push(pname.clone());
                    }
                    let label_refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                    let dd = DropDown::new(
                        Some(StringList::new(&label_refs)),
                        Option::<gtk::Expression>::None,
                    );
                    dd.set_size_request(100, -1);
                    dd.set_hexpand(true);
                    if let Some(pos) = opts.iter().position(|o| o == target) {
                        dd.set_selected(pos as u32);
                    } else if target.parse::<usize>().is_ok() && opts.len() > 2 {
                        dd.set_selected((opts.len() - 1) as u32);
                    }
                    let live_c = live_steps.clone();
                    let cb = self.on_multi_steps_changed.clone();
                    let s_str = slot.to_string();
                    let k_str = state_key.clone();
                    dd.connect_selected_notify(move |d| {
                        let sel = d.selected() as usize;
                        if let Some(val) = opts.get(sel) {
                            let next = {
                                let mut st = live_c.borrow_mut();
                                if let Some(MultiActionStep::SwitchPage { target }) = st.get_mut(idx) {
                                    *target = val.clone();
                                }
                                st.clone()
                            };
                            if let Some(ref f) = *cb.borrow() {
                                f(s_str.clone(), k_str.clone(), next, false);
                            }
                        }
                    });
                    content_box.append(&mode_btn);
                    content_box.append(&dd);
                }
                MultiActionStep::Brightness { percent } => {
                    let mode_btn = Button::with_label("Bright");
                    mode_btn.add_css_class("flat");
                    mode_btn.set_tooltip_text(Some("Switch to Switch Page"));
                    {
                        let live_c = live_steps.clone();
                        let cb = self.on_multi_steps_changed.clone();
                        let s_str = slot.to_string();
                        let k_str = state_key.clone();
                        mode_btn.connect_clicked(move |_| {
                            let next = {
                                let mut st = live_c.borrow_mut();
                                if let Some(slot_step) = st.get_mut(idx) {
                                    *slot_step = MultiActionStep::SwitchPage {
                                        target: "next".into(),
                                    };
                                }
                                st.clone()
                            };
                            if let Some(ref f) = *cb.borrow() {
                                f(s_str.clone(), k_str.clone(), next, true);
                            }
                        });
                    }
                    let spin = SpinButton::with_range(0.0, 100.0, 5.0);
                    spin.set_value(*percent as f64);
                    spin.set_size_request(96, -1);
                    let pct_lbl = Label::new(Some("%"));
                    pct_lbl.set_valign(gtk::Align::Center);
                    let live_c = live_steps.clone();
                    let cb = self.on_multi_steps_changed.clone();
                    let s_str = slot.to_string();
                    let k_str = state_key.clone();
                    spin.connect_value_changed(move |sp| {
                        let next = {
                            let mut st = live_c.borrow_mut();
                            if let Some(MultiActionStep::Brightness { percent }) = st.get_mut(idx) {
                                *percent = sp.value().round().clamp(0.0, 100.0) as u8;
                            }
                            st.clone()
                        };
                        if let Some(ref f) = *cb.borrow() {
                            f(s_str.clone(), k_str.clone(), next, false);
                        }
                    });
                    content_box.append(&mode_btn);
                    content_box.append(&spin);
                    content_box.append(&pct_lbl);
                }
                MultiActionStep::TriggerKey { key_index } => {
                    let lbl = Label::new(Some("Trigger Key #:"));
                    lbl.set_valign(gtk::Align::Center);
                    let spin = SpinButton::with_range(1.0, 36.0, 1.0);
                    spin.set_value((*key_index + 1) as f64);
                    spin.set_size_request(96, -1);
                    let live_c = live_steps.clone();
                    let cb = self.on_multi_steps_changed.clone();
                    let s_str = slot.to_string();
                    let k_str = state_key.clone();
                    spin.connect_value_changed(move |sp| {
                        let next = {
                            let mut st = live_c.borrow_mut();
                            if let Some(MultiActionStep::TriggerKey { key_index }) = st.get_mut(idx) {
                                *key_index = (sp.value().round() as usize).saturating_sub(1);
                            }
                            st.clone()
                        };
                        if let Some(ref f) = *cb.borrow() {
                            f(s_str.clone(), k_str.clone(), next, false);
                        }
                    });
                    content_box.append(&lbl);
                    content_box.append(&spin);
                }
                MultiActionStep::PluginAction {
                    step_id,
                    plugin_id,
                    plugin_name,
                    action_id,
                    action_name,
                    icon_name,
                    settings,
                } => {
                    let is_active_icon = !step_id.is_empty()
                        && active_icon_source.as_deref() == Some(step_id.as_str());

                    let ico = if !icon_name.is_empty() && std::path::Path::new(icon_name).is_file() {
                        gtk::Image::from_file(icon_name)
                    } else if !icon_name.is_empty() {
                        gtk::Image::from_icon_name(icon_name)
                    } else {
                        gtk::Image::from_icon_name("application-x-addon-symbolic")
                    };
                    ico.set_pixel_size(18);
                    ico.set_valign(gtk::Align::Center);
                    content_box.append(&ico);

                    let info_col = Box::new(Orientation::Vertical, 1);
                    info_col.set_valign(gtk::Align::Center);
                    info_col.set_size_request(100, -1);
                    info_col.set_hexpand(true);

                    let display_act = if !action_name.is_empty() {
                        action_name.as_str()
                    } else {
                        action_id.as_str()
                    };
                    let title_lbl = Label::new(Some(display_act));
                    title_lbl.add_css_class("multi-step-plugin-title");
                    title_lbl.set_xalign(0.0);
                    title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);

                    let base_plugin_lbl = if plugin_name.is_empty() {
                        plugin_id.as_str()
                    } else {
                        plugin_name.as_str()
                    };
                    let sub_text = if is_active_icon {
                        format!("{base_plugin_lbl} · Using live key icon")
                    } else if action_id == "ballista.clock" && settings.is_empty() {
                        format!("{base_plugin_lbl} · Live clock display")
                    } else if settings.is_empty() {
                        base_plugin_lbl.to_string()
                    } else {
                        format!("{base_plugin_lbl} · Configured")
                    };
                    let sub_lbl = Label::new(Some(&sub_text));
                    sub_lbl.add_css_class("multi-step-plugin-sub");
                    if is_active_icon {
                        sub_lbl.add_css_class("multi-step-icon-sub");
                    }
                    sub_lbl.set_xalign(0.0);
                    sub_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);

                    info_col.append(&title_lbl);
                    info_col.append(&sub_lbl);
                    content_box.append(&info_col);

                    // "Use Action Icon" toggle button (mirrors live static/animated/GIF plugin icon!)
                    let icon_btn = Button::from_icon_name("image-x-generic-symbolic");
                    icon_btn.add_css_class("flat");
                    icon_btn.add_css_class("multi-rail-btn");
                    icon_btn.set_valign(gtk::Align::Center);
                    if is_active_icon {
                        icon_btn.add_css_class("multi-icon-active");
                        card.add_css_class("icon-source-active");
                        icon_btn.set_tooltip_text(Some(
                            "Using this action's live icon — click to restore default Multi-Action icon",
                        ));
                    } else {
                        icon_btn.set_tooltip_text(Some(
                            "Use this action's live icon (including animations) on the Multi-Action key",
                        ));
                    }
                    {
                        let cb_ico = self.on_multi_icon_toggled.clone();
                        let s_str = slot.to_string();
                        let ik_str = icon_key.clone();
                        let sid = step_id.clone();
                        icon_btn.connect_clicked(move |_| {
                            let next_src = if is_active_icon {
                                None
                            } else {
                                Some(sid.clone())
                            };
                            if let Some(ref f) = *cb_ico.borrow() {
                                f(s_str.clone(), ik_str.clone(), next_src);
                            }
                        });
                    }
                    use_icon_widget = Some(icon_btn);

                    let cfg_btn = Button::from_icon_name("preferences-system-symbolic");
                    cfg_btn.add_css_class("flat");
                    cfg_btn.add_css_class("multi-rail-btn");
                    cfg_btn.set_valign(gtk::Align::Center);
                    cfg_btn.set_tooltip_text(Some("Configure this action's settings"));
                    {
                        let cfg_cb = self.on_configure_multi_step.clone();
                        let live_c = live_steps.clone();
                        let s_str = slot.to_string();
                        let sid = step_id.clone();
                        let pid = plugin_id.clone();
                        let pname = plugin_name.clone();
                        let aid = action_id.clone();
                        let aname = display_act.to_string();
                        cfg_btn.connect_clicked(move |_| {
                            let cur_settings = live_c
                                .borrow()
                                .get(idx)
                                .and_then(|st| match st {
                                    MultiActionStep::PluginAction { settings, .. } => Some(settings.clone()),
                                    _ => None,
                                })
                                .unwrap_or_default();
                            if let Some(ref f) = *cfg_cb.borrow() {
                                f(MultiStepConfigureReq {
                                    parent_slot: s_str.clone(),
                                    step_id: sid.clone(),
                                    plugin_id: pid.clone(),
                                    plugin_name: pname.clone(),
                                    action_id: aid.clone(),
                                    action_name: aname.clone(),
                                    settings: cur_settings,
                                });
                            }
                        });
                    }
                    cfg_btn_widget = Some(cfg_btn);
                }
            }

            // Fixed 5-column right-aligned action rail: [ Use Icon ] [ Settings ⚙ ] [ ↑ ] [ ↓ ] [ 🗑 ]
            let actions_rail = Box::new(Orientation::Horizontal, 2);
            actions_rail.set_halign(gtk::Align::End);
            actions_rail.set_valign(gtk::Align::Center);

            if let Some(ib) = use_icon_widget {
                actions_rail.append(&ib);
            } else {
                actions_rail.append(&make_rail_spacer());
            }
            if let Some(cb_btn) = cfg_btn_widget {
                actions_rail.append(&cb_btn);
            } else {
                actions_rail.append(&make_rail_spacer());
            }

            // Reorder Up / Down & Remove buttons
            let up_btn = Button::from_icon_name("go-up-symbolic");
            up_btn.add_css_class("flat");
            up_btn.add_css_class("multi-rail-btn");
            up_btn.set_valign(gtk::Align::Center);
            up_btn.set_sensitive(idx > 0);
            up_btn.set_tooltip_text(Some("Move step up"));
            {
                let live_c = live_steps.clone();
                let cb = self.on_multi_steps_changed.clone();
                let s_str = slot.to_string();
                let k_str = state_key.clone();
                up_btn.connect_clicked(move |_| {
                    let next = {
                        let mut st = live_c.borrow_mut();
                        if idx > 0 && idx < st.len() {
                            st.swap(idx - 1, idx);
                            Some(st.clone())
                        } else {
                            None
                        }
                    };
                    if let Some(next) = next {
                        if let Some(ref f) = *cb.borrow() {
                            f(s_str.clone(), k_str.clone(), next, true);
                        }
                    }
                });
            }

            let down_btn = Button::from_icon_name("go-down-symbolic");
            down_btn.add_css_class("flat");
            down_btn.add_css_class("multi-rail-btn");
            down_btn.set_valign(gtk::Align::Center);
            down_btn.set_sensitive(idx + 1 < steps.len());
            down_btn.set_tooltip_text(Some("Move step down"));
            {
                let live_c = live_steps.clone();
                let cb = self.on_multi_steps_changed.clone();
                let s_str = slot.to_string();
                let k_str = state_key.clone();
                down_btn.connect_clicked(move |_| {
                    let next = {
                        let mut st = live_c.borrow_mut();
                        if idx + 1 < st.len() {
                            st.swap(idx, idx + 1);
                            Some(st.clone())
                        } else {
                            None
                        }
                    };
                    if let Some(next) = next {
                        if let Some(ref f) = *cb.borrow() {
                            f(s_str.clone(), k_str.clone(), next, true);
                        }
                    }
                });
            }

            let del_btn = Button::from_icon_name("user-trash-symbolic");
            del_btn.add_css_class("flat");
            del_btn.add_css_class("multi-rail-btn");
            del_btn.add_css_class("destructive-action");
            del_btn.set_valign(gtk::Align::Center);
            del_btn.set_tooltip_text(Some("Remove step"));
            {
                let live_c = live_steps.clone();
                let cb = self.on_multi_steps_changed.clone();
                let s_str = slot.to_string();
                let k_str = state_key.clone();
                del_btn.connect_clicked(move |_| {
                    let next = {
                        let mut st = live_c.borrow_mut();
                        if idx < st.len() {
                            st.remove(idx);
                        }
                        st.clone()
                    };
                    if let Some(ref f) = *cb.borrow() {
                        f(s_str.clone(), k_str.clone(), next, true);
                    }
                });
            }

            actions_rail.append(&up_btn);
            actions_rail.append(&down_btn);
            actions_rail.append(&del_btn);

            card.append(&content_box);
            card.append(&actions_rail);
            self.multi_action_box.append(&card);
        }

        // Dashed Sidebar Drop Zone (+ compact Delay button for timed pauses between sidebar actions)
        let drop_row = Box::new(Orientation::Horizontal, 8);
        drop_row.set_halign(gtk::Align::Fill);
        drop_row.set_hexpand(true);

        let drop_zone = Box::new(Orientation::Horizontal, 8);
        drop_zone.add_css_class("multi-drop-zone");
        drop_zone.set_halign(gtk::Align::Fill);
        drop_zone.set_hexpand(true);

        let drop_ico = gtk::Image::from_icon_name("list-add-symbolic");
        drop_ico.add_css_class("dim-label");
        drop_ico.set_pixel_size(15);
        drop_ico.set_valign(gtk::Align::Center);

        let drop_text = if steps.is_empty() {
            "Drag & drop actions from the sidebar here"
        } else {
            "Drop another sidebar action here (drag cards to reorder)"
        };
        let drop_lbl = Label::new(Some(drop_text));
        drop_lbl.add_css_class("multi-drop-zone-label");
        drop_lbl.set_halign(gtk::Align::Center);
        drop_lbl.set_wrap(true);

        let dz_inner = Box::new(Orientation::Horizontal, 8);
        dz_inner.set_halign(gtk::Align::Center);
        dz_inner.set_hexpand(true);
        dz_inner.append(&drop_ico);
        dz_inner.append(&drop_lbl);
        drop_zone.append(&dz_inner);

        let dz_drop = gtk::DropTarget::new(
            String::static_type(),
            gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE,
        );
        {
            let dz_enter = drop_zone.clone();
            dz_drop.connect_enter(move |t, _x, _y| {
                dz_enter.add_css_class("drop-hover");
                let offered = t.current_drop().map(|d| d.actions()).unwrap_or(gtk::gdk::DragAction::COPY);
                if offered.contains(gtk::gdk::DragAction::MOVE) && !offered.contains(gtk::gdk::DragAction::COPY) {
                    gtk::gdk::DragAction::MOVE
                } else {
                    gtk::gdk::DragAction::COPY
                }
            });
            let dz_leave = drop_zone.clone();
            dz_drop.connect_leave(move |_t| {
                dz_leave.remove_css_class("drop-hover");
            });
            let dz_done = drop_zone.clone();
            let handler = handle_drop_payload.clone();
            dz_drop.connect_drop(move |_t, val, _x, _y| {
                dz_done.remove_css_class("drop-hover");
                if let Ok(payload) = val.get::<String>() {
                    handler(&payload, None)
                } else {
                    false
                }
            });
        }
        drop_zone.add_controller(dz_drop);

        let delay_btn = Button::with_label("+ Delay");
        delay_btn.add_css_class("flat");
        delay_btn.set_valign(gtk::Align::Center);
        delay_btn.set_tooltip_text(Some("Insert a timed pause between sidebar actions"));
        {
            let live_ref = live_steps.clone();
            let cb_ref = self.on_multi_steps_changed.clone();
            let slot_s = slot.to_string();
            let key_s = state_key.clone();
            delay_btn.connect_clicked(move |_| {
                let next = {
                    let mut st = live_ref.borrow_mut();
                    st.push(MultiActionStep::Delay { ms: 500 });
                    st.clone()
                };
                if let Some(ref cb) = *cb_ref.borrow() {
                    cb(slot_s.clone(), key_s.clone(), next, true);
                }
            });
        }

        drop_row.append(&drop_zone);
        drop_row.append(&delay_btn);
        self.multi_action_box.append(&drop_row);
        self.multi_action_box.append(&drop_status_lbl);
    }

    pub fn mark_assigned(&self) {
        self.has_assigned_action.set(true);
        self.delete_button.set_sensitive(true);
        let target = *self.current_target.borrow();
        match target {
            InspectorTarget::Key(k) => {
                if self.title_label.text().starts_with("Empty Key Slot") {
                    self.title_label.set_text(&format!("Stream Deck Key {}", k + 1));
                }
            }
            _ => {}
        }
    }
}

/// Midnight-themed Visual Application Picker Dialog showing each desktop application's real icon + name
/// with instant search filtering — zero typing commands required!
pub fn show_app_picker_dialog<F: Fn(InstalledApp) + 'static>(
    parent: &impl IsA<gtk::Widget>,
    apps: &[InstalledApp],
    on_picked: F,
) {
    let dialog = adw::Dialog::builder()
        .title("Choose Application")
        .content_width(440)
        .content_height(520)
        .build();

    let root = Box::new(Orientation::Vertical, 12);
    root.add_css_class("app-picker-root");

    let header_row = Box::new(Orientation::Horizontal, 8);
    let heading = Label::new(Some("Choose Application"));
    heading.add_css_class("title-3");
    heading.set_xalign(0.0);
    heading.set_hexpand(true);

    let close_btn = Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("flat");
    close_btn.add_css_class("circular");
    let dlg_close = dialog.clone();
    close_btn.connect_clicked(move |_| {
        dlg_close.close();
    });
    header_row.append(&heading);
    header_row.append(&close_btn);
    root.append(&header_row);

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search installed applications..."));
    search.add_css_class("store-search-entry");
    root.append(&search);

    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .build();

    let list_box = Box::new(Orientation::Vertical, 4);
    let on_picked_rc = Rc::new(on_picked);
    let mut row_entries: Vec<(Button, String)> = Vec::new();
    let mut deferred_icons: Vec<(gtk::Image, String)> = Vec::new();

    for app in apps {
        let row_btn = Button::new();
        row_btn.add_css_class("flat");
        row_btn.add_css_class("app-picker-row");

        let inner = Box::new(Orientation::Horizontal, 12);
        inner.set_halign(gtk::Align::Fill);

        // Render icon immediately via theme name (zero blocking disk scan/decode on open);
        // queue non-trivial icon paths for progressive idle resolution below.
        let icon_img = if !app.icon.is_empty() && !app.icon.contains('/') {
            let img = gtk::Image::from_icon_name(&app.icon);
            img.set_pixel_size(32);
            img
        } else {
            let img = gtk::Image::from_icon_name("application-x-executable-symbolic");
            img.set_pixel_size(32);
            img
        };
        if !app.icon.is_empty() {
            deferred_icons.push((icon_img.clone(), app.icon.clone()));
        }

        let text_col = Box::new(Orientation::Vertical, 2);
        text_col.set_valign(gtk::Align::Center);
        text_col.set_hexpand(true);

        let name_lbl = Label::new(Some(&app.name));
        name_lbl.set_xalign(0.0);
        name_lbl.add_css_class("heading");
        name_lbl.set_ellipsize(pango::EllipsizeMode::End);

        let id_lbl = Label::new(Some(app.desktop_id.trim_end_matches(".desktop")));
        id_lbl.set_xalign(0.0);
        id_lbl.add_css_class("dim-label");
        id_lbl.set_ellipsize(pango::EllipsizeMode::End);

        text_col.append(&name_lbl);
        text_col.append(&id_lbl);
        inner.append(&icon_img);
        inner.append(&text_col);

        if !app.source.is_empty() {
            let src_badge = Label::new(Some(&app.source.to_uppercase()));
            src_badge.add_css_class("cap-badge");
            match app.source.as_str() {
                "Flatpak" => src_badge.add_css_class("cap-badge-dial"),
                "Snap" | "AppImage" => src_badge.add_css_class("cap-badge-both"),
                _ => src_badge.add_css_class("cap-badge-key"),
            }
            src_badge.set_valign(gtk::Align::Center);
            inner.append(&src_badge);
        }

        row_btn.set_child(Some(&inner));

        let app_clone = app.clone();
        let cb = on_picked_rc.clone();
        let dlg_pick = dialog.clone();
        row_btn.connect_clicked(move |_| {
            cb(app_clone.clone());
            dlg_pick.close();
        });

        list_box.append(&row_btn);
        let search_key = format!(
            "{} {} {}",
            app.name.to_lowercase(),
            app.desktop_id.to_lowercase(),
            app.source.to_lowercase()
        );
        row_entries.push((row_btn, search_key));
    }

    if apps.is_empty() {
        let empty = Label::new(Some("Scanning desktop applications... try again in a moment."));
        empty.add_css_class("dim-label");
        empty.set_margin_top(24);
        list_box.append(&empty);
    } else if !deferred_icons.is_empty() {
        // Progressively resolve custom/Flatpak/Snap/AppImage file icons across idle ticks
        // (keeps dialog presentation instantaneous even with 300+ apps installed)
        let queue = Rc::new(RefCell::new(deferred_icons.into_iter()));
        let dlg_weak = dialog.downgrade();
        glib::idle_add_local(move || {
            if dlg_weak.upgrade().is_none() {
                return glib::ControlFlow::Break;
            }
            let mut it = queue.borrow_mut();
            for _ in 0..12 {
                let Some((img, icon_name)) = it.next() else {
                    return glib::ControlFlow::Break;
                };
                if let Some(ip) = super::canvas::resolve_icon_path(&icon_name, 48) {
                    img.set_from_file(Some(&ip));
                } else if std::path::Path::new(&icon_name).exists() {
                    img.set_from_file(Some(&icon_name));
                }
            }
            glib::ControlFlow::Continue
        });
    }

    let entries_rc = Rc::new(row_entries);
    search.connect_search_changed(move |se| {
        let q = se.text().trim().to_lowercase();
        for (btn, key) in entries_rc.iter() {
            btn.set_visible(q.is_empty() || key.contains(&q));
        }
    });

    scrolled.set_child(Some(&list_box));
    root.append(&scrolled);
    dialog.set_child(Some(&root));
    dialog.present(Some(parent));
    search.grab_focus();
}

pub fn get_action_description(action_id: &str, action_name: &str, plugin_name: &str) -> String {
    let lower_id = action_id.to_lowercase();
    let lower_name = action_name.to_lowercase();

    // DiscordSC Actions
    if lower_id.contains("callmixer") || lower_name.contains("call mixer") {
        "Controls Discord voice call volume and channel audio".into()
    } else if lower_id.contains("deafen") || lower_name.contains("deafen") {
        "Toggles deafen state on Discord".into()
    } else if lower_id.contains("mute") || lower_name.contains("mute") {
        "Toggles microphone mute state on Discord".into()
    } else if lower_id.contains("inputmode") || lower_name.contains("input mode") {
        "Switches between Voice Activity and Push-to-Talk".into()
    } else if lower_id.contains("pushtotalk") || lower_name.contains("push to talk") {
        "Transmits voice while active or held".into()
    } else if lower_id.contains("notification") || lower_name.contains("notification") {
        "Toggles Discord audio and desktop notifications".into()
    } else if lower_id.contains("serverstatus") || lower_name.contains("server status") {
        "Displays real-time status of connected Discord server".into()
    } else if lower_id == "ballista.soundboard" {
        "Plays local audio clips (WAV, FLAC, MP3, M4A) with fade, volume, and output routing".into()
    } else if lower_id.contains("soundboard") || lower_name.contains("soundboard") {
        "Plays selected sound from your Discord soundboard".into()
    } else if lower_id.contains("textchannel") || lower_name.contains("text channel") {
        "Navigates directly to assigned text channel".into()
    } else if lower_id.contains("voicechannel") || lower_name.contains("voice channel") {
        "Connects to assigned voice room or channel".into()
    // Govee Actions
    } else if lower_id.contains("power") || lower_name.contains("power") {
        "Toggles device power on or off".into()
    } else if lower_id.contains("brightness") || lower_name.contains("brightness") {
        "Adjusts lighting brightness level".into()
    } else if lower_id.contains("color") || lower_name.contains("color") {
        "Sets lighting color or ambiance".into()
    } else if lower_id.contains("scene") || lower_name.contains("scene") {
        "Activates selected lighting scene".into()
    // OBS Actions
    } else if lower_id.contains("record") || lower_name.contains("record") {
        "Starts or stops OBS recording".into()
    } else if lower_id.contains("stream") || lower_name.contains("stream") {
        "Starts or stops live broadcasting".into()
    // App Launcher Actions
    } else if lower_id.contains("applauncher") || lower_name.contains("launch app") {
        "Launches the configured application".into()
    // System Actions
    } else if lower_id.contains("hotkey") {
        "Sends keyboard shortcut combination".into()
    } else if lower_id.contains("url") {
        "Opens web URL in default browser".into()
    } else if lower_id.contains("terminal") {
        "Executes custom shell command".into()
    } else {
        format!("Action provided by {plugin_name}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LabelSlotIndicator {
    Empty,
    Active,
    Hidden,
}

fn describe_label_slot_indicator(
    pos_name: &str,
    slot: &crate::models::ResolvedLabelSlot,
) -> (LabelSlotIndicator, String) {
    let trimmed = slot.text.trim();
    if trimmed.is_empty() {
        (
            LabelSlotIndicator::Empty,
            format!("{pos_name} label: empty — click to set an independent label (Top, Center, and Bottom can all be used at once)"),
        )
    } else {
        let preview = trimmed
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        if slot.visible {
            (
                LabelSlotIndicator::Active,
                format!("{pos_name} label: \"{preview}\" (shown) — click to edit independently"),
            )
        } else {
            (
                LabelSlotIndicator::Hidden,
                format!("{pos_name} label: \"{preview}\" (hidden) — click to edit or reveal"),
            )
        }
    }
}

#[cfg(test)]
mod label_indicator_tests {
    use super::*;
    use crate::models::{KeyAppearance, TextVerticalAlign};

    #[test]
    fn label_slot_indicators_distinguish_empty_active_and_hidden_simultaneous_slots() {
        let mut app = KeyAppearance::default();
        app.set_slot_text(TextVerticalAlign::Top, "Living Room".into(), true);
        app.set_slot_text(TextVerticalAlign::Bottom, "ON".into(), true);
        app.set_slot_visible_by_user(TextVerticalAlign::Bottom, false);

        let (top_st, top_tip) =
            describe_label_slot_indicator("Top", &app.resolved_slot(TextVerticalAlign::Top));
        let (cen_st, cen_tip) =
            describe_label_slot_indicator("Center", &app.resolved_slot(TextVerticalAlign::Center));
        let (bot_st, bot_tip) =
            describe_label_slot_indicator("Bottom", &app.resolved_slot(TextVerticalAlign::Bottom));

        assert_eq!(top_st, LabelSlotIndicator::Active);
        assert!(top_tip.contains("\"Living Room\" (shown)"));

        assert_eq!(cen_st, LabelSlotIndicator::Empty);
        assert!(cen_tip.contains("Top, Center, and Bottom"));

        assert_eq!(bot_st, LabelSlotIndicator::Hidden);
        assert!(bot_tip.contains("\"ON\" (hidden)"));
    }
}
