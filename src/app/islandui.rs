//! The island window: shows the Pomodoro countdown while it runs, or the music playing (Linux, through playerctl),
//! opens under the pointer with its controls, and is hidden when there's nothing to show. Off by default ("island"
//! setting). It needs a place on screen, so it isn't made on Wayland, where apps can't choose where a window goes.

use super::{IslandWindow, Ui};
use dysklink::hub::Hub;
use dysklink::island::{self, Track};
use dysklink::notch::PomodoroPhase;
use slint::ComponentHandle;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// Why there is no island here, or None.
pub fn refusal() -> Option<String> {
    #[cfg(target_os = "linux")]
    if std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t.eq_ignore_ascii_case("wayland"))
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
    {
        return Some("On Wayland the desktop decides where a window goes, so DyskLink can't place the island.".into());
    }
    None
}

pub(super) fn main_display() -> Option<(i32, i32, i32, i32)> {
    let mut source = dysklink::screenout::os::open().ok()?;
    let displays = source.displays();
    let main = displays.iter().find(|d| d.main).or(displays.first())?;
    Some((main.x, main.y, main.width, main.height))
}

/// The music playing now, polled on a thread of its own: `playerctl` where there is one.
fn poll_music(track: Arc<Mutex<Option<Track>>>, on: Arc<std::sync::atomic::AtomicBool>) {
    let _ = std::thread::Builder::new().name("dysk-island-music".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_secs(2));
        if !on.load(std::sync::atomic::Ordering::SeqCst) || cfg!(not(target_os = "linux")) {
            continue;
        }
        let out = std::process::Command::new("playerctl")
            .args(["metadata", "--format", "{{status}}|{{artist}}|{{title}}"])
            .output()
            .ok()
            .filter(|o| o.status.success());
        *track.lock().unwrap() = out.and_then(|o| island::parse_track(&String::from_utf8_lossy(&o.stdout)));
    });
}

/// Makes the island and its timer, shown only while "island" is on. [flag] is that setting, as the window's switch sets it.
pub fn setup(ui: &Arc<Ui>, hub: &Arc<Hub>, flag: Arc<std::sync::atomic::AtomicBool>) {
    let Ok(window) = IslandWindow::new() else { return };
    let track: Arc<Mutex<Option<Track>>> = Arc::default();
    poll_music(track.clone(), flag.clone());
    let display = main_display();
    let music = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let place = {
        let w = window.as_weak();
        let music = music.clone();
        move |open: bool| {
            let Some(w) = w.upgrade() else { return };
            let (width, height) = island::size(open, music.load(std::sync::atomic::Ordering::SeqCst));
            w.window().set_size(slint::LogicalSize::new(width, height));
            if let Some(display) = display {
                let scale = w.window().scale_factor();
                let (x, y) = island::position(display, (width * scale) as i32);
                w.window().set_position(slint::PhysicalPosition::new(x, y));
            }
        }
    };
    let p = place.clone();
    window.on_expanded_changed(p);

    let h: Weak<Hub> = Arc::downgrade(hub);
    let u = Arc::downgrade(ui);
    let media = move |m: dysklink::input::Media| {
        if let Some(input) = u.upgrade().and_then(|u| u.input.get().map(|i| i.media(m))) {
            let () = input;
        }
    };
    window.on_primary({
        let (h, track, media) = (h.clone(), track.clone(), media.clone());
        move || {
            let pomodoro = h.upgrade().is_some_and(|hub| hub.notch.tools().pomodoro.state.is_running());
            if !pomodoro && track.lock().unwrap().is_some() {
                media(dysklink::input::Media::PlayPause);
            } else if let Some(hub) = h.upgrade() {
                hub.notch.toggle_pomodoro();
                hub.notch_changed();
            }
        }
    });
    window.on_secondary({
        let h = h.clone();
        move || {
            if let Some(hub) = h.upgrade() {
                hub.notch.skip_pomodoro();
                hub.notch_changed();
            }
        }
    });
    window.on_previous({
        let media = media.clone();
        move || media(dysklink::input::Media::Previous)
    });
    window.on_next(move || media(dysklink::input::Media::Next));

    let timer = slint::Timer::default();
    let (w, hub) = (window.as_weak(), Arc::downgrade(hub));
    let was_open = std::cell::Cell::new(false);
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(1000), move || {
        let (Some(w), Some(hub)) = (w.upgrade(), hub.upgrade()) else { return };
        let wanted = flag.load(std::sync::atomic::Ordering::SeqCst);
        let notch = &hub.notch;
        let (now, tools) = (notch.now(), notch.tools());
        let (settings, state) = (&tools.pomodoro.settings, &tools.pomodoro.state);
        if wanted && state.is_running() {
            w.set_mode(if state.phase == PomodoroPhase::Focus { "focus" } else { "break" }.into());
            w.set_title_text(state.title(settings).into());
            w.set_detail_text(dysklink::notch::clock(state.remaining(now, settings)).into());
            w.set_progress(state.progress(now, settings));
            w.set_running(true);
            music.store(false, std::sync::atomic::Ordering::SeqCst);
        } else if let Some(t) = track.lock().unwrap().clone().filter(|_| wanted) {
            w.set_mode("music".into());
            w.set_title_text(t.title.as_str().into());
            w.set_detail_text(t.artist.as_str().into());
            w.set_running(t.playing);
            music.store(true, std::sync::atomic::Ordering::SeqCst);
        } else {
            if was_open.replace(false) {
                let _ = w.hide();
            }
            return;
        }
        if !was_open.replace(true) {
            place(false);
            let _ = w.show();
            place(false);
        }
    });
    std::mem::forget(timer);
    // The window and the timer live as long as the app.
    std::mem::forget(window);
}
