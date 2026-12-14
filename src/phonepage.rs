//! The Messages and Contacts tabs of a paired phone, made from the hub's data and what the window has open.

use crate::app::{Bubble, ContactRow, FileRow, GalleryTile, ThreadRow};
use chrono::{Local, TimeZone};
use dysklink::hub::{
    PhoneContacts, PhoneFolder, PhoneGallery, PhoneSms, PhoneVideo, PhoneView, VideoKind,
};
use dysklink::phonedata::{self, SmsThread};
use dysklink::proto;
use slint::{Image, ModelRc, SharedString, VecModel};
use std::collections::{HashMap, HashSet};

/// The newest SMS shown in one conversation; older ones stay on the phone.
const MAX_BUBBLES: usize = 200;
/// Contacts shown at once; a search finds the others.
const MAX_SHOWN: usize = 300;
pub const NEW_THREAD: &str = "new";

pub const TAB_MESSAGES: i32 = 1;
pub const TAB_CONTACTS: i32 = 2;
pub const TAB_GALLERY: i32 = 3;
pub const TAB_FILES: i32 = 4;
pub const TAB_SCREEN: i32 = 5;
pub const TAB_CAMERA: i32 = 6;

/// The screen or camera a tab shows.
pub fn video_tab(tab: i32) -> Option<VideoKind> {
    match tab {
        TAB_SCREEN => Some(VideoKind::Screen),
        TAB_CAMERA => Some(VideoKind::Camera),
        _ => None,
    }
}
/// Gallery items shown at first, and added by Show more.
pub const GALLERY_STEP: usize = 120;
/// Entries of one folder shown; a long folder says so.
const MAX_FILE_ROWS: usize = 500;
/// Decoded thumbnails kept; past this the cache starts over.
const MAX_THUMBS: usize = 600;

/// What the hub has from one phone.
#[derive(Default)]
pub struct PhoneData {
    pub sms: PhoneSms,
    pub contacts: PhoneContacts,
    pub gallery: PhoneGallery,
    pub folder: PhoneFolder,
    pub screen: Option<PhoneVideo>,
    pub camera: Option<PhoneVideo>,
}

/// What's picked in the Gallery and Files tabs, for one phone.
#[derive(Default)]
pub struct Picks {
    pub phone: String,
    pub gallery: HashSet<i64>,
    pub gallery_shown: usize,
    pub files: HashSet<String>,
}

/// Thumbnails decoded from the gallery's base64 JPEGs, by phone and item.
#[derive(Default)]
pub struct Thumbs(HashMap<(String, i64), Option<Image>>);

impl Thumbs {
    /// For the snapshots: a picture in place of the phone's thumbnail.
    pub fn insert(&mut self, phone: &str, id: i64, image: Image) {
        self.0.insert((phone.to_string(), id), Some(image));
    }

    fn get(&mut self, phone: &str, item: &dysklink::proto::GalleryItem) -> Option<Image> {
        if self.0.len() >= MAX_THUMBS {
            self.0.clear();
        }
        self.0
            .entry((phone.to_string(), item.id))
            .or_insert_with(|| item.thumb.as_deref().and_then(decode_thumb))
            .clone()
    }
}

/// A base64 JPEG as an image, or None when it isn't one (or is too big for a thumbnail).
pub fn decode_thumb(base64: &str) -> Option<Image> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64.trim())
        .ok()?;
    decode_jpeg(&bytes, 1024, 0).map(Image::from_rgba8)
}

pub type Pixels = slint::SharedPixelBuffer<slint::Rgba8Pixel>;

/// A JPEG as RGBA pixels turned clockwise by [rotation] (0, 90, 180, or 270), or None when it isn't one or a side is
/// over [max_side]. Pixels can go to the window's thread, unlike an [Image].
pub fn decode_jpeg(bytes: &[u8], max_side: u16, rotation: i32) -> Option<Pixels> {
    let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    if info.width == 0 || info.height == 0 || info.width > max_side || info.height > max_side {
        return None;
    }
    let pixels = decoder.decode().ok()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let rgb = |i: usize| -> slint::Rgba8Pixel {
        match info.pixel_format {
            jpeg_decoder::PixelFormat::L8 => {
                let g = pixels[i];
                slint::Rgba8Pixel {
                    r: g,
                    g,
                    b: g,
                    a: 255,
                }
            }
            _ => slint::Rgba8Pixel {
                r: pixels[i * 3],
                g: pixels[i * 3 + 1],
                b: pixels[i * 3 + 2],
                a: 255,
            },
        }
    };
    let per_pixel = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => 3,
        jpeg_decoder::PixelFormat::L8 => 1,
        _ => return None,
    };
    if pixels.len() != w * h * per_pixel {
        return None;
    }
    let turned = rotation.rem_euclid(360) / 90 % 2 == 1;
    let (out_w, out_h) = if turned { (h, w) } else { (w, h) };
    let mut out = Pixels::new(out_w as u32, out_h as u32);
    let slice = out.make_mut_slice();
    for y in 0..h {
        for x in 0..w {
            let (tx, ty) = match rotation.rem_euclid(360) {
                90 => (h - 1 - y, x),
                180 => (w - 1 - x, h - 1 - y),
                270 => (y, w - 1 - x),
                _ => (x, y),
            };
            slice[ty * out_w + tx] = rgb(y * w + x);
        }
    }
    Some(out)
}

/// What the window has open.
pub struct PageInput {
    pub tab: i32,
    pub open_thread: String,
    pub compose_to: String,
    pub query: String,
}

/// The Screen or Camera tab, without its picture.
#[derive(Default)]
pub struct VideoState {
    pub idle: bool,
    pub waiting: bool,
    pub live: bool,
    pub error: String,
    pub lens: String,
    pub has_flash: bool,
    pub torch: bool,
    /// Taps reach the phone: it shares Control from computer.
    pub control: bool,
}

#[derive(Default)]
pub struct PhonePage {
    pub blocked_title: String,
    pub blocked_body: String,
    pub threads: Vec<ThreadRow>,
    pub sms_loading: bool,
    pub thread_title: String,
    pub bubbles: Vec<Bubble>,
    pub bubbles_note: String,
    /// Where an SMS typed now goes; empty for nowhere.
    pub send_to: String,
    pub can_send: bool,
    pub contact_rows: Vec<ContactRow>,
    pub contacts_line: String,
    pub contacts_loading: bool,
    pub gallery_tiles: Vec<GalleryTile>,
    pub gallery_line: String,
    pub gallery_loading: bool,
    /// Show more can show or read more.
    pub gallery_more: bool,
    pub gallery_picked: i32,
    pub folder_label: String,
    pub folder_at_top: bool,
    pub file_rows: Vec<FileRow>,
    pub files_line: String,
    pub files_loading: bool,
    pub files_error: String,
    pub files_hidden: bool,
    pub files_can_edit: bool,
    pub files_picked: i32,
    pub video: VideoState,
    /// Nothing read yet: ask the phone.
    pub load_sms: bool,
    pub load_contacts: bool,
    pub load_gallery: bool,
    pub load_folder: bool,
}

/// A tab and what it needs from the phone.
struct Needs {
    /// "Messages need", "The gallery needs".
    needs: &'static str,
    /// "its messages".
    shares: &'static str,
    /// The switch under Phone data for PC on the phone.
    switch: &'static str,
    cap: &'static str,
    /// None when the phone has no switch for it (the camera asks with a tap each time).
    feature: Option<&'static str>,
}

const MESSAGES: Needs = Needs {
    needs: "Messages need",
    shares: "its messages",
    switch: "SMS",
    cap: proto::CAP_PC_SMS,
    feature: Some("sms"),
};
const CONTACTS: Needs = Needs {
    needs: "Contacts need",
    shares: "its contacts",
    switch: "Contacts",
    cap: proto::CAP_PC_CONTACTS,
    feature: Some("contacts"),
};
const GALLERY: Needs = Needs {
    needs: "The gallery needs",
    shares: "its gallery",
    switch: "Gallery",
    cap: proto::CAP_PC_GALLERY,
    feature: Some("gallery"),
};
const FILES: Needs = Needs {
    needs: "Files need",
    shares: "its files",
    switch: "Files",
    cap: proto::CAP_PC_FILES,
    feature: Some("files"),
};
const SCREEN: Needs = Needs {
    needs: "The screen needs",
    shares: "its screen",
    switch: "Screen requests",
    cap: proto::CAP_PC_SCREEN,
    feature: Some("screen"),
};
const CAMERA: Needs = Needs {
    needs: "The camera needs",
    shares: "its camera",
    switch: "",
    cap: proto::CAP_PC_CAMERA,
    feature: None,
};

/// Why a tab can't show for [phone], or None when it can. What was read already still shows while it's offline.
fn blocked(phone: &PhoneView, tab: &Needs, loaded: bool) -> Option<(String, String)> {
    if !phone.connected {
        return (!loaded).then(|| {
            (
                format!("{} isn't connected", phone.name),
                "Open DyskLink on the phone, on the same Wi-Fi as this PC.".to_string(),
            )
        });
    }
    if !phone.caps.iter().any(|c| c == tab.cap) {
        return Some((
            format!("{} a newer DyskLink on {}", tab.needs, phone.name),
            "Update DyskLink on the phone, then open it once so it connects again.".into(),
        ));
    }
    let feature = tab.feature?;
    if !phone.features.iter().any(|f| f == feature) {
        let permission = match feature {
            "files" => "",
            "screen" => " Android still asks every time before the screen is shared.",
            _ => " The phone asks for permission the first time.",
        };
        return Some((
            format!("{} doesn't share {}", phone.name, tab.shares),
            format!("On the phone, open DyskLink, choose this PC, then Phone data for PC, and turn on {}.{permission}", tab.switch),
        ));
    }
    None
}

pub fn build(
    phone: &PhoneView,
    data: &PhoneData,
    input: &PageInput,
    picks: &Picks,
    thumbs: &mut Thumbs,
) -> PhonePage {
    let mut page = PhonePage::default();
    let (sms, contacts) = (&data.sms, &data.contacts);
    match input.tab {
        TAB_MESSAGES => {
            if let Some((title, body)) = blocked(phone, &MESSAGES, sms.loaded) {
                (page.blocked_title, page.blocked_body) = (title, body);
                return page;
            }
            let ready = phone.connected;
            page.load_sms = ready && !sms.loaded && !sms.loading;
            // Names on conversations come from the contacts, when the phone shares them.
            let shares_contacts = phone.features.iter().any(|f| f == "contacts")
                && phone.caps.iter().any(|c| c == proto::CAP_PC_CONTACTS);
            page.load_contacts = ready && shares_contacts && !contacts.loaded && !contacts.loading;
            messages(&mut page, phone, sms, contacts, input);
        }
        TAB_CONTACTS => {
            if let Some((title, body)) = blocked(phone, &CONTACTS, contacts.loaded) {
                (page.blocked_title, page.blocked_body) = (title, body);
                return page;
            }
            page.load_contacts = phone.connected && !contacts.loaded && !contacts.loading;
            contact_list(&mut page, phone, contacts, &input.query);
        }
        TAB_GALLERY => {
            let gallery = &data.gallery;
            if let Some((title, body)) = blocked(phone, &GALLERY, !gallery.items.is_empty()) {
                (page.blocked_title, page.blocked_body) = (title, body);
                return page;
            }
            page.load_gallery = phone.connected
                && gallery.items.is_empty()
                && !gallery.loading
                && !gallery.end
                && gallery.error.is_none();
            gallery_grid(&mut page, phone, gallery, picks, thumbs);
        }
        TAB_FILES => {
            let folder = &data.folder;
            if let Some((title, body)) = blocked(phone, &FILES, !folder.entries.is_empty()) {
                (page.blocked_title, page.blocked_body) = (title, body);
                return page;
            }
            page.load_folder = phone.connected
                && folder.entries.is_empty()
                && !folder.loading
                && folder.error.is_none();
            file_list(&mut page, folder, picks);
            page.files_can_edit = phone.connected && phone.features.iter().any(|f| f == "files-edit");
        }
        TAB_SCREEN | TAB_CAMERA => {
            let (needs, video) = if input.tab == TAB_SCREEN {
                (&SCREEN, &data.screen)
            } else {
                (&CAMERA, &data.camera)
            };
            if let Some((title, body)) = blocked(phone, needs, false) {
                (page.blocked_title, page.blocked_body) = (title, body);
                return page;
            }
            page.video = VideoState {
                idle: video.as_ref().is_none_or(|v| v.error.is_some()),
                waiting: video.as_ref().is_some_and(|v| v.waiting),
                live: video.as_ref().is_some_and(|v| v.live),
                error: video
                    .as_ref()
                    .and_then(|v| v.error.clone())
                    .unwrap_or_default(),
                lens: video
                    .as_ref()
                    .and_then(|v| v.lens.clone())
                    .unwrap_or_default(),
                has_flash: video.as_ref().is_some_and(|v| v.has_flash),
                torch: video.as_ref().is_some_and(|v| v.torch),
                control: phone.features.iter().any(|f| f == "control"),
            };
        }
        _ => {}
    }
    page
}

fn messages(
    page: &mut PhonePage,
    phone: &PhoneView,
    sms: &PhoneSms,
    contacts: &PhoneContacts,
    input: &PageInput,
) {
    let names = phonedata::names_by_number(&contacts.list);
    let label =
        |address: &str| phonedata::name_for(&names, address).unwrap_or_else(|| address.to_string());
    let threads = phonedata::threads(&sms.messages);
    page.sms_loading = sms.loading;
    page.threads = threads
        .iter()
        .map(|t| {
            let name = label(&t.address);
            let latest = t.latest();
            ThreadRow {
                id: t.id.to_string().into(),
                initials: initials_for(&name).into(),
                name: name.into(),
                preview: format!(
                    "{}{}",
                    if latest.outgoing { "You: " } else { "" },
                    one_line(&latest.body)
                )
                .into(),
                time: short_time(latest.time).into(),
            }
        })
        .collect();

    let new = input.open_thread == NEW_THREAD;
    let thread: Option<&SmsThread> = if new {
        None
    } else if input.open_thread.is_empty() {
        threads.first()
    } else {
        threads
            .iter()
            .find(|t| t.id.to_string() == input.open_thread)
    };
    let address = if new {
        input.compose_to.trim().to_string()
    } else {
        thread.map(|t| t.address.clone()).unwrap_or_default()
    };
    page.thread_title = thread.map(|t| label(&t.address)).unwrap_or_default();
    if let Some(name) =
        thread.and_then(|t| phonedata::name_for(&names, &t.address).map(|n| (n, &t.address)))
    {
        page.thread_title = format!("{}  {}", name.0, name.1);
    }

    let mut list: Vec<Bubble> = Vec::new();
    if let Some(thread) = thread {
        let shown = thread.messages.len().min(MAX_BUBBLES);
        if thread.messages.len() > shown {
            page.bubbles_note =
                format!("The newest {shown} messages. Older ones are on the phone.");
        }
        list.extend(thread.messages[..shown].iter().rev().map(|m| Bubble {
            body: m.body.clone().into(),
            state: full_time(m.time).into(),
            outgoing: m.outgoing,
            failed: false,
        }));
    }
    // Sent from here: shown until the phone's own copy of it arrives.
    let messages = thread.map(|t| t.messages.as_slice()).unwrap_or_default();
    if !address.is_empty() {
        for out in sms
            .sent
            .iter()
            .rev()
            .filter(|o| phonedata::same_number(&o.address, &address))
        {
            let arrived = out.ok == Some(true)
                && messages
                    .iter()
                    .any(|m| m.outgoing && m.body == out.body && m.time >= out.time - 120_000);
            if arrived {
                continue;
            }
            let state = match out.ok {
                None => "Sending...".to_string(),
                Some(true) => "Sent".to_string(),
                Some(false) => format!(
                    "Not sent: {}",
                    out.error.as_deref().unwrap_or("the phone couldn't send it")
                ),
            };
            list.push(Bubble {
                body: out.body.clone().into(),
                state: state.into(),
                outgoing: true,
                failed: out.ok == Some(false),
            });
        }
    }
    if list.is_empty() {
        page.bubbles_note = if new {
            "Type a number, then the message.".into()
        } else if threads.is_empty() {
            String::new()
        } else {
            "Choose a conversation.".into()
        };
    }
    page.bubbles = list;
    page.can_send = phone.connected && !address.is_empty() && address.chars().count() <= 64;
    page.send_to = address;
}

fn contact_list(page: &mut PhonePage, phone: &PhoneView, contacts: &PhoneContacts, query: &str) {
    page.contacts_loading = contacts.loading;
    let found = phonedata::search(&contacts.list, query);
    let total = contacts.list.len();
    page.contacts_line = if contacts.loading && total == 0 {
        format!("Reading contacts from {}...", phone.name)
    } else if query.trim().is_empty() {
        format!("{total} contact{}", if total == 1 { "" } else { "s" })
    } else {
        format!("{} of {total} contacts match", found.len())
    };
    if found.len() > MAX_SHOWN {
        page.contacts_line.push_str(&format!(
            ". The first {MAX_SHOWN} show; search to find the others."
        ));
    }
    let sectioned = query.trim().is_empty();
    let mut last = String::new();
    page.contact_rows = found
        .into_iter()
        .take(MAX_SHOWN)
        .map(|c| {
            let section = phonedata::section(&c.name);
            let first = sectioned && section != last;
            last = section.clone();
            let phones: Vec<SharedString> = c.phones.iter().map(|p| p.as_str().into()).collect();
            ContactRow {
                section: if first {
                    section.into()
                } else {
                    SharedString::new()
                },
                name: c.name.clone().into(),
                initials: phonedata::initials(&c.name).into(),
                phones: ModelRc::new(VecModel::from(phones)),
            }
        })
        .collect();
}

fn gallery_grid(
    page: &mut PhonePage,
    phone: &PhoneView,
    gallery: &PhoneGallery,
    picks: &Picks,
    thumbs: &mut Thumbs,
) {
    let shown = picks
        .gallery_shown
        .max(GALLERY_STEP)
        .min(gallery.items.len());
    page.gallery_loading = gallery.loading;
    page.gallery_tiles = gallery.items[..shown]
        .iter()
        .map(|item| {
            let thumb = thumbs.get(&phone.id, item);
            GalleryTile {
                id: item.id.to_string().into(),
                has_thumb: thumb.is_some(),
                thumb: thumb.unwrap_or_default(),
                name: item.name.clone().into(),
                badge: if item.video {
                    item.duration_ms
                        .map(duration)
                        .unwrap_or_else(|| "Video".into())
                        .into()
                } else {
                    SharedString::new()
                },
                picked: picks.gallery.contains(&item.id),
            }
        })
        .collect();
    let count = gallery.items.len();
    let (photos, videos) =
        gallery.items.iter().fold(
            (0, 0),
            |(p, v), i| if i.video { (p, v + 1) } else { (p + 1, v) },
        );
    page.gallery_line = if count == 0 {
        if gallery.loading {
            format!("Reading the gallery on {}...", phone.name)
        } else {
            "No photos or videos on the phone.".into()
        }
    } else {
        let what = format!(
            "{} photo{}, {} video{}",
            photos,
            if photos == 1 { "" } else { "s" },
            videos,
            if videos == 1 { "" } else { "s" }
        );
        let more = if gallery.end { "" } else { " so far" };
        format!("{what}{more}, newest first")
    };
    if let Some(error) = &gallery.error {
        page.gallery_line = format!("{}. {error}", page.gallery_line);
    }
    page.gallery_more = shown < count || (!gallery.end && !gallery.loading && phone.connected);
    page.gallery_picked = picks.gallery.len() as i32;
}

fn file_list(page: &mut PhonePage, folder: &PhoneFolder, picks: &Picks) {
    page.folder_at_top = folder.folder.is_empty();
    page.folder_label = if folder.folder.is_empty() {
        "Internal storage".into()
    } else {
        format!("Internal storage / {}", folder.folder.replace('/', " / "))
    };
    page.files_loading = folder.loading;
    page.files_hidden = folder.show_hidden;
    page.files_error = folder.error.clone().unwrap_or_default();
    let mut entries: Vec<&dysklink::proto::FsEntry> = folder.entries.iter().collect();
    entries.sort_by_cached_key(|e| (!e.is_directory, e.name.to_lowercase()));
    let path_of = |name: &str| {
        if folder.folder.is_empty() {
            name.to_string()
        } else {
            format!("{}/{name}", folder.folder)
        }
    };
    page.file_rows = entries
        .iter()
        .take(MAX_FILE_ROWS)
        .map(|e| {
            let path = path_of(&e.name);
            let when = if e.modified > 0 {
                local(e.modified)
                    .map(|t| t.format("%-d %b %Y").to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let detail = if e.is_directory {
                if when.is_empty() {
                    "Folder".to_string()
                } else {
                    format!("Folder, {when}")
                }
            } else if when.is_empty() {
                size_text(e.size)
            } else {
                format!("{}, {when}", size_text(e.size))
            };
            FileRow {
                picked: picks.files.contains(&path),
                path: path.into(),
                name: e.name.clone().into(),
                folder: e.is_directory,
                detail: detail.into(),
            }
        })
        .collect();
    let (dirs, files) = entries.iter().fold((0, 0), |(d, f), e| {
        if e.is_directory {
            (d + 1, f)
        } else {
            (d, f + 1)
        }
    });
    page.files_line = if folder.loading && entries.is_empty() {
        "Opening the folder...".into()
    } else if entries.is_empty() {
        "This folder is empty.".into()
    } else {
        format!(
            "{dirs} folder{}, {files} file{}",
            if dirs == 1 { "" } else { "s" },
            if files == 1 { "" } else { "s" }
        )
    };
    if entries.len() > MAX_FILE_ROWS {
        page.files_line
            .push_str(&format!(". The first {MAX_FILE_ROWS} show."));
    }
    page.files_picked = picks.files.len() as i32;
}

/// "1:01", or "1:02:03".
fn duration(ms: i64) -> String {
    let all = ms.max(0) / 1000;
    let (h, m, s) = (all / 3600, all / 60 % 60, all % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn size_text(bytes: i64) -> String {
    let b = bytes.max(0) as f64;
    match b {
        b if b < 1024.0 => format!("{} B", b as i64),
        b if b < 1024.0 * 1024.0 => format!("{:.0} KB", b / 1024.0),
        b if b < 1024.0 * 1024.0 * 1024.0 => format!("{:.1} MB", b / 1024.0 / 1024.0),
        b => format!("{:.1} GB", b / 1024.0 / 1024.0 / 1024.0),
    }
}

fn initials_for(name: &str) -> String {
    // A number gets "#"; a sender such as a bank gets its letters.
    phonedata::initials(name)
}

fn one_line(text: &str) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(120).collect()
}

fn local(ms: i64) -> Option<chrono::DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

/// "14:05" within a day, else "3 Dec".
fn short_time(ms: i64) -> String {
    let Some(time) = local(ms) else {
        return String::new();
    };
    if dysklink::now_ms() - ms < 86_400_000 {
        time.format("%H:%M").to_string()
    } else {
        time.format("%-d %b").to_string()
    }
}

/// "3 Dec, 14:05".
fn full_time(ms: i64) -> String {
    local(ms)
        .map(|t| t.format("%-d %b, %H:%M").to_string())
        .unwrap_or_default()
}

/// "SMS from Budi", with the body cut short, for a notification.
pub fn sms_notification(name: &str, body: &str) -> (String, String) {
    let mut text: String = body.chars().take(200).collect();
    if body.chars().count() > 200 {
        text.push('…');
    }
    (format!("SMS from {name}"), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 12 by 8 JPEG, as a phone's thumbnail comes.
    const JPEG: &str = "/9j/4AAQSkZJRgABAQAASABIAAD/4QBMRXhpZgAATU0AKgAAAAgAAYdpAAQAAAABAAAAGgAAAAAAA6ABAAMAAAABAAEAAKACAAQAAAABAAAADKADAAQAAAABAAAACAAAAAD/7QA4UGhvdG9zaG9wIDMuMAA4QklNBAQAAAAAAAA4QklNBCUAAAAAABDUHYzZjwCyBOmACZjs+EJ+/8AAEQgACAAMAwEiAAIRAQMRAf/EAB8AAAEFAQEBAQEBAAAAAAAAAAABAgMEBQYHCAkKC//EALUQAAIBAwMCBAMFBQQEAAABfQECAwAEEQUSITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYXGBkaJSYnKCkqNDU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6g4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrCw8TFxsfIycrS09TV1tfY2drh4uPk5ebn6Onq8fLz9PX29/j5+v/EAB8BAAMBAQEBAQEBAQEAAAAAAAABAgMEBQYHCAkKC//EALURAAIBAgQEAwQHBQQEAAECdwABAgMRBAUhMQYSQVEHYXETIjKBCBRCkaGxwQkjM1LwFWJy0QoWJDThJfEXGBkaJicoKSo1Njc4OTpDREVGR0hJSlNUVVZXWFlaY2RlZmdoaWpzdHV2d3h5eoKDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uLj5OXm5+jp6vLz9PX29/j5+v/bAEMAAgICAgICBAICBAYEBAQGCAYGBgYICggICAgICgwKCgoKCgoMDAwMDAwMDA4ODg4ODhAQEBAQEhISEhISEhISEv/bAEMBAwMDBQQFCAQECBMNCw0TExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTE//dAAQAAf/aAAwDAQACEQMRAD8A9/1Wxt7p5m+IU0q66JW+2Jdv5c7NuO3ZJKdiRhcHIR2PIAC4rrPDqfHKOzeP4Stqb6GHxCU3eWW2r5mzeAdm7O3gcdec1y37TX/JYdU/3l/9BFffn7Mn/JHtN/3pP/QjX0s5csVI/mTBYRV8VPDqTjbm96LtJ8sravre933av6//2Q==";

    #[test]
    fn thumbnails_decode_and_bad_ones_are_skipped() {
        let image = decode_thumb(JPEG).expect("a JPEG thumbnail");
        assert_eq!((image.size().width, image.size().height), (12, 8));
        assert!(decode_thumb("bm90IGEganBlZw==").is_none());
        assert!(decode_thumb("%%%").is_none());
    }

    #[test]
    fn camera_pictures_turn_upright() {
        use base64::Engine as _;
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(JPEG)
            .unwrap();
        let size = |r| decode_jpeg(&jpeg, 4096, r).map(|p| (p.width(), p.height()));
        assert_eq!(size(0), Some((12, 8)));
        assert_eq!(size(90), Some((8, 12)));
        assert_eq!(size(180), Some((12, 8)));
        assert_eq!(size(270), Some((8, 12)));
        assert_eq!(size(-90), Some((8, 12)));
        assert_eq!(
            decode_jpeg(&jpeg, 10, 0).map(|p| p.width()),
            None,
            "too big"
        );
        // Turning 90 clockwise moves the top-left pixel to the top-right.
        let flat = decode_jpeg(&jpeg, 4096, 0).unwrap();
        let turned = decode_jpeg(&jpeg, 4096, 90).unwrap();
        assert_eq!(flat.as_slice()[0], turned.as_slice()[7]);
    }

    #[test]
    fn sizes_and_lengths_read_well() {
        assert_eq!(duration(61_000), "1:01");
        assert_eq!(duration(3_723_000), "1:02:03");
        assert_eq!(size_text(1_200), "1 KB");
        assert_eq!(size_text(2_480_000), "2.4 MB");
        assert_eq!(size_text(500), "500 B");
    }
}
