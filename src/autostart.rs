//! Starts DyskLink at login, hidden in the tray: the per-user Run key on Windows, the XDG autostart folder on Linux.
//! The same places, names, and `--hidden` flag as 1.x, so a choice made there carries over.

use std::path::{Path, PathBuf};

/// The command that starts this DyskLink in the tray.
fn command(exe: &Path) -> String {
    format!("\"{}\" --hidden", exe.display())
}

/// The XDG autostart entry for [exe].
pub fn entry(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=DyskLink\nComment=Your Android phone and your PC, working together\nExec={}\nIcon=dysklink\nX-GNOME-Autostart-enabled=true\nTerminal=false\n",
        command(exe)
    )
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn desktop_file() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join(".config")
        });
    config.join("autostart").join("dysklink.desktop")
}

/// True where it can be turned on. Not on a Mac, which has DyskLink for Mac.
pub fn is_available() -> bool {
    cfg!(any(windows, target_os = "linux")) && std::env::current_exe().is_ok()
}

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn is_on() -> bool {
    #[cfg(windows)]
    {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(RUN_KEY)
            .and_then(|k| k.get_value::<String, _>("DyskLink"))
            .is_ok()
    }
    #[cfg(target_os = "linux")]
    {
        desktop_file().exists()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// Turns it on or off; the error says why it couldn't.
pub fn set(on: bool) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    #[cfg(windows)]
    {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
        if on {
            key.set_value("DyskLink", &command(&exe))
        } else {
            match key.delete_value("DyskLink") {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let file = desktop_file();
        if on {
            std::fs::create_dir_all(file.parent().expect("autostart folder"))?;
            std::fs::write(&file, entry(&exe))
        } else {
            match std::fs::remove_file(&file) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (on, exe);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Not on this system",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_matches_the_one_1x_wrote() {
        let text = entry(Path::new("/opt/dysklink/bin/DyskLink"));
        assert!(text.contains("Exec=\"/opt/dysklink/bin/DyskLink\" --hidden\n"));
        assert!(text.contains("Icon=dysklink\n"));
        assert_eq!(
            command(Path::new(
                r"C:\Users\A B\AppData\Local\DyskLink\DyskLink.exe"
            )),
            r#""C:\Users\A B\AppData\Local\DyskLink\DyskLink.exe" --hidden"#
        );
    }
}
