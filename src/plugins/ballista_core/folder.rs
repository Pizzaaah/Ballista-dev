use crate::core::plugin_bridge::BridgeConfigRow;
use crate::native_sdk::plugin::{
    make_row, ActionContext, BallistaAction, ConfigChange, ConfigContext, HostCommand,
};
use crate::plugins::ballista_core::system_metrics::{draw_cairo_text, parse_hex};
use serde_json::json;

pub struct FolderAction {
    folder_id: String,
    folder_name: String,
    folder_color: String,
    slide_to_exit: bool,
}

impl FolderAction {
    pub fn new() -> Self {
        Self {
            folder_id: String::new(),
            folder_name: "Folder".to_string(),
            folder_color: "#9146ff".to_string(),
            slide_to_exit: false,
        }
    }

    fn sync_from_settings(&mut self, ctx: &mut ActionContext) {
        let id = ctx.get_str("folder_id", "");
        if id.is_empty() {
            let new_id = glib::uuid_string_random().to_string();
            ctx.set_setting("folder_id", json!(new_id));
            self.folder_id = new_id;
        } else {
            self.folder_id = id;
        }
        self.folder_name = ctx.get_str("folder_name", "Folder");
        self.folder_color = ctx.get_str("folder_color", "#9146ff");
        self.slide_to_exit = ctx.get_bool("slide_to_exit", false);
    }
}

impl BallistaAction for FolderAction {
    fn on_load(&mut self, ctx: &mut ActionContext) {
        self.sync_from_settings(ctx);
        ctx.mark_dirty();
    }

    fn on_key_down(&mut self, ctx: &mut ActionContext) {
        self.sync_from_settings(ctx);
        let has_touch = ctx
            .available_decks
            .iter()
            .find(|d| d.device_key == ctx.device_key)
            .map(|d| d.has_touchscreen)
            .unwrap_or(false);
        ctx.push(HostCommand::EnterFolder {
            folder_id: self.folder_id.clone(),
            folder_name: self.folder_name.clone(),
            slide_to_exit: self.slide_to_exit && has_touch,
        });
    }

    fn config_rows(&self, ctx: &ConfigContext) -> Vec<BridgeConfigRow> {
        let has_touch = ctx
            .available_decks
            .iter()
            .find(|d| d.device_key == ctx.device_key)
            .map(|d| d.has_touchscreen)
            .unwrap_or(false);

        let mut r0 = make_row(0, "EntryRow", "Folder Name");
        r0.text = ctx.get_str("folder_name", "Folder");

        let mut r1 = make_row(1, "ColorRow", "Folder Color");
        r1.color = ctx.get_str("folder_color", "#9146ff");

        let mut r2 = make_row(2, "SwitchRow", "Slide Touch Strip to Exit");
        r2.active = ctx.get_bool("slide_to_exit", false);
        r2.subtitle = "Hides the Back key so slot 1 can hold an action. Swipe right on Page 1 (or any direction on a 1-page folder) to exit.".to_string();
        r2.visible = has_touch;

        let mut r3 = make_row(3, "ButtonRow", "Contents");
        r3.button_label = "Open Folder".to_string();
        r3.suggested = true;

        vec![r0, r1, r2, r3]
    }

    fn on_config_changed(&mut self, ctx: &mut ActionContext, row_idx: usize, change: ConfigChange) {
        self.sync_from_settings(ctx);
        match row_idx {
            0 => {
                if let Some(name) = change.text {
                    let clean = if name.trim().is_empty() {
                        "Folder".to_string()
                    } else {
                        name
                    };
                    ctx.set_setting("folder_name", json!(clean));
                    ctx.push(HostCommand::SetTitle(clean));
                }
            }
            1 => {
                if let Some(col) = change.color {
                    ctx.set_setting("folder_color", json!(col));
                }
            }
            2 => {
                if let Some(active) = change.active {
                    ctx.set_setting("slide_to_exit", json!(active));
                    ctx.push(HostCommand::SetFolderSwipeExit {
                        folder_id: self.folder_id.clone(),
                        enabled: active,
                    });
                }
            }
            _ => {}
        }
        self.sync_from_settings(ctx);
        ctx.mark_dirty();
    }

    fn on_button_clicked(&mut self, ctx: &mut ActionContext, row_idx: usize) {
        if row_idx == 3 {
            self.sync_from_settings(ctx);
            let has_touch = ctx
                .available_decks
                .iter()
                .find(|d| d.device_key == ctx.device_key)
                .map(|d| d.has_touchscreen)
                .unwrap_or(false);
            ctx.push(HostCommand::EnterFolder {
                folder_id: self.folder_id.clone(),
                folder_name: self.folder_name.clone(),
                slide_to_exit: self.slide_to_exit && has_touch,
            });
        }
    }

    fn render_visual(&self, cr: &cairo::Context, w: f64, h: f64) -> bool {
        let (ar, ag, ab) = parse_hex(&self.folder_color).unwrap_or((0.569, 0.275, 1.0));
        let min_d = w.min(h).max(24.0);

        // Crisp vector folder icon
        let fw = min_d * 0.56;
        let fh = min_d * 0.42;
        let fx = (w - fw) / 2.0;
        let fy = h * 0.42 - fh / 2.0;
        let tab_w = fw * 0.42;
        let tab_h = fh * 0.22;

        // Back tab
        cr.new_path();
        cr.move_to(fx, fy + tab_h);
        cr.line_to(fx, fy + 2.0);
        cr.line_to(fx + tab_w, fy + 2.0);
        cr.line_to(fx + tab_w + tab_h * 0.7, fy + tab_h);
        cr.line_to(fx + fw, fy + tab_h);
        cr.line_to(fx + fw, fy + fh);
        cr.line_to(fx, fy + fh);
        cr.close_path();

        cr.set_source_rgba(ar, ag, ab, 0.30);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(ar, ag, ab, 0.95);
        cr.set_line_width((min_d * 0.026).clamp(1.5, 2.8));
        cr.set_line_join(cairo::LineJoin::Round);
        let _ = cr.stroke();

        // Front fold line
        cr.set_source_rgba(ar, ag, ab, 0.48);
        cr.set_line_width(1.2);
        cr.move_to(fx + 2.0, fy + tab_h + fh * 0.12);
        cr.line_to(fx + fw - 2.0, fy + tab_h + fh * 0.12);
        let _ = cr.stroke();

        true
    }
}

/// Built-in Back button placed automatically at Key 0 inside every Folder.
pub struct FolderBackAction;

impl FolderBackAction {
    pub fn new() -> Self {
        Self
    }
}

impl BallistaAction for FolderBackAction {
    fn on_load(&mut self, ctx: &mut ActionContext) {
        ctx.push(HostCommand::SetAutoTitle("Back".to_string()));
        ctx.mark_dirty();
    }

    fn on_key_down(&mut self, ctx: &mut ActionContext) {
        ctx.push(HostCommand::ExitFolder);
    }

    fn config_rows(&self, _ctx: &ConfigContext) -> Vec<BridgeConfigRow> {
        let mut r0 = make_row(0, "ActionRow", "Folder Back");
        r0.subtitle = "Press to return to the parent page or folder.".to_string();
        let mut r1 = make_row(1, "ButtonRow", "Navigation");
        r1.button_label = "Go Back Now".to_string();
        r1.suggested = true;
        vec![r0, r1]
    }

    fn on_button_clicked(&mut self, ctx: &mut ActionContext, row_idx: usize) {
        if row_idx == 1 {
            ctx.push(HostCommand::ExitFolder);
        }
    }

    fn render_visual(&self, cr: &cairo::Context, w: f64, h: f64) -> bool {
        let min_d = w.min(h).max(24.0);

        let sz = (min_d * 0.36).clamp(14.0, 40.0);
        draw_cairo_text(
            cr,
            "↩",
            4.0,
            h * 0.41 - sz * 0.56,
            sz,
            (0.847, 0.706, 0.996),
            true,
            pango::Alignment::Center,
            w - 8.0,
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_sdk::plugin::{DeckDeviceInfo, SlotSurface};
    use std::collections::HashMap;

    #[test]
    fn slide_to_exit_switch_only_visible_on_touchscreen_decks_and_emits_command() {
        let mut settings = HashMap::new();
        settings.insert("folder_id".into(), json!("f-1"));
        settings.insert("folder_name".into(), json!("Audio"));

        let decks = vec![
            DeckDeviceInfo {
                device_key: "sd-plus".into(),
                display_name: "Stream Deck +".into(),
                page_names: vec!["Page 1".into()],
                has_touchscreen: true,
                grid_rows: 2,
                grid_cols: 4,
            },
            DeckDeviceInfo {
                device_key: "sd-xl".into(),
                display_name: "Stream Deck XL".into(),
                page_names: vec!["Page 1".into()],
                has_touchscreen: false,
                grid_rows: 4,
                grid_cols: 8,
            },
        ];
        let profiles = vec!["Default".to_string()];
        let mut act = FolderAction::new();

        // Visible on Stream Deck + (has_touchscreen = true)
        let cfg_plus = ConfigContext {
            slot: "key_0",
            surface: SlotSurface::Key,
            settings: &settings,
            available_profiles: &profiles,
            active_profile_name: "Default",
            current_page_idx: 0,
            total_pages: 1,
            current_brightness: 80,
            device_key: "sd-plus",
            available_decks: &decks,
        };
        let rows_plus = act.config_rows(&cfg_plus);
        assert_eq!(rows_plus.len(), 4);
        assert!(rows_plus[2].visible);

        // Hidden on Stream Deck XL (has_touchscreen = false)
        let cfg_xl = ConfigContext {
            device_key: "sd-xl",
            ..cfg_plus
        };
        let rows_xl = act.config_rows(&cfg_xl);
        assert!(!rows_xl[2].visible);

        // Toggling row 2 emits SetFolderSwipeExit
        let mut ctx = ActionContext::with_decks(
            "key_0",
            &mut settings,
            &profiles,
            "Default",
            0,
            1,
            80,
            "sd-plus",
            &decks,
        );
        act.on_config_changed(
            &mut ctx,
            2,
            ConfigChange {
                active: Some(true),
                ..Default::default()
            },
        );
        assert!(ctx.commands.iter().any(|c| matches!(
            c,
            HostCommand::SetFolderSwipeExit { folder_id, enabled }
                if folder_id == "f-1" && *enabled
        )));
    }
}
