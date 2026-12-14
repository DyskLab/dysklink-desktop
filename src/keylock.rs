//! Keyboard lock: turns this PC's keyboard off for a while, to clean it or with a cat or a child about. The mouse
//! keeps working. This is the part without the system: the lengths, the time left, and what each key does.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Set while the keyboard is locked, so the hooks for a shared mouse and keyboard send nothing of it to a Mac.
pub static LOCKED: AtomicBool = AtomicBool::new(false);

/// The phone's command that unlocks, listed only while locked.
pub const COMMAND_ID: &str = "keyboard:unlock";
pub const COMMAND_NAME: &str = "Unlock the keyboard";
pub const UNLOCK_LABEL: &str = "Ctrl+Alt+Shift+U";

/// Minutes and their names; 0 lasts until it's unlocked.
pub const DURATIONS: [(u32, &str); 6] =
    [(1, "1 minute"), (5, "5 minutes"), (15, "15 minutes"), (30, "30 minutes"), (60, "1 hour"), (0, "Until I unlock")];

/// A saved length, or 5 minutes when it isn't one of [DURATIONS].
pub fn valid(minutes: Option<u32>) -> u32 {
    minutes.filter(|m| DURATIONS.iter().any(|(d, _)| d == m)).unwrap_or(5)
}

pub fn remaining_text(left: Option<Duration>) -> String {
    match left {
        None => "Until you unlock it".into(),
        Some(left) => {
            let seconds = left.as_millis().div_ceil(1000);
            format!("{}:{:02} left", seconds / 60, seconds % 60)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Ctrl,
    Alt,
    Shift,
    U,
    Other,
}

/// A Windows virtual key: either side's, and the side-less ones some keyboards send.
pub fn windows_role(vk: u32) -> Role {
    match vk {
        0x10 | 0xA0 | 0xA1 => Role::Shift,
        0x11 | 0xA2 | 0xA3 => Role::Ctrl,
        0x12 | 0xA4 | 0xA5 => Role::Alt,
        0x55 => Role::U,
        _ => Role::Other,
    }
}

/// An X11 key code (the evdev code plus 8).
pub fn x11_role(code: u32) -> Role {
    match code {
        50 | 62 => Role::Shift,
        37 | 105 => Role::Ctrl,
        64 | 108 => Role::Alt,
        30 => Role::U,
        _ => Role::Other,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Pass,
    Swallow,
    Unlock,
}

/// The keys held back since the lock started. Their own presses never reach the system, so the modifiers are tracked
/// here. Keys are only looked at, never stored or sent.
#[derive(Default)]
pub struct Keys {
    down: Vec<(u32, Role)>,
}

impl Keys {
    pub fn key(&mut self, code: u32, role: Role, down: bool) -> Verdict {
        let at = self.down.iter().position(|(c, _)| *c == code);
        if !down {
            // A key pressed before the lock must still be released, or it would stay down.
            return match at {
                Some(at) => {
                    self.down.remove(at);
                    Verdict::Swallow
                }
                None => Verdict::Pass,
            };
        }
        if at.is_none() {
            self.down.push((code, role));
        }
        let held = |wanted| self.down.iter().any(|(_, r)| *r == wanted);
        if role == Role::U && held(Role::Ctrl) && held(Role::Alt) && held(Role::Shift) {
            Verdict::Unlock
        } else {
            Verdict::Swallow
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(keys: &mut Keys, vk: u32) -> Verdict {
        keys.key(vk, windows_role(vk), true)
    }

    fn release(keys: &mut Keys, vk: u32) -> Verdict {
        keys.key(vk, windows_role(vk), false)
    }

    #[test]
    fn keys_are_held_back_and_earlier_releases_pass() {
        let mut keys = Keys::default();
        assert_eq!(release(&mut keys, 0x0D), Verdict::Pass);
        assert_eq!(press(&mut keys, 0x41), Verdict::Swallow);
        assert_eq!(release(&mut keys, 0x41), Verdict::Swallow);
        assert_eq!(press(&mut keys, 0x5B), Verdict::Swallow);
    }

    #[test]
    fn ctrl_alt_shift_u_unlocks() {
        let mut keys = Keys::default();
        press(&mut keys, 0xA2);
        press(&mut keys, 0xA4);
        assert_eq!(press(&mut keys, 0x55), Verdict::Swallow, "Ctrl+Alt+U alone doesn't");
        release(&mut keys, 0x55);
        press(&mut keys, 0xA0);
        press(&mut keys, 0xA1);
        release(&mut keys, 0xA0);
        assert_eq!(press(&mut keys, 0x55), Verdict::Unlock, "the other Shift is still held");
        assert_eq!(release(&mut keys, 0x55), Verdict::Swallow);
        release(&mut keys, 0xA1);
        assert_eq!(press(&mut keys, 0x55), Verdict::Swallow);
        assert_eq!(x11_role(30), Role::U);
        assert_eq!(x11_role(105), Role::Ctrl);
    }

    #[test]
    fn lengths_and_time_left() {
        assert_eq!(valid(Some(0)), 0);
        assert_eq!(valid(Some(7)), 5);
        assert_eq!(valid(None), 5);
        assert_eq!(remaining_text(None), "Until you unlock it");
        assert_eq!(remaining_text(Some(Duration::from_secs(60))), "1:00 left");
        assert_eq!(remaining_text(Some(Duration::from_millis(999))), "0:01 left");
    }
}
