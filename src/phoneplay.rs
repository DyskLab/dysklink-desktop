//! Plays a [Queue] of a phone's sound on this PC's speakers, on a thread of its own (the sound device lives there).

use dysklink::phonesound::Queue;
use std::num::NonZero;
use std::time::Duration;

/// Never ends: it plays what the queue has and silence otherwise, until the queue is stopped.
struct Feed(Queue);

impl Iterator for Feed {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        (!self.0.is_stopped()).then(|| self.0.pull())
    }
}

impl rodio::Source for Feed {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        NonZero::new(self.0.channels()).unwrap()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        NonZero::new(self.0.rate()).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Starts playing. Returns why it can't (no speaker), or None. The thread ends when [queue] is stopped.
pub fn play(queue: Queue) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("dysk-phone-sound".into()).spawn(move || {
        let mut sink = match rodio::DeviceSinkBuilder::open_default_sink() {
            Ok(sink) => sink,
            Err(error) => {
                let _ = tx.send(Some(format!("No speaker to play on: {error}")));
                return;
            }
        };
        sink.log_on_drop(false);
        sink.mixer().add(Feed(queue.clone()));
        let _ = tx.send(None);
        while !queue.is_stopped() {
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    if spawned.is_err() {
        return Some("Can't start the player".into());
    }
    rx.recv_timeout(Duration::from_secs(3)).unwrap_or(None)
}
