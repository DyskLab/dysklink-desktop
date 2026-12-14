//! X11: the XTEST extension. Keys go by evdev key code (X key code minus 8), which is the US position. Text goes by
//! keysym: a character the layout has is pressed on its key (with Shift when it's on the shifted level); any other one
//! is put on a spare key code for a moment, as xdotool does.

use crate::input::{Injector, Key};
use anyhow::{anyhow, bail, Context as _, Result};
use std::time::Duration;
use x11rb::connection::Connection as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    ConnectionExt as _, Keycode, Keysym, Window, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT,
    KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

const SHIFT_KEYCODE: Keycode = 42 + 8;
/// How long a remapped key code is given to reach the app before it's pressed, and before it's put back.
const REMAP_SETTLE: Duration = Duration::from_millis(25);

pub struct Xtest {
    conn: RustConnection,
    root: Window,
    min_keycode: Keycode,
    max_keycode: Keycode,
    per_keycode: usize,
    keysyms: Vec<Keysym>,
    /// A key code without keysyms, borrowed for characters the layout doesn't have.
    spare: Option<Keycode>,
    /// What the spare key code types now; put back to nothing after each text.
    spare_holds: Option<Keysym>,
}

/// The keysym of a character: Latin-1 as itself, the rest as 0x01000000 plus the code point.
pub fn char_keysym(c: char) -> Keysym {
    let code = c as u32;
    if (0x20..=0x7e).contains(&code) || (0xa0..=0xff).contains(&code) {
        code
    } else {
        0x0100_0000 | code
    }
}

impl Xtest {
    pub fn connect() -> Result<Xtest> {
        let (conn, _) = x11rb::connect(None).context("Can't reach the X server")?;
        conn.xtest_get_version(2, 2)
            .context("No XTEST")?
            .reply()
            .map_err(|_| {
                anyhow!("The X server doesn't have the XTEST extension, which pressing keys needs.")
            })?;
        let setup = conn.setup();
        let root = setup.roots.first().map_or(0, |s| s.root);
        let min_keycode = setup.min_keycode;
        let max_keycode = setup.max_keycode;
        let mut xtest = Xtest {
            conn,
            root,
            min_keycode,
            max_keycode,
            per_keycode: 0,
            keysyms: Vec::new(),
            spare: None,
            spare_holds: None,
        };
        xtest.load_mapping()?;
        Ok(xtest)
    }

    /// The layout's keysyms, read again for each text, since the user may switch layouts.
    fn load_mapping(&mut self) -> Result<()> {
        let count = self.max_keycode - self.min_keycode + 1;
        let reply = self
            .conn
            .get_keyboard_mapping(self.min_keycode, count)?
            .reply()?;
        self.per_keycode = reply.keysyms_per_keycode as usize;
        self.keysyms = reply.keysyms;
        // The highest key code with no keysyms at all.
        self.spare = (0..count as usize)
            .rev()
            .find(|i| {
                self.keysyms[i * self.per_keycode..(i + 1) * self.per_keycode]
                    .iter()
                    .all(|k| *k == 0)
            })
            .map(|i| self.min_keycode + i as u8);
        Ok(())
    }

    /// The key code and whether Shift is needed, for a keysym on the first two levels of the layout.
    fn find(&self, keysym: Keysym) -> Option<(Keycode, bool)> {
        if self.per_keycode == 0 {
            return None;
        }
        for (i, syms) in self.keysyms.chunks(self.per_keycode).enumerate() {
            let code = self.min_keycode + i as u8;
            if Some(code) == self.spare {
                continue;
            }
            if syms.first() == Some(&keysym) {
                return Some((code, false));
            }
            if syms.get(1) == Some(&keysym) {
                return Some((code, true));
            }
        }
        None
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        self.conn
            .xtest_fake_input(kind, detail, 0, x11rb::NONE, x, y, 0)?;
        Ok(())
    }

    fn tap(&self, code: Keycode, shift: bool) -> Result<()> {
        if shift {
            self.fake(KEY_PRESS_EVENT, SHIFT_KEYCODE, 0, 0)?;
        }
        self.fake(KEY_PRESS_EVENT, code, 0, 0)?;
        self.fake(KEY_RELEASE_EVENT, code, 0, 0)?;
        if shift {
            self.fake(KEY_RELEASE_EVENT, SHIFT_KEYCODE, 0, 0)?;
        }
        Ok(())
    }

    fn set_spare(&mut self, keysym: Keysym) -> Result<Keycode> {
        let spare = self
            .spare
            .ok_or_else(|| anyhow!("No free key code to type this character with"))?;
        if self.spare_holds != Some(keysym) {
            let syms = vec![keysym; self.per_keycode.max(1)];
            self.conn
                .change_keyboard_mapping(1, spare, syms.len() as u8, &syms)?;
            // A round trip, then a moment for apps to see the new mapping before the key comes.
            self.conn.get_input_focus()?.reply()?;
            std::thread::sleep(REMAP_SETTLE);
            self.spare_holds = Some(keysym);
        }
        Ok(spare)
    }

    fn clear_spare(&mut self) -> Result<()> {
        let (Some(spare), Some(_)) = (self.spare, self.spare_holds) else {
            return Ok(());
        };
        self.conn.flush()?;
        std::thread::sleep(REMAP_SETTLE);
        let syms = vec![0; self.per_keycode.max(1)];
        self.conn
            .change_keyboard_mapping(1, spare, syms.len() as u8, &syms)?;
        self.conn.flush()?;
        self.spare_holds = None;
        Ok(())
    }
}

impl Injector for Xtest {
    fn move_by(&mut self, dx: i32, dy: i32) -> Result<()> {
        // detail 1: relative to where the pointer is.
        self.fake(
            MOTION_NOTIFY_EVENT,
            1,
            dx.clamp(-32768, 32767) as i16,
            dy.clamp(-32768, 32767) as i16,
        )?;
        self.conn.flush()?;
        Ok(())
    }

    fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        // detail 0: absolute, on the root window.
        self.fake(
            MOTION_NOTIFY_EVENT,
            0,
            x.clamp(-32768, 32767) as i16,
            y.clamp(-32768, 32767) as i16,
        )?;
        self.conn.flush()?;
        Ok(())
    }

    fn button(&mut self, right: bool, down: bool) -> Result<()> {
        self.fake(
            if down {
                BUTTON_PRESS_EVENT
            } else {
                BUTTON_RELEASE_EVENT
            },
            if right { 3 } else { 1 },
            0,
            0,
        )?;
        self.conn.flush()?;
        Ok(())
    }

    fn wheel(&mut self, notches: i32) -> Result<()> {
        // Buttons 4 and 5 are the wheel up and down.
        let button = if notches < 0 { 4 } else { 5 };
        for _ in 0..notches.unsigned_abs().min(50) {
            self.fake(BUTTON_PRESS_EVENT, button, 0, 0)?;
            self.fake(BUTTON_RELEASE_EVENT, button, 0, 0)?;
        }
        self.conn.flush()?;
        Ok(())
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        let code = key.evdev() + 8;
        if code > 255 {
            bail!("No X key code for {key:?}");
        }
        self.fake(
            if down {
                KEY_PRESS_EVENT
            } else {
                KEY_RELEASE_EVENT
            },
            code as u8,
            0,
            0,
        )?;
        self.conn.flush()?;
        Ok(())
    }

    fn pointer(&mut self) -> Option<(i32, i32)> {
        let reply = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        Some((reply.root_x as i32, reply.root_y as i32))
    }

    fn displays(&mut self) -> Vec<crate::shared::Rect> {
        monitor_rects(&self.conn, self.root)
    }

    fn mouse_button(&mut self, number: i32, down: bool) -> Result<()> {
        // X: 1 left, 2 middle, 3 right, 8 back, 9 forward.
        let button = match number {
            0 => 1,
            1 => 3,
            2 => 2,
            3 => 8,
            4 => 9,
            _ => bail!("No mouse button {number} here"),
        };
        let kind = if down {
            BUTTON_PRESS_EVENT
        } else {
            BUTTON_RELEASE_EVENT
        };
        self.fake(kind, button, 0, 0)?;
        self.conn.flush()?;
        Ok(())
    }

    fn hwheel(&mut self, notches: i32) -> Result<()> {
        // Buttons 6 and 7 scroll left and right.
        let button = if notches < 0 { 6 } else { 7 };
        for _ in 0..notches.unsigned_abs().min(50) {
            self.fake(BUTTON_PRESS_EVENT, button, 0, 0)?;
            self.fake(BUTTON_RELEASE_EVENT, button, 0, 0)?;
        }
        self.conn.flush()?;
        Ok(())
    }

    fn scan(&mut self, evdev: u16, down: bool) -> Result<()> {
        let code = evdev + 8;
        if code > 255 {
            bail!("No X key code for {evdev}");
        }
        let kind = if down {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        self.fake(kind, code as u8, 0, 0)?;
        self.conn.flush()?;
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<()> {
        self.load_mapping()?;
        let result = (|| {
            for c in text.chars() {
                let keysym = char_keysym(c);
                match self.find(keysym) {
                    Some((code, shift)) => self.tap(code, shift)?,
                    None => {
                        let spare = self.set_spare(keysym)?;
                        self.tap(spare, false)?;
                    }
                }
            }
            self.conn.flush()?;
            Ok(())
        })();
        let cleared = self.clear_spare();
        result.and(cleared)
    }
}

/// The monitors from RandR, or the whole screen, in root window pixels.
pub fn monitor_rects(conn: &RustConnection, root: Window) -> Vec<crate::shared::Rect> {
    let monitors = conn
        .randr_get_monitors(root, true)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.monitors)
        .unwrap_or_default();
    if !monitors.is_empty() {
        return monitors
            .iter()
            .map(|m| {
                crate::shared::Rect::new(m.x as i32, m.y as i32, m.width as i32, m.height as i32)
            })
            .collect();
    }
    conn.setup()
        .roots
        .iter()
        .find(|s| s.root == root)
        .map(|s| {
            vec![crate::shared::Rect::new(
                0,
                0,
                s.width_in_pixels as i32,
                s.height_in_pixels as i32,
            )]
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysyms_of_characters() {
        assert_eq!(char_keysym('a'), 0x61);
        assert_eq!(char_keysym('é'), 0xe9);
        assert_eq!(char_keysym('€'), 0x0100_20ac);
        assert_eq!(char_keysym('😀'), 0x0101_f600);
    }
}
