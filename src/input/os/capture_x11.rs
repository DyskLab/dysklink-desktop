//! X11: XInput2 raw events on the root window show where the pointer goes and which keys are held, without taking
//! anything from other apps. While the pointer is on the Mac, the pointer and keyboard are grabbed on the root window
//! with a blank cursor, the pointer is warped back to its place after every move, and the moves are measured from
//! there. One thread reads the events; x11rb's connection takes requests from any thread. The X server ends the grabs
//! itself when the connection closes, so a crash can't leave the PC without input.

use crate::shared::source::{pc_keys, CaptureBackend, HookEvent, InputGate, Sink, Verdict};
use crate::shared::{Point, Rect};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use x11rb::connection::Connection as _;
use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
use x11rb::protocol::xproto::{
    ClientMessageEvent, ConnectionExt as _, CreateWindowAux, Cursor, EventMask, GrabMode,
    GrabStatus, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::{CURRENT_TIME, NONE};

/// XInput's "all master devices".
const ALL_MASTER_DEVICES: u16 = 1;
/// Where the pointer is for raw moves is asked of the X server at most this often.
const QUERY: Duration = Duration::from_millis(16);
const DISPLAYS_MAX_AGE: Duration = Duration::from_secs(2);

/// An X button to a Mac button number: 1 left, 2 middle, 3 right, 8 and 9 back and forward. None for the wheel.
pub fn button(x: u32) -> Option<i32> {
    Some(match x {
        1 => 0,
        2 => 2,
        3 => 1,
        8 => 3,
        9 => 4,
        10..=31 => x as i32 - 5,
        _ => return None,
    })
}

/// Valuators 0 and 1 (x and y) of a raw event, unaccelerated, or None where the event has none.
pub fn raw_delta(mask: &[u32], values: &[xinput::Fp3232]) -> (Option<f64>, Option<f64>) {
    let mut found = (None, None);
    let mut index = 0;
    for (word, bits) in mask.iter().enumerate() {
        for bit in 0..32 {
            if bits & (1 << bit) == 0 {
                continue;
            }
            let valuator = word * 32 + bit;
            let value = values
                .get(index)
                .map(|v| v.integral as f64 + v.frac as f64 / 4_294_967_296.0);
            match valuator {
                0 => found.0 = value,
                1 => found.1 = value,
                _ => {}
            }
            index += 1;
        }
    }
    found
}

/// Whether this X server has XInput 2, which watching the edge needs; the reason when it can't.
pub fn check() -> Result<(), String> {
    let (conn, _) = x11rb::connect(None).map_err(|e| format!("Can't reach the X server: {e}"))?;
    match conn.xinput_xi_query_version(2, 0).ok().and_then(|c| c.reply().ok()) {
        Some(v) if v.major_version >= 2 => Ok(()),
        _ => Err("The X server doesn't have XInput 2, which DyskLink needs to see the pointer reach the edge.".into()),
    }
}

#[derive(Default)]
struct XState {
    gate: Option<Arc<InputGate>>,
    sink: Option<Sink>,
    park: Option<Point>,
    grabbed: bool,
    last: Option<Point>,
    asked_at: Option<Instant>,
}

struct XShared {
    conn: RustConnection,
    root: Window,
    /// An unseen window of DyskLink's own, so a message to it wakes the event thread.
    wake: Window,
    blank: Cursor,
    running: AtomicBool,
    state: Mutex<XState>,
}

impl XShared {
    fn state(&self) -> std::sync::MutexGuard<'_, XState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ungrab(&self, state: &mut XState, to: Option<Point>) {
        state.park = None;
        if state.grabbed {
            let _ = self.conn.ungrab_keyboard(CURRENT_TIME);
            let _ = self.conn.ungrab_pointer(CURRENT_TIME);
            state.grabbed = false;
        }
        if let Some(p) = to {
            let _ = self
                .conn
                .warp_pointer(NONE, self.root, 0, 0, 0, 0, p.x as i16, p.y as i16);
        }
        state.last = None;
        let _ = self.conn.flush();
    }

    fn grab(&self, park: Point) -> bool {
        let mask = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
        // Another app's grab (an open menu) can hold things for a moment.
        let mut pointer = false;
        for _ in 0..3 {
            pointer = self
                .conn
                .grab_pointer(
                    false,
                    self.root,
                    mask,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                    NONE,
                    self.blank,
                    CURRENT_TIME,
                )
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|r| r.status == GrabStatus::SUCCESS);
            if pointer {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !pointer {
            return false;
        }
        let mut keyboard = false;
        for _ in 0..3 {
            keyboard = self
                .conn
                .grab_keyboard(
                    false,
                    self.root,
                    CURRENT_TIME,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|r| r.status == GrabStatus::SUCCESS);
            if keyboard {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !keyboard {
            let _ = self.conn.ungrab_pointer(CURRENT_TIME);
            let _ = self.conn.flush();
            return false;
        }
        let _ = self
            .conn
            .warp_pointer(NONE, self.root, 0, 0, 0, 0, park.x as i16, park.y as i16);
        let _ = self.conn.flush();
        true
    }

    /// The pointer for a raw move: the raw deltas with the place last asked, and the place asked again at most every
    /// [QUERY], since a gaming mouse sends a thousand raw events a second.
    fn raw_motion(&self, dx: Option<f64>, dy: Option<f64>) -> Option<HookEvent> {
        let state = self.state();
        let due = state.last.is_none() || state.asked_at.is_none_or(|t| t.elapsed() >= QUERY);
        if !due {
            let at = state.last?;
            if dx.is_none() && dy.is_none() {
                return None;
            }
            return Some(HookEvent::Motion {
                x: at.x,
                y: at.y,
                dx: dx.unwrap_or(0.0),
                dy: dy.unwrap_or(0.0),
                forward: false,
            });
        }
        let before = state.last;
        drop(state);
        let reply = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        let at = Point::new(reply.root_x as i32, reply.root_y as i32);
        let mut state = self.state();
        state.asked_at = Some(Instant::now());
        state.last = Some(at);
        let dx = dx.unwrap_or_else(|| before.map_or(0.0, |b| (at.x - b.x) as f64));
        let dy = dy.unwrap_or_else(|| before.map_or(0.0, |b| (at.y - b.y) as f64));
        Some(HookEvent::Motion {
            x: at.x,
            y: at.y,
            dx,
            dy,
            forward: false,
        })
    }

    fn handle(&self, event: Event) {
        let (gate, sink, grabbed, park) = {
            let s = self.state();
            let (Some(gate), Some(sink)) = (s.gate.clone(), s.sink.clone()) else {
                return;
            };
            (gate, sink, s.grabbed, s.park)
        };
        match event {
            // While the pointer is on this PC: the edge, and which keys and buttons went down here.
            Event::XinputRawMotion(e) if !grabbed => {
                let (dx, dy) = raw_delta(&e.valuator_mask, &e.axisvalues_raw);
                if let Some(motion) = self.raw_motion(dx, dy) {
                    sink(motion);
                }
            }
            Event::XinputRawKeyPress(e) | Event::XinputRawKeyRelease(e) if !grabbed => {
                let mac = pc_keys::from_x11(e.detail);
                let down = e.event_type == xinput::RAW_KEY_PRESS_EVENT;
                gate.key(
                    mac.unwrap_or(InputGate::UNKNOWN_BASE + e.detail as i32),
                    down,
                );
            }
            Event::XinputRawButtonPress(e) | Event::XinputRawButtonRelease(e) if !grabbed => {
                if let Some(b) = button(e.detail) {
                    gate.button(b, e.event_type == xinput::RAW_BUTTON_PRESS_EVENT);
                }
            }
            // While grabbed: everything goes to the Mac.
            Event::KeyPress(e) | Event::KeyRelease(e) if grabbed => {
                let down = e.response_type & 0x7F == x11rb::protocol::xproto::KEY_PRESS_EVENT;
                let mac = pc_keys::from_x11(e.detail as u32);
                let verdict = gate.key(
                    mac.unwrap_or(InputGate::UNKNOWN_BASE + e.detail as i32),
                    down,
                );
                match verdict {
                    // Seen here before anything is passed on, and the grab ends at once, whatever the worker does.
                    Verdict::Escape => {
                        let mut s = self.state();
                        self.ungrab(&mut s, None);
                        drop(s);
                        sink(HookEvent::Escape);
                    }
                    v if v.forward() => sink(HookEvent::Key {
                        mac,
                        down,
                        forward: true,
                    }),
                    _ => {}
                }
            }
            Event::ButtonPress(e) | Event::ButtonRelease(e) if grabbed => {
                let down = e.response_type & 0x7F == x11rb::protocol::xproto::BUTTON_PRESS_EVENT;
                match e.detail {
                    4..=7 => {
                        if down && gate.motion().forward() {
                            let dy = match e.detail {
                                4 => 1.0,
                                5 => -1.0,
                                _ => 0.0,
                            };
                            let dx = match e.detail {
                                6 => -1.0,
                                7 => 1.0,
                                _ => 0.0,
                            };
                            sink(HookEvent::Wheel {
                                dx,
                                dy,
                                forward: true,
                            });
                        }
                    }
                    other => {
                        let Some(b) = button(other as u32) else {
                            return;
                        };
                        if gate.button(b, down).forward() {
                            sink(HookEvent::Button {
                                button: b,
                                down,
                                forward: true,
                            });
                        }
                    }
                }
            }
            Event::MotionNotify(e) if grabbed => {
                let Some(p) = park else {
                    return;
                };
                let (x, y) = (e.root_x as i32, e.root_y as i32);
                // The warp back comes as a move to the place itself.
                if x == p.x && y == p.y {
                    return;
                }
                let _ = self
                    .conn
                    .warp_pointer(NONE, self.root, 0, 0, 0, 0, p.x as i16, p.y as i16);
                let _ = self.conn.flush();
                if gate.motion().forward() {
                    sink(HookEvent::Motion {
                        x,
                        y,
                        dx: (x - p.x) as f64,
                        dy: (y - p.y) as f64,
                        forward: true,
                    });
                }
            }
            _ => {}
        }
    }
}

pub struct X11Capture {
    shared: Option<Arc<XShared>>,
    thread: Option<JoinHandle<()>>,
    displays: Vec<Rect>,
    displays_at: Option<Instant>,
}

impl X11Capture {
    pub fn new() -> X11Capture {
        X11Capture {
            shared: None,
            thread: None,
            displays: Vec::new(),
            displays_at: None,
        }
    }

    fn open(gate: Arc<InputGate>, sink: Sink) -> Result<Arc<XShared>, String> {
        let (conn, screen) = x11rb::connect(None).map_err(|e| e.to_string())?;
        let root = conn.setup().roots[screen].root;
        let version = conn
            .xinput_xi_query_version(2, 0)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        if version.major_version < 2 {
            return Err("no XInput 2".into());
        }
        let mask = XIEventMask::RAW_KEY_PRESS
            | XIEventMask::RAW_KEY_RELEASE
            | XIEventMask::RAW_BUTTON_PRESS
            | XIEventMask::RAW_BUTTON_RELEASE
            | XIEventMask::RAW_MOTION;
        conn.xinput_xi_select_events(
            root,
            &[xinput::EventMask {
                deviceid: ALL_MASTER_DEVICES,
                mask: vec![mask],
            }],
        )
        .map_err(|e| e.to_string())?;
        // A blank cursor: a 1x1 bitmap with nothing in its mask.
        let pixmap = conn.generate_id().map_err(|e| e.to_string())?;
        conn.create_pixmap(1, pixmap, root, 1, 1)
            .map_err(|e| e.to_string())?;
        let blank = conn.generate_id().map_err(|e| e.to_string())?;
        conn.create_cursor(blank, pixmap, pixmap, 0, 0, 0, 0, 0, 0, 0, 0)
            .map_err(|e| e.to_string())?;
        let _ = conn.free_pixmap(pixmap);
        let wake = conn.generate_id().map_err(|e| e.to_string())?;
        conn.create_window(
            0,
            wake,
            root,
            -10,
            -10,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new(),
        )
        .map_err(|e| e.to_string())?;
        conn.flush().map_err(|e| e.to_string())?;
        Ok(Arc::new(XShared {
            conn,
            root,
            wake,
            blank,
            running: AtomicBool::new(true),
            state: Mutex::new(XState {
                gate: Some(gate),
                sink: Some(sink),
                ..Default::default()
            }),
        }))
    }
}

fn event_loop(shared: Arc<XShared>) {
    while shared.running.load(Ordering::SeqCst) {
        match shared.conn.wait_for_event() {
            Ok(event) => {
                let ran =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| shared.handle(event)));
                if ran.is_err() {
                    fail(&shared, "the X11 input thread broke");
                    break;
                }
            }
            Err(error) => {
                if shared.running.load(Ordering::SeqCst) {
                    fail(&shared, &format!("the X server connection broke: {error}"));
                }
                break;
            }
        }
    }
    let mut s = shared.state();
    shared.ungrab(&mut s, None);
    shared.running.store(false, Ordering::SeqCst);
}

fn fail(shared: &XShared, why: &str) {
    let (gate, sink) = {
        let mut s = shared.state();
        shared.ungrab(&mut s, None);
        (s.gate.clone(), s.sink.clone())
    };
    if let Some(gate) = gate {
        gate.set_crossed(false);
    }
    if let Some(sink) = sink {
        sink(HookEvent::Failed(why.into()));
    }
}

impl CaptureBackend for X11Capture {
    fn displays(&mut self) -> Vec<Rect> {
        if self.displays.is_empty()
            || self
                .displays_at
                .is_none_or(|t| t.elapsed() >= DISPLAYS_MAX_AGE)
        {
            if let Some(shared) = &self.shared {
                let found = super::x11::monitor_rects(&shared.conn, shared.root);
                if !found.is_empty() {
                    self.displays = found;
                }
            } else if let Ok((conn, screen)) = x11rb::connect(None) {
                let root = conn.setup().roots[screen].root;
                self.displays = super::x11::monitor_rects(&conn, root);
            }
            self.displays_at = Some(Instant::now());
        }
        self.displays.clone()
    }

    fn installed(&self) -> bool {
        self.shared
            .as_ref()
            .is_some_and(|s| s.running.load(Ordering::SeqCst))
            && self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    fn install(&mut self, gate: Arc<InputGate>, sink: Sink) -> bool {
        if self.installed() {
            return true;
        }
        self.uninstall();
        let shared = match X11Capture::open(gate, sink) {
            Ok(shared) => shared,
            Err(error) => {
                log::warn!("X11 input capture: {error}");
                return false;
            }
        };
        let looping = shared.clone();
        match std::thread::Builder::new()
            .name("dysk-input-x11".into())
            .spawn(move || event_loop(looping))
        {
            Ok(thread) => {
                self.thread = Some(thread);
                self.shared = Some(shared);
                self.displays_at = None;
                true
            }
            Err(error) => {
                log::warn!("No X11 input thread: {error}");
                false
            }
        }
    }

    fn uninstall(&mut self) {
        if let Some(shared) = self.shared.take() {
            if let Some(gate) = &shared.state().gate {
                gate.set_crossed(false);
            }
            shared.running.store(false, Ordering::SeqCst);
            {
                let mut s = shared.state();
                shared.ungrab(&mut s, None);
            }
            // Wakes the event thread, which is waiting for the X server.
            let wake = ClientMessageEvent::new(32, shared.wake, NONE, [0u32; 5]);
            let _ = shared
                .conn
                .send_event(false, shared.wake, EventMask::NO_EVENT, wake);
            let _ = shared.conn.flush();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn capture(&mut self, park: Point) -> bool {
        let Some(shared) = self.shared.clone() else {
            return false;
        };
        if !self.installed() || !shared.grab(park) {
            return false;
        }
        let mut s = shared.state();
        s.grabbed = true;
        s.park = Some(park);
        true
    }

    fn release(&mut self, to: Option<Point>) {
        if let Some(shared) = &self.shared {
            let mut s = shared.state();
            shared.ungrab(&mut s, to);
        }
    }
}

impl Drop for X11Capture {
    fn drop(&mut self) {
        self.uninstall();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_buttons_and_valuators() {
        assert_eq!(button(1), Some(0));
        assert_eq!(button(3), Some(1));
        assert_eq!(button(2), Some(2));
        assert_eq!(button(8), Some(3));
        assert_eq!(button(4), None, "the wheel isn't a button");
        let v = |n: i32| xinput::Fp3232 {
            integral: n,
            frac: 0,
        };
        assert_eq!(raw_delta(&[0b11], &[v(3), v(-2)]), (Some(3.0), Some(-2.0)));
        assert_eq!(raw_delta(&[0b1010], &[v(5), v(7)]), (None, Some(5.0)));
        assert_eq!(raw_delta(&[0b100], &[v(9)]), (None, None));
    }
}
