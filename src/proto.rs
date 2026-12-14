//! Messages of DyskLink protocol v1 (see `docs/PROTOCOL.md` in dysklink-mac). Receivers ignore unknown fields and
//! unknown message types, and missing optional fields are left out of the JSON, as the other apps do.

use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

/// 3: pairing by CPace on the typed code.
pub const VERSION: i32 = 3;
pub const PORT: u16 = 47821;
pub const SERVICE_TYPE: &str = "_phonelink._tcp.local.";
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const MAX_CLIPBOARD_CHARS: usize = 256 * 1024;
pub const PAIRING_TIMEOUT_MS: u64 = 60_000;
/// Platforms that act as a computer. Anything else is a phone.
pub const COMPUTERS: [&str; 3] = ["macos", "windows", "linux"];

/// Binary frames.
pub const CAP_BINARY: &str = "bin1";
/// The phone's SMS on this PC (`sms.list`, `sms.send`, and `sms.new` pushed to it).
pub const CAP_PC_SMS: &str = "pc-sms";
/// The phone's contacts on this PC (`contacts.list`).
pub const CAP_PC_CONTACTS: &str = "pc-contacts";
/// The phone's photos and videos on this PC (`gallery.list`, `gallery.get`).
pub const CAP_PC_GALLERY: &str = "pc-gallery";
/// The phone's storage on this PC, read-only (`fs.list`, `fs.get`).
pub const CAP_PC_FILES: &str = "pc-files";
/// The phone's screen on this PC as JPEG frames, with taps and keys (`screen.*`, `control`).
pub const CAP_PC_SCREEN: &str = "pc-screen";
/// The phone's camera on this PC as JPEG frames (`camera.*`).
pub const CAP_PC_CAMERA: &str = "pc-camera";
/// What `screen.started` and the frames say when they are JPEG pictures, the only kind a PC takes.
pub const JPEG_FORMAT: &str = "jpeg";
/// The phone's Stream Deck: Mac shortcuts in `input`, made this PC's own, and `media`.
pub const CAP_PC_DECK: &str = "pc-deck";
/// `input` shortcuts written `pc:` with Ctrl, Alt, Shift, and Win, pressed as they are.
pub const CAP_PC_KEYS: &str = "pc-keys";
/// The text and keys of the phone's Scan and Voice typing, as `input`.
pub const CAP_PC_TYPE: &str = "pc-type";
/// Commands saved on this PC, run from phones allowed to (`commands.list`, `command.run`, `command.result`).
pub const CAP_PC_COMMANDS: &str = "pc-commands";
/// Document scans (`file.offer` with `kind: "scan"`) kept in Documents/DyskLink/Scans.
pub const CAP_PC_SCAN: &str = "pc-scan";
/// A shell on this PC from phones allowed to (`terminal.*`).
pub const CAP_PC_TERMINAL: &str = "pc-terminal";
/// Several fingers at once on the phone (`tdown`, `tmove`, `tup`), for game keys; served with `pc-screen`.
pub const CAP_GAMEKEYS: &str = "pc-gamekeys";
/// This PC's own screen on a phone, answering `macscreen.start` with JPEG pictures.
pub const CAP_PC_SCREEN_OUT: &str = "pc-screen-out";
/// The phone as a second display of this PC; listed only while there is a way to add a monitor, so not in [CAPS].
pub const CAP_PC_DISPLAY: &str = "pc-display";
/// This PC's own sound on a phone, answering `audio.listen`.
pub const CAP_PC_SOUND_OUT: &str = "pc-sound-out";
/// A Mac's mouse and keyboard on this PC, as the target (`remote.*` from a Mac).
pub const CAP_PC_SHARED_INPUT: &str = "pc-shared-input";
/// This PC's own mouse and keyboard on a Mac. Listed only where it can capture input (Windows, X11), so not in [CAPS].
pub const CAP_PC_SHARED_INPUT_SOURCE: &str = "pc-shared-input-source";
/// The notch tools kept on this PC (Todo, water, Pomodoro, note): `notch.state` to phones, `notch.action` from them.
pub const CAP_PC_NOTCH: &str = "pc-notch";
/// Authenticator sync (`totp.sync`) with paired computers that list it too.
pub const CAP_TOTP_SYNC: &str = "totp-sync";
/// The `kind` of a file that is a document scan.
pub const SCAN_KIND: &str = "scan";
/// What this build lists. The other `pc-*` features come back as they are ported: the phone shows a feature for a PC
/// only when its hello lists the cap, and lists the same cap itself when it serves it.
pub const CAPS: [&str; 19] = [
    CAP_BINARY,
    CAP_PC_SMS,
    CAP_PC_CONTACTS,
    CAP_PC_GALLERY,
    CAP_PC_FILES,
    CAP_PC_SCREEN,
    CAP_PC_CAMERA,
    CAP_PC_DECK,
    CAP_PC_KEYS,
    CAP_PC_TYPE,
    CAP_PC_COMMANDS,
    CAP_PC_SCAN,
    CAP_PC_TERMINAL,
    CAP_GAMEKEYS,
    CAP_PC_SCREEN_OUT,
    CAP_PC_SOUND_OUT,
    CAP_PC_NOTCH,
    CAP_PC_SHARED_INPUT,
    CAP_TOTP_SYNC,
];

pub fn is_computer(platform: &str) -> bool {
    COMPUTERS.contains(&platform)
}

#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    pub name: String,
    pub platform: String,
    pub model: String,
    pub protocol_version: i32,
    pub paired: bool,
    pub app_version: Option<String>,
    pub caps: Option<Vec<String>>,
}

impl Hello {
    pub fn lists(&self, cap: &str) -> bool {
        self.caps
            .as_ref()
            .is_some_and(|caps| caps.iter().any(|c| c == cap))
    }
}

#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub battery_percent: Option<i32>,
    pub is_charging: Option<bool>,
    pub network: Option<String>,
    pub storage_free_bytes: Option<i64>,
    pub storage_total_bytes: Option<i64>,
    pub os_version: Option<String>,
    pub model: Option<String>,
    pub carrier: Option<String>,
    pub cell_type: Option<String>,
    pub signal_level: Option<i32>,
    pub wifi_level: Option<i32>,
    pub input_trusted: Option<bool>,
    pub remote_control: Option<bool>,
}

#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileMessage {
    pub id: String,
    pub name: Option<String>,
    pub size: Option<i64>,
    pub data: Option<String>,
    pub sha256: Option<String>,
    pub ok: Option<bool>,
    pub error: Option<String>,
    pub kind: Option<String>,
    pub folder: Option<String>,
    pub skipped: Option<bool>,
    pub reason: Option<String>,
}

impl FileMessage {
    pub fn id(id: impl Into<String>) -> Self {
        FileMessage {
            id: id.into(),
            ..Default::default()
        }
    }
}

#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationItem {
    pub key: String,
    pub app: String,
    pub title: Option<String>,
    pub text: Option<String>,
    pub time: i64,
    pub silent: Option<bool>,
    pub pkg: Option<String>,
}

/// A phone call: `state` is ringing, offhook, idle, or missed.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct CallEvent {
    pub state: String,
    pub number: Option<String>,
    pub time: i64,
}

/// One SMS on the phone. `id` and `threadId` are Android's.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SmsItem {
    pub id: i64,
    pub thread_id: i64,
    pub address: String,
    pub body: String,
    pub time: i64,
    pub outgoing: bool,
}

/// An SMS to send through the phone; `id` is this PC's, for the `sms.result`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SmsSend {
    pub id: String,
    pub address: String,
    pub body: String,
}

#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SmsResult {
    pub id: String,
    pub ok: bool,
    pub error: Option<String>,
}

/// One app in today's screen time on the phone. [icon] is a small base64 PNG.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct UsageApp {
    pub pkg: String,
    pub name: String,
    pub ms: i64,
    pub icon: Option<String>,
}

/// The phone's screen time since midnight.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    pub since: i64,
    pub total_ms: i64,
    pub apps: Vec<UsageApp>,
    pub unlocks: Option<i32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ContactItem {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub phones: Vec<String>,
}

/// A photo or video in the phone's gallery. [thumb] is a small JPEG in base64.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GalleryItem {
    pub id: i64,
    pub name: String,
    pub date: i64,
    pub size: i64,
    #[serde(default)]
    pub video: bool,
    pub duration_ms: Option<i64>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub thumb: Option<String>,
}

/// A file or folder of the phone's storage.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FsEntry {
    pub name: String,
    pub is_directory: bool,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub modified: i64,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct ScreenInfo {
    pub width: i32,
    pub height: i32,
}

/// One of this PC's displays, for the phone to pick on `macscreen.started`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct DisplayChoice {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub main: bool,
}

/// The phone camera's state on `camera.started`. A PC uses whether the lens has a flash and the torch is on.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CameraState {
    pub flash: Option<bool>,
    pub torch: Option<bool>,
}

/// A touch, key, or text on the phone's screen. `x` and `y` run from 0 to 1 across the screen.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ControlEvent {
    pub kind: String,
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub text: Option<String>,
    pub key: Option<String>,
}

/// Pairing version 3 (CPace): base64 `nonce` (16 bytes), `y` (a 32-byte X25519 point), and `confirm` (32 bytes).
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct PakeMessage {
    pub v: i32,
    pub nonce: Option<String>,
    pub y: Option<String>,
    pub confirm: Option<String>,
}

/// `terminal` in the `terminal.*` messages; `data` is base64 bytes.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TerminalMessage {
    pub id: String,
    pub data: Option<String>,
    pub cols: Option<i32>,
    pub rows: Option<i32>,
    pub error: Option<String>,
    pub exit_code: Option<i32>,
}

#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CommandItem {
    pub id: String,
    pub name: String,
}

/// One message. Fields this build doesn't use yet are left out, and the JSON parser ignores them.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    #[serde(rename = "type")]
    pub kind: String,
    pub hello: Option<Hello>,
    pub info: Option<DeviceInfo>,
    pub text: Option<String>,
    pub file: Option<FileMessage>,
    pub media: Option<String>,
    pub input: Option<crate::input::InputEvent>,
    pub commands: Option<Vec<CommandItem>>,
    pub command_id: Option<String>,
    pub command_result: Option<crate::commands::CommandResult>,
    pub terminal: Option<TerminalMessage>,
    pub features: Option<Vec<String>>,
    pub notification: Option<NotificationItem>,
    pub call: Option<CallEvent>,
    /// On `usage`: the phone's screen time today.
    pub usage: Option<UsageReport>,
    pub key: Option<String>,
    pub audio: Option<String>,
    pub video: Option<String>,
    pub key_frame: Option<bool>,
    /// `audio.started`: the sound's rate and channels.
    pub audio_rate: Option<i32>,
    pub audio_channels: Option<i32>,
    pub error: Option<String>,
    pub more: Option<bool>,
    pub ring: Option<String>,
    pub sms: Option<Vec<SmsItem>>,
    pub sms_send: Option<SmsSend>,
    pub sms_result: Option<SmsResult>,
    pub contacts: Option<Vec<ContactItem>>,
    pub offset: Option<i32>,
    pub gallery: Option<Vec<GalleryItem>>,
    pub gallery_end: Option<bool>,
    pub gallery_id: Option<i64>,
    pub path: Option<String>,
    /// On `fs.rename`: the new name, with no folder. On `fs.result` of a rename: the name it now has.
    pub new_name: Option<String>,
    /// On `fs.result`: whether the change was made.
    pub ok: Option<bool>,
    pub hidden: Option<bool>,
    pub entries: Option<Vec<FsEntry>>,
    pub screen: Option<ScreenInfo>,
    pub format: Option<String>,
    pub rotation: Option<i32>,
    pub camera_state: Option<CameraState>,
    pub control: Option<ControlEvent>,
    /// `macscreen.started` from a PC: the displays the phone can pick, and the one shown.
    pub displays: Option<Vec<DisplayChoice>>,
    pub display_id: Option<i64>,
    /// `notch.state`, and the change a phone asks for in `notch.action`.
    pub notch: Option<NotchState>,
    /// On `totp.sync`: the authenticator's records.
    pub totp: Option<crate::authenticator::SyncMsg>,
    pub notch_action: Option<NotchAction>,
    /// `remote.enter`, `remote.input`, and `remote.leave`.
    pub remote: Option<RemoteEvent>,
    pub pake: Option<PakeMessage>,
    /// Not part of the JSON: the raw payload of a binary frame (`file.data`, `audio`, or `video`), or of a message
    /// to send that way to a `bin1` peer.
    #[serde(skip)]
    pub raw: Option<Vec<u8>>,
}

impl Envelope {
    pub fn new(kind: &str) -> Self {
        Envelope {
            kind: kind.to_string(),
            ..Default::default()
        }
    }

    /// The media bytes of a frame message: [raw](Self::raw), or the base64 field decoded.
    pub fn payload(&self) -> Option<Vec<u8>> {
        if let Some(raw) = &self.raw {
            return Some(raw.clone());
        }
        let text = match self.kind.as_str() {
            msg::FILE_CHUNK => self.file.as_ref()?.data.as_deref(),
            msg::AUDIO_FRAME => self.audio.as_deref(),
            _ => self.video.as_deref(),
        }?;
        b64_decode(text)
    }
}

pub mod msg {
    pub const HELLO: &str = "hello";
    pub const PAIR_REQUEST: &str = "pair.request";
    pub const PAIR_PAKE: &str = "pair.pake";
    pub const PAIR_ACCEPT: &str = "pair.accept";
    pub const PAIR_REJECT: &str = "pair.reject";
    pub const UNPAIR: &str = "unpair";
    pub const INFO: &str = "info";
    pub const PING: &str = "ping";
    pub const PONG: &str = "pong";
    pub const CLIPBOARD: &str = "clipboard";
    pub const CLIPBOARD_ACK: &str = "clipboard.ack";
    pub const FEATURES: &str = "features";
    pub const FILE_OFFER: &str = "file.offer";
    pub const FILE_CHUNK: &str = "file.chunk";
    pub const FILE_DONE: &str = "file.done";
    pub const FILE_CANCEL: &str = "file.cancel";
    pub const FILE_RESULT: &str = "file.result";
    pub const RING: &str = "ring";
    pub const CALL: &str = "call";
    pub const USAGE_LIST: &str = "usage.list";
    pub const USAGE: &str = "usage";
    pub const COMMANDS_LIST: &str = "commands.list";
    pub const NOTIFICATION_POSTED: &str = "notification.posted";
    pub const NOTIFICATION_REMOVED: &str = "notification.removed";
    pub const AUDIO_FRAME: &str = "audio.frame";
    pub const AUDIO_LISTEN: &str = "audio.listen";
    pub const AUDIO_STARTED: &str = "audio.started";
    pub const AUDIO_STOP: &str = "audio.stop";
    pub const AUDIO_STOPPED: &str = "audio.stopped";
    pub const SCREEN_FRAME: &str = "screen.frame";
    pub const CAMERA_FRAME: &str = "camera.frame";
    pub const MACSCREEN_FRAME: &str = "macscreen.frame";
    pub const MACSCREEN_START: &str = "macscreen.start";
    pub const MACSCREEN_STARTED: &str = "macscreen.started";
    pub const MACSCREEN_SYNC: &str = "macscreen.sync";
    pub const MACSCREEN_POINTER: &str = "macscreen.pointer";
    pub const MACSCREEN_STOP: &str = "macscreen.stop";
    pub const MACSCREEN_STOPPED: &str = "macscreen.stopped";
    pub const NOTCH_STATE: &str = "notch.state";
    pub const NOTCH_ACTION: &str = "notch.action";
    pub const TOTP_SYNC: &str = "totp.sync";
    pub const TALK_FRAME: &str = "talk.frame";
    pub const REMOTE_EXIT: &str = "remote.exit";
    pub const REMOTE_ENTER: &str = "remote.enter";
    pub const REMOTE_INPUT: &str = "remote.input";
    pub const REMOTE_LEAVE: &str = "remote.leave";
    pub const SCREEN_REQUEST: &str = "screen.request";
    pub const SCREEN_STARTED: &str = "screen.started";
    pub const SCREEN_STOP: &str = "screen.stop";
    pub const SCREEN_STOPPED: &str = "screen.stopped";
    pub const CAMERA_REQUEST: &str = "camera.request";
    pub const CAMERA_STARTED: &str = "camera.started";
    pub const CAMERA_STOP: &str = "camera.stop";
    pub const CAMERA_STOPPED: &str = "camera.stopped";
    pub const CAMERA_CONTROL: &str = "camera.control";
    pub const CONTROL: &str = "control";
    pub const GALLERY_LIST: &str = "gallery.list";
    pub const GALLERY: &str = "gallery";
    pub const GALLERY_GET: &str = "gallery.get";
    pub const FS_LIST: &str = "fs.list";
    pub const FS_LISTING: &str = "fs.listing";
    pub const FS_GET: &str = "fs.get";
    /// Rename one file or folder (`path`, `newName`); needs the phone's "Change files" switch (`files-edit`).
    pub const FS_RENAME: &str = "fs.rename";
    /// Delete one file or an empty folder (`path`); needs `files-edit` too.
    pub const FS_DELETE: &str = "fs.delete";
    pub const FS_RESULT: &str = "fs.result";
    pub const SMS_LIST: &str = "sms.list";
    pub const SMS_MESSAGES: &str = "sms.messages";
    pub const SMS_NEW: &str = "sms.new";
    pub const SMS_SEND: &str = "sms.send";
    pub const SMS_RESULT: &str = "sms.result";
    pub const CONTACTS_LIST: &str = "contacts.list";
    pub const CONTACTS: &str = "contacts";
    pub const INPUT: &str = "input";
    pub const COMMAND_RUN: &str = "command.run";
    pub const COMMAND_RESULT: &str = "command.result";
    pub const TERMINAL_OPEN: &str = "terminal.open";
    pub const TERMINAL_OPENED: &str = "terminal.opened";
    pub const TERMINAL_INPUT: &str = "terminal.input";
    pub const TERMINAL_OUTPUT: &str = "terminal.output";
    pub const TERMINAL_RESIZE: &str = "terminal.resize";
    pub const TERMINAL_CLOSE: &str = "terminal.close";
    pub const TERMINAL_CLOSED: &str = "terminal.closed";
    pub const MEDIA: &str = "media";
}

pub mod pairing_errors {
    /// The typed code was wrong; the other side can try again.
    pub const WRONG_CODE: &str = "wrong-code";
    /// Sent to a device that can only pair the old way (version 1 or 2).
    pub const UPDATE_REQUIRED: &str = "update-required";
}

pub fn b64_encode(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn b64_decode(text: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

/// The message as JSON, or None (with a log line) when it's bigger than one frame: the other side would drop the
/// connection over it.
pub fn encode_json(envelope: &Envelope) -> Option<Vec<u8>> {
    let json = serde_json::to_vec(&as_json(envelope)).ok()?;
    if json.len() > MAX_FRAME_BYTES {
        log::warn!(
            "FRAME_TOO_BIG {} {} bytes, not sent",
            envelope.kind,
            json.len()
        );
        return None;
    }
    Some(json)
}

/// The JSON form of a message whose payload is in `raw`: the payload as the usual base64 field.
pub fn as_json(envelope: &Envelope) -> std::borrow::Cow<'_, Envelope> {
    let Some(raw) = &envelope.raw else {
        return std::borrow::Cow::Borrowed(envelope);
    };
    let text = b64_encode(raw);
    let mut copy = envelope.clone();
    copy.raw = None;
    match envelope.kind.as_str() {
        msg::FILE_CHUNK => copy.file.get_or_insert_with(FileMessage::default).data = Some(text),
        msg::AUDIO_FRAME | msg::TALK_FRAME => copy.audio = Some(text),
        _ => copy.video = Some(text),
    }
    std::borrow::Cow::Owned(copy)
}

pub fn decode_json(bytes: &[u8]) -> Option<Envelope> {
    serde_json::from_slice(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pake_travels_in_the_envelope() {
        let mut envelope = Envelope::new(msg::PAIR_PAKE);
        envelope.pake = Some(PakeMessage {
            v: 1,
            nonce: Some("bm9uY2U=".into()),
            y: Some("eQ==".into()),
            confirm: None,
        });
        assert_eq!(
            String::from_utf8(encode_json(&envelope).unwrap()).unwrap(),
            r#"{"type":"pair.pake","pake":{"v":1,"nonce":"bm9uY2U=","y":"eQ=="}}"#
        );
        let parsed = decode_json(
            br#"{"type":"pair.accept","pake":{"v":1,"y":"eQ==","confirm":"Yw==","later":true}}"#,
        )
        .unwrap();
        assert_eq!(parsed.pake.unwrap().confirm.as_deref(), Some("Yw=="));
    }

    #[test]
    fn file_changes_match_the_phone() {
        let mut rename = Envelope::new(msg::FS_RENAME);
        rename.path = Some("DCIM/a.jpg".into());
        rename.new_name = Some("b.jpg".into());
        assert_eq!(
            String::from_utf8(encode_json(&rename).unwrap()).unwrap(),
            r#"{"type":"fs.rename","path":"DCIM/a.jpg","newName":"b.jpg"}"#
        );
        let done = decode_json(br#"{"type":"fs.result","path":"a.txt","newName":"b.txt","ok":true}"#).unwrap();
        assert_eq!((done.ok, done.new_name.as_deref()), (Some(true), Some("b.txt")));
        let refused =
            decode_json(br#"{"type":"fs.result","path":"a","ok":false,"error":"The folder isn't empty"}"#).unwrap();
        assert_eq!(refused.error.as_deref(), Some("The folder isn't empty"));
    }

    #[test]
    fn hello_matches_the_other_apps() {
        let hello = Hello {
            name: "PC".into(),
            platform: "linux".into(),
            model: "Ubuntu".into(),
            protocol_version: 3,
            paired: false,
            app_version: Some("2.0.0".into()),
            caps: Some(vec!["bin1".into()]),
        };
        let mut envelope = Envelope::new(msg::HELLO);
        envelope.hello = Some(hello);
        assert_eq!(
            String::from_utf8(encode_json(&envelope).unwrap()).unwrap(),
            r#"{"type":"hello","hello":{"name":"PC","platform":"linux","model":"Ubuntu","protocolVersion":3,"paired":false,"appVersion":"2.0.0","caps":["bin1"]}}"#
        );
    }

    #[test]
    fn unknown_types_and_fields_are_ignored() {
        let parsed =
            decode_json(br#"{"type":"something.new","whatever":{"a":1},"text":"hi"}"#).unwrap();
        assert_eq!(parsed.kind, "something.new");
        assert_eq!(parsed.text.as_deref(), Some("hi"));
        assert!(decode_json(b"not json").is_none());
    }
}

/// The notch tools as a phone shows them (`notch.state`).
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NotchState {
    pub todos: Vec<NotchTask>,
    pub water: NotchWater,
    pub focus: NotchFocus,
    /// The quick note, and when it last changed in milliseconds since 1970.
    pub note: Option<String>,
    pub note_time: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NotchTask {
    pub id: String,
    pub title: String,
    pub done: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NotchWater {
    pub total_ml: i32,
    pub goal_ml: i32,
    pub glass_ml: i32,
}

impl Default for NotchWater {
    fn default() -> Self {
        NotchWater {
            total_ml: 0,
            goal_ml: 2000,
            glass_ml: 250,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NotchFocus {
    /// `focus`, `shortBreak`, or `longBreak`.
    pub phase: String,
    pub session: i32,
    pub sessions: i32,
    pub running: bool,
    /// Time left when it was sent; the phone counts down from when it arrives.
    pub remaining_ms: i64,
    pub length_ms: i64,
}

impl Default for NotchFocus {
    fn default() -> Self {
        NotchFocus {
            phase: "focus".into(),
            session: 1,
            sessions: 4,
            running: false,
            remaining_ms: 0,
            length_ms: 0,
        }
    }
}

/// A change a phone asks for: `todo.add` (text), `todo.toggle`, `todo.delete`, `todo.rename` (id, text),
/// `water.drink`, `water.undo`, `focus.toggle`, `focus.reset`, `note.set` (text).
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NotchAction {
    pub kind: String,
    pub id: Option<String>,
    pub text: Option<String>,
}

/// One step of a Mac's mouse and keyboard on another computer (`remote.*`).
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteEvent {
    /// `move`, `down`, `up`, `scroll`, `key`, `flags`, or on `remote.enter`/`remote.leave` the crossing itself.
    pub kind: String,
    pub dx: Option<f64>,
    pub dy: Option<f64>,
    /// 0 left, 1 right, 2 and up for other buttons.
    pub button: Option<i32>,
    /// A Mac virtual key code.
    pub key_code: Option<i32>,
    pub key_down: Option<bool>,
    /// CGEventFlags.
    pub flags: Option<i64>,
    /// `left`, `right`, `top`, or `bottom`.
    pub edge: Option<String>,
    /// How far along that edge, 0 at the top or left to 1.
    pub at: Option<f64>,
}

impl RemoteEvent {
    pub fn new(kind: &str) -> RemoteEvent {
        RemoteEvent {
            kind: kind.into(),
            ..Default::default()
        }
    }
}
