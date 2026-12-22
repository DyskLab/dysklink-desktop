//! PC care: what takes up space that can go, files that are there twice, and what starts with the PC. This part only
//! reads the disk; moving anything to the Recycle Bin or Trash is up to the window, after asking.

pub mod startup;

use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

/// Caches and logs smaller than this aren't worth a row.
const MIN_ITEM: u64 = 512 * 1024;
const LARGE_FILE: u64 = 500 * 1_000_000;
const OLD_AFTER: Duration = Duration::from_secs(90 * 86_400);
/// Temporary files newer than this may still be in use.
const TEMP_AGE: Duration = Duration::from_secs(86_400);
/// The most rows of one kind; only what's listed can be chosen.
pub const MAX_PER_GROUP: usize = 40;
pub const MAX_DUPLICATE_GROUPS: usize = 60;
/// The most files looked at for duplicates, which are read, and for large files, which are only listed.
const MAX_FILES: usize = 200_000;
const MAX_LISTED: usize = 3_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    pub size: u64,
    pub used: Option<SystemTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Caches,
    Logs,
    Developer,
    Installers,
    OldDownloads,
    Large,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Group::Caches => "Caches and temporary files",
            Group::Logs => "Logs and crash reports",
            Group::Developer => "Developer files",
            Group::Installers => "Installers",
            Group::OldDownloads => "Old downloads",
            Group::Large => "Large files",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Group::Caches => "Apps make these again when they need them. Quit an app before cleaning its cache.",
            Group::Logs => "Records apps write for troubleshooting.",
            Group::Developer => "Gradle, npm, Cargo, and pip caches. The first build after takes longer.",
            Group::Installers => "Setup files and disk images in Downloads. Not needed once installed.",
            Group::OldDownloads => "In Downloads and not changed or opened for 3 months. Check before removing.",
            Group::Large => "Files of 500 MB or more in your home folder. Check before removing.",
        }
    }

    /// Safe kinds start chosen. Your own files never do.
    pub fn chosen_by_default(self) -> bool {
        matches!(self, Group::Caches | Group::Logs | Group::Developer)
    }
}

/// Where to look, so tests can use a made-up home.
pub struct Places {
    pub home: PathBuf,
    pub downloads: PathBuf,
    /// Folders whose entries are caches, and how old an entry must be.
    pub caches: Vec<(PathBuf, Duration)>,
    pub logs: Vec<PathBuf>,
    pub developer: Vec<PathBuf>,
}

impl Places {
    /// This PC's folders.
    pub fn here() -> Places {
        let home = crate::platform::home_dir().unwrap_or_default();
        let downloads = crate::platform::user_dir("DOWNLOAD", "Downloads");
        let mut places = Places {
            caches: Vec::new(),
            logs: Vec::new(),
            developer: vec![
                home.join(".gradle/caches"),
                home.join(".cargo/registry/cache"),
            ],
            downloads,
            home: home.clone(),
        };
        if cfg!(windows) {
            let local = std::env::var_os("LOCALAPPDATA").map_or_else(|| home.join("AppData/Local"), PathBuf::from);
            places.caches.push((local.join("Temp"), TEMP_AGE));
            places.logs.push(local.join("CrashDumps"));
            places.developer.push(local.join("npm-cache"));
            places.developer.push(local.join("pip/cache"));
        } else {
            let cache = std::env::var_os("XDG_CACHE_HOME").map_or_else(|| home.join(".cache"), PathBuf::from);
            places.caches.push((cache, Duration::ZERO));
            places.developer.push(home.join(".npm/_cacache"));
        }
        places
    }
}

/// Files only in the cloud (OneDrive) would be downloaded just by reading them.
fn cloud_only(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_OFFLINE, RECALL_ON_OPEN, RECALL_ON_DATA_ACCESS
        meta.file_attributes() & (0x1000 | 0x0004_0000 | 0x0040_0000) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn on_disk(meta: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks() * 512
    }
    #[cfg(not(unix))]
    {
        if cloud_only(meta) {
            0
        } else {
            meta.len()
        }
    }
}

/// The newest of when it was changed, made, and opened.
fn last_used(meta: &Metadata) -> Option<SystemTime> {
    [meta.modified().ok(), meta.accessed().ok(), meta.created().ok()].into_iter().flatten().max()
}

/// Space a file or folder takes. Links are never followed.
pub fn size_of(path: &Path, stop: &AtomicBool) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if !meta.is_dir() {
        return on_disk(&meta);
    }
    let mut total = 0;
    let mut folders = vec![path.to_path_buf()];
    while let Some(folder) = folders.pop() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            // Neither the type nor the metadata of an entry follows a link.
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                folders.push(entry.path());
            } else {
                total += on_disk(&meta);
            }
        }
    }
    total
}

fn children(folder: &Path) -> Vec<(PathBuf, Metadata)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| Some((e.path(), e.metadata().ok()?)))
        .filter(|(_, m)| !m.file_type().is_symlink())
        .collect()
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn top(mut items: Vec<Item>) -> Vec<Item> {
    items.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    items.truncate(MAX_PER_GROUP);
    items
}

fn is_installer(path: &Path) -> bool {
    let extension = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    matches!(extension.as_str(), "exe" | "msi" | "msix" | "iso" | "deb" | "rpm" | "dmg" | "pkg")
}

/// Everything that could go, by kind. Kinds with nothing are left out.
pub fn scan(places: &Places, now: SystemTime, stop: &AtomicBool) -> Vec<(Group, Vec<Item>)> {
    let age = |used: Option<SystemTime>| used.and_then(|u| now.duration_since(u).ok()).unwrap_or_default();
    let item = |path: PathBuf, meta: &Metadata| {
        let size = size_of(&path, stop);
        Item { used: last_used(meta), path, size }
    };
    let entries = |folder: &Path, older_than: Duration| -> Vec<Item> {
        children(folder)
            .into_iter()
            .filter(|(p, _)| !name_of(p).to_ascii_lowercase().contains("dysklink"))
            .filter(|(_, m)| older_than.is_zero() || age(m.modified().ok()) >= older_than)
            .map(|(p, m)| item(p, &m))
            .filter(|i| i.size >= MIN_ITEM)
            .collect()
    };

    let caches = places.caches.iter().flat_map(|(f, older)| entries(f, *older)).collect();
    let logs = places.logs.iter().flat_map(|f| entries(f, Duration::ZERO)).collect();
    let developer = places
        .developer
        .iter()
        .filter_map(|p| Some(item(p.clone(), &std::fs::symlink_metadata(p).ok()?)))
        .filter(|i| i.size >= MIN_ITEM)
        .collect();

    let mut installers = Vec::new();
    let mut old = Vec::new();
    for (path, meta) in children(&places.downloads) {
        if name_of(&path).starts_with('.') || cloud_only(&meta) {
            continue;
        }
        // DyskLink's own folder of received files is judged by what's in it, not as one item.
        if meta.is_dir() && name_of(&path) == "DyskLink" {
            continue;
        }
        let found = item(path, &meta);
        if meta.is_file() && is_installer(&found.path) {
            installers.push(found);
        } else if age(found.used) > OLD_AFTER {
            old.push(found);
        }
    }

    let listed: HashSet<&PathBuf> = installers.iter().chain(&old).map(|i: &Item| &i.path).collect();
    let large = large_files(&places.home, LARGE_FILE, stop).into_iter()
        // A file in a folder that's already listed would count twice.
        .filter(|i| !i.path.ancestors().any(|p| listed.iter().any(|l| l.as_path() == p)))
        .collect();

    [
        (Group::Caches, caches),
        (Group::Logs, logs),
        (Group::Developer, developer),
        (Group::Installers, installers),
        (Group::OldDownloads, old),
        (Group::Large, large),
    ]
    .into_iter()
    .map(|(g, items)| (g, top(items)))
    .filter(|(_, items)| !items.is_empty())
    .collect()
}

/// Calls [visit] for each file under [folder], outside hidden folders, AppData, and links.
fn walk(folder: &Path, most: usize, stop: &AtomicBool, visit: &mut dyn FnMut(PathBuf, &Metadata)) {
    let mut folders = vec![folder.to_path_buf()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            if stop.load(Ordering::Relaxed) || seen >= most {
                return;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if meta.file_type().is_symlink() || name.starts_with('.') || name == "AppData" {
                continue;
            }
            if meta.is_dir() {
                folders.push(entry.path());
            } else if meta.is_file() && !cloud_only(&meta) {
                seen += 1;
                visit(entry.path(), &meta);
            }
        }
    }
}

pub fn large_files(home: &Path, minimum: u64, stop: &AtomicBool) -> Vec<Item> {
    let mut found = Vec::new();
    walk(home, MAX_LISTED, stop, &mut |path, meta| {
        if on_disk(meta) >= minimum {
            found.push(Item { size: on_disk(meta), used: last_used(meta), path });
        }
    });
    found
}

/// Files with the same content. The oldest comes first: it's the one kept unless chosen otherwise.
#[derive(Clone, Debug, PartialEq)]
pub struct Duplicates {
    pub size: u64,
    pub files: Vec<Item>,
}

impl Duplicates {
    pub fn wasted(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

/// SHA-256 of the first [limit] bytes.
fn digest(path: &Path, limit: u64, stop: &AtomicBool) -> Option<Vec<u8>> {
    let mut reader = std::fs::File::open(path).ok()?.take(limit);
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0; 1 << 16];
    loop {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => context.update(&buffer[..n]),
            Err(_) => return None,
        }
    }
    Some(context.finish().as_ref().to_vec())
}

fn by_digest(files: Vec<Item>, limit: u64, stop: &AtomicBool) -> Vec<Vec<Item>> {
    let mut groups: HashMap<Vec<u8>, Vec<Item>> = HashMap::new();
    for file in files {
        if let Some(digest) = digest(&file.path, limit, stop) {
            groups.entry(digest).or_default().push(file);
        }
    }
    groups.into_values().filter(|g| g.len() > 1).collect()
}

/// Same size, then the same first 64 KB, then the same whole file.
pub fn duplicates(folders: &[PathBuf], minimum: u64, stop: &AtomicBool) -> Vec<Duplicates> {
    let mut by_size: HashMap<u64, Vec<Item>> = HashMap::new();
    // A folder picked twice, one inside another, or a hard link must not make a file its own copy.
    let mut seen: HashSet<PathBuf> = HashSet::new();
    #[cfg(unix)]
    let mut inodes: HashSet<(u64, u64)> = HashSet::new();
    for folder in folders {
        walk(folder, MAX_FILES, stop, &mut |path, meta| {
            if meta.len() < minimum.max(1) || !seen.insert(std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone())) {
                return;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if !inodes.insert((meta.dev(), meta.ino())) {
                    return;
                }
            }
            let used = meta.created().or_else(|_| meta.modified()).ok();
            by_size.entry(meta.len()).or_default().push(Item { size: meta.len(), used, path });
        });
    }
    let mut groups = Vec::new();
    for (size, files) in by_size {
        if files.len() < 2 || stop.load(Ordering::Relaxed) {
            continue;
        }
        for same_start in by_digest(files, 64 * 1024, stop) {
            let same = if size <= 64 * 1024 { vec![same_start] } else { by_digest(same_start, u64::MAX, stop) };
            for mut files in same {
                files.sort_by(|a, b| a.used.cmp(&b.used).then_with(|| a.path.cmp(&b.path)));
                groups.push(Duplicates { size, files });
            }
        }
    }
    groups.sort_by(|a, b| b.wasted().cmp(&a.wasted()).then_with(|| a.files[0].path.cmp(&b.files[0].path)));
    groups.truncate(MAX_DUPLICATE_GROUPS);
    groups
}

/// The chosen copies that may go: never every copy of a file, and only while another copy is still the same size.
pub fn removable(groups: &[Duplicates], chosen: &HashSet<PathBuf>) -> Vec<PathBuf> {
    groups
        .iter()
        .filter(|g| {
            g.files.iter().any(|f| {
                !chosen.contains(&f.path) && std::fs::metadata(&f.path).is_ok_and(|m| m.len() == g.size)
            })
        })
        .flat_map(|g| g.files.iter().filter(|f| chosen.contains(&f.path)).map(|f| f.path.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dyskcare-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: PathBuf, size: usize, fill: u8) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![fill; size]).unwrap();
        path
    }

    #[test]
    fn the_cleaner_sorts_by_kind_and_leaves_dysklink_alone() {
        let home = home();
        write(home.join(".cache/app/big"), 2_000_000, 1);
        write(home.join(".cache/small"), 10, 1);
        write(home.join(".cache/DyskLink/x"), 2_000_000, 1);
        write(home.join(".gradle/caches/jar"), 1_000_000, 1);
        write(home.join("Downloads/setup.exe"), 100, 1);
        write(home.join("Downloads/photo.jpg"), 100, 1);
        let places = Places {
            home: home.clone(),
            downloads: home.join("Downloads"),
            caches: vec![(home.join(".cache"), Duration::ZERO)],
            logs: vec![home.join("missing")],
            developer: vec![home.join(".gradle/caches"), home.join(".npm/_cacache")],
        };
        let stop = AtomicBool::new(false);
        let now = SystemTime::now();
        let found = scan(&places, now, &stop);
        let names = |group| -> Vec<String> {
            found.iter().filter(|(g, _)| *g == group).flat_map(|(_, i)| i.iter().map(|i| name_of(&i.path))).collect()
        };
        assert_eq!(names(Group::Caches), ["app"]);
        assert_eq!(names(Group::Developer), ["caches"]);
        assert_eq!(names(Group::Installers), ["setup.exe"]);
        assert!(names(Group::OldDownloads).is_empty());
        // Four months later the photo is an old download.
        let later = scan(&places, now + Duration::from_secs(120 * 86_400), &stop);
        assert!(later.iter().any(|(g, i)| *g == Group::OldDownloads && name_of(&i[0].path) == "photo.jpg"));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn duplicates_are_found_by_content_and_one_copy_always_stays() {
        let home = home();
        let a = write(home.join("a/one.bin"), 200_000, 7);
        let b = write(home.join("b/two.bin"), 200_000, 7);
        write(home.join("b/other.bin"), 200_000, 8);
        write(home.join(".hidden/three.bin"), 200_000, 7);
        let stop = AtomicBool::new(false);
        // The same folder twice doesn't make copies.
        let groups = duplicates(&[home.clone(), home.join("a")], 1, &stop);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].files.len(), 2);
        assert_eq!(groups[0].wasted(), 200_000);
        let both: HashSet<PathBuf> = groups[0].files.iter().map(|f| f.path.clone()).collect();
        assert!(removable(&groups, &both).is_empty());
        let one: HashSet<PathBuf> = [groups[0].files[1].path.clone()].into();
        assert_eq!(removable(&groups, &one).len(), 1);
        // With the kept copy gone since the scan, the other stays.
        std::fs::remove_file(&groups[0].files[0].path).unwrap();
        assert!(removable(&groups, &one).is_empty());
        assert!(a != b);
        std::fs::remove_dir_all(home).unwrap();
    }
}
