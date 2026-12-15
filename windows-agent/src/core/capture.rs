//! What this PC's keyboard and mouse do while they drive a phone. The Windows hooks feed raw
//! events in and swallow whatever this says to; the bridge sends what comes out.

use super::keys::{self, Mods, PhoneAction, Shortcut, hid_usage, modifier_of, vk};
use super::packets;
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawInput {
    Key {
        vk: u16,
        scan: u16,
        extended: bool,
        down: bool,
    },
    /// Relative pointer movement in pixels.
    Move { dx: i32, dy: i32 },
    /// 1 left, 2 right, 3 middle, anything else ignored.
    Button { button: u8, down: bool },
    /// Wheel rotation in Windows units (120 per notch); positive is up or right.
    Wheel { vertical: i32, horizontal: i32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Emit {
    Packet(Vec<u8>),
    Move {
        dx: i32,
        dy: i32,
    },
    Action(PhoneAction),
    /// The user asked to hand control back.
    End,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CaptureConfig {
    pub toggle: Shortcut,
    pub language_key: u16,
    pub phone_shortcuts: BTreeMap<PhoneAction, Shortcut>,
}

pub struct Session {
    config: CaptureConfig,
    mods: Mods,
    held_keys: HashSet<u16>,
    held_buttons: HashSet<u8>,
    /// Keys whose press became a phone action; only their release is swallowed too.
    action_keys: HashSet<u16>,
    /// Keys already down when capture began (the toggle chord). Windows saw them go down, so it
    /// must also see them come up, or it is left with a stuck Ctrl or Alt.
    passthrough: HashSet<u16>,
    wheel: (i32, i32),
    /// Control was handed back while keys were still held. Windows never saw them go down, so
    /// their repeats and releases stay swallowed until they come up; everything else passes.
    ended: bool,
}

impl Session {
    pub fn new(config: CaptureConfig, already_down: impl IntoIterator<Item = u16>) -> Session {
        Session {
            config,
            mods: Mods::default(),
            held_keys: HashSet::new(),
            held_buttons: HashSet::new(),
            action_keys: HashSet::new(),
            passthrough: already_down.into_iter().collect(),
            wheel: (0, 0),
            ended: false,
        }
    }

    /// Stop driving the phone. The keyboard hook may come out once `drained` says no key is held;
    /// the mouse goes back right away.
    pub fn end(&mut self) {
        self.ended = true;
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }

    pub fn drained(&self) -> bool {
        self.ended && self.held_keys.is_empty()
    }

    fn drain(&mut self, input: RawInput) -> bool {
        match input {
            RawInput::Key { vk: code, down, .. } if self.held_keys.contains(&code) => {
                if !down {
                    self.held_keys.remove(&code);
                }
                true
            }
            RawInput::Button {
                button,
                down: false,
            } => self.held_buttons.remove(&button),
            _ => false,
        }
    }

    /// Returns whether to swallow the event, and what to send.
    pub fn handle(&mut self, input: RawInput) -> (bool, Vec<Emit>) {
        if self.ended {
            return (self.drain(input), vec![]);
        }
        let mut out = Vec::new();
        let swallow = match input {
            RawInput::Key {
                vk: code,
                scan,
                extended,
                down,
            } => self.key(code, scan, extended, down, &mut out),
            RawInput::Move { dx, dy } => {
                if dx != 0 || dy != 0 {
                    out.push(Emit::Move { dx, dy });
                }
                true
            }
            RawInput::Button { button, down } => {
                if down {
                    self.held_buttons.insert(button);
                } else {
                    self.held_buttons.remove(&button);
                }
                // Left and right together hand control back, as in KDE Connect.
                if self.held_buttons.contains(&1) && self.held_buttons.contains(&2) {
                    self.ended = true;
                    out.push(Emit::End);
                } else if (1..=3).contains(&button) {
                    out.push(Emit::Packet(packets::mouse_button(button, down)));
                }
                true
            }
            RawInput::Wheel {
                vertical,
                horizontal,
            } => {
                self.wheel.0 += horizontal;
                self.wheel.1 += vertical;
                let steps = (self.wheel.0 / 120, self.wheel.1 / 120);
                if steps != (0, 0) {
                    self.wheel.0 -= steps.0 * 120;
                    self.wheel.1 -= steps.1 * 120;
                    out.push(Emit::Packet(packets::scroll(steps.0, steps.1)));
                }
                true
            }
        };
        (swallow, out)
    }

    fn key(
        &mut self,
        code: u16,
        scan: u16,
        extended: bool,
        down: bool,
        out: &mut Vec<Emit>,
    ) -> bool {
        // Windows saw these go down before capture began: their repeats and release are its own.
        if self.passthrough.contains(&code) {
            if !down {
                self.passthrough.remove(&code);
            }
            return false;
        }
        // Some language keys send only a press. Never treat it as a repeat.
        if code == vk::HANGUL {
            if down {
                self.switch_language(out);
            }
            return true;
        }
        let repeated = down && !self.held_keys.insert(code);
        if !down {
            self.held_keys.remove(&code);
        }

        if code == self.config.language_key {
            if down && !repeated {
                self.switch_language(out);
            }
            return true;
        }
        if let Some(modifier) = modifier_of(code) {
            if !repeated {
                self.mods.set(modifier, down);
                out.push(Emit::Packet(packets::key(0, self.mods.hid(false), false)));
            }
            return true;
        }

        if down && self.config.toggle.matches(code, self.mods) {
            self.ended = true;
            out.push(Emit::End);
            return true;
        }
        if !down && self.action_keys.remove(&code) {
            return true;
        }
        if down {
            let action = self
                .config
                .phone_shortcuts
                .iter()
                .find(|(_, s)| s.matches(code, self.mods))
                .map(|(a, _)| *a);
            if let Some(action) = action {
                self.action_keys.insert(code);
                if !repeated || action.repeats() {
                    out.push(Emit::Action(action));
                }
                return true;
            }
        }
        // The phone repeats a held key itself.
        if repeated {
            return true;
        }
        // Win+Space is Windows' own language switch; on the phone it switches too.
        let win_space = code == vk::SPACE && self.mods.win && !self.mods.ctrl && !self.mods.alt;
        if win_space {
            if down {
                self.switch_language(out);
            }
            return true;
        }
        if let Some(usage) = hid_usage(code, scan, extended) {
            out.push(Emit::Packet(packets::key(usage, self.mods.hid(true), down)));
        }
        true
    }

    /// The Korean/English key, selected language key and Win+Space switch the phone keyboard language,
    /// which Samsung Keyboard binds to Shift+Space.
    fn switch_language(&self, out: &mut Vec<Emit>) {
        out.push(Emit::Packet(packets::key(
            keys::HID_SPACE,
            keys::HID_LEFT_SHIFT,
            true,
        )));
        out.push(Emit::Packet(packets::key(
            keys::HID_SPACE,
            keys::HID_LEFT_SHIFT,
            false,
        )));
        out.push(Emit::Packet(packets::key(0, self.mods.hid(false), false)));
    }
}

/// Sums mouse movement so at most one move goes out every 8 ms: a 1000 Hz mouse would otherwise
/// send a thousand messages a second, which a mobile network delivers in bursts. With UDP on,
/// movement goes as running totals.
#[derive(Default)]
pub struct MoveBatcher {
    pending: (i32, i32),
    total: (u32, i32, i32),
    /// The latest total went only over UDP, so the WebSocket must carry it before a click or key.
    total_only_over_udp: bool,
}

pub enum MoveOut {
    WebSocket(Vec<u8>),
    Udp(Vec<u8>),
}

impl MoveBatcher {
    pub fn add(&mut self, dx: i32, dy: i32) {
        self.pending.0 = self.pending.0.saturating_add(dx);
        self.pending.1 = self.pending.1.saturating_add(dy);
    }

    pub fn has_pending(&self) -> bool {
        self.pending != (0, 0)
    }

    /// `udp`: None sends deltas over the WebSocket; Some(ready) sends totals, over UDP once ready.
    pub fn flush(&mut self, udp: Option<bool>) -> Option<MoveOut> {
        if !self.has_pending() {
            return None;
        }
        let (dx, dy) = std::mem::take(&mut self.pending);
        let Some(ready) = udp else {
            return Some(MoveOut::WebSocket(packets::mouse_move(dx, dy)));
        };
        self.total = (
            self.total.0.wrapping_add(1),
            self.total.1.wrapping_add(dx),
            self.total.2.wrapping_add(dy),
        );
        let packet = packets::mouse_total(self.total.0, self.total.1, self.total.2);
        self.total_only_over_udp = ready;
        Some(if ready {
            MoveOut::Udp(packet)
        } else {
            MoveOut::WebSocket(packet)
        })
    }

    /// Clicks and keys go over the WebSocket; sending the latest total there first keeps them in
    /// order behind the movement. The phone ignores whichever copy of the total arrives second.
    pub fn sync_total(&mut self) -> Option<Vec<u8>> {
        std::mem::take(&mut self.total_only_over_udp)
            .then(|| packets::mouse_total(self.total.0, self.total.1, self.total.2))
    }

    /// A new route (another phone, or UDP set up) starts totals from zero.
    pub fn reset_totals(&mut self) {
        self.total = (0, 0, 0);
        self.total_only_over_udp = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session::new(
            CaptureConfig {
                toggle: Shortcut::STANDARD_TOGGLE,
                language_key: vk::CAPITAL,
                phone_shortcuts: PhoneAction::defaults(),
            },
            [vk::LCONTROL, vk::LMENU, 0x50],
        )
    }

    fn key(code: u16, scan: u16, down: bool) -> RawInput {
        RawInput::Key {
            vk: code,
            scan,
            extended: false,
            down,
        }
    }

    #[test]
    fn toggle_chord_keys_are_released_to_windows() {
        let mut s = session();
        assert_eq!(s.handle(key(0x50, 0x19, false)), (false, vec![]));
        assert_eq!(s.handle(key(vk::LCONTROL, 0x1D, false)).0, false);
        assert!(
            s.handle(key(0x41, 0x1E, true)).0,
            "later keys are swallowed"
        );
    }

    #[test]
    fn a_held_toggle_chord_never_leaks_to_either_side() {
        let mut s = session();
        assert_eq!(
            s.handle(key(0x50, 0x19, true)),
            (false, vec![]),
            "auto-repeat of the chord at start is Windows'"
        );
        s.handle(key(0x50, 0x19, false));
        s.handle(key(vk::LCONTROL, 0x1D, false));
        s.handle(key(vk::LMENU, 0x38, false));

        s.handle(key(vk::LCONTROL, 0x1D, true));
        s.handle(key(vk::LMENU, 0x38, true));
        assert_eq!(s.handle(key(0x50, 0x19, true)).1, vec![Emit::End]);
        assert!(!s.drained());
        assert_eq!(
            s.handle(key(0x50, 0x19, true)),
            (true, vec![]),
            "repeats after the end stay off the PC"
        );
        assert_eq!(
            s.handle(key(0x41, 0x1E, true)),
            (false, vec![]),
            "new keys reach the PC"
        );
        s.handle(key(0x50, 0x19, false));
        s.handle(key(vk::LCONTROL, 0x1D, false));
        assert!(!s.drained());
        assert_eq!(s.handle(key(vk::LMENU, 0x38, false)), (true, vec![]));
        assert!(s.drained());
    }

    #[test]
    fn hangul_key_switches_on_every_press() {
        let mut s = session();
        assert_eq!(s.handle(key(vk::HANGUL, 0x72, true)).1.len(), 3);
        assert_eq!(s.handle(key(vk::HANGUL, 0x72, true)).1.len(), 3);
    }

    #[test]
    fn keys_carry_modifiers_and_win_only_with_a_key() {
        let mut s = session();
        let (_, out) = s.handle(key(vk::LWIN, 0x5B, true));
        assert_eq!(out, vec![Emit::Packet(packets::key(0, 0, false))]);
        let (_, out) = s.handle(key(0x43, 0x2E, true));
        assert_eq!(out, vec![Emit::Packet(packets::key(0x06, 0x08, true))]);
        let (_, out) = s.handle(key(0x43, 0x2E, true));
        assert!(out.is_empty(), "repeats stay on the phone");
    }

    #[test]
    fn shortcuts_end_control_and_fire_actions() {
        let mut s = session();
        s.handle(key(vk::LWIN, 0x5B, true));
        assert_eq!(
            s.handle(key(vk::BACK, 0x0E, true)).1,
            vec![Emit::Action(PhoneAction::Back)]
        );
        assert_eq!(s.handle(key(vk::BACK, 0x0E, false)), (true, vec![]));
        s.handle(key(vk::LWIN, 0x5B, false));
        for (code, scan) in [(0x50, 0x19), (vk::LCONTROL, 0x1D), (vk::LMENU, 0x38)] {
            s.handle(key(code, scan, false));
        }
        s.handle(key(vk::LCONTROL, 0x1D, true));
        s.handle(key(vk::LMENU, 0x38, true));
        assert_eq!(s.handle(key(0x50, 0x19, true)).1, vec![Emit::End]);
    }

    #[test]
    fn language_key_sends_shift_space() {
        let mut s = session();
        let (_, out) = s.handle(key(vk::CAPITAL, 0x3A, true));
        assert_eq!(out[0], Emit::Packet(packets::key(0x2C, 0x02, true)));
        assert_eq!(out.len(), 3);
        assert!(s.handle(key(vk::CAPITAL, 0x3A, false)).1.is_empty());
    }

    #[test]
    fn both_buttons_end_and_wheel_counts_notches() {
        let mut s = session();
        s.handle(RawInput::Button {
            button: 1,
            down: true,
        });
        assert_eq!(
            s.handle(RawInput::Button {
                button: 2,
                down: true
            })
            .1,
            vec![Emit::End]
        );
        let mut s = session();
        assert!(
            s.handle(RawInput::Wheel {
                vertical: 60,
                horizontal: 0
            })
            .1
            .is_empty()
        );
        assert_eq!(
            s.handle(RawInput::Wheel {
                vertical: 60,
                horizontal: 0
            })
            .1,
            vec![Emit::Packet(packets::scroll(0, 1))]
        );
    }

    #[test]
    fn batcher_sends_totals_and_syncs_before_clicks() {
        let mut b = MoveBatcher::default();
        b.add(3, 4);
        b.add(1, 0);
        let Some(MoveOut::Udp(p)) = b.flush(Some(true)) else {
            panic!()
        };
        assert_eq!(p, packets::mouse_total(1, 4, 4));
        assert_eq!(b.sync_total(), Some(packets::mouse_total(1, 4, 4)));
        assert_eq!(b.sync_total(), None);
        b.add(1, 1);
        let Some(MoveOut::WebSocket(p)) = b.flush(None) else {
            panic!()
        };
        assert_eq!(p, packets::mouse_move(1, 1));
    }
}
