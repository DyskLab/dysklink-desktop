//! Game keys on the phone's screen (`pc-gamekeys`), as on the Mac (mac/Sources/PhoneLinkMac/Tools/GameKeys.swift) and
//! version 1: keyboard keys and the mouse become fingers on the phone (`control` with `tdown`, `tmove`, `tup`, see
//! PROTOCOL.md, Game keys). The layout is the Mac's data model, with the Mac's virtual key codes, so a profile made on
//! a Mac works here and back. Everything here runs on the window's thread; time is passed in, in milliseconds.

use crate::proto::ControlEvent;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

/// Mac key codes (US positions) for the keys the window tells apart, and what they're called.
pub mod codes {
    pub const SHIFT: i32 = 56;
    pub const CONTROL: i32 = 59;
    pub const OPTION: i32 = 58;
    pub const ESCAPE: i32 = 53;
    /// ` starts and stops aiming with the mouse, as on the Mac.
    pub const LOOK: i32 = 50;

    /// Characters on the US layout, shifted ones on their key.
    const CHARS: &[(char, char, i32)] = &[
        ('a', 'A', 0),
        ('s', 'S', 1),
        ('d', 'D', 2),
        ('f', 'F', 3),
        ('h', 'H', 4),
        ('g', 'G', 5),
        ('z', 'Z', 6),
        ('x', 'X', 7),
        ('c', 'C', 8),
        ('v', 'V', 9),
        ('b', 'B', 11),
        ('q', 'Q', 12),
        ('w', 'W', 13),
        ('e', 'E', 14),
        ('r', 'R', 15),
        ('y', 'Y', 16),
        ('t', 'T', 17),
        ('1', '!', 18),
        ('2', '@', 19),
        ('3', '#', 20),
        ('4', '$', 21),
        ('6', '^', 22),
        ('5', '%', 23),
        ('=', '+', 24),
        ('9', '(', 25),
        ('7', '&', 26),
        ('-', '_', 27),
        ('8', '*', 28),
        ('0', ')', 29),
        (']', '}', 30),
        ('o', 'O', 31),
        ('u', 'U', 32),
        ('[', '{', 33),
        ('i', 'I', 34),
        ('p', 'P', 35),
        ('l', 'L', 37),
        ('j', 'J', 38),
        ('\'', '"', 39),
        ('k', 'K', 40),
        (';', ':', 41),
        ('\\', '|', 42),
        (',', '<', 43),
        ('/', '?', 44),
        ('n', 'N', 45),
        ('m', 'M', 46),
        ('.', '>', 47),
        ('`', '~', 50),
    ];

    /// Slint's codes for keys without text, and the F keys.
    const SPECIAL: &[(char, i32)] = &[
        ('\u{8}', 51),
        ('\t', 48),
        ('\u{19}', 48),
        ('\n', 36),
        ('\r', 36),
        ('\u{1b}', 53),
        ('\u{7f}', 117),
        (' ', 49),
        ('\u{10}', 56),
        ('\u{11}', 59),
        ('\u{12}', 58),
        ('\u{13}', 61),
        ('\u{15}', 60),
        ('\u{16}', 62),
        ('\u{F700}', 126),
        ('\u{F701}', 125),
        ('\u{F702}', 123),
        ('\u{F703}', 124),
        ('\u{F704}', 122),
        ('\u{F705}', 120),
        ('\u{F706}', 99),
        ('\u{F707}', 118),
        ('\u{F708}', 96),
        ('\u{F709}', 97),
        ('\u{F70A}', 98),
        ('\u{F70B}', 100),
        ('\u{F70C}', 101),
        ('\u{F70D}', 109),
        ('\u{F70E}', 103),
        ('\u{F70F}', 111),
        ('\u{F727}', 114),
        ('\u{F729}', 115),
        ('\u{F72B}', 119),
        ('\u{F72C}', 116),
        ('\u{F72D}', 121),
    ];

    /// The Mac code for a key the window reports as [text] (Slint's key text), or None for one the Mac doesn't have.
    pub fn mac(text: &str) -> Option<i32> {
        let mut chars = text.chars();
        let c = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        if let Some((_, code)) = SPECIAL.iter().find(|(k, _)| *k == c) {
            return Some(*code);
        }
        CHARS
            .iter()
            .find(|(plain, shifted, _)| *plain == c || *shifted == c)
            .map(|(_, _, code)| *code)
    }

    const NAMES: &[(i32, &str)] = &[
        (49, "Space"),
        (48, "Tab"),
        (36, "Enter"),
        (76, "Enter"),
        (51, "Bksp"),
        (56, "Shift"),
        (60, "Shift"),
        (59, "Ctrl"),
        (62, "Ctrl"),
        (58, "Alt"),
        (61, "Alt"),
        (123, "←"),
        (124, "→"),
        (125, "↓"),
        (126, "↑"),
        (53, "Esc"),
        (117, "Del"),
        (114, "Ins"),
        (115, "Home"),
        (119, "End"),
        (116, "PgUp"),
        (121, "PgDn"),
        (122, "F1"),
        (120, "F2"),
        (99, "F3"),
        (118, "F4"),
        (96, "F5"),
        (97, "F6"),
        (98, "F7"),
        (100, "F8"),
        (101, "F9"),
        (109, "F10"),
        (103, "F11"),
        (111, "F12"),
        (82, "Num0"),
        (83, "Num1"),
        (84, "Num2"),
        (85, "Num3"),
        (86, "Num4"),
        (87, "Num5"),
        (88, "Num6"),
        (89, "Num7"),
        (91, "Num8"),
        (92, "Num9"),
    ];

    /// What a key is called on the picture and in the panel.
    pub fn label(code: i32) -> String {
        if let Some((_, name)) = NAMES.iter().find(|(c, _)| *c == code) {
            return name.to_string();
        }
        match CHARS.iter().find(|(_, _, c)| *c == code) {
            Some((plain, _, _)) => plain.to_uppercase().to_string(),
            None => "?".into(),
        }
    }
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Tap,
    Joystick,
    Look,
    Fire,
    Skill,
    Swipe,
}

/// What a tap key does while its key is held.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Tap,
    Toggle,
    AutoFire,
    Combo,
}

/// The four keys that push a joystick, in the order up, left, down, right.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum KeySet {
    Wasd,
    Arrows,
    Ijkl,
    Custom,
}

/// Walking: a held modifier switches the joystick between half and full reach.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Walk {
    Off,
    FullWithKey,
    HalfWithKey,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StepKind {
    Tap,
    Wait,
    Swipe,
}

/// The wire names, for reading.
fn wire<T: Serialize + Copy>(all: &[T], text: Option<&str>) -> Option<T> {
    let text = text?;
    all.iter().copied().find(|v| {
        serde_json::to_value(v)
            .ok()
            .and_then(|j| j.as_str().map(|s| s == text))
            .unwrap_or(false)
    })
}

/// One part of a combo.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub id: String,
    pub kind: StepKind,
    pub x: f64,
    pub y: f64,
    pub to_x: f64,
    pub to_y: f64,
    /// A wait's length, or a swipe's duration, in milliseconds.
    pub ms: f64,
}

impl Step {
    pub fn new(kind: StepKind) -> Step {
        Step {
            id: new_id(),
            kind,
            x: 0.0,
            y: 0.0,
            to_x: 0.0,
            to_y: 0.0,
            ms: 80.0,
        }
    }
}

/// A keyboard key mapped to a touch on the phone. Points are 0 to 1 on the phone screen.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GameKey {
    pub id: String,
    pub kind: Kind,
    /// The Mac key code (US position) for a tap, skill, or swipe key. A joystick uses its key set instead.
    pub key_code: i32,
    pub label: String,
    pub x: f64,
    pub y: f64,
    /// Joystick, look area, or skill aim reach, as a share of the phone's width.
    pub radius: f64,
    pub mode: Mode,
    /// Auto-fire taps per second.
    pub rate: f64,
    pub key_set: KeySet,
    pub custom_keys: Vec<i32>,
    pub custom_labels: Vec<String>,
    pub walk: Walk,
    /// The modifier that changes walking: Shift, Control, or Option/Alt (left key codes).
    pub walk_key: i32,
    pub to_x: f64,
    pub to_y: f64,
    /// A swipe's length in milliseconds.
    pub duration: f64,
    /// A skill pressed briefly casts at the button's middle, like a tap.
    pub quick_cast: bool,
    pub steps: Vec<Step>,
}

pub const WASD: [i32; 4] = [13, 0, 1, 2];
pub const ARROWS: [i32; 4] = [126, 123, 125, 124];
pub const IJKL: [i32; 4] = [34, 38, 40, 37];

/// As Swift writes a UUID.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string().to_uppercase()
}

impl GameKey {
    pub fn new(kind: Kind, x: f64, y: f64) -> GameKey {
        GameKey {
            id: new_id(),
            kind,
            key_code: 0,
            label: String::new(),
            x,
            y,
            radius: 0.08,
            mode: Mode::Tap,
            rate: 10.0,
            key_set: KeySet::Wasd,
            custom_keys: Vec::new(),
            custom_labels: Vec::new(),
            walk: Walk::Off,
            walk_key: codes::SHIFT,
            to_x: 0.0,
            to_y: 0.0,
            duration: 120.0,
            quick_cast: false,
            steps: Vec::new(),
        }
    }

    /// Keys that hold a finger of their own from the pool.
    pub fn uses_finger(&self) -> bool {
        matches!(
            self.kind,
            Kind::Tap | Kind::Joystick | Kind::Skill | Kind::Swipe
        )
    }

    /// Keys bound to one keyboard key.
    pub fn is_action(&self) -> bool {
        matches!(self.kind, Kind::Tap | Kind::Skill | Kind::Swipe)
    }

    pub fn direction_keys(&self) -> Vec<i32> {
        match self.key_set {
            KeySet::Wasd => WASD.to_vec(),
            KeySet::Arrows => ARROWS.to_vec(),
            KeySet::Ijkl => IJKL.to_vec(),
            KeySet::Custom if self.custom_keys.len() == 4 => self.custom_keys.clone(),
            KeySet::Custom => WASD.to_vec(),
        }
    }

    pub fn direction_labels(&self) -> Vec<String> {
        let fixed = |l: [&str; 4]| l.iter().map(|s| s.to_string()).collect();
        match self.key_set {
            KeySet::Wasd => fixed(["W", "A", "S", "D"]),
            KeySet::Arrows => fixed(["↑", "←", "↓", "→"]),
            KeySet::Ijkl => fixed(["I", "J", "K", "L"]),
            KeySet::Custom if self.custom_labels.len() == 4 => self.custom_labels.clone(),
            KeySet::Custom => fixed(["W", "A", "S", "D"]),
        }
    }
}

/// A named layout, so each game keeps its own keys.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct GameProfile {
    pub name: String,
    pub keys: Vec<GameKey>,
}

/// The Mac's JSON for game profiles: what Swift's encoder writes for `GameProfile` and `[GameProfile]`, and what its
/// decoder reads. Missing newer fields get the Mac's defaults, as on the Mac.
pub mod json {
    use super::*;

    pub fn encode_profile(profile: &GameProfile) -> String {
        serde_json::to_string_pretty(profile).unwrap_or_default()
    }

    pub fn encode_profiles(profiles: &[GameProfile]) -> String {
        serde_json::to_string_pretty(profiles).unwrap_or_default()
    }

    /// One profile, or the Mac's whole list. Empty when it isn't a game profile at all.
    pub fn decode(text: &str) -> Vec<GameProfile> {
        match serde_json::from_str::<Value>(text) {
            Ok(Value::Array(items)) => items.iter().filter_map(profile).collect(),
            Ok(item @ Value::Object(_)) => profile(&item).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    pub fn profiles_value(value: &Value) -> Vec<GameProfile> {
        value
            .as_array()
            .map(|items| items.iter().filter_map(profile).collect())
            .unwrap_or_default()
    }

    fn text<'a>(item: &'a Value, name: &str) -> Option<&'a str> {
        item.get(name)?.as_str()
    }

    fn number(item: &Value, name: &str) -> Option<f64> {
        item.get(name)?.as_f64().filter(|v| v.is_finite())
    }

    /// A key code is a UInt16 on the Mac.
    fn code(value: &Value) -> Option<i32> {
        value
            .as_i64()
            .filter(|c| (0..=0xFFFF).contains(c))
            .map(|c| c as i32)
    }

    fn unit(value: f64) -> f64 {
        value.clamp(0.0, 1.0)
    }

    fn short(text: &str, max: usize) -> String {
        text.chars().take(max).collect()
    }

    fn profile(item: &Value) -> Option<GameProfile> {
        let name = text(item, "name")?;
        let keys = item.get("keys")?.as_array()?;
        Some(GameProfile {
            name: short(name, 40),
            keys: keys.iter().filter_map(key).collect(),
        })
    }

    /// One key, or None for one the Mac couldn't read either (no kind, x, or y).
    pub fn key(item: &Value) -> Option<GameKey> {
        let kind = wire(
            &[
                Kind::Tap,
                Kind::Joystick,
                Kind::Look,
                Kind::Fire,
                Kind::Skill,
                Kind::Swipe,
            ],
            text(item, "kind"),
        )?;
        let x = number(item, "x")?;
        let y = number(item, "y")?;
        let steps = item
            .get("steps")
            .and_then(Value::as_array)
            .map(|steps| {
                steps
                    .iter()
                    .filter_map(|step| {
                        let kind = wire(
                            &[StepKind::Tap, StepKind::Wait, StepKind::Swipe],
                            text(step, "kind"),
                        )?;
                        Some(Step {
                            id: text(step, "id").map(str::to_string).unwrap_or_else(new_id),
                            kind,
                            x: unit(number(step, "x").unwrap_or(0.0)),
                            y: unit(number(step, "y").unwrap_or(0.0)),
                            to_x: unit(number(step, "toX").unwrap_or(0.0)),
                            to_y: unit(number(step, "toY").unwrap_or(0.0)),
                            ms: number(step, "ms").unwrap_or(80.0).clamp(0.0, 10_000.0),
                        })
                    })
                    .take(200)
                    .collect()
            })
            .unwrap_or_default();
        let list = |name: &str| {
            item.get(name)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        Some(GameKey {
            id: text(item, "id").map(str::to_string).unwrap_or_else(new_id),
            kind,
            key_code: item.get("keyCode").and_then(code).unwrap_or(0),
            label: short(text(item, "label").unwrap_or(""), 16),
            x: unit(x),
            y: unit(y),
            radius: number(item, "radius").unwrap_or(0.08).clamp(0.01, 0.5),
            mode: wire(
                &[Mode::Tap, Mode::Toggle, Mode::AutoFire, Mode::Combo],
                text(item, "mode"),
            )
            .unwrap_or(Mode::Tap),
            rate: number(item, "rate").unwrap_or(10.0).clamp(1.0, 20.0),
            key_set: wire(
                &[KeySet::Wasd, KeySet::Arrows, KeySet::Ijkl, KeySet::Custom],
                text(item, "keySet"),
            )
            .unwrap_or(KeySet::Wasd),
            custom_keys: list("customKeys").iter().filter_map(code).collect(),
            custom_labels: list("customLabels")
                .iter()
                .filter_map(|l| l.as_str().map(|s| short(s, 16)))
                .collect(),
            walk: wire(
                &[Walk::Off, Walk::FullWithKey, Walk::HalfWithKey],
                text(item, "walk"),
            )
            .unwrap_or(Walk::Off),
            walk_key: item.get("walkKey").and_then(code).unwrap_or(codes::SHIFT),
            to_x: unit(number(item, "toX").unwrap_or(0.0)),
            to_y: unit(number(item, "toY").unwrap_or(0.0)),
            duration: number(item, "duration")
                .unwrap_or(120.0)
                .clamp(1.0, 10_000.0),
            quick_cast: item
                .get("quickCast")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            steps,
        })
    }
}

/// A point on the phone, 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub fn new(x: f64, y: f64) -> Point {
        Point { x, y }
    }
}

/// One event of a gesture, at a time from its start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scheduled {
    pub at: f64,
    pub kind: &'static str,
    pub x: f64,
    pub y: f64,
}

struct Run {
    finger: u8,
    start: f64,
    timeline: Vec<Scheduled>,
    next: usize,
}

struct Repeat {
    finger: u8,
    x: f64,
    y: f64,
    period: f64,
    next_at: f64,
    is_down: bool,
}

pub const FIRE_FINGER: u8 = 8;
pub const MOUSE_FINGER: u8 = 9;
/// Fingers 0 to 7 belong to keys.
pub const FINGER_POOL: usize = 8;
/// How long a tap in a combo stays down.
pub const TAP_MS: f64 = 40.0;
/// Swipes move about once a frame.
pub const STEP_MS: f64 = 16.0;
/// A new finger's first move comes at least this long after its tdown, on a later tick.
pub const SETTLE_MS: f64 = 20.0;
/// A skill let go sooner than this, with quick cast on, taps the button's middle.
pub const QUICK_CAST_MS: f64 = 200.0;
/// The mouse this far from the screen's middle, as a share of the phone's width, aims a skill at full reach.
pub const AIM_REACH: f64 = 0.25;

/// Right Shift, Control, and Option count as the left ones.
pub fn normalized(code: i32) -> i32 {
    match code {
        60 => 56,
        62 => 59,
        61 => 58,
        other => other,
    }
}

/// Where a joystick's finger goes for the held directions (up, left, down, right), or None when none is held.
/// Diagonals reach as far as straight moves; [scale] is 0.5 while walking.
pub fn stick_point(
    center: Point,
    radius: f64,
    aspect: f64,
    held: [bool; 4],
    scale: f64,
) -> Option<Point> {
    let [up, left, down, right] = held;
    let dx = f64::from(right as u8) - f64::from(left as u8);
    let dy = f64::from(down as u8) - f64::from(up as u8);
    let length = (dx * dx + dy * dy).sqrt();
    (length > 0.0).then(|| {
        Point::new(
            center.x + dx / length * radius * scale,
            center.y + dy / length * radius * scale * aspect,
        )
    })
}

/// The skill finger for a mouse point: its direction and distance from the screen's middle, kept within reach.
pub fn aim_point(button: Point, radius: f64, mouse: Point, aspect: f64) -> Point {
    // Measured in phone widths, so up and sideways count the same.
    let dx = mouse.x - 0.5;
    let dy = (mouse.y - 0.5) / aspect;
    let (mut ox, mut oy) = (dx / AIM_REACH * radius, dy / AIM_REACH * radius);
    let length = (ox * ox + oy * oy).sqrt();
    if length > radius && length > 0.0 {
        ox *= radius / length;
        oy *= radius / length;
    }
    Point::new(button.x + ox, button.y + oy * aspect)
}

/// A finger from [a] to [b] over [duration_ms], moving about every 16 ms.
pub fn swipe_timeline(a: Point, b: Point, duration_ms: f64) -> Vec<Scheduled> {
    let duration = duration_ms.max(1.0);
    let count = ((duration / STEP_MS).ceil() as usize).max(1);
    let mut out = vec![Scheduled {
        at: 0.0,
        kind: "tdown",
        x: a.x,
        y: a.y,
    }];
    for index in 1..=count {
        let t = index as f64 / count as f64;
        out.push(Scheduled {
            at: duration * t,
            kind: "tmove",
            x: a.x + (b.x - a.x) * t,
            y: a.y + (b.y - a.y) * t,
        });
    }
    out.push(Scheduled {
        at: duration,
        kind: "tup",
        x: b.x,
        y: b.y,
    });
    out
}

/// A combo's steps in order on one finger. With no steps it taps the key's own spot.
pub fn combo_timeline(key: &GameKey) -> Vec<Scheduled> {
    let own = [Step {
        x: key.x,
        y: key.y,
        ..Step::new(StepKind::Tap)
    }];
    let steps: &[Step] = if key.steps.is_empty() {
        &own
    } else {
        &key.steps
    };
    let mut out = Vec::new();
    let mut t = 0.0;
    for step in steps {
        match step.kind {
            StepKind::Tap => {
                out.push(Scheduled {
                    at: t,
                    kind: "tdown",
                    x: step.x,
                    y: step.y,
                });
                out.push(Scheduled {
                    at: t + TAP_MS,
                    kind: "tup",
                    x: step.x,
                    y: step.y,
                });
                t += TAP_MS;
            }
            StepKind::Wait => t += step.ms.max(0.0),
            StepKind::Swipe => {
                let start = t;
                out.extend(
                    swipe_timeline(
                        Point::new(step.x, step.y),
                        Point::new(step.to_x, step.to_y),
                        step.ms,
                    )
                    .into_iter()
                    .map(|s| Scheduled {
                        at: start + s.at,
                        ..s
                    }),
                );
                t += step.ms.max(1.0);
            }
        }
    }
    out
}

fn event(kind: &str, finger: u8, x: f64, y: f64) -> ControlEvent {
    ControlEvent {
        kind: kind.into(),
        x: Some(x as f32),
        y: Some(y as f32),
        key: Some(finger.to_string()),
        text: None,
    }
}

/// Turns key presses into fingers on the phone, as the Mac's GameKeyEngine does. Fingers 0 to 7 are a pool: each
/// joystick, tap, skill, or swipe key owns one (joysticks first). 8 is the click spot while looking, and 9 is the
/// mouse, or the look finger while looking.
pub struct Engine {
    pub keys: Vec<GameKey>,
    pub aspect: f64,
    /// The finger each key owns.
    pub fingers: HashMap<String, u8>,
    pressed: HashSet<i32>,
    down: BTreeMap<u8, Point>,
    look_at: Option<Point>,
    mouse: Option<Point>,
    firing: bool,
    runs: HashMap<String, Run>,
    repeats: HashMap<String, Repeat>,
    aims: HashMap<String, f64>,
    stick_for: HashMap<i32, String>,
    action_for: HashMap<i32, String>,
    walk_keys: HashSet<i32>,
    clock: f64,
    settle_until: HashMap<u8, f64>,
    owed: BTreeMap<u8, Point>,
}

impl Engine {
    pub fn new(keys: Vec<GameKey>, aspect: f64) -> Engine {
        let users: Vec<&GameKey> = keys.iter().filter(|k| k.uses_finger()).collect();
        let ordered: Vec<&GameKey> = users
            .iter()
            .filter(|k| k.kind == Kind::Joystick)
            .chain(users.iter().filter(|k| k.kind != Kind::Joystick))
            .copied()
            .collect();
        let fingers: HashMap<String, u8> = ordered
            .iter()
            .take(FINGER_POOL)
            .enumerate()
            .map(|(i, k)| (k.id.clone(), i as u8))
            .collect();
        let mut stick_for = HashMap::new();
        let mut action_for = HashMap::new();
        let mut walk_keys = HashSet::new();
        // The first key to claim a code gets it; joysticks come first.
        for key in &ordered {
            if !fingers.contains_key(&key.id) || key.kind != Kind::Joystick {
                continue;
            }
            for code in key.direction_keys() {
                stick_for.entry(code).or_insert_with(|| key.id.clone());
            }
            if key.walk != Walk::Off {
                walk_keys.insert(normalized(key.walk_key));
            }
        }
        for key in &ordered {
            if !fingers.contains_key(&key.id) || !key.is_action() {
                continue;
            }
            let code = normalized(key.key_code);
            if !stick_for.contains_key(&code) && !action_for.contains_key(&code) {
                action_for.insert(code, key.id.clone());
            }
        }
        Engine {
            keys,
            aspect,
            fingers,
            pressed: HashSet::new(),
            down: BTreeMap::new(),
            look_at: None,
            mouse: None,
            firing: false,
            runs: HashMap::new(),
            repeats: HashMap::new(),
            aims: HashMap::new(),
            stick_for,
            action_for,
            walk_keys,
            clock: 0.0,
            settle_until: HashMap::new(),
            owed: BTreeMap::new(),
        }
    }

    /// Every finger that is down on the phone, and where.
    pub fn down(&self) -> &BTreeMap<u8, Point> {
        &self.down
    }

    fn key(&self, id: &str) -> Option<GameKey> {
        self.keys.iter().find(|k| k.id == id).cloned()
    }

    fn look_area(&self) -> Option<&GameKey> {
        self.keys.iter().find(|k| k.kind == Kind::Look)
    }

    fn fire_spot(&self) -> Option<&GameKey> {
        self.keys.iter().find(|k| k.kind == Kind::Fire)
    }

    /// True while a swipe, combo, auto-fire, or a waiting first move needs [tick].
    pub fn needs_tick(&self) -> bool {
        !self.runs.is_empty() || !self.repeats.is_empty() || !self.owed.is_empty()
    }

    pub fn is_aiming(&self) -> bool {
        !self.aims.is_empty()
    }

    pub fn handles(&self, code: i32) -> bool {
        let c = normalized(code);
        self.stick_for.contains_key(&c)
            || self.action_for.contains_key(&c)
            || self.walk_keys.contains(&c)
    }

    /// One finger event. A new finger's tdown goes alone: its first move waits [SETTLE_MS] for a later tick, since
    /// the phone folds a finger's first stroke to its last point when the move comes in the same batch.
    fn emit(&mut self, kind: &str, finger: u8, x: f64, y: f64) -> Vec<ControlEvent> {
        let (x, y) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        match kind {
            "tdown" => {
                self.settle_until.insert(finger, self.clock + SETTLE_MS);
                self.owed.remove(&finger);
                self.down.insert(finger, Point::new(x, y));
                vec![event(kind, finger, x, y)]
            }
            "tmove" => {
                if let Some(until) = self.settle_until.get(&finger) {
                    if self.clock < *until && self.down.contains_key(&finger) {
                        self.owed.insert(finger, Point::new(x, y));
                        return Vec::new();
                    }
                }
                self.settle_until.remove(&finger);
                self.owed.remove(&finger);
                self.down.insert(finger, Point::new(x, y));
                vec![event(kind, finger, x, y)]
            }
            _ => {
                self.settle_until.remove(&finger);
                self.down.remove(&finger);
                // A move still waiting goes first, and the finger lifts where it went.
                match self.owed.remove(&finger) {
                    Some(at) => vec![
                        event("tmove", finger, at.x, at.y),
                        event(kind, finger, at.x, at.y),
                    ],
                    None => vec![event(kind, finger, x, y)],
                }
            }
        }
    }

    fn send_owed(&mut self) -> Vec<ControlEvent> {
        let mut events = Vec::new();
        let fingers: Vec<u8> = self.owed.keys().copied().collect();
        for finger in fingers {
            if self.clock < self.settle_until.get(&finger).copied().unwrap_or(0.0) {
                continue;
            }
            if let Some(at) = self.owed.get(&finger).copied() {
                events.extend(self.emit("tmove", finger, at.x, at.y));
            }
        }
        events
    }

    pub fn key_down(&mut self, raw: i32, now: f64) -> Vec<ControlEvent> {
        self.clock = now;
        let code = normalized(raw);
        if !self.handles(code) || self.pressed.contains(&code) {
            return Vec::new();
        }
        self.pressed.insert(code);
        let mut events = Vec::new();
        if self.walk_keys.contains(&code) {
            events.extend(self.update_sticks());
        }
        if let Some(stick) = self.stick_for.get(&code).cloned() {
            events.extend(self.update_stick(&stick));
        } else if let Some(action) = self.action_for.get(&code).and_then(|id| self.key(id)) {
            events.extend(self.press(&action, now));
        }
        events
    }

    pub fn key_up(&mut self, raw: i32, now: f64) -> Vec<ControlEvent> {
        self.clock = now;
        let code = normalized(raw);
        if !self.pressed.remove(&code) {
            return Vec::new();
        }
        let mut events = Vec::new();
        if self.walk_keys.contains(&code) {
            events.extend(self.update_sticks());
        }
        if let Some(stick) = self.stick_for.get(&code).cloned() {
            events.extend(self.update_stick(&stick));
        } else if let Some(action) = self.action_for.get(&code).and_then(|id| self.key(id)) {
            events.extend(self.release(&action, now));
        }
        events
    }

    fn press(&mut self, key: &GameKey, now: f64) -> Vec<ControlEvent> {
        let Some(&finger) = self.fingers.get(&key.id) else {
            return Vec::new();
        };
        match key.kind {
            Kind::Tap => match key.mode {
                Mode::Tap => self.emit("tdown", finger, key.x, key.y),
                Mode::Toggle => {
                    let kind = if self.down.contains_key(&finger) {
                        "tup"
                    } else {
                        "tdown"
                    };
                    self.emit(kind, finger, key.x, key.y)
                }
                Mode::AutoFire => {
                    let period = 1000.0 / key.rate.clamp(1.0, 20.0);
                    self.repeats.insert(
                        key.id.clone(),
                        Repeat {
                            finger,
                            x: key.x,
                            y: key.y,
                            period,
                            next_at: now + period / 2.0,
                            is_down: true,
                        },
                    );
                    self.emit("tdown", finger, key.x, key.y)
                }
                Mode::Combo => self.start(&key.id, finger, combo_timeline(key), now),
            },
            Kind::Swipe => {
                let timeline = swipe_timeline(
                    Point::new(key.x, key.y),
                    Point::new(key.to_x, key.to_y),
                    key.duration,
                );
                self.start(&key.id, finger, timeline, now)
            }
            Kind::Skill => {
                self.aims.insert(key.id.clone(), now);
                let mut events = self.emit("tdown", finger, key.x, key.y);
                // The move to the aim waits for a later tick, so the finger first lands on the button.
                if let Some(mouse) = self.mouse {
                    let at = aim_point(Point::new(key.x, key.y), key.radius, mouse, self.aspect);
                    events.extend(self.emit("tmove", finger, at.x, at.y));
                }
                events
            }
            _ => Vec::new(),
        }
    }

    fn release(&mut self, key: &GameKey, now: f64) -> Vec<ControlEvent> {
        let Some(&finger) = self.fingers.get(&key.id) else {
            return Vec::new();
        };
        match key.kind {
            Kind::Tap => match key.mode {
                Mode::Tap | Mode::AutoFire => {
                    self.repeats.remove(&key.id);
                    match self.down.get(&finger).copied() {
                        Some(at) => self.emit("tup", finger, at.x, at.y),
                        None => Vec::new(),
                    }
                }
                // A toggle waits for the next press; a combo plays to its end.
                Mode::Toggle | Mode::Combo => Vec::new(),
            },
            Kind::Skill => {
                let Some(start) = self.aims.remove(&key.id) else {
                    return Vec::new();
                };
                let Some(at) = self.down.get(&finger).copied() else {
                    return Vec::new();
                };
                if key.quick_cast && now - start < QUICK_CAST_MS {
                    let mut events = self.emit("tmove", finger, key.x, key.y);
                    events.extend(self.emit("tup", finger, key.x, key.y));
                    events
                } else {
                    self.emit("tup", finger, at.x, at.y)
                }
            }
            _ => Vec::new(),
        }
    }

    fn start(
        &mut self,
        id: &str,
        finger: u8,
        timeline: Vec<Scheduled>,
        now: f64,
    ) -> Vec<ControlEvent> {
        // A gesture still playing is not started again.
        if self.runs.contains_key(id) || self.down.contains_key(&finger) || timeline.is_empty() {
            return Vec::new();
        }
        self.runs.insert(
            id.to_string(),
            Run {
                finger,
                start: now,
                timeline,
                next: 0,
            },
        );
        self.advance(id, now)
    }

    fn advance(&mut self, id: &str, now: f64) -> Vec<ControlEvent> {
        let mut events = Vec::new();
        loop {
            let Some(run) = self.runs.get_mut(id) else {
                return events;
            };
            if run.next >= run.timeline.len() {
                self.runs.remove(id);
                return events;
            }
            let step = run.timeline[run.next];
            if run.start + step.at > now {
                return events;
            }
            run.next += 1;
            let finger = run.finger;
            events.extend(self.emit(step.kind, finger, step.x, step.y));
        }
    }

    /// Plays whatever swipes, combos, and auto-fire are due by [now].
    pub fn tick(&mut self, now: f64) -> Vec<ControlEvent> {
        self.clock = now;
        let mut events = self.send_owed();
        let ids: Vec<String> = self.keys.iter().map(|k| k.id.clone()).collect();
        for id in &ids {
            if self.runs.contains_key(id) {
                events.extend(self.advance(id, now));
            }
        }
        for id in &ids {
            let Some(item) = self.repeats.get_mut(id) else {
                continue;
            };
            if now < item.next_at {
                continue;
            }
            let (kind, finger, x, y) = (
                if item.is_down { "tup" } else { "tdown" },
                item.finger,
                item.x,
                item.y,
            );
            item.is_down = !item.is_down;
            item.next_at += item.period / 2.0;
            // After a stall the rhythm starts again instead of catching up in a burst.
            if now - item.next_at > item.period {
                item.next_at = now + item.period / 2.0;
            }
            events.extend(self.emit(kind, finger, x, y));
        }
        events
    }

    // Joysticks

    fn walk_scale(&self, stick: &GameKey) -> f64 {
        let held = self.pressed.contains(&normalized(stick.walk_key));
        match stick.walk {
            Walk::Off => 1.0,
            Walk::FullWithKey => {
                if held {
                    1.0
                } else {
                    0.5
                }
            }
            Walk::HalfWithKey => {
                if held {
                    0.5
                } else {
                    1.0
                }
            }
        }
    }

    fn update_sticks(&mut self) -> Vec<ControlEvent> {
        let ids: Vec<String> = self
            .keys
            .iter()
            .filter(|k| k.kind == Kind::Joystick && k.walk != Walk::Off)
            .map(|k| k.id.clone())
            .collect();
        ids.iter().flat_map(|id| self.update_stick(id)).collect()
    }

    fn update_stick(&mut self, id: &str) -> Vec<ControlEvent> {
        let Some(stick) = self.key(id) else {
            return Vec::new();
        };
        let Some(&finger) = self.fingers.get(id) else {
            return Vec::new();
        };
        let keys = stick.direction_keys();
        let held = [0, 1, 2, 3].map(|i| {
            self.pressed.contains(&keys[i]) && self.stick_for.get(&keys[i]).is_some_and(|s| s == id)
        });
        let target = stick_point(
            Point::new(stick.x, stick.y),
            stick.radius,
            self.aspect,
            held,
            self.walk_scale(&stick),
        );
        let Some(target) = target else {
            return match self.down.get(&finger).copied() {
                Some(at) => self.emit("tup", finger, at.x, at.y),
                None => Vec::new(),
            };
        };
        let mut events = Vec::new();
        if !self.down.contains_key(&finger) {
            events.extend(self.emit("tdown", finger, stick.x, stick.y));
        }
        if let Some(current) = self.down.get(&finger) {
            if events.is_empty()
                && (current.x - target.x).abs() < 1e-9
                && (current.y - target.y).abs() < 1e-9
            {
                return Vec::new();
            }
        }
        events.extend(self.emit("tmove", finger, target.x, target.y));
        events
    }

    // Skills

    /// The mouse moved on the phone screen; held skills follow it.
    pub fn mouse_moved(&mut self, point: Point, now: f64) -> Vec<ControlEvent> {
        self.clock = now;
        self.mouse = Some(point);
        let mut events = Vec::new();
        for key in self.keys.clone() {
            if !self.aims.contains_key(&key.id) {
                continue;
            }
            let Some(&finger) = self.fingers.get(&key.id) else {
                continue;
            };
            let at = aim_point(Point::new(key.x, key.y), key.radius, point, self.aspect);
            events.extend(self.emit("tmove", finger, at.x, at.y));
        }
        events
    }

    /// Esc while a skill is held: the finger goes back to the button's middle before lifting, which games take as a
    /// cancel.
    pub fn cancel_aim(&mut self, now: f64) -> Vec<ControlEvent> {
        self.clock = now;
        let mut events = Vec::new();
        for key in self.keys.clone() {
            if self.aims.remove(&key.id).is_none() {
                continue;
            }
            let Some(&finger) = self.fingers.get(&key.id) else {
                continue;
            };
            if !self.down.contains_key(&finger) {
                continue;
            }
            events.extend(self.emit("tmove", finger, key.x, key.y));
            events.extend(self.emit("tup", finger, key.x, key.y));
        }
        events
    }

    // Looking with the mouse

    /// Puts the look finger down in the middle of the look area. A mouse touch on the same finger lifts first.
    pub fn look_begin(&mut self, now: f64) -> Vec<ControlEvent> {
        self.clock = now;
        let Some(area) = self.look_area().cloned() else {
            return Vec::new();
        };
        if self.look_at.is_some() {
            return Vec::new();
        }
        let mut events = Vec::new();
        if let Some(at) = self.down.get(&MOUSE_FINGER).copied() {
            events.extend(self.emit("tup", MOUSE_FINGER, at.x, at.y));
        }
        self.look_at = Some(Point::new(area.x, area.y));
        events.extend(self.emit("tdown", MOUSE_FINGER, area.x, area.y));
        events
    }

    /// The mouse button on the picture while playing: finger 9. While looking the finger is the look finger, so it's
    /// ignored.
    pub fn mouse_touch(&mut self, kind: &str, x: f64, y: f64, now: f64) -> Vec<ControlEvent> {
        self.clock = now;
        if self.look_at.is_some() {
            return Vec::new();
        }
        let finger = MOUSE_FINGER;
        match kind {
            "tdown" => {
                let mut events = match self.down.get(&finger).copied() {
                    Some(at) => self.emit("tup", finger, at.x, at.y),
                    None => Vec::new(),
                };
                events.extend(self.emit("tdown", finger, x, y));
                events
            }
            "tmove" | "tup" if self.down.contains_key(&finger) => self.emit(kind, finger, x, y),
            _ => Vec::new(),
        }
    }

    /// Drags the look finger by a share of the phone's width and height, as a thumb swipes to turn a game camera. At
    /// the edge of the area the finger lifts and starts again from the middle, so turning never runs out.
    pub fn look(&mut self, dx: f64, dy: f64, now: f64) -> Vec<ControlEvent> {
        self.clock = now;
        let Some(area) = self.look_area().cloned() else {
            return Vec::new();
        };
        let Some(current) = self.look_at else {
            return Vec::new();
        };
        let mut next = Point::new(current.x + dx, current.y + dy);
        let mut events = Vec::new();
        let reach_x = area.radius * 1.6;
        let reach_y = area.radius * 1.6 * self.aspect;
        let inside = |v: f64| (0.01..=0.99).contains(&v);
        if (next.x - area.x).abs() > reach_x
            || (next.y - area.y).abs() > reach_y
            || !inside(next.x)
            || !inside(next.y)
        {
            events.extend(self.emit("tup", MOUSE_FINGER, current.x, current.y));
            events.extend(self.emit("tdown", MOUSE_FINGER, area.x, area.y));
            next = Point::new(area.x + dx, area.y + dy);
        }
        self.look_at = Some(next);
        events.extend(self.emit("tmove", MOUSE_FINGER, next.x, next.y));
        events
    }

    pub fn look_end(&mut self, now: f64) -> Vec<ControlEvent> {
        self.clock = now;
        let Some(current) = self.look_at.take() else {
            return Vec::new();
        };
        self.emit("tup", MOUSE_FINGER, current.x, current.y)
    }

    /// The mouse button while looking presses the click spot.
    pub fn fire(&mut self, is_down: bool) -> Vec<ControlEvent> {
        let Some(spot) = self.fire_spot().cloned() else {
            return Vec::new();
        };
        if is_down == self.firing {
            return Vec::new();
        }
        self.firing = is_down;
        self.emit(
            if is_down { "tdown" } else { "tup" },
            FIRE_FINGER,
            spot.x,
            spot.y,
        )
    }

    /// Where every held finger is, sent again now and then so the phone knows this PC is still there.
    pub fn held(&self) -> Vec<ControlEvent> {
        self.down
            .iter()
            .map(|(finger, at)| event("tmove", *finger, at.x, at.y))
            .collect()
    }

    /// Lifts every finger and stops every gesture, auto-fire, and aim.
    pub fn release_all(&mut self) -> Vec<ControlEvent> {
        let events = self
            .down
            .iter()
            .map(|(finger, at)| {
                let at = self.owed.get(finger).unwrap_or(at);
                event("tup", *finger, at.x, at.y)
            })
            .collect();
        self.down.clear();
        self.owed.clear();
        self.settle_until.clear();
        self.pressed.clear();
        self.runs.clear();
        self.repeats.clear();
        self.aims.clear();
        self.firing = false;
        self.look_at = None;
        events
    }
}

/// Mouse moves for looking, scaled as on the Mac.
pub mod look_math {
    use super::Point;

    /// The share of the phone's width one logical pixel of mouse movement turns, before the speed setting.
    pub const SCALE: f64 = 1.0 / 1400.0;

    /// A mouse move of [dx], [dy] logical pixels over the picture, as a move on the phone: shares of its width and
    /// height.
    pub fn phone_delta(dx: f64, dy: f64, aspect: f64, speed: f64) -> Point {
        Point::new(dx * SCALE * speed, dy * SCALE * aspect * speed)
    }
}

/// A point on the screen in physical pixels.
pub type Pixel = (i32, i32);

/// Holds the pointer in the middle of the picture while looking (Windows and X11): each poll reads where the pointer
/// went, counts the move, and puts it back once it strays [margin] pixels, so it never reaches an edge. Positions are
/// physical screen pixels.
pub struct PointerRecentre {
    margin: i32,
    centre: Option<(i32, i32)>,
    last: Option<(i32, i32)>,
}

impl PointerRecentre {
    pub fn new(margin: i32) -> PointerRecentre {
        PointerRecentre {
            margin,
            centre: None,
            last: None,
        }
    }

    pub fn active(&self) -> bool {
        self.centre.is_some()
    }

    /// Starts at [at]; the caller puts the pointer there.
    pub fn begin(&mut self, at: (i32, i32)) {
        self.centre = Some(at);
        self.last = Some(at);
    }

    /// The move since the last poll, or None when there was none, and where to put the pointer back, if anywhere.
    pub fn sample(&mut self, pointer: Pixel) -> (Option<Pixel>, Option<Pixel>) {
        let (Some(centre), Some(from)) = (self.centre, self.last) else {
            return (None, None);
        };
        let (dx, dy) = (pointer.0 - from.0, pointer.1 - from.1);
        self.last = Some(pointer);
        let mut warp = None;
        if (pointer.0 - centre.0).abs() > self.margin || (pointer.1 - centre.1).abs() > self.margin
        {
            warp = Some(centre);
            self.last = Some(centre);
        }
        ((dx != 0 || dy != 0).then_some((dx, dy)), warp)
    }

    pub fn end(&mut self) {
        self.centre = None;
        self.last = None;
    }
}

/// Game profiles per phone, kept as the Mac's JSON in the data folder (`gamekeys-<phone>.json`), and how far a mouse
/// move turns, for every game (`gamekeys-settings.json`). [dir] None keeps them in memory only, for snapshots.
pub struct GameKeyStore {
    dir: Option<PathBuf>,
    memory: HashMap<String, (Vec<GameProfile>, usize)>,
    speed: Option<f64>,
}

impl GameKeyStore {
    pub fn new(dir: Option<PathBuf>) -> GameKeyStore {
        GameKeyStore {
            dir,
            memory: HashMap::new(),
            speed: None,
        }
    }

    fn file(&self, phone: &str) -> Option<PathBuf> {
        let safe: String = phone
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(80)
            .collect();
        self.dir
            .as_ref()
            .map(|d| d.join(format!("gamekeys-{safe}.json")))
    }

    pub fn load(&mut self, phone: &str) -> (Vec<GameProfile>, usize) {
        if let Some(saved) = self.memory.get(phone) {
            return saved.clone();
        }
        let root: Option<Value> = self
            .file(phone)
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|b| serde_json::from_slice(&b).ok());
        let profiles = root
            .as_ref()
            .and_then(|r| r.get("profiles"))
            .map(json::profiles_value)
            .unwrap_or_default();
        let saved = if profiles.is_empty() {
            (
                vec![GameProfile {
                    name: "Default".into(),
                    keys: Vec::new(),
                }],
                0,
            )
        } else {
            let current = root
                .as_ref()
                .and_then(|r| r.get("current"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let last = profiles.len() - 1;
            (profiles, current.min(last))
        };
        self.memory.insert(phone.to_string(), saved.clone());
        saved
    }

    pub fn save(&mut self, phone: &str, profiles: &[GameProfile], current: usize) {
        self.memory
            .insert(phone.to_string(), (profiles.to_vec(), current));
        let Some(target) = self.file(phone) else {
            return;
        };
        #[derive(Serialize)]
        struct Body<'a> {
            profiles: &'a [GameProfile],
            current: usize,
        }
        let Ok(body) = serde_json::to_vec_pretty(&Body { profiles, current }) else {
            return;
        };
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let temp = target.with_extension("json.tmp");
        if let Err(error) =
            std::fs::write(&temp, body).and_then(|_| std::fs::rename(&temp, &target))
        {
            log::warn!("Couldn't save the game keys: {error}");
        }
    }

    pub fn look_speed(&mut self) -> f64 {
        if let Some(speed) = self.speed {
            return speed;
        }
        let read = self
            .dir
            .as_ref()
            .and_then(|d| std::fs::read(d.join("gamekeys-settings.json")).ok())
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.get("lookSpeed").and_then(Value::as_f64))
            .filter(|s| (0.1..=5.0).contains(s))
            .unwrap_or(1.0);
        self.speed = Some(read);
        read
    }

    pub fn set_look_speed(&mut self, value: f64) {
        self.speed = Some(value);
        if let Some(dir) = &self.dir {
            let _ = std::fs::write(
                dir.join("gamekeys-settings.json"),
                format!("{{\"lookSpeed\":{value}}}"),
            );
        }
    }
}

/// What the next key press or click while editing goes to.
#[derive(Clone, Debug, PartialEq)]
pub enum Capture {
    Key(String),
    StickKeys {
        id: String,
        codes: Vec<i32>,
        labels: Vec<String>,
    },
    Combo(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

/// The phone lifts all fingers after 5 s without news; held ones are sent again well before.
pub const HEARTBEAT_MS: f64 = 1_500.0;
pub const MOVE_INTERVAL_MS: f64 = 1000.0 / 90.0;

/// Where a swipe preset ends: a sixth of the phone's width from the spot.
pub fn preset_end(direction: Direction, from: Point, aspect: f64) -> Point {
    let length = 0.16;
    let end = match direction {
        Direction::Up => Point::new(from.x, from.y - length * aspect),
        Direction::Down => Point::new(from.x, from.y + length * aspect),
        Direction::Left => Point::new(from.x - length, from.y),
        Direction::Right => Point::new(from.x + length, from.y),
    };
    Point::new(end.x.clamp(0.0, 1.0), end.y.clamp(0.0, 1.0))
}

/// Game keys for one phone's screen on this PC: the layout, editing, and play, as the Mac's GameKeysModel.
pub struct GameKeys {
    phone: String,
    pub enabled: bool,
    pub editing: bool,
    /// A kind picked in the panel's palette: the next click on the picture places it.
    pub placing: Option<Kind>,
    pub pending_kind: Kind,
    pub keys: Vec<GameKey>,
    pub profiles: Vec<GameProfile>,
    pub current: usize,
    /// The mouse aims through the look area; the pointer is held meanwhile.
    pub looking: bool,
    pub look_speed: f64,
    /// A spot clicked while editing, waiting for a key.
    pub pending: Option<Point>,
    /// A drag while editing, waiting for a key to become a swipe.
    pub pending_swipe: Option<(Point, Point)>,
    /// The key the panel shows.
    pub selected: Option<String>,
    pub capture: Option<Capture>,
    /// A short note, such as why a key couldn't be placed.
    pub message: Option<String>,
    pub aspect: f64,
    engine: Engine,
    heartbeat_at: Option<f64>,
    last_aim_at: f64,
    last_touch_move_at: f64,
}

impl GameKeys {
    pub fn new(phone: &str, store: &mut GameKeyStore) -> GameKeys {
        let (profiles, current) = store.load(phone);
        let keys = profiles[current].keys.clone();
        let aspect = 0.5;
        GameKeys {
            phone: phone.to_string(),
            enabled: false,
            editing: false,
            placing: None,
            pending_kind: Kind::Tap,
            engine: Engine::new(keys.clone(), aspect),
            keys,
            profiles,
            current,
            looking: false,
            look_speed: store.look_speed(),
            pending: None,
            pending_swipe: None,
            selected: None,
            capture: None,
            message: None,
            aspect,
            heartbeat_at: None,
            last_aim_at: f64::NEG_INFINITY,
            last_touch_move_at: f64::NEG_INFINITY,
        }
    }

    pub fn profile_name(&self) -> String {
        self.profiles
            .get(self.current)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Default".into())
    }

    pub fn playing(&self) -> bool {
        self.enabled && !self.editing
    }

    /// Fingers held on the phone now.
    pub fn held_fingers(&self) -> &BTreeMap<u8, Point> {
        self.engine.down()
    }

    pub fn enable(&mut self, on: bool) -> Vec<ControlEvent> {
        if on == self.enabled {
            return Vec::new();
        }
        let mut out = Vec::new();
        if !on {
            out.extend(self.edit(false));
            out.extend(self.release());
        }
        self.enabled = on;
        out
    }

    pub fn edit(&mut self, on: bool) -> Vec<ControlEvent> {
        self.placing = None;
        self.pending = None;
        self.pending_swipe = None;
        self.capture = None;
        self.message = None;
        if !on {
            self.selected = None;
        }
        let out = if on { self.release() } else { Vec::new() };
        self.editing = on;
        out
    }

    fn save(&mut self, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        if let Some(profile) = self.profiles.get_mut(self.current) {
            profile.keys = self.keys.clone();
        }
        store.save(&self.phone, &self.profiles, self.current);
        self.rebuild()
    }

    fn rebuild(&mut self) -> Vec<ControlEvent> {
        let out = self.release();
        self.engine = Engine::new(self.keys.clone(), self.aspect);
        out
    }

    // Profiles

    pub fn select_profile(&mut self, index: usize, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        if index >= self.profiles.len() || index == self.current {
            return Vec::new();
        }
        self.current = index;
        self.keys = self.profiles[index].keys.clone();
        self.selected = None;
        self.save(store)
    }

    pub fn add_profile(&mut self, name: &str, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        let trimmed: String = name.trim().chars().take(40).collect();
        let name = if trimmed.is_empty() {
            format!("Game {}", self.profiles.len() + 1)
        } else {
            trimmed
        };
        self.profiles.push(GameProfile {
            name,
            keys: Vec::new(),
        });
        self.current = self.profiles.len() - 1;
        self.keys.clear();
        self.selected = None;
        self.save(store)
    }

    pub fn rename_profile(&mut self, name: &str, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        let trimmed: String = name.trim().chars().take(40).collect();
        if trimmed.is_empty() || self.current >= self.profiles.len() {
            return Vec::new();
        }
        self.profiles[self.current].name = trimmed;
        self.save(store)
    }

    pub fn delete_profile(&mut self, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        if self.profiles.len() <= 1 {
            return self.clear(store);
        }
        self.profiles.remove(self.current);
        self.current = self.current.saturating_sub(1);
        self.keys = self.profiles[self.current].keys.clone();
        self.selected = None;
        self.save(store)
    }

    /// The current profile as the Mac's JSON.
    pub fn export_profile(&self) -> String {
        json::encode_profile(&GameProfile {
            name: self.profile_name(),
            keys: self.keys.clone(),
        })
    }

    /// Adds the profiles in [text] (one, or the Mac's list) and switches to the first. Ids are made new, so importing
    /// the same file twice gives two profiles. Returns how many came in; 0 when it wasn't a game profile.
    pub fn import_profiles(
        &mut self,
        text: &str,
        store: &mut GameKeyStore,
    ) -> (usize, Vec<ControlEvent>) {
        let found: Vec<GameProfile> = json::decode(text)
            .into_iter()
            .map(|p| GameProfile {
                name: if p.name.trim().is_empty() {
                    "Imported".into()
                } else {
                    p.name.trim().to_string()
                },
                keys: p
                    .keys
                    .into_iter()
                    .map(|k| GameKey {
                        id: new_id(),
                        steps: k
                            .steps
                            .into_iter()
                            .map(|s| Step { id: new_id(), ..s })
                            .collect(),
                        ..k
                    })
                    .collect(),
            })
            .collect();
        if found.is_empty() {
            self.message = Some("That file isn't a game profile.".into());
            return (0, Vec::new());
        }
        let count = found.len();
        // A first profile with nothing in it is replaced, so an import doesn't leave an empty Default behind.
        if self.profiles.len() == 1 && self.profiles[0].keys.is_empty() {
            self.profiles.clear();
        }
        let first = self.profiles.len();
        self.profiles.extend(found);
        self.current = first;
        self.keys = self.profiles[first].keys.clone();
        self.selected = None;
        self.message = None;
        (count, self.save(store))
    }

    // Looking

    pub fn has_look(&self) -> bool {
        self.keys.iter().any(|k| k.kind == Kind::Look)
    }

    /// Starts or stops aiming with the mouse. Only works with a look area placed.
    pub fn toggle_look(&mut self, now: f64) -> Vec<ControlEvent> {
        if !self.enabled || self.editing {
            return Vec::new();
        }
        if self.looking {
            let mut out = self.engine.look_end(now);
            out.extend(self.engine.fire(false));
            self.looking = false;
            self.dispatch(out, now)
        } else if self.has_look() {
            let out = self.engine.look_begin(now);
            self.looking = true;
            self.dispatch(out, now)
        } else {
            Vec::new()
        }
    }

    pub fn choose_look_speed(&mut self, value: f64, store: &mut GameKeyStore) {
        self.look_speed = value;
        store.set_look_speed(value);
    }

    /// A mouse move while looking, in logical pixels.
    pub fn look_pixels(&mut self, dx: f64, dy: f64, now: f64) -> Vec<ControlEvent> {
        if !self.looking {
            return Vec::new();
        }
        let d = look_math::phone_delta(dx, dy, self.aspect, self.look_speed);
        let out = self.engine.look(d.x, d.y, now);
        self.dispatch(out, now)
    }

    pub fn fire(&mut self, down: bool, now: f64) -> Vec<ControlEvent> {
        if !self.looking {
            return Vec::new();
        }
        let out = self.engine.fire(down);
        self.dispatch(out, now)
    }

    /// The phone's picture width over height; joysticks and aiming reach as far up as sideways.
    pub fn set_aspect(&mut self, value: f64) -> Vec<ControlEvent> {
        if !value.is_finite() || value <= 0.0 || (value - self.aspect).abs() <= 0.001 {
            return Vec::new();
        }
        self.aspect = value;
        self.rebuild()
    }

    pub fn tap_count(&self) -> usize {
        self.keys.iter().filter(|k| k.is_action()).count()
    }

    pub fn joystick_count(&self) -> usize {
        self.keys
            .iter()
            .filter(|k| k.kind == Kind::Joystick)
            .count()
    }

    pub fn free_fingers(&self) -> usize {
        FINGER_POOL.saturating_sub(self.keys.iter().filter(|k| k.uses_finger()).count())
    }

    pub fn selected_key(&self) -> Option<&GameKey> {
        self.selected
            .as_ref()
            .and_then(|id| self.keys.iter().find(|k| &k.id == id))
    }

    /// True when there is a finger for one more key; otherwise says why.
    fn room_for_finger(&mut self) -> bool {
        if self.free_fingers() > 0 {
            return true;
        }
        self.message = Some(format!(
            "No free finger: all {FINGER_POOL} key fingers are used (8 is the click spot, 9 the mouse). Delete a key first."
        ));
        false
    }

    /// True when another key or joystick also uses one of this key's keys.
    pub fn conflicts(&self, key: &GameKey) -> bool {
        fn codes(k: &GameKey) -> Vec<i32> {
            if k.kind == Kind::Joystick {
                k.direction_keys()
            } else if k.is_action() {
                vec![normalized(k.key_code)]
            } else {
                Vec::new()
            }
        }
        let mine = codes(key);
        self.keys
            .iter()
            .any(|k| k.id != key.id && codes(k).iter().any(|c| mine.contains(c)))
    }

    // Editing

    /// A click on the picture while a palette kind is picked.
    pub fn place(
        &mut self,
        kind: Kind,
        x: f64,
        y: f64,
        store: &mut GameKeyStore,
    ) -> Vec<ControlEvent> {
        self.placing = None;
        match kind {
            Kind::Joystick => self.place_joystick(x, y, store),
            Kind::Look => self.place_look(x, y, store),
            Kind::Fire => self.place_fire(x, y, store),
            Kind::Tap | Kind::Skill | Kind::Swipe => {
                if self.room_for_finger() {
                    self.pending_swipe = None;
                    self.pending_kind = kind;
                    self.pending = Some(Point::new(x, y));
                }
                Vec::new()
            }
        }
    }

    /// A plain click on the picture: a spot waiting for a tap key.
    pub fn pend_tap(&mut self, x: f64, y: f64) {
        self.pending_swipe = None;
        self.pending_kind = Kind::Tap;
        self.pending = Some(Point::new(x, y));
    }

    pub fn place_look(&mut self, x: f64, y: f64, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        let key = GameKey {
            label: "Look".into(),
            radius: 0.12,
            ..GameKey::new(Kind::Look, x, y)
        };
        self.selected = Some(key.id.clone());
        self.keys.retain(|k| k.kind != Kind::Look);
        self.keys.push(key);
        self.save(store)
    }

    pub fn place_fire(&mut self, x: f64, y: f64, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        let key = GameKey {
            label: "Click".into(),
            ..GameKey::new(Kind::Fire, x, y)
        };
        self.selected = Some(key.id.clone());
        self.keys.retain(|k| k.kind != Kind::Fire);
        self.keys.push(key);
        self.save(store)
    }

    /// Esc while editing: stops recording or picking, or drops the waiting spot, or closes the settings.
    pub fn cancel_edit_step(&mut self) {
        if self.placing.is_some() {
            self.placing = None;
        } else if self.capture.is_some() {
            self.capture = None;
        } else if self.pending.is_some() || self.pending_swipe.is_some() {
            self.pending = None;
            self.pending_swipe = None;
        } else {
            self.selected = None;
        }
    }

    /// Gives the waiting spot, swipe, or picked key a keyboard key. Returns false when nothing is waiting.
    pub fn assign(&mut self, raw: i32, store: &mut GameKeyStore) -> (bool, Vec<ControlEvent>) {
        let label = codes::label(raw);
        // Right Shift, Control, and Alt are stored as the left ones, as the engine reads them.
        let code = normalized(raw);
        match self.capture.clone() {
            Some(Capture::Key(id)) => {
                self.capture = None;
                return (
                    true,
                    self.update(&id, store, |k| GameKey {
                        key_code: code,
                        label: label.clone(),
                        ..k.clone()
                    }),
                );
            }
            Some(Capture::StickKeys {
                id,
                mut codes,
                mut labels,
            }) => {
                if codes.contains(&code) {
                    return (true, Vec::new());
                }
                codes.push(code);
                labels.push(label);
                if codes.len() == 4 {
                    self.capture = None;
                    let out = self.update(&id, store, |k| GameKey {
                        key_set: KeySet::Custom,
                        custom_keys: codes.clone(),
                        custom_labels: labels.clone(),
                        label: labels.concat(),
                        ..k.clone()
                    });
                    return (true, out);
                }
                self.capture = Some(Capture::StickKeys { id, codes, labels });
                return (true, Vec::new());
            }
            Some(Capture::Combo(_)) => return (true, Vec::new()),
            None => {}
        }
        let replacing = self
            .keys
            .iter()
            .any(|k| k.is_action() && k.key_code == code);
        if let Some((from, to)) = self.pending_swipe.take() {
            if !replacing && !self.room_for_finger() {
                return (true, Vec::new());
            }
            let key = GameKey {
                key_code: code,
                label,
                to_x: to.x,
                to_y: to.y,
                ..GameKey::new(Kind::Swipe, from.x, from.y)
            };
            return (true, self.put(key, store));
        }
        let Some(spot) = self.pending.take() else {
            return (false, Vec::new());
        };
        if !replacing && !self.room_for_finger() {
            return (true, Vec::new());
        }
        // A key does one thing, so an older spot for it moves here.
        let mut key = GameKey {
            key_code: code,
            label,
            ..GameKey::new(self.pending_kind, spot.x, spot.y)
        };
        if key.kind == Kind::Skill {
            key.radius = 0.07;
        }
        if key.kind == Kind::Swipe {
            let end = preset_end(Direction::Up, spot, self.aspect);
            (key.to_x, key.to_y) = (end.x, end.y);
        }
        self.pending_kind = Kind::Tap;
        (true, self.put(key, store))
    }

    /// Adds an action key, in place of the one with the same keyboard key.
    fn put(&mut self, key: GameKey, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        self.keys
            .retain(|k| !(k.is_action() && k.key_code == key.key_code));
        self.selected = Some(key.id.clone());
        self.message = None;
        self.keys.push(key);
        self.save(store)
    }

    /// Adds a joystick, with the first key set no other joystick uses.
    pub fn place_joystick(
        &mut self,
        x: f64,
        y: f64,
        store: &mut GameKeyStore,
    ) -> Vec<ControlEvent> {
        if !self.room_for_finger() {
            return Vec::new();
        }
        let used: Vec<KeySet> = self
            .keys
            .iter()
            .filter(|k| k.kind == Kind::Joystick)
            .map(|k| k.key_set)
            .collect();
        let set = [KeySet::Wasd, KeySet::Arrows, KeySet::Ijkl]
            .into_iter()
            .find(|s| !used.contains(s))
            .unwrap_or(KeySet::Wasd);
        let mut key = GameKey {
            key_set: set,
            ..GameKey::new(Kind::Joystick, x, y)
        };
        key.label = key.direction_labels().concat();
        self.selected = Some(key.id.clone());
        self.message = None;
        self.keys.push(key);
        self.save(store)
    }

    pub fn update(
        &mut self,
        id: &str,
        store: &mut GameKeyStore,
        change: impl FnOnce(&GameKey) -> GameKey,
    ) -> Vec<ControlEvent> {
        let Some(index) = self.keys.iter().position(|k| k.id == id) else {
            return Vec::new();
        };
        let changed = change(&self.keys[index]);
        if changed == self.keys[index] {
            return Vec::new();
        }
        self.keys[index] = changed;
        self.save(store)
    }

    /// Turns a tap key into a skill or swipe and back. Joysticks and look areas stay what they are.
    pub fn set_kind(
        &mut self,
        id: &str,
        kind: Kind,
        store: &mut GameKeyStore,
    ) -> Vec<ControlEvent> {
        let aspect = self.aspect;
        self.update(id, store, |key| {
            if !key.is_action()
                || !matches!(kind, Kind::Tap | Kind::Skill | Kind::Swipe)
                || key.kind == kind
            {
                return key.clone();
            }
            let mut out = GameKey {
                kind,
                ..key.clone()
            };
            if kind == Kind::Skill {
                out.radius = 0.07;
            }
            if kind == Kind::Swipe && (key.to_x - key.x).abs() + (key.to_y - key.y).abs() < 0.01 {
                let end = preset_end(Direction::Up, Point::new(key.x, key.y), aspect);
                (out.to_x, out.to_y) = (end.x, end.y);
            }
            out
        })
    }

    pub fn swipe_preset(
        &mut self,
        id: &str,
        direction: Direction,
        store: &mut GameKeyStore,
    ) -> Vec<ControlEvent> {
        let aspect = self.aspect;
        self.update(id, store, |key| {
            let end = preset_end(direction, Point::new(key.x, key.y), aspect);
            GameKey {
                to_x: end.x,
                to_y: end.y,
                ..key.clone()
            }
        })
    }

    /// Starts recording a combo: each click on the picture adds a tap, each drag a swipe.
    pub fn record_combo(&mut self, id: &str, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        let out = self.update(id, store, |k| GameKey {
            mode: Mode::Combo,
            steps: Vec::new(),
            ..k.clone()
        });
        self.capture = Some(Capture::Combo(id.to_string()));
        self.selected = Some(id.to_string());
        out
    }

    /// Adds a step to the combo being recorded, with an 80 ms wait before it.
    pub fn record_step(&mut self, step: Step, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        let Some(Capture::Combo(id)) = self.capture.clone() else {
            return Vec::new();
        };
        self.update(&id, store, |key| {
            let mut steps = key.steps.clone();
            if steps.last().is_some_and(|s| s.kind != StepKind::Wait) {
                steps.push(Step {
                    ms: 80.0,
                    ..Step::new(StepKind::Wait)
                });
            }
            steps.push(step);
            GameKey {
                steps,
                ..key.clone()
            }
        })
    }

    /// Drags a control while editing; [end] moves a swipe's end. Saved by [finish_move].
    pub fn move_key(&mut self, id: &str, x: f64, y: f64, end: bool) {
        let Some(key) = self.keys.iter_mut().find(|k| k.id == id) else {
            return;
        };
        let (x, y) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        if end {
            (key.to_x, key.to_y) = (x, y);
        } else {
            (key.x, key.y) = (x, y);
        }
    }

    pub fn finish_move(&mut self, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        self.save(store)
    }

    pub fn resize(&mut self, id: &str, by: f64, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        let Some(key) = self.keys.iter_mut().find(|k| k.id == id) else {
            return Vec::new();
        };
        if !matches!(key.kind, Kind::Joystick | Kind::Look | Kind::Skill) {
            return Vec::new();
        }
        key.radius = (key.radius + by).clamp(0.03, 0.25);
        self.save(store)
    }

    pub fn remove(&mut self, id: &str, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        self.keys.retain(|k| k.id != id);
        if self.selected.as_deref() == Some(id) {
            self.selected = None;
        }
        if self.capture == Some(Capture::Combo(id.to_string())) {
            self.capture = None;
        }
        self.save(store)
    }

    pub fn clear(&mut self, store: &mut GameKeyStore) -> Vec<ControlEvent> {
        self.keys.clear();
        self.selected = None;
        self.capture = None;
        self.save(store)
    }

    // Playing

    /// Keeps the heartbeat in step with what's held, and passes the events on.
    fn dispatch(&mut self, events: Vec<ControlEvent>, now: f64) -> Vec<ControlEvent> {
        let held = !self.engine.down().is_empty();
        // Held fingers are sent again every 1.5 s, starting 1.5 s after the first went down.
        if held && self.heartbeat_at.is_none() {
            self.heartbeat_at = Some(now + HEARTBEAT_MS);
        }
        if !held {
            self.heartbeat_at = None;
        }
        events
    }

    /// A key pressed or let go on the picture while playing. Returns None when it isn't a game key.
    pub fn key(&mut self, code: i32, down: bool, now: f64) -> Option<Vec<ControlEvent>> {
        if !self.playing() || !self.engine.handles(code) {
            return None;
        }
        let out = if down {
            self.engine.key_down(code, now)
        } else {
            self.engine.key_up(code, now)
        };
        Some(self.dispatch(out, now))
    }

    /// The mouse over the phone picture while playing, for aiming skills; about 90 a second at most.
    pub fn mouse(&mut self, at: Point, now: f64) -> Vec<ControlEvent> {
        if !self.playing() || self.looking || now - self.last_aim_at < MOVE_INTERVAL_MS {
            return Vec::new();
        }
        self.last_aim_at = now;
        let out = self.engine.mouse_moved(at, now);
        self.dispatch(out, now)
    }

    /// The mouse button on the picture while playing, as finger 9 (`tdown`, `tmove`, `tup`).
    pub fn mouse_touch(&mut self, kind: &str, at: Point, now: f64) -> Vec<ControlEvent> {
        if !self.playing() {
            return Vec::new();
        }
        if kind == "tmove" {
            if now - self.last_touch_move_at < MOVE_INTERVAL_MS {
                return Vec::new();
            }
            self.last_touch_move_at = now;
        }
        let out = self.engine.mouse_touch(kind, at.x, at.y, now);
        self.dispatch(out, now)
    }

    /// Esc while a skill is held cancels it. None when none was held.
    pub fn cancel_skill(&mut self, now: f64) -> Option<Vec<ControlEvent>> {
        if !self.playing() || !self.engine.is_aiming() {
            return None;
        }
        let out = self.engine.cancel_aim(now);
        Some(self.dispatch(out, now))
    }

    /// Lifts every finger: focus lost, play stopped, the tab left, the phone gone.
    pub fn release(&mut self) -> Vec<ControlEvent> {
        self.looking = false;
        self.heartbeat_at = None;
        self.engine.release_all()
    }

    /// Gestures due by now, and the heartbeat for held fingers.
    pub fn tick(&mut self, now: f64) -> Vec<ControlEvent> {
        let mut out = Vec::new();
        if self.engine.needs_tick() {
            let due = self.engine.tick(now);
            out = self.dispatch(due, now);
        }
        let Some(beat) = self.heartbeat_at else {
            return out;
        };
        if now < beat {
            return out;
        }
        out.extend(self.engine.held());
        self.heartbeat_at = Some(if now - beat > HEARTBEAT_MS {
            now + HEARTBEAT_MS
        } else {
            beat + HEARTBEAT_MS
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(expected: f64, actual: f64) {
        assert!(
            (expected - actual).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }

    fn names(events: &[ControlEvent]) -> Vec<String> {
        events
            .iter()
            .map(|e| format!("{}:{}", e.kind, e.key.as_deref().unwrap_or("")))
            .collect()
    }

    fn every_kind() -> Vec<GameKey> {
        vec![
            GameKey {
                radius: 0.1,
                key_set: KeySet::Custom,
                custom_keys: vec![13, 0, 1, 2],
                custom_labels: ["W", "A", "S", "D"].map(String::from).to_vec(),
                walk: Walk::HalfWithKey,
                walk_key: 59,
                label: "WASD".into(),
                ..GameKey::new(Kind::Joystick, 0.2, 0.75)
            },
            GameKey {
                key_code: 49,
                label: "Space".into(),
                ..GameKey::new(Kind::Tap, 0.85, 0.8)
            },
            GameKey {
                key_code: 14,
                label: "E".into(),
                mode: Mode::Combo,
                steps: vec![
                    Step {
                        x: 0.1,
                        y: 0.2,
                        ..Step::new(StepKind::Tap)
                    },
                    Step {
                        ms: 120.0,
                        ..Step::new(StepKind::Wait)
                    },
                    Step {
                        x: 0.3,
                        y: 0.4,
                        to_x: 0.5,
                        to_y: 0.6,
                        ms: 200.0,
                        ..Step::new(StepKind::Swipe)
                    },
                ],
                ..GameKey::new(Kind::Tap, 0.7, 0.6)
            },
            GameKey {
                key_code: 12,
                label: "Q".into(),
                radius: 0.07,
                quick_cast: true,
                ..GameKey::new(Kind::Skill, 0.75, 0.7)
            },
            GameKey {
                key_code: 3,
                label: "F".into(),
                to_x: 0.5,
                to_y: 0.4,
                duration: 160.0,
                ..GameKey::new(Kind::Swipe, 0.5, 0.5)
            },
            GameKey {
                label: "Look".into(),
                radius: 0.12,
                ..GameKey::new(Kind::Look, 0.65, 0.4)
            },
            GameKey {
                label: "Click".into(),
                ..GameKey::new(Kind::Fire, 0.9, 0.55)
            },
            GameKey {
                key_code: 15,
                label: "R".into(),
                mode: Mode::AutoFire,
                rate: 12.0,
                ..GameKey::new(Kind::Tap, 0.6, 0.9)
            },
        ]
    }

    struct Rig {
        store: GameKeyStore,
        game: GameKeys,
        time: f64,
    }

    impl Rig {
        fn new(keys: Vec<GameKey>) -> Rig {
            let mut store = GameKeyStore::new(None);
            let mut game = GameKeys::new("p1", &mut store);
            if !keys.is_empty() {
                game.import_profiles(
                    &json::encode_profile(&GameProfile {
                        name: "All".into(),
                        keys,
                    }),
                    &mut store,
                );
            }
            game.enable(true);
            Rig {
                store,
                game,
                time: 0.0,
            }
        }

        fn key(&mut self, code: i32, down: bool) -> Vec<String> {
            names(&self.game.key(code, down, self.time).unwrap_or_default())
        }

        fn tick(&mut self) -> Vec<String> {
            names(&self.game.tick(self.time))
        }
    }

    #[test]
    fn profiles_go_round_the_macs_json_unchanged() {
        let profile = GameProfile {
            name: "Mobile Legends / ranked".into(),
            keys: every_kind(),
        };
        assert_eq!(
            json::decode(&json::encode_profile(&profile)),
            vec![profile.clone()]
        );
        let two = vec![
            profile,
            GameProfile {
                name: "Empty".into(),
                keys: Vec::new(),
            },
        ];
        assert_eq!(json::decode(&json::encode_profiles(&two)), two);
        let key: Value = serde_json::to_value(&every_kind()[2]).unwrap();
        let fields = [
            "id",
            "kind",
            "keyCode",
            "label",
            "x",
            "y",
            "radius",
            "mode",
            "rate",
            "keySet",
            "customKeys",
            "customLabels",
            "walk",
            "walkKey",
            "toX",
            "toY",
            "duration",
            "quickCast",
            "steps",
        ];
        assert_eq!(key.as_object().unwrap().len(), fields.len());
        assert!(fields.iter().all(|f| key.get(f).is_some()), "{key}");
        assert_eq!(key["mode"], "combo");
        assert_eq!(key["steps"][2].as_object().unwrap().len(), 7);
        let id = &every_kind()[0].id;
        assert!(
            id.len() == 36
                && id
                    .chars()
                    .all(|c| c == '-' || c.is_ascii_digit() || c.is_ascii_uppercase()),
            "{id}"
        );
    }

    #[test]
    fn a_profile_made_on_the_mac_loads_here() {
        let mac = r#"
            [{"name":"PUBG \/ TPP","keys":[
              {"id":"6F9619FF-8B86-D011-B42D-00C04FC964FF","kind":"joystick","keyCode":0,"label":"WASD","x":0.18,"y":0.72,
               "radius":0.09,"mode":"tap","rate":10,"keySet":"wasd","customKeys":[],"customLabels":[],"walk":"fullWithKey",
               "walkKey":56,"toX":0,"toY":0,"duration":120,"quickCast":false,"steps":[]},
              {"id":"0E984725-C51C-4BF4-9960-E1C80E27ABA0","kind":"tap","keyCode":49,"label":"Space","x":0.9,"y":0.8},
              {"kind":"look","x":0.6,"y":0.4,"radius":0.12},
              {"kind":"fire","label":"Click","x":0.88,"y":0.55},
              {"id":"A1B2C3D4-0000-4000-8000-000000000001","kind":"tap","keyCode":14,"label":"E","x":0.7,"y":0.6,"mode":"combo",
               "steps":[{"id":"A1B2C3D4-0000-4000-8000-000000000002","kind":"tap","x":0.1,"y":0.2,"toX":0,"toY":0,"ms":80},
                        {"id":"A1B2C3D4-0000-4000-8000-000000000003","kind":"wait","x":0,"y":0,"toX":0,"toY":0,"ms":80}]},
              {"kind":"rocket","x":0.5,"y":0.5},
              {"kind":"tap","label":"no place"}
            ]},{"name":"Default","keys":[]}]"#;
        let profiles = json::decode(mac);
        assert_eq!(
            profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["PUBG / TPP", "Default"]
        );
        let keys = &profiles[0].keys;
        assert_eq!(
            keys.len(),
            5,
            "Unknown kinds and keys without a place are left out"
        );
        assert_eq!(keys[0].walk, Walk::FullWithKey);
        assert_eq!(keys[0].direction_keys(), WASD);
        assert_eq!(keys[1].mode, Mode::Tap);
        near(0.08, keys[1].radius);
        near(10.0, keys[1].rate);
        assert_eq!(keys[1].walk_key, 56);
        near(120.0, keys[1].duration);
        assert_eq!(keys[2].kind, Kind::Look);
        assert_eq!(keys[4].steps.len(), 2);
        let mut rig = Rig::new(Vec::new());
        assert_eq!(rig.game.import_profiles(mac, &mut rig.store).0, 2);
        assert_eq!(rig.game.profile_name(), "PUBG / TPP");
        assert_eq!(
            rig.key(49, true),
            ["tdown:1"],
            "Space taps with the first finger after the joystick's"
        );
        assert_eq!(
            rig.game.import_profiles("{\"hello\":1}", &mut rig.store).0,
            0
        );
        assert!(rig.game.message.is_some());
    }

    #[test]
    fn window_keys_become_mac_key_codes() {
        assert_eq!(codes::mac("w"), Some(13));
        assert_eq!(codes::mac("W"), Some(13), "Shift doesn't change the key");
        assert_eq!(codes::mac("a"), Some(0));
        assert_eq!(codes::mac(" "), Some(49));
        assert_eq!(codes::mac("\u{F700}"), Some(126));
        assert_eq!(codes::mac("`"), Some(50));
        assert_eq!(codes::mac("~"), Some(50));
        assert_eq!(codes::mac("!"), Some(18));
        assert_eq!(codes::mac("\u{1b}"), Some(53));
        assert_eq!(codes::mac("\n"), Some(36));
        assert_eq!(codes::mac("\u{10}"), Some(56));
        assert_eq!(codes::mac("\u{15}"), Some(60));
        assert_eq!(normalized(60), 56);
        assert_eq!(codes::mac("\u{11}"), Some(59));
        assert_eq!(codes::mac("\u{12}"), Some(58));
        assert_eq!(codes::mac("\u{F704}"), Some(122));
        assert_eq!(
            codes::mac("\u{17}"),
            None,
            "The Windows key isn't a game key"
        );
        assert_eq!(codes::mac("é"), None);
        assert_eq!(codes::label(13), "W");
        assert_eq!(codes::label(49), "Space");
        assert_eq!(codes::label(60), "Shift");
        assert_eq!(codes::label(122), "F1");
        assert_eq!(codes::label(41), ";");
    }

    #[test]
    fn profiles_are_kept_per_phone_in_the_data_folder() {
        let dir = std::env::temp_dir().join(format!("dysk-gk-{}", uuid::Uuid::new_v4()));
        let mut store = GameKeyStore::new(Some(dir.clone()));
        let mut game = GameKeys::new("p1", &mut store);
        game.place_joystick(0.2, 0.7, &mut store);
        game.add_profile("Genshin", &mut store);
        game.pend_tap(0.8, 0.8);
        assert!(game.assign(49, &mut store).0);
        game.choose_look_speed(1.7, &mut store);
        let mut fresh = GameKeyStore::new(Some(dir.clone()));
        let again = GameKeys::new("p1", &mut fresh);
        assert_eq!(
            again
                .profiles
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            ["Default", "Genshin"]
        );
        assert_eq!(again.current, 1);
        assert_eq!(again.keys.len(), 1);
        assert_eq!(again.keys[0].key_code, 49);
        near(1.7, GameKeyStore::new(Some(dir.clone())).look_speed());
        let saved: Value =
            serde_json::from_slice(&std::fs::read(dir.join("gamekeys-p1.json")).unwrap()).unwrap();
        assert_eq!(
            json::profiles_value(&saved["profiles"]).len(),
            2,
            "What's on disk is the Mac's JSON"
        );
        let other = GameKeys::new("p2", &mut fresh);
        assert_eq!(other.profiles.len(), 1, "Another phone has its own");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fingers_come_from_a_pool_of_eight_joysticks_first() {
        let taps: Vec<GameKey> = (0..8)
            .map(|i| GameKey {
                key_code: 18 + i,
                ..GameKey::new(Kind::Tap, 0.1 * i as f64, 0.5)
            })
            .collect();
        let stick = GameKey::new(Kind::Joystick, 0.2, 0.7);
        let mut all = taps.clone();
        all.push(stick.clone());
        all.push(GameKey::new(Kind::Look, 0.6, 0.4));
        let engine = Engine::new(all, 0.5);
        assert_eq!(
            engine.fingers.get(&stick.id),
            Some(&0),
            "The joystick gets finger 0"
        );
        assert_eq!(
            taps[..7]
                .iter()
                .map(|t| engine.fingers[&t.id])
                .collect::<Vec<_>>(),
            (1..8).collect::<Vec<u8>>()
        );
        assert!(
            !engine.fingers.contains_key(&taps[7].id),
            "The ninth key has no finger"
        );
        assert!(!engine.handles(taps[7].key_code));
        let mut look = Engine::new(
            vec![
                GameKey::new(Kind::Look, 0.6, 0.4),
                GameKey::new(Kind::Fire, 0.9, 0.5),
            ],
            0.5,
        );
        assert_eq!(names(&look.look_begin(0.0)), ["tdown:9"]);
        assert_eq!(names(&look.fire(true)), ["tdown:8"]);
        let mut lifted = names(&look.release_all());
        lifted.sort();
        assert_eq!(lifted, ["tup:8", "tup:9"]);

        let mut rig = Rig::new(Vec::new());
        for i in 0..8 {
            rig.game.pend_tap(0.1 * i as f64, 0.5);
            rig.game.assign(18 + i, &mut rig.store);
        }
        assert_eq!(rig.game.free_fingers(), 0);
        rig.game.edit(true);
        rig.game.place(Kind::Tap, 0.5, 0.5, &mut rig.store);
        assert!(rig.game.pending.is_none());
        assert!(rig
            .game
            .message
            .as_deref()
            .unwrap()
            .contains("No free finger"));
        let id = rig.game.keys[3].id.clone();
        rig.game.remove(&id, &mut rig.store);
        assert_eq!(rig.game.free_fingers(), 1);
        rig.game.pend_tap(0.9, 0.9);
        rig.game.assign(18, &mut rig.store);
        assert_eq!(
            rig.game.free_fingers(),
            1,
            "The same key on a new spot moves it"
        );
        near(
            0.9,
            rig.game.keys.iter().find(|k| k.key_code == 18).unwrap().x,
        );
    }

    #[test]
    fn joysticks_reach_as_far_every_way_and_walk() {
        let c = Point::new(0.2, 0.7);
        let aspect = 0.45;
        let up = stick_point(c, 0.1, aspect, [true, false, false, false], 1.0).unwrap();
        near(0.2, up.x);
        near(0.7 - 0.1 * aspect, up.y);
        let right = stick_point(c, 0.1, aspect, [false, false, false, true], 1.0).unwrap();
        near(0.3, right.x);
        let diagonal = stick_point(c, 0.1, aspect, [true, true, false, false], 1.0).unwrap();
        near(
            0.1,
            ((diagonal.x - c.x).powi(2) + ((diagonal.y - c.y) / aspect).powi(2)).sqrt(),
        );
        assert!(
            stick_point(c, 0.1, aspect, [true, false, true, false], 1.0).is_none(),
            "Opposite keys cancel"
        );
        near(
            0.15,
            stick_point(c, 0.1, aspect, [false, true, false, false], 0.5)
                .unwrap()
                .x,
        );

        let stick = GameKey {
            radius: 0.1,
            walk: Walk::HalfWithKey,
            walk_key: 59,
            ..GameKey::new(Kind::Joystick, 0.2, 0.7)
        };
        let mut rig = Rig::new(vec![stick]);
        rig.game.set_aspect(aspect);
        rig.time = 100.0;
        assert_eq!(
            rig.key(13, true),
            ["tdown:0"],
            "The first move waits for its own tick"
        );
        rig.time = 110.0;
        assert!(rig.tick().is_empty());
        rig.time = 125.0;
        assert_eq!(rig.tick(), ["tmove:0"]);
        assert_eq!(rig.key(59, true), ["tmove:0"], "Ctrl walks");
        let at = rig.game.held_fingers()[&0];
        near(0.7 - 0.05 * aspect, at.y);
        assert_eq!(rig.key(13, false), ["tup:0"]);
        assert!(rig.game.held_fingers().is_empty());
        assert!(
            rig.game.key(30, true, 0.0).is_none(),
            "Other keys go to the phone as usual"
        );
    }

    #[test]
    fn swipes_combos_and_auto_fire_play_over_time() {
        let mut rig = Rig::new(every_kind());
        // F swipes over 160 ms.
        rig.time = 1000.0;
        assert_eq!(rig.key(3, true), ["tdown:4"]);
        let mut all = Vec::new();
        for t in (1016..=1200).step_by(8) {
            rig.time = t as f64;
            all.extend(rig.tick());
        }
        assert_eq!(all.last().map(String::as_str), Some("tup:4"));
        assert!(all.iter().filter(|e| e.starts_with("tmove")).count() >= 8);
        rig.key(3, false);
        // E plays its combo: tap, wait, swipe.
        rig.time = 2000.0;
        assert_eq!(rig.key(14, true), ["tdown:2"]);
        rig.key(14, false);
        let mut combo = Vec::new();
        for t in (2008..=2500).step_by(8) {
            rig.time = t as f64;
            combo.extend(rig.tick());
        }
        assert_eq!(combo.iter().filter(|e| *e == "tdown:2").count(), 1);
        assert_eq!(combo.iter().filter(|e| *e == "tup:2").count(), 2);
        // R auto-fires at 12 a second while held.
        rig.time = 3000.0;
        assert_eq!(rig.key(15, true), ["tdown:5"]);
        let mut fire = Vec::new();
        for t in (3008..=3500).step_by(8) {
            rig.time = t as f64;
            fire.extend(rig.tick());
        }
        let downs = fire.iter().filter(|e| *e == "tdown:5").count();
        assert!((5..=7).contains(&downs), "{downs} taps in half a second");
        rig.key(15, false);
        assert!(!rig.game.held_fingers().contains_key(&5));
    }

    #[test]
    fn skills_aim_with_the_mouse_and_cancel_with_esc() {
        let mut rig = Rig::new(every_kind());
        rig.game.set_aspect(0.5);
        rig.time = 100.0;
        rig.game.mouse(Point::new(1.0, 0.5), rig.time);
        assert_eq!(
            rig.key(12, true),
            ["tdown:3"],
            "The aim waits for its own tick"
        );
        rig.time = 130.0;
        assert_eq!(rig.tick(), ["tmove:3"]);
        let at = rig.game.held_fingers()[&3];
        near(0.75 + 0.07, at.x);
        // A quick press taps the middle; a long one lets go where it aims.
        rig.time = 140.0;
        assert_eq!(rig.key(12, false), ["tmove:3", "tup:3"]);
        rig.time = 1000.0;
        rig.key(12, true);
        rig.time = 1300.0;
        rig.tick();
        assert_eq!(
            names(&rig.game.cancel_skill(rig.time).unwrap()),
            ["tmove:3", "tup:3"]
        );
        assert!(rig.game.cancel_skill(rig.time).is_none());
    }

    #[test]
    fn looking_drags_finger_nine_and_starts_again_at_the_edge() {
        let mut rig = Rig::new(every_kind());
        rig.game.set_aspect(0.5);
        assert_eq!(names(&rig.game.toggle_look(0.0)), ["tdown:9"]);
        assert!(rig.game.looking);
        rig.time = 50.0;
        assert_eq!(
            names(&rig.game.look_pixels(28.0, 0.0, rig.time)),
            ["tmove:9"]
        );
        near(0.65 + 0.02, rig.game.held_fingers()[&9].x);
        // Far past the area: the finger lifts and lands in the middle again; its move waits for a tick.
        assert_eq!(
            names(&rig.game.look_pixels(400.0, 0.0, rig.time)),
            ["tup:9", "tdown:9"]
        );
        rig.time = 80.0;
        assert_eq!(rig.tick(), ["tmove:9"]);
        assert_eq!(names(&rig.game.fire(true, rig.time)), ["tdown:8"]);
        let mut off = names(&rig.game.toggle_look(rig.time));
        off.sort();
        assert_eq!(off, ["tup:8", "tup:9"]);
        assert!(
            names(&rig.game.mouse_touch("tdown", Point::new(0.5, 0.5), 60.0)) == ["tdown:9"],
            "The mouse taps when not aiming"
        );
    }

    #[test]
    fn held_fingers_are_sent_again_and_lifted_on_release() {
        let mut rig = Rig::new(every_kind());
        rig.time = 0.0;
        rig.key(49, true);
        rig.time = 1000.0;
        assert!(rig.tick().is_empty());
        rig.time = 1500.0;
        assert_eq!(rig.tick(), ["tmove:1"]);
        rig.time = 3000.0;
        assert_eq!(rig.tick(), ["tmove:1"]);
        assert_eq!(names(&rig.game.release()), ["tup:1"]);
        rig.time = 5000.0;
        assert!(rig.tick().is_empty());
        // Editing and turning off lift too.
        rig.key(49, true);
        assert_eq!(names(&rig.game.edit(true)), ["tup:1"]);
        assert!(
            rig.game.key(49, true, 0.0).is_none(),
            "Keys don't play while editing"
        );
    }

    #[test]
    fn editing_places_swipes_combos_and_stick_keys() {
        let mut rig = Rig::new(Vec::new());
        let store = &mut rig.store;
        let game = &mut rig.game;
        game.edit(true);
        game.pending_swipe = Some((Point::new(0.5, 0.5), Point::new(0.5, 0.3)));
        assert!(game.assign(3, store).0);
        assert_eq!(game.keys[0].kind, Kind::Swipe);
        near(0.3, game.keys[0].to_y);
        let id = game.keys[0].id.clone();
        game.set_kind(&id, Kind::Tap, store);
        game.record_combo(&id, store);
        game.record_step(
            Step {
                x: 0.1,
                y: 0.1,
                ..Step::new(StepKind::Tap)
            },
            store,
        );
        game.record_step(
            Step {
                x: 0.2,
                y: 0.2,
                to_x: 0.3,
                to_y: 0.3,
                ms: 120.0,
                ..Step::new(StepKind::Swipe)
            },
            store,
        );
        assert_eq!(
            game.keys[0]
                .steps
                .iter()
                .map(|s| s.kind)
                .collect::<Vec<_>>(),
            [StepKind::Tap, StepKind::Wait, StepKind::Swipe]
        );
        assert_eq!(game.keys[0].mode, Mode::Combo);
        game.place_joystick(0.2, 0.7, store);
        let stick = game.keys[1].id.clone();
        game.capture = Some(Capture::StickKeys {
            id: stick.clone(),
            codes: Vec::new(),
            labels: Vec::new(),
        });
        for code in [34, 38, 40, 37] {
            game.assign(code, store);
        }
        assert!(game.capture.is_none());
        assert_eq!(game.keys[1].direction_keys(), IJKL);
        assert_eq!(game.keys[1].label, "IJKL");
        game.place_joystick(0.8, 0.7, store);
        assert_eq!(
            game.keys[2].key_set,
            KeySet::Wasd,
            "A second joystick takes a set no other one uses"
        );
        game.resize(&stick, 0.5, store);
        near(0.25, game.keys[1].radius);
        game.pend_tap(0.4, 0.4);
        game.assign(37, store);
        assert!(
            game.conflicts(game.keys.last().unwrap()),
            "L is the joystick's too"
        );
    }

    #[test]
    fn the_pointer_is_held_near_the_middle() {
        let mut hold = PointerRecentre::new(80);
        hold.begin((500, 400));
        assert_eq!(hold.sample((510, 395)), (Some((10, -5)), None));
        assert_eq!(hold.sample((510, 395)), (None, None));
        assert_eq!(hold.sample((600, 395)), (Some((90, 0)), Some((500, 400))));
        assert_eq!(
            hold.sample((505, 400)),
            (Some((5, 0)), None),
            "Counted from the middle after the warp"
        );
        hold.end();
        assert!(!hold.active());
    }
}
