//! The device-independent half of microphone capture: the callback's copy into the ring buffer,
//! and the worker that downmixes, resamples to 16 kHz and cuts ~20 ms chunks
//! (reference/guides/audio.md, "Real-time thread rules" and "Format and resampling").

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use cpal::{ErrorKind, FromSample, Sample};
use rtrb::{Consumer, Producer};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};

use super::{AudioChunk, AudioError, SAMPLE_RATE};

/// Samples in a full chunk: 20 ms at 16 kHz.
pub(crate) const CHUNK_SAMPLES: usize = SAMPLE_RATE as usize / 50;

/// How long the worker sleeps when the ring is empty or the channel is full.
const POLL: Duration = Duration::from_millis(5);

/// The callback's copy: converts `data` to `f32` and writes it to the ring as one block, or
/// counts the whole cycle as dropped. Real-time safe: no allocation, lock, log or panic.
pub(crate) fn write_frames<T>(data: &[T], producer: &mut Producer<f32>, dropped: &AtomicU64)
where
    T: Sample,
    f32: FromSample<T>,
{
    match producer.write_chunk_uninit(data.len()) {
        Ok(chunk) => {
            chunk.fill_from_iter(data.iter().map(|&s| f32::from_sample(s)));
        }
        Err(_) => {
            dropped.fetch_add(data.len() as u64, Ordering::Relaxed);
        }
    }
}

/// Touches every page of the sample ring so the first callbacks do not page-fault
/// (reference/guides/audio.md, "Pitfalls").
pub(crate) fn prefault(producer: &mut Producer<f32>, consumer: &mut Consumer<f32>) {
    let capacity = producer.buffer().capacity();
    if let Ok(chunk) = producer.write_chunk_uninit(capacity) {
        chunk.fill_from_iter(std::iter::repeat_n(0.0, capacity));
    }
    if let Ok(chunk) = consumer.read_chunk(capacity) {
        chunk.commit_all();
    }
}

/// Appends the average of each `channels`-sample frame of `interleaved` to `out`, so every
/// channel counts, not just the first.
pub(crate) fn downmix_into(interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
    if channels <= 1 {
        out.extend_from_slice(interleaved);
        return;
    }
    let scale = 1.0 / channels as f32;
    out.extend(
        interleaved
            .chunks_exact(channels)
            .map(|frame| frame.iter().sum::<f32>() * scale),
    );
}

/// Root mean square of `samples`, clamped to 0.0..=1.0; 0.0 for none.
pub(crate) fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    ((sum / samples.len() as f64).sqrt() as f32).clamp(0.0, 1.0)
}

/// Device frames in, 16 kHz mono chunks out. One per capture, so the resampler keeps its filter
/// state across buffers (reference/guides/audio.md, "A new resampler per buffer").
pub(crate) struct Converter {
    channels: usize,
    in_rate: u32,
    /// `None` when the device already runs at 16 kHz.
    resampler: Option<Fft<f32>>,
    /// Samples of a frame split across two pushes.
    carry: Vec<f32>,
    /// Device-rate mono frames waiting for a full resampler input.
    mono: Vec<f32>,
    /// The resampler's output buffer, `output_frames_max()` long.
    scratch: Vec<f32>,
    /// Output frames of start-up delay still to drop.
    to_trim: usize,
    frames_in: u64,
    frames_out: u64,
    /// 16 kHz samples waiting to fill a chunk.
    pending: Vec<f32>,
}

impl std::fmt::Debug for Converter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Converter")
            .field("channels", &self.channels)
            .field("in_rate", &self.in_rate)
            .field("resampling", &self.resampler.is_some())
            .field("frames_in", &self.frames_in)
            .field("frames_out", &self.frames_out)
            .finish_non_exhaustive()
    }
}

impl Converter {
    /// A converter for `channels` interleaved channels at `in_rate` Hz.
    pub(crate) fn new(in_rate: u32, channels: u16) -> Result<Self, AudioError> {
        if in_rate == 0 || channels == 0 {
            return Err(AudioError::Stream(format!(
                "the microphone reports {in_rate} Hz with {channels} channels"
            )));
        }
        let resampler = if in_rate == SAMPLE_RATE {
            None
        } else {
            // A fixed ratio suits the FFT resampler; ~20 ms of input per call (audio.md, rubato
            // table).
            let chunk_in = (in_rate as usize / 50).max(1);
            let rs = Fft::<f32>::new(
                in_rate as usize,
                SAMPLE_RATE as usize,
                chunk_in,
                1,
                FixedSync::Input,
            )
            .map_err(|e| AudioError::Stream(format!("cannot resample {in_rate} Hz: {e}")))?;
            Some(rs)
        };
        let (scratch, to_trim, mono_cap) = match &resampler {
            Some(rs) => (
                vec![0.0; rs.output_frames_max()],
                rs.output_delay(),
                rs.input_frames_max() * 4,
            ),
            None => (Vec::new(), 0, 0),
        };
        Ok(Self {
            channels: usize::from(channels),
            in_rate,
            resampler,
            carry: Vec::with_capacity(usize::from(channels)),
            mono: Vec::with_capacity(mono_cap),
            scratch,
            to_trim,
            frames_in: 0,
            frames_out: 0,
            pending: Vec::with_capacity(CHUNK_SAMPLES * 4),
        })
    }

    /// Adds interleaved device samples (any length; a split frame is carried over).
    pub(crate) fn push(&mut self, mut interleaved: &[f32]) -> Result<(), AudioError> {
        let ch = self.channels;
        let target = if self.resampler.is_some() {
            &mut self.mono
        } else {
            &mut self.pending
        };
        let before = target.len();
        if !self.carry.is_empty() {
            let take = (ch - self.carry.len()).min(interleaved.len());
            self.carry.extend_from_slice(&interleaved[..take]);
            interleaved = &interleaved[take..];
            if self.carry.len() == ch {
                downmix_into(&self.carry, ch, target);
                self.carry.clear();
            }
        }
        let whole = interleaved.len() - interleaved.len() % ch;
        downmix_into(&interleaved[..whole], ch, target);
        self.carry.extend_from_slice(&interleaved[whole..]);
        let added = (target.len() - before) as u64;
        self.frames_in += added;
        if self.resampler.is_none() {
            self.frames_out += added;
            return Ok(());
        }
        let mut used = 0;
        while let Some(rs) = &self.resampler {
            let need = rs.input_frames_next();
            if self.mono.len() - used < need {
                break;
            }
            self.run_resampler(used, need, false)?;
            used += need;
        }
        self.mono.drain(..used);
        Ok(())
    }

    /// Resamples `len` frames of `mono` from `start`; `partial` marks the stream's end, where
    /// `len` may be short (or zero, to push the delay out).
    fn run_resampler(&mut self, start: usize, len: usize, partial: bool) -> Result<(), AudioError> {
        let Some(rs) = self.resampler.as_mut() else {
            return Ok(());
        };
        let src = &self.mono[start..start + len];
        let input = InterleavedSlice::new(src, 1, len)
            .map_err(|e| AudioError::Stream(format!("resampler input: {e:?}")))?;
        let capacity = self.scratch.len();
        let mut output = InterleavedSlice::new_mut(&mut self.scratch[..], 1, capacity)
            .map_err(|e| AudioError::Stream(format!("resampler output: {e:?}")))?;
        let indexing = partial.then(|| Indexing::new().partial_len(len));
        let (_, written) = rs
            .process_into_buffer(&input, &mut output, indexing.as_ref())
            .map_err(|e| AudioError::Stream(format!("resampling failed: {e}")))?;
        let skip = self.to_trim.min(written);
        self.to_trim -= skip;
        self.pending.extend_from_slice(&self.scratch[skip..written]);
        self.frames_out += (written - skip) as u64;
        Ok(())
    }

    /// The next full chunk, if one is ready.
    pub(crate) fn next_chunk(&mut self) -> Option<AudioChunk> {
        if self.pending.len() < CHUNK_SAMPLES {
            return None;
        }
        let samples: Vec<f32> = self.pending.drain(..CHUNK_SAMPLES).collect();
        Some(chunk_of(samples))
    }

    /// Ends the stream: resamples what is left, pushes the resampler's tail out and trims the
    /// output to the input's length at 16 kHz. Then `next_chunk` and `rest` hand it out.
    pub(crate) fn finish(&mut self) -> Result<(), AudioError> {
        self.carry.clear();
        if self.resampler.is_none() {
            return Ok(());
        }
        let expected = (self.frames_in * u64::from(SAMPLE_RATE)).div_ceil(u64::from(self.in_rate));
        let left = self.mono.len();
        if left > 0 {
            self.run_resampler(0, left, true)?;
            self.mono.clear();
        }
        // Each zero-input call yields at least one FFT block, so this ends quickly.
        let mut guard = 0;
        while self.frames_out < expected && guard < 64 {
            self.run_resampler(0, 0, true)?;
            guard += 1;
        }
        if self.frames_out > expected {
            let excess = usize::try_from(self.frames_out - expected).unwrap_or(usize::MAX);
            let keep = self.pending.len().saturating_sub(excess);
            self.pending.truncate(keep);
            self.frames_out = expected;
        }
        Ok(())
    }

    /// Whatever is left after the full chunks, as one short chunk.
    pub(crate) fn rest(&mut self) -> Option<AudioChunk> {
        if self.pending.is_empty() {
            return None;
        }
        Some(chunk_of(std::mem::take(&mut self.pending)))
    }
}

fn chunk_of(samples: Vec<f32>) -> AudioChunk {
    let level = rms(&samples);
    AudioChunk { samples, level }
}

/// Keep capturing (the initial state).
pub(crate) const RUN: u8 = 0;
/// Stop after sending everything, the resampler's tail included.
pub(crate) const FLUSH: u8 = 1;
/// Stop now and send nothing more.
pub(crate) const DISCARD: u8 = 2;

/// State shared by the callback, the worker and `MicCapture`.
#[derive(Debug)]
pub(crate) struct Shared {
    /// `RUN`, `FLUSH` or `DISCARD`.
    pub(crate) state: AtomicU8,
    /// Device samples (all channels) dropped because the ring was full.
    pub(crate) dropped: AtomicU64,
    /// Why the capture ended on its own; written by the worker only.
    pub(crate) failure: Mutex<Option<AudioError>>,
    /// The newest chunk's RMS as `f32` bits, written as it is cut, before it waits in the
    /// channel: the overlay's meter reads it while the receiver is busy.
    pub(crate) level: AtomicU32,
    /// Whether the device has delivered anything yet.
    pub(crate) delivers: AtomicBool,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            state: AtomicU8::new(RUN),
            dropped: AtomicU64::new(0),
            failure: Mutex::new(None),
            level: AtomicU32::new(0.0_f32.to_bits()),
            delivers: AtomicBool::new(false),
        }
    }
}

/// The `utter-mic` worker: reads the ring, converts, and sends chunks to the consumer.
#[derive(Debug)]
pub(crate) struct Worker {
    pub(crate) samples: Consumer<f32>,
    pub(crate) errors: Consumer<cpal::Error>,
    pub(crate) converter: Converter,
    pub(crate) shared: Arc<Shared>,
    pub(crate) tx: SyncSender<AudioChunk>,
    pub(crate) device: String,
}

/// Why [`Worker::pump`] returned.
enum End {
    /// A flush was asked for.
    Stop,
    /// The stream reported a fatal error.
    Fault(cpal::Error),
    /// A discard was asked for, or the receiver is gone.
    Discard,
    /// Converting the samples failed.
    Failed(AudioError),
}

impl Worker {
    /// The `utter-mic` thread's loop: drain, convert, send, until stopped or the stream fails.
    pub(crate) fn run(mut self) {
        let flush = match self.pump() {
            End::Stop => true,
            End::Fault(e) => {
                tracing::warn!(device = %self.device, kind = ?e.kind(), "microphone stopped: {e}");
                self.set_failure(fault_to_error(&e));
                // What arrived before the fault still counts.
                match self.drain() {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::error!(device = %self.device, "microphone capture failed: {e}");
                        false
                    }
                }
            }
            End::Failed(e) => {
                tracing::error!(device = %self.device, "microphone capture failed: {e}");
                self.set_failure(e);
                false
            }
            End::Discard => false,
        };
        if flush {
            self.flush();
        }
        let dropped = self.shared.dropped.load(Ordering::Relaxed);
        if dropped > 0 {
            tracing::warn!(device = %self.device, dropped, "microphone samples dropped, ring full");
        }
        tracing::debug!(device = %self.device, "microphone worker ended");
        // `self.tx` drops here, which closes the channel.
    }

    /// Sends everything left, the resampler's tail included.
    fn flush(&mut self) {
        if let Err(e) = self.converter.finish() {
            tracing::error!(device = %self.device, "microphone flush failed: {e}");
            self.set_failure(e);
            return;
        }
        while let Some(chunk) = self.converter.next_chunk() {
            if self.send(chunk).is_err() {
                return;
            }
        }
        if let Some(chunk) = self.converter.rest() {
            let _ = self.send(chunk);
        }
    }

    /// Moves samples from the ring to the channel until stopped or the stream fails.
    fn pump(&mut self) -> End {
        loop {
            // Read before draining: a stop is set after the stream is gone, so the drain that
            // follows sees every sample.
            let state = self.shared.state.load(Ordering::Acquire);
            if state == DISCARD {
                return End::Discard;
            }
            if let Err(e) = self.drain() {
                return End::Failed(e);
            }
            while let Some(chunk) = self.converter.next_chunk() {
                if self.send(chunk).is_err() {
                    return End::Discard;
                }
            }
            while let Ok(e) = self.errors.pop() {
                match e.kind() {
                    ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {
                        tracing::debug!(device = %self.device, kind = ?e.kind(), "microphone: {e}");
                    }
                    _ => return End::Fault(e),
                }
            }
            if state == FLUSH {
                return End::Stop;
            }
            thread::park_timeout(POLL);
        }
    }

    /// Converts every sample now in the ring.
    fn drain(&mut self) -> Result<(), AudioError> {
        let n = self.samples.slots();
        if n == 0 {
            return Ok(());
        }
        if let Ok(chunk) = self.samples.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            self.converter.push(a)?;
            self.converter.push(b)?;
            chunk.commit_all();
        }
        Ok(())
    }

    /// Sends `chunk`, waiting while the channel is full; `Err` when the receiver is gone or a
    /// discard was asked for.
    fn send(&self, mut chunk: AudioChunk) -> Result<(), ()> {
        self.shared
            .level
            .store(chunk.level.to_bits(), Ordering::Relaxed);
        loop {
            match self.tx.try_send(chunk) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(_)) => return Err(()),
                Err(TrySendError::Full(c)) => {
                    if self.shared.state.load(Ordering::Acquire) == DISCARD {
                        return Err(());
                    }
                    chunk = c;
                    thread::park_timeout(POLL);
                }
            }
        }
    }

    fn set_failure(&self, e: AudioError) {
        if let Ok(mut slot) = self.shared.failure.lock() {
            slot.get_or_insert(e);
        }
    }
}

/// The `AudioError` for a stream fault.
pub(crate) fn fault_to_error(e: &cpal::Error) -> AudioError {
    match e.kind() {
        ErrorKind::PermissionDenied => AudioError::PermissionDenied,
        _ => AudioError::Stream(e.to_string()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;
    use std::f32::consts::TAU;
    use std::sync::mpsc::{Receiver, sync_channel};

    fn sine(freq: f32, rate: u32, secs: f32, amp: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        (0..n)
            .map(|i| amp * (TAU * freq * i as f32 / rate as f32).sin())
            .collect()
    }

    /// 200 Hz to 3 kHz over `secs`, amplitude 0.5.
    fn chirp(rate: u32, secs: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        let k = (3000.0 - 200.0) / secs;
        (0..n)
            .map(|i| {
                let t = i as f32 / rate as f32;
                0.5 * (TAU * (200.0 * t + 0.5 * k * t * t)).sin()
            })
            .collect()
    }

    fn interleave(channels: &[Vec<f32>]) -> Vec<f32> {
        let frames = channels[0].len();
        (0..frames)
            .flat_map(|i| channels.iter().map(move |c| c[i]))
            .collect()
    }

    /// Runs `input` through the ring and the worker as a device would deliver it, in
    /// `block`-frame callbacks, then stops with a flush; returns every chunk and the shared state.
    fn capture(
        input: &[f32],
        rate: u32,
        channels: u16,
        block: usize,
    ) -> (Vec<AudioChunk>, Arc<Shared>) {
        let ch = usize::from(channels);
        let (mut producer, mut consumer) = RingBuffer::<f32>::new(rate as usize * 2 * ch);
        prefault(&mut producer, &mut consumer);
        let (_err_tx, errors) = RingBuffer::<cpal::Error>::new(4);
        let shared = Arc::new(Shared::default());
        let (tx, rx) = sync_channel(16);
        let converter = Converter::new(rate, channels).unwrap();
        let worker = Worker {
            samples: consumer,
            errors,
            converter,
            shared: Arc::clone(&shared),
            tx,
            device: "test".into(),
        };
        let handle = thread::spawn(move || worker.run());
        let collector = thread::spawn(move || rx.iter().collect::<Vec<_>>());
        for piece in input.chunks(block * ch) {
            while producer.slots() < piece.len() {
                thread::sleep(Duration::from_millis(1));
            }
            write_frames(piece, &mut producer, &shared.dropped);
        }
        shared.state.store(FLUSH, Ordering::Release);
        handle.thread().unpark();
        handle.join().unwrap();
        (collector.join().unwrap(), shared)
    }

    fn joined(chunks: &[AudioChunk]) -> Vec<f32> {
        chunks
            .iter()
            .flat_map(|c| c.samples.iter().copied())
            .collect()
    }

    fn zero_crossings(x: &[f32]) -> usize {
        x.windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count()
    }

    /// The lag (in samples, within ±`max`) that best lines `x` up with `reference`.
    fn best_lag(x: &[f32], reference: &[f32], max: isize) -> isize {
        let range = 2000..14000;
        let err = |lag: isize| -> f32 {
            range
                .clone()
                .map(|i| {
                    let j = (i as isize + lag) as usize;
                    (x[j] - reference[i]).powi(2)
                })
                .sum()
        };
        (-max..=max)
            .min_by(|a, b| err(*a).total_cmp(&err(*b)))
            .unwrap()
    }

    #[test]
    fn downmix_one_channel_is_a_copy() {
        let mut out = Vec::new();
        downmix_into(&[0.1, -0.2, 0.3], 1, &mut out);
        assert_eq!(out, vec![0.1, -0.2, 0.3]);
    }

    #[test]
    fn downmix_two_channels_keeps_both() {
        // 440 Hz left, 880 Hz right, half amplitude each (audio.md, "Pitfalls").
        let left = sine(440.0, 48_000, 0.1, 0.5);
        let right = sine(880.0, 48_000, 0.1, 0.5);
        let mut out = Vec::new();
        downmix_into(&interleave(&[left.clone(), right.clone()]), 2, &mut out);
        assert_eq!(out.len(), left.len());
        for i in 0..out.len() {
            assert!((out[i] - (left[i] + right[i]) / 2.0).abs() < 1e-6);
        }
    }

    #[test]
    fn downmix_six_channels_averages() {
        let frame = [0.6, 0.0, 0.0, 0.0, 0.0, 0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6];
        let mut out = Vec::new();
        downmix_into(&frame, 6, &mut out);
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.1).abs() < 1e-6);
        assert!((out[1] - 0.35).abs() < 1e-6);
    }

    #[test]
    fn rms_of_known_signals() {
        assert_eq!(rms(&[]), 0.0);
        assert!((rms(&[0.5; 100]) - 0.5).abs() < 1e-6);
        let s = sine(1000.0, 16_000, 1.0, 0.5);
        assert!((rms(&s) - 0.5 / 2f32.sqrt()).abs() < 1e-3);
        assert_eq!(rms(&[2.0, -2.0]), 1.0);
    }

    #[test]
    fn callback_converts_every_format_to_f32() {
        let (mut p, mut c) = RingBuffer::<f32>::new(16);
        let dropped = AtomicU64::new(0);
        write_frames(&[i16::MIN, 0, i16::MAX / 2], &mut p, &dropped);
        write_frames(&[0u8, 128, 192], &mut p, &dropped);
        write_frames(&[cpal::I24::new(1 << 22).unwrap()], &mut p, &dropped);
        write_frames(&[0.25f64], &mut p, &dropped);
        let got: Vec<f32> = std::iter::from_fn(|| c.pop().ok()).collect();
        let want = [-1.0, 0.0, 0.5, -1.0, 0.0, 0.5, 0.5, 0.25];
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-3, "{got:?}");
        }
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_full_ring_drops_whole_cycles_and_counts_them() {
        let (mut p, mut c) = RingBuffer::<f32>::new(8);
        let dropped = AtomicU64::new(0);
        write_frames(&[0.1f32; 6], &mut p, &dropped);
        write_frames(&[0.2f32; 6], &mut p, &dropped);
        assert_eq!(dropped.load(Ordering::Relaxed), 6);
        assert_eq!(c.slots(), 6);
        assert!(std::iter::from_fn(|| c.pop().ok()).all(|s| s == 0.1));
    }

    fn check_resampled(rate: u32, channels: u16, block: usize) {
        let secs = 1.0;
        let freq = 440.0;
        let mono = sine(freq, rate, secs, 0.5);
        let input = interleave(&vec![mono.clone(); usize::from(channels)]);
        let (chunks, shared) = capture(&input, rate, channels, block);
        assert_eq!(shared.dropped.load(Ordering::Relaxed), 0);
        let out = joined(&chunks);

        // Length: the input's length at 16 kHz, so within one chunk of it.
        let expected = (mono.len() as u64 * 16_000).div_ceil(u64::from(rate)) as usize;
        assert!(
            out.len().abs_diff(expected) <= CHUNK_SAMPLES,
            "{rate} Hz: {} samples, expected {expected}",
            out.len()
        );
        assert!(
            chunks[..chunks.len() - 1]
                .iter()
                .all(|c| c.samples.len() == CHUNK_SAMPLES)
        );

        // Frequency: 880 crossings a second for 440 Hz.
        let crossings = zero_crossings(&out[800..15_200]) as f32 / 0.9;
        assert!(
            (crossings - 2.0 * freq).abs() < 4.0,
            "{rate} Hz: {crossings} crossings/s"
        );

        // No start-up delay left in: a chirp (not periodic, unlike the sine) lines up with an
        // ideal 16 kHz one. Rubato's delay is whole output frames, so up to half a sample stays.
        let sweep = chirp(rate, secs);
        let input = interleave(&vec![sweep; usize::from(channels)]);
        let swept = joined(&capture(&input, rate, channels, block).0);
        let lag = best_lag(&swept, &chirp(16_000, secs), 128);
        assert!(lag.abs() <= 1, "{rate} Hz: output lags by {lag} samples");

        // Level of a steady 0.5 sine.
        let mid = &chunks[10..chunks.len() - 10];
        assert!(mid.iter().all(|c| (c.level - 0.3536).abs() < 0.01));
    }

    #[test]
    fn resamples_48k_stereo_to_16k() {
        check_resampled(48_000, 2, 480);
    }

    #[test]
    fn resamples_44_1k_mono_to_16k() {
        check_resampled(44_100, 1, 512);
    }

    #[test]
    fn passes_16k_through() {
        check_resampled(16_000, 1, 160);
    }

    #[test]
    fn resamples_with_odd_block_sizes() {
        check_resampled(48_000, 6, 333);
    }

    #[test]
    fn converter_carries_split_frames() {
        let mut conv = Converter::new(16_000, 2).unwrap();
        conv.push(&[0.2, 0.4, 0.6]).unwrap();
        conv.push(&[0.8]).unwrap();
        conv.finish().unwrap();
        let rest = conv.rest().unwrap();
        assert_eq!(rest.samples.len(), 2);
        assert!((rest.samples[0] - 0.3).abs() < 1e-6 && (rest.samples[1] - 0.7).abs() < 1e-6);
    }

    #[test]
    fn a_lost_device_sends_what_it_has_and_closes() {
        let (mut producer, consumer) = RingBuffer::<f32>::new(96_000);
        let (mut err_tx, errors) = RingBuffer::<cpal::Error>::new(4);
        let shared = Arc::new(Shared::default());
        let (tx, rx): (_, Receiver<AudioChunk>) = sync_channel(64);
        let worker = Worker {
            samples: consumer,
            errors,
            converter: Converter::new(48_000, 1).unwrap(),
            shared: Arc::clone(&shared),
            tx,
            device: "test".into(),
        };
        write_frames(
            &sine(440.0, 48_000, 0.25, 0.5),
            &mut producer,
            &shared.dropped,
        );
        err_tx.push(cpal::Error::new(ErrorKind::Xrun)).unwrap();
        err_tx
            .push(cpal::Error::new(ErrorKind::DeviceNotAvailable))
            .unwrap();
        let handle = thread::spawn(move || worker.run());
        let chunks: Vec<AudioChunk> = rx.iter().collect();
        handle.join().unwrap();
        assert_eq!(joined(&chunks).len(), 4_000);
        let failure = shared.failure.lock().unwrap().take();
        assert!(
            matches!(failure, Some(AudioError::Stream(_))),
            "{failure:?}"
        );
        assert_eq!(shared.state.load(Ordering::Relaxed), RUN);
    }

    #[test]
    fn permission_faults_map_to_permission_denied() {
        let e = cpal::Error::new(ErrorKind::PermissionDenied);
        assert!(matches!(fault_to_error(&e), AudioError::PermissionDenied));
    }

    #[test]
    fn discard_sends_nothing_more() {
        let (mut producer, consumer) = RingBuffer::<f32>::new(96_000);
        let (_err_tx, errors) = RingBuffer::<cpal::Error>::new(4);
        let shared = Arc::new(Shared::default());
        let (tx, rx) = sync_channel(64);
        let worker = Worker {
            samples: consumer,
            errors,
            converter: Converter::new(48_000, 1).unwrap(),
            shared: Arc::clone(&shared),
            tx,
            device: "test".into(),
        };
        write_frames(&[0.1f32; 4_800], &mut producer, &shared.dropped);
        shared.state.store(DISCARD, Ordering::Release);
        thread::spawn(move || worker.run()).join().unwrap();
        assert_eq!(rx.iter().count(), 0);
    }
}
