//! Windows: SendInput. Letters, digits, and punctuation go by scan code, so they're the US key positions on any
//! layout; text goes as Unicode characters (KEYEVENTF_UNICODE), so it's right whatever the layout. Windows doesn't let
//! it reach apps run as administrator.

use crate::input::{Injector, Key, Media};
use anyhow::{bail, Result};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput as send_input, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE,
    MAPVK_VK_TO_VSC, MAPVK_VSC_TO_VK, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};

const WHEEL_DELTA: i32 = 120;

pub struct SendInput;

impl SendInput {
    pub fn new() -> SendInput {
        SendInput
    }
}

fn mouse(flags: u32, dx: i32, dy: i32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn keyboard(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(inputs: &[INPUT]) -> Result<()> {
    // SAFETY: a slice of plain INPUT structs, with their size.
    let sent = unsafe {
        send_input(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent as usize != inputs.len() {
        bail!("SendInput took {sent} of {} (another app may be blocking input, or the window in front runs as administrator)", inputs.len());
    }
    Ok(())
}

/// The virtual key and whether it's an extended key, for keys outside the letter, digit, and punctuation block.
fn virtual_key(key: Key) -> Option<(u16, bool)> {
    Some(match key {
        Key::Char(_) => return None,
        Key::Return => (0x0D, false),
        Key::Backspace => (0x08, false),
        Key::Delete => (0x2E, true),
        Key::Tab => (0x09, false),
        Key::Escape => (0x1B, false),
        Key::Space => (0x20, false),
        Key::Left => (0x25, true),
        Key::Up => (0x26, true),
        Key::Right => (0x27, true),
        Key::Down => (0x28, true),
        Key::Home => (0x24, true),
        Key::End => (0x23, true),
        Key::PageUp => (0x21, true),
        Key::PageDown => (0x22, true),
        Key::F(n) => (0x6F + n as u16, false),
        Key::PrintScreen => (0x2C, true),
        Key::Ctrl => (0x11, false),
        Key::Shift => (0x10, false),
        Key::Alt => (0x12, false),
        Key::Win => (0x5B, true),
        Key::Media(media) => (
            match media {
                Media::PlayPause => 0xB3,
                Media::Next => 0xB0,
                Media::Previous => 0xB1,
                Media::VolumeUp => 0xAF,
                Media::VolumeDown => 0xAE,
                Media::Mute => 0xAD,
            },
            true,
        ),
    })
}

/// The pointer to [x], [y] in physical pixels of the virtual screen, kept on it.
fn absolute(x: i32, y: i32) -> Result<()> {
    // SAFETY: plain metric queries.
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2),
        )
    };
    let x = x.clamp(left, left + width - 1);
    let y = y.clamp(top, top + height - 1);
    let nx = ((x - left) as i64 * 65535 / (width - 1) as i64) as i32;
    let ny = ((y - top) as i64 * 65535 / (height - 1) as i64) as i32;
    send(&[mouse(
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        nx,
        ny,
        0,
    )])
}

impl Injector for SendInput {
    fn move_by(&mut self, dx: i32, dy: i32) -> Result<()> {
        // Placed exactly, from where the pointer is, so Windows' pointer acceleration doesn't add to the phone's.
        let mut at = POINT { x: 0, y: 0 };
        // SAFETY: a POINT the call fills in.
        if unsafe { GetCursorPos(&mut at) } == 0 {
            bail!("GetCursorPos failed");
        }
        absolute(at.x + dx, at.y + dy)
    }

    fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        absolute(x, y)
    }

    fn button(&mut self, right: bool, down: bool) -> Result<()> {
        let flags = match (right, down) {
            (false, true) => MOUSEEVENTF_LEFTDOWN,
            (false, false) => MOUSEEVENTF_LEFTUP,
            (true, true) => MOUSEEVENTF_RIGHTDOWN,
            (true, false) => MOUSEEVENTF_RIGHTUP,
        };
        send(&[mouse(flags, 0, 0, 0)])
    }

    fn wheel(&mut self, notches: i32) -> Result<()> {
        // Windows: positive turns the wheel away from the user, which scrolls up.
        send(&[mouse(MOUSEEVENTF_WHEEL, 0, 0, -notches * WHEEL_DELTA)])
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        let up = if down { 0 } else { KEYEVENTF_KEYUP };
        let input = match virtual_key(key) {
            Some((vk, extended)) => {
                // SAFETY: a plain lookup.
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
                keyboard(
                    vk,
                    scan,
                    up | if extended { KEYEVENTF_EXTENDEDKEY } else { 0 },
                )
            }
            None => {
                // The US position: its scan code, and the virtual key the current layout has there.
                let scan = key.evdev();
                // SAFETY: a plain lookup.
                let vk = unsafe { MapVirtualKeyW(scan as u32, MAPVK_VSC_TO_VK) } as u16;
                keyboard(vk, scan, up)
            }
        };
        send(&[input])
    }

    fn pointer(&mut self) -> Option<(i32, i32)> {
        let mut at = POINT { x: 0, y: 0 };
        // SAFETY: a POINT the call fills in.
        (unsafe { GetCursorPos(&mut at) } != 0).then_some((at.x, at.y))
    }

    fn displays(&mut self) -> Vec<crate::shared::Rect> {
        monitor_rects()
    }

    fn mouse_button(&mut self, number: i32, down: bool) -> Result<()> {
        let (flags, data) = match (number, down) {
            (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (0, false) => (MOUSEEVENTF_LEFTUP, 0),
            (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (1, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            // XBUTTON1 is back, XBUTTON2 forward.
            (3 | 4, true) => (MOUSEEVENTF_XDOWN, number - 2),
            (3 | 4, false) => (MOUSEEVENTF_XUP, number - 2),
            _ => bail!("No mouse button {number} here"),
        };
        send(&[mouse(flags, 0, 0, data)])
    }

    fn hwheel(&mut self, notches: i32) -> Result<()> {
        // Positive tilts right.
        send(&[mouse(MOUSEEVENTF_HWHEEL, 0, 0, notches * WHEEL_DELTA)])
    }

    fn scan(&mut self, evdev: u16, down: bool) -> Result<()> {
        let up = if down { 0 } else { KEYEVENTF_KEYUP };
        if let Some(vk) = crate::shared::windows_vk(evdev) {
            return send(&[keyboard(vk, 0, up | KEYEVENTF_EXTENDEDKEY)]);
        }
        let Some((scan, extended)) = crate::shared::windows_scan(evdev) else {
            bail!("No Windows key for {evdev}");
        };
        let flags = KEYEVENTF_SCANCODE | up | if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
        send(&[keyboard(0, scan, flags)])
    }

    fn text(&mut self, text: &str) -> Result<()> {
        let mut inputs = Vec::new();
        for unit in text.encode_utf16() {
            inputs.push(keyboard(0, unit, KEYEVENTF_UNICODE));
            inputs.push(keyboard(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
        }
        // In pieces, so one long text doesn't hold the input queue.
        for piece in inputs.chunks(200) {
            send(piece)?;
        }
        Ok(())
    }
}

unsafe extern "system" fn each_monitor(
    _monitor: windows_sys::Win32::Graphics::Gdi::HMONITOR,
    _dc: windows_sys::Win32::Graphics::Gdi::HDC,
    rect: *mut windows_sys::Win32::Foundation::RECT,
    data: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::BOOL {
    // SAFETY: data is the Vec passed to EnumDisplayMonitors below, alive for the call; rect is the monitor's.
    let list = unsafe { &mut *(data as *mut Vec<crate::shared::Rect>) };
    if let Some(r) = unsafe { rect.as_ref() } {
        list.push(crate::shared::Rect::new(
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
        ));
    }
    1
}

/// The monitors in physical pixels of the virtual screen, as the hooks and SetCursorPos see them.
pub fn monitor_rects() -> Vec<crate::shared::Rect> {
    let mut found: Vec<crate::shared::Rect> = Vec::new();
    // SAFETY: the callback only pushes into the Vec, which outlives the call.
    unsafe {
        windows_sys::Win32::Graphics::Gdi::EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(each_monitor),
            &mut found as *mut Vec<crate::shared::Rect> as windows_sys::Win32::Foundation::LPARAM,
        );
    }
    found
}
