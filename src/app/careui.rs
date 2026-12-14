//! The PC care page: Cleaner, Duplicates, and Startup. Scans run on a thread of their own; nothing is moved until the
//! user confirms, and it only goes to the Recycle Bin or Trash.

use super::{AppWindow, CareData, CareRow};
use crate::phonepage::size_text;
use dysklink::care::{self, startup, Duplicates, Group, Item, Places};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

const CLEANER: i32 = 0;
const DUPLICATES: i32 = 1;
const STARTUP: i32 = 2;
/// Duplicates smaller than this aren't looked for.
const MIN_DUPLICATE: u64 = 100 * 1024;

const HEADER: i32 = 0;
const FILE: i32 = 1;
const PROGRAM: i32 = 2;

#[derive(Default)]
struct State {
    cleaner: Option<Vec<(Group, Vec<Item>)>>,
    duplicates: Option<Vec<Duplicates>>,
    startup: Vec<startup::Entry>,
    /// Folders looked through for duplicates besides the usual ones.
    added: Vec<PathBuf>,
    chosen_clean: HashSet<PathBuf>,
    chosen_copies: HashSet<PathBuf>,
    /// The path each row of the list shows, if any.
    rows: Vec<Option<PathBuf>>,
    /// Set to end the scan running.
    stop: Option<Arc<AtomicBool>>,
    /// Which tab is being scanned or emptied.
    busy: Option<i32>,
}

type Shared = Arc<Mutex<State>>;

/// The folders looked through for duplicates.
fn folders(added: &[PathBuf]) -> Vec<PathBuf> {
    let mut folders = vec![
        dysklink::platform::user_dir("DOWNLOAD", "Downloads"),
        dysklink::platform::user_dir("DOCUMENTS", "Documents"),
        dysklink::platform::user_dir("DESKTOP", "Desktop"),
        dysklink::platform::user_dir("PICTURES", "Pictures"),
    ];
    folders.extend(added.iter().cloned());
    folders.retain(|f| f.is_dir());
    folders
}

const BIN: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// Why files can't be moved away here, or None.
fn trash_refusal() -> Option<String> {
    if cfg!(target_os = "linux") && !dysklink::hints::on_path("gio") {
        return Some("Moving files to the Trash needs the gio tool. Install your system's GLib package (glib2 or libglib2.0-bin), then open this page again.".into());
    }
    if cfg!(not(any(windows, target_os = "linux"))) {
        return Some("PC care works on Windows and Linux.".into());
    }
    None
}

/// Moves to the Recycle Bin or Trash. Returns how many are still there.
fn recycle(paths: &[PathBuf]) -> usize {
    for path in paths {
        if let Err(error) = recycle_one(path) {
            log::warn!("CARE_TRASH_FAILED {error}");
        }
    }
    paths.iter().filter(|p| std::fs::symlink_metadata(p).is_ok()).count()
}

#[cfg(windows)]
fn recycle_one(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING,
        FO_DELETE, SHFILEOPSTRUCTW,
    };
    // The list of paths ends with an empty one.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    // SAFETY: a zeroed struct is valid; `from` outlives the call.
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    // Never delete for good without asking: an item too big for the bin, or on a drive without one, gets a warning.
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING) as u16;
    // SAFETY: the struct and its string are valid for the call.
    match unsafe { SHFileOperationW(&mut op) } {
        0 => Ok(()),
        code => Err(format!("SHFileOperation failed: {code}")),
    }
}

#[cfg(not(windows))]
fn recycle_one(path: &Path) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Err("not supported here".into());
    }
    let status = std::process::Command::new("gio").arg("trash").arg("--").arg(path).status();
    match status {
        Ok(s) if s.success() => Ok(()),
        other => Err(format!("gio trash failed: {other:?}")),
    }
}

fn days_ago(used: Option<SystemTime>) -> String {
    let Some(age) = used.and_then(|u| SystemTime::now().duration_since(u).ok()) else {
        return String::new();
    };
    match age.as_secs() / 86_400 {
        0 => "used today".into(),
        d if d < 60 => format!("used {d} days ago"),
        d if d < 730 => format!("used {} months ago", d / 30),
        d => format!("used {} years ago", d / 365),
    }
}

/// The path with the home folder as ~.
fn short(path: &Path) -> String {
    let home = dysklink::platform::home_dir();
    match home.as_ref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn header(title: &str, detail: &str) -> CareRow {
    CareRow { kind: HEADER, title: title.into(), detail: detail.into(), size: "".into(), checked: false }
}

fn file_row(item: &Item, detail: String, checked: bool) -> CareRow {
    CareRow {
        kind: FILE,
        title: name_of(&item.path).into(),
        detail: detail.into(),
        size: size_text(item.size as i64).into(),
        checked,
    }
}

/// What is chosen in the list on [tab], and its size.
fn chosen(state: &State, tab: i32) -> (Vec<PathBuf>, u64) {
    let (items, picks): (Vec<&Item>, &HashSet<PathBuf>) = match tab {
        CLEANER => (
            state.cleaner.iter().flatten().flat_map(|(_, i)| i).collect(),
            &state.chosen_clean,
        ),
        DUPLICATES => (
            state.duplicates.iter().flatten().flat_map(|g| &g.files).collect(),
            &state.chosen_copies,
        ),
        _ => return (Vec::new(), 0),
    };
    let picked: Vec<&Item> = items.into_iter().filter(|i| picks.contains(&i.path)).collect();
    (picked.iter().map(|i| i.path.clone()).collect(), picked.iter().map(|i| i.size).sum())
}

/// Redraws the page from the state.
fn show(window: &AppWindow, state: &Shared) {
    let data = window.global::<CareData>();
    let tab = data.get_tab();
    let mut s = state.lock().unwrap();
    let mut rows = Vec::new();
    let mut paths = Vec::new();
    let mut push = |row: CareRow, path: Option<PathBuf>| {
        rows.push(row);
        paths.push(path);
    };
    let mut status = String::new();
    match tab {
        CLEANER => {
            if let Some(found) = &s.cleaner {
                for (group, items) in found {
                    let total: u64 = items.iter().map(|i| i.size).sum();
                    push(header(&format!("{} ({})", group.title(), size_text(total as i64)), group.detail()), None);
                    for item in items {
                        let detail = [short(item.path.parent().unwrap_or(&item.path)), days_ago(item.used)].join(", ");
                        let row = file_row(item, detail, s.chosen_clean.contains(&item.path));
                        push(row, Some(item.path.clone()));
                    }
                }
                if found.is_empty() {
                    status = "Nothing to clean.".into();
                }
            } else {
                status = "Scan to see caches, installers, old downloads, and large files.".into();
            }
        }
        DUPLICATES => {
            if let Some(groups) = &s.duplicates {
                for group in groups {
                    let title = format!("{} copies of {}", group.files.len(), name_of(&group.files[0].path));
                    push(header(&title, &format!("{} could be freed", size_text(group.wasted() as i64))), None);
                    for (i, item) in group.files.iter().enumerate() {
                        let oldest = if i == 0 { ", oldest" } else { "" };
                        let detail = format!("{}{oldest}", short(item.path.parent().unwrap_or(&item.path)));
                        let row = file_row(item, detail, s.chosen_copies.contains(&item.path));
                        push(row, Some(item.path.clone()));
                    }
                }
                if groups.is_empty() {
                    status = "No files are there twice.".into();
                }
            } else {
                let extra = s.added.iter().map(|p| short(p)).collect::<Vec<_>>().join(", ");
                status = "Looks in Downloads, Documents, Desktop, and Pictures for files of 100 KB or more.".into();
                if !extra.is_empty() {
                    status = format!("{status} Also: {extra}.");
                }
            }
        }
        _ => {
            for entry in &s.startup {
                let detail = if entry.changeable() {
                    entry.command.clone()
                } else {
                    format!("For all users; change it in Task Manager. {}", entry.command)
                };
                let row = CareRow {
                    kind: PROGRAM,
                    title: entry.name.as_str().into(),
                    detail: detail.into(),
                    size: if entry.changeable() { "" } else { "All users" }.into(),
                    checked: entry.on,
                };
                push(row, None);
            }
            if s.startup.is_empty() {
                status = "No programs are set to start when you log in.".into();
            }
        }
    }
    s.rows = paths;
    let busy = s.busy == Some(tab);
    if busy {
        status = "Working…".into();
    }
    let (picked, size) = chosen(&s, tab);
    data.set_busy(s.busy.is_some());
    data.set_scanning(busy && s.stop.is_some());
    drop(s);
    data.set_rows(ModelRc::new(VecModel::from(rows)));
    data.set_status(status.into());
    data.set_action(if picked.is_empty() {
        "".into()
    } else {
        format!("Move {} to the {BIN} ({})", picked.len(), size_text(size as i64)).into()
    });
    data.set_note(trash_refusal().unwrap_or_default().into());
}

/// Scans [tab] on a thread; [done] puts what it found into the state.
fn scan<T: Send + 'static>(
    window: &AppWindow,
    state: &Shared,
    tab: i32,
    work: impl FnOnce(&AtomicBool) -> T + Send + 'static,
    done: impl FnOnce(&mut State, T) + Send + 'static,
) {
    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut s = state.lock().unwrap();
        if s.busy.is_some() {
            return;
        }
        s.busy = Some(tab);
        s.stop = Some(stop.clone());
    }
    window.global::<CareData>().set_message("".into());
    show(window, state);
    let (weak, state) = (window.as_weak(), state.clone());
    let _ = std::thread::Builder::new().name("dysk-care".into()).spawn(move || {
        let found = work(&stop);
        {
            let mut s = state.lock().unwrap();
            s.busy = None;
            s.stop = None;
            // A stopped scan is only part of the picture.
            if !stop.load(Ordering::Relaxed) {
                done(&mut s, found);
            }
        }
        let _ = weak.upgrade_in_event_loop(move |w| show(&w, &state));
    });
}

fn start_scan(window: &AppWindow, state: &Shared) {
    match window.global::<CareData>().get_tab() {
        CLEANER => scan(
            window,
            state,
            CLEANER,
            |stop| care::scan(&Places::here(), SystemTime::now(), stop),
            |s, found| {
                s.chosen_clean = found
                    .iter()
                    .filter(|(g, _)| g.chosen_by_default())
                    .flat_map(|(_, items)| items.iter().map(|i| i.path.clone()))
                    .collect();
                s.cleaner = Some(found);
            },
        ),
        DUPLICATES => {
            let folders = folders(&state.lock().unwrap().added);
            scan(
                window,
                state,
                DUPLICATES,
                move |stop| care::duplicates(&folders, MIN_DUPLICATE, stop),
                |s, found| {
                    // Every copy but the oldest.
                    s.chosen_copies =
                        found.iter().flat_map(|g| g.files.iter().skip(1).map(|f| f.path.clone())).collect();
                    s.duplicates = Some(found);
                },
            )
        }
        _ => {
            state.lock().unwrap().startup = startup::list();
            show(window, state);
        }
    }
}

/// Moves what's chosen on the tab shown, after the user confirmed.
fn clean(window: &AppWindow, state: &Shared) {
    let tab = window.global::<CareData>().get_tab();
    let paths = {
        let mut s = state.lock().unwrap();
        if s.busy.is_some() || trash_refusal().is_some() {
            return;
        }
        let paths = match (tab, &s.duplicates) {
            // Never every copy of a file, checked again now.
            (DUPLICATES, Some(groups)) => care::removable(groups, &s.chosen_copies),
            (CLEANER, _) => chosen(&s, tab).0,
            _ => return,
        };
        if paths.is_empty() {
            drop(s);
            window.global::<CareData>().set_message("Keep at least one copy of each file.".into());
            return;
        }
        s.busy = Some(tab);
        paths
    };
    show(window, state);
    let (weak, state) = (window.as_weak(), state.clone());
    let _ = std::thread::Builder::new().name("dysk-care".into()).spawn(move || {
        let left = recycle(&paths);
        let moved: HashSet<&PathBuf> = paths.iter().filter(|p| std::fs::symlink_metadata(p).is_err()).collect();
        {
            let mut s = state.lock().unwrap();
            s.busy = None;
            for (_, items) in s.cleaner.iter_mut().flatten() {
                items.retain(|i| !moved.contains(&i.path));
            }
            if let Some(found) = &mut s.cleaner {
                found.retain(|(_, items)| !items.is_empty());
            }
            if let Some(groups) = &mut s.duplicates {
                for group in groups.iter_mut() {
                    group.files.retain(|i| !moved.contains(&i.path));
                }
                groups.retain(|g| g.files.len() > 1);
            }
        }
        log::info!("CARE_CLEANED {} left {left}", moved.len());
        let message = if left == 0 {
            format!("Moved {} to the {BIN}. Empty the {BIN} to get the space back.", moved.len())
        } else {
            format!("Moved {}; {left} couldn't be moved, likely because a program has them open.", moved.len())
        };
        let _ = weak.upgrade_in_event_loop(move |w| {
            w.global::<CareData>().set_message(message.into());
            show(&w, &state);
        });
    });
}

fn toggle(window: &AppWindow, state: &Shared, row: usize) {
    let tab = window.global::<CareData>().get_tab();
    let mut s = state.lock().unwrap();
    if s.busy.is_some() {
        return;
    }
    if tab == STARTUP {
        let Some(entry) = s.startup.get(row).filter(|e| e.changeable()) else {
            return;
        };
        if let Err(error) = startup::set(entry, !entry.on) {
            drop(s);
            log::warn!("Couldn't change a startup entry: {error}");
            window.global::<CareData>().set_message(format!("Couldn't change it: {error}").into());
            return;
        }
        s.startup = startup::list();
    } else {
        let Some(Some(path)) = s.rows.get(row).cloned() else {
            return;
        };
        let picks = if tab == CLEANER { &mut s.chosen_clean } else { &mut s.chosen_copies };
        if !picks.remove(&path) {
            picks.insert(path);
        }
    }
    drop(s);
    show(window, state);
}

pub fn setup(window: &AppWindow) {
    let data = window.global::<CareData>();
    let state: Shared = Arc::default();
    data.set_bin_name(BIN.into());

    let (w, s) = (window.as_weak(), state.clone());
    data.on_changed(move || {
        let Some(w) = w.upgrade() else { return };
        w.global::<CareData>().set_message("".into());
        // Cheap, and it changes outside DyskLink: read each time the page is shown.
        if w.global::<CareData>().get_tab() == STARTUP {
            s.lock().unwrap().startup = startup::list();
        }
        show(&w, &s);
    });
    let (w, s) = (window.as_weak(), state.clone());
    data.on_scan(move || {
        if let Some(w) = w.upgrade() {
            start_scan(&w, &s);
        }
    });
    let s = state.clone();
    data.on_stop(move || {
        if let Some(stop) = &s.lock().unwrap().stop {
            stop.store(true, Ordering::Relaxed);
        }
    });
    let (w, s) = (window.as_weak(), state.clone());
    data.on_toggle(move |row| {
        if let (Some(w), Ok(row)) = (w.upgrade(), usize::try_from(row)) {
            toggle(&w, &s, row);
        }
    });
    let (w, s) = (window.as_weak(), state.clone());
    data.on_clean(move || {
        if let Some(w) = w.upgrade() {
            clean(&w, &s);
        }
    });
    let s = state.clone();
    data.on_reveal(move |row| {
        let path = usize::try_from(row).ok().and_then(|i| s.lock().unwrap().rows.get(i).cloned().flatten());
        if let Some(folder) = path.as_deref().and_then(Path::parent) {
            dysklink::platform::open(folder);
        }
    });
    let (w, s) = (window.as_weak(), state);
    data.on_add_folder(move || {
        let (w, s) = (w.clone(), s.clone());
        let _ = slint::spawn_local(async move {
            let Some(folder) = rfd::AsyncFileDialog::new().set_title("Also look for duplicates in").pick_folder().await
            else {
                return;
            };
            {
                let mut state = s.lock().unwrap();
                state.added.push(folder.path().to_path_buf());
                state.duplicates = None;
            }
            if let Some(w) = w.upgrade() {
                show(&w, &s);
            }
        });
    });
    data.on_open_apps(|| {
        if cfg!(windows) {
            dysklink::platform::open(Path::new("ms-settings:appsfeatures"));
        }
    });
    data.set_apps_hint(
        if cfg!(windows) {
            "Uninstall programs in Windows Settings, which runs each one's own uninstaller."
        } else {
            "Uninstall programs with your software center or package manager, which also knows what depends on them."
        }
        .into(),
    );
    data.set_apps_button(cfg!(windows));
}

pub fn sample(window: &AppWindow) {
    let data = window.global::<CareData>();
    data.set_tab(CLEANER);
    data.set_bin_name("Recycle Bin".into());
    let row = |title: &str, detail: &str, size: &str, checked| CareRow {
        kind: FILE,
        title: title.into(),
        detail: detail.into(),
        size: size.into(),
        checked,
    };
    data.set_rows(ModelRc::new(VecModel::from(vec![
        header("Caches and temporary files (1.4 GB)", Group::Caches.detail()),
        row("thumbnails", "~/.cache, used 2 days ago", "910 MB", true),
        row("mozilla", "~/.cache, used today", "480 MB", true),
        header("Old downloads (2.1 GB)", Group::OldDownloads.detail()),
        row("holiday-video.mp4", "~/Downloads, used 7 months ago", "2.1 GB", false),
    ])));
    data.set_status("".into());
    data.set_note("".into());
    data.set_message("".into());
    data.set_action("Move 2 to the Recycle Bin (1.4 GB)".into());
    data.set_apps_hint("Uninstall programs in Windows Settings, which runs each one's own uninstaller.".into());
    data.set_apps_button(true);
}
