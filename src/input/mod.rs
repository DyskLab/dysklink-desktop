//! The touchpad, keyboard, shortcuts, and media remote from a phone (`input` and `media`), as this PC's own pointer
//! and keys. [Control] turns the messages into steps for an [Injector]; the injectors in [os] press them: SendInput on
//! Windows, XTest on X11, and the desktop's Remote Desktop portal on Wayland. Keys go by US key position, as the
//! protocol says, and text is typed by character, so both are right on any keyboard layout.

#[cfg(feature = "gui")]
pub mod os;

use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

/// One `input` message, as the phone sends it.
#[skip_serializing_none]
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct InputEvent {
    pub kind: String,
    pub dx: Option<f32>,
    pub dy: Option<f32>,
    pub button: Option<String>,
    pub text: Option<String>,
    pub key: Option<String>,
}

/// The longest text taken in one `input` message, in characters.
pub const MAX_TEXT_CHARS: usize = 10_000;
/// The farthest one `move` or `scroll` goes, in pixels; more is cut down to this.
pub const MAX_STEP: f32 = 4000.0;
/// Phone scroll pixels per wheel notch.
pub const PIXELS_PER_NOTCH: f32 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Media {
    PlayPause,
    Next,
    Previous,
    VolumeUp,
    VolumeDown,
    Mute,
}

impl Media {
    pub fn parse(action: &str) -> Option<Media> {
        Some(match action {
            "play_pause" => Media::PlayPause,
            "next" => Media::Next,
            "previous" => Media::Previous,
            "volume_up" => Media::VolumeUp,
            "volume_down" => Media::VolumeDown,
            "mute" => Media::Mute,
            _ => return None,
        })
    }
}

/// A key by what it is on a US keyboard. [Key::Char] holds the unshifted character of a letter, digit, or punctuation
/// key, lowercase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Return,
    Backspace,
    Delete,
    Tab,
    Escape,
    Space,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
    PrintScreen,
    Ctrl,
    Shift,
    Alt,
    Win,
    Media(Media),
}

/// Letters, digits, and punctuation keys, unshifted, as on a US keyboard.
const CHAR_KEYS: &str = "abcdefghijklmnopqrstuvwxyz0123456789-=[]\\;',./`";
const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
const UNSHIFTED: &str = "`1234567890-=[]\\;',./";

impl Key {
    /// A key name from `input.key` or the last part of a shortcut. None for anything not on the list.
    pub fn named(name: &str) -> Option<Key> {
        Some(match name {
            "return" | "enter" => Key::Return,
            "delete" => Key::Backspace,
            "forwarddelete" => Key::Delete,
            "tab" => Key::Tab,
            "escape" | "esc" => Key::Escape,
            "space" => Key::Space,
            "left" => Key::Left,
            "right" => Key::Right,
            "up" => Key::Up,
            "down" => Key::Down,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            "printscreen" => Key::PrintScreen,
            _ => {
                if let Some(n) = name
                    .strip_prefix('f')
                    .and_then(|n| n.parse::<u8>().ok())
                    .filter(|n| (1..=12).contains(n))
                {
                    return Some(Key::F(n));
                }
                let mut chars = name.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if CHAR_KEYS.contains(c) => Key::Char(c),
                    _ => return None,
                }
            }
        })
    }

    fn modifier(name: &str) -> Option<Key> {
        Some(match name {
            "cmd" | "command" | "ctrl" | "control" => Key::Ctrl,
            "shift" => Key::Shift,
            "alt" | "opt" | "option" => Key::Alt,
            "win" | "super" | "meta" => Key::Win,
            _ => return None,
        })
    }

    /// The US key for a character and whether it needs Shift. None when no key types it.
    pub fn for_char(c: char) -> Option<(Key, bool)> {
        match c {
            ' ' => Some((Key::Space, false)),
            '\n' => Some((Key::Return, false)),
            '\t' => Some((Key::Tab, false)),
            'A'..='Z' => Some((Key::Char(c.to_ascii_lowercase()), true)),
            _ if CHAR_KEYS.contains(c) => Some((Key::Char(c), false)),
            _ => {
                let at = SHIFTED.chars().position(|s| s == c)?;
                Some((Key::Char(UNSHIFTED.chars().nth(at)?), true))
            }
        }
    }

    /// The Linux input code (evdev, `KEY_*`). For the main block it's also the PC set 1 scan code, which Windows uses.
    pub fn evdev(self) -> u16 {
        match self {
            Key::Char(c) => match c {
                '1'..='9' => 2 + (c as u16 - '1' as u16),
                '0' => 11,
                '-' => 12,
                '=' => 13,
                '[' => 26,
                ']' => 27,
                ';' => 39,
                '\'' => 40,
                '`' => 41,
                '\\' => 43,
                ',' => 51,
                '.' => 52,
                '/' => 53,
                _ => {
                    const ROWS: [(&str, u16); 3] =
                        [("qwertyuiop", 16), ("asdfghjkl", 30), ("zxcvbnm", 44)];
                    ROWS.iter()
                        .find_map(|(row, start)| {
                            row.chars().position(|r| r == c).map(|i| start + i as u16)
                        })
                        .unwrap_or(0)
                }
            },
            Key::Escape => 1,
            Key::Backspace => 14,
            Key::Tab => 15,
            Key::Return => 28,
            Key::Ctrl => 29,
            Key::Shift => 42,
            Key::Alt => 56,
            Key::Space => 57,
            Key::F(n @ 1..=10) => 58 + n as u16,
            Key::F(11) => 87,
            Key::F(_) => 88,
            Key::PrintScreen => 99,
            Key::Home => 102,
            Key::Up => 103,
            Key::PageUp => 104,
            Key::Left => 105,
            Key::Right => 106,
            Key::End => 107,
            Key::Down => 108,
            Key::PageDown => 109,
            Key::Delete => 111,
            Key::Win => 125,
            Key::Media(media) => match media {
                Media::Mute => 113,
                Media::VolumeDown => 114,
                Media::VolumeUp => 115,
                Media::Next => 163,
                Media::PlayPause => 164,
                Media::Previous => 165,
            },
        }
    }
}

/// A key with the modifiers held for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Combo {
    pub key: Key,
    pub modifiers: Vec<Key>,
}

/// "ctrl+shift+t" as T with Ctrl and Shift held. A modifier alone ("win") taps that key. None for anything not on
/// the lists.
pub fn parse_combo(text: &str) -> Option<Combo> {
    let lower = text.trim().to_lowercase();
    let parts: Vec<&str> = lower
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    match parts.as_slice() {
        [] => None,
        [one] if Key::modifier(one).is_some() => Some(Combo {
            key: Key::modifier(one)?,
            modifiers: Vec::new(),
        }),
        [mods @ .., last] => {
            let key = Key::named(last)?;
            let mut modifiers = Vec::new();
            for m in mods {
                let m = Key::modifier(m)?;
                if !modifiers.contains(&m) {
                    modifiers.push(m);
                }
            }
            Some(Combo { key, modifiers })
        }
    }
}

const PC_PREFIX: &str = "pc:";
const MAC_ORDER: [&str; 5] = ["fn", "ctrl", "opt", "shift", "cmd"];

/// Mac shortcuts, as the phone writes them, that mean something else on Windows. Empty: nothing to do here.
const WINDOWS_SHORTCUTS: [(&str, &str); 19] = [
    ("cmd+space", "win"),
    ("ctrl+up", "win+tab"),
    ("ctrl+down", "win+tab"),
    ("ctrl+left", "ctrl+win+left"),
    ("ctrl+right", "ctrl+win+right"),
    ("fn+f11", "win+d"),
    ("shift+cmd+3", "win+printscreen"),
    ("shift+cmd+4", "win+shift+s"),
    ("shift+cmd+5", "win+shift+s"),
    ("ctrl+cmd+space", "win+."),
    ("opt+cmd+escape", "ctrl+shift+escape"),
    ("ctrl+cmd+q", "win+l"),
    ("cmd+q", "alt+f4"),
    ("cmd+tab", "alt+tab"),
    ("shift+cmd+tab", "alt+shift+tab"),
    ("cmd+h", "win+down"),
    ("cmd+m", "win+down"),
    ("ctrl+cmd+f", "f11"),
    ("opt+space", ""),
];

/// The same for Linux desktops (GNOME, KDE, Xfce and the like, which mostly agree on these).
const LINUX_SHORTCUTS: [(&str, &str); 19] = [
    ("cmd+space", "win"),
    ("ctrl+up", "win"),
    ("ctrl+down", "win"),
    ("ctrl+left", "ctrl+alt+left"),
    ("ctrl+right", "ctrl+alt+right"),
    ("fn+f11", "win+d"),
    ("shift+cmd+3", "printscreen"),
    ("shift+cmd+4", "shift+printscreen"),
    ("shift+cmd+5", "printscreen"),
    ("ctrl+cmd+space", "ctrl+."),
    ("opt+cmd+escape", "ctrl+alt+escape"),
    ("ctrl+cmd+q", "win+l"),
    ("cmd+q", "alt+f4"),
    ("cmd+tab", "alt+tab"),
    ("shift+cmd+tab", "alt+shift+tab"),
    ("cmd+h", "win+h"),
    ("cmd+m", "win+h"),
    ("ctrl+cmd+f", "f11"),
    ("opt+space", ""),
];

/// A shortcut from the phone as this PC's, for [parse_combo]. The deck speaks Mac shortcuts: most stay the same with
/// Command as Ctrl (Copy, Save, New tab); the ones that only mean something on a Mac become what does the same here
/// (Spotlight is the Start menu, Lock screen is Win+L). `pc:` shortcuts (`pc-keys`) are pressed as they are.
pub fn pc_shortcut(shortcut: &str, windows: bool) -> Option<String> {
    let lower = shortcut.to_lowercase().replace(' ', "");
    if let Some(rest) = lower.strip_prefix(PC_PREFIX) {
        let parts: Vec<&str> = rest.split('+').filter(|p| !p.is_empty()).collect();
        let (_, mods) = parts.split_last()?;
        if mods
            .iter()
            .any(|m| !["ctrl", "alt", "shift", "win"].contains(m))
        {
            return None;
        }
        return Some(parts.join("+"));
    }
    let parts: Vec<&str> = lower.split('+').filter(|p| !p.is_empty()).collect();
    let (key, mods) = parts.split_last()?;
    let mut mods: Vec<&str> = mods
        .iter()
        .map(|m| match *m {
            "command" => "cmd",
            "option" | "alt" => "opt",
            "control" => "ctrl",
            "super" | "meta" => "win",
            other => other,
        })
        .collect();
    if mods.iter().any(|m| !MAC_ORDER.contains(m) && *m != "win") {
        return None;
    }
    mods.sort_by_key(|m| {
        MAC_ORDER
            .iter()
            .position(|o| o == m)
            .unwrap_or(MAC_ORDER.len())
    });
    mods.dedup();
    let normal = mods
        .iter()
        .chain(std::iter::once(key))
        .copied()
        .collect::<Vec<_>>()
        .join("+");
    let table: &[(&str, &str)] = if windows {
        &WINDOWS_SHORTCUTS
    } else {
        &LINUX_SHORTCUTS
    };
    if let Some((_, pc)) = table.iter().find(|(mac, _)| *mac == normal) {
        return (!pc.is_empty()).then(|| pc.to_string());
    }
    // Anything else: Command is Ctrl (Command and Control together are one Ctrl), Option is Alt, fn is dropped.
    let mut pc = Vec::new();
    if mods.contains(&"ctrl") || mods.contains(&"cmd") {
        pc.push("ctrl");
    }
    if mods.contains(&"opt") {
        pc.push("alt");
    }
    if mods.contains(&"shift") {
        pc.push("shift");
    }
    if mods.contains(&"win") {
        pc.push("win");
    }
    pc.push(key);
    Some(pc.join("+"))
}

/// What presses keys and moves the pointer on this PC. Each call is one step; errors are logged by [Control].
pub trait Injector: Send {
    /// Moves the pointer by whole pixels.
    fn move_by(&mut self, dx: i32, dy: i32) -> anyhow::Result<()>;
    /// Puts the pointer at a place on the desktop, for taps on this PC's screen shown on a phone.
    fn move_to(&mut self, _x: i32, _y: i32) -> anyhow::Result<()> {
        anyhow::bail!("Can't place the pointer here")
    }
    fn button(&mut self, right: bool, down: bool) -> anyhow::Result<()>;
    /// Wheel notches; positive scrolls down.
    fn wheel(&mut self, notches: i32) -> anyhow::Result<()>;
    fn key(&mut self, key: Key, down: bool) -> anyhow::Result<()>;
    /// Types characters, whatever the keyboard layout. No newlines or tabs: [Control] presses those keys.
    fn text(&mut self, text: &str) -> anyhow::Result<()>;
    /// Asks the desktop for permission again, where it has to give it (Wayland).
    fn ask(&mut self) {}
    /// Where the pointer is, in the desktop's pixels, for a Mac using this PC.
    fn pointer(&mut self) -> Option<(i32, i32)> {
        None
    }
    /// The monitors, in the desktop's pixels.
    fn displays(&mut self) -> Vec<crate::shared::Rect> {
        Vec::new()
    }
    /// A button by a Mac's number: 0 left, 1 right, 2 middle, 3 back, 4 forward.
    fn mouse_button(&mut self, number: i32, down: bool) -> anyhow::Result<()> {
        match number {
            0 => self.button(false, down),
            1 => self.button(true, down),
            _ => anyhow::bail!("No mouse button {number} here"),
        }
    }
    /// Sideways wheel notches; positive scrolls right.
    fn hwheel(&mut self, _notches: i32) -> anyhow::Result<()> {
        anyhow::bail!("No sideways scrolling here")
    }
    /// A key by its Linux key code, which is its US position.
    fn scan(&mut self, _evdev: u16, _down: bool) -> anyhow::Result<()> {
        anyhow::bail!("Can't press keys by position here")
    }
}

/// The phone's `input` and `media` on one [Injector], keeping the fractions of pixels between messages.
pub struct Control {
    move_rest: (f32, f32),
    scroll_rest: f32,
    windows: bool,
}

/// One step for an [Injector], so [Control] can be tested without one.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Move(i32, i32),
    /// To a place on the desktop, in its pixels (Windows: physical pixels of the virtual screen; X11: the root's).
    MoveTo(i32, i32),
    Button {
        right: bool,
        down: bool,
    },
    Wheel(i32),
    Key(Key, bool),
    Text(String),
}

fn finite(value: Option<f32>) -> f32 {
    value
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(-MAX_STEP, MAX_STEP)
}

fn tap(steps: &mut Vec<Step>, combo: &Combo) {
    steps.extend(combo.modifiers.iter().map(|m| Step::Key(*m, true)));
    steps.push(Step::Key(combo.key, true));
    steps.push(Step::Key(combo.key, false));
    steps.extend(combo.modifiers.iter().rev().map(|m| Step::Key(*m, false)));
}

impl Control {
    pub fn new(windows: bool) -> Control {
        Control {
            move_rest: (0.0, 0.0),
            scroll_rest: 0.0,
            windows,
        }
    }

    /// The steps for one `input` message. Anything not on the lists gives none.
    pub fn steps(&mut self, event: &InputEvent) -> Vec<Step> {
        let mut steps = Vec::new();
        match event.kind.as_str() {
            "move" => {
                // Slow moves come in fractions of a pixel, so the rest is kept for the next one.
                self.move_rest.0 += finite(event.dx);
                self.move_rest.1 += finite(event.dy);
                let (x, y) = (self.move_rest.0.round(), self.move_rest.1.round());
                self.move_rest.0 -= x;
                self.move_rest.1 -= y;
                if x != 0.0 || y != 0.0 {
                    steps.push(Step::Move(x as i32, y as i32));
                }
            }
            "click" => {
                let right = event.button.as_deref() == Some("right");
                steps.push(Step::Button { right, down: true });
                steps.push(Step::Button { right, down: false });
            }
            "scroll" => {
                // Pixels with up as positive, as macOS has them.
                self.scroll_rest -= finite(event.dy);
                let notches = (self.scroll_rest / PIXELS_PER_NOTCH).trunc();
                if notches != 0.0 {
                    self.scroll_rest -= notches * PIXELS_PER_NOTCH;
                    steps.push(Step::Wheel(notches as i32));
                }
            }
            "text" => {
                let text = event.text.as_deref().unwrap_or_default();
                if text.chars().count() > MAX_TEXT_CHARS {
                    return steps;
                }
                let mut run = String::new();
                for c in text.chars() {
                    let key = match c {
                        '\n' => Some(Key::Return),
                        '\t' => Some(Key::Tab),
                        '\r' => continue,
                        _ => None,
                    };
                    match key {
                        Some(key) => {
                            if !run.is_empty() {
                                steps.push(Step::Text(std::mem::take(&mut run)));
                            }
                            tap(
                                &mut steps,
                                &Combo {
                                    key,
                                    modifiers: Vec::new(),
                                },
                            );
                        }
                        None if !c.is_control() => run.push(c),
                        None => {}
                    }
                }
                if !run.is_empty() {
                    steps.push(Step::Text(run));
                }
            }
            "key" => {
                if let Some(key) = event.key.as_deref().and_then(Key::named) {
                    tap(
                        &mut steps,
                        &Combo {
                            key,
                            modifiers: Vec::new(),
                        },
                    );
                }
            }
            "shortcut" => {
                if let Some(combo) = event
                    .key
                    .as_deref()
                    .and_then(|k| pc_shortcut(k, self.windows))
                    .and_then(|k| parse_combo(&k))
                {
                    tap(&mut steps, &combo);
                }
            }
            _ => {}
        }
        steps
    }

    /// Presses the steps of one `input` message. Stops at the first step that fails, letting go of held keys.
    pub fn handle(&mut self, event: &InputEvent, out: &mut dyn Injector) {
        let steps = self.steps(event);
        run(&steps, out);
    }
}

/// What may come in `macscreen.pointer`, as on the Mac.
pub const POINTER_KINDS: [&str; 7] = ["move", "down", "drag", "up", "click", "double", "right"];

/// The steps for a tap or drag on this PC's screen shown on a phone, at [x], [y] in desktop pixels. A `double` is one
/// more click: the first tap was a click already, and a second one soon after is a double-click to Windows and X11.
pub fn pointer_steps(kind: &str, x: i32, y: i32) -> Vec<Step> {
    let left = |down| Step::Button { right: false, down };
    let at = Step::MoveTo(x, y);
    match kind {
        "move" | "drag" => vec![at],
        "down" => vec![at, left(true)],
        "up" => vec![at, left(false)],
        "click" | "double" => vec![at, left(true), left(false)],
        "right" => vec![
            at,
            Step::Button {
                right: true,
                down: true,
            },
            Step::Button {
                right: true,
                down: false,
            },
        ],
        _ => Vec::new(),
    }
}

/// The key tap for a media button, for injectors that have media keys.
pub fn media_steps(media: Media) -> Vec<Step> {
    vec![
        Step::Key(Key::Media(media), true),
        Step::Key(Key::Media(media), false),
    ]
}

pub fn run(steps: &[Step], out: &mut dyn Injector) {
    let mut held: Vec<Key> = Vec::new();
    for step in steps {
        let result = match step {
            Step::Move(x, y) => out.move_by(*x, *y),
            Step::MoveTo(x, y) => out.move_to(*x, *y),
            Step::Button { right, down } => out.button(*right, *down),
            Step::Wheel(n) => out.wheel(*n),
            Step::Key(key, down) => {
                if *down {
                    held.push(*key);
                } else {
                    held.retain(|k| k != key);
                }
                out.key(*key, *down)
            }
            Step::Text(text) => out.text(text),
        };
        if let Err(error) = result {
            log::warn!("INPUT_FAILED {error:#}");
            for key in held.iter().rev() {
                let _ = out.key(*key, false);
            }
            return;
        }
    }
}

/// How the pointer and keys reach other apps on this PC now, for the window and `info.inputTrusted`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// SendInput or XTest: works now.
    Ready,
    /// Wayland: the desktop must allow it first. [asking] while its dialog is up.
    NeedsPermission {
        asking: bool,
        refused: bool,
        error: Option<String>,
    },
    /// Nothing works here; the text says why.
    None(String),
}

impl Route {
    pub fn ready(&self) -> bool {
        *self == Route::Ready
    }

    /// Whether input may still come through, so the phone keeps its touchpad on: ready, or Wayland until the user said no.
    pub fn usable(&self) -> bool {
        match self {
            Route::Ready => true,
            Route::NeedsPermission { refused, .. } => !refused,
            Route::None(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: &str) -> InputEvent {
        InputEvent {
            kind: kind.into(),
            ..Default::default()
        }
    }

    #[test]
    fn keys_by_us_position() {
        assert_eq!(Key::named("a"), Some(Key::Char('a')));
        assert_eq!(Key::named("f12"), Some(Key::F(12)));
        assert_eq!(Key::named("f13"), None);
        assert_eq!(Key::named("delete"), Some(Key::Backspace));
        assert_eq!(Key::named("ab"), None);
        assert_eq!(Key::Char('q').evdev(), 16);
        assert_eq!(Key::Char('m').evdev(), 50);
        assert_eq!(Key::Char('0').evdev(), 11);
        assert_eq!(Key::Char('/').evdev(), 53);
        assert_eq!(Key::F(10).evdev(), 68);
        assert_eq!(Key::F(11).evdev(), 87);
        assert!(CHAR_KEYS.chars().all(|c| Key::Char(c).evdev() != 0));
        assert_eq!(Key::for_char('?'), Some((Key::Char('/'), true)));
        assert_eq!(Key::for_char('Q'), Some((Key::Char('q'), true)));
        assert_eq!(Key::for_char('é'), None);
    }

    #[test]
    fn mac_shortcuts_become_pc_ones() {
        assert_eq!(pc_shortcut("cmd+c", true).as_deref(), Some("ctrl+c"));
        assert_eq!(
            pc_shortcut("cmd+shift+4", true).as_deref(),
            Some("win+shift+s")
        );
        assert_eq!(
            pc_shortcut("shift+cmd+4", false).as_deref(),
            Some("shift+printscreen")
        );
        assert_eq!(pc_shortcut("cmd+space", false).as_deref(), Some("win"));
        assert_eq!(pc_shortcut("opt+space", true), None);
        assert_eq!(pc_shortcut("ctrl+cmd+t", true).as_deref(), Some("ctrl+t"));
        assert_eq!(
            pc_shortcut("opt+fn+left", true).as_deref(),
            Some("alt+left")
        );
        assert_eq!(pc_shortcut("hyper+a", true), None);
        assert_eq!(
            pc_shortcut("pc:win+shift+s", true).as_deref(),
            Some("win+shift+s")
        );
        assert_eq!(pc_shortcut("pc:cmd+s", true), None);
        assert_eq!(
            parse_combo("win"),
            Some(Combo {
                key: Key::Win,
                modifiers: vec![]
            })
        );
        assert_eq!(
            parse_combo("ctrl+shift+escape"),
            Some(Combo {
                key: Key::Escape,
                modifiers: vec![Key::Ctrl, Key::Shift]
            })
        );
        assert_eq!(parse_combo("ctrl+nope"), None);
    }

    #[test]
    fn keeps_fractions_of_pixels() {
        let mut control = Control::new(true);
        let mut moving = |dx: f32| {
            control.steps(&InputEvent {
                dx: Some(dx),
                dy: Some(0.0),
                ..event("move")
            })
        };
        assert!(moving(0.2).is_empty());
        assert!(moving(0.2).is_empty());
        assert_eq!(moving(0.2), vec![Step::Move(1, 0)]);
        assert_eq!(moving(f32::NAN), vec![]);
        assert_eq!(moving(1e9), vec![Step::Move(4000, 0)]);

        let mut scrolling = |dy: f32| {
            control.steps(&InputEvent {
                dy: Some(dy),
                ..event("scroll")
            })
        };
        assert!(scrolling(30.0).is_empty());
        // Up on the phone is up here: negative notches.
        assert_eq!(scrolling(30.0), vec![Step::Wheel(-1)]);
        assert_eq!(scrolling(-100.0), vec![Step::Wheel(2)]);
    }

    #[test]
    fn text_keys_and_shortcuts() {
        let mut control = Control::new(false);
        let typed = control.steps(&InputEvent {
            text: Some("hé\nya\u{7}".into()),
            ..event("text")
        });
        assert_eq!(
            typed,
            vec![
                Step::Text("hé".into()),
                Step::Key(Key::Return, true),
                Step::Key(Key::Return, false),
                Step::Text("ya".into())
            ]
        );
        assert_eq!(
            control.steps(&InputEvent {
                key: Some("power".into()),
                ..event("key")
            }),
            vec![]
        );
        let shortcut = control.steps(&InputEvent {
            key: Some("cmd+z".into()),
            ..event("shortcut")
        });
        assert_eq!(
            shortcut,
            vec![
                Step::Key(Key::Ctrl, true),
                Step::Key(Key::Char('z'), true),
                Step::Key(Key::Char('z'), false),
                Step::Key(Key::Ctrl, false)
            ]
        );
        let click = control.steps(&InputEvent {
            button: Some("right".into()),
            ..event("click")
        });
        assert_eq!(
            click,
            vec![
                Step::Button {
                    right: true,
                    down: true
                },
                Step::Button {
                    right: true,
                    down: false
                }
            ]
        );
        let long = "x".repeat(MAX_TEXT_CHARS + 1);
        assert!(control
            .steps(&InputEvent {
                text: Some(long),
                ..event("text")
            })
            .is_empty());
    }

    struct Failing(Vec<Step>);

    impl Injector for Failing {
        fn move_by(&mut self, _: i32, _: i32) -> anyhow::Result<()> {
            Ok(())
        }
        fn button(&mut self, _: bool, _: bool) -> anyhow::Result<()> {
            Ok(())
        }
        fn wheel(&mut self, _: i32) -> anyhow::Result<()> {
            Ok(())
        }
        fn key(&mut self, key: Key, down: bool) -> anyhow::Result<()> {
            self.0.push(Step::Key(key, down));
            if key == Key::Char('z') && down {
                anyhow::bail!("refused");
            }
            Ok(())
        }
        fn text(&mut self, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn lets_go_of_held_keys_when_a_step_fails() {
        let mut out = Failing(Vec::new());
        Control::new(true).handle(
            &InputEvent {
                key: Some("cmd+shift+z".into()),
                ..event("shortcut")
            },
            &mut out,
        );
        assert_eq!(
            out.0,
            vec![
                Step::Key(Key::Ctrl, true),
                Step::Key(Key::Shift, true),
                Step::Key(Key::Char('z'), true),
                Step::Key(Key::Char('z'), false),
                Step::Key(Key::Shift, false),
                Step::Key(Key::Ctrl, false),
            ]
        );
    }
}
