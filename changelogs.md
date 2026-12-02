# Changelogs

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
