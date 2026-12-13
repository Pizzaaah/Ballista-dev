use super::action::KeyAction;
use super::device::DeviceKind;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchscreenSwipeMode {
    #[default]
    SwitchPages,
    SendToAction,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageWallpaperMode {
    /// Covers only the button grid (leaves the Touch Strip independent on SD+ / SD+ XL).
    GridOnly,
    /// Covers both the button grid and the Touch Strip as one continuous image on SD+ / SD+ XL.
    /// Automatically treated as `GridOnly` on all other Stream Deck models.
    #[default]
    GridAndTouchStrip,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page {
    pub id: usize,
    pub name: String,
    pub keys: HashMap<usize, KeyAction>,
    #[serde(default)]
    pub dial_actions: HashMap<usize, KeyAction>,
    #[serde(default)]
    pub touchscreen_action: Option<KeyAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touchscreen_swipe_mode: Option<TouchscreenSwipeMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallpaper_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallpaper_mode: Option<PageWallpaperMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallpaper_dim: Option<u8>,
}

impl Page {
    pub fn new(id: usize) -> Self {
        Self {
            id,
            name: format!("Page {}", id + 1),
            keys: HashMap::new(),
            dial_actions: HashMap::new(),
            touchscreen_action: None,
            touchscreen_swipe_mode: None,
            wallpaper_path: None,
            wallpaper_mode: None,
            wallpaper_dim: None,
        }
    }

    /// Returns the configured page wallpaper file path when non-empty.
    pub fn effective_wallpaper_path(&self) -> Option<&str> {
        self.wallpaper_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }

    /// Resolves the effective wallpaper coverage mode for `kind`.
    /// Only Stream Deck + and Stream Deck + XL can cover the Touch Strip; all other decks use `GridOnly`.
    pub fn effective_wallpaper_mode(&self, kind: DeviceKind) -> PageWallpaperMode {
        if !kind.has_touchscreen() {
            return PageWallpaperMode::GridOnly;
        }
        self.wallpaper_mode
            .unwrap_or(PageWallpaperMode::GridAndTouchStrip)
    }

    /// Returns the clamped background dim percentage (`0..=80`).
    pub fn effective_wallpaper_dim(&self) -> u8 {
        self.wallpaper_dim.unwrap_or(0).min(80)
    }

    /// Returns `true` when an explicit Touch Strip wallpaper image or solid strip `bg_color`
    /// is configured in the Touchscreen Inspector (takes priority over the page wallpaper's strip slice).
    pub fn has_explicit_touch_strip_backdrop(&self) -> bool {
        self.touchscreen_action.as_ref().is_some_and(|act| {
            let app = act.active_appearance();
            let has_img = app
                .icon_path
                .as_deref()
                .map(str::trim)
                .is_some_and(|p| !p.is_empty() && std::path::Path::new(p).exists());
            let has_bg = app
                .bg_color
                .as_deref()
                .map(str::trim)
                .is_some_and(|c| !c.is_empty());
            has_img || has_bg
        })
    }

    /// Returns `true` when this page's wallpaper should paint the Touch Strip slice on `kind`.
    pub fn uses_page_wallpaper_on_touch_strip(&self, kind: DeviceKind) -> bool {
        kind.has_touchscreen()
            && self.effective_wallpaper_path().is_some()
            && self.effective_wallpaper_mode(kind) == PageWallpaperMode::GridAndTouchStrip
            && !self.has_explicit_touch_strip_backdrop()
    }

    /// Returns `true` when an interactive panoramic Touch Strip plugin action is installed on this page.
    /// Plain wallpaper/swipe-only `"system"` placeholder entries return `false`.
    pub fn has_touch_strip_action(&self) -> bool {
        self.touchscreen_action
            .as_ref()
            .is_some_and(|a| !a.plugin_id.is_empty() && a.plugin_id != "system")
    }

    /// Resolves the effective Touch Strip horizontal swipe behavior while preserving full
    /// backwards compatibility with legacy `touchscreen_action.action_id == "disabled"` profiles.
    pub fn effective_touchscreen_swipe_mode(&self) -> TouchscreenSwipeMode {
        if let Some(mode) = self.touchscreen_swipe_mode {
            return mode;
        }
        if self
            .touchscreen_action
            .as_ref()
            .is_some_and(|a| a.plugin_id == "system" && a.action_id == "disabled")
        {
            return TouchscreenSwipeMode::Disabled;
        }
        TouchscreenSwipeMode::SwitchPages
    }

    /// Clears an assigned Touch Strip plugin action while preserving any user-configured
    /// Touch Strip wallpaper image or background color.
    pub fn clear_touch_strip_action_preserving_wallpaper(&mut self) {
        let preserved_bg = self
            .touchscreen_action
            .as_ref()
            .and_then(|a| a.active_appearance().bg_color.clone());
        let preserved_wallpaper = self
            .touchscreen_action
            .as_ref()
            .and_then(|a| a.active_appearance().icon_path.clone())
            .filter(|p| !p.is_empty());

        if preserved_bg.is_some() || preserved_wallpaper.is_some() {
            let mut placeholder = KeyAction::new("system", "System", "touchscreen", "");
            placeholder.appearance.vertical_align = crate::models::TextVerticalAlign::Center;
            placeholder.appearance.bg_color = preserved_bg.clone();
            placeholder.appearance.icon_path = preserved_wallpaper.clone();
            if let Some(st) = placeholder.states.first_mut() {
                st.vertical_align = crate::models::TextVerticalAlign::Center;
                st.bg_color = preserved_bg;
                st.icon_path = preserved_wallpaper;
            }
            self.touchscreen_action = Some(placeholder);
        } else {
            self.touchscreen_action = None;
        }
        if self.touchscreen_swipe_mode == Some(TouchscreenSwipeMode::SendToAction) {
            self.touchscreen_swipe_mode = Some(TouchscreenSwipeMode::SwitchPages);
        }
    }

    pub fn get_or_create_key(&mut self, key_idx: usize) -> &mut KeyAction {
        self.keys
            .entry(key_idx)
            .or_insert_with(|| KeyAction::new("system", "System", "custom", ""))
    }

    pub fn get_or_create_dial(&mut self, dial_idx: usize) -> &mut KeyAction {
        self.dial_actions.entry(dial_idx).or_insert_with(|| {
            let mut a = KeyAction::new("system", "System", "dial", "");
            a.appearance.vertical_align = crate::models::TextVerticalAlign::Center;
            a
        })
    }

    pub fn get_or_create_touchscreen(&mut self) -> &mut KeyAction {
        if self.touchscreen_action.is_none() {
            let mut a = KeyAction::new("system", "System", "touchscreen", "");
            a.appearance.vertical_align = crate::models::TextVerticalAlign::Center;
            self.touchscreen_action = Some(a);
        }
        self.touchscreen_action.as_mut().unwrap()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default = "default_device_kind")]
    pub device_kind: DeviceKind,
    pub current_page_idx: usize,
    pub pages: Vec<Page>,
    /// Nested folder pages keyed by folder UUID (Page 1 of each folder; flat map allows unlimited nesting)
    #[serde(default)]
    pub folders: HashMap<String, Page>,
    /// Additional pages (Pages 2..10) inside multi-page folders, keyed by folder UUID.
    /// Stored separately from `folders` for 100% forwards & backwards compatibility with existing profiles.json.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub folder_extra_pages: HashMap<String, Vec<Page>>,
    /// Folder UUIDs where "Slide on touch strip to exit folder" is enabled (hides Key 0 Back button
    /// so slot 1 can hold a regular action, exiting via touch strip swipe on Stream Deck + / + XL).
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub swipe_exit_folders: HashSet<String>,
    /// Transient runtime folder navigation stack: Vec<(folder_id, display_name)>
    #[serde(skip)]
    pub folder_stack: Vec<(String, String)>,
    /// Transient runtime active page index per folder currently on `folder_stack`
    #[serde(skip)]
    pub folder_page_indices: HashMap<String, usize>,
}

fn make_folder_back_key() -> KeyAction {
    let mut back = KeyAction::new(
        crate::native_sdk::BALLISTA_CORE_PLUGIN_ID,
        crate::native_sdk::BALLISTA_CORE_PLUGIN_NAME,
        "ballista.folder_back",
        "Back",
    );
    back.appearance.title = "Back".to_string();
    back.appearance.show_title = true;
    if let Some(st) = back.states.first_mut() {
        st.title = "Back".to_string();
        st.show_title = true;
    }
    back
}

fn default_device_kind() -> DeviceKind {
    DeviceKind::StreamDeckPlus
}

fn is_default_page_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return true;
    }
    trimmed
        .strip_prefix("Page ")
        .map(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or(false)
}

impl Profile {
    pub fn new_for_device(name: impl Into<String>, device_kind: DeviceKind) -> Self {
        Self {
            id: glib::uuid_string_random().to_string(),
            name: name.into(),
            device_kind,
            current_page_idx: 0,
            pages: vec![Page::new(0)],
            folders: HashMap::new(),
            folder_extra_pages: HashMap::new(),
            swipe_exit_folders: HashSet::new(),
            folder_stack: Vec::new(),
            folder_page_indices: HashMap::new(),
        }
    }

    fn current_folder_id(&self) -> Option<&str> {
        self.folder_stack.last().map(|(fid, _)| fid.as_str())
    }

    fn folder_page_count(&self, fid: &str) -> usize {
        if !self.folders.contains_key(fid) {
            return 0;
        }
        1 + self
            .folder_extra_pages
            .get(fid)
            .map(|v| v.len())
            .unwrap_or(0)
    }

    fn folder_page_ref(&self, fid: &str, idx: usize) -> Option<&Page> {
        if idx == 0 {
            self.folders.get(fid)
        } else {
            self.folder_extra_pages
                .get(fid)
                .and_then(|v| v.get(idx - 1))
        }
    }

    fn folder_page_mut(&mut self, fid: &str, idx: usize) -> Option<&mut Page> {
        if idx == 0 {
            self.folders.get_mut(fid)
        } else {
            self.folder_extra_pages
                .get_mut(fid)
                .and_then(|v| v.get_mut(idx - 1))
        }
    }

    /// Number of pages in the active navigation context (current Folder if inside one, else top-level pages).
    pub fn active_pages_len(&self) -> usize {
        if let Some(fid) = self.current_folder_id() {
            self.folder_page_count(fid).max(1)
        } else {
            self.pages.len().max(1)
        }
    }

    /// Active 0-based page index in the current navigation context (Folder page or top-level page).
    pub fn active_page_idx(&self) -> usize {
        if let Some(fid) = self.current_folder_id() {
            let count = self.folder_page_count(fid).max(1);
            self.folder_page_indices
                .get(fid)
                .copied()
                .unwrap_or(0)
                .min(count - 1)
        } else {
            self.current_page_idx
                .min(self.pages.len().saturating_sub(1))
        }
    }

    /// Display name of page `idx` in the active navigation context (Folder page or top-level page).
    pub fn active_page_display_name(&self, idx: usize) -> String {
        if let Some(fid) = self.current_folder_id() {
            match self.folder_page_ref(fid, idx) {
                Some(pg) if !is_default_page_name(&pg.name) => pg.name.trim().to_string(),
                _ => format!("Page {}", idx + 1),
            }
        } else {
            self.page_display_name(idx)
        }
    }

    /// Returns the user-configured custom name for page `idx` in the active navigation context,
    /// or `None` when the page uses a default `"Page N"` / blank name.
    pub fn active_page_custom_name(&self, idx: usize) -> Option<String> {
        let pg = self.active_page_ref(idx)?;
        if is_default_page_name(&pg.name) {
            None
        } else {
            Some(pg.name.trim().to_string())
        }
    }

    pub fn current_page(&self) -> Option<&Page> {
        if let Some(fid) = self.current_folder_id() {
            let idx = self.active_page_idx();
            if let Some(folder_page) = self.folder_page_ref(fid, idx) {
                return Some(folder_page);
            }
        }
        self.pages.get(self.current_page_idx)
    }

    pub fn current_page_mut(&mut self) -> Option<&mut Page> {
        if let Some(fid) = self.current_folder_id().map(|s| s.to_string()) {
            let idx = self.active_page_idx();
            if self.folder_page_ref(&fid, idx).is_some() {
                return self.folder_page_mut(&fid, idx);
            }
        }
        self.pages.get_mut(self.current_page_idx)
    }

    pub fn is_in_folder(&self) -> bool {
        !self.folder_stack.is_empty()
    }

    pub fn folder_breadcrumb(&self) -> String {
        let mut parts = vec![self.page_display_name(self.current_page_idx)];
        for (_, name) in &self.folder_stack {
            parts.push(name.clone());
        }
        parts.join("  ›  ")
    }

    pub fn is_folder_swipe_exit(&self, folder_id: &str) -> bool {
        self.swipe_exit_folders.contains(folder_id)
    }

    pub fn is_current_folder_swipe_exit(&self) -> bool {
        self.current_folder_id()
            .map(|fid| self.swipe_exit_folders.contains(fid))
            .unwrap_or(false)
    }

    /// Toggles "Slide on touch strip to exit folder" for `folder_id`.
    /// - When enabled: removes `ballista.folder_back` across all pages of that folder so Key 0 is freed.
    /// - When disabled: restores `ballista.folder_back` on Key 0 if empty, or the first empty key (non-destructive).
    pub fn set_folder_swipe_exit(&mut self, folder_id: &str, enabled: bool) -> bool {
        let changed = if enabled {
            self.swipe_exit_folders.insert(folder_id.to_string())
        } else {
            self.swipe_exit_folders.remove(folder_id)
        };
        let total_keys = self.device_kind.total_keys().max(1);

        let sync_page_back = |pg: &mut Page| {
            if enabled {
                pg.keys.retain(|_, a| a.action_id != "ballista.folder_back");
            } else {
                let has_back = pg.keys.values().any(|a| a.action_id == "ballista.folder_back");
                if !has_back {
                    if !pg.keys.contains_key(&0) {
                        pg.keys.insert(0, make_folder_back_key());
                    } else if let Some(empty_k) = (0..total_keys).find(|k| !pg.keys.contains_key(k)) {
                        pg.keys.insert(empty_k, make_folder_back_key());
                    }
                }
            }
        };

        if let Some(first_pg) = self.folders.get_mut(folder_id) {
            sync_page_back(first_pg);
        }
        if let Some(extras) = self.folder_extra_pages.get_mut(folder_id) {
            for pg in extras.iter_mut() {
                sync_page_back(pg);
            }
        }
        changed
    }

    /// Handles a touch-strip horizontal swipe (`is_right == true` = swipe right / previous,
    /// `is_right == false` = swipe left / next).
    /// When inside a folder with `slide_to_exit` enabled:
    /// - 1-page folder: swiping either direction exits the folder immediately.
    /// - Multi-page folder (2+ pages): swipe left/right flips folder pages, and swiping right on Page 1 exits.
    pub fn handle_touch_swipe(&mut self, is_right: bool) -> bool {
        if self.is_current_folder_swipe_exit() {
            let total = self.active_pages_len();
            let cur = self.active_page_idx();
            if total <= 1 || (is_right && cur == 0) {
                return self.exit_folder();
            }
        }
        if is_right {
            self.prev_page()
        } else {
            self.next_page()
        }
    }

    pub fn enter_folder(&mut self, folder_id: &str, folder_name: &str) {
        let swipe_exit = self.is_folder_swipe_exit(folder_id);
        let page = self
            .folders
            .entry(folder_id.to_string())
            .or_insert_with(|| Page::new(0));
        if swipe_exit {
            page.keys.retain(|_, a| a.action_id != "ballista.folder_back");
        } else {
            // Always ensure Key 0 is the native Back button unless swipe-to-exit is enabled
            let has_back = page
                .keys
                .values()
                .any(|a| a.action_id == "ballista.folder_back");
            if !has_back && !page.keys.contains_key(&0) {
                page.keys.insert(0, make_folder_back_key());
            }
        }
        self.folder_page_indices
            .insert(folder_id.to_string(), 0);
        self.folder_stack
            .push((folder_id.to_string(), folder_name.to_string()));
    }

    pub fn exit_folder(&mut self) -> bool {
        if let Some((fid, _)) = self.folder_stack.pop() {
            self.folder_page_indices.remove(&fid);
            true
        } else {
            false
        }
    }

    /// Ensures all top-level and folder pages have sequential 0-based `id`s and that auto-generated
    /// `"Page N"` names stay 1:1 with their 1-based position (preserving custom page names).
    pub fn normalize_pages(&mut self) -> bool {
        let mut changed = false;
        if self.pages.is_empty() {
            self.pages.push(Page::new(0));
            self.current_page_idx = 0;
            return true;
        }
        for (i, pg) in self.pages.iter_mut().enumerate() {
            if pg.id != i {
                pg.id = i;
                changed = true;
            }
            if is_default_page_name(&pg.name) {
                let expected = format!("Page {}", i + 1);
                if pg.name != expected {
                    pg.name = expected;
                    changed = true;
                }
            }
        }
        if self.current_page_idx >= self.pages.len() {
            self.current_page_idx = self.pages.len() - 1;
            changed = true;
        }

        // Normalize folder pages (Page 1 in `folders`, Pages 2..10 in `folder_extra_pages`)
        for (fid, first_pg) in self.folders.iter_mut() {
            if first_pg.id != 0 {
                first_pg.id = 0;
                changed = true;
            }
            if is_default_page_name(&first_pg.name) && first_pg.name != "Page 1" {
                first_pg.name = "Page 1".to_string();
                changed = true;
            }
            if let Some(extras) = self.folder_extra_pages.get_mut(fid) {
                for (offset, pg) in extras.iter_mut().enumerate() {
                    let idx = offset + 1;
                    if pg.id != idx {
                        pg.id = idx;
                        changed = true;
                    }
                    if is_default_page_name(&pg.name) {
                        let expected = format!("Page {}", idx + 1);
                        if pg.name != expected {
                            pg.name = expected;
                            changed = true;
                        }
                    }
                }
            }
        }
        self.folder_extra_pages
            .retain(|fid, v| self.folders.contains_key(fid) && !v.is_empty());

        changed
    }

    pub fn page_display_name(&self, idx: usize) -> String {
        match self.pages.get(idx) {
            Some(pg) if !is_default_page_name(&pg.name) => pg.name.trim().to_string(),
            _ => format!("Page {}", idx + 1),
        }
    }

    /// Returns a reference to page `idx` in the active navigation context (Folder page or top-level page).
    pub fn active_page_ref(&self, idx: usize) -> Option<&Page> {
        if let Some(fid) = self.current_folder_id() {
            self.folder_page_ref(fid, idx)
        } else {
            self.pages.get(idx)
        }
    }

    /// Returns a mutable reference to page `idx` in the active navigation context (Folder page or top-level page).
    pub fn active_page_mut(&mut self, idx: usize) -> Option<&mut Page> {
        if let Some(fid) = self.current_folder_id().map(|s| s.to_string()) {
            self.folder_page_mut(&fid, idx)
        } else {
            self.pages.get_mut(idx)
        }
    }

    /// Renames page `idx` in the active navigation context (top-level or folder page).
    /// Empty names fall back to `"Page N"`.
    pub fn rename_page_at(&mut self, idx: usize, name: &str) -> bool {
        if idx >= self.active_pages_len() {
            return false;
        }
        let trimmed = name.trim();
        let next = if trimmed.is_empty() {
            format!("Page {}", idx + 1)
        } else {
            trimmed.to_string()
        };
        let Some(pg) = self.active_page_mut(idx) else {
            return false;
        };
        if pg.name == next {
            return false;
        }
        pg.name = next;
        true
    }

    /// Returns `(wallpaper_path, effective_mode, dim_pct)` for page `idx` in the active context.
    pub fn active_page_wallpaper(&self, idx: usize) -> (Option<String>, PageWallpaperMode, u8) {
        let Some(pg) = self.active_page_ref(idx) else {
            return (
                None,
                if self.device_kind.has_touchscreen() {
                    PageWallpaperMode::GridAndTouchStrip
                } else {
                    PageWallpaperMode::GridOnly
                },
                0,
            );
        };
        (
            pg.effective_wallpaper_path().map(str::to_string),
            pg.effective_wallpaper_mode(self.device_kind),
            pg.effective_wallpaper_dim(),
        )
    }

    /// Updates page wallpaper settings on page `idx` in the active navigation context (top-level or folder).
    /// Returns `true` when any wallpaper setting actually changed.
    pub fn set_page_wallpaper_at(
        &mut self,
        idx: usize,
        path: Option<String>,
        mode: PageWallpaperMode,
        dim: u8,
    ) -> bool {
        if idx >= self.active_pages_len() {
            return false;
        }
        let kind = self.device_kind;
        let next_path = path
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let next_mode = if next_path.is_some() && kind.has_touchscreen() {
            Some(mode)
        } else {
            None
        };
        let next_dim = if next_path.is_some() {
            let clamped = dim.min(80);
            if clamped == 0 { None } else { Some(clamped) }
        } else {
            None
        };

        let Some(pg) = self.active_page_mut(idx) else {
            return false;
        };
        if pg.wallpaper_path == next_path
            && pg.wallpaper_mode == next_mode
            && pg.wallpaper_dim == next_dim
        {
            return false;
        }
        pg.wallpaper_path = next_path;
        pg.wallpaper_mode = next_mode;
        pg.wallpaper_dim = next_dim;
        true
    }

    /// Renames the currently displayed page (top-level or folder page).
    /// Empty names fall back to `"Page N"`.
    #[cfg(test)]
    pub fn rename_current_page(&mut self, name: &str) -> bool {
        let idx = self.active_page_idx();
        self.rename_page_at(idx, name)
    }

    /// Adds a new page (up to 10 max) inside the current Folder when navigated into one,
    /// or adds a new top-level page otherwise. New folder pages auto-populate Key 0 with Back.
    pub fn add_page(&mut self) -> Option<usize> {
        if let Some(fid) = self.current_folder_id().map(|s| s.to_string()) {
            let count = self.folder_page_count(&fid);
            if count == 0 || count >= 10 {
                return None; // Limit to 10 pages max inside folders too
            }
            let mut new_pg = Page::new(count);
            if !self.is_folder_swipe_exit(&fid) {
                new_pg.keys.insert(0, make_folder_back_key());
            }
            self.folder_extra_pages
                .entry(fid.clone())
                .or_default()
                .push(new_pg);
            self.folder_page_indices.insert(fid, count);
            self.normalize_pages();
            return Some(count);
        }

        if self.pages.len() >= 10 {
            return None; // Limit to 10 pages max
        }
        self.folder_stack.clear();
        self.folder_page_indices.clear();
        let new_id = self.pages.len();
        self.pages.push(Page::new(new_id));
        self.current_page_idx = new_id;
        self.normalize_pages();
        Some(new_id)
    }

    /// Removes page `idx` in the active navigation context (Folder page or top-level page),
    /// preserving at least 1 page, adjusting the active page index cleanly,
    /// and pruning any folder trees that become unreferenced.
    pub fn remove_page_at(&mut self, idx: usize) -> bool {
        let total = self.active_pages_len();
        if idx >= total || total <= 1 {
            return false;
        }
        let old_folder_ids = self
            .active_page_ref(idx)
            .map(collect_page_folder_ids)
            .unwrap_or_default();

        if let Some(fid) = self.current_folder_id().map(|s| s.to_string()) {
            let cur = self.active_page_idx();
            if idx == 0 {
                if let Some(extras) = self.folder_extra_pages.get_mut(&fid) {
                    if !extras.is_empty() {
                        let next_first = extras.remove(0);
                        self.folders.insert(fid.clone(), next_first);
                    }
                }
            } else if let Some(extras) = self.folder_extra_pages.get_mut(&fid) {
                if idx - 1 < extras.len() {
                    extras.remove(idx - 1);
                }
            }
            let new_count = self.folder_page_count(&fid).max(1);
            let new_cur = if idx < cur {
                cur - 1
            } else {
                cur.min(new_count - 1)
            };
            self.folder_page_indices.insert(fid, new_cur);
            self.normalize_pages();
            for old_fid in old_folder_ids {
                self.prune_folder_tree_if_unreferenced(&old_fid);
            }
            return true;
        }

        let cur = self.current_page_idx;
        self.folder_stack.clear();
        self.folder_page_indices.clear();
        self.pages.remove(idx);
        self.current_page_idx = if idx < cur {
            cur - 1
        } else {
            cur.min(self.pages.len().saturating_sub(1))
        };
        self.normalize_pages();
        for old_fid in old_folder_ids {
            self.prune_folder_tree_if_unreferenced(&old_fid);
        }
        true
    }

    /// Removes the current page inside the active Folder (preserving at least 1 page),
    /// or removes the current top-level page otherwise. Refused if locked.
    #[cfg(test)]
    pub fn remove_current_page(&mut self) -> bool {
        let idx = self.active_page_idx();
        self.remove_page_at(idx)
    }

    /// Captures a self-contained app-wide clipboard snapshot of page `idx` in the active
    /// navigation context (including all keys, dials, touch strip action, and nested folder trees).
    pub fn copy_page_at(&self, idx: usize) -> Option<PageClipboardEntry> {
        let pg = self.active_page_ref(idx)?.clone();
        let mut folder_trees = HashMap::new();
        for fid in collect_page_folder_ids(&pg) {
            if let Some(tree) = self.snapshot_folder_tree(&fid) {
                folder_trees.insert(fid, tree);
            }
        }
        Some(PageClipboardEntry {
            page: pg,
            source_name: self.active_page_display_name(idx),
            folder_trees,
        })
    }

    /// Deep-materializes a `PageClipboardEntry` for this profile's hardware layout and
    /// destination context (`into_folder_id == None` for top-level pages, `Some(fid)` for folder pages).
    fn materialize_page_contents(
        &mut self,
        entry: &PageClipboardEntry,
        into_folder_id: Option<&str>,
    ) -> Page {
        let mut folder_id_map: HashMap<String, String> = HashMap::new();
        let has_touch = self.device_kind.has_touchscreen();

        for tree in entry.folder_trees.values() {
            for old_fid in tree.folders.keys() {
                folder_id_map
                    .entry(old_fid.clone())
                    .or_insert_with(|| glib::uuid_string_random().to_string());
            }
            folder_id_map
                .entry(tree.root_folder_id.clone())
                .or_insert_with(|| glib::uuid_string_random().to_string());
        }

        let mut inserted_old_fids: HashSet<String> = HashSet::new();
        for tree in entry.folder_trees.values() {
            for (old_fid, old_page_1) in &tree.folders {
                if !inserted_old_fids.insert(old_fid.clone()) {
                    continue;
                }
                let new_fid = folder_id_map[old_fid].clone();
                let cloned_first =
                    clone_page_with_fresh_ids(old_page_1, &folder_id_map, has_touch);
                self.folders.insert(new_fid.clone(), cloned_first);

                if let Some(old_extras) = tree.folder_extra_pages.get(old_fid) {
                    if !old_extras.is_empty() {
                        let cloned_extras: Vec<Page> = old_extras
                            .iter()
                            .map(|pg| clone_page_with_fresh_ids(pg, &folder_id_map, has_touch))
                            .collect();
                        self.folder_extra_pages
                            .insert(new_fid.clone(), cloned_extras);
                    }
                }

                if tree.swipe_exit_folders.contains(old_fid) {
                    if has_touch {
                        self.swipe_exit_folders.insert(new_fid);
                    } else {
                        self.set_folder_swipe_exit(&new_fid, false);
                    }
                }
            }
        }

        let mut cloned = clone_page_with_fresh_ids(&entry.page, &folder_id_map, has_touch);

        // Clamp keys, dials, and touchscreen to destination hardware capabilities
        let total_keys = self.device_kind.total_keys();
        cloned.keys.retain(|&k, _| k < total_keys);

        let dial_count = self.device_kind.dial_count();
        if dial_count == 0 {
            cloned.dial_actions.clear();
        } else {
            cloned.dial_actions.retain(|&d, _| d < dial_count);
        }

        if !has_touch {
            cloned.touchscreen_action = None;
            cloned.touchscreen_swipe_mode = None;
        }

        // Enforce folder Back key invariants across top-level <-> folder pastes
        match into_folder_id {
            None => {
                cloned
                    .keys
                    .retain(|_, a| a.action_id != "ballista.folder_back");
            }
            Some(fid) => {
                if self.is_folder_swipe_exit(fid) {
                    cloned
                        .keys
                        .retain(|_, a| a.action_id != "ballista.folder_back");
                } else {
                    let has_back = cloned
                        .keys
                        .values()
                        .any(|a| a.action_id == "ballista.folder_back");
                    if !has_back && total_keys > 0 {
                        if !cloned.keys.contains_key(&0) {
                            cloned.keys.insert(0, make_folder_back_key());
                        } else if let Some(empty_k) =
                            (0..total_keys).find(|k| !cloned.keys.contains_key(k))
                        {
                            cloned.keys.insert(empty_k, make_folder_back_key());
                        } else {
                            // Full top-level page pasted into a non-swipe-exit folder:
                            // ensure the user always has an exit key on Key 0.
                            cloned.keys.insert(0, make_folder_back_key());
                        }
                    }
                }
            }
        }

        cloned
    }

    /// Deep-duplicates page `idx` (inserting right after `idx` up to the 10-page cap)
    /// and switches active view to the new copy. Works for both top-level and folder pages.
    pub fn duplicate_page_at(&mut self, idx: usize) -> Option<usize> {
        let cur_fid = self.current_folder_id().map(|s| s.to_string());
        if let Some(ref fid) = cur_fid {
            let count = self.folder_page_count(fid);
            if count == 0 || count >= 10 || idx >= count {
                return None;
            }
        } else if self.pages.len() >= 10 || idx >= self.pages.len() {
            return None;
        }

        let entry = self.copy_page_at(idx)?;
        let mut dup = self.materialize_page_contents(&entry, cur_fid.as_deref());
        dup.name = make_duplicate_page_name(&entry.page.name);

        let insert_idx = idx + 1;
        if let Some(fid) = cur_fid {
            self.folder_extra_pages
                .entry(fid.clone())
                .or_default()
                .insert(insert_idx - 1, dup);
            self.folder_page_indices.insert(fid, insert_idx);
        } else {
            self.folder_stack.clear();
            self.folder_page_indices.clear();
            self.pages.insert(insert_idx, dup);
            self.current_page_idx = insert_idx;
        }
        self.normalize_pages();
        Some(insert_idx)
    }

    /// Replaces the contents (keys, dials, touch strip) of page `idx` with a deep clone of
    /// `entry`, switches active view to `idx`, and prunes any replaced folder trees.
    /// Preserves the destination page's existing name.
    pub fn paste_page_at(&mut self, idx: usize, entry: &PageClipboardEntry) -> bool {
        if idx >= self.active_pages_len() {
            return false;
        }
        let old_folder_ids = self
            .active_page_ref(idx)
            .map(collect_page_folder_ids)
            .unwrap_or_default();
        let cur_fid = self.current_folder_id().map(|s| s.to_string());
        let materialized = self.materialize_page_contents(entry, cur_fid.as_deref());

        let Some(dst) = self.active_page_mut(idx) else {
            return false;
        };
        dst.keys = materialized.keys;
        dst.dial_actions = materialized.dial_actions;
        dst.touchscreen_action = materialized.touchscreen_action;
        dst.touchscreen_swipe_mode = materialized.touchscreen_swipe_mode;

        if let Some(fid) = cur_fid {
            self.folder_page_indices.insert(fid, idx);
        } else {
            self.current_page_idx = idx;
        }
        self.normalize_pages();
        for old_fid in old_folder_ids {
            self.prune_folder_tree_if_unreferenced(&old_fid);
        }
        true
    }

    /// Switches to page `idx` within the active navigation context (stays inside Folder if in one).
    pub fn set_active_page(&mut self, idx: usize) -> bool {
        if let Some(fid) = self.current_folder_id().map(|s| s.to_string()) {
            let count = self.folder_page_count(&fid);
            if idx < count {
                let cur = self.active_page_idx();
                if cur == idx {
                    return false;
                }
                self.folder_page_indices.insert(fid, idx);
                return true;
            }
            return false;
        }
        self.set_page(idx)
    }

    /// Jumps to a top-level page `idx`, exiting any open folders (used by `Go to Page` actions).
    pub fn set_page(&mut self, idx: usize) -> bool {
        if idx < self.pages.len() {
            if self.current_page_idx == idx && self.folder_stack.is_empty() {
                return false;
            }
            self.folder_stack.clear();
            self.folder_page_indices.clear();
            self.current_page_idx = idx;
            true
        } else {
            false
        }
    }

    pub fn next_page(&mut self) -> bool {
        if let Some(fid) = self.current_folder_id().map(|s| s.to_string()) {
            let cur = self.active_page_idx();
            let count = self.folder_page_count(&fid);
            if cur + 1 < count {
                self.folder_page_indices.insert(fid, cur + 1);
                return true;
            }
            return false;
        }
        if self.current_page_idx + 1 < self.pages.len() {
            self.current_page_idx += 1;
            true
        } else {
            false
        }
    }

    pub fn prev_page(&mut self) -> bool {
        if let Some(fid) = self.current_folder_id().map(|s| s.to_string()) {
            let cur = self.active_page_idx();
            if cur > 0 {
                self.folder_page_indices.insert(fid, cur - 1);
                return true;
            }
            return false;
        }
        if self.current_page_idx > 0 {
            self.current_page_idx -= 1;
            true
        } else {
            false
        }
    }

    /// Captures a self-contained, immutable snapshot of `root_folder_id` and all nested
    /// folders reachable from it (including multi-page `folder_extra_pages` and `swipe_exit_folders`).
    pub fn snapshot_folder_tree(&self, root_folder_id: &str) -> Option<FolderTreeSnapshot> {
        if root_folder_id.is_empty() || !self.folders.contains_key(root_folder_id) {
            return None;
        }
        let mut folders = HashMap::new();
        let mut folder_extra_pages = HashMap::new();
        let mut swipe_exit_folders = HashSet::new();
        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();

        visited.insert(root_folder_id.to_string());
        queue.push_back(root_folder_id.to_string());

        while let Some(fid) = queue.pop_front() {
            let Some(first_pg) = self.folders.get(&fid) else {
                continue;
            };
            folders.insert(fid.clone(), first_pg.clone());
            if self.swipe_exit_folders.contains(&fid) {
                swipe_exit_folders.insert(fid.clone());
            }

            let extras = self.folder_extra_pages.get(&fid).cloned().unwrap_or_default();
            if !extras.is_empty() {
                folder_extra_pages.insert(fid.clone(), extras.clone());
            }

            for pg in std::iter::once(first_pg).chain(extras.iter()) {
                for act in pg
                    .keys
                    .values()
                    .chain(pg.dial_actions.values())
                    .chain(pg.touchscreen_action.iter())
                {
                    if let Some(child_fid) = action_folder_id(act) {
                        if self.folders.contains_key(&child_fid) && visited.insert(child_fid.clone()) {
                            queue.push_back(child_fid);
                        }
                    }
                }
            }
        }

        Some(FolderTreeSnapshot {
            root_folder_id: root_folder_id.to_string(),
            folders,
            folder_extra_pages,
            swipe_exit_folders,
        })
    }

    /// Creates an app-wide clipboard entry for `action` (deep-snapshotting its entire
    /// folder tree when `action` is a `ballista.folder` key).
    pub fn copy_slot_action(
        &self,
        action: &KeyAction,
        caps: crate::native_sdk::TargetCaps,
    ) -> SlotClipboardEntry {
        let folder_tree = action_folder_id(action)
            .and_then(|fid| self.snapshot_folder_tree(&fid));
        SlotClipboardEntry {
            action: action.clone(),
            caps,
            folder_tree,
        }
    }

    /// Materializes a ready-to-insert clone of `entry` for this profile:
    /// - Generates a fresh `KeyAction.uuid`
    /// - Regenerates Multi-Action `step_id`s (remapping `icon_step` / `icon_step_b`)
    /// - Deep-clones any attached `FolderTreeSnapshot` (including multi-page & nested folders)
    ///   with fresh folder UUIDs and fresh action/step IDs on every nested page.
    pub fn materialize_clipboard_action(&mut self, entry: &SlotClipboardEntry) -> KeyAction {
        let mut folder_id_map: HashMap<String, String> = HashMap::new();
        let has_touch = self.device_kind.has_touchscreen();

        if let Some(ref tree) = entry.folder_tree {
            for old_fid in tree.folders.keys() {
                folder_id_map.insert(old_fid.clone(), glib::uuid_string_random().to_string());
            }
            folder_id_map
                .entry(tree.root_folder_id.clone())
                .or_insert_with(|| glib::uuid_string_random().to_string());

            for (old_fid, old_page_1) in &tree.folders {
                let new_fid = folder_id_map[old_fid].clone();
                let cloned_first =
                    clone_page_with_fresh_ids(old_page_1, &folder_id_map, has_touch);
                self.folders.insert(new_fid.clone(), cloned_first);

                if let Some(old_extras) = tree.folder_extra_pages.get(old_fid) {
                    if !old_extras.is_empty() {
                        let cloned_extras: Vec<Page> = old_extras
                            .iter()
                            .map(|pg| clone_page_with_fresh_ids(pg, &folder_id_map, has_touch))
                            .collect();
                        self.folder_extra_pages.insert(new_fid.clone(), cloned_extras);
                    }
                }

                if tree.swipe_exit_folders.contains(old_fid) {
                    if has_touch {
                        self.swipe_exit_folders.insert(new_fid);
                    } else {
                        // Target deck lacks a touch strip: restore a non-destructive Back key
                        self.set_folder_swipe_exit(&new_fid, false);
                    }
                }
            }
        }

        clone_action_with_fresh_ids(&entry.action, &folder_id_map, has_touch)
    }

    /// Safely prunes `candidate_root_id` (and any nested descendants) when no longer referenced
    /// by any page or open folder stack entry in this profile.
    pub fn prune_folder_tree_if_unreferenced(&mut self, candidate_root_id: &str) {
        if candidate_root_id.is_empty() || !self.folders.contains_key(candidate_root_id) {
            return;
        }
        // Collect all folder IDs reachable from top-level pages or the active folder_stack
        let mut reachable: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();

        for (fid, _) in &self.folder_stack {
            if reachable.insert(fid.clone()) {
                queue.push_back(fid.clone());
            }
        }
        for pg in &self.pages {
            for act in pg
                .keys
                .values()
                .chain(pg.dial_actions.values())
                .chain(pg.touchscreen_action.iter())
            {
                if let Some(fid) = action_folder_id(act) {
                    if reachable.insert(fid.clone()) {
                        queue.push_back(fid);
                    }
                }
            }
        }
        while let Some(fid) = queue.pop_front() {
            if let Some(first_pg) = self.folders.get(&fid) {
                let extras = self.folder_extra_pages.get(&fid);
                let extra_iter = extras.into_iter().flat_map(|v| v.iter());
                for pg in std::iter::once(first_pg).chain(extra_iter) {
                    for act in pg
                        .keys
                        .values()
                        .chain(pg.dial_actions.values())
                        .chain(pg.touchscreen_action.iter())
                    {
                        if let Some(child_fid) = action_folder_id(act) {
                            if reachable.insert(child_fid.clone()) {
                                queue.push_back(child_fid);
                            }
                        }
                    }
                }
            }
        }

        if reachable.contains(candidate_root_id) {
            return;
        }

        // BFS from `candidate_root_id` and remove only unreachable nodes in its subtree
        let mut to_remove: HashSet<String> = HashSet::new();
        let mut rm_queue: VecDeque<String> = VecDeque::new();
        to_remove.insert(candidate_root_id.to_string());
        rm_queue.push_back(candidate_root_id.to_string());

        while let Some(fid) = rm_queue.pop_front() {
            if let Some(first_pg) = self.folders.get(&fid) {
                let extras = self.folder_extra_pages.get(&fid);
                let extra_iter = extras.into_iter().flat_map(|v| v.iter());
                for pg in std::iter::once(first_pg).chain(extra_iter) {
                    for act in pg
                        .keys
                        .values()
                        .chain(pg.dial_actions.values())
                        .chain(pg.touchscreen_action.iter())
                    {
                        if let Some(child_fid) = action_folder_id(act) {
                            if !reachable.contains(&child_fid) && to_remove.insert(child_fid.clone())
                            {
                                rm_queue.push_back(child_fid);
                            }
                        }
                    }
                }
            }
        }

        for fid in &to_remove {
            self.folders.remove(fid);
            self.folder_extra_pages.remove(fid);
            self.swipe_exit_folders.remove(fid);
            self.folder_page_indices.remove(fid);
        }
    }
}

/// Snapshot of a `ballista.folder` key's entire nested folder tree captured at Copy time.
#[derive(Debug, Clone)]
pub struct FolderTreeSnapshot {
    pub root_folder_id: String,
    pub folders: HashMap<String, Page>,
    pub folder_extra_pages: HashMap<String, Vec<Page>>,
    pub swipe_exit_folders: HashSet<String>,
}

/// App-wide clipboard entry for copying & pasting Keys and Dials across any connected deck,
/// profile, page, or folder.
#[derive(Debug, Clone)]
pub struct SlotClipboardEntry {
    pub action: KeyAction,
    pub caps: crate::native_sdk::TargetCaps,
    pub folder_tree: Option<FolderTreeSnapshot>,
}

/// App-wide clipboard entry for copying & pasting entire Pages (keys, dials, touch strip,
/// and all nested folder trees) across profiles, devices, and multi-page folders.
#[derive(Debug, Clone)]
pub struct PageClipboardEntry {
    pub page: Page,
    pub source_name: String,
    pub folder_trees: HashMap<String, FolderTreeSnapshot>,
}

fn collect_page_folder_ids(page: &Page) -> Vec<String> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for act in page
        .keys
        .values()
        .chain(page.dial_actions.values())
        .chain(page.touchscreen_action.iter())
    {
        if let Some(fid) = action_folder_id(act) {
            if seen.insert(fid.clone()) {
                ids.push(fid);
            }
        }
    }
    ids
}

fn make_duplicate_page_name(orig: &str) -> String {
    let trimmed = orig.trim();
    if is_default_page_name(trimmed) {
        return String::new();
    }
    const SUFFIX: &str = " Copy";
    const MAX_CHARS: usize = 32;
    let max_base = MAX_CHARS.saturating_sub(SUFFIX.chars().count());
    let base: String = trimmed.chars().take(max_base).collect();
    format!("{}{SUFFIX}", base.trim_end())
}

/// Returns the referenced `folder_id` if `action` is a `ballista.folder` key.
pub fn action_folder_id(action: &KeyAction) -> Option<String> {
    if action.action_id != "ballista.folder" {
        return None;
    }
    action
        .raw_settings
        .get("folder_id")
        .and_then(|v| v.as_str())
        .or_else(|| action.parameters.get("folder_id").map(|s| s.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Returns a concise, single-line user-facing label for an action (for context menus & toasts).
pub fn action_display_label(action: &KeyAction) -> String {
    let raw = if action.action_id == "ballista.folder" {
        action
            .raw_settings
            .get("folder_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("")
    } else {
        ""
    };

    let title = action.active_appearance().title.trim();
    let name = action.action_name.trim();
    let candidate = if !raw.is_empty() {
        raw
    } else if !title.is_empty() {
        title
    } else if !name.is_empty() {
        name
    } else {
        "Action"
    };

    let single_line: String = candidate
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = single_line.chars();
    let truncated: String = chars.by_ref().take(28).collect();
    if chars.next().is_some() {
        format!("{truncated}…")
    } else if truncated.is_empty() {
        "Action".to_string()
    } else {
        truncated
    }
}

fn regenerate_multi_action_steps(action: &mut KeyAction) {
    use crate::native_sdk::plugin::MultiActionStep;

    for (seq_key, icon_key) in [("steps", "icon_step"), ("steps_b", "icon_step_b")] {
        let Some(val) = action.raw_settings.get(seq_key).cloned() else {
            continue;
        };
        let Ok(mut steps) = serde_json::from_value::<Vec<MultiActionStep>>(val) else {
            continue;
        };
        let mut id_map: HashMap<String, String> = HashMap::new();
        for st in &mut steps {
            if let MultiActionStep::PluginAction { step_id, .. } = st {
                let new_id = MultiActionStep::generate_step_id();
                if !step_id.is_empty() {
                    id_map.insert(step_id.clone(), new_id.clone());
                }
                *step_id = new_id;
            }
        }
        if let Ok(serialized) = serde_json::to_value(&steps) {
            action.raw_settings.insert(seq_key.to_string(), serialized);
        }
        if let Some(old_icon_sid) = action
            .raw_settings
            .get(icon_key)
            .and_then(|v| v.as_str())
            .map(ToString::to_string)
        {
            if let Some(new_icon_sid) = id_map.get(&old_icon_sid) {
                action.raw_settings.insert(
                    icon_key.to_string(),
                    serde_json::Value::String(new_icon_sid.clone()),
                );
            }
        }
        if let Some(old_icon_sid) = action.parameters.get(icon_key).cloned() {
            if let Some(new_icon_sid) = id_map.get(&old_icon_sid) {
                action
                    .parameters
                    .insert(icon_key.to_string(), new_icon_sid.clone());
            }
        }
    }
}

/// Deep-clones `action` with a fresh `uuid`, fresh Multi-Action `step_id`s, and remapped
/// `folder_id` (normalizing `slide_to_exit` when targeting a non-touchscreen deck).
pub fn clone_action_with_fresh_ids(
    action: &KeyAction,
    folder_id_map: &HashMap<String, String>,
    target_has_touchscreen: bool,
) -> KeyAction {
    let mut cloned = action.clone();
    cloned.uuid = glib::uuid_string_random().to_string();

    if cloned.action_id == "ballista.multi_action" {
        regenerate_multi_action_steps(&mut cloned);
    }

    if cloned.action_id == "ballista.folder" {
        let old_fid = action_folder_id(&cloned);
        let new_fid = old_fid
            .as_deref()
            .and_then(|id| folder_id_map.get(id))
            .cloned()
            .unwrap_or_else(|| glib::uuid_string_random().to_string());
        cloned.raw_settings.insert(
            "folder_id".to_string(),
            serde_json::Value::String(new_fid.clone()),
        );
        if cloned.parameters.contains_key("folder_id") {
            cloned.parameters.insert("folder_id".to_string(), new_fid);
        }
        if !target_has_touchscreen {
            cloned
                .raw_settings
                .insert("slide_to_exit".to_string(), serde_json::Value::Bool(false));
        }
    }

    cloned
}

fn clone_page_with_fresh_ids(
    page: &Page,
    folder_id_map: &HashMap<String, String>,
    target_has_touchscreen: bool,
) -> Page {
    let mut cloned = page.clone();
    cloned.keys = page
        .keys
        .iter()
        .map(|(&k, act)| {
            (
                k,
                clone_action_with_fresh_ids(act, folder_id_map, target_has_touchscreen),
            )
        })
        .collect();
    cloned.dial_actions = page
        .dial_actions
        .iter()
        .map(|(&d, act)| {
            (
                d,
                clone_action_with_fresh_ids(act, folder_id_map, target_has_touchscreen),
            )
        })
        .collect();
    cloned.touchscreen_action = page
        .touchscreen_action
        .as_ref()
        .map(|act| clone_action_with_fresh_ids(act, folder_id_map, target_has_touchscreen));
    cloned
}

/// Persistent container for all device profiles & per-device active profile mappings.
/// Saved atomically to `~/.local/share/ballista/profiles.json` so Ballista can light up
/// every connected Stream Deck in <250ms immediately on desktop login.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProfileStore {
    pub profiles: Vec<Profile>,
    /// Maps stable device identifier (serial number or fallback device kind name) -> active profile ID
    #[serde(default)]
    pub active_by_device: HashMap<String, String>,
}

impl ProfileStore {
    pub fn store_path() -> PathBuf {
        glib::user_data_dir().join("ballista").join("profiles.json")
    }

    pub fn default_profiles() -> Vec<Profile> {
        vec![
            Profile::new_for_device("Default Profile", DeviceKind::StreamDeckPlus),
            Profile::new_for_device("Default Profile", DeviceKind::StreamDeckPlusXL),
            Profile::new_for_device("Default Profile", DeviceKind::StreamDeckXL),
            Profile::new_for_device("Default Profile", DeviceKind::StreamDeckMK2),
            Profile::new_for_device("Default Profile", DeviceKind::StreamDeckOriginal),
            Profile::new_for_device("Default Profile", DeviceKind::StreamDeckMini),
            Profile::new_for_device("Default Profile", DeviceKind::StreamDeckNeo),
            Profile::new_for_device("Default Profile", DeviceKind::StreamDeckPedal),
            Profile::new_for_device("Default Profile", DeviceKind::StreamDeckStudio),
        ]
    }

    /// Resets every profile to Page 1 (`current_page_idx = 0`) so Ballista always opens on Page 1.
    pub fn reset_startup_pages(&mut self) {
        for prof in &mut self.profiles {
            prof.current_page_idx = 0;
            prof.folder_stack.clear();
            prof.folder_page_indices.clear();
        }
    }

    pub fn load_or_default() -> Self {
        let path = Self::store_path();
        let mut store = if path.exists() {
            fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str::<Self>(&s).ok())
                .unwrap_or_default()
        } else {
            Self::default()
        };

        // Auto-heal any stale page IDs / duplicate "Page N" labels left by prior page deletions
        let mut healed_any = false;
        for prof in &mut store.profiles {
            healed_any |= prof.normalize_pages();
        }
        if healed_any && path.exists() {
            store.save();
        }

        // Page 1 is always the default page when Ballista starts / re-opens
        store.reset_startup_pages();

        // Ensure every DeviceKind has at least one profile available
        for default_p in Self::default_profiles() {
            if !store
                .profiles
                .iter()
                .any(|p| p.device_kind == default_p.device_kind)
            {
                store.profiles.push(default_p);
            }
        }

        store
    }

    /// Non-blocking latest-wins background persistence so page switches and live plugin updates
    /// never block the GTK main thread on JSON serialization or disk I/O.
    pub fn save_profiles_async(profiles: &[Profile], active_by_device: &HashMap<String, String>) {
        let store = Self {
            profiles: profiles.to_vec(),
            active_by_device: active_by_device.clone(),
        };
        let saver = ASYNC_PROFILE_SAVER.get_or_init(AsyncProfileSaver::start);
        let mut st = saver.state.lock().unwrap();
        st.pending = Some(store);
        saver.cv.notify_one();
    }

    /// Waits for any queued async profile save to finish writing to disk (called on graceful quit/suspend).
    pub fn flush_async_saves() {
        if let Some(saver) = ASYNC_PROFILE_SAVER.get() {
            let mut st = saver.state.lock().unwrap();
            while st.pending.is_some() || st.writing {
                st = saver.cv.wait(st).unwrap();
            }
        }
    }

    pub fn save(&self) {
        let _guard = PROFILE_FILE_WRITE_LOCK.lock().unwrap();
        let path = Self::store_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, &json).is_ok() {
                if let Err(e) = fs::rename(&tmp, &path) {
                    tracing::warn!("Atomic rename failed for profiles.json: {e}");
                    let _ = fs::write(&path, &json);
                }
            } else {
                let _ = fs::write(&path, &json);
            }
        }
    }

    /// Resolve the active profile for a specific device (by stable device key and kind)
    pub fn active_profile_for(&self, device_key: &str, kind: DeviceKind) -> Profile {
        if let Some(pid) = self.active_by_device.get(device_key) {
            if let Some(p) = self
                .profiles
                .iter()
                .find(|p| p.id == *pid && p.device_kind == kind)
            {
                return p.clone();
            }
        }
        self.profiles
            .iter()
            .find(|p| p.device_kind == kind)
            .cloned()
            .unwrap_or_else(|| Profile::new_for_device("Default Profile", kind))
    }
}

static PROFILE_FILE_WRITE_LOCK: Mutex<()> = Mutex::new(());
static ASYNC_PROFILE_SAVER: OnceLock<Arc<AsyncProfileSaver>> = OnceLock::new();

struct AsyncSaveState {
    pending: Option<ProfileStore>,
    writing: bool,
}

struct AsyncProfileSaver {
    state: Mutex<AsyncSaveState>,
    cv: Condvar,
}

impl AsyncProfileSaver {
    fn start() -> Arc<Self> {
        let saver = Arc::new(Self {
            state: Mutex::new(AsyncSaveState {
                pending: None,
                writing: false,
            }),
            cv: Condvar::new(),
        });
        let worker = saver.clone();
        std::thread::spawn(move || loop {
            let next = {
                let mut st = worker.state.lock().unwrap();
                while st.pending.is_none() {
                    st = worker.cv.wait(st).unwrap();
                }
                let item = st.pending.take();
                st.writing = true;
                item
            };
            if let Some(store) = next {
                store.save();
            }
            let mut st = worker.state.lock().unwrap();
            st.writing = false;
            worker.cv.notify_all();
        });
        saver
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_page_returns_false_when_already_on_same_page_outside_folder() {
        let mut prof = Profile::new_for_device("Test", DeviceKind::StreamDeckPlus);
        prof.add_page(); // now on page 1 (index 1)
        assert_eq!(prof.current_page_idx, 1);
        assert!(!prof.set_page(1)); // no-op when already on page 1
        assert!(prof.set_page(0));  // switches to page 0
        assert!(!prof.set_page(0)); // no-op when already on page 0

        // Entering a folder and clicking the underlying page chip should exit the folder and return true
        prof.enter_folder("folder-1", "My Folder");
        assert!(prof.is_in_folder());
        assert!(prof.set_page(0));
        assert!(!prof.is_in_folder());
    }

    #[test]
    fn remove_page_and_normalize_prevent_duplicate_page_names() {
        let mut prof = Profile::new_for_device("Test", DeviceKind::StreamDeckPlus);
        prof.add_page(); // Page 1, Page 2
        assert_eq!(prof.pages.len(), 2);

        // Delete Page 1 (index 0) and then add a new page -> must stay Page 1 & Page 2 (never Page 2 & Page 2!)
        assert!(prof.set_page(0));
        assert!(prof.remove_current_page());
        assert_eq!(prof.pages.len(), 1);
        assert_eq!(prof.pages[0].id, 0);
        assert_eq!(prof.pages[0].name, "Page 1");

        prof.add_page();
        assert_eq!(prof.pages.len(), 2);
        assert_eq!(prof.pages[0].id, 0);
        assert_eq!(prof.pages[0].name, "Page 1");
        assert_eq!(prof.pages[1].id, 1);
        assert_eq!(prof.pages[1].name, "Page 2");

        // Auto-heals already-corrupted saved profiles like [(id=1, "Page 2"), (id=1, "Page 2")]
        // while preserving genuine custom names.
        prof.pages[0].id = 1;
        prof.pages[0].name = "Page 2".into();
        prof.pages[1].id = 1;
        prof.pages[1].name = "Streaming".into();
        assert!(prof.normalize_pages());
        assert_eq!(prof.pages[0].id, 0);
        assert_eq!(prof.pages[0].name, "Page 1");
        assert_eq!(prof.pages[1].id, 1);
        assert_eq!(prof.pages[1].name, "Streaming");
        assert_eq!(prof.page_display_name(0), "Page 1");
        assert_eq!(prof.page_display_name(1), "Streaming");
    }

    #[test]
    fn page_naming_and_folder_breadcrumb_with_legacy_json_compat() {
        let mut prof = Profile::new_for_device("Test", DeviceKind::StreamDeckPlus);
        assert_eq!(prof.page_display_name(0), "Page 1");

        // Custom rename + breadcrumb reflection
        assert!(prof.rename_current_page("  SD+ Home  "));
        assert_eq!(prof.page_display_name(0), "SD+ Home");

        prof.enter_folder("f-obs", "OBS");
        assert_eq!(prof.folder_breadcrumb(), "SD+ Home  ›  OBS");
        prof.exit_folder();

        prof.add_page();
        assert_eq!(prof.pages.len(), 2);
        assert!(prof.set_page(0));
        assert!(prof.rename_current_page("   "));
        assert_eq!(prof.page_display_name(0), "Page 1");
        assert!(prof.remove_current_page());
        assert_eq!(prof.pages.len(), 1);

        // Legacy Page JSON containing `"locked": true` deserializes cleanly without errors
        let legacy_json = r#"{"id":0,"name":"Legacy","locked":true,"keys":{}}"#;
        let legacy: Page = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.name, "Legacy");
    }

    #[test]
    fn folders_support_up_to_ten_pages_with_back_key_naming_and_persistence() {
        let mut prof = Profile::new_for_device("Test", DeviceKind::StreamDeckPlus);
        prof.enter_folder("f-obs", "OBS");
        assert_eq!(prof.active_pages_len(), 1);
        assert_eq!(prof.active_page_idx(), 0);
        assert_eq!(prof.active_page_display_name(0), "Page 1");

        // Add pages up to the 10-page cap; 11th returns None
        for expected_idx in 1..10 {
            assert_eq!(prof.add_page(), Some(expected_idx));
            assert_eq!(prof.active_page_idx(), expected_idx);
            let pg = prof.current_page().expect("folder page should exist");
            assert_eq!(
                pg.keys.get(&0).map(|k| k.action_id.as_str()),
                Some("ballista.folder_back"),
                "every folder page must auto-populate Key 0 with Back"
            );
        }
        assert_eq!(prof.active_pages_len(), 10);
        assert_eq!(prof.add_page(), None);

        // Switching and renaming individual folder pages stays inside the folder
        assert!(prof.set_active_page(1));
        assert!(prof.is_in_folder());
        assert_eq!(prof.active_page_idx(), 1);
        assert!(prof.rename_current_page("OBS Audio"));
        assert_eq!(prof.active_page_display_name(1), "OBS Audio");

        assert!(prof.prev_page());
        assert_eq!(prof.active_page_idx(), 0);
        assert!(prof.next_page());
        assert_eq!(prof.active_page_idx(), 1);
        assert!(prof.set_active_page(0));

        // Deleting Folder Page 1 promotes Page 2 ("OBS Audio") cleanly to index 0
        assert!(prof.remove_current_page());
        assert_eq!(prof.active_pages_len(), 9);
        assert_eq!(prof.active_page_idx(), 0);
        assert_eq!(prof.active_page_display_name(0), "OBS Audio");

        // Serde round-trip persists extra folder pages cleanly
        let json = serde_json::to_string(&prof).unwrap();
        let mut restored: Profile = serde_json::from_str(&json).unwrap();
        restored.enter_folder("f-obs", "OBS");
        assert_eq!(restored.active_pages_len(), 9);
        assert_eq!(restored.active_page_display_name(0), "OBS Audio");
    }

    #[test]
    fn folder_slide_to_exit_frees_key_zero_restores_non_destructively_and_exits_on_swipe() {
        let mut prof = Profile::new_for_device("Test", DeviceKind::StreamDeckPlus);
        prof.enter_folder("f-plus", "Controls");
        assert!(prof.current_page().unwrap().keys.contains_key(&0));

        // Enabling slide-to-exit removes Back at Key 0 so slot 0 can hold a real action
        assert!(prof.set_folder_swipe_exit("f-plus", true));
        assert!(!prof.current_page().unwrap().keys.contains_key(&0));

        // 1-page folder: swipe either direction exits immediately
        assert!(prof.handle_touch_swipe(false)); // swipe left -> exits
        assert!(!prof.is_in_folder());
        prof.enter_folder("f-plus", "Controls");
        assert!(!prof.current_page().unwrap().keys.contains_key(&0));
        assert!(prof.handle_touch_swipe(true)); // swipe right -> exits
        assert!(!prof.is_in_folder());

        // Multi-page folder: new page leaves Key 0 open; left/right flips pages; swipe right on Page 1 exits
        prof.enter_folder("f-plus", "Controls");
        assert_eq!(prof.add_page(), Some(1));
        assert!(!prof.current_page().unwrap().keys.contains_key(&0));
        assert!(prof.handle_touch_swipe(true)); // Page 2 -> Page 1 (stays in folder)
        assert!(prof.is_in_folder());
        assert_eq!(prof.active_page_idx(), 0);
        assert!(prof.handle_touch_swipe(false)); // Page 1 -> Page 2
        assert_eq!(prof.active_page_idx(), 1);
        assert!(prof.handle_touch_swipe(true)); // Page 2 -> Page 1
        assert!(prof.handle_touch_swipe(true)); // Page 1 + swipe right -> exits folder!
        assert!(!prof.is_in_folder());

        // Place a real user action on Key 0, then disable slide-to-exit -> Key 0 is preserved & Back goes to Key 1
        prof.enter_folder("f-plus", "Controls");
        prof.current_page_mut().unwrap().keys.insert(
            0,
            KeyAction::new("test.plugin", "Test", "test.act", "My Key 0 Action"),
        );
        assert!(prof.set_folder_swipe_exit("f-plus", false));
        let pg0 = prof.current_page().unwrap();
        assert_eq!(pg0.keys.get(&0).map(|a| a.action_id.as_str()), Some("test.act"));
        assert_eq!(pg0.keys.get(&1).map(|a| a.action_id.as_str()), Some("ballista.folder_back"));
    }

    #[test]
    fn copy_and_materialize_clones_multi_action_with_fresh_ids_and_remapped_icon_steps() {
        use crate::native_sdk::plugin::MultiActionStep;

        let src_prof = Profile::new_for_device("Deck A", DeviceKind::StreamDeckXL);
        let mut dst_prof = Profile::new_for_device("Deck B", DeviceKind::StreamDeckPlus);

        let mut ma = KeyAction::new(
            crate::native_sdk::BALLISTA_CORE_PLUGIN_ID,
            crate::native_sdk::BALLISTA_CORE_PLUGIN_NAME,
            "ballista.multi_action",
            "Multi-Action",
        );
        ma.appearance.title = "Go Live".into();
        let steps_a = vec![MultiActionStep::PluginAction {
            step_id: "step_a1".into(),
            plugin_id: "com_oparada_BallistaOBS".into(),
            plugin_name: "OBS".into(),
            action_id: "com_oparada_BallistaOBS::SceneAction".into(),
            action_name: "Scene".into(),
            icon_name: "obs".into(),
            settings: HashMap::new(),
        }];
        let steps_b = vec![MultiActionStep::PluginAction {
            step_id: "step_b1".into(),
            plugin_id: "com_oparada_BallistaOBS".into(),
            plugin_name: "OBS".into(),
            action_id: "com_oparada_BallistaOBS::SceneAction".into(),
            action_name: "Scene B".into(),
            icon_name: "obs".into(),
            settings: HashMap::new(),
        }];
        ma.raw_settings
            .insert("steps".into(), serde_json::to_value(&steps_a).unwrap());
        ma.raw_settings
            .insert("steps_b".into(), serde_json::to_value(&steps_b).unwrap());
        ma.raw_settings
            .insert("icon_step".into(), serde_json::json!("step_a1"));
        ma.raw_settings
            .insert("icon_step_b".into(), serde_json::json!("step_b1"));

        let entry = src_prof.copy_slot_action(&ma, crate::native_sdk::TargetCaps::KEYS_ONLY);
        let pasted = dst_prof.materialize_clipboard_action(&entry);

        assert_ne!(pasted.uuid, ma.uuid);
        assert_eq!(pasted.appearance.title, "Go Live");

        let new_a: Vec<MultiActionStep> =
            serde_json::from_value(pasted.raw_settings["steps"].clone()).unwrap();
        let new_b: Vec<MultiActionStep> =
            serde_json::from_value(pasted.raw_settings["steps_b"].clone()).unwrap();

        let MultiActionStep::PluginAction { step_id: new_a_id, .. } = &new_a[0] else {
            panic!("expected PluginAction");
        };
        let MultiActionStep::PluginAction { step_id: new_b_id, .. } = &new_b[0] else {
            panic!("expected PluginAction");
        };
        assert_ne!(new_a_id, "step_a1");
        assert_ne!(new_b_id, "step_b1");
        assert_eq!(
            pasted.raw_settings.get("icon_step").and_then(|v| v.as_str()),
            Some(new_a_id.as_str())
        );
        assert_eq!(
            pasted.raw_settings.get("icon_step_b").and_then(|v| v.as_str()),
            Some(new_b_id.as_str())
        );
    }

    #[test]
    fn copy_and_materialize_deep_clones_multipage_nested_folder_tree_across_devices_and_prunes() {
        let mut src_prof = Profile::new_for_device("SD+", DeviceKind::StreamDeckPlus);

        // Build Root Folder (2 pages, swipe-to-exit enabled) containing a nested Sub-Folder on Page 2
        let mut root_key = KeyAction::new(
            crate::native_sdk::BALLISTA_CORE_PLUGIN_ID,
            crate::native_sdk::BALLISTA_CORE_PLUGIN_NAME,
            "ballista.folder",
            "Folder",
        );
        root_key
            .raw_settings
            .insert("folder_id".into(), serde_json::json!("root-f"));
        root_key
            .raw_settings
            .insert("folder_name".into(), serde_json::json!("Streaming"));
        root_key
            .raw_settings
            .insert("slide_to_exit".into(), serde_json::json!(true));
        src_prof.pages[0].keys.insert(2, root_key.clone());

        src_prof.enter_folder("root-f", "Streaming");
        src_prof.set_folder_swipe_exit("root-f", true);
        let mut leaf = KeyAction::new("com_oparada_BallistaOBS", "OBS", "Scene", "Gaming");
        leaf.appearance.title = "Gaming".into();
        let orig_leaf_uuid = leaf.uuid.clone();
        src_prof.current_page_mut().unwrap().keys.insert(0, leaf);

        // Add Page 2 inside root folder with a nested sub-folder key
        assert_eq!(src_prof.add_page(), Some(1));
        src_prof.rename_current_page("Audio");
        let mut sub_key = KeyAction::new(
            crate::native_sdk::BALLISTA_CORE_PLUGIN_ID,
            crate::native_sdk::BALLISTA_CORE_PLUGIN_NAME,
            "ballista.folder",
            "Folder",
        );
        sub_key
            .raw_settings
            .insert("folder_id".into(), serde_json::json!("sub-f"));
        sub_key
            .raw_settings
            .insert("folder_name".into(), serde_json::json!("SFX"));
        src_prof.current_page_mut().unwrap().keys.insert(3, sub_key);

        // Populate nested sub-folder
        src_prof.enter_folder("sub-f", "SFX");
        let sfx = KeyAction::new("test", "Test", "play", "Airhorn");
        let orig_sfx_uuid = sfx.uuid.clone();
        src_prof.current_page_mut().unwrap().keys.insert(1, sfx);
        src_prof.exit_folder();
        src_prof.exit_folder();

        let entry = src_prof.copy_slot_action(&root_key, crate::native_sdk::TargetCaps::KEYS_ONLY);
        assert!(entry.folder_tree.is_some());
        assert_eq!(entry.folder_tree.as_ref().unwrap().folders.len(), 2);

        // 1. Paste onto non-touchscreen Stream Deck XL: must deep-clone all pages + nested folder
        // AND restore Back key non-destructively since XL has no touch strip!
        let mut xl_prof = Profile::new_for_device("XL", DeviceKind::StreamDeckXL);
        let pasted_xl = xl_prof.materialize_clipboard_action(&entry);
        let xl_root_fid = action_folder_id(&pasted_xl).expect("fresh root folder_id");
        assert_ne!(xl_root_fid, "root-f");
        assert_eq!(
            pasted_xl.raw_settings.get("slide_to_exit").and_then(|v| v.as_bool()),
            Some(false)
        );
        assert!(!xl_prof.is_folder_swipe_exit(&xl_root_fid));
        xl_prof.pages[0].keys.insert(5, pasted_xl);

        xl_prof.enter_folder(&xl_root_fid, "Streaming");
        assert_eq!(xl_prof.active_pages_len(), 2);
        let xl_pg0 = xl_prof.current_page().unwrap();
        // Original user action at Key 0 preserved; Back key restored non-destructively at Key 1
        assert_eq!(xl_pg0.keys.get(&0).map(|a| a.appearance.title.as_str()), Some("Gaming"));
        assert_ne!(xl_pg0.keys.get(&0).unwrap().uuid, orig_leaf_uuid);
        assert_eq!(
            xl_pg0.keys.get(&1).map(|a| a.action_id.as_str()),
            Some("ballista.folder_back")
        );

        assert!(xl_prof.set_active_page(1));
        assert_eq!(xl_prof.active_page_display_name(1), "Audio");
        let xl_sub_key = xl_prof.current_page().unwrap().keys.get(&3).unwrap().clone();
        let xl_sub_fid = action_folder_id(&xl_sub_key).expect("fresh nested folder_id");
        assert_ne!(xl_sub_fid, "sub-f");

        xl_prof.enter_folder(&xl_sub_fid, "SFX");
        let xl_sfx = xl_prof.current_page().unwrap().keys.get(&1).unwrap();
        assert_eq!(xl_sfx.action_name, "Airhorn");
        assert_ne!(xl_sfx.uuid, orig_sfx_uuid);
        xl_prof.exit_folder();
        xl_prof.exit_folder();

        // 2. Paste the same clipboard entry onto touchscreen Stream Deck + XL: swipe_exit stays enabled!
        let mut plus_xl_prof = Profile::new_for_device("+ XL", DeviceKind::StreamDeckPlusXL);
        let pasted_pxl = plus_xl_prof.materialize_clipboard_action(&entry);
        let pxl_root_fid = action_folder_id(&pasted_pxl).unwrap();
        assert_ne!(pxl_root_fid, "root-f");
        assert_ne!(pxl_root_fid, xl_root_fid);
        assert!(plus_xl_prof.is_folder_swipe_exit(&pxl_root_fid));

        // 3. Overwriting/removing the folder key on XL & pruning cleans up both root & nested folders
        xl_prof.pages[0].keys.remove(&5);
        xl_prof.prune_folder_tree_if_unreferenced(&xl_root_fid);
        assert!(!xl_prof.folders.contains_key(&xl_root_fid));
        assert!(!xl_prof.folders.contains_key(&xl_sub_fid));
        assert!(!xl_prof.folder_extra_pages.contains_key(&xl_root_fid));
    }

    #[test]
    fn touch_strip_capability_and_exclusive_page_helpers_preserve_wallpaper_and_dials() {
        use crate::native_sdk::{SlotSurface, TargetCaps};

        // 1. Dedicated touch_strip capability is distinct from legacy 200x100 per-dial touchscreen
        assert!(TargetCaps::TOUCH_STRIP_ONLY.supports(SlotSurface::Touchscreen));
        assert!(!TargetCaps::TOUCH_STRIP_ONLY.supports(SlotSurface::Key));
        assert!(!TargetCaps::TOUCH_STRIP_ONLY.supports(SlotSurface::Dial));
        assert_eq!(TargetCaps::TOUCH_STRIP_ONLY.badge_label(), "TOUCH STRIP");

        assert!(!TargetCaps::TOUCHSCREEN_ONLY.supports(SlotSurface::Touchscreen));
        assert!(!TargetCaps::DIALS_ONLY.supports(SlotSurface::Touchscreen));
        assert!(!TargetCaps::KEYS_ONLY.supports(SlotSurface::Touchscreen));
        assert!(!TargetCaps::KEYS_AND_DIALS.supports(SlotSurface::Touchscreen));
        assert!(!TargetCaps::default().supports(SlotSurface::Touchscreen));
        assert!(TargetCaps::ALL.supports(SlotSurface::Touchscreen));

        // 2. Plain wallpaper / system touchscreen action does NOT activate Touch Strip mode
        let mut page = Page::new(0);
        assert!(!page.has_touch_strip_action());
        assert_eq!(
            page.effective_touchscreen_swipe_mode(),
            TouchscreenSwipeMode::SwitchPages
        );

        let mut wp = KeyAction::new("system", "System", "disabled", "Touch Strip");
        wp.appearance.icon_path = Some("/tmp/wallpaper.png".to_string());
        wp.appearance.bg_color = Some("#102030".to_string());
        if let Some(st) = wp.states.first_mut() {
            st.icon_path = Some("/tmp/wallpaper.png".to_string());
            st.bg_color = Some("#102030".to_string());
        }
        page.touchscreen_action = Some(wp);
        assert!(!page.has_touch_strip_action());
        // Legacy "system" + "disabled" swipe compatibility
        assert_eq!(
            page.effective_touchscreen_swipe_mode(),
            TouchscreenSwipeMode::Disabled
        );

        // 3. Assign Touch Strip plugin action alongside existing dial actions (Option A non-destructive masking)
        let dial0 = KeyAction::new("ballista_core", "Core", "ballista.volume", "Volume");
        page.dial_actions.insert(0, dial0);

        let mut strip_act = KeyAction::new(
            "com_oparada_TouchBarInfo",
            "TouchPulse",
            "com_oparada_TouchBarInfo::TouchBarInfoAction",
            "TouchPulse",
        );
        strip_act.appearance.icon_path = Some("/tmp/wallpaper.png".to_string());
        strip_act.appearance.bg_color = Some("#102030".to_string());
        if let Some(st) = strip_act.states.first_mut() {
            st.icon_path = Some("/tmp/wallpaper.png".to_string());
            st.bg_color = Some("#102030".to_string());
        }
        page.touchscreen_action = Some(strip_act);
        page.touchscreen_swipe_mode = Some(TouchscreenSwipeMode::SendToAction);

        assert!(page.has_touch_strip_action());
        assert_eq!(
            page.effective_touchscreen_swipe_mode(),
            TouchscreenSwipeMode::SendToAction
        );
        // Existing dial actions remain stored underneath while masked
        assert!(page.dial_actions.contains_key(&0));

        // 4. Clearing Touch Strip action restores plain wallpaper strip and keeps dial_actions intact
        page.clear_touch_strip_action_preserving_wallpaper();
        assert!(!page.has_touch_strip_action());
        assert!(page.dial_actions.contains_key(&0));
        let restored = page.touchscreen_action.as_ref().expect("wallpaper action preserved");
        assert_eq!(restored.plugin_id, "system");
        assert_eq!(
            restored.active_appearance().icon_path.as_deref(),
            Some("/tmp/wallpaper.png")
        );
        assert_eq!(
            restored.active_appearance().bg_color.as_deref(),
            Some("#102030")
        );
    }

    #[test]
    fn page_context_duplicate_delete_copy_paste_and_configure_work_end_to_end() {
        let mut prof = Profile::new_for_device("SD+", DeviceKind::StreamDeckPlus);
        prof.add_page(); // Page 1 (idx 0), Page 2 (idx 1)
        prof.add_page(); // Page 3 (idx 2)
        assert!(prof.set_page(0));

        // Configure Page 2 (inactive page!) with custom name + folder + key + dial + touch strip
        assert!(prof.rename_page_at(1, "  OBS Studio  "));
        assert_eq!(prof.page_display_name(1), "OBS Studio");
        assert_eq!(prof.current_page_idx, 0);

        let mut act_k0 = KeyAction::new("com_oparada_BallistaOBS", "OBS", "Scene", "Live");
        act_k0.appearance.title = "Live".into();
        let orig_k0_uuid = act_k0.uuid.clone();
        prof.pages[1].keys.insert(0, act_k0);

        let mut folder_key = KeyAction::new(
            crate::native_sdk::BALLISTA_CORE_PLUGIN_ID,
            crate::native_sdk::BALLISTA_CORE_PLUGIN_NAME,
            "ballista.folder",
            "Folder",
        );
        folder_key
            .raw_settings
            .insert("folder_id".into(), serde_json::json!("obs-sub"));
        folder_key
            .raw_settings
            .insert("folder_name".into(), serde_json::json!("Scenes"));
        prof.pages[1].keys.insert(2, folder_key);

        let mut f_pg = Page::new(0);
        let mut f_leaf = KeyAction::new("test", "Test", "scene", "BRB");
        f_leaf.appearance.title = "BRB".into();
        let orig_leaf_uuid = f_leaf.uuid.clone();
        f_pg.keys.insert(1, f_leaf);
        prof.folders.insert("obs-sub".into(), f_pg);

        let dial0 = KeyAction::new("ballista_core", "Core", "ballista.volume", "Master");
        prof.pages[1].dial_actions.insert(0, dial0);

        let dup_idx = prof.duplicate_page_at(1).expect("duplicate succeeds");
        assert_eq!(dup_idx, 2);
        assert_eq!(prof.pages.len(), 4);
        assert_eq!(prof.current_page_idx, 2);
        assert_eq!(prof.page_display_name(2), "OBS Studio Copy");

        // Verify fresh action UUID and isolated deep-cloned folder UUID on duplicate
        let dup_k0 = prof.pages[2].keys.get(&0).unwrap();
        assert_ne!(dup_k0.uuid, orig_k0_uuid);
        assert_eq!(dup_k0.appearance.title, "Live");
        let dup_fid = action_folder_id(prof.pages[2].keys.get(&2).unwrap()).unwrap();
        assert_ne!(dup_fid, "obs-sub");
        let dup_leaf = prof.folders.get(&dup_fid).unwrap().keys.get(&1).unwrap();
        assert_ne!(dup_leaf.uuid, orig_leaf_uuid);
        assert_eq!(dup_leaf.appearance.title, "BRB");

        // Copy Page 2 (idx 1) and Paste onto Page 4 (idx 3) — preserving Page 4's custom name
        assert!(prof.rename_page_at(3, "Backup"));
        let clip = prof.copy_page_at(1).expect("copy page succeeds");
        assert_eq!(clip.source_name, "OBS Studio");
        assert!(prof.paste_page_at(3, &clip));
        assert_eq!(prof.current_page_idx, 3);
        assert_eq!(prof.page_display_name(3), "Backup");
        let pasted_fid = action_folder_id(prof.pages[3].keys.get(&2).unwrap()).unwrap();
        assert_ne!(pasted_fid, "obs-sub");
        assert_ne!(pasted_fid, dup_fid);

        // Cross-device paste onto Stream Deck Mini (6 keys, 0 dials, no touch strip)
        let mut mini = Profile::new_for_device("Mini", DeviceKind::StreamDeckMini);
        // Add an out-of-range key (index 7) on clip before pasting onto Mini
        let mut big_clip = clip.clone();
        big_clip
            .page
            .keys
            .insert(7, KeyAction::new("test", "Test", "extra", "Key 8"));
        assert!(mini.paste_page_at(0, &big_clip));
        assert!(mini.pages[0].keys.contains_key(&0));
        assert!(!mini.pages[0].keys.contains_key(&7)); // clamped to Mini's 6 keys
        assert!(mini.pages[0].dial_actions.is_empty());
        assert!(mini.pages[0].touchscreen_action.is_none());

        // Delete inactive Page 3 (idx 2, "OBS Studio Copy") while active is Page 4 (idx 3)
        // -> active index shifts cleanly from 3 -> 2 ("Backup") and orphaned `dup_fid` is pruned!
        assert!(prof.remove_page_at(2));
        assert_eq!(prof.pages.len(), 3);
        assert_eq!(prof.current_page_idx, 2);
        assert_eq!(prof.page_display_name(2), "Backup");
        assert!(!prof.folders.contains_key(&dup_fid));
        assert!(prof.folders.contains_key("obs-sub"));
        assert!(prof.folders.contains_key(&pasted_fid));

        // Deleting Page 2 prunes its folder tree cleanly
        assert!(prof.remove_page_at(1));
        assert!(!prof.folders.contains_key("obs-sub"));
    }

    #[test]
    fn folder_page_duplicate_copy_paste_and_back_key_invariants() {
        let mut prof = Profile::new_for_device("SD+", DeviceKind::StreamDeckPlus);
        // Populate top-level Page 1 with Key 1
        let mut k1 = KeyAction::new("test", "Test", "top", "Top Action");
        k1.appearance.title = "Top Action".into();
        prof.pages[0].keys.insert(1, k1);
        let top_clip = prof.copy_page_at(0).unwrap();

        // Enter a folder (non-swipe-exit) and paste top-level page -> must ensure Back key at Key 0!
        prof.enter_folder("f-1", "My Folder");
        assert!(prof.paste_page_at(0, &top_clip));
        let fpg0 = prof.current_page().unwrap();
        assert_eq!(
            fpg0.keys.get(&0).map(|a| a.action_id.as_str()),
            Some("ballista.folder_back")
        );
        assert_eq!(
            fpg0.keys.get(&1).map(|a| a.appearance.title.as_str()),
            Some("Top Action")
        );

        // Duplicate folder page 1 -> creates folder page 2 with Back key & fresh UUIDs
        assert_eq!(prof.duplicate_page_at(0), Some(1));
        assert_eq!(prof.active_pages_len(), 2);
        assert_eq!(prof.active_page_idx(), 1);
        assert_eq!(
            prof.current_page()
                .unwrap()
                .keys
                .get(&0)
                .map(|a| a.action_id.as_str()),
            Some("ballista.folder_back")
        );

        // Copy folder page 2, exit folder, paste onto top-level Page 1 -> must strip Back key!
        let folder_clip = prof.copy_page_at(1).unwrap();
        prof.exit_folder();
        assert!(prof.paste_page_at(0, &folder_clip));
        assert!(!prof.pages[0]
            .keys
            .values()
            .any(|a| a.action_id == "ballista.folder_back"));
        assert_eq!(
            prof.pages[0].keys.get(&1).map(|a| a.appearance.title.as_str()),
            Some("Top Action")
        );
    }

    #[test]
    fn custom_page_name_hides_defaults_and_startup_resets_to_page_one() {
        let mut prof = Profile::new_for_device("Test", DeviceKind::StreamDeckPlus);
        prof.add_page();
        prof.add_page();
        assert_eq!(prof.current_page_idx, 2);
        assert_eq!(prof.active_page_custom_name(0), None);
        assert_eq!(prof.active_page_custom_name(1), None);
        assert_eq!(prof.active_page_custom_name(2), None);

        assert!(prof.rename_page_at(2, "Page Test Idea"));
        assert_eq!(
            prof.active_page_custom_name(2).as_deref(),
            Some("Page Test Idea")
        );

        // Clearing or typing a default "Page N" hides the custom name again
        assert!(prof.rename_page_at(2, "   "));
        assert_eq!(prof.active_page_custom_name(2), None);

        // Re-opening Ballista resets every profile to Page 1 (index 0), even if closed on Page 3
        let mut store = ProfileStore {
            profiles: vec![prof],
            active_by_device: HashMap::new(),
        };
        assert_eq!(store.profiles[0].current_page_idx, 2);
        store.reset_startup_pages();
        assert_eq!(store.profiles[0].current_page_idx, 0);
        assert_eq!(store.profiles[0].active_page_idx(), 0);
    }

    #[test]
    fn page_wallpaper_settings_precedence_and_device_clamping() {
        let mut plus = Profile::new_for_device("Plus", DeviceKind::StreamDeckPlus);
        assert!(plus.set_page_wallpaper_at(
            0,
            Some("/tmp/wall.gif".to_string()),
            PageWallpaperMode::GridAndTouchStrip,
            35
        ));
        let (path, mode, dim) = plus.active_page_wallpaper(0);
        assert_eq!(path.as_deref(), Some("/tmp/wall.gif"));
        assert_eq!(mode, PageWallpaperMode::GridAndTouchStrip);
        assert_eq!(dim, 35);
        assert!(plus.pages[0].uses_page_wallpaper_on_touch_strip(DeviceKind::StreamDeckPlus));

        // Explicit Touch Strip bg_color overrides the page wallpaper's touch strip slice
        let ts = plus.pages[0].get_or_create_touchscreen();
        ts.appearance.bg_color = Some("#102030".to_string());
        if let Some(st) = ts.states.first_mut() {
            st.bg_color = Some("#102030".to_string());
        }
        assert!(plus.pages[0].has_explicit_touch_strip_backdrop());
        assert!(!plus.pages[0].uses_page_wallpaper_on_touch_strip(DeviceKind::StreamDeckPlus));

        // GridOnly mode keeps touch strip independent even without an explicit strip backdrop
        plus.pages[0].touchscreen_action = None;
        assert!(plus.set_page_wallpaper_at(
            0,
            Some("/tmp/wall.gif".to_string()),
            PageWallpaperMode::GridOnly,
            99 // clamped to 80
        ));
        assert_eq!(plus.active_page_wallpaper(0).2, 80);
        assert!(!plus.pages[0].uses_page_wallpaper_on_touch_strip(DeviceKind::StreamDeckPlus));

        // Non-touchscreen deck (MK.2) strictly resolves to GridOnly and never uses touch strip
        let mut mk2 = Profile::new_for_device("MK2", DeviceKind::StreamDeckMK2);
        assert!(mk2.set_page_wallpaper_at(
            0,
            Some("/tmp/wall.png".to_string()),
            PageWallpaperMode::GridAndTouchStrip,
            20
        ));
        assert_eq!(mk2.active_page_wallpaper(0).1, PageWallpaperMode::GridOnly);
        assert!(!mk2.pages[0].uses_page_wallpaper_on_touch_strip(DeviceKind::StreamDeckMK2));
    }
}
