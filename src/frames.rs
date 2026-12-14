//! Frames on the wire: `[UInt32 BE length][UTF-8 JSON]`, and toward a `bin1` peer binary frames
//! `[UInt32 BE: 0x80000000 | length][UInt16 BE header length][JSON header][raw payload]`, at most 1 MiB each.
//!
//! The writer keeps two queues, as `FrameWriter.kt` does: live messages (pairing, clipboard, ping, everything small)
//! always go before file data, and file data waits in a small window, so a big upload never puts more than a few
//! chunks between a message and the network.

use crate::proto::{self, msg, Envelope, MAX_FRAME_BYTES};
use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;

pub const BINARY_FLAG: u32 = 0x8000_0000;
/// The messages that go binary to a `bin1` peer. Everything else stays JSON.
pub const BINARY_TYPES: [&str; 6] = [
    msg::SCREEN_FRAME,
    msg::CAMERA_FRAME,
    msg::MACSCREEN_FRAME,
    msg::AUDIO_FRAME,
    msg::TALK_FRAME,
    msg::FILE_CHUNK,
];
/// Everything of a file transfer, in one queue so its order holds. `file.result` is a reply and goes live.
pub const BULK_TYPES: [&str; 4] = [
    msg::FILE_OFFER,
    msg::FILE_CHUNK,
    msg::FILE_DONE,
    msg::FILE_CANCEL,
];

const BULK_WINDOW_BYTES: usize = 256 * 1024;
const MAX_BULK_BYTES: usize = 4 * 1024 * 1024;
const MAX_LIVE_MESSAGES: usize = 4096;
const MAX_LIVE_BYTES: usize = 4 * 1024 * 1024;
const MAX_LIVE_STREAK_BYTES: usize = 1024 * 1024;
const CLOSE_GRACE: Duration = Duration::from_secs(1);

/// `[UInt16 BE length][JSON]` of the message without its payload, or None when the header is too long.
pub fn binary_header(envelope: &Envelope) -> Option<Vec<u8>> {
    let mut bare = envelope.clone();
    bare.raw = None;
    bare.video = None;
    bare.audio = None;
    if let Some(file) = bare.file.as_mut() {
        file.data = None;
    }
    let json = serde_json::to_vec(&bare).ok()?;
    if json.is_empty() || json.len() > 0xFFFF {
        return None;
    }
    let mut out = Vec::with_capacity(json.len() + 2);
    out.extend_from_slice(&(json.len() as u16).to_be_bytes());
    out.extend(json);
    Some(out)
}

/// The whole binary frame, length word included, as it goes on the wire.
pub fn encode_binary(envelope: &Envelope) -> Option<Vec<u8>> {
    let header = binary_header(envelope)?;
    let raw = envelope.raw.as_deref().unwrap_or_default();
    let length = header.len() + raw.len();
    if length > MAX_FRAME_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(4 + length);
    out.extend_from_slice(&(BINARY_FLAG | length as u32).to_be_bytes());
    out.extend(header);
    out.extend_from_slice(raw);
    Some(out)
}

/// Reads one frame. `Ok(None)` for a JSON message that doesn't parse, which is only dropped; an error for a frame that
/// breaks the framing (bad length, a binary header that doesn't fit or isn't JSON), which ends the connection.
pub async fn read_frame<R: AsyncRead + Unpin>(
    input: &mut R,
    buffer: &mut Vec<u8>,
) -> io::Result<Option<Envelope>> {
    let word = input.read_u32().await?;
    if word & BINARY_FLAG != 0 {
        let length = (word & !BINARY_FLAG) as usize;
        if !(3..=MAX_FRAME_BYTES).contains(&length) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid binary frame size: {length}"),
            ));
        }
        let header_length = input.read_u16().await? as usize;
        if header_length == 0 || header_length > length - 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid binary header length",
            ));
        }
        buffer.resize(header_length, 0);
        input.read_exact(buffer).await?;
        let mut payload = vec![0u8; length - 2 - header_length];
        input.read_exact(&mut payload).await?;
        let mut envelope = proto::decode_json(buffer)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid binary header"))?;
        envelope.raw = Some(payload);
        return Ok(Some(envelope));
    }
    let length = word as usize;
    if length == 0 || length > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Invalid frame size: {length}"),
        ));
    }
    buffer.resize(length, 0);
    input.read_exact(buffer).await?;
    Ok(proto::decode_json(buffer))
}

/// One frame body ready to write: `bytes` after the length word. `binary` sets the flag on the length word.
struct Item {
    bytes: Vec<u8>,
    binary: bool,
}

#[derive(Default)]
struct Queues {
    live: VecDeque<Item>,
    bulk: VecDeque<Item>,
    live_bytes: usize,
    bulk_bytes: usize,
    live_streak: usize,
    closing: bool,
    closed: bool,
}

/// The sending side of one connection. Cheap to clone; the writing happens on its own task.
#[derive(Clone)]
pub struct Writer {
    shared: Arc<Shared>,
}

struct Shared {
    queues: Mutex<Queues>,
    /// Wakes the writing task.
    work: Notify,
    /// Wakes senders waiting for room.
    room: Notify,
    local_binary: AtomicBool,
    peer_binary: AtomicBool,
}

impl Writer {
    /// Starts the writing task on [output]. It ends, and shuts the stream down, once [close] was called and the live
    /// messages queued before it are written, or when writing fails.
    pub fn spawn<W: AsyncWrite + Unpin + Send + 'static>(output: W) -> Writer {
        let shared = Arc::new(Shared {
            queues: Mutex::new(Queues::default()),
            work: Notify::new(),
            room: Notify::new(),
            local_binary: AtomicBool::new(false),
            peer_binary: AtomicBool::new(false),
        });
        let task = shared.clone();
        tokio::spawn(async move { run(task, output).await });
        Writer { shared }
    }

    /// Messages with a payload go out as binary frames: both hellos listed `bin1`.
    pub fn binary(&self) -> bool {
        self.shared.local_binary.load(Ordering::Relaxed)
            && self.shared.peer_binary.load(Ordering::Relaxed)
    }

    pub fn set_peer_binary(&self, on: bool) {
        self.shared.peer_binary.store(on, Ordering::Relaxed);
    }

    pub fn is_closing(&self) -> bool {
        self.shared.queues.lock().unwrap().closing
    }

    fn item(&self, envelope: &Envelope) -> Option<Item> {
        if envelope.raw.is_some() && self.binary() && BINARY_TYPES.contains(&envelope.kind.as_str())
        {
            let header = binary_header(envelope)?;
            let raw = envelope.raw.as_deref().unwrap_or_default();
            if header.len() + raw.len() > MAX_FRAME_BYTES {
                log::warn!(
                    "FRAME_TOO_BIG {} {} bytes, not sent",
                    envelope.kind,
                    raw.len()
                );
                return None;
            }
            let mut bytes = header;
            bytes.extend_from_slice(raw);
            return Some(Item {
                bytes,
                binary: true,
            });
        }
        Some(Item {
            bytes: proto::encode_json(envelope)?,
            binary: false,
        })
    }

    fn note_hello(&self, envelope: &Envelope) {
        if envelope.kind == msg::HELLO {
            let lists = envelope
                .hello
                .as_ref()
                .is_some_and(|h| h.lists(proto::CAP_BINARY));
            self.shared.local_binary.store(lists, Ordering::Relaxed);
        }
    }

    /// Queues without waiting. False when the connection is closing, the queue is full, or the message is too big.
    pub fn post(&self, envelope: &Envelope) -> bool {
        self.note_hello(envelope);
        let Some(item) = self.item(envelope) else {
            return false;
        };
        let bulk = BULK_TYPES.contains(&envelope.kind.as_str());
        let mut q = self.shared.queues.lock().unwrap();
        if q.closing {
            return false;
        }
        let size = item.bytes.len();
        if bulk {
            if !q.bulk.is_empty() && q.bulk_bytes + size > MAX_BULK_BYTES {
                return false;
            }
            q.bulk_bytes += size;
            q.bulk.push_back(item);
        } else {
            if q.live.len() >= MAX_LIVE_MESSAGES
                || (!q.live.is_empty() && q.live_bytes + size > MAX_LIVE_BYTES)
            {
                log::warn!("SEND_QUEUE_FULL {}", envelope.kind);
                return false;
            }
            q.live_bytes += size;
            q.live.push_back(item);
        }
        drop(q);
        self.shared.work.notify_one();
        true
    }

    /// Waits for room: a file message until the file window has some, a live message until the live queue does.
    pub async fn send(&self, envelope: &Envelope) -> bool {
        self.note_hello(envelope);
        let Some(item) = self.item(envelope) else {
            return false;
        };
        let bulk = BULK_TYPES.contains(&envelope.kind.as_str());
        let size = item.bytes.len();
        let mut item = Some(item);
        loop {
            let room = self.shared.room.notified();
            tokio::pin!(room);
            room.as_mut().enable();
            {
                let mut q = self.shared.queues.lock().unwrap();
                if q.closing {
                    return false;
                }
                let fits = if bulk {
                    q.bulk.is_empty() || q.bulk_bytes + size <= BULK_WINDOW_BYTES
                } else {
                    q.live.len() < MAX_LIVE_MESSAGES
                        && (q.live.is_empty() || q.live_bytes + size <= MAX_LIVE_BYTES)
                };
                if fits {
                    let item = item.take().unwrap();
                    if bulk {
                        q.bulk_bytes += size;
                        q.bulk.push_back(item);
                    } else {
                        q.live_bytes += size;
                        q.live.push_back(item);
                    }
                    drop(q);
                    self.shared.work.notify_one();
                    return true;
                }
            }
            room.await;
        }
    }

    /// Stops taking messages. Live messages already queued, such as a `pair.reject` before hanging up, still go out;
    /// queued file data is dropped. A peer that stopped reading gets a second, then the stream is shut anyway.
    pub fn close(&self) {
        {
            let mut q = self.shared.queues.lock().unwrap();
            if q.closing {
                return;
            }
            q.closing = true;
            q.bulk.clear();
            q.bulk_bytes = 0;
        }
        self.shared.work.notify_one();
        self.shared.room.notify_waiters();
    }

    /// Waits until no live message is queued: the last one is being written. False when the connection is closing.
    /// Pictures use it to keep only one waiting behind the one on the wire.
    pub async fn live_drained(&self) -> bool {
        loop {
            let room = self.shared.room.notified();
            tokio::pin!(room);
            room.as_mut().enable();
            {
                let q = self.shared.queues.lock().unwrap();
                if q.closing {
                    return false;
                }
                if q.live.is_empty() {
                    return true;
                }
            }
            room.await;
        }
    }

    /// Resolves once the writing task ended and the stream is shut.
    pub async fn closed(&self) {
        loop {
            let room = self.shared.room.notified();
            tokio::pin!(room);
            room.as_mut().enable();
            if self.shared.queues.lock().unwrap().closed {
                return;
            }
            room.await;
        }
    }
}

enum Next {
    Write(Item, bool),
    Wait,
    Finish,
}

fn take(shared: &Shared) -> Next {
    let mut q = shared.queues.lock().unwrap();
    let file_turn = !q.bulk.is_empty() && !q.closing && q.live_streak >= MAX_LIVE_STREAK_BYTES;
    if !file_turn {
        if let Some(item) = q.live.pop_front() {
            q.live_bytes -= item.bytes.len();
            q.live_streak += item.bytes.len();
            let more = !q.live.is_empty() || (!q.closing && !q.bulk.is_empty());
            return Next::Write(item, more);
        }
    }
    if q.closing {
        return Next::Finish;
    }
    if let Some(item) = q.bulk.pop_front() {
        q.bulk_bytes -= item.bytes.len();
        q.live_streak = 0;
        let more = !q.live.is_empty() || !q.bulk.is_empty();
        return Next::Write(item, more);
    }
    Next::Wait
}

async fn run<W: AsyncWrite + Unpin>(shared: Arc<Shared>, mut output: W) {
    let result: io::Result<()> = async {
        loop {
            let work = shared.work.notified();
            tokio::pin!(work);
            work.as_mut().enable();
            match take(&shared) {
                Next::Write(item, more) => {
                    // A written frame frees room for senders.
                    shared.room.notify_waiters();
                    let closing = shared.queues.lock().unwrap().closing;
                    let write = async {
                        let word = if item.binary {
                            BINARY_FLAG | item.bytes.len() as u32
                        } else {
                            item.bytes.len() as u32
                        };
                        output.write_all(&word.to_be_bytes()).await?;
                        output.write_all(&item.bytes).await?;
                        if !more {
                            output.flush().await?;
                        }
                        Ok::<_, io::Error>(())
                    };
                    if closing {
                        tokio::time::timeout(CLOSE_GRACE, write)
                            .await
                            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
                    } else {
                        write.await?;
                    }
                }
                Next::Finish => break,
                Next::Wait => work.await,
            }
        }
        let _ = tokio::time::timeout(CLOSE_GRACE, async {
            output.flush().await?;
            output.shutdown().await
        })
        .await;
        Ok(())
    }
    .await;
    if let Err(error) = result {
        log::debug!("Writer ended: {error}");
    }
    {
        let mut q = shared.queues.lock().unwrap();
        q.closing = true;
        q.closed = true;
        q.live.clear();
        q.bulk.clear();
    }
    shared.room.notify_waiters();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{FileMessage, Hello};

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    /// The fixed vectors in PROTOCOL.md, which the Mac and Kotlin tests check too.
    #[test]
    fn binary_frames_match_the_mac() {
        let mut chunk = Envelope::new(msg::FILE_CHUNK);
        chunk.file = Some(FileMessage::id("abc"));
        chunk.raw = Some(vec![0, 1, 2, 0xff]);
        let expected = [
            unhex("8000002f0029"),
            br#"{"type":"file.chunk","file":{"id":"abc"}}"#.to_vec(),
            unhex("000102ff"),
        ]
        .concat();
        assert_eq!(encode_binary(&chunk).unwrap(), expected);
        let mut audio = Envelope::new(msg::AUDIO_FRAME);
        audio.raw = Some(vec![1, 0, 0xff, 0xff]);
        let expected = [
            unhex("8000001c0016"),
            br#"{"type":"audio.frame"}"#.to_vec(),
            unhex("0100ffff"),
        ]
        .concat();
        assert_eq!(encode_binary(&audio).unwrap(), expected);
    }

    fn hello(caps: Option<Vec<String>>) -> Envelope {
        let mut e = Envelope::new(msg::HELLO);
        e.hello = Some(Hello {
            name: "x".into(),
            platform: "linux".into(),
            model: "m".into(),
            protocol_version: 3,
            paired: false,
            app_version: None,
            caps,
        });
        e
    }

    #[tokio::test]
    async fn binary_only_when_both_hellos_list_it() {
        let (client, mut server) = tokio::io::duplex(1 << 20);
        let writer = Writer::spawn(client);
        let mut chunk = Envelope::new(msg::FILE_CHUNK);
        chunk.file = Some(FileMessage::id("abc"));
        chunk.raw = Some(vec![9; 10]);
        assert!(writer.send(&hello(Some(vec!["bin1".into()]))).await);
        assert!(writer.send(&chunk).await);
        writer.set_peer_binary(true);
        assert!(writer.send(&chunk).await);
        let mut buffer = Vec::new();
        let mut frames = Vec::new();
        for _ in 0..3 {
            frames.push(read_frame(&mut server, &mut buffer).await.unwrap().unwrap());
        }
        assert_eq!(
            frames[1].file.as_ref().unwrap().data.as_deref(),
            Some("CQkJCQkJCQkJCQ==")
        );
        assert_eq!(frames[2].raw.as_deref(), Some(&[9u8; 10][..]));
        assert_eq!(frames[1].payload(), frames[2].payload());
    }

    #[tokio::test]
    async fn live_messages_go_before_queued_file_data() {
        let (client, mut server) = tokio::io::duplex(1 << 22);
        let writer = Writer::spawn(client);
        let mut offer = Envelope::new(msg::FILE_OFFER);
        offer.file = Some(FileMessage::id("f"));
        // Posted together, before the writer runs: the ping overtakes the file messages.
        assert!(writer.post(&offer));
        assert!(writer.post(&offer));
        assert!(writer.post(&Envelope::new(msg::PING)));
        let mut buffer = Vec::new();
        let mut kinds = Vec::new();
        for _ in 0..3 {
            kinds.push(
                read_frame(&mut server, &mut buffer)
                    .await
                    .unwrap()
                    .unwrap()
                    .kind,
            );
        }
        assert_eq!(kinds, [msg::PING, msg::FILE_OFFER, msg::FILE_OFFER]);
    }

    #[tokio::test]
    async fn malformed_frames_end_the_connection() {
        for bytes in [
            unhex("80000002"),                                  // binary, too short
            unhex("8000000a0000"),                              // header length 0
            unhex("800000050009"),                              // header longer than the frame
            unhex("00200000"),                                  // over 1 MiB
            unhex("00000000"),                                  // empty
            [unhex("8000000400027b7d")].concat()[..6].to_vec(), // cut short
        ] {
            let mut input = std::io::Cursor::new(bytes);
            assert!(read_frame(&mut input, &mut Vec::new()).await.is_err());
        }
        // A JSON frame that doesn't parse is only dropped.
        let mut input = std::io::Cursor::new([unhex("00000003"), b"abc".to_vec()].concat());
        assert!(read_frame(&mut input, &mut Vec::new())
            .await
            .unwrap()
            .is_none());
    }
}
