use crate::models::{AppTheme, WindowState};
use adw::prelude::*;
use gtk::gdk;
use std::cell::{Cell, RefCell};

thread_local! {
    static BASE_PROVIDER: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    static MIDNIGHT_PROVIDER: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    static MIDNIGHT_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static CURRENT_THEME: Cell<AppTheme> = const { Cell::new(AppTheme::MidnightDark) };
    static STYLE_WATCHED: Cell<bool> = const { Cell::new(false) };
    static THEME_WIDGETS: RefCell<Vec<glib::WeakRef<gtk::Widget>>> = const { RefCell::new(Vec::new()) };
}

fn queue_registered_redraws() {
    THEME_WIDGETS.with(|list| {
        let mut widgets = list.borrow_mut();
        widgets.retain(|weak| {
            if let Some(w) = weak.upgrade() {
                w.queue_draw();
                true
            } else {
                false
            }
        });
    });
}

/// Register a custom-drawn widget (such as Cairo rotary dials) to redraw immediately
/// whenever the application theme or system accent/color-scheme changes.
pub fn register_redraw_on_theme_change(widget: &impl IsA<gtk::Widget>) {
    let weak = widget.upcast_ref::<gtk::Widget>().downgrade();
    THEME_WIDGETS.with(|list| {
        let mut widgets = list.borrow_mut();
        widgets.retain(|w| w.upgrade().is_some());
        widgets.push(weak);
    });
}

/// Fallback accent RGB (Adwaita Blue `#3584e4`) used on libadwaita 1.5 systems
/// (e.g. Ubuntu 24.04 LTS / Linux Mint 22.x) where `AdwStyleManager::accent-color-rgba`
/// is not available.
const FALLBACK_ACCENT_RGB: (f64, f64, f64) = (0.208, 0.518, 0.894);

/// Subscribe to live system accent color changes when running on libadwaita >= 1.6.
/// Safely no-ops on libadwaita 1.5 systems where `accent-color-rgba` does not exist.
pub fn connect_accent_color_notify<F: Fn() + 'static>(callback: F) {
    let style_manager = adw::StyleManager::default();
    if style_manager.find_property("accent-color-rgba").is_some() {
        style_manager.connect_notify_local(Some("accent-color-rgba"), move |_, _| {
            callback();
        });
    }
}

/// Initialize the base stylesheet and apply the persisted application theme at startup.
pub fn init_theme() {
    if let Some(display) = gdk::Display::default() {
        BASE_PROVIDER.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                let provider = gtk::CssProvider::new();
                provider.load_from_data(include_str!("style.css"));
                gtk::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
                *slot = Some(provider);
            }
        });

        MIDNIGHT_PROVIDER.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                let provider = gtk::CssProvider::new();
                provider.load_from_data(include_str!("midnight.css"));
                *slot = Some(provider);
            }
        });
    }

    STYLE_WATCHED.with(|watched| {
        if !watched.get() {
            watched.set(true);
            connect_accent_color_notify(|| {
                queue_registered_redraws();
            });
            let style_manager = adw::StyleManager::default();
            style_manager.connect_dark_notify(|_| {
                queue_registered_redraws();
            });
        }
    });

    let saved = WindowState::load_cached().app_theme;
    apply_theme(saved);
}

/// Apply the chosen application theme live across all windows without restarting.
pub fn apply_theme(theme: AppTheme) {
    CURRENT_THEME.with(|c| c.set(theme));
    let style_manager = adw::StyleManager::default();
    let display = gdk::Display::default();

    match theme {
        AppTheme::MidnightDark => {
            style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
            if let Some(ref disp) = display {
                MIDNIGHT_ACTIVE.with(|active| {
                    if !active.get() {
                        MIDNIGHT_PROVIDER.with(|cell| {
                            if let Some(ref provider) = *cell.borrow() {
                                gtk::style_context_add_provider_for_display(
                                    disp,
                                    provider,
                                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
                                );
                                active.set(true);
                            }
                        });
                    }
                });
            }
        }
        AppTheme::System => {
            if let Some(ref disp) = display {
                MIDNIGHT_ACTIVE.with(|active| {
                    if active.get() {
                        MIDNIGHT_PROVIDER.with(|cell| {
                            if let Some(ref provider) = *cell.borrow() {
                                gtk::style_context_remove_provider_for_display(disp, provider);
                                active.set(false);
                            }
                        });
                    }
                });
            }
            style_manager.set_color_scheme(adw::ColorScheme::Default);
        }
    }

    queue_registered_redraws();
}

/// Returns whether the custom Midnight Dark surface palette is currently active.
pub fn is_midnight() -> bool {
    CURRENT_THEME.with(|c| c.get() == AppTheme::MidnightDark)
}

/// Returns whether the effective UI theme is currently dark (Midnight Dark or System Dark).
pub fn is_dark() -> bool {
    is_midnight() || adw::StyleManager::default().is_dark()
}

/// Returns the live system accent color as normalized RGB `(0.0..=1.0, 0.0..=1.0, 0.0..=1.0)`.
/// Queries `AdwStyleManager::accent-color-rgba` dynamically on libadwaita >= 1.6 and
/// falls back to Adwaita Blue (`#3584e4`) on libadwaita 1.5.
pub fn accent_rgba() -> (f64, f64, f64) {
    let style_manager = adw::StyleManager::default();
    if style_manager.find_property("accent-color-rgba").is_some() {
        let rgba: gdk::RGBA = style_manager.property("accent-color-rgba");
        return (rgba.red() as f64, rgba.green() as f64, rgba.blue() as f64);
    }
    FALLBACK_ACCENT_RGB
}

/// Returns the live system/Ballista accent color as a `#RRGGBB` hex string (safe from any thread).
pub fn accent_hex() -> String {
    if gtk::is_initialized_main_thread() {
        let (r, g, b) = accent_rgba();
        format!(
            "#{:02x}{:02x}{:02x}",
            (r * 255.0).round().clamp(0.0, 255.0) as u8,
            (g * 255.0).round().clamp(0.0, 255.0) as u8,
            (b * 255.0).round().clamp(0.0, 255.0) as u8
        )
    } else {
        "#9146ff".to_string()
    }
}

/// Returns a slightly brightened variant of the live system accent color for pressed/drop highlights.
pub fn accent_bright_rgba() -> (f64, f64, f64) {
    let (r, g, b) = accent_rgba();
    (
        (r + (1.0 - r) * 0.25).clamp(0.0, 1.0),
        (g + (1.0 - g) * 0.25).clamp(0.0, 1.0),
        (b + (1.0 - b) * 0.25).clamp(0.0, 1.0),
    )
}
