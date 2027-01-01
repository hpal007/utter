//! Records one meeting. Both halves share one clock whose sample zero is Record; each is padded
//! to its first sample, gap-filled with silence and resampled to 16 kHz. The mic is paired with
//! the far side by position and cleaned by AEC3, and both are written as 16 kHz mono 16-bit WAV.
//! Captures that fail or move are rebuilt. One worker thread does all of it (the capture
//! callbacks only copy) and also sends each side, as written, to the live transcript. Your side
//! waits a second before it is written so it can be silenced while you dictate or are muted.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hound::{SampleFormat, WavSpec, WavWriter};
use utter_core::dictation::live_audio_level::LiveAudioLevel;
use utter_core::meetings::{
    CallSide, CaptureEvent, CaptureLog, CaptureRecovery, CaptureWriteFailure, ChosenMicReturn,
    DeliveredRate, DeviceFollow, EchoPairing, Fill, FirstRate, HalfTimeline,
};

use super::blocks::Block;
use super::mic::{Cpal, Mic, MicOpen, MicSource};
use super::mic_boost::{BoostChange, MicBoost};
use super::mic_holds::MicHolds;
use super::mic_level::{MicLevel, MicLevels};
use super::os::{FarSide, STALLS_WHEN_SILENT};
use super::{MeasuredRate, host_now};
use crate::audio::pipeline::Converter;
use crate::audio::{AudioError, Microphone};

/// Sample rate of both written halves.
const RATE: f64 = 16_000.0;

/// Root mean square of 16-bit samples, on 0..=1.
fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|&s| (f64::from(s) / 32_768.0).powi(2))
        .sum();
    (sum / samples.len() as f64).sqrt() as f32
}

/// Samples your side is taken in when there is no canceller to say its frame: 10 ms.
const RAW_FRAME: usize = 160;
/// How much mic audio may wait for its far-side audio: 1 s.
const MAX_WAIT: usize = 16_000;
/// How much far-side audio may wait ahead of the mic: 2 s.
const SPEAKER_LIMIT: usize = 32_000;
/// How long a new far-side capture's audio may be held while its rate is read, in seconds from
/// its first block: under `MAX_WAIT`, so your side still pairs with it for echo cancelling.
const FAR_PROBE_LIMIT: f64 = 0.8;
/// The worker's pace.
const TICK: Duration = Duration::from_millis(10);
/// How often the captures are checked, in seconds.
const WATCH_EVERY: f64 = 1.0;
/// How often AEC3's statistics are logged.
const STATS_EVERY: f64 = 10.0;
/// Seconds your side waits before it is written, so a hold noticed late (the call's mute control
/// is read every 250 ms) still covers it.
const HOLD_BACK: f64 = 1.0;
/// Offsets from sample zero, in seconds, a first mic timestamp may have and still be a host time.
const PLAUSIBLE_START: std::ops::RangeInclusive<f64> = -1.0..=10.0;

/// An echo canceller for the mic half: 10 ms frames at 16 kHz.
pub trait EchoCancel: Send {
    /// Samples in one frame, the only size `render` and `capture` take; never 0.
    fn frame_samples(&self) -> usize;
    /// Feeds one frame of what the speakers played.
    fn render(&mut self, frame: &[i16]) -> Result<(), String>;
    /// Takes the echo out of one frame of the microphone, in place.
    fn capture(&mut self, frame: &mut [i16]) -> Result<(), String>;
    fn stats(&mut self) -> EchoStats;
}

/// The canceller's statistics for the call so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct EchoStats {
    pub delay_ms: Option<i32>,
    pub delay_median_ms: Option<i32>,
    pub erl: Option<f64>,
    pub erle: Option<f64>,
    pub divergent_filter_fraction: Option<f64>,
    /// Seconds into the mic half when the full AEC3 took over from the suppressor-only one used
    /// at the start.
    pub handed_over_s: Option<f64>,
}

/// Inputs to a recording, given at Record.
pub struct RecorderOptions<'a> {
    /// Where the mic half goes (`mic-<stamp>.wav`).
    pub mic_file: PathBuf,
    /// Where the far side goes (`system-<stamp>.wav`).
    pub system_file: PathBuf,
    /// The echo canceller; `None` (AEC3 could not start) writes the raw microphone.
    pub echo: Option<Box<dyn EchoCancel>>,
    /// Receives each side as it is written, for the live transcript; a stretch that does not
    /// fit is dropped rather than waited for.
    pub live: Option<SyncSender<LiveAudio>>,
    /// The microphone the `microphone` setting names.
    pub microphone: Microphone<'a>,
    /// When your side is held out; `None` writes it as it comes.
    pub mic_holds: Option<Arc<MicHolds>>,
}

/// A stretch of one side as written to its half (your side after echo cancelling).
#[derive(Debug, Clone, PartialEq)]
pub struct LiveAudio {
    pub side: CallSide,
    /// Sample offset into the half where it starts.
    pub start: u64,
    /// 16 kHz mono.
    pub samples: Vec<i16>,
}

impl std::fmt::Debug for RecorderOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecorderOptions")
            .field("mic_file", &self.mic_file)
            .field("system_file", &self.system_file)
            .field("echo", &self.echo.is_some())
            .field("live", &self.live.is_some())
            .field("microphone", &self.microphone)
            .field("mic_holds", &self.mic_holds.is_some())
            .finish()
    }
}

/// How a recording went, returned at Stop.
#[derive(Debug, Clone)]
pub struct RecordingSummary {
    /// Seconds from Record to Stop on the host clock.
    pub seconds: f64,
    pub mic_seconds: f64,
    pub system_seconds: f64,
    /// False when nothing ever came from the far side; its file is then removed.
    pub system_kept: bool,
    pub log: CaptureLog,
    /// AEC3's statistics at Stop, when it ran.
    pub echo: Option<EchoStats>,
    /// How far the mic's level was taken down in the frames that had far-side audio and were
    /// cancelled, dB.
    pub echo_cut_db: Option<f64>,
    /// Your side's level as the microphone gave it, before echo cancelling.
    pub mic_level: Option<MicLevel>,
    /// Seconds your side was turned up because the call had the microphone turned down, and the
    /// most it was turned up, dB.
    pub mic_boost: Option<(f64, f64)>,
    pub mic_device: Option<String>,
    pub far_device: Option<String>,
    /// Callback cycles that did not fit a ring.
    pub dropped_cycles: u64,
    /// Seconds of either side the live transcript had no room for.
    pub live_dropped_seconds: f64,
    /// Seconds of your side silenced by holds.
    pub held_seconds: f64,
    /// Seconds a hold covered that were written before it was noticed.
    pub held_late_seconds: f64,
}

/// Each side's level as last written, 0..=1, for the overlay's meters: your side after echo
/// cancelling, and the far side, through dictation's meter normalizer.
#[derive(Debug, Default)]
pub struct Levels {
    you: AtomicU32,
    them: AtomicU32,
}

impl Levels {
    pub fn you(&self) -> f32 {
        f32::from_bits(self.you.load(Ordering::Relaxed))
    }

    pub fn them(&self) -> f32 {
        f32::from_bits(self.them.load(Ordering::Relaxed))
    }
}

/// A running recording. `stop` ends it; dropping it stops it too.
#[derive(Debug)]
pub struct MeetingRecorder {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<RecordingSummary>>,
    origin: f64,
    levels: Arc<Levels>,
    warnings: Arc<Mutex<Vec<String>>>,
}

impl MeetingRecorder {
    /// Opens both halves' files and the microphone `options` names (the built-in one stands in
    /// for a chosen one that is not connected), then starts the far side, retrying it if it
    /// cannot start. Fails only when a file or the microphone cannot be opened.
    pub fn start(options: RecorderOptions<'_>) -> Result<Self, AudioError> {
        // A start that fails leaves no empty halves behind.
        let discard = |error: AudioError| {
            let _ = std::fs::remove_file(&options.mic_file);
            let _ = std::fs::remove_file(&options.system_file);
            error
        };
        let mic_writer = open_half(&options.mic_file)?;
        let system_writer = match open_half(&options.system_file) {
            Ok(writer) => writer,
            Err(error) => {
                // An open file is not removed on Windows: the writer goes first.
                drop(mic_writer);
                return Err(discard(error));
            }
        };
        let origin = host_now();
        let mic = match MicOpen::at_record(options.microphone).open(&Cpal) {
            Ok(mic) => mic,
            Err(error) => {
                drop((mic_writer, system_writer));
                return Err(discard(error));
            }
        };
        let (mic_file, system_file) = (options.mic_file.clone(), options.system_file.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let levels = Arc::new(Levels::default());
        let warnings = Arc::new(Mutex::new(Vec::new()));
        let mut worker = Worker::new(origin, options, mic_writer, system_writer);
        worker.levels = Some(Arc::clone(&levels));
        worker.warnings = Some(Arc::clone(&warnings));
        worker.mic_started(mic);
        // Opened on its own thread while the worker writes the mic; one that cannot start is
        // retried by the worker.
        worker.open_far(None, false);
        let flag = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("utter-meeting".into())
            .spawn(move || worker.run(&flag))
            .map_err(|e| {
                let _ = std::fs::remove_file(&mic_file);
                let _ = std::fs::remove_file(&system_file);
                AudioError::Stream(format!("cannot start the recording thread: {e}"))
            })?;
        Ok(Self {
            stop,
            worker: Some(handle),
            origin,
            levels,
            warnings,
        })
    }

    /// Each side's level now.
    pub fn levels(&self) -> &Levels {
        &self.levels
    }

    /// Current warnings about the recording, refreshed once a second.
    pub fn warnings(&self) -> Vec<String> {
        self.warnings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Host-clock time of Record.
    pub fn started_at(&self) -> f64 {
        self.origin
    }

    /// Seconds since Record.
    pub fn elapsed(&self) -> f64 {
        (host_now() - self.origin).max(0.0)
    }

    /// Stops both captures, writes what is left and closes the files.
    pub fn stop(mut self) -> Option<RecordingSummary> {
        self.finish()
    }

    fn finish(&mut self) -> Option<RecordingSummary> {
        self.stop.store(true, Ordering::Release);
        let worker = self.worker.take()?;
        worker.thread().unpark();
        match worker.join() {
            Ok(summary) => Some(summary),
            Err(_) => {
                tracing::error!("the meeting recording thread panicked");
                None
            }
        }
    }
}

impl Drop for MeetingRecorder {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

type Wav = WavWriter<BufWriter<File>>;

fn open_half(path: &Path) -> Result<Wav, AudioError> {
    let spec = WavSpec {
        channels: 1,
        sample_rate: RATE as u32,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    WavWriter::create(path, spec)
        .map_err(|e| AudioError::Stream(format!("cannot open {}: {e}", path.display())))
}

fn to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
}

fn energy(x: &[i16]) -> f64 {
    x.iter().map(|&s| f64::from(s) * f64::from(s)).sum()
}

/// How long after a failed write a half's file is tried again.
const REOPEN_EVERY: Duration = Duration::from_secs(5);

/// One half's WAV file and how many samples it has been given.
struct HalfFile {
    side: CallSide,
    path: PathBuf,
    /// `None` while it cannot be written, as on a full disk.
    writer: Option<Wav>,
    written: u64,
    /// When it was last written or tried, while it cannot be.
    tried: Instant,
}

impl HalfFile {
    fn new(side: CallSide, path: PathBuf, writer: Wav) -> Self {
        Self {
            side,
            path,
            writer: Some(writer),
            written: 0,
            tried: Instant::now(),
        }
    }

    /// Writes `samples`. A failure closes the file and is returned as a capture event; the file is
    /// then tried again every [`REOPEN_EVERY`], and the event of its return given.
    fn write(&mut self, samples: &[i16]) -> Option<CaptureEvent> {
        let mut event = None;
        if self.writer.is_none() && self.tried.elapsed() >= REOPEN_EVERY {
            event = self.reopened();
        }
        let wrote = self.writer.as_mut().map_or(Ok(()), |writer| {
            samples.iter().try_for_each(|&s| writer.write_sample(s))
        });
        let failed = wrote.err().map(|e| self.failed(&e));
        self.written += samples.len() as u64;
        failed.or(event)
    }

    fn flush(&mut self) -> Option<CaptureEvent> {
        let flushed = self.writer.as_mut()?.flush();
        flushed.err().map(|e| self.failed(&e))
    }

    /// Opens the file again and writes silence for what it missed, so both halves stay in step.
    fn reopened(&mut self) -> Option<CaptureEvent> {
        self.tried = Instant::now();
        let opened = Wav::append(&self.path).and_then(|mut writer| {
            let held = u64::from(writer.len());
            (held..self.written).try_for_each(|_| writer.write_sample(0i16))?;
            writer.flush()?;
            Ok((writer, held))
        });
        match opened {
            Ok((writer, held)) => {
                self.writer = Some(writer);
                let missed = self.written.saturating_sub(held) as f64 / RATE;
                tracing::info!(file = %self.path.display(), missed, "meeting half written again");
                Some(CaptureEvent::WriteResumed {
                    side: self.side,
                    at: held as f64 / RATE,
                    seconds: missed,
                })
            }
            Err(e) => {
                tracing::debug!(file = %self.path.display(), "meeting half still not written: {e}");
                None
            }
        }
    }

    /// Closes the file after `e`.
    fn failed(&mut self, e: &hound::Error) -> CaptureEvent {
        self.writer = None;
        self.tried = Instant::now();
        let code = match e {
            hound::Error::IoError(io) => io.raw_os_error(),
            _ => None,
        };
        tracing::error!(file = %self.path.display(), "meeting half write failed: {e}");
        CaptureEvent::WriteFailed {
            side: self.side,
            reason: CaptureWriteFailure::reason_for(code, &e.to_string(), None),
            at: self.seconds(),
        }
    }

    fn seconds(&self) -> f64 {
        self.written as f64 / RATE
    }

    fn finalize(&mut self) {
        if let Some(writer) = self.writer.take()
            && let Err(e) = writer.finalize()
        {
            tracing::error!(file = %self.path.display(), "meeting half did not close: {e}");
        }
    }
}

/// One half's placement on the clock and resampling.
struct Half {
    timeline: HalfTimeline,
    converter: Option<Converter>,
    rate: f64,
    gap_reason: Option<String>,
    /// When the last block arrived, or when the capture began if none has yet.
    last_block: f64,
    /// The capture has delivered a block.
    delivered: bool,
    recovery: CaptureRecovery,
    /// Samples still to drop because the half ran ahead of the host clock.
    trim: usize,
    /// Samples dropped so far, for the log.
    trimmed: u64,
}

impl Half {
    fn new(origin: f64) -> Self {
        Self {
            timeline: HalfTimeline::new(RATE, origin),
            converter: None,
            rate: 0.0,
            gap_reason: None,
            last_block: origin,
            delivered: false,
            recovery: CaptureRecovery::new(),
            trim: 0,
            trimmed: 0,
        }
    }

    /// Starts a new capture at `rate` with its own resampler, placed by the host clock from its
    /// first block. Fails with why when no resampler takes `rate`; the half then writes nothing.
    fn begin(&mut self, rate: f64, now: f64) -> Result<(), String> {
        self.last_block = now;
        self.delivered = false;
        self.rerate(rate)
    }

    /// The same capture turned out to deliver at `rate`; resample from that rate from now on.
    /// Fails as [`Half::begin`] does.
    fn rerate(&mut self, rate: f64) -> Result<(), String> {
        self.rate = rate;
        self.converter = None;
        self.converter = Some(Converter::new(rate.round() as u32, 1).map_err(|e| e.to_string())?);
        Ok(())
    }

    /// Notes that a block arrived now.
    fn block_arrived(&mut self) {
        self.last_block = host_now();
        self.delivered = true;
    }

    /// Whether the capture stopped delivering: two seconds with no block, or no first block
    /// within the longer time a device may take to start.
    fn stalled(&self, now: f64) -> bool {
        if self.delivered {
            CaptureRecovery::stalled(self.last_block, now)
        } else {
            CaptureRecovery::not_started(self.last_block, now)
        }
    }

    /// `converted` without the samples still to drop for the host clock.
    fn trimmed(&mut self, mut converted: Vec<i16>) -> Vec<i16> {
        let cut = self.trim.min(converted.len());
        if cut > 0 {
            converted.drain(..cut);
            self.trim -= cut;
            self.trimmed += cut as u64;
        }
        converted
    }

    /// Resamples `samples` and returns what comes out, as 16-bit.
    fn convert(&mut self, samples: &[f32]) -> Vec<i16> {
        let mut out = Vec::new();
        if let Some(converter) = self.converter.as_mut() {
            if let Err(e) = converter.push(samples) {
                tracing::error!("meeting resampling failed: {e}");
            }
            while let Some(chunk) = converter.next_chunk() {
                out.extend(chunk.samples.iter().map(|&x| to_i16(x)));
            }
        }
        out
    }

    /// Flushes the resampler's tail (at the end of a capture or before a gap) and starts a fresh
    /// one.
    fn flush(&mut self) -> Vec<i16> {
        let mut out = Vec::new();
        if let Some(mut converter) = self.converter.take() {
            match converter.finish() {
                Ok(()) => {
                    while let Some(chunk) = converter.next_chunk() {
                        out.extend(chunk.samples.iter().map(|&x| to_i16(x)));
                    }
                    if let Some(chunk) = converter.rest() {
                        out.extend(chunk.samples.iter().map(|&x| to_i16(x)));
                    }
                }
                Err(e) => tracing::error!("meeting resampling lost its tail: {e}"),
            }
            if self.rate > 0.0
                && let Err(why) = self.rerate(self.rate)
            {
                tracing::error!("meeting resampler could not start again: {why}");
            }
        }
        out
    }
}

/// A device opened on its own thread, so the worker keeps draining and writing the other side
/// meanwhile; process loopback may take 5 s to open on Windows, longer than a ring holds.
struct Opening<T> {
    result: Receiver<Result<T, AudioError>>,
}

impl<T: Send + 'static> Opening<T> {
    fn start(name: &str, open: impl FnOnce() -> Result<T, AudioError> + Send + 'static) -> Self {
        let (sender, result) = mpsc::sync_channel(1);
        // A device opened after the recording stopped is dropped, and closed, here.
        let spawned = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || drop(sender.send(open())));
        if let Err(error) = spawned {
            tracing::error!(%error, "no thread to open a meeting device on");
        }
        Self { result }
    }

    /// The device, or why it did not open; `None` while it is still opening.
    fn poll(&self) -> Option<Result<T, AudioError>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(AudioError::Stream(
                "the thread opening the device ended".into(),
            ))),
        }
    }
}

/// A far-side block: its samples, host time and device sample count.
type FarBlock = (Vec<f32>, Option<f64>, Option<f64>);

/// A new far-side capture's first blocks, held unplaced while its rate is read, so none of them
/// is placed or resampled at a rate it did not deliver at.
struct FarProbe {
    rate: FirstRate,
    held: Vec<FarBlock>,
    /// When the first block was held.
    since: Option<f64>,
}

/// The far side being opened, with the reason for a rebuild and whether it is a counted attempt
/// to bring a lost one back.
struct FarOpening {
    opening: Opening<FarSide>,
    rebuilt: Option<String>,
    attempt: bool,
}

struct Worker {
    origin: f64,
    /// Where microphones are opened: cpal, or a test's.
    source: Arc<dyn MicSource>,
    mic: Option<Mic>,
    mic_opening: Option<Opening<Mic>>,
    /// A lost microphone opened again, with when: your side is back at its first sound, as an
    /// open one may bring none.
    mic_trial: Option<(Mic, f64)>,
    mic_half: Half,
    mic_id: Option<String>,
    mic_name: Option<String>,
    /// The device the mic is pinned to and reopened on; `None` follows the default input.
    mic_pinned_device: Option<String>,
    /// The chosen microphone, which the built-in one stands in for while it is not connected.
    mic_chosen: Option<String>,
    /// The chosen microphone being opened beside the built-in one standing in for it; once
    /// open, it waits in `chosen_mic_trial` (with when it opened) until its first sound.
    chosen_mic_opening: Option<Opening<Mic>>,
    chosen_mic_trial: Option<(Mic, f64)>,
    chosen_mic_return: ChosenMicReturn,
    /// False once the mic's first timestamp proves not to be a host time.
    mic_host_usable: bool,
    far: Option<FarSide>,
    far_opening: Option<FarOpening>,
    far_half: Half,
    far_name: Option<String>,
    far_probe: Option<FarProbe>,
    rate_check: Option<DeliveredRate>,
    measured: Option<MeasuredRate>,
    pending_rebuild: Option<String>,
    pairing: EchoPairing,
    echo: Option<Box<dyn EchoCancel>>,
    /// The canceller refused the last frame it was given.
    echo_refused: bool,
    mic_file: HalfFile,
    system_file: HalfFile,
    log: CaptureLog,
    energy_in: f64,
    energy_out: f64,
    /// Your side's level before and after echo cancelling.
    mic_levels: MicLevels,
    /// Turns your side up while the call has the microphone turned down.
    mic_boost: MicBoost,
    dropped: u64,
    /// Shared meter levels and the normalizers that compute them.
    levels: Option<Arc<Levels>>,
    you_level: LiveAudioLevel,
    them_level: LiveAudioLevel,
    /// Shared warnings and the ones last published.
    warnings: Option<Arc<Mutex<Vec<String>>>>,
    warned: Vec<String>,
    /// Live transcript channel, each half's written length (you, them), and samples dropped for
    /// lack of room.
    live: Option<SyncSender<LiveAudio>>,
    live_at: [u64; 2],
    live_dropped: u64,
    /// Holds on your side, samples waiting out `HOLD_BACK`, samples released so far, the last
    /// hold stretch checked, and what was silenced or noticed late.
    mic_holds: Option<Arc<MicHolds>>,
    mic_held_back: Vec<i16>,
    mic_released: u64,
    last_hold_seen: u64,
    held_silenced: u64,
    held_late: f64,
    /// Every capture event recorded, for a test to read.
    #[cfg(test)]
    events: Vec<CaptureEvent>,
}

impl Worker {
    fn new(origin: f64, options: RecorderOptions<'_>, mic: Wav, system: Wav) -> Self {
        let frame = options
            .echo
            .as_ref()
            .map_or(RAW_FRAME, |echo| echo.frame_samples());
        let mut pairing = EchoPairing::new(frame, MAX_WAIT, SPEAKER_LIMIT);
        pairing.speaker_absent = true;
        let mut log = CaptureLog::new();
        log.echo_cancelling = options.echo.is_some();
        if options.echo.is_none() {
            tracing::error!("no echo canceller; the mic half is the raw microphone");
        }
        let mic_chosen = match options.microphone {
            Microphone::Device(id) => Some(id.to_owned()),
            Microphone::BuiltIn | Microphone::SystemDefault => None,
        };
        Self {
            origin,
            source: Arc::new(Cpal),
            mic: None,
            mic_opening: None,
            mic_half: Half::new(origin),
            mic_id: None,
            mic_name: None,
            mic_pinned_device: None,
            mic_chosen,
            mic_trial: None,
            chosen_mic_opening: None,
            chosen_mic_trial: None,
            chosen_mic_return: ChosenMicReturn::new(),
            mic_host_usable: true,
            far: None,
            far_opening: None,
            far_half: Half::new(origin),
            far_name: None,
            far_probe: None,
            rate_check: None,
            measured: None,
            pending_rebuild: None,
            pairing,
            echo: options.echo,
            echo_refused: false,
            mic_file: HalfFile::new(CallSide::You, options.mic_file, mic),
            system_file: HalfFile::new(CallSide::Them, options.system_file, system),
            log,
            energy_in: 0.0,
            mic_levels: MicLevels::default(),
            mic_boost: MicBoost::default(),
            energy_out: 0.0,
            dropped: 0,
            levels: None,
            // The dictation's light smoothing, so the meters rise and fall with each syllable.
            you_level: LiveAudioLevel::quick(),
            them_level: LiveAudioLevel::quick(),
            warnings: None,
            warned: Vec::new(),
            live: options.live,
            live_at: [0, 0],
            live_dropped: 0,
            mic_holds: options.mic_holds,
            mic_held_back: Vec::new(),
            mic_released: 0,
            last_hold_seen: 0,
            held_silenced: 0,
            held_late: 0.0,
            #[cfg(test)]
            events: Vec::new(),
        }
    }

    /// Sends `samples`, just written to `side`'s half, to the live transcript if it has room.
    fn send_live(&mut self, side: CallSide, samples: &[i16]) {
        let index = usize::from(side == CallSide::Them);
        let start = self.live_at[index];
        self.live_at[index] += samples.len() as u64;
        let Some(live) = &self.live else { return };
        let audio = LiveAudio {
            side,
            start,
            samples: samples.to_vec(),
        };
        match live.try_send(audio) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => self.live_dropped += samples.len() as u64,
            Err(TrySendError::Disconnected(_)) => self.live = None,
        }
    }

    /// Publishes the capture's warnings when they changed.
    fn publish_warnings(&mut self) {
        let Some(shared) = &self.warnings else { return };
        let now = self.log.warnings();
        if now != self.warned {
            now.clone_into(&mut shared.lock().unwrap_or_else(PoisonError::into_inner));
            self.warned = now;
        }
    }

    /// Seconds into the recording now.
    fn position(&self) -> f64 {
        (host_now() - self.origin).max(0.0)
    }

    /// A half's sound at `rate` cannot be resampled, so it writes nothing until its next
    /// capture: logged, and recorded as lost so the meeting says that side is missing.
    fn resampler_failed(&mut self, side: CallSide, rate: f64, why: &str) {
        tracing::error!(?side, rate, "meeting resampler could not start: {why}");
        self.record(CaptureEvent::Lost {
            side,
            reason: format!("its sound at {rate} Hz could not be converted ({why})"),
            at: self.position(),
        });
    }

    fn record(&mut self, event: CaptureEvent) {
        tracing::debug!(?event, "meeting capture");
        #[cfg(test)]
        self.events.push(event.clone());
        self.log.record(event);
    }

    fn run(mut self, stop: &AtomicBool) -> RecordingSummary {
        let mut next_watch = host_now() + WATCH_EVERY;
        let mut next_stats = host_now() + STATS_EVERY;
        while !stop.load(Ordering::Acquire) {
            self.pump();
            let now = host_now();
            if now >= next_watch {
                next_watch = now + WATCH_EVERY;
                self.watch(now);
                self.publish_warnings();
                for file in [&mut self.mic_file, &mut self.system_file] {
                    if let Some(event) = file.flush() {
                        self.log.record(event);
                    }
                }
            }
            if now >= next_stats {
                next_stats = now + STATS_EVERY;
                self.log_stats("meeting echo cancelling");
                self.log_mic_level();
            }
            thread::park_timeout(TICK);
        }
        self.end()
    }

    /// Moves everything captured so far through placement, resampling, AEC3 and the files.
    fn pump(&mut self) {
        let mut far_blocks: Vec<FarBlock> = Vec::new();
        if let Some(far) = self.far.as_mut() {
            far.drain(&mut |b: Block<'_>| {
                far_blocks.push((b.samples.to_vec(), b.host, b.sample_time));
            });
            let dropped = far.take_dropped();
            self.dropped += dropped;
            if dropped > 0 {
                if let Some(check) = self.rate_check.as_mut() {
                    check.dropout();
                }
                if let Some(probe) = self.far_probe.as_mut() {
                    probe.rate.dropout();
                }
            }
        }
        for block in far_blocks {
            self.far_arrived(block);
        }
        if self
            .far_probe
            .as_ref()
            .and_then(|probe| probe.since)
            .is_some_and(|since| host_now() - since >= FAR_PROBE_LIMIT)
        {
            self.settle_far_rate(None);
        }
        let mut mic_blocks: Vec<(Vec<f32>, Option<f64>)> = Vec::new();
        if let Some(mic) = self.mic.as_mut() {
            mic.drain(&mut |b: Block<'_>| mic_blocks.push((b.samples.to_vec(), b.host)));
            self.dropped += mic.take_dropped();
        }
        for (samples, host) in mic_blocks {
            self.mic_block(&samples, host);
        }
        let mut first: Vec<(Vec<f32>, Option<f64>)> = Vec::new();
        if let Some((next, _)) = self.mic_trial.as_mut() {
            next.drain(&mut |b: Block<'_>| first.push((b.samples.to_vec(), b.host)));
        }
        if !first.is_empty()
            && let Some((next, _)) = self.mic_trial.take()
        {
            self.mic_half.recovery.finished(true);
            self.mic_started(next);
            for (samples, host) in first.drain(..) {
                self.mic_block(&samples, host);
            }
        }
        if let Some((next, _)) = self.chosen_mic_trial.as_mut() {
            next.drain(&mut |b: Block<'_>| first.push((b.samples.to_vec(), b.host)));
        }
        if !first.is_empty()
            && let Some((next, _)) = self.chosen_mic_trial.take()
        {
            self.switch_to_chosen_mic(next, first);
        }
        self.cancel_echo(false);
    }

    /// A far-side block came: held while the capture's rate is read, else placed.
    fn far_arrived(&mut self, block: FarBlock) {
        let Some(probe) = self.far_probe.as_mut() else {
            let (samples, host, sample_time) = block;
            self.far_block(&samples, host, sample_time);
            return;
        };
        self.far_half.block_arrived();
        let (samples, host, sample_time) = &block;
        let found = probe.rate.observe(*host, *sample_time, samples.len());
        probe.since.get_or_insert_with(host_now);
        probe.held.push(block);
        if found.is_some() {
            self.settle_far_rate(found);
        }
    }

    /// The new capture's rate is read, as `found` or from what came so far: places what was held
    /// at that rate, and the capture's later blocks follow as they come.
    fn settle_far_rate(&mut self, found: Option<f64>) {
        let Some(probe) = self.far_probe.take() else {
            return;
        };
        let reported = self.far_half.rate;
        let rate = found.or_else(|| probe.rate.so_far()).unwrap_or(reported);
        if rate != reported {
            if let Err(why) = self.far_half.rerate(rate) {
                self.resampler_failed(CallSide::Them, rate, &why);
            }
            if let Some(far) = &self.far {
                tracing::warn!(
                    device = far.device(),
                    actual = rate,
                    reported,
                    "far side delivers at another rate than it reported; read at it from its start"
                );
                self.measured = Some(MeasuredRate {
                    device_key: far.device_key().to_owned(),
                    reported,
                    actual: rate,
                });
            }
        }
        self.rate_check = Some(DeliveredRate::new(rate));
        for (samples, host, sample_time) in probe.held {
            self.far_block(&samples, host, sample_time);
        }
    }

    fn far_block(&mut self, samples: &[f32], host: Option<f64>, sample_time: Option<f64>) {
        self.far_half.block_arrived();
        let frames = samples.len();
        let rate = self.far_half.rate;
        let reason = self.far_half.gap_reason.take();
        let fill = self
            .far_half
            .timeline
            .place(host, sample_time, frames, rate);
        let dropped_out = self.far_half.timeline.dropped_out();
        match fill {
            Fill::Start(count) => {
                if let Some(host) = host {
                    self.record(CaptureEvent::FirstSample {
                        side: CallSide::Them,
                        host,
                    });
                }
                if count > 0 {
                    self.write_far(&vec![0; count]);
                    self.record(CaptureEvent::Padded {
                        side: CallSide::Them,
                        seconds: count as f64 / RATE,
                        reason: reason.unwrap_or_else(|| {
                            "this computer's sound started after the recording".into()
                        }),
                    });
                }
            }
            Fill::Gap(count) => {
                let tail = self.far_half.flush();
                self.write_far(&tail);
                let at = self.system_file.seconds();
                self.write_far(&vec![0; count]);
                self.record(CaptureEvent::Filled {
                    side: CallSide::Them,
                    at,
                    seconds: count as f64 / RATE,
                    reason: reason.unwrap_or_else(|| {
                        if dropped_out {
                            "this computer's sound dropped out"
                        } else {
                            "this computer's sound fell behind the clock"
                        }
                        .into()
                    }),
                });
            }
            Fill::Ahead(count) => self.far_half.trim += count,
            Fill::None => {}
        }
        if let Some(check) = self.rate_check.as_mut() {
            if dropped_out {
                check.dropout();
            }
            if let Some(actual) = check.observe(host, sample_time, frames) {
                self.wrong_rate(actual);
            }
        }
        let converted = self.far_half.convert(samples);
        let kept = self.far_half.trimmed(converted);
        self.write_far(&kept);
    }

    /// The far side delivers at `actual`, not its reported rate: resample from `actual` now and
    /// rebuild the capture at that rate at the next check. Nothing is dropped meanwhile.
    fn wrong_rate(&mut self, actual: f64) {
        let reported = self.far_half.rate;
        let tail = self.far_half.flush();
        self.write_far(&tail);
        if let Err(why) = self.far_half.rerate(actual) {
            self.resampler_failed(CallSide::Them, actual, &why);
        }
        self.rate_check = None;
        let Some(far) = &self.far else { return };
        tracing::error!(
            device = far.device(),
            actual,
            reported,
            "far side delivered at another rate than it reported"
        );
        self.measured = Some(MeasuredRate {
            device_key: far.device_key().to_owned(),
            reported,
            actual,
        });
        self.pending_rebuild = Some(format!(
            "the sound on {} came at {} Hz, not {} Hz",
            far.device(),
            actual as u32,
            reported as u32
        ));
    }

    /// Writes a stretch of the far side to its file and, as the speaker reference, to the pairing.
    fn write_far(&mut self, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        if let Some(event) = self.system_file.write(samples) {
            self.log.record(event);
        }
        self.send_live(CallSide::Them, samples);
        if let Some(levels) = &self.levels {
            let level = self.them_level.normalized_level(rms(samples));
            levels.them.store(level.to_bits(), Ordering::Relaxed);
        }
        if self.echo.is_some() {
            self.pairing.append_speaker(samples);
        }
    }

    fn mic_block(&mut self, samples: &[f32], host: Option<f64>) {
        let first_of_capture = !self.mic_half.delivered;
        self.mic_half.block_arrived();
        let frames = samples.len();
        if !self.mic_half.timeline.started()
            && let Some(host) = host
            && !PLAUSIBLE_START.contains(&(host - self.origin))
        {
            self.mic_host_usable = false;
            tracing::error!(
                offset = host - self.origin,
                "the mic's first stamp is far from sample zero; writing it unplaced"
            );
        }
        let rate = self.mic_half.rate;
        let host = match host.filter(|_| self.mic_host_usable) {
            Some(host) => Some(host),
            // With no usable stamps, a capture's first block is placed by when it came, so an
            // outage before it still leaves its gap rather than moving the rest earlier.
            None if first_of_capture && rate > 0.0 => Some(host_now() - frames as f64 / rate),
            None => None,
        };
        let reason = self.mic_half.gap_reason.take();
        let fill = self.mic_half.timeline.place(host, None, frames, rate);
        let dropped_out = self.mic_half.timeline.dropped_out();
        match fill {
            Fill::Start(count) => {
                if let Some(host) = host {
                    self.record(CaptureEvent::FirstSample {
                        side: CallSide::You,
                        host,
                    });
                }
                if count > 0 {
                    self.pairing.append_mic_silence(count);
                    self.record(CaptureEvent::Padded {
                        side: CallSide::You,
                        seconds: count as f64 / RATE,
                        reason: reason.unwrap_or_else(|| {
                            "your microphone started after the recording".into()
                        }),
                    });
                }
            }
            Fill::Gap(count) => {
                let tail = self.mic_half.flush();
                self.pairing.append_mic(&tail);
                let at = (self.pairing.mic_position() + self.pairing.pending_mic()) as f64 / RATE;
                self.pairing.append_mic_silence(count);
                self.record(CaptureEvent::Filled {
                    side: CallSide::You,
                    at,
                    seconds: count as f64 / RATE,
                    reason: reason.unwrap_or_else(|| {
                        if dropped_out {
                            "your microphone dropped out"
                        } else {
                            "your microphone fell behind the clock"
                        }
                        .into()
                    }),
                });
            }
            Fill::Ahead(count) => self.mic_half.trim += count,
            Fill::None => {}
        }
        let converted = self.mic_half.convert(samples);
        let kept = self.mic_half.trimmed(converted);
        self.pairing.append_mic(&kept);
    }

    /// Runs every ready mic frame through AEC3 (its far-side frame first) and releases it.
    /// Filled-in silence with no far side skips AEC3, since a long outage would otherwise keep
    /// the worker in AEC3 for seconds while the captures overflow.
    fn cancel_echo(&mut self, flush: bool) {
        // Where the next pair starts in your side.
        let mut position = self.pairing.mic_position();
        let pairs = self.pairing.take(flush);
        if pairs.is_empty() {
            return;
        }
        let mut cleaned = Vec::with_capacity(pairs.len() * self.pairing.frame());
        for mut pair in pairs {
            let real = !pair.filled && pair.count > 0;
            if real {
                self.mic_levels
                    .raw(&pair.mic[..pair.count], pair.speaker.as_deref());
                match self
                    .mic_boost
                    .apply(&mut pair.mic[..pair.count], pair.speaker.as_deref())
                {
                    Some(BoostChange::Started { floor_db }) => tracing::info!(
                        floor_db = floor_db.round(),
                        "your microphone is turned down, as a call does; your side is turned up"
                    ),
                    Some(BoostChange::Stopped { floor_db }) => tracing::info!(
                        floor_db = floor_db.round(),
                        "your microphone is back at its level; your side is no longer turned up"
                    ),
                    Some(BoostChange::Loud { voice_db }) => tracing::info!(
                        voice_db = voice_db.round(),
                        "your voice comes in loud on this microphone; your side is not turned up"
                    ),
                    None => {}
                }
            }
            if let Some(echo) = self.echo.as_mut()
                && !(pair.filled && pair.speaker.is_none())
            {
                let before = pair.speaker.is_some().then(|| energy(&pair.mic));
                let rendered = pair.speaker.as_ref().map_or(Ok(()), |s| echo.render(s));
                let captured = echo.capture(&mut pair.mic);
                let refusal = rendered.and(captured).err();
                if refusal.is_none()
                    && let Some(before) = before
                {
                    self.energy_in += before;
                    self.energy_out += energy(&pair.mic);
                }
                self.note_echo(refusal, position as f64 / RATE);
            }
            position += pair.count;
            if real {
                self.mic_levels.cleaned(&pair.mic[..pair.count]);
            }
            cleaned.extend_from_slice(&pair.mic[..pair.count]);
        }
        self.release_mic(cleaned, flush);
    }

    /// Records the canceller starting to refuse frames, with `refusal` as why, or taking them
    /// again, at `at` seconds into your side.
    fn note_echo(&mut self, refusal: Option<String>, at: f64) {
        if refusal.is_some() == self.echo_refused {
            return;
        }
        self.echo_refused = refusal.is_some();
        self.record(match refusal {
            Some(reason) => {
                tracing::error!(at, "the echo canceller refused a frame: {reason}");
                CaptureEvent::EchoRefused { reason, at }
            }
            None => CaptureEvent::EchoResumed { at },
        });
    }

    /// Writes your cleaned side: at once when there are no holds, otherwise after `HOLD_BACK`
    /// (or at `flush`), silenced where held.
    fn release_mic(&mut self, cleaned: Vec<i16>, flush: bool) {
        let Some(holds) = self.mic_holds.clone() else {
            self.write_mic(&cleaned);
            return;
        };
        self.mic_held_back.extend_from_slice(&cleaned);
        let ready = if flush {
            self.mic_held_back.len()
        } else {
            let due = ((host_now() - HOLD_BACK - self.origin) * RATE)
                .floor()
                .max(0.0) as u64;
            due.saturating_sub(self.mic_released)
                .min(self.mic_held_back.len() as u64) as usize
        };
        if ready == 0 {
            return;
        }
        let mut out: Vec<i16> = self.mic_held_back.drain(..ready).collect();
        let start = self.origin + self.mic_released as f64 / RATE;
        {
            let holds = holds.lock();
            let seen = self.last_hold_seen;
            for stretch in holds.stretches().iter().filter(|s| s.id > seen) {
                let late = stretch.end.unwrap_or(start).min(start) - stretch.start.max(self.origin);
                if late > 0.0 {
                    self.held_late += late;
                    tracing::warn!(
                        late_s = late,
                        reason = ?stretch.reason,
                        "your side was held after some of it was written"
                    );
                }
                self.last_hold_seen = stretch.id;
            }
            self.held_silenced += holds.silence(&mut out, start, RATE) as u64;
        }
        self.mic_released += ready as u64;
        self.write_mic(&out);
    }

    /// Writes a stretch of your side to its file, the live transcript and the meter.
    fn write_mic(&mut self, samples: &[i16]) {
        if let Some(event) = self.mic_file.write(samples) {
            self.log.record(event);
        }
        self.send_live(CallSide::You, samples);
        if let Some(levels) = &self.levels {
            let level = self.you_level.normalized_level(rms(samples));
            levels.you.store(level.to_bits(), Ordering::Relaxed);
        }
    }

    /// The watchdog. Restarts a mic that failed, stalled, or is no longer the default input it
    /// follows; rebuilds a far side that moved, changed or stalled; retries lost captures with
    /// backoff (a pinned mic on its own device, a chosen one on the built-in one until it is
    /// back).
    fn watch(&mut self, now: f64) {
        let fault = self.mic.as_mut().and_then(Mic::take_fault);
        let stalled = self.mic.is_some() && self.mic_half.stalled(now);
        let moved = self.mic.is_some() && {
            let default = self.source.default_id();
            DeviceFollow::moves_mic(
                self.mic_pinned_device.is_some(),
                self.mic_id.as_deref(),
                default.as_deref(),
            )
        };
        if let Some(reason) = fault
            .map(|f| format!("your microphone stopped ({f})"))
            .or_else(|| stalled.then(|| "your microphone stopped delivering".to_owned()))
            .or_else(|| moved.then(|| "the microphone changed".to_owned()))
        {
            if self.mic_chosen.is_some() && self.mic.as_ref().is_some_and(|mic| !mic.standing_in) {
                self.chosen_mic_return.lost(now);
            }
            self.end_mic(&reason);
            if moved {
                // A new default input is tried at once, not after a backoff.
                self.mic_half.recovery = CaptureRecovery::new();
            }
            if self.mic_half.recovery.lose() {
                self.record(CaptureEvent::Lost {
                    side: CallSide::You,
                    reason,
                    at: self.position(),
                });
            }
        }
        if let Some((next, since)) = self.mic_trial.as_mut() {
            let failed = next.take_fault().or_else(|| {
                CaptureRecovery::not_started(*since, now).then(|| "it brought no sound".to_owned())
            });
            if let Some(why) = failed {
                tracing::warn!("microphone not back: {why}");
                self.mic_trial = None;
                self.mic_half.recovery.finished(false);
            }
        }
        if self.mic.is_none() && self.mic_trial.is_none() {
            match self.mic_opening.as_ref().and_then(Opening::poll) {
                Some(Ok(mic)) => {
                    self.mic_opening = None;
                    self.mic_trial = Some((mic, now));
                }
                Some(Err(e)) => {
                    self.mic_opening = None;
                    tracing::warn!("microphone not back: {e}");
                    self.mic_half.recovery.finished(false);
                }
                None if self.mic_opening.is_none()
                    && self.mic_half.recovery.should_attempt(now) =>
                {
                    self.mic_half.recovery.attempt(now);
                    // A chosen one comes back beside the built-in one, once it is listed.
                    let open = match (&self.mic_chosen, &self.mic_pinned_device) {
                        (Some(chosen), _) => MicOpen::StandIn(chosen.clone()),
                        (None, Some(pinned)) => MicOpen::Exactly(pinned.clone()),
                        (None, None) => MicOpen::Default,
                    };
                    let source = Arc::clone(&self.source);
                    self.mic_opening = Some(Opening::start("utter-meeting-mic-open", move || {
                        open.open(&*source)
                    }));
                }
                None => {}
            }
        }
        self.retry_chosen_mic(now);

        if let Some(result) = self.far_opening.as_ref().and_then(|f| f.opening.poll()) {
            self.far_opened(result);
        }
        let change = self.pending_rebuild.take().or_else(|| {
            let far = self.far.as_mut()?;
            far.change().or_else(|| {
                (STALLS_WHEN_SILENT && self.far_half.stalled(now))
                    .then(|| "this computer's sound stopped arriving".to_owned())
            })
        });
        if let Some(reason) = change {
            tracing::info!("rebuilding the far side: {reason}");
            self.end_far(&reason);
            self.open_far(Some(reason), false);
        } else if self.far.is_none()
            && self.far_opening.is_none()
            && self.far_half.recovery.should_attempt(now)
        {
            self.far_half.recovery.attempt(now);
            self.open_far(None, true);
        }
        self.pairing.speaker_absent = self.echo.is_none() || self.far.is_none();
    }

    fn mic_started(&mut self, mic: Mic) {
        let now = host_now();
        let resampler = self.mic_half.begin(mic.rate(), now);
        self.mic_half.timeline.restart();
        self.mic_id = mic.id.clone();
        self.mic_name = Some(mic.name.clone());
        self.mic_pinned_device = mic.pinned_device.clone();
        if self.mic_boost.restart() {
            tracing::info!("another microphone; your side is no longer turned up until it is read");
        }
        tracing::info!(
            device = %mic.name,
            rate = mic.rate(),
            standing_in = mic.standing_in,
            "meeting microphone open"
        );
        self.record(CaptureEvent::Started {
            side: CallSide::You,
            device: mic.name.clone(),
            at: self.position(),
        });
        if let Err(why) = resampler {
            self.resampler_failed(CallSide::You, mic.rate(), &why);
        }
        self.mic = Some(mic);
    }

    /// While the built-in microphone stands in for the chosen one (or none runs), opens the chosen
    /// one beside it once it is listed, and drops a try that fails or brings no sound in time.
    /// It takes over in [`pump`](Self::pump) at its first sound.
    fn retry_chosen_mic(&mut self, now: f64) {
        let Some(chosen) = self.mic_chosen.clone() else {
            return;
        };
        if let Some(result) = self.chosen_mic_opening.as_ref().and_then(Opening::poll) {
            self.chosen_mic_opening = None;
            match result {
                Ok(mic) => self.chosen_mic_trial = Some((mic, now)),
                Err(e) => {
                    tracing::info!("the chosen microphone did not open: {e}");
                    self.chosen_mic_return.finished(false, now);
                }
            }
        }
        if let Some((next, since)) = self.chosen_mic_trial.as_mut() {
            let failed = next.take_fault().or_else(|| {
                CaptureRecovery::not_started(*since, now).then(|| "it brought no sound".to_owned())
            });
            if let Some(why) = failed {
                tracing::info!("the chosen microphone did not come back: {why}");
                self.chosen_mic_trial = None;
                self.chosen_mic_return.finished(false, now);
            }
            return;
        }
        let away = self.mic.as_ref().is_none_or(|mic| mic.standing_in);
        if away
            && self.chosen_mic_opening.is_none()
            && self.chosen_mic_return.due(now)
            && self.source.listed(&chosen)
        {
            self.chosen_mic_return.attempt();
            let source = Arc::clone(&self.source);
            self.chosen_mic_opening = Some(Opening::start("utter-meeting-mic-back", move || {
                MicOpen::Exactly(chosen).open(&*source)
            }));
        }
    }

    /// The chosen microphone delivered `first`: it takes over from the built-in one (whose last
    /// sound is kept), or ends the gap if none was running.
    fn switch_to_chosen_mic(&mut self, mic: Mic, first: Vec<(Vec<f32>, Option<f64>)>) {
        if self.mic.is_some() {
            self.end_mic(&format!("the microphone changed back to {}", mic.name));
        }
        // A built-in one still opening is closed as its thread finds no one waiting.
        self.mic_opening = None;
        self.mic_trial = None;
        self.mic_half.recovery = CaptureRecovery::new();
        self.chosen_mic_return.finished(true, host_now());
        tracing::info!(device = %mic.name, "back to the chosen microphone");
        self.mic_started(mic);
        for (samples, host) in first {
            self.mic_block(&samples, host);
        }
    }

    /// Stops the mic, keeps what it delivered, and records `reason` for the gap that follows.
    fn end_mic(&mut self, reason: &str) {
        if let Some(mut mic) = self.mic.take() {
            mic.pause();
            let mut rest: Vec<(Vec<f32>, Option<f64>)> = Vec::new();
            mic.drain(&mut |b: Block<'_>| rest.push((b.samples.to_vec(), b.host)));
            for (samples, host) in rest {
                self.mic_block(&samples, host);
            }
            self.dropped += mic.take_dropped();
        }
        let tail = self.mic_half.flush();
        self.pairing.append_mic(&tail);
        self.mic_half.converter = None;
        self.mic_half.timeline.restart();
        self.mic_half.gap_reason = Some(reason.to_owned());
    }

    /// Starts opening the far side on its own thread; `rebuilt` is why the previous one was
    /// replaced, and `attempt` whether this is a counted try to bring a lost one back.
    fn open_far(&mut self, rebuilt: Option<String>, attempt: bool) {
        let measured = self.measured.clone();
        self.far_opening = Some(FarOpening {
            opening: Opening::start("utter-meeting-far-open", move || {
                FarSide::start(measured.as_ref())
            }),
            rebuilt,
            attempt,
        });
    }

    /// A far-side capture that reported `rate` began at host second `now`: its first blocks are
    /// held until the rate it really delivers is read.
    fn far_started(&mut self, rate: f64, now: f64) {
        if let Err(why) = self.far_half.begin(rate, now) {
            self.resampler_failed(CallSide::Them, rate, &why);
        }
        self.rate_check = None;
        self.far_probe = Some(FarProbe {
            rate: FirstRate::new(rate),
            held: Vec::new(),
            since: None,
        });
    }

    /// Handles the far side opening, or failing to.
    fn far_opened(&mut self, result: Result<FarSide, AudioError>) {
        let Some(FarOpening {
            rebuilt, attempt, ..
        }) = self.far_opening.take()
        else {
            return;
        };
        match result {
            Ok(far) => {
                if attempt {
                    self.far_half.recovery.finished(true);
                }
                self.far_started(far.rate(), host_now());
                self.far_name = Some(far.device().to_owned());
                self.record(CaptureEvent::Started {
                    side: CallSide::Them,
                    device: far.device().to_owned(),
                    at: self.position(),
                });
                self.far = Some(far);
                self.pairing.speaker_absent = self.echo.is_none();
            }
            Err(e) => {
                tracing::error!("the far side could not be recorded: {e}");
                let reason = match &rebuilt {
                    Some(why) => format!("{why}, and it could not be recorded again"),
                    None => format!("this computer's sound could not be recorded ({e})"),
                };
                self.record(CaptureEvent::Lost {
                    side: CallSide::Them,
                    reason,
                    at: self.position(),
                });
                self.pairing.speaker_absent = true;
                if attempt {
                    self.far_half.recovery.finished(false);
                } else {
                    self.far_half.recovery.lose();
                }
            }
        }
    }

    /// Stops the far side and keeps what it delivered; the next capture is placed by the host
    /// clock and the gap is attributed to `reason`.
    fn end_far(&mut self, reason: &str) {
        if let Some(mut far) = self.far.take() {
            far.stop();
            let mut rest: Vec<FarBlock> = Vec::new();
            far.drain(&mut |b: Block<'_>| rest.push((b.samples.to_vec(), b.host, b.sample_time)));
            // Still the capture's own, for its name in the log while its rate is settled.
            self.far = Some(far);
            for block in rest {
                self.far_arrived(block);
            }
            self.settle_far_rate(None);
            if let Some(far) = self.far.take() {
                self.dropped += far.take_dropped();
            }
        }
        let tail = self.far_half.flush();
        self.write_far(&tail);
        self.far_half.converter = None;
        self.far_half.timeline.restart();
        self.far_half.gap_reason = Some(reason.to_owned());
    }

    fn log_stats(&mut self, what: &str) -> Option<EchoStats> {
        let stats = self.echo.as_mut()?.stats();
        let cut = self.echo_cut();
        tracing::info!(
            delay_ms = ?stats.delay_ms,
            delay_median_ms = ?stats.delay_median_ms,
            erle_db = ?stats.erle,
            erl_db = ?stats.erl,
            divergent = ?stats.divergent_filter_fraction,
            handed_over_s = ?stats.handed_over_s,
            measured_cut_db = ?cut,
            "{what}"
        );
        Some(stats)
    }

    /// Logs your side's level over the last stretch, before and after echo cancelling, so a
    /// quiet recording shows whether the microphone or the cancelling took the voice down.
    fn log_mic_level(&mut self) {
        let Some(level) = self.mic_levels.take_window() else {
            return;
        };
        tracing::info!(
            raw_noise_db = level.raw_noise_db,
            raw_loud_db = level.raw_loud_db,
            raw_voice_db = ?level.raw_voice_db,
            cleaned_loud_db = ?level.cleaned_loud_db,
            far_share = (level.far_share * 100.0).round() / 100.0,
            boost_db = (self.mic_boost.boost_db() * 10.0).round() / 10.0,
            "meeting mic level"
        );
    }

    fn echo_cut(&self) -> Option<f64> {
        (self.energy_out > 0.0 && self.energy_in > 0.0)
            .then(|| 10.0 * (self.energy_in / self.energy_out).log10())
    }

    fn end(mut self) -> RecordingSummary {
        let seconds = self.position();
        // A device still opening is closed as its thread finds no one waiting.
        self.mic_opening = None;
        self.mic_trial = None;
        self.chosen_mic_opening = None;
        self.chosen_mic_trial = None;
        self.far_opening = None;
        if let Some(mic) = &self.mic {
            mic.pause();
        }
        if let Some(far) = self.far.as_mut() {
            far.stop();
        }
        self.pump();
        self.settle_far_rate(None);
        let tail = self.far_half.flush();
        self.write_far(&tail);
        let tail = self.mic_half.flush();
        self.pairing.append_mic(&tail);
        self.pairing.speaker_absent = true;
        self.cancel_echo(true);
        let echo = self.log_stats("meeting echo cancelling at Stop");
        self.log_mic_level();
        self.mic = None;
        self.far = None;
        self.mic_file.finalize();
        self.system_file.finalize();
        self.log.close(seconds);
        let system_kept = self.system_file.written > 0;
        if !system_kept {
            // A half with only a header is useless, so it is removed.
            let _ = std::fs::remove_file(&self.system_file.path);
        }
        let summary = RecordingSummary {
            seconds,
            mic_seconds: self.mic_file.seconds(),
            system_seconds: self.system_file.seconds(),
            system_kept,
            echo_cut_db: self.echo_cut(),
            mic_level: self.mic_levels.whole(),
            mic_boost: self.mic_boost.boosted(self.pairing.frame() as f64 / RATE),
            echo,
            mic_device: self.mic_name.clone(),
            far_device: self.far_name.clone(),
            dropped_cycles: self.dropped,
            live_dropped_seconds: self.live_dropped as f64 / RATE,
            held_seconds: self.held_silenced as f64 / RATE,
            held_late_seconds: self.held_late,
            log: self.log,
        };
        tracing::info!(
            mic_s = summary.mic_seconds,
            system_s = summary.system_seconds,
            over_s = seconds,
            far_side_after_mic_ms = ?summary.log.start_offset().map(|o| (o * 1000.0).round()),
            short_dropouts = summary.log.short_fills(),
            short_dropout_s = summary.log.short_fill_seconds(),
            mic_trimmed_s = self.mic_half.trimmed as f64 / RATE,
            far_trimmed_s = self.far_half.trimmed as f64 / RATE,
            dropped_cycles = summary.dropped_cycles,
            live_dropped_s = summary.live_dropped_seconds,
            held_s = summary.held_seconds,
            held_late_s = summary.held_late_seconds,
            mic_noise_db = ?summary.mic_level.map(|l| l.noise_db),
            mic_voice_db = ?summary.mic_level.and_then(|l| l.voice_db),
            mic_boosted_s = ?summary.mic_boost.map(|(s, _)| s.round()),
            mic_boost_most_db = ?summary.mic_boost.map(|(_, db)| db.round()),
            "meeting halves"
        );
        summary
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::blocks::{BlockWriter, CycleStamp};
    use super::*;
    use utter_core::meetings::stage::Outcome;

    /// A disk that is full for a moment: the half goes on after it, in step, with one gap.
    #[test]
    fn a_half_that_could_not_be_written_goes_on_later_in_step() {
        let path = std::env::temp_dir().join(format!("utter-half-{}.wav", std::process::id()));
        let writer = open_half(&path).unwrap();
        let mut half = HalfFile::new(CallSide::You, path.clone(), writer);
        assert!(half.write(&[1; 1_600]).is_none());
        assert!(half.flush().is_none());
        let full = hound::Error::IoError(std::io::Error::other("full"));
        assert!(matches!(
            half.failed(&full),
            CaptureEvent::WriteFailed { .. }
        ));
        assert!(half.write(&[2; 3_200]).is_none(), "not tried again yet");
        half.tried = Instant::now().checked_sub(REOPEN_EVERY).unwrap();
        let Some(CaptureEvent::WriteResumed { at, seconds, .. }) = half.write(&[3; 800]) else {
            panic!("the file is written again");
        };
        assert_eq!((at, seconds), (0.1, 0.2));
        half.finalize();
        let held: Vec<i16> = hound::WavReader::open(&path)
            .unwrap()
            .into_samples()
            .map(Result::unwrap)
            .collect();
        let _ = std::fs::remove_file(&path);
        let expected = [vec![1; 1_600], vec![0; 3_200], vec![3; 800]].concat();
        assert!(held == expected);
    }

    /// Takes out exactly half of the far side, so it cancels only when frames are paired by
    /// position.
    struct HalfOfSpeaker {
        speaker: Option<Vec<i16>>,
    }

    impl EchoCancel for HalfOfSpeaker {
        fn frame_samples(&self) -> usize {
            160
        }
        fn render(&mut self, frame: &[i16]) -> Result<(), String> {
            self.speaker = Some(frame.to_vec());
            Ok(())
        }
        fn capture(&mut self, frame: &mut [i16]) -> Result<(), String> {
            if let Some(speaker) = self.speaker.take() {
                for (m, s) in frame.iter_mut().zip(speaker) {
                    *m -= s / 2;
                }
            }
            Ok(())
        }
        fn stats(&mut self) -> EchoStats {
            EchoStats::default()
        }
    }

    fn noise(n: usize, seed: u64) -> Vec<f32> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                ((x >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.5
            })
            .collect()
    }

    /// The far side starts 50 ms after Record and the mic hears it at half level: both halves
    /// come out the same length on one clock, and the mic's echo of the far side pairs with it
    /// sample for sample; the live transcript is handed each half exactly as written.
    #[test]
    fn halves_share_one_clock_and_pair_by_position() {
        let dir = std::env::temp_dir().join(format!("utter-recorder-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (live, handed) = std::sync::mpsc::sync_channel(10_000);
        let options = RecorderOptions {
            mic_file: dir.join("mic.wav"),
            system_file: dir.join("system.wav"),
            echo: Some(Box::new(HalfOfSpeaker { speaker: None })),
            live: Some(live),
            microphone: Microphone::SystemDefault,
            mic_holds: None,
        };
        let mic = open_half(&options.mic_file).unwrap();
        let system = open_half(&options.system_file).unwrap();
        let origin = 1_000.0;
        let mut w = Worker::new(origin, options, mic, system);
        w.mic_half.begin(48_000.0, origin).expect("resampler");
        w.far_half.begin(48_000.0, origin).expect("resampler");
        w.pairing.speaker_absent = false;

        let block = 480;
        let blocks = 300;
        let far = noise(block * blocks, 3);
        // The mic began at Record; the far side's first sample is 50 ms later.
        let silent: Vec<f32> = vec![0.0; block * 5];
        let mut mic_signal = silent.clone();
        mic_signal.extend(far.iter().map(|s| s * 0.5));
        for (i, chunk) in mic_signal.chunks(block).enumerate() {
            w.mic_block(chunk, Some(origin + i as f64 * 0.01));
            if i >= 5 {
                let j = i - 5;
                w.far_block(
                    &far[j * block..(j + 1) * block],
                    Some(origin + 0.05 + j as f64 * 0.01),
                    Some((j * block) as f64),
                );
            }
            w.cancel_echo(false);
        }
        w.mic = None;
        w.far = None;
        let summary = w.end();
        assert!(
            (summary.mic_seconds - 3.05).abs() < 0.01,
            "{}",
            summary.mic_seconds
        );
        assert!(
            (summary.system_seconds - 3.05).abs() < 0.01,
            "{}",
            summary.system_seconds
        );
        let cut = summary.echo_cut_db.unwrap();
        assert!(cut > 30.0, "echo cut {cut:.1} dB");
        let level = summary.mic_level.unwrap();
        assert!(level.noise_db < 0.0, "{level:?}");
        assert!(summary.log.gaps().is_empty());

        let mut halves: [Vec<i16>; 2] = [Vec::new(), Vec::new()];
        for audio in handed.try_iter() {
            let half = &mut halves[usize::from(audio.side == CallSide::Them)];
            assert_eq!(audio.start, half.len() as u64, "{:?} in order", audio.side);
            half.extend(audio.samples);
        }
        for (half, file) in halves.iter().zip(["mic.wav", "system.wav"]) {
            let written: Vec<i16> = hound::WavReader::open(dir.join(file))
                .unwrap()
                .samples::<i16>()
                .map(Result::unwrap)
                .collect();
            assert!(half == &written, "{file} as handed off");
        }
        assert_eq!(summary.live_dropped_seconds, 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Counts AEC3's mic frames.
    struct Counting(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl EchoCancel for Counting {
        fn frame_samples(&self) -> usize {
            160
        }
        fn render(&mut self, _frame: &[i16]) -> Result<(), String> {
            Ok(())
        }
        fn capture(&mut self, _frame: &mut [i16]) -> Result<(), String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        fn stats(&mut self) -> EchoStats {
            EchoStats::default()
        }
    }

    /// Takes only frames of `frame` samples, and refuses the mic frames numbered in `refused`.
    struct Refusing {
        frame: usize,
        refused: std::ops::Range<usize>,
        captured: usize,
    }

    impl EchoCancel for Refusing {
        fn frame_samples(&self) -> usize {
            self.frame
        }
        fn render(&mut self, frame: &[i16]) -> Result<(), String> {
            if frame.len() == self.frame {
                Ok(())
            } else {
                Err(format!("a frame of {}", frame.len()))
            }
        }
        fn capture(&mut self, frame: &mut [i16]) -> Result<(), String> {
            let n = self.captured;
            self.captured += 1;
            if frame.len() != self.frame {
                return Err(format!("a frame of {}", frame.len()));
            }
            if self.refused.contains(&n) {
                return Err("status -1".into());
            }
            frame.fill(0);
            Ok(())
        }
        fn stats(&mut self) -> EchoStats {
            EchoStats::default()
        }
    }

    /// Three seconds of both sides through `echo`: the summary and your side as written.
    fn recorded_through(name: &str, echo: Refusing) -> (RecordingSummary, Vec<i16>) {
        let dir =
            std::env::temp_dir().join(format!("utter-recorder-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let options = RecorderOptions {
            mic_file: dir.join("mic.wav"),
            system_file: dir.join("system.wav"),
            echo: Some(Box::new(echo)),
            live: None,
            microphone: Microphone::SystemDefault,
            mic_holds: None,
        };
        let mic = open_half(&options.mic_file).unwrap();
        let system = open_half(&options.system_file).unwrap();
        let origin = 1_000.0;
        let mut w = Worker::new(origin, options, mic, system);
        w.mic_half.begin(16_000.0, origin).expect("resampler");
        w.far_half.begin(16_000.0, origin).expect("resampler");
        w.record(CaptureEvent::Started {
            side: CallSide::Them,
            device: "Speakers".into(),
            at: 0.0,
        });
        w.pairing.speaker_absent = false;
        let block = vec![0.25; 160];
        for i in 0..300 {
            let host = Some(origin + i as f64 * 0.01);
            w.far_block(&block, host, Some((i * 160) as f64));
            w.mic_block(&block, host);
            w.cancel_echo(false);
        }
        let summary = w.end();
        let written = hound::WavReader::open(dir.join("mic.wav"))
            .unwrap()
            .samples::<i16>()
            .map(Result::unwrap)
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        (summary, written)
    }

    /// The canceller is handed frames of the size it says, whatever that is.
    #[test]
    fn frames_are_the_size_the_canceller_takes() {
        let echo = Refusing {
            frame: 320,
            refused: 0..0,
            captured: 0,
        };
        let (summary, written) = recorded_through("frame", echo);
        assert_eq!(written.len(), 48_000);
        assert!(written.iter().all(|&s| s == 0), "every frame was taken");
        let run = summary.log.echo_run();
        assert_eq!((run.outcome, run.note), (Outcome::Ran, None));
    }

    /// A canceller that refuses frames from one second on leaves your side as it came from
    /// there, and the meeting's echo stage says it failed, from when and why; one that takes
    /// frames again ran, and says where it did not.
    #[test]
    fn a_refusing_canceller_is_in_the_record() {
        let refusing = |refused| Refusing {
            frame: 160,
            refused,
            captured: 0,
        };
        let (summary, written) = recorded_through("refused", refusing(100..usize::MAX));
        assert!(written[..16_000].iter().all(|&s| s == 0));
        assert!(written[16_100..47_900].iter().all(|&s| s != 0));
        let run = summary.log.echo_run();
        assert_eq!(run.outcome, Outcome::Failed);
        let note = run.note.unwrap();
        assert!(note.contains("from 00:01 (status -1)"), "{note}");

        let (summary, _) = recorded_through("resumed", refusing(100..200));
        let run = summary.log.echo_run();
        assert_eq!(run.outcome, Outcome::Ran);
        let note = run.note.unwrap();
        assert!(note.contains("00:01\u{2013}00:02 (status -1)"), "{note}");
    }

    /// Your side is silent wherever it is held, including a hold that began before Record, and a
    /// hold noticed after some of what it covers was written is counted as late.
    #[test]
    fn your_side_is_silent_where_held() {
        use utter_core::meetings::call_mute::MuteChange;
        let dir = std::env::temp_dir().join(format!("utter-recorder-held-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let holds = Arc::new(MicHolds::default());
        let origin = host_now() - 100.0;
        holds.call_mic(MuteChange::Muted { from: origin + 0.5 });
        holds.call_mic(MuteChange::Unmuted { at: origin + 1.0 });
        let options = RecorderOptions {
            mic_file: dir.join("mic.wav"),
            system_file: dir.join("system.wav"),
            echo: None,
            live: None,
            microphone: Microphone::SystemDefault,
            mic_holds: Some(Arc::clone(&holds)),
        };
        let mic = open_half(&options.mic_file).unwrap();
        let system = open_half(&options.system_file).unwrap();
        let mut w = Worker::new(origin, options, mic, system);
        w.mic_half.begin(16_000.0, origin).expect("resampler");
        w.pairing.speaker_absent = true;
        let block = vec![0.25; 160];
        for i in 0..200 {
            w.mic_block(&block, Some(origin + i as f64 * 0.01));
        }
        w.cancel_echo(false);
        // Muted again from 1.8 s, after the first two seconds were written.
        holds.call_mic(MuteChange::Muted { from: origin + 1.8 });
        holds.call_mic(MuteChange::Unmuted { at: origin + 2.5 });
        for i in 200..300 {
            w.mic_block(&block, Some(origin + i as f64 * 0.01));
        }
        w.mic = None;
        w.far = None;
        let summary = w.end();
        let written: Vec<i16> = hound::WavReader::open(dir.join("mic.wav"))
            .unwrap()
            .samples::<i16>()
            .map(Result::unwrap)
            .collect();
        assert_eq!(written.len(), 48_000);
        let silent = |range: std::ops::Range<usize>| written[range].iter().all(|&s| s == 0);
        let sounding = |range: std::ops::Range<usize>| written[range].iter().all(|&s| s != 0);
        assert!(sounding(100..8_000));
        assert!(silent(8_000..16_000));
        assert!(sounding(16_000..32_000));
        assert!(silent(32_000..40_000));
        assert!(sounding(40_000..47_900));
        assert!(
            (summary.held_seconds - 1.0).abs() < 0.01,
            "{}",
            summary.held_seconds
        );
        assert!(
            (summary.held_late_seconds - 0.2).abs() < 0.01,
            "{}",
            summary.held_late_seconds
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The mic gone for ten minutes: the gap is written as silence, but none of it goes
    /// through AEC3, so the worker is not held for seconds.
    #[test]
    fn a_long_mic_gap_is_written_without_aec3() {
        let dir = std::env::temp_dir().join(format!("utter-recorder-gap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let captured = std::sync::Arc::default();
        let options = RecorderOptions {
            mic_file: dir.join("mic.wav"),
            system_file: dir.join("system.wav"),
            echo: Some(Box::new(Counting(std::sync::Arc::clone(&captured)))),
            live: None,
            microphone: Microphone::SystemDefault,
            mic_holds: None,
        };
        let mic = open_half(&options.mic_file).unwrap();
        let system = open_half(&options.system_file).unwrap();
        let origin = 1_000.0;
        let mut w = Worker::new(origin, options, mic, system);
        w.mic_half.begin(16_000.0, origin).expect("resampler");
        w.pairing.speaker_absent = true;
        let block = vec![0.25; 160];
        for i in 0..10 {
            w.mic_block(&block, Some(origin + i as f64 * 0.01));
        }
        w.cancel_echo(false);
        let back = origin + 600.0;
        for i in 0..10 {
            w.mic_block(&block, Some(back + i as f64 * 0.01));
        }
        w.cancel_echo(false);
        assert_eq!(captured.load(Ordering::Relaxed), 20);
        w.mic = None;
        w.far = None;
        let summary = w.end();
        assert!(
            (summary.mic_seconds - 600.1).abs() < 0.02,
            "{}",
            summary.mic_seconds
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Thirty seconds at the 48 kHz it said, then the far side delivers half the frames, counted
    /// without a device sample count as on Windows: the half stays the length of the host time,
    /// no silence as long as the capture is written, the rest is read at 24 kHz once two windows
    /// agree, and what came after that is kept at Stop.
    #[test]
    fn a_wrong_rate_found_late_fills_only_what_the_clock_lost() {
        let dir = std::env::temp_dir().join(format!("utter-recorder-rate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let options = RecorderOptions {
            mic_file: dir.join("mic.wav"),
            system_file: dir.join("system.wav"),
            echo: None,
            live: None,
            microphone: Microphone::SystemDefault,
            mic_holds: None,
        };
        let mic = open_half(&options.mic_file).unwrap();
        let system = open_half(&options.system_file).unwrap();
        let origin = 1_000.0;
        let mut w = Worker::new(origin, options, mic, system);
        w.far_half.begin(48_000.0, origin).expect("resampler");
        w.rate_check = Some(DeliveredRate::new(48_000.0));

        let mut host = origin;
        let mut block = 0;
        // 30 s of 10 ms blocks at 48 kHz, then 8 s of them at 24 kHz.
        while block < 3_800 {
            let frames = if block < 3_000 { 480 } else { 240 };
            w.far_block(&noise(frames, block as u64), Some(host), None);
            host += 0.01;
            block += 1;
        }
        assert_eq!(w.far_half.rate, 24_000.0, "read at the rate it delivers");
        w.mic = None;
        w.far = None;
        let summary = w.end();
        assert!(
            (summary.system_seconds - 38.0).abs() < 0.1,
            "{}",
            summary.system_seconds
        );
        assert!(summary.log.gaps().is_empty(), "{:?}", summary.log.gaps());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// AirPods in a call: the tap says 48 kHz and delivers 24 kHz, with the device's sample
    /// count, from the moment it opens, as in every call that changed to AirPods; and the call
    /// over, a tap opened at the 24 kHz remembered for them delivers 48 kHz again. Ten seconds
    /// of a steady tone come out as ten seconds of it at its pitch, nothing filled or trimmed.
    #[test]
    fn a_tap_at_another_rate_from_its_start_loses_nothing() {
        for (reported, delivered) in [(48_000.0, 24_000.0), (24_000.0, 48_000.0)] {
            let (silent, off_pitch, summary) = tone_through_far_side(reported, delivered);
            eprintln!(
                "far side said {reported} Hz, delivered {delivered} Hz: {:.3} s written, \
                 {} short fills of {:.3} s, {:.3} s silent, {:.3} s trimmed, \
                 {:.3} s of tone at the wrong speed",
                summary.system_seconds,
                summary.log.short_fills(),
                summary.log.short_fill_seconds(),
                silent,
                summary.far_trimmed,
                off_pitch
            );
            assert!(
                (summary.system_seconds - 10.0).abs() < 0.05,
                "{}",
                summary.system_seconds
            );
            assert_eq!(summary.log.short_fills(), 0);
            assert!(silent < 0.01, "{silent} s of silence");
            assert!(
                summary.far_trimmed < 0.01,
                "{} s trimmed",
                summary.far_trimmed
            );
            assert!(off_pitch < 0.01, "{off_pitch} s of tone at the wrong speed");
        }
    }

    /// What the far side wrote of 10 s of a 300 Hz tone from a new capture that reported
    /// `reported` and delivers `delivered`, in 10 ms cycles stamped as the tap stamps them:
    /// seconds of filled-in silence, seconds of tone played at the wrong speed, and the summary
    /// with the seconds trimmed.
    fn tone_through_far_side(reported: f64, delivered: f64) -> (f64, f64, TestSummary) {
        let dir = std::env::temp_dir().join(format!(
            "utter-recorder-airpods-{}-{reported}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let options = RecorderOptions {
            mic_file: dir.join("mic.wav"),
            system_file: dir.join("system.wav"),
            echo: None,
            live: None,
            microphone: Microphone::SystemDefault,
            mic_holds: None,
        };
        let mic = open_half(&options.mic_file).unwrap();
        let system = open_half(&options.system_file).unwrap();
        let origin = 1_000.0;
        let mut w = Worker::new(origin, options, mic, system);
        w.far_started(reported, origin);
        let frames = (delivered / 100.0) as usize;
        let mut phase = 0.0f32;
        for cycle in 0..1_000 {
            let block: Vec<f32> = (0..frames)
                .map(|_| {
                    phase = (phase + 300.0 / delivered as f32) % 1.0;
                    0.3 * (phase * std::f32::consts::TAU).sin()
                })
                .collect();
            let host = origin + cycle as f64 * 0.01;
            w.far_arrived((block, Some(host), Some((cycle * frames) as f64)));
        }
        let far_trimmed = w.far_half.trimmed as f64 / RATE;
        w.mic = None;
        w.far = None;
        let summary = w.end();
        let written: Vec<i16> = hound::WavReader::open(dir.join("system.wav"))
            .unwrap()
            .samples::<i16>()
            .map(Result::unwrap)
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        // Silence the clock filled in: runs of 5 ms or more of zeros inside the tone.
        let mut silent = 0usize;
        let mut run = 0usize;
        for &s in &written[160..written.len() - 160] {
            if s == 0 {
                run += 1;
            } else {
                if run >= 80 {
                    silent += run;
                }
                run = 0;
            }
        }
        // The tone cycle by cycle, from its rising zero crossings: 300 Hz is 53 samples at
        // 16 kHz; read at twice its rate a cycle is 27, at half of it 107.
        let rising: Vec<usize> = (1..written.len())
            .filter(|&i| written[i - 1] < 0 && written[i] >= 0)
            .collect();
        let off_pitch: usize = rising
            .windows(2)
            .map(|c| c[1] - c[0])
            .filter(|&length| !(40..70).contains(&length))
            .sum();
        (
            silent as f64 / RATE,
            off_pitch as f64 / RATE,
            TestSummary {
                system_seconds: summary.system_seconds,
                log: summary.log,
                far_trimmed,
            },
        )
    }

    struct TestSummary {
        system_seconds: f64,
        log: CaptureLog,
        far_trimmed: f64,
    }

    const BUILT_IN: &str = "coreaudio:BuiltInMicrophoneDevice";
    const AIRPODS: &str = "coreaudio:CC-68-E0-1E-BD-4F:input";

    /// Microphones a test lists, opens and feeds by hand; the built-in one is always there and is
    /// the default input.
    #[derive(Default)]
    struct ByHand {
        listed: Mutex<Vec<String>>,
        /// Each microphone opened, newest last: its id, and the ends that feed it.
        opened: Mutex<Vec<(String, BlockWriter, rtrb::Producer<cpal::Error>)>>,
    }

    impl MicSource for ByHand {
        fn start(&self, microphone: Microphone<'_>) -> Result<Mic, AudioError> {
            let id = match microphone {
                Microphone::BuiltIn | Microphone::SystemDefault => BUILT_IN,
                Microphone::Device(id) if self.listed(id) => id,
                Microphone::Device(id) => return Err(AudioError::DeviceNotFound(id.to_owned())),
            };
            let name = if id == BUILT_IN {
                "MacBook Pro Microphone"
            } else {
                "AirPods"
            };
            let (mic, writer, errors) = Mic::by_hand(name, id, Some(id), 48_000.0);
            self.opened
                .lock()
                .unwrap()
                .push((id.to_owned(), writer, errors));
            Ok(mic)
        }

        fn listed(&self, id: &str) -> bool {
            id == BUILT_IN || self.listed.lock().unwrap().iter().any(|l| l == id)
        }

        fn default_id(&self) -> Option<String> {
            Some(BUILT_IN.to_owned())
        }
    }

    impl ByHand {
        fn list(&self, id: &str, listed: bool) {
            let mut list = self.listed.lock().unwrap();
            list.retain(|l| l != id);
            if listed {
                list.push(id.to_owned());
            }
        }

        /// 10 ms of sound from the newest `id` opened.
        fn feed(&self, id: &str) {
            let mut opened = self.opened.lock().unwrap();
            let (_, writer, _) = opened.iter_mut().rev().find(|(o, ..)| o == id).unwrap();
            let stamp = CycleStamp {
                frames: 480,
                host_ns: 0,
                sample_time: -1.0,
            };
            writer.write(std::iter::repeat(0.1), stamp);
        }

        /// The newest `id` opened fails, as one unplugged does.
        fn fail(&self, id: &str) {
            let mut opened = self.opened.lock().unwrap();
            let (_, _, errors) = opened.iter_mut().rev().find(|(o, ..)| o == id).unwrap();
            let gone = cpal::Error::with_message(cpal::ErrorKind::DeviceNotAvailable, "gone");
            errors.push(gone).unwrap();
        }

        /// How many microphones on `id` are open now.
        fn open(&self, id: &str) -> usize {
            let opened = self.opened.lock().unwrap();
            opened
                .iter()
                .filter(|(o, writer, _)| o == id && !writer.abandoned())
                .count()
        }
    }

    /// A worker recording into `dir` with the AirPods chosen, its microphones from `mics`.
    fn with_airpods_chosen(dir: &Path, mics: &Arc<ByHand>) -> Worker {
        std::fs::create_dir_all(dir).unwrap();
        let options = RecorderOptions {
            mic_file: dir.join("mic.wav"),
            system_file: dir.join("system.wav"),
            echo: None,
            live: None,
            microphone: Microphone::Device(AIRPODS),
            mic_holds: None,
        };
        let mic = open_half(&options.mic_file).unwrap();
        let system = open_half(&options.system_file).unwrap();
        let mut w = Worker::new(host_now(), options, mic, system);
        w.source = Arc::clone(mics) as Arc<dyn MicSource>;
        w
    }

    /// Runs the watchdog until `done`, as the opening threads finish.
    fn watch_until(w: &mut Worker, done: impl Fn(&Worker) -> bool) {
        for _ in 0..400 {
            w.watch(host_now());
            if done(w) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("not done after 2 s");
    }

    /// The devices your side was recorded on, in order, as the capture events have them.
    fn started(w: &Worker) -> Vec<String> {
        w.events
            .iter()
            .filter_map(|event| match event {
                CaptureEvent::Started {
                    side: CallSide::You,
                    device,
                    ..
                } => Some(device.clone()),
                _ => None,
            })
            .collect()
    }

    fn standing_in(w: &Worker) -> bool {
        w.mic.as_ref().is_some_and(|mic| mic.standing_in)
    }

    /// The AirPods chosen but not connected at Record: the built-in microphone records instead
    /// of the start failing, and the AirPods take over once they are listed and deliver, with
    /// no gap.
    #[test]
    fn record_without_the_chosen_microphone_uses_the_built_in_one_until_it_comes() {
        let dir = std::env::temp_dir().join(format!("utter-recorder-away-{}", std::process::id()));
        let mics = Arc::new(ByHand::default());
        let mut w = with_airpods_chosen(&dir, &mics);
        let mic = MicOpen::at_record(Microphone::Device(AIRPODS))
            .open(&*mics)
            .unwrap();
        assert!(mic.standing_in);
        assert_eq!(
            mic.pinned_device.as_deref(),
            Some(AIRPODS),
            "keeps to the AirPods"
        );
        w.mic_started(mic);
        mics.feed(BUILT_IN);
        w.pump();
        w.watch(host_now());
        assert!(w.chosen_mic_opening.is_none(), "not tried while not listed");

        // The AirPods connect: opened beside the built-in one, which records until they deliver.
        mics.list(AIRPODS, true);
        watch_until(&mut w, |w| w.chosen_mic_trial.is_some());
        mics.feed(BUILT_IN);
        w.pump();
        assert!(standing_in(&w));
        mics.feed(AIRPODS);
        w.pump();
        assert!(!standing_in(&w));
        assert_eq!(w.mic_name.as_deref(), Some("AirPods"));
        assert_eq!(mics.open(BUILT_IN), 0, "the built-in one is closed");
        assert_eq!(started(&w), ["MacBook Pro Microphone", "AirPods"]);
        let summary = w.end();
        assert_eq!(summary.mic_device.as_deref(), Some("AirPods"));
        assert!(summary.log.gaps().is_empty(), "{:?}", summary.log.gaps());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The AirPods lost mid-call, as when an iPhone call takes them: the built-in microphone
    /// takes your side at once, and the AirPods take it back once they are listed again and
    /// deliver; each switch is a capture event.
    #[test]
    fn a_chosen_microphone_lost_mid_call_is_stood_in_for_until_it_is_back() {
        let dir = std::env::temp_dir().join(format!("utter-recorder-lost-{}", std::process::id()));
        let mics = Arc::new(ByHand::default());
        mics.list(AIRPODS, true);
        let mut w = with_airpods_chosen(&dir, &mics);
        let mic = MicOpen::at_record(Microphone::Device(AIRPODS))
            .open(&*mics)
            .unwrap();
        assert!(!mic.standing_in);
        w.mic_started(mic);
        mics.feed(AIRPODS);
        w.pump();

        // The call takes them: they leave the list, and their stream fails.
        mics.list(AIRPODS, false);
        mics.fail(AIRPODS);
        watch_until(&mut w, |w| w.mic_trial.is_some());
        assert!(
            w.log.mic_missing_since().is_some(),
            "open, but no sound yet"
        );
        mics.feed(BUILT_IN);
        w.pump();
        assert!(standing_in(&w));
        assert_eq!(w.mic_name.as_deref(), Some("MacBook Pro Microphone"));
        assert_eq!(mics.open(AIRPODS), 0);
        assert_eq!(
            w.log.mic_missing_since(),
            None,
            "your side is recorded again"
        );
        mics.feed(BUILT_IN);
        w.pump();

        // Back on the Mac: not opened at once after the loss, then tried once the wait is over.
        mics.list(AIRPODS, true);
        w.watch(host_now());
        assert!(w.chosen_mic_opening.is_none() && w.chosen_mic_trial.is_none());
        w.chosen_mic_return = ChosenMicReturn::new();
        watch_until(&mut w, |w| w.chosen_mic_trial.is_some());
        assert!(standing_in(&w));
        mics.feed(AIRPODS);
        w.pump();
        assert!(!standing_in(&w));
        assert_eq!(w.mic_name.as_deref(), Some("AirPods"));
        assert_eq!(mics.open(BUILT_IN), 0);
        assert_eq!(
            started(&w),
            ["AirPods", "MacBook Pro Microphone", "AirPods"]
        );
        let lost = w.events.iter().filter(|event| {
            matches!(
                event,
                CaptureEvent::Lost {
                    side: CallSide::You,
                    ..
                }
            )
        });
        assert_eq!(lost.count(), 1, "going back is no loss");
        let _ = w.end();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A chosen microphone that fails while still listed is not opened again straight away: the
    /// built-in one records, and the chosen one is tried after the wait.
    #[test]
    fn a_chosen_microphone_that_fails_but_stays_listed_waits_its_turn() {
        let dir =
            std::env::temp_dir().join(format!("utter-recorder-glitch-{}", std::process::id()));
        let mics = Arc::new(ByHand::default());
        mics.list(AIRPODS, true);
        let mut w = with_airpods_chosen(&dir, &mics);
        let mic = MicOpen::at_record(Microphone::Device(AIRPODS))
            .open(&*mics)
            .unwrap();
        w.mic_started(mic);
        mics.fail(AIRPODS);
        watch_until(&mut w, |w| w.mic_trial.is_some());
        mics.feed(BUILT_IN);
        w.pump();
        assert!(standing_in(&w));
        assert_eq!(mics.open(AIRPODS), 0);
        for _ in 0..3 {
            w.watch(host_now());
        }
        assert!(w.chosen_mic_opening.is_none() && w.chosen_mic_trial.is_none());
        let _ = w.end();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With no microphone chosen, the built-in one is pinned: if lost it is reopened on itself,
    /// never on another, and nothing is brought back.
    #[test]
    fn the_pinned_built_in_microphone_is_never_stood_in_for() {
        let dir = std::env::temp_dir().join(format!("utter-recorder-own-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mics = Arc::new(ByHand::default());
        mics.list(AIRPODS, true);
        let options = RecorderOptions {
            mic_file: dir.join("mic.wav"),
            system_file: dir.join("system.wav"),
            echo: None,
            live: None,
            microphone: Microphone::BuiltIn,
            mic_holds: None,
        };
        let mic = open_half(&options.mic_file).unwrap();
        let system = open_half(&options.system_file).unwrap();
        let mut w = Worker::new(host_now(), options, mic, system);
        w.source = Arc::clone(&mics) as Arc<dyn MicSource>;
        w.mic_started(
            MicOpen::at_record(Microphone::BuiltIn)
                .open(&*mics)
                .unwrap(),
        );
        mics.fail(BUILT_IN);
        watch_until(&mut w, |w| w.mic_trial.is_some());
        // Open but silent: still lost, closed once its time is over, and the next try counts on
        // from it, so the waits grow.
        let now = host_now();
        w.watch(now + CaptureRecovery::FIRST_BUFFER_WITHIN);
        assert!(w.mic.is_none() && w.mic_trial.is_none());
        assert!(w.log.mic_missing_since().is_some());
        assert_eq!(w.mic_half.recovery.attempts(), 2);
        assert_eq!(started(&w).len(), 1);
        for _ in 0..400 {
            w.watch(now + 60.0);
            if w.mic_trial.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        mics.feed(BUILT_IN);
        w.pump();
        assert!(w.mic.is_some());
        assert_eq!(w.log.mic_missing_since(), None, "back at its first sound");
        assert!(!standing_in(&w));
        assert_eq!(mics.open(AIRPODS), 0);
        assert_eq!(
            started(&w),
            ["MacBook Pro Microphone", "MacBook Pro Microphone"]
        );
        let _ = w.end();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A capture whose rate no resampler takes says why, rather than writing nothing silently.
    #[test]
    fn a_rate_no_resampler_takes_fails_the_half() {
        let mut half = Half::new(0.0);
        let why = half.begin(0.0, 1.0).expect_err("0 Hz");
        assert!(why.contains("0 Hz"), "{why}");
        assert!(half.converter.is_none());
        half.rerate(48_000.0).expect("resampler");
        assert!(half.converter.is_some());
    }

    /// A microphone yet to deliver its first block is given longer than a running one before it
    /// is taken for stalled, so one slow to start is not restarted in a loop.
    #[test]
    fn a_slow_microphone_is_not_taken_for_stalled() {
        let mut half = Half::new(0.0);
        half.begin(48_000.0, 100.0).expect("resampler");
        assert!(!half.stalled(103.0), "no block yet, three seconds in");
        assert!(half.stalled(100.0 + CaptureRecovery::FIRST_BUFFER_WITHIN));
        half.block_arrived();
        let now = host_now();
        assert!(!half.stalled(now + 1.0));
        assert!(half.stalled(now + CaptureRecovery::STALL_AFTER));
    }
}
