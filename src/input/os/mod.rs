//! The injector of this PC, on a thread of its own so the network never waits on it.

#[cfg(windows)]
mod capture_windows;
#[cfg(target_os = "linux")]
mod capture_x11;
#[cfg(target_os = "linux")]
mod uinput;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
mod x11;

use super::{media_steps, pointer_steps, run, Control, Injector, InputEvent, Media, Route};
use crate::proto::RemoteEvent;
use crate::shared::{Desk, Edge, Outgoing, Point, Rect, Target};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Input waits at most this long in the queue; older moves and keys are dropped rather than pressed late.
const STALE: Duration = Duration::from_millis(1500);

enum Job {
    Input(InputEvent, Instant),
    Media(Media),
    Pointer(String, i32, i32, Instant),
    Ask,
    Remote(Remote),
}

/// A Mac using this PC (see [Target]).
pub enum Remote {
    Enter {
        peer: String,
        edge: Edge,
        at: f64,
    },
    Input {
        event: RemoteEvent,
        peer: String,
        command_as_ctrl: bool,
    },
    /// Control ends here; with `notify`, the Mac is told.
    Release {
        notify: bool,
    },
    Gone(String),
    Heard {
        peer: String,
        ping: bool,
    },
}

type OnRoute = Box<dyn Fn(&Route) + Send + Sync>;
/// What [Target] sends, and the Mac in control after each step.
pub type OnRemote = Box<dyn Fn(Outgoing, Option<String>) + Send>;

/// The way into this PC's pointer and keys, as [Route] says.
pub struct PcInput {
    jobs: Sender<Job>,
    route: Arc<Mutex<Route>>,
}

/// Where the injector tells how it stands.
#[derive(Clone)]
pub struct RouteCell {
    route: Arc<Mutex<Route>>,
    on_route: Arc<OnRoute>,
}

impl RouteCell {
    pub fn set(&self, route: Route) {
        let mut current = self.route.lock().unwrap();
        if *current == route {
            return;
        }
        log::info!("INPUT_ROUTE {route:?}");
        *current = route.clone();
        drop(current);
        (self.on_route)(&route);
    }
}

impl PcInput {
    /// Starts the injector. [on_route] is called on another thread whenever [route] changes.
    pub fn start(data_dir: PathBuf, on_route: OnRoute, on_remote: OnRemote) -> PcInput {
        let route = Arc::new(Mutex::new(Route::None("Starting".into())));
        let cell = RouteCell {
            route: route.clone(),
            on_route: Arc::new(on_route),
        };
        let (jobs, inbox) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("dysk-input".into())
            .spawn(move || work(inbox, cell, data_dir, on_remote));
        if let Err(error) = spawned {
            log::warn!("No input thread: {error}");
        }
        PcInput { jobs, route }
    }

    pub fn route(&self) -> Route {
        self.route.lock().unwrap().clone()
    }

    pub fn input(&self, event: InputEvent) {
        let _ = self.jobs.send(Job::Input(event, Instant::now()));
    }

    pub fn media(&self, media: Media) {
        let _ = self.jobs.send(Job::Media(media));
    }

    /// A tap or drag on this PC's screen shown on a phone, at a place on the desktop.
    pub fn pointer_at(&self, kind: &str, x: i32, y: i32) {
        let _ = self
            .jobs
            .send(Job::Pointer(kind.to_string(), x, y, Instant::now()));
    }

    /// A Mac's `remote.*` for this PC as the target.
    pub fn remote(&self, job: Remote) {
        let _ = self.jobs.send(Job::Remote(job));
    }

    /// Wayland: asks the desktop again, such as from the hint's button.
    pub fn ask(&self) {
        let _ = self.jobs.send(Job::Ask);
    }
}

/// What watches this PC's own mouse and keyboard for a Mac (`pc-shared-input-source`), or why nothing can: low-level
/// hooks on Windows, XInput 2 and grabs on X11, nothing on Wayland.
pub fn capture_backend() -> Result<Box<dyn crate::shared::source::CaptureBackend>, String> {
    #[cfg(windows)]
    {
        Ok(Box::new(capture_windows::WindowsCapture::new()))
    }
    #[cfg(target_os = "linux")]
    {
        if wayland::is_session() {
            return Err("Wayland".into());
        }
        capture_x11::check()?;
        Ok(Box::new(capture_x11::X11Capture::new()))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err("This PC's mouse and keyboard go to a Mac on Windows and Linux.".into())
    }
}

fn open(cell: &RouteCell, data_dir: &std::path::Path) -> Option<Box<dyn Injector>> {
    #[cfg(windows)]
    {
        let _ = data_dir;
        cell.set(Route::Ready);
        Some(Box::new(windows::SendInput::new()))
    }
    #[cfg(target_os = "linux")]
    {
        if wayland::is_session() {
            let portal = wayland::Portal::start(cell.clone(), data_dir.join("portal-input.token"));
            if !portal.missing() {
                return Some(Box::new(portal));
            }
            // No Remote Desktop portal (Sway, Hyprland): a virtual device through /dev/uinput, if it can be written.
            return match uinput::Uinput::create() {
                Ok(device) => {
                    log::info!("INPUT_UINPUT ready");
                    cell.set(Route::Ready);
                    Some(Box::new(device))
                }
                Err(error) => {
                    log::warn!("NO_UINPUT {error:#}");
                    cell.set(Route::None(format!("{error:#}")));
                    None
                }
            };
        }
        match x11::Xtest::connect() {
            Ok(xtest) => {
                cell.set(Route::Ready);
                Some(Box::new(xtest))
            }
            Err(error) => {
                log::warn!("No XTEST: {error:#}");
                cell.set(Route::None(format!("{error:#}")));
                None
            }
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = data_dir;
        cell.set(Route::None(
            "Control from a phone works on Windows and Linux.".into(),
        ));
        None
    }
}

/// The injector as a [Desk] for [Target], logging what fails.
struct InjectorDesk<'a>(&'a mut dyn Injector);

impl Desk for InjectorDesk<'_> {
    fn displays(&mut self) -> Vec<Rect> {
        self.0.displays()
    }
    fn pointer(&mut self) -> Option<Point> {
        self.0.pointer().map(|(x, y)| Point::new(x, y))
    }
    fn move_to(&mut self, x: i32, y: i32) {
        if let Err(error) = self.0.move_to(x, y) {
            log::warn!("REMOTE move: {error:#}");
        }
    }
    fn button(&mut self, button: i32, down: bool) {
        if let Err(error) = self.0.mouse_button(button, down) {
            log::warn!("REMOTE button: {error:#}");
        }
    }
    fn wheel(&mut self, notches: i32) {
        if let Err(error) = self.0.wheel(notches) {
            log::warn!("REMOTE wheel: {error:#}");
        }
    }
    fn hwheel(&mut self, notches: i32) {
        if let Err(error) = self.0.hwheel(notches) {
            log::warn!("REMOTE hwheel: {error:#}");
        }
    }
    fn key(&mut self, evdev: u16, down: bool) {
        if let Err(error) = self.0.scan(evdev, down) {
            log::warn!("REMOTE key: {error:#}");
        }
    }
}

/// How often held keys are checked for a Mac that went quiet.
const WATCH: Duration = Duration::from_millis(500);

fn work(inbox: Receiver<Job>, cell: RouteCell, data_dir: PathBuf, on_remote: OnRemote) {
    let mut injector = open(&cell, &data_dir);
    let mut control = Control::new(cfg!(windows));
    let mut target = Target::default();
    loop {
        let job = match inbox.recv_timeout(WATCH) {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => {
                if let Some(out) = injector.as_deref_mut() {
                    target.check_stale(crate::now_ms(), &mut InjectorDesk(out));
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        match job {
            Job::Input(event, at) => {
                let Some(out) = injector.as_deref_mut() else {
                    continue;
                };
                if at.elapsed() > STALE {
                    continue;
                }
                control.handle(&event, out);
            }
            Job::Media(media) => {
                if media_command(media) {
                    continue;
                }
                if let Some(out) = injector.as_deref_mut() {
                    run(&media_steps(media), out);
                }
            }
            Job::Pointer(kind, x, y, at) => {
                let Some(out) = injector.as_deref_mut() else {
                    continue;
                };
                if at.elapsed() <= STALE {
                    run(&pointer_steps(&kind, x, y), out);
                }
            }
            Job::Ask =>
            {
                #[cfg(target_os = "linux")]
                if let Some(out) = injector.as_deref_mut() {
                    out.ask();
                }
            }
            Job::Remote(job) => {
                let now = crate::now_ms();
                let sent = match (job, injector.as_deref_mut()) {
                    (Remote::Heard { peer, ping }, _) => {
                        target.heard(&peer, ping, now);
                        continue;
                    }
                    (Remote::Enter { peer, edge, at }, Some(out)) => {
                        target.enter(&peer, edge, at, now, &mut InjectorDesk(out))
                    }
                    (Remote::Enter { peer, .. }, None) => {
                        // Nothing can post input here: the Mac is told to take its pointer back.
                        vec![(
                            peer,
                            crate::proto::Envelope::new(crate::proto::msg::REMOTE_EXIT),
                        )]
                    }
                    (
                        Remote::Input {
                            event,
                            peer,
                            command_as_ctrl,
                        },
                        Some(out),
                    ) => target.input(&event, &peer, now, command_as_ctrl, &mut InjectorDesk(out)),
                    (Remote::Release { notify }, Some(out)) => {
                        target.release(notify, &mut InjectorDesk(out))
                    }
                    (Remote::Gone(peer), Some(out)) => {
                        target.gone(&peer, &mut InjectorDesk(out));
                        Vec::new()
                    }
                    _ => Vec::new(),
                };
                on_remote(sent, target.controller().map(str::to_string));
            }
        }
    }
}

/// Linux: players through MPRIS (playerctl) and the volume through PulseAudio or PipeWire (pactl), which work
/// whatever the desktop binds its media keys to. False when the tool isn't there, so the media key is pressed instead.
fn media_command(media: Media) -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    let (program, args): (&str, &[&str]) = match media {
        Media::PlayPause => ("playerctl", &["play-pause"]),
        Media::Next => ("playerctl", &["next"]),
        Media::Previous => ("playerctl", &["previous"]),
        Media::VolumeUp => ("pactl", &["set-sink-volume", "@DEFAULT_SINK@", "+5%"]),
        Media::VolumeDown => ("pactl", &["set-sink-volume", "@DEFAULT_SINK@", "-5%"]),
        Media::Mute => ("pactl", &["set-sink-mute", "@DEFAULT_SINK@", "toggle"]),
    };
    if !crate::hints::on_path(program) {
        return false;
    }
    match std::process::Command::new(program).args(args).status() {
        Ok(status) if status.success() => true,
        Ok(status) => {
            log::warn!("MEDIA_COMMAND {program} {status}");
            false
        }
        Err(error) => {
            log::warn!("MEDIA_COMMAND {program} {error}");
            false
        }
    }
}
