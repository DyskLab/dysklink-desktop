//! `settings.properties` in the data folder, the file the Kotlin build kept its switches in. Lines this build doesn't
//! know are kept as they are, so settings of features that aren't ported yet survive.

use std::path::PathBuf;
use std::sync::Mutex;

pub struct Settings {
    path: PathBuf,
    lines: Mutex<Vec<String>>,
}

fn key_of(line: &str) -> Option<&str> {
    let line = line.trim_start();
    if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
        return None;
    }
    let end = line.find(['=', ':']).unwrap_or(line.len());
    Some(line[..end].trim())
}

impl Settings {
    pub fn load(path: PathBuf) -> Settings {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        Settings {
            path,
            lines: Mutex::new(text.lines().map(str::to_string).collect()),
        }
    }

    pub fn string(&self, key: &str) -> Option<String> {
        let lines = self.lines.lock().unwrap();
        let line = lines.iter().rev().find(|l| key_of(l) == Some(key))?;
        let start = line.find(['=', ':'])? + 1;
        Some(line[start..].trim().to_string())
    }

    pub fn bool(&self, key: &str, default: bool) -> bool {
        match self.string(key).as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => default,
        }
    }

    pub fn set(&self, key: &str, value: &str) {
        let mut lines = self.lines.lock().unwrap();
        lines.retain(|l| key_of(l) != Some(key));
        lines.push(format!("{key}={value}"));
        let text = lines.join("\n") + "\n";
        if let Err(error) = std::fs::write(&self.path, text) {
            log::warn!("Couldn't save the settings: {error}");
        }
    }

    pub fn set_bool(&self, key: &str, value: bool) {
        self.set(key, if value { "true" } else { "false" });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_it_doesnt_know() {
        let path = std::env::temp_dir().join(format!(
            "dysklink-settings-{}.properties",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(
            &path,
            "#Mon Dec 08\nclipboard=false\ngameKeys.profile=a\\:b\n",
        )
        .unwrap();
        let settings = Settings::load(path.clone());
        assert!(!settings.bool("clipboard", true));
        assert!(settings.bool("closeToTray", true));
        settings.set_bool("clipboard", true);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("gameKeys.profile=a\\:b"));
        assert!(text.contains("clipboard=true"));
        assert!(!text.contains("clipboard=false"));
        std::fs::remove_file(&path).unwrap();
    }
}
