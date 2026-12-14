//! The "Keyboard lock" card on the Tools page and the small window while it's locked. The keys are held back by
//! [crate::keyblock]; this side keeps the time and ends the lock.

use super::{islandui, AppWindow, KeyLockData, LockWindow};
use crate::keyblock::{self, Blocker};
use dysklink::hub::Hub;
use dysklink::keylock::{self, LOCKED};
use dysklink::settings::Settings;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime};

const MINUTES: &str = "keyboardLock.minutes";
/// A gap this long between two ticks means the PC slept, which ends the lock.
const SLEPT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct State {
    blocker: Option<Blocker>,
    ends: Option<SystemTime>,
    ticked: Option<SystemTime>,
    badge: Option<LockWindow>,
    timer: Option<Rc<slint::Timer>>,
}

/// The lengths, three to a row.
fn show_choices(data: &KeyLockData) {
    let row = |from: usize| {
        let labels = keylock::DURATIONS.iter().skip(from).take(3).map(|(_, l)| SharedString::from(*l));
        ModelRc::new(VecModel::from(labels.collect::<Vec<_>>()))
    };
    data.set_first_row(row(0));
    data.set_second_row(row(3));
}

fn index(minutes: u32) -> i32 {
    keylock::DURATIONS.iter().position(|(m, _)| *m == minutes).unwrap_or(1) as i32
}

pub fn setup(window: &AppWindow, settings: &Arc<Settings>, hub: &Arc<Hub>) {
    let data = window.global::<KeyLockData>();
    let minutes = keylock::valid(settings.string(MINUTES).and_then(|m| m.parse().ok()));
    show_choices(&data);
    data.set_choice(index(minutes));
    data.set_note(keyblock::refusal().unwrap_or_default().into());

    let state: Rc<RefCell<State>> = Rc::default();
    let timer = Rc::new(slint::Timer::default());
    state.borrow_mut().timer = Some(timer);

    let (w, s) = (window.as_weak(), settings.clone());
    data.on_pick(move |choice| {
        let Some(w) = w.upgrade() else { return };
        let Some((minutes, _)) = usize::try_from(choice).ok().and_then(|i| keylock::DURATIONS.get(i)) else {
            return;
        };
        s.set(MINUTES, &minutes.to_string());
        w.global::<KeyLockData>().set_choice(choice);
    });

    let (w, st, h) = (window.as_weak(), state.clone(), Arc::downgrade(hub));
    data.on_unlock(move || {
        if let Some(w) = w.upgrade() {
            unlock(&w, &st, &h);
        }
    });

    let (w, st, h) = (window.as_weak(), state, Arc::downgrade(hub));
    data.on_lock(move || {
        let Some(w) = w.upgrade() else { return };
        lock(&w, &st, &h);
    });
}

fn lock(window: &AppWindow, state: &Rc<RefCell<State>>, hub: &Weak<Hub>) {
    if state.borrow().blocker.is_some() || keyblock::refusal().is_some() {
        return;
    }
    let data = window.global::<KeyLockData>();
    let weak = window.as_weak();
    let blocker = match keyblock::start(Box::new(move || {
        let _ = weak.upgrade_in_event_loop(|w| w.global::<KeyLockData>().invoke_unlock());
    })) {
        Ok(blocker) => blocker,
        Err(error) => {
            log::warn!("{error}");
            data.set_problem(error.into());
            return;
        }
    };
    LOCKED.store(true, Ordering::SeqCst);
    let minutes = usize::try_from(data.get_choice())
        .ok()
        .and_then(|i| keylock::DURATIONS.get(i))
        .map_or(5, |d| d.0);
    let now = SystemTime::now();
    let ends = (minutes > 0).then(|| now + Duration::from_secs(u64::from(minutes) * 60));
    let timer = {
        let mut s = state.borrow_mut();
        s.blocker = Some(blocker);
        s.ends = ends;
        s.ticked = Some(now);
        s.badge = badge(window);
        s.timer.clone()
    };
    data.set_problem("".into());
    data.set_locked(true);
    show_left(window, state);
    if let Some(timer) = timer {
        let (w, st, h) = (window.as_weak(), state.clone(), hub.clone());
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(500), move || {
            let Some(w) = w.upgrade() else { return };
            let now = SystemTime::now();
            let over = {
                let mut s = st.borrow_mut();
                let slept = s.ticked.is_some_and(|t| now.duration_since(t).is_ok_and(|gap| gap > SLEPT));
                s.ticked = Some(now);
                slept || s.ends.is_some_and(|end| now >= end)
            };
            if over {
                unlock(&w, &st, &h);
            } else {
                show_left(&w, &st);
            }
        });
    }
    if let Some(hub) = hub.upgrade() {
        hub.set_keyboard_locked(true);
    }
    log::info!("KEYBOARD_LOCKED minutes={minutes}");
}

fn unlock(window: &AppWindow, state: &Rc<RefCell<State>>, hub: &Weak<Hub>) {
    let (blocker, badge, timer) = {
        let mut s = state.borrow_mut();
        let Some(blocker) = s.blocker.take() else { return };
        (blocker, s.badge.take(), s.timer.clone())
    };
    drop(blocker);
    LOCKED.store(false, Ordering::SeqCst);
    if let Some(timer) = timer {
        timer.stop();
    }
    if let Some(badge) = badge {
        let _ = badge.hide();
    }
    window.global::<KeyLockData>().set_locked(false);
    if let Some(hub) = hub.upgrade() {
        hub.set_keyboard_locked(false);
    }
    log::info!("KEYBOARD_UNLOCKED");
}

fn show_left(window: &AppWindow, state: &Rc<RefCell<State>>) {
    let s = state.borrow();
    let left = s.ends.map(|end| end.duration_since(SystemTime::now()).unwrap_or_default());
    let text: SharedString = keylock::remaining_text(left).into();
    window.global::<KeyLockData>().set_remaining(text.clone());
    if let Some(badge) = &s.badge {
        badge.set_remaining(text);
    }
}

/// The small window on top, near the bottom of the main screen.
fn badge(window: &AppWindow) -> Option<LockWindow> {
    let badge = LockWindow::new().ok()?;
    badge.set_dark(window.global::<super::Theme>().get_dark());
    let weak = window.as_weak();
    badge.on_unlock(move || {
        if let Some(w) = weak.upgrade() {
            w.global::<KeyLockData>().invoke_unlock();
        }
    });
    badge.show().ok()?;
    if let Some((x, y, width, height)) = islandui::main_display() {
        let size = badge.window().size();
        badge.window().set_position(slint::PhysicalPosition::new(
            x + (width - size.width as i32) / 2,
            y + height - size.height as i32 - 80,
        ));
    }
    Some(badge)
}

pub fn sample(window: &AppWindow) {
    let data = window.global::<KeyLockData>();
    show_choices(&data);
    data.set_choice(1);
    data.set_note("".into());
    data.set_locked(true);
    data.set_remaining("4:12 left".into());
}
