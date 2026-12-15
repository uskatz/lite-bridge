#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use litebridge::app::bridge::{self, Shared};
use litebridge::app::window::SettingsWindow;
use litebridge::platform;
use std::sync::{Arc, Mutex};

fn main() {
    let uninstalling = std::env::args().any(|a| a == "--uninstall");
    if !platform::claim_single_instance() {
        if uninstalling {
            platform::fatal(
                "LiteBridge is running. Choose Quit LiteBridge from the tray menu and try again.",
            );
        }
        return;
    }
    if uninstalling {
        uninstall();
        return;
    }
    litebridge::app::logging::init();
    let _ = litebridge::net::tls::provider().install_default();
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    let _guard = runtime.enter();

    let shared = Arc::new(Shared {
        model: Mutex::new(bridge::initial_model()),
        repaint: Mutex::new(None),
    });
    let tx = bridge::start(shared.clone());
    // Started at login: stay in the tray unless there is no hub yet.
    let visible =
        !std::env::args().any(|a| a == "--background") || shared.snapshot().link.is_none();

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("LiteBridge Settings")
            .with_inner_size([860.0, 600.0])
            .with_min_inner_size([760.0, 460.0])
            .with_decorations(false)
            .with_resizable(false)
            .with_visible(visible),
        ..Default::default()
    };
    let result = eframe::run_native(
        "LiteBridge",
        options,
        Box::new(move |cc| Ok(Box::new(SettingsWindow::new(cc, shared, tx)))),
    );
    if let Err(e) = result {
        log::error!("window failed: {e}");
        platform::fatal(&format!(
            "Couldn’t open LiteBridge.\n{e}\n\nLog: {}",
            litebridge::app::logging::path().display()
        ));
    }
}

/// `LiteBridge.exe --uninstall`: removes the start-at-login entry and `%APPDATA%\LiteBridge`
/// (settings, sealed hub link, log, cache). The exe itself is deleted by the user.
fn uninstall() {
    let dir = litebridge::app::prefs::data_dir();
    let mut problems = Vec::new();
    if platform::autostart_enabled()
        && let Err(e) = platform::set_autostart(false)
    {
        problems.push(format!("Login item: {e}"));
    }
    if dir.exists()
        && let Err(e) = std::fs::remove_dir_all(&dir)
    {
        problems.push(format!("{}: {e}", dir.display()));
    }
    if problems.is_empty() {
        platform::notice(&format!(
            "Removed the startup entry and {}.\nDelete the executable to finish uninstalling.\nRemove this PC from the hub’s device list too.",
            dir.display()
        ));
    } else {
        platform::fatal(&format!(
            "Couldn’t remove some items.\n{}",
            problems.join("\n")
        ));
    }
}
