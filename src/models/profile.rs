use super::action::KeyAction;
use super::device::DeviceKind;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TouchscreenMode {
    #[default]
    DialCards,
    Panoramic,
}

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
    #[serde(default)]
    pub touchscreen_mode: TouchscreenMode,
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
            touchscreen_mode: TouchscreenMode::DialCards,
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
    /// Nested folder pages keyed by folder UUID (flat map allows unlimited folder nesting)
    #[serde(default)]
    pub folders: HashMap<String, Page>,
    /// Transient runtime folder navigation stack: Vec<(folder_id, display_name)>
    #[serde(skip)]
    pub folder_stack: Vec<(String, String)>,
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
    pub fn new(name: impl Into<String>) -> Self {
        Self::new_for_device(name, DeviceKind::StreamDeckPlus)
    }

    pub fn new_for_device(name: impl Into<String>, device_kind: DeviceKind) -> Self {
        Self {
            id: glib::uuid_string_random().to_string(),
            name: name.into(),
            device_kind,
            current_page_idx: 0,
            pages: vec![Page::new(0)],
            folders: HashMap::new(),
            folder_stack: Vec::new(),
        }
    }

    pub fn current_page(&self) -> Option<&Page> {
        if let Some((fid, _)) = self.folder_stack.last() {
            if let Some(folder_page) = self.folders.get(fid) {
                return Some(folder_page);
            }
        }
        self.pages.get(self.current_page_idx)
    }

    pub fn current_page_mut(&mut self) -> Option<&mut Page> {
        if let Some((fid, _)) = self.folder_stack.last().cloned() {
            if self.folders.contains_key(&fid) {
                return self.folders.get_mut(&fid);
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

    pub fn enter_folder(&mut self, folder_id: &str, folder_name: &str) {
        let page = self
            .folders
            .entry(folder_id.to_string())
            .or_insert_with(|| {
                let mut p = Page::new(0);
                p.name = folder_name.to_string();
                p
            });
        // Always ensure Key 0 is the native Back button (matching Elgato Folder convention)
        let has_back = page
            .keys
            .get(&0)
            .map(|a| a.action_id == "ballista.folder_back")
            .unwrap_or(false);
        if !has_back && !page.keys.contains_key(&0) {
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
            page.keys.insert(0, back);
        }
        self.folder_stack
            .push((folder_id.to_string(), folder_name.to_string()));
    }

    pub fn exit_folder(&mut self) -> bool {
        self.folder_stack.pop().is_some()
    }

    pub fn exit_all_folders(&mut self) {
        self.folder_stack.clear();
    }

    /// Ensures all pages have sequential 0-based `id`s and that auto-generated `"Page N"` names
    /// stay 1:1 with their 1-based position (preserving any genuine custom non-`"Page N"` names).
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

    /// Returns whether the active top-level page (or the parent page of any nested folder) is locked.
    pub fn is_current_page_locked(&self) -> bool {
        self.is_page_locked(self.current_page_idx)
    }

    /// Renames the current top-level page (refused when locked). Empty names fall back to `"Page N"`.
    pub fn rename_current_page(&mut self, name: &str) -> bool {
        if self.is_current_page_locked() {
            return false;
        }
        let idx = self.current_page_idx;
        let Some(pg) = self.pages.get_mut(idx) else {
            return false;
        };
        let trimmed = name.trim();
        let next = if trimmed.is_empty() {
            format!("Page {}", idx + 1)
        } else {
            trimmed.to_string()
        };
        if pg.name == next {
            return false;
        }
        pg.name = next;
        true
    }

    pub fn set_current_page_locked(&mut self, locked: bool) -> bool {
        let Some(pg) = self.pages.get_mut(self.current_page_idx) else {
            return false;
        };
        if pg.locked == locked {
            return false;
        }
        pg.locked = locked;
        true
    }

    pub fn add_page(&mut self) -> Option<usize> {
        if self.pages.len() >= 10 {
            return None; // Limit to 10 pages max
        }
        self.folder_stack.clear();
        let new_id = self.pages.len();
        self.pages.push(Page::new(new_id));
        self.current_page_idx = new_id;
        self.normalize_pages();
        Some(new_id)
    }

    pub fn remove_current_page(&mut self) -> bool {
        if self.pages.len() <= 1 || self.is_current_page_locked() {
            return false; // Preserve at least one page & never delete a locked page
        }
        self.folder_stack.clear();
        self.pages.remove(self.current_page_idx);
        if self.current_page_idx >= self.pages.len() {
            self.current_page_idx = self.pages.len() - 1;
        }
        self.normalize_pages();
        true
    }

    pub fn set_page(&mut self, idx: usize) -> bool {
        if idx < self.pages.len() {
            if self.current_page_idx == idx && self.folder_stack.is_empty() {
                return false;
            }
            self.folder_stack.clear();
            self.current_page_idx = idx;
            true
        } else {
            false
        }
    }

    pub fn next_page(&mut self) -> bool {
        if self.current_page_idx + 1 < self.pages.len() {
            self.folder_stack.clear();
            self.current_page_idx += 1;
            true
        } else {
            false
        }
    }

    pub fn prev_page(&mut self) -> bool {
        if self.current_page_idx > 0 {
            self.folder_stack.clear();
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

    pub fn save_profiles(profiles: &[Profile], active_by_device: &HashMap<String, String>) {
        // Supersede any queued background write so an older async snapshot can never overwrite this sync write
        if let Some(saver) = ASYNC_PROFILE_SAVER.get() {
            let mut st = saver.state.lock().unwrap();
            st.pending = None;
            while st.writing {
                st = saver.cv.wait(st).unwrap();
            }
        }
        let store = Self {
            profiles: profiles.to_vec(),
            active_by_device: active_by_device.clone(),
        };
        store.save();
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
        prof.enter_folder("f-obs", "OBS");
        assert_eq!(prof.folder_breadcrumb(), "SD+ Home  ›  OBS");
        assert!(!prof.is_current_page_locked());

        // Locking parent page inherits into nested folders and blocks rename & delete
        assert!(prof.set_current_page_locked(true));
        assert!(prof.is_current_page_locked());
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
}
