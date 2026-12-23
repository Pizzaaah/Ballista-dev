pub mod calendar;
pub mod clock;
pub mod deck_control;
pub mod folder;
pub mod hotkey;
pub mod key_lights;
pub mod launcher;
pub mod media;
pub mod multi_action;
pub mod run_command;
pub mod soundboard;
pub mod system_metrics;
pub mod timer_dial;
pub mod volume;

use crate::native_sdk::{
    ActionDescriptor, BallistaAction, BallistaPlugin, TargetCaps, BALLISTA_CORE_PLUGIN_ID,
    BALLISTA_CORE_PLUGIN_NAME,
};

/// Ballista's official native Rust built-in plugin suite (`com.ballista.core`).
/// Serves as both the first-party exclusive action catalog ("Ballista") and the reference
/// implementation of Ballista's Native Rust Plugin SDK (`src/native_sdk/`).
pub struct BallistaCorePlugin;

impl BallistaCorePlugin {
    pub fn new() -> Self {
        Self
    }
}

impl BallistaPlugin for BallistaCorePlugin {
    fn id(&self) -> &'static str {
        BALLISTA_CORE_PLUGIN_ID
    }

    fn name(&self) -> &'static str {
        BALLISTA_CORE_PLUGIN_NAME
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn actions(&self) -> Vec<ActionDescriptor> {
        vec![
            ActionDescriptor {
                id: "ballista.system_metrics".into(),
                name: "System Metrics".into(),
                description: "Live CPU, RAM, temperature, disk, GPU, or system uptime readout as a percentage, sparkline graph, or gauge.".into(),
                icon_name: "utilities-system-monitor-symbolic".into(),
                caps: TargetCaps::KEYS_AND_DIALS,
                default_title: String::new(),
                title_editable: TargetCaps::NONE,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.run_command".into(),
                name: "Run Command".into(),
                description: "Execute a shell or terminal command with optional live stdout feedback.".into(),
                icon_name: "utilities-terminal-symbolic".into(),
                caps: TargetCaps::KEYS_ONLY,
                default_title: "Command".into(),
                title_editable: TargetCaps::KEYS_ONLY,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.clock".into(),
                name: "Clock".into(),
                description: "Crisp native Digital or Analog clock with 12/24h, date, and timezone support.".into(),
                icon_name: "preferences-system-time-symbolic".into(),
                caps: TargetCaps::KEYS_AND_DIALS,
                default_title: String::new(),
                title_editable: TargetCaps::NONE,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.calendar".into(),
                name: "Calendar".into(),
                description: "Today's date and color-coded agenda from Desktop Online Accounts (GNOME/EDS, KDE Akonadi) or ICS feeds with paged keys and vertical-scrolling dials.".into(),
                icon_name: "x-office-calendar-symbolic".into(),
                caps: TargetCaps::KEYS_AND_DIALS,
                default_title: String::new(),
                title_editable: TargetCaps::NONE,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.media".into(),
                name: "Media".into(),
                description: "Native MPRIS2 media control (Play/Pause, Next, Previous, Stop, and Track Info with album art).".into(),
                icon_name: "audio-x-generic-symbolic".into(),
                caps: TargetCaps::KEYS_AND_DIALS,
                default_title: String::new(),
                title_editable: TargetCaps::NONE,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.volume".into(),
                name: "Volume Control".into(),
                description: "Native PipeWire output, input, and application volume with DX Radial & Slider dials, live VU meter, dual-device switching, mute keys, and exclusive 1×2 vertical key sliders.".into(),
                icon_name: "audio-volume-high-symbolic".into(),
                caps: TargetCaps::KEYS_AND_DIALS,
                default_title: String::new(),
                title_editable: TargetCaps::NONE,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.soundboard".into(),
                name: "Soundboard".into(),
                description: "Play audio clips (WAV, FLAC, MP3, M4A) with Play/Stop, Overlap, Restart, Loop, and Stop All modes, 1–5s Fade In/Out, per-clip Volume, and PipeWire Output routing.".into(),
                icon_name: "ballista-soundboard-symbolic".into(),
                caps: TargetCaps::KEYS_AND_DIALS,
                default_title: "Soundboard".into(),
                title_editable: TargetCaps::KEYS_ONLY,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.folder".into(),
                name: "Folder".into(),
                description: "Group actions into nested folders with an automatic Back key.".into(),
                icon_name: "folder-symbolic".into(),
                caps: TargetCaps::KEYS_ONLY,
                default_title: "Folder".into(),
                title_editable: TargetCaps::KEYS_ONLY,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.multi_action".into(),
                name: "Multi-Action".into(),
                description: "Run an ordered sequence of actions and delays with one press (supports 2-state toggle).".into(),
                icon_name: "view-list-symbolic".into(),
                caps: TargetCaps::KEYS_ONLY,
                default_title: "Multi-Action".into(),
                title_editable: TargetCaps::KEYS_ONLY,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.hotkey".into(),
                name: "Hotkey & Text".into(),
                description: "Send keyboard shortcuts or type text on keys, or bind 3 rotary jog shortcuts (CCW / Press / CW) on dials.".into(),
                icon_name: "input-keyboard-symbolic".into(),
                caps: TargetCaps::KEYS_AND_DIALS,
                default_title: "Hotkey".into(),
                title_editable: TargetCaps::KEYS_AND_DIALS,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.launcher".into(),
                name: "Launcher".into(),
                description: "Launch an installed desktop application (visual icon picker), website URL, or file/folder.".into(),
                icon_name: "view-app-grid-symbolic".into(),
                caps: TargetCaps::KEYS_ONLY,
                default_title: "Launcher".into(),
                title_editable: TargetCaps::KEYS_ONLY,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.deck_control".into(),
                name: "Deck Control".into(),
                description: "Switch pages, change profiles, adjust hardware brightness, or sleep/wake your deck.".into(),
                icon_name: "ballista-tray-symbolic".into(),
                caps: TargetCaps::KEYS_AND_DIALS,
                default_title: "Next Page".into(),
                title_editable: TargetCaps::KEYS_ONLY,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.timer_dial".into(),
                name: "Timer & Pomodoro".into(),
                description: "Dial-exclusive countdown timer & Pomodoro widget: rotate to set duration, press to start/pause, tap to reset.".into(),
                icon_name: "alarm-symbolic".into(),
                caps: TargetCaps::DIALS_ONLY,
                default_title: String::new(),
                title_editable: TargetCaps::NONE,
                show_in_sidebar: true,
            },
            ActionDescriptor {
                id: "ballista.key_lights".into(),
                name: "Key Lights".into(),
                description: "Control one or multiple Elgato Key Lights by IP: toggle power, set/adjust brightness, color temperature, and presets on keys or dials.".into(),
                icon_name: "display-brightness-symbolic".into(),
                caps: TargetCaps::KEYS_AND_DIALS,
                default_title: "Key Light".into(),
                title_editable: TargetCaps::KEYS_ONLY,
                show_in_sidebar: true,
            },
            // Internal folder navigation Back action (auto-placed on Key 0 inside folders)
            ActionDescriptor {
                id: "ballista.folder_back".into(),
                name: "Back".into(),
                description: "Return to parent page or folder.".into(),
                icon_name: "go-previous-symbolic".into(),
                caps: TargetCaps::KEYS_ONLY,
                default_title: "Back".into(),
                title_editable: TargetCaps::KEYS_ONLY,
                show_in_sidebar: false,
            },
        ]
    }

    fn create_action(&self, action_id: &str) -> Option<Box<dyn BallistaAction>> {
        match action_id {
            "ballista.system_metrics" => Some(Box::new(system_metrics::SystemMetricsAction::new())),
            "ballista.run_command" => Some(Box::new(run_command::RunCommandAction::new())),
            "ballista.clock" => Some(Box::new(clock::ClockAction::new())),
            "ballista.calendar" => Some(Box::new(calendar::CalendarAction::new())),
            "ballista.media" => Some(Box::new(media::MediaAction::new())),
            "ballista.volume" => Some(Box::new(volume::VolumeControlAction::new())),
            "ballista.soundboard" => Some(Box::new(soundboard::SoundboardAction::new())),
            "ballista.folder" => Some(Box::new(folder::FolderAction::new())),
            "ballista.folder_back" => Some(Box::new(folder::FolderBackAction::new())),
            "ballista.multi_action" => Some(Box::new(multi_action::MultiActionRunner::new())),
            "ballista.hotkey" => Some(Box::new(hotkey::HotkeyAction::new())),
            "ballista.launcher" => Some(Box::new(launcher::LauncherAction::new())),
            "ballista.deck_control" => Some(Box::new(deck_control::DeckControlAction::new())),
            "ballista.timer_dial" => Some(Box::new(timer_dial::TimerDialAction::new())),
            "ballista.key_lights" => Some(Box::new(key_lights::KeyLightsAction::new())),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{DeviceKind, Profile};
    use crate::native_sdk::{ActionContext, ConfigContext, NativePluginHost, SlotSurface};
    use std::collections::HashMap;

    #[test]
    fn ballista_core_registers_all_14_visible_actions_with_strict_surface_caps() {
        let plugin = BallistaCorePlugin::new();
        let descs = plugin.actions();
        let visible: Vec<&ActionDescriptor> = descs.iter().filter(|d| d.show_in_sidebar).collect();
        assert_eq!(visible.len(), 14);

        let cap_of = |id: &str| {
            descs
                .iter()
                .find(|d| d.id == id)
                .unwrap_or_else(|| panic!("Missing action {id}"))
                .caps
        };

        // Dual-Surface Showcase Actions (Keys + Dials)
        assert_eq!(cap_of("ballista.media"), TargetCaps::KEYS_AND_DIALS);
        assert_eq!(cap_of("ballista.volume"), TargetCaps::KEYS_AND_DIALS);
        assert_eq!(cap_of("ballista.soundboard"), TargetCaps::KEYS_AND_DIALS);
        assert_eq!(cap_of("ballista.system_metrics"), TargetCaps::KEYS_AND_DIALS);
        assert_eq!(cap_of("ballista.clock"), TargetCaps::KEYS_AND_DIALS);
        assert_eq!(cap_of("ballista.calendar"), TargetCaps::KEYS_AND_DIALS);
        assert_eq!(cap_of("ballista.deck_control"), TargetCaps::KEYS_AND_DIALS);
        assert_eq!(cap_of("ballista.hotkey"), TargetCaps::KEYS_AND_DIALS);
        assert_eq!(cap_of("ballista.key_lights"), TargetCaps::KEYS_AND_DIALS);

        // Strict Key-Only Actions
        assert_eq!(cap_of("ballista.folder"), TargetCaps::KEYS_ONLY);
        assert_eq!(cap_of("ballista.launcher"), TargetCaps::KEYS_ONLY);
        assert_eq!(cap_of("ballista.run_command"), TargetCaps::KEYS_ONLY);
        assert_eq!(cap_of("ballista.multi_action"), TargetCaps::KEYS_ONLY);

        // Strict Dial-Only Action
        assert_eq!(cap_of("ballista.timer_dial"), TargetCaps::DIALS_ONLY);
        assert!(!cap_of("ballista.timer_dial").supports(SlotSurface::Key));
        assert!(cap_of("ballista.timer_dial").supports(SlotSurface::Dial));

        // Hidden internal Back action is also registered and instantiable
        assert!(descs
            .iter()
            .any(|d| d.id == "ballista.folder_back" && !d.show_in_sidebar));
        for d in &descs {
            assert!(
                plugin.create_action(&d.id).is_some(),
                "Action {} failed to instantiate",
                d.id
            );
        }
    }

    #[test]
    fn all_native_actions_render_cairo_and_build_config_rows_on_both_surfaces() {
        let host = NativePluginHost::new();
        host.register_plugin(Box::new(BallistaCorePlugin::new()));
        let plugin = BallistaCorePlugin::new();

        let key_surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 120, 120).unwrap();
        let key_cr = cairo::Context::new(&key_surface).unwrap();
        let dial_surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 100).unwrap();
        let dial_cr = cairo::Context::new(&dial_surface).unwrap();

        let empty_settings: HashMap<String, serde_json::Value> = HashMap::new();
        let profile_names = vec!["Default".to_string()];

        let key_cfg = ConfigContext {
            slot: "key_0",
            surface: SlotSurface::Key,
            settings: &empty_settings,
            available_profiles: &profile_names,
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 3,
            current_brightness: 80,
            device_key: "",
            available_decks: &[],
        };
        let dial_cfg = ConfigContext {
            slot: "dial_0",
            surface: SlotSurface::Dial,
            settings: &empty_settings,
            available_profiles: &profile_names,
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 3,
            current_brightness: 80,
            device_key: "",
            available_decks: &[],
        };

        for d in plugin.actions() {
            let act = plugin.create_action(&d.id).unwrap();
            if d.caps.keys {
                let _rows = act.config_rows(&key_cfg);
                let _drew = act.render_visual_for_surface(&key_cr, 120.0, 120.0, SlotSurface::Key);
            }
            if d.caps.dials {
                let _rows = act.config_rows(&dial_cfg);
                let drew =
                    act.render_visual_for_surface(&dial_cr, 200.0, 100.0, SlotSurface::Dial);
                assert!(drew, "Dial-capable action {} must paint a 200x100 card", d.id);
            }
        }
    }

    #[test]
    fn timer_dial_rotates_starts_ticks_and_resets_cleanly() {
        let mut timer = timer_dial::TimerDialAction::new();
        let mut settings = HashMap::new();
        let profiles = vec!["Default".to_string()];

        {
            let mut ctx = ActionContext::new("dial_0", &mut settings, &profiles, "Default", 0, 1, 80);
            timer.on_load(&mut ctx);
            assert!(timer.tick_interval().is_none()); // idle initially

            // Rotate +2 minutes (default 5m -> 7m = 420s)
            timer.on_dial_rotate(&mut ctx, 2);
            assert_eq!(ctx.get_f64("target_secs", 0.0) as u32, 420);

            // Press to start -> 1Hz tick activates
            timer.on_dial_press(&mut ctx);
            assert!(timer.tick_interval().is_some());

            // Tick once
            timer.on_tick(&mut ctx);

            // Tap left third of touchscreen -> resets back to idle
            timer.on_touch_tap(&mut ctx, 0.12, 0.5);
            assert!(timer.tick_interval().is_none());
        }
    }

    #[test]
    fn nested_folders_auto_populate_back_key_and_preserve_backwards_compat() {
        let mut prof = Profile::new_for_device("Test", DeviceKind::StreamDeckPlus);
        assert!(prof.folder_stack.is_empty());

        prof.enter_folder("folder_1", "Streaming");
        assert_eq!(prof.folder_stack.len(), 1);
        let page = prof.current_page().expect("folder page must exist");
        let back = page.keys.get(&0).expect("Key 0 must auto-populate Back");
        assert_eq!(back.plugin_id, BALLISTA_CORE_PLUGIN_ID);
        assert_eq!(back.action_id, "ballista.folder_back");

        // Nested subfolder
        prof.enter_folder("folder_2", "OBS");
        assert_eq!(prof.folder_stack.len(), 2);
        assert!(prof.exit_folder());
        assert_eq!(prof.folder_stack.len(), 1);
        assert!(prof.exit_folder());
        assert!(prof.folder_stack.is_empty());
        assert!(!prof.exit_folder());

        // Serde round-trip persists folders cleanly while skipping transient folder_stack
        let json = serde_json::to_string(&prof).unwrap();
        let restored: Profile = serde_json::from_str(&json).unwrap();
        assert!(restored.folders.contains_key("folder_1"));
        assert!(restored.folders.contains_key("folder_2"));
        assert!(restored.folder_stack.is_empty());
    }

    #[test]
    fn app_scanner_includes_flatpak_snap_and_user_desktop_dirs() {
        let dirs = crate::core::PluginManager::desktop_application_dirs();
        let strs: Vec<String> = dirs
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        assert!(strs.iter().any(|s| s == "/var/lib/flatpak/exports/share/applications"));
        assert!(strs.iter().any(|s| s == "/var/lib/snapd/desktop/applications"));
        assert!(strs.iter().any(|s| s.ends_with(".local/share/flatpak/exports/share/applications")));
        assert!(strs.iter().any(|s| s.ends_with(".local/share/applications")));
        assert!(strs.iter().any(|s| s == "/usr/share/applications"));
    }

    #[test]
    fn deck_control_brightness_increments_and_tray_icon() {
        use crate::native_sdk::{BrightnessOp, ConfigChange, HostCommand};

        let plugin = BallistaCorePlugin::new();
        let desc = plugin
            .actions()
            .into_iter()
            .find(|d| d.id == "ballista.deck_control")
            .expect("ballista.deck_control descriptor");
        assert_eq!(desc.icon_name, "ballista-tray-symbolic");

        // 1. Key surface: default ±10%, then 2% and 5% increments
        let mut key_act = deck_control::DeckControlAction::new();
        let mut key_settings = HashMap::new();
        let profiles = vec!["Default".to_string()];

        {
            let mut ctx = ActionContext::new("key_0", &mut key_settings, &profiles, "Default", 0, 1, 80);
            key_act.on_load(&mut ctx);
            // Switch to Brightness (mode 4) -> Increase (brightness_op 1)
            key_act.on_config_changed(&mut ctx, 0, ConfigChange { selected: Some(4), ..Default::default() });
            key_act.on_config_changed(&mut ctx, 4, ConfigChange { selected: Some(1), ..Default::default() });
            ctx.commands.clear();

            // Backwards-compatible default = +10%
            key_act.on_key_down(&mut ctx);
            assert!(ctx
                .commands
                .drain(..)
                .any(|c| matches!(c, HostCommand::SetBrightness(BrightnessOp::Delta(10)))));

            // Select 2% (index 0 in KEY_BRIGHTNESS_STEPS)
            key_act.on_config_changed(&mut ctx, 6, ConfigChange { selected: Some(0), ..Default::default() });
            ctx.commands.clear();
            key_act.on_key_down(&mut ctx);
            assert!(ctx
                .commands
                .drain(..)
                .any(|c| matches!(c, HostCommand::SetBrightness(BrightnessOp::Delta(2)))));

            // Switch to Decrease (brightness_op 2) with 5% (index 1)
            key_act.on_config_changed(&mut ctx, 4, ConfigChange { selected: Some(2), ..Default::default() });
            key_act.on_config_changed(&mut ctx, 6, ConfigChange { selected: Some(1), ..Default::default() });
            ctx.commands.clear();
            key_act.on_key_down(&mut ctx);
            assert!(ctx
                .commands
                .drain(..)
                .any(|c| matches!(c, HostCommand::SetBrightness(BrightnessOp::Delta(-5)))));
        }

        // Verify key config rows show Brightness Step with 2% and 5% options
        let key_cfg = ConfigContext {
            slot: "key_0",
            surface: SlotSurface::Key,
            settings: &key_settings,
            available_profiles: &profiles,
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 1,
            current_brightness: 80,
            device_key: "",
            available_decks: &[],
        };
        let key_rows = key_act.config_rows(&key_cfg);
        assert!(key_rows[6].visible);
        assert_eq!(key_rows[6].title, "Brightness Step");
        assert!(key_rows[6].options.contains(&"2%".to_string()));
        assert!(key_rows[6].options.contains(&"5%".to_string()));
        assert_eq!(key_rows[6].selected, 1);

        // 2. Dial surface: default ±5%, then 2% increment
        let mut dial_act = deck_control::DeckControlAction::new();
        let mut dial_settings = HashMap::new();
        {
            let mut ctx = ActionContext::new("dial_0", &mut dial_settings, &profiles, "Default", 0, 1, 80);
            dial_act.on_load(&mut ctx);
            ctx.commands.clear();
            dial_act.on_dial_rotate(&mut ctx, 1);
            assert!(ctx
                .commands
                .drain(..)
                .any(|c| matches!(c, HostCommand::SetBrightness(BrightnessOp::Delta(5)))));

            // Select 2% (index 1 in DIAL_BRIGHTNESS_STEPS)
            dial_act.on_config_changed(&mut ctx, 1, ConfigChange { selected: Some(1), ..Default::default() });
            ctx.commands.clear();
            dial_act.on_dial_rotate(&mut ctx, -1);
            assert!(ctx
                .commands
                .drain(..)
                .any(|c| matches!(c, HostCommand::SetBrightness(BrightnessOp::Delta(-2)))));
        }

        let dial_cfg = ConfigContext {
            slot: "dial_0",
            surface: SlotSurface::Dial,
            settings: &dial_settings,
            available_profiles: &profiles,
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 1,
            current_brightness: 80,
            device_key: "",
            available_decks: &[],
        };
        let dial_rows = dial_act.config_rows(&dial_cfg);
        assert!(dial_rows[1].visible);
        assert_eq!(dial_rows[1].title, "Brightness Step");
        assert_eq!(dial_rows[1].selected, 1);
        let dial_controls = dial_rows
            .iter()
            .find(|r| r.title == "Dial Controls")
            .expect("Dial Controls info row");
        assert!(dial_controls.subtitle.contains("±2%"));
    }

    #[test]
    fn multi_action_sidebar_drop_mapping_and_plugin_step_roundtrip() {
        use crate::native_sdk::MultiActionStep;
        use crate::ui::inspector::selected_action_to_multi_step;
        use crate::ui::sidebar::SelectedAction;

        // Built-in action drop -> mapped to native MultiActionStep
        let run_cmd = SelectedAction {
            plugin_id: BALLISTA_CORE_PLUGIN_ID.into(),
            plugin_name: "Ballista".into(),
            action_id: "ballista.run_command".into(),
            action_name: "Run Command".into(),
            icon_name: "utilities-terminal-symbolic".into(),
            caps: TargetCaps::KEYS_ONLY,
        };
        assert!(matches!(
            selected_action_to_multi_step(&run_cmd),
            Some(MultiActionStep::RunCommand { .. })
        ));

        // Recursive Multi-Action or dial-only Timer -> cleanly rejected
        let recursive = SelectedAction {
            plugin_id: BALLISTA_CORE_PLUGIN_ID.into(),
            plugin_name: "Ballista".into(),
            action_id: "ballista.multi_action".into(),
            action_name: "Multi-Action".into(),
            icon_name: "view-list-symbolic".into(),
            caps: TargetCaps::KEYS_ONLY,
        };
        assert!(selected_action_to_multi_step(&recursive).is_none());

        let dial_only = SelectedAction {
            plugin_id: "com_oparada_BallistaOBS".into(),
            plugin_name: "OBS Studio".into(),
            action_id: "com_oparada_BallistaOBS::VolumeDial".into(),
            action_name: "Audio Volume".into(),
            icon_name: "audio-volume-high-symbolic".into(),
            caps: TargetCaps::DIALS_ONLY,
        };
        assert!(selected_action_to_multi_step(&dial_only).is_none());

        // External / native plugin action -> PluginAction with unique step_id & virtual slot
        let obs_scene = SelectedAction {
            plugin_id: "com_oparada_BallistaOBS".into(),
            plugin_name: "OBS Studio".into(),
            action_id: "com_oparada_BallistaOBS::SceneSwitch".into(),
            action_name: "Scene Switch".into(),
            icon_name: "video-display-symbolic".into(),
            caps: TargetCaps::KEYS_ONLY,
        };
        let step = selected_action_to_multi_step(&obs_scene).expect("OBS action should convert");
        let MultiActionStep::PluginAction {
            ref step_id,
            ref plugin_id,
            ref action_id,
            ..
        } = step
        else {
            panic!("expected PluginAction step");
        };
        assert!(!step_id.is_empty());
        assert_eq!(plugin_id, "com_oparada_BallistaOBS");
        assert_eq!(action_id, "com_oparada_BallistaOBS::SceneSwitch");

        let vslot = MultiActionStep::virtual_bridge_slot("DECK1", "key_2", step_id);
        assert!(vslot.starts_with("DECK1::ma_key_2_"));
        assert!(MultiActionStep::is_virtual_multi_slot(
            vslot.split_once("::").unwrap().1
        ));
        assert!(!MultiActionStep::is_virtual_multi_slot("key_2"));

        // Serde JSON roundtrip preserves PluginAction cleanly
        let json = serde_json::to_string(&step).unwrap();
        let restored: MultiActionStep = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, step);
        assert_eq!(restored.summary(), "OBS Studio: Scene Switch");
    }

    #[test]
    fn clock_inside_multi_action_supports_settings_and_live_icon_mirroring() {
        use crate::models::{KeyAction, Page};
        use crate::native_sdk::{ConfigChange, HostCommand, MultiActionStep};
        use crate::ui::inspector::selected_action_to_multi_step;
        use crate::ui::sidebar::SelectedAction;
        use std::collections::HashMap;

        // 1. Sidebar drop converts Clock into a native PluginAction step
        let clock_sel = SelectedAction {
            plugin_id: BALLISTA_CORE_PLUGIN_ID.into(),
            plugin_name: "Ballista".into(),
            action_id: "ballista.clock".into(),
            action_name: "Clock".into(),
            icon_name: "preferences-system-time-symbolic".into(),
            caps: TargetCaps::KEYS_AND_DIALS,
        };
        let clock_step =
            selected_action_to_multi_step(&clock_sel).expect("Clock should be allowed in Multi-Action");
        let step_id = match &clock_step {
            MultiActionStep::PluginAction {
                step_id,
                plugin_id,
                action_id,
                ..
            } => {
                assert_eq!(plugin_id, BALLISTA_CORE_PLUGIN_ID);
                assert_eq!(action_id, "ballista.clock");
                assert!(!step_id.is_empty());
                step_id.clone()
            }
            other => panic!("expected PluginAction for Clock, got {other:?}"),
        };

        // Virtual slot surface unwrapping
        let vbase = MultiActionStep::virtual_multi_base_slot("key_0", &step_id);
        assert_eq!(SlotSurface::from_slot(&vbase), SlotSurface::Key);
        assert_eq!(
            SlotSurface::from_slot(&MultiActionStep::virtual_multi_base_slot("dial_2", &step_id)),
            SlotSurface::Dial
        );

        // 2. Mount Multi-Action with Clock + Return Home step onto a Page
        let host = NativePluginHost::new();
        host.register_plugin(Box::new(BallistaCorePlugin::new()));

        let mut act = KeyAction::new(
            BALLISTA_CORE_PLUGIN_ID,
            "Ballista",
            "ballista.multi_action",
            "Multi-Action",
        );
        let steps = vec![
            clock_step,
            MultiActionStep::SwitchPage {
                target: "1".into(),
            },
        ];
        act.raw_settings
            .insert("steps".into(), serde_json::to_value(&steps).unwrap());

        let mut page = Page::new(1);
        page.keys.insert(0, act);
        let _ = host.sync_page("DECK1", &page);

        // Virtual Clock slot is automatically mounted alongside parent Multi-Action
        assert!(host.has_slot("DECK1", "key_0"));
        assert!(host.has_slot("DECK1", &vbase));

        // 3. Full Clock settings are exposed and mutable on the virtual slot
        let rows = host
            .config_rows("DECK1", &vbase)
            .expect("Clock virtual slot should expose config rows");
        assert!(rows.iter().any(|r| r.title == "Clock Style"));
        assert!(rows.iter().any(|r| r.title == "24-Hour Format"));
        assert!(rows.iter().any(|r| r.title == "Show Seconds"));
        assert!(rows.iter().any(|r| r.title == "Accent Color"));

        let (cmds, updated) = host.on_config_changed(
            "DECK1",
            &vbase,
            0, // Clock Style -> Analog (1)
            ConfigChange {
                selected: Some(1),
                ..Default::default()
            },
        );
        assert!(cmds.iter().any(|c| matches!(c, HostCommand::DirtyVisual)));
        assert!(cmds.iter().any(|c| matches!(c, HostCommand::RefreshConfigRows)));
        assert_eq!(
            updated.as_ref().and_then(|m| m.get("style")).and_then(|v| v.as_u64()),
            Some(1)
        );

        // 4. Enabling "Use Action Icon" delegates parent key Cairo rendering to the live Clock!
        let render_pixels = |h: &NativePluginHost| -> Vec<u8> {
            let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 96, 96).unwrap();
            {
                let cr = cairo::Context::new(&surf).unwrap();
                assert!(h.render_slot_visual("DECK1", "key_0", &cr, 96.0, 96.0));
            }
            surf.flush();
            surf.data().unwrap().to_vec()
        };

        let multi_bars_pixels = render_pixels(&host);

        let mut mirror_on = HashMap::new();
        mirror_on.insert("icon_step".into(), serde_json::json!(step_id));
        let _ = host.update_slot_settings("DECK1", "key_0", mirror_on);
        let clock_pixels = render_pixels(&host);
        assert_ne!(
            multi_bars_pixels, clock_pixels,
            "Multi-Action key must render the live Clock visual when Use Action Icon is enabled"
        );

        // Disabling "Use Action Icon" restores Multi-Action's default visual cleanly
        let mut mirror_off = HashMap::new();
        mirror_off.insert("icon_step".into(), serde_json::Value::Null);
        let _ = host.update_slot_settings("DECK1", "key_0", mirror_off);
        let restored_pixels = render_pixels(&host);
        assert_eq!(multi_bars_pixels, restored_pixels);
    }

    #[test]
    fn builtin_title_editability_matches_action_surface_rules() {
        use crate::native_sdk::{ConfigChange, HostCommand};

        let host = NativePluginHost::new();
        host.register_plugin(Box::new(BallistaCorePlugin::new()));

        // Group A: Editable on Keys only (never on Dials)
        for id in [
            "ballista.multi_action",
            "ballista.launcher",
            "ballista.run_command",
            "ballista.folder",
            "ballista.folder_back",
            "ballista.deck_control",
            "ballista.soundboard",
            "ballista.key_lights",
        ] {
            assert!(
                host.is_title_editable(BALLISTA_CORE_PLUGIN_ID, id, SlotSurface::Key),
                "{id} must have an editable title on Keys"
            );
            assert!(
                !host.is_title_editable(BALLISTA_CORE_PLUGIN_ID, id, SlotSurface::Dial),
                "{id} must NOT expose editable title on Dials"
            );
        }

        // Hotkey & Text exposes editable labels on both Keys and Dials
        assert!(
            host.is_title_editable(BALLISTA_CORE_PLUGIN_ID, "ballista.hotkey", SlotSurface::Key),
            "ballista.hotkey must have an editable title on Keys"
        );
        assert!(
            host.is_title_editable(BALLISTA_CORE_PLUGIN_ID, "ballista.hotkey", SlotSurface::Dial),
            "ballista.hotkey must have an editable title on Dials"
        );

        // Group B: Self-rendered live widgets (never editable on Keys or Dials)
        for id in [
            "ballista.system_metrics",
            "ballista.clock",
            "ballista.calendar",
            "ballista.media",
            "ballista.timer_dial",
        ] {
            assert!(
                !host.is_title_editable(BALLISTA_CORE_PLUGIN_ID, id, SlotSurface::Key),
                "{id} must NOT expose editable title on Keys"
            );
            assert!(
                !host.is_title_editable(BALLISTA_CORE_PLUGIN_ID, id, SlotSurface::Dial),
                "{id} must NOT expose editable title on Dials"
            );
        }

        // External plugins remain editable by default
        assert!(host.is_title_editable("com_oparada_BallistaOBS", "SceneSwitch", SlotSurface::Key));

        // Folder Back initializes with editable "Back" title enabled
        let mut prof = Profile::new_for_device("TitleTest", DeviceKind::StreamDeckPlus);
        prof.enter_folder("f_title", "Tools");
        let back = prof.current_page().unwrap().keys.get(&0).unwrap();
        assert_eq!(back.appearance.title, "Back");
        assert!(back.appearance.show_title);

        // Deck Control emits SetAutoTitle on Key, and stays silent on Dial
        let mut dc_key = deck_control::DeckControlAction::new();
        let mut settings = HashMap::new();
        let profiles = vec!["Default".to_string()];
        {
            let mut ctx = ActionContext::new("key_0", &mut settings, &profiles, "Default", 0, 2, 80);
            dc_key.on_load(&mut ctx);
            assert!(ctx
                .commands
                .drain(..)
                .any(|c| matches!(c, HostCommand::SetAutoTitle(ref t) if t == "Next Page")));

            dc_key.on_config_changed(
                &mut ctx,
                0,
                ConfigChange {
                    selected: Some(5), // Sleep / Wake Deck
                    ..Default::default()
                },
            );
            assert!(ctx
                .commands
                .drain(..)
                .any(|c| matches!(c, HostCommand::SetAutoTitle(ref t) if t == "Sleep")));
        }

        let mut dc_dial = deck_control::DeckControlAction::new();
        let mut dial_settings = HashMap::new();
        {
            let mut ctx = ActionContext::new("dial_0", &mut dial_settings, &profiles, "Default", 0, 2, 80);
            dc_dial.on_load(&mut ctx);
            assert!(!ctx
                .commands
                .drain(..)
                .any(|c| matches!(c, HostCommand::SetAutoTitle(_) | HostCommand::SetTitle(_))));
        }
    }

    #[test]
    fn deck_control_go_to_page_targets_device_lists_only_existing_pages_and_sets_top_bottom_labels() {
        use crate::native_sdk::{ConfigChange, DeckDeviceInfo, HostCommand, PageNav};

        let decks = vec![
            DeckDeviceInfo {
                device_key: "DECK_PLUS".into(),
                display_name: "Stream Deck +".into(),
                page_names: vec!["Page 1".into(), "Page 2".into()],
                has_touchscreen: true,
                grid_rows: 2,
                grid_cols: 4,
            },
            DeckDeviceInfo {
                device_key: "DECK_XL".into(),
                display_name: "Stream Deck XL".into(),
                page_names: vec!["Page 1".into(), "Page 2".into(), "Page 3".into()],
                has_touchscreen: false,
                grid_rows: 4,
                grid_cols: 8,
            },
        ];
        let profiles = vec!["Default".to_string()];
        let mut settings = HashMap::new();
        let mut act = deck_control::DeckControlAction::new();

        {
            let mut ctx = ActionContext::with_decks(
                "key_0",
                &mut settings,
                &profiles,
                "Default",
                0,
                2,
                80,
                "DECK_PLUS",
                &decks,
            );
            act.on_load(&mut ctx);
            ctx.commands.clear();

            // Switch to Go to Page (mode 2) -> defaults to This Deck ("Stream Deck +"), Page 1
            act.on_config_changed(
                &mut ctx,
                0,
                ConfigChange {
                    selected: Some(2),
                    ..Default::default()
                },
            );
            assert!(ctx.commands.drain(..).any(|c| matches!(
                c,
                HostCommand::SetAutoLabels {
                    top: Some(ref t),
                    bottom: Some(ref b),
                    ..
                } if t == "Stream Deck +" && b == "Page 1"
            )));
        }

        // Verify Target Device & Target Page rows only list existing pages (2 pages on DECK_PLUS, never 10!)
        let cfg_self = ConfigContext {
            slot: "key_0",
            surface: SlotSurface::Key,
            settings: &settings,
            available_profiles: &profiles,
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 2,
            current_brightness: 80,
            device_key: "DECK_PLUS",
            available_decks: &decks,
        };
        let rows_self = act.config_rows(&cfg_self);
        assert!(rows_self[1].visible);
        assert_eq!(rows_self[1].title, "Target Device");
        assert_eq!(
            rows_self[1].options,
            vec!["This Deck (Current)", "Stream Deck +", "Stream Deck XL"]
        );
        assert!(rows_self[2].visible);
        assert_eq!(rows_self[2].title, "Target Page");
        assert_eq!(rows_self[2].options, vec!["Page 1", "Page 2"]);

        // Select Stream Deck XL (index 2 in Target Device) and Page 3 (index 2 in Target Page)
        {
            let mut ctx = ActionContext::with_decks(
                "key_0",
                &mut settings,
                &profiles,
                "Default",
                0,
                2,
                80,
                "DECK_PLUS",
                &decks,
            );
            act.on_config_changed(
                &mut ctx,
                1,
                ConfigChange {
                    selected: Some(2), // Stream Deck XL
                    ..Default::default()
                },
            );
            ctx.commands.clear();

            act.on_config_changed(
                &mut ctx,
                2,
                ConfigChange {
                    selected: Some(2), // Page 3
                    ..Default::default()
                },
            );
            assert!(ctx.commands.drain(..).any(|c| matches!(
                c,
                HostCommand::SetAutoLabels {
                    top: Some(ref t),
                    bottom: Some(ref b),
                    ..
                } if t == "Stream Deck XL" && b == "Page 3"
            )));

            // Pressing the key targets DECK_XL, page index 2 (Page 3)
            act.on_key_down(&mut ctx);
            assert!(ctx.commands.drain(..).any(|c| matches!(
                c,
                HostCommand::SwitchPage {
                    nav: PageNav::Index(2),
                    target_device_key: Some(ref k),
                } if k == "DECK_XL"
            )));
        }

        // Target Page options for Stream Deck XL strictly list its 3 existing pages
        let cfg_xl = ConfigContext {
            slot: "key_0",
            surface: SlotSurface::Key,
            settings: &settings,
            available_profiles: &profiles,
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 2,
            current_brightness: 80,
            device_key: "DECK_PLUS",
            available_decks: &decks,
        };
        let rows_xl = act.config_rows(&cfg_xl);
        assert_eq!(rows_xl[2].options, vec!["Page 1", "Page 2", "Page 3"]);
        assert_eq!(rows_xl[2].selected, 2);

        // Switching back to DECK_PLUS clamps saved Page 3 cleanly down to Page 2 (max existing page!)
        {
            let mut ctx = ActionContext::with_decks(
                "key_0",
                &mut settings,
                &profiles,
                "Default",
                0,
                2,
                80,
                "DECK_PLUS",
                &decks,
            );
            act.on_config_changed(
                &mut ctx,
                1,
                ConfigChange {
                    selected: Some(0), // This Deck (Current)
                    ..Default::default()
                },
            );
            assert!(ctx.commands.drain(..).any(|c| matches!(
                c,
                HostCommand::SetAutoLabels {
                    top: Some(ref t),
                    bottom: Some(ref b),
                    ..
                } if t == "Stream Deck +" && b == "Page 2"
            )));
        }
    }

    #[test]
    fn virtual_multi_slot_roundtrip_parses_parent_slot_and_step_id() {
        use crate::native_sdk::MultiActionStep;
        let v_key = MultiActionStep::virtual_bridge_slot("DECK_A", "key_12", "s193a_42");
        let base_key = v_key.split("::").nth(1).unwrap();
        assert!(MultiActionStep::is_virtual_multi_slot(base_key));
        assert_eq!(
            MultiActionStep::parse_virtual_multi_slot(base_key),
            Some(("key_12", "s193a_42"))
        );

        let v_dial = MultiActionStep::virtual_bridge_slot("DECK_A", "dial_3", "step_1");
        let base_dial = v_dial.split("::").nth(1).unwrap();
        assert_eq!(
            MultiActionStep::parse_virtual_multi_slot(base_dial),
            Some(("dial_3", "step_1"))
        );

        assert_eq!(MultiActionStep::parse_virtual_multi_slot("key_0"), None);
        assert_eq!(MultiActionStep::parse_virtual_multi_slot("ma_key_0_"), None);
    }
}
