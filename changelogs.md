# Changelogs

## 0.5.1
- **Ballista Store "Update All" Batch Updater**:
  - Added a glowing amber **`Update All (N)`** button in the **Installed Plugins** header whenever 2 or more plugin/pack updates are available (and updated the header bar CTA to display **`Updates Available (N)`** with immediate badge sync to the main window).
  - Runs sequential updates off-thread across native plugins, `Ballista Core`, StreamController plugins, Icon Packs, and Wallpaper Packs with an inline live progress banner (`Updating <Plugin> (vX → vY)...`), concurrency locks against overlapping clicks, a single atomic rescan/hot-reload upon completion, and clear partial-failure reporting if any single download fails.
- **Atomic `dist/version` Release Check & Stale-Cache Protection** (reported by `@Pizzaaah`):
  - Updated `.github/workflows/build-zip.yml` to publish `version` atomically onto the `dist` branch alongside `source.zip`, pre-built `x86_64`/`aarch64` tarballs, and `.sha256` checksums.
  - Switched both the GUI updater (`src/ui/updater.rs`) and CLI `updater.sh` to check **`refs/heads/dist/version`** instead of `main/version` so users are never prompted to update while CI is still building new release packages.
  - Added `?v=<version>` cache-busting, `Cache-Control: no-cache`, and extracted `source.zip` version verification before replacing `~/.local/bin/ballista` to guard against CDN edge cache skew.

## 0.5.0
- **Pre-Built Binary Updater & Automated CI Builds** (contribution by `@Pizzaaah`):
  - Added automated `x86_64` and `aarch64` Linux release binary builds (`ubuntu-24.04` / `ubuntu-24.04-arm`) to the `dist` updater workflow alongside `source.zip`.
  - Updated both the in-app GUI updater (`src/ui/updater.rs`) and CLI `updater.sh` to download and strictly SHA256-verify pre-built binaries first, run an `LC_ALL=C ldd -r` runtime library & GLIBC compatibility check, and fall back seamlessly to compiling from source on older distros or unsupported architectures.
- **Icon Packs, Plugin-Exclusive Icon Themes & Wallpapers in Ballista Store**:
  - Added full `pack.json` asset pack management (`AssetPackManager`) and a dedicated Asset Picker for installing, browsing, previewing, and applying Global Icon Packs, Plugin-Exclusive Icon Themes (synced live to native plugins and Plugin Settings), and static/animated Deck & Touch Strip Wallpaper Packs.
- **Native `Clock` Inside `Multi-Action`**:
  - Enabled embedding built-in `Clock` steps inside `Multi-Action` buttons with full virtual-slot settings editing and live rendered icon mirroring on both the Ballista canvas and physical Stream Deck hardware.
- **Hardened `Ballista Core` RPC Transport & Zero-Blanking Render Cache**:
  - Added monotonic `req_id` correlation, stray-stdout/stale-response resync, `ballista-core` stderr capture into `ballista.log`, and per-resolution `visual_gen` frame caching with fallback bitmaps — fixing disappearing or swapped action icons across UI and hardware.
  - Explicitly nullified stdio on detached subprocess spawns in `Run Command`, `Launcher`, `Hotkey & Text`, and `Timer` actions.
- **Elgato Light Strip Pro & `Key Lights` Power-Off Fix**:
  - Switched `Turn Off` / `Toggle` commands to minimal `{"on": 0}` / `{"on": 1}` `PUT /elgato/lights` payloads (and partial brightness/temperature updates) so Elgato Light Strip Pro turns off reliably and preserves active RGB colors and JavaScript scenes on turn-on.
  - Hardened boolean `"on"` and scene state parsing and added diagnostic HTTP/poll warning logs.
- **Cross-Page Live-Frame & Native Bridge Ownership Isolation**:
  - Scoped `HIDDEN_LIVE_FRAMES` per device and action UUID and enforced slot-ownership filtering on native plugin bridge events so page and folder transitions never leak stale frames across slots.
- **Arch Linux `install.sh` Rustup Fix & General Polish**:
  - Automatically runs `rustup default stable` in `install.sh` when distro `rustup` shims are present without an active toolchain, alongside UI, performance, and dead-code improvements.

## 0.4.3
- **Hardware Touchscreen Persistence for Live `SetFrame` Dials**:
  - Updated `render_touchscreen_jpeg_for_dev` to composite cached live `SetFrame` dial cards (`dial_live_frames`) onto the physical Stream Deck + / + XL touchscreen strip across full-strip syncs, page switches, and setting edits — preventing live native plugin dials (such as Govee, Music Assistant, OBS Studio, and Ballista Core) from being wiped blank on physical hardware.
- **Hardware Marquee Scrolling on Live `SetFrame` Keys**:
  - Added smooth physical Stream Deck LCD marquee scrolling for overflowing Appearance labels on live `SetFrame` keys (`spawn_live_key_marquee_worker`), updating live underlying artwork in place so real-time state/color changes never reset the scroll position.
  - Preserved cached live key frames (`last_key_frames`) across single-key and full-page Appearance resyncs so editing labels or colors never flashes back to a monochrome sidebar icon.
- **Live Inspector Preview for `SetFrame` Dials & Keys**:
  - Wired `Canvas::get_live_slot_texture` into `PropertyInspector` so selecting or editing a live `SetFrame` dial or key continues displaying its live rendered card texture in the Inspector preview instead of reverting to the static sidebar SVG.
- **Built-In `Key Lights` Compact Dial Preview Polish**:
  - Tightened vertical layout spacing on compact `Key Lights` dial previews so brightness/Kelvin pills never overlap the slider bar.

## 0.4.2
- **New Built-In Core Action: `Key Lights` (Elgato Key Light Control)**:
  - Added unified **Key Lights** (`ballista.key_lights`) core action supporting **Keys** and **Stream Deck + Dials**.
  - Supports managing multiple Elgato Key Lights by LAN IP address with shared persistence (`key_lights.json`), **All Lights** or individual light targeting, live status & firmware feedback, and **Identify (Blink)**.
  - Full feature control: Power Toggle / On / Off, Brightness Set & Step, Color Temperature (Kelvin) Set & Step, Presets, RGB Light Strip auto-detection, and Dial **Dual (Tap Strip: Brightness ↔ Temp)** mode with click-to-toggle.
  - Custom centered 8-ray sun vector key icon with live Kelvin/RGB glow and `200×100` Stream Deck + dial card.
- **Market-Updatable Built-In `Ballista Core` Pack (`com_oparada_BallistaCore`)**:
  - Added the **Core Override Bridge** (`ExternalCorePlugin` over JSONL RPC with cached Cairo ARGB32 blitting) so all 14 built-in Core actions can now receive live updates directly from **Ballista Store** without requiring a full Ballista application release.
  - Built-in compiled-in core actions remain bundled as an automatic offline fallback; **Ballista Core** is protected in **Ballista Store** (`✓ Built-in`, never uninstallable, zero duplicate sidebar entries) and hot-reloads live across all connected Stream Decks on update.
- **Alphabetical Action Sidebar Sorting**:
  - Sorted actions alphabetically (`A → Z`) inside both the built-in **BALLISTA** category and every installed external plugin category in the Actions sidebar.

## 0.4.0
- **Core `Hotkey & Text` Dial Label Support**:
  - Enabled full Appearance label customization (**Label**, **Top / Center / Bottom**, **Font**, **Size**, **Color**, and visibility toggle) on **Hotkey & Text** Stream Deck + dials, defaulting newly dropped dials to **`Hotkey & Text`** at **Top** above balanced 3-keycap jog pills.
  - Enabled label compositing over native editable dial cards on both the main Touch Strip canvas and the physical Stream Deck + LCD, and auto-unhides empty hidden label slots when typing new text.
- **Core `System Metrics` Custom Typography, Storage `Usage` Style & Multi-Disk Support**:
  - Added dynamic per-metric **Label** and **Value / Percentage / Usage** font family & inline size controls in Action Settings (scoped cleanly to **`Percentage`**, **`Usage`**, and **`System Uptime`** so `Live Graph` and `Radial Gauge` stay crisp without clipping).
  - Added a new **`Usage`** display style for **RAM Usage** and **Disk Usage** with **`Used / Total`** and **`Used / Free`** formats (stacked 2-line layout on keys; widescreen readout on dials) and `df -h`-accurate Used/Free GB reporting.
  - Added automatic **Multi-Disk Drive** discovery (`/proc/mounts`) so each **Disk Usage** key or dial can independently monitor any mounted drive (e.g., `/`, `/mnt/Games`, `/mnt/Stuff`) with automatic drive labels.
- **Automated Discord Release Announcements**:
  - Added `.github/workflows/discord_release_announce.yml` and `assets/ballista-icon.png` to automatically publish formatted release changelogs to Discord on every version tag push.

## 0.3.6
- **Fixed Two-Press Requirement on `Switch Default Device` Stream Migration (WirePlumber 0.4.x / Linux Mint & Ubuntu LTS)**:
  - Removed the transient `target_dev_idx` skip in `parse_pactl_movable_stream_ids()` so eligible non-WaveController hardware streams always receive an idempotent `pactl move-sink-input` / `move-source-output` commit on the first press.
  - Added a `120 ms` background settle delay between `wpctl`/`pactl set-default` and active-stream migration (only when `pactl` is active, zero UI blocking) so WirePlumber's async `default-nodes` / `restore-stream` hooks finish cleanly before stream migration runs.

## 0.3.5
- **Fixed Multi-Dock Open/Move/Close Compact Window Restoration on KDE Wayland**:
  - Added `force_default_size()` in `DockManager` to bounce through `(-1, -1)` before committing `(restore_w, restore_h)` whenever GTK4's stored `default_size` already matches the restore target after compositor `min_size` auto-expansion (preventing GTK4's silent no-op when closing both Left and Right docks).
  - Added `transition_gen` generation guards to supersede stale settle timers during rapid multi-dock toggles, guarded `on_main_window_size_changed()` while `pending_win_size` is active, and ordered canvas scaling by transition direction (shrink before mounting on expand; unmount before forcing resize on collapse).
- **Core `Volume Control` `Switch Default Device` Active Stream Migration**:
  - Added automatic active stream migration (`pactl move-sink-input` / `pactl move-source-output`) when switching default devices so already-playing apps on Linux Mint XFCE / WirePlumber `0.4.x` move immediately to the selected hardware device, while strictly exempting WaveController virtual sinks/sources and internal plumbing/meter streams.
  - Added a **"Move Active Streams"** switch (default ON) in the `Switch Default Device` Inspector (and for dials with Dual-Device `Also Set System Default`).

## 0.3.4
- **Fixed Shrunk Stream Deck Keys When Opening From Background Tray**:
  - Updated `DockManager::compute_canvas_bounds()` (`resolve_canvas_host_bounds()`) to fall back to `default_width()` / `default_height()` before GTK4 completes initial layout allocation during `--background` startup and early `connect_map`.
  - Added `DockManager::on_window_mapped()` to perform an immediate scale pass plus an idle post-allocation resync when the window opens from the system tray without disturbing `expand_*_stack` or KWin window-move stability.

## 0.3.3
- **Fixed Window Widening & Compact Restore Breakage When Moving Window on KDE Wayland**:
  - Added `classify_window_size_change()` so no-op compositor configure events (such as KWin's titlebar window-move configure with unchanged dimensions within `±2 px`) return early without rescaling the canvas or clearing the pre-expansion restore stack.
  - Replaced static edge reservation with `actual_edge_reserved_px()`, accounting for each visible docked panel's real GTK minimum size so panels with wide controls (e.g. Button Settings docked Left) never cause the canvas to overestimate available space and ratchet the window wider.
  - Added a `canvas.container.measure()` verification loop inside `Canvas::update_scale_in_bounds()` so key scaling can never exceed `(available_w, available_h)` and force the compositor to resize the outer window.
- **Hardened Core `Volume Control` `Switch Default Device` & Diagnostics**:
  - Updated `PendingCmd::SetDefault` to execute both `wpctl set-default <node_id>` and `pactl set-default-sink/source <node_name>` with captured stderr warnings on failure for reliable default switching across WirePlumber `0.4`/`0.5` and `pipewire-pulse`.
  - Added `INFO`/`WARN` diagnostic logging in `set_default_device()` for target resolution and guarded skips (`@DEFAULT_AUDIO_*@`, unavailable, or WaveController virtual nodes), plus `default.configured.audio.sink`/`source` fallback tracking in `PwGraphParser`.
  - Fixed `Dual-Device Switch` on `Switch Default Device` keys so toggling Device 1 / Device 2 always switches the OS default device cleanly.

## 0.3.2
- **Fixed Dock Divider Rail Clicks Breaking Compact Window Size Restoration**:
  - Guarded open dock divider drag gestures with `drag_did_resize` and explicit primary-button filtering (`set_button(1)`) so clicking an open divider rail without dragging (or with sub-pixel jitter) is a complete no-op and never rescales the canvas, widens the outer window, or clears the pre-expansion restore stack.
  - Hardened double-click-to-reset (`n_press == 2`) on open divider rails to skip no-op resets, shrink the Stream Deck canvas *before* measuring GTK minimum bounds when growing toward default, clamp strictly within current window dimensions (`compute_double_click_reset_size`), suppress manual-resize detection during the reset, and preserve compact window restoration on collapse.
  - Added post-settle window-size baseline synchronization (`sync_known_window_size_after_settle`) across dock expand, collapse, drag, and reset transitions so compositor `min_size` auto-expansion is never later misclassified as a manual user resize.

## 0.3.1
- **Fixed Dock Resize Expanding the Main Window on KDE Wayland (and Other Wayland/X11 Compositors)**:
  - Snapshotted workspace bounds and opposite-edge dock space at divider drag start so resizing a dock vertically or horizontally can never enter a window-growth feedback loop.
  - Updated divider drag and double-click reset paths to scale the Stream Deck canvas *before* growing the dock and strictly clamp dock dimensions against GTK's measured `canvas.container.measure(...)` minimum size so `xdg_toplevel.set_min_size` never forces the outer window larger.
  - Lowered `Stream Deck +` minimum key scale (`74 px` → `58 px`) to provide comfortable vertical resizing headroom for Top/Bottom docks on 1080p displays.
- **Fixed Window Size Ratcheting & Compact Size Restoration When Expanding/Collapsing Docks**:
  - Updated dock layout transitions to rescale the Stream Deck canvas to the target window bounds *before* mounting expanded docks or shrinking the window, eliminating repeated open/close width ratcheting.
  - Added per-axis pre-expansion window size restoration (`set_default_size`) when collapsing docks back down (handling single- and multi-panel toggle orders cleanly), while automatically skipping maximized, fullscreen, or tiled windows and honoring manual user resizes performed while a dock is open.
- **Added Short Dock Discovery Tooltips**:
  - Added concise live-updating tooltips on dock divider rails (`"Right-click to unlock docks"` / `"Right-click to lock docks"` / `"Right-click for dock options"`) and unlocked dock drag headers (`"Drag to move · Right-click to lock"`).

## 0.3.0
- **OBS-Style Dockable Workspace (`Actions` & `Button Settings`)**:
  - Added a modular GTK4 `DockManager` allowing both the **Actions** sidebar and **Button Settings** inspector to be docked to any window edge (**Left**, **Right**, **Top**, or **Bottom**), stacked side-by-side/vertically when placed on the same edge, or popped out into independent themed floating windows (**`Actions — Ballista`** and **`Button Settings — Ballista`**) with 1-click **Dock**, edge-picker menu, double-click titlebar re-dock, and close-to-re-dock safety.
  - **Locked by Default (Zero Default Layout Disruption)**: Ships **Locked** in the familiar default arrangement (**Actions** on Right, **Button Settings** on Bottom, **Full-Height Docks** ON) with zero extra chrome. Locking restricts panel moving and undocking only — divider resizing, double-click size reset, and collapse toggles (`Ctrl+\`, `F9`, `Ctrl+Shift+\`, `Ctrl+J`) remain active at all times.
  - **OBS-Style Right-Click Docks Menu & Live Expanding Drop Gaps**: Right-clicking panel headers, empty dock areas, divider rails, or the headerbar opens a compact Docks menu (`Lock Docks`, `Full-Height Docks`, `Reset Docks`, `Actions`, `Button Settings`). When unlocked, dragging any dock header near an edge smoothly slides open a live shaded placeholder gap sized to that panel's actual saved dimensions and commits only on release.
  - **Fluid Inspector Scaling & 2D Canvas Fit**: Upgraded `PropertyInspector` to switch automatically into a stacked vertical layout when docked **Left/Right** or floated narrow (`< 540px`) with fluidly scaling captions, dropdowns, sliders, and inputs (`260–660px`, zero horizontal clipping), and updated `Canvas::update_scale_in_bounds` to fit Stream Deck grids cleanly within both available width and height.
  - **Backwards-Compatible Layout Persistence**: Extended `window_state.json` with lock state, full-height mode, dock placements, per-orientation dock sizes, and floating window dimensions while seamlessly migrating existing configs.

## 0.2.15
- **Unified On-Draw Update Checks & Settings Integration**:
  - Replaced the 4-hour background timer with unified **Ballista + Ballista Market plugin** checks triggered on every window draw (`window.connect_map`, covering cold launches and restores from the system tray) with a 60-second cooldown, strictly gated by the **Automatic update check** toggle (zero polling while hidden in tray).
  - Added HTTP `ETag` (`If-None-Match` → `304 Not Modified`) support to `refresh_market_catalog_json()`, live headerbar Store badge synchronization as soon as the Store finishes refreshing `catalog.json`, and in-session dismissal guards so closed Ballista update modals never nag on repeated tray restores.
  - Wired **Settings → About → Check for Updates** to check both Ballista and Ballista Market plugins in parallel, lighting up the headerbar Store badge immediately and reporting a combined status/toast.
- **Collapsible Appearance & Action Settings Inspector Rail**:
  - Added a matching horizontal draggable divider rail (`.inspector-divider-rail`) with a centered `v` / `^` collapse toggle, drag-to-resize grips, click-collapsed-rail expand, double-click default height reset (`300 px`), **`Ctrl+Shift+\`** / **`Ctrl+J`** keyboard shortcuts, persisted `inspector_hidden` / `inspector_height` state (with legacy `work_paned_position` migration), and automatic Stream Deck canvas rescaling into freed vertical space.

## 0.2.14
- Fixed **Core `Hotkey`** (`ballista.hotkey`) **Print Screen / SysRq** key not being detected either when pressing it physically during **Capture Key** or when typing `Print` into the **Keyboard Key** field:
  - **Physical Capture Detection**: Added `Key::Print` to `gdk_key_to_token()` so pressing Print Screen during the interactive **Capture Key** recorder now resolves to the `Print` token and commits to the field (previously produced no token and silently did nothing).
  - **Typed String Parsing**: Added `print`, `printscreen`, `prtsc`, `prtscn`, `prtscr`, and `sysrq` aliases to both `parse_linux_keycode()` (evdev keycode `99` / `KEY_SYSRQ`) and `to_xdotool_keysym()` (`Print` keysym), so typing `Print` (and common abbreviations) into the combo field now correctly fires the Print Screen keypress via `/dev/uinput`, `ydotool`, or `xdotool`.
  - **Evdev Capture Mapping**: Added evdev keycode `99` → `Some("Print")` to `evdev_keycode_to_token()` and extended the capture roundtrip unit test to cover code 99.

## 0.2.13
- Fixed **Core `Volume Control`** (`ballista.volume`) standalone **`Switch Default Device`** and **`Set Volume`** keys ignoring custom **`Slider Color`**:
  - **Consistent Custom Ring Color Across Key Modes**: Aligned `effective_live_meter()` and `render_key_standalone()` with `config_rows()` so standalone `Set Volume` and `Switch Default Device` keys (which do not use Live Peak Meter) immediately render the selected custom `Slider Color` instead of staying stuck on VU green when `live_meter` defaults to `true`.

## 0.2.12
- Fixed **Core `Volume Control`** (`ballista.volume`) DX Radial dial custom color arc inconsistency and hardened PipeWire audio & Stream Deck USB HID handling:
  - **Consistent Custom `Slider Color` When Live Peak Meter Is OFF**: Gated the DX Radial 2.0 s white adjustment-peek arc strictly to Live Peak Meter ON so turning a dial with Live VU OFF always renders the user's custom `Slider Color` (plus amber >100% boost), and fixed the silent-target `on_tick()` expiration transition so the 2.0 s white peek cleanly restores when Live VU is ON without requiring a deck switch.
  - **PipeWire `softMute`, Partial `Props` Preservation & Coalesced Mute Commands**: Updated `PwGraphParser` to honor `mute || softMute` and preserve unchanged volume/mute fields across partial PipeWire `Props`/`Route` updates, coalesced `PendingCmd::SetMute` latest-wins per `(kind, target_id)` to prevent rapid tap echoes, and added `wpctl`/`pactl` failure diagnostics to `ballista.log`.
  - **USB HID Input Buffer & Startup Drain Hardening**: Increased the HID listener read buffer to `512` bytes (matching Stream Deck + / + XL / Studio `EP 0x81 IN` `wMaxPacketSize`), added a bounded non-blocking stale-report drain on device open, and added `DEBUG`-gated raw HID touch-report hex logging.

## 0.2.11
- Improved simultaneous 3-slot (`Top`, `Center`, `Bottom`) and multi-state plugin label support:
  - **Auto-Reveal on Icon-Backed Actions & User Eye-Hide Protection**: Non-empty plugin `set_label` calls on normal (`show_labels: true`) actions with default icon assets now automatically reveal that label slot (dropping stale hidden fallback titles), while explicit Inspector eye (`👁`) hides persist via `user_visibility_override` so future plugin updates never re-show labels the user hid.
  - **Per-State & Shared All-States `SetLabel` Targeting**: Added optional `state: Option<usize>` (`0` | `1`) and `all_states: bool` fields to `BridgeEvent::SetLabel` (and Python `set_label` / `set_top_label` / `set_center_label` / `set_bottom_label`), allowing 2-state keys to pre-populate per-state labels with zero inactive-state flicker or apply a shared label across all states in one call.
  - **Inspector 3-Slot Visual Indicators**: Added active (solid accent dot) and hidden (hollow ring) indicators plus per-slot status tooltips on the Inspector's `Top`, `Center`, and `Bottom` buttons, with live sync during plugin `set_label` updates.

## 0.2.10
- Added per-action label visibility and editability policies (`show_labels` and optional `editable_labels`) for Native Rust and StreamController plugins via `BridgeActionMeta` (`plugin_initialized`), `manifest.json`, and the Python bridge:
  - **Self-Rendered Mode (`"show_labels": false`)**: Suppresses default titles on action drop and hides Inspector **Appearance → Label & Font** controls (matching built-in self-rendered actions like Clock, System Metrics, and Volume Control) while still honoring explicit plugin `set_label` calls if emitted.
  - **Clean Default, User-Editable Mode (`"show_labels": false, "editable_labels": true`)**: Starts with no label on drop (`show_title = false`) while keeping Inspector Label & Font controls visible so users can optionally add or rename custom labels (e.g., renaming Home Assistant entities).
  - **Read-Only Plugin Label Mode (`"show_labels": true, "editable_labels": false`)**: Renders plugin-pushed `set_label` readouts while hiding Inspector Label & Font inputs so users cannot accidentally override dynamic status text.
  - **Full Surface Parity**: Enforced consistently across Inspector Appearance controls, Studio Canvas, static dial rendering (`paint_touchscreen_dial_slot`), and live `set_frame` / transition overlays, with live UI and hardware refresh when policies arrive via `plugin_initialized`.

## 0.2.9
- Fixed **Core `Soundboard`** audio playback compatibility across older PipeWire versions (such as PipeWire `1.0.5` on Linux Mint 22 / Ubuntu 24.04 LTS and PipeWire `0.3.x`):
  - **Automatic `pw-play` Capability Detection**: Probes `pw-play --help` once to detect `--raw` (introduced in PipeWire `1.4`) and `-P` (`--properties`) support, passing `--raw` only on PipeWire `>= 1.4` and omitting it on older PipeWire builds where `-` natively streams raw PCM from stdin.
  - **Runtime Audio Backend Failover & Diagnostics**: Captures non-blocking `stderr` and detects immediate subprocess exits so failed backends automatically fall over along `pw-play` → `pacat` → `aplay` instead of silently failing, logs the active backend/target sink and any backend errors to `ballista.log`, and surfaces persistent playback errors in the Soundboard inspector.

## 0.2.8
- Added **Drag-and-Drop Page Rearrangement** for both top-level pages and multi-page folders:
  - **Quick `Shift + Drag` & Right-Click `Rearrange Pages` Mode**: Hover the bottom `Pages:` pill and hold **`Shift`** to wake up a gentle staggered jiggle animation and drag pages directly (closing automatically when `Shift` is released), or right-click any page chip and select **`Rearrange Pages`** for persistent reordering with a **`✓ Done`** pill button and **`Esc`** exit (disabled when only 1 page exists and auto-closing on device, profile, or folder switches).
  - **iOS/Android Push-Aside Physics & Live Number Updates**: Neighboring page chips glide smoothly aside (`translateX`) while continuing to jiggle, immediately updating both the pushed chips' numbers and the floating drag badge (`3 → 2 → 1`) in real time, with snap-reset drop handoff and smooth spring-back on cancel.
  - **Automatic Reference Integrity**: Reordering top-level pages automatically remaps 1-based `Go to Page` (`Deck Control`, same-deck and cross-device) and `Multi-Action` `SwitchPage` (`steps` & `steps_b`) targets in both profiles and live mounted runtimes, auto-renumbers unnamed `"Page N"` pages, and preserves custom names.
- Added opt-in **Page Cycling** switches (disabled by default) in **Core `Deck Control`**:
  - **Next Page key**: **`Cycle to First Page`** (*Jump back to Page 1 when on the last page*).
  - **Previous Page key**: **`Cycle to Last Page`** (*Jump to the last page when on Page 1*).
  - **Dial Page Switcher**: **`Cycle Pages`** (*Wrap around between the first and last pages*).
- Added a per-page **`Hide Page Name`** toggle inside **Configure Page (`⚙`)**:
  - Hides the custom title heading above the deck grid while keeping the page name visible in page chip tooltips, `Go to Page` actions, Dial Page Switcher cards, and folder breadcrumbs.

## 0.2.7
- Added native Rust **Core `Soundboard`** (`ballista.soundboard`) inside **Ballista Core** (`KEYS_AND_DIALS`) with 1:1 Elgato Stream Deck Soundboard parity:
  - **Audio Formats & Playback Engine**: Supports **MP3**, **WAV**, **FLAC**, and **M4A** (AAC / ALAC) via pure-Rust `symphonia` decoding (with `ffmpeg` fallback), 64 MB decoded clip caching + streaming for long tracks, polyphonic soft-clipped overlap, click-free slew ramps, and zero idle audio subprocesses.
  - **Full Action Modes, Fades, Volume & PipeWire Output Routing**: Includes **Play / Stop**, **Play / Overlap**, **Play / Restart**, **Loop / Stop**, and **Stop All Audio**; **Fade In**, **Fade Out**, and **Fade In & Out** (`1–5s`); `0–100%` clip volume; inline audio picker & preview (`▶`/`⏹`); PipeWire `Audio/Sink` routing (including WaveController virtual sinks); cross-page persistent playback; Multi-Action `PlaySound` step support; and custom monochrome **`ballista-soundboard-symbolic`** sidebar icon with live equalizer key artwork.
- Refined **Core `Volume Control`** (`ballista.volume`):
  - **Automatic `1×2` Vertical Stitching**: Vertically adjacent Volume Control keys targeting the same device automatically stitch into a `1×2` vertical slider without selecting a separate mode, with live-drop target/style inheritance, Top Master → Bottom mirroring (`MirrorSlotSettings`), intentional Bottom-target unpairing, and seamless legacy `"volume_slider"` migration.
  - **Strictly Transparent `1×1` & `1×2` Key Visuals**: Removed opaque black backdrops on both standalone keys and stitched `1×2` sliders, isolating the hollow slider thumb cutout inside a Cairo group so custom page wallpapers shine cleanly underneath on both Studio Canvas and physical hardware.
  - **Strict WaveController Virtual-Node Exclusion**: Excluded WaveController-managed virtual PipeWire sinks/sources (`WaveController_*`, `WaveController_Channel_*`, internal FX/monitor loopbacks) from core Volume Control device lists and command dispatch while keeping them available for Soundboard routing and preserving physical Elgato hardware (`Wave XLR`, etc.) and non-WaveController defaults untouched.

## 0.2.6
- Improved **Ballista Store** image caching and screenshot gallery layout:
  - Hashed cached plugin icons and Spotlight thumbnails by URL and plugin version (`icon_<hash>.<ext>`, `thumb_<hash>.<ext>`) with automatic stale-file pruning and live Detail page refresh so updated Store icons appear immediately instead of sticking on legacy cached files.
  - Replaced the single-row horizontal screenshots container on Plugin Detail pages with a 3-column wrapping `gtk::Grid` so plugins with 4–6 screenshots wrap cleanly onto a second row without stretching the fixed `940 × 840` Store modal.

## 0.2.5
- Fixed dropping panoramic **Touch Strip Actions** (such as **TouchPulse**) onto the Stream Deck + / + XL Touch Strip:
  - Stopped seeding the plugin's fallback store `assets/icon.png` into `touchscreen_action.appearance.icon_path`, so newly dropped Touch Strip actions start cleanly transparent instead of stretching the plugin's icon across the strip as a wallpaper.
  - Preserves any existing standalone Touch Strip wallpaper when dropping or replacing a Touch Strip action.

## 0.2.4
- Added native Rust **Core `Volume Control`** (`ballista.volume`) inside **Ballista Core** (`KEYS_AND_DIALS`):
  - **PipeWire-Native Backend**: Event-driven `pw-dump -m -N` + `wpctl` discovery for output sinks, input sources, and per-application playback streams with passive real-time VU metering, `100%` / `150%` ceiling option, and **Dual-Device Switch** (including optional `wpctl set-default`).
  - **DX Radial & Slider Dials + Standalone & `1×2` Vertical Slider Keys**: Supports **DX Radial** and **Slider** dial styles, standalone keys (**Mute Toggle**, **Set Volume**, **Switch Default Device**), and exclusive **`1×2` vertical key sliders** with **Hold-to-Repeat**, custom slider color when Live VU is disabled, and crisp label/thumb clearance.
- Improved **Page Configuration & Wallpaper UX**:
  - Moved **Page Configuration** out of the page chip right-click menu to a dedicated monochrome cogwheel button (`Page Configuration`) positioned cleanly outside the optically centered page pill (leaving `Duplicate`, `Delete`, `Copy`, and `Paste` on right-click).
  - Replaced the `Coverage` dropdown inside **Configure Page** with **Wallpaper Image first** + automatic coverage detection (from filename tags, exact/tight image header dimensions, and existing Touch Strip overrides) paired with a compact **`Extend to Touch Strip`** toggle switch for one-click overrides on arbitrary wallpapers.
- Added **`Disable Events`** toggle to the core **Calendar** action:
  - Collapses Calendar settings to `Disable Events` + `Date Color`, eliminates all background D-Bus/EDS/Akonadi/ICS polling, enlarges & centers the tear-off day number on LCD keys, and displays a dedicated full-width **Date-Only** card (`Weekday / Month Day / Year · ISO Week`) on Stream Deck + / + XL dials.
- Fixed idle/boot **Branding "B" Logo Centering** across **Stream Deck + XL** (`4×9` → centered `4×3`), **Original/MK.2** (`3×5` → `3×3`), **Mini** (`2×3`), and **Studio** (`2×16` → square-preserving `2×2`).

## 0.2.3
- Added **Page Wallpaper Support** (static `PNG`, `JPEG`, `WebP`, `BMP` and animated `GIF`, `WebP`, `APNG`) inside **Configure Page** (for both top-level pages and folder pages):
  - **Device-Aware Coverage Modes**: On **Stream Deck +** and **Stream Deck + XL**, choose between **`Buttons + Touch Strip`** (`800×520` / `1200×650`, spanning both the button grid and Touch Strip as one continuous bezel-compensated image) or **`Buttons Only`** (`800×388` / `1200×525`, leaving the Touch Strip independent). On all other visual Stream Deck models (Mini, Original, MK.2, XL, Neo, Studio), wallpapers cleanly span the button grid; Stream Deck Pedal hides the wallpaper section automatically.
  - **Smart Layering & Precedence**: Per-key custom background colors (`bg_color`) cleanly override the page wallpaper on that key, explicit Touch Strip wallpapers/colors override the Touch Strip slice when configured, and icons, labels, native Cairo widgets, and alpha-transparent live plugin `SetFrame` graphics (including dial cards and TouchPulse) composite smoothly on top.
  - **Background Dim Slider (`0%–80%`) & Live Preview**: Adjust wallpaper dimming for crisp button label legibility with an instant aspect-matched preview and dynamic 1× / 2× recommended pixel dimensions per device and coverage mode.
  - **Lockstep Synchronized Animation**: Animated GIF/WebP/APNG page wallpapers advance every button (and the Touch Strip when enabled) in lockstep via a single hardware worker with per-frame JPEG caching, occluded-key skipping, adaptive frame-rate guardrails for XL / + XL decks, and tray-paused Studio Canvas preview playback.

## 0.2.2
- Added full **Numpad Key** support (`KEY_KP0`–`KEY_KP9`, `KEY_KPPLUS`, `KEY_KPMINUS`, `KEY_KPASTERISK`, `KEY_KPSLASH`, `KEY_KPDOT`, `KEY_KPENTER`, `KEY_KPEQUAL`, `KEY_KPCOMMA`, and `KEY_NUMLOCK`) across Linux `/dev/uinput`, `ydotool`, and X11 `xdotool` (`KP_*` keysyms):
  - Supports flexible aliases including `Numpad0`–`Numpad9`, `Num0`–`Num9`, `KP_0`–`KP_9`, `Numpad+` / `NumpadAdd`, `Numpad-` / `NumpadSubtract`, `Numpad*`, `Numpad/`, `Numpad.`, `NumpadEnter`, and `NumLock`, with smart chord splitting so shortcuts like `Ctrl+Numpad+` parse cleanly.
- Added an interactive **`Capture Key`** recorder (`HotkeyRow`) for **Hotkey & Text** (`Keyboard Key`, `Second Key (State 2)`, and Stream Deck + **Dial Jog** bindings) as well as a compact capture button on **Multi-Action** Hotkey steps:
  - Click **`Capture Key`** and press any physical key or modifier combination (including Numpad keys, `Esc`, `Tab`, `Delete`, `F1`–`F20`, and chords) with live held-modifier preview (`Ctrl+Shift+…`), exact hardware evdev capture even with NumLock off, and safe shortcut isolation while listening.
- Added placeholder and hover-tooltip support for inspector `EntryRow` subtitles.

## 0.2.1
- Added an **Integrated Collapsible Actions Sidebar Divider** with a centered **`>` / `<`** toggle built directly into the draggable resize border:
  - Replaced the horizontal `gtk::Paned` with a sleek `14px` vertical divider rail featuring smooth, jitter-free drag-to-resize on the upper and lower grips (`220–560px` range), double-click to reset to default width (`320px`), and a single clean accent highlight line on hover/drag.
  - Clicking **`>`** hides the Actions sidebar and expands the Stream Deck canvas and Property Inspector to full width; clicking **`<`** (or anywhere along the docked right-edge rail) immediately restores your exact previous sidebar width.
  - Added keyboard shortcuts (**`Ctrl+\`** and **`F9`**) to toggle the sidebar, automatic unhide when focusing search via **`Ctrl+F`**, and persistent `sidebar_hidden` / `sidebar_width` state across restarts (migrating legacy `sidebar_position` configs seamlessly).
  - Added clean text ellipsizing on sidebar category titles and row subtitles so narrowing the sidebar stays crisp down to `220px`.

## 0.2.0
- Added **Hardware Live Compositing for Animated Touch Strip Wallpapers** (GIF, WebP, and APNG) on **Stream Deck +** (`800×100`) and **Stream Deck + XL** (`1200×100`):
  - Animated wallpapers now continue playing smoothly underneath panoramic **Touch Strip Actions** (such as **TouchPulse** live RGBA overlays and native Cairo strip renderers) as well as **Per-Dial Actions** (live `SetFrame` dial cards with persistent labels, native Cairo dials, and static dial icons/labels).
  - Replaced conflicting direct USB writes during live updates with a race-free per-`(frame, overlay_rev)` compositing and JPEG cache inside the touchscreen animation worker.
- Refined the **Ballista Store Plugin Detail Page** and **My Plugins** tab:
  - Combined the separate `Installed` status pill and red `Uninstall` button into a single unified dropdown control: green **`✓ Installed | ▾`** (`gtk::MenuButton`) when up-to-date, and amber **`Update vX.Y.Z | ▾`** (`adw::SplitButton`) when an update is available—exposing **`Uninstall`** inside the dropdown menu and restoring to green **`✓ Installed | ▾`** once updated.
  - Removed the redundant short description tagline beneath the plugin title on the Detail page (preserving it for Store browse cards and as a fallback when a full description is empty).
- Added an **Uninstall Configuration Confirmation Dialog** (`adw::AlertDialog`): uninstalling any plugin now prompts whether to **Keep Configuration** (preserving saved settings for future reinstalls) or **Delete Configuration** (permanently purging native `plugin_data`, StreamController `settings/plugins` including folder-name aliases, and runtime cache directories).

## 0.1.20
- Added an Elgato-style **Page Right-Click Context Menu** on every page chip (`1`, `2`, `3`, …) across both top-level pages and multi-page folders:
  - **Duplicate**: deep-clones the page (keys, dials, Touch Strip action/swipe mode, Multi-Action step IDs, and nested folder trees with fresh UUIDs) immediately after the selected page (up to 10 pages).
  - **Delete**: removes any active or inactive page (preserving at least 1 page) and cleanly prunes orphaned folder trees.
  - **Copy & Paste**: copies entire pages onto an app-wide clipboard for pasting across pages, profiles, folders, and connected Stream Deck models (automatically enforcing target hardware key/dial/Touch Strip bounds and folder Back-key invariants).
  - **Configure…**: opens a clean modal dialog to set or clear a page's custom name (with live propagation to `Go to Page` keys and Page Switcher dials across all connected decks).
- Added a clean, pure-text **Custom Page Title** centered above the key grid (automatically hidden whenever a page uses a default `"Page N"` name).
- Simplified the workspace UI by removing the Property Inspector page name/lock pill, the page-bar trash icon, and per-page locking (legacy profiles with `"locked": true` load seamlessly as unlocked).
- Made **Page 1** the automatic default page on startup so every profile and connected Stream Deck opens cleanly on Page 1 when Ballista is re-opened.

## 0.1.19
- Expanded **Host-Driven Slot Transitions** (`set_frame` and `set_media`) with **12 new horizontal and vertical card transition styles** powered by clipped bilinear blitting and analytical rounded-box drop shadows (`< 0.25 ms`/frame at 60 FPS Studio Canvas / ~30 FPS Stream Deck hardware):
  - **Carousel** (`carousel_left`, `carousel_right`, `carousel_up`, `carousel_down`, default `220 ms`): rounded cards separated by a dark gutter with subtle `96%` scale dip and gentle dimming.
  - **Deep Z-Rise Peel** (`deck_left`, `deck_right`, `deck_up`, `deck_down`, default `300 ms`): two-beat depth peel where the foreground card lifts and slides away with a soft trailing shadow while the deep `70%` rear card surges forward into focus.
  - **3D Deck Shuffle** (`shuffle_left`, `shuffle_right`, `shuffle_up`, `shuffle_down`, default `320 ms`): cards separate along the active axis, flip Z-order mid-flight so the rear card sweeps in front with a drop shadow, and tuck the previous card behind.
- Preserved all 10 existing basic & utility transitions (`slide_*`, `crossfade`, `pop`, `flip_*`, `wipe_*`) and added per-style default duration resolution (`TransitionKind::resolve_duration_ms`).

## 0.1.18
- Added the built-in cross-DE **Calendar** core action (`Keys` & `Dials`, monochrome `x-office-calendar-symbolic` sidebar icon): auto-detects **GNOME / Evolution Data Server** (D-Bus, preserving calendar accent colors), **KDE Plasma / Akonadi** (`konsolekalendar` + `eventviewsrc` colors + `std.ics` fallback), or universal **`.ics` files, `vdirsyncer` directories, and `https://` / `webcal://` feeds** with full RFC 5545 recurrence (`RRULE`, `EXDATE`, `RECURRENCE-ID`, all-day & multi-day events), paged `120×120` key carousels, vertical-scrolling `200×100` dial cards, 10-second idle auto-return, and buttery **60 FPS Studio Canvas / ~30 FPS hardware** continuous spring-physics scrolling with pixel-cached cards.
- Added **System Uptime** to **System Metrics** (emerald-green readout with boot timestamp `Since HH:MM` / `Up Day HH:MM`, reading `/proc/uptime` with `sysinfo` fallback and hiding irrelevant style/accent rows).
- Added **Host-Driven Slot Transitions** (`crossfade`, `slide_left`, `slide_right`, `slide_up`, `slide_down`, `pop`, `flip_x`, `flip_y`, `wipe_up`, `wipe_right`) on both `set_frame` and `set_media` plugin events: plugins emit a single destination frame with an optional `transition: { kind, duration_ms? }` and Ballista smoothly composites at 60 FPS on Studio Canvas and ~30 FPS on Stream Deck hardware with seamless mid-flight interruption blending and zero idle wakeups.
- Added **Animated WebP & APNG** playback alongside animated GIFs (up to 240 frames) across LCD keys, Touch Strip wallpapers, Studio Canvas, Inspector previews, and file pickers — with alpha-over-black compositing for crisp transparent animated stickers on hardware.
- Extended the native & bridge plugin protocol: `create_action` now includes deck grid and native key pixel dimensions (`rows`, `cols`, `key_width`, `key_height` alongside `strip_width`, `strip_height`, `dial_count`), and a new `device_sleep` command (`sleeping: true | false`) notifies plugins on per-device sleep/wake, screen lock/unlock, and system suspend/resume so active animations drop to 0% CPU while asleep.

## 0.1.17
- Added **Inline Companion Controls** (`inline: true` on `BridgeConfigRow`, hard-capped at 1 inline companion per row) so plugins can place a trailing button or control directly beside a preceding row in the Property Inspector (e.g. `[ Available Devices ▾ ] [ Enable ]`) — and as an inline suffix button on Libadwaita rows in Global Plugin Settings and Multi-Action step dialogs — while keeping independent indices, sensitivity, and in-place live patching.
- Fixed empty row titles (`title: ""`) in the Property Inspector leaving behind a stray `":"`, rendering a clean blank alignment spacer instead.
- Added Libadwaita 1.5 build compatibility (Ubuntu 24.04 LTS / Linux Mint 22.x) with runtime detection for Libadwaita 1.6+ features.

## 0.1.16
- Added full-width panoramic **Touch Strip action support** (`touch_strip` / `supports_touch_strip` surface capability with a dedicated **`TOUCH STRIP`** badge) for Stream Deck + (`800×100`) and Stream Deck + XL (`1200×100` with 90° CCW hardware transform), kept cleanly distinct from legacy per-dial touchscreen cards.
- Implemented **Exclusive Dial Ownership**: assigning a panoramic Touch Strip action routes all physical dials, short/long touch taps, and optional swipe gestures (`Switch Pages`, `Disabled`, or `Send to Touch Strip Action`) exclusively to the Touch Strip action while preserving underlying per-dial actions and strip wallpapers non-destructively for instant restoration on removal.
- Upgraded the Studio Canvas, Property Inspector, and StreamController Python compatibility bridge with full-strip live `SetFrame` rendering (full & partial dirty-rect regions), Capture-phase Touch Strip drag-and-drop & context menu, Canvas dial highlight rings, native file & font pickers (`FontRow`), `#RRGGBBAA` colors, and collapsible nested `ExpanderRow` trees (enabling StreamController panoramic plugins such as **TouchPulse**).

## 0.1.15
- Added explicit multi-line **`Enter`** support across all three label positions (**Top**, **Center**, **Bottom**) on keys, Studio Canvas previews, Inspector previews, and Stream Deck + dial cards: lines center horizontally per line, anchor by position (Top downward, Center vertically centered, Bottom upward), and keep short split lines stationary without marquee scrolling (scrolling only individual overflowing lines).
- Replaced the Inspector **`Label:`** input with a compact auto-growing `gtk::TextView` that stays at single-line (`34px`) height by default and grows smoothly (`54px` → `74px`) as you press **`Enter`**, shrinking right back to 1 line when empty or single-line.

## 0.1.14
- Reworked button and dial **Label** appearance editing into three independent position slots (**Top**, **Center**, **Bottom**): renamed `Title:` → **`Label:`** (blank input with no placeholder text) with plain **`Top`**, **`Center`**, and **`Bottom`** selector buttons tucked directly underneath, and consolidated **`Font:`** (`Font`, `Size`, and `Text Color` swatch) onto a single row.
- Made label text, visibility eye toggle (`👁`), font family, font size, text color, and plugin custom-override protection completely independent per position across single- and multi-state keys, Stream Deck + dial cards, live preview tiles, marquee animations, and hardware LCD/touchstrip rendering, while transparently preserving legacy single-title profiles.

## 0.1.13
- Fixed **Ballista → Media (`Track Info`)** Artist and Track Name overlays not displaying on keys (updating `HostCommand::SetLabel` label visibility and hashing rendered base pixels into hardware marquee signatures so scrolling track titles immediately refresh when async album art finishes loading), and added a **`Show Track Info`** toggle (`true` by default; disables both text and dark scrim when off).
- Added smart **Auto-Stitching `2×2` and `3×3` Pure Album Art Grids** for **Media (`Track Info`)** keys: placing adjacent Track Info keys in a `2×2` or `3×3` square automatically combines them into one crisp, edge-to-edge album cover (upgraded to `480×480` supersampled art decoding) governed by the top-left **Master Key**, with an **`Auto-Stitch Grid`** per-key toggle to opt out anytime.
- Added custom monochrome symbolic vinyl-grid icons (`media-grid-2x2-symbolic` and `media-grid-3x3-symbolic`) and an Inspector **`CalloutRow`** banner highlighting the top-left Master Key with a one-click **`Select Master Key`** jump button on member tiles.

## 0.1.12
- Added cross-device **Copy & Paste** for Keys and Dials via both right-click context menus (`Copy`, `Paste`, `Delete` on keys, touch-strip segments, and rotary dials) and keyboard shortcuts (`Ctrl+C` / `Ctrl+V`, safely ignored while typing in text inputs).
- Copies persist across any connected Stream Deck, profile, page, or folder, work on both empty and occupied slots with clean runtime rebinding & toast feedback, regenerate isolated Multi-Action step IDs (`icon_step` / `icon_step_b` preserved), and **deep-clone full multi-page & nested Folder trees** with automatic Back-key restoration when pasting touchscreen folders onto non-touchscreen decks.
- Enforces Page Lock, Folder Back protection, hardware slot bounds, and `TargetCaps` surface compatibility across both built-in and external plugins, and cleanly prunes unreferenced folder trees when a folder key is overwritten or deleted.

## 0.1.11
- Fixed live `SetFrame` plugin keys and touch-strip dials (such as OBS Studio audio sliders, active scenes, and live gauges) reverting to stale resting icons when locking/unlocking a page, renaming a page, resizing panes, or receiving state updates on a sibling slot.

## 0.1.10
- Fixed **Stream Deck + XL** partial touchscreen dial updates (`0x02 0x0C`) not rendering on hardware: removed the incorrect coordinate swap/inversion in the USB HID packet header so partial `200×100` dial updates send unrotated logical coordinates per Elgato's official Stream Deck + XL HID specification (while keeping the 90° CCW JPEG payload rotation).
- Switched **Stream Deck + XL** full-strip (`1200×100`) touchscreen uploads to Elgato's dedicated `0x02 0x0B` (*Update Window Image*) command and added HID packet regression tests covering all 6 Plus XL dial segments, Plus XL full-strip updates, and Stream Deck + compatibility.

## 0.1.9
- Added **Multi-Page Folders** (up to 10 pages per folder with full custom naming, locking, and persistence) and optional **"Slide on touch strip to exit folder"** on Stream Deck + / + XL (hides Key 0 Back so slot 1 can hold a regular action, restoring non-destructively if disabled).
- Added Multi-Action **"Use Action Icon"** per-step toggle with an aligned 5-slot step rail and live multi-state media/state synchronization (including animated GIFs and live plugin toggle states such as Discord Mute/Deafen).
- Major **UI Snappiness & Performance Overhaul**: cached & debounced `WindowState` I/O, instant Ballista Store opening from local cache with background refresh + rich search + keyboard navigation (`Escape`, `Alt+Left`, Lightbox arrows), instant App Picker with progressive icon loading, zero-polling POSIX signal handling, single-slot hardware syncing, debounced key/page typing, and main-window shortcuts (`Ctrl+F`, `Escape`, `Ctrl+,`).
- **Hardware, Bridge & Built-in Plugin Upgrades**: non-blocking split-socket Network Deck handling with clean EOF shutdown, parallel network dock probing, lazy Python bridge startup, shared `Condvar` key-hold worker, persistent `/dev/uinput` hotkeys (eliminating ~126ms latency per press and double-typing), idle-gated MPRIS/Run Command/GPU polling, wall-clock Timer Dial accuracy, and `lto = "thin"` stripped release builds (~35% smaller binary).
- **Settings & Updater Polish**: fixed secondary-device profile persistence in Preferences, moved Autostart toggle off the GTK main thread, switched folder/log launchers to `gtk::FileLauncher`, guarded closed-parent manual update checks, and prevented clicking **Update** from disabling future update checks.

## 0.1.8
- Added **Custom Page Naming & Per-Page Locking**: rename pages directly from the centered Page Name & Lock pill in the Property Inspector header (defaulting to `Page 1`, `Page 2`, …) and lock individual pages — including nested Folders — against accidental edits, drag-and-drop moves, clears, or page deletion while keeping live hardware execution intact. Locked page chips highlight in red with explanatory hover tooltips.
- Added cross-device **Deck Control → Go to Page** targeting: pick any connected Stream Deck and strictly its existing created pages, with automatic top (Device Name) and bottom (Custom Page Name) labels that live-sync across all connected decks on page rename, addition, or deletion. Custom page names also propagate to `Page Switcher` dials, `Multi-Action → SwitchPage`, and Folder breadcrumbs.
- Added **surface-aware editable titles** and streamlined **Multi-Action** editing: Appearance title/typography controls now appear only on actions with editable titles (hiding them on live widgets like System Metrics, Clock, Media, Timer, and native Dial cards), **Launcher** auto-updates its editable title on app/file selection, and Multi-Action uses sidebar drag-and-drop plus `+ Delay`.

## 0.1.7
- Added full **Multi-Action** sidebar drag-and-drop: drag both built-in actions and any native/StreamController plugin action directly from the sidebar into a Multi-Action sequence (or onto an existing step card to insert at that position), reorder steps via drag handles or ↑/↓ buttons, and configure dropped plugin steps through a live settings modal with focus-preserving inline editing.
- Added an **available plugin updates indicator** on the Header Bar Store icon: tints the icon in Ballista's Updates Available amber with a top-right numeric badge (`1`–`9+`) and lists pending plugin updates in the hover tooltip via silent background checks (startup, periodic 4-hour refresh, and instant sync after installing/updating/removing plugins).
- Added configurable brightness step increments for **Deck Control** (`2%`, `5%`, `10%`, `15%`, `25%` for keys; `1%`, `2%`, `5%`, `10%` for dials) and updated the Deck Control sidebar icon to `ballista-tray-symbolic`.

## 0.1.6
- Added StreamController 1.5.x `src.backend.DeckManagement.Subclasses` compatibility shims (`KeyLabel`, `KeyImage`, `KeyVideo`, `SingleKeyAsset`, `KeyLayout`) and wired slot-scoped `_LabelManager` + `has_label_controls()` suppression so plugins like **Sports Scores** load cleanly with full live Action Settings and no overlapping `"Default"` label.
- Added `plugin_init_error` diagnostics from the Python bridge to the Inspector so any broken third-party StreamController plugin surfaces its exact error message instead of silently falling back to a blank placeholder action.
- Added 500ms key hold detection (`hold_start` / `hold_stop`) and clean `short_up` dispatch in the plugin bridge so StreamController plugins using both short-press and long-press actions work properly.

## 0.1.5
- Replaced the long inline changelog dialog, terminal popup, Zenity window, and notification spam with a clean enclosed 4-stage in-app updater modal (`Update available` → `Downloading` → `Installing` → `Update complete`) with a `Read the change log` link and `Restart Ballista` button.
- Isolated self-update compilation into `~/.cache/ballista/updater-src` with atomic binary/bridge replacement, silent diagnostics logged to `~/.local/share/ballista/logs/updater.log`, and cgroup-safe `Restart Ballista` handoff for both direct launches and `ballista.service`.
- Added a **Software Updates → Check for Updates** button with toast feedback in **Settings → About**, and triggered automatic update checks cleanly on the first visible window reveal.
- Hardened `install.sh` and `updater.sh` against same-directory (`SCRIPT_DIR == DATA_DIR`) crashes, bridge self-deletion, and unsafe user-data backups.

## 0.1.4
- Presented the startup update `AdwAlertDialog` directly on the mapped `MainWindow` after startup (using `async_channel` + `glib::spawn_future_local`) so update notifications reliably appear on Wayland and X11.
- Added structured `tracing` logs for update checks and triggered a clean full quit when launching the terminal updater.

## 0.1.3
- Locked Inspector preview & settings layout to a consistent centered width across all actions, plugins, and tabs (with wrapped info descriptions and ellipsized dropdown buttons).
- Fixed self-updater repository target (`oparada1988/Ballista`), true SemVer `remote > local` version comparison (preventing false/downgrade popups), terminal launching with space-safe paths, and new-file syncing in `updater.sh` / `install.sh`.
- Removed duplicate main-thread blocking startup update checker.

## 0.1.2
- Persistent action labels on physical Stream Deck keys and dials during and after live `SetFrame` animations across all actions and plugins.
- Freeze GTK4 GUI live-frame uploads and UI animations when minimized to the system tray (physical hardware continues animating smoothly; GUI resyncs instantly when reopened).
- Added a bounded content-addressed hardware JPEG cache for live frames to drastically reduce CPU/power usage on repeat key animations.
- Added animated `.gif` screenshot playback in Ballista Store (plugin detail gallery and full-size Lightbox) with automatic timer cleanup when closed or unmapped.

## 0.1.1
Added automatic updater with update progress and changelog display.
