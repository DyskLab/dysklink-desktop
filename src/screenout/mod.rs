//! This PC's own screen on a phone (`pc-screen-out`), with the messages of "This Mac's screen on a phone"
//! (`macscreen.*`): whole JPEG pictures (`format: "jpeg"`) instead of H.264, paced as the phone's JPEG frames to a PC.
//! The capture is in [os] (GDI on Windows, GetImage on X11); everything here works without a screen, so it's tested
//! with made-up pictures.

pub mod extend;
pub mod os;
#[cfg(feature = "gui")]
pub mod portal;
pub mod vdd;

use crate::net::Connection;
use crate::proto::{b64_encode, msg, DisplayChoice, Envelope, ScreenInfo};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The picture's long side, as the Mac's H.264 for this screen.
pub const MAX_LONG_SIDE: u32 = 1600;
/// Still fits in a 1 MiB frame as base64. Bigger pictures are dropped and the quality goes down.
pub const MAX_BYTES: usize = 760 * 1024;
pub const FORMAT: &str = "jpeg";
/// How long a second display may take to be removed before the next one is added.
pub const RELEASE_WAIT: Duration = Duration::from_secs(5);

pub const TURNED_OFF: &str = "Turn on \"Let phones see this screen\" in DyskLink on the PC first.";
pub const WAYLAND_REFUSAL: &str =
    "This PC uses Wayland and needs GStreamer with its PipeWire plugin to show its screen. DyskLink on the PC shows the command to install it.";
pub const NO_SCREEN: &str = "This PC has no screen DyskLink can capture.";
pub const ANOTHER_PHONE: &str = "Another phone is viewing this PC now.";
pub const STOPPED_HERE: &str = "Viewing was stopped on the PC.";
pub const SWITCHED_OFF: &str = "Screen viewing was turned off on the PC.";
pub const NO_DISPLAY: &str = "No display was found on this PC.";
pub const NO_EXTEND: &str = "This PC can't use the phone as an extra display yet.";
pub const CAPTURE_FAILED: &str = "This PC's screen couldn't be captured.";
const NOT_TAKING: &str = "The phone stopped taking the picture.";
const NOT_CONNECTED: &str = "The phone isn't connected.";

/// Grabs that fail in a row before it gives up, at [RETRY] apart: about five seconds.
const MAX_FAILURES: u32 = 25;
const RETRY: Duration = Duration::from_millis(200);
/// About two seconds of a still screen at 15 pictures a second; after that it's looked at less often.
const STILL_FRAMES: u32 = 30;
const STILL_PAUSE: Duration = Duration::from_millis(120);
/// How often the displays are read again, so a changed resolution or arrangement is followed.
const DISPLAYS_EVERY: Duration = Duration::from_secs(1);

/// One of this PC's displays, where it sits on the desktop, in the pixels the pointer uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
    pub id: i64,
    pub name: String,
    pub main: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// A display's ID from the system's name for it, so it stays the same when displays are added or removed.
pub fn display_id(name: &str) -> i64 {
    let mut h: u32 = 0x811c_9dc5;
    for b in name.bytes() {
        h = (h ^ b as u32).wrapping_mul(0x0100_0193);
    }
    h as i64
}

/// The display the phone asked for, else the main one, else the first.
pub fn pick(displays: &[Display], wanted: Option<i64>) -> Option<Display> {
    displays
        .iter()
        .find(|d| Some(d.id) == wanted)
        .or_else(|| displays.iter().find(|d| d.main))
        .or_else(|| displays.first())
        .cloned()
}

pub fn choices(displays: &[Display]) -> Vec<DisplayChoice> {
    displays
        .iter()
        .map(|d| DisplayChoice {
            id: d.id,
            name: d.name.clone(),
            main: d.main,
        })
        .collect()
}

/// A point from the phone (0 to 1 across the picture) on [display], in desktop pixels. None for NaN or infinity.
pub fn to_desktop(display: &Display, x: Option<f32>, y: Option<f32>) -> Option<(i32, i32)> {
    let (x, y) = (x.filter(|v| v.is_finite())?, y.filter(|v| v.is_finite())?);
    let px = display.x + (x.clamp(0.0, 1.0) * (display.width - 1).max(0) as f32).round() as i32;
    let py = display.y + (y.clamp(0.0, 1.0) * (display.height - 1).max(0) as f32).round() as i32;
    Some((px, py))
}

/// [width] × [height] scaled down so the long side is at most [max_long], kept even.
pub fn fit(width: u32, height: u32, max_long: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0);
    }
    let scale = (max_long as f64 / width.max(height) as f64).min(1.0);
    let even = |v: u32| ((v as f64 * scale) as u32 & !1).max(2);
    (even(width), even(height))
}

/// A picture as captured: BGRA (or BGRX), top row first, [stride] bytes from one row to the next.
pub struct Shot<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub bgra: &'a [u8],
}

/// One picture of a display, scaled, with the pointer drawn in: RGB, top row first.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Picture {
    /// A cheap fingerprint, to skip sending a picture that hasn't changed. Every pixel counts, so a caret or a typed
    /// letter shows.
    pub fn hash(&self) -> u64 {
        const PRIME: u64 = 0x0000_0100_0000_01b3;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let (words, rest) = self.rgb.as_chunks::<8>();
        for word in words {
            h = (h ^ u64::from_le_bytes(*word)).wrapping_mul(PRIME);
        }
        for b in rest {
            h = (h ^ *b as u64).wrapping_mul(PRIME);
        }
        h ^ ((self.width as u64) << 32 | self.height as u64)
    }

    /// The picture as a JPEG at [quality] (1 to 100).
    pub fn jpeg(&self, quality: u8) -> Option<Vec<u8>> {
        let (Ok(width), Ok(height)) = (u16::try_from(self.width), u16::try_from(self.height))
        else {
            return None;
        };
        if self.rgb.len() != self.width as usize * self.height as usize * 3 {
            return None;
        }
        let mut out = Vec::with_capacity(128 * 1024);
        let encoder = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
        encoder
            .encode(&self.rgb, width, height, jpeg_encoder::ColorType::Rgb)
            .ok()?;
        Some(out)
    }
}

/// The source rows or columns that make destination [d] of [dn] when [sn] are scaled down.
fn span(d: u32, dn: u32, sn: u32) -> (usize, usize) {
    let start = (d as u64 * sn as u64 / dn as u64) as usize;
    let end = (((d as u64 + 1) * sn as u64 / dn as u64) as usize)
        .max(start + 1)
        .min(sn as usize);
    (start, end)
}

/// [shot] scaled down so its long side is at most [max_long], each pixel the average of the ones it covers, so text
/// stays readable. None when the buffer is smaller than the shot says.
pub fn scale(shot: &Shot, max_long: u32) -> Option<Picture> {
    let (sw, sh) = (shot.width, shot.height);
    if sw == 0
        || sh == 0
        || shot.stride < sw as usize * 4
        || shot.bgra.len() < (sh as usize - 1) * shot.stride + sw as usize * 4
    {
        return None;
    }
    let (w, h) = fit(sw, sh, max_long);
    let columns: Vec<(usize, usize)> = (0..w).map(|dx| span(dx, w, sw)).collect();
    let mut rgb = vec![0u8; w as usize * h as usize * 3];
    let mut sums = vec![0u32; w as usize * 3];
    for dy in 0..h {
        let (y0, y1) = span(dy, h, sh);
        sums.iter_mut().for_each(|s| *s = 0);
        for sy in y0..y1 {
            let row = &shot.bgra[sy * shot.stride..];
            for (dx, &(x0, x1)) in columns.iter().enumerate() {
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                for p in row[x0 * 4..x1 * 4].as_chunks::<4>().0 {
                    b += p[0] as u32;
                    g += p[1] as u32;
                    r += p[2] as u32;
                }
                sums[dx * 3] += r;
                sums[dx * 3 + 1] += g;
                sums[dx * 3 + 2] += b;
            }
        }
        let out = &mut rgb[dy as usize * w as usize * 3..(dy as usize + 1) * w as usize * 3];
        for (dx, &(x0, x1)) in columns.iter().enumerate() {
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            for c in 0..3 {
                out[dx * 3 + c] = ((sums[dx * 3 + c] + n / 2) / n) as u8;
            }
        }
    }
    Some(Picture {
        width: w,
        height: h,
        rgb,
    })
}

/// The usual pointer arrow, 16 units tall, tip at 0, 0.
const ARROW: [(f64, f64); 7] = [
    (0.0, 0.0),
    (0.0, 15.0),
    (4.0, 11.5),
    (6.5, 17.0),
    (9.0, 16.0),
    (6.6, 10.6),
    (11.5, 10.6),
];

/// Draws the pointer with its tip at [x], [y] (in the picture's pixels): captures have no pointer in them. White with
/// a dark edge, so it shows on anything.
pub fn draw_pointer(picture: &mut Picture, x: f64, y: f64) {
    if !(x >= 0.0 && y >= 0.0 && x < picture.width as f64 && y < picture.height as f64) {
        return;
    }
    let size = (picture.height as f64 / 45.0).clamp(12.0, 26.0);
    let points: Vec<(f64, f64)> = ARROW
        .iter()
        .map(|(px, py)| (x + px * size / 16.0, y + py * size / 16.0))
        .collect();
    let edge = (size / 14.0).max(1.0) / 2.0 + 0.35;
    let (left, top) = (x.floor() as i64 - 2, y.floor() as i64 - 2);
    let (right, bottom) = (
        (x + size * 0.75).ceil() as i64 + 2,
        (y + size * 1.1).ceil() as i64 + 2,
    );
    for py in top.max(0)..bottom.min(picture.height as i64) {
        for px in left.max(0)..right.min(picture.width as i64) {
            let (cx, cy) = (px as f64 + 0.5, py as f64 + 0.5);
            let near = (0..points.len())
                .any(|i| distance(points[i], points[(i + 1) % points.len()], (cx, cy)) <= edge);
            let color = if near {
                [20, 20, 20]
            } else if inside(&points, cx, cy) {
                [255, 255, 255]
            } else {
                continue;
            };
            let at = (py as usize * picture.width as usize + px as usize) * 3;
            picture.rgb[at..at + 3].copy_from_slice(&color);
        }
    }
}

fn inside(points: &[(f64, f64)], x: f64, y: f64) -> bool {
    let mut odd = false;
    let mut j = points.len() - 1;
    for i in 0..points.len() {
        let ((xi, yi), (xj, yj)) = (points[i], points[j]);
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            odd = !odd;
        }
        j = i;
    }
    odd
}

fn distance(a: (f64, f64), b: (f64, f64), p: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0.0, 1.0)
    };
    let (qx, qy) = (a.0 + t * dx, a.1 + t * dy);
    ((p.0 - qx).powi(2) + (p.1 - qy).powi(2)).sqrt()
}

/// Picks the JPEG quality and frame rate, as for the phone's JPEG frames: a picture that can't be queued (the network
/// is behind) or is too big lowers the quality, and below the lowest quality the rate; a run of pictures that went
/// out raises them again. Times are milliseconds.
#[derive(Clone, Debug)]
pub struct Pacer {
    pub quality: u8,
    pub fps: u32,
    good: u32,
    last_at: Option<u64>,
}

impl Default for Pacer {
    fn default() -> Self {
        Pacer {
            quality: 70,
            fps: Pacer::MAX_FPS,
            good: 0,
            last_at: None,
        }
    }
}

impl Pacer {
    pub const MAX_FPS: u32 = 15;
    pub const MIN_FPS: u32 = 5;
    pub const MAX_QUALITY: u8 = 80;
    pub const MIN_QUALITY: u8 = 35;
    const RAISE_AFTER: u32 = 30;

    pub fn interval_ms(&self) -> u64 {
        1000 / self.fps as u64
    }

    /// How long until the next picture should be taken.
    pub fn wait_ms(&self, now: u64) -> u64 {
        self.last_at
            .map_or(0, |last| (last + self.interval_ms()).saturating_sub(now))
    }

    /// A picture was taken at [now]: the interval runs from the start of the capture, so a slow capture and encode
    /// don't stretch it.
    pub fn taken(&mut self, now: u64) {
        self.last_at = Some(now);
    }

    pub fn sent(&mut self) {
        self.good += 1;
        if self.good < Self::RAISE_AFTER {
            return;
        }
        self.good = 0;
        if self.fps < Self::MAX_FPS {
            self.fps = (self.fps + 2).min(Self::MAX_FPS);
        } else {
            self.quality = (self.quality + 5).min(Self::MAX_QUALITY);
        }
    }

    /// The queue was full: the network can't keep up.
    pub fn dropped(&mut self) {
        self.good = 0;
        if self.quality > Self::MIN_QUALITY {
            self.quality = self.quality.saturating_sub(10).max(Self::MIN_QUALITY);
        } else {
            self.fps = self.fps.saturating_sub(2).max(Self::MIN_FPS);
        }
    }

    /// The picture was over [MAX_BYTES].
    pub fn too_big(&mut self) {
        self.good = 0;
        self.quality = self.quality.saturating_sub(20).max(Self::MIN_QUALITY);
    }
}

/// What captures this PC's screen.
pub trait ScreenSource: Send {
    /// The displays now. Read again while a phone watches, since they can change.
    fn displays(&mut self) -> Vec<Display>;
    /// A picture of [display], long side at most [max_long], with the pointer drawn in. None when it couldn't be
    /// taken this time.
    fn grab(&mut self, display: &Display, max_long: u32) -> Option<Picture>;
}

type OnEnded = Box<dyn FnOnce(String) + Send>;

struct Shared {
    running: AtomicBool,
    /// Set by `macscreen.sync` and a new display: the next picture goes out even if it's the same.
    fresh: AtomicBool,
    /// Set by a new display: `macscreen.started` goes again.
    announce: AtomicBool,
    display: Mutex<Display>,
    pacer: Mutex<Pacer>,
    sent: AtomicU64,
    unchanged: AtomicU64,
    on_ended: Mutex<Option<OnEnded>>,
    queue: Mutex<Option<tokio::sync::mpsc::Sender<Vec<u8>>>>,
    clock: Instant,
    /// Set once the source is gone, and with it a monitor it had added.
    released: (Mutex<bool>, Condvar),
}

impl Shared {
    fn now(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }

    /// Stops; true when it was running.
    fn halt(&self) -> bool {
        let was = self.running.swap(false, Ordering::SeqCst);
        self.queue.lock().unwrap().take();
        was
    }

    fn end(&self, why: &str) {
        if self.halt() {
            if let Some(on_ended) = self.on_ended.lock().unwrap().take() {
                on_ended(why.to_string());
            }
        }
    }
}

/// Sends one display to one phone: `macscreen.started` (again whenever the picture's size changes), then pictures as
/// `macscreen.frame`, one on the wire and at most one waiting. A picture equal to the last one that went out isn't
/// sent, so a still screen sends nothing and the phone keeps the last one.
pub struct ScreenSender {
    shared: Arc<Shared>,
}

impl ScreenSender {
    /// Starts capturing on a thread of its own. [on_ended] runs once, on another thread, when it ends by itself (the
    /// capture failed, the phone stopped taking pictures), with why; not after [stop]. Not running at once when no
    /// thread could be made.
    pub fn start(
        source: Box<dyn ScreenSource>,
        display: Display,
        link: Arc<Connection>,
        runtime: tokio::runtime::Handle,
        on_ended: impl FnOnce(String) + Send + 'static,
    ) -> Arc<ScreenSender> {
        let (queue, mut pictures) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
        let shared = Arc::new(Shared {
            running: AtomicBool::new(true),
            fresh: AtomicBool::new(true),
            announce: AtomicBool::new(true),
            display: Mutex::new(display),
            pacer: Mutex::new(Pacer::default()),
            sent: AtomicU64::new(0),
            unchanged: AtomicU64::new(0),
            on_ended: Mutex::new(Some(Box::new(on_ended))),
            queue: Mutex::new(Some(queue)),
            clock: Instant::now(),
            released: Default::default(),
        });
        let writer = shared.clone();
        let out = link.clone();
        runtime.spawn(async move {
            while let Some(jpeg) = pictures.recv().await {
                let mut frame = Envelope::new(msg::MACSCREEN_FRAME);
                frame.format = Some(FORMAT.into());
                if out.writer.binary() {
                    frame.raw = Some(jpeg);
                } else {
                    frame.video = Some(b64_encode(&jpeg));
                }
                if !out.send(&frame).await || !out.writer.live_drained().await {
                    writer.end(NOT_TAKING);
                    break;
                }
                writer.pacer.lock().unwrap().sent();
            }
        });
        let capture = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("dysk-screen-out".into())
            .spawn(move || {
                run(&capture, source, &link, &runtime);
                *capture.released.0.lock().unwrap() = true;
                capture.released.1.notify_all();
            });
        if let Err(error) = spawned {
            // Not ended through on_ended, which may need locks the caller holds: is_running() says it.
            log::warn!("SCREEN_OUT no thread: {error}");
            shared.halt();
            *shared.released.0.lock().unwrap() = true;
        }
        Arc::new(ScreenSender { shared })
    }

    /// The display shown, with its bounds as last read.
    pub fn display(&self) -> Display {
        self.shared.display.lock().unwrap().clone()
    }

    /// Shows another display, or says the size again (the phone came back): a new `macscreen.started` and picture.
    pub fn show(&self, next: Display) {
        *self.shared.display.lock().unwrap() = next;
        self.shared.announce.store(true, Ordering::SeqCst);
        self.shared.fresh.store(true, Ordering::SeqCst);
    }

    /// `macscreen.sync`: the phone wants a picture now.
    pub fn resync(&self) {
        self.shared.fresh.store(true, Ordering::SeqCst);
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst)
    }

    /// Stops for good, without [on_ended].
    pub fn stop(&self) {
        self.shared.on_ended.lock().unwrap().take();
        self.shared.halt();
    }

    /// After [stop]: waits until the source is let go, at most [most]. False when it still wasn't.
    pub fn wait_released(&self, most: Duration) -> bool {
        let released = self.shared.released.0.lock().unwrap();
        *self.shared.released.1.wait_timeout_while(released, most, |done| !*done).unwrap().0
    }

    /// Pictures queued for the phone, and grabs skipped because nothing had changed.
    pub fn counts(&self) -> (u64, u64) {
        (
            self.shared.sent.load(Ordering::Relaxed),
            self.shared.unchanged.load(Ordering::Relaxed),
        )
    }
}

fn pause(time: Duration) {
    std::thread::sleep(time);
}

fn run(
    shared: &Shared,
    mut source: Box<dyn ScreenSource>,
    link: &Connection,
    runtime: &tokio::runtime::Handle,
) {
    let mut shown: Option<(u32, u32)> = None;
    let mut last: Option<u64> = None;
    let mut failures = 0;
    let mut still = 0;
    let mut displays: Vec<Display> = Vec::new();
    let mut read_at: Option<Instant> = None;
    while shared.running.load(Ordering::SeqCst) {
        let wait = shared.pacer.lock().unwrap().wait_ms(shared.now());
        if wait > 0 {
            pause(Duration::from_millis(wait.min(100)));
            continue;
        }
        let announce = shared.announce.swap(false, Ordering::SeqCst);
        if announce || read_at.is_none_or(|at| at.elapsed() >= DISPLAYS_EVERY) {
            displays = source.displays();
            read_at = Some(Instant::now());
            let mut display = shared.display.lock().unwrap();
            if let Some(now) = displays.iter().find(|d| d.id == display.id) {
                *display = now.clone();
            }
        }
        let target = shared.display.lock().unwrap().clone();
        let taken_at = shared.now();
        let grab = source.grab(&target, MAX_LONG_SIDE);
        if !shared.running.load(Ordering::SeqCst) {
            break;
        }
        let Some(picture) = grab.filter(|p| p.width > 0 && p.height > 0) else {
            failures += 1;
            if failures >= MAX_FAILURES {
                log::warn!("SCREEN_OUT capture failed {failures} times");
                shared.end(CAPTURE_FAILED);
                return;
            }
            shared.pacer.lock().unwrap().taken(taken_at);
            pause(RETRY);
            continue;
        };
        failures = 0;
        let size = (picture.width, picture.height);
        if announce || shown != Some(size) {
            let mut started = Envelope::new(msg::MACSCREEN_STARTED);
            started.screen = Some(ScreenInfo {
                width: size.0 as i32,
                height: size.1 as i32,
            });
            started.text = Some(target.name.clone());
            started.displays = Some(choices(if displays.is_empty() {
                std::slice::from_ref(&target)
            } else {
                &displays
            }));
            started.display_id = Some(target.id);
            started.format = Some(FORMAT.into());
            if !runtime.block_on(link.send(&started)) {
                shared.end(NOT_CONNECTED);
                return;
            }
            log::info!("SCREEN_OUT_SIZE {}x{} of {}", size.0, size.1, target.name);
            shown = Some(size);
            last = None;
        }
        let hash = picture.hash();
        if !shared.fresh.swap(false, Ordering::SeqCst) && last == Some(hash) {
            shared.unchanged.fetch_add(1, Ordering::Relaxed);
            shared.pacer.lock().unwrap().taken(taken_at);
            still += 1;
            if still > STILL_FRAMES {
                pause(STILL_PAUSE);
            }
            continue;
        }
        still = 0;
        let quality = shared.pacer.lock().unwrap().quality;
        let jpeg = picture
            .jpeg(quality)
            .filter(|j| crate::hub::looks_like_jpeg(j));
        let mut pacer = shared.pacer.lock().unwrap();
        pacer.taken(taken_at);
        let Some(jpeg) = jpeg else { continue };
        if jpeg.len() > MAX_BYTES {
            pacer.too_big();
            last = None;
            continue;
        }
        let queue = shared.queue.lock().unwrap().clone();
        let Some(queue) = queue else { break };
        // Dropped (the network is behind): the same picture is tried again next time.
        match queue.try_send(jpeg) {
            Ok(()) => {
                shared.sent.fetch_add(1, Ordering::Relaxed);
                last = Some(hash);
            }
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                pacer.dropped();
                last = None;
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::read_frame;
    use std::sync::atomic::AtomicU32;

    fn display(id: i64, main: bool, x: i32) -> Display {
        Display {
            id,
            name: format!("Display {id}"),
            main,
            x,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn picks_scales_and_maps() {
        let list = vec![display(1, false, -1920), display(2, true, 0)];
        assert_eq!(pick(&list, Some(1)).unwrap().id, 1);
        assert_eq!(pick(&list, Some(9)).unwrap().id, 2);
        assert_eq!(pick(&list, None).unwrap().id, 2);
        assert!(pick(&[], None).is_none());
        assert_eq!(fit(1920, 1080, 1600), (1600, 900));
        assert_eq!(fit(1366, 768, 1600), (1366, 768));
        assert_eq!(fit(3840, 1601, 1600), (1600, 666));
        assert_eq!(fit(0, 10, 1600), (0, 0));
        assert_eq!(
            to_desktop(&list[0], Some(0.0), Some(1.0)),
            Some((-1920, 1079))
        );
        assert_eq!(to_desktop(&list[0], Some(2.0), Some(-1.0)), Some((-1, 0)));
        assert_eq!(to_desktop(&list[1], Some(f32::NAN), Some(0.5)), None);
        assert_eq!(display_id("\\\\.\\DISPLAY1"), display_id("\\\\.\\DISPLAY1"));
        assert_ne!(display_id("\\\\.\\DISPLAY1"), display_id("\\\\.\\DISPLAY2"));
        assert!(display_id("x") >= 0);
    }

    #[test]
    fn scaling_averages_and_the_pointer_shows() {
        // 4×2 BGRA, a stride with padding: left half red, right half blue.
        let mut bgra = vec![0u8; 2 * 20];
        for y in 0..2 {
            for x in 0..4 {
                let p = &mut bgra[y * 20 + x * 4..y * 20 + x * 4 + 4];
                p.copy_from_slice(if x < 2 {
                    &[0, 0, 200, 255]
                } else {
                    &[100, 0, 0, 255]
                });
            }
        }
        let shot = Shot {
            width: 4,
            height: 2,
            stride: 20,
            bgra: &bgra,
        };
        let small = scale(&shot, 2).unwrap();
        assert_eq!((small.width, small.height), (2, 2));
        assert_eq!(&small.rgb[0..3], &[200, 0, 0]);
        assert_eq!(&small.rgb[3..6], &[0, 0, 100]);
        assert!(scale(
            &Shot {
                width: 4,
                height: 3,
                stride: 20,
                bgra: &bgra
            },
            2
        )
        .is_none());
        let same = scale(&shot, 1600).unwrap();
        assert_eq!((same.width, same.height), (4, 2));

        let mut picture = Picture {
            width: 400,
            height: 900,
            rgb: vec![0; 400 * 900 * 3],
        };
        let before = picture.hash();
        draw_pointer(&mut picture, 50.0, 20.0);
        assert_ne!(picture.hash(), before);
        let white = picture
            .rgb
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|p| **p == [255, 255, 255])
            .count();
        let dark = picture
            .rgb
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|p| **p == [20, 20, 20])
            .count();
        assert!(white > 20 && dark > 20, "white {white} dark {dark}");
        // Off the picture: nothing drawn.
        let mut blank = Picture {
            width: 10,
            height: 10,
            rgb: vec![0; 300],
        };
        draw_pointer(&mut blank, -5.0, 3.0);
        assert!(blank.rgb.iter().all(|b| *b == 0));
        let jpeg = picture.jpeg(70).unwrap();
        assert!(crate::hub::looks_like_jpeg(&jpeg));
    }

    #[test]
    fn pacer_slows_and_recovers() {
        let mut pacer = Pacer::default();
        assert_eq!(pacer.wait_ms(0), 0);
        pacer.taken(1000);
        assert_eq!(pacer.wait_ms(1000), 66);
        assert_eq!(pacer.wait_ms(1066), 0);
        for _ in 0..4 {
            pacer.dropped();
        }
        assert_eq!(pacer.quality, Pacer::MIN_QUALITY);
        pacer.dropped();
        pacer.dropped();
        assert_eq!(pacer.fps, 11);
        for _ in 0..60 {
            pacer.sent();
        }
        assert_eq!((pacer.fps, pacer.quality), (15, Pacer::MIN_QUALITY));
        for _ in 0..30 {
            pacer.sent();
        }
        assert_eq!(pacer.quality, 40);
        pacer.too_big();
        assert_eq!(pacer.quality, Pacer::MIN_QUALITY);
    }

    /// A screen whose picture changes only when [step] does.
    struct Fake {
        step: Arc<AtomicU32>,
        grabs: Arc<AtomicU32>,
    }

    impl ScreenSource for Fake {
        fn displays(&mut self) -> Vec<Display> {
            vec![display(7, true, 0), display(8, false, 1920)]
        }

        fn grab(&mut self, _display: &Display, _max_long: u32) -> Option<Picture> {
            self.grabs.fetch_add(1, Ordering::SeqCst);
            let shade = (self.step.load(Ordering::SeqCst) * 40 % 256) as u8;
            Some(Picture {
                width: 64,
                height: 36,
                rgb: vec![shade; 64 * 36 * 3],
            })
        }
    }

    async fn next(
        reader: &mut crate::net::Reader,
        buffer: &mut Vec<u8>,
        wait: u64,
    ) -> Option<Envelope> {
        loop {
            match tokio::time::timeout(Duration::from_millis(wait), read_frame(reader, buffer))
                .await
            {
                Ok(Ok(Some(envelope))) => return Some(envelope),
                Ok(Ok(None)) => continue,
                _ => return None,
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sends_a_picture_only_when_it_changes() {
        let (near, far) = tokio::io::duplex(4 << 20);
        let (link, _) = Connection::new(Box::new(near), "phone".into(), true, None);
        let (mut reader, _keep) = tokio::io::split(Box::new(far) as Box<dyn crate::net::Stream>);
        let mut buffer = Vec::new();
        let step = Arc::new(AtomicU32::new(0));
        let grabs = Arc::new(AtomicU32::new(0));
        let ended = Arc::new(Mutex::new(None::<String>));
        let said = ended.clone();
        let source = Fake {
            step: step.clone(),
            grabs: grabs.clone(),
        };
        let sender = ScreenSender::start(
            Box::new(source),
            display(7, true, 0),
            link,
            tokio::runtime::Handle::current(),
            move |why| *said.lock().unwrap() = Some(why),
        );

        let started = next(&mut reader, &mut buffer, 2000).await.unwrap();
        assert_eq!(started.kind, msg::MACSCREEN_STARTED);
        assert_eq!(started.format.as_deref(), Some("jpeg"));
        assert_eq!(
            started.screen,
            Some(ScreenInfo {
                width: 64,
                height: 36
            })
        );
        assert_eq!(started.display_id, Some(7));
        assert_eq!(started.displays.as_ref().map(|d| d.len()), Some(2));
        let frame = next(&mut reader, &mut buffer, 2000).await.unwrap();
        assert_eq!(frame.kind, msg::MACSCREEN_FRAME);
        assert_eq!(frame.format.as_deref(), Some("jpeg"));
        assert!(crate::hub::looks_like_jpeg(&frame.payload().unwrap()));
        // A still screen: grabbed again, nothing sent.
        assert!(next(&mut reader, &mut buffer, 400).await.is_none());
        assert!(grabs.load(Ordering::SeqCst) >= 3);
        sender.resync();
        assert_eq!(
            next(&mut reader, &mut buffer, 2000).await.unwrap().kind,
            msg::MACSCREEN_FRAME
        );
        step.store(1, Ordering::SeqCst);
        assert_eq!(
            next(&mut reader, &mut buffer, 2000).await.unwrap().kind,
            msg::MACSCREEN_FRAME
        );
        // Another display: started again, with it.
        sender.show(display(8, false, 1920));
        let again = next(&mut reader, &mut buffer, 2000).await.unwrap();
        assert_eq!(
            (again.kind.as_str(), again.display_id),
            (msg::MACSCREEN_STARTED, Some(8))
        );
        assert_eq!(sender.display().x, 1920);
        let (sent, unchanged) = sender.counts();
        assert!(
            sent >= 3 && unchanged >= 1,
            "sent {sent} unchanged {unchanged}"
        );
        sender.stop();
        assert!(!sender.is_running());
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(ended.lock().unwrap().is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_capture_that_keeps_failing_ends() {
        struct Broken;
        impl ScreenSource for Broken {
            fn displays(&mut self) -> Vec<Display> {
                Vec::new()
            }
            fn grab(&mut self, _display: &Display, _max_long: u32) -> Option<Picture> {
                None
            }
        }
        let (near, _far) = tokio::io::duplex(1 << 16);
        let (link, _) = Connection::new(Box::new(near), "phone".into(), true, None);
        let (tell, heard) = std::sync::mpsc::channel();
        let sender = ScreenSender::start(
            Box::new(Broken),
            display(1, true, 0),
            link,
            tokio::runtime::Handle::current(),
            move |why| {
                let _ = tell.send(why);
            },
        );
        let why = tokio::task::spawn_blocking(move || heard.recv_timeout(Duration::from_secs(10)))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(why, CAPTURE_FAILED);
        assert!(!sender.is_running());
    }
}
