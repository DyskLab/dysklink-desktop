//! The window, the tray, the clipboard, and notifications around the hub.

use crate::clipimage;
use crate::phonepage::{self, PageInput, PhoneData, PhonePage, Picks, Thumbs};
use crate::ringer::Ringer;
use anyhow::Result;
use dysklink::autostart;
use dysklink::hints::{self, HintData};
use dysklink::hub::{Hub, HubConfig, HubEvents, VideoKind};
use dysklink::input::os::PcInput;
use dysklink::input::{InputEvent, Media, Route};
use dysklink::proto::{CallEvent, NotificationItem, SmsItem};
use dysklink::screenout;
use dysklink::settings::Settings;
use dysklink::soundout;
use dysklink::transfers::Status;
use dysklink::updates::{self, Release};
use dysklink::usb::{self, UsbBridge};
use dysklink::{platform, transfers};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

slint::include_modules!();

mod authui;
mod batteryui;
mod careui;
mod clipui;
mod gameui;
mod islandui;
mod keylockui;
mod phoneui;
mod launcherui;
mod tidyui;
mod trayui;
mod vddui;
mod sharedui;
mod toolsui;

const CLIPBOARD_POLL: Duration = Duration::from_millis(700);

struct Ui {
    window: slint::Weak<AppWindow>,
    hub: OnceLock<Weak<Hub>>,
    settings: Arc<Settings>,
    /// The text last put on the clipboard from a phone, or last sent: the watcher doesn't send it back.
    last_clip: Mutex<String>,
    clipboard: Mutex<Option<arboard::Clipboard>>,
    ringer: Arc<Ringer>,
    /// The phone ringing this PC now.
    ringing_from: Mutex<Option<String>>,
    /// Firewall and network hints, from the last check; shown while no phone is connected.
    hints: Mutex<Vec<HintData>>,
    /// A newer DyskLink that wasn't skipped.
    update: Mutex<Option<Release>>,
    /// Phones on a USB cable; set once the hub listens.
    usb: OnceLock<Arc<UsbBridge>>,
    /// The picture last put on the clipboard from a computer, or last sent, by its fingerprint.
    last_image: Mutex<Option<String>>,
    /// The pointer and keys of this PC, for the touchpad and keyboard on phones.
    input: OnceLock<PcInput>,
    /// What control from a phone still needs here, under "Phones can control this PC".
    control_hints: Mutex<Vec<HintData>>,
    /// One mouse and keyboard with a Mac.
    shared: sharedui::Shared,
    /// What was copied here, for the Clipboard page.
    history: Mutex<dysklink::cliphistory::History>,
}

impl Ui {
    fn hub(&self) -> Option<Arc<Hub>> {
        self.hub.get().and_then(Weak::upgrade)
    }

    /// Copies the hub's state into the window, on the window's thread.
    fn refresh(self: &Arc<Self>) {
        let Some(hub) = self.hub() else { return };
        let phones: Vec<Phone> = hub
            .phones()
            .into_iter()
            // Computers only show while syncing with them is on, or once paired.
            .filter(|p| !p.is_computer() || p.paired || hub.computers_enabled())
            .map(|p| Phone {
                computer: p.is_computer(),
                kind: device_kind(&p.platform).into(),
                id: p.id.into(),
                name: p.name.into(),
                model: p.model.into(),
                connected: p.connected,
                paired: p.paired,
                usb: p.via_usb,
                ringing: p.ringing,
                battery: p
                    .info
                    .as_ref()
                    .and_then(|i| i.battery_percent)
                    .unwrap_or(-1),
                charging: p.info.as_ref().and_then(|i| i.is_charging).unwrap_or(false),
            })
            .collect();
        let rows: Vec<TransferRow> = hub
            .transfers
            .list()
            .into_iter()
            .take(50)
            .map(transfer_row)
            .collect();
        let pairing = hub.pairing();
        let any_connected = phones.iter().any(|p| p.connected);
        let hints: Vec<Hint> = if any_connected {
            Vec::new()
        } else {
            self.hints.lock().unwrap().iter().map(hint_row).collect()
        };
        let control_hints: Vec<Hint> = self
            .control_hints
            .lock()
            .unwrap()
            .iter()
            .map(hint_row)
            .collect();
        // Cheap (the session type), so read again with each refresh, the window getting focus included.
        let screen_hints: Vec<Hint> = if self.screen_out_on() {
            hints::screen_out(screenout::os::refusal().as_deref(), &hints::on_path)
                .iter()
                .chain(&hints::second_display(screenout::extend::tools_missing(), &hints::on_path))
                .map(hint_row)
                .collect()
        } else {
            Vec::new()
        };
        let sound_hints: Vec<Hint> = if self.sound_out_on() {
            hints::sound_out(cfg!(target_os = "linux"), &hints::on_path)
                .iter()
                .map(hint_row)
                .collect()
        } else {
            Vec::new()
        };
        let listener = hub
            .sound_listener()
            .map(|id| capitalized(&phone_name(&hub, &id)))
            .unwrap_or_default();
        let phone_sound = hub
            .phone_sound_from()
            .map(|id| capitalized(&phone_name(&hub, &id)))
            .unwrap_or_default();
        let viewer = hub
            .screen_viewer()
            .map(|id| capitalized(&phone_name(&hub, &id)))
            .unwrap_or_default();
        let ringing = self
            .ringing_from
            .lock()
            .unwrap()
            .as_deref()
            .map(|id| capitalized(&phone_name(&hub, id)))
            .unwrap_or_default();
        let update = self
            .update
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| r.version.clone())
            .unwrap_or_default();
        sharedui::sync(self);
        let shared_view = sharedui::view(self, &hub);
        let usb_card = self.usb.get().map(|bridge| {
            UsbCard::of(&bridge.state(), phones.iter().any(|p| p.connected && p.usb))
        });
        let window = self.window.clone();
        let page_hub = hub.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = window.upgrade() else {
                return;
            };
            let selected = window.get_selected();
            let count = phones.len() as i32;
            window.set_has_computers(phones.iter().any(|p| p.computer));
            window.set_phones(ModelRc::new(VecModel::from(phones)));
            window.set_hints(ModelRc::new(VecModel::from(hints)));
            window.set_control_hints(ModelRc::new(VecModel::from(control_hints)));
            window.set_screen_hints(ModelRc::new(VecModel::from(screen_hints)));
            window.set_screen_viewer(viewer.into());
            window.set_sound_hints(ModelRc::new(VecModel::from(sound_hints)));
            window.set_sound_listener(listener.into());
            if phone_sound.is_empty() {
                window.set_phone_sound_muted(false);
            }
            window.set_phone_sound(phone_sound.into());
            window.set_ringing_from(ringing.into());
            window.set_update_version(update.into());
            sharedui::show(&window, shared_view);
            if let Some(card) = usb_card {
                card.show(&window);
            }
            if selected >= count {
                window.set_selected((count - 1).max(0));
            }
            window.set_transfers(ModelRc::new(VecModel::from(rows)));
            show_page(&window, &page_hub);
            window.set_pairing(pairing.is_some());
            if let Some(p) = pairing {
                window.set_pairing_code(spaced(&p.code).into());
                window.set_pairing_name(p.phone_name.into());
                window.set_pairing_error(p.error.unwrap_or_default().into());
                window.set_pairing_outdated(p.outdated);
                window.set_pairing_typing(p.typing);
                window.set_pairing_sent(p.sent);
                window.set_pairing_attempts(p.attempts as i32);
                // A phone asking to pair brings the window up, wherever it was.
                let _ = window.show();
            }
        });
    }

    fn sound_out_on(&self) -> bool {
        self.settings.bool("soundOut", false)
    }

    fn screen_out_on(&self) -> bool {
        self.settings.bool("screenOut", false)
    }

    fn control_on(&self) -> bool {
        self.settings.bool("control", true)
    }

    /// After the switch or the way in changed: tells phones whether control works now, and redoes the hints.
    fn control_changed(self: &Arc<Self>) {
        let route = self
            .input
            .get()
            .map_or(Route::None("Starting".into()), PcInput::route);
        let on = self.control_on();
        if let Some(hub) = self.hub() {
            hub.set_control(on, route.usable());
        }
        sharedui::sync(self);
        let found = if on {
            let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
            hints::control(&hints::ControlHost {
                linux: cfg!(target_os = "linux"),
                route,
                on_path: &hints::on_path,
                desktop,
            })
        } else {
            Vec::new()
        };
        let changed = *self.control_hints.lock().unwrap() != found;
        if changed {
            *self.control_hints.lock().unwrap() = found;
            self.refresh();
        }
    }

    fn set_clipboard(&self, text: &str) -> bool {
        let mut clipboard = self.clipboard.lock().unwrap();
        if clipboard.is_none() {
            *clipboard = arboard::Clipboard::new().ok();
        }
        let Some(board) = clipboard.as_mut() else {
            return false;
        };
        *self.last_clip.lock().unwrap() = text.to_string();
        match board.set_text(text) {
            Ok(()) => true,
            Err(error) => {
                log::warn!("Can't set the clipboard: {error}");
                *clipboard = None;
                false
            }
        }
    }
}

/// What the USB card shows, made off the window's thread.
struct UsbCard {
    on: bool,
    status: String,
    rows: Vec<UsbRow>,
    needs_adb: bool,
    downloading: bool,
    progress: i32,
    error: String,
    help: String,
}

impl UsbCard {
    fn of(state: &usb::UsbState, over_usb: bool) -> UsbCard {
        let rows = if state.enabled {
            state
                .devices
                .iter()
                .map(|d| UsbRow {
                    name: if d.model.is_empty() {
                        d.serial.clone()
                    } else {
                        d.model.clone()
                    }
                    .into(),
                    help: d.help().unwrap_or("").into(),
                })
                .collect()
        } else {
            Vec::new()
        };
        UsbCard {
            on: state.enabled,
            status: usb::status(state, over_usb).into(),
            rows,
            needs_adb: state.adb.is_none(),
            downloading: state.downloading,
            progress: state.progress.map_or(-1, |p| (p * 100.0).round() as i32),
            error: state.download_error.clone().unwrap_or_default(),
            // Drivers and udev rules matter once adb is there and still sees no phone.
            help: if state.enabled
                && state.adb.is_some()
                && !over_usb
                && !state.devices.iter().any(|d| d.ready())
            {
                usb::help().into()
            } else {
                String::new()
            },
        }
    }

    fn show(self, window: &AppWindow) {
        window.set_usb_on(self.on);
        window.set_usb_status(self.status.into());
        window.set_usb_devices(ModelRc::new(VecModel::from(self.rows)));
        window.set_usb_needs_adb(self.needs_adb);
        window.set_usb_downloading(self.downloading);
        window.set_usb_progress(self.progress);
        window.set_usb_error(self.error.into());
        window.set_usb_help(self.help.into());
    }
}

/// "123456" as "123 456", easier to read and type.
fn spaced(code: &str) -> String {
    if code.len() == 6 {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_string()
    }
}

fn transfer_row(t: transfers::Transfer) -> TransferRow {
    let progress = if t.size > 0 {
        t.transferred as f32 / t.size as f32
    } else {
        0.0
    };
    let detail = match t.status {
        Status::Active => String::new(),
        Status::Done if t.outgoing => "Sent".to_string(),
        Status::Done => {
            let folder = t
                .uri
                .as_deref()
                .map(PathBuf::from)
                .and_then(|p| p.parent().map(|d| d.display().to_string()));
            folder
                .map(|f| format!("Saved in {f}"))
                .unwrap_or_else(|| "Saved".to_string())
        }
        Status::Failed => t.detail.clone().unwrap_or_else(|| "Failed".to_string()),
    };
    TransferRow {
        id: t.id.into(),
        name: t.name.into(),
        detail: detail.into(),
        progress,
        outgoing: t.outgoing,
        active: t.status == Status::Active,
        failed: t.status == Status::Failed,
        can_open: t.status == Status::Done
            && !t.outgoing
            && t.uri
                .as_deref()
                .is_some_and(|u| std::path::Path::new(u).exists()),
    }
}

/// What a device is, under its name.
fn device_kind(platform: &str) -> &'static str {
    match platform {
        "macos" => "Mac",
        "windows" => "Windows PC",
        "linux" => "Linux PC",
        _ => "Phone",
    }
}

fn phone_name(hub: &Hub, id: &str) -> String {
    hub.phones()
        .into_iter()
        .find(|p| p.id == id)
        .map(|p| p.name)
        .unwrap_or_else(|| "a phone".into())
}

/// The paired phone shown in the window, if a phone (not a computer) is shown.
fn current_phone(window: &AppWindow) -> Option<String> {
    let row = window
        .get_phones()
        .row_data(window.get_selected().max(0) as usize)?;
    (row.paired && !row.computer).then(|| row.id.to_string())
}

fn page_input(window: &AppWindow) -> PageInput {
    PageInput {
        tab: window.get_tab(),
        open_thread: window.get_open_thread().into(),
        compose_to: window.get_compose_to().into(),
        query: window.get_contact_query().into(),
    }
}

fn phone_data(hub: &Hub, id: &str) -> PhoneData {
    PhoneData {
        sms: hub.sms(id),
        contacts: hub.contacts(id),
        gallery: hub.gallery(id),
        folder: hub.phone_folder(id),
        screen: hub.video(id, VideoKind::Screen),
        camera: hub.video(id, VideoKind::Camera),
    }
}

/// Decodes the newest picture of the screen or camera shown, off the window's thread. Frames that come while one is
/// decoded are skipped, except the newest, so the picture is never behind.
struct VideoFeed {
    /// The phone and kind the window shows now.
    wanted: Mutex<Option<(String, VideoKind)>>,
    pending: std::sync::atomic::AtomicBool,
    kick: Mutex<std::sync::mpsc::Sender<()>>,
}

static FEED: OnceLock<VideoFeed> = OnceLock::new();

impl VideoFeed {
    fn start(hub: Weak<Hub>, window: slint::Weak<AppWindow>) {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let _ = FEED.set(VideoFeed {
            wanted: Mutex::new(None),
            pending: Default::default(),
            kick: Mutex::new(tx),
        });
        std::thread::Builder::new()
            .name("dysklink-video".into())
            .spawn(move || {
                let Some(feed) = FEED.get() else { return };
                while rx.recv().is_ok() {
                    feed.pending
                        .store(false, std::sync::atomic::Ordering::SeqCst);
                    let Some((phone, kind)) = feed.wanted.lock().unwrap().clone() else {
                        continue;
                    };
                    let Some(hub) = hub.upgrade() else { break };
                    let Some(video) = hub.video(&phone, kind) else {
                        continue;
                    };
                    let Some(frame) = video.frame else { continue };
                    let rotation = if kind == VideoKind::Camera {
                        video.rotation
                    } else {
                        0
                    };
                    let Some(pixels) = phonepage::decode_jpeg(&frame, 4096, rotation) else {
                        continue;
                    };
                    let window = window.clone();
                    let shown = (phone, kind);
                    let _ = slint::invoke_from_event_loop(move || {
                        let still = FEED
                            .get()
                            .is_some_and(|f| f.wanted.lock().unwrap().as_ref() == Some(&shown));
                        if let (true, Some(w)) = (still, window.upgrade()) {
                            if kind == VideoKind::Screen {
                                gameui::picture_size(pixels.width(), pixels.height());
                            }
                            w.set_video_frame(slint::Image::from_rgba8(pixels));
                        }
                    });
                }
            })
            .expect("can't start the video thread");
    }

    /// A new picture of [phone]'s [kind]: decoded when it shows.
    fn arrived(phone: &str, kind: VideoKind) {
        let Some(feed) = FEED.get() else { return };
        let wanted = feed
            .wanted
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(p, k)| p == phone && *k == kind);
        if wanted && !feed.pending.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let _ = feed.kick.lock().unwrap().send(());
        }
    }

    /// What the window shows now. A screen or camera that's no longer shown is stopped on the phone.
    fn show(window: &AppWindow, hub: &Hub, now: Option<(String, VideoKind)>) {
        let Some(feed) = FEED.get() else { return };
        let before = std::mem::replace(&mut *feed.wanted.lock().unwrap(), now.clone());
        if before == now {
            return;
        }
        window.set_video_frame(slint::Image::default());
        if let Some((phone, kind)) = before {
            hub.stop_video(&phone, kind);
        }
        if let Some((phone, kind)) = now {
            Self::arrived(&phone, kind);
        }
    }
}

thread_local! {
    /// What was read from each phone by itself once ("sms:ID"), so a failed ask doesn't repeat on every refresh.
    static ASKED: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
    /// What's picked in the Gallery and Files tabs, for the phone shown.
    static PICKS: std::cell::RefCell<Picks> = Default::default();
    static THUMBS: std::cell::RefCell<Thumbs> = Default::default();
}

/// The picks of [phone], started over when another phone is shown.
fn with_picks<R>(phone: &str, f: impl FnOnce(&mut Picks) -> R) -> R {
    PICKS.with(|p| {
        let mut picks = p.borrow_mut();
        if picks.phone != phone {
            *picks = Picks {
                phone: phone.to_string(),
                ..Default::default()
            };
        }
        f(&mut picks)
    })
}

fn build_page(window: &AppWindow, hub: &Hub) -> Option<(String, PhonePage)> {
    let id = current_phone(window)?;
    let input = page_input(window);
    if input.tab == 0 {
        return None;
    }
    let view = hub.phones().into_iter().find(|p| p.id == id)?;
    let data = phone_data(hub, &id);
    let page = with_picks(&id, |picks| {
        THUMBS.with(|t| phonepage::build(&view, &data, &input, picks, &mut t.borrow_mut()))
    });
    Some((id, page))
}

/// Fills the open tab of the phone shown, and reads its SMS or contacts the first time. On the window's thread.
fn show_page(window: &AppWindow, hub: &Hub) {
    show_commands(window, hub);
    gameui::show(window, hub);
    phoneui::show(window, hub);
    let video = current_phone(window).zip(phonepage::video_tab(window.get_tab()));
    VideoFeed::show(window, hub, video);
    let Some((id, page)) = build_page(window, hub) else {
        return;
    };
    if !page.blocked_title.is_empty() {
        // Turned off, offline, or too old: read again once it can.
        let suffix = format!(":{id}");
        ASKED.with(|a| a.borrow_mut().retain(|k| !k.ends_with(&suffix)));
    }
    let first = |kind: &str| ASKED.with(|a| a.borrow_mut().insert(format!("{kind}:{id}")));
    let (load_sms, load_contacts) = (
        page.load_sms && first("sms"),
        page.load_contacts && first("contacts"),
    );
    let (load_gallery, load_folder) = (
        page.load_gallery && first("gallery"),
        page.load_folder && first("files"),
    );
    page.show(window);
    if load_sms {
        hub.load_sms(&id);
    }
    if load_contacts {
        hub.load_contacts(&id);
    }
    if load_gallery {
        hub.load_gallery(&id, true);
    }
    if load_folder {
        hub.open_phone_folder(&id, "", None);
    }
}

/// The phone's "Let <phone> run commands", and the commands saved here.
fn show_commands(window: &AppWindow, hub: &Hub) {
    let phone = current_phone(window);
    window.set_commands_allowed(
        phone
            .as_ref()
            .is_some_and(|id| hub.command_phones().contains(id)),
    );
    window.set_terminal_allowed(
        phone
            .as_ref()
            .is_some_and(|id| hub.terminal_phones().contains(id)),
    );
    window.set_terminals_open(phone.as_ref().map_or(0, |id| hub.terminal_count(id)) as i32);
    let rows: Vec<CommandRow> = hub
        .commands
        .list()
        .into_iter()
        .map(|c| CommandRow {
            id: c.id.into(),
            name: c.name.into(),
            command: c.command.into(),
        })
        .collect();
    window.set_commands(ModelRc::new(VecModel::from(rows)));
}

/// The phones allowed to run commands and to open a terminal, under the keys the Kotlin build used.
const COMMAND_PHONES: &str = "commandPhones";
const TERMINAL_PHONES: &str = "terminalPhones";

fn phone_set(settings: &Settings, key: &str) -> std::collections::HashSet<String> {
    settings
        .string(key)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn save_phone_set(settings: &Settings, key: &str, phones: &std::collections::HashSet<String>) {
    let mut list: Vec<&str> = phones.iter().map(String::as_str).collect();
    list.sort_unstable();
    settings.set(key, &list.join(","));
}

impl PhonePage {
    fn show(self, window: &AppWindow) {
        window.set_blocked_title(self.blocked_title.into());
        window.set_blocked_body(self.blocked_body.into());
        window.set_threads(ModelRc::new(VecModel::from(self.threads)));
        window.set_sms_loading(self.sms_loading);
        window.set_thread_title(self.thread_title.into());
        window.set_bubbles(ModelRc::new(VecModel::from(self.bubbles)));
        window.set_bubbles_note(self.bubbles_note.into());
        window.set_can_send(self.can_send);
        window.set_contact_rows(ModelRc::new(VecModel::from(self.contact_rows)));
        window.set_contacts_line(self.contacts_line.into());
        window.set_contacts_loading(self.contacts_loading);
        window.set_gallery_tiles(ModelRc::new(VecModel::from(self.gallery_tiles)));
        window.set_gallery_line(self.gallery_line.into());
        window.set_gallery_loading(self.gallery_loading);
        window.set_gallery_more(self.gallery_more);
        window.set_gallery_picked(self.gallery_picked);
        window.set_folder_label(self.folder_label.into());
        window.set_folder_at_top(self.folder_at_top);
        window.set_file_rows(ModelRc::new(VecModel::from(self.file_rows)));
        window.set_files_line(self.files_line.into());
        window.set_files_loading(self.files_loading);
        window.set_files_error(self.files_error.into());
        window.set_files_hidden(self.files_hidden);
        window.set_files_can_edit(self.files_can_edit);
        window.set_files_picked(self.files_picked);
        let video = self.video;
        window.set_video_idle(video.idle);
        window.set_video_waiting(video.waiting);
        window.set_video_live(video.live);
        window.set_video_error(video.error.into());
        window.set_camera_lens(video.lens.into());
        window.set_camera_has_flash(video.has_flash);
        window.set_camera_torch(video.torch);
        window.set_screen_control(video.control);
    }
}

fn notify(title: &str, body: &str) {
    let (title, body) = (title.to_string(), body.to_string());
    std::thread::spawn(move || {
        let mut notification = notify_rust::Notification::new();
        notification.summary(&title).body(&body).appname("DyskLink");
        if let Err(error) = notification.show() {
            log::info!("Can't show a notification: {error}");
        }
    });
}

struct Events(Arc<Ui>);

impl HubEvents for Events {
    fn changed(&self) {
        self.0.refresh();
    }

    fn unlock_keyboard(&self) {
        let ui = self.0.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = ui.window.upgrade() {
                w.global::<KeyLockData>().invoke_unlock();
            }
        });
    }

    fn notch_changed(&self) {
        let ui = self.0.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let (Some(w), Some(hub)) = (ui.window.upgrade(), ui.hub()) {
                toolsui::show(&w, &hub.notch);
            }
        });
    }

    // Called with the hub's state locked: only the settings here.
    fn unpaired(&self, id: &str) {
        for key in [COMMAND_PHONES, TERMINAL_PHONES] {
            let mut phones = phone_set(&self.0.settings, key);
            if phones.remove(id) {
                save_phone_set(&self.0.settings, key, &phones);
            }
        }
    }

    fn terminal_opened(&self, from: &str) {
        let phone = self
            .0
            .hub()
            .map(|h| phone_name(&h, from))
            .unwrap_or_else(|| "a phone".into());
        notify(
            &format!("Terminal opened from {}", capitalized(&phone)),
            &format!(
                "It runs as you. Turn off \"Let {phone} open a terminal\" in DyskLink to stop it."
            ),
        );
    }

    fn scan_saved(&self, path: &std::path::Path, from: &str) {
        let phone = self
            .0
            .hub()
            .map(|h| phone_name(&h, from))
            .unwrap_or_else(|| "a phone".into());
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        notify(
            &format!("Scan from {}", capitalized(&phone)),
            &format!("{name} is in Documents/DyskLink/Scans."),
        );
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        {
            platform::open(path);
        }
    }

    fn screen_refusal(&self) -> Option<String> {
        screenout::os::refusal()
    }

    fn screen_source(&self) -> Result<Box<dyn screenout::ScreenSource>, String> {
        screenout::os::open()
    }

    fn extend_available(&self) -> bool {
        screenout::extend::refusal().is_none()
    }

    fn extend_source(&self, width: i32, height: i32) -> Result<Box<dyn screenout::ScreenSource>, String> {
        screenout::extend::open(width, height)
    }

    fn screen_pointer(&self, kind: &str, x: i32, y: i32, _from: &str) {
        if let Some(input) = self.0.input.get() {
            input.pointer_at(kind, x, y);
        }
    }

    fn sound_refusal(&self) -> Option<String> {
        soundout::os::refusal()
    }

    fn sound_source(&self) -> Result<Box<dyn soundout::SoundSource>, String> {
        soundout::os::open()
    }

    fn phone_sound_play(&self, queue: dysklink::phonesound::Queue) -> Option<String> {
        crate::phoneplay::play(queue)
    }

    fn sound_heard(&self, from: &str) {
        let phone = self
            .0
            .hub()
            .map(|h| phone_name(&h, from))
            .unwrap_or_else(|| "a phone".into());
        notify(
            &format!("{} is hearing this PC", capitalized(&phone)),
            "Stop it in DyskLink, or turn off \"Let phones hear this PC\".",
        );
    }

    fn screen_viewed(&self, from: &str) {
        let phone = self
            .0
            .hub()
            .map(|h| phone_name(&h, from))
            .unwrap_or_else(|| "a phone".into());
        notify(
            &format!("{} is viewing this screen", capitalized(&phone)),
            "Stop it in DyskLink, or turn off \"Let phones see this screen\".",
        );
    }

    fn remote(&self, kind: &str, event: Option<&dysklink::proto::RemoteEvent>, from: &str) {
        sharedui::remote(&self.0, kind, event, from);
    }

    fn remote_heard(&self, from: &str, ping: bool) {
        sharedui::heard(&self.0, from, ping);
    }

    fn remote_gone(&self, from: &str) {
        sharedui::gone(&self.0, from);
    }

    fn input(&self, event: &InputEvent, _from: &str) {
        if let Some(input) = self.0.input.get() {
            input.input(event.clone());
        }
    }

    fn media(&self, media: Media, _from: &str) {
        if let Some(input) = self.0.input.get() {
            input.media(media);
        }
    }

    fn notification(&self, item: &NotificationItem, _from: &str) {
        if !self.0.settings.bool("notifications", true) {
            return;
        }
        // "WhatsApp: Budi", or just the app when the title is the app's name or missing.
        let title = match item
            .title
            .as_deref()
            .filter(|t| !t.is_empty() && *t != item.app)
        {
            Some(t) => format!("{}: {t}", item.app),
            None => item.app.clone(),
        };
        notify(&title, item.text.as_deref().unwrap_or(""));
    }

    fn call(&self, call: &CallEvent, from: &str) {
        if !self.0.settings.bool("notifications", true) {
            return;
        }
        let Some(hub) = self.0.hub() else { return };
        let number = call
            .number
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or("Unknown number");
        match call.state.as_str() {
            "ringing" => notify(
                &format!("Incoming call on {}", phone_name(&hub, from)),
                number,
            ),
            "missed" => notify(
                &format!("Missed call on {}", phone_name(&hub, from)),
                number,
            ),
            _ => {}
        }
    }

    fn clipboard(&self, text: &str, _from: &str) -> bool {
        self.0.set_clipboard(text)
    }

    fn video_frame(&self, phone: &str, kind: VideoKind) {
        VideoFeed::arrived(phone, kind);
    }

    fn sms(&self, items: &[SmsItem], from: &str) {
        if !self.0.settings.bool("notifications", true) {
            return;
        }
        let Some(hub) = self.0.hub() else { return };
        // A phone that shares its notifications sends the messaging app's own notification already.
        if hub
            .phones()
            .iter()
            .any(|p| p.id == from && p.features.iter().any(|f| f == "notifications"))
        {
            return;
        }
        let names = dysklink::phonedata::names_by_number(&hub.contacts(from).list);
        let mut newest: Vec<&SmsItem> = items.iter().collect();
        newest.sort_by_key(|m| std::cmp::Reverse(m.time));
        for item in newest.into_iter().take(3).rev() {
            let name = dysklink::phonedata::name_for(&names, &item.address)
                .unwrap_or_else(|| item.address.clone());
            let (title, body) = phonepage::sms_notification(&name, &item.body);
            notify(&title, &body);
        }
    }

    fn clipboard_image(&self, png: Vec<u8>, _from: &str) {
        let Some(image) = clipimage::from_png(&png) else {
            log::warn!("A copied picture from a computer couldn't be read");
            return;
        };
        *self.0.last_image.lock().unwrap() = Some(clipimage::fingerprint(
            image.width,
            image.height,
            &image.bytes,
        ));
        let set =
            arboard::Clipboard::new().and_then(|mut board| board.set_image(image.image_data()));
        if let Err(error) = set {
            log::warn!("Can't put the picture on the clipboard: {error}");
        }
    }

    fn ring(&self, on: bool, from: &str) {
        let ui = &self.0;
        let Some(hub) = ui.hub() else { return };
        if !on {
            stop_ringing(ui);
            return;
        }
        notify(
            "DyskLink",
            &format!(
                "{} is looking for this PC.",
                capitalized(&phone_name(&hub, from))
            ),
        );
        *ui.ringing_from.lock().unwrap() = Some(from.to_string());
        let from_id = from.to_string();
        let weak = Arc::downgrade(ui);
        // After 30 seconds it stops by itself, and the phone hears it ended.
        ui.ringer.start(move || {
            let Some(ui) = weak.upgrade() else { return };
            *ui.ringing_from.lock().unwrap() = None;
            if let Some(hub) = ui.hub() {
                hub.ring_stopped(&from_id);
            }
            ui.refresh();
        });
        let window = ui.window.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(window) = window.upgrade() {
                let _ = window.show();
            }
        });
        ui.refresh();
    }
}

/// Stops the sound here and tells the phone it ended.
fn stop_ringing(ui: &Arc<Ui>) {
    ui.ringer.stop();
    let from = ui.ringing_from.lock().unwrap().take();
    if let (Some(from), Some(hub)) = (from, ui.hub()) {
        hub.ring_stopped(&from);
    }
    ui.refresh();
}

fn capitalized(text: &str) -> String {
    let mut out = text.to_string();
    if let Some(first) = out.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    out
}

fn hint_row(h: &HintData) -> Hint {
    Hint {
        title: h.title.as_str().into(),
        body: h.body.as_str().into(),
        command: h.command.as_str().into(),
        link_label: h.link_label.as_str().into(),
        link: h.link.as_str().into(),
        action_label: h.action_label.as_str().into(),
        action: h.action.as_str().into(),
    }
}

/// Checks again what outside DyskLink could keep phones away. PowerShell is slow, so off the window's thread.
fn recheck_hints(ui: &Arc<Ui>) {
    let ui = ui.clone();
    std::thread::spawn(move || {
        let port = ui
            .hub()
            .and_then(|h| h.bound())
            .map_or(platform::port(), |a| a.port());
        let host = hints::Host {
            windows: cfg!(windows),
            on_path: &hints::on_path,
            public_network: hints::public_network(),
            port,
        };
        let found = hints::connect(&host);
        let changed = *ui.hints.lock().unwrap() != found;
        if changed {
            *ui.hints.lock().unwrap() = found;
            ui.refresh();
        }
    });
}

/// Once a day, unless `update.auto=false`: a newer DyskLink shows as a banner with Download and Skip.
fn watch_updates(ui: Arc<Ui>) {
    std::thread::Builder::new()
        .name("dysklink-updates".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(15));
            loop {
                let last = ui
                    .settings
                    .string("update.checked")
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or(0);
                let now = dysklink::now_ms();
                if ui.settings.string("update.auto").as_deref() != Some("false")
                    && now - last >= updates::DAY_MS
                {
                    check_update(&ui);
                }
                std::thread::sleep(Duration::from_secs(60 * 60));
            }
        })
        .expect("update thread");
}

fn check_update(ui: &Arc<Ui>) {
    let answer = (|| -> Result<(u16, String), String> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(20)))
            .build()
            .into();
        let mut response = agent
            .get(updates::LATEST_URL)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "DyskLink-Desktop")
            .call()
            .map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .with_config()
            .limit(1 << 20)
            .read_to_string()
            .map_err(|e| e.to_string())?;
        Ok((status, body))
    })();
    if let Err(error) = &answer {
        log::info!("Update check failed: {error}");
    }
    let outcome = updates::outcome(platform::VERSION, answer);
    log::info!(
        "Update check: {}",
        match &outcome {
            updates::Outcome::Found(r) => format!("{} is newer", r.version),
            updates::Outcome::Current => "up to date".into(),
            updates::Outcome::NoReleases => "no release".into(),
            updates::Outcome::Failed(why) => why.clone(),
        }
    );
    if !matches!(outcome, updates::Outcome::Failed(_)) {
        ui.settings
            .set("update.checked", &dysklink::now_ms().to_string());
    }
    if let updates::Outcome::Found(release) = outcome {
        if ui.settings.string("update.skip").as_deref() != Some(release.version.as_str()) {
            log::info!("DyskLink {} is available", release.version);
            *ui.update.lock().unwrap() = Some(release);
            ui.refresh();
        }
    }
}

/// Sends text copied here to the phones, unless it came from one or sharing is off.
fn watch_clipboard(ui: Arc<Ui>) {
    std::thread::Builder::new()
        .name("dysklink-clipboard".into())
        .spawn(move || {
            let mut clipboard = None;
            let mut last_seen: Option<String> = None;
            let mut pictures = PictureWatch::default();
            loop {
                std::thread::sleep(CLIPBOARD_POLL);
                if clipboard.is_none() {
                    clipboard = arboard::Clipboard::new().ok();
                }
                let Some(board) = clipboard.as_mut() else {
                    continue;
                };
                pictures.look(&ui, board);
                let text = match board.get_text() {
                    Ok(text) => text,
                    Err(arboard::Error::ContentNotAvailable) => continue,
                    Err(_) => {
                        clipboard = None;
                        continue;
                    }
                };
                // The first read only learns what's there: an old copy isn't sent at start.
                let Some(previous) = last_seen.replace(text.clone()) else {
                    continue;
                };
                if previous != text && ui.settings.bool("clipHistory", true) {
                    clipui::record(&ui, &text);
                }
                if previous == text || text.is_empty() || !ui.settings.bool("clipboard", true) {
                    continue;
                }
                let mut last = ui.last_clip.lock().unwrap();
                if *last == text {
                    continue;
                }
                *last = text.clone();
                drop(last);
                if let Some(hub) = ui.hub() {
                    hub.send_clipboard(&text);
                }
            }
        })
        .expect("clipboard thread");
}

/// Copied pictures, for paired computers. Read only while one is connected, and only after a copy where the system
/// says so (Windows); elsewhere every few seconds, since reading a picture costs more than reading text.
#[derive(Default)]
struct PictureWatch {
    sequence: Option<u32>,
    ticks: u32,
    /// What was on the clipboard at the last look; None before the first, which only learns what's there.
    seen: Option<Option<String>>,
}

impl PictureWatch {
    const SLOW_EVERY: u32 = 4;

    fn look(&mut self, ui: &Ui, board: &mut arboard::Clipboard) {
        let wanted = ui.settings.bool("clipboard", true)
            && ui
                .hub()
                .is_some_and(|h| h.computers_enabled() && h.has_paired_computer());
        if !wanted {
            self.seen = None;
            return;
        }
        match clipimage::sequence() {
            Some(now) => {
                if self.sequence.replace(now) == Some(now) {
                    return;
                }
            }
            None => {
                self.ticks += 1;
                if self.seen.is_some() && !self.ticks.is_multiple_of(Self::SLOW_EVERY) {
                    return;
                }
            }
        }
        let image = board.get_image().ok();
        let print = image
            .as_ref()
            .map(|i| clipimage::fingerprint(i.width, i.height, &i.bytes));
        let first = self.seen.is_none();
        let previous = self.seen.replace(print.clone()).flatten();
        let (Some(image), Some(print)) = (image, print) else {
            return;
        };
        // The first look only learns what's there: an old copy isn't sent when a computer connects.
        if first || previous.as_ref() == Some(&print) {
            return;
        }
        let mut last = ui.last_image.lock().unwrap();
        if last.as_ref() == Some(&print) {
            return;
        }
        *last = Some(print);
        drop(last);
        let Some(png) = clipimage::to_png(image.width, image.height, &image.bytes) else {
            return;
        };
        if png.len() > dysklink::hub::MAX_CLIP_IMAGE_BYTES {
            log::info!(
                "A copied picture is too big to send ({} bytes as PNG)",
                png.len()
            );
            return;
        }
        if let Some(hub) = ui.hub() {
            hub.send_clipboard_image(png);
        }
    }
}

/// A file dropped on the window: to the phone shown, if it's paired and connected.
fn drop_file(ui: &Arc<Ui>, window: &AppWindow, path: PathBuf) {
    use slint::Model;
    let phones = window.get_phones();
    let selected = window.get_selected().max(0) as usize;
    let phone = phones.row_data(selected.min(phones.row_count().saturating_sub(1)));
    let target = phone.filter(|p| p.paired && p.connected);
    let sent = match (target, ui.hub()) {
        (Some(phone), Some(hub)) if path.is_file() => {
            hub.send_file(phone.id.as_str(), path.clone())
        }
        _ => false,
    };
    if !sent {
        let why = if path.is_dir() {
            "Folders can't be sent yet. Drop the files in it."
        } else {
            "Connect a paired phone to send files."
        };
        window.set_status_line(why.into());
    }
}

fn load_png(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    buffer.truncate(info.buffer_size());
    Some((buffer, info.width, info.height))
}

const TRAY_PNG: &[u8] = include_bytes!("../assets/tray.png");

#[cfg(target_os = "linux")]
mod tray {
    use super::*;
    use dysklink::traymenu::Entry;
    use ksni::TrayMethods;

    struct DyskTray {
        window: slint::Weak<AppWindow>,
        entries: Vec<Entry>,
        /// The Pomodoro's countdown while it's started.
        status: Option<String>,
    }

    static HANDLE: Mutex<Option<(ksni::Handle<DyskTray>, tokio::runtime::Handle)>> =
        Mutex::new(None);

    /// What the menu and the tooltip say from now on.
    pub fn set_menu(entries: Vec<Entry>, status: Option<String>) {
        if let Some((handle, runtime)) = HANDLE.lock().unwrap().as_ref() {
            let handle = handle.clone();
            runtime.spawn(async move {
                handle
                    .update(|tray| {
                        tray.entries = entries;
                        tray.status = status;
                    })
                    .await;
            });
        }
    }

    fn click(window: &slint::Weak<AppWindow>, id: String) {
        let _ = window.upgrade_in_event_loop(move |w| w.global::<TrayData>().invoke_activate(id.into()));
    }

    /// An underscore in a label would underline the next letter.
    fn text(label: &str) -> String {
        label.replace('_', "__")
    }

    fn items(entries: &[Entry]) -> Vec<ksni::MenuItem<DyskTray>> {
        use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
        entries
            .iter()
            .map(|entry| match entry {
                Entry::Text(label) => StandardItem {
                    label: text(label),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
                Entry::Action { id, label } => {
                    let id = id.clone();
                    StandardItem {
                        label: text(label),
                        activate: Box::new(move |t: &mut DyskTray| click(&t.window, id.clone())),
                        ..Default::default()
                    }
                    .into()
                }
                Entry::Check { id, label, on } => {
                    let id = id.clone();
                    CheckmarkItem {
                        label: text(label),
                        checked: *on,
                        activate: Box::new(move |t: &mut DyskTray| click(&t.window, id.clone())),
                        ..Default::default()
                    }
                    .into()
                }
                Entry::Submenu { label, items: inside } => SubMenu {
                    label: text(label),
                    submenu: items(inside),
                    ..Default::default()
                }
                .into(),
                Entry::Separator => ksni::MenuItem::Separator,
            })
            .collect()
    }

    impl ksni::Tray for DyskTray {
        fn id(&self) -> String {
            "dysklink".into()
        }

        fn title(&self) -> String {
            "DyskLink".into()
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: "DyskLink".into(),
                description: self.status.clone().unwrap_or_default(),
                ..Default::default()
            }
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            let Some((rgba, width, height)) = load_png(TRAY_PNG) else {
                return Vec::new();
            };
            // StatusNotifierItem wants ARGB in network byte order.
            let data = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[3], p[0], p[1], p[2]])
                .collect();
            vec![ksni::Icon {
                width: width as i32,
                height: height as i32,
                data,
            }]
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            click(&self.window, "open".into());
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            items(&self.entries)
        }
    }

    /// True when a tray icon is up. Desktops without StatusNotifierItem (GNOME without the AppIndicator extension)
    /// have none, and closing the window then quits.
    pub fn start(runtime: &tokio::runtime::Handle, window: slint::Weak<AppWindow>) -> bool {
        let tray = DyskTray { window, entries: Vec::new(), status: None };
        let spawned = runtime.block_on(async move { tray.spawn().await });
        match spawned {
            Ok(handle) => {
                *HANDLE.lock().unwrap() = Some((handle, runtime.clone()));
                true
            }
            Err(error) => {
                log::info!("No tray icon: {error}");
                false
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod tray {
    use super::*;
    use dysklink::traymenu::Entry;
    use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
    use tray_icon::{TrayIconBuilder, TrayIconEvent};

    /// A menu not yet shown, and the tooltip's second line.
    static NEXT: Mutex<Option<(Vec<Entry>, Option<String>)>> = Mutex::new(None);

    /// What the menu and the tooltip say from now on. Shown by the tray's timer.
    pub fn set_menu(entries: Vec<Entry>, status: Option<String>) {
        *NEXT.lock().unwrap() = Some((entries, status));
    }

    enum Made {
        Item(MenuItem),
        Check(CheckMenuItem),
        Sub(Submenu, Vec<Made>),
        Separator(PredefinedMenuItem),
    }

    impl Made {
        fn item(&self) -> &dyn IsMenuItem {
            match self {
                Made::Item(i) => i,
                Made::Check(i) => i,
                Made::Sub(i, _) => i,
                Made::Separator(i) => i,
            }
        }
    }

    /// An ampersand in a label would underline the next letter.
    fn text(label: &str) -> String {
        label.replace('&', "&&")
    }

    fn make(entry: &Entry) -> Made {
        match entry {
            Entry::Text(label) => Made::Item(MenuItem::new(text(label), false, None)),
            Entry::Action { id, label } => Made::Item(MenuItem::with_id(id.as_str(), text(label), true, None)),
            Entry::Check { id, label, on } => {
                Made::Check(CheckMenuItem::with_id(id.as_str(), text(label), true, *on, None))
            }
            Entry::Submenu { label, items } => {
                let menu = Submenu::new(text(label), true);
                let inside: Vec<Made> = items.iter().map(make).collect();
                for made in &inside {
                    let _ = menu.append(made.item());
                }
                Made::Sub(menu, inside)
            }
            Entry::Separator => Made::Separator(PredefinedMenuItem::separator()),
        }
    }

    /// Whether only words and ticks differ, so the menu (which may be open) can be changed in place.
    fn same_shape(a: &[Entry], b: &[Entry]) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|pair| match pair {
                (Entry::Text(_), Entry::Text(_)) | (Entry::Separator, Entry::Separator) => true,
                (Entry::Action { id: x, .. }, Entry::Action { id: y, .. })
                | (Entry::Check { id: x, .. }, Entry::Check { id: y, .. }) => x == y,
                (Entry::Submenu { items: x, .. }, Entry::Submenu { items: y, .. }) => same_shape(x, y),
                _ => false,
            })
    }

    fn change(made: &[Made], entries: &[Entry]) {
        for (made, entry) in made.iter().zip(entries) {
            match (made, entry) {
                (Made::Item(i), Entry::Text(label) | Entry::Action { label, .. }) => i.set_text(text(label)),
                (Made::Check(i), Entry::Check { label, on, .. }) => {
                    i.set_text(text(label));
                    i.set_checked(*on);
                }
                (Made::Sub(i, inside), Entry::Submenu { label, items }) => {
                    i.set_text(text(label));
                    change(inside, items);
                }
                _ => {}
            }
        }
    }

    /// Made on the window's thread once its event loop runs; menu clicks are read on a timer there.
    pub fn start(_runtime: &tokio::runtime::Handle, window: slint::Weak<AppWindow>) -> bool {
        slint::Timer::single_shot(Duration::from_millis(10), move || {
            let icon = load_png(TRAY_PNG)
                .and_then(|(rgba, w, h)| tray_icon::Icon::from_rgba(rgba, w, h).ok());
            let mut builder = TrayIconBuilder::new().with_tooltip("DyskLink");
            if let Some(icon) = icon {
                builder = builder.with_icon(icon);
            }
            let tray = match builder.build() {
                Ok(tray) => tray,
                Err(error) => {
                    log::warn!("No tray icon: {error}");
                    return;
                }
            };
            let timer = slint::Timer::default();
            let window = window.clone();
            let mut shown: Vec<Entry> = Vec::new();
            let mut made: Vec<Made> = Vec::new();
            timer.start(
                slint::TimerMode::Repeated,
                Duration::from_millis(150),
                move || {
                    let next = NEXT.lock().unwrap().take();
                    if let Some((entries, status)) = next {
                        if same_shape(&shown, &entries) {
                            change(&made, &entries);
                        } else {
                            let menu = Menu::new();
                            made = entries.iter().map(make).collect();
                            for item in &made {
                                let _ = menu.append(item.item());
                            }
                            tray.set_menu(Some(Box::new(menu)));
                        }
                        let tooltip = status.map_or_else(|| "DyskLink".into(), |s| format!("DyskLink\n{s}"));
                        let _ = tray.set_tooltip(Some(tooltip));
                        shown = entries;
                    }
                    while let Ok(event) = MenuEvent::receiver().try_recv() {
                        if let Some(w) = window.upgrade() {
                            w.global::<TrayData>().invoke_activate(event.id.0.as_str().into());
                        }
                    }
                    while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                        if let TrayIconEvent::DoubleClick { .. } = event {
                            if let Some(w) = window.upgrade() {
                                let _ = w.show();
                            }
                        }
                    }
                },
            );
            std::mem::forget(timer);
        });
        true
    }
}

pub fn run() -> Result<()> {
    let data_dir = platform::data_dir();
    dysklink::logging::init(Some(data_dir.join("dysklink.log")));
    log::info!(
        "DyskLink {} on {}, data in {}",
        platform::VERSION,
        platform::model(),
        data_dir.display()
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("dysklink-net")
        .build()?;
    let settings = Arc::new(Settings::load(data_dir.join("settings.properties")));
    let window = AppWindow::new()?;
    window.set_pc_name(platform::device_name().into());
    window.set_share_clipboard(settings.bool("clipboard", true));
    window.set_show_notifications(settings.bool("notifications", true));
    window.set_autostart_available(autostart::is_available());
    window.set_start_at_login(autostart::is_on());
    // "theme": system (default), light, or dark. The snapshot's own choice is left alone.
    if std::env::var_os("DYSKLINK_SNAPSHOT_APPEARANCE").is_none() {
        window.invoke_apply_theme(match settings.string("theme").as_deref() {
            Some("light") => 1,
            Some("dark") => 2,
            _ => 0,
        });
    }
    let s = settings.clone();
    window.on_theme_chosen(move |mode| {
        s.set("theme", ["system", "light", "dark"][mode.clamp(0, 2) as usize]);
    });
    let ui = Arc::new(Ui {
        window: window.as_weak(),
        hub: OnceLock::new(),
        settings: settings.clone(),
        last_clip: Mutex::new(String::new()),
        clipboard: Mutex::new(None),
        ringer: Arc::new(Ringer::default()),
        ringing_from: Mutex::new(None),
        hints: Mutex::new(Vec::new()),
        update: Mutex::new(None),
        usb: OnceLock::new(),
        last_image: Mutex::new(None),
        input: OnceLock::new(),
        control_hints: Mutex::new(Vec::new()),
        shared: Default::default(),
        history: clipui::load(&data_dir, &settings),
    });
    window.set_phones_control(ui.control_on());
    window.set_screen_out(ui.screen_out_on());
    window.set_sound_out(ui.sound_out_on());
    window.set_sync_computers(settings.bool("computers", false));
    window.set_usb_install_hint(usb::install_hint().into());

    let config = HubConfig {
        data_dir: data_dir.clone(),
        downloads: Box::new(platform::downloads_dir),
        scans: Box::new(platform::scans_dir),
        port: platform::port(),
        name: platform::device_name(),
        model: platform::model(),
        platform: platform::protocol_name(),
        fixed_code: None,
        totp_vault: Some(dysklink::authenticator::default_vault(&data_dir)),
    };
    let hub = Hub::new(config, Arc::new(Events(ui.clone())))?;
    let _ = ui.hub.set(Arc::downgrade(&hub));
    hub.set_screen_out(ui.screen_out_on());
    hub.set_sound_out(ui.sound_out_on());
    gameui::setup(&window, &hub, Some(data_dir.clone()));
    toolsui::setup(&window, &hub);
    authui::setup(&window, &hub, &ui);
    clipui::setup(&window, &ui);
    launcherui::setup(&window, &ui);
    tidyui::setup(&window, &data_dir);
    batteryui::setup(&window);
    careui::setup(&window);
    keylockui::setup(&window, &settings, &hub);
    phoneui::setup(&window, &hub);
    let u = Arc::downgrade(&ui);
    let input = PcInput::start(
        data_dir.clone(),
        Box::new(move |_| {
            if let Some(u) = u.upgrade() {
                u.control_changed();
            }
        }),
        sharedui::on_remote(Arc::downgrade(&ui)),
    );
    let _ = ui.input.set(input);
    // "Stay active": a pointer nudge every minute while it's on, so chat apps don't show this PC as away.
    window.set_stay_active(settings.bool("stayActive", false));
    let s = settings.clone();
    window.on_stay_active_toggled(move |on| s.set_bool("stayActive", on));
    {
        let (u, s) = (Arc::downgrade(&ui), settings.clone());
        let nudge = |dx: f32| InputEvent {
            kind: "move".into(),
            dx: Some(dx),
            dy: Some(0.0),
            ..Default::default()
        };
        let _ = std::thread::Builder::new().name("dysk-stay-active".into()).spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
            let Some(u) = u.upgrade() else { return };
            if s.bool("stayActive", false) {
                if let Some(input) = u.input.get() {
                    input.input(nudge(1.0));
                    input.input(nudge(-1.0));
                }
            }
        });
    }
    ui.control_changed();
    sharedui::setup(&window, &ui);
    sharedui::start(&ui, &hub);
    // The island, off until the switch in Settings turns it on.
    {
        let note = islandui::refusal();
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(
            settings.bool("island", false) && note.is_none(),
        ));
        window.set_island_on(settings.bool("island", false));
        window.set_island_note(note.clone().unwrap_or_default().into());
        let (f, s) = (flag.clone(), settings.clone());
        window.on_island_toggled(move |on| {
            s.set_bool("island", on);
            f.store(on && note.is_none(), std::sync::atomic::Ordering::SeqCst);
        });
        islandui::setup(&ui, &hub, flag);
    }
    hub.set_command_phones(phone_set(&settings, COMMAND_PHONES));
    hub.set_terminal_phones(phone_set(&settings, TERMINAL_PHONES));
    window.set_command_example(
        if cfg!(windows) {
            "Command line, such as start notepad"
        } else {
            "Command line, such as xdg-open ~/Documents"
        }
        .into(),
    );
    let started = runtime.block_on(hub.start());
    let mut advertiser = None;
    match started {
        Ok(()) => {
            let port = hub.bound().map_or(platform::port(), |a| a.port());
            window.set_status_line(format!("Ready on port {port}").into());
            window.set_manual_address(platform::manual_address(port).into());
            let (u, h) = (Arc::downgrade(&ui), Arc::downgrade(&hub));
            let bridge = UsbBridge::new(
                port,
                data_dir.clone(),
                settings.bool(usb::SETTING, true),
                move || {
                    if let Some(u) = u.upgrade() {
                        u.refresh();
                    }
                },
                move || {
                    if let Some(h) = h.upgrade() {
                        h.close_usb_connections();
                    }
                },
            );
            bridge.start();
            let _ = ui.usb.set(bridge);
            let announce = std::env::var_os("DYSKLINK_NO_MDNS").is_none();
            advertiser = announce
                .then(|| {
                    dysklink::mdns::Advertiser::start(
                        &hub.name,
                        port,
                        &hub.device_id,
                        &hub.platform,
                    )
                    .map_err(|e| log::warn!("Can't announce on the network: {e}"))
                    .ok()
                })
                .flatten();
            // Other computers are looked for always, and dialed while syncing with them is on.
            if let Some(advertiser) = &advertiser {
                let (found, lost) = (Arc::downgrade(&hub), Arc::downgrade(&hub));
                let browsing = advertiser.browse(
                    &hub.device_id,
                    move |id, host, port| {
                        if let Some(hub) = found.upgrade() {
                            hub.computer_found(id, host, port);
                        }
                    },
                    move |id| {
                        if let Some(hub) = lost.upgrade() {
                            hub.computer_lost(id);
                        }
                    },
                );
                if let Err(error) = browsing {
                    log::warn!("Can't look for other computers: {error}");
                }
            }
            if settings.bool("computers", false) {
                hub.set_computers_enabled(true);
            }
        }
        Err(error) => {
            log::warn!("{error:#}");
            window.set_problem(
                format!("Can't listen on port {}. Is DyskLink already running? Quit the other copy and open DyskLink again.", platform::port()).into(),
            );
        }
    }
    ui.refresh();
    watch_clipboard(ui.clone());
    watch_updates(ui.clone());
    recheck_hints(&ui);

    let u = ui.clone();
    window.on_stop_ringing(move || stop_ringing(&u));
    window.on_copy_command(move |text| {
        if let Ok(mut board) = arboard::Clipboard::new() {
            let _ = board.set_text(text.to_string());
        }
    });
    window.on_open_link(|link| platform::open(std::path::Path::new(link.as_str())));
    let u = ui.clone();
    window.on_hint_action(move |action| {
        if action == hints::ACTION_ALLOW_INPUT {
            if let Some(input) = u.input.get() {
                input.ask();
            }
        }
    });
    let u = ui.clone();
    let w = window.as_weak();
    window.on_commands_allowed_toggled(move |on| {
        let (Some(hub), Some(w)) = (u.hub(), w.upgrade()) else {
            return;
        };
        let Some(id) = current_phone(&w) else { return };
        hub.allow_commands(&id, on);
        save_phone_set(&u.settings, COMMAND_PHONES, &hub.command_phones());
    });
    let u = ui.clone();
    let w = window.as_weak();
    window.on_terminal_allowed_toggled(move |on| {
        let (Some(hub), Some(w)) = (u.hub(), w.upgrade()) else {
            return;
        };
        let Some(id) = current_phone(&w) else { return };
        hub.allow_terminal(&id, on);
        save_phone_set(&u.settings, TERMINAL_PHONES, &hub.terminal_phones());
    });
    let u = ui.clone();
    let w = window.as_weak();
    window.on_end_terminals(move || {
        let (Some(hub), Some(w)) = (u.hub(), w.upgrade()) else {
            return;
        };
        if let Some(id) = current_phone(&w) {
            hub.end_terminals(&id, dysklink::terminal::ENDED_HERE);
        }
    });
    let u = ui.clone();
    let w = window.as_weak();
    window.on_add_command(move |name, line| {
        let (Some(hub), Some(w)) = (u.hub(), w.upgrade()) else {
            return;
        };
        match hub.commands.add(&name, &line) {
            Ok(_) => {
                w.set_command_error("".into());
                w.set_new_command_name("".into());
                w.set_new_command_line("".into());
                hub.commands_changed();
                u.refresh();
            }
            Err(error) => w.set_command_error(error.to_string().into()),
        }
    });
    let u = ui.clone();
    window.on_remove_command(move |id| {
        let Some(hub) = u.hub() else { return };
        hub.commands.remove(&id);
        hub.commands_changed();
        u.refresh();
    });
    let u = ui.clone();
    window.on_sound_out_toggled(move |on| {
        u.settings.set_bool("soundOut", on);
        if let Some(hub) = u.hub() {
            hub.set_sound_out(on);
        }
        u.refresh();
    });
    let u = ui.clone();
    window.on_stop_phone_sound(move || {
        if let Some(hub) = u.hub() {
            hub.stop_phone_sound();
        }
    });
    let u = ui.clone();
    window.on_phone_sound_mute_toggled(move |muted| {
        if let Some(hub) = u.hub() {
            hub.set_phone_sound_muted(muted);
        }
    });
    let u = ui.clone();
    window.on_stop_sound_out(move || {
        if let Some(hub) = u.hub() {
            hub.stop_sound_out();
        }
    });
    let u = ui.clone();
    window.on_screen_out_toggled(move |on| {
        u.settings.set_bool("screenOut", on);
        if let Some(hub) = u.hub() {
            hub.set_screen_out(on);
        }
        u.refresh();
    });
    let u = ui.clone();
    window.on_stop_screen_out(move || {
        if let Some(hub) = u.hub() {
            hub.stop_screen_out(Some(screenout::STOPPED_HERE));
        }
    });
    let u = ui.clone();
    window.on_phones_control_toggled(move |on| {
        u.settings.set_bool("control", on);
        u.control_changed();
    });
    let u = ui.clone();
    window.on_update_download(move || {
        let Some(release) = u.update.lock().unwrap().clone() else {
            return;
        };
        let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        let url = updates::asset(&release, cfg!(windows), updates::family(&os_release))
            .unwrap_or(&release.page)
            .to_string();
        platform::open(std::path::Path::new(&url));
    });
    let u = ui.clone();
    window.on_update_skip(move || {
        if let Some(release) = u.update.lock().unwrap().take() {
            u.settings.set("update.skip", &release.version);
        }
        u.refresh();
    });

    // Files dragged onto the window go to the phone shown; focus checks the hints again.
    {
        use slint::winit_030::winit::event::WindowEvent;
        use slint::winit_030::{EventResult, WinitWindowAccessor};
        let u = ui.clone();
        let w = window.as_weak();
        window.window().on_winit_window_event(move |_, event| {
            match event {
                WindowEvent::HoveredFile(_) => {
                    if let Some(w) = w.upgrade() {
                        w.set_dropping(true);
                    }
                }
                WindowEvent::HoveredFileCancelled => {
                    if let Some(w) = w.upgrade() {
                        w.set_dropping(false);
                    }
                }
                WindowEvent::DroppedFile(path) => {
                    if let Some(w) = w.upgrade() {
                        w.set_dropping(false);
                        drop_file(&u, &w, path.clone());
                    }
                }
                // Keys held when the window loses focus never get their release: fingers lift now.
                WindowEvent::Focused(false) => gameui::release_all(),
                WindowEvent::Focused(true) => {
                    recheck_hints(&u);
                    u.control_changed();
                    if let Some(w) = u.window.upgrade() {
                        vddui::refresh(&w);
                    }
                    // xrandr and cvt installed meanwhile: connected phones hear that a second display works now.
                    static LACKED_TOOLS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    let lacks = screenout::extend::tools_missing();
                    if LACKED_TOOLS.swap(lacks, std::sync::atomic::Ordering::SeqCst) && !lacks {
                        if let Some(hub) = u.hub() {
                            hub.hello_changed();
                        }
                    }
                    if let Some(bridge) = u.usb.get() {
                        bridge.poll_soon();
                    }
                }
                _ => {}
            }
            EventResult::Propagate
        });
    }

    let h = Arc::downgrade(&hub);
    let picker_window = window.as_weak();
    window.on_send_files(move |id: SharedString| {
        let (h, id, picker_window) = (h.clone(), id.to_string(), picker_window.clone());
        std::thread::spawn(move || {
            let Some(paths) = rfd::FileDialog::new()
                .set_title("Send to phone")
                .pick_files()
            else {
                return;
            };
            let Some(hub) = h.upgrade() else { return };
            let failed = paths
                .into_iter()
                .filter(|p| p.is_file())
                .any(|p| !hub.send_file(&id, p));
            if failed {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = picker_window.upgrade() {
                        w.set_status_line("The phone isn't connected.".into());
                    }
                });
            }
        });
    });
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_page_changed(move || {
        if let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) {
            show_page(&w, &hub);
        }
    });
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_load_sms(move || {
        if let (Some(hub), Some(id)) = (h.upgrade(), w.upgrade().and_then(|w| current_phone(&w))) {
            hub.load_sms(&id);
        }
    });
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_load_contacts(move || {
        if let (Some(hub), Some(id)) = (h.upgrade(), w.upgrade().and_then(|w| current_phone(&w))) {
            hub.load_contacts(&id);
        }
    });
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_send_sms(move |_, body| {
        let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
            return;
        };
        let Some((id, page)) = build_page(&w, &hub) else {
            return;
        };
        if page.can_send && hub.send_sms(&id, &page.send_to, &body).is_some() {
            w.set_compose_body("".into());
        }
    });
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_message_number(move |number| {
        let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
            return;
        };
        let Some(id) = current_phone(&w) else { return };
        // Its conversation when there is one, else a new message to it.
        let threads = dysklink::phonedata::threads(&hub.sms(&id).messages);
        match threads
            .into_iter()
            .find(|t| dysklink::phonedata::same_number(&t.address, &number))
        {
            Some(thread) => w.set_open_thread(thread.id.to_string().into()),
            None => {
                w.set_compose_to(number.clone());
                w.set_open_thread(phonepage::NEW_THREAD.into());
            }
        }
        w.set_tab(phonepage::TAB_MESSAGES);
        show_page(&w, &hub);
    });
    // Gallery and Files: what's picked lives here, the rest in the hub.
    type PhoneAction = Box<dyn Fn(&AppWindow, &Hub, &str)>;
    let on_phone = |action: PhoneAction| {
        let (h, w) = (Arc::downgrade(&hub), window.as_weak());
        move || {
            if let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) {
                if let Some(id) = current_phone(&w) {
                    action(&w, &hub, &id);
                    show_page(&w, &hub);
                }
            }
        }
    };
    let asked_note = |count: usize, what: &str| {
        match count {
        0 => "The phone isn't connected.".to_string(),
        1 => format!("Asked the phone for 1 {what}. It arrives in Downloads/DyskLink; Overview shows the transfer."),
        n => format!("Asked the phone for {n} {what}s. They arrive in Downloads/DyskLink; Overview shows the transfers."),
    }
    };
    window.on_gallery_show_more(on_phone(Box::new(|_, hub, id| {
        let count = hub.gallery(id).items.len();
        let shown = with_picks(id, |p| {
            p.gallery_shown =
                p.gallery_shown.max(phonepage::GALLERY_STEP) + phonepage::GALLERY_STEP;
            p.gallery_shown
        });
        if shown > count {
            hub.load_gallery(id, false);
        }
    })));
    window.on_gallery_refresh(on_phone(Box::new(|_, hub, id| {
        with_picks(id, |p| {
            p.gallery.clear();
            p.gallery_shown = 0;
        });
        hub.load_gallery(id, true);
    })));
    window.on_gallery_clear(on_phone(Box::new(|_, _, id| {
        with_picks(id, |p| p.gallery.clear())
    })));
    window.on_gallery_download(on_phone(Box::new(move |w, hub, id| {
        let picked: Vec<i64> = with_picks(id, |p| p.gallery.drain().collect());
        w.set_download_note(asked_note(hub.download_gallery(id, &picked), "original").into());
    })));
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_gallery_toggle(move |item| {
        let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
            return;
        };
        let (Some(id), Ok(item)) = (current_phone(&w), item.parse::<i64>()) else {
            return;
        };
        with_picks(&id, |p| {
            if !p.gallery.remove(&item) {
                p.gallery.insert(item);
            }
        });
        w.set_download_note("".into());
        show_page(&w, &hub);
    });
    window.on_video_start(on_phone(Box::new(|w, hub, id| {
        if let Some(kind) = phonepage::video_tab(w.get_tab()) {
            hub.request_video(id, kind);
        }
    })));
    window.on_video_stop(on_phone(Box::new(|w, hub, id| {
        if let Some(kind) = phonepage::video_tab(w.get_tab()) {
            hub.stop_video(id, kind);
        }
    })));
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_screen_touch(move |kind, x, y| {
        thread_local! {
            static LAST_DRAG: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
        }
        // A swipe sends at most 60 points a second; down and up always go.
        if kind == "drag" {
            let now = std::time::Instant::now();
            if LAST_DRAG.get().is_some_and(|t| now - t < Duration::from_millis(16)) {
                return;
            }
            LAST_DRAG.set(Some(now));
        }
        let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else { return };
        if let Some(id) = current_phone(&w) {
            hub.control(&id, &dysklink::proto::ControlEvent { kind: kind.to_string(), x: Some(x), y: Some(y), ..Default::default() });
        }
    });
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_screen_key(move |key| {
        let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
            return;
        };
        if let Some(id) = current_phone(&w) {
            hub.control(
                &id,
                &dysklink::proto::ControlEvent {
                    kind: "key".into(),
                    key: Some(key.to_string()),
                    ..Default::default()
                },
            );
        }
    });
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_screen_type(move |text| {
        let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
            return;
        };
        if let Some(id) = current_phone(&w) {
            hub.control(
                &id,
                &dysklink::proto::ControlEvent {
                    kind: "text".into(),
                    text: Some(text.to_string()),
                    ..Default::default()
                },
            );
        }
    });
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_camera_action(move |action| {
        let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
            return;
        };
        if let Some(id) = current_phone(&w) {
            hub.camera_control(&id, &action);
        }
    });
    window.on_files_up(on_phone(Box::new(|_, hub, id| {
        let folder = hub.phone_folder(id).folder;
        let parent = folder
            .rsplit_once('/')
            .map(|(p, _)| p.to_string())
            .unwrap_or_default();
        with_picks(id, |p| p.files.clear());
        hub.open_phone_folder(id, &parent, None);
    })));
    window.on_files_refresh(on_phone(Box::new(|_, hub, id| {
        let folder = hub.phone_folder(id).folder;
        hub.open_phone_folder(id, &folder, None);
    })));
    // Rename and delete: the row sets what is pending, and this runs it once the user confirmed in the window.
    window.on_files_change_confirm(on_phone(Box::new(|w, hub, id| {
        let (kind, path, text) = (
            w.get_files_change_kind().to_string(),
            w.get_files_change_path().to_string(),
            w.get_files_change_text().to_string(),
        );
        w.set_files_change_kind("".into());
        let sent = match kind.as_str() {
            "rename" if !text.trim().is_empty() => hub.rename_phone_file(id, &path, &text),
            "delete" => hub.delete_phone_file(id, &path),
            _ => return,
        };
        if !sent {
            w.set_files_error("Couldn't reach the phone, or Change files is off on it.".into());
        }
    })));
    window.on_files_clear(on_phone(Box::new(|_, _, id| {
        with_picks(id, |p| p.files.clear())
    })));
    window.on_files_download(on_phone(Box::new(move |w, hub, id| {
        let picked: Vec<String> = with_picks(id, |p| p.files.drain().collect());
        w.set_download_note(asked_note(hub.download_phone_files(id, &picked), "file").into());
    })));
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_files_open(move |path| {
        let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
            return;
        };
        let Some(id) = current_phone(&w) else { return };
        with_picks(&id, |p| p.files.clear());
        w.set_download_note("".into());
        hub.open_phone_folder(&id, &path, None);
        show_page(&w, &hub);
    });
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_files_toggle(move |path| {
        let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
            return;
        };
        let Some(id) = current_phone(&w) else { return };
        with_picks(&id, |p| {
            if !p.files.remove(path.as_str()) {
                p.files.insert(path.to_string());
            }
        });
        w.set_download_note("".into());
        show_page(&w, &hub);
    });
    let (h, w) = (Arc::downgrade(&hub), window.as_weak());
    window.on_files_hidden_toggled(move |on| {
        let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) else {
            return;
        };
        let Some(id) = current_phone(&w) else { return };
        let folder = hub.phone_folder(&id).folder;
        hub.open_phone_folder(&id, &folder, Some(on));
        show_page(&w, &hub);
    });
    let h = Arc::downgrade(&hub);
    window.on_ring(move |id, on| {
        if let Some(hub) = h.upgrade() {
            hub.ring(&id, on);
        }
    });
    let h = Arc::downgrade(&hub);
    window.on_unpair(move |id| {
        if let Some(hub) = h.upgrade() {
            hub.unpair(&id);
        }
    });
    let h = Arc::downgrade(&hub);
    window.on_cancel_pairing(move || {
        if let Some(hub) = h.upgrade() {
            hub.reject_pairing();
        }
    });
    window.on_open_downloads(|| {
        let dir = platform::downloads_dir();
        let _ = std::fs::create_dir_all(&dir);
        platform::open(&dir);
    });
    let h = Arc::downgrade(&hub);
    window.on_open_transfer(move |id| {
        let Some(hub) = h.upgrade() else { return };
        if let Some(uri) = hub
            .transfers
            .list()
            .into_iter()
            .find(|t| t.id == id.as_str())
            .and_then(|t| t.uri)
        {
            platform::reveal(std::path::Path::new(&uri));
        }
    });
    let h = Arc::downgrade(&hub);
    window.on_clear_transfers(move || {
        if let Some(hub) = h.upgrade() {
            hub.transfers.clear_history();
        }
    });
    let u = ui.clone();
    window.on_sync_computers_toggled(move |on| {
        u.settings.set_bool("computers", on);
        if let Some(hub) = u.hub() {
            hub.set_computers_enabled(on);
        }
    });
    let h = Arc::downgrade(&hub);
    window.on_request_pairing(move |id| {
        if let Some(hub) = h.upgrade() {
            hub.request_pairing(&id);
        }
    });
    let h = Arc::downgrade(&hub);
    window.on_submit_code(move |code| {
        if let Some(hub) = h.upgrade() {
            hub.submit_code(&code);
        }
    });
    let u = ui.clone();
    window.on_usb_toggled(move |on| {
        u.settings.set_bool(usb::SETTING, on);
        if let Some(bridge) = u.usb.get() {
            bridge.set_enabled(on);
        }
    });
    let u = ui.clone();
    window.on_usb_download(move || {
        if let Some(bridge) = u.usb.get() {
            bridge.download_adb();
        }
    });
    let s = settings.clone();
    window.on_share_clipboard_toggled(move |on| s.set_bool("clipboard", on));
    let s = settings.clone();
    window.on_show_notifications_toggled(move |on| s.set_bool("notifications", on));
    let w = window.as_weak();
    window.on_start_at_login_toggled(move |on| {
        let Some(w) = w.upgrade() else { return };
        match autostart::set(on) {
            Ok(()) => w.set_autostart_error("".into()),
            Err(error) => {
                log::warn!("Can't change start at login: {error}");
                #[cfg(target_os = "linux")]
                let hint = "Couldn't change it. Check that ~/.config/autostart belongs to you: ls -ld ~/.config/autostart";
                #[cfg(not(target_os = "linux"))]
                let hint = "Couldn't change it. Turn DyskLink on in Settings, Apps, Startup.";
                w.set_autostart_error(hint.into());
            }
        }
        // What the system says now, which is what happens at the next login.
        w.set_start_at_login(autostart::is_on());
    });

    VideoFeed::start(Arc::downgrade(&hub), window.as_weak());
    vddui::setup(&window, &settings, &hub);
    let has_tray = tray::start(runtime.handle(), window.as_weak());
    let _tray_menu = trayui::setup(&window, &ui, has_tray);
    let start_hidden = std::env::args().any(|a| a == "--hidden") && has_tray;
    if !start_hidden {
        window.show()?;
    }
    if has_tray && settings.bool("closeToTray", true) {
        // Closing the window keeps DyskLink running in the tray, as phones expect it to stay reachable. What it showed
        // of a phone's screen or camera stops, and shows again from its tab.
        let (h, w) = (Arc::downgrade(&hub), window.as_weak());
        window.window().on_close_requested(move || {
            if let (Some(hub), Some(w)) = (h.upgrade(), w.upgrade()) {
                VideoFeed::show(&w, &hub, None);
            }
            slint::CloseRequestResponse::HideWindow
        });
        slint::run_event_loop_until_quit()?;
    } else {
        window.window().on_close_requested(|| {
            let _ = slint::quit_event_loop();
            slint::CloseRequestResponse::HideWindow
        });
        slint::run_event_loop_until_quit()?;
    }

    if let Some(advertiser) = advertiser {
        advertiser.stop();
    }
    sharedui::stop(&ui);
    hub.shutdown();
    // A second display still on the desktop comes off.
    #[cfg(windows)]
    screenout::vdd::win::tidy_up();
    runtime.shutdown_timeout(Duration::from_secs(1));
    Ok(())
}

/// The Tools page with a week of water, a running Pomodoro, tasks, and a note, at [width].
fn sample_tools(w: &AppWindow, width: f32) {
    batteryui::sample(w);
    keylockui::sample(w);
    use dysklink::notch::Notch;
    use std::sync::atomic::{AtomicI64, Ordering};
    let dir = std::env::temp_dir().join(format!("dysklink-snapshot-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&dir);
    let now = dysklink::now_ms();
    let day = 86_400_000;
    let entries: Vec<String> = [1500, 2250, 900, 2000, 1250, 2500]
        .iter()
        .enumerate()
        .map(|(i, ml)| format!(r#"{{"at":{},"ml":{ml}}}"#, now - (6 - i as i64) * day))
        .collect();
    let _ = std::fs::write(
        dir.join("notch-water.json"),
        format!(
            r#"{{"settings":{{"reminds":true}},"entries":[{}]}}"#,
            entries.join(",")
        ),
    );
    let time = Arc::new(AtomicI64::new(now));
    let clock = time.clone();
    let notch = Notch::with(
        &dir,
        Box::new(move || clock.load(Ordering::SeqCst)),
        Box::new(chrono::Local),
    );
    for title in [
        "Send the invoice to Rina",
        "Review the pull request",
        "Water the plants",
        "Book the dentist",
    ] {
        notch.add_todo(title);
    }
    let done = notch.tools().todos.items[2].id.clone();
    notch.toggle_todo(&done);
    for _ in 0..3 {
        notch.drink();
    }
    notch.toggle_pomodoro();
    time.fetch_add(7 * 60_000 + 18_000, Ordering::SeqCst);
    notch.set_note("Call the bank before Friday. Bring the blue folder.");
    toolsui::show(w, &notch);
    let _ = std::fs::remove_dir_all(&dir);
    w.set_tools_open(true);
    w.window().set_size(slint::LogicalSize::new(width, 1500.0));
}

/// The Authenticator page with made-up accounts (their secrets are the RFC 6238 test keys).
fn sample_launcher(w: &AppWindow) {
    let rows = [
        ("Answer", "4.5", "12 / 2.6667  Enter copies it"),
        ("App", "Firefox", "Open"),
        ("DyskLink", "Tools", "Pomodoro, water, todo, and notes"),
        ("Clipboard", "Meet at the studio at 10:30, bring the cables", "Enter copies it again"),
        ("Web", "Search Google for \"fire\"", "Open in the browser"),
    ]
    .iter()
    .map(|(kind, title, subtitle)| LauncherRow {
        kind: (*kind).into(),
        title: (*title).into(),
        subtitle: (*subtitle).into(),
    })
    .collect::<Vec<_>>();
    let data = w.global::<LauncherData>();
    data.set_query("fire".into());
    data.set_selection(1);
    data.set_rows(ModelRc::new(VecModel::from(rows)));
    w.set_tools_open(false);
    w.set_auth_open(false);
    w.set_clip_open(false);
    w.set_launcher_open(true);
    w.set_tidy_open(false);
}

fn sample_clipboard(w: &AppWindow) {
    w.set_launcher_open(false);
    w.set_tidy_open(false);
    let rows: Vec<ClipRow> = [
        ("Meet at the studio at 10:30, bring the cables and the second tripod.", "Just now", false),
        ("https://example.com/docs/getting-started", "12 min ago", true),
        ("Order 48213 shipped; the parcel arrives on Friday between 9 and 12.", "3 h ago", false),
        ("you@example.com", "2 days ago", false),
    ]
    .iter()
    .enumerate()
    .map(|(i, (text, when, pinned))| ClipRow {
        id: i.to_string().into(),
        preview: (*text).into(),
        when: (*when).into(),
        pinned: *pinned,
    })
    .collect();
    let data = w.global::<ClipData>();
    data.set_count_text("4 saved".into());
    data.set_rows(ModelRc::new(VecModel::from(rows)));
    w.set_tools_open(false);
    w.set_auth_open(false);
    w.set_clip_open(true);
}

fn sample_auth(w: &AppWindow, confirm: bool) {
    let accounts = [
        ("GitHub", "you@example.com", 22, 0.73),
        ("Google", "studio@example.com", 8, 0.27),
        ("Bank", "", 3, 0.1),
    ];
    let rows: Vec<AuthRow> = accounts
        .iter()
        .enumerate()
        .map(|(i, (title, name, left, fraction))| AuthRow {
            id: i.to_string().into(),
            title: (*title).into(),
            name: (*name).into(),
            code: ["482 913", "075 226", "9164 2038"][i].into(),
            left: *left,
            fraction: *fraction,
        })
        .collect();
    let d = w.global::<AuthData>();
    d.set_rows(ModelRc::new(VecModel::from(rows)));
    d.set_devices(ModelRc::new(VecModel::from(vec![
        AuthDevice {
            id: "m".into(),
            name: "MacBook Air".into(),
            kind: "Mac".into(),
            connected: true,
            status: "Syncing".into(),
            removed: false,
        },
        AuthDevice {
            id: "p".into(),
            name: "Pixel 8".into(),
            kind: "Phone".into(),
            connected: false,
            status: "Removed".into(),
            removed: true,
        },
    ])));
    d.set_sync_on(!confirm);
    d.set_confirm_sync(confirm);
    d.set_message(if confirm {
        "".into()
    } else {
        "Added 1 account.".into()
    });
    w.set_tools_open(false);
    w.set_auth_open(true);
    w.window().set_size(slint::LogicalSize::new(1100.0, 1700.0));
}

fn sample_phone(id: &str, name: &str, model: &str, connected: bool, battery: i32) -> Phone {
    Phone {
        id: id.into(),
        name: name.into(),
        model: model.into(),
        connected,
        paired: true,
        usb: false,
        ringing: false,
        battery,
        charging: battery > 90,
        computer: false,
        kind: "Phone".into(),
    }
}

fn sample_view() -> dysklink::hub::PhoneView {
    dysklink::hub::PhoneView {
        id: "a".into(),
        name: "Pixel 8".into(),
        model: "Google Pixel 8".into(),
        platform: "android".into(),
        paired: true,
        connected: true,
        via_usb: false,
        info: None,
        ringing: false,
        caps: dysklink::proto::CAPS
            .iter()
            .map(|c| c.to_string())
            .collect(),
        features: ["sms", "contacts", "gallery", "files", "screen", "control"]
            .map(String::from)
            .to_vec(),
    }
}

/// Messages and contacts for the snapshots, made up.
fn sample_page(w: &AppWindow) {
    use dysklink::hub::{PhoneContacts, PhoneSms, SmsOutgoing};
    use dysklink::proto::ContactItem;
    let now = dysklink::now_ms();
    let minute = 60_000;
    let sms = |id, thread, address: &str, body: &str, ago: i64, outgoing| SmsItem {
        id,
        thread_id: thread,
        address: address.into(),
        body: body.into(),
        time: now - ago * minute,
        outgoing,
    };
    let data = PhoneSms {
        messages: vec![
            sms(
                1,
                1,
                "+62 812-3456-7890",
                "Nanti jadi ketemu jam berapa?",
                50,
                false,
            ),
            sms(2, 1, "081234567890", "Jam 7 di tempat biasa ya", 45, true),
            sms(
                3,
                1,
                "+62 812-3456-7890",
                "Oke, sampai nanti. Aku bawa laptopnya sekalian buat presentasi besok pagi.",
                12,
                false,
            ),
            sms(
                4,
                2,
                "BANK",
                "Kode verifikasi Anda 482913. Jangan berikan kode ini kepada siapa pun.",
                3 * 24 * 60,
                false,
            ),
            sms(
                5,
                3,
                "+62 813 1111 2222",
                "Paket sudah sampai di depan rumah",
                26 * 60,
                false,
            ),
        ],
        sent: vec![SmsOutgoing {
            id: "s".into(),
            address: "081234567890".into(),
            body: "Siap!".into(),
            time: now,
            ok: None,
            error: None,
        }],
        loading: false,
        loaded: true,
    };
    let contact = |id: &str, name: &str, phones: &[&str]| ContactItem {
        id: id.into(),
        name: name.into(),
        phones: phones.iter().map(|p| p.to_string()).collect(),
    };
    let contacts = PhoneContacts {
        list: vec![
            contact("1", "Ani Wijaya", &["+62 813 1111 2222"]),
            contact("2", "Budi Santoso", &["0812 3456 7890", "021 555 0101"]),
            contact("3", "Citra", &["+62 857 0000 1234"]),
            contact("4", "Dewi Lestari", &[]),
            contact("5", "Eko Prasetyo", &["0878 9999 0000"]),
        ],
        loading: false,
        loaded: true,
    };
    w.set_phones(ModelRc::new(VecModel::from(vec![sample_phone(
        "a",
        "Pixel 8",
        "Google Pixel 8",
        true,
        76,
    )])));
    w.set_selected(0);
    let data = PhoneData {
        sms: data,
        contacts,
        gallery: sample_gallery(),
        folder: sample_folder(),
        ..Default::default()
    };
    let picks = Picks {
        phone: "a".into(),
        gallery: [3, 6].into(),
        files: ["Download/report.pdf".to_string()].into(),
        ..Default::default()
    };
    let mut thumbs = Thumbs::default();
    for item in &data.gallery.items {
        thumbs.insert("a", item.id, sample_thumb(item.id));
    }
    phonepage::build(&sample_view(), &data, &page_input(w), &picks, &mut thumbs).show(w);
}

/// Gallery items for the snapshots; some are videos. Their thumbnails come from [sample_thumb].
fn sample_gallery() -> dysklink::hub::PhoneGallery {
    let now = dysklink::now_ms();
    let items = (0..14)
        .map(|i: i64| dysklink::proto::GalleryItem {
            id: i,
            name: format!("IMG_{i}.jpg"),
            date: now - i * 3_600_000,
            size: 2_000_000,
            video: i % 5 == 2,
            duration_ms: (i % 5 == 2).then_some(61_000 + i * 7_000),
            ..Default::default()
        })
        .collect();
    dysklink::hub::PhoneGallery {
        items,
        loading: false,
        end: false,
        error: None,
    }
}

/// A made-up phone screen: a wallpaper, a clock, and a row of app icons.
fn sample_screen() -> slint::Image {
    let (w, h) = (360u32, 780u32);
    let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(w, h);
    for (n, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (n as u32 % w, n as u32 / w);
        let t = y as f32 / h as f32;
        let (mut r, mut g, mut b) = (
            (20.0 + 60.0 * t) as u8,
            (40.0 + 120.0 * t) as u8,
            (90.0 + 80.0 * (1.0 - t)) as u8,
        );
        let clock = (110..250).contains(&x) && (150..200).contains(&y);
        let icon = (600..660).contains(&y)
            && [(40, 100), (120, 180), (200, 260), (280, 340)]
                .iter()
                .any(|(a, z)| (*a..*z).contains(&x));
        if clock || icon {
            (r, g, b) = (235, 240, 245);
        }
        *pixel = slint::Rgba8Pixel { r, g, b, a: 255 };
    }
    slint::Image::from_rgba8(buffer)
}

/// A soft gradient, different for each item.
fn sample_thumb(i: i64) -> slint::Image {
    let (w, h) = (96u32, 96u32);
    let hue = (i * 37 % 360) as f32;
    let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(w, h);
    for (n, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (n as u32 % w, n as u32 / w);
        let t = (x + y) as f32 / (w + h) as f32;
        let c = |shift: f32| (127.0 + 110.0 * ((hue + shift) / 57.3 + t * 2.5).sin()) as u8;
        *pixel = slint::Rgba8Pixel {
            r: c(0.0),
            g: c(120.0),
            b: c(240.0),
            a: 255,
        };
    }
    slint::Image::from_rgba8(buffer)
}

fn sample_folder() -> dysklink::hub::PhoneFolder {
    use dysklink::proto::FsEntry;
    let now = dysklink::now_ms();
    let e = |name: &str, dir: bool, size: i64| FsEntry {
        name: name.into(),
        is_directory: dir,
        size,
        modified: now - 86_400_000 * 3,
    };
    dysklink::hub::PhoneFolder {
        folder: "Download".into(),
        entries: vec![
            e("report.pdf", false, 2_480_000),
            e("Telegram", true, 0),
            e("notes.txt", false, 1_200),
            e("song.mp3", false, 7_340_000),
            e("Screenshots", true, 0),
        ],
        loading: false,
        show_hidden: false,
        error: None,
    }
}

fn save_png(
    path: &std::path::Path,
    shot: &slint::SharedPixelBuffer<slint::Rgba8Pixel>,
) -> Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, shot.width(), shot.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(shot.as_bytes())?;
    Ok(())
}

/// `--snapshot <dir>`: renders the window with sample data, in each state, to PNG files and quits. No network.
/// DYSKLINK_SNAPSHOT_APPEARANCE=light or dark picks the palette (the system's by default).
pub fn snapshot(dir: PathBuf) -> Result<()> {
    std::fs::create_dir_all(&dir)?;
    let window = AppWindow::new()?;
    match std::env::var("DYSKLINK_SNAPSHOT_APPEARANCE").as_deref() {
        Ok("light") => window.invoke_use_dark(false),
        Ok("dark") => window.invoke_use_dark(true),
        _ => {}
    }
    window.set_pc_name("Studio PC".into());
    window.set_status_line("Ready on port 47821".into());
    window.set_autostart_available(true);
    window.show()?;
    type Setup = Box<dyn Fn(&AppWindow)>;
    let shots: Vec<(&str, Setup)> = vec![
        ("empty", Box::new(|_| {})),
        (
            "phones",
            Box::new(|w| {
                w.set_phones(ModelRc::new(VecModel::from(vec![
                    sample_phone("a", "Pixel 8", "Google Pixel 8", true, 76),
                    sample_phone("b", "Vivo Y17", "vivo 1902", false, -1),
                ])));
                w.set_transfers(ModelRc::new(VecModel::from(vec![
                    TransferRow {
                        id: "1".into(),
                        name: "IMG_2041.jpg".into(),
                        detail: "".into(),
                        progress: 0.42,
                        outgoing: false,
                        active: true,
                        failed: false,
                        can_open: false,
                    },
                    TransferRow {
                        id: "2".into(),
                        name: "report.pdf".into(),
                        detail: "Sent".into(),
                        progress: 1.0,
                        outgoing: true,
                        active: false,
                        failed: false,
                        can_open: false,
                    },
                    TransferRow {
                        id: "3".into(),
                        name: "video.mp4".into(),
                        detail: "Saved in Downloads/DyskLink".into(),
                        progress: 1.0,
                        outgoing: false,
                        active: false,
                        failed: false,
                        can_open: true,
                    },
                    TransferRow {
                        id: "4".into(),
                        name: "notes.txt".into(),
                        detail: "The file arrived damaged.".into(),
                        progress: 0.0,
                        outgoing: false,
                        active: false,
                        failed: true,
                        can_open: false,
                    },
                ])));
            }),
        ),
        (
            "pairing",
            Box::new(|w| {
                w.set_pairing(true);
                w.set_pairing_code("482 913".into());
                w.set_pairing_name("Pixel 8".into());
            }),
        ),
        (
            "banners",
            Box::new(|w| {
                w.set_pairing(false);
                w.set_ringing_from("Pixel 8".into());
                w.set_screen_viewer("Pixel 8".into());
                w.set_sound_listener("Pixel 8".into());
                w.set_update_version("2.1.0".into());
                w.set_phones(ModelRc::new(VecModel::from(Vec::<Phone>::new())));
                w.set_hints(ModelRc::new(VecModel::from(vec![
                    hint_row(&HintData {
                        title: "Phone can't find this PC?".into(),
                        body: "If the ufw firewall is on, it blocks phones. Allow DyskLink's port and discovery:".into(),
                        command: "sudo ufw allow 47821/tcp && sudo ufw allow 5353/udp".into(),
                        ..Default::default()
                    }),
                    hint_row(&HintData {
                        title: "This network is set to Public".into(),
                        body: "Windows blocks phones from reaching DyskLink on Public networks.".into(),
                        link_label: "Open network settings".into(),
                        link: "ms-settings:network-status".into(),
                        ..Default::default()
                    }),
                ])));
            }),
        ),
        (
            "usb",
            Box::new(|w| {
                w.set_ringing_from("".into());
                w.set_screen_viewer("".into());
                w.set_sound_listener("".into());
                w.set_sound_out(true);
                let apt = |n: &str| n == "apt";
                w.set_sound_hints(ModelRc::new(VecModel::from(
                    hints::sound_out(true, &apt)
                        .iter()
                        .map(hint_row)
                        .collect::<Vec<_>>(),
                )));
                w.set_screen_out(true);
                w.set_screen_hints(ModelRc::new(VecModel::from(
                    hints::screen_out(Some(screenout::WAYLAND_REFUSAL), &|n: &str| n == "apt")
                        .iter()
                        .map(hint_row)
                        .collect::<Vec<_>>(),
                )));
                w.set_update_version("".into());
                w.set_hints(ModelRc::new(VecModel::from(Vec::<Hint>::new())));
                w.set_phones(ModelRc::new(VecModel::from(vec![sample_phone(
                    "a",
                    "Pixel 8",
                    "Google Pixel 8",
                    false,
                    76,
                )])));
                let state = usb::UsbState {
                    enabled: true,
                    adb: None,
                    devices: usb::parse_devices("SOD6 unauthorized model:vivo_1902\n"),
                    downloading: true,
                    progress: Some(0.42),
                    download_error: None,
                };
                UsbCard::of(&state, false).show(w);
                w.set_usb_install_hint(usb::install_hint().into());
                let apt = |n: &str| n == "apt";
                let route = Route::NeedsPermission {
                    asking: false,
                    refused: false,
                    error: None,
                };
                let control = hints::control(&hints::ControlHost {
                    linux: true,
                    route,
                    on_path: &apt,
                    desktop: "GNOME".into(),
                });
                w.set_control_hints(ModelRc::new(VecModel::from(
                    control.iter().map(hint_row).collect::<Vec<_>>(),
                )));
            }),
        ),
        (
            "computers",
            Box::new(|w| {
                UsbCard::of(
                    &usb::UsbState {
                        enabled: true,
                        adb: Some("/usr/bin/adb".into()),
                        ..Default::default()
                    },
                    false,
                )
                .show(w);
                w.set_control_hints(ModelRc::new(VecModel::from(Vec::<Hint>::new())));
                w.set_screen_hints(ModelRc::new(VecModel::from(Vec::<Hint>::new())));
                w.set_sound_hints(ModelRc::new(VecModel::from(Vec::<Hint>::new())));
                w.set_sync_computers(true);
                let mut mac = sample_phone("m", "Studio Mac", "Mac15,3", true, -1);
                mac.paired = false;
                mac.computer = true;
                mac.kind = "Mac".into();
                w.set_has_computers(true);
                w.set_phones(ModelRc::new(VecModel::from(vec![
                    sample_phone("a", "Pixel 8", "Google Pixel 8", true, 76),
                    mac,
                ])));
                w.set_selected(1);
            }),
        ),
        (
            "typing",
            Box::new(|w| {
                w.set_pairing(true);
                w.set_pairing_typing(true);
                w.set_pairing_name("Studio Mac".into());
                w.set_pairing_attempts(1);
                w.set_pairing_error("That code is wrong. Check it on Studio Mac.".into());
            }),
        ),
        (
            "dropping",
            Box::new(|w| {
                w.set_ringing_from("".into());
                w.set_update_version("".into());
                w.set_hints(ModelRc::new(VecModel::from(Vec::<Hint>::new())));
                w.set_phones(ModelRc::new(VecModel::from(vec![sample_phone(
                    "a",
                    "Pixel 8",
                    "Google Pixel 8",
                    true,
                    76,
                )])));
                w.set_pairing(false);
                w.set_pairing_error("".into());
                w.set_selected(0);
                w.set_dropping(true);
            }),
        ),
        (
            "messages",
            Box::new(|w| {
                w.set_dropping(false);
                w.set_tab(phonepage::TAB_MESSAGES);
                sample_page(w);
            }),
        ),
        (
            "contacts",
            Box::new(|w| {
                w.set_tab(phonepage::TAB_CONTACTS);
                sample_page(w);
            }),
        ),
        (
            "gallery",
            Box::new(|w| {
                w.set_tab(phonepage::TAB_GALLERY);
                sample_page(w);
            }),
        ),
        (
            "files",
            Box::new(|w| {
                w.set_tab(phonepage::TAB_FILES);
                sample_page(w);
            }),
        ),
        (
            "screen",
            Box::new(|w| {
                w.set_tab(phonepage::TAB_SCREEN);
                let mut screen = dysklink::hub::PhoneVideo::asked_for_snapshot(VideoKind::Screen);
                (screen.waiting, screen.live, screen.width, screen.height) =
                    (false, true, 360, 780);
                let data = PhoneData {
                    screen: Some(screen),
                    ..Default::default()
                };
                phonepage::build(
                    &sample_view(),
                    &data,
                    &page_input(w),
                    &Picks::default(),
                    &mut Thumbs::default(),
                )
                .show(w);
                w.set_video_frame(sample_screen());
            }),
        ),
        (
            "camera",
            Box::new(|w| {
                w.set_tab(phonepage::TAB_CAMERA);
                let data = PhoneData {
                    camera: Some(dysklink::hub::PhoneVideo::asked_for_snapshot(
                        VideoKind::Camera,
                    )),
                    ..Default::default()
                };
                phonepage::build(
                    &sample_view(),
                    &data,
                    &page_input(w),
                    &Picks::default(),
                    &mut Thumbs::default(),
                )
                .show(w);
            }),
        ),
        (
            "sms-off",
            Box::new(|w| {
                w.set_tab(phonepage::TAB_MESSAGES);
                let mut view = sample_view();
                view.features = vec!["notifications".into()];
                phonepage::build(
                    &view,
                    &PhoneData::default(),
                    &page_input(w),
                    &Picks::default(),
                    &mut Thumbs::default(),
                )
                .show(w);
            }),
        ),
        (
            "gamekeys",
            Box::new(|w| {
                w.window().set_size(slint::LogicalSize::new(1240.0, 900.0));
                w.set_tab(phonepage::TAB_SCREEN);
                let mut screen = dysklink::hub::PhoneVideo::asked_for_snapshot(VideoKind::Screen);
                (screen.waiting, screen.live, screen.width, screen.height) =
                    (false, true, 360, 780);
                let data = PhoneData {
                    screen: Some(screen),
                    ..Default::default()
                };
                phonepage::build(
                    &sample_view(),
                    &data,
                    &page_input(w),
                    &Picks::default(),
                    &mut Thumbs::default(),
                )
                .show(w);
                w.set_video_frame(sample_screen());
                w.set_screen_control(true);
                gameui::sample(w);
            }),
        ),
        (
            "commands",
            Box::new(|w| {
                w.set_tab(0);
                w.window().set_size(slint::LogicalSize::new(1100.0, 1700.0));
                w.set_commands_allowed(true);
                w.set_terminal_allowed(true);
                w.set_terminals_open(2);
                w.set_command_example("Command line, such as xdg-open ~/Documents".into());
                w.set_command_error("Give it a name and a command line.".into());
                w.set_commands(ModelRc::new(VecModel::from(vec![
                    CommandRow {
                        id: "1".into(),
                        name: "Lock screen".into(),
                        command: "loginctl lock-session".into(),
                    },
                    CommandRow {
                        id: "2".into(),
                        name: "Backup notes".into(),
                        command: "rsync -a ~/Notes /media/backup/".into(),
                    },
                ])));
            }),
        ),
        ("phone-overview", Box::new(phoneui::sample)),
        ("tools", Box::new(|w| sample_tools(w, 1100.0))),
        ("tools-narrow", Box::new(|w| sample_tools(w, 760.0))),
        ("authenticator", Box::new(|w| sample_auth(w, false))),
        ("authenticator-warning", Box::new(|w| sample_auth(w, true))),
        (
            "shared",
            Box::new(|w| {
                w.set_tools_open(false);
                w.set_auth_open(false);
                w.set_sync_computers(true);
                w.set_phones(ModelRc::new(VecModel::from(vec![sample_phone(
                    "a",
                    "Pixel 8",
                    "Google Pixel 8",
                    true,
                    76,
                )])));
                w.set_selected(0);
                w.set_tab(0);
                w.set_remote_input(true);
                w.set_remote_source(true);
                w.set_remote_used_by("Studio Mac".into());
                w.set_source_macs(ModelRc::new(VecModel::from(vec![
                    SharedString::from("Studio Mac"),
                    SharedString::from("MacBook Air"),
                ])));
                w.set_source_mac_index(0);
                w.set_source_edge_index(1);
                let (status, ready) = dysklink::shared::source_status(
                    Some(dysklink::shared::ChosenMac {
                        name: "Studio Mac",
                        connected: true,
                        allows: true,
                    }),
                    true,
                    dysklink::shared::Edge::Right,
                    "Windows",
                );
                w.set_source_status(status.into());
                w.set_source_ready(ready);
                w.set_main_scroll_y(-1250.0);
            }),
        ),
        ("shared-source", Box::new(|w| w.set_main_scroll_y(-1000.0))),
        (
            "shared-banners",
            Box::new(|w| {
                w.set_main_scroll_y(0.0);

                w.set_source_using("MacBook Air".into());
            }),
        ),
        (
            "shared-wayland",
            Box::new(|w| {
                w.set_main_scroll_y(-900.0);
                w.set_remote_used_by("".into());
                w.set_source_supported(false);
                w.set_source_using("".into());
                let found = hints::shared_input(&hints::SharedHost {
                    wayland: true,
                    target_on: true,
                    target_error: None,
                    source_on: true,
                    source_error: None,
                });
                w.set_shared_hints(ModelRc::new(VecModel::from(
                    found.iter().map(hint_row).collect::<Vec<_>>(),
                )));
            }),
        ),
        (
            "problem",
            Box::new(|w| {
                w.set_main_scroll_y(0.0);
                w.set_shared_hints(ModelRc::new(VecModel::from(Vec::<Hint>::new())));
                w.set_tools_open(false);
                w.set_auth_open(false);
                w.set_dropping(false);
                w.set_pairing(false);
                w.set_problem("Can't listen on port 47821. Is DyskLink already running? Quit the other copy and open DyskLink again.".into());
            }),
        ),
        (
            "tray-menu",
            Box::new(|w| {
                w.set_problem("".into());
                trayui::sample(w);
                w.set_main_scroll_y(-1150.0);
            }),
        ),
        (
            "second-display",
            Box::new(|w| {
                vddui::sample(w);
                w.set_main_scroll_y(-750.0);
            }),
        ),
        ("clipboard", Box::new(sample_clipboard)),
        ("launcher", Box::new(sample_launcher)),
        ("windows", Box::new(tidyui::sample)),
        (
            "care",
            Box::new(|w| {
                w.invoke_close_pages();
                w.set_care_open(true);
                careui::sample(w);
            }),
        ),
    ];
    let weak = window.as_weak();
    // The island is its own window: pill and open, for the countdown and for music.
    let lock_badge = LockWindow::new()?;
    lock_badge.set_dark(std::env::var("DYSKLINK_SNAPSHOT_APPEARANCE").is_ok_and(|a| a == "dark"));
    let island = IslandWindow::new()?;
    let island_window = island.as_weak();
    type IslandShot = (&'static str, &'static str, &'static str, &'static str, bool);
    let island_shots: std::rc::Rc<std::cell::RefCell<Vec<IslandShot>>> =
        std::rc::Rc::new(std::cell::RefCell::new(vec![
            ("island-music-open", "music", "Bertaut", "Nadin Amizah", true),
            ("island-focus-open", "focus", "Focus 2/4", "17:42", true),
            ("island-focus", "focus", "Focus 2/4", "17:42", false),
        ]));
    let island_pending: std::rc::Rc<std::cell::RefCell<Option<&'static str>>> = Default::default();
    let shots = std::rc::Rc::new(std::cell::RefCell::new(shots.into_iter()));
    let timer = slint::Timer::default();
    let result: std::rc::Rc<std::cell::RefCell<Result<()>>> =
        std::rc::Rc::new(std::cell::RefCell::new(Ok(())));
    let pending: std::rc::Rc<std::cell::RefCell<Option<&'static str>>> = Default::default();
    let (r, p) = (result.clone(), pending.clone());
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(400),
        move || {
            let Some(w) = weak.upgrade() else { return };
            if let Some(name) = island_pending.borrow_mut().take() {
                let island = slint::Weak::upgrade(&island_window).unwrap();
                let saved = island
                    .window()
                    .take_snapshot()
                    .map_err(|e| anyhow::anyhow!("{e}"))
                    .and_then(|shot| save_png(&dir.join(format!("{name}.png")), &shot));
                if let Err(error) = saved {
                    *r.borrow_mut() = Err(error);
                    let _ = slint::quit_event_loop();
                }
                return;
            }
            if let Some(name) = p.borrow_mut().take() {
                let saved = w
                    .window()
                    .take_snapshot()
                    .map_err(|e| anyhow::anyhow!("{e}"))
                    .and_then(|shot| save_png(&dir.join(format!("{name}.png")), &shot));
                if let Err(error) = saved {
                    *r.borrow_mut() = Err(error);
                    let _ = slint::quit_event_loop();
                    return;
                }
            }
            match shots.borrow_mut().next() {
                Some((name, setup)) => {
                    setup(&w);
                    *p.borrow_mut() = Some(name);
                }
                None => match island_shots.borrow_mut().pop() {
                    Some((name, mode, title, detail, open)) => {
                        let island = slint::Weak::upgrade(&island_window).unwrap();
                        island.set_mode(mode.into());
                        island.set_title_text(title.into());
                        island.set_detail_text(detail.into());
                        island.set_progress(0.4);
                        island.set_running(true);
                        island.set_force_open(open);
                        let (width, height) = dysklink::island::size(open, mode == "music");
                        island.window().set_size(slint::LogicalSize::new(width, height));
                        let _ = island.show();
                        *island_pending.borrow_mut() = Some(name);
                    }
                    // Last, the keyboard lock's small window: shown on one tick, saved on the next.
                    None if !lock_badge.window().is_visible() => {
                        lock_badge.set_remaining("4:12 left".into());
                        let _ = lock_badge.show();
                    }
                    None => {
                        let saved = lock_badge
                            .window()
                            .take_snapshot()
                            .map_err(|e| anyhow::anyhow!("{e}"))
                            .and_then(|shot| save_png(&dir.join("keyboard-lock.png"), &shot));
                        if let Err(error) = saved {
                            *r.borrow_mut() = Err(error);
                        }
                        let _ = slint::quit_event_loop();
                    }
                },
            }
        },
    );
    slint::run_event_loop_until_quit()?;
    drop(timer);
    result.replace(Ok(()))
}
