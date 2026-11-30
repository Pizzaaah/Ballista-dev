mod core;
mod models;
mod native_sdk;
mod plugins;
mod ui;

use adw::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

const APP_ID: &str = "io.github.oparada1988.Ballista";

fn main() -> glib::ExitCode {
    core::logging::init_logging();

    // Headless boot/branding CLI modes — run BEFORE GTK/Wayland/D-Bus initialization
    // so early systemd boot (ballista-boot.service) can paint Ballista branding with no display server.
    let cli_args: Vec<String> = std::env::args().skip(1).collect();
    if cli_args
        .iter()
        .any(|a| a == "--boot-splash" || a == "--splash" || a == "--blank")
    {
        let is_blank = cli_args.iter().any(|a| a == "--blank");
        let no_fade = cli_args.iter().any(|a| a == "--no-fade");
        let hold_fade_off = cli_args.iter().any(|a| a == "--hold-fade-off");
        let brightness = if is_blank {
            0
        } else {
            cli_args
                .windows(2)
                .find(|w| w[0] == "--brightness")
                .and_then(|w| w[1].parse::<u8>().ok())
                .unwrap_or(75)
                .min(100)
        };
        core::HardwareManager::run_boot_splash(brightness, !no_fade, hold_fade_off);
        return glib::ExitCode::SUCCESS;
    }

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    app.connect_startup(|_| {
        tracing::info!(
            "Ballista v{} initialized (log file: {})",
            env!("CARGO_PKG_VERSION"),
            core::logging::log_file_path().display()
        );
        ui::theme::init_theme();
    });

    let main_win_cell: Rc<RefCell<Option<Rc<ui::MainWindow>>>> = Rc::new(RefCell::new(None));
    let hold_guard_cell: Rc<RefCell<Option<gio::ApplicationHoldGuard>>> = Rc::new(RefCell::new(None));

    // Handle single-instance CLI launches:
    //   `ballista --background` -> boots hardware + tray silently with no popup window
    //   `ballista`              -> opens window on first launch, or focuses existing hidden window in <5ms
    let win_cli = main_win_cell.clone();
    let hold_cli = hold_guard_cell.clone();
    app.connect_command_line(move |app, cmdline| {
        let start_background = cmdline.arguments().iter().any(|arg| {
            let s = arg.to_string_lossy();
            s == "--background" || s == "-b" || s == "--tray"
        });

        let mut slot = win_cli.borrow_mut();
        if let Some(ref existing) = *slot {
            if !start_background {
                existing.show_and_present();
            }
        } else {
            // Keep background service alive even when the window is closed/hidden
            *hold_cli.borrow_mut() = Some(app.hold());
            let main_win = Rc::new(ui::MainWindow::new(app, hold_cli.clone()));
            if !start_background {
                main_win.show_and_present();
            } else {
                tracing::info!("Ballista started in background tray service mode");
            }
            *slot = Some(main_win);
        }

        0.into()
    });

    // Fallback activation (e.g. D-Bus Activate without command line)
    let win_act = main_win_cell.clone();
    let hold_act = hold_guard_cell.clone();
    app.connect_activate(move |app| {
        let mut slot = win_act.borrow_mut();
        if let Some(ref existing) = *slot {
            existing.show_and_present();
        } else {
            *hold_act.borrow_mut() = Some(app.hold());
            let main_win = Rc::new(ui::MainWindow::new(app, hold_act.clone()));
            main_win.show_and_present();
            *slot = Some(main_win);
        }
    });

    app.run()
}
