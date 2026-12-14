//! The capture of this PC's screen: GDI (BitBlt) on Windows, GetImage with RandR's monitors on X11. Neither picture
//! has the pointer in it, so it's drawn in. Wayland doesn't let apps read the screen this way.

#[allow(unused_imports)]
use super::{display_id, draw_pointer, scale, Display, Picture, ScreenSource, Shot, NO_SCREEN};

/// Why this PC's screen can't be captured, or None. Cheap enough to call when the window gets focus.
pub fn refusal() -> Option<String> {
    #[cfg(windows)]
    {
        None
    }
    #[cfg(target_os = "linux")]
    {
        if is_wayland() {
            super::portal::refusal()
        } else if std::env::var_os("DISPLAY").is_none() {
            Some(NO_SCREEN.into())
        } else {
            None
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Some("Viewing this computer's screen from a phone works on Windows and Linux.".into())
    }
}

#[cfg(target_os = "linux")]
fn is_wayland() -> bool {
    std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t.eq_ignore_ascii_case("wayland"))
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// What captures this PC's screen now, or why there's nothing.
pub fn open() -> Result<Box<dyn ScreenSource>, String> {
    if let Some(why) = refusal() {
        return Err(why);
    }
    #[cfg(windows)]
    {
        Ok(Box::new(gdi::Gdi::default()))
    }
    #[cfg(target_os = "linux")]
    {
        if is_wayland() {
            return super::portal::open();
        }
        match x11::X11::connect() {
            Ok(x) => Ok(Box::new(x)),
            Err(error) => {
                log::warn!("SCREEN_OUT no X server: {error:#}");
                Err(NO_SCREEN.into())
            }
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err(NO_SCREEN.into())
    }
}

/// [shot] of [display] scaled to [max_long], with the pointer drawn where it is on the desktop.
#[allow(dead_code)]
fn picture(
    shot: &Shot,
    display: &Display,
    pointer: Option<(i32, i32)>,
    max_long: u32,
) -> Option<Picture> {
    let mut picture = scale(shot, max_long)?;
    if let Some((px, py)) = pointer.filter(|_| display.width > 0 && display.height > 0) {
        let x = (px - display.x) as f64 * picture.width as f64 / display.width as f64;
        let y = (py - display.y) as f64 * picture.height as f64 / display.height as f64;
        draw_pointer(&mut picture, x, y);
    }
    Some(picture)
}

/// "Display 2 (2560×1440)", as the phone lists them, with ", main" left to the `main` flag.
#[allow(dead_code)]
fn name(index: usize, width: i32, height: i32) -> String {
    format!("Display {} ({width}×{height})", index + 1)
}

#[cfg(windows)]
mod gdi {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{BOOL, LPARAM, POINT, RECT, TRUE};
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
        GdiFlush, GetDC, GetMonitorInfoW, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO,
        MONITORINFOEXW, SRCCOPY,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, MONITORINFOF_PRIMARY};

    /// A memory bitmap kept between pictures of the same size.
    struct Buffer {
        dc: HDC,
        bitmap: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u8,
        width: i32,
        height: i32,
    }

    impl Drop for Buffer {
        fn drop(&mut self) {
            // SAFETY: the objects were made by this Buffer and are released once.
            unsafe {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bitmap);
                DeleteDC(self.dc);
            }
        }
    }

    #[derive(Default)]
    pub struct Gdi {
        buffer: Option<Buffer>,
    }

    // SAFETY: the GDI objects are only used from the thread that owns the Gdi at a time; GDI allows that.
    unsafe impl Send for Gdi {}

    unsafe extern "system" fn each(
        monitor: HMONITOR,
        _dc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: data is the Vec passed to EnumDisplayMonitors below, alive for the call.
        let list = unsafe { &mut *(data as *mut Vec<HMONITOR>) };
        list.push(monitor);
        TRUE
    }

    fn buffer(screen: HDC, width: i32, height: i32) -> Option<Buffer> {
        // SAFETY: plain GDI calls; every object made is owned by the Buffer, or released on failure.
        unsafe {
            let dc = CreateCompatibleDC(screen);
            if dc.is_null() {
                return None;
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative: top row first.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut core::ffi::c_void = null_mut();
            let bitmap = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            Some(Buffer {
                dc,
                bitmap,
                old,
                bits: bits as *mut u8,
                width,
                height,
            })
        }
    }

    impl ScreenSource for Gdi {
        fn displays(&mut self) -> Vec<Display> {
            let mut monitors: Vec<HMONITOR> = Vec::new();
            // SAFETY: the callback only pushes into the Vec, which outlives the call.
            unsafe {
                EnumDisplayMonitors(
                    null_mut(),
                    null(),
                    Some(each),
                    &mut monitors as *mut Vec<HMONITOR> as LPARAM,
                )
            };
            monitors
                .into_iter()
                .enumerate()
                .filter_map(|(i, monitor)| {
                    // SAFETY: a zeroed MONITORINFOEXW with its size set, which the call fills in.
                    let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
                    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
                    if unsafe {
                        GetMonitorInfoW(
                            monitor,
                            &mut info as *mut MONITORINFOEXW as *mut MONITORINFO,
                        )
                    } == 0
                    {
                        return None;
                    }
                    let rect = info.monitorInfo.rcMonitor;
                    let end = info
                        .szDevice
                        .iter()
                        .position(|c| *c == 0)
                        .unwrap_or(info.szDevice.len());
                    let device = String::from_utf16_lossy(&info.szDevice[..end]);
                    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
                    Some(Display {
                        id: display_id(&device),
                        name: name(i, width, height),
                        main: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                        x: rect.left,
                        y: rect.top,
                        width,
                        height,
                    })
                })
                .collect()
        }

        fn grab(&mut self, display: &Display, max_long: u32) -> Option<Picture> {
            let (width, height) = (display.width, display.height);
            if width <= 0 || height <= 0 {
                return None;
            }
            // SAFETY: the screen DC is released below; the buffer is ours.
            let screen = unsafe { GetDC(null_mut()) };
            if screen.is_null() {
                return None;
            }
            if self
                .buffer
                .as_ref()
                .is_none_or(|b| b.width != width || b.height != height)
            {
                self.buffer = None;
                self.buffer = buffer(screen, width, height);
            }
            let copied = self.buffer.as_ref().is_some_and(|b| {
                // SAFETY: both DCs are valid; the bitmap is width × height.
                unsafe {
                    BitBlt(
                        b.dc,
                        0,
                        0,
                        width,
                        height,
                        screen,
                        display.x,
                        display.y,
                        SRCCOPY | CAPTUREBLT,
                    ) != 0
                }
            });
            // SAFETY: the DC from GetDC above.
            unsafe {
                ReleaseDC(null_mut(), screen);
                GdiFlush();
            }
            let b = self.buffer.as_ref().filter(|_| copied)?;
            // SAFETY: the DIB section holds width × height pixels of 4 bytes, rows packed (32 bits are always aligned).
            let bgra =
                unsafe { std::slice::from_raw_parts(b.bits, width as usize * height as usize * 4) };
            let shot = Shot {
                width: width as u32,
                height: height as u32,
                stride: width as usize * 4,
                bgra,
            };
            let mut at = POINT { x: 0, y: 0 };
            // SAFETY: a POINT the call fills in.
            let pointer = (unsafe { GetCursorPos(&mut at) } != 0).then_some((at.x, at.y));
            picture(&shot, display, pointer, max_long)
        }
    }
}

#[cfg(target_os = "linux")]
mod x11 {
    use super::*;
    use anyhow::{bail, Result};
    use x11rb::connection::Connection;
    use x11rb::protocol::randr::ConnectionExt as _;
    use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, ImageOrder};
    use x11rb::rust_connection::RustConnection;

    pub struct X11 {
        conn: RustConnection,
        root: u32,
        /// The root window's depth, and its pixels' bits and row padding.
        depth: u8,
        bits: u8,
        pad: u8,
    }

    impl X11 {
        pub fn connect() -> Result<X11> {
            let (conn, screen) = x11rb::connect(None)?;
            let setup = conn.setup();
            let Some(root) = setup.roots.get(screen) else {
                bail!("no screen {screen}")
            };
            let depth = root.root_depth;
            let Some(format) = setup.pixmap_formats.iter().find(|f| f.depth == depth) else {
                bail!("no format for depth {depth}")
            };
            if setup.image_byte_order != ImageOrder::LSB_FIRST
                || format.bits_per_pixel != 32
                || depth < 24
            {
                bail!(
                    "pixels of {} bits at depth {depth}, {:?}",
                    format.bits_per_pixel,
                    setup.image_byte_order
                );
            }
            let (root, bits, pad) = (root.root, format.bits_per_pixel, format.scanline_pad);
            Ok(X11 {
                conn,
                root,
                depth,
                bits,
                pad,
            })
        }

        fn whole_screen(&self) -> Vec<Display> {
            let Some(screen) = self.conn.setup().roots.iter().find(|s| s.root == self.root) else {
                return Vec::new();
            };
            let (width, height) = (
                screen.width_in_pixels as i32,
                screen.height_in_pixels as i32,
            );
            vec![Display {
                id: display_id("screen"),
                name: name(0, width, height),
                main: true,
                x: 0,
                y: 0,
                width,
                height,
            }]
        }
    }

    impl ScreenSource for X11 {
        fn displays(&mut self) -> Vec<Display> {
            let monitors = self
                .conn
                .randr_get_monitors(self.root, true)
                .ok()
                .and_then(|c| c.reply().ok());
            let Some(monitors) = monitors.filter(|m| !m.monitors.is_empty()) else {
                return self.whole_screen();
            };
            monitors
                .monitors
                .iter()
                .enumerate()
                .map(|(i, m)| {
                    let label = self
                        .conn
                        .get_atom_name(m.name)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .map(|r| String::from_utf8_lossy(&r.name).into_owned())
                        .unwrap_or_else(|| format!("{}", m.name));
                    let (width, height) = (m.width as i32, m.height as i32);
                    Display {
                        id: display_id(&label),
                        name: name(i, width, height),
                        main: m.primary,
                        x: m.x as i32,
                        y: m.y as i32,
                        width,
                        height,
                    }
                })
                .collect()
        }

        fn grab(&mut self, display: &Display, max_long: u32) -> Option<Picture> {
            let (width, height) = (
                u16::try_from(display.width).ok()?,
                u16::try_from(display.height).ok()?,
            );
            if width == 0 || height == 0 {
                return None;
            }
            let (x, y) = (
                i16::try_from(display.x).ok()?,
                i16::try_from(display.y).ok()?,
            );
            let image = self
                .conn
                .get_image(ImageFormat::Z_PIXMAP, self.root, x, y, width, height, !0)
                .ok()?
                .reply()
                .ok()?;
            if image.depth != self.depth {
                return None;
            }
            let pad = self.pad.max(8) as usize;
            let stride = (width as usize * self.bits as usize).div_ceil(pad) * pad / 8;
            let shot = Shot {
                width: width as u32,
                height: height as u32,
                stride,
                bgra: &image.data,
            };
            let pointer = self
                .conn
                .query_pointer(self.root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|p| (p.root_x as i32, p.root_y as i32));
            picture(&shot, display, pointer, max_long)
        }
    }
}
