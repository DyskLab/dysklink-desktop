//! The recording of this PC's sound: WASAPI loopback on the default output on Windows (through cpal, which records
//! an output device in loopback), and `parec` or `pw-record` on Linux.

#[allow(unused_imports)]
use super::{missing, Converter, PcmSink, ProcessSource, SoundSource, NO_SOUND};

/// Why this PC's sound can't be recorded, or None. Cheap enough to call when the window gets focus.
pub fn refusal() -> Option<String> {
    #[cfg(windows)]
    {
        None
    }
    #[cfg(target_os = "linux")]
    {
        let on_path = crate::hints::on_path;
        (!on_path("parec") && !on_path("pw-record")).then(|| missing(&on_path))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Some("Hearing this computer from a phone works on Windows and Linux.".into())
    }
}

/// What records this PC's sound, or why there's nothing.
pub fn open() -> Result<Box<dyn SoundSource>, String> {
    if let Some(why) = refusal() {
        return Err(why);
    }
    #[cfg(windows)]
    {
        Ok(Box::new(wasapi::Loopback::default()))
    }
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(ProcessSource::linux(missing(
            &crate::hints::on_path,
        ))))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err(NO_SOUND.into())
    }
}

#[cfg(windows)]
mod wasapi {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SampleFormat, SizedSample};
    use std::sync::mpsc;
    use std::time::Duration;

    /// The stream lives on a thread of its own until [stop] drops the channel's sender.
    #[derive(Default)]
    pub struct Loopback {
        stop: Option<mpsc::Sender<()>>,
    }

    impl SoundSource for Loopback {
        fn start(&mut self, sink: PcmSink) -> Result<(), String> {
            let (ready, started) = mpsc::channel::<Result<(), String>>();
            let (stop, stopped) = mpsc::channel::<()>();
            std::thread::Builder::new()
                .name("dysk-sound-wasapi".into())
                .spawn(move || match open_stream(sink) {
                    Ok(stream) => {
                        let _ = ready.send(Ok(()));
                        // Until stop() drops the sender.
                        let _ = stopped.recv();
                        drop(stream);
                    }
                    Err(why) => {
                        let _ = ready.send(Err(why));
                    }
                })
                .map_err(|_| NO_SOUND.to_string())?;
            match started.recv_timeout(Duration::from_secs(10)) {
                Ok(Ok(())) => {
                    self.stop = Some(stop);
                    log::info!("SOUND_OUT recording with WASAPI loopback");
                    Ok(())
                }
                Ok(Err(why)) => Err(why),
                Err(_) => Err("Recording the PC's sound didn't start in time.".into()),
            }
        }

        fn stop(&mut self) {
            self.stop.take();
        }
    }

    fn open_stream(sink: PcmSink) -> Result<cpal::Stream, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("This PC has no sound output to record.")?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("The PC's sound output can't be recorded: {e}"))?;
        let config = supported.config();
        let converter = Converter::new(config.sample_rate, config.channels).ok_or(NO_SOUND)?;
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build::<f32>(&device, config, converter, sink),
            SampleFormat::F64 => build::<f64>(&device, config, converter, sink),
            SampleFormat::I16 => build::<i16>(&device, config, converter, sink),
            SampleFormat::I32 => build::<i32>(&device, config, converter, sink),
            SampleFormat::U16 => build::<u16>(&device, config, converter, sink),
            SampleFormat::U8 => build::<u8>(&device, config, converter, sink),
            other => {
                return Err(format!(
                "The PC's sound output uses {other:?} samples, which DyskLink can't record yet."
            ))
            }
        }?;
        stream
            .play()
            .map_err(|e| format!("The PC's sound couldn't be recorded: {e}"))?;
        Ok(stream)
    }

    fn build<T>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        mut converter: Converter,
        sink: PcmSink,
    ) -> Result<cpal::Stream, String>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let (mut floats, mut pcm) = (Vec::<f32>::new(), Vec::<u8>::new());
        let ended = sink.clone();
        device
            .build_input_stream::<T, _, _>(
                config,
                move |data: &[T], _| {
                    floats.clear();
                    floats.extend(data.iter().map(|s| s.to_sample::<f32>()));
                    pcm.clear();
                    converter.feed(&floats, &mut pcm);
                    sink.pcm(&pcm);
                },
                move |error| {
                    log::warn!("SOUND_OUT WASAPI: {error}");
                    ended.ended(&format!("Recording the PC's sound stopped: {error}"));
                },
                None,
            )
            .map_err(|e| format!("The PC's sound couldn't be recorded: {e}"))
    }
}
