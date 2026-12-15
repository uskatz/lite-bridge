use super::{InputCommand, InputEvent};
use crate::core::capture::{CaptureConfig, RawInput, Session};
use crate::core::keys::vk;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

/// No input capture off Windows: control reports that the hooks could not start.
/// With LITEBRIDGE_REPLAY set, the toggle "fires" two seconds after start and a scripted burst
/// of keyboard and mouse input runs through a real `Session`, so the control path can be driven
/// against a hub from any machine.
pub struct Input {
    events: UnboundedSender<InputEvent>,
}

impl Input {
    pub fn start(events: UnboundedSender<InputEvent>) -> Input {
        Input { events }
    }

    pub fn send(&self, command: InputCommand) {
        let replay = std::env::var_os("LITEBRIDGE_REPLAY").is_some();
        let event = match command {
            InputCommand::BeginCapture(config) if replay => {
                replay_script(config, self.events.clone());
                InputEvent::CaptureStarted(true)
            }
            InputCommand::SetHotkey(_) if replay => {
                let events = self.events.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(2));
                    let _ = events.send(InputEvent::Hotkey);
                });
                InputEvent::HotkeyRegistered(Ok(()))
            }
            InputCommand::BeginCapture(_) => InputEvent::CaptureStarted(false),
            InputCommand::SetHotkey(_) => {
                InputEvent::HotkeyRegistered(Err("Windows only".into()))
            }
            InputCommand::Record { .. } => InputEvent::Recorded(None),
            InputCommand::EndCapture | InputCommand::CancelRecord => return,
        };
        let _ = self.events.send(event);
    }
}

pub fn seal(data: &[u8]) -> Option<Vec<u8>> {
    Some(data.to_vec())
}

pub fn unseal(data: &[u8]) -> Option<Vec<u8>> {
    Some(data.to_vec())
}

pub fn autostart_enabled() -> bool {
    false
}

pub fn set_autostart(_on: bool) -> Result<(), String> {
    Err("Windows only".into())
}

pub fn clipboard_sequence() -> Option<u32> {
    None
}

pub fn clipboard_is_private() -> bool {
    false
}

pub fn open(target: &str) {
    let _ = std::process::Command::new("open").arg(target).spawn();
}

pub fn claim_single_instance() -> bool {
    true
}

pub fn fatal(message: &str) {
    eprintln!("{message}");
}

pub fn notice(message: &str) {
    println!("{message}");
}

fn replay_script(config: CaptureConfig, events: UnboundedSender<InputEvent>) {
    let key = |code: u16, scan: u16, down: bool| RawInput::Key {
        vk: code,
        scan,
        extended: false,
        down,
    };
    let button = |down: bool| RawInput::Button { button: 1, down };
    std::thread::spawn(move || {
        let mut session = Session::new(config, []);
        let mut script = vec![(0, RawInput::Move { dx: 5, dy: 0 })];
        script.extend((0..20).map(|_| (2, RawInput::Move { dx: 3, dy: 1 })));
        script.extend([
            (50, button(true)),
            (30, button(false)),
            (30, key(0x41, 0x1E, true)),
            (30, key(0x41, 0x1E, false)),
            (30, key(vk::LWIN, 0x5B, true)),
            (30, key(0x48, 0x23, true)),
            (30, key(0x48, 0x23, false)),
            (30, key(vk::LWIN, 0x5B, false)),
            (1500, key(vk::LCONTROL, 0x1D, true)),
            (30, key(vk::LMENU, 0x38, true)),
            (30, key(0x50, 0x19, true)),
            (30, key(0x50, 0x19, false)),
        ]);
        for (wait, input) in script {
            std::thread::sleep(Duration::from_millis(wait));
            let (swallow, out) = session.handle(input);
            log::info!("replay {input:?} swallow={swallow} -> {out:?}");
            for emit in out {
                let _ = events.send(InputEvent::Emit(emit));
            }
        }
    });
}
