//! The second display on Windows, which only an indirect display driver can add. DyskLink uses the open-source,
//! signed Virtual Display Driver (github.com/VirtualDrivers/Virtual-Display-Driver, MIT) as DyskLink 1.x did: the MSI
//! carries it in `vdd\` beside the program with nefcon (github.com/nefarius/nefcon, MIT), and nothing is installed
//! until the user asks, which Windows then confirms as administrator. The driver reads
//! `C:\VirtualDisplayDriver\vdd_settings.xml` and reads it again on `RELOAD_DRIVER` through its pipe; the first
//! resolution there is the monitor's preferred one. Between uses the monitor is taken off the desktop, so Windows
//! doesn't extend onto a screen nobody sees. The switch for all of it is off by default.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The "Second display" switch.
pub static ON: AtomicBool = AtomicBool::new(false);

pub const HARDWARE_ID: &str = r"Root\MttVDD";
pub const DISPLAY_CLASS: &str = "4D36E968-E325-11CE-BFC1-08002BE10318";
pub const CONFIG_DIR: &str = r"C:\VirtualDisplayDriver";
const SETTINGS: &str = "vdd_settings.xml";
#[cfg(all(windows, feature = "gui"))]
const PIPE: &str = r"\\.\pipe\MTTVirtualDisplayPipe";
const ADAPTER: &str = "Virtual Display Driver";

pub const NOT_INSTALLED: &str = "Install the virtual display driver on the PC first: DyskLink, Second display.";
const CANT_WRITE: &str = "DyskLink can't change the virtual display's size. Remove the driver in DyskLink on the PC, then install it again.";
const NO_ANSWER: &str = "The virtual display driver didn't answer. Restart the PC, or install the driver again from DyskLink.";
const NO_MODE: &str = "The virtual display didn't offer the phone's size.";
const NOT_ON: &str = "Windows didn't turn on the extra display.";

/// Whether a display belongs to the driver, by its adapter's name or hardware ID.
pub fn is_ours(adapter: &str, device_id: &str) -> bool {
    adapter.eq_ignore_ascii_case(ADAPTER) || device_id.to_ascii_lowercase().contains("mttvdd")
}

/// The folder with the driver and nefcon, in a copy that carries them.
pub fn bundled(program_dir: &Path) -> Option<PathBuf> {
    let dir = program_dir.join("vdd");
    (dir.join("nefconw.exe").is_file() && dir.join("VirtualDisplayDriver").join("MttVDD.inf").is_file()).then_some(dir)
}

/// The text with the first `<tag>…</tag>` replaced, or None without one.
fn replace_element(text: &str, tag: &str, with: &str) -> Option<String> {
    let start = text.find(&format!("<{tag}>"))?;
    let close = format!("</{tag}>");
    let end = start + text[start..].find(&close)? + close.len();
    Some(format!("{}{with}{}", &text[..start], &text[end..]))
}

const TEMPLATE: &str = "<?xml version='1.0' encoding='utf-8'?>
<vdd_settings>
    <monitors>
        <count>1</count>
    </monitors>
    <gpu>
        <friendlyname>default</friendlyname>
    </gpu>
    <global>
        <g_refresh_rate>60</g_refresh_rate>
    </global>
    <resolutions>
    </resolutions>
    <options>
        <CustomEdid>false</CustomEdid>
        <PreventSpoof>false</PreventSpoof>
        <EdidCeaOverride>false</EdidCeaOverride>
        <HardwareCursor>true</HardwareCursor>
        <SDR10bit>false</SDR10bit>
        <HDRPlus>false</HDRPlus>
        <logging>false</logging>
        <debuglogging>false</debuglogging>
    </options>
</vdd_settings>
";

/// The settings file with one monitor and the phone's size as its only resolution; everything else is kept. One
/// refresh rate, so the list of modes stays one size.
pub fn settings(existing: Option<&str>, width: i32, height: i32) -> String {
    let base = existing.filter(|t| t.contains("<vdd_settings>") && t.contains("</vdd_settings>")).unwrap_or(TEMPLATE);
    let resolutions = format!(
        "<resolutions>\n        <resolution>\n            <width>{width}</width>\n            <height>{height}</height>\n            <refresh_rate>60</refresh_rate>\n        </resolution>\n    </resolutions>"
    );
    let mut out = replace_element(base, "count", "<count>1</count>").unwrap_or_else(|| base.to_string());
    out = replace_element(&out, "resolutions", &resolutions)
        .unwrap_or_else(|| out.replace("</vdd_settings>", &format!("    {resolutions}\n</vdd_settings>")));
    let global = "<global>\n        <g_refresh_rate>60</g_refresh_rate>\n    </global>";
    replace_element(&out, "global", global).unwrap_or(out)
}

/// A PowerShell single-quoted string. PowerShell also ends one at the typographic single quotes, which a user name can
/// hold, so those are doubled too.
pub fn quote(text: &str) -> String {
    let mut out = String::from("'");
    for c in text.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

const CERTS: &str = "$cat = Join-Path $driver 'mttvdd.cat'
$certs = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2Collection
$certs.Import([System.IO.File]::ReadAllBytes($cat))
$store = New-Object System.Security.Cryptography.X509Certificates.X509Store('TrustedPublisher', 'LocalMachine')
$store.Open('ReadWrite')";

/// Runs nefconw.exe with [args] (PowerShell expressions) and leaves its exit code in `$code`. It's a windowed program,
/// which `&` doesn't wait for. 3010 is done, with a restart asked for.
fn nefcon(args: &[&str]) -> String {
    let args = args.iter().map(|a| format!("('\"' + {a} + '\"')")).collect::<Vec<_>>().join(", ");
    format!(
        "$p = Start-Process -FilePath (Join-Path $src 'nefconw.exe') -ArgumentList {args} -Wait -PassThru\n\
         $code = $p.ExitCode\n\
         if ($code -eq 3010) {{ $code = 0 }}"
    )
}

/// The script run as administrator: the driver project's own silent-install steps, from the bundled files.
pub fn install_script(dir: &str, sid: Option<&str>) -> String {
    let mut lines = vec![
        "$ErrorActionPreference = 'Stop'".to_string(),
        format!("$src = {}", quote(dir)),
        "$driver = Join-Path $src 'VirtualDisplayDriver'".to_string(),
        CERTS.to_string(),
        "foreach ($c in $certs) { $store.Add($c) }".to_string(),
        "$store.Close()".to_string(),
        format!("$conf = {}", quote(CONFIG_DIR)),
        "New-Item -ItemType Directory -Force -Path $conf | Out-Null".to_string(),
        format!("$settings = Join-Path $conf '{SETTINGS}'"),
        format!(
            "if (-not (Test-Path $settings)) {{ Set-Content -LiteralPath $settings -Encoding UTF8 -Value {} }}",
            quote(&settings(None, 1280, 720))
        ),
    ];
    // Only this user may change the size afterwards, without administrator rights each time.
    let valid = |s: &&str| s.starts_with("S-1-") && s[4..].chars().all(|c| c.is_ascii_digit() || c == '-');
    if let Some(sid) = sid.filter(valid) {
        lines.push(format!("& icacls $conf /grant '*{sid}:(OI)(CI)M' | Out-Null"));
    }
    lines.push(nefcon(&["'install'", "(Join-Path $driver 'MttVDD.inf')", &format!("'{HARDWARE_ID}'")]));
    lines.push("exit $code".to_string());
    lines.join("\n") + "\n"
}

pub fn remove_script(dir: &str) -> String {
    [
        format!("$src = {}", quote(dir)),
        "$driver = Join-Path $src 'VirtualDisplayDriver'".to_string(),
        nefcon(&[
            "'--remove-device-node'",
            "'--hardware-id'",
            &format!("'{HARDWARE_ID}'"),
            "'--class-guid'",
            &format!("'{DISPLAY_CLASS}'"),
        ]),
        CERTS.to_string(),
        "foreach ($c in $certs) { $store.Remove($c) }".to_string(),
        "$store.Close()".to_string(),
        "exit $code".to_string(),
    ]
    .join("\n")
        + "\n"
}

/// The line that runs the script file as administrator and waits for it.
pub fn elevated(script: &str) -> String {
    // The double quotes keep a path with spaces whole on the elevated PowerShell's command line.
    let file = quote(&format!("\"{script}\""));
    format!("$p = Start-Process powershell -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File',{file} -Verb RunAs -Wait -PassThru; exit $p.ExitCode")
}

/// One display as Windows lists it: `\\.\DISPLAYn`, its adapter's name and ID, and whether it's on the desktop.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub name: String,
    pub adapter: String,
    pub device_id: String,
    pub attached: bool,
}

/// What adding a monitor needs from Windows, so the steps can be tried anywhere.
pub trait System {
    fn sources(&mut self) -> Vec<Source>;
    /// A display's place and size now; None when it's off the desktop.
    fn current(&mut self, name: &str) -> Option<(i32, i32, i32, i32)>;
    fn has_mode(&mut self, name: &str, width: i32, height: i32) -> bool;
    /// Puts a display on the desktop there; 0 × 0 takes it off.
    fn place(&mut self, name: &str, x: i32, y: i32, width: i32, height: i32) -> bool;
    fn read_settings(&mut self) -> Option<String>;
    fn write_settings(&mut self, text: &str) -> bool;
    fn reload(&mut self) -> bool;
    fn sleep(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// The driver's display: the one on the desktop, else any.
pub fn source(system: &mut dyn System) -> Option<Source> {
    let ours: Vec<Source> = system.sources().into_iter().filter(|s| is_ours(&s.adapter, &s.device_id)).collect();
    ours.iter().find(|s| s.attached).or(ours.first()).cloned()
}

/// Where a new monitor goes: right of the rightmost one, level with it.
fn right_of(desktop: &[(i32, i32, i32, i32)]) -> (i32, i32) {
    desktop.iter().map(|&(x, y, w, _)| (x + w, y)).max_by_key(|p| p.0).unwrap_or((0, 0))
}

/// Puts the driver's monitor on the desktop at that size, and returns its name.
pub fn add(system: &mut dyn System, width: i32, height: i32) -> Result<String, String> {
    let first = source(system).ok_or(NOT_INSTALLED)?;
    let before = system.read_settings();
    let wanted = settings(before.as_deref(), width, height);
    if before.as_deref() != Some(wanted.as_str()) {
        if !system.write_settings(&wanted) {
            return Err(CANT_WRITE.into());
        }
        if !system.reload() {
            return Err(NO_ANSWER.into());
        }
    } else if !system.has_mode(&first.name, width, height) {
        // The file is right but the driver hasn't read it since.
        system.reload();
    }
    // The driver comes back with the new mode a moment later, maybe under another name.
    let mut found = None;
    for _ in 0..40 {
        found = source(system).filter(|s| system.has_mode(&s.name, width, height));
        if found.is_some() {
            break;
        }
        system.sleep(Duration::from_millis(250));
    }
    let name = found.ok_or(NO_MODE)?.name;
    let others: Vec<String> =
        system.sources().into_iter().filter(|s| s.attached && s.name != name).map(|s| s.name).collect();
    let desktop: Vec<_> = others.iter().filter_map(|n| system.current(n)).collect();
    let (x, y) = right_of(&desktop);
    if !system.place(&name, x, y, width, height) {
        return Err(NOT_ON.into());
    }
    Ok(name)
}

pub fn take_off(system: &mut dyn System, name: &str) {
    system.place(name, 0, 0, 0, 0);
}

pub fn is_on() -> bool {
    ON.load(Ordering::SeqCst)
}

#[cfg(all(windows, feature = "gui"))]
pub mod win {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplaySettingsExW, CDS_NORESET, CDS_UPDATEREGISTRY,
        DEVMODEW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT,
        DM_PELSWIDTH, DM_POSITION, ENUM_CURRENT_SETTINGS,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn text(wide: &[u16]) -> String {
        String::from_utf16_lossy(&wide[..wide.iter().position(|c| *c == 0).unwrap_or(wide.len())])
    }

    fn mode(name: &str, index: u32) -> Option<DEVMODEW> {
        let name = wide(name);
        // SAFETY: a zeroed DEVMODEW with its size set, which the call fills in.
        let mut mode: DEVMODEW = unsafe { std::mem::zeroed() };
        mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        (unsafe { EnumDisplaySettingsExW(name.as_ptr(), index, &mut mode, 0) } != 0).then_some(mode)
    }

    pub struct Windows;

    impl System for Windows {
        fn sources(&mut self) -> Vec<Source> {
            let mut out = Vec::new();
            for index in 0..64 {
                // SAFETY: a zeroed DISPLAY_DEVICEW with its size set, which the call fills in.
                let mut device: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
                device.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
                if unsafe { EnumDisplayDevicesW(null(), index, &mut device, 0) } == 0 {
                    break;
                }
                out.push(Source {
                    name: text(&device.DeviceName),
                    adapter: text(&device.DeviceString),
                    device_id: text(&device.DeviceID),
                    attached: device.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0,
                });
            }
            out
        }

        fn current(&mut self, name: &str) -> Option<(i32, i32, i32, i32)> {
            let m = mode(name, ENUM_CURRENT_SETTINGS)?;
            // SAFETY: for a display, this arm of the union is the position.
            let at = unsafe { m.Anonymous1.Anonymous2.dmPosition };
            (m.dmPelsWidth > 0).then_some((at.x, at.y, m.dmPelsWidth as i32, m.dmPelsHeight as i32))
        }

        fn has_mode(&mut self, name: &str, width: i32, height: i32) -> bool {
            (0..2000)
                .map_while(|i| mode(name, i))
                .any(|m| m.dmPelsWidth as i32 == width && m.dmPelsHeight as i32 == height)
        }

        fn place(&mut self, name: &str, x: i32, y: i32, width: i32, height: i32) -> bool {
            let device = wide(name);
            // SAFETY: a zeroed DEVMODEW with its size set; only the named fields are read by Windows.
            let mut m: DEVMODEW = unsafe { std::mem::zeroed() };
            m.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            m.dmFields = DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT;
            m.Anonymous1.Anonymous2.dmPosition.x = x;
            m.Anonymous1.Anonymous2.dmPosition.y = y;
            m.dmPelsWidth = width as u32;
            m.dmPelsHeight = height as u32;
            // SAFETY: the name and the mode are valid for both calls; the second applies what the first stored.
            let (staged, applied) = unsafe {
                (
                    ChangeDisplaySettingsExW(device.as_ptr(), &m, null_mut(), CDS_UPDATEREGISTRY | CDS_NORESET, null()),
                    ChangeDisplaySettingsExW(null(), null(), null_mut(), 0, null()),
                )
            };
            if staged != DISP_CHANGE_SUCCESSFUL || applied != DISP_CHANGE_SUCCESSFUL {
                log::warn!("EXTEND_PLACE {name} gave {staged}, {applied}");
            }
            staged == DISP_CHANGE_SUCCESSFUL && applied == DISP_CHANGE_SUCCESSFUL
        }

        fn read_settings(&mut self) -> Option<String> {
            let text = std::fs::read_to_string(Path::new(CONFIG_DIR).join(SETTINGS)).ok()?;
            // PowerShell writes a byte order mark.
            Some(text.trim_start_matches('\u{feff}').to_string())
        }

        fn write_settings(&mut self, text: &str) -> bool {
            std::fs::write(Path::new(CONFIG_DIR).join(SETTINGS), text).is_ok()
        }

        /// The pipe takes UTF-16 text, as the driver reads it.
        fn reload(&mut self) -> bool {
            use std::io::Write;
            let message: Vec<u8> = "RELOAD_DRIVER".encode_utf16().flat_map(u16::to_le_bytes).collect();
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(PIPE)
                .and_then(|mut pipe| pipe.write_all(&message))
                .is_ok()
        }
    }

    pub fn program_dir() -> PathBuf {
        std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
    }

    pub fn installed() -> bool {
        source(&mut Windows).is_some()
    }

    /// Says DyskLink put the monitor on the desktop, so a crash doesn't leave it there.
    pub fn marker() -> PathBuf {
        crate::platform::data_dir().join("second-display")
    }

    /// At start: a monitor left on the desktop because DyskLink was closed while extending comes off.
    pub fn tidy_up() {
        let Ok(left) = std::fs::read_to_string(marker()) else {
            return;
        };
        if let Some(found) = source(&mut Windows).filter(|s| s.attached && s.name == left.trim()) {
            take_off(&mut Windows, &found.name);
        }
        let _ = std::fs::remove_file(marker());
    }

    fn user_sid() -> Option<String> {
        let out = Command::new("whoami")
            .args(["/user", "/fo", "csv", "/nh"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let line = String::from_utf8_lossy(&out.stdout).into_owned();
        line.trim().rsplit(',').next().map(|s| s.trim_matches('"').to_string())
    }

    /// Installs or removes the driver; Windows asks for an administrator first. False when that failed or was
    /// declined. Takes a while: not for the window's thread.
    pub fn change_driver(dir: &Path, remove: bool) -> bool {
        let script = std::env::temp_dir().join(format!("dysklink-vdd-{}.ps1", uuid::Uuid::new_v4()));
        let dir = dir.display().to_string();
        let body = if remove { remove_script(&dir) } else { install_script(&dir, user_sid().as_deref()) };
        // With a byte order mark, or Windows PowerShell 5.1 garbles a non-ASCII path in it.
        if std::fs::write(&script, format!("\u{feff}{body}")).is_err() {
            return false;
        }
        // Base64 of UTF-16, so nothing on the command line needs quoting.
        let command: Vec<u8> =
            elevated(&script.display().to_string()).encode_utf16().flat_map(u16::to_le_bytes).collect();
        let status = Command::new("powershell")
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", &crate::proto::b64_encode(&command)])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        let _ = std::fs::remove_file(script);
        let done = status.as_ref().is_ok_and(|s| s.success());
        if !done {
            log::warn!("EXTEND_DRIVER remove={remove} failed: {status:?}");
        } else if !remove {
            // Windows extends onto a new monitor by itself: take it off until a phone asks.
            for _ in 0..20 {
                if let Some(found) = source(&mut Windows) {
                    if found.attached {
                        take_off(&mut Windows, &found.name);
                    }
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phones_size_becomes_the_only_resolution() {
        let new = settings(None, 992, 450);
        assert!(new.contains("<width>992</width>") && new.contains("<height>450</height>"));
        let own = "<vdd_settings><monitors><count>3</count></monitors><gpu>x</gpu><resolutions><resolution><width>800</width></resolution></resolutions><options><logging>true</logging></options></vdd_settings>";
        let out = settings(Some(own), 448, 998);
        assert!(out.contains("<count>1</count>") && out.contains("<gpu>x</gpu>") && out.contains("<logging>true</logging>"));
        assert!(!out.contains("800") && out.matches("<resolution>").count() == 1);
        // Writing it again changes nothing, and junk is replaced.
        assert_eq!(settings(Some(&out), 448, 998), out);
        assert_eq!(settings(Some("junk"), 992, 450), new);
    }

    #[test]
    fn scripts_quote_paths_and_take_only_a_real_sid() {
        assert_eq!(quote("a'b\u{2019}c"), "'a''b\u{2019}\u{2019}c'");
        let script = install_script(r"C:\Users\O'Neil\vdd", Some("S-1-5-21-1"));
        assert!(script.contains(r"$src = 'C:\Users\O''Neil\vdd'"));
        assert!(script.contains("*S-1-5-21-1:(OI)(CI)M"));
        assert!(!install_script("x", Some("S-1-5'; calc; '")).contains("icacls"));
        assert!(remove_script("x").contains(DISPLAY_CLASS));
        // Both wait for the installer and answer with its result.
        for script in [script, remove_script("x")] {
            assert!(script.contains("-Wait -PassThru\n$code = $p.ExitCode\n"), "{script}");
            assert!(script.ends_with("exit $code\n") && !script.contains("LASTEXITCODE"));
        }
    }

    #[derive(Default)]
    struct Fake {
        sources: Vec<Source>,
        file: Option<String>,
        modes: (i32, i32),
        reloads: u32,
        placed: Vec<(String, i32, i32, i32, i32)>,
    }

    impl System for Fake {
        fn sources(&mut self) -> Vec<Source> {
            self.sources.clone()
        }
        fn current(&mut self, _name: &str) -> Option<(i32, i32, i32, i32)> {
            Some((0, 0, 1920, 1080))
        }
        fn has_mode(&mut self, _name: &str, width: i32, height: i32) -> bool {
            self.modes == (width, height)
        }
        fn place(&mut self, name: &str, x: i32, y: i32, width: i32, height: i32) -> bool {
            self.placed.push((name.into(), x, y, width, height));
            true
        }
        fn read_settings(&mut self) -> Option<String> {
            self.file.clone()
        }
        fn write_settings(&mut self, text: &str) -> bool {
            self.file = Some(text.into());
            true
        }
        fn reload(&mut self) -> bool {
            self.reloads += 1;
            self.modes = (992, 450);
            true
        }
        fn sleep(&mut self, _time: Duration) {}
    }

    #[test]
    fn the_monitor_is_added_right_of_the_others() {
        let display = |name: &str, adapter: &str, attached| Source {
            name: name.into(),
            adapter: adapter.into(),
            device_id: String::new(),
            attached,
        };
        let mut fake = Fake { sources: vec![display("1", "Intel", true)], ..Default::default() };
        assert_eq!(add(&mut fake, 992, 450), Err(NOT_INSTALLED.into()));
        fake.sources.push(display("2", "Virtual Display Driver", false));
        assert_eq!(add(&mut fake, 992, 450), Ok("2".into()));
        assert_eq!(fake.placed, [("2".to_string(), 1920, 0, 992, 450)]);
        // The same size again needs no reload; a size the driver never offers is refused.
        assert_eq!(add(&mut fake, 992, 450), Ok("2".into()));
        assert_eq!(fake.reloads, 1);
        assert_eq!(add(&mut fake, 448, 998), Err(NO_MODE.into()));
    }
}
