//! Wayland: an app can't read the screen by itself, so the picture comes from the desktop's Screen Cast portal
//! (org.freedesktop.portal.ScreenCast). The desktop asks the user once and DyskLink keeps its restore token, so later
//! starts usually don't ask. The portal gives a PipeWire stream; `gst-launch-1.0` reads it with `pipewiresrc` and
//! writes JPEG pictures, which are cut apart here. The cursor is part of the stream.

use super::{display_id, scale, Display, Picture, ScreenSource, Shot};

pub const ASKING: &str =
    "The PC is asking to share its screen. Allow it in the dialog on the PC, then ask again from the phone.";
pub const DENIED: &str =
    "Sharing this PC's screen wasn't allowed on the PC. Allow it there, then try again.";
pub const NO_PORTAL: &str =
    "This PC uses Wayland but offers no screen sharing portal (xdg-desktop-portal with a backend for this desktop), so its screen can't be captured.";
/// What the window says when GStreamer's PipeWire plugin is missing; the message to the phone starts the same way.
pub const NEEDS_SUFFIX: &str =
    "to show its screen. DyskLink on the PC shows the command to install it.";

/// Pictures a second, at most. A bigger number only costs the PC more.
const FPS: u32 = 12;
const QUALITY: u32 = 85;
/// What the pipe may hold without a picture ending: a bigger pile is dropped.
const MAX_PENDING: usize = 16 * 1024 * 1024;

/// `gst-launch-1.0` arguments that read the PipeWire stream `node` from the file descriptor 0 (the portal's
/// connection, given to the child as its stdin) and write JPEG pictures to stdout.
pub fn gst_args(node: u32) -> Vec<String> {
    gst_args_sized(node, None)
}

/// As [gst_args]; with a size, the reader asks for that many pixels, which is how a virtual monitor gets its size (the
/// compositor makes it from the reader's caps).
pub fn gst_args_sized(node: u32, size: Option<(i32, i32)>) -> Vec<String> {
    let caps = size
        .map(|(w, h)| format!(" ! video/x-raw,width={w},height={h}"))
        .unwrap_or_default();
    let line = format!(
        "-q pipewiresrc fd=0 path={node} do-timestamp=true{caps} ! videorate max-rate={FPS} ! videoconvert ! \
         jpegenc quality={QUALITY} ! fdsink fd=1 sync=false"
    );
    line.split(' ').map(str::to_string).collect()
}

/// Cuts a stream of JPEG pictures apart at their start (FF D8) and end (FF D9) markers. Inside the entropy-coded
/// data an FF is always followed by 00 or a restart marker, so FF D9 only ends a picture.
#[derive(Default)]
pub struct JpegSplitter {
    pending: Vec<u8>,
}

fn find(haystack: &[u8], needle: [u8; 2]) -> Option<usize> {
    haystack.windows(2).position(|w| w == needle)
}

impl JpegSplitter {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            let Some(start) = find(&self.pending, [0xFF, 0xD8]) else {
                // Nothing starts here; a lone FF at the end may be the first half of a marker.
                let keep = usize::from(self.pending.last() == Some(&0xFF));
                let cut = self.pending.len() - keep;
                self.pending.drain(..cut);
                break;
            };
            self.pending.drain(..start);
            let Some(end) = find(&self.pending[2..], [0xFF, 0xD9]) else {
                if self.pending.len() > MAX_PENDING {
                    self.pending.clear();
                }
                break;
            };
            let picture: Vec<u8> = self.pending.drain(..end + 4).collect();
            out.push(picture);
        }
        out
    }
}

/// The GStreamer packages that give `pipewiresrc` and `jpegenc`, as the install command for this system, or None
/// when no package manager is known.
pub fn install_command(on_path: &dyn Fn(&str) -> bool) -> Option<String> {
    let packages = if on_path("pacman") {
        "gstreamer gst-plugin-pipewire gst-plugins-good"
    } else if on_path("dnf") {
        "gstreamer1 pipewire-gstreamer gstreamer1-plugins-good"
    } else {
        "gstreamer1.0-tools gstreamer1.0-pipewire gstreamer1.0-plugins-good"
    };
    crate::hints::install_command(on_path, packages)
}

/// A decoded picture as BGRA, or None when it can't be read.
pub fn decode(jpeg: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(jpeg));
    let pixels = decoder.decode().ok()?;
    let info = decoder.info()?;
    let (w, h) = (info.width as u32, info.height as u32);
    let bgra: Vec<u8> = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => pixels
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0], 255])
            .collect(),
        jpeg_decoder::PixelFormat::L8 => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        _ => return None,
    };
    (bgra.len() == w as usize * h as usize * 4).then_some((w, h, bgra))
}

/// The newest picture the reader got, and how many there were.
#[derive(Default)]
struct Latest {
    jpeg: Option<Vec<u8>>,
    count: u64,
    /// The stream ended (the desktop closed it, or GStreamer quit).
    ended: bool,
}

/// What a source shows of one session: the size from the first picture, and the newest one.
pub struct PortalSource {
    latest: std::sync::Arc<std::sync::Mutex<Latest>>,
    size: Option<(i32, i32)>,
    seen: u64,
    /// Keeps the session (and so the stream and GStreamer) alive while this source is.
    _hold: Box<dyn std::any::Any + Send>,
    name: String,
}

impl ScreenSource for PortalSource {
    fn displays(&mut self) -> Vec<Display> {
        let (width, height) = self.size.unwrap_or((0, 0));
        vec![Display {
            id: display_id(&self.name),
            name: if width > 0 {
                format!("Display 1 ({width}×{height})")
            } else {
                "Display 1".into()
            },
            main: true,
            x: 0,
            y: 0,
            width,
            height,
        }]
    }

    fn grab(&mut self, _display: &Display, max_long: u32) -> Option<Picture> {
        let jpeg = {
            let latest = self.latest.lock().unwrap();
            if latest.ended && latest.jpeg.is_none() {
                return None;
            }
            if latest.count == self.seen {
                // Nothing new: the screen didn't change, so the picture before is still right.
                return None;
            }
            self.seen = latest.count;
            latest.jpeg.clone()?
        };
        let (w, h, bgra) = decode(&jpeg)?;
        self.size = Some((w as i32, h as i32));
        scale(
            &Shot {
                width: w,
                height: h,
                stride: w as usize * 4,
                bgra: &bgra,
            },
            max_long,
        )
    }
}

#[cfg(target_os = "linux")]
pub use linux::{open, open_virtual, refusal, virtual_refusal};

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
    use ashpd::desktop::{PersistMode, ResponseError, Session};
    use std::io::Read;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    use std::time::{Duration, Instant};

    fn on_path(name: &str) -> bool {
        std::env::var_os("PATH")
            .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
    }

    /// Why GStreamer can't read the portal's stream here, or None. `gst-inspect-1.0` says whether the plugin is there.
    fn gstreamer_missing() -> Option<String> {
        let what = if !on_path("gst-launch-1.0") {
            "GStreamer (gst-launch-1.0)"
        } else if !Command::new("gst-inspect-1.0")
            .args(["--exists", "pipewiresrc"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            "GStreamer's PipeWire plugin (pipewiresrc)"
        } else if !Command::new("gst-inspect-1.0")
            .args(["--exists", "jpegenc"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            "GStreamer's JPEG encoder (gst-plugins-good)"
        } else {
            return None;
        };
        Some(format!(
            "This PC uses Wayland and needs {what} {NEEDS_SUFFIX}"
        ))
    }

    /// Why this PC's screen can't be shown on Wayland, or None (the portal itself is asked when a phone wants it).
    pub fn refusal() -> Option<String> {
        gstreamer_missing()
    }

    struct Session_ {
        child: Mutex<Option<Child>>,
        latest: Arc<Mutex<Latest>>,
        runtime: Mutex<Option<tokio::runtime::Runtime>>,
        close: Mutex<Option<Session<'static, Screencast<'static>>>>,
    }

    impl Drop for Session_ {
        fn drop(&mut self) {
            if let Some(mut child) = self.child.lock().unwrap().take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let runtime = self.runtime.lock().unwrap().take();
            if let (Some(runtime), Some(session)) = (runtime, self.close.lock().unwrap().take()) {
                let _ = runtime.block_on(session.close());
                runtime.shutdown_background();
            }
        }
    }

    enum State {
        Idle,
        Asking,
        Ready(Weak<Session_>),
        Denied(String),
    }

    fn state() -> &'static Mutex<State> {
        static STATE: OnceLock<Mutex<State>> = OnceLock::new();
        STATE.get_or_init(|| Mutex::new(State::Idle))
    }

    fn token_file() -> PathBuf {
        crate::platform::data_dir().join("portal-screen.token")
    }

    /// The portal's session, its stream's node, and the connection to PipeWire.
    async fn portal_stream(
        token: Option<String>,
        virtual_monitor: bool,
    ) -> ashpd::Result<(
        Session<'static, Screencast<'static>>,
        u32,
        std::os::fd::OwnedFd,
        Option<String>,
    )> {
        let proxy = Screencast::new().await?;
        let session = proxy.create_session().await?;
        proxy
            .select_sources(
                &session,
                CursorMode::Embedded,
                if virtual_monitor { SourceType::Virtual.into() } else { SourceType::Monitor.into() },
                false,
                token.as_deref(),
                if virtual_monitor { PersistMode::DoNot } else { PersistMode::ExplicitlyRevoked },
            )
            .await?
            .response()?;
        let streams = proxy.start(&session, None).await?.response()?;
        let token = streams.restore_token().map(str::to_string);
        let Some(stream) = streams.streams().first() else {
            let _ = session.close().await;
            return Err(ashpd::Error::Response(ResponseError::Cancelled));
        };
        let node = stream.pipe_wire_node_id();
        let fd = proxy.open_pipe_wire_remote(&session).await?;
        Ok((session, node, fd, token))
    }

    fn start_session(virtual_size: Option<(i32, i32)>) -> Result<Arc<Session_>, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("dysk-screencast")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        // A virtual monitor is made new each time, so there's no token to keep.
        let token = std::fs::read_to_string(token_file())
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && virtual_size.is_none());
        let had_token = token.is_some();
        let result = runtime.block_on(portal_stream(token, virtual_size.is_some()));
        let (session, node, fd, token) = match result {
            Ok(all) => all,
            Err(ashpd::Error::Response(ResponseError::Cancelled)) => {
                return Err(DENIED.into());
            }
            Err(error) => {
                log::warn!("SCREEN_OUT_PORTAL_FAILED {error}");
                if had_token {
                    // A token the desktop doesn't take anymore is dropped, so the next try asks plainly.
                    let _ = std::fs::remove_file(token_file());
                }
                return Err(if matches!(error, ashpd::Error::PortalNotFound(_)) {
                    NO_PORTAL.into()
                } else {
                    format!("The desktop's screen sharing failed: {error}")
                });
            }
        };
        if let Some(token) = token.filter(|_| virtual_size.is_none()) {
            if let Err(error) = std::fs::write(token_file(), token) {
                log::warn!("Can't keep the screen sharing token: {error}");
            }
        }
        let mut child = Command::new("gst-launch-1.0")
            .args(gst_args_sized(node, virtual_size))
            .stdin(Stdio::from(fd))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("GStreamer couldn't start: {e}"))?;
        let mut out = child.stdout.take().ok_or("GStreamer gave no output")?;
        let latest = Arc::new(Mutex::new(Latest::default()));
        let reader = latest.clone();
        std::thread::Builder::new()
            .name("dysk-screencast-read".into())
            .spawn(move || {
                let mut splitter = JpegSplitter::default();
                let mut buf = vec![0u8; 256 * 1024];
                loop {
                    match out.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            // Only the newest picture of what came in is kept.
                            if let Some(jpeg) = splitter.push(&buf[..n]).pop() {
                                let mut latest = reader.lock().unwrap();
                                latest.jpeg = Some(jpeg);
                                latest.count += 1;
                            }
                        }
                    }
                }
                reader.lock().unwrap().ended = true;
            })
            .map_err(|e| e.to_string())?;
        Ok(Arc::new(Session_ {
            child: Mutex::new(Some(child)),
            latest,
            runtime: Mutex::new(Some(runtime)),
            close: Mutex::new(Some(session)),
        }))
    }

    fn source(session: Arc<Session_>) -> Box<dyn ScreenSource> {
        Box::new(PortalSource {
            latest: session.latest.clone(),
            size: None,
            seen: 0,
            name: "wayland-monitor".into(),
            _hold: Box::new(session),
        })
    }

    /// What captures the screen on Wayland. The first time (or after the last viewing ended) the portal is asked on a
    /// thread of its own, and this says so and returns; a start with a saved token is waited for a few seconds,
    /// since it usually doesn't need an answer.
    pub fn open() -> Result<Box<dyn ScreenSource>, String> {
        if let Some(why) = gstreamer_missing() {
            return Err(why);
        }
        // A session that was allowed after the call that asked gave up.
        if let Some(session) = PENDING.lock().unwrap().take() {
            return Ok(source(session));
        }
        {
            let mut state = state().lock().unwrap();
            match &*state {
                State::Ready(weak) => {
                    if let Some(session) = weak.upgrade() {
                        return Ok(source(session));
                    }
                    *state = State::Idle;
                }
                State::Asking => return Err(ASKING.into()),
                State::Denied(why) => {
                    let why = why.clone();
                    *state = State::Idle;
                    return Err(why);
                }
                State::Idle => {}
            }
            *state = State::Asking;
        }
        std::thread::Builder::new()
            .name("dysk-screencast-ask".into())
            .spawn(|| {
                let result = start_session(None);
                let mut state = state().lock().unwrap();
                *state = match result {
                    Ok(session) => {
                        let weak = Arc::downgrade(&session);
                        *PENDING.lock().unwrap() = Some(session);
                        State::Ready(weak)
                    }
                    Err(why) => State::Denied(why),
                };
            })
            .map_err(|e| e.to_string())?;
        // With a token the answer is quick; without one the user is looking at a dialog.
        let until = Instant::now() + Duration::from_secs(if token_file().exists() { 4 } else { 0 });
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(session) = PENDING.lock().unwrap().take() {
                return Ok(source(session));
            }
            let mut state = state().lock().unwrap();
            if let State::Denied(why) = &*state {
                let why = why.clone();
                *state = State::Idle;
                return Err(why);
            }
        }
        Err(ASKING.into())
    }

    /// Why a virtual monitor can't be added on Wayland, or None: GStreamer's pieces, and a portal that offers virtual
    /// sources (GNOME 46+, KDE Plasma 6.1+; the portal's `AvailableSourceTypes` has bit 4).
    pub fn virtual_refusal() -> Option<String> {
        if let Some(why) = gstreamer_missing() {
            return Some(why);
        }
        let types = std::thread::spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
            runtime.block_on(async { Screencast::new().await.ok()?.available_source_types().await.ok() })
        })
        .join()
        .ok()
        .flatten();
        match types {
            Some(types) if types.contains(SourceType::Virtual) => None,
            _ => Some("This desktop's screen sharing portal can't add a virtual monitor (it needs GNOME 46 or KDE Plasma 6.1).".into()),
        }
    }

    /// A virtual monitor of [width]x[height] and what shows it. The desktop may ask first; this waits a few seconds
    /// and, if the answer takes longer, says so, and the next call with the same size takes the monitor once made.
    pub fn open_virtual(width: i32, height: i32) -> Result<Box<dyn ScreenSource>, String> {
        if let Some(why) = gstreamer_missing() {
            return Err(why);
        }
        {
            let mut pending = PENDING_VIRTUAL.lock().unwrap();
            if let Some((w, h, session)) = pending.take() {
                if (w, h) == (width, height) {
                    return Ok(virtual_source(session, width, height));
                }
            }
        }
        std::thread::Builder::new()
            .name("dysk-screencast-virtual".into())
            .spawn(move || {
                if let Ok(session) = start_session(Some((width, height))) {
                    *PENDING_VIRTUAL.lock().unwrap() = Some((width, height, session));
                } else {
                    *VIRTUAL_FAILED.lock().unwrap() = true;
                }
            })
            .map_err(|e| e.to_string())?;
        let until = Instant::now() + Duration::from_secs(8);
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
            if let Some((w, h, session)) = PENDING_VIRTUAL.lock().unwrap().take() {
                return Ok(virtual_source(session, w, h));
            }
            if std::mem::take(&mut *VIRTUAL_FAILED.lock().unwrap()) {
                return Err(DENIED.into());
            }
        }
        Err(ASKING.into())
    }

    fn virtual_source(session: Arc<Session_>, width: i32, height: i32) -> Box<dyn ScreenSource> {
        Box::new(PortalSource {
            latest: session.latest.clone(),
            size: Some((width, height)),
            seen: 0,
            name: format!("wayland-virtual-{width}x{height}"),
            _hold: Box::new(session),
        })
    }

    static PENDING_VIRTUAL: Mutex<Option<(i32, i32, Arc<Session_>)>> = Mutex::new(None);
    static VIRTUAL_FAILED: Mutex<bool> = Mutex::new(false);

    /// A session made while nobody was waiting; the next [open] takes it, so it isn't dropped (and closed) unused.
    static PENDING: Mutex<Option<Arc<Session_>>> = Mutex::new(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(seed: u8) -> Vec<u8> {
        let mut out = Vec::new();
        let rgb: Vec<u8> = (0..16 * 16 * 3)
            .map(|i| (i as u8).wrapping_add(seed))
            .collect();
        jpeg_encoder::Encoder::new(&mut out, 90)
            .encode(&rgb, 16, 16, jpeg_encoder::ColorType::Rgb)
            .unwrap();
        out
    }

    #[test]
    fn pictures_are_cut_apart_however_they_arrive() {
        let (a, b) = (jpeg(1), jpeg(90));
        let stream: Vec<u8> = [&a[..], &b[..]].concat();
        // All at once.
        let mut s = JpegSplitter::default();
        assert_eq!(s.push(&stream), vec![a.clone(), b.clone()]);
        // A byte at a time, which also splits the two-byte markers.
        let mut s = JpegSplitter::default();
        let mut got = Vec::new();
        for byte in &stream {
            got.extend(s.push(std::slice::from_ref(byte)));
        }
        assert_eq!(got, vec![a.clone(), b.clone()]);
        // Junk before the first picture is skipped.
        let mut s = JpegSplitter::default();
        let mut noisy = vec![1, 2, 3, 0xFF];
        noisy.extend_from_slice(&a);
        assert_eq!(s.push(&noisy), vec![a]);
    }

    #[test]
    fn a_picture_that_never_ends_doesnt_grow_forever() {
        let mut s = JpegSplitter::default();
        let mut start = vec![0xFF, 0xD8];
        start.extend(std::iter::repeat_n(7u8, 1024 * 1024));
        for _ in 0..20 {
            s.push(&start);
        }
        assert!(s.pending.len() <= MAX_PENDING + start.len());
    }

    #[test]
    fn decoded_pictures_are_bgra() {
        let (w, h, bgra) = decode(&jpeg(0)).unwrap();
        assert_eq!((w, h, bgra.len()), (16, 16, 16 * 16 * 4));
        assert!(bgra.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        assert!(decode(b"not a picture").is_none());
    }

    #[test]
    fn a_virtual_monitor_asks_for_its_size_in_the_caps() {
        let args = gst_args_sized(7, Some((448, 998)));
        let at = args.iter().position(|a| a == "video/x-raw,width=448,height=998").unwrap();
        assert_eq!(args[at - 1], "!");
        assert!(args[..at].contains(&"path=7".to_string()));
        assert_eq!(gst_args_sized(7, None), gst_args(7));
    }

    #[test]
    fn the_stream_is_read_from_stdin_and_written_as_jpeg() {
        let args = gst_args(42);
        assert!(args.contains(&"fd=0".to_string()) && args.contains(&"path=42".to_string()));
        assert!(
            args.contains(&"jpegenc".to_string()) || args.iter().any(|a| a.starts_with("jpegenc"))
        );
        assert_eq!(args[0], "-q");
    }

    #[test]
    fn the_install_command_fits_the_system() {
        let apt = |n: &str| n == "apt";
        let dnf = |n: &str| n == "dnf";
        let pacman = |n: &str| n == "pacman";
        assert!(install_command(&apt)
            .unwrap()
            .contains("gstreamer1.0-pipewire"));
        assert!(install_command(&dnf)
            .unwrap()
            .contains("pipewire-gstreamer"));
        assert!(install_command(&pacman)
            .unwrap()
            .contains("gst-plugin-pipewire"));
    }

    #[test]
    fn a_source_shows_the_size_of_what_it_got() {
        let latest = std::sync::Arc::new(std::sync::Mutex::new(Latest::default()));
        let mut source = PortalSource {
            latest: latest.clone(),
            size: None,
            seen: 0,
            _hold: Box::new(()),
            name: "x".into(),
        };
        let display = source.displays().remove(0);
        assert!(source.grab(&display, 1600).is_none());
        {
            let mut l = latest.lock().unwrap();
            l.jpeg = Some(jpeg(3));
            l.count = 1;
        }
        let picture = source.grab(&display, 1600).unwrap();
        assert_eq!((picture.width, picture.height), (16, 16));
        assert_eq!(source.displays()[0].width, 16);
        // The same picture isn't taken twice.
        assert!(source.grab(&display, 1600).is_none());
    }
}
