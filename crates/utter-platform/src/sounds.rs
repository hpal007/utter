//! Plays a dictation's start and stop sounds (`utter_core::dictation::sounds`) on the computer's
//! default output, with cpal on both OSes, on a thread of its own, so a dictation never waits for
//! one. macOS opens the output for each sound and closes it after. Windows takes up to a second to
//! open one, so there it stays open, stopped between sounds: a running one would keep the computer
//! from sleeping.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig};
use utter_core::dictation::sounds::{LENGTH, Sound};

/// How long the output stays open after a sound's length, for what the device still has to play
/// (Bluetooth headphones are the slowest).
const DEVICE_DELAY: Duration = Duration::from_millis(350);
/// Whether the output stays open between sounds.
const STAYS_OPEN: bool = cfg!(windows);
/// How often an open output is checked for having gone (unplugged, another default).
const CHECK: Duration = Duration::from_secs(2);
/// How long an output may take to begin a sound before it is taken to be slow, not gone.
const BEGINS: Duration = Duration::from_millis(150);

/// What the thread is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// Open the output, for sounds to come.
    Ready,
    Play(Sound),
}

/// Plays sounds, one after another.
#[derive(Debug, Clone)]
pub struct Sounds(Sender<Ask>);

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

    /// Opens the output ahead of its sounds, unless it is open, and returns at once.
    pub fn get_ready(&self) {
        self.ask(Ask::Ready);
    }

    /// Plays `sound` and returns at once. A sound that cannot be played is only logged.
    pub fn play(&self, sound: Sound) {
        self.ask(Ask::Play(sound));
    }

    fn ask(&self, ask: Ask) {
        if self.0.send(ask).is_err() {
            tracing::debug!(?ask, "nothing plays the sounds");
        }
    }
}

/// Does what is asked until every [`Sounds`] is gone.
fn run(asked: &Receiver<Ask>) {
    let mut output: Option<Output> = None;
    let mut playing = false;
    loop {
        let next = if playing {
            asked.recv_timeout(Duration::from_secs_f64(LENGTH) + DEVICE_DELAY)
        } else if output.is_some() {
            asked.recv_timeout(CHECK)
        } else {
            asked.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match next {
            Ok(Ask::Ready) => {
                if output.as_ref().is_none_or(Output::is_lost) {
                    output = open();
                }
            }
            Ok(Ask::Play(sound)) => {
                output = play(output, sound);
                playing = output.is_some();
            }
            Err(RecvTimeoutError::Timeout) if playing => {
                playing = false;
                output = output.filter(|output| STAYS_OPEN && output.pause());
            }
            Err(RecvTimeoutError::Timeout) => {
                if output.as_ref().is_some_and(Output::is_lost) {
                    output = open();
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// The default output, opened; `None`, logged, when it does not open.
fn open() -> Option<Output> {
    let started = Instant::now();
    match Output::open() {
        Ok(output) => {
            let open_ms = started.elapsed().as_millis() as u64;
            tracing::info!(open_ms, "the sound output is open");
            Some(output)
        }
        Err(error) => {
            tracing::warn!(%error, "the sound output did not open");
            None
        }
    }
}

/// Plays `sound` on `output`, or on the default output opened afresh when there is none or it has
/// gone, which may only show as it starts. Gives the output that plays it.
fn play(output: Option<Output>, sound: Sound) -> Option<Output> {
    let started = Instant::now();
    let was_open = output.is_some();
    let begun = output.and_then(|mut output| output.begins(sound).then_some(output));
    let kept = begun.is_some();
    let output = begun.or_else(|| {
        let mut output = open()?;
        output.begins(sound).then_some(output)
    });
    tracing::info!(
        ?sound,
        was_open,
        kept,
        played = output.is_some(),
        begin_ms = started.elapsed().as_millis() as u64,
        "sound asked for"
    );
    output
}

/// The default output, open; it runs only while it plays.
struct Output {
    rate: u32,
    /// Hands sounds to the audio callback.
    samples: rtrb::Producer<f32>,
    lost: Arc<AtomicBool>,
    stream: cpal::Stream,
}

impl Output {
    /// Opens the default output at its own format, without starting it.
    fn open() -> Result<Self, cpal::Error> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or_else(|| {
                cpal::Error::with_message(ErrorKind::DeviceNotAvailable, "there is no sound output")
            })?;
        let supported = device.default_output_config()?;
        let config = supported.config();
        let rate = config.sample_rate;
        // Room for a sound asked for during another, which follows it.
        let room = 2 * ((LENGTH * f64::from(rate)).ceil() as usize + 1);
        let (samples, played) = rtrb::RingBuffer::new(room);
        let lost = Arc::new(AtomicBool::new(false));
        let told = Arc::clone(&lost);
        let stream = match supported.sample_format() {
            SampleFormat::I16 => build::<i16>(&device, config, played, told),
            SampleFormat::I24 => build::<cpal::I24>(&device, config, played, told),
            SampleFormat::I32 => build::<i32>(&device, config, played, told),
            SampleFormat::F32 => build::<f32>(&device, config, played, told),
            other => Err(cpal::Error::with_message(
                ErrorKind::UnsupportedConfig,
                format!("the output takes {other}, which Utter does not play"),
            )),
        }?;
        Ok(Self {
            rate,
            samples,
            lost,
            stream,
        })
    }

    /// Whether the device has gone.
    fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }

    /// Starts `sound`; false when the device has gone. Waits until the device takes the first of
    /// it, at most [`BEGINS`].
    fn begins(&mut self, sound: Sound) -> bool {
        for sample in sound.samples(self.rate) {
            // The buffer has room for two sounds; more than that at once are cut.
            let _ = self.samples.push(sample);
        }
        let room = self.samples.slots();
        if self.is_lost() || self.stream.play().is_err() {
            return false;
        }
        let asked = Instant::now();
        while self.samples.slots() <= room && asked.elapsed() < BEGINS {
            if self.is_lost() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        !self.is_lost()
    }

    /// Stops the device until the next sound; false when it has gone.
    fn pause(&self) -> bool {
        !self.is_lost() && self.stream.pause().is_ok()
    }
}

/// Builds the output stream that plays `samples` as they come, the same on every channel, and sets
/// `lost` when the output goes.
fn build<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut samples: rtrb::Consumer<f32>,
    lost: Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    device.build_output_stream::<T, _, _>(
        config,
        // Real-time: copy only (audio.md, "Real-time thread rules"). cpal hands over silence, so
        // what no sample is there for stays silent.
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            for frame in out.chunks_mut(channels) {
                let Ok(sample) = samples.pop() else {
                    return;
                };
                frame.fill(T::from_sample_(sample));
            }
        },
        // The thread then opens the output there is.
        move |error: cpal::Error| {
            if !matches!(error.kind(), ErrorKind::Xrun | ErrorKind::RealtimeDenied) {
                lost.store(true, Ordering::Relaxed);
            }
        },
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
        let started = Instant::now();
        let mut output = Output::open().unwrap();
        eprintln!("opened in {:?}", started.elapsed());
        for sound in [Sound::Start, Sound::Stop] {
            let started = Instant::now();
            assert!(output.begins(sound));
            eprintln!("{sound:?} began in {:?}", started.elapsed());
            std::thread::sleep(Duration::from_secs(1));
            // All of it was taken, and the next one starts it again.
            assert_eq!(output.samples.slots(), output.samples.buffer().capacity());
            assert!(output.pause());
        }
    }
}
