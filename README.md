<img width="987" height="347" alt="Ballista Banner" src="assets/ballista-banner.png" />

<p align="center">
  <a href="https://antigravity.google">
    <img src="https://img.shields.io/badge/Built%20with-Google%20Antigravity-4285F4?style=for-the-badge&logo=google&logoColor=white" alt="Built with Google Antigravity" />
  </a>
</p>

<h2 align="center"><strong>NOTICE: EARLY STAGES OF DEVELOPMENT</strong></h2>

**Ballista** is a fast, modern, native Linux companion studio and hardware engine for **Elgato Stream Deck** devices, built in **Rust** with **GTK4** and **Libadwaita**. It delivers full multi-device control across all **17 official Elgato Stream Deck USB Product IDs** alongside native **Elgato Network Dock (CORA LAN)** discovery, interactive rotary dials, full-width panoramic **Touch Strip actions**, live **30 FPS frames, host-driven transitions & animated GIF/WebP/APNG** rendering, dynamic themes, a built-in **4-stage self-updater**, and the integrated **Ballista Market** plugin store.

Ballista features a dual-runtime plugin architecture: run zero-overhead **Ballista Native** Rust plugins alongside existing **StreamController** Python plugins via a standalone compatibility bridge — with no external StreamController installation required.

<p align="center">
  <a href="https://discord.gg/KJZVZvxSDE">
    <img src="assets/discord-server-banner.png" alt="Join the Discord Server" />
  </a>
</p>

---

### Screenshots

#### Deck Studio (Stream Deck + & Stream Deck XL)
<img width="1309" height="1157" alt="Ballista Stream Deck + Studio" src="assets/screenshots/studio-streamdeck-plus.png" />
<img width="1309" height="1157" alt="Ballista Stream Deck XL Studio" src="assets/screenshots/studio-streamdeck-xl.png" />

#### Ballista Market (Built-In Plugin Store)
<img width="990" height="890" alt="Ballista Market Storefront" src="assets/screenshots/ballista-market-home.png" />

| Ballista Native Plugins (Rust) | StreamController Compatibility Bridge |
| :---: | :---: |
| <img width="990" height="890" alt="Ballista Market - Music Assistant Native Plugin" src="assets/screenshots/ballista-market-music-assistant.png" /> | <img width="990" height="890" alt="Ballista Market - Compatibility Bridge Example" src="assets/screenshots/ballista-market-discordsc.png" /> |

#### Hardware & Network Dock Settings
<p align="center">
  <img width="680" alt="Ballista Hardware & Network Dock Settings" src="assets/screenshots/settings-hardware-network.png" />
</p>

---

### Supported Hardware & Compatibility

Ballista communicates directly with Stream Deck hardware over two native transports:

- **Direct USB HID (`hidapi` / `libusb`)**: High-speed atomic USB HID image streaming with zero-USB-I/O `sysfs` hotplug monitoring, supporting simultaneous multi-device connections without polling interference or interleaved frames.
- **Elgato Network Dock (CORA LAN Protocol)**: Non-blocking split-socket TCP (`port 5343`) subnet discovery and manual IP pairing to control Stream Decks connected over Ethernet or Wi-Fi without running Windows/macOS host software.

#### Elgato Stream Deck Compatibility Matrix

| Device Family | USB VID:PID (`0fd9:*`) | Key Matrix | Key Resolution | Image Format | Dials / Encoders | Touchscreen / Display | Status |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| **Stream Deck +** | `0084` | 8 Keys (2×4) | 120×120 px | JPEG | 4 Rotary Dials | 800×100 Touchscreen (Per-Dial & Panoramic Touch Strip) | **Fully Supported** |
| **Stream Deck + XL** | `00c6` | 36 Keys (4×9) | 112×112 px | JPEG | 6 Rotary Dials | 1200×100 Touchscreen (`0x02 0x0B` Full & `0x02 0x0C` Partial) | **Supported** |
| **Stream Deck XL / V2 / Module 32** | `006c`, `008f`, `00ba` | 32 Keys (4×8) | 96×96 px | JPEG | — | — | **Fully Supported** |
| **Stream Deck MK.2 / Orig. V2 / Scissor / Module 15** | `006d`, `0080`, `00a5`, `00b9` | 15 Keys (3×5) | 72×72 px | JPEG | — | — | **Supported** |
| **Stream Deck (Original)** | `0060` | 15 Keys (3×5) | 72×72 px | BMP | — | — | **Supported** |
| **Stream Deck Mini / MK.2 / Discord / Module 6** | `0063`, `0090`, `00b3`, `00b8` | 6 Keys (2×3) | 80×80 px | BMP | — | — | **Supported** |
| **Stream Deck Neo** | `009a` | 8 Keys (2×4) | 96×96 px | JPEG | — | 248×58 Info Bar + 2 Touch Points | **Supported** |
| **Stream Deck Studio** | `00aa` | 32 Keys (2×16) | 80×120 px | JPEG | 2 Rotary Encoders | — | **Supported** |
| **Stream Deck Pedal** | `0086` | 3 Foot Pedals (1×3) | Non-Visual | — | — | — | **Supported** |
| **Elgato Network Dock** | LAN (`TCP 5343`) | Docked Deck Layout | Native Deck Spec | CORA Stream | Docked Dials | Docked Touchscreen | **Supported** |

---

### Features

#### 1. Native Rust Core & GTK4 / Libadwaita Studio UI
- **Zero-Bloat Native Performance**: Compiled Rust binary (`lto = "thin"`) using GTK4, Libadwaita, Cairo, and Pango for instantaneous UI responsiveness and low idle memory footprint.
- **Drag-and-Drop Action Assignment & Surface Guards**: Drag actions from the searchable sidebar directly onto LCD keys, rotary dials, or the full-width Touch Strip with live capability-checked drop veils (`KEY`, `DIAL`, `TOUCH STRIP`).
- **Cross-Device Copy, Paste & Keyboard Shortcuts**: Right-click context menus and shortcuts (`Ctrl+C`, `Ctrl+V`, `Delete` / `BackSpace`, `Ctrl+F`, `Escape`, `Ctrl+,`) work seamlessly across any connected Stream Deck, profile, page, or nested folder — including deep-cloning full multi-page folder trees and regenerating isolated Multi-Action step IDs.
- **Live Canvas Preview**: Every LCD key, animated GIF/WebP/APNG, live `SetFrame` animation, host-driven transition, marquee label, per-dial card, and panoramic Touch Strip mirrors physical hardware state in real time.

#### 2. Icon Animations, 30 FPS Live Frames, Host Transitions & Rich Typography
- **Animated GIF, WebP & APNG Icons & Touch Strip Wallpapers**: Plays multi-frame animated `.gif`, `.webp`, `.apng`, and animated `.png` files (up to 240 frames) natively on LCD keys, Stream Deck + / + XL Touch Strip wallpapers, multi-state actions, Multi-Action `"Use Action Icon"` steps, and **Ballista Store** screenshot galleries — pre-encoded per device format with alpha-over-black compositing and instant cleanup on page switch or sleep.
- **30 FPS Live Frames & Host-Driven Transitions (`SetFrame` / `SetMedia`)**: Plugins stream live VU meters, audio spectrum visualizers, animated status gauges, and panoramic Touch Strip dashboards directly into Ballista's hardware pipeline with zero disk writes, off-main-thread decoding, FNV-1a hardware JPEG frame caching, alpha compositing over custom key colors or sliced Touch Strip wallpapers, persistent user label overlays, and 10 built-in host-driven transitions (`crossfade`, `slide_*`, `pop`, `flip_x`/`y`, `wipe_*`) composited at 60 FPS on Studio Canvas and ~30 FPS on hardware.
- **Independent Top / Center / Bottom Labels & Multi-Line `Enter` Support**: Configure **Top**, **Center**, and **Bottom** label slots completely independently (text, visibility eye toggle, font family, font size, and color) with a compact auto-growing multi-line text input and smooth per-line horizontal marquee scrolling (only overflowing lines scroll while short lines stay anchored).
- **Full Static Image Format Support & Multi-State Protection**: Renders PNG, JPEG, WebP, BMP, and SVG icons with customizable scaling, custom background colors, and per-state custom icon override protection for toggle actions.

#### 3. Stream Deck + & + XL Dials, Per-Dial Cards & Panoramic Touch Strip Actions
- **Panoramic Touch Strip Actions (`touch_strip`)**: Dedicated full-width Touch Strip capability (`800×100` on Stream Deck +, `1200×100` with 90° CCW hardware transform on Stream Deck + XL) supporting both full-strip and fast partial dirty-rect updates, short and long touch taps, and Canvas dial highlight rings.
- **Exclusive Dial Ownership (Non-Destructive)**: Assigning a panoramic Touch Strip action routes all physical dials, touch taps, and optional horizontal swipe gestures (`Switch Pages`, `Disabled`, or `Send to Touch Strip Action`) exclusively to the Touch Strip action while preserving underlying per-dial actions and strip wallpapers non-destructively for instant restoration upon removal.
- **Per-Dial Touchscreen Cards (`200×100`)**: Bind individual rotary encoders to live cards (album artwork with play/skip touch zones, OBS audio faders with VU meters, 24-hour weather curves, multi-day forecasts, AQI gauges, and Discord voice controls) composited smoothly over Touch Strip wallpapers with 4×/6× faster partial USB segment updates.
- **Rich Collapsible Inspector Controls**: Supports nested `ExpanderRow` sections, native GTK4 `FontRow` font pickers, `#RRGGBBAA` color pickers, `SegmentedRow`, `CalloutRow`, and native GTK4 file pickers (`RequestFilePicker`) for complex dashboards like **TouchPulse**.

#### 4. Dual-Runtime Plugin Engine & Built-In Ballista Market
- **Ballista Native Plugins (Rust)**: Zero-overhead compiled binaries communicating over newline-delimited JSONL with full key hold detection, multi-state support, live system accent sync (`theme_changed`), device grid/resolution metadata, `device_sleep` lifecycle notifications, 30 FPS `SetFrame` rendering, host-driven transitions, panoramic Touch Strips, and **live hot-restarting** when updated from the Store.
- **StreamController Compatibility Bridge**: Self-contained Python virtual environment (`~/.local/share/ballista/venv`) that runs StreamController plugins — including panoramic Touch Strip plugins like **TouchPulse** and smart-home plugins like **Govee Controller** — out of the box with no StreamController installation required.
- **One-Click Ballista Market & Local Sideloading**: Browse Spotlight banners, filter by category, preview PNG/WebP/animated GIF screenshot lightboxes, receive automatic Store update badges, or sideload local `.zip` archives via **Install Local**.

#### 5. Built-In Core Action Suite
Out of the box, Ballista includes 11 native built-in actions with consistent monochrome symbolic sidebar icons:
- **System Metrics** (CPU, RAM, GPU, VRAM, temperature telemetry with auto heat-color indicators, and **System Uptime** with boot timestamp)
- **Calendar** (cross-DE live schedule widget supporting GNOME/EDS D-Bus, KDE Plasma Akonadi/`konsolekalendar`, and universal `.ics`/URL feeds with paged key carousels, vertical-scrolling dial cards, and 60 FPS spring-physics animations)
- **Run Command** (execute shell commands and scripts)
- **Clock** (live digital time and date display)
- **Media** (MPRIS playback, volume dials, toggleable `Show Track Info`, and smart **Auto-Stitching `2×2` & `3×3` Pure Album Art Grids** governed by a top-left Master Key)
- **Folder** (multi-page nested folders up to **10 pages** each with custom page names, locking, and optional **"Slide on touch strip to exit folder"** on Stream Deck + / + XL)
- **Multi-Action** (sidebar drag-and-drop chained sequences, `+ Delay`, and per-step **"Use Action Icon"** with live multi-state & animated GIF sync)
- **Hotkey & Text** (persistent `/dev/uinput` keyboard shortcuts and text macros with zero per-press open latency)
- **Launcher** (launch desktop applications, Flatpaks, Snaps, and URLs with instant progressive App Picker)
- **Deck Control** (brightness steps, profile switching, cross-device **Go to Page** with live custom page name sync, `Page Switcher` dials, and sleep triggers)
- **Timer & Pomodoro** (wall-clock accurate interactive dial countdown & focus timer)

#### 6. Profiles, Page Locking, Themes, System Tray & Self-Updater
- **Per-Device Profiles, Custom Page Names & Per-Page Locking**: Independent profiles, up to 10 renameable pages per profile/folder, red-badged per-page lock toggles preventing accidental edits while keeping hardware live, and per-device brightness persistence.
- **Dynamic Studio Themes & Accent Sync**: Choose between **Midnight Dark Studio**, **System Dark**, or **System Light** with live desktop accent color adaptation across rings, toggles, badges, and native plugins.
- **Built-In 4-Stage Self-Updater**: Automatic SemVer update checks with changelog preview and an enclosed 4-stage download, SHA-256 verification, rebuild, and service restart modal.
- **Power Management, System Tray & Rotating Logs**: Monochrome symbolic StatusNotifierItem tray icon, configurable idle sleep & `systemd-logind` / GNOME lock/wake hardware recovery, optional early OS boot branding (`ballista-boot.service`), and persistent rotating diagnostics at `~/.local/share/ballista/logs/ballista.log`.

---

### System Requirements & Dependencies

Ballista requires a modern Linux distribution with **GTK 4 (>= 4.10)**, **Libadwaita (>= 1.5)**, **libusb 1.0**, **Rust/Cargo** (for building from source), and **Python 3** (for the standalone StreamController compatibility bridge).

#### Distribution Package Commands

**Ubuntu / Debian / Pop!_OS / Linux Mint**:
```bash
sudo apt update && sudo apt install -y build-essential pkg-config curl unzip libgtk-4-dev libadwaita-1-dev libusb-1.0-0-dev python3 python3-venv python3-pip python3-gi python3-gi-cairo gir1.2-gtk-4.0 gir1.2-adw-1
```

**Fedora / RHEL**:
```bash
sudo dnf install -y gcc pkgconf-pkg-config curl unzip gtk4-devel libadwaita-devel libusb1-devel python3 python3-pip python3-gobject gtk4 libadwaita
```

**Arch Linux / Manjaro**:
```bash
sudo pacman -S --needed base-devel pkgconf curl unzip gtk4 libadwaita libusb python python-pip python-gobject
```

**openSUSE (Tumbleweed / Leap)**:
```bash
sudo zypper install -y gcc pkg-config curl unzip gtk4-devel libadwaita-devel libusb-1_0-devel python3 python3-pip python3-gobject typelib_1_0-Adw-1 typelib_1_0-Gtk-4_0
```

**Rust Toolchain** (if not already installed):
```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

---

### Installation & Setup

#### Immutable Distros (Bazzite, Fedora Silverblue / Kinoite, Bluefin, Aurora, openSUSE Aeon) — One-Line Install

On immutable systems (or any `x86_64` / `aarch64` Linux desktop that already has GTK4, Libadwaita, and `libusb-1.0`), install the verified pre-built release binary directly into `~/.local` with **no `dnf`/`apt`/`pacman`, no compiler, and no Rust toolchain required**:

```bash
curl -fsSL https://raw.githubusercontent.com/oparada1988/Ballista/main/install-immutable.sh | bash
```

- Automatically checks host runtime libraries (`GTK4`, `Libadwaita`, `libusb-1.0`) up front and, if any library is missing on minimal/KDE immutable images, tells you the exact `rpm-ostree install ...` or `transactional-update pkg install ...` command to layer it before retrying.
- Installs `~/.local/bin/ballista`, desktop icons/launcher, 17-PID Elgato `udev` rules, and `systemd --user ballista.service` — future updates run automatically through Ballista's built-in in-app pre-built binary updater.
- To pass options (such as `--skip-udev`, `--no-autostart`, or `--uninstall`):
  ```bash
  curl -fsSL https://raw.githubusercontent.com/oparada1988/Ballista/main/install-immutable.sh | bash -s -- --skip-udev
  ```

#### Standard Linux Distros (Source Build via `install.sh`)

Clone the repository and run the cross-distro installer script:

```bash
git clone https://github.com/oparada1988/Ballista.git
cd Ballista
./install.sh
```

The installer checks and installs missing distro packages, compiles the optimized Rust release binary, sets up the standalone StreamController bridge virtual environment, installs desktop entries and icons, configures `udev` permissions for all 17 Elgato Stream Deck PIDs, enables the early boot branding service, and activates the background login service.

---

### Management Script Options (`install.sh`)

| Option | Description |
| :--- | :--- |
| **`./install.sh`** | Default user install to `~/.local/bin` and `~/.local/share/ballista`, provisions the Python compatibility venv, installs icons & `.desktop` entry, installs 17-PID `udev` rules, enables `ballista-boot.service`, and enables/restarts `ballista.service`. |
| **`./install.sh --system`** | Install system-wide into `/usr/local` (requires `sudo`/root). |
| **`./install.sh --skip-deps`** | Skip automatic distro package dependency checks and installation. |
| **`./install.sh --skip-build`** | Skip `cargo build --release` and install an existing release binary. |
| **`./install.sh --skip-udev`** | Skip installing `/etc/udev/rules.d/70-ballista-streamdeck.rules`. |
| **`./install.sh --skip-boot-splash`** | Skip installing the early OS boot/login branding unit (`ballista-boot.service`). |
| **`./install.sh --no-autostart`** | Do not enable automatic login background startup (`ballista.service`). |
| **`./install.sh --uninstall`** | Cleanly remove Ballista binaries, services, icons, and `udev` rules while preserving user plugins and settings. |
| **`./install.sh --uninstall --purge`** | Uninstall Ballista and also delete `~/.local/share/ballista`, `~/.config/ballista`, and cache files. |
| **`./install.sh -h`** (`--help`) | Display full installer usage information. |

---

### Standard Installation Paths

- **Binary Executable**: `~/.local/bin/ballista` (or `/usr/local/bin/ballista` with `--system`)
- **Application Data, Logs & Plugins**: `~/.local/share/ballista/` (`plugins/`, `settings/`, `logs/ballista.log`, `bridge/`, `venv/`)
- **Desktop Menu Entry**: `~/.local/share/applications/io.github.oparada1988.Ballista.desktop`
- **Application Icon**: `~/.local/share/icons/hicolor/scalable/apps/io.github.oparada1988.Ballista.svg`
- **User Background Service**: `~/.config/systemd/user/ballista.service`
- **Boot Branding Service**: `/etc/systemd/system/ballista-boot.service` (helper: `/usr/local/libexec/ballista-boot`)
- **Hardware Udev Permissions**: `/etc/udev/rules.d/70-ballista-streamdeck.rules`

---

### Background Service Management (Systemd)

Ballista ships with a user-level systemd service for instant login startup and headless deck rendering:

```bash
# Start background service
systemctl --user start ballista.service

# Check status and logs
systemctl --user status ballista.service
journalctl --user -u ballista.service -f

# Enable automatic start on login
systemctl --user enable --now ballista.service

# Disable background autostart
systemctl --user disable --now ballista.service
```

---

### Hardware Permissions (udev rules)

To manually install or refresh USB permissions for all 17 Elgato Stream Deck Product IDs without re-running the full installer:

```bash
curl -fsSL https://raw.githubusercontent.com/oparada1988/Ballista/main/resources/70-ballista-streamdeck.rules | sudo tee /etc/udev/rules.d/70-ballista-streamdeck.rules > /dev/null && sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=usb --attr-match=idVendor=0fd9 && sudo udevadm trigger --subsystem-match=hidraw && echo "Elgato Stream Deck udev rules installed and activated."
```

---

### Running Ballista

Launch **Ballista** from your desktop application menu, or run it from a terminal:

```bash
ballista
```

To run strictly in the background (system tray + live Stream Deck hardware rendering without opening the studio window):

```bash
ballista --background
```

---

### Plugin Ecosystem & Documentation

- [**Ballista Market**](https://github.com/oparada1988/Ballista-Market) — Official plugin catalog, submission guidelines, [**Native Rust Plugin Developer Guide**](https://github.com/oparada1988/Ballista-Market/blob/main/docs/NATIVE_RUST_PLUGINS.md), StreamController migration guide, and Native Rust starter template.
- [**OBS Studio (`OBS-Ballista`)**](https://github.com/oparada1988/OBS-Ballista) — Native Rust OBS WebSocket v5 controller with live 30 FPS VU meters, 2-state keys, scene/source controls, and rotary audio mixers.
- [**Discord for Ballista (`DiscordSC`)**](https://github.com/oparada1988/DiscordSC/tree/DiscordSC-Ballista) — Native Rust Discord RPC controller with multi-state Mute/Deafen/PTT keys, live voice channel telemetry, and dial mixers.
- [**Ballista Weather**](https://github.com/oparada1988/Ballista-Weather) — Native Rust weather suite with live conditions, 24-hour dial scrubbing, 7-day forecasts, AQI, UV & daylight arc, and wind/rain radar.
- [**Music Assistant (`MASS`)**](https://github.com/oparada1988/MASS) — Native Rust Music Assistant controller with live album art, playlists, rotary volume, and touchscreen playback controls.
- [**TouchPulse**](https://github.com/oparada1988/TouchPulse) — Panoramic Stream Deck + Touch Strip modular dashboard (system monitors, media player + audio visualizer, weather, clocks) running via the Compatibility Bridge.
- [**Community Discord Server**](https://discord.gg/KJZVZvxSDE) — Support, feature requests, plugin development, and beta testing.
- [**License**](LICENSE) — Ballista is licensed under the GNU General Public License v3.0 or later (`GPL-3.0-or-later`).

---

### Acknowledgments

- Built in collaboration with [**Google Antigravity**](https://antigravity.google) ([`@google-antigravity`](https://github.com/google-antigravity)) — AI-assisted engineering, architecture design, and testing partner.
