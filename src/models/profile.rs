use super::action::KeyAction;
use super::device::DeviceKind;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page {
    pub id: usize,
    pub name: String,
    #[serde(default)]
    pub locked: bool,
    pub keys: HashMap<usize, KeyAction>,
    #[serde(default)]
    pub dial_actions: HashMap<usize, KeyAction>,
    #[serde(default)]
    pub touchscreen_action: Option<KeyAction>,
}

impl Page {
    pub fn new(id: usize) -> Self {
        Self {
            id,
            name: format!("Page {}", id + 1),
            locked: false,
            keys: HashMap::new(),
            dial_actions: HashMap::new(),
            touchscreen_action: None,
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

    pub fn is_page_locked(&self, idx: usize) -> bool {
        self.pages.get(idx).map(|pg| pg.locked).unwrap_or(false)
    }

    /// Returns whether the top-level page hosting the current view (or current folder) is locked.
    pub fn is_parent_page_locked(&self) -> bool {
        self.is_page_locked(self.current_page_idx)
    }

    /// Returns whether page `idx` in the active navigation context is locked
    /// (inside a folder, a page is locked if either its parent top-level page OR that folder page is locked).
    pub fn is_active_page_locked(&self, idx: usize) -> bool {
        if let Some(fid) = self.current_folder_id() {
            self.is_parent_page_locked()
                || self
                    .folder_page_ref(fid, idx)
                    .map(|pg| pg.locked)
                    .unwrap_or(false)
        } else {
            self.is_page_locked(idx)
        }
    }

    /// Returns whether the currently displayed page (top-level page or folder page) is locked.
    pub fn is_current_page_locked(&self) -> bool {
        self.is_active_page_locked(self.active_page_idx())
    }

    /// Renames the currently displayed page (top-level or folder page; refused when locked).
    /// Empty names fall back to `"Page N"`.
    pub fn rename_current_page(&mut self, name: &str) -> bool {
        if self.is_current_page_locked() {
            return false;
        }
        let idx = self.active_page_idx();
        let trimmed = name.trim();
        let next = if trimmed.is_empty() {
            format!("Page {}", idx + 1)
        } else {
            trimmed.to_string()
        };
        let Some(pg) = self.current_page_mut() else {
            return false;
        };
        if pg.name == next {
            return false;
        }
        pg.name = next;
        true
    }

    pub fn set_current_page_locked(&mut self, locked: bool) -> bool {
        if let Some(fid) = self.current_folder_id().map(|s| s.to_string()) {
            let idx = self.active_page_idx();
            if !locked && self.is_parent_page_locked() {
                // Unlocking from inside a folder whose parent top-level page is locked unlocks both cleanly
                if let Some(parent) = self.pages.get_mut(self.current_page_idx) {
                    parent.locked = false;
                }
                if let Some(pg) = self.folder_page_mut(&fid, idx) {
                    pg.locked = false;
                }
                return true;
            }
            let Some(pg) = self.folder_page_mut(&fid, idx) else {
                return false;
            };
            if pg.locked == locked {
                return false;
            }
            pg.locked = locked;
            return true;
        }
        let Some(pg) = self.pages.get_mut(self.current_page_idx) else {
            return false;
        };
        if pg.locked == locked {
            return false;
        }
        pg.locked = locked;
        true
    }

    /// Adds a new page (up to 10 max) inside the current Folder when navigated into one,
    /// or adds a new top-level page otherwise. New folder pages auto-populate Key 0 with Back.
    pub fn add_page(&mut self) -> Option<usize> {
        if let Some(fid) = self.current_folder_id().map(|s| s.to_string()) {
            if self.is_parent_page_locked() {
                return None;
            }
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

    /// Removes the current page inside the active Folder (preserving at least 1 page),
    /// or removes the current top-level page otherwise. Refused if locked.
    pub fn remove_current_page(&mut self) -> bool {
        if self.is_current_page_locked() {
            return false;
        }
        if let Some(fid) = self.current_folder_id().map(|s| s.to_string()) {
            let count = self.folder_page_count(&fid);
            if count <= 1 {
                return false;
            }
            let idx = self.active_page_idx();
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
            self.folder_page_indices
                .insert(fid, idx.min(new_count - 1));
            self.normalize_pages();
            return true;
        }

        if self.pages.len() <= 1 {
            return false; // Preserve at least one page
        }
        self.folder_stack.clear();
        self.folder_page_indices.clear();
        self.pages.remove(self.current_page_idx);
        if self.current_page_idx >= self.pages.len() {
            self.current_page_idx = self.pages.len() - 1;
        }
        self.normalize_pages();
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
    fn page_naming_locking_and_folder_inheritance() {
        let mut prof = Profile::new_for_device("Test", DeviceKind::StreamDeckPlus);
        assert!(!prof.is_current_page_locked());
        assert_eq!(prof.page_display_name(0), "Page 1");

        // Custom rename + breadcrumb reflection
        assert!(prof.rename_current_page("  SD+ Home  "));
        assert_eq!(prof.page_display_name(0), "SD+ Home");

        // Locking parent page inherits into nested folders and blocks folder page creation, rename & delete
        assert!(prof.set_current_page_locked(true));
        prof.enter_folder("f-obs", "OBS");
        assert_eq!(prof.folder_breadcrumb(), "SD+ Home  ›  OBS");
        assert!(prof.is_current_page_locked());
        assert_eq!(prof.add_page(), None);
        assert!(!prof.rename_current_page("Should Fail"));
        assert_eq!(prof.page_display_name(0), "SD+ Home");

        prof.exit_folder();
        prof.add_page();
        assert_eq!(prof.pages.len(), 2);
        assert!(prof.set_page(0));
        assert!(prof.is_current_page_locked());
        assert!(!prof.remove_current_page());
        assert_eq!(prof.pages.len(), 2);

        // Unlocking re-enables empty-name fallback and page deletion
        assert!(prof.set_current_page_locked(false));
        assert!(prof.rename_current_page("   "));
        assert_eq!(prof.page_display_name(0), "Page 1");
        assert!(prof.remove_current_page());
        assert_eq!(prof.pages.len(), 1);

        // Legacy Page JSON without `locked` deserializes safely as unlocked
        let legacy_json = r#"{"id":0,"name":"Legacy","keys":{}}"#;
        let legacy: Page = serde_json::from_str(legacy_json).unwrap();
        assert!(!legacy.locked);
        assert_eq!(legacy.name, "Legacy");
    }

    #[test]
    fn folders_support_up_to_ten_pages_with_back_key_naming_locking_and_persistence() {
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

        // Switching, renaming, and locking individual folder pages stays inside the folder
        assert!(prof.set_active_page(1));
        assert!(prof.is_in_folder());
        assert_eq!(prof.active_page_idx(), 1);
        assert!(prof.rename_current_page("OBS Audio"));
        assert_eq!(prof.active_page_display_name(1), "OBS Audio");

        assert!(prof.prev_page());
        assert_eq!(prof.active_page_idx(), 0);
        assert!(prof.next_page());
        assert_eq!(prof.active_page_idx(), 1);

        // Lock Folder Page 2 -> blocks rename & delete while leaving Folder Page 1 unlocked
        assert!(prof.set_current_page_locked(true));
        assert!(prof.is_current_page_locked());
        assert!(!prof.remove_current_page());
        assert!(!prof.rename_current_page("Blocked"));
        assert!(prof.set_active_page(0));
        assert!(!prof.is_current_page_locked());

        // Deleting Folder Page 1 promotes Page 2 ("OBS Audio") cleanly to index 0
        assert!(prof.remove_current_page());
        assert_eq!(prof.active_pages_len(), 9);
        assert_eq!(prof.active_page_idx(), 0);
        assert_eq!(prof.active_page_display_name(0), "OBS Audio");
        assert!(prof.is_current_page_locked());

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
}
