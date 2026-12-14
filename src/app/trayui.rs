//! The tray menu: gathers what its parts show once a second, carries out what's clicked, and the card in Settings that
//! chooses the parts.

use super::{clipui, tray, AppWindow, ClipData, KeyLockData, TidyData, TrayData, TrayRow, Ui};
use dysklink::traymenu::{self, Facts, Layout, Phone, Section};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

const ORDER: &str = "tray.order";
const SHOWN: &str = "tray.shown";
const GNOME_COMMAND: &str = if cfg!(target_os = "linux") { "sudo apt install gnome-shell-extension-appindicator" } else { "" };

fn facts(window: &AppWindow, ui: &Ui) -> Facts {
    let mut facts = Facts {
        stay_active: window.get_stay_active(),
        login: window.get_autostart_available().then(|| window.get_start_at_login()),
        can_lock_screen: cfg!(any(windows, target_os = "linux")),
        ..Default::default()
    };
    if let Some(hub) = ui.hub() {
        facts.phones = hub
            .phones()
            .into_iter()
            .filter(|p| p.paired && !p.is_computer())
            .map(|p| Phone {
                battery: p.info.as_ref().and_then(|i| i.battery_percent),
                charging: p.info.as_ref().and_then(|i| i.is_charging).unwrap_or(false),
                id: p.id,
                name: p.name,
                connected: p.connected,
                ringing: p.ringing,
            })
            .collect();
        facts.pomodoro =
            hub.notch.tray_text().map(|left| (left, hub.notch.tools().pomodoro.state.is_running()));
    }
    let lock = window.global::<KeyLockData>();
    facts.keyboard_locked = lock.get_note().is_empty().then(|| lock.get_locked());
    let tidy = window.global::<TidyData>();
    if tidy.get_problem().is_empty() {
        facts.layouts = tidy.get_saved().iter().map(|c| c.id.to_string()).collect();
    }
    if window.global::<ClipData>().get_on() {
        let history = ui.history.lock().unwrap();
        facts.copies = history.search("").iter().take(5).map(|e| (e.id, clipui::short(&e.text))).collect();
    }
    facts
}

fn lock_screen() {
    let (program, argument) = if cfg!(windows) {
        ("rundll32.exe", "user32.dll,LockWorkStation")
    } else {
        ("loginctl", "lock-session")
    };
    if let Err(error) = std::process::Command::new(program).arg(argument).spawn() {
        log::warn!("Couldn't lock the screen: {error}");
    }
}

fn open(window: &AppWindow) {
    let _ = window.show();
}

/// Does what the clicked entry says.
fn activate(window: &AppWindow, ui: &Ui, id: &str) {
    let (name, argument) = id.split_once(':').unwrap_or((id, ""));
    let hub = ui.hub();
    match (name, hub) {
        ("open", _) => open(window),
        ("quit", _) => {
            let _ = slint::quit_event_loop();
        }
        ("ring" | "stop-ring", Some(hub)) => hub.ring(argument, name == "ring"),
        ("send", _) => window.invoke_send_files(argument.into()),
        ("pomodoro", Some(hub)) => {
            hub.notch.toggle_pomodoro();
        }
        ("pomodoro-skip", Some(hub)) => {
            hub.notch.skip_pomodoro();
        }
        ("stay-active", _) => {
            let on = !window.get_stay_active();
            window.set_stay_active(on);
            window.invoke_stay_active_toggled(on);
        }
        ("lock-keyboard", _) => window.global::<KeyLockData>().invoke_lock(),
        ("unlock-keyboard", _) => window.global::<KeyLockData>().invoke_unlock(),
        ("layout", _) => {
            // The windows as they are now.
            let tidy = window.global::<TidyData>();
            tidy.invoke_refresh();
            tidy.invoke_restore(argument.into());
        }
        ("copy", _) => {
            let text = argument.parse().ok().and_then(|id| ui.history.lock().unwrap().text(id).map(str::to_string));
            if let Some(text) = text {
                ui.set_clipboard(&text);
            }
        }
        ("lock-screen", _) => lock_screen(),
        ("login", _) => window.invoke_start_at_login_toggled(!window.get_start_at_login()),
        _ => {}
    }
}

fn layout(ui: &Ui) -> Layout {
    Layout::read(ui.settings.string(ORDER).as_deref(), ui.settings.string(SHOWN).as_deref())
}

fn show_rows(window: &AppWindow, layout: &Layout) {
    let last = layout.order.len() - 1;
    let rows: Vec<TrayRow> = layout
        .order
        .iter()
        .enumerate()
        .map(|(i, s)| TrayRow {
            id: s.id().into(),
            label: s.label().into(),
            note: s.note().into(),
            shown: layout.shown.contains(s),
            first: i == 0,
            last: i == last,
        })
        .collect();
    window.global::<TrayData>().set_rows(ModelRc::new(VecModel::from(rows)));
}

/// [has_tray] is false on desktops that show no tray icons.
pub fn setup(window: &AppWindow, ui: &Arc<Ui>, has_tray: bool) -> Option<Rc<slint::Timer>> {
    let data = window.global::<TrayData>();
    data.set_available(has_tray);
    data.set_command(GNOME_COMMAND.into());
    show_rows(window, &layout(ui));
    if !has_tray {
        return None;
    }

    let shown: Rc<RefCell<Vec<traymenu::Entry>>> = Rc::default();
    let (w, u) = (window.as_weak(), ui.clone());
    let refresh: Rc<dyn Fn()> = {
        let shown = shown.clone();
        Rc::new(move || {
            let Some(window) = w.upgrade() else { return };
            let facts = facts(&window, &u);
            let menu = traymenu::build(&layout(&u), &facts);
            let tooltip = facts.pomodoro.map(|p| p.0);
            if *shown.borrow() != menu {
                shown.borrow_mut().clone_from(&menu);
                tray::set_menu(menu, tooltip);
            }
        })
    };
    refresh();

    let (w, u, again) = (window.as_weak(), ui.clone(), refresh.clone());
    data.on_activate(move |id| {
        let Some(window) = w.upgrade() else { return };
        activate(&window, &u, &id);
        // A tick the system moved by itself is set right again.
        shown.borrow_mut().clear();
        again();
    });

    let change = |apply: fn(&mut Layout, Section, i32)| {
        let (w, u, again) = (window.as_weak(), ui.clone(), refresh.clone());
        move |id: slint::SharedString, value: i32| {
            let (Some(window), Some(section)) = (w.upgrade(), Section::from_id(&id)) else { return };
            let mut layout = layout(&u);
            apply(&mut layout, section, value);
            u.settings.set(ORDER, &layout.order_text());
            u.settings.set(SHOWN, &layout.shown_text());
            show_rows(&window, &layout);
            again();
        }
    };
    let show = change(|l, s, on| l.set_shown(s, on != 0));
    data.on_set_shown(move |id, on| show(id, i32::from(on)));
    data.on_shift(change(Layout::shift));

    let timer = Rc::new(slint::Timer::default());
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || refresh());
    Some(timer)
}

pub fn sample(window: &AppWindow) {
    let data = window.global::<TrayData>();
    data.set_available(true);
    show_rows(window, &Layout::read(None, None));
}
