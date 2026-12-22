//! Where things live on Windows and Linux, and what this computer is called. The folders are the ones the earlier
//! Kotlin build used, so pairings, settings, and history carry over.

use std::path::{Path, PathBuf};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn home() -> PathBuf {
    env("HOME")
        .or_else(|| env("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The user's home folder, where commands from phones run.
pub fn home_dir() -> Option<PathBuf> {
    env("USERPROFILE")
        .filter(|_| is_windows())
        .or_else(|| env("HOME"))
        .or_else(|| env("USERPROFILE"))
        .map(PathBuf::from)
}

/// Document scans from phones: Documents/DyskLink/Scans (the XDG documents folder on Linux).
pub fn scans_dir() -> PathBuf {
    if let Some(dir) = env("DYSKLINK_SCANS_DIR") {
        return PathBuf::from(dir);
    }
    xdg_dir("DOCUMENTS")
        .unwrap_or_else(|| home().join("Documents"))
        .join("DyskLink")
        .join("Scans")
}

pub fn is_windows() -> bool {
    cfg!(windows)
}

/// What phones are told. A Mac only runs this app while it's developed; it calls itself Linux then, because
/// "macos" would make the phone offer Mac-only features.
pub fn protocol_name() -> String {
    env("DYSKLINK_PLATFORM")
        .unwrap_or_else(|| if is_windows() { "windows" } else { "linux" }.to_string())
}

/// Pairing keys, paired phones, and settings.
pub fn data_dir() -> PathBuf {
    let dir = env("DYSKLINK_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if is_windows() {
                env("APPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home().join("AppData").join("Roaming"))
                    .join("DyskLink")
            } else if cfg!(target_os = "macos") {
                home().join("Library/Application Support/DyskLink Desktop")
            } else {
                env("XDG_CONFIG_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home().join(".config"))
                    .join("dysklink")
            }
        });
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Files from phones go to Downloads/DyskLink, as on the Mac.
pub fn downloads_dir() -> PathBuf {
    if let Some(dir) = env("DYSKLINK_DOWNLOAD_DIR") {
        return PathBuf::from(dir);
    }
    xdg_dir("DOWNLOAD")
        .unwrap_or_else(|| home().join("Downloads"))
        .join("DyskLink")
}

/// Linux desktops in other languages rename Downloads and Documents, and say where in user-dirs.dirs.
/// A folder of the user's, such as Downloads: where the desktop says on Linux, else under home.
pub fn user_dir(kind: &str, fallback: &str) -> PathBuf {
    xdg_dir(kind).unwrap_or_else(|| home().join(fallback))
}

fn xdg_dir(name: &str) -> Option<PathBuf> {
    if is_windows() || cfg!(target_os = "macos") {
        return None;
    }
    let config = env("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"));
    let text = std::fs::read_to_string(config.join("user-dirs.dirs")).ok()?;
    let prefix = format!("XDG_{name}_DIR=");
    let line = text.lines().find(|l| l.starts_with(&prefix))?;
    let path = line[prefix.len()..]
        .trim()
        .trim_matches('"')
        .replace("$HOME", &home().to_string_lossy());
    Some(PathBuf::from(path)).filter(|p| p.is_dir())
}

pub fn port() -> u16 {
    env("DYSKLINK_PORT")
        .and_then(|p| p.parse().ok())
        .unwrap_or(crate::proto::PORT)
}

/// The computer's name as people know it, such as DESKTOP-4F2K or the Linux hostname.
pub fn device_name() -> String {
    let name = env("DYSKLINK_NAME")
        .or_else(|| env("COMPUTERNAME"))
        .or_else(|| env("HOSTNAME"))
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "PC".to_string());
    name.split('.').next().unwrap_or("PC").to_string()
}

/// Such as "Windows 11" or "Ubuntu 24.04 LTS".
pub fn model() -> String {
    if is_windows() {
        return windows_name().unwrap_or_else(|| "Windows".to_string());
    }
    if cfg!(target_os = "macos") {
        return "macOS (development)".to_string();
    }
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|l| l.starts_with("PRETTY_NAME="))
                .map(|l| l["PRETTY_NAME=".len()..].trim_matches('"').to_string())
        })
        .unwrap_or_else(|| "Linux".to_string())
}

/// Windows 11 still reports 10 in its version number; build 22000 and later is 11.
fn windows_name() -> Option<String> {
    let mut command = std::process::Command::new("cmd");
    command.args(["/c", "ver"]);
    #[cfg(windows)]
    {
        // Without a console window, which would flash up as DyskLink starts.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text.split("Version ").nth(1)?.trim().trim_end_matches(']');
    let build: u32 = version.split('.').nth(2)?.parse().ok()?;
    Some(
        if build >= 22000 {
            "Windows 11"
        } else {
            "Windows 10"
        }
        .to_string(),
    )
}

/// Opens a folder or file with the system's own app.
pub fn open(path: &Path) {
    let result = if is_windows() {
        std::process::Command::new("explorer").arg(path).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(path).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(path).spawn()
    };
    if let Err(error) = result {
        log::warn!("Can't open {}: {error}", path.display());
    }
}

/// Shows a file in its folder.
pub fn reveal(path: &Path) {
    #[cfg(windows)]
    {
        // Explorer wants the quotes around the path alone; an ordinary argument would get them around "/select," too.
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn();
    }
    #[cfg(not(windows))]
    if let Some(parent) = path.parent() {
        open(parent);
    }
}

/// This PC's address on the local network, for typing it on a phone that doesn't find it: the interface the system
/// would use to reach the network. Nothing is sent. None without a network.
pub fn local_ipv4() -> Option<std::net::Ipv4Addr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // A UDP "connect" only picks the route; 192.0.2.1 is a documentation address nothing answers.
    socket.connect("192.0.2.1:9").ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// "192.168.1.5:47821", or empty without a network.
pub fn manual_address(port: u16) -> String {
    local_ipv4().map(|ip| format!("{ip}:{port}")).unwrap_or_default()
}

#[cfg(test)]
mod address_tests {
    #[test]
    fn the_address_is_empty_or_has_the_port() {
        let text = super::manual_address(47821);
        assert!(text.is_empty() || text.ends_with(":47821"));
    }
}
