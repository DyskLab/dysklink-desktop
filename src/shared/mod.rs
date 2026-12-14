//! One mouse and keyboard between a Mac and this PC (see PROTOCOL.md, One mouse and keyboard). [Target] is this PC
//! used from a Mac (`pc-shared-input`); [source] is this PC's own mouse and keyboard going to a Mac
//! (`pc-shared-input-source`). Both are plain logic here, tested with fakes; the OS parts are in the input module
//! (posting) and [source]'s backends (capturing).

pub mod source;

use crate::proto::{msg, Envelope, RemoteEvent};

/// A display's rectangle in the desktop's pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.x + self.width && p.y < self.y + self.height
    }

    fn grown(&self, by: i32) -> Rect {
        Rect::new(
            self.x - by,
            self.y - by,
            self.width + 2 * by,
            self.height + 2 * by,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub fn new(x: i32, y: i32) -> Point {
        Point { x, y }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    pub const ALL: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];

    pub fn wire(self) -> &'static str {
        match self {
            Edge::Left => "left",
            Edge::Right => "right",
            Edge::Top => "top",
            Edge::Bottom => "bottom",
        }
    }

    pub fn of(wire: &str) -> Option<Edge> {
        Edge::ALL.into_iter().find(|e| e.wire() == wire)
    }

    pub fn opposite(self) -> Edge {
        match self {
            Edge::Left => Edge::Right,
            Edge::Right => Edge::Left,
            Edge::Top => Edge::Bottom,
            Edge::Bottom => Edge::Top,
        }
    }

    /// Whether a movement pushes toward this edge.
    pub fn pushes(self, dx: f64, dy: f64) -> bool {
        match self {
            Edge::Left => dx < 0.0,
            Edge::Right => dx > 0.0,
            Edge::Top => dy < 0.0,
            Edge::Bottom => dy > 0.0,
        }
    }
}

/// The Mac's EdgeMath, on this PC's displays.
pub mod edges {
    use super::{Edge, Point, Rect};

    /// The display whose outer [edge] [point] touches, with no display beyond it, and how far along it is.
    pub fn hit(point: Point, edge: Edge, displays: &[Rect]) -> Option<(Rect, f64)> {
        let display = *displays.iter().find(|d| d.grown(1).contains(point))?;
        let (touching, beyond) = match edge {
            Edge::Left => (point.x <= display.x, Point::new(display.x - 2, point.y)),
            Edge::Right => (
                point.x >= display.x + display.width - 1,
                Point::new(display.x + display.width + 1, point.y),
            ),
            Edge::Top => (point.y <= display.y, Point::new(point.x, display.y - 2)),
            Edge::Bottom => (
                point.y >= display.y + display.height - 1,
                Point::new(point.x, display.y + display.height + 1),
            ),
        };
        if !touching || displays.iter().any(|d| d.contains(beyond)) {
            return None;
        }
        Some((display, fraction(point, edge, display)))
    }

    pub fn fraction(point: Point, edge: Edge, display: Rect) -> f64 {
        let value = match edge {
            Edge::Left | Edge::Right => (point.y - display.y) as f64 / display.height.max(1) as f64,
            Edge::Top | Edge::Bottom => (point.x - display.x) as f64 / display.width.max(1) as f64,
        };
        value.clamp(0.0, 1.0)
    }

    /// The outermost display on [edge], where a pointer coming from that side appears.
    pub fn outermost(edge: Edge, displays: &[Rect]) -> Option<Rect> {
        let it = displays.iter().copied();
        match edge {
            Edge::Left => it.min_by_key(|d| (d.x, d.y)),
            Edge::Right => it.max_by_key(|d| (d.x + d.width, -d.y)),
            Edge::Top => it.min_by_key(|d| (d.y, d.x)),
            Edge::Bottom => it.max_by_key(|d| (d.y + d.height, -d.x)),
        }
    }

    /// The point just inside [edge] of [display], [at] of the way along it.
    pub fn point(edge: Edge, display: Rect, at: f64, inset: i32) -> Point {
        let along = at.clamp(0.0, 1.0);
        let across_y = display.y + (along * (display.height - 1) as f64).round() as i32;
        let across_x = display.x + (along * (display.width - 1) as f64).round() as i32;
        match edge {
            Edge::Left => Point::new(display.x + inset, across_y),
            Edge::Right => Point::new(display.x + display.width - 1 - inset, across_y),
            Edge::Top => Point::new(across_x, display.y + inset),
            Edge::Bottom => Point::new(across_x, display.y + display.height - 1 - inset),
        }
    }

    /// [target] if it's on a display, else the nearest point of [from]'s display, so the pointer never gets lost.
    pub fn keep_on_displays(target: Point, from: Point, displays: &[Rect]) -> Point {
        if displays.is_empty() || displays.iter().any(|d| d.contains(target)) {
            return target;
        }
        let display = displays
            .iter()
            .find(|d| d.contains(from))
            .or_else(|| displays.iter().min_by_key(|d| distance(d, target)))
            .copied()
            .unwrap_or(displays[0]);
        Point::new(
            target.x.clamp(display.x, display.x + display.width - 1),
            target.y.clamp(display.y, display.y + display.height - 1),
        )
    }

    fn distance(r: &Rect, p: Point) -> i64 {
        let dx = (r.x - p.x).max(0).max(p.x - (r.x + r.width - 1)) as i64;
        let dy = (r.y - p.y).max(0).max(p.y - (r.y + r.height - 1)) as i64;
        dx * dx + dy * dy
    }
}

/// Every number from the other side made safe, as a Mac checks them.
pub mod limits {
    use crate::proto::RemoteEvent;

    pub const MAX_MOVE: f64 = 4000.0;
    pub const MAX_SCROLL: f64 = 4000.0;

    pub fn key_code(value: Option<i32>) -> Option<i32> {
        value.filter(|v| (0..=127).contains(v))
    }

    pub fn button(value: Option<i32>) -> Option<i32> {
        value.filter(|v| (0..=31).contains(v))
    }

    /// Missing is zero; NaN and infinity are refused.
    pub fn delta(value: Option<f64>, limit: f64) -> Option<f64> {
        match value {
            None => Some(0.0),
            Some(v) if !v.is_finite() => None,
            Some(v) => Some(v.clamp(-limit, limit)),
        }
    }

    /// A place along an edge, 0 to 1. Missing or broken values mean the middle.
    pub fn fraction(value: Option<f64>) -> f64 {
        match value {
            Some(v) if v.is_finite() => v.clamp(0.0, 1.0),
            _ => 0.5,
        }
    }

    /// The event with every number made safe, or None when it can't be.
    pub fn sanitize(event: &RemoteEvent) -> Option<RemoteEvent> {
        let mut clean = RemoteEvent::new(&event.kind);
        clean.flags = event.flags;
        match event.kind.as_str() {
            "move" => {
                clean.dx = Some(delta(event.dx, MAX_MOVE)?);
                clean.dy = Some(delta(event.dy, MAX_MOVE)?);
            }
            "scroll" => {
                clean.dx = Some(delta(event.dx, MAX_SCROLL)?);
                clean.dy = Some(delta(event.dy, MAX_SCROLL)?);
            }
            "down" | "up" => clean.button = Some(button(Some(event.button.unwrap_or(0)))?),
            "key" | "flags" => {
                clean.key_code = Some(key_code(Some(event.key_code.unwrap_or(0)))?);
                clean.key_down = event.key_down;
            }
            _ => return None,
        }
        Some(clean)
    }
}

/// Mac virtual key codes, by US key position.
pub mod mac_keys {
    pub const COMMAND: i32 = 55;
    pub const SHIFT: i32 = 56;
    pub const CAPS_LOCK: i32 = 57;
    pub const OPTION: i32 = 58;
    pub const CONTROL: i32 = 59;
    pub const RIGHT_COMMAND: i32 = 54;
    pub const RIGHT_SHIFT: i32 = 60;
    pub const RIGHT_OPTION: i32 = 61;
    pub const RIGHT_CONTROL: i32 = 62;
    pub const FN: i32 = 63;
    pub const ESCAPE: i32 = 53;

    /// Modifier keys: they come as `flags`, never as keys.
    pub fn is_modifier(code: i32) -> bool {
        matches!(code, 54..=63)
    }

    /// Mac key codes and the Linux (evdev) key code at the same place on a US keyboard. Windows scan codes are the
    /// same numbers up to 88. The first pair for a Mac code is the one a Mac's key is pressed as here.
    #[rustfmt::skip]
    pub const EVDEV: &[(i32, u16)] = &[
        // Letters.
        (0, 30), (1, 31), (2, 32), (3, 33), (4, 35), (5, 34), (6, 44), (7, 45), (8, 46), (9, 47), (11, 48),
        (12, 16), (13, 17), (14, 18), (15, 19), (16, 21), (17, 20), (31, 24), (32, 22), (34, 23), (35, 25),
        (37, 38), (38, 36), (40, 37), (45, 49), (46, 50),
        // Digits.
        (18, 2), (19, 3), (20, 4), (21, 5), (23, 6), (22, 7), (26, 8), (28, 9), (25, 10), (29, 11),
        // Punctuation.
        (27, 12), (24, 13), (33, 26), (30, 27), (41, 39), (39, 40), (50, 41), (42, 43), (43, 51), (47, 52),
        (44, 53), (10, 86),
        // Editing and moving.
        (53, 1), (51, 14), (48, 15), (36, 28), (49, 57), (117, 111), (114, 110), (115, 102), (119, 107),
        (116, 104), (121, 109), (123, 105), (124, 106), (125, 108), (126, 103), (110, 127),
        // F1 to F20.
        (122, 59), (120, 60), (99, 61), (118, 62), (96, 63), (97, 64), (98, 65), (100, 66), (101, 67),
        (109, 68), (103, 87), (111, 88), (105, 183), (107, 184), (113, 185), (106, 186), (64, 187), (79, 188),
        (80, 189), (90, 190),
        // The keypad; the Mac's Clear is Num Lock.
        (82, 82), (83, 79), (84, 80), (85, 81), (86, 75), (87, 76), (88, 77), (89, 71), (91, 72), (92, 73),
        (65, 83), (67, 55), (69, 78), (75, 98), (78, 74), (76, 96), (81, 117), (71, 69),
        // Volume.
        (72, 115), (73, 114), (74, 113),
        // Modifiers, for the source.
        (59, 29), (56, 42), (60, 54), (58, 56), (57, 58), (62, 97), (61, 100), (55, 125), (54, 126),
        // JIS keys, for the source.
        (94, 89), (104, 92), (102, 94), (93, 124),
        // Print Screen and Pause as F13 and F15, Scroll Lock as F14, as a Mac keyboard on a PC.
        (105, 99), (113, 119), (107, 70),
    ];

    /// The Linux key code a Mac key is pressed as here, or None for a modifier or a key a PC doesn't have.
    pub fn to_evdev(code: i32) -> Option<u16> {
        if is_modifier(code) {
            return None;
        }
        EVDEV.iter().find(|(mac, _)| *mac == code).map(|(_, e)| *e)
    }

    /// The Mac key at a Linux key code's place, or None.
    pub fn from_evdev(code: u16) -> Option<i32> {
        EVDEV.iter().find(|(_, e)| *e == code).map(|(mac, _)| *mac)
    }
}

/// The Windows scan code (set 1) for a Linux key code, and whether it has the E0 prefix. None for the keys Windows
/// takes better by virtual key ([windows_vk]).
pub fn windows_scan(evdev: u16) -> Option<(u16, bool)> {
    Some(match evdev {
        // Num Lock comes with E0 from SendInput's point of view; Pause is posted by its virtual key.
        69 => (0x45, true),
        1..=88 => (evdev, false),
        89 => (0x73, false),
        92 => (0x79, false),
        94 => (0x7B, false),
        124 => (0x7D, false),
        96 => (0x1C, true),
        97 => (0x1D, true),
        98 => (0x35, true),
        99 => (0x37, true),
        100 => (0x38, true),
        102 => (0x47, true),
        103 => (0x48, true),
        104 => (0x49, true),
        105 => (0x4B, true),
        106 => (0x4D, true),
        107 => (0x4F, true),
        108 => (0x50, true),
        109 => (0x51, true),
        110 => (0x52, true),
        111 => (0x53, true),
        117 => (0x59, false),
        125 => (0x5B, true),
        126 => (0x5C, true),
        127 => (0x5D, true),
        183..=190 => (0x64 + (evdev - 183), false),
        _ => return None,
    })
}

/// The Windows virtual key for keys that have no dependable scan code: Pause and the volume keys.
pub fn windows_vk(evdev: u16) -> Option<u16> {
    Some(match evdev {
        119 => 0x13,
        113 => 0xAD,
        114 => 0xAE,
        115 => 0xAF,
        _ => return None,
    })
}

/// CGEventFlags bits.
pub mod mac_flags {
    pub const CAPS_LOCK: i64 = 0x10000;
    pub const SHIFT: i64 = 0x20000;
    pub const CONTROL: i64 = 0x40000;
    pub const OPTION: i64 = 0x80000;
    pub const COMMAND: i64 = 0x100000;
}

/// A PC modifier key, by its Linux key code (left side).
pub mod pc_mods {
    pub const CTRL: u16 = 29;
    pub const SHIFT: u16 = 42;
    pub const ALT: u16 = 56;
    pub const WIN: u16 = 125;
    pub const CAPS_LOCK: u16 = 58;
}

/// The PC modifier keys a Mac's [flags] hold. With [command_as_ctrl], Command is Ctrl, so Command-C copies here as on
/// the Mac; otherwise it's the Windows (Super) key. Control is always Ctrl, and Option is Alt.
pub fn modifier_keys(flags: i64, command_as_ctrl: bool) -> Vec<u16> {
    let mut keys = Vec::new();
    let mut add = |k: u16| {
        if !keys.contains(&k) {
            keys.push(k);
        }
    };
    if flags & mac_flags::SHIFT != 0 {
        add(pc_mods::SHIFT);
    }
    if flags & mac_flags::CONTROL != 0 {
        add(pc_mods::CTRL);
    }
    if flags & mac_flags::OPTION != 0 {
        add(pc_mods::ALT);
    }
    if flags & mac_flags::COMMAND != 0 {
        add(if command_as_ctrl {
            pc_mods::CTRL
        } else {
            pc_mods::WIN
        });
    }
    keys
}

/// What posts a Mac's input here: the pointer and keys of this PC, or a recorder in tests.
pub trait Desk {
    fn displays(&mut self) -> Vec<Rect>;
    fn pointer(&mut self) -> Option<Point>;
    fn move_to(&mut self, x: i32, y: i32);
    /// 0 left, 1 right, 2 middle, 3 back, 4 forward.
    fn button(&mut self, button: i32, down: bool);
    /// Wheel notches; positive scrolls down.
    fn wheel(&mut self, notches: i32);
    /// Positive scrolls right.
    fn hwheel(&mut self, notches: i32);
    /// A key by its Linux key code (US position).
    fn key(&mut self, evdev: u16, down: bool);
}

/// Scroll pixels from a Mac per wheel notch here.
pub const PIXELS_PER_NOTCH: f64 = 24.0;

/// This PC used from a Mac. The Mac sends `remote.enter` with the edge where the pointer appears here, then
/// `remote.input`; pushing the pointer twice past that edge here sends `remote.leave` and hands control back.
/// Anything held (keys, buttons, modifiers) is let go when control ends, however it ends. Each call returns the
/// messages to send, with the device each goes to.
#[derive(Default)]
pub struct Target {
    controller: Option<String>,
    home: Option<Edge>,
    buttons: Vec<i32>,
    keys: Vec<u16>,
    modifiers: Vec<u16>,
    pushes: u32,
    rest: (f64, f64),
    scroll_rest: (f64, f64),
    /// Set once the Mac in control pings; an older Mac that never does isn't timed out.
    pinging: bool,
    /// Milliseconds when anything last came from the Mac in control.
    last_heard: i64,
}

pub type Outgoing = Vec<(String, Envelope)>;

/// Held keys and buttons go up after this long with nothing from the Mac, once it pings.
pub const STALE_MS: i64 = 2_000;

impl Target {
    pub fn controller(&self) -> Option<&str> {
        self.controller.as_deref()
    }

    pub fn holding(&self) -> bool {
        !self.buttons.is_empty() || !self.keys.is_empty() || !self.modifiers.is_empty()
    }

    pub fn enter(
        &mut self,
        peer: &str,
        edge: Edge,
        at: f64,
        now: i64,
        desk: &mut dyn Desk,
    ) -> Outgoing {
        let mut out = Vec::new();
        if let Some(other) = self.controller.as_deref().filter(|c| *c != peer) {
            out.push((other.to_string(), Envelope::new(msg::REMOTE_EXIT)));
        }
        self.release_held(desk);
        self.controller = Some(peer.to_string());
        self.pinging = false;
        self.home = Some(edge);
        self.pushes = 0;
        self.last_heard = now;
        if let Some(display) = edges::outermost(edge, &desk.displays()) {
            let p = edges::point(edge, display, at, 2);
            desk.move_to(p.x, p.y);
        }
        log::info!("REMOTE_ENTER {}", edge.wire());
        out
    }

    /// A `remote.input` from [peer]; dropped unless it's the Mac in control.
    pub fn input(
        &mut self,
        event: &RemoteEvent,
        peer: &str,
        now: i64,
        command_as_ctrl: bool,
        desk: &mut dyn Desk,
    ) -> Outgoing {
        if self.controller.as_deref() != Some(peer) {
            return Vec::new();
        }
        self.last_heard = now;
        let Some(clean) = limits::sanitize(event) else {
            return Vec::new();
        };
        let flags = clean.flags.unwrap_or(0);
        match clean.kind.as_str() {
            "move" => return self.moved(clean.dx.unwrap_or(0.0), clean.dy.unwrap_or(0.0), desk),
            "down" => self.button(clean.button.unwrap_or(0), true, desk),
            "up" => self.button(clean.button.unwrap_or(0), false, desk),
            "scroll" => self.scroll(clean.dx.unwrap_or(0.0), clean.dy.unwrap_or(0.0), desk),
            "key" => {
                self.sync_modifiers(flags, command_as_ctrl, desk);
                self.key(
                    clean.key_code.unwrap_or(0),
                    clean.key_down.unwrap_or(true),
                    desk,
                );
            }
            "flags" => {
                // Caps Lock toggles on the Mac with each press, and comes as one flags change: one tap here.
                if clean.key_code == Some(mac_keys::CAPS_LOCK) {
                    desk.key(pc_mods::CAPS_LOCK, true);
                    desk.key(pc_mods::CAPS_LOCK, false);
                }
                self.sync_modifiers(flags, command_as_ctrl, desk);
            }
            _ => {}
        }
        Vec::new()
    }

    /// Control ends: the Mac said so, or (with [notify]) it's ended here and the Mac is told.
    pub fn release(&mut self, notify: bool, desk: &mut dyn Desk) -> Outgoing {
        let Some(peer) = self.controller.take() else {
            return Vec::new();
        };
        self.release_held(desk);
        log::info!("REMOTE_RELEASED");
        if notify {
            vec![(peer, Envelope::new(msg::REMOTE_EXIT))]
        } else {
            Vec::new()
        }
    }

    /// [peer] disconnected, was unpaired, or sent `remote.exit`.
    pub fn gone(&mut self, peer: &str, desk: &mut dyn Desk) {
        if self.controller.as_deref() == Some(peer) {
            self.release(false, desk);
        }
    }

    /// Anything else from [peer]: the Mac is still there. [ping]: it's a `ping`, so this Mac is timed out.
    pub fn heard(&mut self, peer: &str, ping: bool, now: i64) {
        if self.controller.as_deref() == Some(peer) {
            self.last_heard = now;
            self.pinging |= ping;
        }
    }

    /// Lets go of what's held when nothing came from the Mac for [STALE_MS]: its Wi-Fi went away mid-press, and the
    /// connection itself may take a minute to time out. Control stays with the Mac. True when something was let go.
    pub fn check_stale(&mut self, now: i64, desk: &mut dyn Desk) -> bool {
        if self.controller.is_none()
            || !self.pinging
            || !self.holding()
            || now - self.last_heard < STALE_MS
        {
            return false;
        }
        log::info!("REMOTE_STALE released held input");
        self.release_held(desk);
        true
    }

    fn release_held(&mut self, desk: &mut dyn Desk) {
        for b in std::mem::take(&mut self.buttons) {
            desk.button(b, false);
        }
        for k in std::mem::take(&mut self.keys) {
            desk.key(k, false);
        }
        for k in std::mem::take(&mut self.modifiers) {
            desk.key(k, false);
        }
        self.rest = (0.0, 0.0);
        self.scroll_rest = (0.0, 0.0);
    }

    fn moved(&mut self, dx: f64, dy: f64, desk: &mut dyn Desk) -> Outgoing {
        let Some(from) = desk.pointer() else {
            return Vec::new();
        };
        let displays = desk.displays();
        let Some(home) = self.home else {
            return Vec::new();
        };
        // Pushing past the edge facing the Mac sends the pointer home.
        let hit = if home.pushes(dx, dy) {
            edges::hit(from, home, &displays)
        } else {
            None
        };
        if let Some((_, at)) = hit {
            self.pushes += 1;
            if self.pushes >= 2 {
                let Some(peer) = self.controller.take() else {
                    return Vec::new();
                };
                self.release_held(desk);
                self.pushes = 0;
                let mut leave = Envelope::new(msg::REMOTE_LEAVE);
                let mut event = RemoteEvent::new("leave");
                event.edge = Some(home.wire().into());
                event.at = Some(at);
                leave.remote = Some(event);
                log::info!("REMOTE_LEAVE {}", home.wire());
                return vec![(peer, leave)];
            }
        } else {
            self.pushes = 0;
        }
        // Slow moves come in fractions of a pixel; the rest waits for the next one.
        self.rest.0 += dx;
        self.rest.1 += dy;
        let (sx, sy) = (self.rest.0.round(), self.rest.1.round());
        self.rest.0 -= sx;
        self.rest.1 -= sy;
        if sx == 0.0 && sy == 0.0 {
            return Vec::new();
        }
        let to = edges::keep_on_displays(
            Point::new(from.x + sx as i32, from.y + sy as i32),
            from,
            &displays,
        );
        desk.move_to(to.x, to.y);
        Vec::new()
    }

    fn button(&mut self, number: i32, down: bool, desk: &mut dyn Desk) {
        if down {
            if !self.buttons.contains(&number) {
                self.buttons.push(number);
            }
        } else if let Some(i) = self.buttons.iter().position(|b| *b == number) {
            self.buttons.remove(i);
        } else {
            return;
        }
        desk.button(number, down);
    }

    fn scroll(&mut self, dx: f64, dy: f64, desk: &mut dyn Desk) {
        // Pixels from the Mac, up as positive.
        self.scroll_rest.1 -= dy;
        self.scroll_rest.0 -= dx;
        let notches = (self.scroll_rest.1 / PIXELS_PER_NOTCH).trunc();
        if notches != 0.0 {
            desk.wheel(notches as i32);
            self.scroll_rest.1 -= notches * PIXELS_PER_NOTCH;
        }
        let side = (self.scroll_rest.0 / PIXELS_PER_NOTCH).trunc();
        if side != 0.0 {
            desk.hwheel(side as i32);
            self.scroll_rest.0 -= side * PIXELS_PER_NOTCH;
        }
    }

    fn key(&mut self, code: i32, down: bool, desk: &mut dyn Desk) {
        let Some(key) = mac_keys::to_evdev(code) else {
            return;
        };
        if down {
            if !self.keys.contains(&key) {
                self.keys.push(key);
            }
            desk.key(key, true);
        } else if let Some(i) = self.keys.iter().position(|k| *k == key) {
            self.keys.remove(i);
            desk.key(key, false);
        }
    }

    /// Presses and lets go of modifier keys until they match what the Mac holds.
    fn sync_modifiers(&mut self, flags: i64, command_as_ctrl: bool, desk: &mut dyn Desk) {
        let wanted = modifier_keys(flags, command_as_ctrl);
        for k in self.modifiers.iter().filter(|k| !wanted.contains(k)) {
            desk.key(*k, false);
        }
        for k in wanted.iter().filter(|k| !self.modifiers.contains(k)) {
            desk.key(*k, true);
        }
        self.modifiers = wanted;
    }
}

/// The paired Mac chosen for this PC's own mouse and keyboard, as the settings see it.
pub struct ChosenMac<'a> {
    pub name: &'a str,
    pub connected: bool,
    /// Its `info.remoteControl`: "Let paired computers use their mouse and keyboard here" is on there.
    pub allows: bool,
}

/// What the settings say under "Use this PC's mouse and keyboard on a Mac", and whether it's ready to go.
pub fn source_status(
    mac: Option<ChosenMac>,
    any_mac: bool,
    edge: Edge,
    win_key: &str,
) -> (String, bool) {
    let Some(mac) = mac else {
        return if any_mac {
            ("Choose the Mac.".into(), false)
        } else {
            (
                "Pair a Mac first: turn on Other computers in DyskLink on the Mac, then pair it here.".into(),
                false,
            )
        };
    };
    if !mac.connected {
        return (format!("{} isn't connected.", mac.name), false);
    }
    if !mac.allows {
        return (
            format!(
                "On {}, turn on \"Let paired computers use their mouse and keyboard here\" in DyskLink, Advanced, Other computers (it needs Accessibility there). Update DyskLink on the Mac if it isn't there.",
                mac.name
            ),
            false,
        );
    }
    (
        format!(
            "Push the pointer twice past the {} edge to move onto {}. To come home, push it back past the same edge on the Mac, or press Ctrl+Alt+{win_key} (or Ctrl+Alt+Shift+Escape). If the Mac stops answering for 2 seconds, this PC takes its mouse and keyboard back.",
            edge.wire(),
            mac.name
        ),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A desk with two displays side by side that records what's posted.
    #[derive(Default)]
    pub(crate) struct FakeDesk {
        pub at: Option<Point>,
        pub log: Vec<String>,
    }

    impl Desk for FakeDesk {
        fn displays(&mut self) -> Vec<Rect> {
            vec![Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1280, 1024)]
        }
        fn pointer(&mut self) -> Option<Point> {
            self.at
        }
        fn move_to(&mut self, x: i32, y: i32) {
            self.at = Some(Point::new(x, y));
        }
        fn button(&mut self, button: i32, down: bool) {
            self.log.push(format!("button {button} {down}"));
        }
        fn wheel(&mut self, notches: i32) {
            self.log.push(format!("wheel {notches}"));
        }
        fn hwheel(&mut self, notches: i32) {
            self.log.push(format!("hwheel {notches}"));
        }
        fn key(&mut self, evdev: u16, down: bool) {
            self.log.push(format!("key {evdev} {down}"));
        }
    }

    fn input(kind: &str) -> RemoteEvent {
        RemoteEvent::new(kind)
    }

    #[test]
    fn edges_follow_the_macs_math() {
        let displays = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1280, 1024)];
        // The inner edge between the two never counts.
        assert_eq!(
            edges::hit(Point::new(1919, 500), Edge::Right, &displays),
            None
        );
        let (d, at) = edges::hit(Point::new(3199, 512), Edge::Right, &displays).unwrap();
        assert_eq!(d.x, 1920);
        assert!((at - 0.5).abs() < 0.01);
        assert_eq!(edges::outermost(Edge::Right, &displays).unwrap().x, 1920);
        assert_eq!(edges::outermost(Edge::Left, &displays).unwrap().x, 0);
        assert_eq!(
            edges::point(Edge::Left, displays[0], 0.0, 2),
            Point::new(2, 0)
        );
        assert_eq!(
            edges::keep_on_displays(Point::new(3300, 1100), Point::new(3100, 1000), &displays),
            Point::new(3199, 1023)
        );
        assert_eq!(Edge::of("top"), Some(Edge::Top));
        assert_eq!(Edge::Left.opposite(), Edge::Right);
    }

    #[test]
    fn numbers_are_checked() {
        let mut e = input("move");
        e.dx = Some(9e9);
        assert_eq!(limits::sanitize(&e).unwrap().dx, Some(4000.0));
        e.dx = Some(f64::NAN);
        assert_eq!(limits::sanitize(&e), None);
        let mut k = input("key");
        k.key_code = Some(128);
        assert_eq!(limits::sanitize(&k), None);
        let mut b = input("down");
        b.button = Some(32);
        assert_eq!(limits::sanitize(&b), None);
        assert_eq!(limits::sanitize(&input("teleport")), None);
        assert_eq!(limits::fraction(Some(f64::INFINITY)), 0.5);
        assert_eq!(limits::fraction(Some(2.0)), 1.0);
    }

    #[test]
    fn keys_map_by_position() {
        assert_eq!(mac_keys::to_evdev(0), Some(30), "A");
        assert_eq!(mac_keys::to_evdev(12), Some(16), "Q");
        assert_eq!(mac_keys::to_evdev(50), Some(41), "`");
        assert_eq!(mac_keys::to_evdev(105), Some(183), "F13");
        assert_eq!(mac_keys::to_evdev(55), None, "Command is a flag");
        assert_eq!(mac_keys::from_evdev(30), Some(0));
        assert_eq!(mac_keys::from_evdev(125), Some(mac_keys::COMMAND));
        // Every letter and digit both ways.
        for (mac, evdev) in mac_keys::EVDEV.iter().take(36) {
            assert_eq!(mac_keys::to_evdev(*mac), Some(*evdev));
            assert_eq!(mac_keys::from_evdev(*evdev), Some(*mac));
        }
        assert_eq!(
            modifier_keys(mac_flags::COMMAND | mac_flags::SHIFT, true),
            vec![pc_mods::SHIFT, pc_mods::CTRL]
        );
        assert_eq!(modifier_keys(mac_flags::COMMAND, false), vec![pc_mods::WIN]);
        assert_eq!(
            modifier_keys(mac_flags::COMMAND | mac_flags::CONTROL, true),
            vec![pc_mods::CTRL]
        );
    }

    #[test]
    fn the_settings_say_what_the_mac_needs() {
        let mac = |connected, allows| {
            Some(ChosenMac {
                name: "Air",
                connected,
                allows,
            })
        };
        assert!(source_status(None, false, Edge::Right, "Windows")
            .0
            .starts_with("Pair a Mac"));
        assert_eq!(
            source_status(None, true, Edge::Right, "Windows").0,
            "Choose the Mac."
        );
        assert_eq!(
            source_status(mac(false, false), true, Edge::Right, "Windows").0,
            "Air isn't connected."
        );
        assert!(
            source_status(mac(true, false), true, Edge::Right, "Windows")
                .0
                .contains("Let paired computers use their mouse and keyboard here")
        );
        let (text, ready) = source_status(mac(true, true), true, Edge::Left, "Super");
        assert!(ready);
        assert!(text.contains("left edge") && text.contains("Ctrl+Alt+Super"));
    }

    #[test]
    fn every_mac_key_has_a_windows_key() {
        for (mac, evdev) in mac_keys::EVDEV {
            assert!(
                windows_scan(*evdev).is_some() || windows_vk(*evdev).is_some(),
                "Mac {mac} (evdev {evdev})"
            );
        }
        assert_eq!(windows_scan(30), Some((0x1E, false)), "A");
        assert_eq!(windows_scan(105), Some((0x4B, true)), "left arrow");
        assert_eq!(windows_scan(183), Some((0x64, false)), "F13");
        assert_eq!(windows_vk(119), Some(0x13), "Pause");
    }

    #[test]
    fn a_mac_moves_types_and_leaves() {
        let mut desk = FakeDesk::default();
        let mut target = Target::default();
        // The Mac sits left of this PC: the pointer appears at the left edge.
        assert!(target
            .enter("mac", Edge::Left, 0.5, 0, &mut desk)
            .is_empty());
        assert_eq!(desk.at, Some(Point::new(2, 540)));
        assert_eq!(target.controller(), Some("mac"));
        // Another device's input is dropped.
        let mut m = input("move");
        m.dx = Some(10.4);
        m.dy = Some(0.3);
        target.input(&m, "other", 0, true, &mut desk);
        assert_eq!(desk.at, Some(Point::new(2, 540)));
        target.input(&m, "mac", 0, true, &mut desk);
        assert_eq!(desk.at, Some(Point::new(12, 540)), "fractions wait");
        target.input(&m, "mac", 0, true, &mut desk);
        assert_eq!(desk.at, Some(Point::new(23, 541)));

        // Command-C is Ctrl+C; the release comes back as the flags clear.
        let mut c = input("key");
        c.key_code = Some(8);
        c.key_down = Some(true);
        c.flags = Some(mac_flags::COMMAND);
        target.input(&c, "mac", 0, true, &mut desk);
        c.key_down = Some(false);
        target.input(&c, "mac", 0, true, &mut desk);
        let mut f = input("flags");
        f.key_code = Some(mac_keys::COMMAND);
        f.flags = Some(0);
        target.input(&f, "mac", 0, true, &mut desk);
        assert_eq!(
            desk.log,
            ["key 29 true", "key 46 true", "key 46 false", "key 29 false"]
        );
        desk.log.clear();

        // Scroll: 24 pixels a notch, up from the Mac is up here.
        let mut s = input("scroll");
        s.dy = Some(-50.0);
        target.input(&s, "mac", 0, true, &mut desk);
        assert_eq!(desk.log, ["wheel 2"]);
        desk.log.clear();

        // Held when the Mac goes quiet: let go after 2 s, once it pings.
        let mut down = input("down");
        down.button = Some(0);
        target.input(&down, "mac", 0, true, &mut desk);
        assert!(
            !target.check_stale(5_000, &mut desk),
            "a Mac that never pinged isn't timed out"
        );
        target.heard("mac", true, 5_000);
        assert!(!target.check_stale(6_000, &mut desk));
        assert!(target.check_stale(7_001, &mut desk));
        assert_eq!(desk.log, ["button 0 true", "button 0 false"]);
        desk.log.clear();

        // Two pushes past the left edge: remote.leave with where along it, and everything let go.
        target.input(&down, "mac", 8_000, true, &mut desk);
        desk.at = Some(Point::new(0, 270));
        let mut left = input("move");
        left.dx = Some(-5.0);
        assert!(target
            .input(&left, "mac", 8_000, true, &mut desk)
            .is_empty());
        let out = target.input(&left, "mac", 8_000, true, &mut desk);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "mac");
        assert_eq!(out[0].1.kind, msg::REMOTE_LEAVE);
        let leave = out[0].1.remote.as_ref().unwrap();
        assert_eq!(leave.edge.as_deref(), Some("left"));
        assert!((leave.at.unwrap() - 0.25).abs() < 0.01);
        assert_eq!(target.controller(), None);
        assert_eq!(desk.log, ["button 0 true", "button 0 false"]);
    }

    #[test]
    fn control_ends_with_everything_let_go() {
        let mut desk = FakeDesk::default();
        let mut target = Target::default();
        target.enter("mac", Edge::Right, 0.0, 0, &mut desk);
        assert_eq!(
            desk.at,
            Some(Point::new(3197, 0)),
            "the outermost display on the right"
        );
        let mut k = input("key");
        k.key_code = Some(0);
        k.key_down = Some(true);
        k.flags = Some(mac_flags::SHIFT);
        target.input(&k, "mac", 0, false, &mut desk);
        // A second Mac taking over tells the first.
        let out = target.enter("mac2", Edge::Left, 0.5, 0, &mut desk);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "mac");
        assert_eq!(out[0].1.kind, msg::REMOTE_EXIT);
        assert!(desk
            .log
            .ends_with(&["key 30 false".to_string(), "key 42 false".to_string()]));
        // Turning it off here tells the Mac in control.
        let out = target.release(true, &mut desk);
        assert_eq!(out[0].0, "mac2");
        assert_eq!(target.controller(), None);
        assert!(target.release(true, &mut desk).is_empty());
        // Caps Lock is one tap per change.
        target.enter("mac", Edge::Left, 0.5, 0, &mut desk);
        desk.log.clear();
        let mut caps = input("flags");
        caps.key_code = Some(mac_keys::CAPS_LOCK);
        caps.flags = Some(mac_flags::CAPS_LOCK);
        target.input(&caps, "mac", 0, true, &mut desk);
        assert_eq!(desk.log, ["key 58 true", "key 58 false"]);
        target.gone("mac", &mut desk);
        assert_eq!(target.controller(), None);
    }
}
