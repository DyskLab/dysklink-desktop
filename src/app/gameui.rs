//! Game keys in the window: the controls drawn over the phone's screen, the panel beside it, and the keys and mouse
//! on the picture turned into fingers, as version 1 and the Mac do. The layout and timing live in
//! [dysklink::gamekeys]; this side keeps one per phone, ticks it every 8 ms while it's on, and holds the pointer while
//! the mouse aims (Windows and X11).

use super::{current_phone, AppWindow, GameMark, GameRow, GameSel, GameStepRow};
use crate::gamepointer;
use dysklink::gamekeys::{
    self, codes, Capture, Direction, GameKey, GameKeyStore, GameKeys, KeySet, Kind, Mode, Point,
    PointerRecentre, Step, StepKind, Walk,
};
use dysklink::hub::{Hub, VideoKind};
use dysklink::proto::ControlEvent;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

const SCREEN_TAB: i32 = 5;
/// How far the pointer may stray from the picture's middle while aiming, in logical pixels.
const HOLD_MARGIN: f64 = 80.0;
const WAYLAND_LOOK: &str = "Wayland doesn't let apps hold the pointer. Hold the right mouse button on the picture and drag to look.";

/// A press on empty picture while editing, to tell a click from a drag, and the control being dragged. Picture pixels.
#[derive(Default)]
struct Drag {
    dragging: Option<(String, bool)>,
    pressed_at: Option<(f64, f64)>,
    dragged_to: Option<(f64, f64)>,
}

struct State {
    hub: Weak<Hub>,
    window: slint::Weak<AppWindow>,
    store: GameKeyStore,
    games: HashMap<String, GameKeys>,
    start: Instant,
    drag: Drag,
    /// Wayland: looking while the right button is held, from this point.
    drag_looking: bool,
    last_look: Option<(f64, f64)>,
    /// The left button is a finger on the phone.
    touching: bool,
    primary: bool,
    secondary: bool,
    hold: PointerRecentre,
    /// The physical pixels per logical one, while holding.
    scale: f64,
    pointer_lock: bool,
    timer: slint::Timer,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

impl State {
    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    /// The phone shown with its screen live, on the Screen tab.
    fn shown(&self) -> Option<String> {
        let window = self.window.upgrade()?;
        let hub = self.hub.upgrade()?;
        let id = current_phone(&window)?;
        let live = window.get_tab() == SCREEN_TAB
            && hub.video(&id, VideoKind::Screen).is_some_and(|v| v.live);
        live.then_some(id)
    }

    fn game(&mut self, phone: &str) -> &mut GameKeys {
        let store = &mut self.store;
        self.games
            .entry(phone.to_string())
            .or_insert_with(|| GameKeys::new(phone, store))
    }
}

/// Sends fingers to the phone; the hub drops them unless the phone takes them and its screen shows here.
fn send(hub: &Weak<Hub>, phone: &str, events: Vec<ControlEvent>) {
    let Some(hub) = hub.upgrade() else { return };
    for event in events {
        hub.control(phone, &event);
    }
}

/// Starts game keys for [window]. [data] None keeps layouts in memory only (snapshots).
pub fn setup(window: &AppWindow, hub: &Arc<Hub>, data: Option<std::path::PathBuf>) {
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            hub: Arc::downgrade(hub),
            window: window.as_weak(),
            store: GameKeyStore::new(data),
            games: HashMap::new(),
            start: Instant::now(),
            drag: Drag::default(),
            drag_looking: false,
            last_look: None,
            touching: false,
            primary: false,
            secondary: false,
            hold: PointerRecentre::new(HOLD_MARGIN as i32),
            scale: 1.0,
            pointer_lock: gamepointer::available(),
            timer: slint::Timer::default(),
        })
    });
    window.on_game_action(|action| action_called(&action));
    window.on_game_pointer(|kind, button, x, y, w, h, alt, shift, ctrl| {
        pointer(
            &kind, &button, x as f64, y as f64, w as f64, h as f64, alt, shift, ctrl,
        )
    });
    window.on_game_scroll(|x, y, w, h, _dx, dy| {
        scroll(x as f64, y as f64, w as f64, h as f64, dy as f64)
    });
    window.on_game_key(|text, down, repeat, command, cx, cy| {
        key(&text, down, repeat, command, cx as f64, cy as f64)
    });
    window.on_game_focus_lost(release_all);
}

/// Lifts every finger: the picture or the window lost the keyboard.
pub fn release_all() {
    let sent = with(|s| {
        s.hold.end();
        s.drag_looking = false;
        s.touching = false;
        let hub = s.hub.clone();
        let out: Vec<(String, Vec<ControlEvent>)> = s
            .games
            .iter_mut()
            .map(|(id, g)| (id.clone(), g.release()))
            .collect();
        (hub, out)
    });
    if let Some((hub, out)) = sent {
        for (phone, events) in out {
            send(&hub, &phone, events);
        }
    }
    refresh();
}

fn refresh() {
    let parts = with(|s| (s.window.clone(), s.hub.clone()));
    if let Some((w, h)) = parts {
        if let (Some(w), Some(h)) = (w.upgrade(), h.upgrade()) {
            show(&w, &h);
        }
    }
}

/// Every 8 ms while some phone has game keys on: gestures, the heartbeat, and the held pointer. Fingers lift when
/// their phone's screen isn't the one shown.
fn tick() {
    let mut any = false;
    let sent = with(|s| {
        let shown = s.shown();
        let now = s.now();
        let mut out = Vec::new();
        for (id, game) in s.games.iter_mut() {
            if !game.enabled {
                continue;
            }
            any = true;
            let events = if shown.as_deref() == Some(id) {
                game.tick(now)
            } else {
                game.release()
            };
            if !events.is_empty() {
                out.push((id.clone(), events));
            }
        }
        // The pointer, held in the picture's middle while aiming.
        if let Some(id) = shown.filter(|_| s.hold.active()) {
            let scale = s.scale;
            if let Some(at) = gamepointer::position() {
                let (moved, back) = s.hold.sample(at);
                if let Some(to) = back {
                    gamepointer::warp(to.0, to.1);
                }
                if let Some((dx, dy)) = moved {
                    let events = s
                        .game(&id)
                        .look_pixels(dx as f64 / scale, dy as f64 / scale, now);
                    out.push((id, events));
                }
            }
        }
        if !any {
            s.hold.end();
            s.timer.stop();
        }
        (s.hub.clone(), out)
    });
    if let Some((hub, out)) = sent {
        for (phone, events) in out {
            send(&hub, &phone, events);
        }
    }
}

fn start_ticking(s: &State) {
    if !s.timer.running() {
        s.timer
            .start(slint::TimerMode::Repeated, Duration::from_millis(8), tick);
    }
}

/// Runs [f] on the shown phone's game, sends what it gives, and shows the result.
fn on_game(f: impl FnOnce(&mut State, &str, f64) -> Vec<ControlEvent>) {
    let sent = with(|s| {
        let window = s.window.upgrade()?;
        let id = current_phone(&window)?;
        let now = s.now();
        let events = f(s, &id, now);
        Some((s.hub.clone(), id, events))
    })
    .flatten();
    if let Some((hub, phone, events)) = sent {
        send(&hub, &phone, events);
    }
    refresh();
}

fn bump_focus() {
    if let Some(w) = with(|s| s.window.clone()).and_then(|w| w.upgrade()) {
        w.set_game_focus_ticket(w.get_game_focus_ticket() + 1);
    }
}

fn kind_of(name: &str) -> Option<Kind> {
    Some(match name {
        "tap" => Kind::Tap,
        "joystick" => Kind::Joystick,
        "look" => Kind::Look,
        "fire" => Kind::Fire,
        "skill" => Kind::Skill,
        "swipe" => Kind::Swipe,
        _ => return None,
    })
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Tap => "tap",
        Kind::Joystick => "joystick",
        Kind::Look => "look",
        Kind::Fire => "fire",
        Kind::Skill => "skill",
        Kind::Swipe => "swipe",
    }
}

/// The panel's buttons, as "name" or "name:value".
fn action_called(action: &str) {
    let (name, value) = action.split_once(':').unwrap_or((action, ""));
    let value = value.to_string();
    match name {
        "import" => return import(),
        "export" => return export(),
        _ => {}
    }
    on_game(|s, id, now| {
        if name == "toggle" {
            let on = !s.game(id).enabled;
            let out = s.game(id).enable(on);
            if on {
                start_ticking(s);
            } else {
                s.hold.end();
            }
            return out;
        }
        let selected = s.game(id).selected.clone().unwrap_or_default();
        let store = &mut s.store;
        let game = s
            .games
            .entry(id.to_string())
            .or_insert_with(|| GameKeys::new(id, store));
        let num = || value.parse::<f64>().unwrap_or(0.0);
        let sign = if value.starts_with('-') { -1.0 } else { 1.0 };
        match name {
            "edit" => game.edit(value == "on"),
            "pick" => {
                let kind = kind_of(&value);
                game.placing = if game.placing == kind { None } else { kind };
                Vec::new()
            }
            "select" => {
                game.selected = Some(value.clone());
                Vec::new()
            }
            "kind" => kind_of(&value)
                .map(|k| game.set_kind(&selected, k, store))
                .unwrap_or_default(),
            "capture-key" => {
                game.capture = if game.capture == Some(Capture::Key(selected.clone())) {
                    None
                } else {
                    Some(Capture::Key(selected))
                };
                Vec::new()
            }
            "stick-set" => {
                let set = match value.as_str() {
                    "arrows" => KeySet::Arrows,
                    "ijkl" => KeySet::Ijkl,
                    "custom" => KeySet::Custom,
                    _ => KeySet::Wasd,
                };
                let out = game.update(&selected, store, |k| {
                    let mut k = GameKey {
                        key_set: set,
                        ..k.clone()
                    };
                    k.label = k.direction_labels().concat();
                    k
                });
                let custom_missing = game
                    .selected_key()
                    .is_some_and(|k| k.custom_keys.len() != 4);
                if set == KeySet::Custom && custom_missing {
                    game.capture = Some(Capture::StickKeys {
                        id: selected,
                        codes: Vec::new(),
                        labels: Vec::new(),
                    });
                }
                out
            }
            "pick-stick-keys" => {
                game.capture = Some(Capture::StickKeys {
                    id: selected,
                    codes: Vec::new(),
                    labels: Vec::new(),
                });
                Vec::new()
            }
            "walk" => {
                let walk = match value.as_str() {
                    "full" => Walk::FullWithKey,
                    "half" => Walk::HalfWithKey,
                    _ => Walk::Off,
                };
                game.update(&selected, store, |k| GameKey { walk, ..k.clone() })
            }
            "walk-key" => {
                let code = num() as i32;
                game.update(&selected, store, |k| GameKey {
                    walk_key: code,
                    ..k.clone()
                })
            }
            "radius" => game.update(&selected, store, |k| GameKey {
                radius: (((k.radius + sign * 0.01) * 100.0).round() / 100.0).clamp(0.03, 0.25),
                ..k.clone()
            }),
            "mode" => {
                let mode = match value.as_str() {
                    "toggle" => Mode::Toggle,
                    "autoFire" => Mode::AutoFire,
                    "combo" => Mode::Combo,
                    _ => Mode::Tap,
                };
                game.update(&selected, store, |k| GameKey { mode, ..k.clone() })
            }
            "rate" => game.update(&selected, store, |k| GameKey {
                rate: (k.rate + sign).clamp(1.0, 20.0),
                ..k.clone()
            }),
            "record" => {
                if game.capture == Some(Capture::Combo(selected.clone())) {
                    game.capture = None;
                    Vec::new()
                } else {
                    game.record_combo(&selected, store)
                }
            }
            "add-wait" => game.update(&selected, store, |k| {
                let mut steps = k.steps.clone();
                steps.push(Step {
                    ms: 80.0,
                    ..Step::new(StepKind::Wait)
                });
                GameKey { steps, ..k.clone() }
            }),
            "step-ms" => {
                let (index, delta) = value.split_once(',').unwrap_or(("", ""));
                let index = index.parse::<usize>().unwrap_or(usize::MAX);
                let up = !delta.starts_with('-');
                game.update(&selected, store, |k| {
                    let mut steps = k.steps.clone();
                    if let Some(step) = steps.get_mut(index) {
                        step.ms = match step.kind {
                            StepKind::Swipe => {
                                (step.ms + if up { 20.0 } else { -20.0 }).clamp(20.0, 2000.0)
                            }
                            _ => (step.ms + if up { 10.0 } else { -10.0 }).clamp(0.0, 5000.0),
                        };
                    }
                    GameKey { steps, ..k.clone() }
                })
            }
            "step-delete" => {
                let index = value.parse::<usize>().unwrap_or(usize::MAX);
                game.update(&selected, store, |k| {
                    let mut steps = k.steps.clone();
                    if index < steps.len() {
                        steps.remove(index);
                    }
                    GameKey { steps, ..k.clone() }
                })
            }
            "quick-cast" => game.update(&selected, store, |k| GameKey {
                quick_cast: value == "on",
                ..k.clone()
            }),
            "swipe" => {
                let direction = match value.as_str() {
                    "down" => Direction::Down,
                    "left" => Direction::Left,
                    "right" => Direction::Right,
                    _ => Direction::Up,
                };
                game.swipe_preset(&selected, direction, store)
            }
            "duration" => game.update(&selected, store, |k| GameKey {
                duration: (k.duration + sign * 20.0).clamp(20.0, 2000.0),
                ..k.clone()
            }),
            "delete" => game.remove(&selected, store),
            "clear" => game.clear(store),
            "speed" => {
                game.choose_look_speed(num(), store);
                Vec::new()
            }
            "profile" => game.select_profile(value.parse().unwrap_or(usize::MAX), store),
            "profile-new" => game.add_profile(&value, store),
            "profile-rename" => game.rename_profile(&value, store),
            "profile-delete" => game.delete_profile(store),
            _ => {
                log::info!("Unknown game keys action {name}");
                let _ = now;
                Vec::new()
            }
        }
    });
    if !name.starts_with("profile-") || name == "profile-delete" {
        bump_focus();
    }
}

/// The phone point for picture fractions; outside the picture only when [clamp].
fn phone_point(x: f64, y: f64, clamp: bool) -> Option<Point> {
    if !clamp && !((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)) {
        return None;
    }
    Some(Point::new(x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)))
}

fn has_reach(key: &GameKey) -> bool {
    matches!(key.kind, Kind::Joystick | Kind::Look)
}

/// The control under picture pixel [at] (and whether it's a swipe's end), topmost first.
fn hit(game: &GameKeys, w: f64, h: f64, at: (f64, f64)) -> Option<(String, bool)> {
    let dist = |x: f64, y: f64| ((x * w - at.0).powi(2) + (y * h - at.1).powi(2)).sqrt();
    for key in game.keys.iter().rev() {
        if key.kind == Kind::Swipe && dist(key.to_x, key.to_y) <= 14.0 {
            return Some((key.id.clone(), true));
        }
        let reach = if has_reach(key) {
            (key.radius * w).max(20.0)
        } else {
            18.0
        };
        if dist(key.x, key.y) <= reach {
            return Some((key.id.clone(), false));
        }
    }
    None
}

/// A pointer event on the picture: [x] and [y] are fractions of it, [w] and [h] its size in logical pixels.
#[allow(clippy::too_many_arguments)]
fn pointer(
    kind: &str,
    button: &str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    alt: bool,
    shift: bool,
    ctrl: bool,
) {
    let px = (x * w, y * h);
    on_game(|s, id, now| {
        let pressed_primary = kind == "down" && button == "left";
        let pressed_secondary = kind == "down" && button == "right";
        let released_primary = kind == "up" && button == "left" && s.primary;
        let released_secondary = kind == "up" && button == "right" && s.secondary;
        if pressed_primary || released_primary {
            s.primary = pressed_primary;
        }
        if pressed_secondary || released_secondary {
            s.secondary = pressed_secondary;
        }
        let pointer_lock = s.pointer_lock;
        let store = &mut s.store;
        let game = s
            .games
            .entry(id.to_string())
            .or_insert_with(|| GameKeys::new(id, store));
        if game.editing {
            let drag = &mut s.drag;
            if pressed_primary {
                let Some(at) = phone_point(x, y, false) else {
                    return Vec::new();
                };
                if matches!(game.capture, Some(Capture::Combo(_))) {
                    drag.pressed_at = Some(px);
                    drag.dragged_to = None;
                    return Vec::new();
                }
                if let Some(kind) = game.placing {
                    return game.place(kind, at.x, at.y, store);
                }
                if let Some(found) = hit(game, w, h, px) {
                    game.selected = Some(found.0.clone());
                    drag.dragging = Some(found);
                    return Vec::new();
                }
                if alt {
                    return game.place_joystick(at.x, at.y, store);
                }
                if shift {
                    return game.place_look(at.x, at.y, store);
                }
                if ctrl {
                    return game.place_fire(at.x, at.y, store);
                }
                game.selected = None;
                drag.pressed_at = Some(px);
                drag.dragged_to = None;
                return Vec::new();
            }
            if pressed_secondary {
                return match hit(game, w, h, px) {
                    Some((found, _)) => game.remove(&found, store),
                    None => Vec::new(),
                };
            }
            if kind == "move" {
                if let Some((found, end)) = drag.dragging.clone() {
                    if s.primary {
                        game.move_key(&found, x, y, end);
                    }
                } else if let Some(start) = drag.pressed_at {
                    if drag.dragged_to.is_some()
                        || ((px.0 - start.0).powi(2) + (px.1 - start.1).powi(2)).sqrt() > 12.0
                    {
                        drag.dragged_to = Some(px);
                    }
                }
                return Vec::new();
            }
            if released_primary {
                let (start, end) = (drag.pressed_at.take(), drag.dragged_to.take());
                if drag.dragging.take().is_some() {
                    return game.finish_move(store);
                }
                let Some(start) = start else {
                    return Vec::new();
                };
                let a = Point::new((start.0 / w).clamp(0.0, 1.0), (start.1 / h).clamp(0.0, 1.0));
                let b =
                    end.map(|e| Point::new((e.0 / w).clamp(0.0, 1.0), (e.1 / h).clamp(0.0, 1.0)));
                if matches!(game.capture, Some(Capture::Combo(_))) {
                    let step = match b {
                        Some(b) => Step {
                            x: a.x,
                            y: a.y,
                            to_x: b.x,
                            to_y: b.y,
                            ms: 120.0,
                            ..Step::new(StepKind::Swipe)
                        },
                        None => Step {
                            x: a.x,
                            y: a.y,
                            ..Step::new(StepKind::Tap)
                        },
                    };
                    return game.record_step(step, store);
                }
                match b {
                    Some(b) => {
                        game.pending = None;
                        game.pending_swipe = Some((a, b));
                    }
                    None => game.pend_tap(a.x, a.y),
                }
            }
            return Vec::new();
        }
        if !game.playing() {
            return Vec::new();
        }
        if pressed_primary {
            if game.looking {
                return game.fire(true, now);
            }
            return match phone_point(x, y, false) {
                Some(at) => {
                    s.touching = true;
                    game.mouse_touch("tdown", at, now)
                }
                None => Vec::new(),
            };
        }
        if pressed_secondary {
            if game.looking {
                return Vec::new();
            }
            if !pointer_lock && game.has_look() {
                // Wayland: the right button held is looking.
                let out = game.toggle_look(now);
                s.drag_looking = game.looking;
                s.last_look = Some(px);
                return out;
            }
            return vec![ControlEvent {
                kind: "key".into(),
                key: Some("back".into()),
                ..Default::default()
            }];
        }
        if released_primary {
            let mut out = if game.looking {
                game.fire(false, now)
            } else {
                Vec::new()
            };
            if s.touching {
                s.touching = false;
                if let Some(at) = phone_point(x, y, true) {
                    out.extend(game.mouse_touch("tup", at, now));
                }
            }
            return out;
        }
        if released_secondary && s.drag_looking {
            s.drag_looking = false;
            s.last_look = None;
            return if game.looking {
                game.toggle_look(now)
            } else {
                Vec::new()
            };
        }
        if kind == "move" {
            if let (true, Some(from)) = (s.drag_looking, s.last_look) {
                s.last_look = Some(px);
                return game.look_pixels(px.0 - from.0, px.1 - from.1, now);
            }
            if !game.looking {
                if let Some(at) = phone_point(x, y, true) {
                    let mut out = game.mouse(at, now);
                    if s.touching {
                        out.extend(game.mouse_touch("tmove", at, now));
                    }
                    return out;
                }
            }
        }
        Vec::new()
    });
}

/// The wheel on the picture: resizes a control while editing, and swipes on the phone while playing.
fn scroll(x: f64, y: f64, w: f64, h: f64, dy: f64) {
    if dy == 0.0 {
        return;
    }
    on_game(|s, id, _| {
        let touching = s.touching;
        let store = &mut s.store;
        let game = s
            .games
            .entry(id.to_string())
            .or_insert_with(|| GameKeys::new(id, store));
        if game.editing {
            let Some((found, _)) = hit(game, w, h, (x * w, y * h)) else {
                return Vec::new();
            };
            // The wheel turned away from you makes the control bigger.
            return game.resize(&found, if dy > 0.0 { 0.01 } else { -0.01 }, store);
        }
        if !game.playing() || touching || game.looking {
            return Vec::new();
        }
        let Some(at) = phone_point(x, y, false) else {
            return Vec::new();
        };
        // The wheel turned towards you shows what's further down, as a finger pushing up.
        let d = if dy < 0.0 { 0.12 } else { -0.12 };
        let point = |kind: &str, yy: f64| ControlEvent {
            kind: kind.into(),
            x: Some(at.x as f32),
            y: Some(yy.clamp(0.0, 1.0) as f32),
            ..Default::default()
        };
        vec![
            point("down", at.y),
            point("drag", at.y - d / 2.0),
            point("up", at.y - d),
        ]
    });
}

/// A key on the picture. Game keys play or are assigned; other keys go to the phone as usual. True when it was used.
fn key(text: &str, down: bool, repeat: bool, command: bool, cx: f64, cy: f64) -> bool {
    let code = codes::mac(text);
    let mut used = false;
    let mut start_hold = false;
    on_game(|s, id, now| {
        let pointer_lock = s.pointer_lock;
        let store = &mut s.store;
        let game = s
            .games
            .entry(id.to_string())
            .or_insert_with(|| GameKeys::new(id, store));
        if !game.enabled {
            return Vec::new();
        }
        if game.editing {
            used = true;
            if !down || repeat {
                return Vec::new();
            }
            return match code {
                Some(codes::ESCAPE) => {
                    game.cancel_edit_step();
                    Vec::new()
                }
                Some(code) => game.assign(code, store).1,
                None => Vec::new(),
            };
        }
        let Some(code) = code.filter(|_| game.playing()) else {
            return Vec::new();
        };
        if down {
            if code == codes::ESCAPE && game.looking {
                used = true;
                s.drag_looking = false;
                s.hold.end();
                return game.toggle_look(now);
            }
            if code == codes::ESCAPE {
                if let Some(out) = game.cancel_skill(now) {
                    used = true;
                    return out;
                }
            }
            if let Some(out) = game.key(code, true, now) {
                used = true;
                return out;
            }
            if code == codes::LOOK && game.has_look() {
                used = true;
                if repeat {
                    return Vec::new();
                }
                if !pointer_lock {
                    game.message = Some(WAYLAND_LOOK.into());
                    return Vec::new();
                }
                let out = game.toggle_look(now);
                if game.looking {
                    start_hold = true;
                } else {
                    s.hold.end();
                }
                return out;
            }
        } else if let Some(out) = game.key(code, false, now) {
            used = true;
            return out;
        }
        Vec::new()
    });
    if start_hold {
        hold_pointer(cx, cy);
    }
    if used || !down {
        return used;
    }
    // Not a game key: the phone's own keys and typing, as without game keys.
    let event = match text {
        "\u{8}" => Some(ControlEvent {
            kind: "key".into(),
            key: Some("backspace".into()),
            ..Default::default()
        }),
        "\n" | "\r" => Some(ControlEvent {
            kind: "key".into(),
            key: Some("enter".into()),
            ..Default::default()
        }),
        "\u{F702}" => Some(ControlEvent {
            kind: "key".into(),
            key: Some("left".into()),
            ..Default::default()
        }),
        "\u{F703}" => Some(ControlEvent {
            kind: "key".into(),
            key: Some("right".into()),
            ..Default::default()
        }),
        "\u{1b}" => Some(ControlEvent {
            kind: "key".into(),
            key: Some("back".into()),
            ..Default::default()
        }),
        t if !command
            && t.chars()
                .all(|c| !c.is_control() && !('\u{F700}'..='\u{F8FF}').contains(&c))
            && !t.is_empty() =>
        {
            Some(ControlEvent {
                kind: "text".into(),
                text: Some(t.into()),
                ..Default::default()
            })
        }
        _ => None,
    };
    let Some(event) = event else { return false };
    let sent = with(|s| (s.hub.clone(), s.window.clone()));
    if let Some((hub, window)) = sent {
        if let (Some(hub), Some(window)) = (hub.upgrade(), window.upgrade()) {
            if let Some(id) = current_phone(&window) {
                hub.control(&id, &event);
                return true;
            }
        }
    }
    false
}

/// Puts the pointer in the picture's middle ([cx], [cy] in logical window pixels) and keeps it there while aiming.
fn hold_pointer(cx: f64, cy: f64) {
    with(|s| {
        let Some(window) = s.window.upgrade() else {
            return;
        };
        use slint::winit_030::WinitWindowAccessor;
        let inner = window
            .window()
            .with_winit_window(|w| w.inner_position().ok())
            .flatten();
        let Some(inner) = inner else { return };
        let scale = window.window().scale_factor() as f64;
        let centre = (
            inner.x + (cx * scale).round() as i32,
            inner.y + (cy * scale).round() as i32,
        );
        s.scale = scale;
        s.hold = PointerRecentre::new((HOLD_MARGIN * scale) as i32);
        gamepointer::warp(centre.0, centre.1);
        s.hold.begin(centre);
    });
}

fn import() {
    let window = with(|s| s.window.clone());
    std::thread::spawn(move || {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Import game profile")
            .add_filter("Game profile", &["json"])
            .pick_file()
        else {
            return;
        };
        let text = match std::fs::metadata(&path) {
            Ok(m) if m.len() > 2_000_000 => {
                Err("That file is too big for a game profile.".to_string())
            }
            _ => std::fs::read_to_string(&path)
                .map_err(|e| format!("Couldn't read the profile: {e}")),
        };
        let _ = slint::invoke_from_event_loop(move || {
            let _ = window;
            on_game(|s, id, _| {
                let store = &mut s.store;
                let game = s
                    .games
                    .entry(id.to_string())
                    .or_insert_with(|| GameKeys::new(id, store));
                match &text {
                    Ok(text) => game.import_profiles(text, store).1,
                    Err(error) => {
                        game.message = Some(error.clone());
                        Vec::new()
                    }
                }
            });
            bump_focus();
        });
    });
}

fn export() {
    let found = with(|s| {
        let window = s.window.upgrade()?;
        let id = current_phone(&window)?;
        let game = s.game(&id);
        Some((game.export_profile(), game.profile_name()))
    })
    .flatten();
    let Some((json, name)) = found else { return };
    let file: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || " _-".contains(*c))
        .collect();
    let file = if file.trim().is_empty() {
        "Game".to_string()
    } else {
        file.trim().to_string()
    };
    std::thread::spawn(move || {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export game profile")
            .set_file_name(format!("{file}.json"))
            .save_file()
        else {
            return;
        };
        if let Err(error) = std::fs::write(&path, json) {
            let message = format!("Couldn't save the profile: {error}");
            let _ = slint::invoke_from_event_loop(move || {
                on_game(|s, id, _| {
                    s.game(id).message = Some(message);
                    Vec::new()
                });
            });
        }
    });
}

// What the window shows

fn title(key: &GameKey) -> &'static str {
    match key.kind {
        Kind::Joystick => "Joystick",
        Kind::Look => "Look area",
        Kind::Fire => "Click spot",
        Kind::Skill => "Skill aim",
        Kind::Swipe => "Swipe",
        Kind::Tap => match key.mode {
            Mode::Tap => "Tap",
            Mode::Toggle => "Hold toggle",
            Mode::AutoFire => "Auto-fire",
            Mode::Combo => "Combo",
        },
    }
}

fn key_text(key: &GameKey) -> String {
    match key.kind {
        Kind::Joystick => key.direction_labels().concat(),
        Kind::Look => "`".into(),
        Kind::Fire => "Mouse".into(),
        _ => key.label.clone(),
    }
}

const PALETTE: [(Kind, &str); 6] = [
    (Kind::Tap, "Tap key"),
    (Kind::Joystick, "Joystick"),
    (Kind::Skill, "Skill aim"),
    (Kind::Swipe, "Swipe"),
    (Kind::Look, "Look area"),
    (Kind::Fire, "Click spot"),
];

/// The line that says what to do now, as the Mac's game bar.
pub fn help(game: &GameKeys, pointer_lock: bool) -> String {
    if let Some(message) = &game.message {
        return message.clone();
    }
    if game.editing {
        match &game.capture {
            Some(Capture::Key(_)) => return "Press the new key for this button. Esc cancels.".into(),
            Some(Capture::StickKeys { codes, .. }) => {
                return format!("Press the joystick's {} key. Esc cancels.", ["up", "left", "down", "right"][codes.len().min(3)])
            }
            Some(Capture::Combo(_)) => return "Recording a combo: click spots in order, drag for a swipe. Esc or Stop recording ends.".into(),
            None => {}
        }
        if game.pending_swipe.is_some() {
            return "Press the key for this swipe. Esc cancels.".into();
        }
        if game.pending.is_some() {
            return "Press the key for this spot. Esc cancels.".into();
        }
        if let Some(kind) = game.placing {
            let name = PALETTE
                .iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, n)| n.to_lowercase())
                .unwrap_or_default();
            return format!("Click the picture to place the {name}. Esc cancels.");
        }
        return "Pick a control under Add a control, or: click + key = tap key, drag + key = swipe, Alt-click joystick, \
                Shift-click look area, Ctrl-click click spot. Click a control to edit it; drag moves, right-click deletes, \
                scroll resizes."
            .into();
    }
    if game.looking {
        return if pointer_lock {
            "Aiming with the mouse. Click presses the click spot. ` or Esc stops.".into()
        } else {
            "Aiming while the right button is held. Left click presses the click spot.".into()
        };
    }
    if game.keys.is_empty() {
        return "No keys yet. Click Edit keys to place them on the picture.".into();
    }
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    let sticks = game.joystick_count();
    let mut line = format!("Game keys on: {}", plural(game.tap_count(), "key"));
    if sticks > 0 {
        line += &format!(" + {}", plural(sticks, "joystick"));
    }
    if game.keys.iter().any(|k| k.kind == Kind::Skill) {
        line += ". Hold a skill key and point with the mouse; Esc cancels";
    }
    line += if game.has_look() {
        if pointer_lock {
            ". Press ` to aim with the mouse"
        } else {
            ". Hold the right button and drag to aim"
        }
    } else {
        ". The mouse taps too"
    };
    line + "."
}

fn mark(kind: &str, x: f64, y: f64) -> GameMark {
    GameMark {
        kind: kind.into(),
        x: x as f32,
        y: y as f32,
        ..Default::default()
    }
}

/// The controls drawn over the picture, in order.
fn marks(game: &GameKeys, drag: &Drag, drag_looking: bool, size: (f64, f64)) -> Vec<GameMark> {
    let mut out = Vec::new();
    for key in &game.keys {
        let selected = game.editing && game.selected.as_deref() == Some(&key.id);
        let mut m = GameMark {
            to_x: key.to_x as f32,
            to_y: key.to_y as f32,
            r: key.radius as f32,
            label: key.label.clone().into(),
            selected,
            ..mark(kind_name(key.kind), key.x, key.y)
        };
        match key.kind {
            Kind::Joystick => {
                let labels = key.direction_labels();
                (m.up, m.left, m.down, m.right) = (
                    labels[0].clone().into(),
                    labels[1].clone().into(),
                    labels[2].clone().into(),
                    labels[3].clone().into(),
                );
                if key.walk != Walk::Off {
                    let modifier = match key.walk_key {
                        59 => "Ctrl",
                        58 => "Alt",
                        _ => "Shift",
                    };
                    m.badge = format!(
                        "{modifier} {}",
                        if key.walk == Walk::FullWithKey {
                            "full"
                        } else {
                            "half"
                        }
                    )
                    .into();
                }
            }
            Kind::Look => {
                m.label = if game.looking || drag_looking {
                    "Aiming"
                } else {
                    "Look  `"
                }
                .into()
            }
            Kind::Fire => m.label = "Click".into(),
            Kind::Skill => {
                if key.quick_cast {
                    m.badge = "Q".into();
                }
            }
            Kind::Tap => {
                m.badge = match key.mode {
                    Mode::Tap => "".into(),
                    Mode::Toggle => "hold".into(),
                    Mode::AutoFire => "auto".into(),
                    Mode::Combo => key
                        .steps
                        .iter()
                        .filter(|s| s.kind != StepKind::Wait)
                        .count()
                        .max(1)
                        .to_string()
                        .into(),
                };
                m.tone = match key.mode {
                    Mode::AutoFire => "yellow",
                    Mode::Combo => "purple",
                    _ => "white",
                }
                .into();
            }
            Kind::Swipe => {}
        }
        out.push(m);
        let recording = game.capture == Some(Capture::Combo(key.id.clone()));
        if key.kind == Kind::Tap && key.mode == Mode::Combo && (selected || recording) {
            let mut number = 0;
            let mut last: Option<(f64, f64)> = None;
            for step in key.steps.iter().filter(|s| s.kind != StepKind::Wait) {
                number += 1;
                if let Some((lx, ly)) = last {
                    out.push(GameMark {
                        to_x: step.x as f32,
                        to_y: step.y as f32,
                        ..mark("step-line", lx, ly)
                    });
                }
                if step.kind == StepKind::Swipe {
                    out.push(GameMark {
                        to_x: step.to_x as f32,
                        to_y: step.to_y as f32,
                        ..mark("step-arrow", step.x, step.y)
                    });
                }
                out.push(GameMark {
                    badge: number.to_string().into(),
                    ..mark("step", step.x, step.y)
                });
                last = Some(if step.kind == StepKind::Swipe {
                    (step.to_x, step.to_y)
                } else {
                    (step.x, step.y)
                });
            }
        }
    }
    if let Some(spot) = game.pending {
        out.push(mark("pending", spot.x, spot.y));
    }
    if let Some((a, b)) = game.pending_swipe {
        out.push(GameMark {
            to_x: b.x as f32,
            to_y: b.y as f32,
            ..mark("pending-swipe", a.x, a.y)
        });
    }
    if let (Some(a), Some(b), true) = (
        drag.pressed_at,
        drag.dragged_to,
        size.0 > 0.0 && size.1 > 0.0,
    ) {
        out.push(GameMark {
            to_x: (b.0 / size.0) as f32,
            to_y: (b.1 / size.1) as f32,
            ..mark("drag", a.0 / size.0, a.1 / size.1)
        });
    }
    out
}

fn selection(game: &GameKeys) -> Option<GameSel> {
    let key = game.selected_key()?;
    let stick_capture = match &game.capture {
        Some(Capture::StickKeys { id, codes, .. }) if *id == key.id => {
            format!(
                "Press the key for {}... Esc stops.",
                ["up", "left", "down", "right"][codes.len().min(3)]
            )
        }
        _ => String::new(),
    };
    let steps: Vec<GameStepRow> = key
        .steps
        .iter()
        .enumerate()
        .map(|(i, s)| GameStepRow {
            index: i as i32,
            kind: match s.kind {
                StepKind::Tap => "tap",
                StepKind::Wait => "wait",
                StepKind::Swipe => "swipe",
            }
            .into(),
            text: match s.kind {
                StepKind::Tap => format!("Tap  {}, {}", (s.x * 100.0) as i32, (s.y * 100.0) as i32),
                StepKind::Wait => format!("Wait {} ms", s.ms as i32),
                StepKind::Swipe => format!("Swipe {} ms", s.ms as i32),
            }
            .into(),
        })
        .collect();
    Some(GameSel {
        id: key.id.clone().into(),
        kind: kind_name(key.kind).into(),
        title: title(key).into(),
        action: key.is_action(),
        key_label: key.label.clone().into(),
        waiting: game.capture == Some(Capture::Key(key.id.clone())),
        key_set: match key.key_set {
            KeySet::Wasd => "wasd",
            KeySet::Arrows => "arrows",
            KeySet::Ijkl => "ijkl",
            KeySet::Custom => "custom",
        }
        .into(),
        dir_text: key.direction_labels().join(" ").into(),
        stick_capture: stick_capture.into(),
        walk: match key.walk {
            Walk::Off => "off",
            Walk::FullWithKey => "full",
            Walk::HalfWithKey => "half",
        }
        .into(),
        walk_key: key.walk_key,
        radius_text: format!("{}% of width", (key.radius * 100.0).round() as i32).into(),
        mode: match key.mode {
            Mode::Tap => "tap",
            Mode::Toggle => "toggle",
            Mode::AutoFire => "autoFire",
            Mode::Combo => "combo",
        }
        .into(),
        rate: key.rate as i32,
        recording: game.capture == Some(Capture::Combo(key.id.clone())),
        steps: ModelRc::new(VecModel::from(steps)),
        quick_cast: key.quick_cast,
        duration: key.duration as i32,
        conflict: game.conflicts(key),
    })
}

/// Why game keys can't be used with [phone] yet, or None when they can.
fn unsupported(hub: &Hub, phone: &str) -> Option<String> {
    if hub.serves_game_keys(phone) {
        return None;
    }
    let name = hub
        .phones()
        .into_iter()
        .find(|p| p.id == phone)
        .map(|p| p.name)
        .unwrap_or_else(|| "the phone".into());
    Some(format!("Game keys need a newer DyskLink on {name}. Update it on the phone, then open it once so it connects again."))
}

/// Copies the shown phone's game keys into the window.
pub fn show(window: &AppWindow, hub: &Hub) {
    let shown = with(|s| {
        let id = current_phone(window)?;
        let size = (
            window.get_game_view_width() as f64,
            window.get_game_view_height() as f64,
        );
        let game = s.games.get(&id)?;
        let unsupported = if game.enabled {
            unsupported(hub, &id)
        } else {
            None
        };
        apply(
            window,
            game,
            s.pointer_lock,
            &s.drag,
            s.drag_looking,
            s.hold.active(),
            size,
            unsupported,
        );
        Some(())
    })
    .flatten();
    if shown.is_none() {
        window.set_game_on(false);
        window.set_game_marks(ModelRc::default());
    }
}

#[allow(clippy::too_many_arguments)]
fn apply(
    window: &AppWindow,
    game: &GameKeys,
    pointer_lock: bool,
    drag: &Drag,
    drag_looking: bool,
    holding: bool,
    size: (f64, f64),
    unsupported: Option<String>,
) {
    let waiting = game.editing
        && (game.pending.is_some()
            || game.pending_swipe.is_some()
            || game.capture.is_some()
            || game.placing.is_some());
    let rows: Vec<GameRow> = game
        .keys
        .iter()
        .map(|k| GameRow {
            id: k.id.clone().into(),
            title: title(k).into(),
            key: key_text(k).into(),
            selected: game.selected.as_deref() == Some(&k.id),
        })
        .collect();
    let profiles: Vec<SharedString> = game
        .profiles
        .iter()
        .map(|p| SharedString::from(p.name.as_str()))
        .collect();
    let sel = selection(game);
    window.set_game_on(game.enabled);
    window.set_game_editing(game.editing);
    window.set_game_help(help(game, pointer_lock).into());
    window.set_game_help_tone(if game.message.is_some() {
        2
    } else if waiting {
        1
    } else {
        0
    });
    window.set_game_unsupported(unsupported.unwrap_or_default().into());
    window.set_game_profiles(ModelRc::new(VecModel::from(profiles)));
    window.set_game_current(game.current as i32);
    window.set_game_placing(game.placing.map(kind_name).unwrap_or("").into());
    window.set_game_marks(ModelRc::new(VecModel::from(marks(
        game,
        drag,
        drag_looking,
        size,
    ))));
    window.set_game_rows(ModelRc::new(VecModel::from(rows)));
    window.set_game_free(game.free_fingers() as i32);
    window.set_game_has_sel(sel.is_some());
    window.set_game_sel(sel.unwrap_or_default());
    window.set_game_has_look(game.has_look());
    window.set_game_speed(game.look_speed as f32);
    window.set_game_pointer_lock(pointer_lock);
    window.set_game_hide_cursor(game.looking && holding);
    window.set_game_alpha(if game.editing { 0.9 } else { 0.4 });
}

/// The picture's width over height; joysticks and aiming reach as far up as sideways.
pub fn picture_size(width: u32, height: u32) {
    if width == 0 || height == 0 {
        return;
    }
    let sent = with(|s| {
        let window = s.window.upgrade()?;
        let id = current_phone(&window)?;
        let game = s.games.get_mut(&id)?;
        Some((
            s.hub.clone(),
            id,
            game.set_aspect(width as f64 / height as f64),
        ))
    })
    .flatten();
    if let Some((hub, phone, events)) = sent {
        send(&hub, &phone, events);
    }
}

/// For the window's snapshots: game keys on, with one of each control, editing a joystick.
pub fn sample(window: &AppWindow) {
    let mut store = GameKeyStore::new(None);
    let mut game = GameKeys::new("sample", &mut store);
    game.enabled = true;
    let mut keys = vec![
        GameKey {
            radius: 0.1,
            walk: Walk::FullWithKey,
            ..GameKey::new(Kind::Joystick, 0.22, 0.72)
        },
        GameKey {
            key_code: 49,
            label: "Space".into(),
            ..GameKey::new(Kind::Tap, 0.86, 0.8)
        },
        GameKey {
            key_code: 15,
            label: "R".into(),
            mode: Mode::AutoFire,
            ..GameKey::new(Kind::Tap, 0.72, 0.9)
        },
        GameKey {
            key_code: 12,
            label: "Q".into(),
            radius: 0.07,
            quick_cast: true,
            ..GameKey::new(Kind::Skill, 0.7, 0.68)
        },
        GameKey {
            key_code: 3,
            label: "F".into(),
            to_x: 0.55,
            to_y: 0.46,
            ..GameKey::new(Kind::Swipe, 0.55, 0.56)
        },
        GameKey {
            label: "Look".into(),
            radius: 0.12,
            ..GameKey::new(Kind::Look, 0.62, 0.3)
        },
        GameKey {
            label: "Click".into(),
            ..GameKey::new(Kind::Fire, 0.86, 0.5)
        },
    ];
    keys[0].label = keys[0].direction_labels().concat();
    game.keys = keys;
    game.profiles[0].keys = game.keys.clone();
    game.profiles.push(gamekeys::GameProfile {
        name: "Racing".into(),
        keys: Vec::new(),
    });
    game.editing = true;
    game.selected = Some(game.keys[0].id.clone());
    apply(
        window,
        &game,
        true,
        &Drag::default(),
        false,
        false,
        (0.0, 0.0),
        None,
    );
}
