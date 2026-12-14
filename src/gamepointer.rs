//! The pointer on the screen, for looking with the mouse in game keys: where it is, and putting it back. Windows and
//! X11 only, in physical screen pixels; Wayland doesn't let apps read or move the pointer, so looking there holds the
//! right mouse button instead.

/// Whether the pointer can be held here.
pub fn available() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        let wayland = std::env::var("XDG_SESSION_TYPE")
            .is_ok_and(|t| t.eq_ignore_ascii_case("wayland"))
            || std::env::var_os("WAYLAND_DISPLAY").is_some();
        !wayland && std::env::var_os("DISPLAY").is_some() && x11::with(|_, _| ()).is_some()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

pub fn position() -> Option<(i32, i32)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut point = POINT { x: 0, y: 0 };
        // SAFETY: GetCursorPos writes the POINT it's given.
        (unsafe { GetCursorPos(&mut point) } != 0).then_some((point.x, point.y))
    }
    #[cfg(target_os = "linux")]
    {
        use x11rb::protocol::xproto::ConnectionExt as _;
        x11::with(|conn, root| {
            conn.query_pointer(root)
                .ok()?
                .reply()
                .ok()
                .map(|r| (i32::from(r.root_x), i32::from(r.root_y)))
        })
        .flatten()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

pub fn warp(x: i32, y: i32) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;
        // SAFETY: a plain call with two numbers.
        unsafe { SetCursorPos(x, y) };
    }
    #[cfg(target_os = "linux")]
    {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;
        let (x, y) = (x.clamp(-32768, 32767) as i16, y.clamp(-32768, 32767) as i16);
        x11::with(|conn, root| {
            let _ = conn.warp_pointer(x11rb::NONE, root, 0, 0, 0, 0, x, y);
            let _ = conn.flush();
        });
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (x, y);
    }
}

#[cfg(target_os = "linux")]
mod x11 {
    use std::cell::RefCell;
    use x11rb::connection::Connection as _;
    use x11rb::rust_connection::RustConnection;

    thread_local! {
        /// One connection for the window's thread, made on first use; None when there's no X server.
        static CONN: RefCell<Option<Option<(RustConnection, u32)>>> = const { RefCell::new(None) };
    }

    pub fn with<T>(f: impl FnOnce(&RustConnection, u32) -> T) -> Option<T> {
        CONN.with(|cell| {
            let mut cell = cell.borrow_mut();
            let conn = cell.get_or_insert_with(|| {
                let (conn, screen) = x11rb::connect(None).ok()?;
                let root = conn.setup().roots.get(screen)?.root;
                Some((conn, root))
            });
            conn.as_ref().map(|(conn, root)| f(conn, *root))
        })
    }
}
