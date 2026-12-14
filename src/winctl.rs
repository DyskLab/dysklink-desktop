//! Finding and moving the windows of other programs: Win32 on Windows, `wmctrl` on X11. Wayland doesn't let a
//! program move other programs' windows, so there it is refused with the reason.

use dysklink::tidy::{Rect, Win};

#[allow(dead_code)]
pub const NO_WAYLAND: &str = "On Wayland the desktop decides where windows go, so DyskLink can't move them. Use your desktop's own tiling, or log in with an X11 session.";
#[allow(dead_code)]
pub const NO_WMCTRL: &str = "Moving windows needs wmctrl. Install it: sudo apt install wmctrl (Debian, Ubuntu), sudo dnf install wmctrl (Fedora), or sudo pacman -S wmctrl (Arch).";

/// Why windows can't be moved here, or None. Cheap enough to call when the window gets focus.
pub fn refusal() -> Option<String> {
    #[cfg(windows)]
    {
        None
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t.eq_ignore_ascii_case("wayland"))
            || std::env::var_os("WAYLAND_DISPLAY").is_some()
        {
            Some(NO_WAYLAND.into())
        } else if !dysklink::hints::on_path("wmctrl") {
            Some(NO_WMCTRL.into())
        } else {
            None
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Some("Tidying windows works on Windows and Linux.".into())
    }
}

/// The open windows worth moving, without DyskLink's own.
pub fn list() -> Vec<Win> {
    #[cfg(windows)]
    {
        win::list()
    }
    #[cfg(target_os = "linux")]
    {
        let out = run("wmctrl", &["-lGx"]);
        dysklink::tidy::parse_wmctrl_list(&out)
            .into_iter()
            .filter(|w| !w.app.eq_ignore_ascii_case("dysklink"))
            .collect()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

/// The usable area (no taskbar or panel) of each display, the main one first.
pub fn areas() -> Vec<Rect> {
    #[cfg(windows)]
    {
        win::areas()
    }
    #[cfg(target_os = "linux")]
    {
        let panel = dysklink::tidy::parse_wmctrl_area(&run("wmctrl", &["-d"]));
        let mut displays = dysklink::screenout::os::open().map(|mut s| s.displays()).unwrap_or_default();
        displays.sort_by_key(|d| !d.main);
        let mut areas: Vec<Rect> = displays.iter().map(|d| Rect::new(d.x, d.y, d.width, d.height)).collect();
        // The work area is for the whole desktop; on one screen it is the main display minus the panels.
        let screens = areas.len();
        if let (Some(first), Some(wa)) = (areas.first_mut(), panel) {
            if screens <= 1 || first.contains((wa.x + 1, wa.y + 1)) {
                let (x, y) = (first.x.max(wa.x), first.y.max(wa.y));
                let right = (first.x + first.w).min(wa.x + wa.w);
                let bottom = (first.y + first.h).min(wa.y + wa.h);
                if right > x && bottom > y {
                    *first = Rect::new(x, y, right - x, bottom - y);
                }
            }
        }
        if areas.is_empty() {
            areas.extend(panel);
        }
        areas
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

/// Moves [window] to [to]. A maximised window is restored first, or it wouldn't move.
pub fn place(window: &Win, to: Rect) -> bool {
    #[cfg(windows)]
    {
        win::place(window, to)
    }
    #[cfg(target_os = "linux")]
    {
        let _ = run("wmctrl", &["-i", "-r", &window.id, "-b", "remove,maximized_vert,maximized_horz,fullscreen"]);
        let geometry = format!("0,{},{},{},{}", to.x, to.y, to.w, to.h);
        std::process::Command::new("wmctrl")
            .args(["-i", "-r", &window.id, "-e", &geometry])
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (window, to);
        false
    }
}

/// Brings [window] to the front.
pub fn raise(window: &Win) {
    #[cfg(windows)]
    win::raise(window);
    #[cfg(target_os = "linux")]
    {
        let _ = run("wmctrl", &["-i", "-a", &window.id]);
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = window;
}

#[cfg(target_os = "linux")]
fn run(program: &str, args: &[&str]) -> String {
    std::process::Command::new(program)
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

#[cfg(windows)]
mod win {
    use super::{Rect, Win};
    use windows_sys::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, RECT, TRUE};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed, SetForegroundWindow, SetWindowPos, ShowWindow,
        GWL_EXSTYLE, GW_OWNER, MONITORINFOF_PRIMARY, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE, WS_EX_TOOLWINDOW,
    };

    fn process_name(hwnd: HWND) -> String {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return String::new();
            }
            let mut buffer = [0u16; 520];
            let mut length = buffer.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length);
            CloseHandle(handle);
            if ok == 0 {
                return String::new();
            }
            let path = String::from_utf16_lossy(&buffer[..length as usize]);
            let file = path.rsplit(['\\', '/']).next().unwrap_or(&path);
            file.strip_suffix(".exe").unwrap_or(file).to_string()
        }
    }

    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> BOOL {
        let out = &mut *(found as *mut Vec<Win>);
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
            return TRUE;
        }
        if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0 {
            return TRUE;
        }
        let length = GetWindowTextLengthW(hwnd);
        if length <= 0 {
            return TRUE;
        }
        let mut text = vec![0u16; length as usize + 1];
        let read = GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32);
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        if read <= 0 || GetWindowRect(hwnd, &mut r) == 0 || r.right - r.left < 50 || r.bottom - r.top < 50 {
            return TRUE;
        }
        let app = process_name(hwnd);
        if app.eq_ignore_ascii_case("dysklink") || app.eq_ignore_ascii_case("TextInputHost") {
            return TRUE;
        }
        out.push(Win {
            id: (hwnd as usize).to_string(),
            title: String::from_utf16_lossy(&text[..read as usize]),
            app,
            rect: Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top),
        });
        TRUE
    }

    pub fn list() -> Vec<Win> {
        let mut out: Vec<Win> = Vec::new();
        unsafe { EnumWindows(Some(each), &mut out as *mut Vec<Win> as LPARAM) };
        out
    }

    unsafe extern "system" fn each_monitor(m: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
        let out = &mut *(found as *mut Vec<(bool, Rect)>);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(m, &mut info) != 0 {
            let w = info.rcWork;
            out.push((
                info.dwFlags & MONITORINFOF_PRIMARY != 0,
                Rect::new(w.left, w.top, w.right - w.left, w.bottom - w.top),
            ));
        }
        TRUE
    }

    pub fn areas() -> Vec<Rect> {
        let mut found: Vec<(bool, Rect)> = Vec::new();
        unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(each_monitor), &mut found as *mut _ as LPARAM) };
        found.sort_by_key(|(primary, _)| !primary);
        found.into_iter().map(|(_, r)| r).collect()
    }

    fn handle(window: &Win) -> HWND {
        window.id.parse::<usize>().unwrap_or(0) as HWND
    }

    pub fn place(window: &Win, to: Rect) -> bool {
        let hwnd = handle(window);
        unsafe {
            if IsZoomed(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetWindowPos(hwnd, std::ptr::null_mut(), to.x, to.y, to.w, to.h, SWP_NOZORDER | SWP_NOACTIVATE) != 0
        }
    }

    pub fn raise(window: &Win) {
        unsafe { SetForegroundWindow(handle(window)) };
    }
}
