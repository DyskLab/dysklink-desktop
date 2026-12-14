//! What the tray menu holds: which parts, in what order (chosen in Settings), and the entries they make. Drawing it is
//! up to each system's tray; a click comes back as the entry's id.

/// A part of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Devices,
    FindPhone,
    SendFile,
    Pomodoro,
    StayActive,
    KeyboardLock,
    Layouts,
    Clipboard,
    LockScreen,
    Login,
}

impl Section {
    pub const ALL: [Section; 10] = [
        Section::Pomodoro,
        Section::Devices,
        Section::FindPhone,
        Section::SendFile,
        Section::StayActive,
        Section::KeyboardLock,
        Section::Layouts,
        Section::Clipboard,
        Section::LockScreen,
        Section::Login,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Section::Devices => "devices",
            Section::FindPhone => "find-phone",
            Section::SendFile => "send-file",
            Section::Pomodoro => "pomodoro",
            Section::StayActive => "stay-active",
            Section::KeyboardLock => "keyboard-lock",
            Section::Layouts => "layouts",
            Section::Clipboard => "clipboard",
            Section::LockScreen => "lock-screen",
            Section::Login => "login",
        }
    }

    pub fn from_id(id: &str) -> Option<Section> {
        Section::ALL.into_iter().find(|s| s.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Section::Devices => "Phones and battery",
            Section::FindPhone => "Ring phone",
            Section::SendFile => "Send a file to the phone",
            Section::Pomodoro => "Pomodoro",
            Section::StayActive => "Stay active",
            Section::KeyboardLock => "Lock keyboard",
            Section::Layouts => "Window layouts",
            Section::Clipboard => "Recent copies",
            Section::LockScreen => "Lock screen",
            Section::Login => "Start at login",
        }
    }

    /// When a part only shows now and then.
    pub fn note(self) -> &'static str {
        match self {
            Section::FindPhone | Section::SendFile => "Shows while a phone is connected",
            Section::KeyboardLock => "Shows where the keyboard can be locked",
            Section::Layouts => "Shows once a layout is saved on the Windows page",
            Section::Clipboard => "Shows the last 5 while clipboard history is on",
            _ => "",
        }
    }
}

const DEFAULT_SHOWN: [Section; 5] =
    [Section::Pomodoro, Section::Devices, Section::StayActive, Section::Layouts, Section::Login];

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub order: Vec<Section>,
    pub shown: Vec<Section>,
}

impl Layout {
    /// From what [order_text] and [shown_text] saved; None is nothing saved yet.
    pub fn read(order: Option<&str>, shown: Option<&str>) -> Layout {
        let parse = |text: &str| {
            let mut list: Vec<Section> = Vec::new();
            for section in text.split(',').filter_map(Section::from_id) {
                if !list.contains(&section) {
                    list.push(section);
                }
            }
            list
        };
        let mut sections = order.map(parse).unwrap_or_default();
        // Parts added in later versions go at the end.
        for section in Section::ALL {
            if !sections.contains(&section) {
                sections.push(section);
            }
        }
        Layout { order: sections, shown: shown.map_or_else(|| DEFAULT_SHOWN.to_vec(), parse) }
    }

    pub fn order_text(&self) -> String {
        self.order.iter().map(|s| s.id()).collect::<Vec<_>>().join(",")
    }

    pub fn shown_text(&self) -> String {
        self.shown.iter().map(|s| s.id()).collect::<Vec<_>>().join(",")
    }

    pub fn set_shown(&mut self, section: Section, on: bool) {
        self.shown.retain(|s| *s != section);
        if on {
            self.shown.push(section);
        }
    }

    /// Moves a part up (-1) or down (1).
    pub fn shift(&mut self, section: Section, step: i32) {
        let Some(from) = self.order.iter().position(|s| *s == section) else {
            return;
        };
        let to = from as i32 + step;
        if to >= 0 && (to as usize) < self.order.len() {
            self.order.swap(from, to as usize);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// A line to read; not clickable.
    Text(String),
    Action { id: String, label: String },
    Check { id: String, label: String, on: bool },
    Submenu { label: String, items: Vec<Entry> },
    Separator,
}

#[derive(Clone, Debug, Default)]
pub struct Phone {
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub battery: Option<i32>,
    pub charging: bool,
    pub ringing: bool,
}

/// What the parts show now.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// The paired phones.
    pub phones: Vec<Phone>,
    /// The countdown while the Pomodoro is started, and whether it's running.
    pub pomodoro: Option<(String, bool)>,
    pub stay_active: bool,
    /// Whether it's locked, where it can be.
    pub keyboard_locked: Option<bool>,
    pub layouts: Vec<String>,
    /// The newest copies: id and one line of the text.
    pub copies: Vec<(u64, String)>,
    pub can_lock_screen: bool,
    pub login: Option<bool>,
}

fn action(id: impl Into<String>, label: impl Into<String>) -> Entry {
    Entry::Action { id: id.into(), label: label.into() }
}

fn part(section: Section, facts: &Facts) -> Vec<Entry> {
    let connected = || facts.phones.iter().filter(|p| p.connected);
    match section {
        Section::Devices => facts
            .phones
            .iter()
            .map(|p| {
                let state = match (p.connected, p.battery) {
                    (false, _) => "not connected".to_string(),
                    (true, None) => "connected".to_string(),
                    (true, Some(b)) => format!("{b}%{}", if p.charging { ", charging" } else { "" }),
                };
                action(format!("open:{}", p.id), format!("{}: {state}", p.name))
            })
            .collect(),
        Section::FindPhone => connected()
            .map(|p| {
                if p.ringing {
                    action(format!("stop-ring:{}", p.id), format!("Stop ringing {}", p.name))
                } else {
                    action(format!("ring:{}", p.id), format!("Ring {}", p.name))
                }
            })
            .collect(),
        Section::SendFile => {
            connected().map(|p| action(format!("send:{}", p.id), format!("Send a file to {}…", p.name))).collect()
        }
        Section::Pomodoro => match &facts.pomodoro {
            None => vec![action("pomodoro", "Start Pomodoro")],
            Some((left, running)) => vec![
                Entry::Text(left.clone()),
                action("pomodoro", if *running { "Pause Pomodoro" } else { "Resume Pomodoro" }),
                action("pomodoro-skip", "Skip to the next round"),
            ],
        },
        Section::StayActive => {
            vec![Entry::Check { id: "stay-active".into(), label: "Stay active".into(), on: facts.stay_active }]
        }
        Section::KeyboardLock => match facts.keyboard_locked {
            Some(true) => vec![action("unlock-keyboard", "Unlock keyboard")],
            Some(false) => vec![action("lock-keyboard", "Lock keyboard")],
            None => Vec::new(),
        },
        Section::Layouts if !facts.layouts.is_empty() => vec![Entry::Submenu {
            label: "Window layouts".into(),
            items: facts.layouts.iter().map(|n| action(format!("layout:{n}"), n.clone())).collect(),
        }],
        Section::Clipboard if !facts.copies.is_empty() => vec![Entry::Submenu {
            label: "Recent copies".into(),
            items: facts.copies.iter().map(|(id, line)| action(format!("copy:{id}"), line.clone())).collect(),
        }],
        Section::LockScreen if facts.can_lock_screen => vec![action("lock-screen", "Lock screen")],
        Section::Login => facts
            .login
            .map(|on| Entry::Check { id: "login".into(), label: "Start at login".into(), on })
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// The whole menu. Open and Quit are always there.
pub fn build(layout: &Layout, facts: &Facts) -> Vec<Entry> {
    let mut menu = vec![action("open", "Open DyskLink")];
    for section in layout.order.iter().filter(|s| layout.shown.contains(s)) {
        let entries = part(*section, facts);
        if !entries.is_empty() {
            menu.push(Entry::Separator);
            menu.extend(entries);
        }
    }
    menu.push(Entry::Separator);
    menu.push(action("quit", "Quit"));
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chosen_parts_make_the_menu_in_order() {
        let mut layout = Layout::read(None, None);
        let facts = Facts {
            phones: vec![Phone { id: "a".into(), name: "Pixel".into(), connected: true, battery: Some(80), ..Default::default() }],
            ..Default::default()
        };
        let menu = build(&layout, &facts);
        assert_eq!(menu[0], action("open", "Open DyskLink"));
        assert_eq!(menu[2], action("pomodoro", "Start Pomodoro"));
        assert_eq!(menu[4], action("open:a", "Pixel: 80%"));
        assert_eq!(*menu.last().unwrap(), action("quit", "Quit"));
        // Nothing saved or unknown: no empty parts, no doubled lines.
        assert!(!menu.windows(2).any(|w| w[0] == Entry::Separator && w[1] == Entry::Separator));
        layout.set_shown(Section::Pomodoro, false);
        layout.set_shown(Section::FindPhone, true);
        assert_eq!(build(&layout, &facts)[4], action("ring:a", "Ring Pixel"));
    }

    #[test]
    fn choices_are_kept() {
        let mut layout = Layout::read(None, None);
        layout.shift(Section::Devices, -1);
        layout.shift(Section::Devices, -1);
        layout.set_shown(Section::Login, false);
        assert_eq!(layout.order[0], Section::Devices);
        assert_eq!(Layout::read(Some(&layout.order_text()), Some(&layout.shown_text())), layout);
        // All off stays all off, and a part from a later version lands at the end.
        let read = Layout::read(Some("login,nope,login"), Some(""));
        assert!(read.shown.is_empty());
        assert_eq!(read.order[0], Section::Login);
        assert_eq!(read.order.len(), Section::ALL.len());
    }
}
