//! "Second display" in Settings, on Windows: the switch, and installing or removing the display driver it needs.

use super::AppWindow;
use dysklink::hub::Hub;
use dysklink::settings::Settings;
use slint::ComponentHandle;
use std::sync::Arc;

const SWITCH: &str = "vddExperiment";

/// Read again when the window gets focus: the driver can change outside DyskLink.
pub fn refresh(window: &AppWindow) {
    #[cfg(windows)]
    {
        use dysklink::screenout::vdd::{self, win};
        // What the card shows: 1 off, 2 no driver in this copy, 3 not installed, 4 installed.
        window.set_vdd_state(if !vdd::is_on() {
            1
        } else if win::installed() {
            4
        } else if vdd::bundled(&win::program_dir()).is_some() {
            3
        } else {
            2
        });
    }
    // 0: not Windows, so no card.
    #[cfg(not(windows))]
    window.set_vdd_state(0);
}

pub fn setup(window: &AppWindow, settings: &Arc<Settings>, hub: &Arc<Hub>) {
    dysklink::screenout::vdd::ON.store(settings.bool(SWITCH, false), std::sync::atomic::Ordering::SeqCst);
    #[cfg(windows)]
    dysklink::screenout::vdd::win::tidy_up();
    refresh(window);

    let (w, s, h) = (window.as_weak(), settings.clone(), Arc::downgrade(hub));
    window.on_vdd_toggled(move |on| {
        let (Some(w), Some(hub)) = (w.upgrade(), h.upgrade()) else { return };
        s.set_bool(SWITCH, on);
        dysklink::screenout::vdd::ON.store(on, std::sync::atomic::Ordering::SeqCst);
        if !on {
            hub.stop_screen_out(Some(dysklink::screenout::SWITCHED_OFF));
        }
        w.set_vdd_error("".into());
        refresh(&w);
        hub.hello_changed();
    });

    let (w, h) = (window.as_weak(), Arc::downgrade(hub));
    window.on_vdd_driver(move |remove| {
        let Some(w) = w.upgrade() else { return };
        w.set_vdd_error("".into());
        change(&w, h.clone(), remove);
    });
}

#[cfg(windows)]
fn change(window: &AppWindow, hub: std::sync::Weak<Hub>, remove: bool) {
    use dysklink::screenout::vdd::{self, win};
    let Some(dir) = vdd::bundled(&win::program_dir()) else {
        return;
    };
    if remove {
        if let Some(hub) = hub.upgrade() {
            hub.stop_screen_out(Some(dysklink::screenout::SWITCHED_OFF));
        }
    }
    window.set_vdd_busy(true);
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let done = win::change_driver(&dir, remove);
        let _ = weak.upgrade_in_event_loop(move |w| {
            w.set_vdd_busy(false);
            if !done {
                w.set_vdd_error(
                    "That didn't work. Choose Yes when Windows asks for an administrator, then try again.".into(),
                );
            }
            refresh(&w);
            if let Some(hub) = hub.upgrade() {
                hub.hello_changed();
            }
        });
    });
}

#[cfg(not(windows))]
fn change(_window: &AppWindow, _hub: std::sync::Weak<Hub>, _remove: bool) {}

/// For `--snapshot`: the driver waiting to be installed.
pub fn sample(window: &AppWindow) {
    window.set_vdd_state(3);
}
