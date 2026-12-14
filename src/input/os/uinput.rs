//! Wayland without the Remote Desktop portal (Sway, Hyprland, and other wlroots desktops): a virtual mouse and keyboard
//! made through /dev/uinput, like the 1.x app did. The kernel makes the device, so every desktop reads it. It needs
//! write access to /dev/uinput, which a udev rule and the `input` group give; [UDEV_RULE] is what the hint shows.

use crate::input::{Injector, Key};
use anyhow::{anyhow, bail, Result};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::Duration;

const UI_SET_EVBIT: u64 = 0x4004_5564;
const UI_SET_KEYBIT: u64 = 0x4004_5565;
const UI_SET_RELBIT: u64 = 0x4004_5566;
const UI_DEV_CREATE: u64 = 0x5501;
const UI_DEV_DESTROY: u64 = 0x5502;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_WHEEL: u16 = 8;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_SPACE: u16 = 57;

/// The text the hint and the route show when /dev/uinput can't be used. Contains "/dev/uinput" for the hint to pick up.
pub fn problem(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => {
            "This Wayland desktop has no Remote Desktop portal and the kernel offers no /dev/uinput (load it with `sudo modprobe uinput`).".into()
        }
        std::io::ErrorKind::PermissionDenied => {
            "This Wayland desktop has no Remote Desktop portal, and DyskLink may not write to /dev/uinput yet. Run the command, then log out and in.".into()
        }
        _ => format!("This Wayland desktop has no Remote Desktop portal, and /dev/uinput failed: {error}."),
    }
}

fn open_device() -> std::io::Result<File> {
    OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open("/dev/uinput")
}

pub struct Uinput {
    file: File,
}

impl Uinput {
    pub fn create() -> Result<Uinput> {
        let file = open_device().map_err(|e| anyhow!("{}", problem(&e)))?;
        let fd = file.as_raw_fd();
        let ioctl = |request: u64, value: libc::c_int| -> Result<()> {
            // SAFETY: plain integer ioctls on a file we own.
            let result = unsafe { libc::ioctl(fd, request as _, value) };
            if result < 0 {
                bail!("uinput ioctl failed: {}", std::io::Error::last_os_error());
            }
            Ok(())
        };
        ioctl(UI_SET_EVBIT, EV_KEY as i32)?;
        ioctl(UI_SET_EVBIT, EV_REL as i32)?;
        ioctl(UI_SET_EVBIT, EV_SYN as i32)?;
        for code in 1..=255 {
            ioctl(UI_SET_KEYBIT, code)?;
        }
        for code in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA] {
            ioctl(UI_SET_KEYBIT, code as i32)?;
        }
        for code in [REL_X, REL_Y, REL_WHEEL] {
            ioctl(UI_SET_RELBIT, code as i32)?;
        }
        // struct uinput_user_dev: name[80], input_id (4 x u16), ff_effects_max, then four arrays of 64 absolute axes.
        let mut device = vec![0u8; 80 + 8 + 4 + 4 * 64 * 4];
        let name = b"DyskLink virtual input";
        device[..name.len()].copy_from_slice(name);
        device[80..82].copy_from_slice(&0x03u16.to_ne_bytes()); // BUS_USB
        device[82..84].copy_from_slice(&0x1209u16.to_ne_bytes());
        device[84..86].copy_from_slice(&0x0001u16.to_ne_bytes());
        device[86..88].copy_from_slice(&1u16.to_ne_bytes());
        (&file).write_all(&device)?;
        // SAFETY: the create ioctl takes no argument.
        if unsafe { libc::ioctl(fd, UI_DEV_CREATE as _) } < 0 {
            bail!("uinput create failed: {}", std::io::Error::last_os_error());
        }
        // The desktop needs a moment to notice the new device before the first event.
        std::thread::sleep(Duration::from_millis(250));
        Ok(Uinput { file })
    }

    fn event(&mut self, kind: u16, code: u16, value: i32) -> Result<()> {
        // struct input_event: timeval (2 x i64 on 64-bit, zero lets the kernel stamp it), type, code, value.
        let mut bytes = [0u8; 24];
        bytes[16..18].copy_from_slice(&kind.to_ne_bytes());
        bytes[18..20].copy_from_slice(&code.to_ne_bytes());
        bytes[20..24].copy_from_slice(&value.to_ne_bytes());
        (&self.file).write_all(&bytes)?;
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        self.event(EV_SYN, 0, 0)
    }

    fn tap(&mut self, code: u16) -> Result<()> {
        self.event(EV_KEY, code, 1)?;
        self.sync()?;
        self.event(EV_KEY, code, 0)?;
        self.sync()
    }
}

impl Drop for Uinput {
    fn drop(&mut self) {
        // SAFETY: the destroy ioctl takes no argument.
        unsafe { libc::ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY as _) };
    }
}

/// The key and whether Shift is held for a character on a US layout.
fn char_key(c: char) -> Option<(u16, bool)> {
    const SHIFTED: &str = "!@#$%^&*()_+{}|:\"<>?~";
    const BASE: &str = r"1234567890-=[]\;',./`";
    if c == ' ' {
        return Some((KEY_SPACE, false));
    }
    if c.is_ascii_uppercase() {
        return Some((Key::Char(c.to_ascii_lowercase()).evdev(), true));
    }
    if let Some(i) = SHIFTED.chars().position(|s| s == c) {
        let base = BASE.chars().nth(i)?;
        return Some((Key::Char(base).evdev(), true));
    }
    if c.is_ascii_lowercase() || BASE.contains(c) {
        return Some((Key::Char(c).evdev(), false));
    }
    None
}

impl Injector for Uinput {
    fn move_by(&mut self, dx: i32, dy: i32) -> Result<()> {
        if dx != 0 {
            self.event(EV_REL, REL_X, dx)?;
        }
        if dy != 0 {
            self.event(EV_REL, REL_Y, dy)?;
        }
        self.sync()
    }

    fn button(&mut self, right: bool, down: bool) -> Result<()> {
        self.event(EV_KEY, if right { BTN_RIGHT } else { BTN_LEFT }, down as i32)?;
        self.sync()
    }

    fn mouse_button(&mut self, number: i32, down: bool) -> Result<()> {
        let code = match number {
            0 => BTN_LEFT,
            1 => BTN_RIGHT,
            2 => BTN_MIDDLE,
            3 => BTN_SIDE,
            4 => BTN_EXTRA,
            _ => bail!("No mouse button {number} here"),
        };
        self.event(EV_KEY, code, down as i32)?;
        self.sync()
    }

    fn wheel(&mut self, notches: i32) -> Result<()> {
        // Positive here scrolls down; the kernel's wheel is positive up.
        self.event(EV_REL, REL_WHEEL, -notches.clamp(-50, 50))?;
        self.sync()
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        let code = key.evdev();
        if code == 0 {
            return Ok(());
        }
        self.event(EV_KEY, code, down as i32)?;
        self.sync()
    }

    fn text(&mut self, text: &str) -> Result<()> {
        for c in text.chars() {
            let Some((code, shift)) = char_key(c) else {
                log::warn!("UINPUT_SKIPPED_CHAR {c:?}: only US-layout characters are typed here");
                continue;
            };
            if shift {
                self.event(EV_KEY, KEY_LEFTSHIFT, 1)?;
                self.sync()?;
            }
            self.tap(code)?;
            if shift {
                self.event(EV_KEY, KEY_LEFTSHIFT, 0)?;
                self.sync()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_map_to_us_keys() {
        assert_eq!(char_key('a'), Some((30, false)));
        assert_eq!(char_key('A'), Some((30, true)));
        assert_eq!(char_key('1'), Some((2, false)));
        assert_eq!(char_key('!'), Some((2, true)));
        assert_eq!(char_key('?'), Some((53, true)));
        assert_eq!(char_key(' '), Some((KEY_SPACE, false)));
        assert_eq!(char_key('é'), None);
    }
}
