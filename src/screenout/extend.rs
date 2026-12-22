//! The phone as this PC's second display (`pc-display`): a monitor the size of the phone is added to the desktop and
//! shown on the phone like any display. Wayland: the screen cast portal's virtual source (GNOME 46+, KDE Plasma 6.1+),
//! sized by the reader's caps; the monitor goes when the session closes. X11: a driver's `VIRTUAL` output
//! (xf86-video-intel), turned on with a `cvt` mode named `DyskLink-WxH` right of the main output and taken off again.
//! DyskLink makes no root changes. Windows: the Virtual Display Driver, see [super::vdd].

use super::{Display, Picture, ScreenSource};

pub const ODD_SIZE: &str = "The phone asked for a display size this PC can't make.";
pub const FAILED: &str = "This PC couldn't add the extra display.";
pub const NO_WAY: &str = "This PC can't add a display for the phone: its graphics driver has no virtual output.";
/// X11: `xrandr` or `cvt` isn't installed; the window says how to get them.
pub const NO_TOOLS: &str = "This PC needs xrandr and cvt to add a display. DyskLink on the PC says how to install them.";

const MIN_SHORT: f64 = 450.0;
const MIN_LARGE_SHORT: f64 = 360.0;
const MAX_SHORT: f64 = 1440.0;
const MAX_LONG: f64 = 3840.0;

/// The monitor's size in pixels from what the phone asked for (its size in points, landscape or portrait): the
/// short side 450 to 1440 (360 to 1440 for larger text), the long side at most 3840, at most 4:1, the width a
/// multiple of 8 and the height even. None for shapes no monitor has. Same rules as the phone's.
pub fn size(width: i32, height: i32, large: bool) -> Option<(i32, i32)> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let portrait = height > width;
    let long = width.max(height) as f64;
    let short = width.min(height) as f64;
    let aspect = long / short;
    if aspect > 4.0 {
        return None;
    }
    let new_short = short.trunc().clamp(if large { MIN_LARGE_SHORT } else { MIN_SHORT }, MAX_SHORT);
    let new_long = (new_short * aspect).round();
    if new_long > MAX_LONG {
        return None;
    }
    let (w, h) = if portrait { (new_short, new_long) } else { (new_long, new_short) };
    Some((w as i32 / 8 * 8, h as i32 & !1))
}

/// Why no display can be added here, or None when there's a way.
pub fn refusal() -> Option<String> {
    #[cfg(all(target_os = "linux", feature = "gui"))]
    {
        linux::refusal()
    }
    #[cfg(all(windows, feature = "gui"))]
    {
        windows::refusal()
    }
    #[cfg(not(all(any(windows, target_os = "linux"), feature = "gui")))]
    {
        Some(NO_WAY.into())
    }
}

/// X11: the tools a second display needs aren't installed, and it may work with them.
pub fn tools_missing() -> bool {
    #[cfg(all(target_os = "linux", feature = "gui"))]
    {
        linux::tools_missing()
    }
    #[cfg(not(all(target_os = "linux", feature = "gui")))]
    {
        false
    }
}

/// Adds a monitor of [width]x[height] and returns what shows it.
pub fn open(width: i32, height: i32) -> Result<Box<dyn ScreenSource>, String> {
    #[cfg(all(target_os = "linux", feature = "gui"))]
    {
        linux::open(width, height)
    }
    #[cfg(all(windows, feature = "gui"))]
    {
        windows::open(width, height)
    }
    #[cfg(not(all(any(windows, target_os = "linux"), feature = "gui")))]
    {
        let _ = (width, height);
        Err(NO_WAY.into())
    }
}

/// Shows only the added monitor of a source that shows all of them, and removes the monitor when dropped.
#[allow(dead_code)]
struct Extra {
    inner: Box<dyn ScreenSource>,
    width: i32,
    height: i32,
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl ScreenSource for Extra {
    fn displays(&mut self) -> Vec<Display> {
        pick_extra(self.inner.displays(), self.width, self.height)
    }

    fn grab(&mut self, display: &Display, max_long: u32) -> Option<Picture> {
        self.inner.grab(display, max_long)
    }
}

impl Drop for Extra {
    fn drop(&mut self) {
        if let Some(remove) = self.on_drop.take() {
            remove();
        }
    }
}

#[allow(dead_code)]
/// The monitor of the wanted size that sits furthest right (where the new one is put), alone; none when it's gone.
fn pick_extra(displays: Vec<Display>, width: i32, height: i32) -> Vec<Display> {
    displays
        .into_iter()
        .filter(|d| d.width == width && d.height == height && !d.main)
        .max_by_key(|d| d.x)
        .into_iter()
        .collect()
}

#[cfg(all(target_os = "linux", feature = "gui"))]
mod linux {
    use super::*;
    use std::process::Command;

    fn run(program: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(program).args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// What `xrandr --query` shows of the outputs: the name, and whether something is attached.
    pub(super) fn outputs(query: &str) -> Vec<(String, bool)> {
        query
            .lines()
            .filter_map(|line| {
                let (name, rest) = line.split_once(' ')?;
                let rest = rest.trim_start();
                if rest.starts_with("connected") {
                    Some((name.to_string(), true))
                } else if rest.starts_with("disconnected") {
                    Some((name.to_string(), false))
                } else {
                    None
                }
            })
            .collect()
    }

    /// The output to add, the one to put it right of: a free `VIRTUAL` output, and the main one.
    pub(super) fn choose(query: &str) -> Option<(String, String)> {
        let all = outputs(query);
        let virt = all.iter().find(|(n, up)| n.starts_with("VIRTUAL") && !*up)?.0.clone();
        let primary = query
            .lines()
            .find(|l| l.contains(" connected primary"))
            .and_then(|l| l.split(' ').next())
            .map(str::to_string)
            .or_else(|| all.iter().find(|(n, up)| *up && !n.starts_with("VIRTUAL")).map(|(n, _)| n.clone()))?;
        Some((virt, primary))
    }

    /// The `cvt` mode line, renamed: everything after `Modeline`'s name.
    pub(super) fn mode_args(cvt: &str, name: &str) -> Option<Vec<String>> {
        let line = cvt.lines().find(|l| l.trim_start().starts_with("Modeline"))?;
        let rest = line.trim_start().strip_prefix("Modeline")?.trim_start();
        let after_name = rest.strip_prefix('"')?.split_once('"')?.1;
        let mut args = vec![name.to_string()];
        args.extend(after_name.split_whitespace().map(str::to_string));
        Some(args)
    }

    fn is_wayland() -> bool {
        std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t.eq_ignore_ascii_case("wayland"))
            || std::env::var_os("WAYLAND_DISPLAY").is_some()
    }

    pub fn refusal() -> Option<String> {
        if is_wayland() {
            return super::super::portal::virtual_refusal();
        }
        if std::env::var_os("DISPLAY").is_none() {
            return Some(NO_WAY.into());
        }
        if tools_missing() {
            return Some(NO_TOOLS.into());
        }
        if !virtual_output() {
            return Some(NO_WAY.into());
        }
        None
    }

    fn virtual_output() -> bool {
        run("xrandr", &["--query"]).is_some_and(|query| choose(&query).is_some())
    }

    /// Cheap enough for each refresh of the window: without `xrandr` it can't tell whether the driver has a virtual
    /// output, and without `cvt` alone it asks once.
    pub fn tools_missing() -> bool {
        use crate::hints::on_path;
        static VIRTUAL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if is_wayland() || std::env::var_os("DISPLAY").is_none() {
            return false;
        }
        !on_path("xrandr") || (!on_path("cvt") && *VIRTUAL.get_or_init(virtual_output))
    }

    pub fn open(width: i32, height: i32) -> Result<Box<dyn ScreenSource>, String> {
        if is_wayland() {
            return super::super::portal::open_virtual(width, height);
        }
        let query = run("xrandr", &["--query"]).ok_or(NO_WAY)?;
        let (virt, primary) = choose(&query).ok_or(NO_WAY)?;
        let name = format!("DyskLink-{width}x{height}");
        let cvt = run("cvt", &[&width.to_string(), &height.to_string(), "60"]).ok_or(FAILED)?;
        let mode = mode_args(&cvt, &name).ok_or(FAILED)?;
        let _ = Command::new("xrandr").arg("--newmode").args(&mode).status();
        let step = |args: &[&str]| Command::new("xrandr").args(args).status().is_ok_and(|s| s.success());
        if !step(&["--addmode", &virt, &name])
            || !step(&["--output", &virt, "--mode", &name, "--right-of", &primary])
        {
            let _ = step(&["--output", &virt, "--off"]);
            return Err(FAILED.into());
        }
        let inner = super::super::os::open().inspect_err(|_| {
            let _ = step(&["--output", &virt, "--off"]);
        })?;
        log::info!("EXTEND_ADDED {virt} {name}");
        let remove = move || {
            let _ = Command::new("xrandr").args(["--output", &virt, "--off"]).status();
            let _ = Command::new("xrandr").args(["--delmode", &virt, &name]).status();
            let _ = Command::new("xrandr").args(["--rmmode", &name]).status();
            log::info!("EXTEND_REMOVED {virt}");
        };
        Ok(Box::new(Extra { inner, width, height, on_drop: Some(Box::new(remove)) }))
    }
}

#[cfg(all(windows, feature = "gui"))]
mod windows {
    use super::*;
    use crate::screenout::vdd::{self, win};

    /// Listed while the switch is on and there is a driver, or one to install (opening it then says so).
    pub fn refusal() -> Option<String> {
        let possible = vdd::is_on() && (win::installed() || vdd::bundled(&win::program_dir()).is_some());
        (!possible).then(|| NO_WAY.into())
    }

    pub fn open(width: i32, height: i32) -> Result<Box<dyn ScreenSource>, String> {
        let name = vdd::add(&mut win::Windows, width, height)?;
        let _ = std::fs::write(win::marker(), &name);
        let remove = move || {
            vdd::take_off(&mut win::Windows, &name);
            let _ = std::fs::remove_file(win::marker());
            log::info!("EXTEND_REMOVED {name}");
        };
        match crate::screenout::os::open() {
            Ok(inner) => Ok(Box::new(Extra { inner, width, height, on_drop: Some(Box::new(remove)) })),
            Err(why) => {
                remove();
                Err(why)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_follow_the_phones_rules() {
        // 20:9 phone in points, landscape and portrait: short side kept (450 to 1440), width a multiple of 8.
        assert_eq!(size(412, 915, false), Some((448, 998)));
        assert_eq!(size(915, 412, false), Some((992, 450)));
        // Larger text lowers the minimum.
        assert_eq!(size(360, 800, true), Some((360, 800)));
        // Too wide, or empty.
        assert_eq!(size(400, 1800, false), None);
        assert_eq!(size(0, 800, false), None);
        // Big screens are capped at 1440 on the short side and 3840 on the long.
        assert_eq!(size(2000, 1000, false), Some((2000, 1000)));
        assert!(size(1920, 1080, false).is_some_and(|(w, h)| w % 8 == 0 && h % 2 == 0));
    }

    fn display(x: i32, w: i32, h: i32, main: bool) -> Display {
        Display { id: x as i64, name: String::new(), main, x, y: 0, width: w, height: h }
    }

    #[test]
    fn only_the_added_monitor_is_shown() {
        let all = vec![display(0, 1920, 1080, true), display(1920, 450, 1000, false)];
        let shown = pick_extra(all, 450, 1000);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].x, 1920);
        assert!(pick_extra(vec![display(0, 1920, 1080, true)], 450, 1000).is_empty());
    }

    #[cfg(all(target_os = "linux", feature = "gui"))]
    #[test]
    fn xrandr_output_is_read() {
        let query = "Screen 0: minimum 8 x 8\neDP1 connected primary 1920x1080+0+0\n   1920x1080 60.00*\nVIRTUAL1 disconnected (normal left)\nHDMI1 disconnected\n";
        assert_eq!(linux::choose(query), Some(("VIRTUAL1".into(), "eDP1".into())));
        assert_eq!(linux::choose("eDP1 connected primary 1920x1080+0+0\n"), None);
        let cvt = "# 450x1000 59.99 Hz\nModeline \"450x1000_60.00\"  30.50  450 472 520 590  1000 1003 1013 1034 -hsync +vsync\n";
        let args = linux::mode_args(cvt, "DyskLink-450x1000").unwrap();
        assert_eq!(args[0], "DyskLink-450x1000");
        assert_eq!(args[1], "30.50");
        assert_eq!(args.last().unwrap(), "+vsync");
    }
}
