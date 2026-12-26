//! Plays a dictation's start and stop sounds (`utter_core::dictation::sounds`) on the computer's
//! default output, with cpal on both OSes. A thread of its own opens the output for each sound and
//! closes it after, so a dictation never waits for it and no output is held open in between.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig};
use utter_core::dictation::sounds::{LENGTH, Sound};

/// How long the output stays open after a sound's length, for what the device still has to play
/// (Bluetooth headphones are the slowest).
const DEVICE_DELAY: Duration = Duration::from_millis(350);

/// Plays sounds, one after another.
#[derive(Debug, Clone)]
pub struct Sounds(Sender<Sound>);

impl Sounds {
    /// Starts the thread that plays.
    pub fn start() -> Self {
        let (sounds, asked) = channel();
        let spawned = std::thread::Builder::new()
            .name("utter-sounds".into())
            .spawn(move || run(&asked));
        if let Err(error) = spawned {
            tracing::warn!(%error, "the sounds' thread did not start");
        }
        Self(sounds)
    }

    /// Plays `sound` and returns at once. A sound that cannot be played is only logged.
    pub fn play(&self, sound: Sound) {
        if self.0.send(sound).is_err() {
            tracing::debug!(?sound, "nothing plays the sounds");
        }
    }
}

/// Plays each sound asked for until every [`Sounds`] is gone. One asked for during another takes
/// its place.
fn run(asked: &Receiver<Sound>) {
    let mut next = asked.recv().ok();
    while let Some(sound) = next {
        let started = Instant::now();
        let playing = open(sound);
        match &playing {
            Ok(_) => tracing::debug!(
                ?sound,
                open_ms = started.elapsed().as_millis() as u64,
                "sound played"
            ),
            Err(error) => tracing::warn!(?sound, %error, "a sound could not be played"),
        }
        next = match asked.recv_timeout(Duration::from_secs_f64(LENGTH) + DEVICE_DELAY) {
            Ok(sound) => Some(sound),
            Err(RecvTimeoutError::Timeout) => {
                drop(playing);
                asked.recv().ok()
            }
            Err(RecvTimeoutError::Disconnected) => None,
        };
    }
}

/// Opens the default output at its own format and starts `sound` on it. It plays until the stream
/// is dropped, silent once the sound is over.
fn open(sound: Sound) -> Result<cpal::Stream, cpal::Error> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| {
            cpal::Error::with_message(ErrorKind::DeviceNotAvailable, "there is no sound output")
        })?;
    let supported = device.default_output_config()?;
    let config = supported.config();
    let samples = sound.samples(config.sample_rate);
    let stream = match supported.sample_format() {
        SampleFormat::I16 => build::<i16>(&device, config, samples),
        SampleFormat::I24 => build::<cpal::I24>(&device, config, samples),
        SampleFormat::I32 => build::<i32>(&device, config, samples),
        SampleFormat::F32 => build::<f32>(&device, config, samples),
        other => Err(cpal::Error::with_message(
            ErrorKind::UnsupportedConfig,
            format!("the output takes {other}, which Utter does not play"),
        )),
    }?;
    stream.play()?;
    Ok(stream)
}

/// Builds the output stream that plays `samples` once, the same on every channel.
fn build<T>(
    device: &cpal::Device,
    config: StreamConfig,
    samples: Vec<f32>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let mut played = 0;
    device.build_output_stream::<T, _, _>(
        config,
        // Real-time: copy only (audio.md, "Real-time thread rules"). cpal hands over silence, so
        // what is past the sound's end stays silent.
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            for (frame, sample) in out.chunks_mut(channels).zip(&samples[played..]) {
                frame.fill(T::from_sample_(*sample));
                played += 1;
            }
        },
        // A sound cut off by a lost output is over; the next one opens the output there is.
        |_: cpal::Error| {},
        None,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Plays both sounds aloud; needs a sound output.
    #[test]
    #[ignore = "plays on the real sound output"]
    fn the_default_output_plays_both_sounds() {
        for sound in [Sound::Start, Sound::Stop] {
            let started = Instant::now();
            let playing = open(sound).unwrap();
            eprintln!("{sound:?} opened in {:?}", started.elapsed());
            std::thread::sleep(Duration::from_secs(1));
            drop(playing);
        }
    }
}
