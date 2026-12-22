//! The computer side of the protocol, as the Mac does it. Phones dial this computer, send `hello`, and pair by typing
//! the code shown here; paired phones then share the clipboard and files, ring, and report their battery. The rules
//! follow `ComputerHub.kt` in the Kotlin core, which the earlier build of this app used.
//!
//! Other computers (Macs and PCs) connect while "Sync with other computers" is on. They only share the clipboard
//! (pictures too), files, and ringing, as between Macs. The computer with the smaller device ID dials; the other one
//! shows the code, which is typed on the one that asked to pair.

use crate::commands::{CommandResult, CommandStore};
use crate::cpace::pake;
use crate::identity::Identity;
use crate::input::{InputEvent, Media};
use crate::net::{self, Connection, Limiter, Reader, Tls};
use crate::pairing::{self, PairingGuard, Renewal, ShowerSlot};
use crate::proto::{
    self, msg, pairing_errors, CallEvent, ContactItem, ControlEvent, DeviceInfo, Envelope,
    FileMessage, FsEntry, GalleryItem, Hello, NotificationItem, SmsItem, SmsResult, SmsSend,
};
use crate::terminal::{TerminalEvents, Terminals};
use crate::transfers::Transfers;
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::net::TcpListener;

/// How often each connection gets a ping, well inside the other side's 75-second read timeout.
const PING_INTERVAL: Duration = Duration::from_secs(25);
/// An unpaired device with no pairing going on is hung up on after this long; it can dial again.
const UNPAIRED_IDLE: Duration = Duration::from_millis(proto::PAIRING_TIMEOUT_MS);
/// The network doesn't report every reconnect, so computers that dropped are dialed again this often.
const COMPUTER_RETRY: Duration = Duration::from_secs(20);
/// A picture copied on another computer comes as a file of this kind, and goes on the clipboard instead of Downloads.
pub const CLIPBOARD_KIND: &str = "clipboard";
/// The largest copied picture sent or taken, as on the Mac.
pub const MAX_CLIP_IMAGE_BYTES: usize = 24 * 1024 * 1024;
/// SMS kept per phone, newest first, as on the Mac.
pub const MAX_SMS: usize = 2000;
/// SMS sent from here that show their state.
const MAX_SMS_SENT: usize = 50;
pub const MAX_SMS_BODY: usize = 2000;
const MAX_SMS_ADDRESS: usize = 64;
/// More contacts than this from one phone are not taken.
pub const MAX_CONTACTS: usize = 20_000;
pub const NOT_CONNECTED: &str = "The phone isn't connected";
/// Gallery items kept per phone, as in the earlier build.
pub const MAX_GALLERY_ITEMS: usize = 3000;
/// One page of the gallery is 60 items; a page with more than twice that is cut.
const MAX_GALLERY_PAGE: usize = 120;
/// Originals or files asked for at once.
pub const MAX_DOWNLOADS: usize = 200;
pub const MAX_FOLDER_ENTRIES: usize = 10_000;
/// Text typed into the phone at once, as the phone takes it.
const MAX_CONTROL_TEXT: usize = 4096;
const CONTROL_KEYS: [&str; 7] = [
    "backspace",
    "enter",
    "left",
    "right",
    "back",
    "home",
    "recents",
];
/// Shown when a phone answers with H.264, which only Macs take: its DyskLink doesn't know PCs.
/// Terminal news for the window and the notices.
struct TerminalNotices(Arc<dyn HubEvents>);

impl TerminalEvents for TerminalNotices {
    fn opened(&self, phone: &str) {
        self.0.terminal_opened(phone);
    }

    fn changed(&self) {
        self.0.changed();
    }
}

/// Commands from phones running at once; more get an answer at once.
const MAX_RUNNING_COMMANDS: usize = 4;

pub const UPDATE_PHONE: &str = "Update DyskLink on the phone to show it on this PC.";

/// What the computer itself does with what phones send. Called from the network tasks; keep it quick.
pub trait HubEvents: Send + Sync + 'static {
    /// Something shown in the window changed: phones, pairing, or transfers.
    fn changed(&self);
    /// A phone or computer was unpaired, from either side: what was allowed for it goes too.
    fn unpaired(&self, _id: &str) {}
    /// A document scan from a phone was saved here.
    fn scan_saved(&self, _path: &std::path::Path, _from: &str) {}
    /// A phone ran one of this PC's commands.
    fn command_ran(&self, _name: &str, _from: &str) {}
    /// A phone opened a terminal here. Shown whatever the notification setting, so it never goes unnoticed.
    fn terminal_opened(&self, _from: &str) {}
    /// Text copied on a phone. False if the clipboard couldn't be set.
    fn clipboard(&self, text: &str, from: &str) -> bool;
    /// A phone asks this computer to ring (`true`) or to stop.
    fn ring(&self, on: bool, from: &str);
    /// A file from a phone was saved here.
    fn file_saved(&self, _path: &str, _from: &str) {}
    /// A new notification on a phone that shares its notifications. Old and updated ones (`silent`) don't come here.
    fn notification(&self, _item: &NotificationItem, _from: &str) {}
    /// A call on a phone that shares its calls.
    fn call(&self, _call: &CallEvent, _from: &str) {}
    /// A picture copied on another computer, as PNG, for this clipboard.
    fn clipboard_image(&self, _png: Vec<u8>, _from: &str) {}
    /// New SMS that came to a phone sharing its SMS, for a notification. Not called for ones sent from the phone.
    fn sms(&self, _items: &[SmsItem], _from: &str) {}
    /// A new picture of a phone's screen or camera; [Hub::video] has it. Up to 15 a second, so no [changed] with it.
    fn video_frame(&self, _phone: &str, _kind: VideoKind) {}
    /// The touchpad, keyboard, or a shortcut from a phone, while [Hub::set_control] allows it.
    fn input(&self, _event: &InputEvent, _from: &str) {}
    /// Play, skip, or volume from a phone's media remote or deck, while [Hub::set_control] allows it.
    fn media(&self, _media: Media, _from: &str) {}
    /// Why this PC's screen can't be shown on a phone at all (Wayland, no screen), or None. Asked before the switch,
    /// since turning it on wouldn't help.
    fn screen_refusal(&self) -> Option<String> {
        Some(crate::screenout::NO_SCREEN.into())
    }
    /// Whether this PC can add a monitor for a phone (`pc-display`), so the hello lists the cap.
    fn extend_available(&self) -> bool {
        false
    }
    /// Adds a monitor of [width]x[height] pixels and what shows it, or why not.
    fn extend_source(&self, _width: i32, _height: i32) -> Result<Box<dyn crate::screenout::ScreenSource>, String> {
        Err(crate::screenout::NO_EXTEND.into())
    }
    /// What captures this PC's screen, or why there's nothing.
    fn screen_source(&self) -> Result<Box<dyn crate::screenout::ScreenSource>, String> {
        Err(crate::screenout::NO_SCREEN.into())
    }
    /// A tap or drag from the phone viewing this screen, at [x], [y] in desktop pixels, while [Hub::set_control]
    /// allows it. [kind] is one of [crate::input::POINTER_KINDS].
    fn screen_pointer(&self, _kind: &str, _x: i32, _y: i32, _from: &str) {}
    /// A phone started viewing this screen. Shown whatever the notification setting, so it's never watched unnoticed.
    fn screen_viewed(&self, _from: &str) {}
    /// Why this PC's sound can't be sent at all (a tool missing), or None. Asked after the switch.
    fn sound_refusal(&self) -> Option<String> {
        Some(crate::soundout::NO_SOUND.into())
    }
    /// What records this PC's sound, or why there's nothing.
    fn sound_source(&self) -> Result<Box<dyn crate::soundout::SoundSource>, String> {
        Err(crate::soundout::NO_SOUND.into())
    }
    /// A phone started hearing this PC. Shown whatever the notification setting.
    fn sound_heard(&self, _from: &str) {}
    /// A phone sends its sound (`audio.started`): plays [queue] until it is stopped. Returns why it can't, or None.
    /// A phone chose "Unlock the keyboard".
    fn unlock_keyboard(&self) {}
    fn phone_sound_play(&self, _queue: crate::phonesound::Queue) -> Option<String> {
        Some("This build can't play sound.".into())
    }
    /// A phone changed the tools (Todo, water, Pomodoro, note); [Hub::notch] has them.
    fn notch_changed(&self) {}
    /// One mouse and keyboard with a Mac (see [crate::shared]): `remote.enter` and `remote.input` from a Mac while
    /// [Hub::set_remote] allows it, `remote.leave` from a Mac, and `remote.exit` from any computer.
    fn remote(&self, _kind: &str, _event: Option<&proto::RemoteEvent>, _from: &str) {}
    /// Anything from a paired computer: it's still there. [ping]: it's a `ping`.
    fn remote_heard(&self, _from: &str, _ping: bool) {}
    /// A computer disconnected or was unpaired: what it held is let go.
    fn remote_gone(&self, _from: &str) {}
}

/// The phone hearing this PC now, on which connection, and what sends to it.
struct SoundShare {
    phone: String,
    serial: u64,
    sender: Arc<crate::soundout::SoundSender>,
}

/// The phone viewing this PC's screen now, on which connection, and what sends to it.
struct ScreenShare {
    phone: String,
    serial: u64,
    /// The phone is a second display, not a view of a display that was already here.
    extend: bool,
    sender: Arc<crate::screenout::ScreenSender>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VideoKind {
    Screen,
    Camera,
}

impl VideoKind {
    fn request(self) -> &'static str {
        match self {
            VideoKind::Screen => msg::SCREEN_REQUEST,
            VideoKind::Camera => msg::CAMERA_REQUEST,
        }
    }

    fn stop(self) -> &'static str {
        match self {
            VideoKind::Screen => msg::SCREEN_STOP,
            VideoKind::Camera => msg::CAMERA_STOP,
        }
    }
}

/// The phone's screen or camera on this PC. Asked for: [waiting] until the phone agrees (Android's dialog for the
/// screen, a tap on the notification for the camera); then [frame] is the newest JPEG. Ended with [error] when the
/// phone refused or stopped with a reason; ended without one, it's gone.
#[derive(Clone, Debug, PartialEq)]
pub struct PhoneVideo {
    pub kind: VideoKind,
    pub waiting: bool,
    pub live: bool,
    pub width: i32,
    pub height: i32,
    /// Camera: clockwise degrees that turn the picture upright.
    pub rotation: i32,
    /// Camera: `front` or `back`.
    pub lens: Option<String>,
    pub torch: bool,
    pub has_flash: bool,
    pub error: Option<String>,
    pub frame: Option<Arc<Vec<u8>>>,
    pub frames: u64,
}

impl PhoneVideo {
    /// Asked for and not answered yet, as the window's snapshots show it.
    pub fn asked_for_snapshot(kind: VideoKind) -> PhoneVideo {
        PhoneVideo::asked(kind)
    }

    fn asked(kind: VideoKind) -> PhoneVideo {
        PhoneVideo {
            kind,
            waiting: true,
            live: false,
            width: 0,
            height: 0,
            rotation: 0,
            lens: None,
            torch: false,
            has_flash: false,
            error: None,
            frame: None,
            frames: 0,
        }
    }
}

/// A touch, key, or text the phone takes, or None. Coordinates are kept inside the screen.
pub fn clean_control(event: &ControlEvent) -> Option<ControlEvent> {
    match event.kind.as_str() {
        "down" | "drag" | "up" => {
            let (x, y) = (event.x?, event.y?);
            (x.is_finite() && y.is_finite()).then(|| ControlEvent {
                kind: event.kind.clone(),
                x: Some(x.clamp(0.0, 1.0)),
                y: Some(y.clamp(0.0, 1.0)),
                ..Default::default()
            })
        }
        "text" => event
            .text
            .as_deref()
            .filter(|t| !t.is_empty())
            .map(|t| ControlEvent {
                kind: "text".into(),
                text: Some(t.chars().take(MAX_CONTROL_TEXT).collect()),
                ..Default::default()
            }),
        "key" => event
            .key
            .as_deref()
            .filter(|k| CONTROL_KEYS.contains(k))
            .map(|k| ControlEvent {
                kind: "key".into(),
                key: Some(k.into()),
                ..Default::default()
            }),
        // Game keys: fingers 0 to 9 (PROTOCOL.md, Game keys).
        "tdown" | "tmove" | "tup" => {
            let (x, y) = (event.x?, event.y?);
            let finger = event
                .key
                .as_deref()
                .filter(|k| k.len() == 1 && k.as_bytes()[0].is_ascii_digit())?;
            (x.is_finite() && y.is_finite()).then(|| ControlEvent {
                kind: event.kind.clone(),
                x: Some(x.clamp(0.0, 1.0)),
                y: Some(y.clamp(0.0, 1.0)),
                key: Some(finger.into()),
                text: None,
            })
        }
        _ => None,
    }
}

/// A JPEG starts with FF D8 FF; H.264 from a phone app that doesn't know PCs doesn't.
pub fn looks_like_jpeg(bytes: &[u8]) -> bool {
    bytes.len() > 3 && bytes[..3] == [0xFF, 0xD8, 0xFF]
}

/// A phone's SMS as read so far, and the ones sent from here.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PhoneSms {
    pub messages: Vec<SmsItem>,
    pub sent: Vec<SmsOutgoing>,
    pub loading: bool,
    pub loaded: bool,
}

/// An SMS sent from here. [ok] is None until the phone answers.
#[derive(Clone, Debug, PartialEq)]
pub struct SmsOutgoing {
    pub id: String,
    pub address: String,
    pub body: String,
    pub time: i64,
    pub ok: Option<bool>,
    pub error: Option<String>,
}

/// The phone's photos and videos read so far, newest first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PhoneGallery {
    pub items: Vec<GalleryItem>,
    pub loading: bool,
    /// Every item was read, or [MAX_GALLERY_ITEMS].
    pub end: bool,
    pub error: Option<String>,
}

/// A folder of the phone's storage as this PC browses it: [folder] is the path under internal storage, "" for the
/// top. [error] is why the folder or a download couldn't be opened.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PhoneFolder {
    pub folder: String,
    pub entries: Vec<FsEntry>,
    pub loading: bool,
    pub show_hidden: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PhoneContacts {
    /// By name.
    pub list: Vec<ContactItem>,
    pub loading: bool,
    pub loaded: bool,
}

/// What a phone's Overview shows.
#[derive(Clone, Debug, Default)]
pub struct PhoneOverview {
    pub connected: bool,
    /// What the phone shares, as `features` said.
    pub features: Vec<String>,
    pub info: Option<DeviceInfo>,
    pub last_call: Option<CallEvent>,
    /// The last call's number in the phone's contacts, when they're here.
    pub caller: Option<String>,
    /// Today's screen time, and when it came (milliseconds).
    pub usage: Option<(crate::proto::UsageReport, i64)>,
}

/// A paired or connected device as the window shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct PhoneView {
    pub id: String,
    pub name: String,
    pub model: String,
    pub platform: String,
    pub paired: bool,
    pub connected: bool,
    pub via_usb: bool,
    pub info: Option<DeviceInfo>,
    /// This computer asked it to ring.
    pub ringing: bool,
    /// What its hello lists, such as "pc-sms" on phones that serve SMS to a PC. Empty when offline.
    pub caps: Vec<String>,
    /// What the phone shares, such as "sms" and "contacts".
    pub features: Vec<String>,
}

impl PhoneView {
    pub fn is_computer(&self) -> bool {
        proto::is_computer(&self.platform)
    }
}

/// Pairing in progress. Usually the code shows here and is typed on the phone. When this computer asked another
/// computer, [typing] is true: the code shows over there and is typed here.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PairingView {
    pub phone_id: String,
    pub phone_name: String,
    /// Empty when [outdated].
    pub code: String,
    pub attempts: u32,
    pub error: Option<String>,
    /// The phone's DyskLink can't pair with CPace; [error] says to update it.
    pub outdated: bool,
    /// The code is typed here, for another computer.
    pub typing: bool,
    /// Typing here: the code went, and the answer is awaited.
    pub sent: bool,
}

/// A paired device as `phones.json` keeps it. [platform] is stored at pairing and decides what it may do from then on,
/// whatever its hello says.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Record {
    name: String,
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    platform: Option<String>,
}

struct State {
    records: BTreeMap<String, Record>,
    connections: HashMap<String, Arc<Connection>>,
    infos: HashMap<String, DeviceInfo>,
    pairing: Option<PairingView>,
    /// Counts every change of [pairing], so a timeout for an earlier code does nothing.
    pairing_generation: u64,
    shower: ShowerSlot,
    guard: PairingGuard,
    ringing: HashSet<String>,
    /// What each phone shares, from its `features` message, such as "notifications" and "calls".
    features: HashMap<String, Vec<String>>,
    /// Typing a code for another computer.
    typer: Option<pake::Typer>,
    /// A code typed before the other computer's `pair.pake` arrived.
    pending_code: Option<String>,
    /// Pictures for the clipboard arriving from computers, by transfer ID.
    clip_in: HashMap<String, ClipImage>,
    /// Pictures sent from here, by transfer ID, with the computer each went to.
    clip_out: HashMap<String, String>,
    /// Computers found on the network, by device ID.
    addresses: HashMap<String, (String, u16)>,
    /// Device IDs (or addresses) being dialed or served from a dial.
    dialing: HashSet<String>,
    sms: HashMap<String, PhoneSms>,
    /// Phones whose next `sms.messages` page starts the list over.
    sms_fresh: HashSet<String>,
    /// For each phone's Overview: the last call, today's screen time (and when it came), and when it was asked for.
    last_calls: HashMap<String, CallEvent>,
    usage: HashMap<String, (crate::proto::UsageReport, i64)>,
    usage_asked: HashMap<String, std::time::Instant>,
    contacts: HashMap<String, PhoneContacts>,
    /// Contact pages arriving, by phone.
    incoming_contacts: HashMap<String, Vec<ContactItem>>,
    galleries: HashMap<String, PhoneGallery>,
    /// The gallery page asked for and not answered yet, by phone: its offset.
    gallery_asked: HashMap<String, i32>,
    folders: HashMap<String, PhoneFolder>,
    /// The folder asked for, by phone, until its first page arrives.
    folder_fresh: HashMap<String, String>,
    videos: HashMap<(String, VideoKind), PhoneVideo>,
}

struct ClipImage {
    peer_id: String,
    size: usize,
    bytes: Vec<u8>,
    digest: ring::digest::Context,
}

pub struct Hub {
    pub device_id: String,
    pub name: String,
    pub model: String,
    pub platform: String,
    tls: Tls,
    port: u16,
    records_file: PathBuf,
    state: Mutex<State>,
    events: Arc<dyn HubEvents>,
    pub transfers: Arc<Transfers>,
    handshakes: Arc<Limiter>,
    unpaired: Arc<Limiter>,
    bound: Mutex<Option<SocketAddr>>,
    fixed_code: Option<String>,
    /// The runtime the hub was started in, so the window's threads can start network work too.
    runtime: OnceLock<tokio::runtime::Handle>,
    computers_on: AtomicBool,
    /// Phones allowed to run commands are offered "Unlock the keyboard" meanwhile.
    keyboard_locked: AtomicBool,
    /// "Phones can control this PC": `input` and `media` are taken.
    control_on: AtomicBool,
    /// The commands phones may run, and the phones allowed to run them ("Let <phone> run commands").
    pub commands: Arc<CommandStore>,
    command_phones: Mutex<HashSet<String>>,
    /// Phones allowed to open a terminal ("Let <phone> open a terminal"), and the terminals open.
    terminal_phones: Mutex<HashSet<String>>,
    terminals: OnceLock<Arc<Terminals>>,
    /// Commands running now, at most [MAX_RUNNING_COMMANDS].
    running_commands: Arc<std::sync::atomic::AtomicUsize>,
    /// [control_on], and input can reach other apps now: `info.inputTrusted`, which the phone shows.
    input_trusted: AtomicBool,
    /// "Let paired computers use their mouse and keyboard here", and input can be posted (`pc-shared-input`).
    remote_on: AtomicBool,
    /// This PC can send its own input to a Mac: `pc-shared-input-source` in the hello.
    source_cap: AtomicBool,
    /// Bumped on each change of [computers_on], so an older dial loop stops.
    dial_generation: AtomicU64,
    /// "Let phones see this screen", and the phone viewing it.
    screen_out_on: AtomicBool,
    screen: Mutex<Option<ScreenShare>>,
    /// "Let phones hear this PC", the phone hearing it, and a count of starts and stops, so a recording that took
    /// long to start can tell it's no longer wanted.
    sound_out_on: AtomicBool,
    sound: Mutex<Option<SoundShare>>,
    sound_generation: AtomicU64,
    // The phone whose sound plays on this PC, and what is playing it.
    phone_sound: Mutex<Option<(String, crate::phonesound::Queue)>>,
    /// The notch tools kept here (`pc-notch`): phones see them and change them.
    pub notch: Arc<crate::notch::Notch>,
    /// The authenticator's accounts and sync rules, shared with paired computers that list `totp-sync`.
    pub totp: Arc<crate::authenticator::Book>,
}

pub struct HubConfig {
    pub data_dir: PathBuf,
    pub downloads: Box<dyn Fn() -> PathBuf + Send + Sync>,
    /// Where document scans from phones go.
    pub scans: Box<dyn Fn() -> PathBuf + Send + Sync>,
    pub port: u16,
    pub name: String,
    pub model: String,
    pub platform: String,
    /// Debug builds' tests only: the code to show instead of a random one.
    pub fixed_code: Option<String>,
    /// Where the authenticator keeps its accounts. None keeps them in memory only.
    pub totp_vault: Option<Box<dyn crate::authenticator::Vault>>,
}

impl Hub {
    pub fn new(config: HubConfig, events: Arc<dyn HubEvents>) -> Result<Arc<Hub>> {
        let identity = Identity::load_or_create(&config.data_dir)?;
        let tls = Tls::new(&identity)?;
        let records_file = config.data_dir.join("phones.json");
        let records = std::fs::read(&records_file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let changed = events.clone();
        let downloads = config.downloads;
        let transfers = Arc::new(Transfers::new(
            downloads,
            Some(config.data_dir.join("transfers.json")),
            move || changed.changed(),
        ));
        let scanned = events.clone();
        transfers.set_scans(config.scans, move |path, from| {
            scanned.scan_saved(path, from)
        });
        Ok(Arc::new(Hub {
            device_id: identity.device_id.clone(),
            name: config.name,
            model: config.model,
            platform: config.platform,
            tls,
            port: config.port,
            records_file,
            state: Mutex::new(State {
                records,
                connections: HashMap::new(),
                infos: HashMap::new(),
                pairing: None,
                pairing_generation: 0,
                shower: ShowerSlot::default(),
                guard: PairingGuard::default(),
                ringing: HashSet::new(),
                features: HashMap::new(),
                typer: None,
                pending_code: None,
                clip_in: HashMap::new(),
                clip_out: HashMap::new(),
                addresses: HashMap::new(),
                dialing: HashSet::new(),
                sms: HashMap::new(),
                sms_fresh: HashSet::new(),
                last_calls: HashMap::new(),
                usage: HashMap::new(),
                usage_asked: HashMap::new(),
                contacts: HashMap::new(),
                incoming_contacts: HashMap::new(),
                galleries: HashMap::new(),
                gallery_asked: HashMap::new(),
                folders: HashMap::new(),
                folder_fresh: HashMap::new(),
                videos: HashMap::new(),
            }),
            events,
            transfers,
            handshakes: Limiter::new(net::MAX_HANDSHAKES, net::MAX_HANDSHAKES_PER_HOST),
            unpaired: Limiter::new(net::MAX_UNPAIRED, net::MAX_UNPAIRED_PER_HOST),
            bound: Mutex::new(None),
            fixed_code: config.fixed_code.filter(|_| cfg!(debug_assertions)),
            runtime: OnceLock::new(),
            computers_on: AtomicBool::new(false),
            control_on: AtomicBool::new(false),
            keyboard_locked: AtomicBool::new(false),
            commands: Arc::new(CommandStore::load(config.data_dir.join("commands.json"))),
            command_phones: Mutex::new(HashSet::new()),
            terminal_phones: Mutex::new(HashSet::new()),
            terminals: OnceLock::new(),
            running_commands: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            input_trusted: AtomicBool::new(false),
            remote_on: AtomicBool::new(false),
            source_cap: AtomicBool::new(false),
            dial_generation: AtomicU64::new(0),
            screen_out_on: AtomicBool::new(false),
            screen: Mutex::new(None),
            sound_out_on: AtomicBool::new(false),
            sound: Mutex::new(None),
            sound_generation: AtomicU64::new(0),
            phone_sound: Mutex::new(None),
            notch: Arc::new(crate::notch::Notch::new(&config.data_dir)),
            totp: crate::authenticator::Book::new(
                &identity.device_id,
                config
                    .totp_vault
                    .unwrap_or_else(|| Box::<crate::authenticator::MemoryVault>::default()),
            ),
        }))
    }

    /// Runs [task] on the hub's runtime, from any thread.
    fn spawn<F: std::future::Future<Output = ()> + Send + 'static>(&self, task: F) {
        match self.runtime.get() {
            Some(runtime) => drop(runtime.spawn(task)),
            None => drop(tokio::spawn(task)),
        }
    }

    /// Where it listens, once [start] bound the port.
    pub fn bound(&self) -> Option<SocketAddr> {
        *self.bound.lock().unwrap()
    }

    /// Listens for phones and pings every connection. Must run inside a Tokio runtime.
    pub async fn start(self: &Arc<Self>) -> Result<()> {
        let _ = self.runtime.set(tokio::runtime::Handle::current());
        let _ = self.terminals.set(Arc::new(Terminals::new(
            tokio::runtime::Handle::current(),
            Arc::new(TerminalNotices(self.events.clone())),
        )));
        let listener = TcpListener::bind(("0.0.0.0", self.port))
            .await
            .with_context(|| format!("Can't listen on port {}", self.port))?;
        *self.bound.lock().unwrap() = listener.local_addr().ok();
        log::info!("Listening on {:?}", listener.local_addr());
        let hub = self.clone();
        tokio::spawn(async move { hub.accept_loop(listener).await });
        let hub = self.clone();
        tokio::spawn(async move {
            // Phones ping by themselves, but this keeps every link warm both ways.
            let mut ticker = tokio::time::interval(PING_INTERVAL);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let all: Vec<_> = hub
                    .state
                    .lock()
                    .unwrap()
                    .connections
                    .values()
                    .cloned()
                    .collect();
                all.iter().for_each(|c| {
                    c.post(&Envelope::new(msg::PING));
                });
            }
        });
        Ok(())
    }

    async fn accept_loop(self: Arc<Self>, listener: TcpListener) {
        loop {
            let (raw, address) = match listener.accept().await {
                Ok(pair) => pair,
                Err(error) => {
                    log::warn!("Accept failed: {error}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
            };
            let host = address.ip().to_string();
            let Some(mut handshake) = self.handshakes.acquire(&host) else {
                log::warn!("TOO_MANY_HANDSHAKES {host}");
                continue;
            };
            let hub = self.clone();
            tokio::spawn(async move {
                let accepted = net::accept(&hub.tls, raw, address).await;
                handshake.release();
                match accepted {
                    Ok((connection, reader)) => hub.run_inbound(connection, reader, host).await,
                    Err(error) => log::info!("A device failed to connect: {error:#}"),
                }
            });
        }
    }

    async fn run_inbound(
        self: Arc<Self>,
        connection: Arc<Connection>,
        reader: Reader,
        host: String,
    ) {
        let mut slot = None;
        if !self.is_paired(&connection.peer_id) {
            slot = self.unpaired.acquire(&host);
            if slot.is_none() {
                log::warn!("TOO_MANY_UNPAIRED {host}");
                connection.close();
                return;
            }
        }
        // Strangers must say hello soon, and pair or go.
        let watch = slot.map(|slot| {
            let hub = self.clone();
            let connection = connection.clone();
            tokio::spawn(async move { hub.supervise(connection, slot).await })
        });
        self.serve(connection, reader).await;
        if let Some(watch) = watch {
            watch.abort();
        }
    }

    async fn supervise(self: Arc<Self>, connection: Arc<Connection>, mut slot: net::Slot) {
        tokio::time::sleep(net::HELLO_TIMEOUT).await;
        if connection.hello().is_none() {
            log::warn!("NO_HELLO {}", net::short(&connection.peer_id));
            connection.close();
            return;
        }
        while connection.is_open() {
            tokio::time::sleep(UNPAIRED_IDLE).await;
            if !connection.is_open() {
                return;
            }
            if self.is_paired(&connection.peer_id) {
                slot.release();
                return;
            }
            let pairing = self
                .state
                .lock()
                .unwrap()
                .pairing
                .as_ref()
                .is_some_and(|p| !p.outdated && p.phone_id == connection.peer_id);
            if !pairing {
                log::info!("UNPAIRED_IDLE {}", net::short(&connection.peer_id));
                connection.close();
                return;
            }
        }
    }

    async fn serve(self: &Arc<Self>, connection: Arc<Connection>, reader: Reader) {
        let hub = self.clone();
        let link = connection.clone();
        connection
            .read_loop(reader, move |envelope| hub.handle(&link, envelope))
            .await;
        connection.close();
        let id = connection.peer_id.clone();
        let current = {
            let mut state = self.state.lock().unwrap();
            if state
                .connections
                .get(&id)
                .is_some_and(|c| c.serial == connection.serial)
            {
                state.connections.remove(&id);
                state.ringing.remove(&id);
                state.clip_in.retain(|_, c| c.peer_id != id);
                state.clip_out.retain(|_, peer| *peer != id);
                drop_phone_data(&mut state, &id);
                if state.pairing.as_ref().is_some_and(|p| p.phone_id == id) {
                    clear_pairing(&mut state);
                }
                true
            } else {
                false
            }
        };
        // A connection that was replaced cleans up nothing: its replacement owns the rest.
        if current {
            self.screen_gone(&id);
            self.sound_gone(&id);
            self.phone_sound_gone(&id);
            self.events.remote_gone(&id);
            self.totp.peer_gone(&id);
            self.transfers.disconnected(&id);
            if let Some(terminals) = self.terminals.get() {
                terminals.end(Some(&id), None, None);
            }
            self.events.changed();
        }
    }

    fn is_paired(&self, id: &str) -> bool {
        self.state.lock().unwrap().records.contains_key(id)
    }

    fn local_hello(&self, paired: bool) -> Envelope {
        let mut envelope = Envelope::new(msg::HELLO);
        envelope.hello = Some(Hello {
            name: self.name.clone(),
            platform: self.platform.clone(),
            model: self.model.clone(),
            protocol_version: proto::VERSION,
            paired,
            app_version: Some(crate::platform::VERSION.to_string()),
            caps: Some(
                proto::CAPS
                    .iter()
                    .copied()
                    .chain(self.events.extend_available().then_some(proto::CAP_PC_DISPLAY))
                    .chain(
                        self.source_cap
                            .load(Ordering::SeqCst)
                            .then_some(proto::CAP_PC_SHARED_INPUT_SOURCE),
                    )
                    .map(str::to_string)
                    .collect(),
            ),
        });
        envelope
    }

    fn info_message(&self) -> Envelope {
        let mut envelope = Envelope::new(msg::INFO);
        let mut info = local_info(&self.model);
        info.input_trusted = Some(self.input_trusted.load(Ordering::SeqCst));
        info.remote_control = Some(self.remote_allowed());
        envelope.info = Some(info);
        envelope
    }

    fn notch_message(&self) -> Envelope {
        let mut envelope = Envelope::new(msg::NOTCH_STATE);
        envelope.notch = Some(self.notch.state());
        envelope
    }

    /// Sends the tools to every paired phone after they changed here or on a phone.
    pub fn notch_changed(&self) {
        let message = self.notch_message();
        for connection in self.paired_connections() {
            if !self.is_computer_link(&connection) {
                connection.post(&message);
            }
        }
    }

    /// What a phone may run: the commands while it's allowed, else none.
    fn commands_message(&self, phone_id: &str) -> Envelope {
        let mut envelope = Envelope::new(msg::COMMANDS_LIST);
        let allowed = self.command_phones.lock().unwrap().contains(phone_id);
        let mut items = if allowed {
            self.commands.items()
        } else {
            Vec::new()
        };
        if allowed && self.keyboard_locked.load(Ordering::SeqCst) {
            items.push(crate::proto::CommandItem {
                id: crate::keylock::COMMAND_ID.into(),
                name: crate::keylock::COMMAND_NAME.into(),
            });
        }
        envelope.commands = Some(items);
        envelope
    }

    /// The phones allowed to run commands, as saved in the settings.
    pub fn set_command_phones(&self, phones: HashSet<String>) {
        *self.command_phones.lock().unwrap() = phones;
        self.commands_changed();
    }

    pub fn command_phones(&self) -> HashSet<String> {
        self.command_phones.lock().unwrap().clone()
    }

    /// "Let <phone> run commands". The phone gets its list again at once.
    pub fn allow_commands(&self, phone_id: &str, on: bool) {
        {
            // Asked before the list is locked: pairing reads that list with the state locked.
            let on = on && self.is_paired(phone_id);
            let mut phones = self.command_phones.lock().unwrap();
            if on {
                phones.insert(phone_id.to_string());
            } else {
                phones.remove(phone_id);
            }
        }
        if let Some(connection) = self.paired_connection(phone_id) {
            connection.post(&self.commands_message(phone_id));
        }
        self.events.changed();
    }

    /// The phones allowed to open a terminal, as saved in the settings.
    pub fn set_terminal_phones(&self, phones: HashSet<String>) {
        *self.terminal_phones.lock().unwrap() = phones;
    }

    pub fn terminal_phones(&self) -> HashSet<String> {
        self.terminal_phones.lock().unwrap().clone()
    }

    /// "Let <phone> open a terminal". Turning it off ends that phone's terminals.
    pub fn allow_terminal(&self, phone_id: &str, on: bool) {
        {
            let paired = on && self.is_paired(phone_id);
            let mut phones = self.terminal_phones.lock().unwrap();
            if paired {
                phones.insert(phone_id.to_string());
            } else {
                phones.remove(phone_id);
            }
        }
        if !on {
            self.end_terminals(phone_id, crate::terminal::TURNED_OFF);
        }
        self.events.changed();
    }

    /// Ends a phone's terminals from here; the phone is told why.
    pub fn end_terminals(&self, phone_id: &str, reason: &str) {
        let Some(terminals) = self.terminals.get() else {
            return;
        };
        let connection = self.paired_connection(phone_id);
        terminals.end(Some(phone_id), Some(reason), connection.as_deref());
    }

    /// How many terminals a phone has open here.
    pub fn terminal_count(&self, phone_id: &str) -> usize {
        self.terminals.get().map_or(0, |t| t.count(phone_id))
    }

    /// The keyboard here was locked or unlocked: phones' command lists change.
    pub fn set_keyboard_locked(&self, locked: bool) {
        if self.keyboard_locked.swap(locked, Ordering::SeqCst) != locked {
            self.commands_changed();
        }
    }

    /// Sends each connected phone its list again, after a command was added or removed.
    pub fn commands_changed(&self) {
        let phones: Vec<Arc<Connection>> = {
            let state = self.state.lock().unwrap();
            state
                .connections
                .iter()
                .filter(|(id, c)| state.records.contains_key(*id) && !is_computer(&state, c))
                .map(|(_, c)| c.clone())
                .collect()
        };
        for connection in phones {
            connection.post(&self.commands_message(&connection.peer_id));
        }
    }

    /// `command.run` from a paired phone: only a listed command, and only while that phone is allowed. It runs on its
    /// own thread; `command.result` goes back on the same connection.
    fn run_command(&self, connection: &Arc<Connection>, id: String) {
        let reply = |exit_code: i32, output: &str| {
            let mut envelope = Envelope::new(msg::COMMAND_RESULT);
            envelope.command_result = Some(CommandResult {
                id: id.clone(),
                exit_code,
                output: output.into(),
            });
            connection.post(&envelope);
        };
        let allowed = self
            .command_phones
            .lock()
            .unwrap()
            .contains(&connection.peer_id);
        if allowed && id == crate::keylock::COMMAND_ID {
            if !self.keyboard_locked.load(Ordering::SeqCst) {
                return reply(crate::commands::NOT_RUN, "The keyboard isn't locked.");
            }
            self.events.unlock_keyboard();
            return reply(0, "The keyboard is unlocked.");
        }
        let Some(command) = self.commands.get(&id).filter(|_| allowed) else {
            log::warn!(
                "COMMAND_REFUSED {} from {}",
                id,
                net::short(&connection.peer_id)
            );
            return reply(
                crate::commands::NOT_RUN,
                "This command isn't allowed on the PC.",
            );
        };
        let running = self.running_commands.clone();
        if running.fetch_add(1, Ordering::SeqCst) >= MAX_RUNNING_COMMANDS {
            running.fetch_sub(1, Ordering::SeqCst);
            return reply(
                crate::commands::NOT_RUN,
                "Too many commands are running on the PC. Try again when they're done.",
            );
        }
        self.events.command_ran(&command.name, &connection.peer_id);
        log::info!(
            "COMMAND_RUN {} from {}",
            command.name,
            net::short(&connection.peer_id)
        );
        let link = connection.clone();
        let spawned = std::thread::Builder::new()
            .name("dysk-command".into())
            .spawn(move || {
                let result = crate::commands::run(&command, crate::commands::TIMEOUT);
                running.fetch_sub(1, Ordering::SeqCst);
                let mut envelope = Envelope::new(msg::COMMAND_RESULT);
                envelope.command_result = Some(result);
                link.post(&envelope);
            });
        if spawned.is_err() {
            self.running_commands.fetch_sub(1, Ordering::SeqCst);
            reply(crate::commands::NOT_RUN, "The command couldn't be started.");
        }
    }

    /// Whether phones may control this PC, and whether input reaches other apps now. Phones are told when the second
    /// changes, so they show or hide their hint.
    pub fn set_control(&self, allowed: bool, trusted: bool) {
        self.control_on.store(allowed, Ordering::SeqCst);
        let trusted = allowed && trusted;
        if self.input_trusted.swap(trusted, Ordering::SeqCst) != trusted {
            self.info_changed();
        }
    }

    // One mouse and keyboard with a Mac (`pc-shared-input`, `pc-shared-input-source`).

    /// Whether a Mac may use this PC's mouse and keyboard: the switch is on and input can be posted. Macs are told
    /// through `info.remoteControl`, which also needs Other computers on.
    pub fn set_remote(&self, allowed: bool) {
        if self.remote_on.swap(allowed, Ordering::SeqCst) != allowed {
            self.info_changed();
        }
    }

    fn remote_allowed(&self) -> bool {
        self.remote_on.load(Ordering::SeqCst) && self.computers_enabled()
    }

    /// Says hello again to everyone connected, after what this PC can do changed. Phones take only `pc-display` from
    /// it (since 1.7.1; older ones see the change when they connect again).
    pub fn hello_changed(&self) {
        let connections: Vec<Arc<Connection>> = self.state.lock().unwrap().connections.values().cloned().collect();
        for connection in connections {
            let paired = self.is_paired(&connection.peer_id);
            connection.post(&self.local_hello(paired));
        }
    }

    /// Whether this PC can send its own input to a Mac, for the hello's caps (from the next connection on).
    pub fn set_source_cap(&self, on: bool) {
        self.source_cap.store(on, Ordering::SeqCst);
    }

    /// Sends a `remote.*` or `ping` to a paired computer. False when it isn't connected.
    pub fn send_remote(&self, id: &str, envelope: &Envelope) -> bool {
        match self
            .paired_connection(id)
            .filter(|c| self.is_computer_link(c))
        {
            Some(connection) => {
                connection.post(envelope);
                true
            }
            None => false,
        }
    }

    fn paired_as_mac(&self, id: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .records
            .get(id)
            .and_then(|r| r.platform.as_deref())
            == Some("macos")
    }

    // This PC's sound on a phone (`pc-sound-out`).

    /// "Let phones hear this PC". Off stops a phone hearing it now.
    pub fn set_sound_out(&self, on: bool) {
        if self.sound_out_on.swap(on, Ordering::SeqCst) && !on {
            self.stop_sound_out();
        }
    }

    /// The phone hearing this PC now.
    pub fn sound_listener(&self) -> Option<String> {
        self.sound.lock().unwrap().as_ref().map(|s| s.phone.clone())
    }

    /// Stops sending this PC's sound and tells the phone. A recording still starting is dropped too.
    pub fn stop_sound_out(&self) {
        self.sound_generation.fetch_add(1, Ordering::SeqCst);
        let Some(share) = self.sound.lock().unwrap().take() else {
            return;
        };
        share.sender.stop();
        let (sent, dropped, held) = share.sender.counts();
        log::info!(
            "SOUND_OUT_STOPPED {} sent {sent} dropped {dropped} held {held}",
            net::short(&share.phone)
        );
        self.post_to(&share.phone, &Envelope::new(msg::AUDIO_STOPPED));
        self.events.changed();
    }

    /// The phone whose sound plays on this PC.
    pub fn phone_sound_from(&self) -> Option<String> {
        self.phone_sound.lock().unwrap().as_ref().map(|(id, _)| id.clone())
    }

    /// Mutes or unmutes the phone's sound here; the phone keeps sending, so no new Android prompt is needed.
    pub fn set_phone_sound_muted(&self, muted: bool) {
        if let Some((_, queue)) = self.phone_sound.lock().unwrap().as_ref() {
            queue.set_muted(muted);
        }
    }

    /// Stops playing the phone's sound and asks it to stop sending.
    pub fn stop_phone_sound(&self) {
        let Some((phone, queue)) = self.phone_sound.lock().unwrap().take() else {
            return;
        };
        queue.stop();
        self.post_to(&phone, &Envelope::new(msg::AUDIO_STOP));
        self.events.changed();
    }

    fn phone_sound_gone(&self, id: &str) {
        let mut playing = self.phone_sound.lock().unwrap();
        if playing.as_ref().is_some_and(|(phone, _)| phone == id) {
            if let Some((_, queue)) = playing.take() {
                queue.stop();
            }
            drop(playing);
            self.events.changed();
        }
    }

    /// `audio.started` from a phone: its sound plays here, one phone at a time (a second one takes over).
    fn phone_sound_started(&self, connection: &Arc<Connection>, envelope: &Envelope) {
        let id = connection.peer_id.clone();
        let queue = crate::phonesound::Queue::new(
            envelope.audio_rate.unwrap_or(48_000),
            envelope.audio_channels.unwrap_or(2),
        );
        if let Some(why) = self.events.phone_sound_play(queue.clone()) {
            log::info!("PHONE_SOUND_REFUSED {}: {why}", net::short(&id));
            self.post_to(&id, &Envelope::new(msg::AUDIO_STOP));
            return;
        }
        let before = self.phone_sound.lock().unwrap().replace((id.clone(), queue));
        if let Some((other, old)) = before {
            old.stop();
            if other != id {
                self.post_to(&other, &Envelope::new(msg::AUDIO_STOP));
            }
        }
        log::info!("PHONE_SOUND_STARTED {}", net::short(&id));
        self.events.changed();
    }

    /// The phone hearing went away (disconnected or unpaired): nothing to tell it.
    fn sound_gone(&self, id: &str) {
        let mut sound = self.sound.lock().unwrap();
        if sound.as_ref().is_some_and(|s| s.phone == id) {
            self.sound_generation.fetch_add(1, Ordering::SeqCst);
            if let Some(share) = sound.take() {
                share.sender.stop();
                log::info!("SOUND_OUT_GONE {}", net::short(id));
            }
        }
    }

    /// `audio.listen`: one phone at a time hears this PC; a second one takes over. The recording starts on a thread
    /// of its own, since WASAPI or a tool can take a moment.
    fn sound_listen(self: &Arc<Self>, connection: &Arc<Connection>) {
        let id = connection.peer_id.clone();
        let refuse = |link: &Connection, why: &str| {
            let mut stopped = Envelope::new(msg::AUDIO_STOPPED);
            stopped.error = Some(why.to_string());
            link.post(&stopped);
        };
        if !self.sound_out_on.load(Ordering::SeqCst) {
            return refuse(connection, crate::soundout::TURNED_OFF);
        }
        if let Some(why) = self.events.sound_refusal() {
            return refuse(connection, &why);
        }
        let source = match self.events.sound_source() {
            Ok(source) => source,
            Err(why) => return refuse(connection, &why),
        };
        let generation = self.sound_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let before = self.sound.lock().unwrap().take();
        if let Some(before) = before {
            before.sender.stop();
            if before.phone != id {
                let mut stopped = Envelope::new(msg::AUDIO_STOPPED);
                stopped.error = Some(crate::soundout::ANOTHER_PHONE.into());
                self.post_to(&before.phone, &stopped);
            }
        }
        let hub = self.clone();
        let link = connection.clone();
        let runtime = tokio::runtime::Handle::current();
        let spawned = std::thread::Builder::new()
            .name("dysk-sound-start".into())
            .spawn(move || {
                let weak = Arc::downgrade(&hub);
                let ended_link = link.clone();
                let started = crate::soundout::SoundSender::start(
                    source,
                    link.clone(),
                    runtime,
                    move |why| {
                        let Some(hub) = weak.upgrade() else { return };
                        let ended = {
                            let mut sound = hub.sound.lock().unwrap();
                            let mine = sound.as_ref().is_some_and(|s| {
                                s.serial == ended_link.serial && !s.sender.is_running()
                            });
                            if mine {
                                sound.take();
                            }
                            mine
                        };
                        if ended {
                            log::info!("SOUND_OUT_ENDED {} {why}", net::short(&ended_link.peer_id));
                            let mut stopped = Envelope::new(msg::AUDIO_STOPPED);
                            stopped.error = Some(why);
                            ended_link.post(&stopped);
                            hub.events.changed();
                        }
                    },
                );
                let wanted =
                    || hub.sound_generation.load(Ordering::SeqCst) == generation && link.is_open();
                match started {
                    Err(why) => {
                        log::info!("SOUND_OUT_REFUSED {} {why}", net::short(&link.peer_id));
                        if wanted() {
                            refuse(&link, &why);
                        }
                    }
                    Ok(sender) => {
                        let mut sound = hub.sound.lock().unwrap();
                        if !wanted() || !sender.is_running() {
                            drop(sound);
                            sender.stop();
                            return;
                        }
                        *sound = Some(SoundShare {
                            phone: link.peer_id.clone(),
                            serial: link.serial,
                            sender,
                        });
                        drop(sound);
                        log::info!("SOUND_OUT_STARTED {}", net::short(&link.peer_id));
                        hub.events.sound_heard(&link.peer_id);
                        hub.events.changed();
                    }
                }
            });
        if spawned.is_err() {
            refuse(connection, crate::soundout::NO_SOUND);
        }
    }

    // This PC's screen on a phone (`pc-screen-out`).

    /// "Let phones see this screen". Off stops a phone viewing now.
    pub fn set_screen_out(&self, on: bool) {
        if !self.screen_out_on.swap(on, Ordering::SeqCst) || on {
            return;
        }
        self.stop_screen_out(Some(crate::screenout::SWITCHED_OFF));
    }

    /// The phone viewing this PC's screen now.
    pub fn screen_viewer(&self) -> Option<String> {
        self.screen
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.phone.clone())
    }

    /// Stops showing this PC's screen and tells the phone, with [error] when it was stopped here.
    pub fn stop_screen_out(&self, error: Option<&str>) {
        let Some(share) = self.screen.lock().unwrap().take() else {
            return;
        };
        share.sender.stop();
        let (sent, unchanged) = share.sender.counts();
        log::info!(
            "SCREEN_OUT_STOPPED {} sent {sent} unchanged {unchanged}",
            net::short(&share.phone)
        );
        let mut stopped = Envelope::new(msg::MACSCREEN_STOPPED);
        stopped.error = error.map(str::to_string);
        self.post_to(&share.phone, &stopped);
        self.events.changed();
    }

    /// The phone viewing went away (disconnected or unpaired): nothing to tell it.
    fn screen_gone(&self, id: &str) {
        let mut screen = self.screen.lock().unwrap();
        if screen.as_ref().is_some_and(|s| s.phone == id) {
            if let Some(share) = screen.take() {
                share.sender.stop();
                log::info!("SCREEN_OUT_GONE {}", net::short(id));
            }
        }
    }

    /// Ends what's shown now, for [id] to show something else; another phone is told. An added monitor is off when this
    /// returns: the driver has just one, so the old size going later would take the new one with it.
    fn screen_taken_over(&self, id: &str) {
        let Some(before) = self.screen.lock().unwrap().take() else { return };
        before.sender.stop();
        if before.extend && !before.sender.wait_released(crate::screenout::RELEASE_WAIT) {
            log::warn!("EXTEND the monitor is still there");
        }
        if before.phone != id {
            let mut stopped = Envelope::new(msg::MACSCREEN_STOPPED);
            stopped.error = Some(crate::screenout::ANOTHER_PHONE.into());
            self.post_to(&before.phone, &stopped);
        }
    }

    /// `macscreen.start`: one phone at a time sees this PC's screen; a second one takes over. Asked again by the same
    /// phone (it came back, or picked another display), the picture starts over on the display it asked for.
    fn screen_start(self: &Arc<Self>, connection: &Arc<Connection>, envelope: &Envelope) {
        let id = connection.peer_id.clone();
        let refuse = |why: &str| {
            let mut stopped = Envelope::new(msg::MACSCREEN_STOPPED);
            stopped.error = Some(why.to_string());
            connection.post(&stopped);
        };
        let extend = envelope
            .text
            .as_deref()
            .filter(|t| t.starts_with("extend"))
            .map(|t| t == "extend-large");
        if extend.is_some() && !self.events.extend_available() {
            return refuse(crate::screenout::NO_EXTEND);
        }
        if extend.is_none() {
            if let Some(why) = self.events.screen_refusal() {
                return refuse(&why);
            }
        }
        if !self.screen_out_on.load(Ordering::SeqCst) {
            return refuse(crate::screenout::TURNED_OFF);
        }
        let mut extend_source = None;
        if let Some(large) = extend {
            let wanted = envelope.screen.as_ref().and_then(|s| {
                crate::screenout::extend::size(s.width, s.height, large)
            });
            let Some((w, h)) = wanted else {
                return refuse(crate::screenout::extend::ODD_SIZE);
            };
            // The same size asked again by the phone showing it just says the size again; another size removes the
            // monitor (its source drops) and adds a new one.
            if let Some(share) = self.screen.lock().unwrap().as_ref().filter(|s| {
                s.extend && s.phone == id && s.serial == connection.serial && s.sender.is_running() && {
                    let d = s.sender.display();
                    d.width == w && d.height == h
                }
            }) {
                share.sender.show(share.sender.display());
                return;
            }
            self.screen_taken_over(&id);
            extend_source = Some(match self.events.extend_source(w, h) {
                Ok(source) => source,
                Err(why) => return refuse(&why),
            });
        }
        if extend.is_none() {
            // From second display to viewing: the added monitor goes first, so it's not among the displays.
            if self.screen.lock().unwrap().as_ref().is_some_and(|s| s.extend) {
                self.screen_taken_over(&id);
            }
            let screen = self.screen.lock().unwrap();
            if let Some(share) = screen
                .as_ref()
                .filter(|s| s.phone == id && s.serial == connection.serial && s.sender.is_running())
            {
                // Same phone: another display, or the same one said again. The source stays open.
                let mut source = match self.events.screen_source() {
                    Ok(source) => source,
                    Err(why) => return refuse(&why),
                };
                let Some(display) = crate::screenout::pick(&source.displays(), envelope.display_id)
                else {
                    return refuse(crate::screenout::NO_DISPLAY);
                };
                share.sender.show(display);
                return;
            }
        }
        let mut source = match extend_source.take() {
            Some(source) => source,
            None => match self.events.screen_source() {
                Ok(source) => source,
                Err(why) => return refuse(&why),
            },
        };
        let Some(display) = crate::screenout::pick(&source.displays(), envelope.display_id) else {
            return refuse(crate::screenout::NO_DISPLAY);
        };
        self.screen_taken_over(&id);
        log::info!(
            "SCREEN_OUT_STARTED {} {}x{} {}",
            net::short(&id),
            display.width,
            display.height,
            display.name
        );
        let hub = Arc::downgrade(self);
        let link = connection.clone();
        let mut screen = self.screen.lock().unwrap();
        let sender = crate::screenout::ScreenSender::start(
            source,
            display,
            connection.clone(),
            tokio::runtime::Handle::current(),
            move |why| {
                let Some(hub) = hub.upgrade() else { return };
                let ended = {
                    let mut screen = hub.screen.lock().unwrap();
                    let mine = screen
                        .as_ref()
                        .is_some_and(|s| s.serial == link.serial && !s.sender.is_running());
                    if mine {
                        screen.take();
                    }
                    mine
                };
                if ended {
                    log::info!("SCREEN_OUT_ENDED {} {why}", net::short(&link.peer_id));
                    let mut stopped = Envelope::new(msg::MACSCREEN_STOPPED);
                    stopped.error = Some(why);
                    link.post(&stopped);
                    hub.events.changed();
                }
            },
        );
        if !sender.is_running() {
            drop(screen);
            return refuse(crate::screenout::CAPTURE_FAILED);
        }
        *screen = Some(ScreenShare {
            phone: id.clone(),
            serial: connection.serial,
            extend: extend.is_some(),
            sender,
        });
        drop(screen);
        self.events.screen_viewed(&id);
        self.events.changed();
    }

    /// A tap or drag on this PC's screen, only from the phone viewing it and while phones may control this PC.
    fn screen_pointer(&self, id: &str, control: Option<&ControlEvent>) {
        let Some(control) =
            control.filter(|c| crate::input::POINTER_KINDS.contains(&c.kind.as_str()))
        else {
            return;
        };
        if !self.control_on.load(Ordering::SeqCst) {
            return;
        }
        let display = {
            let screen = self.screen.lock().unwrap();
            let Some(share) = screen.as_ref().filter(|s| s.phone == id) else {
                return;
            };
            share.sender.display()
        };
        if let Some((x, y)) = crate::screenout::to_desktop(&display, control.x, control.y) {
            self.events.screen_pointer(&control.kind, x, y, id);
        }
    }

    fn save_records(&self, state: &State) {
        if let Ok(json) = serde_json::to_vec(&state.records) {
            if let Err(error) = std::fs::write(&self.records_file, json) {
                log::warn!("Can't save the paired phones: {error}");
            }
        }
    }

    // Incoming

    fn handle(self: &Arc<Self>, connection: &Arc<Connection>, envelope: Envelope) {
        let id = connection.peer_id.as_str();
        match envelope.kind.as_str() {
            msg::HELLO => {
                if let Some(hello) = envelope.hello {
                    self.hello(connection, hello);
                }
                return;
            }
            msg::PING | msg::PONG => {
                if envelope.kind == msg::PING {
                    connection.post(&Envelope::new(msg::PONG));
                }
                if self.is_paired(id) && self.is_computer_link(connection) {
                    self.events.remote_heard(id, envelope.kind == msg::PING);
                }
                return;
            }
            // It only ends control, so it's taken from any computer, paired or not.
            msg::REMOTE_EXIT => {
                if self.is_computer_link(connection) {
                    self.events.remote(msg::REMOTE_EXIT, None, id);
                }
                return;
            }
            msg::PAIR_REQUEST | msg::PAIR_PAKE | msg::PAIR_ACCEPT | msg::PAIR_REJECT => {
                return self.pairing_message(connection, &envelope)
            }
            msg::UNPAIR => {
                let mut state = self.state.lock().unwrap();
                let removed = state
                    .connections
                    .get(id)
                    .is_some_and(|c| c.serial == connection.serial)
                    && self.remove_record(&mut state, id);
                drop(state);
                if removed {
                    self.record_removed(id);
                }
                self.events.changed();
                return;
            }
            _ => {}
        }
        // Everything else needs a paired phone on its current connection.
        let paired = {
            let state = self.state.lock().unwrap();
            state.records.contains_key(id)
                && state
                    .connections
                    .get(id)
                    .is_some_and(|c| c.serial == connection.serial)
        };
        if !paired {
            return;
        }
        // The authenticator syncs with paired phones and computers alike, when both list `totp-sync`.
        if envelope.kind == msg::TOTP_SYNC {
            let lists = connection
                .hello()
                .and_then(|h| h.caps)
                .is_some_and(|caps| caps.iter().any(|c| c == proto::CAP_TOTP_SYNC));
            if let (true, Some(sync)) = (lists, envelope.totp) {
                let out = self.totp.received(id, sync);
                self.totp_send(out);
            }
            return;
        }
        if self.is_computer_link(connection) {
            return self.computer_message(connection, envelope);
        }
        if envelope.kind.starts_with("file.") {
            return self.transfers.handle(connection, &envelope);
        }
        match envelope.kind.as_str() {
            msg::INFO => {
                if let Some(info) = envelope.info {
                    self.state
                        .lock()
                        .unwrap()
                        .infos
                        .insert(id.to_string(), info);
                    self.events.changed();
                }
            }
            msg::CLIPBOARD => {
                let error = match envelope.text.as_deref() {
                    Some(text)
                        if !text.is_empty()
                            && text.encode_utf16().count() <= proto::MAX_CLIPBOARD_CHARS =>
                    {
                        (!self.events.clipboard(text, id))
                            .then(|| "The clipboard couldn't be set".to_string())
                    }
                    _ => Some("Invalid clipboard text".to_string()),
                };
                let mut ack = Envelope::new(msg::CLIPBOARD_ACK);
                ack.key = envelope.key;
                ack.error = error;
                connection.post(&ack);
            }
            msg::FEATURES => {
                let list = envelope.features.unwrap_or_default();
                let mut state = self.state.lock().unwrap();
                // What the phone stopped sharing goes from here too.
                if !list.iter().any(|f| f == "sms") {
                    state.sms.remove(id);
                    state.sms_fresh.remove(id);
                }
                if !list.iter().any(|f| f == "contacts") {
                    state.contacts.remove(id);
                    state.incoming_contacts.remove(id);
                }
                if !list.iter().any(|f| f == "gallery") {
                    state.galleries.remove(id);
                    state.gallery_asked.remove(id);
                }
                if !list.iter().any(|f| f == "files") {
                    state.folders.remove(id);
                    state.folder_fresh.remove(id);
                }
                if !list.iter().any(|f| f == "calls") {
                    state.last_calls.remove(id);
                }
                if !list.iter().any(|f| f == "screentime") {
                    state.usage.remove(id);
                    state.usage_asked.remove(id);
                }
                state.features.insert(id.to_string(), list);
                drop(state);
                // Today's screen time at once, from a phone that shares it.
                self.request_screen_time(id, false);
                self.events.changed();
            }
            msg::SMS_MESSAGES if self.shares(id, "sms") => self.sms_page(
                id,
                envelope.sms.unwrap_or_default(),
                envelope.more == Some(true),
            ),
            msg::SMS_NEW if self.shares(id, "sms") => {
                self.sms_new(id, envelope.sms.unwrap_or_default())
            }
            msg::SMS_RESULT => {
                if let Some(result) = envelope.sms_result {
                    self.sms_result(id, result);
                }
            }
            msg::GALLERY => self.gallery_page(id, envelope),
            msg::COMMAND_RUN => {
                self.run_command(connection, envelope.command_id.unwrap_or_default())
            }
            msg::TERMINAL_OPEN
            | msg::TERMINAL_INPUT
            | msg::TERMINAL_RESIZE
            | msg::TERMINAL_CLOSE => {
                let (Some(message), Some(terminals)) = (envelope.terminal, self.terminals.get())
                else {
                    return;
                };
                let allowed = self.terminal_phones.lock().unwrap().contains(id);
                terminals.handle(connection, &envelope.kind, message, allowed);
            }
            msg::INPUT if self.control_on.load(Ordering::SeqCst) => {
                if let Some(event) = envelope.input {
                    self.events.input(&event, id);
                }
            }
            msg::MEDIA if self.control_on.load(Ordering::SeqCst) => {
                if let Some(media) = envelope.media.as_deref().and_then(Media::parse) {
                    self.events.media(media, id);
                }
            }
            msg::AUDIO_LISTEN => self.sound_listen(connection),
            msg::AUDIO_STARTED => self.phone_sound_started(connection, &envelope),
            msg::AUDIO_FRAME => {
                if let (Some(pcm), Some((phone, queue))) =
                    (envelope.payload(), self.phone_sound.lock().unwrap().as_ref())
                {
                    if phone == id {
                        queue.push(&pcm);
                    }
                }
            }
            msg::AUDIO_STOPPED => {
                if self.phone_sound_from().as_deref() == Some(id) {
                    self.phone_sound_gone(id);
                }
            }
            msg::NOTCH_ACTION => {
                if let Some(action) = &envelope.notch_action {
                    if self.notch.apply(action) {
                        log::info!("NOTCH_ACTION {}", action.kind);
                        self.notch_changed();
                        self.events.notch_changed();
                    }
                }
            }
            msg::AUDIO_STOP => {
                if self.sound_listener().as_deref() == Some(id) {
                    self.stop_sound_out();
                }
            }
            msg::MACSCREEN_START => self.screen_start(connection, &envelope),
            msg::MACSCREEN_STOP => {
                if self.screen_viewer().as_deref() == Some(id) {
                    self.stop_screen_out(None);
                }
            }
            msg::MACSCREEN_SYNC => {
                let share = self.screen.lock().unwrap();
                if let Some(share) = share.as_ref().filter(|s| s.phone == id) {
                    share.sender.resync();
                }
            }
            msg::MACSCREEN_POINTER => self.screen_pointer(id, envelope.control.as_ref()),
            msg::SCREEN_STARTED | msg::SCREEN_FRAME | msg::SCREEN_STOPPED => {
                self.video_message(connection, VideoKind::Screen, envelope)
            }
            msg::CAMERA_STARTED | msg::CAMERA_FRAME | msg::CAMERA_STOPPED => {
                self.video_message(connection, VideoKind::Camera, envelope)
            }
            msg::FS_LISTING if self.shares(id, "files") => self.folder_page(id, envelope),
            msg::FS_RESULT if self.shares(id, "files") => self.file_changed(id, envelope),
            msg::CONTACTS if self.shares(id, "contacts") => self.contacts_page(
                id,
                envelope.contacts.unwrap_or_default(),
                envelope.more == Some(true),
            ),
            msg::NOTIFICATION_POSTED => {
                let Some(item) = envelope.notification else {
                    return;
                };
                if self.shares(id, "notifications") && item.silent != Some(true) {
                    self.events.notification(&item, id);
                }
            }
            msg::CALL => {
                if let Some(call) = envelope.call.filter(|_| self.shares(id, "calls")) {
                    self.state.lock().unwrap().last_calls.insert(id.to_string(), call.clone());
                    self.events.call(&call, id);
                    self.events.changed();
                }
            }
            msg::USAGE => {
                if let Some(report) = envelope.usage.filter(|_| self.shares(id, "screentime")) {
                    let at = chrono::Utc::now().timestamp_millis();
                    self.state.lock().unwrap().usage.insert(id.to_string(), (crate::phoneinfo::tidy(report), at));
                    self.events.changed();
                }
            }
            msg::RING => match envelope.ring.as_deref() {
                Some("start") => self.events.ring(true, id),
                Some("stop") => self.events.ring(false, id),
                Some("stopped") => {
                    self.state.lock().unwrap().ringing.remove(id);
                    self.events.changed();
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn hello(self: &Arc<Self>, connection: &Arc<Connection>, hello: Hello) {
        let id = connection.peer_id.clone();
        let mut state = self.state.lock().unwrap();
        // One hello per connection. A second one could claim to be a different kind of device.
        if connection.hello().is_some() {
            return;
        }
        let stored = state.records.get(&id).and_then(|r| r.platform.clone());
        if let Some(stored) = &stored {
            if proto::is_computer(stored) != proto::is_computer(&hello.platform) {
                log::warn!(
                    "HELLO_CLASS_CHANGED {} was {stored}, says {}",
                    net::short(&id),
                    hello.platform
                );
                connection.close();
                return;
            }
        }
        connection.set_hello(hello.clone());
        let platform = stored.clone().unwrap_or_else(|| hello.platform.clone());
        // Other computers only connect while that's turned on here, as with Other Macs on a Mac.
        if proto::is_computer(&platform) && !self.computers_on.load(Ordering::SeqCst) {
            connection.close();
            return;
        }
        // The newest connection from a phone replaces the old one, as on the Mac. That is how USB takes over from Wi-Fi.
        let replaced = state
            .connections
            .insert(id.clone(), connection.clone())
            .filter(|old| old.serial != connection.serial);
        if let Some(old) = &replaced {
            old.close();
        }
        let mut removed = false;
        if state.records.contains_key(&id) {
            if hello.paired {
                state.records.insert(
                    id.clone(),
                    Record {
                        name: hello.name.clone(),
                        model: hello.model.clone(),
                        platform: Some(platform.clone()),
                    },
                );
                self.save_records(&state);
            } else {
                // The phone forgot this computer, so this computer forgets it too.
                removed = self.remove_record(&mut state, &id);
            }
        }
        let paired = state.records.contains_key(&id);
        drop(state);
        if removed {
            self.record_removed(&id);
        }
        if replaced.is_some() {
            self.transfers.disconnected(&id);
        }
        // The side that dialed has sent its hello already.
        if connection.inbound {
            connection.post(&self.local_hello(paired));
        }
        if paired {
            connection.post(&self.info_message());
            if !proto::is_computer(&platform) {
                connection.post(&self.commands_message(&id));
                connection.post(&self.notch_message());
            }
            self.totp_ready(connection, &hello);
        }
        self.events.changed();
    }

    /// Forgets a device; true when it was paired. The caller then lets go of [state] and calls [Self::record_removed].
    #[must_use]
    fn remove_record(&self, state: &mut State, id: &str) -> bool {
        let removed = state.records.remove(id).is_some();
        if removed {
            self.save_records(state);
        }
        state.infos.remove(id);
        state.ringing.remove(id);
        state.features.remove(id);
        state.sms.remove(id);
        state.contacts.remove(id);
        state.galleries.remove(id);
        state.folders.remove(id);
        state.last_calls.remove(id);
        state.usage.remove(id);
        drop_phone_data(state, id);
        removed
    }

    /// Ends what an unpaired device had open here. Never with the state locked: the window reads the hub again as
    /// soon as it hears that something changed, on this same thread.
    fn record_removed(&self, id: &str) {
        self.command_phones.lock().unwrap().remove(id);
        self.terminal_phones.lock().unwrap().remove(id);
        if let Some(terminals) = self.terminals.get() {
            terminals.end(Some(id), None, None);
        }
        self.screen_gone(id);
        self.sound_gone(id);
        self.phone_sound_gone(id);
        self.events.remote_gone(id);
        self.totp.forget(id);
        self.events.unpaired(id);
    }

    // Pairing: the phone asks, this computer shows a code, and the phone sends proof that it was typed.

    fn pairing_message(self: &Arc<Self>, connection: &Arc<Connection>, envelope: &Envelope) {
        let id = connection.peer_id.clone();
        let Some(hello) = connection.hello() else {
            return;
        };
        let mut state = self.state.lock().unwrap();
        let now = crate::now_ms();
        let mut start_timeout = None;
        match envelope.kind.as_str() {
            msg::PAIR_REQUEST => {
                if state.records.contains_key(&id) {
                    return;
                }
                // An update notice for another device doesn't hold the single pairing slot.
                let current = state
                    .pairing
                    .clone()
                    .filter(|p| !p.outdated || p.phone_id == id);
                if current.as_ref().is_some_and(|p| p.phone_id != id) {
                    connection.post(&Envelope::new(msg::PAIR_REJECT));
                    return;
                }
                let ci = pake::channel(&id, &self.device_id);
                // Asked again while the code shows: the same code stays, and so do the wrong tries.
                if let Some(current) = current.as_ref().filter(|p| !p.outdated && !p.typing) {
                    let Some(nonce) = pake::request_nonce(envelope.pake.as_ref()) else {
                        return;
                    };
                    let code = current.code.clone();
                    match state.shower.renew(&code, nonce, &ci, now) {
                        Renewal::Send(message) => {
                            let mut reply = Envelope::new(msg::PAIR_PAKE);
                            reply.pake = Some(message);
                            connection.post(&reply);
                        }
                        Renewal::Ignore => {
                            log::warn!("PAIRING_REQUEST_IGNORED {}", net::short(&id))
                        }
                    }
                    return;
                }
                // Both computers asked at once: the smaller ID shows the code, the other types it.
                if current.as_ref().is_some_and(|p| p.typing)
                    && self.device_id.as_str() > id.as_str()
                {
                    return;
                }
                let wait = state.guard.wait_ms(&id, now);
                if wait > 0 {
                    if current.is_some() {
                        clear_pairing(&mut state);
                    }
                    let mut reject = Envelope::new(msg::PAIR_REJECT);
                    reject.error = Some(pairing::wait_message(wait));
                    connection.post(&reject);
                    drop(state);
                    return self.events.changed();
                }
                // Older apps only know the old code check, which a device in the middle could brute-force.
                let nonce = pake::request_nonce(envelope.pake.as_ref());
                let Some(nonce) = nonce.filter(|_| hello.protocol_version >= pairing::PAKE_SINCE)
                else {
                    let mut reject = Envelope::new(msg::PAIR_REJECT);
                    reject.error = Some(pairing_errors::UPDATE_REQUIRED.to_string());
                    connection.post(&reject);
                    if current.is_none() && state.pairing.is_none() {
                        set_pairing(
                            &mut state,
                            Some(PairingView {
                                phone_id: id.clone(),
                                phone_name: hello.name.clone(),
                                error: Some(pairing::update_message(&hello.name)),
                                outdated: true,
                                ..Default::default()
                            }),
                        );
                        start_timeout = Some(state.pairing_generation);
                    }
                    drop(state);
                    self.events.changed();
                    if let Some(generation) = start_timeout {
                        self.pairing_timeout(generation);
                    }
                    return;
                };
                let code = self.fixed_code.clone().unwrap_or_else(pairing::new_code);
                state.typer = None;
                state.pending_code = None;
                let message = state.shower.start(&code, nonce, &ci, now);
                set_pairing(
                    &mut state,
                    Some(PairingView {
                        phone_id: id.clone(),
                        phone_name: hello.name.clone(),
                        code,
                        ..Default::default()
                    }),
                );
                start_timeout = Some(state.pairing_generation);
                let mut reply = Envelope::new(msg::PAIR_PAKE);
                reply.pake = Some(message);
                connection.post(&reply);
                log::info!("PAIRING_CODE_SHOWN {}", hello.name);
            }
            msg::PAIR_PAKE => {
                let Some(prompt) = state
                    .pairing
                    .clone()
                    .filter(|p| p.phone_id == id && p.typing && !p.outdated)
                else {
                    return;
                };
                let Some(typer) = state.typer.as_mut() else {
                    return;
                };
                if !typer.received(envelope.pake.as_ref()) {
                    log::warn!("PAIRING_BAD_PAKE {}", net::short(&id));
                    self.reject_locked(&mut state, None);
                } else if let Some(code) = state.pending_code.take() {
                    // Only a code still waiting to go: one that was answered or taken back isn't sent.
                    if prompt.sent {
                        self.send_code(&mut state, connection, &code);
                    }
                }
            }
            msg::PAIR_ACCEPT => {
                let Some(prompt) = state.pairing.clone().filter(|p| p.phone_id == id) else {
                    return;
                };
                // Typed here: saved only once the other computer proves it derived the same key from our code.
                if prompt.typing {
                    if prompt.sent && state.pending_code.is_none() {
                        if state
                            .typer
                            .as_ref()
                            .is_some_and(|t| t.confirms(envelope.pake.as_ref()))
                        {
                            self.complete_pairing(&mut state, connection, &hello);
                        } else {
                            log::warn!("PAIRING_BAD_CONFIRM {}", net::short(&id));
                            self.reject_locked(&mut state, None);
                        }
                    }
                    drop(state);
                    return self.events.changed();
                }
                if prompt.outdated {
                    return;
                }
                // Only the old key: an older app, which can't pair any more. Not counted as a wrong code.
                let Some(pake_message) = envelope.pake.as_ref() else {
                    let mut reject = Envelope::new(msg::PAIR_REJECT);
                    reject.error = Some(pairing_errors::UPDATE_REQUIRED.to_string());
                    connection.post(&reject);
                    clear_pairing(&mut state);
                    drop(state);
                    return self.events.changed();
                };
                let Some(reply) = state.shower.shower.as_ref().map(|s| s.check(pake_message))
                else {
                    return;
                };
                if let Some(reply) = reply {
                    let mut accept = Envelope::new(msg::PAIR_ACCEPT);
                    accept.pake = Some(reply);
                    connection.post(&accept);
                    self.complete_pairing(&mut state, connection, &hello);
                } else if state.guard.wrong(&id, now) {
                    log::warn!("PAIRING_LOCKED {}", net::short(&id));
                    let mut reject = Envelope::new(msg::PAIR_REJECT);
                    reject.error = Some(pairing::wait_message(state.guard.wait_ms(&id, now)));
                    connection.post(&reject);
                    clear_pairing(&mut state);
                } else {
                    state.shower.wrong_code();
                    let mut updated = prompt.clone();
                    updated.attempts += 1;
                    updated.error =
                        Some(format!("A wrong code was typed on {}.", prompt.phone_name));
                    state.pairing = Some(updated);
                    let mut reject = Envelope::new(msg::PAIR_REJECT);
                    reject.error = Some(pairing_errors::WRONG_CODE.to_string());
                    connection.post(&reject);
                }
            }
            msg::PAIR_REJECT => {
                let Some(prompt) = state.pairing.clone().filter(|p| p.phone_id == id) else {
                    return;
                };
                let error = envelope.error.as_deref();
                if prompt.typing && error == Some(pairing_errors::WRONG_CODE) {
                    if let Some(typer) = state.typer.as_mut() {
                        typer.wrong_code();
                    }
                    state.pending_code = None;
                    state.pairing = Some(PairingView {
                        attempts: prompt.attempts + 1,
                        sent: false,
                        error: Some(format!(
                            "That code is wrong. Check it on {}.",
                            prompt.phone_name
                        )),
                        ..prompt
                    });
                } else if prompt.typing && error == Some(pairing_errors::UPDATE_REQUIRED) {
                    state.typer = None;
                    state.pending_code = None;
                    state.pairing = Some(PairingView {
                        sent: false,
                        outdated: true,
                        error: Some(pairing::update_message(&prompt.phone_name)),
                        ..prompt
                    });
                } else {
                    clear_pairing(&mut state);
                }
            }
            _ => return,
        }
        drop(state);
        self.events.changed();
        if let Some(generation) = start_timeout {
            self.pairing_timeout(generation);
        }
    }

    fn complete_pairing(&self, state: &mut State, connection: &Arc<Connection>, hello: &Hello) {
        let id = connection.peer_id.clone();
        state.records.insert(
            id.clone(),
            Record {
                name: hello.name.clone(),
                model: hello.model.clone(),
                platform: Some(hello.platform.clone()),
            },
        );
        self.save_records(state);
        state.guard.succeeded(&id);
        clear_pairing(state);
        connection.post(&self.info_message());
        if !proto::is_computer(&hello.platform) {
            connection.post(&self.commands_message(&id));
            connection.post(&self.notch_message());
        }
        self.totp_ready(connection, hello);
        log::info!("PAIRED {}", hello.name);
    }

    /// The CPace answer for a typed code, with a fresh secret each time.
    fn send_code(&self, state: &mut State, connection: &Arc<Connection>, code: &str) {
        let ci = pake::channel(&self.device_id, &connection.peer_id);
        match state.typer.as_mut().and_then(|t| t.answer(code, &ci)) {
            Some(answer) => {
                let mut accept = Envelope::new(msg::PAIR_ACCEPT);
                accept.pake = Some(answer);
                connection.post(&accept);
            }
            None => {
                log::warn!("PAIRING_BAD_PAKE {}", net::short(&connection.peer_id));
                self.reject_locked(state, None);
            }
        }
    }

    /// Asks another computer to pair. It shows a code, which is typed here with [submit_code].
    pub fn request_pairing(self: &Arc<Self>, id: &str) {
        let mut state = self.state.lock().unwrap();
        let Some(connection) = state.connections.get(id).cloned() else {
            return;
        };
        let Some(hello) = connection.hello() else {
            return;
        };
        if state.records.contains_key(id) || !proto::is_computer(&hello.platform) {
            return;
        }
        // An update notice isn't a pairing: it gives way.
        if state.pairing.as_ref().is_some_and(|p| !p.outdated) {
            return;
        }
        state.shower.clear();
        state.pending_code = None;
        if hello.protocol_version < pairing::PAKE_SINCE {
            // Its DyskLink only pairs the old way, which this one no longer accepts.
            state.typer = None;
            set_pairing(
                &mut state,
                Some(PairingView {
                    phone_id: id.to_string(),
                    phone_name: hello.name.clone(),
                    typing: true,
                    outdated: true,
                    error: Some(pairing::update_message(&hello.name)),
                    ..Default::default()
                }),
            );
        } else {
            let typer = pake::Typer::default();
            let mut request = Envelope::new(msg::PAIR_REQUEST);
            request.pake = Some(typer.request());
            connection.post(&request);
            state.typer = Some(typer);
            set_pairing(
                &mut state,
                Some(PairingView {
                    phone_id: id.to_string(),
                    phone_name: hello.name.clone(),
                    typing: true,
                    ..Default::default()
                }),
            );
        }
        let generation = state.pairing_generation;
        drop(state);
        self.events.changed();
        self.pairing_timeout(generation);
    }

    /// The code shown on the other computer. A code already on its way isn't sent again.
    pub fn submit_code(&self, typed: &str) {
        let mut state = self.state.lock().unwrap();
        let Some(prompt) = state
            .pairing
            .clone()
            .filter(|p| p.typing && !p.sent && !p.outdated)
        else {
            return;
        };
        let digits: String = typed.chars().filter(char::is_ascii_digit).collect();
        if digits.len() != 6 {
            return;
        }
        let Some(connection) = state.connections.get(&prompt.phone_id).cloned() else {
            return;
        };
        let Some(ready) = state.typer.as_ref().map(|t| t.ready()) else {
            return;
        };
        state.pairing = Some(PairingView {
            error: None,
            sent: true,
            ..prompt
        });
        // The other side's share hasn't come yet: the code goes as soon as it does.
        if ready {
            self.send_code(&mut state, &connection, &digits);
        } else {
            state.pending_code = Some(digits);
        }
        drop(state);
        self.events.changed();
    }

    /// Closes the code after a minute, unless it was answered or replaced meanwhile.
    fn pairing_timeout(self: &Arc<Self>, generation: u64) {
        let hub = self.clone();
        self.spawn(async move {
            tokio::time::sleep(Duration::from_millis(proto::PAIRING_TIMEOUT_MS)).await;
            let mut state = hub.state.lock().unwrap();
            if state.pairing_generation == generation && state.pairing.is_some() {
                hub.reject_locked(&mut state, None);
                drop(state);
                hub.events.changed();
            }
        });
    }

    fn reject_locked(&self, state: &mut State, error: Option<String>) {
        let Some(prompt) = state.pairing.clone() else {
            return;
        };
        if let Some(connection) = state.connections.get(&prompt.phone_id) {
            let mut reject = Envelope::new(msg::PAIR_REJECT);
            reject.error = error;
            connection.post(&reject);
        }
        clear_pairing(state);
    }

    // Actions from the window

    /// Closes the code without pairing.
    pub fn reject_pairing(&self) {
        let mut state = self.state.lock().unwrap();
        self.reject_locked(&mut state, None);
        drop(state);
        self.events.changed();
    }

    pub fn pairing(&self) -> Option<PairingView> {
        self.state.lock().unwrap().pairing.clone()
    }

    /// Paired phones first, then phones that are connected but not paired.
    pub fn phones(&self) -> Vec<PhoneView> {
        let state = self.state.lock().unwrap();
        let mut ids: Vec<&String> = state.records.keys().collect();
        for id in state.connections.keys() {
            if !state.records.contains_key(id) {
                ids.push(id);
            }
        }
        let mut list: Vec<PhoneView> = ids
            .into_iter()
            .map(|id| {
                let record = state.records.get(id);
                let connection = state.connections.get(id);
                let hello = connection.and_then(|c| c.hello());
                let platform = record
                    .and_then(|r| r.platform.clone())
                    .or_else(|| hello.as_ref().map(|h| h.platform.clone()))
                    .unwrap_or_else(|| "android".into());
                PhoneView {
                    id: id.clone(),
                    name: hello
                        .as_ref()
                        .map(|h| h.name.clone())
                        .or_else(|| record.map(|r| r.name.clone()))
                        .unwrap_or_else(|| "Phone".into()),
                    model: hello
                        .as_ref()
                        .map(|h| h.model.clone())
                        .or_else(|| record.map(|r| r.model.clone()))
                        .unwrap_or_default(),
                    paired: record.is_some(),
                    connected: hello.is_some(),
                    via_usb: hello.is_some()
                        && !proto::is_computer(&platform)
                        && connection.is_some_and(|c| c.inbound && c.loopback),
                    info: state.infos.get(id).cloned(),
                    ringing: state.ringing.contains(id),
                    caps: hello
                        .as_ref()
                        .and_then(|h| h.caps.clone())
                        .unwrap_or_default(),
                    features: state.features.get(id).cloned().unwrap_or_default(),
                    platform,
                }
            })
            .collect();
        list.sort_by(|a, b| {
            b.paired
                .cmp(&a.paired)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        list
    }

    fn paired_connections(&self) -> Vec<Arc<Connection>> {
        let state = self.state.lock().unwrap();
        state
            .connections
            .iter()
            .filter(|(id, _)| state.records.contains_key(*id))
            .map(|(_, c)| c.clone())
            .collect()
    }

    fn paired_connection(&self, id: &str) -> Option<Arc<Connection>> {
        let state = self.state.lock().unwrap();
        state
            .connections
            .get(id)
            .filter(|_| state.records.contains_key(id))
            .cloned()
    }

    /// Sends text copied here to every paired phone that's connected.
    pub fn send_clipboard(&self, text: &str) {
        if text.is_empty() || text.encode_utf16().count() > proto::MAX_CLIPBOARD_CHARS {
            return;
        }
        let mut envelope = Envelope::new(msg::CLIPBOARD);
        envelope.text = Some(text.to_string());
        for connection in self.paired_connections() {
            connection.post(&envelope);
        }
    }

    /// False when the phone isn't connected.
    pub fn send_file(&self, phone_id: &str, path: PathBuf) -> bool {
        let Some(connection) = self.paired_connection(phone_id) else {
            return false;
        };
        // Called from the window's threads too; the upload runs on the hub's runtime.
        let _inside = self.runtime.get().map(|r| r.enter());
        self.transfers.send_file(connection, path);
        true
    }

    /// The phone said it shares this, such as "notifications".
    fn shares(&self, phone_id: &str, feature: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .features
            .get(phone_id)
            .is_some_and(|list| list.iter().any(|f| f == feature))
    }

    pub fn ring(&self, phone_id: &str, on: bool) {
        {
            let mut state = self.state.lock().unwrap();
            if on {
                state.ringing.insert(phone_id.to_string());
            } else {
                state.ringing.remove(phone_id);
            }
        }
        if let Some(connection) = self.paired_connection(phone_id) {
            let mut envelope = Envelope::new(msg::RING);
            envelope.ring = Some(if on { "start" } else { "stop" }.to_string());
            connection.post(&envelope);
        }
        self.events.changed();
    }

    /// Tells a phone that rang this computer that the ringing stopped here.
    pub fn ring_stopped(&self, phone_id: &str) {
        if let Some(connection) = self.paired_connection(phone_id) {
            let mut envelope = Envelope::new(msg::RING);
            envelope.ring = Some("stopped".to_string());
            connection.post(&envelope);
        }
    }

    pub fn unpair(&self, phone_id: &str) {
        let mut state = self.state.lock().unwrap();
        if let Some(connection) = state.connections.get(phone_id) {
            connection.post(&Envelope::new(msg::UNPAIR));
        }
        let removed = self.remove_record(&mut state, phone_id);
        drop(state);
        if removed {
            self.record_removed(phone_id);
        }
        self.events.changed();
    }

    // SMS and contacts, read from phones that share them and list pc-sms or pc-contacts.

    /// Reads the phone's recent SMS. New ones arrive by themselves after that.
    pub fn load_sms(&self, phone_id: &str) {
        {
            let mut state = self.state.lock().unwrap();
            state.sms_fresh.insert(phone_id.to_string());
            state.sms.entry(phone_id.to_string()).or_default().loading = true;
        }
        if !self.post_to(phone_id, &Envelope::new(msg::SMS_LIST)) {
            let mut state = self.state.lock().unwrap();
            state.sms_fresh.remove(phone_id);
            state.sms.entry(phone_id.to_string()).or_default().loading = false;
        }
        self.events.changed();
    }

    /// Sends an SMS through the phone. Its ID, or None when the number or text can't go.
    pub fn send_sms(&self, phone_id: &str, address: &str, body: &str) -> Option<String> {
        let (to, text) = (address.trim(), body.trim());
        if to.is_empty()
            || to.chars().count() > MAX_SMS_ADDRESS
            || text.is_empty()
            || text.chars().count() > MAX_SMS_BODY
        {
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        {
            let mut state = self.state.lock().unwrap();
            let sms = state.sms.entry(phone_id.to_string()).or_default();
            let entry = SmsOutgoing {
                id: id.clone(),
                address: to.into(),
                body: text.into(),
                time: crate::now_ms(),
                ok: None,
                error: None,
            };
            sms.sent.insert(0, entry);
            sms.sent.truncate(MAX_SMS_SENT);
        }
        let mut envelope = Envelope::new(msg::SMS_SEND);
        envelope.sms_send = Some(SmsSend {
            id: id.clone(),
            address: to.into(),
            body: text.into(),
        });
        if !self.post_to(phone_id, &envelope) {
            self.sms_result(
                phone_id,
                SmsResult {
                    id: id.clone(),
                    ok: false,
                    error: Some(NOT_CONNECTED.into()),
                },
            );
        }
        self.events.changed();
        Some(id)
    }

    pub fn sms(&self, phone_id: &str) -> PhoneSms {
        self.state
            .lock()
            .unwrap()
            .sms
            .get(phone_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Reads the phone's contacts again. The list is replaced whole, so contacts deleted on the phone go here too.
    pub fn load_contacts(&self, phone_id: &str) {
        {
            let mut state = self.state.lock().unwrap();
            state.incoming_contacts.remove(phone_id);
            state
                .contacts
                .entry(phone_id.to_string())
                .or_default()
                .loading = true;
        }
        if !self.post_to(phone_id, &Envelope::new(msg::CONTACTS_LIST)) {
            self.state
                .lock()
                .unwrap()
                .contacts
                .entry(phone_id.to_string())
                .or_default()
                .loading = false;
        }
        self.events.changed();
    }

    pub fn contacts(&self, phone_id: &str) -> PhoneContacts {
        self.state
            .lock()
            .unwrap()
            .contacts
            .get(phone_id)
            .cloned()
            .unwrap_or_default()
    }

    // The phone's Overview.

    pub fn phone_overview(&self, phone_id: &str) -> PhoneOverview {
        let state = self.state.lock().unwrap();
        let last_call = state.last_calls.get(phone_id).cloned();
        let caller = last_call.as_ref().and_then(|c| c.number.as_deref()).and_then(|number| {
            let contacts = state.contacts.get(phone_id)?;
            let found = contacts.list.iter().find(|c| c.phones.iter().any(|p| crate::phonedata::same_number(p, number)));
            found.map(|c| c.name.clone())
        });
        PhoneOverview {
            connected: state.connections.contains_key(phone_id),
            features: state.features.get(phone_id).cloned().unwrap_or_default(),
            info: state.infos.get(phone_id).cloned(),
            last_call,
            caller,
            usage: state.usage.get(phone_id).cloned(),
        }
    }

    /// Asks a phone that shares screen time for today's, at most once a minute unless [force].
    pub fn request_screen_time(&self, phone_id: &str, force: bool) {
        if !self.shares(phone_id, "screentime") {
            return;
        }
        let Some(connection) = self.paired_connection(phone_id) else {
            return;
        };
        {
            let mut state = self.state.lock().unwrap();
            let recent = state.usage_asked.get(phone_id).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(60));
            if recent && !force {
                return;
            }
            state.usage_asked.insert(phone_id.to_string(), std::time::Instant::now());
        }
        connection.post(&Envelope::new(msg::USAGE_LIST));
    }

    /// Plays, pauses, or skips whatever plays on the phone.
    pub fn phone_media(&self, phone_id: &str, action: &str) {
        if !crate::phoneinfo::MEDIA_ACTIONS.contains(&action) {
            return;
        }
        if let Some(connection) = self.paired_connection(phone_id) {
            if !self.is_computer_link(&connection) {
                let mut envelope = Envelope::new(msg::MEDIA);
                envelope.media = Some(action.into());
                connection.post(&envelope);
            }
        }
    }

    // The phone's gallery and storage, from phones that share them and list pc-gallery or pc-files.

    /// The first page again with [fresh], or the next one. Originals asked for arrive as usual file transfers.
    pub fn load_gallery(&self, phone_id: &str, fresh: bool) {
        let offset = {
            let mut state = self.state.lock().unwrap();
            let now = state.galleries.entry(phone_id.to_string()).or_default();
            if !fresh && (now.loading || now.end) {
                return;
            }
            if fresh {
                *now = PhoneGallery::default();
            }
            now.loading = true;
            now.error = None;
            let offset = now.items.len() as i32;
            state.gallery_asked.insert(phone_id.to_string(), offset);
            offset
        };
        let mut envelope = Envelope::new(msg::GALLERY_LIST);
        envelope.offset = Some(offset);
        if !self.post_to(phone_id, &envelope) {
            let mut state = self.state.lock().unwrap();
            state.gallery_asked.remove(phone_id);
            let now = state.galleries.entry(phone_id.to_string()).or_default();
            now.loading = false;
            now.error = Some(NOT_CONNECTED.into());
        }
        self.events.changed();
    }

    /// Asks for the originals of items read so far; each one arrives in the downloads folder.
    pub fn download_gallery(&self, phone_id: &str, ids: &[i64]) -> usize {
        let wanted: Vec<i64> = {
            let state = self.state.lock().unwrap();
            let known: HashSet<i64> = state
                .galleries
                .get(phone_id)
                .map(|g| g.items.iter().map(|i| i.id).collect())
                .unwrap_or_default();
            let mut seen = HashSet::new();
            ids.iter()
                .copied()
                .filter(|id| known.contains(id) && seen.insert(*id))
                .take(MAX_DOWNLOADS)
                .collect()
        };
        for id in &wanted {
            let mut envelope = Envelope::new(msg::GALLERY_GET);
            envelope.gallery_id = Some(*id);
            if !self.post_to(phone_id, &envelope) {
                return 0;
            }
        }
        wanted.len()
    }

    pub fn gallery(&self, phone_id: &str) -> PhoneGallery {
        self.state
            .lock()
            .unwrap()
            .galleries
            .get(phone_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Opens a folder of the phone's storage, "" for the top. Hidden files show with [hidden]; None keeps the choice.
    pub fn open_phone_folder(&self, phone_id: &str, path: &str, hidden: Option<bool>) {
        let clean = path.trim_matches('/').to_string();
        let show_hidden = {
            let mut state = self.state.lock().unwrap();
            state
                .folder_fresh
                .insert(phone_id.to_string(), clean.clone());
            let now = state.folders.entry(phone_id.to_string()).or_default();
            let show_hidden = hidden.unwrap_or(now.show_hidden);
            if now.folder != clean {
                now.entries.clear();
            }
            now.folder = clean.clone();
            now.loading = true;
            now.show_hidden = show_hidden;
            now.error = None;
            show_hidden
        };
        let mut envelope = Envelope::new(msg::FS_LIST);
        envelope.path = Some(clean);
        envelope.hidden = Some(show_hidden);
        if !self.post_to(phone_id, &envelope) {
            let mut state = self.state.lock().unwrap();
            state.folder_fresh.remove(phone_id);
            let now = state.folders.entry(phone_id.to_string()).or_default();
            now.loading = false;
            now.error = Some(NOT_CONNECTED.into());
        }
        self.events.changed();
    }

    /// Asks the phone to rename a file or folder to [new_name]. It checks the name and answers with `fs.result`.
    pub fn rename_phone_file(&self, phone_id: &str, path: &str, new_name: &str) -> bool {
        if !self.shares(phone_id, "files-edit") {
            return false;
        }
        let mut envelope = Envelope::new(msg::FS_RENAME);
        envelope.path = Some(path.trim_matches('/').to_string());
        envelope.new_name = Some(new_name.trim().to_string());
        self.post_to(phone_id, &envelope)
    }

    /// Asks the phone to delete a file or an empty folder. The caller asks the user first: it can't be undone.
    pub fn delete_phone_file(&self, phone_id: &str, path: &str) -> bool {
        if !self.shares(phone_id, "files-edit") {
            return false;
        }
        let mut envelope = Envelope::new(msg::FS_DELETE);
        envelope.path = Some(path.trim_matches('/').to_string());
        self.post_to(phone_id, &envelope)
    }

    /// The answer to a rename or delete: list the folder again on success, show the phone's reason otherwise.
    fn file_changed(&self, id: &str, envelope: Envelope) {
        if envelope.ok == Some(true) {
            let folder = self.phone_folder(id).folder;
            self.open_phone_folder(id, &folder, None);
            return;
        }
        {
            let mut state = self.state.lock().unwrap();
            let now = state.folders.entry(id.to_string()).or_default();
            now.error = Some(
                envelope
                    .error
                    .unwrap_or_else(|| "The phone couldn't change that file".into()),
            );
        }
        self.events.changed();
    }

    /// Asks for files of the phone's storage, by path; each one arrives in the downloads folder.
    pub fn download_phone_files(&self, phone_id: &str, paths: &[String]) -> usize {
        let mut seen = HashSet::new();
        let wanted: Vec<String> = paths
            .iter()
            .map(|p| p.trim_matches('/').to_string())
            .filter(|p| !p.is_empty() && seen.insert(p.clone()))
            .take(MAX_DOWNLOADS)
            .collect();
        for path in &wanted {
            let mut envelope = Envelope::new(msg::FS_GET);
            envelope.path = Some(path.clone());
            if !self.post_to(phone_id, &envelope) {
                return 0;
            }
        }
        wanted.len()
    }

    pub fn phone_folder(&self, phone_id: &str) -> PhoneFolder {
        self.state
            .lock()
            .unwrap()
            .folders
            .get(phone_id)
            .cloned()
            .unwrap_or_default()
    }

    fn gallery_page(&self, id: &str, envelope: Envelope) {
        {
            let mut state = self.state.lock().unwrap();
            let asked = state.gallery_asked.get(id).copied();
            // An error with no page asked for, such as a photo that's gone: only the message changes.
            if asked.is_none() || envelope.offset != asked {
                if let (Some(error), Some(now)) = (envelope.error, state.galleries.get_mut(id)) {
                    now.error = Some(error);
                    drop(state);
                    self.events.changed();
                }
                return;
            }
            let more = envelope.more == Some(true);
            if !more {
                state.gallery_asked.remove(id);
            }
            let now = state.galleries.entry(id.to_string()).or_default();
            let mut seen: HashSet<i64> = now.items.iter().map(|i| i.id).collect();
            let items = envelope.gallery.unwrap_or_default();
            now.items.extend(
                items
                    .into_iter()
                    .take(MAX_GALLERY_PAGE)
                    .filter(|i| seen.insert(i.id)),
            );
            now.items.truncate(MAX_GALLERY_ITEMS);
            now.loading = more;
            now.error = envelope.error;
            now.end = envelope.gallery_end == Some(true) || now.items.len() >= MAX_GALLERY_ITEMS;
        }
        self.events.changed();
    }

    fn folder_page(&self, id: &str, envelope: Envelope) {
        {
            let mut state = self.state.lock().unwrap();
            let path = envelope
                .path
                .as_deref()
                .unwrap_or("")
                .trim_matches('/')
                .to_string();
            let open = state.folders.get(id).map(|f| f.folder.clone());
            // The first page after asking replaces the list; later pages add on.
            let first =
                open.as_deref() == Some(path.as_str()) && state.folder_fresh.get(id) == Some(&path);
            if first {
                state.folder_fresh.remove(id);
            }
            let Some(now) = state.folders.get_mut(id) else {
                return;
            };
            let entries = envelope.entries.unwrap_or_default();
            if path == now.folder {
                if first {
                    now.entries.clear();
                }
                let mut seen: HashSet<String> =
                    now.entries.iter().map(|e| e.name.clone()).collect();
                now.entries
                    .extend(entries.into_iter().filter(|e| seen.insert(e.name.clone())));
                now.entries.truncate(MAX_FOLDER_ENTRIES);
                now.loading = envelope.more == Some(true);
                now.error = envelope.error;
            } else if let Some(error) = envelope.error {
                // A download that failed: fs.get is answered with an empty listing for its path.
                now.error = Some(error);
            } else {
                return;
            }
        }
        self.events.changed();
    }

    // The phone's screen and camera, as JPEG frames, from phones that list pc-screen or pc-camera.

    /// Asks for the phone's screen or camera. The phone shows a notification; nothing is shared until it's allowed
    /// there. Asking again shows the notification again.
    pub fn request_video(&self, phone_id: &str, kind: VideoKind) {
        if self.paired_connection(phone_id).is_none() {
            return;
        }
        self.state
            .lock()
            .unwrap()
            .videos
            .insert((phone_id.to_string(), kind), PhoneVideo::asked(kind));
        self.post_to(phone_id, &Envelope::new(kind.request()));
        self.events.changed();
    }

    pub fn stop_video(&self, phone_id: &str, kind: VideoKind) {
        if self
            .state
            .lock()
            .unwrap()
            .videos
            .remove(&(phone_id.to_string(), kind))
            .is_none()
        {
            return;
        }
        self.post_to(phone_id, &Envelope::new(kind.stop()));
        self.events.changed();
    }

    pub fn video(&self, phone_id: &str, kind: VideoKind) -> Option<PhoneVideo> {
        self.state
            .lock()
            .unwrap()
            .videos
            .get(&(phone_id.to_string(), kind))
            .cloned()
    }

    /// `switch` (the other lens) or `torch`, for this PC's own camera stream.
    pub fn camera_control(&self, phone_id: &str, action: &str) {
        let live = self
            .video(phone_id, VideoKind::Camera)
            .is_some_and(|v| v.live);
        if live && (action == "switch" || action == "torch") {
            let mut envelope = Envelope::new(msg::CAMERA_CONTROL);
            envelope.text = Some(action.into());
            self.post_to(phone_id, &envelope);
        }
    }

    /// Whether [phone_id] takes several fingers at once from a PC (it lists `pc-gamekeys`), for game keys.
    pub fn serves_game_keys(&self, phone_id: &str) -> bool {
        self.paired_connection(phone_id)
            .and_then(|c| c.hello())
            .is_some_and(|h| {
                !proto::is_computer(&h.platform)
                    && h.caps
                        .unwrap_or_default()
                        .iter()
                        .any(|c| c == proto::CAP_GAMEKEYS)
            })
    }

    /// A touch, key, or text on the phone's screen while it shows here. The phone checks its own Control switch.
    pub fn control(&self, phone_id: &str, event: &ControlEvent) {
        let live = self
            .video(phone_id, VideoKind::Screen)
            .is_some_and(|v| v.live);
        let Some(clean) = clean_control(event).filter(|_| live) else {
            return;
        };
        // Several fingers only go to a phone that takes them from a PC.
        if matches!(clean.kind.as_str(), "tdown" | "tmove" | "tup")
            && !self.serves_game_keys(phone_id)
        {
            return;
        }
        let mut envelope = Envelope::new(msg::CONTROL);
        envelope.control = Some(clean);
        self.post_to(phone_id, &envelope);
    }

    /// Only what this PC asked for is taken. H.264, from a phone app that doesn't know PCs, is refused with a hint.
    fn video_message(&self, connection: &Connection, kind: VideoKind, envelope: Envelope) {
        let id = connection.peer_id.clone();
        let key = (id.clone(), kind);
        let jpeg = envelope.format.as_deref() == Some(proto::JPEG_FORMAT);
        let mut state = self.state.lock().unwrap();
        let Some(now) = state.videos.get_mut(&key) else {
            return;
        };
        match envelope.kind.as_str() {
            msg::SCREEN_STARTED | msg::CAMERA_STARTED => {
                if !jpeg {
                    *now = PhoneVideo {
                        waiting: false,
                        error: Some(UPDATE_PHONE.into()),
                        ..PhoneVideo::asked(kind)
                    };
                    drop(state);
                    connection.post(&Envelope::new(kind.stop()));
                    self.events.changed();
                    return;
                }
                now.waiting = now.frame.is_none();
                now.error = None;
                if let Some(size) = envelope.screen {
                    (now.width, now.height) = (size.width, size.height);
                }
                if let Some(rotation) = envelope.rotation {
                    now.rotation = rotation.rem_euclid(360);
                }
                if envelope.text.is_some() {
                    now.lens = envelope.text;
                }
                if let Some(camera) = envelope.camera_state {
                    now.torch = camera.torch.unwrap_or(now.torch);
                    now.has_flash = camera.flash.unwrap_or(now.has_flash);
                }
            }
            msg::SCREEN_FRAME | msg::CAMERA_FRAME => {
                let Some(picture) = envelope.payload().filter(|b| jpeg && looks_like_jpeg(b))
                else {
                    return;
                };
                let first = !now.live;
                now.waiting = false;
                now.live = true;
                now.frame = Some(Arc::new(picture));
                now.frames += 1;
                drop(state);
                if first {
                    self.events.changed();
                }
                self.events.video_frame(&id, kind);
                return;
            }
            _ => match envelope.error.filter(|e| !e.trim().is_empty()) {
                None => {
                    state.videos.remove(&key);
                }
                Some(error) => {
                    *now = PhoneVideo {
                        waiting: false,
                        error: Some(error),
                        ..PhoneVideo::asked(kind)
                    }
                }
            },
        }
        drop(state);
        self.events.changed();
    }

    /// A paired phone or computer that lists `totp-sync` is ready: the authenticator sends it its records.
    fn totp_ready(&self, connection: &Arc<Connection>, hello: &Hello) {
        let lists = hello
            .caps
            .as_ref()
            .is_some_and(|caps| caps.iter().any(|c| c == proto::CAP_TOTP_SYNC));
        if lists {
            // Posted straight to this connection: the caller may hold the state lock, which finding it would take.
            for (_, sync) in self
                .totp
                .peer_ready(&connection.peer_id, &hello.name, &hello.platform)
            {
                let mut envelope = Envelope::new(msg::TOTP_SYNC);
                envelope.totp = Some(sync);
                connection.post(&envelope);
            }
        }
    }

    /// Sends what the authenticator decided to the paired devices it names.
    pub fn totp_send(&self, out: crate::authenticator::Outgoing) {
        for (id, sync) in out {
            if let Some(connection) = self.paired_connection(&id) {
                let mut envelope = Envelope::new(msg::TOTP_SYNC);
                envelope.totp = Some(sync);
                connection.post(&envelope);
            }
        }
    }

    /// False when the phone isn't connected.
    fn post_to(&self, phone_id: &str, envelope: &Envelope) -> bool {
        match self
            .paired_connection(phone_id)
            .filter(|c| !self.is_computer_link(c))
        {
            Some(connection) => {
                connection.post(envelope);
                true
            }
            None => false,
        }
    }

    /// The first page after [load_sms] starts the list over; the pages after it (`more`) add on.
    fn sms_page(&self, id: &str, items: Vec<SmsItem>, more: bool) {
        {
            let mut state = self.state.lock().unwrap();
            let fresh = state.sms_fresh.remove(id);
            let now = state.sms.entry(id.to_string()).or_default();
            let base = if fresh {
                Vec::new()
            } else {
                std::mem::take(&mut now.messages)
            };
            now.messages = crate::phonedata::merge(&base, &items, MAX_SMS);
            now.loading = more;
            now.loaded = true;
        }
        self.events.changed();
    }

    fn sms_new(&self, id: &str, items: Vec<SmsItem>) {
        if items.is_empty() {
            return;
        }
        let incoming: Vec<SmsItem> = {
            let mut state = self.state.lock().unwrap();
            let now = state.sms.entry(id.to_string()).or_default();
            let known: HashSet<i64> = now.messages.iter().map(|m| m.id).collect();
            now.messages = crate::phonedata::merge(&now.messages, &items, MAX_SMS);
            items
                .into_iter()
                .filter(|m| !m.outgoing && !known.contains(&m.id))
                .collect()
        };
        if !incoming.is_empty() {
            self.events.sms(&incoming, id);
        }
        self.events.changed();
    }

    fn sms_result(&self, id: &str, result: SmsResult) {
        {
            let mut state = self.state.lock().unwrap();
            let Some(now) = state.sms.get_mut(id) else {
                return;
            };
            let Some(sent) = now.sent.iter_mut().find(|s| s.id == result.id) else {
                return;
            };
            sent.ok = Some(result.ok);
            sent.error = if result.ok {
                None
            } else {
                Some(
                    result
                        .error
                        .unwrap_or_else(|| "The phone couldn't send it".into()),
                )
            };
        }
        self.events.changed();
    }

    fn contacts_page(&self, id: &str, page: Vec<ContactItem>, more: bool) {
        {
            let mut state = self.state.lock().unwrap();
            let pages = state.incoming_contacts.entry(id.to_string()).or_default();
            if pages.len() + page.len() > MAX_CONTACTS {
                return;
            }
            pages.extend(page);
            if more {
                return;
            }
            let mut list = state.incoming_contacts.remove(id).unwrap_or_default();
            list.sort_by_cached_key(|c| c.name.to_lowercase());
            state.contacts.insert(
                id.to_string(),
                PhoneContacts {
                    list,
                    loading: false,
                    loaded: true,
                },
            );
        }
        self.events.changed();
    }

    /// Sends this computer's battery and the like to every paired phone again.
    pub fn info_changed(&self) {
        let info = self.info_message();
        for connection in self.paired_connections() {
            connection.post(&info);
        }
    }

    /// Hangs up on phones connected over USB, so they come back over Wi-Fi.
    pub fn close_usb_connections(&self) {
        let state = self.state.lock().unwrap();
        let all: Vec<_> = state
            .connections
            .values()
            .filter(|c| c.inbound && c.loopback && !is_computer(&state, c))
            .cloned()
            .collect();
        drop(state);
        all.iter().for_each(|c| c.close());
    }

    // Other computers: Macs and other PCs. Only the clipboard, files, and ringing, as between Macs.

    fn is_computer_link(&self, connection: &Connection) -> bool {
        is_computer(&self.state.lock().unwrap(), connection)
    }

    fn computer_message(self: &Arc<Self>, connection: &Arc<Connection>, envelope: Envelope) {
        let id = connection.peer_id.as_str();
        self.events.remote_heard(id, false);
        match envelope.kind.as_str() {
            msg::REMOTE_ENTER => {
                if self.paired_as_mac(id) && self.remote_allowed() {
                    self.events
                        .remote(msg::REMOTE_ENTER, envelope.remote.as_ref(), id);
                } else {
                    log::info!("REMOTE_ENTER refused");
                    connection.post(&Envelope::new(msg::REMOTE_EXIT));
                }
            }
            msg::REMOTE_INPUT => {
                if self.paired_as_mac(id) && self.remote_allowed() {
                    self.events
                        .remote(msg::REMOTE_INPUT, envelope.remote.as_ref(), id);
                }
            }
            msg::REMOTE_LEAVE => {
                if self.paired_as_mac(id) {
                    self.events
                        .remote(msg::REMOTE_LEAVE, envelope.remote.as_ref(), id);
                }
            }
            msg::INFO => {
                if let Some(info) = envelope.info {
                    self.state
                        .lock()
                        .unwrap()
                        .infos
                        .insert(id.to_string(), info);
                    self.events.changed();
                }
            }
            msg::CLIPBOARD => {
                if let Some(text) = envelope.text.as_deref().filter(|t| {
                    !t.is_empty() && t.encode_utf16().count() <= proto::MAX_CLIPBOARD_CHARS
                }) {
                    self.events.clipboard(text, id);
                }
            }
            msg::RING => match envelope.ring.as_deref() {
                Some("start") => self.events.ring(true, id),
                Some("stop") => self.events.ring(false, id),
                Some("stopped") => {
                    self.state.lock().unwrap().ringing.remove(id);
                    self.events.changed();
                }
                _ => {}
            },
            kind if kind.starts_with("file.") && !self.clipboard_file(connection, &envelope) => {
                self.transfers.handle(connection, &envelope);
            }
            // Anything else from a computer is dropped, so it can't run commands here.
            _ => {}
        }
    }

    /// Handles a picture for the clipboard. False for an ordinary file.
    fn clipboard_file(&self, connection: &Connection, envelope: &Envelope) -> bool {
        let Some(file) = &envelope.file else {
            return false;
        };
        let id = &connection.peer_id;
        let result = |ok: bool, error: Option<&str>| {
            let mut reply = Envelope::new(msg::FILE_RESULT);
            reply.file = Some(FileMessage {
                ok: Some(ok),
                error: error.map(str::to_string),
                ..FileMessage::id(&file.id)
            });
            connection.post(&reply);
        };
        let mut state = self.state.lock().unwrap();
        match envelope.kind.as_str() {
            msg::FILE_OFFER => {
                if file.kind.as_deref() != Some(CLIPBOARD_KIND) {
                    return false;
                }
                let Some(size) = file.size else { return true };
                if size < 0 || size as usize > MAX_CLIP_IMAGE_BYTES {
                    result(false, Some("The picture is too big"));
                    return true;
                }
                // An ID another computer is using stays theirs.
                if state
                    .clip_in
                    .get(&file.id)
                    .is_some_and(|c| c.peer_id != *id)
                {
                    return true;
                }
                // One picture at a time from each computer: a newer copy replaces the one still arriving.
                state.clip_in.retain(|_, c| c.peer_id != *id);
                let item = ClipImage {
                    peer_id: id.clone(),
                    size: size as usize,
                    bytes: Vec::new(),
                    digest: ring::digest::Context::new(&ring::digest::SHA256),
                };
                state.clip_in.insert(file.id.clone(), item);
            }
            msg::FILE_CHUNK => {
                let Some(item) = state.clip_in.get_mut(&file.id).filter(|c| c.peer_id == *id)
                else {
                    return false;
                };
                match envelope.payload() {
                    Some(bytes) if item.bytes.len() + bytes.len() <= item.size => {
                        item.digest.update(&bytes);
                        item.bytes.extend_from_slice(&bytes);
                    }
                    _ => {
                        state.clip_in.remove(&file.id);
                    }
                }
            }
            msg::FILE_DONE => {
                if !state
                    .clip_in
                    .get(&file.id)
                    .is_some_and(|c| c.peer_id == *id)
                {
                    return false;
                }
                let item = state.clip_in.remove(&file.id).expect("checked");
                drop(state);
                let hash = crate::hex(item.digest.finish().as_ref());
                let ok =
                    item.bytes.len() == item.size && Some(hash.as_str()) == file.sha256.as_deref();
                if ok {
                    log::info!("CLIPBOARD_IMAGE {} from {}", item.size, net::short(id));
                    self.events.clipboard_image(item.bytes, id);
                }
                result(ok, (!ok).then_some("The picture was damaged"));
            }
            msg::FILE_CANCEL => {
                if !state
                    .clip_in
                    .get(&file.id)
                    .is_some_and(|c| c.peer_id == *id)
                {
                    return false;
                }
                state.clip_in.remove(&file.id);
            }
            msg::FILE_RESULT => {
                if !state.clip_out.get(&file.id).is_some_and(|peer| peer == id) {
                    return false;
                }
                state.clip_out.remove(&file.id);
            }
            _ => return false,
        }
        true
    }

    /// Sends a copied picture (PNG) to every paired computer, where it lands on the clipboard.
    pub fn send_clipboard_image(self: &Arc<Self>, png: Vec<u8>) {
        if png.is_empty() || png.len() > MAX_CLIP_IMAGE_BYTES {
            return;
        }
        let targets: Vec<Arc<Connection>> = {
            let state = self.state.lock().unwrap();
            state
                .connections
                .iter()
                .filter(|(id, c)| state.records.contains_key(*id) && is_computer(&state, c))
                .map(|(_, c)| c.clone())
                .collect()
        };
        if targets.is_empty() {
            return;
        }
        let png = Arc::new(png);
        let hash = crate::sha256_hex(&png);
        for link in targets {
            let transfer = uuid::Uuid::new_v4().to_string();
            self.state
                .lock()
                .unwrap()
                .clip_out
                .insert(transfer.clone(), link.peer_id.clone());
            let (hub, png, hash) = (self.clone(), png.clone(), hash.clone());
            self.spawn(async move {
                if send_clip_image(&link, &transfer, &png, &hash).await {
                    log::info!(
                        "CLIPBOARD_IMAGE_SENT {} to {}",
                        png.len(),
                        net::short(&link.peer_id)
                    );
                } else {
                    // Forgotten when it can't be sent; otherwise the answer (or the disconnect) removes it.
                    hub.state.lock().unwrap().clip_out.remove(&transfer);
                }
            });
        }
    }

    /// A paired computer is connected now, so copied pictures have somewhere to go.
    pub fn has_paired_computer(&self) -> bool {
        let state = self.state.lock().unwrap();
        state
            .connections
            .iter()
            .any(|(id, c)| state.records.contains_key(id) && is_computer(&state, c))
    }

    pub fn computers_enabled(&self) -> bool {
        self.computers_on.load(Ordering::SeqCst)
    }

    /// Turns syncing with other computers on or off. Off closes their connections.
    pub fn set_computers_enabled(self: &Arc<Self>, on: bool) {
        self.computers_on.store(on, Ordering::SeqCst);
        let generation = self.dial_generation.fetch_add(1, Ordering::SeqCst) + 1;
        if on {
            let hub = self.clone();
            self.spawn(async move {
                while hub.dial_generation.load(Ordering::SeqCst) == generation {
                    hub.dial_computers();
                    tokio::time::sleep(COMPUTER_RETRY).await;
                }
            });
        } else {
            let state = self.state.lock().unwrap();
            let all: Vec<_> = state
                .connections
                .values()
                .filter(|c| is_computer(&state, c))
                .cloned()
                .collect();
            drop(state);
            all.iter().for_each(|c| c.close());
        }
        self.events.changed();
    }

    /// A computer announced on the network, with the `id` from its TXT record.
    pub fn computer_found(self: &Arc<Self>, id: &str, host: &str, port: u16) {
        if id == self.device_id || id.is_empty() {
            return;
        }
        self.state
            .lock()
            .unwrap()
            .addresses
            .insert(id.to_string(), (host.to_string(), port));
        if self.computers_enabled() {
            self.dial_computers();
        }
    }

    pub fn computer_lost(&self, id: &str) {
        self.state.lock().unwrap().addresses.remove(id);
    }

    /// Only the computer with the smaller ID dials, so two computers hold one connection between them.
    fn dial_computers(self: &Arc<Self>) {
        let due: Vec<(String, (String, u16))> = {
            let state = self.state.lock().unwrap();
            state
                .addresses
                .iter()
                .filter(|(id, _)| {
                    self.device_id.as_str() < id.as_str()
                        && !state.connections.contains_key(*id)
                        && !state.dialing.contains(*id)
                })
                .map(|(id, address)| (id.clone(), address.clone()))
                .collect()
        };
        for (id, (host, port)) in due {
            self.dial_computer(&host, port, Some(id));
        }
    }

    /// Connects to a computer at an address. With [expected], a different computer answering there is hung up on.
    pub fn dial_computer(self: &Arc<Self>, host: &str, port: u16, expected: Option<String>) {
        if !self.computers_enabled() {
            return;
        }
        let key = expected.clone().unwrap_or_else(|| format!("{host}:{port}"));
        if !self.state.lock().unwrap().dialing.insert(key.clone()) {
            return;
        }
        let (hub, host) = (self.clone(), host.to_string());
        self.spawn(async move {
            match net::connect(&hub.tls, &host, port).await {
                Ok((connection, reader)) => {
                    let id = connection.peer_id.clone();
                    let taken = hub.state.lock().unwrap().connections.contains_key(&id);
                    if expected.is_some_and(|e| e != id) || id == hub.device_id || taken {
                        connection.close();
                    } else {
                        connection.post(&hub.local_hello(hub.is_paired(&id)));
                        log::info!("Connected to computer {host}:{port}");
                        // Still "dialing" until this connection ends, so no second dial races its hello.
                        hub.serve(connection, reader).await;
                    }
                }
                Err(error) => log::info!("Can't reach computer {host}:{port}: {error:#}"),
            }
            hub.state.lock().unwrap().dialing.remove(&key);
        });
    }

    pub fn shutdown(&self) {
        let all: Vec<_> = self
            .state
            .lock()
            .unwrap()
            .connections
            .values()
            .cloned()
            .collect();
        all.iter().for_each(|c| c.close());
    }
}

fn set_pairing(state: &mut State, pairing: Option<PairingView>) {
    state.pairing = pairing;
    state.pairing_generation += 1;
}

/// The paired record decides; the hello only for a device that isn't paired.
fn is_computer(state: &State, connection: &Connection) -> bool {
    let platform = state
        .records
        .get(&connection.peer_id)
        .and_then(|r| r.platform.clone())
        .or_else(|| connection.hello().map(|h| h.platform));
    platform.is_some_and(|p| proto::is_computer(&p))
}

/// Offer, chunks, and done, straight into frames behind live messages.
async fn send_clip_image(link: &Connection, transfer: &str, png: &[u8], hash: &str) -> bool {
    let mut offer = Envelope::new(msg::FILE_OFFER);
    offer.file = Some(FileMessage {
        name: Some("Clipboard.png".into()),
        size: Some(png.len() as i64),
        kind: Some(CLIPBOARD_KIND.into()),
        ..FileMessage::id(transfer)
    });
    if !link.send(&offer).await {
        return false;
    }
    for piece in png.chunks(crate::transfers::CHUNK_BYTES) {
        let mut chunk = Envelope::new(msg::FILE_CHUNK);
        chunk.file = Some(FileMessage::id(transfer));
        chunk.raw = Some(piece.to_vec());
        if !link.send(&chunk).await {
            return false;
        }
    }
    let mut done = Envelope::new(msg::FILE_DONE);
    done.file = Some(FileMessage {
        sha256: Some(hash.to_string()),
        ..FileMessage::id(transfer)
    });
    link.send(&done).await
}

/// What was being read from [id] stops with its connection; what was read stays.
fn drop_phone_data(state: &mut State, id: &str) {
    state.sms_fresh.remove(id);
    state.usage_asked.remove(id);
    if let Some(sms) = state.sms.get_mut(id) {
        sms.loading = false;
    }
    state.incoming_contacts.remove(id);
    if let Some(contacts) = state.contacts.get_mut(id) {
        contacts.loading = false;
    }
    state.gallery_asked.remove(id);
    if let Some(gallery) = state.galleries.get_mut(id) {
        gallery.loading = false;
    }
    state.folder_fresh.remove(id);
    if let Some(folder) = state.folders.get_mut(id) {
        folder.loading = false;
    }
    // What showed ends with the connection.
    state.videos.retain(|(phone, _), _| phone != id);
}

fn clear_pairing(state: &mut State) {
    state.typer = None;
    state.pending_code = None;
    state.shower.clear();
    set_pairing(state, None);
}

/// This computer's battery, where it has one, and its system.
pub fn local_info(model: &str) -> DeviceInfo {
    let mut info = DeviceInfo {
        os_version: Some(model.to_string()),
        ..Default::default()
    };
    if let Some((percent, charging)) = battery() {
        info.battery_percent = Some(percent);
        info.is_charging = Some(charging);
    }
    info
}

#[cfg(target_os = "linux")]
pub(crate) fn battery() -> Option<(i32, bool)> {
    let entries = std::fs::read_dir("/sys/class/power_supply").ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = std::fs::read_to_string(path.join("type")).unwrap_or_default();
        if kind.trim() != "Battery" {
            continue;
        }
        let percent: i32 = std::fs::read_to_string(path.join("capacity"))
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let status = std::fs::read_to_string(path.join("status")).unwrap_or_default();
        return Some((
            percent.clamp(0, 100),
            matches!(status.trim(), "Charging" | "Full"),
        ));
    }
    None
}

#[cfg(windows)]
pub(crate) fn battery() -> Option<(i32, bool)> {
    #[repr(C)]
    #[derive(Default)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    }
    let mut status = SystemPowerStatus::default();
    // SAFETY: a plain struct the call fills in.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return None;
    }
    // 128: no system battery; 255: unknown.
    if status.battery_flag & 128 != 0 || status.battery_life_percent > 100 {
        return None;
    }
    Some((
        status.battery_life_percent as i32,
        status.ac_line_status == 1,
    ))
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn battery() -> Option<(i32, bool)> {
    None
}
