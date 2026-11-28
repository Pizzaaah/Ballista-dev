<img width="987" height="347" alt="Ballista Banner" src="assets/ballista-banner.png" />

<h2 align="center"><strong>NOTICE: EARLY STAGES OF DEVELOPMENT</strong></h2>

**Ballista** is a fast, modern, native Linux companion studio and hardware engine for **Elgato Stream Deck** devices, built in **Rust** with **GTK4** and **Libadwaita**. It delivers full multi-device control across all **17 official Elgato Stream Deck USB Product IDs** alongside native **Elgato Network Dock (CORA LAN)** discovery, interactive rotary dials and touchscreens, dynamic themes, and a built-in **Ballista Market** plugin store.

Ballista features a dual-runtime plugin architecture: run zero-overhead **Ballista Native** plugins alongside existing **StreamController** plugins via a standalone compatibility bridge — with no external StreamController installation required.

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
| <img width="990" height="890" alt="Ballista Market - Music Assistant Native Plugin" src="assets/screenshots/ballista-market-music-assistant.png" /> | <img width="990" height="890" alt="Ballista Market - DiscordSC Compatibility Plugin" src="assets/screenshots/ballista-market-discordsc.png" /> |

#### Hardware & Network Dock Settings
<p align="center">
  <img width="680" alt="Ballista Hardware & Network Dock Settings" src="assets/screenshots/settings-hardware-network.png" />
</p>

---

### Supported Hardware & Compatibility

Ballista communicates directly with Stream Deck hardware over two native transports:

- **Direct USB HID (`hidapi` / `libusb`)**: High-speed native USB HID image streaming with zero-USB-I/O `sysfs` hotplug monitoring, supporting simultaneous multi-device connections without polling interference or dropped frames.
- **Elgato Network Dock (CORA LAN Protocol)**: Native TCP (`port 5343`) subnet discovery and manual IP pairing to control Stream Decks connected over Ethernet or Wi-Fi without running Windows/macOS host software.

#### Elgato Stream Deck Compatibility Matrix

| Device Family | USB VID:PID (`0fd9:*`) | Key Matrix | Key Resolution | Image Format | Dials / Encoders | Touchscreen / Display | Status |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| **Stream Deck +** | `0084` | 8 Keys (2×4) | 120×120 px | JPEG | 4 Rotary Dials | 800×100 Touchscreen | **Fully Supported** |
| **Stream Deck + XL** | `00c6` | 36 Keys (4×9) | 112×112 px | JPEG | 6 Rotary Dials | 1200×100 Touchscreen | **Supported** |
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
- **Zero-Bloat Native Performance**: Compiled Rust binary using GTK4, Libadwaita, Cairo, and Pango for instantaneous UI responsiveness and low idle memory footprint.
- **Drag-and-Drop Action Assignment**: Drag actions from the searchable sidebar directly onto LCD keys, rotary dials, or touchscreen zones with live visual feedback.
- **Live Canvas Preview**: Every LCD key, animated GIF, marquee label, and Stream Deck + touchscreen card mirrors physical hardware state in real time.

#### 2. Built-In Ballista Market (Plugin Store)
- **One-Click Install, Update & Uninstall**: Browse featured Spotlight plugins, filter by category (`Utility`, `System`, `Audio`, `Streaming`, `Productivity`, `Developer`), inspect full-resolution screenshot galleries, and install plugins directly inside Ballista.
- **Local Package Sideloading**: Install `.zip` plugin archives directly from disk via the **Install Local** menu.
- **Open Community Catalog**: Powered by [Ballista-Market](https://github.com/oparada1988/Ballista-Market) with automated manifest validation and daily catalog builds.

#### 3. Dual-Runtime Plugin Engine
- **Ballista Native Plugins**: First-class native compiled binaries (Rust, Go, C++, etc.) communicating over a lightweight JSON-RPC protocol with zero interpreter overhead and full access to keys, dials, touchscreens, and high-DPI rendering (e.g., [Ballista Weather](https://github.com/oparada1988/Ballista-Weather) and [Music Assistant](https://github.com/oparada1988/MASS)).
- **StreamController Compatibility Bridge**: Self-contained Python virtual environment (`~/.local/share/ballista/venv`) that runs StreamController plugins such as `DiscordSC` and `Govee` out of the box without requiring StreamController to be installed.

#### 4. Full Stream Deck + & + XL Dial & Touchscreen Support
- **Interactive Rotary Encoders**: Bind dial rotation, dial press/release, touchscreen tap coordinates, and horizontal swipe gestures to native and bridged plugins.
- **Live Touchscreen Strip Rendering**: Supports rich per-slot visual cards (album artwork with play/skip touch zones, 24-hour weather curves, multi-day forecast scrubbers, AQI gauges, and call mixers) composited smoothly onto the `800×100` / `1200×100` display strip.

#### 5. Elgato Network Dock & Instant USB Hotplug
- **CORA Network Discovery**: Concurrent LAN subnet scanner (`TCP 5343`) automatically discovers reachable Elgato Network Docks and allows manual `IP:port` pairing, cleanly dropping disconnected docks from the active list.
- **Zero-Disruption USB Hotplug**: Monitors Linux `sysfs` directly for device attach/detach events — connecting or removing decks never interrupts active USB transfers on other connected decks.

#### 6. Built-In Core Action Suite
Out of the box, Ballista includes 10 native built-in actions with symbolic sidebar icons:
- **System Metrics** (CPU, RAM, GPU, VRAM, and temperature telemetry with auto heat-color indicators)
- **Run Command** (execute shell commands and scripts)
- **Clock** (live digital time and date display)
- **Media** (MPRIS playback & volume controls across keys and dials)
- **Folder** (nested key sub-grids with automatic back navigation)
- **Multi-Action** (chained sequences with configurable delays)
- **Hotkey & Text** (keyboard shortcuts and text macros)
- **Launcher** (launch desktop applications, Flatpaks, and URLs)
- **Deck Control** (brightness, profile switching, page navigation, and sleep triggers)
- **Timer & Pomodoro** (interactive dial countdown & focus timer)

#### 7. Dynamic System Accent & Studio Themes
- **Midnight Dark Studio Theme**: High-contrast OLED-friendly studio workspace designed for multi-monitor creator desks.
- **Follow System Theme & Accent Color**: Automatically mirrors GNOME / FreeDesktop Light or Dark mode and dynamically adapts highlights, toggles, badges, and key selection rings to your desktop's system accent color.
- **Consistent Symbolic Action Icons**: Crisp monochrome symbolic icons in the Actions sidebar adapt cleanly to every theme while reserving full-color artwork for LCD keys, touchscreens, and Ballista Market.

#### 8. Rich Key Rendering, Animated GIFs & Marquee Text
- **Full Media Support**: Renders PNG, JPEG, WebP, BMP, SVG, and multi-frame animated GIFs natively onto LCD keys with customizable icon scaling and background colors.
- **Automatic Marquee Scrolling**: Overflowing single-line titles and plugin labels smoothly pause and marquee-scroll horizontally across the key with dark outline legibility.

#### 9. Multi-Device Profiles, Power Management & Early Boot Branding
- **Per-Device Profiles & Pages**: Independent profiles, multiple pages per profile, custom device names, and per-device brightness persistence across reboots.
- **Idle Sleep & Wake Sync**: Configurable hardware sleep timeout with automatic display restoration on system resume or wake.
- **Early OS Boot & Login Branding (`ballista-boot.service`)**: Optional system service displays crisp Ballista hardware branding on connected Stream Decks during OS boot and login before the desktop session starts.

---

### System Requirements & Dependencies

Ballista requires a modern Linux distribution with **GTK 4 (>= 4.10)**, **Libadwaita (>= 1.6)**, **libusb 1.0**, **Rust/Cargo** (for building from source), and **Python 3** (for the standalone StreamController compatibility bridge).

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
sudo zypper install -y gcc pkg-config curl unzip gtk4-devel libadwaita-devel libusb-1_0-devel python3 python3-pip python3-gobject typelib-1_0-Adw-1 typelib-1_0-Gtk-4_0
```

**Rust Toolchain** (if not already installed):
```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

---

### Installation & Setup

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
- **Application Data & Plugins**: `~/.local/share/ballista/` (`plugins/`, `settings/`, `bridge/`, `venv/`)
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

- [**Ballista Market**](https://github.com/oparada1988/Ballista-Market) — Official plugin catalog, submission guidelines, and native Rust starter template.
- [**Ballista Weather**](https://github.com/oparada1988/Ballista-Weather) — Flagship native Rust weather suite with live conditions, 7-day forecasts, AQI, UV & daylight arc, and wind/rain radar.
- [**Music Assistant (MASS)**](https://github.com/oparada1988/MASS) — Native Rust Music Assistant controller with live album art, playlists, rotary volume, and touchscreen playback controls.
- [**Community Discord Server**](https://discord.gg/KJZVZvxSDE) — Support, feature requests, plugin development, and beta testing.
- [**License**](LICENSE) — Ballista is licensed under the GNU General Public License v3.0 or later (`GPL-3.0-or-later`).
