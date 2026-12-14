//! Holds this PC's keys back while the keyboard is locked. Windows: a low-level keyboard hook; input programs post
//! (a phone's or a Mac's among them) passes. Linux (X11): each physical keyboard is grabbed, not the core one, so
//! input from a phone still arrives. Either way the lock ends when DyskLink does, and nothing in the system changes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;

/// Told when the shortcut is pressed or the screen locks; called on the blocker's thread.
type OnEnd = Box<dyn Fn() + Send>;

/// Keys are held back until this is dropped.
pub struct Blocker {
    thread: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    /// The hook thread's id, to wake its message loop.
    #[cfg(windows)]
    id: u32,
}

/// Why the keyboard can't be locked here, or None.
pub fn refusal() -> Option<String> {
    #[cfg(target_os = "linux")]
    if std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t.eq_ignore_ascii_case("wayland"))
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
    {
        return Some("Wayland doesn't let an app hold the keyboard back. Choose an Xorg session at sign-in to use this.".into());
    }
    if cfg!(not(any(windows, target_os = "linux"))) {
        return Some("Keyboard lock works on Windows and Linux.".into());
    }
    None
}

pub fn start(on_end: OnEnd) -> Result<Blocker, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready, wait) = mpsc::channel::<Result<u32, String>>();
    let flag = stop.clone();
    let thread = std::thread::Builder::new()
        .name("dysk-keyboard-lock".into())
        .spawn(move || run(on_end, flag, ready))
        .map_err(|e| format!("Couldn't lock the keyboard: {e}"))?;
    let _id = wait.recv().unwrap_or_else(|_| Err("Couldn't lock the keyboard.".into()))?;
    Ok(Blocker {
        thread: Some(thread),
        stop,
        #[cfg(windows)]
        id: _id,
    })
}

impl Drop for Blocker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // SAFETY: a plain message to the hook thread's queue.
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                self.id,
                windows_sys::Win32::UI::WindowsAndMessaging::WM_QUIT,
                0,
                0,
            )
        };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(windows)]
mod hook {
    use dysklink::keylock::{windows_role, Keys, Verdict};
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_UP,
    };

    /// The keys held back, and whether the shortcut was seen; the thread's loop acts on it.
    pub static STATE: Mutex<Option<(Keys, bool)>> = Mutex::new(None);

    pub unsafe extern "system" fn proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            // SAFETY: for WH_KEYBOARD_LL, lparam points to a KBDLLHOOKSTRUCT for the call.
            if let Some(info) = unsafe { (lparam as *const KBDLLHOOKSTRUCT).as_ref() } {
                if info.flags & LLKHF_INJECTED == 0 {
                    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((keys, unlock)) = state.as_mut() {
                        let down = info.flags & LLKHF_UP == 0;
                        match keys.key(info.vkCode, windows_role(info.vkCode), down) {
                            Verdict::Pass => {}
                            Verdict::Swallow => return 1,
                            Verdict::Unlock => {
                                *unlock = true;
                                return 1;
                            }
                        }
                    }
                }
            }
        }
        // SAFETY: passes the event on unchanged.
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
    }
}

/// Whether the desktop in front is one DyskLink can't open: the lock screen, or an administrator prompt. The hook
/// doesn't see keys there, and the lock must not be waiting when the user comes back.
#[cfg(windows)]
fn secure_desktop() -> bool {
    use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop, DESKTOP_SWITCHDESKTOP};
    // SAFETY: opens and closes a handle of its own.
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_SWITCHDESKTOP);
        if desktop.is_null() {
            return true;
        }
        CloseDesktop(desktop);
        false
    }
}

#[cfg(windows)]
fn run(on_end: OnEnd, stop: Arc<AtomicBool>, ready: mpsc::Sender<Result<u32, String>>) {
    use dysklink::keylock::Keys;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, MSG, WH_KEYBOARD_LL,
    };
    *hook::STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Keys::default(), false));
    // SAFETY: plain Win32 calls; the hook is removed on this thread before it ends.
    unsafe {
        let hooked = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook::proc), GetModuleHandleW(std::ptr::null()), 0);
        if hooked.is_null() {
            let error = std::io::Error::last_os_error();
            let _ = ready.send(Err(format!("Windows didn't allow it: {error}")));
            return;
        }
        // Wakes the loop for the checks below; the hook's own calls don't return from GetMessageW.
        SetTimer(std::ptr::null_mut(), 0, 250, None);
        let _ = ready.send(Ok(GetCurrentThreadId()));
        let mut msg: MSG = std::mem::zeroed();
        let mut told = false;
        while !stop.load(Ordering::SeqCst) && GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            let asked = hook::STATE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|s| s.1);
            if !told && (asked || secure_desktop()) {
                told = true;
                on_end();
            }
        }
        UnhookWindowsHookEx(hooked);
    }
    *hook::STATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// logind's word on whether this session's screen is locked; GNOME and KDE set it.
#[cfg(target_os = "linux")]
fn screen_locked() -> bool {
    let Ok(session) = std::env::var("XDG_SESSION_ID") else {
        return false;
    };
    std::process::Command::new("loginctl")
        .args(["show-session", &session, "-p", "LockedHint"])
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "LockedHint=yes")
}

#[cfg(target_os = "linux")]
fn run(on_end: OnEnd, stop: Arc<AtomicBool>, ready: mpsc::Sender<Result<u32, String>>) {
    use dysklink::keylock::{x11_role, Keys, Verdict};
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xinput::{ConnectionExt as _, DeviceType, GrabOwner, XIEventMask};
    use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, GrabStatus};
    use x11rb::protocol::Event;

    let grab = || -> Result<_, Box<dyn std::error::Error>> {
        let (conn, screen) = x11rb::connect(None)?;
        conn.xinput_xi_query_version(2, 2)?.reply()?;
        let root = conn.setup().roots[screen].root;
        // A key held now (Enter, from the launcher) must be let go first, or it would stay down.
        for _ in 0..100 {
            if conn.query_keymap()?.reply()?.keys.iter().all(|k| *k == 0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // Each physical keyboard: the XTEST one carries what phones and other computers type.
        let keyboards: Vec<u16> = conn
            .xinput_xi_query_device(0u16)?
            .reply()?
            .infos
            .iter()
            .filter(|d| d.type_ == DeviceType::SLAVE_KEYBOARD && !String::from_utf8_lossy(&d.name).contains("XTEST"))
            .map(|d| d.deviceid)
            .collect();
        if keyboards.is_empty() {
            return Err("no keyboard found".into());
        }
        let mask = u32::from(XIEventMask::KEY_PRESS | XIEventMask::KEY_RELEASE);
        for id in keyboards {
            let reply = conn
                .xinput_xi_grab_device(
                    root,
                    x11rb::CURRENT_TIME,
                    x11rb::NONE,
                    id,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                    GrabOwner::NO_OWNER,
                    &[mask],
                )?
                .reply()?;
            // Leaving here closes the connection, which lets go of the ones already grabbed.
            if reply.status != GrabStatus::SUCCESS {
                return Err("another app is holding the keyboard. Close its menu and try again".into());
            }
        }
        Ok(conn)
    };
    let conn = match grab() {
        Ok(conn) => conn,
        Err(error) => {
            let _ = ready.send(Err(format!("Couldn't lock the keyboard: {error}.")));
            return;
        }
    };
    let _ = ready.send(Ok(0));
    let mut keys = Keys::default();
    let mut checked = Instant::now();
    let mut told = false;
    while !stop.load(Ordering::SeqCst) {
        let mut asked = false;
        loop {
            match conn.poll_for_event() {
                Ok(Some(Event::XinputKeyPress(e))) => {
                    asked |= keys.key(e.detail, x11_role(e.detail), true) == Verdict::Unlock;
                }
                Ok(Some(Event::XinputKeyRelease(e))) => {
                    keys.key(e.detail, x11_role(e.detail), false);
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error) => {
                    log::warn!("Keyboard lock lost the X server: {error}");
                    asked = true;
                    break;
                }
            }
        }
        if checked.elapsed() >= Duration::from_secs(2) {
            checked = Instant::now();
            asked |= screen_locked();
        }
        if asked && !told {
            told = true;
            on_end();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn run(_on_end: OnEnd, _stop: Arc<AtomicBool>, ready: mpsc::Sender<Result<u32, String>>) {
    let _ = ready.send(Err("Keyboard lock works on Windows and Linux.".into()));
}
