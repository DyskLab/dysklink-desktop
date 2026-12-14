//! This PC's own mouse and keyboard on a Mac (`pc-shared-input-source`). Pushing the pointer twice past the edge
//! chosen for the Mac sends `remote.enter`, then everything goes to the Mac as `remote.input` (exactly what a Mac
//! sends) until the Mac says `remote.leave`, or Ctrl+Alt+Win (or Ctrl+Alt+Shift+Escape) is pressed here. The capture
//! itself is a [CaptureBackend]: low-level hooks on Windows, XInput2 and grabs on X11. Everything here is plain logic,
//! tested with a fake backend.
//!
//! Safety: input that's swallowed here is only ever swallowed while the Mac answers. Control ends (and the hooks stop
//! swallowing) on no answer for 2 s, on the disconnect, the switch going off, the Mac turning its own switch off, a
//! failure anywhere, a hook Windows silently removed, and on quit. Keys and buttons pressed on the Mac get their
//! release sent to it, and keys pressed before crossing get their release here, so nothing stays down on either side.

use super::{edges, limits, mac_flags, mac_keys, Edge, Point, Rect};
use crate::proto::{msg, Envelope, RemoteEvent};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// PC keys to Mac virtual key codes, by US position, from Windows scan codes or Linux (evdev, X11) key codes.
pub mod pc_keys {
    use super::mac_keys::*;

    /// AltGr's fake left Ctrl on Windows: swallowed with AltGr, never sent.
    pub const IGNORE: i32 = -2;

    /// Scan code set 1 without the E0 prefix. Linux key codes 1 to 88 are the same numbers.
    #[rustfmt::skip]
    fn base(scan: u32) -> Option<i32> {
        Some(match scan {
            0x01 => 53, 0x02 => 18, 0x03 => 19, 0x04 => 20, 0x05 => 21, 0x06 => 23, 0x07 => 22, 0x08 => 26,
            0x09 => 28, 0x0A => 25, 0x0B => 29, 0x0C => 27, 0x0D => 24, 0x0E => 51, 0x0F => 48,
            0x10 => 12, 0x11 => 13, 0x12 => 14, 0x13 => 15, 0x14 => 17, 0x15 => 16, 0x16 => 32, 0x17 => 34,
            0x18 => 31, 0x19 => 35, 0x1A => 33, 0x1B => 30, 0x1C => 36, 0x1D => CONTROL,
            0x1E => 0, 0x1F => 1, 0x20 => 2, 0x21 => 3, 0x22 => 5, 0x23 => 4, 0x24 => 38, 0x25 => 40, 0x26 => 37,
            0x27 => 41, 0x28 => 39, 0x29 => 50, 0x2A => SHIFT, 0x2B => 42,
            0x2C => 6, 0x2D => 7, 0x2E => 8, 0x2F => 9, 0x30 => 11, 0x31 => 45, 0x32 => 46, 0x33 => 43, 0x34 => 47,
            0x35 => 44, 0x36 => RIGHT_SHIFT, 0x37 => 67, 0x38 => OPTION, 0x39 => 49, 0x3A => CAPS_LOCK,
            // F1 to F10.
            0x3B => 122, 0x3C => 120, 0x3D => 99, 0x3E => 118, 0x3F => 96, 0x40 => 97, 0x41 => 98, 0x42 => 100,
            0x43 => 101, 0x44 => 109,
            // Num Lock is the Mac's Clear; Scroll Lock is F14.
            0x45 => 71, 0x46 => 107,
            // The keypad.
            0x47 => 89, 0x48 => 91, 0x49 => 92, 0x4A => 78, 0x4B => 86, 0x4C => 87, 0x4D => 88, 0x4E => 69,
            0x4F => 83, 0x50 => 84, 0x51 => 85, 0x52 => 82, 0x53 => 65,
            // The key left of Z on ISO keyboards, F11, F12.
            0x56 => 10, 0x57 => 103, 0x58 => 111,
            _ => return None,
        })
    }

    /// Windows: scan codes past F12, without the E0 prefix.
    #[rustfmt::skip]
    fn windows_extra(scan: u32) -> Option<i32> {
        Some(match scan {
            0x64 => 105, 0x65 => 107, 0x66 => 113, 0x67 => 106, 0x68 => 64, 0x69 => 79, 0x6A => 80, 0x6B => 90,
            // JIS: Ro, Yen, Henkan (Kana), Muhenkan (Eisu), Katakana.
            0x73 => 94, 0x7D => 93, 0x79 => 104, 0x7B => 102, 0x70 => 104,
            _ => return None,
        })
    }

    /// Windows: scan codes with the E0 prefix.
    #[rustfmt::skip]
    fn windows_extended(scan: u32) -> Option<i32> {
        Some(match scan {
            0x1C => 76, 0x1D => RIGHT_CONTROL, 0x35 => 75, 0x37 => 105, 0x38 => RIGHT_OPTION,
            0x47 => 115, 0x48 => 126, 0x49 => 116, 0x4B => 123, 0x4D => 124, 0x4F => 119, 0x50 => 125, 0x51 => 121,
            0x52 => 114, 0x53 => 117, 0x5B => COMMAND, 0x5C => RIGHT_COMMAND, 0x5D => 110,
            0x20 => 74, 0x2E => 73, 0x30 => 72,
            _ => return None,
        })
    }

    /// Linux key codes past 88.
    #[rustfmt::skip]
    fn evdev_extra(code: u32) -> Option<i32> {
        Some(match code {
            89 => 94, 92 => 104, 94 => 102, 96 => 76, 97 => RIGHT_CONTROL, 98 => 75, 99 => 105,
            100 => RIGHT_OPTION, 102 => 115, 103 => 126, 104 => 116, 105 => 123, 106 => 124, 107 => 119,
            108 => 125, 109 => 121, 110 => 114, 111 => 117, 113 => 74, 114 => 73, 115 => 72, 117 => 81, 119 => 113,
            124 => 93, 125 => COMMAND, 126 => RIGHT_COMMAND, 127 => 110,
            183 => 105, 184 => 107, 185 => 113, 186 => 106, 187 => 64, 188 => 79, 189 => 80, 190 => 90,
            _ => return None,
        })
    }

    /// Virtual keys, for events without a scan code (some injected ones and odd keyboards).
    #[rustfmt::skip]
    fn windows_vk(vk: u32) -> Option<i32> {
        const LETTERS: &[(u8, i32)] = &[
            (b'A', 0), (b'S', 1), (b'D', 2), (b'F', 3), (b'H', 4), (b'G', 5), (b'Z', 6), (b'X', 7), (b'C', 8),
            (b'V', 9), (b'B', 11), (b'Q', 12), (b'W', 13), (b'E', 14), (b'R', 15), (b'Y', 16), (b'T', 17),
            (b'O', 31), (b'U', 32), (b'I', 34), (b'P', 35), (b'L', 37), (b'J', 38), (b'K', 40), (b'N', 45),
            (b'M', 46),
        ];
        const DIGITS: [i32; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
        if let Some((_, mac)) = LETTERS.iter().find(|(c, _)| *c as u32 == vk) {
            return Some(*mac);
        }
        if (0x30..=0x39).contains(&vk) {
            return Some(DIGITS[(vk - 0x30) as usize]);
        }
        Some(match vk {
            0x08 => 51, 0x09 => 48, 0x0D => 36, 0x1B => 53, 0x20 => 49,
            0x21 => 116, 0x22 => 121, 0x23 => 119, 0x24 => 115, 0x25 => 123, 0x26 => 126, 0x27 => 124, 0x28 => 125,
            0x2D => 114, 0x2E => 117,
            0x10 | 0xA0 => SHIFT, 0xA1 => RIGHT_SHIFT,
            0x11 | 0xA2 => CONTROL, 0xA3 => RIGHT_CONTROL,
            0x12 | 0xA4 => OPTION, 0xA5 => RIGHT_OPTION,
            0x5B => COMMAND, 0x5C => RIGHT_COMMAND, 0x14 => CAPS_LOCK,
            0xAD => 74, 0xAE => 73, 0xAF => 72,
            _ => return None,
        })
    }

    pub fn from_scancode(scan: u32, extended: bool) -> Option<i32> {
        if extended {
            windows_extended(scan)
        } else {
            base(scan).or_else(|| windows_extra(scan))
        }
    }

    /// A Linux key code (as in linux/input-event-codes.h).
    pub fn from_evdev(code: u32) -> Option<i32> {
        if (1..=88).contains(&code) {
            base(code)
        } else {
            evdev_extra(code)
        }
    }

    /// An X11 key code: the Linux one plus 8 under evdev and libinput.
    pub fn from_x11(keycode: u32) -> Option<i32> {
        keycode.checked_sub(8).and_then(from_evdev)
    }

    /// From a KBDLLHOOKSTRUCT: Windows reports Num Lock as E0 45 and Pause as 45, the other way round from the scan
    /// codes.
    pub fn from_windows(vk: u32, scan: u32, extended: bool) -> Option<i32> {
        match () {
            _ if vk == 0x90 => Some(71),
            _ if vk == 0x13 => Some(113),
            _ if scan == 0x21D => Some(IGNORE),
            _ if scan != 0 => from_scancode(scan & 0xFF, extended).or_else(|| windows_vk(vk)),
            _ => windows_vk(vk),
        }
    }
}

/// Mac modifier keys and CGEventFlags, as this PC sends them.
pub mod source_keys {
    use super::mac_flags;
    use super::mac_keys::*;

    /// With [ctrl_as_command], Ctrl is Command and the Windows (Super) key is Control: the target's Command-as-Ctrl
    /// turned round.
    pub fn swap(mac: i32, ctrl_as_command: bool) -> i32 {
        if !ctrl_as_command {
            return mac;
        }
        match mac {
            CONTROL => COMMAND,
            RIGHT_CONTROL => RIGHT_COMMAND,
            COMMAND => CONTROL,
            RIGHT_COMMAND => RIGHT_CONTROL,
            other => other,
        }
    }

    /// The flags for the modifier keys held on the Mac's side, with the left and right bits a Mac's own keyboard sets.
    pub fn flags<'a>(held: impl IntoIterator<Item = &'a i32>, caps_lock: bool) -> i64 {
        let mut flags = if caps_lock { mac_flags::CAPS_LOCK } else { 0 };
        for key in held {
            flags |= match *key {
                SHIFT => mac_flags::SHIFT | 0x2,
                RIGHT_SHIFT => mac_flags::SHIFT | 0x4,
                CONTROL => mac_flags::CONTROL | 0x1,
                RIGHT_CONTROL => mac_flags::CONTROL | 0x2000,
                OPTION => mac_flags::OPTION | 0x20,
                RIGHT_OPTION => mac_flags::OPTION | 0x40,
                COMMAND => mac_flags::COMMAND | 0x8,
                RIGHT_COMMAND => mac_flags::COMMAND | 0x10,
                _ => 0,
            };
        }
        flags
    }
}

/// Ctrl+Alt+Win, or Ctrl+Alt+Shift+Escape, brings the pointer home at once, by the PC keys' own names.
pub mod escape_combo {
    use super::mac_keys::*;

    fn ctrl(k: &i32) -> bool {
        matches!(*k, CONTROL | RIGHT_CONTROL)
    }
    fn alt(k: &i32) -> bool {
        matches!(*k, OPTION | RIGHT_OPTION)
    }
    fn win(k: &i32) -> bool {
        matches!(*k, COMMAND | RIGHT_COMMAND)
    }
    fn shift(k: &i32) -> bool {
        matches!(*k, SHIFT | RIGHT_SHIFT)
    }

    /// [held]: the PC keys down now, as Mac codes before any swap, with [pressed] (just going down) among them.
    pub fn matches(held: &[i32], pressed: i32) -> bool {
        if !held.iter().any(ctrl) || !held.iter().any(alt) {
            return false;
        }
        if ctrl(&pressed) || alt(&pressed) || win(&pressed) {
            return held.iter().any(win);
        }
        pressed == ESCAPE && held.iter().any(shift)
    }
}

/// What the hook does with one event, decided on the hook's own thread before anything is swallowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// This PC sees it.
    Pass,
    /// It goes to the Mac, and this PC doesn't see it.
    Forward,
    /// Nobody sees it.
    Swallow,
    /// The escape combo: control ends at once; the key itself stays swallowed, and so does its release.
    Escape,
}

impl Verdict {
    pub fn swallow(self) -> bool {
        self != Verdict::Pass
    }
    pub fn forward(self) -> bool {
        self == Verdict::Forward
    }
}

#[derive(Default)]
struct Held {
    keys: Vec<i32>,
    remote_keys: HashSet<i32>,
    remote_buttons: HashSet<i32>,
}

/// The fast part, on the hook thread: whether input is swallowed now, and where each key and button went down, so its
/// release goes to the same side. A key held here before crossing is let go here, and one pressed on the Mac is
/// swallowed here when it's let go after coming home, so neither side is left with a key down.
#[derive(Default)]
pub struct InputGate {
    crossed: AtomicBool,
    held: Mutex<Held>,
}

impl InputGate {
    /// For key codes the Mac doesn't have: this plus the PC's own code.
    pub const UNKNOWN_BASE: i32 = 1000;

    pub fn crossed(&self) -> bool {
        self.crossed.load(Ordering::SeqCst)
    }

    pub fn set_crossed(&self, on: bool) {
        self.crossed.store(on, Ordering::SeqCst);
    }

    /// [id]: the Mac key code, or [UNKNOWN_BASE] plus the PC's own code for a key the Mac doesn't have.
    pub fn key(&self, id: i32, down: bool) -> Verdict {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if down {
            if !held.keys.contains(&id) {
                held.keys.push(id);
            }
            if !self.crossed() {
                return if held.remote_keys.contains(&id) {
                    Verdict::Swallow
                } else {
                    Verdict::Pass
                };
            }
            held.remote_keys.insert(id);
            if escape_combo::matches(&held.keys, id) {
                self.set_crossed(false);
                return Verdict::Escape;
            }
            return Verdict::Forward;
        }
        held.keys.retain(|k| *k != id);
        if !held.remote_keys.remove(&id) {
            return Verdict::Pass;
        }
        if self.crossed() {
            Verdict::Forward
        } else {
            Verdict::Swallow
        }
    }

    pub fn button(&self, button: i32, down: bool) -> Verdict {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if down {
            if !self.crossed() {
                return Verdict::Pass;
            }
            held.remote_buttons.insert(button);
            return Verdict::Forward;
        }
        if !held.remote_buttons.remove(&button) {
            return Verdict::Pass;
        }
        if self.crossed() {
            Verdict::Forward
        } else {
            Verdict::Swallow
        }
    }

    /// Pointer moves and the wheel.
    pub fn motion(&self) -> Verdict {
        if self.crossed() {
            Verdict::Forward
        } else {
            Verdict::Pass
        }
    }

    /// Keys held down on this PC now, by the gate's count.
    pub fn held(&self) -> Vec<i32> {
        self.held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys
            .clone()
    }
}

/// What a hook saw, queued from the hook thread to the worker.
#[derive(Clone, Debug, PartialEq)]
pub enum HookEvent {
    /// Not crossed: [x], [y] where the pointer goes, and [dx], [dy] how it moved. Crossed: [dx], [dy] from where the
    /// pointer is held. Both in this PC's pixels.
    Motion {
        x: i32,
        y: i32,
        dx: f64,
        dy: f64,
        forward: bool,
    },
    /// 0 left, 1 right, 2 middle, 3 and 4 back and forward, as a Mac numbers them.
    Button {
        button: i32,
        down: bool,
        forward: bool,
    },
    /// Wheel notches: [dy] positive turned away from you (scrolls up), [dx] positive to the right.
    Wheel {
        dx: f64,
        dy: f64,
        forward: bool,
    },
    /// [mac]: the Mac key code (before Ctrl and Command change places), or None for a key a Mac doesn't have.
    Key {
        mac: Option<i32>,
        down: bool,
        forward: bool,
    },
    Escape,
    /// A test input from [CaptureBackend::probe] came through this hook.
    Probe(&'static str),
    Failed(String),
}

pub type Sink = Arc<dyn Fn(HookEvent) + Send + Sync>;

/// What watches and holds this PC's input. Windows hooks and X11 grabs in the app; a fake in tests.
pub trait CaptureBackend: Send {
    /// The monitors, in the coordinates the hooks report.
    fn displays(&mut self) -> Vec<Rect>;
    fn installed(&self) -> bool;
    /// Starts watching. Nothing is swallowed until [capture]. Events go to [sink] from the hook thread.
    fn install(&mut self, gate: Arc<InputGate>, sink: Sink) -> bool;
    /// Stops watching and lets everything go.
    fn uninstall(&mut self);
    /// Holds the pointer at [park] (hidden where it can be) and swallows input. False when it can't, such as another
    /// app's grab.
    fn capture(&mut self, park: Point) -> bool;
    /// Lets the pointer go, at [to].
    fn release(&mut self, to: Option<Point>);
    /// Called on the watchdog's ticks while crossed: the pointer back at its place, the clip renewed.
    fn keep_parked(&mut self) {}
    /// The hooks [probe] checks, each answering with [HookEvent::Probe]; empty where hooks can't vanish (X11 grabs).
    fn probe_hooks(&self) -> &[&'static str] {
        &[]
    }
    /// Sends an input only the hooks see; each hook swallows it and reports it.
    fn probe(&mut self) {}
    /// When the system last saw input (Windows' GetLastInputInfo tick), or None where it isn't known.
    fn last_input_tick(&mut self) -> Option<u64> {
        None
    }
}

/// The Mac this PC's mouse and keyboard can go to, past [edge] of this PC.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceTarget {
    pub peer: String,
    pub edge: Edge,
}

/// What the settings say now. [target] is None while it can't go anywhere (switch off, Mac away or not allowing it).
#[derive(Clone, Debug)]
pub struct SourceSettings {
    pub target: Option<SourceTarget>,
    pub ctrl_as_command: bool,
}

impl Default for SourceSettings {
    fn default() -> Self {
        SourceSettings {
            target: None,
            ctrl_as_command: true,
        }
    }
}

/// Why control came home.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    LeftOnMac,
    MacExit,
    Escape,
    Heartbeat,
    Disconnected,
    TurnedOff,
    HookFailed,
    HookLost,
    Quit,
    Stopped,
}

impl EndReason {
    /// The Mac is told (key releases, then `remote.exit`).
    pub fn notify(self) -> bool {
        !matches!(
            self,
            EndReason::LeftOnMac | EndReason::MacExit | EndReason::Disconnected
        )
    }
}

pub const TICK_MS: i64 = 100;
pub const PING_MS: i64 = 500;
/// No answer from the Mac for this long and this PC takes its input back.
pub const HEARTBEAT_MS: i64 = 2_000;
pub const PROBE_EVERY_MS: i64 = 1_000;
/// While the pointer is on this PC: a lost hook only matters once the pointer goes to the edge.
pub const IDLE_PROBE_EVERY_MS: i64 = 10_000;
pub const PROBE_TIMEOUT_MS: i64 = 1_000;
pub const REINSTALL_MS: i64 = 2_000;
/// A wheel notch on Windows scrolls 3 lines; about this many pixels on a Mac.
pub const PIXELS_PER_NOTCH: f64 = 40.0;

/// Where the pointer is held while it's on the Mac: inside [edge] of [display], far enough in that a fast move
/// toward the edge isn't cut short by it.
pub fn park_point(edge: Edge, display: Rect, at: f64) -> Point {
    let depth = match edge {
        Edge::Left | Edge::Right => display.width,
        Edge::Top | Edge::Bottom => display.height,
    };
    edges::point(edge, display, at, 200.min((depth / 2 - 1).max(0)))
}

pub type SendFn = Box<dyn FnMut(&str, Envelope) -> bool + Send>;

pub struct Source {
    backend: Box<dyn CaptureBackend>,
    /// Sends to a paired Mac; false when it isn't connected.
    send: SendFn,
    settings: Arc<Mutex<SourceSettings>>,
    sink: Sink,
    pub gate: Arc<InputGate>,
    crossed_to: Option<String>,
    pub last_end: Option<EndReason>,
    /// How often the hooks were put back after Windows took them away.
    pub reinstalls: u32,
    departure: Option<(Rect, Edge, f64)>,
    pushes: u32,
    last_point: Option<Point>,
    last_heard: i64,
    last_ping: i64,
    last_install_try: i64,
    probe_sent: Option<i64>,
    probe_echoes: HashSet<&'static str>,
    probe_tick: Option<u64>,
    active_since_probe: bool,
    // What the Mac holds down because of this PC, let go when control ends.
    keys_down: Vec<i32>,
    modifiers: Vec<i32>,
    buttons: Vec<i32>,
    /// The Mac code each held PC key went out as, so a release matches its press even if the setting changed.
    sent_as: HashMap<i32, i32>,
    caps_lock: bool,
}

impl Source {
    pub fn new(
        backend: Box<dyn CaptureBackend>,
        send: SendFn,
        settings: Arc<Mutex<SourceSettings>>,
        sink: Sink,
    ) -> Source {
        Source {
            backend,
            send,
            settings,
            sink,
            gate: Arc::new(InputGate::default()),
            crossed_to: None,
            last_end: None,
            reinstalls: 0,
            departure: None,
            pushes: 0,
            last_point: None,
            last_heard: 0,
            last_ping: 0,
            last_install_try: i64::MIN / 2,
            probe_sent: None,
            probe_echoes: HashSet::new(),
            probe_tick: None,
            active_since_probe: true,
            keys_down: Vec::new(),
            modifiers: Vec::new(),
            buttons: Vec::new(),
            sent_as: HashMap::new(),
            caps_lock: false,
        }
    }

    /// The Mac this PC's input is on now.
    pub fn crossed_to(&self) -> Option<&str> {
        self.crossed_to.as_deref()
    }

    fn settings(&self) -> SourceSettings {
        self.settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn process(&mut self, event: HookEvent, now: i64) {
        if !matches!(event, HookEvent::Probe(_)) {
            self.active_since_probe = true;
        }
        match event {
            HookEvent::Motion {
                x,
                y,
                dx,
                dy,
                forward,
            } => {
                if self.crossed_to.is_none() {
                    self.watch(x, y, dx, dy, now);
                } else if forward {
                    self.moved(dx, dy);
                }
            }
            HookEvent::Button {
                button,
                down,
                forward,
            } => {
                if forward {
                    self.button(button, down);
                }
            }
            HookEvent::Wheel { dx, dy, forward } => {
                if forward {
                    self.wheel(dx, dy);
                }
            }
            HookEvent::Key { mac, down, forward } => {
                if forward {
                    self.key(mac, down);
                }
            }
            HookEvent::Escape => self.end(EndReason::Escape),
            HookEvent::Probe(hook) => {
                self.probe_echoes.insert(hook);
                // Read after the probe went through, so its own effect on the tick (if any) is in it.
                self.probe_tick = self.backend.last_input_tick();
            }
            HookEvent::Failed(error) => {
                log::warn!("Input hook failed: {error}");
                self.end(EndReason::HookFailed);
                self.backend.uninstall();
            }
        }
    }

    // Watching the edge

    fn watch(&mut self, x: i32, y: i32, dx: f64, dy: f64, now: i64) {
        let chosen = self.settings().target;
        let displays = self.backend.displays();
        let raw = Point::new(x, y);
        // Hooks may report a point past the screen's edge, or the edge itself again: either way it's the edge.
        let point = edges::keep_on_displays(raw, self.last_point.unwrap_or(raw), &displays);
        self.last_point = Some(point);
        let Some(chosen) = chosen else {
            self.pushes = 0;
            return;
        };
        // Pressed against the edge, the pointer can't move, so a move of nothing there counts as a push too.
        let pushing = chosen.edge.pushes(dx, dy) || (dx == 0.0 && dy == 0.0);
        let hit = if pushing {
            edges::hit(point, chosen.edge, &displays)
        } else {
            None
        };
        let Some((display, at)) = hit else {
            self.pushes = 0;
            return;
        };
        // Two pushes in a row, as on a Mac, so brushing past the edge doesn't cross.
        self.pushes += 1;
        if self.pushes < 2 {
            return;
        }
        self.pushes = 0;
        self.enter(chosen, display, at, now);
    }

    fn enter(&mut self, chosen: SourceTarget, display: Rect, at: f64, now: i64) {
        if self.crossed_to.is_some() {
            return;
        }
        let park = park_point(chosen.edge, display, at);
        if !self.backend.capture(park) {
            log::warn!("REMOTE_SOURCE_CAPTURE_FAILED");
            self.backend.release(None);
            return;
        }
        self.gate.set_crossed(true);
        self.crossed_to = Some(chosen.peer.clone());
        self.departure = Some((display, chosen.edge, at));
        self.keys_down.clear();
        self.modifiers.clear();
        self.buttons.clear();
        self.sent_as.clear();
        self.caps_lock = false;
        self.last_heard = now;
        self.last_ping = now;
        let mut enter = Envelope::new(msg::REMOTE_ENTER);
        let mut event = RemoteEvent::new("enter");
        event.edge = Some(chosen.edge.opposite().wire().into());
        event.at = Some(at);
        enter.remote = Some(event);
        if !(self.send)(&chosen.peer, enter) {
            return self.end(EndReason::Disconnected);
        }
        (self.send)(&chosen.peer, Envelope::new(msg::PING));
        log::info!("REMOTE_SOURCE_ENTER {}", chosen.edge.wire());
    }

    // While crossed

    fn forward(&mut self, event: RemoteEvent) {
        let Some(peer) = self.crossed_to.clone() else {
            return;
        };
        let mut envelope = Envelope::new(msg::REMOTE_INPUT);
        envelope.remote = Some(event);
        if !(self.send)(&peer, envelope) {
            self.end(EndReason::Disconnected);
        }
    }

    fn moved(&mut self, dx: f64, dy: f64) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let (Some(x), Some(y)) = (
            limits::delta(Some(dx), limits::MAX_MOVE),
            limits::delta(Some(dy), limits::MAX_MOVE),
        ) else {
            return;
        };
        let mut event = RemoteEvent::new("move");
        event.dx = Some(x);
        event.dy = Some(y);
        self.forward(event);
    }

    fn button(&mut self, number: i32, down: bool) {
        let Some(n) = limits::button(Some(number)) else {
            return;
        };
        if down {
            if !self.buttons.contains(&n) {
                self.buttons.push(n);
            }
        } else if let Some(i) = self.buttons.iter().position(|b| *b == n) {
            self.buttons.remove(i);
        } else {
            return;
        }
        let mut event = RemoteEvent::new(if down { "down" } else { "up" });
        event.button = Some(n);
        self.forward(event);
    }

    fn wheel(&mut self, dx: f64, dy: f64) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        // A Mac scrolls up for positive dy and left for positive dx, in pixels.
        let mut event = RemoteEvent::new("scroll");
        event.dx = Some(-dx * PIXELS_PER_NOTCH);
        event.dy = Some(dy * PIXELS_PER_NOTCH);
        self.forward(event);
    }

    fn key(&mut self, mac: Option<i32>, down: bool) {
        let Some(mac) = mac.filter(|m| *m >= 0) else {
            return;
        };
        let swap = self.settings().ctrl_as_command;
        let code = if down {
            let code = source_keys::swap(mac, swap);
            self.sent_as.insert(mac, code);
            code
        } else {
            self.sent_as
                .remove(&mac)
                .unwrap_or_else(|| source_keys::swap(mac, swap))
        };
        if code == mac_keys::CAPS_LOCK {
            // A Mac toggles Caps Lock with each press, as one flags change.
            if !down {
                return;
            }
            self.caps_lock = !self.caps_lock;
            let mut event = RemoteEvent::new("flags");
            event.key_code = Some(code);
            event.flags = Some(source_keys::flags(&self.modifiers, self.caps_lock));
            return self.forward(event);
        }
        if mac_keys::is_modifier(code) {
            if down {
                if self.modifiers.contains(&code) {
                    return;
                }
                self.modifiers.push(code);
            } else if let Some(i) = self.modifiers.iter().position(|k| *k == code) {
                self.modifiers.remove(i);
            } else {
                return;
            }
            let mut event = RemoteEvent::new("flags");
            event.key_code = Some(code);
            event.flags = Some(source_keys::flags(&self.modifiers, self.caps_lock));
            return self.forward(event);
        }
        // Held down, a PC repeats the press; the Mac gets each one, as it posts no repeats of its own for these.
        if down {
            if !self.keys_down.contains(&code) {
                self.keys_down.push(code);
            }
        } else if let Some(i) = self.keys_down.iter().position(|k| *k == code) {
            self.keys_down.remove(i);
        } else {
            return;
        }
        let mut event = RemoteEvent::new("key");
        event.key_code = Some(code);
        event.key_down = Some(down);
        event.flags = Some(source_keys::flags(&self.modifiers, self.caps_lock));
        self.forward(event);
    }

    // Coming home

    /// Ends control now, whatever is going on: the pointer comes back and nothing stays held on either side.
    pub fn end(&mut self, reason: EndReason) {
        let Some(peer) = self.crossed_to.take() else {
            return;
        };
        // First stop swallowing, so this PC has its mouse and keyboard back even if what follows fails.
        self.gate.set_crossed(false);
        let to = self
            .departure
            .take()
            .map(|(display, edge, at)| edges::point(edge, display, at, 6));
        self.backend.release(to);
        self.last_point = to;
        self.pushes = 0;
        if reason.notify() {
            // The Mac lets go of everything on remote.exit too; these are for a Mac that missed it.
            let mut out = Vec::new();
            for k in &self.keys_down {
                let mut e = RemoteEvent::new("key");
                e.key_code = Some(*k);
                e.key_down = Some(false);
                e.flags = Some(0);
                out.push(e);
            }
            if let Some(k) = self.modifiers.last() {
                let mut e = RemoteEvent::new("flags");
                e.key_code = Some(*k);
                e.flags = Some(0);
                out.push(e);
            }
            for b in &self.buttons {
                let mut e = RemoteEvent::new("up");
                e.button = Some(*b);
                out.push(e);
            }
            for e in out {
                let mut envelope = Envelope::new(msg::REMOTE_INPUT);
                envelope.remote = Some(e);
                (self.send)(&peer, envelope);
            }
            (self.send)(&peer, Envelope::new(msg::REMOTE_EXIT));
        }
        self.keys_down.clear();
        self.modifiers.clear();
        self.buttons.clear();
        self.sent_as.clear();
        self.last_end = Some(reason);
        log::info!("REMOTE_SOURCE_HOME {reason:?}");
    }

    /// `remote.leave` (the pointer was pushed back past the edge on the Mac) or `remote.exit` from [from].
    pub fn remote(&mut self, kind: &str, event: Option<&RemoteEvent>, from: &str) {
        if self.crossed_to.as_deref() != Some(from) {
            return;
        }
        match kind {
            msg::REMOTE_LEAVE => {
                if let Some(d) = self.departure.as_mut() {
                    d.2 = limits::fraction(event.and_then(|e| e.at));
                }
                self.end(EndReason::LeftOnMac);
            }
            msg::REMOTE_EXIT => self.end(EndReason::MacExit),
            _ => {}
        }
    }

    /// Anything from [peer], its `pong` included: the heartbeat.
    pub fn heard(&mut self, peer: &str, now: i64) {
        if self.crossed_to.as_deref() == Some(peer) {
            self.last_heard = now;
        }
    }

    /// [peer] disconnected or was unpaired.
    pub fn gone(&mut self, peer: &str) {
        if self.crossed_to.as_deref() == Some(peer) {
            self.end(EndReason::Disconnected);
        }
    }

    /// The watchdog: the heartbeat, the hooks, and whether there's still a Mac to go to. Every [TICK_MS].
    pub fn tick(&mut self, now: i64) {
        let chosen = self.settings().target;
        if let Some(peer) = self.crossed_to.clone() {
            if chosen.as_ref().map(|c| c.peer.as_str()) != Some(peer.as_str()) {
                self.end(EndReason::TurnedOff);
            } else if now - self.last_heard > HEARTBEAT_MS {
                self.end(EndReason::Heartbeat);
            } else {
                if now - self.last_ping >= PING_MS {
                    self.last_ping = now;
                    if !(self.send)(&peer, Envelope::new(msg::PING)) {
                        self.end(EndReason::Disconnected);
                    }
                }
                self.backend.keep_parked();
            }
        }
        if chosen.is_none() {
            if self.backend.installed() {
                self.uninstall();
            }
            return;
        }
        if !self.backend.installed() {
            // Not more than every 2 s, so a backend that can't start isn't hammered.
            if now - self.last_install_try < REINSTALL_MS {
                return;
            }
            self.last_install_try = now;
            self.install();
            return;
        }
        self.check_hooks(now);
    }

    /// Windows removes a hook that answered too slowly, without a word: a probe that doesn't come back means it's
    /// gone.
    fn check_hooks(&mut self, now: i64) {
        let hooks: Vec<&'static str> = self.backend.probe_hooks().to_vec();
        if hooks.is_empty() {
            return;
        }
        let sent = self.probe_sent;
        if let Some(sent) = sent {
            if !hooks.iter().all(|h| self.probe_echoes.contains(h)) {
                if now - sent < PROBE_TIMEOUT_MS {
                    return;
                }
                log::warn!("REMOTE_SOURCE_HOOK_LOST");
                self.end(EndReason::HookLost);
                self.backend.uninstall();
                self.reinstalls += 1;
                self.last_install_try = now;
                self.install();
                return;
            }
        }
        // Every second while the pointer is on the Mac, every 10 s otherwise; and only after real input since the
        // last probe, so a PC left alone sends nothing that could keep its screen from locking.
        let every = if self.crossed_to.is_some() {
            PROBE_EVERY_MS
        } else {
            IDLE_PROBE_EVERY_MS
        };
        if sent.is_none_or(|s| now - s >= every) {
            if sent.is_some() && !self.used_since_probe() {
                return;
            }
            self.probe_echoes.clear();
            self.probe_sent = Some(now);
            self.active_since_probe = false;
            self.backend.probe();
        }
    }

    /// Real input since the last probe: seen by the hooks, or a system input tick other than the probe's.
    fn used_since_probe(&mut self) -> bool {
        if self.active_since_probe {
            return true;
        }
        let Some(before) = self.probe_tick else {
            return true;
        };
        match self.backend.last_input_tick() {
            Some(tick) => tick != before,
            None => true,
        }
    }

    fn install(&mut self) {
        self.probe_sent = None;
        self.probe_echoes.clear();
        self.probe_tick = None;
        self.active_since_probe = true;
        let ok = self.backend.install(self.gate.clone(), self.sink.clone());
        log::info!(
            "{}",
            if ok {
                "REMOTE_SOURCE_WATCHING"
            } else {
                "REMOTE_SOURCE_INSTALL_FAILED"
            }
        );
    }

    fn uninstall(&mut self) {
        self.end(EndReason::TurnedOff);
        self.backend.uninstall();
        self.probe_sent = None;
        log::info!("REMOTE_SOURCE_STOPPED");
    }

    /// On quit: everything let go, the hooks removed.
    pub fn shutdown(&mut self) {
        self.end(EndReason::Quit);
        self.gate.set_crossed(false);
        self.backend.uninstall();
    }
}

/// What the worker thread is asked to do.
enum Job {
    Hook(HookEvent),
    Remote(String, Option<RemoteEvent>, String),
    Heard(String),
    Gone(String),
    Stop,
    Quit(Sender<()>),
}

/// The source on a thread of its own ("dysk-input-source"), ticking every [TICK_MS]. Hook events, the Mac's
/// messages, and the app's calls all go through one queue, in order.
pub struct SourceHandle {
    jobs: Sender<Job>,
    crossed: Arc<Mutex<Option<String>>>,
    pub settings: Arc<Mutex<SourceSettings>>,
}

impl SourceHandle {
    /// Starts the worker. [on_change] gets the Mac the pointer is on now, or None when it came home.
    pub fn start(
        backend: Box<dyn CaptureBackend>,
        send: SendFn,
        on_change: Box<dyn Fn(Option<String>) + Send>,
    ) -> SourceHandle {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let settings = Arc::new(Mutex::new(SourceSettings::default()));
        let crossed = Arc::new(Mutex::new(None));
        let hook_jobs = Mutex::new(jobs.clone());
        let sink: Sink = Arc::new(move |event| {
            let _ = hook_jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .send(Job::Hook(event));
        });
        let source = Source::new(backend, send, settings.clone(), sink);
        let shown = crossed.clone();
        let spawned = std::thread::Builder::new()
            .name("dysk-input-source".into())
            .spawn(move || work(source, inbox, shown, on_change));
        if let Err(error) = spawned {
            log::warn!("No input source thread: {error}");
        }
        SourceHandle {
            jobs,
            crossed,
            settings,
        }
    }

    pub fn set(&self, settings: SourceSettings) {
        *self.settings.lock().unwrap_or_else(|e| e.into_inner()) = settings;
    }

    /// The Mac this PC's pointer is on now.
    pub fn crossed_to(&self) -> Option<String> {
        self.crossed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn remote(&self, kind: &str, event: Option<RemoteEvent>, from: &str) {
        let _ = self.jobs.send(Job::Remote(kind.into(), event, from.into()));
    }

    pub fn heard(&self, peer: &str) {
        let _ = self.jobs.send(Job::Heard(peer.into()));
    }

    pub fn gone(&self, peer: &str) {
        let _ = self.jobs.send(Job::Gone(peer.into()));
    }

    /// Bring back: the pointer comes home now.
    pub fn stop(&self) {
        let _ = self.jobs.send(Job::Stop);
    }

    /// On quit: waits a moment for everything to be let go.
    pub fn shutdown(&self) {
        let (done, wait) = mpsc::channel();
        if self.jobs.send(Job::Quit(done)).is_ok() {
            let _ = wait.recv_timeout(Duration::from_millis(500));
        }
    }
}

fn work(
    mut source: Source,
    inbox: Receiver<Job>,
    shown: Arc<Mutex<Option<String>>>,
    on_change: Box<dyn Fn(Option<String>) + Send>,
) {
    let mut next_tick = crate::now_ms();
    let mut last: Option<String> = None;
    loop {
        let wait = (next_tick - crate::now_ms()).clamp(0, TICK_MS) as u64;
        let job = match inbox.recv_timeout(Duration::from_millis(wait)) {
            Ok(job) => Some(job),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                source.shutdown();
                return;
            }
        };
        let gate = source.gate.clone();
        let mut quit = None;
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let now = crate::now_ms();
            match job {
                Some(Job::Hook(event)) => source.process(event, now),
                Some(Job::Remote(kind, event, from)) => source.remote(&kind, event.as_ref(), &from),
                Some(Job::Heard(peer)) => source.heard(&peer, now),
                Some(Job::Gone(peer)) => source.gone(&peer),
                Some(Job::Stop) => source.end(EndReason::Stopped),
                Some(Job::Quit(done)) => {
                    source.shutdown();
                    quit = Some(done);
                }
                None => {}
            }
            if now >= next_tick {
                next_tick = now + TICK_MS;
                source.tick(now);
            }
        }));
        if ran.is_err() {
            // Whatever broke, this PC gets its mouse and keyboard back.
            gate.set_crossed(false);
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                source.end(EndReason::HookFailed);
                source.backend.uninstall();
            }));
        }
        let now_on = source.crossed_to().map(str::to_string);
        if now_on != last {
            last = now_on.clone();
            *shown.lock().unwrap_or_else(|e| e.into_inner()) = now_on.clone();
            on_change(now_on);
        }
        if let Some(done) = quit {
            let _ = done.send(());
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::mac_keys::*;

    #[derive(Default)]
    struct FakeState {
        displays: Vec<Rect>,
        gate: Option<Arc<InputGate>>,
        sink: Option<Sink>,
        installed: bool,
        installs: u32,
        parked: Option<Point>,
        released: Vec<Option<Point>>,
        capture_fails: bool,
        install_fails: bool,
        probe_hooks: Vec<&'static str>,
        answering: Vec<&'static str>,
        probes: u32,
        tick: Option<u64>,
        probe_moves_tick: bool,
    }

    /// Records what the source asks of the hooks; the rig plays what a hook would see, through the gate as the hook
    /// does.
    struct FakeBackend(Arc<Mutex<FakeState>>);

    impl CaptureBackend for FakeBackend {
        fn displays(&mut self) -> Vec<Rect> {
            self.0.lock().unwrap().displays.clone()
        }
        fn installed(&self) -> bool {
            self.0.lock().unwrap().installed
        }
        fn install(&mut self, gate: Arc<InputGate>, sink: Sink) -> bool {
            let mut s = self.0.lock().unwrap();
            s.installs += 1;
            if s.install_fails {
                return false;
            }
            s.gate = Some(gate);
            s.sink = Some(sink);
            s.installed = true;
            s.answering = s.probe_hooks.clone();
            true
        }
        fn uninstall(&mut self) {
            let mut s = self.0.lock().unwrap();
            s.installed = false;
            if let Some(g) = &s.gate {
                g.set_crossed(false);
            }
        }
        fn capture(&mut self, park: Point) -> bool {
            let mut s = self.0.lock().unwrap();
            if s.capture_fails {
                return false;
            }
            s.parked = Some(park);
            true
        }
        fn release(&mut self, to: Option<Point>) {
            let mut s = self.0.lock().unwrap();
            s.parked = None;
            s.released.push(to);
        }
        fn probe_hooks(&self) -> &[&'static str] {
            if self.0.lock().unwrap().probe_hooks.is_empty() {
                &[]
            } else {
                &["mouse", "keyboard"]
            }
        }
        fn probe(&mut self) {
            let (sink, answering) = {
                let mut s = self.0.lock().unwrap();
                s.probes += 1;
                if s.probe_moves_tick {
                    s.tick = Some(s.tick.unwrap_or(0) + 1);
                }
                (s.sink.clone(), s.answering.clone())
            };
            for hook in answering {
                if let Some(sink) = &sink {
                    sink(HookEvent::Probe(hook));
                }
            }
        }
        fn last_input_tick(&mut self) -> Option<u64> {
            self.0.lock().unwrap().tick
        }
    }

    struct Rig {
        state: Arc<Mutex<FakeState>>,
        settings: Arc<Mutex<SourceSettings>>,
        connected: Arc<AtomicBool>,
        sent: Arc<Mutex<Vec<(String, Envelope)>>>,
        queue: Arc<Mutex<Vec<HookEvent>>>,
        source: Source,
        now: i64,
    }

    impl Rig {
        fn new(displays: Vec<Rect>, target: Option<SourceTarget>) -> Rig {
            let state = Arc::new(Mutex::new(FakeState {
                displays,
                probe_hooks: vec!["mouse", "keyboard"],
                ..Default::default()
            }));
            let settings = Arc::new(Mutex::new(SourceSettings {
                target,
                ctrl_as_command: true,
            }));
            let connected = Arc::new(AtomicBool::new(true));
            let sent = Arc::new(Mutex::new(Vec::new()));
            let queue: Arc<Mutex<Vec<HookEvent>>> = Arc::new(Mutex::new(Vec::new()));
            let (c, s, q) = (connected.clone(), sent.clone(), queue.clone());
            let source = Source::new(
                Box::new(FakeBackend(state.clone())),
                Box::new(move |id: &str, e: Envelope| {
                    if !c.load(Ordering::SeqCst) {
                        return false;
                    }
                    s.lock().unwrap().push((id.to_string(), e));
                    true
                }),
                settings.clone(),
                Arc::new(move |e| q.lock().unwrap().push(e)),
            );
            let mut rig = Rig {
                state,
                settings,
                connected,
                sent,
                queue,
                source,
                now: 10_000,
            };
            rig.source.tick(rig.now);
            rig.pump();
            rig
        }

        fn standard() -> Rig {
            Rig::new(vec![Rect::new(0, 0, 1920, 1080)], Some(mac(Edge::Right)))
        }

        fn pump(&mut self) {
            loop {
                let events: Vec<_> = std::mem::take(&mut *self.queue.lock().unwrap());
                if events.is_empty() {
                    return;
                }
                for e in events {
                    self.source.process(e, self.now);
                }
            }
        }

        fn gate(&self) -> Arc<InputGate> {
            self.state.lock().unwrap().gate.clone().unwrap()
        }

        fn sink(&self) -> Sink {
            self.state.lock().unwrap().sink.clone().unwrap()
        }

        /// What a hook does: the gate decides first, then the event is queued.
        fn motion(&mut self, x: i32, y: i32, dx: i32, dy: i32) -> bool {
            let v = self.gate().motion();
            (self.sink())(HookEvent::Motion {
                x,
                y,
                dx: dx as f64,
                dy: dy as f64,
                forward: v.forward(),
            });
            self.pump();
            v.swallow()
        }

        fn key(&mut self, mac: i32, down: bool) -> Verdict {
            let v = self.gate().key(mac, down);
            if v == Verdict::Escape {
                (self.sink())(HookEvent::Escape);
            } else if v.forward() {
                (self.sink())(HookEvent::Key {
                    mac: Some(mac),
                    down,
                    forward: true,
                });
            }
            self.pump();
            v
        }

        fn button(&mut self, n: i32, down: bool) -> Verdict {
            let v = self.gate().button(n, down);
            if v.forward() {
                (self.sink())(HookEvent::Button {
                    button: n,
                    down,
                    forward: true,
                });
            }
            self.pump();
            v
        }

        fn wheel(&mut self, dx: f64, dy: f64) {
            let v = self.gate().motion();
            if v.forward() {
                (self.sink())(HookEvent::Wheel {
                    dx,
                    dy,
                    forward: true,
                });
            }
            self.pump();
        }

        fn cross_at(&mut self, y: i32) {
            self.motion(1919, y, 5, 0);
            self.motion(1919, y, 5, 0);
        }

        fn cross(&mut self) {
            self.cross_at(540);
        }

        fn advance(&mut self, ms: i64) {
            self.now += ms;
            self.source.tick(self.now);
            self.pump();
        }

        fn kinds(&self) -> Vec<String> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .map(|(_, e)| e.kind.clone())
                .collect()
        }

        fn inputs(&self) -> Vec<RemoteEvent> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, e)| e.kind == msg::REMOTE_INPUT)
                .filter_map(|(_, e)| e.remote.clone())
                .collect()
        }

        fn enter(&self) -> RemoteEvent {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .find(|(_, e)| e.kind == msg::REMOTE_ENTER)
                .and_then(|(_, e)| e.remote.clone())
                .unwrap()
        }

        fn target(&self, t: Option<SourceTarget>) {
            self.settings.lock().unwrap().target = t;
        }
    }

    fn mac(edge: Edge) -> SourceTarget {
        SourceTarget {
            peer: "mac".into(),
            edge,
        }
    }

    #[test]
    fn crossing_needs_two_pushes_in_a_row() {
        let mut rig = Rig::standard();
        assert!(
            rig.state.lock().unwrap().installed,
            "the hooks go in once there's a Mac"
        );
        rig.motion(1919, 540, 5, 0);
        assert_eq!(rig.source.crossed_to(), None, "one push isn't enough");
        rig.motion(1500, 540, -3, 0);
        rig.motion(1919, 540, 5, 0);
        assert_eq!(
            rig.source.crossed_to(),
            None,
            "a move away in between starts again"
        );
        rig.motion(1919, 540, 5, 0);
        assert_eq!(rig.source.crossed_to(), Some("mac"));
        let enter = rig.enter();
        assert_eq!(
            enter.edge.as_deref(),
            Some("left"),
            "the Mac's side facing this PC"
        );
        assert!((enter.at.unwrap() - 0.5).abs() < 0.01);
        assert!(
            rig.kinds().contains(&msg::PING.to_string()),
            "the heartbeat starts at once"
        );
        assert!(rig.gate().crossed());
        assert!(rig.state.lock().unwrap().parked.is_some());
    }

    #[test]
    fn a_push_that_moves_nothing_counts_and_sliding_does_not() {
        let mut rig = Rig::standard();
        rig.motion(1919, 300, 0, 0);
        rig.motion(1919, 300, 0, 0);
        assert_eq!(rig.source.crossed_to(), Some("mac"));
        let mut slide = Rig::standard();
        slide.motion(1919, 300, 0, 4);
        slide.motion(1919, 310, 0, 4);
        assert_eq!(slide.source.crossed_to(), None);
        // A point past the edge is the edge.
        let mut past = Rig::standard();
        past.motion(1925, 540, 6, 0);
        past.motion(1931, 540, 6, 0);
        assert_eq!(past.source.crossed_to(), Some("mac"));
    }

    #[test]
    fn the_inner_edge_between_two_monitors_never_crosses() {
        let displays = vec![
            Rect::new(0, 0, 1920, 1080),
            Rect::new(-1280, 100, 1280, 1024),
        ];
        let mut rig = Rig::new(displays, Some(mac(Edge::Left)));
        rig.motion(0, 540, -5, 0);
        rig.motion(0, 540, -5, 0);
        assert_eq!(rig.source.crossed_to(), None);
        rig.motion(-1280, 600, -5, 0);
        rig.motion(-1280, 600, -5, 0);
        assert_eq!(rig.source.crossed_to(), Some("mac"));
        let enter = rig.enter();
        assert_eq!(enter.edge.as_deref(), Some("right"));
        assert!((enter.at.unwrap() - 500.0 / 1024.0).abs() < 0.01);
        // Home comes back to the same monitor, inside its left edge.
        let mut leave = RemoteEvent::new("leave");
        leave.at = Some(0.25);
        rig.source.remote(msg::REMOTE_LEAVE, Some(&leave), "mac");
        let back = rig.state.lock().unwrap().released.last().unwrap().unwrap();
        assert_eq!(back.x, -1280 + 6);
        assert!((back.y as f64 - (100.0 + 0.25 * 1023.0)).abs() <= 1.0);
        // The top edge is outer only where no monitor is above.
        let displays = vec![
            Rect::new(0, 0, 2560, 1440),
            Rect::new(320, -1080, 1920, 1080),
        ];
        let mut top = Rig::new(displays, Some(mac(Edge::Top)));
        top.motion(1000, 0, 0, -4);
        top.motion(1000, 0, 0, -4);
        assert_eq!(top.source.crossed_to(), None);
        top.motion(100, 0, 0, -4);
        top.motion(100, 0, 0, -4);
        assert_eq!(top.source.crossed_to(), Some("mac"));
    }

    #[test]
    fn parking_is_inside_the_edge() {
        let p = park_point(Edge::Right, Rect::new(0, 0, 1920, 1080), 0.5);
        assert_eq!(p.x, 1920 - 1 - 200);
        let small = park_point(Edge::Top, Rect::new(-800, -600, 800, 300), 0.0);
        assert_eq!(small.x, -800);
        assert!((-600..-300).contains(&small.y));
    }

    #[test]
    fn moves_buttons_wheel_and_keys_go_to_the_mac_and_are_swallowed() {
        let mut rig = Rig::standard();
        rig.cross();
        assert!(
            rig.motion(1719, 540, 12, -3),
            "moves are swallowed while crossed"
        );
        assert_eq!(rig.button(0, true), Verdict::Forward);
        assert_eq!(rig.button(0, false), Verdict::Forward);
        rig.wheel(0.0, 1.0);
        rig.wheel(1.0, 0.0);
        assert_eq!(rig.key(0, true), Verdict::Forward);
        rig.key(0, false);
        let i = rig.inputs();
        assert_eq!(
            (i[0].kind.as_str(), i[0].dx, i[0].dy),
            ("move", Some(12.0), Some(-3.0))
        );
        assert_eq!((i[1].kind.as_str(), i[1].button), ("down", Some(0)));
        assert_eq!(i[2].kind, "up");
        assert_eq!(
            i[3].dy,
            Some(PIXELS_PER_NOTCH),
            "a notch away from you scrolls up"
        );
        assert_eq!(
            i[4].dx,
            Some(-PIXELS_PER_NOTCH),
            "a tilt right is negative dx on a Mac"
        );
        assert_eq!(
            (i[5].kind.as_str(), i[5].key_code, i[5].key_down),
            ("key", Some(0), Some(true))
        );
        assert_eq!(i[6].key_down, Some(false));
    }

    #[test]
    fn ctrl_is_command_by_default_and_modifiers_come_as_flags() {
        let mut rig = Rig::standard();
        rig.cross();
        rig.key(CONTROL, true);
        rig.key(8, true);
        rig.key(8, false);
        rig.key(CONTROL, false);
        let i = rig.inputs();
        assert_eq!(
            (i[0].kind.as_str(), i[0].key_code),
            ("flags", Some(COMMAND))
        );
        assert!(
            i[1].flags.unwrap() & mac_flags::COMMAND != 0,
            "Ctrl-C is Command-C on the Mac"
        );
        assert_eq!(i[3].flags.unwrap() & mac_flags::COMMAND, 0);

        let mut plain = Rig::standard();
        plain.settings.lock().unwrap().ctrl_as_command = false;
        plain.cross();
        plain.key(CONTROL, true);
        plain.key(COMMAND, true);
        let i = plain.inputs();
        assert_eq!(
            i.iter().map(|e| e.key_code.unwrap()).collect::<Vec<_>>(),
            vec![CONTROL, COMMAND]
        );
        assert!(i[1].flags.unwrap() & mac_flags::CONTROL != 0);

        // Released as pressed, even if the setting changes in between.
        let mut swap = Rig::standard();
        swap.cross();
        swap.key(CONTROL, true);
        swap.settings.lock().unwrap().ctrl_as_command = false;
        swap.key(CONTROL, false);
        let i = swap.inputs();
        assert_eq!((i[1].key_code, i[1].flags), (Some(COMMAND), Some(0)));
    }

    #[test]
    fn caps_lock_toggles_and_flags_carry_sides() {
        let mut rig = Rig::standard();
        rig.cross();
        rig.key(CAPS_LOCK, true);
        rig.key(CAPS_LOCK, false);
        rig.key(CAPS_LOCK, true);
        let caps: Vec<bool> = rig
            .inputs()
            .iter()
            .map(|e| e.flags.unwrap() & mac_flags::CAPS_LOCK != 0)
            .collect();
        assert_eq!(caps, vec![true, false]);
        assert_eq!(
            source_keys::flags(&[SHIFT, RIGHT_OPTION], false),
            mac_flags::SHIFT | 0x2 | mac_flags::OPTION | 0x40
        );
        assert_eq!(source_keys::flags(&[], true), mac_flags::CAPS_LOCK);
    }

    #[test]
    fn windows_scan_codes_map_by_position() {
        use pc_keys::from_windows as w;
        assert_eq!(w('A' as u32, 0x1E, false), Some(0));
        assert_eq!(w('Q' as u32, 0x10, false), Some(12));
        assert_eq!(w('A' as u32, 0x10, false), Some(12), "AZERTY: Q's place");
        assert_eq!(w('0' as u32, 0x0B, false), Some(29));
        assert_eq!(w(0x0D, 0x1C, false), Some(36));
        assert_eq!(w(0x0D, 0x1C, true), Some(76), "keypad Enter");
        assert_eq!(w(0x25, 0x4B, true), Some(123), "left arrow");
        assert_eq!(w(0x64, 0x4B, false), Some(86), "keypad 4");
        assert_eq!(w(0x2E, 0x53, true), Some(117), "Delete");
        assert_eq!(w(0xA2, 0x1D, false), Some(CONTROL));
        assert_eq!(w(0xA3, 0x1D, true), Some(RIGHT_CONTROL));
        assert_eq!(w(0x5B, 0x5B, true), Some(COMMAND));
        assert_eq!(w(0xA5, 0x38, true), Some(RIGHT_OPTION));
        assert_eq!(w(0x70, 0x3B, false), Some(122), "F1");
        assert_eq!(w(0x7B, 0x58, false), Some(111), "F12");
        assert_eq!(w(0xE2, 0x56, false), Some(10), "the ISO key");
        assert_eq!(w(0x90, 0x45, true), Some(71), "Num Lock comes as E0 45");
        assert_eq!(w(0x13, 0x45, false), Some(113), "Pause comes as 45");
        assert_eq!(
            w(0xA2, 0x21D, false),
            Some(pc_keys::IGNORE),
            "AltGr's fake Ctrl"
        );
        assert_eq!(
            w('A' as u32, 0, false),
            Some(0),
            "no scan code: the virtual key"
        );
        assert_eq!(w(0xAD, 0x20, true), Some(74), "mute");
        assert_eq!(w(0xFF, 0, false), None);
    }

    #[test]
    fn linux_key_codes_map_by_position_and_back() {
        use pc_keys::from_evdev as e;
        assert_eq!(e(30), Some(0));
        assert_eq!(pc_keys::from_x11(38), Some(0));
        assert_eq!(e(1), Some(53));
        assert_eq!(e(103), Some(126));
        assert_eq!(e(125), Some(COMMAND));
        assert_eq!(e(100), Some(RIGHT_OPTION));
        assert_eq!(e(97), Some(RIGHT_CONTROL));
        assert_eq!(e(96), Some(76));
        assert_eq!(e(183), Some(105), "F13");
        for code in 1..=200 {
            if let Some(mac) = e(code) {
                assert!((0..=127).contains(&mac));
                // The target's table takes every non-modifier key back to a key at the same place.
                if !is_modifier(mac) && ![71, 105, 107, 113].contains(&mac) {
                    assert!(to_evdev(mac).is_some(), "Mac {mac} from evdev {code}");
                }
            }
        }
        // Letters go there and back.
        for code in [16u16, 17, 30, 44, 50] {
            assert_eq!(to_evdev(e(code as u32).unwrap()), Some(code));
        }
    }

    #[test]
    fn the_escape_combo_ends_control_inside_the_hook() {
        let mut rig = Rig::standard();
        rig.cross();
        rig.key(CONTROL, true);
        rig.key(OPTION, true);
        assert_eq!(rig.key(COMMAND, true), Verdict::Escape);
        assert!(
            !rig.gate().crossed(),
            "the gate stops swallowing in the hook itself"
        );
        assert_eq!(rig.source.crossed_to(), None);
        assert_eq!(rig.source.last_end, Some(EndReason::Escape));
        assert_eq!(rig.kinds().last().unwrap(), msg::REMOTE_EXIT);
        // The releases are swallowed here (their presses went to the Mac), so no stray Win key opens Start.
        assert_eq!(rig.key(COMMAND, false), Verdict::Swallow);
        assert_eq!(rig.key(CONTROL, false), Verdict::Swallow);
        assert_eq!(rig.key(OPTION, false), Verdict::Swallow);
        assert_eq!(rig.key(0, true), Verdict::Pass);

        let mut backup = Rig::standard();
        backup.cross();
        for k in [RIGHT_CONTROL, OPTION, SHIFT] {
            backup.key(k, true);
        }
        assert_eq!(backup.key(ESCAPE, true), Verdict::Escape);
        assert_eq!(backup.source.crossed_to(), None);

        assert!(!escape_combo::matches(&[CONTROL, OPTION], OPTION));
        assert!(!escape_combo::matches(&[CONTROL, COMMAND, ESCAPE], ESCAPE));
        assert!(escape_combo::matches(
            &[COMMAND, RIGHT_OPTION, CONTROL],
            CONTROL
        ));
        let gate = InputGate::default();
        for k in [CONTROL, OPTION, COMMAND] {
            assert_eq!(
                gate.key(k, true),
                Verdict::Pass,
                "at home Ctrl+Alt+Win is the PC's own"
            );
        }
    }

    #[test]
    fn held_keys_go_up_on_the_side_they_went_down() {
        let mut rig = Rig::standard();
        rig.cross();
        rig.key(SHIFT, true);
        rig.key(0, true);
        rig.button(1, true);
        rig.source.end(EndReason::Stopped);
        let sent = rig.sent.lock().unwrap().clone();
        let tail: Vec<_> = sent[sent.len() - 4..]
            .iter()
            .map(|(_, e)| e.clone())
            .collect();
        let r0 = tail[0].remote.as_ref().unwrap();
        assert_eq!(
            (r0.kind.as_str(), r0.key_code, r0.key_down),
            ("key", Some(0), Some(false))
        );
        let r1 = tail[1].remote.as_ref().unwrap();
        assert_eq!((r1.kind.as_str(), r1.flags), ("flags", Some(0)));
        let r2 = tail[2].remote.as_ref().unwrap();
        assert_eq!((r2.kind.as_str(), r2.button), ("up", Some(1)));
        assert_eq!(tail[3].kind, msg::REMOTE_EXIT);
        assert_eq!(rig.key(0, false), Verdict::Swallow);
        assert_eq!(rig.button(1, false), Verdict::Swallow);
        assert_eq!(rig.key(SHIFT, false), Verdict::Swallow);

        // Held here before crossing: let go here.
        let mut before = Rig::standard();
        assert_eq!(before.key(SHIFT, true), Verdict::Pass);
        before.cross();
        assert_eq!(before.key(SHIFT, false), Verdict::Pass);
        assert!(before.inputs().iter().all(|e| e.kind != "flags"));
        assert_eq!(before.key(SHIFT, true), Verdict::Forward);

        // Auto-repeat of a key held while coming home stays swallowed.
        let mut repeat = Rig::standard();
        repeat.cross();
        repeat.key(0, true);
        repeat.source.remote(msg::REMOTE_EXIT, None, "mac");
        assert_eq!(repeat.key(0, true), Verdict::Swallow);
        assert_eq!(repeat.key(0, false), Verdict::Swallow);
        assert_eq!(repeat.key(0, true), Verdict::Pass);
    }

    #[test]
    fn remote_leave_brings_the_pointer_back_where_it_left() {
        let mut rig = Rig::standard();
        rig.cross_at(270);
        let before = rig.sent.lock().unwrap().len();
        let mut leave = RemoteEvent::new("leave");
        leave.at = Some(0.75);
        // From another Mac: ignored.
        rig.source.remote(msg::REMOTE_LEAVE, Some(&leave), "other");
        rig.source.remote(msg::REMOTE_EXIT, None, "other");
        rig.source.gone("other");
        assert_eq!(rig.source.crossed_to(), Some("mac"));
        rig.source.remote(msg::REMOTE_LEAVE, Some(&leave), "mac");
        assert_eq!(rig.source.crossed_to(), None);
        assert_eq!(rig.source.last_end, Some(EndReason::LeftOnMac));
        assert_eq!(rig.sent.lock().unwrap().len(), before, "the Mac ended it");
        let back = rig.state.lock().unwrap().released.last().unwrap().unwrap();
        assert_eq!(back.x, 1920 - 1 - 6);
        assert!((back.y as f64 - 0.75 * 1079.0).abs() <= 1.0);
        assert!(!rig.gate().crossed());
        rig.cross();
        assert_eq!(rig.source.crossed_to(), Some("mac"));
    }

    #[test]
    fn no_heartbeat_for_two_seconds_takes_the_input_back() {
        let mut rig = Rig::standard();
        rig.cross();
        for _ in 0..15 {
            rig.advance(100);
            let now = rig.now;
            rig.source.heard("mac", now);
        }
        assert_eq!(rig.source.crossed_to(), Some("mac"));
        assert!(rig.kinds().iter().filter(|k| *k == msg::PING).count() >= 3);
        rig.advance(1_900);
        assert_eq!(rig.source.crossed_to(), Some("mac"));
        rig.advance(200);
        assert_eq!(rig.source.last_end, Some(EndReason::Heartbeat));
        assert!(!rig.gate().crossed());
        assert_eq!(rig.state.lock().unwrap().released.len(), 1);

        let mut other = Rig::standard();
        other.cross();
        for _ in 0..25 {
            other.advance(100);
            let now = other.now;
            other.source.heard("someone-else", now);
        }
        assert_eq!(other.source.last_end, Some(EndReason::Heartbeat));
    }

    #[test]
    fn the_disconnect_ends_it_without_sending() {
        let mut rig = Rig::standard();
        rig.cross();
        rig.connected.store(false, Ordering::SeqCst);
        rig.source.gone("mac");
        assert_eq!(rig.source.last_end, Some(EndReason::Disconnected));
        assert!(!rig.gate().crossed());
        let mut other = Rig::standard();
        other.cross();
        other.connected.store(false, Ordering::SeqCst);
        other.motion(1700, 500, 3, 3);
        assert_eq!(other.source.last_end, Some(EndReason::Disconnected));
    }

    #[test]
    fn turning_off_or_failing_ends_it_and_comes_back() {
        let mut rig = Rig::standard();
        rig.cross();
        rig.target(None);
        rig.advance(100);
        assert_eq!(rig.source.last_end, Some(EndReason::TurnedOff));
        assert_eq!(rig.kinds().last().unwrap(), msg::REMOTE_EXIT);
        assert!(
            !rig.state.lock().unwrap().installed,
            "no hooks while there's nowhere to go"
        );
        rig.target(Some(mac(Edge::Right)));
        rig.advance(2_100);
        assert!(rig.state.lock().unwrap().installed);

        let mut failed = Rig::standard();
        failed.cross();
        failed.gate().set_crossed(false);
        (failed.sink())(HookEvent::Failed("boom".into()));
        failed.pump();
        assert_eq!(failed.source.last_end, Some(EndReason::HookFailed));
        assert!(!failed.state.lock().unwrap().installed);
        assert_eq!(failed.kinds().last().unwrap(), msg::REMOTE_EXIT);
        failed.advance(2_100);
        assert!(failed.state.lock().unwrap().installed);

        let mut quit = Rig::standard();
        quit.cross();
        quit.source.shutdown();
        assert_eq!(quit.source.last_end, Some(EndReason::Quit));
        assert!(!quit.state.lock().unwrap().installed);
        assert_eq!(quit.kinds().last().unwrap(), msg::REMOTE_EXIT);
    }

    #[test]
    fn no_crossing_without_a_target_or_a_capture() {
        let mut rig = Rig::standard();
        rig.state.lock().unwrap().capture_fails = true;
        rig.cross();
        assert_eq!(rig.source.crossed_to(), None);
        assert!(!rig.gate().crossed());
        assert!(!rig.kinds().contains(&msg::REMOTE_ENTER.to_string()));

        let mut none = Rig::new(vec![Rect::new(0, 0, 1920, 1080)], None);
        assert!(!none.state.lock().unwrap().installed);
        none.target(Some(mac(Edge::Right)));
        none.advance(100);
        assert!(none.state.lock().unwrap().installed);
        none.target(None);
        none.cross();
        assert_eq!(none.source.crossed_to(), None);

        let mut slow = Rig::new(vec![Rect::new(0, 0, 1920, 1080)], None);
        slow.state.lock().unwrap().install_fails = true;
        slow.target(Some(mac(Edge::Right)));
        for _ in 0..30 {
            slow.advance(100);
        }
        let installs = slow.state.lock().unwrap().installs;
        assert!(
            (1..=2).contains(&installs),
            "every 2 s, not every tick: {installs}"
        );
    }

    #[test]
    fn a_hook_that_stops_answering_is_installed_again() {
        let mut rig = Rig::standard();
        rig.advance(100);
        assert!(rig.state.lock().unwrap().probes >= 1);
        rig.advance(1_100);
        assert_eq!(rig.source.reinstalls, 0);
        rig.cross();
        let now = rig.now;
        rig.source.heard("mac", now);
        rig.state.lock().unwrap().answering = vec!["mouse"];
        for step in [1_000, 600, 600] {
            rig.advance(step);
            let now = rig.now;
            rig.source.heard("mac", now);
        }
        assert_eq!(rig.source.reinstalls, 1);
        assert_eq!(rig.source.last_end, Some(EndReason::HookLost));
        let s = rig.state.lock().unwrap();
        assert!(s.installed);
        assert_eq!(s.installs, 2);
        assert!(!s.gate.as_ref().unwrap().crossed());
    }

    #[test]
    fn probes_are_rare_and_stop_while_the_pc_is_left_alone() {
        for moves in [false, true] {
            let mut rig = Rig::standard();
            {
                let mut s = rig.state.lock().unwrap();
                s.tick = Some(500);
                s.probe_moves_tick = moves;
            }
            rig.advance(100);
            let first = rig.state.lock().unwrap().probes;
            assert_eq!(first, 1);
            for _ in 0..30 {
                rig.advance(100);
            }
            assert_eq!(rig.state.lock().unwrap().probes, first);
            for _ in 0..300 {
                rig.advance(100);
            }
            assert_eq!(
                rig.state.lock().unwrap().probes,
                first,
                "left alone: nothing sent"
            );
            {
                let mut s = rig.state.lock().unwrap();
                s.tick = Some(s.tick.unwrap() + 1_000);
            }
            rig.advance(100);
            assert_eq!(rig.state.lock().unwrap().probes, first + 1);
            for _ in 0..100 {
                rig.advance(100);
            }
            assert_eq!(rig.state.lock().unwrap().probes, first + 1);
            rig.motion(500, 500, 3, 0);
            rig.advance(100);
            assert_eq!(rig.state.lock().unwrap().probes, first + 2);
        }

        let mut none = Rig::standard();
        none.state.lock().unwrap().probe_hooks.clear();
        for _ in 0..50 {
            none.advance(100);
        }
        assert_eq!(none.state.lock().unwrap().probes, 0);
        assert_eq!(none.source.reinstalls, 0);
    }
}
