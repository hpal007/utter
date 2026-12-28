//! A microphone opened before it is needed, and not listening until it is: Windows takes about a
//! second to open one, and starts an open one at once. Nothing is captured in between, since the
//! device's stream is only started for a dictation.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use super::{AudioChunk, AudioError, MicCapture, Microphone, Opened, open_or_stand_in};

/// How often an open microphone is checked for having gone (unplugged, another default).
const CHECK: Duration = Duration::from_secs(2);
/// How long a started one may take to deliver before it is used as it is: a Bluetooth headset
/// can take longer than this.
const FIRST_SOUND: Duration = Duration::from_millis(500);

type Started = Result<(MicCapture, Receiver<AudioChunk>), AudioError>;

/// [`Microphone`], owned.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    BuiltIn,
    SystemDefault,
    Device(String),
}

impl Choice {
    fn of(microphone: Microphone<'_>) -> Self {
        match microphone {
            Microphone::BuiltIn => Self::BuiltIn,
            Microphone::SystemDefault => Self::SystemDefault,
            Microphone::Device(id) => Self::Device(id.to_owned()),
        }
    }

    fn microphone(&self) -> Microphone<'_> {
        match self {
            Self::BuiltIn => Microphone::BuiltIn,
            Self::SystemDefault => Microphone::SystemDefault,
            Self::Device(id) => Microphone::Device(id),
        }
    }
}

enum Ask {
    Ready(Choice),
    Start(Choice, Sender<Started>),
}

/// Keeps one microphone open, on a thread of its own.
#[derive(Debug, Clone)]
pub struct ReadyMic(Sender<Ask>);

impl ReadyMic {
    /// Starts the thread; it opens nothing until asked.
    pub fn new() -> Self {
        let (asks, asked) = channel();
        let spawned = std::thread::Builder::new()
            .name("utter-ready-mic".into())
            .spawn(move || run(&asked));
        if let Err(error) = spawned {
            tracing::warn!(%error, "the ready microphone's thread did not start");
        }
        Self(asks)
    }

    /// Opens `microphone` for the next [`start`](Self::start), unless it is open, and returns at
    /// once.
    pub fn get_ready(&self, microphone: Microphone<'_>) {
        let _ = self.0.send(Ask::Ready(Choice::of(microphone)));
    }

    /// [`MicCapture::start`], with the open microphone when it is `microphone` and still there.
    /// That one returns once it delivers sound.
    pub fn start(&self, microphone: Microphone<'_>) -> Started {
        let (reply, started) = channel();
        let gone = || AudioError::Stream("the microphone's thread has stopped".into());
        self.0
            .send(Ask::Start(Choice::of(microphone), reply))
            .map_err(|_| gone())?;
        started.recv().map_err(|_| gone())?
    }
}

impl Default for ReadyMic {
    fn default() -> Self {
        Self::new()
    }
}

/// Does what is asked until every [`ReadyMic`] is gone.
fn run(asked: &Receiver<Ask>) {
    let mut ready: Option<(Choice, Opened)> = None;
    loop {
        let ask = match &ready {
            Some(_) => asked.recv_timeout(CHECK),
            None => asked.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match ask {
            Ok(Ask::Ready(choice)) => {
                let open = ready
                    .as_mut()
                    .is_some_and(|(is, opened)| *is == choice && !opened.is_lost());
                if !open {
                    drop(ready.take());
                    ready = open_ahead(choice);
                }
            }
            Ok(Ask::Start(choice, reply)) => {
                let opened = ready.take().filter(|(is, _)| *is == choice);
                let _ = reply.send(start(&choice, opened.map(|(_, opened)| opened)));
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some((choice, _)) = ready.take_if(|(_, opened)| opened.is_lost()) {
                    tracing::info!("the ready microphone went; opening it again");
                    ready = open_ahead(choice);
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Opens `choice` without starting it. `None` when it does not open, or another would stand in
/// for it: the next dictation then looks for the chosen one again.
fn open_ahead(choice: Choice) -> Option<(Choice, Opened)> {
    match open_or_stand_in(choice.microphone(), Opened::open) {
        Ok((opened, false)) => Some((choice, opened)),
        Ok((_, true)) => None,
        Err(error) => {
            tracing::info!(%error, "no microphone made ready");
            None
        }
    }
}

/// Starts `opened`, or opens `choice` afresh when there is none or it no longer runs (Windows
/// ends an open one when the device goes, or its format changes).
fn start(choice: &Choice, opened: Option<Opened>) -> Started {
    if let Some(mut opened) = opened
        && !opened.is_lost()
    {
        let asked = Instant::now();
        match opened.start() {
            Ok((capture, chunks)) => {
                if capture.runs_within(FIRST_SOUND) {
                    tracing::info!(
                        device = %capture.device_name(),
                        start_ms = asked.elapsed().as_millis() as u64,
                        "the ready microphone started"
                    );
                    return Ok((capture, chunks));
                }
                tracing::info!("the ready microphone no longer runs; opening it again");
            }
            Err(error) => {
                tracing::info!(%error, "the ready microphone did not start; opening it again");
            }
        }
    }
    MicCapture::start(choice.microphone())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Two takes in a row from a microphone made ready, and nothing heard before each start.
    #[test]
    #[ignore = "opens the real default microphone"]
    fn a_ready_microphone_delivers_once_started() {
        let mic = ReadyMic::new();
        for _ in 0..2 {
            mic.get_ready(Microphone::SystemDefault);
            std::thread::sleep(Duration::from_millis(1500));
            let asked = Instant::now();
            let (capture, chunks) = mic.start(Microphone::SystemDefault).unwrap();
            eprintln!("started in {:?}", asked.elapsed());
            std::thread::sleep(Duration::from_millis(500));
            capture.stop();
            let samples: usize = chunks.iter().map(|c| c.samples.len()).sum();
            eprintln!("{samples} samples");
            let most = asked.elapsed().as_secs_f64() * f64::from(super::super::SAMPLE_RATE);
            assert!(samples > 4_000 && (samples as f64) < most + 1_600.0);
        }
    }
}
