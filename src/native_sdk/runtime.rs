use crate::core::plugin_bridge::BridgeConfigRow;
use crate::models::Page;
use crate::native_sdk::plugin::{
    ActionContext, ActionDescriptor, BallistaAction, BallistaPlugin, ConfigChange, ConfigContext,
    DeckDeviceInfo, HostCommand, MultiActionStep, SlotSurface, TargetCaps,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

struct NativeSlotInstance {
    plugin_id: String,
    action_id: String,
    action_uuid: String,
    action: Box<dyn BallistaAction>,
    settings: HashMap<String, Value>,
    last_tick: Instant,
}

#[derive(Clone)]
pub struct NativePluginHost {
    inner: Arc<Mutex<NativeHostInner>>,
}

#[derive(Clone)]
struct DeckSnapshot {
    available_profiles: Vec<String>,
    active_profile_name: String,
    current_page_idx: usize,
    total_pages: usize,
    current_brightness: u8,
}

impl Default for DeckSnapshot {
    fn default() -> Self {
        Self {
            available_profiles: Vec::new(),
            active_profile_name: "Default Profile".to_string(),
            current_page_idx: 0,
            total_pages: 1,
            current_brightness: 80,
        }
    }
}

#[derive(Default)]
struct DeviceRuntime {
    instances: HashMap<String, NativeSlotInstance>,
    deck: DeckSnapshot,
}

struct NativeHostInner {
    plugins: Vec<Box<dyn BallistaPlugin>>,
    /// Per-device isolated runtimes keyed by `ConnectedDevice::stable_key()` so EVERY connected
    /// Stream Deck ticks, renders, and executes actions simultaneously regardless of GUI selection.
    decks: HashMap<String, DeviceRuntime>,
    /// Live snapshot of all connected Stream Decks and the created pages of each deck's active profile.
    available_decks: Vec<DeckDeviceInfo>,
    /// Per-plugin external action `editable_labels` policy synced from `manifest.json`
    /// and `BridgeEvent::PluginInitialized` (`plugin_id -> [(action_id, editable_labels)]`).
    external_editable_labels: HashMap<String, Vec<(String, bool)>>,
    /// Identity stamp of the active Market-installed `com_oparada_BallistaCore` binary
    /// (`None` when running the compiled-in `BallistaCorePlugin` fallback).
    active_core_stamp: Option<crate::native_sdk::core_rpc::CoreBinaryStamp>,
}

impl NativePluginHost {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(NativeHostInner {
                plugins: Vec::new(),
                decks: HashMap::new(),
                available_decks: Vec::new(),
                external_editable_labels: HashMap::new(),
                active_core_stamp: None,
            })),
        }
    }

    #[cfg(test)]
    pub fn register_plugin(&self, plugin: Box<dyn BallistaPlugin>) {
        let mut guard = self.inner.lock().unwrap();
        guard.plugins.push(plugin);
    }

    /// Registers the Ballista Core plugin (`com.ballista.core`), automatically preferring
    /// a Market-installed `com_oparada_BallistaCore` binary when present and falling back
    /// seamlessly to the compiled-in `BallistaCorePlugin`.
    pub fn register_core_plugin(&self) {
        let (plugin, stamp): (
            Box<dyn BallistaPlugin>,
            Option<crate::native_sdk::core_rpc::CoreBinaryStamp>,
        ) = match crate::native_sdk::core_rpc::resolve_installed_core_binary() {
            Some(st) => match crate::native_sdk::core_rpc::ExternalCorePlugin::launch(st.clone()) {
                Ok(ext) => (Box::new(ext), Some(st)),
                Err(e) => {
                    tracing::warn!(
                        "Failed to load Market Ballista-Core pack ({e}); falling back to built-in core actions"
                    );
                    (
                        Box::new(crate::plugins::ballista_core::BallistaCorePlugin::new()),
                        None,
                    )
                }
            },
            None => (
                Box::new(crate::plugins::ballista_core::BallistaCorePlugin::new()),
                None,
            ),
        };

        let mut guard = self.inner.lock().unwrap();
        guard
            .plugins
            .retain(|p| p.id() != crate::native_sdk::BALLISTA_CORE_PLUGIN_ID);
        guard.plugins.insert(0, plugin);
        guard.active_core_stamp = stamp;
    }

    /// Hot-reloads `com.ballista.core` if the Market-installed `com_oparada_BallistaCore`
    /// binary was newly installed, updated, or removed on disk.
    /// Returns `true` when the active Core runtime changed and mounted slots were cleared
    /// for re-hydration by `sync_page`.
    pub fn reload_core_plugin(&self) -> bool {
        let desired_stamp = crate::native_sdk::core_rpc::resolve_installed_core_binary();
        {
            let guard = self.inner.lock().unwrap();
            if guard.active_core_stamp == desired_stamp {
                return false;
            }
        }

        let (plugin, new_stamp): (
            Box<dyn BallistaPlugin>,
            Option<crate::native_sdk::core_rpc::CoreBinaryStamp>,
        ) = match desired_stamp {
            Some(st) => match crate::native_sdk::core_rpc::ExternalCorePlugin::launch(st.clone()) {
                Ok(ext) => (Box::new(ext), Some(st)),
                Err(e) => {
                    tracing::warn!(
                        "Failed to hot-reload Market Ballista-Core pack ({e}); keeping built-in core fallback"
                    );
                    (
                        Box::new(crate::plugins::ballista_core::BallistaCorePlugin::new()),
                        None,
                    )
                }
            },
            None => {
                tracing::info!("Market Ballista-Core override not present; using built-in core actions");
                (
                    Box::new(crate::plugins::ballista_core::BallistaCorePlugin::new()),
                    None,
                )
            }
        };

        let mut guard = self.inner.lock().unwrap();
        // Drop existing core slot instances first so DestroySlot reaches the previous process cleanly
        for rt in guard.decks.values_mut() {
            rt.instances
                .retain(|_, inst| inst.plugin_id != crate::native_sdk::BALLISTA_CORE_PLUGIN_ID);
        }
        guard
            .plugins
            .retain(|p| p.id() != crate::native_sdk::BALLISTA_CORE_PLUGIN_ID);
        guard.plugins.insert(0, plugin);
        guard.active_core_stamp = new_stamp;
        true
    }

    pub fn is_native_plugin(&self, plugin_id: &str) -> bool {
        let guard = self.inner.lock().unwrap();
        guard.plugins.iter().any(|p| p.id() == plugin_id)
    }

    pub fn list_plugins(&self) -> Vec<(String, String, Vec<ActionDescriptor>)> {
        let guard = self.inner.lock().unwrap();
        guard
            .plugins
            .iter()
            .map(|p| (p.id().to_string(), p.name().to_string(), p.actions()))
            .collect()
    }

    pub fn find_descriptor(&self, plugin_id: &str, action_id: &str) -> Option<ActionDescriptor> {
        let guard = self.inner.lock().unwrap();
        guard
            .plugins
            .iter()
            .find(|p| p.id() == plugin_id)
            .and_then(|p| p.actions().into_iter().find(|a| a.id == action_id))
    }

    /// Returns the declared hardware surface capabilities for an action.
    /// External (StreamController) plugins default to `KEYS_AND_DIALS`.
    pub fn action_caps(&self, plugin_id: &str, action_id: &str) -> TargetCaps {
        self.find_descriptor(plugin_id, action_id)
            .map(|d| d.caps)
            .unwrap_or(TargetCaps::KEYS_AND_DIALS)
    }

    /// Returns whether this action supports editable Appearance titles on `surface`.
    /// Built-in plugins declare per-surface caps via `ActionDescriptor::title_editable`;
    /// external plugins default to `true` on Keys/Dials unless overridden by
    /// `show_labels` / `editable_labels` in `manifest.json` or `plugin_initialized`.
    pub fn is_title_editable(&self, plugin_id: &str, action_id: &str, surface: SlotSurface) -> bool {
        let guard = self.inner.lock().unwrap();
        if let Some(desc) = guard
            .plugins
            .iter()
            .find(|p| p.id() == plugin_id)
            .and_then(|p| p.actions().into_iter().find(|a| a.id == action_id))
        {
            return desc.title_editable.supports(surface);
        }
        if surface == SlotSurface::Touchscreen {
            return false;
        }
        if let Some(actions) = guard.external_editable_labels.get(plugin_id) {
            if let Some((_, editable)) = actions.iter().find(|(id, _)| id == action_id) {
                return *editable;
            }
            let stem = action_id.rsplit("::").next().unwrap_or(action_id);
            if let Some((_, editable)) = actions
                .iter()
                .find(|(id, _)| id.rsplit("::").next() == Some(stem))
            {
                return *editable;
            }
        }
        true
    }

    /// Replaces the full external plugin `editable_labels` policy map (e.g. on startup or plugin rescan).
    pub fn sync_external_editable_labels(&self, policies: HashMap<String, Vec<(String, bool)>>) {
        let mut guard = self.inner.lock().unwrap();
        guard.external_editable_labels = policies;
    }

    /// Updates `editable_labels` policies for a single external plugin (e.g. on `plugin_initialized`).
    /// Returns `true` if the stored policies for `plugin_id` changed.
    pub fn set_external_plugin_editable_labels(
        &self,
        plugin_id: &str,
        actions: Vec<(String, bool)>,
    ) -> bool {
        let mut guard = self.inner.lock().unwrap();
        if guard.external_editable_labels.get(plugin_id) == Some(&actions) {
            return false;
        }
        guard
            .external_editable_labels
            .insert(plugin_id.to_string(), actions);
        true
    }

    /// Updates the live multi-device catalog (connected decks & each deck's created pages).
    pub fn set_available_decks(&self, decks: Vec<DeckDeviceInfo>) {
        let mut guard = self.inner.lock().unwrap();
        guard.available_decks = decks;
    }

    /// Returns a cloned snapshot of all connected decks and their created page names.
    pub fn available_decks_snapshot(&self) -> Vec<DeckDeviceInfo> {
        let guard = self.inner.lock().unwrap();
        guard.available_decks.clone()
    }

    /// Remaps live in-memory `target_page` settings on mounted `ballista.deck_control` (`mode == 2`)
    /// instances across all decks, plus numeric `MultiActionStep::SwitchPage` targets on
    /// `reordered_device_key`, after a top-level page move `from -> to`.
    pub fn remap_live_page_references(
        &self,
        reordered_device_key: &str,
        from: usize,
        to: usize,
        page_count: usize,
    ) {
        use crate::models::remap_page_index;
        use crate::native_sdk::plugin::MultiActionStep;

        if from == to || page_count == 0 {
            return;
        }
        let mut guard = self.inner.lock().unwrap();
        for (device_key, rt) in guard.decks.iter_mut() {
            let is_reordered_deck = device_key == reordered_device_key;
            for inst in rt.instances.values_mut() {
                if inst.action_id == "ballista.deck_control" {
                    let mode = inst
                        .settings
                        .get("mode")
                        .and_then(|v| {
                            v.as_u64()
                                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                        })
                        .unwrap_or(0);
                    if mode == 2 {
                        let target_dev = inst
                            .settings
                            .get("target_device_key")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim();
                        let matches = if target_dev.is_empty() {
                            is_reordered_deck
                        } else {
                            !reordered_device_key.is_empty() && target_dev == reordered_device_key
                        };
                        if matches {
                            let old_page = inst
                                .settings
                                .get("target_page")
                                .and_then(|v| {
                                    v.as_f64()
                                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                                })
                                .unwrap_or(1.0)
                                .round()
                                .max(1.0) as usize;
                            if (1..=page_count).contains(&old_page) {
                                let new_page = remap_page_index(old_page - 1, from, to) + 1;
                                if new_page != old_page {
                                    inst.settings.insert(
                                        "target_page".to_string(),
                                        serde_json::json!(new_page),
                                    );
                                }
                            }
                        }
                    }
                } else if inst.action_id == "ballista.multi_action" && is_reordered_deck {
                    for seq_key in ["steps", "steps_b"] {
                        let Some(val) = inst.settings.get(seq_key).cloned() else {
                            continue;
                        };
                        let Ok(mut steps) = serde_json::from_value::<Vec<MultiActionStep>>(val)
                        else {
                            continue;
                        };
                        let mut seq_changed = false;
                        for st in &mut steps {
                            if let MultiActionStep::SwitchPage { target } = st {
                                if let Ok(old_page) = target.trim().parse::<usize>() {
                                    if (1..=page_count).contains(&old_page) {
                                        let new_page =
                                            remap_page_index(old_page - 1, from, to) + 1;
                                        if new_page != old_page {
                                            *target = new_page.to_string();
                                            seq_changed = true;
                                        }
                                    }
                                }
                            }
                        }
                        if seq_changed {
                            if let Ok(serialized) = serde_json::to_value(&steps) {
                                inst.settings.insert(seq_key.to_string(), serialized);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Re-runs `on_load` on all active instances matching `action_id` across EVERY connected device
    /// so cross-deck actions (like `ballista.deck_control` Go to Page keys & Page Switcher dials)
    /// immediately pick up renamed, added, or deleted pages across all decks.
    pub fn refresh_action_across_decks(
        &self,
        action_id: &str,
    ) -> Vec<(String, String, Vec<HostCommand>)> {
        let mut guard = self.inner.lock().unwrap();
        let avail_decks = guard.available_decks.clone();
        let mut results = Vec::new();
        for (device_key, rt) in guard.decks.iter_mut() {
            let deck = rt.deck.clone();
            for (slot, inst) in rt.instances.iter_mut() {
                if inst.action_id == action_id {
                    let mut ctx = ActionContext::with_decks(
                        slot,
                        &mut inst.settings,
                        &deck.available_profiles,
                        &deck.active_profile_name,
                        deck.current_page_idx,
                        deck.total_pages,
                        deck.current_brightness,
                        device_key,
                        &avail_decks,
                    );
                    inst.action.on_load(&mut ctx);
                    if !ctx.commands.is_empty() {
                        results.push((device_key.clone(), slot.clone(), ctx.commands));
                    }
                }
            }
        }
        results
    }

    /// Returns the created page names for `device_key`'s active profile (always >= 1 entry).
    pub fn page_names_for(&self, device_key: &str) -> Vec<String> {
        let guard = self.inner.lock().unwrap();
        if let Some(info) = guard
            .available_decks
            .iter()
            .find(|d| d.device_key == device_key)
        {
            if !info.page_names.is_empty() {
                return info.page_names.clone();
            }
        }
        let count = guard
            .decks
            .get(device_key)
            .map(|rt| rt.deck.total_pages.max(1))
            .unwrap_or(1);
        (1..=count).map(|i| format!("Page {i}")).collect()
    }

    /// Drops runtimes for any disconnected devices not in `active_device_keys`.
    pub fn retain_devices(&self, active_device_keys: &HashSet<String>) {
        let mut guard = self.inner.lock().unwrap();
        guard.decks.retain(|k, _| active_device_keys.contains(k));
        guard
            .available_decks
            .retain(|d| active_device_keys.contains(&d.device_key));
    }

    pub fn set_deck_state(
        &self,
        device_key: &str,
        available_profiles: Vec<String>,
        active_profile_name: String,
        current_page_idx: usize,
        total_pages: usize,
        current_brightness: u8,
    ) {
        let mut guard = self.inner.lock().unwrap();
        let rt = guard.decks.entry(device_key.to_string()).or_default();
        rt.deck.available_profiles = available_profiles;
        rt.deck.active_profile_name = active_profile_name;
        rt.deck.current_page_idx = current_page_idx;
        rt.deck.total_pages = total_pages.max(1);
        rt.deck.current_brightness = current_brightness.min(100);
    }

    pub fn set_current_brightness(&self, device_key: &str, brightness: u8) {
        let mut guard = self.inner.lock().unwrap();
        let rt = guard.decks.entry(device_key.to_string()).or_default();
        rt.deck.current_brightness = brightness.min(100);
    }

    /// Synchronizes all active native plugin slot instances for `device_key`'s active Page/Folder
    /// without disturbing any other connected Stream Deck's runtime instances.
    /// Reuses unchanged slot instances so live graphs, timers, and clocks never reset unnecessarily!
    pub fn sync_page(&self, device_key: &str, page: &Page) -> Vec<(String, Vec<HostCommand>)> {
        let mut guard = self.inner.lock().unwrap();
        let mut seen_slots: HashSet<String> = HashSet::new();
        let mut emitted: Vec<(String, Vec<HostCommand>)> = Vec::new();

        let deck = guard
            .decks
            .entry(device_key.to_string())
            .or_default()
            .deck
            .clone();
        let avail_decks = guard.available_decks.clone();

        let mut desired: Vec<(String, String, String, String, HashMap<String, Value>)> = Vec::new();
        for (k, act) in &page.keys {
            if guard.plugins.iter().any(|p| p.id() == act.plugin_id) {
                let parent_slot = format!("key_{k}");
                let merged = act.merged_settings_json();
                desired.push((
                    parent_slot.clone(),
                    act.plugin_id.clone(),
                    act.action_id.clone(),
                    act.uuid.clone(),
                    merged.clone(),
                ));
                if act.action_id == "ballista.multi_action" {
                    for seq_key in ["steps", "steps_b"] {
                        let steps: Vec<MultiActionStep> = merged
                            .get(seq_key)
                            .and_then(|v| serde_json::from_value(v.clone()).ok())
                            .unwrap_or_default();
                        for st in steps {
                            if let MultiActionStep::PluginAction {
                                step_id,
                                plugin_id,
                                action_id,
                                settings,
                                ..
                            } = st
                            {
                                if !step_id.is_empty()
                                    && !action_id.is_empty()
                                    && guard.plugins.iter().any(|p| p.id() == plugin_id)
                                {
                                    desired.push((
                                        MultiActionStep::virtual_multi_base_slot(
                                            &parent_slot,
                                            &step_id,
                                        ),
                                        plugin_id,
                                        action_id,
                                        format!("{}::{}", act.uuid, step_id),
                                        settings,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        let has_touch_strip = page.has_touch_strip_action();
        if !has_touch_strip {
            for (d, act) in &page.dial_actions {
                if guard.plugins.iter().any(|p| p.id() == act.plugin_id) {
                    desired.push((
                        format!("dial_{d}"),
                        act.plugin_id.clone(),
                        act.action_id.clone(),
                        act.uuid.clone(),
                        act.merged_settings_json(),
                    ));
                }
            }
        } else if let Some(ref act) = page.touchscreen_action {
            if guard.plugins.iter().any(|p| p.id() == act.plugin_id) {
                desired.push((
                    "touchscreen".to_string(),
                    act.plugin_id.clone(),
                    act.action_id.clone(),
                    act.uuid.clone(),
                    act.merged_settings_json(),
                ));
            }
        }

        for (slot, plugin_id, action_id, action_uuid, settings) in desired {
            seen_slots.insert(slot.clone());
            let same_instance = guard
                .decks
                .get(device_key)
                .and_then(|rt| rt.instances.get(&slot))
                .map(|inst| {
                    inst.plugin_id == plugin_id
                        && inst.action_id == action_id
                        && inst.action_uuid == action_uuid
                })
                .unwrap_or(false);

            if same_instance {
                if let Some(inst) = guard
                    .decks
                    .get_mut(device_key)
                    .and_then(|rt| rt.instances.get_mut(&slot))
                {
                    inst.settings = settings;
                    let mut ctx = ActionContext::with_decks(
                        &slot,
                        &mut inst.settings,
                        &deck.available_profiles,
                        &deck.active_profile_name,
                        deck.current_page_idx,
                        deck.total_pages,
                        deck.current_brightness,
                        device_key,
                        &avail_decks,
                    );
                    inst.action.on_load(&mut ctx);
                    let cmds = ctx.commands;
                    if !cmds.is_empty() {
                        emitted.push((slot, cmds));
                    }
                }
                continue;
            }

            let created = guard
                .plugins
                .iter()
                .find(|p| p.id() == plugin_id)
                .and_then(|p| p.create_action(&action_id));

            if let Some(mut action) = created {
                let mut settings_mut = settings;
                let mut ctx = ActionContext::with_decks(
                    &slot,
                    &mut settings_mut,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                action.on_load(&mut ctx);
                let cmds = ctx.commands;
                guard
                    .decks
                    .entry(device_key.to_string())
                    .or_default()
                    .instances
                    .insert(
                        slot.clone(),
                        NativeSlotInstance {
                            plugin_id,
                            action_id,
                            action_uuid,
                            action,
                            settings: settings_mut,
                            last_tick: Instant::now(),
                        },
                    );
                if !cmds.is_empty() {
                    emitted.push((slot, cmds));
                }
            }
        }

        // Remove stale native instances not on THIS device's current page/folder
        if let Some(rt) = guard.decks.get_mut(device_key) {
            rt.instances.retain(|slot, _| seen_slots.contains(slot));
        }
        emitted
    }

    pub fn destroy_slot(&self, device_key: &str, slot: &str) {
        let mut guard = self.inner.lock().unwrap();
        if let Some(rt) = guard.decks.get_mut(device_key) {
            rt.instances.remove(slot);
        }
    }

    /// Ensures a live virtual native step instance (e.g. a `ballista.clock` step inside a
    /// Multi-Action) is mounted at `(device_key, vbase_slot)`. Returns `true` if `plugin_id`
    /// is handled natively and the virtual instance is ready.
    pub fn ensure_virtual_slot(
        &self,
        device_key: &str,
        vbase_slot: &str,
        plugin_id: &str,
        action_id: &str,
        settings: HashMap<String, Value>,
    ) -> bool {
        let mut guard = self.inner.lock().unwrap();
        if !guard.plugins.iter().any(|p| p.id() == plugin_id) {
            return false;
        }
        let avail_decks = guard.available_decks.clone();
        let deck = guard
            .decks
            .entry(device_key.to_string())
            .or_default()
            .deck
            .clone();

        let already_same = guard
            .decks
            .get(device_key)
            .and_then(|rt| rt.instances.get(vbase_slot))
            .map(|inst| inst.plugin_id == plugin_id && inst.action_id == action_id)
            .unwrap_or(false);

        if already_same {
            if let Some(inst) = guard
                .decks
                .get_mut(device_key)
                .and_then(|rt| rt.instances.get_mut(vbase_slot))
            {
                inst.settings = settings;
                let mut ctx = ActionContext::with_decks(
                    vbase_slot,
                    &mut inst.settings,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                inst.action.on_load(&mut ctx);
            }
            return true;
        }

        let created = guard
            .plugins
            .iter()
            .find(|p| p.id() == plugin_id)
            .and_then(|p| p.create_action(action_id));

        if let Some(mut action) = created {
            let mut settings_mut = settings;
            let mut ctx = ActionContext::with_decks(
                vbase_slot,
                &mut settings_mut,
                &deck.available_profiles,
                &deck.active_profile_name,
                deck.current_page_idx,
                deck.total_pages,
                deck.current_brightness,
                device_key,
                &avail_decks,
            );
            action.on_load(&mut ctx);
            guard
                .decks
                .entry(device_key.to_string())
                .or_default()
                .instances
                .insert(
                    vbase_slot.to_string(),
                    NativeSlotInstance {
                        plugin_id: plugin_id.to_string(),
                        action_id: action_id.to_string(),
                        action_uuid: format!("virtual::{vbase_slot}"),
                        action,
                        settings: settings_mut,
                        last_tick: Instant::now(),
                    },
                );
            return true;
        }
        false
    }

    pub fn has_slot(&self, device_key: &str, slot: &str) -> bool {
        let guard = self.inner.lock().unwrap();
        guard
            .decks
            .get(device_key)
            .map(|rt| rt.instances.contains_key(slot))
            .unwrap_or(false)
    }

    pub fn get_slot_settings(&self, device_key: &str, slot: &str) -> Option<HashMap<String, Value>> {
        let guard = self.inner.lock().unwrap();
        guard
            .decks
            .get(device_key)
            .and_then(|rt| rt.instances.get(slot))
            .map(|i| i.settings.clone())
    }

    pub fn update_slot_settings(
        &self,
        device_key: &str,
        slot: &str,
        updates: HashMap<String, Value>,
    ) -> Vec<HostCommand> {
        let mut guard = self.inner.lock().unwrap();
        let avail_decks = guard.available_decks.clone();
        if let Some(rt) = guard.decks.get_mut(device_key) {
            let deck = rt.deck.clone();
            if let Some(inst) = rt.instances.get_mut(slot) {
                for (k, v) in updates {
                    inst.settings.insert(k, v);
                }
                let mut ctx = ActionContext::with_decks(
                    slot,
                    &mut inst.settings,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                inst.action.on_load(&mut ctx);
                return ctx.commands;
            }
        }
        Vec::new()
    }

    pub fn config_rows(&self, device_key: &str, slot: &str) -> Option<Vec<BridgeConfigRow>> {
        let guard = self.inner.lock().unwrap();
        let rt = guard.decks.get(device_key)?;
        let inst = rt.instances.get(slot)?;
        let ctx = ConfigContext {
            slot,
            surface: SlotSurface::from_slot(slot),
            settings: &inst.settings,
            available_profiles: &rt.deck.available_profiles,
            active_profile_name: &rt.deck.active_profile_name,
            current_page_idx: rt.deck.current_page_idx,
            total_pages: rt.deck.total_pages,
            current_brightness: rt.deck.current_brightness,
            device_key,
            available_decks: &guard.available_decks,
        };
        Some(inst.action.config_rows(&ctx))
    }

    pub fn on_config_changed(
        &self,
        device_key: &str,
        slot: &str,
        row_idx: usize,
        change: ConfigChange,
    ) -> (Vec<HostCommand>, Option<HashMap<String, Value>>) {
        let mut guard = self.inner.lock().unwrap();
        let avail_decks = guard.available_decks.clone();
        if let Some(rt) = guard.decks.get_mut(device_key) {
            let deck = rt.deck.clone();
            if let Some(inst) = rt.instances.get_mut(slot) {
                let mut ctx = ActionContext::with_decks(
                    slot,
                    &mut inst.settings,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                inst.action.on_config_changed(&mut ctx, row_idx, change);
                let cmds = ctx.commands;
                let updated = inst.settings.clone();
                return (cmds, Some(updated));
            }
        }
        (Vec::new(), None)
    }

    pub fn on_button_clicked(
        &self,
        device_key: &str,
        slot: &str,
        row_idx: usize,
    ) -> (Vec<HostCommand>, Option<HashMap<String, Value>>) {
        let mut guard = self.inner.lock().unwrap();
        let avail_decks = guard.available_decks.clone();
        if let Some(rt) = guard.decks.get_mut(device_key) {
            let deck = rt.deck.clone();
            if let Some(inst) = rt.instances.get_mut(slot) {
                let mut ctx = ActionContext::with_decks(
                    slot,
                    &mut inst.settings,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                inst.action.on_button_clicked(&mut ctx, row_idx);
                let cmds = ctx.commands;
                let updated = inst.settings.clone();
                return (cmds, Some(updated));
            }
        }
        (Vec::new(), None)
    }

    pub fn handle_key_event(
        &self,
        device_key: &str,
        slot: &str,
        is_down: bool,
    ) -> (Vec<HostCommand>, Option<HashMap<String, Value>>) {
        let mut guard = self.inner.lock().unwrap();
        let avail_decks = guard.available_decks.clone();
        if let Some(rt) = guard.decks.get_mut(device_key) {
            let deck = rt.deck.clone();
            if let Some(inst) = rt.instances.get_mut(slot) {
                let mut ctx = ActionContext::with_decks(
                    slot,
                    &mut inst.settings,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                if is_down {
                    inst.action.on_key_down(&mut ctx);
                } else {
                    inst.action.on_key_up(&mut ctx);
                }
                let cmds = ctx.commands;
                let updated = inst.settings.clone();
                return (cmds, Some(updated));
            }
        }
        (Vec::new(), None)
    }

    pub fn handle_dial_rotate(
        &self,
        device_key: &str,
        slot: &str,
        delta: i32,
    ) -> (Vec<HostCommand>, Option<HashMap<String, Value>>) {
        let mut guard = self.inner.lock().unwrap();
        let avail_decks = guard.available_decks.clone();
        if let Some(rt) = guard.decks.get_mut(device_key) {
            let deck = rt.deck.clone();
            if let Some(inst) = rt.instances.get_mut(slot) {
                let mut ctx = ActionContext::with_decks(
                    slot,
                    &mut inst.settings,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                inst.action.on_dial_rotate(&mut ctx, delta);
                let cmds = ctx.commands;
                let updated = inst.settings.clone();
                return (cmds, Some(updated));
            }
        }
        (Vec::new(), None)
    }

    pub fn handle_dial_press(
        &self,
        device_key: &str,
        slot: &str,
        is_down: bool,
    ) -> (Vec<HostCommand>, Option<HashMap<String, Value>>) {
        let mut guard = self.inner.lock().unwrap();
        let avail_decks = guard.available_decks.clone();
        if let Some(rt) = guard.decks.get_mut(device_key) {
            let deck = rt.deck.clone();
            if let Some(inst) = rt.instances.get_mut(slot) {
                let mut ctx = ActionContext::with_decks(
                    slot,
                    &mut inst.settings,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                if is_down {
                    inst.action.on_dial_press(&mut ctx);
                } else {
                    inst.action.on_dial_release(&mut ctx);
                }
                let cmds = ctx.commands;
                let updated = inst.settings.clone();
                return (cmds, Some(updated));
            }
        }
        (Vec::new(), None)
    }

    pub fn handle_touch_tap(
        &self,
        device_key: &str,
        slot: &str,
        norm_x: f64,
        norm_y: f64,
    ) -> (Vec<HostCommand>, Option<HashMap<String, Value>>) {
        let mut guard = self.inner.lock().unwrap();
        let avail_decks = guard.available_decks.clone();
        if let Some(rt) = guard.decks.get_mut(device_key) {
            let deck = rt.deck.clone();
            if let Some(inst) = rt.instances.get_mut(slot) {
                let mut ctx = ActionContext::with_decks(
                    slot,
                    &mut inst.settings,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                inst.action
                    .on_touch_tap(&mut ctx, norm_x.clamp(0.0, 1.0), norm_y.clamp(0.0, 1.0));
                let cmds = ctx.commands;
                let updated = inst.settings.clone();
                return (cmds, Some(updated));
            }
        }
        (Vec::new(), None)
    }

    pub fn handle_touch_strip_dial_rotate(
        &self,
        device_key: &str,
        dial_index: usize,
        delta: i32,
    ) -> (Vec<HostCommand>, Option<HashMap<String, Value>>) {
        let mut guard = self.inner.lock().unwrap();
        let avail_decks = guard.available_decks.clone();
        if let Some(rt) = guard.decks.get_mut(device_key) {
            let deck = rt.deck.clone();
            if let Some(inst) = rt.instances.get_mut("touchscreen") {
                let mut ctx = ActionContext::with_decks(
                    "touchscreen",
                    &mut inst.settings,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                inst.action
                    .on_touch_strip_dial_rotate(&mut ctx, dial_index, delta);
                let cmds = ctx.commands;
                let updated = inst.settings.clone();
                return (cmds, Some(updated));
            }
        }
        (Vec::new(), None)
    }

    pub fn handle_touch_strip_dial_press(
        &self,
        device_key: &str,
        dial_index: usize,
        is_down: bool,
    ) -> (Vec<HostCommand>, Option<HashMap<String, Value>>) {
        let mut guard = self.inner.lock().unwrap();
        let avail_decks = guard.available_decks.clone();
        if let Some(rt) = guard.decks.get_mut(device_key) {
            let deck = rt.deck.clone();
            if let Some(inst) = rt.instances.get_mut("touchscreen") {
                let mut ctx = ActionContext::with_decks(
                    "touchscreen",
                    &mut inst.settings,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                inst.action
                    .on_touch_strip_dial_press(&mut ctx, dial_index, is_down);
                let cmds = ctx.commands;
                let updated = inst.settings.clone();
                return (cmds, Some(updated));
            }
        }
        (Vec::new(), None)
    }

    pub fn handle_touch_strip_swipe(
        &self,
        device_key: &str,
        is_right: bool,
    ) -> (Vec<HostCommand>, Option<HashMap<String, Value>>) {
        let mut guard = self.inner.lock().unwrap();
        let avail_decks = guard.available_decks.clone();
        if let Some(rt) = guard.decks.get_mut(device_key) {
            let deck = rt.deck.clone();
            if let Some(inst) = rt.instances.get_mut("touchscreen") {
                let mut ctx = ActionContext::with_decks(
                    "touchscreen",
                    &mut inst.settings,
                    &deck.available_profiles,
                    &deck.active_profile_name,
                    deck.current_page_idx,
                    deck.total_pages,
                    deck.current_brightness,
                    device_key,
                    &avail_decks,
                );
                inst.action.on_touch_strip_swipe(&mut ctx, is_right);
                let cmds = ctx.commands;
                let updated = inst.settings.clone();
                return (cmds, Some(updated));
            }
        }
        (Vec::new(), None)
    }

    /// Returns `true` when any mounted native action currently requests a fast tick cadence
    /// (< 150 ms), such as during smooth 60 FPS transition animations or live VU metering.
    pub fn wants_fast_tick(&self) -> bool {
        let guard = self.inner.lock().unwrap();
        guard.decks.values().any(|rt| {
            rt.instances.values().any(|inst| {
                inst.action
                    .tick_interval()
                    .map(|iv| iv < std::time::Duration::from_millis(150))
                    .unwrap_or(false)
            })
        })
    }

    /// Runs `on_tick` for every active native instance across ALL connected devices
    /// whose `tick_interval()` has elapsed. Returns `(device_key, slot, commands)`.
    pub fn tick_due(&self) -> Vec<(String, String, Vec<HostCommand>)> {
        // Small 2ms jitter tolerance on fast (<=50ms) intervals prevents timer phase aliasing
        // from skipping every other animation frame when GTK wakes 0.2ms early.
        let is_due = |elapsed: std::time::Duration, iv: std::time::Duration| -> bool {
            if iv <= std::time::Duration::from_millis(50) {
                elapsed + std::time::Duration::from_millis(2) >= iv
            } else {
                elapsed >= iv
            }
        };

        let mut guard = self.inner.lock().unwrap();
        let now = Instant::now();

        // Fast idle check: skip cloning `available_decks` and per-deck state when zero slots are due
        let any_due = guard.decks.values().any(|rt| {
            rt.instances.values().any(|inst| {
                inst.action
                    .tick_interval()
                    .map(|iv| is_due(now.duration_since(inst.last_tick), iv))
                    .unwrap_or(false)
            })
        });
        if !any_due {
            return Vec::new();
        }

        let mut results = Vec::new();
        let avail_decks = guard.available_decks.clone();

        for (device_key, rt) in guard.decks.iter_mut() {
            let deck_has_due = rt.instances.values().any(|inst| {
                inst.action
                    .tick_interval()
                    .map(|iv| is_due(now.duration_since(inst.last_tick), iv))
                    .unwrap_or(false)
            });
            if !deck_has_due {
                continue;
            }
            let deck = rt.deck.clone();
            for (slot, inst) in rt.instances.iter_mut() {
                if let Some(interval) = inst.action.tick_interval() {
                    if is_due(now.duration_since(inst.last_tick), interval) {
                        inst.last_tick = now;
                        let mut ctx = ActionContext::with_decks(
                            slot,
                            &mut inst.settings,
                            &deck.available_profiles,
                            &deck.active_profile_name,
                            deck.current_page_idx,
                            deck.total_pages,
                            deck.current_brightness,
                            device_key,
                            &avail_decks,
                        );
                        inst.action.on_tick(&mut ctx);
                        if !ctx.commands.is_empty() {
                            results.push((device_key.clone(), slot.clone(), ctx.commands));
                        }
                    }
                }
            }
        }
        results
    }

    /// Directly invokes a native action's surface-aware Cairo renderer for `(device_key, slot)`.
    /// Returns `true` if custom vector artwork was painted.
    pub fn render_slot_visual(
        &self,
        device_key: &str,
        slot: &str,
        cr: &cairo::Context,
        w: f64,
        h: f64,
    ) -> bool {
        let guard = self.inner.lock().unwrap();
        if let Some(rt) = guard.decks.get(device_key) {
            if let Some(inst) = rt.instances.get(slot) {
                if inst.action_id == "ballista.multi_action" {
                    if let Some(vslot) = active_native_multi_icon_vslot(slot, &inst.settings) {
                        if let Some(v_inst) = rt.instances.get(&vslot) {
                            return v_inst.action.render_visual_for_surface(
                                cr,
                                w,
                                h,
                                SlotSurface::from_slot(slot),
                            );
                        }
                    }
                }
                return inst
                    .action
                    .render_visual_for_surface(cr, w, h, SlotSurface::from_slot(slot));
            }
        }
        false
    }
}

fn active_native_multi_icon_vslot(
    parent_slot: &str,
    settings: &HashMap<String, Value>,
) -> Option<String> {
    let is_two_state = settings
        .get("mode")
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0)
        == 1;
    let cur_state = settings
        .get("_multi_state")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let icon_key = if is_two_state && cur_state == 1 {
        "icon_step_b"
    } else {
        "icon_step"
    };
    let step_id = settings
        .get(icon_key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && !s.starts_with("app:"))?;
    Some(MultiActionStep::virtual_multi_base_slot(
        parent_slot,
        step_id,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_editable_labels_policy_resolves_by_exact_id_and_stem() {
        let host = NativePluginHost::new();
        // Unknown external plugins default to editable on Key & Dial, never on Touchscreen
        assert!(host.is_title_editable("com_dev_HA", "com_dev_HA::Sensor", SlotSurface::Key));
        assert!(host.is_title_editable("com_dev_HA", "com_dev_HA::Sensor", SlotSurface::Dial));
        assert!(!host.is_title_editable("com_dev_HA", "com_dev_HA::Sensor", SlotSurface::Touchscreen));

        let changed = host.set_external_plugin_editable_labels(
            "com_dev_HA",
            vec![
                ("com_dev_HA::Sensor".into(), false),
                ("com_dev_HA::Light".into(), true),
            ],
        );
        assert!(changed);
        // Repeating identical policies reports unchanged
        assert!(!host.set_external_plugin_editable_labels(
            "com_dev_HA",
            vec![
                ("com_dev_HA::Sensor".into(), false),
                ("com_dev_HA::Light".into(), true),
            ],
        ));

        // Exact ID & bare stem both resolve cleanly
        assert!(!host.is_title_editable("com_dev_HA", "com_dev_HA::Sensor", SlotSurface::Key));
        assert!(!host.is_title_editable("com_dev_HA", "Sensor", SlotSurface::Dial));
        assert!(host.is_title_editable("com_dev_HA", "com_dev_HA::Light", SlotSurface::Key));
        assert!(host.is_title_editable("com_dev_HA", "Light", SlotSurface::Dial));
        assert!(!host.is_title_editable("com_dev_HA", "Light", SlotSurface::Touchscreen));
    }
}
