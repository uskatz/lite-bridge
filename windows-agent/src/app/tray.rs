//! The notification-area icon and its menu. Lives on the main thread, whose event loop pumps the
//! icon's window messages; the settings window rebuilds the menu when the model changes.

use super::bridge::{Action, Model, Msg};
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub struct Tray {
    icon: TrayIcon,
    /// What the current menu was built from, so it is rebuilt only when that changes.
    shown: String,
}

const SETTINGS: &str = "settings";
const QUIT: &str = "quit";
const PAUSE: &str = "pause";
const END_CONTROL: &str = "end-control";
const UPDATE: &str = "update";
const DOWNLOADS: &str = "downloads";
const CONTROL_PREFIX: &str = "control:";

impl Tray {
    /// `show_settings` runs on the tray's thread when the user asks for the settings window.
    pub fn new(
        tx: UnboundedSender<Msg>,
        show_settings: impl Fn() + Send + Sync + 'static,
    ) -> Option<Tray> {
        let show_settings = std::sync::Arc::new(show_settings);
        MenuEvent::set_event_handler(Some(std::sync::Arc::new({
            let (tx, show) = (tx.clone(), show_settings.clone());
            move |event: MenuEvent| {
                let id = event.id.0.as_str();
                let action = match id {
                    SETTINGS => return show(),
                    QUIT => Action::Quit,
                    PAUSE => Action::TogglePaused,
                    END_CONTROL => Action::ToggleControl,
                    UPDATE => Action::OpenUpdatePage,
                    DOWNLOADS => Action::OpenDownloads,
                    _ => match id.strip_prefix(CONTROL_PREFIX) {
                        Some(phone) => Action::Control(phone.to_string()),
                        None => return,
                    },
                };
                let _ = tx.send(Msg::Ui(action));
            }
        })));
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_settings();
            }
        }));
        let image = image::load_from_memory(include_bytes!("../../assets/tray-64.png"))
            .ok()?
            .to_rgba8();
        let icon = Icon::from_rgba(image.to_vec(), image.width(), image.height()).ok()?;
        let icon = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip("LiteBridge")
            .with_menu_on_left_click(false)
            .build()
            .ok()?;
        Some(Tray {
            icon,
            shown: String::new(),
        })
    }

    pub fn update(&mut self, m: &Model) {
        let phones = m.phones();
        let signature = format!(
            "{:?}|{:?}|{:?}|{}|{:?}|{}",
            phones,
            m.controlling.as_ref().map(|d| &d.id),
            m.update.as_ref().map(|u| u.version.to_string()),
            m.paused,
            m.round_trips.len().min(1),
            m.status_text()
        );
        if signature == self.shown {
            return;
        }
        self.shown = signature;
        let _ = self
            .icon
            .set_tooltip(Some(format!("LiteBridge · {}", m.status_text())));
        let menu = Menu::new();
        let _ = menu.append(&MenuItem::new(m.status_text(), false, None));
        let _ = menu.append(&PredefinedMenuItem::separator());
        match &m.controlling {
            Some(phone) => {
                let _ = menu.append(&MenuItem::with_id(
                    END_CONTROL,
                    format!(
                        "Stop controlling {} ({})",
                        phone.label,
                        m.prefs.toggle_shortcut.display()
                    ),
                    true,
                    None,
                ));
            }
            None if phones.iter().any(|p| p.online) => {
                for phone in phones.iter().filter(|p| p.online) {
                    let _ = menu.append(&MenuItem::with_id(
                        format!("{CONTROL_PREFIX}{}", phone.id),
                        format!("Control {}", phone.label),
                        true,
                        None,
                    ));
                }
            }
            None => {
                let _ = menu.append(&MenuItem::new(
                    "No phone available",
                    false,
                    None,
                ));
            }
        }
        if let Some(latency) = m.latency_summary().filter(|_| m.controlling.is_none()) {
            let _ = menu.append(&MenuItem::new(latency, false, None));
        }
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&CheckMenuItem::with_id(
            PAUSE,
            if m.paused { "Resume sync" } else { "Pause sync" },
            true,
            m.paused,
            None,
        ));
        let _ = menu.append(&MenuItem::with_id(
            DOWNLOADS,
            "Open received files",
            true,
            None,
        ));
        if let Some(update) = &m.update {
            let _ = menu.append(&MenuItem::with_id(
                UPDATE,
                format!("Download LiteBridge {}…", update.version),
                true,
                None,
            ));
        }
        let _ = menu.append(&MenuItem::with_id(SETTINGS, "Settings…", true, None));
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&MenuItem::with_id(QUIT, "Quit LiteBridge", true, None));
        self.icon.set_menu(Some(Box::new(menu)));
    }
}
