//! Windows: WH_MOUSE_LL and WH_KEYBOARD_LL on a thread of their own that runs a message loop. The callbacks only
//! decide through the [InputGate] and queue the event, so they stay well inside LowLevelHooksTimeout; Windows removes a
//! hook that's too slow anyway, which the source finds out with [CaptureBackend::probe] and installs again. While the
//! pointer is on the Mac it's held in a 1-pixel clip a little inside the edge, and every move is measured from there.

use crate::shared::source::{pc_keys, CaptureBackend, HookEvent, InputGate, Sink, Verdict};
use crate::shared::{mac_keys, Point, Rect};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYEVENTF_KEYUP, LASTINPUTINFO, MOUSEEVENTF_MOVE, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, ClipCursor, GetMessageW, PostThreadMessageW, SetCursorPos, SetWindowsHookExW,
    UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, LLKHF_UP, LLMHF_INJECTED,
    MSG, MSLLHOOKSTRUCT, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_QUIT,
};

/// dwExtraInfo of DyskLink's probes ("DYKP") and of its modifier resets ("DYKR"); 32 bits, as on 32-bit Windows.
const PROBE_MAGIC: usize = 0x4459_4B50;
const RESET_MAGIC: usize = 0x4459_4B52;
/// An unassigned virtual key, released only, for the keyboard probe.
const PROBE_VK: u16 = 0xE8;
const MOUSE: &str = "mouse";
const KEYBOARD: &str = "keyboard";
/// Every pointer move asks for the monitors; they're looked up at most this often.
const DISPLAYS_MAX_AGE: Duration = Duration::from_secs(2);

/// What the hook callbacks see. They're plain functions, so this is shared through a static.
struct Hooked {
    gate: Option<Arc<InputGate>>,
    sink: Option<Sink>,
    park: Option<Point>,
    last: Option<Point>,
}

static HOOKED: Mutex<Hooked> = Mutex::new(Hooked {
    gate: None,
    sink: None,
    park: None,
    last: None,
});

fn hooked() -> std::sync::MutexGuard<'static, Hooked> {
    HOOKED.lock().unwrap_or_else(|e| e.into_inner())
}

/// A mouse message to a Mac button number and whether it went down, or None for a move or the wheel.
pub fn button(msg: u32, mouse_data: u32) -> Option<(i32, bool)> {
    Some(match msg {
        0x0201 => (0, true),
        0x0202 => (0, false),
        0x0204 => (1, true),
        0x0205 => (1, false),
        0x0207 => (2, true),
        0x0208 => (2, false),
        // XBUTTON1 is back, XBUTTON2 forward: 3 and 4 on a Mac.
        0x020B | 0x020C => (
            if (mouse_data >> 16) & 0xFFFF == 2 {
                4
            } else {
                3
            },
            msg == 0x020B,
        ),
        _ => return None,
    })
}

pub struct WindowsCapture {
    thread: Option<JoinHandle<()>>,
    thread_id: Arc<AtomicU32>,
    alive: Arc<AtomicBool>,
    displays: Vec<Rect>,
    displays_at: Option<Instant>,
}

impl WindowsCapture {
    pub fn new() -> WindowsCapture {
        WindowsCapture {
            thread: None,
            thread_id: Arc::new(AtomicU32::new(0)),
            alive: Arc::new(AtomicBool::new(false)),
            displays: Vec::new(),
            displays_at: None,
        }
    }
}

fn clip(p: Point) {
    let rect = RECT {
        left: p.x,
        top: p.y,
        right: p.x + 1,
        bottom: p.y + 1,
    };
    // SAFETY: a RECT on the stack for the call.
    unsafe { ClipCursor(&rect) };
}

fn unclip() {
    // SAFETY: null lets the pointer go anywhere.
    unsafe { ClipCursor(std::ptr::null()) };
}

fn key_input(vk: u16, up: bool, extra: usize) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: extra,
            },
        },
    }
}

fn send(inputs: &[INPUT]) {
    // SAFETY: a slice of plain INPUT structs, with their size.
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
}

/// A Shift, Ctrl, or Alt Windows thinks is down though it isn't held (its press reached Windows, its release went
/// nowhere): released, so nothing types with a modifier after coming home. Not the Windows key, whose lone release
/// would open Start.
fn reset_modifiers(held: &[i32]) {
    const KEYS: [(u16, i32); 6] = [
        (0xA0, mac_keys::SHIFT),
        (0xA1, mac_keys::RIGHT_SHIFT),
        (0xA2, mac_keys::CONTROL),
        (0xA3, mac_keys::RIGHT_CONTROL),
        (0xA4, mac_keys::OPTION),
        (0xA5, mac_keys::RIGHT_OPTION),
    ];
    for (vk, mac) in KEYS {
        // SAFETY: a plain query.
        let down = unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000 != 0;
        if down && !held.contains(&mac) {
            send(&[key_input(vk, true, RESET_MAGIC)]);
        }
    }
}

impl CaptureBackend for WindowsCapture {
    fn displays(&mut self) -> Vec<Rect> {
        if self.displays.is_empty()
            || self
                .displays_at
                .is_none_or(|t| t.elapsed() >= DISPLAYS_MAX_AGE)
        {
            let found = super::windows::monitor_rects();
            if !found.is_empty() {
                self.displays = found;
            }
            self.displays_at = Some(Instant::now());
        }
        self.displays.clone()
    }

    fn installed(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    fn install(&mut self, gate: Arc<InputGate>, sink: Sink) -> bool {
        if self.installed() {
            return true;
        }
        self.uninstall();
        {
            let mut h = hooked();
            h.gate = Some(gate);
            h.sink = Some(sink);
            h.park = None;
            h.last = None;
        }
        let (ready, wait) = mpsc::channel();
        let (thread_id, alive) = (self.thread_id.clone(), self.alive.clone());
        let spawned = std::thread::Builder::new()
            .name("dysk-input-hooks".into())
            .spawn(move || hook_thread(thread_id, alive, ready));
        match spawned {
            Ok(handle) => self.thread = Some(handle),
            Err(error) => {
                log::warn!("No hook thread: {error}");
                return false;
            }
        }
        wait.recv_timeout(Duration::from_secs(2)).unwrap_or(false)
    }

    fn uninstall(&mut self) {
        if let Some(gate) = &hooked().gate {
            gate.set_crossed(false);
        }
        unclip();
        hooked().park = None;
        let id = self.thread_id.swap(0, Ordering::SeqCst);
        if id != 0 {
            // SAFETY: a plain message to the hook thread's queue.
            unsafe { PostThreadMessageW(id, WM_QUIT, 0, 0) };
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.alive.store(false, Ordering::SeqCst);
    }

    fn capture(&mut self, park: Point) -> bool {
        if !self.installed() {
            return false;
        }
        hooked().park = Some(park);
        // SAFETY: plain pointer calls.
        unsafe { SetCursorPos(park.x, park.y) };
        clip(park);
        true
    }

    fn keep_parked(&mut self) {
        let Some(p) = hooked().park else {
            return;
        };
        // SAFETY: a plain pointer call. Windows drops the clip when another window takes the focus.
        unsafe { SetCursorPos(p.x, p.y) };
        clip(p);
    }

    fn release(&mut self, to: Option<Point>) {
        let held = {
            let mut h = hooked();
            h.park = None;
            h.last = None;
            h.gate.as_ref().map(|g| g.held()).unwrap_or_default()
        };
        unclip();
        if let Some(p) = to {
            // SAFETY: a plain pointer call.
            unsafe { SetCursorPos(p.x, p.y) };
        }
        reset_modifiers(&held);
    }

    fn probe_hooks(&self) -> &[&'static str] {
        &[MOUSE, KEYBOARD]
    }

    fn probe(&mut self) {
        let mouse = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: PROBE_MAGIC,
                },
            },
        };
        send(&[mouse, key_input(PROBE_VK, true, PROBE_MAGIC)]);
    }

    /// GetLastInputInfo's tick. Whether SendInput moves it isn't documented; the source reads it after each probe's
    /// echo and probes again only when it moved since, so a PC left alone locks its screen on time either way.
    fn last_input_tick(&mut self) -> Option<u64> {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: a LASTINPUTINFO with its size set, which the call fills in.
        (unsafe { GetLastInputInfo(&mut info) } != 0).then_some(info.dwTime as u64)
    }
}

impl Drop for WindowsCapture {
    fn drop(&mut self) {
        self.uninstall();
    }
}

fn hook_thread(thread_id: Arc<AtomicU32>, alive: Arc<AtomicBool>, ready: mpsc::Sender<bool>) {
    // SAFETY: plain Win32 calls; the hooks are removed on this thread before it ends.
    unsafe {
        thread_id.store(GetCurrentThreadId(), Ordering::SeqCst);
        let module = GetModuleHandleW(std::ptr::null());
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
        let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_proc), module, 0);
        let ok = !mouse.is_null() && !keys.is_null();
        if !ok {
            log::warn!(
                "SetWindowsHookEx failed: {}",
                std::io::Error::last_os_error()
            );
        }
        alive.store(ok, Ordering::SeqCst);
        let _ = ready.send(ok);
        if ok {
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
        }
        if !mouse.is_null() {
            UnhookWindowsHookEx(mouse);
        }
        if !keys.is_null() {
            UnhookWindowsHookEx(keys);
        }
        unclip();
        alive.store(false, Ordering::SeqCst);
    }
}

fn next(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// A panic must not cross into Windows: whatever broke, swallowing stops and the source hears of it.
fn guarded(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
    body: fn(WPARAM, LPARAM) -> Option<bool>,
) -> LRESULT {
    if code < 0 {
        return next(code, wparam, lparam);
    }
    match std::panic::catch_unwind(|| body(wparam, lparam)) {
        Ok(Some(true)) => 1,
        Ok(_) => next(code, wparam, lparam),
        Err(_) => {
            let (gate, sink) = {
                let h = hooked();
                (h.gate.clone(), h.sink.clone())
            };
            if let Some(gate) = gate {
                gate.set_crossed(false);
            }
            unclip();
            if let Some(sink) = sink {
                sink(HookEvent::Failed("the input hook broke".into()));
            }
            next(code, wparam, lparam)
        }
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guarded(code, wparam, lparam, mouse)
}

unsafe extern "system" fn key_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    guarded(code, wparam, lparam, keyboard)
}

/// Some(true) swallows the event.
fn mouse(wparam: WPARAM, lparam: LPARAM) -> Option<bool> {
    // SAFETY: for WH_MOUSE_LL, lparam points to a MSLLHOOKSTRUCT for the call.
    let info = unsafe { (lparam as *const MSLLHOOKSTRUCT).as_ref() }?;
    let (gate, sink, park) = {
        let h = hooked();
        (h.gate.clone()?, h.sink.clone()?, h.park)
    };
    if info.dwExtraInfo == PROBE_MAGIC {
        sink(HookEvent::Probe(MOUSE));
        return Some(true);
    }
    // Input posted by programs (DyskLink's own, as a Mac's target, among them) never crosses the edge.
    if info.flags & LLMHF_INJECTED != 0 && !gate.crossed() {
        return None;
    }
    let (x, y) = (info.pt.x, info.pt.y);
    let msg = wparam as u32;
    let verdict = match msg {
        WM_MOUSEMOVE => {
            let v = gate.motion();
            if v.forward() {
                if let Some(p) = park {
                    sink(HookEvent::Motion {
                        x,
                        y,
                        dx: (x - p.x) as f64,
                        dy: (y - p.y) as f64,
                        forward: true,
                    });
                }
            } else {
                let last = hooked().last.replace(Point::new(x, y));
                let (dx, dy) = last.map_or((0, 0), |l| (x - l.x, y - l.y));
                sink(HookEvent::Motion {
                    x,
                    y,
                    dx: dx as f64,
                    dy: dy as f64,
                    forward: false,
                });
            }
            v
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let v = gate.motion();
            let notches = ((info.mouseData >> 16) as u16 as i16) as f64 / 120.0;
            if v.forward() {
                let (dx, dy) = if msg == WM_MOUSEWHEEL {
                    (0.0, notches)
                } else {
                    (notches, 0.0)
                };
                sink(HookEvent::Wheel {
                    dx,
                    dy,
                    forward: true,
                });
            }
            v
        }
        _ => {
            let (number, down) = button(msg, info.mouseData)?;
            let v = gate.button(number, down);
            if v.forward() {
                sink(HookEvent::Button {
                    button: number,
                    down,
                    forward: true,
                });
            }
            v
        }
    };
    Some(verdict.swallow())
}

fn keyboard(_wparam: WPARAM, lparam: LPARAM) -> Option<bool> {
    // SAFETY: for WH_KEYBOARD_LL, lparam points to a KBDLLHOOKSTRUCT for the call.
    let info = unsafe { (lparam as *const KBDLLHOOKSTRUCT).as_ref() }?;
    let (gate, sink) = {
        let h = hooked();
        (h.gate.clone()?, h.sink.clone()?)
    };
    if info.dwExtraInfo == PROBE_MAGIC {
        sink(HookEvent::Probe(KEYBOARD));
        return Some(true);
    }
    if info.dwExtraInfo == RESET_MAGIC {
        return None;
    }
    if info.flags & LLKHF_INJECTED != 0 && !gate.crossed() {
        return None;
    }
    // A locked keyboard: the lock's own hook holds the key back, and the Mac gets none of it.
    if crate::keylock::LOCKED.load(Ordering::SeqCst) && info.flags & LLKHF_INJECTED == 0 {
        return None;
    }
    let down = info.flags & LLKHF_UP == 0;
    let mac = pc_keys::from_windows(info.vkCode, info.scanCode, info.flags & LLKHF_EXTENDED != 0);
    if mac == Some(pc_keys::IGNORE) {
        return Some(gate.crossed());
    }
    // The escape combo is seen here, before anything is swallowed, so it works even if the worker is stuck.
    let verdict = gate.key(
        mac.unwrap_or(InputGate::UNKNOWN_BASE + info.vkCode as i32),
        down,
    );
    match verdict {
        Verdict::Escape => {
            unclip();
            sink(HookEvent::Escape);
        }
        v if v.forward() => sink(HookEvent::Key {
            mac,
            down,
            forward: true,
        }),
        _ => {}
    }
    Some(verdict.swallow())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_messages_are_mac_buttons() {
        assert_eq!(button(0x0201, 0), Some((0, true)));
        assert_eq!(button(0x0205, 0), Some((1, false)));
        assert_eq!(button(0x020B, 1 << 16), Some((3, true)));
        assert_eq!(button(0x020C, 2 << 16), Some((4, false)));
        assert_eq!(button(0x0200, 0), None);
    }
}
