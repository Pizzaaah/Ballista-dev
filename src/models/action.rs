use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextVerticalAlign {
    Top,
    Center,
    Bottom,
}

impl Default for TextVerticalAlign {
    fn default() -> Self {
        Self::Bottom
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelSlotStyle {
    #[serde(default = "default_show_title")]
    pub visible: bool,
    #[serde(default = "default_font_family")]
    pub font_family: String,
    #[serde(default = "default_font_size")]
    pub font_size: u32,
    #[serde(default = "default_text_color")]
    pub text_color: String,
    #[serde(default)]
    pub custom_override: bool,
    /// Set to `true` when the user explicitly toggles this slot's visibility (`👁`) in the
    /// Inspector so plugin `set_label` calls never re-show a label the user hid.
    #[serde(default)]
    pub user_visibility_override: bool,
}

impl Default for LabelSlotStyle {
    fn default() -> Self {
        Self {
            visible: true,
            font_family: default_font_family(),
            font_size: default_font_size(),
            text_color: default_text_color(),
            custom_override: false,
            user_visibility_override: false,
        }
    }
}

/// Fully resolved label state for one position (`Top`, `Center`, or `Bottom`),
/// combining per-slot overrides with legacy `KeyAppearance` fallback fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLabelSlot {
    pub text: String,
    pub visible: bool,
    pub font_family: String,
    pub font_size: u32,
    pub text_color: String,
    pub custom_override: bool,
}

impl ResolvedLabelSlot {
    pub fn is_drawn(&self) -> bool {
        self.visible && !self.text.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyAppearance {
    pub title: String,
    #[serde(default = "default_show_title")]
    pub show_title: bool,
    pub font_family: String,
    pub font_size: u32,
    pub text_color: String,
    pub bg_color: Option<String>,
    pub vertical_align: TextVerticalAlign,
    pub icon_path: Option<String>,
    #[serde(default = "default_icon_scale")]
    pub icon_scale: u32,
    #[serde(default)]
    pub top_label: Option<String>,
    #[serde(default)]
    pub center_label: Option<String>,
    #[serde(default)]
    pub bottom_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_style: Option<LabelSlotStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center_style: Option<LabelSlotStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom_style: Option<LabelSlotStyle>,
    #[serde(default)]
    pub custom_title_override: bool,
    #[serde(default)]
    pub custom_icon_override: bool,
}

fn default_show_title() -> bool {
    true
}

fn default_font_family() -> String {
    "Cantarell".into()
}

fn default_font_size() -> u32 {
    11
}

fn default_text_color() -> String {
    "#ffffff".into()
}

fn default_icon_scale() -> u32 {
    100
}

impl Default for KeyAppearance {
    fn default() -> Self {
        Self {
            title: String::new(),
            show_title: true,
            font_family: default_font_family(),
            font_size: default_font_size(),
            text_color: default_text_color(),
            bg_color: None,
            vertical_align: TextVerticalAlign::Bottom,
            icon_path: None,
            icon_scale: 100,
            top_label: None,
            center_label: None,
            bottom_label: None,
            top_style: None,
            center_style: None,
            bottom_style: None,
            custom_title_override: false,
            custom_icon_override: false,
        }
    }
}

impl KeyAppearance {
    pub fn has_plugin_labels(&self) -> bool {
        self.top_label.as_deref().is_some_and(|s| !s.is_empty())
            || self.center_label.as_deref().is_some_and(|s| !s.is_empty())
            || self.bottom_label.as_deref().is_some_and(|s| !s.is_empty())
    }

    pub fn has_any_slot_style(&self) -> bool {
        self.top_style.is_some() || self.center_style.is_some() || self.bottom_style.is_some()
    }

    pub fn slot_style(&self, pos: TextVerticalAlign) -> Option<&LabelSlotStyle> {
        match pos {
            TextVerticalAlign::Top => self.top_style.as_ref(),
            TextVerticalAlign::Center => self.center_style.as_ref(),
            TextVerticalAlign::Bottom => self.bottom_style.as_ref(),
        }
    }

    fn slot_style_opt_mut(&mut self, pos: TextVerticalAlign) -> &mut Option<LabelSlotStyle> {
        match pos {
            TextVerticalAlign::Top => &mut self.top_style,
            TextVerticalAlign::Center => &mut self.center_style,
            TextVerticalAlign::Bottom => &mut self.bottom_style,
        }
    }

    fn slot_label_opt_mut(&mut self, pos: TextVerticalAlign) -> &mut Option<String> {
        match pos {
            TextVerticalAlign::Top => &mut self.top_label,
            TextVerticalAlign::Center => &mut self.center_label,
            TextVerticalAlign::Bottom => &mut self.bottom_label,
        }
    }

    pub fn is_slot_custom_override(&self, pos: TextVerticalAlign) -> bool {
        if let Some(st) = self.slot_style(pos) {
            st.custom_override
        } else if self.has_any_slot_style() {
            false
        } else {
            self.custom_title_override
        }
    }

    /// Raw text for `pos`, transparently surfacing legacy `title` at `vertical_align`
    /// when no explicit per-position labels are set.
    pub fn raw_slot_text(&self, pos: TextVerticalAlign) -> Option<&str> {
        if self.has_plugin_labels() {
            match pos {
                TextVerticalAlign::Top => self.top_label.as_deref().filter(|s| !s.is_empty()),
                TextVerticalAlign::Center => self.center_label.as_deref().filter(|s| !s.is_empty()),
                TextVerticalAlign::Bottom => self.bottom_label.as_deref().filter(|s| !s.is_empty()),
            }
        } else if pos == self.vertical_align && !self.title.is_empty() {
            Some(self.title.as_str())
        } else {
            None
        }
    }

    /// Resolves text, visibility, typography, color, and override state for `pos`.
    pub fn resolved_slot(&self, pos: TextVerticalAlign) -> ResolvedLabelSlot {
        let text = self.raw_slot_text(pos).unwrap_or("").to_string();
        if let Some(st) = self.slot_style(pos) {
            ResolvedLabelSlot {
                text,
                visible: st.visible,
                font_family: if st.font_family.is_empty() {
                    self.font_family.clone()
                } else {
                    st.font_family.clone()
                },
                font_size: st.font_size.max(6),
                text_color: if st.text_color.is_empty() {
                    self.text_color.clone()
                } else {
                    st.text_color.clone()
                },
                custom_override: st.custom_override,
            }
        } else {
            ResolvedLabelSlot {
                text,
                visible: self.show_title,
                font_family: self.font_family.clone(),
                font_size: self.font_size.max(6),
                text_color: self.text_color.clone(),
                custom_override: self.is_slot_custom_override(pos),
            }
        }
    }

    /// Returns whether at least one position has non-empty, visible label text.
    pub fn has_any_visible_label(&self) -> bool {
        self.resolved_slot(TextVerticalAlign::Top).is_drawn()
            || self.resolved_slot(TextVerticalAlign::Center).is_drawn()
            || self.resolved_slot(TextVerticalAlign::Bottom).is_drawn()
    }

    /// Promotes a legacy single `title` (at `vertical_align`) into its explicit slot label
    /// before mutating any position so existing saved labels are never lost.
    pub fn promote_legacy_title_to_slots(&mut self) {
        if !self.has_plugin_labels() && !self.title.is_empty() {
            let legacy_text = self.title.clone();
            let pos = self.vertical_align;
            *self.slot_label_opt_mut(pos) = Some(legacy_text);
            if self.custom_title_override {
                let st = self.ensure_slot_style_mut(pos);
                st.custom_override = true;
            }
        }
    }

    pub fn ensure_slot_style_mut(&mut self, pos: TextVerticalAlign) -> &mut LabelSlotStyle {
        let inherited = LabelSlotStyle {
            visible: self.show_title,
            font_family: if self.font_family.is_empty() {
                default_font_family()
            } else {
                self.font_family.clone()
            },
            font_size: self.font_size.max(6),
            text_color: if self.text_color.is_empty() {
                default_text_color()
            } else {
                self.text_color.clone()
            },
            custom_override: self.is_slot_custom_override(pos),
            user_visibility_override: false,
        };
        self.slot_style_opt_mut(pos).get_or_insert(inherited)
    }

    /// Materializes independent styles for all three positions from their current resolved values
    /// so editing one position never inadvertently mutates the other two.
    pub fn materialize_all_slot_styles(&mut self) {
        for pos in [
            TextVerticalAlign::Top,
            TextVerticalAlign::Center,
            TextVerticalAlign::Bottom,
        ] {
            if self.slot_style(pos).is_none() {
                let r = self.resolved_slot(pos);
                *self.slot_style_opt_mut(pos) = Some(LabelSlotStyle {
                    visible: r.visible,
                    font_family: r.font_family,
                    font_size: r.font_size,
                    text_color: r.text_color,
                    custom_override: r.custom_override,
                    user_visibility_override: false,
                });
            }
        }
    }

    /// Keeps legacy `title` and `show_title` summary fields coherent with the 3-slot state.
    pub fn sync_legacy_summary(&mut self) {
        let top_vis = self.resolved_slot(TextVerticalAlign::Top).visible;
        let cen_vis = self.resolved_slot(TextVerticalAlign::Center).visible;
        let bot_vis = self.resolved_slot(TextVerticalAlign::Bottom).visible;
        self.show_title = top_vis || cen_vis || bot_vis;

        let mut raw_parts: Vec<String> = Vec::new();
        for opt in [&self.top_label, &self.center_label, &self.bottom_label] {
            if let Some(s) = opt {
                let single: String = s
                    .split('\n')
                    .map(|l| l.trim_end_matches('\r').trim())
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !single.is_empty() {
                    raw_parts.push(single);
                }
            }
        }
        if raw_parts.is_empty() {
            self.title.clear();
        } else {
            self.title = raw_parts.join(" · ");
        }
    }

    /// Sets the text for a specific position (`Top`, `Center`, or `Bottom`) without disturbing
    /// the other two positions.
    pub fn set_slot_text(&mut self, pos: TextVerticalAlign, text: String, mark_custom: bool) {
        self.promote_legacy_title_to_slots();
        self.materialize_all_slot_styles();
        let was_empty = self.raw_slot_text(pos).is_none();
        let next_opt = if text.is_empty() { None } else { Some(text) };
        *self.slot_label_opt_mut(pos) = next_opt.clone();

        let st = self.ensure_slot_style_mut(pos);
        if mark_custom {
            st.custom_override = true;
        }
        if was_empty && !st.visible && next_opt.is_some() {
            st.visible = true;
        }
        self.sync_legacy_summary();
    }

    /// Sets independent visibility (`👁`) for a single position without affecting the other two.
    pub fn set_slot_visible(&mut self, pos: TextVerticalAlign, visible: bool) {
        self.promote_legacy_title_to_slots();
        self.materialize_all_slot_styles();
        self.ensure_slot_style_mut(pos).visible = visible;
        self.sync_legacy_summary();
    }

    /// Sets independent visibility (`👁`) from an explicit user click in the Inspector,
    /// marking `user_visibility_override` so plugin `set_label` calls respect the user's choice.
    pub fn set_slot_visible_by_user(&mut self, pos: TextVerticalAlign, visible: bool) {
        self.promote_legacy_title_to_slots();
        self.materialize_all_slot_styles();
        let st = self.ensure_slot_style_mut(pos);
        st.visible = visible;
        st.user_visibility_override = true;
        self.sync_legacy_summary();
    }

    /// Applies a plugin-driven `set_label` update to `pos` while respecting:
    /// - per-slot user text overrides (`custom_override`) when `title_editable` is `true`,
    /// - per-slot user visibility overrides (`user_visibility_override`) from the Inspector eye toggle,
    /// - action-level `show_labels_default` (auto-revealing non-empty labels on icon-backed
    ///   `show_labels: true` actions, while keeping `show_labels: false, editable_labels: true`
    ///   hidden by default until the user reveals or edits it).
    #[allow(clippy::too_many_arguments)]
    pub fn apply_plugin_label(
        &mut self,
        pos: TextVerticalAlign,
        text: &str,
        color: Option<&str>,
        font_size: Option<u32>,
        font_family: Option<&str>,
        title_editable: bool,
        show_labels_default: bool,
    ) -> bool {
        if title_editable && self.is_slot_custom_override(pos) {
            return false;
        }
        let before = self.resolved_slot(pos);
        let old_title = self.title.clone();
        let prev_show = self.show_title;

        // Only promote a legacy single `title` when it was actually visible or user-customized;
        // drop hidden fallback titles (e.g. from `create_state_appearance`) so unused positions
        // stay genuinely empty when a plugin populates explicit 3-slot labels.
        if !self.has_plugin_labels() && !self.title.is_empty() {
            if self.show_title || self.custom_title_override {
                self.promote_legacy_title_to_slots();
            } else {
                self.title.clear();
            }
        }
        self.materialize_all_slot_styles();

        let label_val = if text.is_empty() {
            None
        } else {
            Some(text.to_string())
        };
        *self.slot_label_opt_mut(pos) = label_val.clone();

        let has_any_labels = self.has_plugin_labels();
        let st = self.ensure_slot_style_mut(pos);
        if !title_editable {
            if label_val.is_some() {
                st.visible = true;
            } else if !has_any_labels {
                st.visible = false;
            }
        } else if show_labels_default && label_val.is_some() && !st.user_visibility_override {
            st.visible = true;
        }

        if let Some(c) = color {
            if !c.is_empty() {
                st.text_color = c.to_string();
            }
        }
        if let Some(fs) = font_size {
            if fs > 0 {
                st.font_size = fs.max(6);
            }
        }
        if let Some(ff) = font_family {
            if !ff.is_empty() {
                st.font_family = ff.to_string();
            }
        }
        self.sync_legacy_summary();
        self.resolved_slot(pos) != before || self.title != old_title || self.show_title != prev_show
    }

    /// Sets independent font family & size for a single position.
    pub fn set_slot_font(&mut self, pos: TextVerticalAlign, family: String, size: u32) {
        self.promote_legacy_title_to_slots();
        self.materialize_all_slot_styles();
        let st = self.ensure_slot_style_mut(pos);
        st.font_family = family;
        st.font_size = size.max(6);
    }

    /// Sets independent font size for a single position.
    pub fn set_slot_font_size(&mut self, pos: TextVerticalAlign, size: u32) {
        self.promote_legacy_title_to_slots();
        self.materialize_all_slot_styles();
        self.ensure_slot_style_mut(pos).font_size = size.max(6);
    }

    /// Sets independent text color for a single position.
    pub fn set_slot_text_color(&mut self, pos: TextVerticalAlign, color: String) {
        self.promote_legacy_title_to_slots();
        self.materialize_all_slot_styles();
        self.ensure_slot_style_mut(pos).text_color = color;
    }

    pub fn combined_display_summary(&self) -> String {
        let mut parts = Vec::new();
        for pos in [
            TextVerticalAlign::Top,
            TextVerticalAlign::Center,
            TextVerticalAlign::Bottom,
        ] {
            let slot = self.resolved_slot(pos);
            if slot.is_drawn() {
                parts.push(slot.text);
            }
        }
        parts.join("\n")
    }

    /// Returns a copy suitable for live-frame label compositing: when `allow_custom_title`
    /// is `false` and no explicit plugin labels are present, strips legacy/default titles so
    /// stale titles never paint over self-rendered `set_frame` or transition visuals.
    pub fn for_live_frame_overlay(&self, allow_custom_title: bool) -> Self {
        if allow_custom_title || self.has_plugin_labels() {
            return self.clone();
        }
        let mut copy = self.clone();
        copy.title.clear();
        copy.show_title = false;
        copy.top_style = None;
        copy.center_style = None;
        copy.bottom_style = None;
        copy
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyAction {
    pub uuid: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub action_id: String,
    pub action_name: String,
    pub appearance: KeyAppearance,
    #[serde(default)]
    pub states: Vec<KeyAppearance>,
    #[serde(default)]
    pub current_state: usize,
    pub parameters: HashMap<String, String>,
    #[serde(default)]
    pub raw_settings: HashMap<String, serde_json::Value>,
    /// Optional per-slot accent override when a Plugin-Exclusive Icon Theme is active
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_color: Option<String>,
}

impl KeyAction {
    pub fn new(
        plugin_id: impl Into<String>,
        plugin_name: impl Into<String>,
        action_id: impl Into<String>,
        action_name: impl Into<String>,
    ) -> Self {
        let appearance = KeyAppearance::default();
        Self {
            uuid: glib::uuid_string_random().to_string(),
            plugin_id: plugin_id.into(),
            plugin_name: plugin_name.into(),
            action_id: action_id.into(),
            action_name: action_name.into(),
            states: vec![appearance.clone()],
            current_state: 0,
            appearance,
            parameters: HashMap::new(),
            raw_settings: HashMap::new(),
            theme_color: None,
        }
    }

    pub fn merged_settings_json(&self) -> HashMap<String, serde_json::Value> {
        let mut out: HashMap<String, serde_json::Value> = self
            .parameters
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
            .collect();
        for (k, v) in &self.raw_settings {
            out.insert(k.clone(), v.clone());
        }
        if let Some(ref tc) = self.theme_color {
            if !tc.trim().is_empty() {
                out.insert("_ballista_theme_color".to_string(), serde_json::Value::String(tc.clone()));
            }
        }
        out
    }

    pub fn active_appearance(&self) -> &KeyAppearance {
        if !self.states.is_empty() {
            let idx = self.current_state.min(self.states.len() - 1);
            &self.states[idx]
        } else {
            &self.appearance
        }
    }

    pub fn state_appearance_mut(&mut self, state_idx: usize) -> &mut KeyAppearance {
        if self.states.is_empty() {
            self.states.push(self.appearance.clone());
        }
        while self.states.len() <= state_idx {
            self.states.push(self.states.last().cloned().unwrap_or_default());
        }
        &mut self.states[state_idx]
    }

    pub fn toggle_state(&mut self) -> usize {
        if self.states.len() > 1 {
            self.current_state = (self.current_state + 1) % self.states.len();
            self.appearance = self.states[self.current_state].clone();
        }
        self.current_state
    }

    pub fn set_active_state(&mut self, idx: usize) {
        if !self.states.is_empty() {
            self.current_state = idx.min(self.states.len() - 1);
            self.appearance = self.states[self.current_state].clone();
        }
    }

    /// Applies a plugin `set_label` update targeting:
    /// - `all_states == true`: every state in `self.states` (plus `self.appearance`),
    /// - `state == Some(idx)`: only state `idx` (plus `self.appearance` if `idx == current_state`),
    /// - `state == None && !all_states`: only the active state (`current_state` + `self.appearance`).
    ///
    /// Returns `(any_changed, active_state_changed)`.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_plugin_label(
        &mut self,
        pos: TextVerticalAlign,
        text: &str,
        color: Option<&str>,
        font_size: Option<u32>,
        font_family: Option<&str>,
        state: Option<usize>,
        all_states: bool,
        title_editable: bool,
        show_labels_default: bool,
    ) -> (bool, bool) {
        if self.states.is_empty() {
            self.states.push(self.appearance.clone());
        }
        let cur_st = self.current_state.min(self.states.len().saturating_sub(1));
        if all_states {
            let mut any_changed = false;
            let mut active_changed = false;
            for idx in 0..self.states.len() {
                let ch = self.states[idx].apply_plugin_label(
                    pos,
                    text,
                    color,
                    font_size,
                    font_family,
                    title_editable,
                    show_labels_default,
                );
                any_changed |= ch;
                if idx == cur_st {
                    active_changed |= ch;
                }
            }
            let app_ch = self.appearance.apply_plugin_label(
                pos,
                text,
                color,
                font_size,
                font_family,
                title_editable,
                show_labels_default,
            );
            active_changed |= app_ch;
            any_changed |= app_ch;
            return (any_changed, active_changed);
        }

        let target_st = match state {
            Some(s) if s < self.states.len() => s,
            Some(_) => return (false, false),
            None => cur_st,
        };
        let is_active = target_st == cur_st;
        let st_ch = self.states[target_st].apply_plugin_label(
            pos,
            text,
            color,
            font_size,
            font_family,
            title_editable,
            show_labels_default,
        );
        if is_active {
            let app_ch = self.appearance.apply_plugin_label(
                pos,
                text,
                color,
                font_size,
                font_family,
                title_editable,
                show_labels_default,
            );
            let ch = st_ch || app_ch;
            (ch, ch)
        } else {
            (st_ch, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_single_title_promotes_cleanly_when_adding_second_slot() {
        let legacy_json = r##"{
            "title": "Spotify",
            "show_title": true,
            "font_family": "Cantarell",
            "font_size": 12,
            "text_color": "#00ff88",
            "bg_color": null,
            "vertical_align": "Bottom",
            "icon_path": null
        }"##;
        let mut app: KeyAppearance = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(app.resolved_slot(TextVerticalAlign::Bottom).text, "Spotify");
        assert_eq!(app.resolved_slot(TextVerticalAlign::Top).text, "");
        assert_eq!(app.resolved_slot(TextVerticalAlign::Bottom).text_color, "#00ff88");

        // Adding a Top label must preserve the legacy Bottom label!
        app.set_slot_text(TextVerticalAlign::Top, "Music".into(), true);
        assert_eq!(app.resolved_slot(TextVerticalAlign::Top).text, "Music");
        assert_eq!(app.resolved_slot(TextVerticalAlign::Bottom).text, "Spotify");
        assert_eq!(app.resolved_slot(TextVerticalAlign::Center).text, "");
        assert!(app.is_slot_custom_override(TextVerticalAlign::Top));
        assert!(!app.is_slot_custom_override(TextVerticalAlign::Bottom));
    }

    #[test]
    fn per_slot_font_size_color_and_eye_visibility_are_strictly_independent() {
        let mut app = KeyAppearance::default();
        app.set_slot_text(TextVerticalAlign::Top, "OBS".into(), true);
        app.set_slot_text(TextVerticalAlign::Center, "LIVE".into(), true);
        app.set_slot_text(TextVerticalAlign::Bottom, "Scene 1".into(), true);

        app.set_slot_font(TextVerticalAlign::Top, "Inter".into(), 9);
        app.set_slot_text_color(TextVerticalAlign::Top, "#ff4444".into());
        app.set_slot_font_size(TextVerticalAlign::Center, 16);
        app.set_slot_text_color(TextVerticalAlign::Bottom, "#9146ff".into());

        // Hide ONLY Top
        app.set_slot_visible(TextVerticalAlign::Top, false);

        let top = app.resolved_slot(TextVerticalAlign::Top);
        let cen = app.resolved_slot(TextVerticalAlign::Center);
        let bot = app.resolved_slot(TextVerticalAlign::Bottom);

        assert_eq!(top.text, "OBS");
        assert!(!top.visible);
        assert!(!top.is_drawn());
        assert_eq!(top.font_family, "Inter");
        assert_eq!(top.font_size, 9);
        assert_eq!(top.text_color, "#ff4444");

        assert!(cen.visible && cen.is_drawn());
        assert_eq!(cen.font_family, "Cantarell");
        assert_eq!(cen.font_size, 16);
        assert_eq!(cen.text_color, "#ffffff");

        assert!(bot.visible && bot.is_drawn());
        assert_eq!(bot.font_family, "Cantarell");
        assert_eq!(bot.font_size, 11);
        assert_eq!(bot.text_color, "#9146ff");

        assert_eq!(app.combined_display_summary(), "LIVE\nScene 1");

        // Hiding all 3 sets show_title = false & has_any_visible_label = false
        app.set_slot_visible(TextVerticalAlign::Center, false);
        app.set_slot_visible(TextVerticalAlign::Bottom, false);
        assert!(!app.show_title);
        assert!(!app.has_any_visible_label());

        // Round-trip through JSON preserves independent slot styles
        let json = serde_json::to_string(&app).unwrap();
        let restored: KeyAppearance = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.resolved_slot(TextVerticalAlign::Top), top);
        assert_eq!(restored.resolved_slot(TextVerticalAlign::Center).font_size, 16);
        assert_eq!(restored.resolved_slot(TextVerticalAlign::Bottom).text_color, "#9146ff");
        assert!(!restored.has_any_visible_label());
    }

    #[test]
    fn unhiding_one_slot_from_hidden_legacy_key_keeps_other_slots_hidden() {
        let mut app = KeyAppearance::default();
        app.show_title = false;
        app.top_label = Some("Top".into());
        app.bottom_label = Some("Bot".into());

        app.set_slot_visible(TextVerticalAlign::Top, true);
        assert!(app.resolved_slot(TextVerticalAlign::Top).is_drawn());
        assert!(!app.resolved_slot(TextVerticalAlign::Center).visible);
        assert!(!app.resolved_slot(TextVerticalAlign::Bottom).is_drawn());
    }

    #[test]
    fn for_live_frame_overlay_strips_legacy_title_when_not_editable_but_keeps_plugin_labels() {
        let mut legacy = KeyAppearance::default();
        legacy.title = "Stale Action Name".into();
        legacy.show_title = true;

        // When editable, legacy title stays intact
        let kept = legacy.for_live_frame_overlay(true);
        assert!(kept.has_any_visible_label());
        assert_eq!(kept.title, "Stale Action Name");

        // When non-editable and no plugin labels exist, legacy title is stripped
        let stripped = legacy.for_live_frame_overlay(false);
        assert!(!stripped.has_any_visible_label());
        assert!(!stripped.show_title);
        assert!(stripped.title.is_empty());

        // When explicit plugin labels exist, they remain intact even if non-editable
        let mut with_plugin_lbl = KeyAppearance::default();
        with_plugin_lbl.bottom_label = Some("72°F".into());
        with_plugin_lbl.show_title = true;
        let preserved = with_plugin_lbl.for_live_frame_overlay(false);
        assert!(preserved.has_any_visible_label());
        assert_eq!(preserved.resolved_slot(TextVerticalAlign::Bottom).text, "72°F");
    }

    #[test]
    fn apply_plugin_label_auto_reveals_on_icon_backed_keys_and_respects_user_overrides() {
        // Simulates `create_state_appearance` for an icon-backed Home Assistant light key:
        // default fallback title is hidden (`show_title = false`), no explicit slot styles yet.
        let mut app = KeyAppearance::default();
        app.title = "Light".into();
        app.show_title = false;
        app.icon_path = Some("/tmp/light.png".into());

        // 1. Plugin sets Top ("light.living_room") and Bottom ("ON", green) on a show_labels=true action
        assert!(app.apply_plugin_label(
            TextVerticalAlign::Top,
            "light.living_room",
            None,
            Some(11),
            None,
            true,
            true,
        ));
        assert!(app.apply_plugin_label(
            TextVerticalAlign::Bottom,
            "ON",
            Some("#4ade80"),
            Some(12),
            None,
            true,
            true,
        ));
        assert!(app.resolved_slot(TextVerticalAlign::Top).is_drawn());
        assert_eq!(app.resolved_slot(TextVerticalAlign::Top).text, "light.living_room");
        assert!(!app.resolved_slot(TextVerticalAlign::Center).is_drawn());
        assert!(app.center_label.is_none());
        assert!(app.resolved_slot(TextVerticalAlign::Bottom).is_drawn());
        assert_eq!(app.resolved_slot(TextVerticalAlign::Bottom).text, "ON");
        assert_eq!(app.resolved_slot(TextVerticalAlign::Bottom).text_color, "#4ade80");

        // 2. User renames Top to "Living Room" -> Top is protected, Bottom keeps updating dynamically
        app.set_slot_text(TextVerticalAlign::Top, "Living Room".into(), true);
        assert!(!app.apply_plugin_label(
            TextVerticalAlign::Top,
            "light.living_room_renamed",
            None,
            None,
            None,
            true,
            true,
        ));
        assert_eq!(app.resolved_slot(TextVerticalAlign::Top).text, "Living Room");

        assert!(app.apply_plugin_label(
            TextVerticalAlign::Bottom,
            "OFF",
            Some("#94a3b8"),
            Some(12),
            None,
            true,
            true,
        ));
        assert_eq!(app.resolved_slot(TextVerticalAlign::Bottom).text, "OFF");
        assert!(app.resolved_slot(TextVerticalAlign::Bottom).is_drawn());

        // 3. User explicitly hides Bottom via Inspector eye toggle -> future plugin updates stay hidden
        app.set_slot_visible_by_user(TextVerticalAlign::Bottom, false);
        assert!(!app.resolved_slot(TextVerticalAlign::Bottom).is_drawn());
        assert!(app.apply_plugin_label(
            TextVerticalAlign::Bottom,
            "ON",
            Some("#4ade80"),
            Some(12),
            None,
            true,
            true,
        ));
        assert_eq!(app.resolved_slot(TextVerticalAlign::Bottom).text, "ON");
        assert!(!app.resolved_slot(TextVerticalAlign::Bottom).visible);
        assert!(!app.resolved_slot(TextVerticalAlign::Bottom).is_drawn());

        // 4. Option 3 (`show_labels: false, editable_labels: true`) keeps labels hidden by default
        let mut opt3 = KeyAppearance::default();
        opt3.show_title = false;
        assert!(opt3.apply_plugin_label(
            TextVerticalAlign::Bottom,
            "ON",
            None,
            None,
            None,
            true,
            false,
        ));
        assert_eq!(opt3.resolved_slot(TextVerticalAlign::Bottom).text, "ON");
        assert!(!opt3.resolved_slot(TextVerticalAlign::Bottom).visible);
    }

    #[test]
    fn key_action_per_state_and_all_states_set_label_handles_multi_state_light_cleanly() {
        let mut action = KeyAction::new("com_dev_HA", "Home Assistant", "LightAction", "Light");
        let mut s0 = KeyAppearance::default();
        s0.show_title = false;
        let mut s1 = KeyAppearance::default();
        s1.show_title = false;
        action.appearance = s0.clone();
        action.states = vec![s0, s1];
        action.current_state = 0;

        // 1. Set shared Top name across all states in one call
        let (any, active) = action.apply_plugin_label(
            TextVerticalAlign::Top,
            "Living Room",
            None,
            Some(11),
            None,
            None,
            true,
            true,
            true,
        );
        assert!(any && active);
        assert_eq!(action.states[0].resolved_slot(TextVerticalAlign::Top).text, "Living Room");
        assert_eq!(action.states[1].resolved_slot(TextVerticalAlign::Top).text, "Living Room");
        assert!(action.states[0].resolved_slot(TextVerticalAlign::Top).is_drawn());
        assert!(action.states[1].resolved_slot(TextVerticalAlign::Top).is_drawn());

        // 2. Pre-populate State 0 (active) = "OFF" and State 1 (inactive) = "ON"
        let (any0, act0) = action.apply_plugin_label(
            TextVerticalAlign::Bottom,
            "OFF",
            Some("#94a3b8"),
            Some(12),
            None,
            Some(0),
            false,
            true,
            true,
        );
        assert!(any0 && act0);

        let (any1, act1) = action.apply_plugin_label(
            TextVerticalAlign::Bottom,
            "ON",
            Some("#4ade80"),
            Some(12),
            None,
            Some(1),
            false,
            true,
            true,
        );
        assert!(any1);
        assert!(!act1, "updating inactive State 1 must not claim active-state redraw");
        assert_eq!(action.appearance.resolved_slot(TextVerticalAlign::Bottom).text, "OFF");
        assert_eq!(action.states[1].resolved_slot(TextVerticalAlign::Bottom).text, "ON");

        // 3. Switching active state to 1 immediately shows "Living Room" (Top) + "ON" (Bottom, green)
        action.set_active_state(1);
        assert_eq!(action.appearance.resolved_slot(TextVerticalAlign::Top).text, "Living Room");
        assert_eq!(action.appearance.resolved_slot(TextVerticalAlign::Bottom).text, "ON");
        assert_eq!(action.appearance.resolved_slot(TextVerticalAlign::Bottom).text_color, "#4ade80");

        // 4. Out-of-bounds state index is safely ignored
        assert_eq!(
            action.apply_plugin_label(
                TextVerticalAlign::Center,
                "Oops",
                None,
                None,
                None,
                Some(5),
                false,
                true,
                true,
            ),
            (false, false)
        );
    }
}
