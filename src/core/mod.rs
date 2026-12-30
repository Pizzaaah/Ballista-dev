pub mod animation;
pub mod asset_packs;
pub mod autostart;
pub mod branding;
pub mod focus_monitor;
pub mod hardware;
pub mod logging;
pub mod network_deck;
pub mod plugin_bridge;
pub mod plugin_manager;
pub mod power;
pub mod tray;

pub use focus_monitor::{
    DesktopBackend, ExtensionInstallOutcome, FocusEvent, FocusMonitor, FocusMonitorStatus,
    FocusedWindow,
};
pub use hardware::{ConnectedDevice, HardwareEvent, HardwareManager};
pub use plugin_manager::{ActionSettingType, InstalledApp, PluginManager};
pub use power::{PowerEvent, PowerMonitor};
pub use tray::{TrayCommand, TrayController};
