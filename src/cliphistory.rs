//! What was copied on this PC, kept only in this user's data folder (`clipboard-history.json`, readable by this user
//! alone). Text that looks like a password is never recorded. Pinned entries stay and don't count toward the limit.
//! Same rules as the Mac's clipboard history; copied pictures are not kept here yet.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The longest text kept, in bytes.
pub const MAX_TEXT_BYTES: usize = 1_048_576;
pub const DEFAULT_MAX: usize = 200;
/// What the limit can be; 0 is no limit.
pub const CHOICES: [usize; 7] = [50, 100, 200, 500, 1000, 5000, 0];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: u64,
    pub text: String,
    /// Milliseconds since 1970.
    pub at: u64,
    #[serde(default)]
    pub pinned: bool,
}

pub struct History {
    entries: Vec<Entry>,
    max: usize,
    file: Option<PathBuf>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// One unbroken word of 8 to 128 characters that mixes at least three of lowercase, uppercase, digits, and symbols.
/// Links, email addresses, file paths, and UUIDs don't count.
pub fn looks_like_password(text: &str) -> bool {
    let value = text.trim();
    let length = value.chars().count();
    if !(8..=128).contains(&length) || value.chars().any(char::is_whitespace) {
        return false;
    }
    if value.contains("://") || value.starts_with('/') || value.starts_with("~/") || value.starts_with("www.") {
        return false;
    }
    if is_windows_path(value) || is_email(value) || is_uuid(value) {
        return false;
    }
    let classes = [
        value.chars().any(char::is_lowercase),
        value.chars().any(char::is_uppercase),
        value.chars().any(|c| c.is_numeric()),
        value.chars().any(|c| !c.is_alphanumeric()),
    ];
    classes.iter().filter(|c| **c).count() >= 3
}

/// `C:\Users\...`, `C:/Users/...`, or `\\server\share`.
fn is_windows_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    let drive = bytes.len() > 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/');
    let share = value.strip_prefix(r"\\").is_some_and(|rest| rest.split_once('\\').is_some_and(|(server, _)| !server.is_empty()));
    drive || share
}

fn is_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    let Some((_, tld)) = domain.rsplit_once('.') else {
        return false;
    };
    !local.is_empty()
        && !domain.contains('@')
        && tld.len() >= 2
        && tld.chars().all(|c| c.is_ascii_alphabetic())
        && domain.len() > tld.len() + 1
}

fn is_uuid(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    parts.len() == 5
        && [8, 4, 4, 4, 12].iter().zip(&parts).all(|(n, p)| p.len() == *n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

impl History {
    /// An empty history that isn't saved (for tests).
    pub fn in_memory(max: usize) -> History {
        History { entries: Vec::new(), max, file: None }
    }

    pub fn load(file: PathBuf, max: usize) -> History {
        let entries: Vec<Entry> = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut history = History { entries, max, file: Some(file) };
        history.trim();
        history
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn max(&self) -> usize {
        self.max
    }

    pub fn set_max(&mut self, max: usize) {
        if CHOICES.contains(&max) {
            self.max = max;
            self.trim();
            self.save();
        }
    }

    /// Records a copy: it goes to the top, keeping its pin if it was there before. False when it isn't kept (empty,
    /// too long, or like a password).
    pub fn add(&mut self, text: &str) -> bool {
        if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES || looks_like_password(text) {
            return false;
        }
        let pinned = match self.entries.iter().position(|e| e.text == text) {
            Some(i) => self.entries.remove(i).pinned,
            None => false,
        };
        let id = self.entries.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        self.entries.insert(0, Entry { id, text: text.to_string(), at: now_ms(), pinned });
        self.trim();
        self.save();
        true
    }

    pub fn text(&self, id: u64) -> Option<&str> {
        self.entries.iter().find(|e| e.id == id).map(|e| e.text.as_str())
    }

    pub fn toggle_pin(&mut self, id: u64) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.pinned = !e.pinned;
            self.trim();
            self.save();
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.entries.retain(|e| e.id != id);
        self.save();
    }

    /// Removes everything, or everything but the pinned entries.
    pub fn clear(&mut self, keep_pinned: bool) {
        self.entries.retain(|e| keep_pinned && e.pinned);
        self.save();
    }

    /// Removes saved entries that look like passwords, from before they were filtered; how many went.
    pub fn remove_password_like(&mut self) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| !looks_like_password(&e.text));
        self.save();
        before - self.entries.len()
    }

    /// Entries with [query] in them (any case), pinned first, then newest first.
    pub fn search(&self, query: &str) -> Vec<&Entry> {
        let needle = query.trim().to_lowercase();
        let mut found: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| needle.is_empty() || e.text.to_lowercase().contains(&needle))
            .collect();
        found.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.at.cmp(&a.at)).then(b.id.cmp(&a.id)));
        found
    }

    /// Drops the oldest unpinned entries beyond the limit.
    fn trim(&mut self) {
        if self.max == 0 {
            return;
        }
        let mut kept = 0;
        self.entries.retain(|e| {
            if e.pinned {
                return true;
            }
            kept += 1;
            kept <= self.max
        });
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        let Ok(json) = serde_json::to_vec(&self.entries) else { return };
        if let Err(error) = crate::commands::write_private(file, &json) {
            log::warn!("Couldn't save the clipboard history: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_told_from_ordinary_text() {
        assert!(looks_like_password("Tr0ub4dor&3x"));
        assert!(looks_like_password("aB3$kLmN9"));
        assert!(!looks_like_password("hello world"));
        assert!(!looks_like_password("short1A"));
        assert!(!looks_like_password("https://example.com/Path?x=1&Y=2"));
        assert!(!looks_like_password("you@example.com"));
        assert!(!looks_like_password("/usr/local/Bin2"));
        assert!(!looks_like_password(r"C:\Users\Budi\laporan.pdf"));
        assert!(!looks_like_password("D:/Foto/IMG_2041.jpg"));
        assert!(!looks_like_password(r"\\nas\Foto\IMG_2041.jpg"));
        assert!(looks_like_password(r"C:aB3$kLmN9"));
        assert!(looks_like_password(r"\\aB3$kLmN9"));
        assert!(!looks_like_password("123e4567-e89b-12d3-a456-426614174000"));
        assert!(!looks_like_password("justlowercaseword"));
    }

    #[test]
    fn a_copy_goes_to_the_top_and_keeps_its_pin() {
        let mut h = History::in_memory(10);
        assert!(h.add("one"));
        assert!(h.add("two"));
        let one = h.entries().iter().find(|e| e.text == "one").unwrap().id;
        h.toggle_pin(one);
        assert!(h.add("one"));
        assert_eq!(h.entries()[0].text, "one");
        assert!(h.entries()[0].pinned);
        assert_eq!(h.entries().len(), 2);
        assert!(!h.add("   "));
        assert!(!h.add("aB3$kLmN9"));
    }

    #[test]
    fn the_limit_removes_old_unpinned_entries_only() {
        let mut h = History::in_memory(2);
        h.add("a");
        let a = h.entries()[0].id;
        h.toggle_pin(a);
        for t in ["b", "c", "d"] {
            h.add(t);
        }
        let texts: Vec<&str> = h.entries().iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, vec!["d", "c", "a"]);
        h.set_max(0);
        assert_eq!(h.max(), 0);
        h.set_max(77);
        assert_eq!(h.max(), 0, "only the offered limits are taken");
    }

    #[test]
    fn search_puts_pinned_first_and_ignores_case() {
        let mut h = History::in_memory(0);
        h.add("Alpha note");
        h.add("beta");
        h.add("alpha again");
        let first = h.entries().iter().find(|e| e.text == "Alpha note").unwrap().id;
        h.toggle_pin(first);
        let found: Vec<&str> = h.search("ALPHA").iter().map(|e| e.text.as_str()).collect();
        assert_eq!(found, vec!["Alpha note", "alpha again"]);
        assert_eq!(h.search("").len(), 3);
    }

    #[test]
    fn clearing_can_keep_the_pinned_ones() {
        let mut h = History::in_memory(0);
        h.add("keep");
        let id = h.entries()[0].id;
        h.toggle_pin(id);
        h.add("drop");
        h.clear(true);
        assert_eq!(h.entries().len(), 1);
        h.clear(false);
        assert!(h.entries().is_empty());
    }

    #[test]
    fn the_history_is_saved_and_read_back() {
        let dir = std::env::temp_dir().join(format!("dysk-clip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clipboard-history.json");
        let mut h = History::load(file.clone(), 10);
        h.add("saved text");
        let again = History::load(file, 10);
        assert_eq!(again.entries()[0].text, "saved text");
        let _ = std::fs::remove_dir_all(dir);
    }
}
