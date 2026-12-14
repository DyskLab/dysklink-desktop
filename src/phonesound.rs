//! A phone's sound arriving on this PC (`audio.started`, `audio.frame`): 16-bit little-endian PCM in 40 ms chunks.
//! The queue keeps a short cushion before it plays, drops chunks when it falls behind, and plays silence when it runs
//! dry (a phone sends nothing during silence), as the Mac's player does. Playing it is in `phoneplay.rs`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Chunks waited for before playing starts, after the queue ran dry, and the most kept.
pub const START_CHUNKS: usize = 3;
pub const REFILL_CHUNKS: usize = 2;
pub const MAX_CHUNKS: usize = 15;

struct State {
    samples: VecDeque<f32>,
    playing: bool,
    muted: bool,
    /// Samples in 40 ms, all channels.
    chunk: usize,
    stopped: bool,
}

/// What the player takes sound from. Cloned between the thread receiving and the one playing.
#[derive(Clone)]
pub struct Queue {
    channels: u16,
    rate: u32,
    state: Arc<Mutex<State>>,
}

impl Queue {
    /// [rate] and [channels] as `audio.started` gave them, kept to what the player can do (1 or 2 channels).
    pub fn new(rate: i32, channels: i32) -> Queue {
        let rate = rate.clamp(8000, 192_000) as u32;
        let channels = channels.clamp(1, 2) as u16;
        let chunk = (rate as usize * channels as usize) / 25;
        Queue {
            channels,
            rate,
            state: Arc::new(Mutex::new(State {
                samples: VecDeque::new(),
                playing: false,
                muted: false,
                chunk,
                stopped: false,
            })),
        }
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// One chunk of PCM. Dropped when the queue is already too far behind.
    pub fn push(&self, pcm: &[u8]) {
        let mut state = self.state.lock().unwrap();
        if state.stopped || state.samples.len() >= state.chunk * MAX_CHUNKS {
            return;
        }
        state
            .samples
            .extend(pcm.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0));
    }

    /// The next sample for the speaker: silence until enough has queued, and again after the queue ran dry.
    pub fn pull(&self) -> f32 {
        let mut state = self.state.lock().unwrap();
        if !state.playing {
            let need = state.chunk * START_CHUNKS;
            if state.samples.len() < need {
                return 0.0;
            }
            state.playing = true;
        }
        match state.samples.pop_front() {
            Some(sample) if state.muted => {
                let _ = sample;
                0.0
            }
            Some(sample) => sample,
            None => {
                // Ran dry: let a little build up again, so the sound that comes back doesn't stutter.
                state.playing = false;
                state.chunk = state.chunk.max(1);
                0.0
            }
        }
    }

    pub fn set_muted(&self, muted: bool) {
        self.state.lock().unwrap().muted = muted;
    }

    pub fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        state.stopped = true;
        state.samples.clear();
    }

    pub fn is_stopped(&self) -> bool {
        self.state.lock().unwrap().stopped
    }

    #[cfg(test)]
    fn queued(&self) -> usize {
        self.state.lock().unwrap().samples.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(value: i16, queue: &Queue) -> Vec<u8> {
        let samples = queue.rate as usize * queue.channels as usize / 25;
        std::iter::repeat_n(value.to_le_bytes(), samples).flatten().collect()
    }

    #[test]
    fn it_waits_for_a_cushion_before_playing() {
        let q = Queue::new(48000, 2);
        q.push(&chunk(16384, &q));
        q.push(&chunk(16384, &q));
        assert_eq!(q.pull(), 0.0);
        q.push(&chunk(16384, &q));
        assert_eq!(q.pull(), 0.5);
    }

    #[test]
    fn it_drops_chunks_when_far_behind() {
        let q = Queue::new(48000, 2);
        for _ in 0..40 {
            q.push(&chunk(1, &q));
        }
        assert_eq!(q.queued(), 3840 * MAX_CHUNKS);
    }

    #[test]
    fn it_refills_after_running_dry() {
        let q = Queue::new(48000, 2);
        for _ in 0..START_CHUNKS {
            q.push(&chunk(16384, &q));
        }
        for _ in 0..3840 * START_CHUNKS {
            assert_eq!(q.pull(), 0.5);
        }
        assert_eq!(q.pull(), 0.0);
        q.push(&chunk(16384, &q));
        assert_eq!(q.pull(), 0.0);
        for _ in 0..START_CHUNKS - 1 {
            q.push(&chunk(16384, &q));
        }
        assert_eq!(q.pull(), 0.5);
    }

    #[test]
    fn muting_plays_silence_and_stopping_clears() {
        let q = Queue::new(48000, 1);
        for _ in 0..START_CHUNKS {
            q.push(&chunk(16384, &q));
        }
        q.set_muted(true);
        assert_eq!(q.pull(), 0.0);
        q.stop();
        assert!(q.is_stopped());
        q.push(&chunk(1, &q));
        assert_eq!(q.queued(), 0);
    }

    #[test]
    fn odd_formats_are_kept_playable() {
        let q = Queue::new(1, 6);
        assert_eq!((q.rate(), q.channels()), (8000, 2));
    }
}
