//! Files in chunks over the same connection (see "File transfer" in PROTOCOL.md). The receiver writes to a
//! temporary file and keeps it only if the size and SHA-256 match; names are made safe so they can't leave the
//! destination folder. Finished transfers are kept in `transfers.json`, in the format the Kotlin build wrote.

use crate::net::Connection;
use crate::proto::{msg, Envelope, FileMessage};
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::Semaphore;

const MAX_UPLOADS: usize = 2;
/// Small, so other messages wait at most one chunk behind a big file. Receivers take any size.
pub const CHUNK_BYTES: usize = 64 * 1024;
const MAX_HISTORY: usize = 500;
const PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);
const MAX_NAME_LENGTH: usize = 200;
/// Linux allows 255 bytes in a name; this leaves room for "_" and " (12)".
const MAX_NAME_BYTES: usize = 240;
/// A longer "extension" is just a dot in the name.
const MAX_EXTENSION_BYTES: usize = 20;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Active,
    Done,
    Failed,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Transfer {
    pub id: String,
    pub peer_id: String,
    pub name: String,
    pub size: i64,
    pub transferred: i64,
    pub outgoing: bool,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Where a received file is, once saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(default)]
    pub time: i64,
}

/// File names come from another device, so they must not be able to point at another folder.
pub fn sanitize(raw: Option<&str>) -> String {
    let raw = raw.unwrap_or_default();
    let base = raw.rsplit('/').next().unwrap_or_default();
    let base = base.rsplit('\\').next().unwrap_or_default();
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !"<>:\"|?*".contains(*c))
        .collect();
    let clean = clean.trim().trim_start_matches('.');
    if clean.is_empty() {
        "file".to_string()
    } else {
        shorten(clean)
    }
}

/// A name that fits every file system, cut before its extension.
fn shorten(name: &str) -> String {
    if name.chars().count() <= MAX_NAME_LENGTH && name.len() <= MAX_NAME_BYTES {
        return name.to_string();
    }
    let extension = name.rfind('.').map(|i| &name[i..]).filter(|e| e.len() <= MAX_EXTENSION_BYTES).unwrap_or_default();
    let mut out = String::new();
    let most = MAX_NAME_LENGTH - extension.chars().count();
    for c in name[..name.len() - extension.len()].chars().take(most) {
        if out.len() + c.len_utf8() + extension.len() > MAX_NAME_BYTES {
            break;
        }
        out.push(c);
    }
    out.trim_end().to_string() + extension
}

/// Windows can't create files named CON, NUL.txt, COM1.jpg, and so on, so those get a "_" in front. Done everywhere,
/// so a file keeps the same name wherever it's received.
pub fn windows_safe(name: &str) -> String {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    if reserved {
        format!("_{name}")
    } else {
        name.to_string()
    }
}

/// `name`, or `name (1).ext`, `name (2).ext`, ... for the first that isn't taken.
pub fn free_name(dir: &Path, name: &str) -> PathBuf {
    let (base, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let mut candidate = dir.join(name);
    let mut n = 1;
    while candidate.exists() {
        candidate = dir.join(format!("{base} ({n}){ext}"));
        n += 1;
    }
    candidate
}

/// Moves [temp] to a free name in [dir], never replacing a file that appeared there meanwhile.
fn place(temp: &Path, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    for _ in 0..100 {
        let target = free_name(dir, name);
        // A hard link fails if the name is taken, so it claims the name atomically; some file systems have none.
        match std::fs::hard_link(temp, &target) {
            Ok(()) => {
                let _ = std::fs::remove_file(temp);
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {}
        }
        if !target.exists() {
            std::fs::rename(temp, &target)?;
            return Ok(target);
        }
    }
    Err(std::io::Error::other(format!("No free name for {name}")))
}

struct Incoming {
    peer_id: String,
    size: i64,
    received: i64,
    digest: Context,
    file: File,
    temp: PathBuf,
    name: String,
    /// A document scan, for the scans folder.
    scan: bool,
}

impl Incoming {
    fn abort(self) {
        drop(self.file);
        let _ = std::fs::remove_file(&self.temp);
    }
}

/// An upload still running. `stop` set means it must stop sending.
struct Upload {
    peer_id: String,
    stop: Mutex<Option<String>>,
}

impl Upload {
    fn stopped(&self, link: &Connection) -> Option<String> {
        self.stop
            .lock()
            .unwrap()
            .clone()
            .or_else(|| (!link.is_open()).then(|| "Connection lost".to_string()))
    }
}

#[derive(Default)]
struct Inner {
    incoming: HashMap<String, Incoming>,
    outgoing: HashMap<String, Arc<Upload>>,
    list: Vec<Transfer>,
    shown_at: HashMap<String, std::time::Instant>,
}

pub struct Transfers {
    inner: Mutex<Inner>,
    downloads: Box<dyn Fn() -> PathBuf + Send + Sync>,
    history: Option<PathBuf>,
    uploads: Semaphore,
    changed: Box<dyn Fn() + Send + Sync>,
    scans: OnceLock<Scans>,
}

type OnScan = Box<dyn Fn(&Path, &str) + Send + Sync>;

/// Where files with `kind: "scan"` go, and who's told when one is saved.
struct Scans {
    folder: Box<dyn Fn() -> PathBuf + Send + Sync>,
    saved: OnScan,
}

impl Transfers {
    /// Document scans (`kind: "scan"`) go to [folder]; [saved] gets each one's path and the phone, once saved.
    pub fn set_scans(
        &self,
        folder: Box<dyn Fn() -> PathBuf + Send + Sync>,
        saved: impl Fn(&Path, &str) + Send + Sync + 'static,
    ) {
        let _ = self.scans.set(Scans {
            folder,
            saved: Box::new(saved),
        });
    }

    pub fn new(
        downloads: impl Fn() -> PathBuf + Send + Sync + 'static,
        history: Option<PathBuf>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Transfers {
        let list = history.as_deref().map(load_history).unwrap_or_default();
        Transfers {
            inner: Mutex::new(Inner {
                list,
                ..Default::default()
            }),
            downloads: Box::new(downloads),
            history,
            uploads: Semaphore::new(MAX_UPLOADS),
            changed: Box::new(changed),
            scans: OnceLock::new(),
        }
    }

    pub fn list(&self) -> Vec<Transfer> {
        self.inner.lock().unwrap().list.clone()
    }

    /// Removes the finished transfers from the list. The files stay where they are.
    pub fn clear_history(&self) {
        self.inner
            .lock()
            .unwrap()
            .list
            .retain(|t| t.status == Status::Active);
        self.save();
        (self.changed)();
    }

    fn save(&self) {
        let Some(path) = &self.history else { return };
        let finished: Vec<Transfer> = self
            .inner
            .lock()
            .unwrap()
            .list
            .iter()
            .filter(|t| t.status != Status::Active)
            .cloned()
            .collect();
        if let Ok(json) = serde_json::to_vec(&finished) {
            let _ = std::fs::write(path, json);
        }
    }

    fn add(&self, mut transfer: Transfer) {
        if transfer.time == 0 {
            transfer.time = crate::now_ms();
        }
        let mut inner = self.inner.lock().unwrap();
        inner.list.retain(|t| {
            !(t.id == transfer.id && t.peer_id == transfer.peer_id && t.status != Status::Active)
        });
        inner.list.insert(0, transfer);
        inner.list.truncate(MAX_HISTORY);
        drop(inner);
        (self.changed)();
    }

    /// At most about ten list updates a second for each transfer; the final state always shows.
    fn progress(&self, id: &str, transferred: i64) {
        let mut inner = self.inner.lock().unwrap();
        let now = std::time::Instant::now();
        if inner
            .shown_at
            .get(id)
            .is_some_and(|at| now.duration_since(*at) < PROGRESS_INTERVAL)
        {
            if let Some(t) = inner
                .list
                .iter_mut()
                .find(|t| t.id == id && t.status == Status::Active)
            {
                t.transferred = transferred;
            }
            return;
        }
        inner.shown_at.insert(id.to_string(), now);
        if let Some(t) = inner
            .list
            .iter_mut()
            .find(|t| t.id == id && t.status == Status::Active)
        {
            t.transferred = transferred;
        }
        drop(inner);
        (self.changed)();
    }

    fn finish(&self, id: &str, status: Status, detail: Option<String>, uri: Option<String>) {
        let mut inner = self.inner.lock().unwrap();
        inner.shown_at.remove(id);
        // The receiver's result must not change a transfer that already ended on this side.
        if let Some(t) = inner
            .list
            .iter_mut()
            .find(|t| t.id == id && t.status == Status::Active)
        {
            t.status = status;
            t.detail = detail;
            t.uri = uri;
            if status == Status::Done {
                t.transferred = t.size;
            }
        }
        drop(inner);
        self.save();
        (self.changed)();
    }

    /// Sends a file over [link], the peer's current connection, which the upload keeps to the end.
    pub fn send_file(self: &Arc<Self>, link: Arc<Connection>, path: PathBuf) {
        let id = uuid::Uuid::new_v4().to_string();
        let name = sanitize(path.file_name().and_then(|n| n.to_str()));
        let size = std::fs::metadata(&path)
            .map(|m| m.len() as i64)
            .unwrap_or(0);
        let upload = Arc::new(Upload {
            peer_id: link.peer_id.clone(),
            stop: Mutex::new(None),
        });
        self.inner
            .lock()
            .unwrap()
            .outgoing
            .insert(id.clone(), upload.clone());
        self.add(Transfer {
            id: id.clone(),
            peer_id: link.peer_id.clone(),
            name: name.clone(),
            size,
            transferred: 0,
            outgoing: true,
            status: Status::Active,
            detail: None,
            uri: None,
            time: 0,
        });
        let this = self.clone();
        tokio::spawn(async move {
            let failure = {
                let _permit = this.uploads.acquire().await;
                match upload.stopped(&link) {
                    Some(why) => Some(why),
                    None => this.upload(&link, &id, &upload, &name, size, &path).await,
                }
            };
            if let Some(why) = failure {
                if link.is_open() {
                    let mut cancel = Envelope::new(msg::FILE_CANCEL);
                    cancel.file = Some(FileMessage::id(&id));
                    link.post(&cancel);
                }
                this.finish(&id, Status::Failed, Some(why), None);
            }
            this.inner.lock().unwrap().outgoing.remove(&id);
        });
    }

    /// None when all data went out (the receiver's `file.result` finishes it), or why it failed.
    async fn upload(
        &self,
        link: &Connection,
        id: &str,
        upload: &Upload,
        name: &str,
        size: i64,
        path: &Path,
    ) -> Option<String> {
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(e) => return Some(format!("Can't read the file: {e}")),
        };
        let mut offer = Envelope::new(msg::FILE_OFFER);
        offer.file = Some(FileMessage {
            name: Some(name.to_string()),
            size: Some(size),
            ..FileMessage::id(id)
        });
        if !link.send(&offer).await {
            return Some(
                upload
                    .stopped(link)
                    .unwrap_or_else(|| "Connection lost".into()),
            );
        }
        let mut digest = Context::new(&SHA256);
        let mut total = 0i64;
        let mut buffer = vec![0u8; CHUNK_BYTES];
        loop {
            if let Some(why) = upload.stopped(link) {
                return Some(why);
            }
            let count = match read_up_to(&mut file, &mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => return Some(format!("Can't read the file: {e}")),
            };
            digest.update(&buffer[..count]);
            total += count as i64;
            let mut chunk = Envelope::new(msg::FILE_CHUNK);
            chunk.file = Some(FileMessage::id(id));
            chunk.raw = Some(buffer[..count].to_vec());
            if !link.send(&chunk).await {
                return Some(
                    upload
                        .stopped(link)
                        .unwrap_or_else(|| "Connection lost".into()),
                );
            }
            self.progress(id, total);
        }
        if total != size {
            return Some("File size changed while sending".into());
        }
        let mut done = Envelope::new(msg::FILE_DONE);
        done.file = Some(FileMessage {
            sha256: Some(crate::hex(digest.finish().as_ref())),
            ..FileMessage::id(id)
        });
        if link.send(&done).await {
            None
        } else {
            Some(
                upload
                    .stopped(link)
                    .unwrap_or_else(|| "Connection lost".into()),
            )
        }
    }

    /// `file.*` from a paired device, on its current connection.
    pub fn handle(&self, link: &Connection, envelope: &Envelope) {
        let Some(file) = &envelope.file else { return };
        match envelope.kind.as_str() {
            msg::FILE_OFFER => self.on_offer(link, file),
            msg::FILE_CHUNK => self.on_chunk(link, envelope),
            msg::FILE_DONE => self.on_done(link, file),
            msg::FILE_CANCEL => self.on_cancel(link, file),
            msg::FILE_RESULT => self.on_result(link, file),
            _ => {}
        }
    }

    pub fn disconnected(&self, peer_id: &str) {
        let mut inner = self.inner.lock().unwrap();
        let gone: Vec<String> = inner
            .incoming
            .iter()
            .filter(|(_, i)| i.peer_id == peer_id)
            .map(|(id, _)| id.clone())
            .collect();
        let mut aborted = Vec::new();
        for id in &gone {
            if let Some(item) = inner.incoming.remove(id) {
                aborted.push(item);
            }
        }
        for upload in inner.outgoing.values().filter(|u| u.peer_id == peer_id) {
            *upload.stop.lock().unwrap() = Some("Connection lost".into());
        }
        let active: Vec<String> = inner
            .list
            .iter()
            .filter(|t| t.peer_id == peer_id && t.status == Status::Active)
            .map(|t| t.id.clone())
            .collect();
        drop(inner);
        aborted.into_iter().for_each(Incoming::abort);
        for id in active {
            self.finish(&id, Status::Failed, Some("Connection lost".into()), None);
        }
    }

    fn reply(link: &Connection, id: &str, ok: bool, error: Option<String>) {
        let mut result = Envelope::new(msg::FILE_RESULT);
        result.file = Some(FileMessage {
            ok: Some(ok),
            error,
            ..FileMessage::id(id)
        });
        link.post(&result);
    }

    fn on_offer(&self, link: &Connection, file: &FileMessage) {
        let Some(size) = file.size.filter(|s| *s >= 0) else {
            return;
        };
        if self.inner.lock().unwrap().incoming.contains_key(&file.id) {
            return;
        }
        let name = windows_safe(&sanitize(file.name.as_deref()));
        let scans = self
            .scans
            .get()
            .filter(|_| file.kind.as_deref() == Some(crate::proto::SCAN_KIND));
        let scan = scans.is_some();
        let dir = scans.map_or_else(|| (self.downloads)(), |s| (s.folder)());
        let opened = std::fs::create_dir_all(&dir).and_then(|_| {
            let temp = dir.join(format!(".dysklink-{}.part", uuid::Uuid::new_v4().simple()));
            File::create(&temp).map(|f| (f, temp))
        });
        let (handle, temp) = match opened {
            Ok(pair) => pair,
            Err(e) => {
                return Self::reply(
                    link,
                    &file.id,
                    false,
                    Some(format!("Can't save the file: {e}")),
                )
            }
        };
        self.inner.lock().unwrap().incoming.insert(
            file.id.clone(),
            Incoming {
                peer_id: link.peer_id.clone(),
                size,
                received: 0,
                digest: Context::new(&SHA256),
                file: handle,
                temp,
                name: name.clone(),
                scan,
            },
        );
        self.add(Transfer {
            id: file.id.clone(),
            peer_id: link.peer_id.clone(),
            name,
            size,
            transferred: 0,
            outgoing: false,
            status: Status::Active,
            detail: None,
            uri: None,
            time: 0,
        });
    }

    fn on_chunk(&self, link: &Connection, envelope: &Envelope) {
        let Some(file) = &envelope.file else { return };
        let mut inner = self.inner.lock().unwrap();
        let Some(item) = inner
            .incoming
            .get_mut(&file.id)
            .filter(|i| i.peer_id == link.peer_id)
        else {
            return;
        };
        let failure = match envelope.payload() {
            None => Some("Damaged data".to_string()),
            Some(bytes) if item.received + bytes.len() as i64 > item.size => {
                Some("Data exceeds the file size".to_string())
            }
            Some(bytes) => match item.file.write_all(&bytes) {
                Ok(()) => {
                    item.digest.update(&bytes);
                    item.received += bytes.len() as i64;
                    None
                }
                Err(e) => Some(format!("Failed to write the file: {e}")),
            },
        };
        let received = item.received;
        if let Some(why) = failure {
            let item = inner.incoming.remove(&file.id).unwrap();
            drop(inner);
            item.abort();
            Self::reply(link, &file.id, false, Some(why.clone()));
            return self.finish(&file.id, Status::Failed, Some(why), None);
        }
        drop(inner);
        self.progress(&file.id, received);
    }

    fn on_done(&self, link: &Connection, file: &FileMessage) {
        let mut inner = self.inner.lock().unwrap();
        if !inner
            .incoming
            .get(&file.id)
            .is_some_and(|i| i.peer_id == link.peer_id)
        {
            return;
        }
        let item = inner.incoming.remove(&file.id).unwrap();
        drop(inner);
        let hash = crate::hex(item.digest.clone().finish().as_ref());
        if item.received != item.size || Some(hash.as_str()) != file.sha256.as_deref() {
            item.abort();
            let why = "File was corrupted in transit".to_string();
            Self::reply(link, &file.id, false, Some(why.clone()));
            return self.finish(&file.id, Status::Failed, Some(why), None);
        }
        let Incoming {
            file: mut handle,
            temp,
            name,
            scan,
            ..
        } = item;
        let saved = handle
            .flush()
            .and_then(|_| handle.sync_all())
            .and_then(|_| {
                drop(handle);
                place(&temp, temp.parent().unwrap_or(Path::new(".")), &name)
            });
        match saved {
            Ok(path) => {
                Self::reply(link, &file.id, true, None);
                let shown = path.to_string_lossy().to_string();
                self.finish(&file.id, Status::Done, Some(shown.clone()), Some(shown));
                if let Some(scans) = self.scans.get().filter(|_| scan) {
                    (scans.saved)(&path, &link.peer_id);
                }
            }
            Err(e) => {
                let _ = std::fs::remove_file(&temp);
                Self::reply(
                    link,
                    &file.id,
                    false,
                    Some("Failed to save the file".into()),
                );
                self.finish(
                    &file.id,
                    Status::Failed,
                    Some(format!("Failed to save the file: {e}")),
                    None,
                );
            }
        }
    }

    fn on_cancel(&self, link: &Connection, file: &FileMessage) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(upload) = inner
            .outgoing
            .get(&file.id)
            .filter(|u| u.peer_id == link.peer_id)
        {
            *upload.stop.lock().unwrap() = Some("Canceled by the receiver".into());
            drop(inner);
            return self.finish(
                &file.id,
                Status::Failed,
                Some("Canceled by the receiver".into()),
                None,
            );
        }
        if !inner
            .incoming
            .get(&file.id)
            .is_some_and(|i| i.peer_id == link.peer_id)
        {
            return;
        }
        let item = inner.incoming.remove(&file.id).unwrap();
        drop(inner);
        item.abort();
        self.finish(
            &file.id,
            Status::Failed,
            Some("Canceled by the sender".into()),
            None,
        );
    }

    fn on_result(&self, link: &Connection, file: &FileMessage) {
        let outgoing_to = self.inner.lock().unwrap().list.iter().any(|t| {
            t.id == file.id && t.peer_id == link.peer_id && t.outgoing && t.status == Status::Active
        });
        if !outgoing_to {
            return;
        }
        if file.ok == Some(true) {
            let skipped = file.skipped == Some(true);
            self.finish(
                &file.id,
                Status::Done,
                Some(if skipped { "Already there" } else { "Sent" }.into()),
                None,
            );
            if skipped {
                if let Some(upload) = self.inner.lock().unwrap().outgoing.get(&file.id) {
                    *upload.stop.lock().unwrap() = Some("Already there".into());
                }
            }
        } else {
            if let Some(upload) = self.inner.lock().unwrap().outgoing.get(&file.id) {
                *upload.stop.lock().unwrap() = Some("Rejected by the receiver".into());
            }
            self.finish(
                &file.id,
                Status::Failed,
                Some(
                    file.error
                        .clone()
                        .unwrap_or_else(|| "Rejected by the receiver".into()),
                ),
                None,
            );
        }
    }
}

fn read_up_to(file: &mut File, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut count = 0;
    while count < buffer.len() {
        let read = file.read(&mut buffer[count..])?;
        if read == 0 {
            break;
        }
        count += read;
    }
    Ok(count)
}

fn load_history(path: &Path) -> Vec<Transfer> {
    let Ok(text) = std::fs::read(path) else {
        return Vec::new();
    };
    let list: Vec<Transfer> = serde_json::from_slice(&text).unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    list.into_iter()
        .filter(|t| t.status != Status::Active)
        .filter(|t| seen.insert((t.peer_id.clone(), t.id.clone(), t.time)))
        .take(MAX_HISTORY)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cant_leave_the_folder() {
        assert_eq!(sanitize(Some("../../etc/passwd")), "passwd");
        assert_eq!(sanitize(Some("..\\..\\x.txt")), "x.txt");
        assert_eq!(sanitize(Some(".hidden")), "hidden");
        assert_eq!(sanitize(Some("a<b>:c?.txt")), "abc.txt");
        assert_eq!(sanitize(Some("")), "file");
        assert_eq!(sanitize(None), "file");
        // Long names keep their extension and fit in Linux's 255 bytes.
        let long = sanitize(Some(&("\u{5831}".repeat(120) + ".pdf")));
        assert!(long.ends_with("\u{5831}.pdf") && long.len() <= MAX_NAME_BYTES, "{} bytes", long.len());
        let ascii = sanitize(Some(&("a".repeat(300) + ".txt")));
        assert_eq!((ascii.len(), ascii.ends_with("a.txt")), (MAX_NAME_LENGTH, true));
        assert_eq!(sanitize(Some(&"b".repeat(300))).len(), MAX_NAME_LENGTH);
        assert_eq!(windows_safe("CON.txt"), "_CON.txt");
        assert_eq!(windows_safe("com1"), "_com1");
        assert_eq!(windows_safe("COM10.txt"), "COM10.txt");
        assert_eq!(windows_safe("photo.jpg"), "photo.jpg");
    }

    #[test]
    fn free_names_count_up() {
        let dir = std::env::temp_dir().join(format!("dysklink-names-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(free_name(&dir, "a.txt"), dir.join("a.txt"));
        std::fs::write(dir.join("a.txt"), b"1").unwrap();
        assert_eq!(free_name(&dir, "a.txt"), dir.join("a (1).txt"));
        std::fs::write(dir.join("a (1).txt"), b"1").unwrap();
        assert_eq!(free_name(&dir, "a.txt"), dir.join("a (2).txt"));
        std::fs::write(dir.join("noext"), b"1").unwrap();
        assert_eq!(free_name(&dir, "noext"), dir.join("noext (1)"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn history_reads_what_the_kotlin_build_wrote() {
        let json = r#"[{"id":"a","peerId":"p","name":"x.jpg","size":10,"transferred":10,"outgoing":false,"status":"Done","detail":"/home/u/Downloads/DyskLink/x.jpg","uri":"/home/u/Downloads/DyskLink/x.jpg","time":1700000000000},{"id":"b","peerId":"p","name":"y","size":1,"transferred":0,"outgoing":true,"status":"Failed"}]"#;
        let path =
            std::env::temp_dir().join(format!("dysklink-history-{}.json", uuid::Uuid::new_v4()));
        std::fs::write(&path, json).unwrap();
        let list = load_history(&path);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].status, Status::Done);
        assert_eq!(list[1].time, 0);
        std::fs::remove_file(&path).unwrap();
    }
}
