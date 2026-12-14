//! Phones over a USB cable, as on the Mac and in 1.x. With USB debugging on, `adb reverse` gives the phone a port on
//! 127.0.0.1 (47823) that leads to this PC, and the phone uses it instead of Wi-Fi while the cable is in. Connections
//! that come in on loopback are the cable ones. adb runs on a thread of its own, never on the window's.

use crate::platform;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The port phones dial on their own loopback; `adb reverse` leads it here.
pub const USB_PORT: u16 = 47823;
pub const FAST_INTERVAL: Duration = Duration::from_secs(4);
pub const SLOW_INTERVAL: Duration = Duration::from_secs(30);
/// How long after the last phone was seen polling stays quick.
const RECENT: Duration = Duration::from_secs(120);
/// The reverse port is lost when the adb server restarts, so it's checked again this often.
const RECHECK: Duration = Duration::from_secs(20);
const TIMEOUT: Duration = Duration::from_secs(10);
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// A phone as `adb devices -l` lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct AdbDevice {
    pub serial: String,
    /// "device" when ready, "unauthorized" before the phone allows this PC, or "offline".
    pub state: String,
    pub model: String,
}

impl AdbDevice {
    pub fn ready(&self) -> bool {
        self.state == "device"
    }

    /// What to do about a phone that isn't ready.
    pub fn help(&self) -> Option<&'static str> {
        match self.state.as_str() {
            "device" => None,
            "unauthorized" => Some("Unlock the phone and tap Allow on the USB debugging prompt. Tick Always allow from this computer to skip it next time."),
            "offline" => Some("adb can't talk to the phone. Unplug the cable and plug it in again, or turn USB debugging off and on."),
            _ => Some("Unplug the cable and plug it in again."),
        }
    }
}

/// Reads `adb devices -l`, with Windows line ends too.
pub fn parse_devices(output: &str) -> Vec<AdbDevice> {
    output
        .lines()
        .filter_map(|raw| {
            let line = raw.trim_end_matches('\r');
            if line.starts_with("List of") || line.starts_with('*') || line.starts_with("adb ") {
                return None;
            }
            let parts: Vec<&str> = line.split([' ', '\t']).filter(|p| !p.is_empty()).collect();
            if parts.len() < 2 {
                return None;
            }
            let model = parts
                .iter()
                .find_map(|p| p.strip_prefix("model:"))
                .unwrap_or("")
                .replace('_', " ");
            Some(AdbDevice {
                serial: parts[0].into(),
                state: parts[1].into(),
                model,
            })
        })
        .collect()
}

/// True when `adb reverse --list` already leads the USB port to this PC's [port].
pub fn has_reverse(output: &str, port: u16) -> bool {
    let (from, to) = (format!("tcp:{USB_PORT}"), format!("tcp:{port}"));
    output.lines().any(|line| {
        let parts: Vec<&str> = line.split([' ', '\t']).filter(|p| !p.is_empty()).collect();
        parts.windows(2).any(|w| w[0] == from && w[1] == to)
    })
}

/// Quick while a phone is plugged in or was a moment ago; otherwise every 30 seconds.
pub fn interval(since_device: Duration) -> Duration {
    if since_device < RECENT {
        FAST_INTERVAL
    } else {
        SLOW_INTERVAL
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Os {
    Windows,
    Linux,
    Mac,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        }
    }
}

/// The adb a download puts in [data_dir].
pub fn downloaded(data_dir: &Path, os: Os) -> PathBuf {
    data_dir
        .join("platform-tools")
        .join(if os == Os::Windows { "adb.exe" } else { "adb" })
}

/// Places to look for adb, first to last: the Android SDK, the system's packages, the PATH, then a download.
pub fn candidates(
    os: Os,
    env: &dyn Fn(&str) -> Option<String>,
    home: &Path,
    data_dir: &Path,
) -> Vec<PathBuf> {
    let exe = if os == Os::Windows { "adb.exe" } else { "adb" };
    let env = |k: &str| env(k).filter(|v| !v.trim().is_empty());
    let mut list: Vec<PathBuf> = Vec::new();
    for key in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(sdk) = env(key) {
            list.push(Path::new(&sdk).join("platform-tools").join(exe));
        }
    }
    match os {
        Os::Windows => {
            if let Some(local) = env("LOCALAPPDATA") {
                list.push(
                    Path::new(&local)
                        .join("Android")
                        .join("Sdk")
                        .join("platform-tools")
                        .join(exe),
                );
            }
        }
        Os::Linux => {
            list.push(
                home.join("Android")
                    .join("Sdk")
                    .join("platform-tools")
                    .join(exe),
            );
            // Debian and Ubuntu's adb, Fedora and Arch's android-tools.
            list.push("/usr/bin/adb".into());
            list.push("/usr/lib/android-sdk/platform-tools/adb".into());
        }
        Os::Mac => {
            list.push(home.join("Library/Android/sdk/platform-tools").join(exe));
            list.push("/opt/homebrew/bin/adb".into());
            list.push("/usr/local/bin/adb".into());
        }
    }
    if let Some(path) = env("PATH") {
        let separator = if os == Os::Windows { ';' } else { ':' };
        for dir in path
            .split(separator)
            .map(|d| d.trim().trim_matches('"'))
            .filter(|d| !d.is_empty())
        {
            list.push(Path::new(dir).join(exe));
        }
    }
    list.push(downloaded(data_dir, os));
    let mut seen = std::collections::HashSet::new();
    list.retain(|p| seen.insert(p.clone()));
    list
}

pub fn find(data_dir: &Path) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    candidates(Os::current(), &|k| std::env::var(k).ok(), &home, data_dir)
        .into_iter()
        .find(|p| is_program(p))
}

fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Runs adb and returns what it printed, or None when it failed or took too long.
pub trait AdbRunner: Send + Sync {
    fn run(&self, adb: &Path, args: &[&str], timeout: Duration) -> Option<String>;
}

/// adb as a process: errors thrown away, output read on its own thread, killed after the timeout.
pub struct ProcessAdb;

impl AdbRunner for ProcessAdb {
    fn run(&self, adb: &Path, args: &[&str], timeout: Duration) -> Option<String> {
        let mut command = Command::new(adb);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().ok()?;
        let mut stdout = child.stdout.take()?;
        // The adb server that `start-server` leaves running can hold the pipe open, so the reader isn't waited on.
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            let _ = send.send(text);
        });
        let until = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(30)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        };
        let text = receive
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_default();
        status.success().then_some(text)
    }
}

/// What the USB card shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsbState {
    pub enabled: bool,
    pub adb: Option<PathBuf>,
    pub devices: Vec<AdbDevice>,
    pub downloading: bool,
    /// From 0 to 1 while the size is known.
    pub progress: Option<f32>,
    pub download_error: Option<String>,
}

struct Inner {
    state: UsbState,
    /// Serials that have the reverse port.
    forwarded: Vec<String>,
    last_list_check: Option<Instant>,
    last_device_seen: Option<Instant>,
    server_started: Option<PathBuf>,
}

pub struct UsbBridge {
    port: u16,
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    data_dir: PathBuf,
    runner: Box<dyn AdbRunner>,
    finder: Box<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    inner: Mutex<Inner>,
    /// One adb round at a time: a poll, or taking the reverse ports away.
    adb_lock: Mutex<()>,
    changed: Box<dyn Fn() + Send + Sync>,
    /// Called once the cable ports are taken away, so phones on the cable are hung up on and come back over Wi-Fi.
    turned_off: Box<dyn Fn() + Send + Sync>,
    polling: AtomicBool,
}

impl UsbBridge {
    pub fn new(
        port: u16,
        data_dir: PathBuf,
        enabled: bool,
        changed: impl Fn() + Send + Sync + 'static,
        turned_off: impl Fn() + Send + Sync + 'static,
    ) -> Arc<UsbBridge> {
        let dir = data_dir.clone();
        Self::with(
            port,
            data_dir,
            enabled,
            Box::new(ProcessAdb),
            Box::new(move || find(&dir)),
            Box::new(changed),
            Box::new(turned_off),
        )
    }

    pub fn with(
        port: u16,
        data_dir: PathBuf,
        enabled: bool,
        runner: Box<dyn AdbRunner>,
        finder: Box<dyn Fn() -> Option<PathBuf> + Send + Sync>,
        changed: Box<dyn Fn() + Send + Sync>,
        turned_off: Box<dyn Fn() + Send + Sync>,
    ) -> Arc<UsbBridge> {
        Arc::new(UsbBridge {
            port,
            data_dir,
            runner,
            finder,
            inner: Mutex::new(Inner {
                state: UsbState {
                    enabled,
                    ..Default::default()
                },
                forwarded: Vec::new(),
                last_list_check: None,
                last_device_seen: None,
                server_started: None,
            }),
            adb_lock: Mutex::new(()),
            changed,
            turned_off,
            polling: AtomicBool::new(false),
        })
    }

    pub fn state(&self) -> UsbState {
        self.inner.lock().unwrap().state.clone()
    }

    fn update(&self, change: impl FnOnce(&mut UsbState)) {
        let changed = {
            let mut inner = self.inner.lock().unwrap();
            let before = inner.state.clone();
            change(&mut inner.state);
            inner.state != before
        };
        if changed {
            (self.changed)();
        }
    }

    pub fn start(self: &Arc<Self>) {
        if self.state().enabled {
            self.start_polling();
        }
    }

    fn start_polling(self: &Arc<Self>) {
        if self.polling.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("dysklink-usb".into())
            .spawn(move || loop {
                let Some(bridge) = me.upgrade() else { return };
                if !bridge.state().enabled {
                    bridge.polling.store(false, Ordering::SeqCst);
                    return;
                }
                bridge.poll();
                let since = bridge
                    .inner
                    .lock()
                    .unwrap()
                    .last_device_seen
                    .map_or(Duration::MAX, |t| t.elapsed());
                drop(bridge);
                // Short naps, so turning USB off or a new adb is noticed soon.
                let until = Instant::now() + interval(since);
                let mut naps = 0u32;
                while Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(250));
                    naps += 1;
                    match me.upgrade() {
                        Some(b) if b.state().enabled => {
                            // An adb installed meanwhile is looked for every 2 seconds.
                            if naps.is_multiple_of(8)
                                && b.state().adb.is_none()
                                && (b.finder)().is_some()
                            {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
            })
            .expect("usb thread");
    }

    /// One check: lists the phones and gives each ready one the reverse port.
    pub fn poll(&self) {
        let _round = self.adb_lock.lock().unwrap();
        if !self.state().enabled {
            return;
        }
        let adb = (self.finder)();
        self.update(|s| s.adb = adb.clone());
        let Some(adb) = adb else { return };
        let start_server = self.inner.lock().unwrap().server_started.as_ref() != Some(&adb);
        if start_server {
            // Starting adb's server can take a while; it stays running after DyskLink quits, as on the Mac.
            self.runner.run(&adb, &["start-server"], START_TIMEOUT);
            self.inner.lock().unwrap().server_started = Some(adb.clone());
        }
        let recheck = {
            let mut inner = self.inner.lock().unwrap();
            let due = inner.last_list_check.is_none_or(|t| t.elapsed() > RECHECK);
            if due {
                inner.last_list_check = Some(Instant::now());
            }
            due
        };
        let found = parse_devices(
            &self
                .runner
                .run(&adb, &["devices", "-l"], TIMEOUT)
                .unwrap_or_default(),
        );
        let known = self.inner.lock().unwrap().forwarded.clone();
        let mut now_forwarded = Vec::new();
        let usb_port = format!("tcp:{USB_PORT}");
        let pc_port = format!("tcp:{}", self.port);
        for device in found.iter().filter(|d| d.ready()) {
            if known.contains(&device.serial) && !recheck {
                now_forwarded.push(device.serial.clone());
                continue;
            }
            let list = self
                .runner
                .run(&adb, &["-s", &device.serial, "reverse", "--list"], TIMEOUT)
                .unwrap_or_default();
            if has_reverse(&list, self.port)
                || self
                    .runner
                    .run(
                        &adb,
                        &["-s", &device.serial, "reverse", &usb_port, &pc_port],
                        TIMEOUT,
                    )
                    .is_some()
            {
                if !known.contains(&device.serial) {
                    log::info!("USB_FORWARD {}", device.serial);
                }
                now_forwarded.push(device.serial.clone());
            }
        }
        if !self.state().enabled {
            return;
        }
        {
            let mut inner = self.inner.lock().unwrap();
            inner.forwarded = now_forwarded;
            if !found.is_empty() {
                inner.last_device_seen = Some(Instant::now());
            }
        }
        self.update(|s| s.devices = found);
    }

    /// A check now, off the caller's thread; for when the window gets focus.
    pub fn poll_soon(self: &Arc<Self>) {
        if self.state().enabled {
            let me = self.clone();
            std::thread::spawn(move || me.poll());
        }
    }

    pub fn set_enabled(self: &Arc<Self>, on: bool) {
        if self.state().enabled == on {
            return;
        }
        self.update(|s| s.enabled = on);
        if on {
            self.start_polling();
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            {
                let _round = me.adb_lock.lock().unwrap();
                // Phones keep the reverse port only while this PC wants them on the cable.
                let (adb, serials) = {
                    let inner = me.inner.lock().unwrap();
                    (inner.state.adb.clone(), inner.forwarded.clone())
                };
                if me.state().enabled {
                    return;
                }
                if let Some(adb) = adb {
                    for serial in &serials {
                        me.runner.run(
                            &adb,
                            &[
                                "-s",
                                serial,
                                "reverse",
                                "--remove",
                                &format!("tcp:{USB_PORT}"),
                            ],
                            TIMEOUT,
                        );
                    }
                }
                me.inner.lock().unwrap().forwarded.clear();
                me.update(|s| s.devices.clear());
            }
            (me.turned_off)();
        });
    }

    /// Serials that have the reverse port now.
    pub fn forwarded(&self) -> Vec<String> {
        self.inner.lock().unwrap().forwarded.clone()
    }

    /// Fetches Google's platform tools into DyskLink's folder, for PCs without Android Studio or an adb package.
    #[cfg(feature = "gui")]
    pub fn download_adb(self: &Arc<Self>) {
        let mut already = false;
        self.update(|s| {
            already = s.downloading;
            if !already {
                s.downloading = true;
                s.progress = None;
                s.download_error = None;
            }
        });
        if already {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let os = Os::current();
            let result = download::fetch(&download::url(os), &me.data_dir, os, &|p| {
                me.update(|s| s.progress = p)
            });
            match result {
                Ok(adb) => me.update(|s| s.adb = Some(adb)),
                Err(error) => {
                    log::warn!("adb download failed: {error}");
                    me.update(|s| {
                        s.download_error = Some(format!("Couldn't download the tools: {error}"))
                    });
                }
            }
            me.update(|s| {
                s.downloading = false;
                s.progress = None;
            });
        });
    }
}

/// Google's platform tools, unpacked into DyskLink's folder.
#[cfg(feature = "gui")]
pub mod download {
    use super::Os;
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};

    /// Platform tools are about 15 MB zipped and 40 MB unpacked; well above, so a newer version still fits.
    const MAX_ZIP: u64 = 200 * 1024 * 1024;
    const MAX_UNPACKED: u64 = 600 * 1024 * 1024;

    pub fn url(os: Os) -> String {
        let name = match os {
            Os::Windows => "windows",
            Os::Mac => "darwin",
            Os::Linux => "linux",
        };
        format!("https://dl.google.com/android/repository/platform-tools-latest-{name}.zip")
    }

    pub fn fetch(
        url: &str,
        data_dir: &Path,
        os: Os,
        progress: &dyn Fn(Option<f32>),
    ) -> anyhow::Result<PathBuf> {
        std::fs::create_dir_all(data_dir)?;
        let zip_path = data_dir.join("platform-tools-download.zip");
        let result = (|| {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_connect(Some(std::time::Duration::from_secs(15)))
                .build()
                .into();
            let mut response = agent.get(url).call()?;
            let total = response.body().content_length().unwrap_or(0);
            let mut reader = response.body_mut().with_config().limit(MAX_ZIP).reader();
            let mut file = std::fs::File::create(&zip_path)?;
            let mut buffer = vec![0; 64 * 1024];
            let (mut done, mut shown) = (0u64, u64::MAX);
            loop {
                let read = reader.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                file.write_all(&buffer[..read])?;
                done += read as u64;
                if total > 0 && done * 100 / total != shown {
                    shown = done * 100 / total;
                    progress(Some(done as f32 / total as f32));
                }
            }
            file.sync_all()?;
            install(&zip_path, data_dir, os)
        })();
        let _ = std::fs::remove_file(&zip_path);
        result
    }

    /// Unpacks [zip] (with a platform-tools folder inside) over [data_dir]/platform-tools, and returns adb.
    pub fn install(zip: &Path, data_dir: &Path, os: Os) -> anyhow::Result<PathBuf> {
        let staging = data_dir.join("platform-tools-unpacking");
        let _ = std::fs::remove_dir_all(&staging);
        let result = (|| {
            unzip(std::fs::File::open(zip)?, &staging)?;
            let unpacked = staging.join("platform-tools");
            let exe = if os == Os::Windows { "adb.exe" } else { "adb" };
            anyhow::ensure!(unpacked.join(exe).is_file(), "adb isn't in the download");
            let target = data_dir.join("platform-tools");
            let _ = std::fs::remove_dir_all(&target);
            std::fs::rename(&unpacked, &target)?;
            Ok(target.join(exe))
        })();
        let _ = std::fs::remove_dir_all(&staging);
        result
    }

    /// Unpacks a zip into [target], refusing any entry that would land outside it.
    pub fn unzip(file: std::fs::File, target: &Path) -> anyhow::Result<()> {
        let mut archive = zip::ZipArchive::new(file)?;
        std::fs::create_dir_all(target)?;
        let mut written = 0u64;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            let Some(relative) = entry.enclosed_name() else {
                anyhow::bail!("the download has a file outside its folder");
            };
            let path = target.join(relative);
            if entry.is_dir() {
                std::fs::create_dir_all(&path)?;
                continue;
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut out = std::fs::File::create(&path)?;
            written += std::io::copy(
                &mut (&mut entry).take(MAX_UNPACKED - written.min(MAX_UNPACKED) + 1),
                &mut out,
            )?;
            anyhow::ensure!(
                written <= MAX_UNPACKED,
                "the download unpacks bigger than expected"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
            }
        }
        Ok(())
    }
}

/// The setting key, as 1.x kept it.
pub const SETTING: &str = "usb";

/// Help when a plugged-in phone doesn't show up: drivers on Windows, udev rules on Linux.
pub fn help() -> &'static str {
    if platform::is_windows() {
        "Phone not showing up? Windows may need the phone maker's USB driver (the Google USB Driver for Pixel phones). \
         Also check that the cable carries data, not only charging."
    } else {
        "Phone not showing up? Linux may need udev rules: install android-sdk-platform-tools-common on Debian and Ubuntu, \
         or android-udev-rules on Arch and Fedora, and add yourself to the plugdev group, then log in again."
    }
}

/// The line under the USB switch.
pub fn status(state: &UsbState, connected_over_usb: bool) -> &'static str {
    if !state.enabled {
        "Off. Phones connect over Wi-Fi only."
    } else if connected_over_usb {
        "Everything goes through the cable now: faster files and a steadier connection. Unplug to go back to Wi-Fi."
    } else if state.adb.is_none() {
        "Needs Android's adb tool on this PC. Download it once below, or install Android platform tools."
    } else if state.devices.iter().any(|d| d.state == "unauthorized") {
        "A phone is plugged in. Tap Allow on the phone's USB debugging prompt."
    } else if state.devices.iter().any(AdbDevice::ready) {
        "Phone found on USB. Open DyskLink on the phone; it switches to the cable within a few seconds."
    } else {
        "Plug the phone in with a cable and turn on USB debugging (Settings, Developer options) for a faster, steadier connection."
    }
}

/// Where else to get adb.
pub fn install_hint() -> &'static str {
    if platform::is_windows() {
        "Or install Android Studio, or SDK Platform Tools from developer.android.com."
    } else {
        "Or install the adb package: android-tools-adb on Debian and Ubuntu, android-tools on Arch and Fedora."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_adb_output() {
        let out = "List of devices attached\r\n0A1B2C3D4E5F6G7        device usb:1-1 product:Pixel_8 model:Pixel_8 device:x transport_id:3\r\n\
                   ZX9YW8VU7TS6RQ5P       unauthorized usb:1-2 transport_id:4\r\n* daemon started successfully\n";
        let devices = parse_devices(out);
        assert_eq!(devices.len(), 2);
        assert!(devices[0].ready());
        assert_eq!(devices[0].model, "Pixel 8");
        assert_eq!(devices[1].state, "unauthorized");
        assert!(devices[1].help().unwrap().contains("Allow"));
        assert!(has_reverse("UsbFfs tcp:47823 tcp:47821\n", 47821));
        assert!(!has_reverse("UsbFfs tcp:47823 tcp:47821\n", 47996));
        assert_eq!(interval(Duration::from_secs(5)), FAST_INTERVAL);
        assert_eq!(interval(Duration::MAX), SLOW_INTERVAL);
    }

    #[test]
    fn says_what_to_do_next() {
        let mut state = UsbState {
            enabled: false,
            ..Default::default()
        };
        assert!(status(&state, false).starts_with("Off"));
        state.enabled = true;
        assert!(status(&state, false).contains("adb"));
        state.adb = Some("/usr/bin/adb".into());
        assert!(status(&state, false).starts_with("Plug"));
        state.devices = parse_devices("A unauthorized\n");
        assert!(status(&state, false).contains("Allow"));
        state.devices = parse_devices("A device\n");
        assert!(status(&state, false).starts_with("Phone found"));
        assert!(status(&state, true).contains("cable now"));
    }

    #[cfg(feature = "gui")]
    #[test]
    fn unpacks_the_tools_and_refuses_paths_outside() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("dysklink-usb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, entries: &[&str]| {
            let path = dir.join(name);
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for entry in entries {
                zip.start_file(*entry, options).unwrap();
                zip.write_all(b"tool").unwrap();
            }
            zip.finish().unwrap();
            path
        };
        let good = write(
            "good.zip",
            &[
                "platform-tools/adb",
                "platform-tools/adb.exe",
                "platform-tools/lib/x.so",
            ],
        );
        let adb = download::install(&good, &dir, Os::current()).unwrap();
        assert!(adb.is_file());
        assert_eq!(adb, downloaded(&dir, Os::current()));
        assert!(!dir.join("platform-tools-unpacking").exists());
        let evil = write("evil.zip", &["platform-tools/adb", "../escaped"]);
        assert!(download::install(&evil, &dir, Os::current()).is_err());
        assert!(!dir.parent().unwrap().join("escaped").exists());
        assert!(
            adb.is_file(),
            "a failed download keeps the tools already there"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn looks_for_adb_in_the_usual_places() {
        let env = |k: &str| match k {
            "ANDROID_HOME" => Some(r"C:\sdk".to_string()),
            "LOCALAPPDATA" => Some(r"C:\Users\a\AppData\Local".to_string()),
            "PATH" => Some(r#"C:\bin;"C:\tools""#.to_string()),
            _ => None,
        };
        let list = candidates(
            Os::Windows,
            &env,
            Path::new(r"C:\Users\a"),
            Path::new(r"C:\data"),
        );
        let names: Vec<String> = list.iter().map(|p| p.display().to_string()).collect();
        assert!(names[0].starts_with(r"C:\sdk"));
        assert!(names.last().unwrap().contains("platform-tools"));
        assert!(names.iter().all(|n| n.ends_with("adb.exe")));
        let linux = candidates(
            Os::Linux,
            &|_| None,
            Path::new("/home/a"),
            Path::new("/data"),
        );
        assert!(linux.contains(&PathBuf::from("/usr/bin/adb")));
    }

    /// Asks a real adb for its phones only; nothing on the phones changes. `cargo test -- --ignored real_adb`.
    #[test]
    #[ignore]
    fn real_adb_lists_phones() {
        let adb = find(&std::env::temp_dir()).expect("adb");
        ProcessAdb.run(&adb, &["start-server"], START_TIMEOUT);
        let out = ProcessAdb
            .run(&adb, &["devices", "-l"], TIMEOUT)
            .expect("adb devices");
        println!("{:?}", parse_devices(&out));
        assert!(ProcessAdb
            .run(&adb, &["no-such-command"], TIMEOUT)
            .is_none());
    }

    /// A fake adb: records the calls, answers `devices -l` and `reverse --list` from what's set.
    struct FakeAdb {
        devices: Mutex<String>,
        reverse: Mutex<String>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl AdbRunner for FakeAdb {
        fn run(&self, _adb: &Path, args: &[&str], _timeout: Duration) -> Option<String> {
            self.calls.lock().unwrap().push(args.join(" "));
            match args {
                ["devices", "-l"] => Some(self.devices.lock().unwrap().clone()),
                [_, _, "reverse", "--list"] => Some(self.reverse.lock().unwrap().clone()),
                _ => Some(String::new()),
            }
        }
    }

    #[test]
    fn gives_ready_phones_the_reverse_port_and_takes_it_back() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let fake = FakeAdb {
            devices: Mutex::new(
                "List of devices attached\nA device model:Pixel_8\nB unauthorized\n".into(),
            ),
            reverse: Mutex::new(String::new()),
            calls: calls.clone(),
        };
        let off = Arc::new(AtomicBool::new(false));
        let o = off.clone();
        let bridge = UsbBridge::with(
            47821,
            std::env::temp_dir(),
            true,
            Box::new(fake),
            Box::new(|| Some(PathBuf::from("/fake/adb"))),
            Box::new(|| {}),
            Box::new(move || o.store(true, Ordering::SeqCst)),
        );
        bridge.poll();
        assert_eq!(bridge.forwarded(), vec!["A".to_string()]);
        assert_eq!(bridge.state().devices.len(), 2);
        assert_eq!(bridge.state().devices[0].model, "Pixel 8");
        let log = calls.lock().unwrap().clone();
        assert_eq!(log[0], "start-server");
        assert!(log.contains(&"-s A reverse tcp:47823 tcp:47821".to_string()));
        assert!(
            !log.iter().any(|c| c.starts_with("-s B")),
            "an unauthorized phone gets nothing"
        );

        // A second poll soon after doesn't ask again.
        calls.lock().unwrap().clear();
        bridge.poll();
        assert_eq!(
            calls.lock().unwrap().clone(),
            vec!["devices -l".to_string()]
        );

        bridge.set_enabled(false);
        let until = Instant::now() + Duration::from_secs(5);
        while !off.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(off.load(Ordering::SeqCst));
        assert!(calls
            .lock()
            .unwrap()
            .contains(&"-s A reverse --remove tcp:47823".to_string()));
        assert!(bridge.forwarded().is_empty());
        assert!(bridge.state().devices.is_empty());
    }
}
