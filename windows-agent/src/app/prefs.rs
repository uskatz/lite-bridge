use crate::core::keys::{PhoneAction, Shortcut, vk};
use crate::net::HubLink;
use crate::platform;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// What the user can switch off in settings. Each switch covers both directions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Features {
    pub text: bool,
    pub files: bool,
    pub otp: bool,
    pub notifications: bool,
}

impl Default for Features {
    fn default() -> Self {
        Features {
            text: true,
            files: true,
            otp: true,
            notifications: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Prefs {
    pub features: Features,
    pub toggle_shortcut: Shortcut,
    /// The key that switches the phone keyboard between Korean and English while controlling it.
    pub language_key: u16,
    /// A missing action is one the user left unbound.
    pub phone_shortcuts: BTreeMap<PhoneAction, Shortcut>,
    /// The phone the user chose to control; None picks the first phone online.
    pub control_target: Option<String>,
    pub udp_input: bool,
    pub auto_update: bool,
    /// Fills in the enrollment form after leaving a hub.
    pub last_address: String,
    /// Launch at login is on by default; after the first launch the user's choice stands.
    pub autostart_configured: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            features: Features::default(),
            toggle_shortcut: Shortcut::STANDARD_TOGGLE,
            language_key: vk::HANGUL,
            phone_shortcuts: PhoneAction::defaults(),
            control_target: None,
            udp_input: true,
            auto_update: true,
            last_address: String::new(),
            autostart_configured: false,
        }
    }
}

/// `%APPDATA%\LiteBridge`. A debug build keeps its own folder so it never touches the real app's link.
pub fn data_dir() -> PathBuf {
    let name = if cfg!(debug_assertions) {
        "LiteBridge-dev"
    } else {
        "LiteBridge"
    };
    dirs::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(name)
}

impl Prefs {
    fn path() -> PathBuf {
        data_dir().join("settings.json")
    }

    pub fn load() -> Prefs {
        std::fs::read(Self::path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        write_atomically(
            &Self::path(),
            &serde_json::to_vec_pretty(self).expect("prefs serialize"),
        );
    }
}

/// The hub link holds the device token, so it is sealed to this Windows user with DPAPI.
pub fn load_link() -> Option<HubLink> {
    let sealed = std::fs::read(data_dir().join("hub-link.bin")).ok()?;
    serde_json::from_slice(&platform::unseal(&sealed)?).ok()
}

pub fn save_link(link: Option<&HubLink>) -> bool {
    let path = data_dir().join("hub-link.bin");
    match link {
        Some(link) => match platform::seal(&serde_json::to_vec(link).expect("link serialize")) {
            Some(sealed) => write_atomically(&path, &sealed),
            None => false,
        },
        None => {
            std::fs::remove_file(path).map_or_else(|e| e.kind() == std::io::ErrorKind::NotFound, |_| true)
        }
    }
}

fn write_atomically(path: &std::path::Path, bytes: &[u8]) -> bool {
    let result = (|| {
        std::fs::create_dir_all(path.parent().expect("data dir"))?;
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, bytes)?;
        std::fs::rename(&temp, path)
    })();
    if let Err(e) = &result {
        log::error!("writing {}: {e}", path.display());
    }
    result.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_defaults() {
        let prefs: Prefs =
            serde_json::from_str(r#"{"features":{"otp":false},"udpInput":false}"#).unwrap();
        assert!(!prefs.features.otp && prefs.features.text);
        assert!(!prefs.udp_input);
        assert_eq!(prefs.toggle_shortcut, Shortcut::STANDARD_TOGGLE);
        let round: Prefs =
            serde_json::from_str(&serde_json::to_string(&Prefs::default()).unwrap()).unwrap();
        assert_eq!(round, Prefs::default());
    }
}
