//! A beeping sound while a phone looks for this PC, as in 1.x: 880 Hz, then 660 Hz, again and again. It stops by
//! itself after 30 seconds. Without a speaker it stays "ringing" for the same time, so the banner still shows.

use std::num::NonZero;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RATE: u32 = 44_100;
pub const RING_FOR: Duration = Duration::from_secs(30);

fn tone(hz: f32, seconds: f32, out: &mut Vec<f32>) {
    let count = (RATE as f32 * seconds) as usize;
    for i in 0..count {
        let fade = 1f32.min(i as f32 / 400.0).min((count - i) as f32 / 400.0);
        out.push((2.0 * std::f32::consts::PI * hz * i as f32 / RATE as f32).sin() * 0.5 * fade);
    }
}

fn silence(seconds: f32, out: &mut Vec<f32>) {
    out.extend(std::iter::repeat_n(0.0, (RATE as f32 * seconds) as usize));
}

/// One round: beep, pause, lower beep, longer pause.
pub fn pattern() -> Vec<f32> {
    let mut out = Vec::new();
    tone(880.0, 0.25, &mut out);
    silence(0.25, &mut out);
    tone(660.0, 0.25, &mut out);
    silence(0.5, &mut out);
    out
}

#[derive(Default)]
pub struct Ringer {
    playing: Mutex<Option<Arc<AtomicBool>>>,
}

impl Ringer {
    /// Starts ringing unless it already is. [stopped] runs when it ends by itself, not after [stop].
    pub fn start(self: &Arc<Self>, stopped: impl FnOnce() + Send + 'static) {
        let mut playing = self.playing.lock().unwrap();
        if playing.is_some() {
            return;
        }
        let flag = Arc::new(AtomicBool::new(true));
        *playing = Some(flag.clone());
        let me = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("dysklink-ring".into())
            .spawn(move || {
                let until = Instant::now() + RING_FOR;
                // The sound device lives on this thread only; dropping it stops the sound.
                let sink = match rodio::DeviceSinkBuilder::open_default_sink() {
                    Ok(mut sink) => {
                        sink.log_on_drop(false);
                        use rodio::Source;
                        let beep = rodio::buffer::SamplesBuffer::new(
                            NonZero::new(1).unwrap(),
                            NonZero::new(RATE).unwrap(),
                            pattern(),
                        );
                        sink.mixer().add(beep.repeat_infinite());
                        Some(sink)
                    }
                    Err(error) => {
                        log::info!("No sound for ringing: {error}");
                        None
                    }
                };
                while flag.load(Ordering::Relaxed) && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(100));
                }
                drop(sink);
                let by_itself = flag.swap(false, Ordering::Relaxed);
                if let Some(me) = me.upgrade() {
                    let mut playing = me.playing.lock().unwrap();
                    if playing.as_ref().is_some_and(|f| Arc::ptr_eq(f, &flag)) {
                        *playing = None;
                    }
                }
                if by_itself {
                    stopped();
                }
            })
            .expect("ring thread");
    }

    pub fn stop(&self) {
        if let Some(flag) = self.playing.lock().unwrap().take() {
            flag.store(false, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_round_is_a_second_and_a_quarter() {
        assert_eq!(pattern().len(), (RATE as f32 * 1.25) as usize);
        assert!(pattern().iter().all(|s| s.abs() <= 0.5));
    }

    /// Plays for a moment on the speaker: `cargo test -- --ignored rings_and_stops`.
    #[test]
    #[ignore]
    fn rings_and_stops() {
        let ringer = Arc::new(Ringer::default());
        let ended = Arc::new(AtomicBool::new(false));
        let e = ended.clone();
        ringer.start(move || e.store(true, Ordering::Relaxed));
        std::thread::sleep(Duration::from_millis(1500));
        assert!(ringer.playing.lock().unwrap().is_some());
        ringer.stop();
        std::thread::sleep(Duration::from_millis(400));
        assert!(ringer.playing.lock().unwrap().is_none());
        assert!(
            !ended.load(Ordering::Relaxed),
            "stopped by hand, so not reported as ending by itself"
        );
    }
}
