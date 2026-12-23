use crate::models::WindowState;
use adw::prelude::*;
use gtk::{gio, Box as GtkBox, Button, CheckButton, Label, Orientation, ProgressBar, Stack};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const APP_ID: &str = "io.github.oparada1988.Ballista";
const DEFAULT_REPO: &str = "oparada1988/Ballista";

thread_local! {
    static UPDATER_DIALOG_OPEN: Cell<bool> = const { Cell::new(false) };
    static AUTO_UPDATE_CHECK_IN_FLIGHT: Cell<bool> = const { Cell::new(false) };
    static DISMISSED_VERSIONS_SESSION: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// Result of a user-initiated manual update check (e.g. Settings -> About).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManualCheckStatus {
    UpdateAvailable(String),
    UpToDate(String),
    Error(String),
}

#[derive(Debug, Clone)]
enum WorkerEvent {
    StageDownloading,
    DownloadProgress(f64),
    StageInstalling,
    InstallProgress(f64),
    Complete { installed_bin: PathBuf },
    Failed { message: String, log_path: PathBuf },
}

/// Resolves the GitHub `owner/repo` target for Ballista updates.
pub fn resolve_repo() -> String {
    if let Ok(env_repo) = std::env::var("BALLISTA_UPDATE_REPO") {
        let trimmed = env_repo.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let data_home = user_data_dir();
    let candidates = [
        PathBuf::from("repo"),
        data_home.join("ballista").join("repo"),
    ];
    for path in candidates {
        if let Ok(contents) = fs::read_to_string(&path) {
            let trimmed = contents.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    DEFAULT_REPO.to_string()
}

/// Resolves the local Ballista version (supports `BALLISTA_FAKE_VERSION` for live testing).
pub fn resolve_local_version() -> String {
    if let Ok(fake) = std::env::var("BALLISTA_FAKE_VERSION") {
        let trimmed = fake.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    env!("CARGO_PKG_VERSION").to_string()
}

/// Parses a dotted numeric version string (e.g. `"0.1.4"` or `"v0.1.4"`) into segments.
fn parse_version_parts(raw: &str) -> Option<Vec<u64>> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    let mut parts = Vec::new();
    for seg in core.split('.') {
        parts.push(seg.parse::<u64>().ok()?);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts)
    }
}

/// Returns `true` strictly when `remote` is a newer SemVer version than `local`.
/// Equal or older remote versions always return `false` (never triggers downgrade popups).
pub fn is_newer_version(remote: &str, local: &str) -> bool {
    let (Some(r), Some(l)) = (parse_version_parts(remote), parse_version_parts(local)) else {
        return false;
    };
    let len = r.len().max(l.len());
    for i in 0..len {
        let rv = r.get(i).copied().unwrap_or(0);
        let lv = l.get(i).copied().unwrap_or(0);
        if rv != lv {
            return rv > lv;
        }
    }
    false
}

/// Returns `true` when `a` and `b` represent the same numeric SemVer version.
fn versions_equal(a: &str, b: &str) -> bool {
    let (Some(pa), Some(pb)) = (parse_version_parts(a), parse_version_parts(b)) else {
        return false;
    };
    let len = pa.len().max(pb.len());
    (0..len).all(|i| pa.get(i).copied().unwrap_or(0) == pb.get(i).copied().unwrap_or(0))
}

/// Builds the `dist` branch version URL (published atomically alongside release artifacts).
fn dist_version_url(repo: &str) -> String {
    format!("https://raw.githubusercontent.com/{repo}/refs/heads/dist/version")
}

/// Builds a cache-busted `dist` branch artifact URL keyed to `version_tag` so GitHub Raw
/// edge caches cannot serve stale binaries or archives from a previous release.
fn dist_artifact_url(repo: &str, filename: &str, version_tag: &str) -> String {
    let ver = version_tag.trim();
    if ver.is_empty() {
        format!("https://raw.githubusercontent.com/{repo}/refs/heads/dist/{filename}")
    } else {
        format!("https://raw.githubusercontent.com/{repo}/refs/heads/dist/{filename}?v={ver}")
    }
}

/// Verifies that an extracted `source.zip` tree matches the expected `dist` release version.
fn verify_extracted_package_version(content_root: &Path, expected_version: &str) -> Result<(), String> {
    let ver_path = content_root.join("version");
    let raw = fs::read_to_string(&ver_path)
        .map_err(|_| "Downloaded update package is missing its version file.".to_string())?;
    let packaged = raw.trim();
    if !versions_equal(packaged, expected_version) {
        let got = if packaged.is_empty() {
            "<empty>"
        } else {
            packaged
        };
        return Err(format!(
            "Update package version mismatch (expected {expected_version}, got {got}). Please retry in a moment."
        ));
    }
    Ok(())
}

/// Builds the GitHub web URL for viewing the full changelog in the user's browser.
pub fn changelog_web_url(repo: &str) -> String {
    format!("https://github.com/{repo}/blob/main/changelogs.md")
}

/// Returns the updater diagnostic log path (`~/.local/share/ballista/logs/updater.log`).
pub fn updater_log_path() -> PathBuf {
    crate::core::logging::ensure_logs_dir().join("updater.log")
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn user_data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/share"))
}

fn user_cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".cache"))
}

/// Returns a `PATH` string guaranteed to include `$HOME/.cargo/bin` and `$HOME/.local/bin`
/// so builds launched from systemd user services or desktop launchers always find `cargo`/`rustc`.
fn augmented_path_env() -> String {
    let home = home_dir();
    let cargo_bin = home.join(".cargo/bin");
    let local_bin = home.join(".local/bin");
    let current = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
    let mut entries = Vec::new();
    for dir in [cargo_bin, local_bin] {
        let s = dir.to_string_lossy().to_string();
        if !current.split(':').any(|p| p == s) {
            entries.push(s);
        }
    }
    if !current.is_empty() {
        entries.push(current);
    }
    entries.join(":")
}

fn find_cargo_binary() -> Option<PathBuf> {
    let home_cargo = home_dir().join(".cargo/bin/cargo");
    if home_cargo.is_file() {
        return Some(home_cargo);
    }
    for dir in std::env::split_paths(&augmented_path_env()) {
        let candidate = dir.join("cargo");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn fetch_remote_version(repo: &str) -> Result<String, String> {
    let remote_url = dist_version_url(repo);
    let out = Command::new("curl")
        .args([
            "-sSL",
            "--fail",
            "--max-time",
            "12",
            "-H",
            "User-Agent: Ballista",
            "-H",
            "Cache-Control: no-cache",
            &remote_url,
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not run curl: {e}"))?;

    if !out.status.success() {
        return Err("Unable to reach GitHub update server.".to_string());
    }
    let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if ver.is_empty() || parse_version_parts(&ver).is_none() {
        return Err("Update server returned an invalid version.".to_string());
    }
    Ok(ver)
}

/// Automatic startup update check: fetches only the tiny remote `version` file off-thread
/// and presents the enclosed 4-stage updater modal if a strictly newer release is available.
pub fn check_for_update_on_startup(parent: &impl IsA<gtk::Widget>) {
    check_for_update_with_local_version(parent, resolve_local_version());
}

/// Runs an update check against a specific local version string (also used by `--fake-version` testing).
/// Safe to invoke repeatedly (e.g. when restoring from system tray): deduplicates in-flight checks,
/// avoids stacking multiple updater modals, and skips re-opening a version already dismissed in this session.
pub fn check_for_update_with_local_version(parent: &impl IsA<gtk::Widget>, local_ver: String) {
    if UPDATER_DIALOG_OPEN.with(|c| c.get()) || AUTO_UPDATE_CHECK_IN_FLIGHT.with(|c| c.replace(true)) {
        return;
    }

    let force_test_check = std::env::var("BALLISTA_FAKE_VERSION")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    let repo = resolve_repo();
    let parent_widget = parent.as_ref().clone();

    let (tx, rx) = async_channel::bounded::<Option<String>>(1);
    let repo_bg = repo.clone();
    let local_bg = local_ver.clone();

    std::thread::spawn(move || {
        let found = match fetch_remote_version(&repo_bg) {
            Ok(remote_ver) => {
                if !is_newer_version(&remote_ver, &local_bg) {
                    tracing::info!(
                        "Ballista is up to date (local={}, remote={}, repo={})",
                        local_bg,
                        remote_ver,
                        repo_bg
                    );
                    None
                } else {
                    tracing::info!(
                        "Ballista update available: {} -> {} (repo={})",
                        local_bg,
                        remote_ver,
                        repo_bg
                    );
                    Some(remote_ver)
                }
            }
            Err(e) => {
                tracing::debug!("Automatic update check skipped ({repo_bg}): {e}");
                None
            }
        };
        let _ = tx.send_blocking(found);
    });

    glib::spawn_future_local(async move {
        let result = rx.recv().await.ok().flatten();
        AUTO_UPDATE_CHECK_IN_FLIGHT.with(|c| c.set(false));

        if let Some(remote_ver) = result {
            let already_dismissed = !force_test_check
                && DISMISSED_VERSIONS_SESSION.with(|set| set.borrow().contains(&remote_ver));
            if already_dismissed || UPDATER_DIALOG_OPEN.with(|c| c.get()) {
                return;
            }
            if !parent_widget.is_visible() {
                return;
            }
            show_updater_dialog(&parent_widget, repo, local_ver, remote_ver);
        }
    });
}

/// User-triggered update check (e.g. Settings -> About -> Check for Updates).
/// Opens the enclosed updater modal if a newer release exists, or reports UpToDate / Error.
pub fn check_for_update_interactive<F>(parent: &impl IsA<gtk::Widget>, on_status: F)
where
    F: Fn(ManualCheckStatus) + 'static,
{
    let repo = resolve_repo();
    let local_ver = resolve_local_version();
    let parent_widget = parent.as_ref().clone();

    let (tx, rx) = async_channel::bounded::<Result<String, String>>(1);
    let repo_bg = repo.clone();
    std::thread::spawn(move || {
        let _ = tx.send_blocking(fetch_remote_version(&repo_bg));
    });

    glib::spawn_future_local(async move {
        match rx.recv().await {
            Ok(Ok(remote_ver)) => {
                if is_newer_version(&remote_ver, &local_ver) {
                    tracing::info!(
                        "Manual check found Ballista update: {} -> {} (repo={})",
                        local_ver,
                        remote_ver,
                        repo
                    );
                    on_status(ManualCheckStatus::UpdateAvailable(remote_ver.clone()));
                    // Guard against the user closing Preferences while the network check was running
                    let target_parent = if parent_widget.is_visible() {
                        parent_widget
                    } else {
                        gtk::Window::toplevels()
                            .into_iter()
                            .filter_map(|obj| obj.ok()?.downcast::<gtk::Window>().ok())
                            .find(|w| w.is_visible())
                            .map(|w| w.upcast::<gtk::Widget>())
                            .unwrap_or(parent_widget)
                    };
                    show_updater_dialog(&target_parent, repo, local_ver, remote_ver);
                } else {
                    tracing::info!(
                        "Manual check: Ballista is up to date (local={}, remote={})",
                        local_ver,
                        remote_ver
                    );
                    on_status(ManualCheckStatus::UpToDate(local_ver));
                }
            }
            Ok(Err(e)) => {
                tracing::warn!("Manual update check failed: {e}");
                on_status(ManualCheckStatus::Error(e));
            }
            Err(_) => {
                on_status(ManualCheckStatus::Error("Update check was interrupted.".into()));
            }
        }
    });
}

/// Presents the enclosed 4-stage Ballista Updater modal (`adw::Dialog`) with:
/// 1. `available`: Update available / Ballista X.Y.Z / Read the change log / Don't show this again / Close & Update
/// 2. `downloading`: Downloading + thin accent progress bar
/// 3. `installing`: Installing + thin accent progress bar
/// 4. `complete`: Update complete + Restart Ballista
/// (+ clean `error` recovery page if download, SHA256 verification, or build fails)
pub fn show_updater_dialog(
    parent: &impl IsA<gtk::Widget>,
    repo: String,
    local_version: String,
    remote_version: String,
) {
    if UPDATER_DIALOG_OPEN.with(|c| c.replace(true)) {
        return;
    }

    let dialog = adw::Dialog::builder()
        .content_width(360)
        .content_height(216)
        .can_close(true)
        .build();
    dialog.add_css_class("ballista-updater-dialog");

    let root = GtkBox::new(Orientation::Vertical, 0);
    root.add_css_class("updater-dialog-root");
    root.set_vexpand(true);
    root.set_hexpand(true);

    let stack = Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(180);
    stack.set_vhomogeneous(true);
    stack.set_hhomogeneous(true);
    stack.set_vexpand(true);
    stack.set_hexpand(true);

    // =========================================================================
    // Stage 1: Update Available
    // =========================================================================
    let avail_page = GtkBox::new(Orientation::Vertical, 0);
    avail_page.set_valign(gtk::Align::Center);
    avail_page.set_halign(gtk::Align::Fill);

    let avail_title = Label::new(Some("Update available"));
    avail_title.add_css_class("updater-title");
    avail_title.set_halign(gtk::Align::Center);

    let avail_version = Label::new(Some(&format!("Ballista {remote_version}")));
    avail_version.add_css_class("updater-version");
    avail_version.set_halign(gtk::Align::Center);
    avail_version.set_margin_top(2);

    let changelog_btn = Button::with_label("Read the change log");
    changelog_btn.add_css_class("flat");
    changelog_btn.add_css_class("updater-changelog-link");
    changelog_btn.set_halign(gtk::Align::Center);
    changelog_btn.set_margin_top(4);
    changelog_btn.set_margin_bottom(8);
    changelog_btn.set_cursor_from_name(Some("pointer"));
    let changelog_url = changelog_web_url(&repo);
    changelog_btn.set_tooltip_text(Some(&changelog_url));
    {
        let url_open = changelog_url.clone();
        let parent_for_uri = parent.as_ref().clone();
        changelog_btn.connect_clicked(move |_| {
            let win = parent_for_uri
                .root()
                .and_then(|r| r.downcast::<gtk::Window>().ok());
            open_external_url(&url_open, win.as_ref());
        });
    }

    let dont_show_cb = CheckButton::with_label("Don't show this again");
    dont_show_cb.add_css_class("updater-checkbox");
    dont_show_cb.set_halign(gtk::Align::Center);
    dont_show_cb.set_margin_bottom(14);

    let btn_row = GtkBox::new(Orientation::Horizontal, 14);
    btn_row.set_halign(gtk::Align::Center);
    btn_row.set_homogeneous(true);

    let close_btn = Button::with_label("Close");
    close_btn.add_css_class("updater-btn-secondary");

    let update_btn = Button::with_label("Update");
    update_btn.add_css_class("updater-btn-primary");

    btn_row.append(&close_btn);
    btn_row.append(&update_btn);

    avail_page.append(&avail_title);
    avail_page.append(&avail_version);
    avail_page.append(&changelog_btn);
    avail_page.append(&dont_show_cb);
    avail_page.append(&btn_row);
    stack.add_named(&avail_page, Some("available"));

    // =========================================================================
    // Stage 2: Downloading
    // =========================================================================
    let dl_page = GtkBox::new(Orientation::Vertical, 22);
    dl_page.set_valign(gtk::Align::Center);
    dl_page.set_halign(gtk::Align::Fill);

    let dl_title = Label::new(Some("Downloading"));
    dl_title.add_css_class("updater-stage-title");
    dl_title.set_halign(gtk::Align::Center);

    let dl_bar = ProgressBar::new();
    dl_bar.add_css_class("updater-progress");
    dl_bar.set_hexpand(true);
    dl_bar.set_fraction(0.0);

    dl_page.append(&dl_title);
    dl_page.append(&dl_bar);
    stack.add_named(&dl_page, Some("downloading"));

    // =========================================================================
    // Stage 3: Installing
    // =========================================================================
    let inst_page = GtkBox::new(Orientation::Vertical, 22);
    inst_page.set_valign(gtk::Align::Center);
    inst_page.set_halign(gtk::Align::Fill);

    let inst_title = Label::new(Some("Installing"));
    inst_title.add_css_class("updater-stage-title");
    inst_title.set_halign(gtk::Align::Center);

    let inst_bar = ProgressBar::new();
    inst_bar.add_css_class("updater-progress");
    inst_bar.set_hexpand(true);
    inst_bar.set_fraction(0.0);

    inst_page.append(&inst_title);
    inst_page.append(&inst_bar);
    stack.add_named(&inst_page, Some("installing"));

    // =========================================================================
    // Stage 4: Update Complete
    // =========================================================================
    let done_page = GtkBox::new(Orientation::Vertical, 22);
    done_page.set_valign(gtk::Align::Center);
    done_page.set_halign(gtk::Align::Fill);

    let done_title = Label::new(Some("Update complete"));
    done_title.add_css_class("updater-stage-title");
    done_title.set_halign(gtk::Align::Center);

    let restart_btn = Button::with_label("Restart Ballista");
    restart_btn.add_css_class("updater-btn-primary");
    restart_btn.add_css_class("updater-restart-btn");
    restart_btn.set_halign(gtk::Align::Center);

    done_page.append(&done_title);
    done_page.append(&restart_btn);
    stack.add_named(&done_page, Some("complete"));

    // =========================================================================
    // Safety Net Stage 5: Error Recovery (only shown on failure)
    // =========================================================================
    let err_page = GtkBox::new(Orientation::Vertical, 10);
    err_page.set_valign(gtk::Align::Center);
    err_page.set_halign(gtk::Align::Fill);

    let err_title = Label::new(Some("Update failed"));
    err_title.add_css_class("updater-title");
    err_title.set_halign(gtk::Align::Center);

    let err_msg = Label::new(Some("Could not complete update."));
    err_msg.add_css_class("updater-error-msg");
    err_msg.set_halign(gtk::Align::Center);
    err_msg.set_justify(gtk::Justification::Center);
    err_msg.set_wrap(true);
    err_msg.set_lines(2);
    err_msg.set_ellipsize(gtk::pango::EllipsizeMode::End);

    let err_btn_row = GtkBox::new(Orientation::Horizontal, 8);
    err_btn_row.set_halign(gtk::Align::Center);
    err_btn_row.set_margin_top(6);

    let err_log_btn = Button::with_label("View Log");
    err_log_btn.add_css_class("updater-btn-secondary");
    err_log_btn.add_css_class("updater-btn-compact");

    let err_retry_btn = Button::with_label("Retry");
    err_retry_btn.add_css_class("updater-btn-primary");
    err_retry_btn.add_css_class("updater-btn-compact");

    let err_close_btn = Button::with_label("Close");
    err_close_btn.add_css_class("updater-btn-secondary");
    err_close_btn.add_css_class("updater-btn-compact");

    err_btn_row.append(&err_log_btn);
    err_btn_row.append(&err_retry_btn);
    err_btn_row.append(&err_close_btn);

    err_page.append(&err_title);
    err_page.append(&err_msg);
    err_page.append(&err_btn_row);
    stack.add_named(&err_page, Some("error"));

    stack.set_visible_child_name("available");
    root.append(&stack);
    dialog.set_child(Some(&root));

    // Shared mutable state for active update run
    let installed_bin_cell: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
    let last_log_path_cell: Rc<RefCell<PathBuf>> = Rc::new(RefCell::new(updater_log_path()));

    // Persist "Don't show this again" helper
    let persist_dont_show = {
        let cb = dont_show_cb.clone();
        move || {
            if cb.is_active() {
                let mut st = WindowState::load_cached();
                st.auto_update_check = false;
                st.save();
            }
        }
    };

    // Start update worker closure (used by both Update and Retry)
    let start_update: Rc<dyn Fn()> = {
        let dialog_u = dialog.clone();
        let stack_u = stack.clone();
        let dl_bar_u = dl_bar.clone();
        let inst_bar_u = inst_bar.clone();
        let err_msg_u = err_msg.clone();
        let installed_bin_u = installed_bin_cell.clone();
        let last_log_u = last_log_path_cell.clone();
        let repo_u = repo.clone();
        let local_u = local_version.clone();
        let remote_u = remote_version.clone();

        Rc::new(move || {
            dialog_u.set_can_close(false);
            dl_bar_u.set_fraction(0.02);
            inst_bar_u.set_fraction(0.0);
            stack_u.set_visible_child_name("downloading");

            let (tx, rx) = async_channel::unbounded::<WorkerEvent>();
            let repo_bg = repo_u.clone();
            let local_bg = local_u.clone();
            let remote_bg = remote_u.clone();

            std::thread::spawn(move || {
                run_update_pipeline(&repo_bg, &local_bg, &remote_bg, &tx);
            });

            // Smooth 30 FPS progress easing + gentle asymptotic crawl during Rust linking
            let active_stage = Rc::new(Cell::new(1u8)); // 1 = downloading, 2 = installing, 0 = done
            let target_dl = Rc::new(Cell::new(0.04f64));
            let current_dl = Rc::new(Cell::new(0.02f64));
            let target_inst = Rc::new(Cell::new(0.0f64));
            let current_inst = Rc::new(Cell::new(0.0f64));

            {
                let stage_t = active_stage.clone();
                let t_dl = target_dl.clone();
                let c_dl = current_dl.clone();
                let t_inst = target_inst.clone();
                let c_inst = current_inst.clone();
                let bar_dl = dl_bar_u.clone();
                let bar_inst = inst_bar_u.clone();

                glib::timeout_add_local(Duration::from_millis(33), move || {
                    match stage_t.get() {
                        1 => {
                            let target = t_dl.get();
                            let cur = c_dl.get();
                            let next = cur + (target - cur) * 0.22;
                            if (next - cur).abs() >= 1e-4 {
                                c_dl.set(next);
                                bar_dl.set_fraction(next.clamp(0.0, 1.0));
                            }
                            glib::ControlFlow::Continue
                        }
                        2 => {
                            let mut target = t_inst.get();
                            // During cargo compile/link (0.15..0.85), smoothly ease forward
                            // so the progress bar never looks frozen during final binary linking.
                            if target >= 0.15 && target < 0.85 {
                                target += (0.85 - target) * 0.0025;
                                t_inst.set(target);
                            }
                            let cur = c_inst.get();
                            let next = cur + (target - cur) * 0.18;
                            if (next - cur).abs() >= 1e-4 {
                                c_inst.set(next);
                                bar_inst.set_fraction(next.clamp(0.0, 1.0));
                            }
                            glib::ControlFlow::Continue
                        }
                        _ => glib::ControlFlow::Break,
                    }
                });
            }

            let dialog_rx = dialog_u.clone();
            let stack_rx = stack_u.clone();
            let dl_bar_rx = dl_bar_u.clone();
            let inst_bar_rx = inst_bar_u.clone();
            let err_msg_rx = err_msg_u.clone();
            let installed_bin_rx = installed_bin_u.clone();
            let last_log_rx = last_log_u.clone();
            let stage_rx = active_stage.clone();
            let t_dl_rx = target_dl.clone();
            let t_inst_rx = target_inst.clone();

            glib::spawn_future_local(async move {
                while let Ok(ev) = rx.recv().await {
                    match ev {
                        WorkerEvent::StageDownloading => {
                            stage_rx.set(1);
                            stack_rx.set_visible_child_name("downloading");
                        }
                        WorkerEvent::DownloadProgress(p) => {
                            let clamped = p.clamp(0.02, 1.0);
                            if clamped > t_dl_rx.get() {
                                t_dl_rx.set(clamped);
                            }
                        }
                        WorkerEvent::StageInstalling => {
                            dl_bar_rx.set_fraction(1.0);
                            stage_rx.set(2);
                            t_inst_rx.set(0.06);
                            stack_rx.set_visible_child_name("installing");
                        }
                        WorkerEvent::InstallProgress(p) => {
                            let clamped = p.clamp(0.0, 1.0);
                            if clamped > t_inst_rx.get() {
                                t_inst_rx.set(clamped);
                            }
                        }
                        WorkerEvent::Complete { installed_bin } => {
                            t_inst_rx.set(1.0);
                            inst_bar_rx.set_fraction(1.0);
                            stage_rx.set(0);
                            *installed_bin_rx.borrow_mut() = Some(installed_bin);
                            dialog_rx.set_can_close(true);
                            // Brief beat so the user sees the bar hit 100% before crossfading
                            let st_done = stack_rx.clone();
                            glib::timeout_add_local_once(Duration::from_millis(220), move || {
                                st_done.set_visible_child_name("complete");
                            });
                            break;
                        }
                        WorkerEvent::Failed { message, log_path } => {
                            stage_rx.set(0);
                            *last_log_rx.borrow_mut() = log_path;
                            err_msg_rx.set_text(&message);
                            dialog_rx.set_can_close(true);
                            stack_rx.set_visible_child_name("error");
                            break;
                        }
                    }
                }
            });
        })
    };

    // Wire Stage 1 buttons
    {
        let dlg = dialog.clone();
        let save_cb = persist_dont_show.clone();
        close_btn.connect_clicked(move |_| {
            save_cb();
            dlg.close();
        });
    }
    {
        let start = start_update.clone();
        update_btn.connect_clicked(move |_| {
            start();
        });
    }

    // Wire Stage 4 Restart button
    {
        let bin_cell = installed_bin_cell.clone();
        let btn_ref = restart_btn.clone();
        restart_btn.connect_clicked(move |_| {
            btn_ref.set_sensitive(false);
            let target_bin = bin_cell
                .borrow()
                .clone()
                .unwrap_or_else(default_installed_binary_path);
            tracing::info!("User requested Ballista restart -> {}", target_bin.display());
            spawn_detached_restart_handoff(&target_bin);
            crate::ui::window::request_restart_quit();
        });
    }

    // Wire Error Stage buttons
    {
        let log_cell = last_log_path_cell.clone();
        let parent_for_log = parent.as_ref().clone();
        err_log_btn.connect_clicked(move |_| {
            let path = log_cell.borrow().clone();
            let win = parent_for_log
                .root()
                .and_then(|r| r.downcast::<gtk::Window>().ok());
            gtk::FileLauncher::new(Some(&gio::File::for_path(&path)))
                .launch(win.as_ref(), gio::Cancellable::NONE, |_| {});
        });
    }
    {
        let start = start_update.clone();
        err_retry_btn.connect_clicked(move |_| {
            start();
        });
    }
    {
        let dlg = dialog.clone();
        err_close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }

    {
        let stack_closed = stack.clone();
        let ver_closed = remote_version.clone();
        dialog.connect_closed(move |_| {
            UPDATER_DIALOG_OPEN.with(|c| c.set(false));
            if stack_closed.visible_child_name().as_deref() == Some("available") {
                DISMISSED_VERSIONS_SESSION.with(|set| {
                    set.borrow_mut().insert(ver_closed.clone());
                });
            }
        });
    }

    dialog.present(Some(parent));
}

fn open_external_url(url: &str, parent_win: Option<&gtk::Window>) {
    if let Some(win) = parent_win {
        gtk::UriLauncher::new(url).launch(Some(win), gio::Cancellable::NONE, |_| {});
    } else if let Ok(mut child) = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

fn default_installed_binary_path() -> PathBuf {
    home_dir().join(".local/bin/ballista")
}

// =============================================================================
// Background Update Worker (Download -> SHA256 -> Build -> Atomic Install)
// =============================================================================

struct UpdaterLogger {
    path: PathBuf,
    file: Option<fs::File>,
}

impl UpdaterLogger {
    fn create() -> Self {
        let path = updater_log_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .ok();
        Self { path, file }
    }

    fn line(&mut self, msg: &str) {
        let trimmed = msg.trim_end_matches(['\r', '\n']);
        if let Some(ref mut f) = self.file {
            let _ = writeln!(f, "{trimmed}");
            let _ = f.flush();
        }
    }
}

fn run_update_pipeline(
    repo: &str,
    local_version: &str,
    remote_version: &str,
    tx: &async_channel::Sender<WorkerEvent>,
) {
    let mut log = UpdaterLogger::create();
    log.line(&format!(
        "[Ballista Updater] Starting in-app update: {local_version} -> {remote_version} (repo={repo})"
    ));

    match run_update_pipeline_inner(repo, remote_version, tx, &mut log) {
        Ok(installed_bin) => {
            log.line(&format!(
                "[Ballista Updater] Update complete! Installed binary: {}",
                installed_bin.display()
            ));
            tracing::info!(
                "Ballista in-app update to {} succeeded ({})",
                remote_version,
                installed_bin.display()
            );
            let _ = tx.send_blocking(WorkerEvent::Complete { installed_bin });
        }
        Err(err) => {
            log.line(&format!("[Ballista Updater] ERROR: {err}"));
            tracing::error!("Ballista in-app update failed: {err}");
            let _ = tx.send_blocking(WorkerEvent::Failed {
                message: err,
                log_path: log.path.clone(),
            });
        }
    }
}

// Detect the appropriate Rust target for pre-built binary selection.
// Returns None for unsupported architectures (fall back to source build).
fn detect_rust_target() -> Option<String> {
    let arch = std::env::consts::ARCH;
    let arch_short = match arch {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => {
            tracing::warn!("Unsupported architecture: {arch}, falling back to source build");
            return None;
        }
    };

    let is_musl = Command::new("ldd")
        .arg("--version")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map(|output| {
            let stdout = String::from_utf8_lossy(&output.stdout).to_ascii_lowercase();
            let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
            stdout.contains("musl") || stderr.contains("musl")
        })
        .unwrap_or(false);

    let libc = if is_musl { "musl" } else { "gnu" };
    Some(format!("{arch_short}-{libc}"))
}

/// Evaluates `LC_ALL=C ldd -r` output for runtime compatibility.
/// On glibc Linux, `ldd` can exit 0 even when printing `=> not found` or
/// `version 'GLIBC_2.39' not found`, so output text must be checked strictly.
fn is_ldd_output_compatible(exit_ok: bool, stdout: &str, stderr: &str) -> bool {
    if !exit_ok {
        return false;
    }
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    !combined.contains("not found")
        && !combined.contains("undefined symbol")
        && !combined.contains("not a dynamic executable")
}

/// Runs `LC_ALL=C ldd -r` against a candidate pre-built binary to verify all shared libraries,
/// GLIBC symbol versions, and GTK4/Libadwaita symbols resolve cleanly on this host.
fn check_binary_runtime_compatibility(binary_path: &Path, log: &mut UpdaterLogger) -> bool {
    let _ = fs::set_permissions(binary_path, fs::Permissions::from_mode(0o755));
    match Command::new("ldd")
        .args(["-r"])
        .arg(binary_path)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            if is_ldd_output_compatible(out.status.success(), &stdout, &stderr) {
                true
            } else {
                let diag: Vec<&str> = stdout
                    .lines()
                    .chain(stderr.lines())
                    .filter(|l| {
                        let low = l.to_ascii_lowercase();
                        low.contains("not found")
                            || low.contains("undefined symbol")
                            || low.contains("not a dynamic executable")
                    })
                    .take(5)
                    .collect();
                log.line(&format!(
                    "[Ballista Updater] Pre-built binary failed runtime compatibility check (exit={:?}): {}",
                    out.status.code(),
                    if diag.is_empty() {
                        stderr.trim().to_string()
                    } else {
                        diag.join(" | ")
                    }
                ));
                false
            }
        }
        Err(e) => {
            log.line(&format!(
                "[Ballista Updater] Could not run ldd compatibility check ({e}); falling back to source build."
            ));
            false
        }
    }
}

/// Strictly verifies a downloaded file's SHA256 against a remote `.sha256` URL.
fn verify_sha256_against_remote(
    file_path: &Path,
    sha_url: &str,
    label: &str,
    log: &mut UpdaterLogger,
) -> Result<(), String> {
    log.line(&format!(
        "[Ballista Updater] Fetching SHA256 for {label} from {sha_url}..."
    ));
    let remote_sha_out = Command::new("curl")
        .args([
            "-sSL",
            "--fail",
            "--max-time",
            "20",
            "-H",
            "User-Agent: Ballista-Updater",
            "-H",
            "Cache-Control: no-cache",
            sha_url,
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Failed to fetch {label} SHA256 checksum: {e}"))?;
    if !remote_sha_out.status.success() {
        return Err(format!(
            "Could not verify {label} integrity (SHA256 fetch failed)."
        ));
    }
    let remote_sha = String::from_utf8_lossy(&remote_sha_out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if remote_sha.len() != 64 || !remote_sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "Could not verify {label} integrity (invalid SHA256 hash)."
        ));
    }

    let local_sha_out = Command::new("sha256sum")
        .arg(file_path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Failed to run sha256sum for {label}: {e}"))?;
    if !local_sha_out.status.success() {
        return Err(format!("Failed to compute local SHA256 checksum for {label}."));
    }
    let local_sha = String::from_utf8_lossy(&local_sha_out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();

    if local_sha != remote_sha {
        log.line(&format!(
            "[Ballista Updater] {label} SHA256 mismatch! expected={remote_sha}, got={local_sha}"
        ));
        return Err(format!("{label} checksum mismatch — installation aborted."));
    }
    log.line(&format!(
        "[Ballista Updater] {label} SHA256 verified successfully."
    ));
    Ok(())
}

/// Attempts to download, SHA256-verify, extract, and compatibility-check a pre-built release
/// binary for this host. Returns `Some(path)` on success, or `None` to fall back cleanly to
/// compiling from source.
fn try_prepare_prebuilt_binary(
    repo: &str,
    remote_version: &str,
    tmp_dir: &Path,
    tx: &async_channel::Sender<WorkerEvent>,
    log: &mut UpdaterLogger,
) -> Option<PathBuf> {
    let Some(rust_target) = detect_rust_target() else {
        log.line("[Ballista Updater] Unsupported architecture, falling back to source build.");
        return None;
    };
    log.line(&format!("[Ballista Updater] Detected target: {rust_target}"));

    let archive_name = format!("ballista-{rust_target}.tar.gz");
    let sha_name = format!("{archive_name}.sha256");
    let binary_url = dist_artifact_url(repo, &archive_name, remote_version);
    let binary_sha_url = dist_artifact_url(repo, &sha_name, remote_version);
    let binary_path = tmp_dir.join(&archive_name);
    let binary_extract_dir = tmp_dir.join("binary-extract");

    let expected_bytes = probe_content_length(&binary_url);
    log.line(&format!(
        "[Ballista Updater] Attempting pre-built binary download from {binary_url} (expected_bytes={expected_bytes:?})..."
    ));
    if let Err(e) = download_with_progress(&binary_url, &binary_path, expected_bytes, tx, log) {
        log.line(&format!(
            "[Ballista Updater] Pre-built binary unavailable ({e}). Falling back to source build."
        ));
        return None;
    }
    if fs::metadata(&binary_path).map(|m| m.len()).unwrap_or(0) == 0 {
        log.line("[Ballista Updater] Downloaded pre-built binary archive is empty. Falling back to source build.");
        return None;
    }
    if let Err(e) = verify_sha256_against_remote(&binary_path, &binary_sha_url, "pre-built binary", log) {
        log.line(&format!(
            "[Ballista Updater] {e} Falling back to source build."
        ));
        return None;
    }

    log.line("[Ballista Updater] Extracting pre-built binary...");
    if let Err(e) = fs::create_dir_all(&binary_extract_dir) {
        log.line(&format!(
            "[Ballista Updater] Failed to create binary extract directory ({e}). Falling back to source build."
        ));
        return None;
    }
    let tar_out = match Command::new("tar")
        .args(["-xzf"])
        .arg(&binary_path)
        .arg("-C")
        .arg(&binary_extract_dir)
        .stdin(Stdio::null())
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            log.line(&format!(
                "[Ballista Updater] Failed to run tar ({e}). Falling back to source build."
            ));
            return None;
        }
    };
    if !tar_out.status.success() {
        log.line(&String::from_utf8_lossy(&tar_out.stderr));
        log.line("[Ballista Updater] Failed to extract pre-built binary. Falling back to source build.");
        return None;
    }

    let extracted_binary = binary_extract_dir.join("ballista");
    if !extracted_binary.is_file() {
        log.line("[Ballista Updater] Pre-built binary archive missing 'ballista' executable. Falling back to source build.");
        return None;
    }
    if !check_binary_runtime_compatibility(&extracted_binary, log) {
        log.line("[Ballista Updater] Falling back to source build for full library compatibility.");
        return None;
    }

    log.line("[Ballista Updater] Pre-built binary compatibility check passed.");
    Some(extracted_binary)
}

fn run_update_pipeline_inner(
    repo: &str,
    remote_version: &str,
    tx: &async_channel::Sender<WorkerEvent>,
    log: &mut UpdaterLogger,
) -> Result<PathBuf, String> {
    let _ = tx.send_blocking(WorkerEvent::StageDownloading);

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!("ballista-update-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("Failed to create temp directory: {e}"))?;

    // Ensure temp archive directory is always cleaned up on exit
    struct TempGuard(PathBuf);
    impl Drop for TempGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _guard = TempGuard(tmp_dir.clone());

    // 1. Try pre-built binary first (falls back cleanly to source build if unavailable or incompatible)
    let prebuilt_bin = try_prepare_prebuilt_binary(repo, remote_version, &tmp_dir, tx, log);

    // 2. Download & strictly verify source.zip (needed for bridge, icons, desktop metadata,
    //    and as compilation source if pre-built binary was unavailable/incompatible)
    let zip_url = dist_artifact_url(repo, "source.zip", remote_version);
    let sha_url = dist_artifact_url(repo, "source.zip.sha256", remote_version);
    let zip_path = tmp_dir.join("source.zip");

    let expected_bytes = probe_content_length(&zip_url);
    log.line(&format!(
        "[Ballista Updater] Downloading {zip_url} (expected_bytes={expected_bytes:?})"
    ));
    download_with_progress(&zip_url, &zip_path, expected_bytes, tx, log)?;

    let downloaded_size = fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
    if downloaded_size == 0 {
        return Err("Downloaded update package was empty.".to_string());
    }
    log.line(&format!(
        "[Ballista Updater] Downloaded source.zip ({downloaded_size} bytes)."
    ));
    let _ = tx.send_blocking(WorkerEvent::DownloadProgress(0.90));

    verify_sha256_against_remote(&zip_path, &sha_url, "source.zip", log)?;
    let _ = tx.send_blocking(WorkerEvent::DownloadProgress(1.0));

    // =========================================================================
    // Transition to Stage 3: Installing
    // =========================================================================
    let _ = tx.send_blocking(WorkerEvent::StageInstalling);
    let _ = tx.send_blocking(WorkerEvent::InstallProgress(0.06));

    // 3. Extract source archive
    let extract_dir = tmp_dir.join("extract");
    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Failed to create extract directory: {e}"))?;
    log.line("[Ballista Updater] Extracting update archive...");
    let unzip_out = Command::new("unzip")
        .args(["-o", "-q"])
        .arg(&zip_path)
        .arg("-d")
        .arg(&extract_dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Failed to run unzip (is unzip installed?): {e}"))?;
    if !unzip_out.status.success() {
        log.line(&String::from_utf8_lossy(&unzip_out.stderr));
        return Err("Failed to extract update package.".to_string());
    }

    let content_root = find_extracted_root(&extract_dir);
    if !content_root.join("Cargo.toml").is_file() {
        return Err("Update package is missing Cargo.toml.".to_string());
    }
    verify_extracted_package_version(&content_root, remote_version)?;
    let _ = tx.send_blocking(WorkerEvent::InstallProgress(0.11));

    // 4. Sync into isolated build cache (`~/.cache/ballista/updater-src`) preserving `target/`
    let build_dir = user_cache_dir().join("ballista").join("updater-src");
    fs::create_dir_all(&build_dir)
        .map_err(|e| format!("Failed to prepare build cache directory: {e}"))?;

    let legacy_target = user_data_dir().join("ballista").join("target");
    let cache_target = build_dir.join("target");
    if !cache_target.exists() && legacy_target.is_dir() {
        log.line("[Ballista Updater] Migrating existing build cache to ~/.cache/ballista/updater-src/target...");
        if let Err(e) = fs::rename(&legacy_target, &cache_target) {
            log.line(&format!(
                "[Ballista Updater] Note: could not move legacy target cache ({e}); building fresh."
            ));
        }
    }

    log.line(&format!(
        "[Ballista Updater] Syncing extracted source into {}...",
        build_dir.display()
    ));
    sync_source_tree(&content_root, &build_dir, log)?;
    let _ = tx.send_blocking(WorkerEvent::InstallProgress(0.15));

    // 5. Use verified pre-built binary when available, otherwise compile from source
    let release_bin = build_dir.join("target/release/ballista");
    if let Some(prebuilt_src) = prebuilt_bin {
        log.line("[Ballista Updater] Installing verified pre-built binary (skipping Cargo build)...");
        if let Some(parent) = release_bin.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create target/release dir: {e}"))?;
        }
        fs::copy(&prebuilt_src, &release_bin)
            .map_err(|e| format!("Failed to copy pre-built binary: {e}"))?;
        fs::set_permissions(&release_bin, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Failed to set binary permissions: {e}"))?;
    } else {
        build_release_binary(&build_dir, tx, log)?;
        if !release_bin.is_file() {
            return Err("Build finished but release binary was not found.".to_string());
        }
    }
    let _ = tx.send_blocking(WorkerEvent::InstallProgress(0.88));

    // 6. Atomically install binary, bridge, icons, desktop entry, and metadata
    let installed_bin = install_user_artifacts(&build_dir, &release_bin, remote_version, tx, log)?;
    let _ = tx.send_blocking(WorkerEvent::InstallProgress(1.0));

    Ok(installed_bin)
}

fn probe_content_length(url: &str) -> Option<u64> {
    let out = Command::new("curl")
        .args([
            "-sSLI",
            "--max-time",
            "12",
            "-H",
            "User-Agent: Ballista-Updater",
            "-H",
            "Cache-Control: no-cache",
            url,
        ])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let headers = String::from_utf8_lossy(&out.stdout);
    let mut length = None;
    for line in headers.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(val) = lower.strip_prefix("content-length:") {
            if let Ok(n) = val.trim().parse::<u64>() {
                if n > 0 {
                    length = Some(n);
                }
            }
        }
    }
    length
}

fn download_with_progress(
    url: &str,
    dest: &Path,
    expected_bytes: Option<u64>,
    tx: &async_channel::Sender<WorkerEvent>,
    log: &mut UpdaterLogger,
) -> Result<(), String> {
    let mut child = Command::new("curl")
        .args([
            "-sSL",
            "--fail",
            "--max-time",
            "300",
            "-H",
            "User-Agent: Ballista-Updater",
            "-H",
            "Cache-Control: no-cache",
            "-o",
        ])
        .arg(dest)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to start curl: {e}"))?;

    let stderr_handle = child.stderr.take().map(|err| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let mut reader = BufReader::new(err);
            let _ = std::io::Read::read_to_string(&mut reader, &mut buf);
            buf
        })
    });

    let mut fallback_progress = 0.08f64;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stderr_text = stderr_handle
                    .and_then(|h| h.join().ok())
                    .unwrap_or_default();
                if !stderr_text.trim().is_empty() {
                    log.line(stderr_text.trim());
                }
                if !status.success() {
                    return Err("Failed to download update package from GitHub.".to_string());
                }
                return Ok(());
            }
            Ok(None) => {
                let pct = if let Some(total) = expected_bytes.filter(|&t| t > 0) {
                    let cur = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
                    0.04 + 0.84 * (cur as f64 / total as f64).min(1.0)
                } else {
                    fallback_progress += (0.86 - fallback_progress) * 0.04;
                    fallback_progress
                };
                let _ = tx.send_blocking(WorkerEvent::DownloadProgress(pct));
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("Download interrupted: {e}"));
            }
        }
    }
}

fn find_extracted_root(extract_dir: &Path) -> PathBuf {
    if let Ok(mut entries) = fs::read_dir(extract_dir) {
        if let Some(Ok(first)) = entries.next() {
            if entries.next().is_none() && first.path().is_dir() {
                return first.path();
            }
        }
    }
    extract_dir.to_path_buf()
}

fn sync_source_tree(src: &Path, dest: &Path, log: &mut UpdaterLogger) -> Result<(), String> {
    let rsync_attempt = Command::new("rsync")
        .args(["-a", "--delete", "--exclude=target", "--exclude=.git"])
        .arg(format!("{}/", src.display()))
        .arg(format!("{}/", dest.display()))
        .stdin(Stdio::null())
        .output();

    if let Ok(out) = rsync_attempt {
        if out.status.success() {
            return Ok(());
        }
        log.line(&format!(
            "[Ballista Updater] rsync exited with {}; falling back to native copy.",
            out.status
        ));
    }

    // Pure-Rust fallback if rsync is unavailable
    if let Ok(entries) = fs::read_dir(dest) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name == "target" || name == ".git" {
                continue;
            }
            let p = entry.path();
            if p.is_dir() {
                let _ = fs::remove_dir_all(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }
    copy_dir_recursive(src, dest, &["target", ".git"])
        .map_err(|e| format!("Failed to stage source files: {e}"))
}

fn copy_dir_recursive(src: &Path, dest: &Path, skip_names: &[&str]) -> std::io::Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if skip_names.iter().any(|&s| s == name_str) {
            continue;
        }
        let from = entry.path();
        let to = dest.join(&name);
        let ft = entry.file_type()?;
        if ft.is_dir() {
            copy_dir_recursive(&from, &to, skip_names)?;
        } else if ft.is_symlink() {
            let target = fs::read_link(&from)?;
            let _ = fs::remove_file(&to);
            std::os::unix::fs::symlink(target, &to)?;
        } else {
            fs::copy(&from, &to)?;
            if let Ok(meta) = fs::metadata(&from) {
                let _ = fs::set_permissions(&to, meta.permissions());
            }
        }
    }
    Ok(())
}

fn build_release_binary(
    build_dir: &Path,
    tx: &async_channel::Sender<WorkerEvent>,
    log: &mut UpdaterLogger,
) -> Result<(), String> {
    let cargo_bin = find_cargo_binary().ok_or_else(|| {
        "Rust/Cargo was not found. Install rustup to build updates.".to_string()
    })?;
    let path_env = augmented_path_env();
    let warm_cache = build_dir.join("target/release/deps").is_dir();

    log.line(&format!(
        "[Ballista Updater] Running {} build --release (warm_cache={warm_cache})...",
        cargo_bin.display()
    ));

    let mut child = Command::new(&cargo_bin)
        .args(["build", "--release", "--message-format=json-render-diagnostics"])
        .current_dir(build_dir)
        .env("PATH", &path_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to start cargo build: {e}"))?;

    // Drain stderr concurrently so the pipe can never fill and deadlock cargo
    let stderr_lines: Arc<std::sync::Mutex<Vec<String>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let stderr_thread = child.stderr.take().map(|err| {
        let lines_ref = stderr_lines.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(err);
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(mut guard) = lines_ref.lock() {
                    guard.push(line);
                }
            }
        })
    });

    let mut compiled_fresh = 0usize;
    let mut total_artifacts = 0usize;
    let estimated_total = if warm_cache { 12.0 } else { 235.0 };

    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                let reason = val.get("reason").and_then(|r| r.as_str()).unwrap_or("");
                if reason == "compiler-artifact" {
                    total_artifacts += 1;
                    let fresh = val.get("fresh").and_then(|f| f.as_bool()).unwrap_or(false);
                    if !fresh {
                        compiled_fresh += 1;
                    }
                    let count = if warm_cache {
                        compiled_fresh.max(1) as f64
                    } else {
                        total_artifacts as f64
                    };
                    let pct = 0.16 + 0.68 * (count / estimated_total).min(0.98);
                    let _ = tx.send_blocking(WorkerEvent::InstallProgress(pct));
                } else if reason == "build-finished" {
                    let _ = tx.send_blocking(WorkerEvent::InstallProgress(0.86));
                }
            }
        }
    }

    let status = child
        .wait()
        .map_err(|e| format!("Failed waiting for cargo build: {e}"))?;
    if let Some(handle) = stderr_thread {
        let _ = handle.join();
    }

    if let Ok(lines) = stderr_lines.lock() {
        for line in lines.iter() {
            log.line(line);
        }
    }

    if !status.success() {
        return Err("Build failed — click View Log for compiler details.".to_string());
    }
    log.line(&format!(
        "[Ballista Updater] Cargo release build succeeded (artifacts={total_artifacts}, compiled={compiled_fresh})."
    ));
    Ok(())
}

fn install_user_artifacts(
    build_dir: &Path,
    built_bin: &Path,
    remote_version: &str,
    tx: &async_channel::Sender<WorkerEvent>,
    log: &mut UpdaterLogger,
) -> Result<PathBuf, String> {
    let home = home_dir();
    let bin_dir = home.join(".local/bin");
    let data_home = user_data_dir();
    let data_dir = data_home.join("ballista");
    let apps_dir = data_home.join("applications");
    let icons_hicolor = data_home.join("icons/hicolor");
    let icons_apps = icons_hicolor.join("scalable/apps");
    let pid = std::process::id();

    fs::create_dir_all(&bin_dir).map_err(|e| format!("Failed to create ~/.local/bin: {e}"))?;
    fs::create_dir_all(&data_dir)
        .map_err(|e| format!("Failed to create ~/.local/share/ballista: {e}"))?;
    fs::create_dir_all(&apps_dir)
        .map_err(|e| format!("Failed to create applications directory: {e}"))?;
    fs::create_dir_all(&icons_apps)
        .map_err(|e| format!("Failed to create icons directory: {e}"))?;

    // 1. Atomically replace ~/.local/bin/ballista (safe on Linux while current process runs)
    let dest_bin = bin_dir.join("ballista");
    let staged_bin = bin_dir.join(format!(".ballista.new.{pid}"));
    log.line(&format!(
        "[Ballista Updater] Installing binary -> {}",
        dest_bin.display()
    ));
    fs::copy(built_bin, &staged_bin).map_err(|e| format!("Failed to stage new binary: {e}"))?;
    fs::set_permissions(&staged_bin, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("Failed to set binary permissions: {e}"))?;
    fs::rename(&staged_bin, &dest_bin).map_err(|e| {
        let _ = fs::remove_file(&staged_bin);
        format!("Failed to install binary to {}: {e}", dest_bin.display())
    })?;
    let _ = tx.send_blocking(WorkerEvent::InstallProgress(0.91));

    // 2. Metadata files (version, repo, updater.sh)
    for (name, mode) in [("repo", 0o644u32), ("version", 0o644u32), ("updater.sh", 0o755u32)] {
        let src_file = build_dir.join(name);
        if src_file.is_file() {
            let dst_file = data_dir.join(name);
            let tmp_file = data_dir.join(format!(".{name}.new.{pid}"));
            if fs::copy(&src_file, &tmp_file).is_ok() {
                let _ = fs::set_permissions(&tmp_file, fs::Permissions::from_mode(mode));
                let _ = fs::rename(&tmp_file, &dst_file);
            }
        }
    }
    // Guarantee `version` reflects the newly installed remote version
    let _ = fs::write(data_dir.join("version"), format!("{remote_version}\n"));

    // 3. Atomically swap standalone StreamController Python bridge
    let src_bridge = build_dir.join("bridge");
    if src_bridge.is_dir() {
        log.line("[Ballista Updater] Updating StreamController compatibility bridge...");
        let dst_bridge = data_dir.join("bridge");
        let new_bridge = data_dir.join(format!(".bridge.new.{pid}"));
        let old_bridge = data_dir.join(format!(".bridge.old.{pid}"));
        let _ = fs::remove_dir_all(&new_bridge);
        let _ = fs::remove_dir_all(&old_bridge);
        copy_dir_recursive(&src_bridge, &new_bridge, &["__pycache__"])
            .map_err(|e| format!("Failed to stage Python bridge: {e}"))?;
        let runner = new_bridge.join("runner.py");
        if runner.is_file() {
            let _ = fs::set_permissions(&runner, fs::Permissions::from_mode(0o755));
        }
        let had_old = dst_bridge.exists();
        if had_old {
            fs::rename(&dst_bridge, &old_bridge)
                .map_err(|e| format!("Failed to rotate old bridge directory: {e}"))?;
        }
        if let Err(e) = fs::rename(&new_bridge, &dst_bridge) {
            if had_old {
                let _ = fs::rename(&old_bridge, &dst_bridge);
            }
            let _ = fs::remove_dir_all(&new_bridge);
            return Err(format!("Failed to activate updated bridge directory: {e}"));
        }
        let _ = fs::remove_dir_all(&old_bridge);
    }
    let _ = tx.send_blocking(WorkerEvent::InstallProgress(0.95));

    // 4. Icons & desktop launcher
    let src_icons = build_dir.join("resources/icons");
    if src_icons.is_dir() {
        let dst_icons = data_dir.join("icons");
        let _ = copy_dir_recursive(&src_icons, &dst_icons, &[]);
        for (rel, target_name) in [
            (
                format!("hicolor/scalable/apps/{APP_ID}.svg"),
                format!("{APP_ID}.svg"),
            ),
            (
                "hicolor/scalable/apps/ballista-tray-symbolic.svg".to_string(),
                "ballista-tray-symbolic.svg".to_string(),
            ),
            (
                "store-badge-symbolic.svg".to_string(),
                "store-badge-symbolic.svg".to_string(),
            ),
            (
                "hicolor/scalable/apps/media-grid-2x2-symbolic.svg".to_string(),
                "media-grid-2x2-symbolic.svg".to_string(),
            ),
            (
                "hicolor/scalable/apps/media-grid-3x3-symbolic.svg".to_string(),
                "media-grid-3x3-symbolic.svg".to_string(),
            ),
            (
                "hicolor/scalable/apps/ballista-soundboard-symbolic.svg".to_string(),
                "ballista-soundboard-symbolic.svg".to_string(),
            ),
        ] {
            let from = src_icons.join(&rel);
            if from.is_file() {
                let _ = fs::copy(&from, icons_apps.join(&target_name));
            }
        }
    }

    let src_desktop = build_dir.join(format!("resources/{APP_ID}.desktop"));
    if src_desktop.is_file() {
        if let Ok(content) = fs::read_to_string(&src_desktop) {
            let updated: String = content
                .lines()
                .map(|line| {
                    if line == "Exec=ballista" {
                        format!("Exec={}", dest_bin.display())
                    } else {
                        line.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            let _ = fs::write(apps_dir.join(format!("{APP_ID}.desktop")), updated);
        }
    }

    // Best-effort icon & desktop cache refreshes (non-fatal)
    let _ = Command::new("gtk-update-icon-cache")
        .args(["-f", "-t"])
        .arg(&icons_hicolor)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("update-desktop-database")
        .arg(&apps_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = tx.send_blocking(WorkerEvent::InstallProgress(0.98));

    Ok(dest_bin)
}

// =============================================================================
// Detached Restart Handoff (Safe for both Direct Launch & systemd ballista.service)
// =============================================================================

fn is_systemd_user_service_active() -> bool {
    Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", "ballista.service"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Spawns a completely detached handoff helper outside Ballista's cgroup that:
/// 1. Waits until the current Ballista PID exits (releasing D-Bus & USB HID handles),
/// 2. If `ballista.service` was active, restarts it so the user service loads the new binary,
///    waits for the D-Bus service name to appear, and launches `ballista` to present the GUI window,
/// 3. Otherwise directly `exec`s the newly installed binary.
fn spawn_detached_restart_handoff(new_bin: &Path) {
    let pid_str = std::process::id().to_string();
    let bin_str = new_bin.to_string_lossy().to_string();
    let via_systemd = is_systemd_user_service_active();

    let script = if via_systemd {
        r#"i=0
while kill -0 "$1" 2>/dev/null && [ "$i" -lt 120 ]; do
    sleep 0.05
    i=$((i + 1))
done
systemctl --user restart ballista.service 2>/dev/null || systemctl --user start ballista.service 2>/dev/null || true
j=0
while [ "$j" -lt 60 ]; do
    if busctl --user status io.github.oparada1988.Ballista >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
    j=$((j + 1))
done
exec "$2"
"#
    } else {
        r#"i=0
while kill -0 "$1" 2>/dev/null && [ "$i" -lt 120 ]; do
    sleep 0.05
    i=$((i + 1))
done
exec "$2"
"#
    };

    // Prefer `systemd-run --user --no-block --collect` so the helper lives in its own
    // transient systemd scope and is NEVER killed when `ballista.service` stops/restarts.
    let mut sd_cmd = Command::new("systemd-run");
    sd_cmd.args(["--user", "--no-block", "--collect", "--quiet"]);
    for var in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_CURRENT_DESKTOP",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "HOME",
        "PATH",
    ] {
        if let Ok(val) = std::env::var(var) {
            sd_cmd.arg(format!("--setenv={var}={val}"));
        }
    }
    sd_cmd
        .args(["--", "sh", "-c", script, "ballista-restart", &pid_str, &bin_str])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if let Ok(status) = sd_cmd.status() {
        if status.success() {
            tracing::info!(
                "Scheduled detached Ballista restart via systemd-run (systemd_service={via_systemd})"
            );
            return;
        }
    }

    // Fallback for non-systemd environments
    let _ = Command::new("setsid")
        .args(["sh", "-c", script, "ballista-restart", &pid_str, &bin_str])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    tracing::info!("Scheduled detached Ballista restart via setsid fallback");
}

#[cfg(test)]
mod tests {
    use super::{
        changelog_web_url, dist_artifact_url, dist_version_url, is_ldd_output_compatible,
        is_newer_version, verify_extracted_package_version, versions_equal,
    };

    #[test]
    fn semver_update_check_only_prompts_when_remote_is_strictly_newer() {
        assert!(is_newer_version("0.1.5", "0.1.4"));
        assert!(is_newer_version("0.2.0", "0.1.9"));
        assert!(is_newer_version("1.0.0", "0.9.9"));
        assert!(is_newer_version("v0.1.5", "0.1.4"));

        // Equal or older remote versions must NEVER prompt a downgrade
        assert!(!is_newer_version("0.1.4", "0.1.4"));
        assert!(!is_newer_version("0.1.3", "0.1.4"));
        assert!(!is_newer_version("0.0.9", "0.1.4"));
        assert!(!is_newer_version("", "0.1.4"));
        assert!(!is_newer_version("not-a-version", "0.1.4"));
    }

    #[test]
    fn dist_urls_target_dist_branch_and_cache_bust_artifacts_without_breaking_sha_suffix() {
        assert_eq!(
            dist_version_url("oparada1988/Ballista"),
            "https://raw.githubusercontent.com/oparada1988/Ballista/refs/heads/dist/version"
        );
        assert_eq!(
            dist_artifact_url("oparada1988/Ballista", "ballista-x86_64-gnu.tar.gz", "0.5.1"),
            "https://raw.githubusercontent.com/oparada1988/Ballista/refs/heads/dist/ballista-x86_64-gnu.tar.gz?v=0.5.1"
        );
        assert_eq!(
            dist_artifact_url("oparada1988/Ballista", "ballista-x86_64-gnu.tar.gz.sha256", "0.5.1"),
            "https://raw.githubusercontent.com/oparada1988/Ballista/refs/heads/dist/ballista-x86_64-gnu.tar.gz.sha256?v=0.5.1"
        );
        assert_eq!(
            dist_artifact_url("oparada1988/Ballista", "source.zip", ""),
            "https://raw.githubusercontent.com/oparada1988/Ballista/refs/heads/dist/source.zip"
        );
    }

    #[test]
    fn verify_extracted_package_version_accepts_match_and_rejects_stale_or_missing() {
        assert!(versions_equal("0.5.1", "v0.5.1"));
        assert!(!versions_equal("0.5.0", "0.5.1"));

        let tmp = std::env::temp_dir().join(format!(
            "ballista-updater-ver-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        // Missing version file fails
        assert!(verify_extracted_package_version(&tmp, "0.5.1").is_err());

        // Stale package version fails
        std::fs::write(tmp.join("version"), "0.5.0\n").unwrap();
        let err = verify_extracted_package_version(&tmp, "0.5.1").unwrap_err();
        assert!(err.contains("expected 0.5.1, got 0.5.0"));

        // Exact matching version passes
        std::fs::write(tmp.join("version"), "0.5.1\n").unwrap();
        assert!(verify_extracted_package_version(&tmp, "0.5.1").is_ok());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ldd_compatibility_rejects_missing_libs_glibc_and_undefined_symbols() {
        assert!(is_ldd_output_compatible(
            true,
            "\tlibgtk-4.so.1 => /usr/lib/x86_64-linux-gnu/libgtk-4.so.1 (0x0)\n\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x0)\n",
            ""
        ));
        assert!(!is_ldd_output_compatible(
            true,
            "\tlibadwaita-1.so.0 => not found\n",
            ""
        ));
        assert!(!is_ldd_output_compatible(
            true,
            "",
            "./ballista: /lib/x86_64-linux-gnu/libc.so.6: version `GLIBC_2.39' not found (required by ./ballista)\n"
        ));
        assert!(!is_ldd_output_compatible(
            true,
            "",
            "undefined symbol: adw_dialog_present\t(./ballista)\n"
        ));
        assert!(!is_ldd_output_compatible(false, "", ""));
    }

    #[test]
    fn changelog_url_points_to_github_blob() {
        assert_eq!(
            changelog_web_url("oparada1988/Ballista"),
            "https://github.com/oparada1988/Ballista/blob/main/changelogs.md"
        );
    }
}
