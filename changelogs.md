# Changelogs

## 0.1.2
- Persistent action labels on physical Stream Deck keys and dials during and after live `SetFrame` animations across all actions and plugins.
- Freeze GTK4 GUI live-frame uploads and UI animations when minimized to the system tray (physical hardware continues animating smoothly; GUI resyncs instantly when reopened).
- Added a bounded content-addressed hardware JPEG cache for live frames to drastically reduce CPU/power usage on repeat key animations.
- Added animated `.gif` screenshot playback in Ballista Store (plugin detail gallery and full-size Lightbox) with automatic timer cleanup when closed or unmapped.

## 0.1.1
Added automatic updater with update progress and changelog display.
