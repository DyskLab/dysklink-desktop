//! What starts when you log in. Turning one off is what the system's own tools do, so it can be turned back on:
//! Windows marks it in `StartupApproved`, as Task Manager does; Linux hides its autostart entry for this user.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// An XDG autostart file; [system] ones are changed by a copy in the user's folder.
    Desktop { file: PathBuf, system: bool },
    /// A value of the user's `Run` key, or a file in the user's Startup folder.
    Run(String),
    Folder(String),
    /// For all users: shown, not changed.
    Machine,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub command: String,
    pub on: bool,
    pub source: Source,
}

impl Entry {
    pub fn changeable(&self) -> bool {
        self.source != Source::Machine
    }
}

fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .skip_while(|l| l.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|l| !l.trim_start().starts_with('['))
        .find_map(|l| l.strip_prefix(key)?.trim_start().strip_prefix('=').map(str::trim))
}

/// Reads an autostart file, or None when it isn't a program.
pub fn parse_desktop(text: &str, file: &Path, system: bool) -> Option<Entry> {
    let command = value(text, "Exec")?.to_string();
    let off = value(text, "Hidden") == Some("true") || value(text, "X-GNOME-Autostart-enabled") == Some("false");
    Some(Entry {
        name: value(text, "Name").map_or_else(|| file.file_stem().unwrap_or_default().to_string_lossy().into_owned(), str::to_string),
        command,
        on: !off,
        source: Source::Desktop { file: file.to_path_buf(), system },
    })
}

/// The file's text with the program turned on or off; other lines stay as they are.
pub fn set_desktop(text: &str, on: bool) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            inside = line.trim() == "[Desktop Entry]";
            out.push(line.to_string());
            if inside {
                out.push(format!("Hidden={}", !on));
            }
            continue;
        }
        let key = trimmed.split('=').next().unwrap_or_default().trim();
        if inside && (key == "Hidden" || (on && key == "X-GNOME-Autostart-enabled")) {
            continue;
        }
        out.push(line.to_string());
    }
    out.join("\n") + "\n"
}

/// Autostart entries of [user], then of [system] folders that the user's folder doesn't replace.
pub fn read_autostart(user: &Path, system: &[PathBuf]) -> Vec<Entry> {
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    let folders = std::iter::once((user, false)).chain(system.iter().map(|p| (p.as_path(), true)));
    for (folder, is_system) in folders {
        let Ok(files) = std::fs::read_dir(folder) else {
            continue;
        };
        for file in files.flatten().map(|f| f.path()) {
            let name = file.file_name().unwrap_or_default().to_os_string();
            // DyskLink's own has its switch in Settings.
            if file.extension().is_none_or(|e| e != "desktop") || name == "dysklink.desktop" || !seen.insert(name) {
                continue;
            }
            if let Some(entry) = std::fs::read_to_string(&file).ok().and_then(|t| parse_desktop(&t, &file, is_system)) {
                entries.push(entry);
            }
        }
    }
    entries.sort_by_key(|e| e.name.to_lowercase());
    entries
}

/// Turns an autostart entry on or off; a system one is copied into [user] first.
pub fn set_autostart(entry: &Entry, user: &Path, on: bool) -> std::io::Result<()> {
    let Source::Desktop { file, system } = &entry.source else {
        return Ok(());
    };
    let text = std::fs::read_to_string(file)?;
    let target = if *system {
        std::fs::create_dir_all(user)?;
        user.join(file.file_name().unwrap_or_default())
    } else {
        file.clone()
    };
    std::fs::write(target, set_desktop(&text, on))
}

/// Task Manager's mark: an odd first byte is off. No mark is on.
pub fn approved(mark: Option<&[u8]>) -> bool {
    mark.and_then(|m| m.first()).is_none_or(|b| b % 2 == 0)
}

pub fn mark(on: bool) -> Vec<u8> {
    let mut mark = vec![0; 12];
    mark[0] = if on { 2 } else { 3 };
    mark
}

#[cfg(windows)]
mod windows {
    use super::*;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_BINARY};
    use winreg::{RegKey, RegValue};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

    fn folder() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("APPDATA")?).join(r"Microsoft\Windows\Start Menu\Programs\Startup"))
    }

    fn marked(hive: winreg::HKEY, kind: &str, name: &str) -> bool {
        let value = RegKey::predef(hive)
            .open_subkey(format!(r"{APPROVED}\{kind}"))
            .and_then(|k| k.get_raw_value(name))
            .ok();
        approved(value.as_ref().map(|v| v.bytes.as_slice()))
    }

    fn run_values(hive: winreg::HKEY, path: &str) -> Vec<(String, String)> {
        let Ok(key) = RegKey::predef(hive).open_subkey_with_flags(path, KEY_READ) else {
            return Vec::new();
        };
        key.enum_values()
            .flatten()
            .filter_map(|(name, _)| {
                let command: String = key.get_value(&name).ok()?;
                Some((name, command))
            })
            .collect()
    }

    pub fn list() -> Vec<Entry> {
        let mut entries: Vec<Entry> = run_values(HKEY_CURRENT_USER, RUN)
            .into_iter()
            .filter(|(name, _)| name != "DyskLink")
            .map(|(name, command)| Entry { on: marked(HKEY_CURRENT_USER, "Run", &name), source: Source::Run(name.clone()), name, command })
            .collect();
        for file in folder().and_then(|f| std::fs::read_dir(f).ok()).into_iter().flatten().flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            entries.push(Entry {
                name: file.path().file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                command: file.path().display().to_string(),
                on: marked(HKEY_CURRENT_USER, "StartupFolder", &name),
                source: Source::Folder(name),
            });
        }
        // Task Manager keeps the marks of 32-bit programs under a name of their own.
        for (path, kind) in [(RUN, "Run"), (r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", "Run32")] {
            for (name, command) in run_values(HKEY_LOCAL_MACHINE, path) {
                entries.push(Entry { on: marked(HKEY_LOCAL_MACHINE, kind, &name), name, command, source: Source::Machine });
            }
        }
        entries
    }

    pub fn set(entry: &Entry, on: bool) -> std::io::Result<()> {
        let (kind, name) = match &entry.source {
            Source::Run(name) => ("Run", name),
            Source::Folder(name) => ("StartupFolder", name),
            _ => return Ok(()),
        };
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey_with_flags(format!(r"{APPROVED}\{kind}"), KEY_READ | KEY_WRITE)?;
        key.set_raw_value(name, &RegValue { bytes: mark(on), vtype: REG_BINARY })
    }
}

#[cfg(windows)]
pub use windows::{list, set};

#[cfg(not(windows))]
fn user_folder() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::platform::home_dir().unwrap_or_default().join(".config"))
        .join("autostart")
}

#[cfg(not(windows))]
pub fn list() -> Vec<Entry> {
    read_autostart(&user_folder(), &[PathBuf::from("/etc/xdg/autostart")])
}

#[cfg(not(windows))]
pub fn set(entry: &Entry, on: bool) -> std::io::Result<()> {
    set_autostart(entry, &user_folder(), on)
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "[Desktop Entry]\nType=Application\nName=Chat\nExec=chat --tray\nX-GNOME-Autostart-enabled=true\n[Desktop Action x]\nName=Other\n";

    #[test]
    fn autostart_is_turned_off_and_on_again() {
        let file = Path::new("chat.desktop");
        assert!(parse_desktop(APP, file, false).unwrap().on);
        let off = set_desktop(APP, false);
        assert!(off.contains("[Desktop Entry]\nHidden=true\n"), "{off}");
        assert!(!parse_desktop(&off, file, false).unwrap().on);
        assert!(parse_desktop(&set_desktop(&off, true), file, false).unwrap().on);
        assert!(off.contains("[Desktop Action x]\nName=Other"));
        assert!(parse_desktop("[Desktop Entry]\nName=Folder\n", file, false).is_none());
    }

    #[test]
    fn a_system_entry_is_changed_by_a_copy() {
        let root = std::env::temp_dir().join(format!("dyskstart-{}", uuid::Uuid::new_v4()));
        let (user, system) = (root.join("user"), root.join("system"));
        std::fs::create_dir_all(&system).unwrap();
        std::fs::write(system.join("chat.desktop"), APP).unwrap();
        let entry = &read_autostart(&user, std::slice::from_ref(&system))[0];
        set_autostart(entry, &user, false).unwrap();
        let now = read_autostart(&user, std::slice::from_ref(&system));
        assert_eq!(now.len(), 1);
        assert!(!now[0].on);
        assert_eq!(std::fs::read_to_string(system.join("chat.desktop")).unwrap(), APP);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn task_managers_marks() {
        assert!(approved(None));
        assert!(approved(Some(&mark(true))));
        assert!(!approved(Some(&mark(false))));
        assert!(approved(Some(&[6, 0])));
    }
}
