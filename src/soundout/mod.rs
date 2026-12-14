//! This PC's own sound on a phone (`pc-sound-out`), as a Mac sends it (see "Sound sharing" in the protocol):
//! `audio.started`, then 40 ms chunks of 48 kHz stereo 16-bit PCM as `audio.frame`. What plays here is recorded by a
//! [SoundSource]: WASAPI loopback on Windows ([os]), `parec` or `pw-record` on Linux ([ProcessSource]).

#[cfg(feature = "gui")]
pub mod os;

use crate::net::Connection;
use crate::proto::{b64_encode, msg, Envelope};
use std::collections::VecDeque;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;
/// 40 ms of 48 kHz stereo 16-bit sound.
pub const CHUNK_BYTES: usize = 7_680;
/// As the Mac's six chunks in flight: about a quarter of a second. The oldest goes when the network is behind.
pub const MAX_QUEUED: usize = 6;
const MAX_SEND_FAILURES: u32 = 5;

pub const TURNED_OFF: &str = "Turn on \"Let phones hear this PC\" in DyskLink on the PC first.";
pub const ANOTHER_PHONE: &str = "Another phone is hearing this PC now.";
pub const NO_SOUND: &str = "This PC can't record its sound.";
const CONNECTION_LOST: &str = "The connection was lost";
const NOT_CONNECTED: &str = "The phone isn't connected";

/// What the phone is told on Linux when neither `parec` nor `pw-record` is there, with the command that installs one.
pub fn missing(on_path: &dyn Fn(&str) -> bool) -> String {
    let package = if on_path("pacman") {
        "libpulse"
    } else {
        "pulseaudio-utils"
    };
    match crate::hints::install_command(on_path, package) {
        Some(command) => format!("This PC needs parec or pw-record to send its sound. Install it on the PC: {command}"),
        None => "This PC needs parec or pw-record to send its sound. Install pulseaudio-utils or pipewire on the PC.".into(),
    }
}

/// True when no sample of [pcm] (16-bit little-endian) is above ±[threshold]: digital silence.
pub fn is_silent(pcm: &[u8], threshold: i16) -> bool {
    pcm.as_chunks::<2>()
        .0
        .iter()
        .all(|s| i16::from_le_bytes(*s).unsigned_abs() <= threshold as u16)
}

/// Toward a `bin1` phone: after 200 ms of digital silence (5 chunks) went out, silent chunks are held back until one
/// that isn't. The phone plays silence by itself when its queue runs dry.
#[derive(Default, Debug)]
pub struct SilenceGate {
    silent_run: u32,
    pub held: u64,
}

impl SilenceGate {
    pub const HOLD_CHUNKS: u32 = 5;
    pub const THRESHOLD: i16 = 8;

    pub fn should_send(&mut self, pcm: &[u8]) -> bool {
        if !is_silent(pcm, Self::THRESHOLD) {
            self.silent_run = 0;
            return true;
        }
        self.silent_run += 1;
        if self.silent_run <= Self::HOLD_CHUNKS {
            return true;
        }
        self.held += 1;
        false
    }
}

/// Turns whatever the system records in into the protocol's sound: 48 kHz, stereo, 16-bit little-endian. Mono is
/// doubled, more channels keep the first two (front left and right), and other rates are resampled linearly, carried
/// over from one buffer to the next.
#[derive(Debug)]
pub struct Converter {
    channels: usize,
    step: f64,
    /// Where the next output frame falls, in input frames from the last frame of the previous buffer.
    position: f64,
    last: (f32, f32),
}

impl Converter {
    pub fn new(rate: u32, channels: u16) -> Option<Converter> {
        (rate > 0 && channels > 0).then(|| Converter {
            channels: channels as usize,
            step: rate as f64 / RATE as f64,
            position: 1.0,
            last: (0.0, 0.0),
        })
    }

    /// [samples] holds interleaved frames of floats from -1 to 1; the PCM for them is added to [out].
    pub fn feed(&mut self, samples: &[f32], out: &mut Vec<u8>) {
        let channels = self.channels;
        let frames = samples.len() / channels;
        if frames == 0 {
            return;
        }
        let last = self.last;
        let left = |i: isize| {
            if i < 0 {
                last.0
            } else {
                samples[i as usize * channels]
            }
        };
        let right = |i: isize| {
            if i < 0 {
                last.1
            } else {
                samples[i as usize * channels + usize::from(channels > 1)]
            }
        };
        let end = frames as isize - 1;
        // Input frame -1 is the last one of the previous buffer, so frames between buffers are joined smoothly.
        let mut t = self.position - 1.0;
        out.reserve(((frames as f64 / self.step) as usize + 2) * 4);
        while t <= end as f64 + 1e-9 {
            let index = t.floor() as isize;
            let fraction = (t - index as f64) as f32;
            let (l, r) = if index + 1 > end || fraction < 1e-6 {
                let i = index.min(end);
                (left(i), right(i))
            } else {
                (
                    left(index) + (left(index + 1) - left(index)) * fraction,
                    right(index) + (right(index + 1) - right(index)) * fraction,
                )
            };
            out.extend_from_slice(&sample(l).to_le_bytes());
            out.extend_from_slice(&sample(r).to_le_bytes());
            t += self.step;
        }
        self.position = t - end as f64;
        self.last = (left(end), right(end));
    }
}

fn sample(value: f32) -> i16 {
    (value.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

type OnEnded = Box<dyn FnOnce(String) + Send>;

struct Shared {
    running: AtomicBool,
    pending: Mutex<Vec<u8>>,
    queue: Mutex<VecDeque<Vec<u8>>>,
    ready: Condvar,
    sent: AtomicU64,
    dropped: AtomicU64,
    held: AtomicU64,
    on_ended: Mutex<Option<OnEnded>>,
    source: Mutex<Option<Box<dyn SoundSource>>>,
}

impl Shared {
    /// Stops recording and sending; true when it was running.
    fn halt(&self) -> bool {
        if !self.running.swap(false, Ordering::SeqCst) {
            return false;
        }
        if let Some(mut source) = self.source.lock().unwrap().take() {
            source.stop();
        }
        self.queue.lock().unwrap().clear();
        self.ready.notify_all();
        true
    }

    fn end(&self, why: &str) {
        if self.halt() {
            if let Some(on_ended) = self.on_ended.lock().unwrap().take() {
                on_ended(why.to_string());
            }
        }
    }
}

/// Where a [SoundSource] puts what it records. Cheap to clone, and usable from any thread.
#[derive(Clone)]
pub struct PcmSink {
    shared: Arc<Shared>,
}

impl PcmSink {
    /// Recorded sound, 48 kHz stereo 16-bit little-endian, in pieces of any size.
    pub fn pcm(&self, mut bytes: &[u8]) {
        if !self.is_running() {
            return;
        }
        let mut pending = self.shared.pending.lock().unwrap();
        while !bytes.is_empty() {
            let count = (CHUNK_BYTES - pending.len()).min(bytes.len());
            pending.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
            if pending.len() == CHUNK_BYTES {
                let chunk = std::mem::replace(&mut *pending, Vec::with_capacity(CHUNK_BYTES));
                let mut queue = self.shared.queue.lock().unwrap();
                while queue.len() >= MAX_QUEUED {
                    queue.pop_front();
                    self.shared.dropped.fetch_add(1, Ordering::Relaxed);
                }
                queue.push_back(chunk);
                self.shared.ready.notify_one();
            }
        }
    }

    /// The recording ended by itself, with why. Must not wait for the source's own threads.
    pub fn ended(&self, why: &str) {
        self.shared.end(why);
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst)
    }
}

/// What records this PC's sound.
pub trait SoundSource: Send {
    /// Starts recording into [sink], or says why it can't. Recording runs on threads of its own.
    fn start(&mut self, sink: PcmSink) -> Result<(), String>;
    /// Stops recording. Called at most once, possibly from a thread the source made, so it must not wait for them.
    fn stop(&mut self);
}

/// Sends this PC's sound to one phone. [on_ended] runs once, on another thread, when it ends by itself (the
/// recording stopped, the connection was lost), with why; not after [stop].
pub struct SoundSender {
    shared: Arc<Shared>,
}

impl SoundSender {
    /// Starts recording, then sending on a thread of its own. Blocks while the recording starts (a tool or WASAPI
    /// can take a moment), so it's called off the network's tasks. Err with why it couldn't record.
    pub fn start(
        mut source: Box<dyn SoundSource>,
        link: Arc<Connection>,
        runtime: tokio::runtime::Handle,
        on_ended: impl FnOnce(String) + Send + 'static,
    ) -> Result<Arc<SoundSender>, String> {
        let shared = Arc::new(Shared {
            running: AtomicBool::new(true),
            pending: Mutex::new(Vec::with_capacity(CHUNK_BYTES)),
            queue: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            sent: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            held: AtomicU64::new(0),
            on_ended: Mutex::new(Some(Box::new(on_ended))),
            source: Mutex::new(None),
        });
        if let Err(why) = source.start(PcmSink {
            shared: shared.clone(),
        }) {
            shared.on_ended.lock().unwrap().take();
            shared.running.store(false, Ordering::SeqCst);
            source.stop();
            return Err(why);
        }
        *shared.source.lock().unwrap() = Some(source);
        // Ended while it started: the source is stopped here, since halt() didn't find it.
        if !shared.running.load(Ordering::SeqCst) {
            if let Some(mut source) = shared.source.lock().unwrap().take() {
                source.stop();
            }
        }
        let pump = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("dysk-sound-out".into())
            .spawn(move || run(&pump, &link, &runtime));
        if let Err(error) = spawned {
            log::warn!("SOUND_OUT no thread: {error}");
            shared.on_ended.lock().unwrap().take();
            shared.halt();
            return Err(NO_SOUND.into());
        }
        Ok(Arc::new(SoundSender { shared }))
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst)
    }

    /// Stops recording and sending, without [on_ended].
    pub fn stop(&self) {
        self.shared.on_ended.lock().unwrap().take();
        self.shared.halt();
    }

    /// Chunks that went out, dropped because the network was behind, and silent ones held back.
    pub fn counts(&self) -> (u64, u64, u64) {
        let s = &self.shared;
        (
            s.sent.load(Ordering::Relaxed),
            s.dropped.load(Ordering::Relaxed),
            s.held.load(Ordering::Relaxed),
        )
    }
}

fn run(shared: &Shared, link: &Connection, runtime: &tokio::runtime::Handle) {
    let mut started = Envelope::new(msg::AUDIO_STARTED);
    started.audio_rate = Some(RATE as i32);
    started.audio_channels = Some(CHANNELS as i32);
    if !runtime.block_on(link.send(&started)) {
        return shared.end(NOT_CONNECTED);
    }
    let mut gate = SilenceGate::default();
    let mut failures = 0;
    loop {
        let chunk = {
            let mut queue = shared.queue.lock().unwrap();
            loop {
                if !shared.running.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(chunk) = queue.pop_front() {
                    break chunk;
                }
                queue = shared
                    .ready
                    .wait_timeout(queue, Duration::from_millis(200))
                    .unwrap()
                    .0;
            }
        };
        let binary = link.writer.binary();
        if binary && !gate.should_send(&chunk) {
            shared.held.store(gate.held, Ordering::Relaxed);
            continue;
        }
        let mut frame = Envelope::new(msg::AUDIO_FRAME);
        if binary {
            frame.raw = Some(chunk);
        } else {
            frame.audio = Some(b64_encode(&chunk));
        }
        // Waits until it's on the wire, so the queue above is where chunks wait and the oldest can be dropped.
        if runtime.block_on(async { link.send(&frame).await && link.writer.live_drained().await }) {
            shared.sent.fetch_add(1, Ordering::Relaxed);
            failures = 0;
        } else {
            failures += 1;
            if failures >= MAX_SEND_FAILURES {
                return shared.end(CONNECTION_LOST);
            }
        }
    }
}

/// Records by running a tool that writes raw 48 kHz stereo s16le to its output, the first of [commands] that keeps
/// running. The tool is killed with the recording.
pub struct ProcessSource {
    commands: Vec<Vec<String>>,
    /// What the phone is told when none of the tools could start.
    missing: String,
    child: Option<Arc<Mutex<Child>>>,
}

impl ProcessSource {
    pub fn new(commands: Vec<Vec<String>>, missing: impl Into<String>) -> ProcessSource {
        ProcessSource {
            commands,
            missing: missing.into(),
            child: None,
        }
    }

    /// Linux: the default output's monitor through PulseAudio (or PipeWire's pipewire-pulse), else PipeWire itself.
    pub fn linux(missing: impl Into<String>) -> ProcessSource {
        let line = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        ProcessSource::new(
            vec![
                line(&[
                    "parec",
                    "--device=@DEFAULT_MONITOR@",
                    "--format=s16le",
                    "--rate=48000",
                    "--channels=2",
                    "--latency-msec=40",
                    "--raw",
                ]),
                line(&[
                    "pw-record",
                    "-P",
                    "{ stream.capture.sink=true }",
                    "--format=s16",
                    "--rate=48000",
                    "--channels=2",
                    "--raw",
                    "-",
                ]),
            ],
            missing,
        )
    }
}

/// How long a tool gets to fail at once (no such device) before it counts as recording.
const SETTLE: Duration = Duration::from_millis(300);

impl SoundSource for ProcessSource {
    fn start(&mut self, sink: PcmSink) -> Result<(), String> {
        let mut last = self.missing.clone();
        for command in &self.commands {
            let Some((program, args)) = command.split_first() else {
                continue;
            };
            let spawned = Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();
            let Ok(mut child) = spawned else { continue };
            let since = Instant::now();
            let mut exited = false;
            while since.elapsed() < SETTLE {
                if !matches!(child.try_wait(), Ok(None)) {
                    exited = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if exited {
                let mut said = String::new();
                if let Some(mut err) = child.stderr.take() {
                    let _ = err.read_to_string(&mut said);
                }
                let why = said
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .map(|l| format!(": {}", l.chars().take(160).collect::<String>()));
                last = format!(
                    "{program} couldn't record the PC's sound{}",
                    why.unwrap_or_else(|| ".".into())
                );
                let _ = child.wait();
                continue;
            }
            let (Some(mut out), err) = (child.stdout.take(), child.stderr.take()) else {
                let _ = child.kill();
                let _ = child.wait();
                continue;
            };
            // Its messages aren't needed, but must be read so it never waits on a full pipe.
            if let Some(mut err) = err {
                let _ = std::thread::Builder::new()
                    .name("dysk-sound-err".into())
                    .spawn(move || std::io::copy(&mut err, &mut std::io::sink()));
            }
            let name = program.clone();
            let reader = sink.clone();
            let _ = std::thread::Builder::new()
                .name("dysk-sound-in".into())
                .spawn(move || {
                    let mut buffer = vec![0u8; CHUNK_BYTES];
                    loop {
                        match out.read(&mut buffer) {
                            Ok(0) | Err(_) => break,
                            Ok(count) => reader.pcm(&buffer[..count]),
                        }
                        if !reader.is_running() {
                            return;
                        }
                    }
                    if reader.is_running() {
                        reader.ended(&format!("Recording the PC's sound stopped ({name} ended)."));
                    }
                });
            log::info!("SOUND_OUT recording with {program}");
            self.child = Some(Arc::new(Mutex::new(child)));
            return Ok(());
        }
        Err(last)
    }

    fn stop(&mut self) {
        if let Some(child) = self.child.take() {
            let mut child = child.lock().unwrap();
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::read_frame;

    #[test]
    fn silence_is_held_back_after_200_ms() {
        let quiet = [8i16, -8, 0, 3]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect::<Vec<u8>>();
        let loud = [9i16, 0]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect::<Vec<u8>>();
        assert!(is_silent(&quiet, 8));
        assert!(!is_silent(&loud, 8));
        assert!(!is_silent(&(-9i16).to_le_bytes(), 8));
        let mut gate = SilenceGate::default();
        assert!((0..5).all(|_| gate.should_send(&quiet)));
        assert!(!gate.should_send(&quiet));
        assert!(!gate.should_send(&quiet));
        assert!(gate.should_send(&loud));
        assert!(gate.should_send(&quiet));
        assert_eq!(gate.held, 2);
    }

    fn samples(pcm: &[u8]) -> Vec<i16> {
        pcm.as_chunks::<2>()
            .0
            .iter()
            .map(|s| i16::from_le_bytes(*s))
            .collect()
    }

    #[test]
    fn converts_to_48k_stereo() {
        let mut out = Vec::new();
        // 48 kHz stereo: as it is.
        let mut same = Converter::new(48_000, 2).unwrap();
        same.feed(&[0.5, -0.5, 1.5, -2.0], &mut out);
        assert_eq!(samples(&out), vec![16384, -16384, 32767, -32767]);
        // Mono is doubled.
        out.clear();
        Converter::new(48_000, 1)
            .unwrap()
            .feed(&[0.25, 0.0], &mut out);
        assert_eq!(samples(&out), vec![8192, 8192, 0, 0]);
        // 6 channels: the first two.
        out.clear();
        Converter::new(48_000, 6)
            .unwrap()
            .feed(&[0.1, 0.2, 0.9, 0.9, 0.9, 0.9], &mut out);
        assert_eq!(samples(&out), vec![3277, 6553]);
        // 24 kHz to 48 kHz: twice the frames, joined across buffers.
        out.clear();
        let mut up = Converter::new(24_000, 1).unwrap();
        up.feed(&[0.0, 0.5], &mut out);
        up.feed(&[1.0], &mut out);
        let left: Vec<i16> = samples(&out).iter().step_by(2).copied().collect();
        assert_eq!(left, vec![0, 8192, 16384, 24575, 32767]);
        // 44.1 kHz: a second in is a second out, give or take a frame.
        out.clear();
        let mut cd = Converter::new(44_100, 2).unwrap();
        for _ in 0..10 {
            cd.feed(&vec![0.1; 4_410 * 2], &mut out);
        }
        let frames = out.len() / 4;
        assert!((47_999..=48_001).contains(&frames), "{frames}");
        assert!(Converter::new(0, 2).is_none());
    }

    /// Plays [loud] loud chunks, then [quiet] silent ones, one every 10 ms, and stops.
    struct Fake {
        loud: usize,
        quiet: usize,
        stopped: Arc<AtomicBool>,
    }

    impl SoundSource for Fake {
        fn start(&mut self, sink: PcmSink) -> Result<(), String> {
            let (loud, quiet) = (self.loud, self.quiet);
            std::thread::spawn(move || {
                let tone: Vec<u8> = (0..CHUNK_BYTES / 2)
                    .flat_map(|i| (((i % 40) as i16 - 20) * 500).to_le_bytes())
                    .collect();
                for i in 0..loud + quiet {
                    // In two pieces, so the chunker has to join them.
                    let chunk = if i < loud {
                        tone.clone()
                    } else {
                        vec![0u8; CHUNK_BYTES]
                    };
                    sink.pcm(&chunk[..1000]);
                    sink.pcm(&chunk[1000..]);
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            Ok(())
        }

        fn stop(&mut self) {
            self.stopped.store(true, Ordering::SeqCst);
        }
    }

    struct Refusing;

    impl SoundSource for Refusing {
        fn start(&mut self, _sink: PcmSink) -> Result<(), String> {
            Err("no device".into())
        }
        fn stop(&mut self) {}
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
    async fn sends_chunks_and_holds_back_silence_to_a_bin1_phone() {
        let (near, far) = tokio::io::duplex(4 << 20);
        let (link, _) = Connection::new(Box::new(near), "phone".into(), true, None);
        let (mut reader, _keep) = tokio::io::split(Box::new(far) as Box<dyn crate::net::Stream>);
        let mut buffer = Vec::new();
        // Both sides list bin1: this side by sending its hello, the phone's as if it had said so.
        let mut hello = Envelope::new(msg::HELLO);
        hello.hello = Some(crate::proto::Hello {
            name: "PC".into(),
            platform: "linux".into(),
            model: "x".into(),
            protocol_version: crate::proto::VERSION,
            paired: true,
            app_version: None,
            caps: Some(vec![crate::proto::CAP_BINARY.into()]),
        });
        link.post(&hello);
        link.writer.set_peer_binary(true);
        assert_eq!(
            next(&mut reader, &mut buffer, 2000).await.unwrap().kind,
            msg::HELLO
        );

        let stopped = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(Mutex::new(None::<String>));
        let said = ended.clone();
        let source = Fake {
            loud: 3,
            quiet: 12,
            stopped: stopped.clone(),
        };
        let sender = SoundSender::start(
            Box::new(source),
            link.clone(),
            tokio::runtime::Handle::current(),
            move |why| *said.lock().unwrap() = Some(why),
        )
        .unwrap();
        let started = next(&mut reader, &mut buffer, 2000).await.unwrap();
        assert_eq!(
            (
                started.kind.as_str(),
                started.audio_rate,
                started.audio_channels
            ),
            (msg::AUDIO_STARTED, Some(48_000), Some(2))
        );
        let mut frames = Vec::new();
        while let Some(frame) = next(&mut reader, &mut buffer, 500).await {
            frames.push(frame);
        }
        assert!(frames.iter().all(|f| f.kind == msg::AUDIO_FRAME
            && f.raw.as_ref().is_some_and(|r| r.len() == CHUNK_BYTES)));
        // 3 loud, then 5 silent ones; the other 7 are held back.
        assert_eq!(frames.len(), 8);
        assert!(!is_silent(frames[0].raw.as_ref().unwrap(), 8));
        let (sent, dropped, held) = sender.counts();
        assert_eq!((sent, dropped, held), (8, 0, 7));
        sender.stop();
        assert!(stopped.load(Ordering::SeqCst));
        assert!(!sender.is_running());
        assert!(ended.lock().unwrap().is_none());

        let refused = SoundSender::start(
            Box::new(Refusing),
            link,
            tokio::runtime::Handle::current(),
            |_| {},
        );
        assert_eq!(refused.err().as_deref(), Some("no device"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn base64_to_an_older_phone_and_a_tool_that_ends() {
        let (near, far) = tokio::io::duplex(4 << 20);
        let (link, _) = Connection::new(Box::new(near), "phone".into(), true, None);
        let (mut reader, _keep) = tokio::io::split(Box::new(far) as Box<dyn crate::net::Stream>);
        let mut buffer = Vec::new();
        // The first tool doesn't exist and the second ends at once; the third writes two chunks of silence and ends a second later.
        let line = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        let source = ProcessSource::new(
            vec![
                line(&["dysklink-no-such-tool"]),
                line(&["sh", "-c", "echo no device >&2; exit 3"]),
                line(&["sh", "-c", "sleep 0.5; head -c 15360 /dev/zero; sleep 1"]),
            ],
            "missing",
        );
        let (tell, heard) = std::sync::mpsc::channel();
        let _sender = SoundSender::start(
            Box::new(source),
            link,
            tokio::runtime::Handle::current(),
            move |why| {
                let _ = tell.send(why);
            },
        )
        .unwrap();
        assert_eq!(
            next(&mut reader, &mut buffer, 2000).await.unwrap().kind,
            msg::AUDIO_STARTED
        );
        for _ in 0..2 {
            let frame = next(&mut reader, &mut buffer, 3000).await.unwrap();
            assert_eq!(frame.kind, msg::AUDIO_FRAME);
            assert!(frame.raw.is_none());
            assert_eq!(frame.payload().map(|p| p.len()), Some(CHUNK_BYTES));
        }
        let why = tokio::task::spawn_blocking(move || heard.recv_timeout(Duration::from_secs(5)))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(why, "Recording the PC's sound stopped (sh ended).");

        let busy = ProcessSource::new(
            vec![line(&["sh", "-c", "echo device busy >&2; exit 1"])],
            "missing",
        );
        let (near, _far) = tokio::io::duplex(1 << 16);
        let (link, _) = Connection::new(Box::new(near), "phone".into(), true, None);
        let refused = SoundSender::start(
            Box::new(busy),
            link,
            tokio::runtime::Handle::current(),
            |_| {},
        );
        assert_eq!(
            refused.err().as_deref(),
            Some("sh couldn't record the PC's sound: device busy")
        );
        let mut nothing = ProcessSource::new(Vec::new(), "missing");
        assert_eq!(
            nothing
                .start(PcmSink {
                    shared: Arc::new(test_shared())
                })
                .err()
                .as_deref(),
            Some("missing")
        );
    }

    fn test_shared() -> Shared {
        Shared {
            running: AtomicBool::new(true),
            pending: Mutex::new(Vec::new()),
            queue: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            sent: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            held: AtomicU64::new(0),
            on_ended: Mutex::new(None),
            source: Mutex::new(None),
        }
    }

    #[test]
    fn the_oldest_chunk_goes_when_the_queue_is_full() {
        let sink = PcmSink {
            shared: Arc::new(test_shared()),
        };
        for i in 0..8u8 {
            sink.pcm(&vec![i; CHUNK_BYTES]);
        }
        sink.pcm(&[1, 2, 3]);
        let queue = sink.shared.queue.lock().unwrap();
        assert_eq!(queue.len(), MAX_QUEUED);
        assert_eq!(queue.front().unwrap()[0], 2);
        assert_eq!(sink.shared.dropped.load(Ordering::Relaxed), 2);
        assert_eq!(sink.shared.pending.lock().unwrap().len(), 3);
    }
}
