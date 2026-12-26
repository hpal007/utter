//! One clock for both halves of a call: where each captured buffer sits on it, the rate a
//! device really delivers, and which speaker audio the echo canceller pairs with each mic frame.

use std::collections::VecDeque;

/// Places one half's captured buffers on the meeting's clock as the silence to write before
/// each, so sample *n* of either half is the same instant. Sample zero is
/// `origin`; gaps come from the device sample count within a capture and from the host clock
/// across captures. The half is also held to the host clock as a whole: lost cycles too short
/// to be a gap, and a device clock that runs slow or fast, add up until the half is
/// [`DRIFT_TOLERANCE`](Self::DRIFT_TOLERANCE) off, and it is then filled or trimmed back.
#[derive(Debug, Clone, PartialEq)]
pub struct HalfTimeline {
    rate: f64,
    origin: f64,
    expected_host: Option<f64>,
    expected_sample_time: Option<f64>,
    carry: f64,
    started: bool,
    /// Seconds of the half placed so far: its padding, fills and buffers, less what was
    /// trimmed.
    placed: f64,
    /// The last buffer came after a jump of its own, not only after drift.
    dropped_out: bool,
}

/// The silence to write before a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fill {
    None,
    /// The half's first buffer: this much silence first, from sample zero to when the capture
    /// began.
    Start(usize),
    /// Audio that never arrived: this much silence before the buffer.
    Gap(usize),
    /// The half ran ahead of the host clock, its device's clock fast: this many of the samples
    /// that come next are left out.
    Ahead(usize),
}

impl HalfTimeline {
    /// Host-clock differences under this are the clock's own jitter.
    pub const HOST_TOLERANCE: f64 = 0.015;
    /// Device sample-count jumps under this are rounding.
    pub const SAMPLE_TOLERANCE: f64 = 0.001;
    /// How far the half may drift from the host clock before it is filled or trimmed: well
    /// over the clock's jitter, so only what adds up reaches it.
    pub const DRIFT_TOLERANCE: f64 = 0.040;

    /// A timeline at `rate` (16 kHz) whose sample zero is host second `origin`.
    pub fn new(rate: f64, origin: f64) -> Self {
        Self {
            rate,
            origin,
            expected_host: None,
            expected_sample_time: None,
            carry: 0.0,
            started: false,
            placed: 0.0,
            dropped_out: false,
        }
    }

    /// The half's rate.
    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Host seconds of sample zero.
    pub fn origin(&self) -> f64 {
        self.origin
    }

    /// Whether the first buffer has been placed.
    pub fn started(&self) -> bool {
        self.started
    }

    /// Whether the last buffer placed came after audio that never arrived: a jump in its
    /// sample count or its host time, not the drift the half was held back from.
    pub fn dropped_out(&self) -> bool {
        self.dropped_out
    }

    /// Places a buffer of `frames` at `device_rate`, whose first frame the host clock stamped
    /// `host` and the device `sample_time` (either may be unknown).
    pub fn place(
        &mut self,
        host: Option<f64>,
        sample_time: Option<f64>,
        frames: usize,
        device_rate: f64,
    ) -> Fill {
        let duration = if device_rate > 0.0 {
            frames as f64 / device_rate
        } else {
            0.0
        };
        let fill = self.fill(host, sample_time, device_rate);
        self.placed += duration;
        if let Some(host) = host {
            self.expected_host = Some(host + duration);
        } else if let Some(expected) = self.expected_host {
            self.expected_host = Some(expected + duration);
        }
        self.expected_sample_time = sample_time.map(|t| t + frames as f64);
        fill
    }

    fn fill(&mut self, host: Option<f64>, sample_time: Option<f64>, device_rate: f64) -> Fill {
        self.dropped_out = false;
        if !self.started {
            self.started = true;
            return match host {
                Some(host) => {
                    self.placed = (host - self.origin).max(0.0);
                    Fill::Start(self.samples(host - self.origin))
                }
                None => Fill::Start(0),
            };
        }
        let mut missing = 0.0;
        if let (Some(sample_time), Some(expected), true) =
            (sample_time, self.expected_sample_time, device_rate > 0.0)
        {
            let jump = (sample_time - expected) / device_rate;
            if jump >= Self::SAMPLE_TOLERANCE {
                missing = jump;
            }
        } else if let (Some(host), Some(expected)) = (host, self.expected_host) {
            let jump = host - expected;
            if jump >= Self::HOST_TOLERANCE {
                missing = jump;
            }
        }
        self.dropped_out = missing > 0.0;
        // The half as a whole against the host clock: what the buffer-to-buffer checks let
        // through, a cycle at a time or a device clock's drift.
        if let Some(host) = host {
            let behind = host - self.origin - (self.placed + missing);
            if behind >= Self::DRIFT_TOLERANCE {
                missing += behind;
            } else if missing <= 0.0 && behind <= -Self::DRIFT_TOLERANCE {
                let count = (-behind * self.rate).round() as usize;
                self.placed -= count as f64 / self.rate;
                return Fill::Ahead(count);
            }
        }
        if missing <= 0.0 {
            return Fill::None;
        }
        self.placed += missing;
        match self.samples(missing) {
            0 => Fill::None,
            count => Fill::Gap(count),
        }
    }

    /// A new capture begins: its sample count starts again, so the next buffer is placed by
    /// the host clock.
    pub fn restart(&mut self) {
        self.expected_sample_time = None;
    }

    /// `seconds` as whole samples, the fraction carried into the next call.
    fn samples(&mut self, seconds: f64) -> usize {
        let exact = seconds.max(0.0) * self.rate + self.carry;
        // `f64::round` rounds half away from zero.
        let whole = exact.round().max(0.0);
        self.carry = exact - whole;
        whole as usize
    }
}

/// Measures the rate a capture really delivers against the host clock, from the device's
/// sample count when there is one. Two windows in a row must find the same wrong rate, so one
/// window that a switch or a stall spoiled is not taken for the device's rate.
#[derive(Debug, Clone, PartialEq)]
pub struct DeliveredRate {
    expected: f64,
    start_host: Option<f64>,
    start_sample_time: Option<f64>,
    frames: usize,
    /// The wrong rate the last window found, waiting for the next to agree.
    suspect: Option<f64>,
}

impl DeliveredRate {
    /// Seconds of host time one measurement spans.
    pub const WINDOW: f64 = 2.0;
    /// A measured rate this far off `expected` is a wrong one.
    pub const TOLERANCE: f64 = 0.05;
    /// The rates a device runs at; a measurement is snapped to the nearest.
    pub const STANDARD_RATES: [f64; 10] = [
        8_000.0, 11_025.0, 16_000.0, 22_050.0, 24_000.0, 32_000.0, 44_100.0, 48_000.0, 88_200.0,
        96_000.0,
    ];

    /// A measurement of a capture built for `expected`.
    pub fn new(expected: f64) -> Self {
        Self {
            expected,
            start_host: None,
            start_sample_time: None,
            frames: 0,
            suspect: None,
        }
    }

    /// The rate the capture was built for.
    pub fn expected(&self) -> f64 {
        self.expected
    }

    /// Takes one buffer; returns the standard rate the device runs at when two windows in a row
    /// show it is not `expected`, and starts a new window either way.
    pub fn observe(
        &mut self,
        host: Option<f64>,
        sample_time: Option<f64>,
        frames: usize,
    ) -> Option<f64> {
        let host = host?;
        let Some(start) = self.start_host else {
            self.begin(host, sample_time, frames);
            return None;
        };
        let elapsed = host - start;
        if elapsed < Self::WINDOW {
            self.frames += frames;
            return None;
        }
        let delivered = match (sample_time, self.start_sample_time) {
            (Some(now), Some(then)) => now - then,
            _ => self.frames as f64,
        };
        self.begin(host, sample_time, frames);
        let found = Self::mismatch(delivered / elapsed, self.expected);
        let agreed = found.is_some() && found == self.suspect;
        self.suspect = if agreed { None } else { found };
        found.filter(|_| agreed)
    }

    /// Audio the capture delivered was lost before it was counted (a full ring, a packet too
    /// large, a gap in its stamps): a window counted by frames alone would read slow, so it
    /// starts again. A window on the device's sample count is not spoiled by it.
    pub fn dropout(&mut self) {
        if self.start_sample_time.is_none() {
            self.start_host = None;
            self.suspect = None;
        }
    }

    /// The standard rate nearest `measured`, when that is more than the tolerance off
    /// `expected` and within half of it of `measured`.
    pub fn mismatch(measured: f64, expected: f64) -> Option<f64> {
        if !(expected > 0.0
            && measured > 0.0
            && (measured / expected - 1.0).abs() > Self::TOLERANCE)
        {
            return None;
        }
        // The first of equally near rates.
        let mut nearest = Self::STANDARD_RATES[0];
        for rate in Self::STANDARD_RATES {
            if (rate - measured).abs() < (nearest - measured).abs() {
                nearest = rate;
            }
        }
        let close = (measured / nearest - 1.0).abs() <= Self::TOLERANCE / 2.0;
        (close && nearest != expected).then_some(nearest)
    }

    fn begin(&mut self, host: f64, sample_time: Option<f64>, frames: usize) {
        self.start_host = Some(host);
        self.start_sample_time = sample_time;
        self.frames = frames;
    }
}

/// The rate a new capture delivers, read from its first half second before any of it is placed,
/// so a device that reports one rate and delivers another (AirPods in a call: 48 kHz said, 24 kHz
/// delivered) is read at the right rate from its first sample. One short window is enough here,
/// where [`DeliveredRate`] wants two long ones: the capture's audio is held, not written, while
/// it is measured, and the later check still catches a window this one got wrong.
#[derive(Debug, Clone, PartialEq)]
pub struct FirstRate {
    expected: f64,
    start_host: Option<f64>,
    start_sample_time: Option<f64>,
    /// Frames delivered since the first buffer, up to the newest one's start.
    frames: usize,
    /// Host seconds from the first buffer to the newest one, and the frames delivered in them.
    elapsed: f64,
    delivered: f64,
}

impl FirstRate {
    /// Seconds of host time the measurement spans.
    pub const WINDOW: f64 = 0.5;
    /// Seconds a measurement cut short (the capture ended or went quiet) must span to be taken.
    pub const SHORTEST: f64 = 0.2;

    /// A measurement of a capture that reported `expected`.
    pub fn new(expected: f64) -> Self {
        Self {
            expected,
            start_host: None,
            start_sample_time: None,
            frames: 0,
            elapsed: 0.0,
            delivered: 0.0,
        }
    }

    /// Takes one buffer; once the window is spanned, returns the rate to read the capture at:
    /// the standard rate it delivers when that is clearly not `expected`, else `expected`.
    pub fn observe(
        &mut self,
        host: Option<f64>,
        sample_time: Option<f64>,
        frames: usize,
    ) -> Option<f64> {
        let host = host?;
        let Some(start) = self.start_host else {
            self.start_host = Some(host);
            self.start_sample_time = sample_time;
            self.frames = frames;
            return None;
        };
        self.elapsed = host - start;
        self.delivered = match (sample_time, self.start_sample_time) {
            (Some(now), Some(then)) => now - then,
            _ => self.frames as f64,
        };
        self.frames += frames;
        (self.elapsed >= Self::WINDOW).then(|| self.rate())
    }

    /// The rate from what was measured so far, when it spans at least
    /// [`SHORTEST`](Self::SHORTEST); for a capture that ends or goes quiet within the window.
    pub fn so_far(&self) -> Option<f64> {
        (self.elapsed >= Self::SHORTEST).then(|| self.rate())
    }

    /// Audio was lost before it was counted: a measurement by frames alone starts again.
    pub fn dropout(&mut self) {
        if self.start_sample_time.is_none() {
            self.start_host = None;
            self.elapsed = 0.0;
        }
    }

    fn rate(&self) -> f64 {
        if self.elapsed <= 0.0 {
            return self.expected;
        }
        DeliveredRate::mismatch(self.delivered / self.elapsed, self.expected)
            .unwrap_or(self.expected)
    }
}

/// Pairs each mic frame with the speaker frame at the same position on the meeting's clock, for
/// the echo canceller. Both halves come in order and without holes,
/// gaps filled with silence, so a position is a sample count from sample zero. Speaker audio
/// for mic already processed is dropped, never paired late; at most `speaker_limit` samples of
/// it wait ahead of the mic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EchoPairing {
    frame: usize,
    max_wait: usize,
    speaker_limit: usize,
    /// No far side is coming: the mic never waits.
    pub speaker_absent: bool,
    mic: Vec<i16>,
    mic_read: usize,
    mic_position: usize,
    speaker: Vec<i16>,
    speaker_read: usize,
    speaker_position: usize,
    /// The mic's filled-in silence not yet processed, as positions from and to.
    filled: VecDeque<(usize, usize)>,
}

/// One mic frame and the speaker frame at its position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    /// One whole frame; a last partial one is padded with silence.
    pub mic: Vec<i16>,
    /// The speaker frame at the same position, or `None` when there is none.
    pub speaker: Option<Vec<i16>>,
    /// How many of `mic`'s samples are real.
    pub count: usize,
    /// Every sample of it is silence filled in for mic audio that never came.
    pub filled: bool,
}

impl EchoPairing {
    /// Read samples are dropped once at least this many have been read and they are at least
    /// half of what is held.
    const COMPACT_AFTER: usize = 4_096;

    /// Pairs `frame`-sample frames; the mic waits at most `max_wait` samples for its speaker
    /// frame, and at most `speaker_limit` speaker samples wait ahead of the mic.
    pub fn new(frame: usize, max_wait: usize, speaker_limit: usize) -> Self {
        Self {
            frame,
            max_wait,
            speaker_limit,
            speaker_absent: false,
            mic: Vec::new(),
            mic_read: 0,
            mic_position: 0,
            speaker: Vec::new(),
            speaker_read: 0,
            speaker_position: 0,
            filled: VecDeque::new(),
        }
    }

    /// Samples per frame.
    pub fn frame(&self) -> usize {
        self.frame
    }

    /// Mic samples that may wait for their speaker frame before going without.
    pub fn max_wait(&self) -> usize {
        self.max_wait
    }

    /// The most speaker audio kept ahead of the mic.
    pub fn speaker_limit(&self) -> usize {
        self.speaker_limit
    }

    /// Position of the next mic sample to process.
    pub fn mic_position(&self) -> usize {
        self.mic_position
    }

    /// Position of the next speaker sample held.
    pub fn speaker_position(&self) -> usize {
        self.speaker_position
    }

    /// Mic samples held, not yet processed.
    pub fn pending_mic(&self) -> usize {
        self.mic.len() - self.mic_read
    }

    /// Speaker samples held, not yet paired or dropped.
    pub fn pending_speaker(&self) -> usize {
        self.speaker.len() - self.speaker_read
    }

    pub fn append_mic(&mut self, samples: &[i16]) {
        self.mic.extend_from_slice(samples);
    }

    /// `count` samples of silence for mic audio that never came; the frames made only of it
    /// come out `filled`.
    pub fn append_mic_silence(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        let from = self.mic_position + self.pending_mic();
        self.mic.resize(self.mic.len() + count, 0);
        match self.filled.back_mut() {
            Some((_, to)) if *to == from => *to += count,
            _ => self.filled.push_back((from, from + count)),
        }
    }

    pub fn append_speaker(&mut self, samples: &[i16]) {
        self.speaker.extend_from_slice(samples);
        let pending = self.pending_speaker();
        if pending > self.speaker_limit {
            let over = pending - self.speaker_limit;
            let whole_frames = over.div_ceil(self.frame) * self.frame;
            self.advance_speaker(pending.min(whole_frames));
        }
        self.compact();
    }

    /// The mic frames that can go now, in order, each with its speaker frame when there is one.
    /// `flush` takes everything left, the last partial frame padded.
    pub fn take(&mut self, flush: bool) -> Vec<Pair> {
        let mut pairs = Vec::new();
        while self.pending_mic() >= self.frame || (flush && self.pending_mic() > 0) {
            if self.speaker_position < self.mic_position {
                let behind = self.mic_position - self.speaker_position;
                self.advance_speaker(self.pending_speaker().min(behind));
            }
            let count = self.frame.min(self.pending_mic());
            let have_speaker =
                self.speaker_position == self.mic_position && self.pending_speaker() >= self.frame;
            let none_coming = self.speaker_absent || self.speaker_position > self.mic_position;
            if !(have_speaker || none_coming || flush || self.pending_mic() > self.max_wait) {
                break;
            }
            let mut mic = self.mic[self.mic_read..self.mic_read + count].to_vec();
            mic.resize(self.frame, 0);
            let speaker = have_speaker
                .then(|| self.speaker[self.speaker_read..self.speaker_read + self.frame].to_vec());
            if have_speaker {
                self.advance_speaker(self.frame);
            }
            while self
                .filled
                .front()
                .is_some_and(|(_, to)| *to <= self.mic_position)
            {
                self.filled.pop_front();
            }
            let filled = self.filled.front().is_some_and(|(from, to)| {
                *from <= self.mic_position && self.mic_position + count <= *to
            });
            self.mic_read += count;
            self.mic_position += count;
            pairs.push(Pair {
                mic,
                speaker,
                count,
                filled,
            });
        }
        self.compact();
        pairs
    }

    fn advance_speaker(&mut self, count: usize) {
        self.speaker_read += count;
        self.speaker_position += count;
    }

    /// Drops what has been read, now and then, so neither buffer only grows.
    fn compact(&mut self) {
        if self.mic_read >= Self::COMPACT_AFTER && self.mic_read * 2 >= self.mic.len() {
            self.mic.drain(..self.mic_read);
            self.mic_read = 0;
        }
        if self.speaker_read >= Self::COMPACT_AFTER && self.speaker_read * 2 >= self.speaker.len() {
            self.speaker.drain(..self.speaker_read);
            self.speaker_read = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 16_000.0;

    /// Each half is padded from sample zero to its first sample, so a tap that starts late
    /// lines up with the mic.
    #[test]
    fn start_padding_puts_both_halves_on_one_clock() {
        let origin = 100.0;
        let mut mic = HalfTimeline::new(RATE, origin);
        let mut tap = HalfTimeline::new(RATE, origin);
        // The mic's first sample 80 ms after Record, the tap's 2.5 s after.
        assert_eq!(mic.place(Some(100.08), None, 160, RATE), Fill::Start(1_280));
        assert_eq!(
            tap.place(Some(102.5), Some(0.0), 512, 48_000.0),
            Fill::Start(40_000)
        );
        // A first sample before sample zero is not padded backwards.
        let mut early = HalfTimeline::new(RATE, origin);
        assert_eq!(early.place(Some(99.9), None, 160, RATE), Fill::Start(0));
        // No host time at all: no padding, and the next buffer is contiguous.
        let mut blind = HalfTimeline::new(RATE, origin);
        assert_eq!(blind.place(None, None, 160, RATE), Fill::Start(0));
        assert_eq!(blind.place(None, None, 160, RATE), Fill::None);
    }

    /// Within one capture, a jump in the device's sample count is the audio dropped; a steady
    /// count is none, whatever the host clock does.
    #[test]
    fn dropped_cycles_are_found_by_sample_time() {
        let mut tap = HalfTimeline::new(RATE, 0.0);
        tap.place(Some(0.0), Some(1_000.0), 480, 48_000.0);
        // Contiguous, with host-clock jitter of 12 ms: nothing.
        assert_eq!(
            tap.place(Some(0.022), Some(1_480.0), 480, 48_000.0),
            Fill::None
        );
        // Two cycles (960 frames, 20 ms) skipped: 320 samples at 16 kHz.
        assert_eq!(
            tap.place(Some(0.050), Some(2_920.0), 480, 48_000.0),
            Fill::Gap(320)
        );
        // A sample count that runs back is never filled.
        assert_eq!(
            tap.place(Some(0.060), Some(3_000.0), 480, 48_000.0),
            Fill::None
        );
    }

    /// Across captures, and for the mic, the host clock finds the gap; jitter under 15 ms is
    /// not a gap.
    #[test]
    fn gaps_across_captures_are_found_by_host_time() {
        let mut tap = HalfTimeline::new(RATE, 0.0);
        tap.place(Some(1.0), Some(0.0), 480, 48_000.0);
        tap.place(Some(1.01), Some(480.0), 480, 48_000.0);
        // Rebuilt on another device: its sample count starts again at zero.
        tap.restart();
        assert_eq!(
            tap.place(Some(3.02), Some(0.0), 441, 44_100.0),
            Fill::Gap(32_000)
        );
        assert_eq!(
            tap.place(Some(3.03), Some(441.0), 441, 44_100.0),
            Fill::None
        );

        let mut mic = HalfTimeline::new(RATE, 0.0);
        mic.place(Some(0.5), None, 160, RATE);
        assert_eq!(mic.place(Some(0.522), None, 160, RATE), Fill::None);
        // 20 ms late: filled.
        assert_eq!(mic.place(Some(0.552), None, 160, RATE), Fill::Gap(320));
    }

    /// Fractions of a sample are carried, so many small fills do not drift.
    #[test]
    fn fills_carry_their_fractions() {
        let mut mic = HalfTimeline::new(RATE, 0.0);
        mic.place(Some(0.0), None, 0, RATE);
        let mut total = 0;
        let mut host = 0.0;
        for _ in 0..10 {
            host += 0.020_031_25;
            if let Fill::Gap(count) = mic.place(Some(host), None, 0, RATE) {
                total += count;
            }
        }
        assert_eq!(total, 3_205);
    }

    /// AirPods in a call: the tap says 48 kHz, the device counts 24,000 frames a second.
    /// Caught once two windows of two seconds agree, as 24 kHz.
    #[test]
    fn a_device_at_another_rate_is_caught() {
        let mut check = DeliveredRate::new(48_000.0);
        let mut found = None;
        let (mut host, mut sample_time) = (10.0, 0.0);
        for step in 0..500 {
            if let Some(rate) = check.observe(Some(host), Some(sample_time), 240) {
                found = Some(rate);
                assert!(step > 300, "after two windows, not one ({step})");
                break;
            }
            host += 0.01;
            sample_time += 240.0;
        }
        assert_eq!(found, Some(24_000.0));
        // Frames alone, no sample count, find the same.
        let mut blind = DeliveredRate::new(48_000.0);
        found = None;
        host = 0.0;
        for _ in 0..500 {
            if let Some(rate) = blind.observe(Some(host), None, 240) {
                found = Some(rate);
                break;
            }
            host += 0.01;
        }
        assert_eq!(found, Some(24_000.0));
        // A device at the rate it said: nothing, window after window.
        let mut steady = DeliveredRate::new(48_000.0);
        host = 0.0;
        sample_time = 0.0;
        for _ in 0..1_000 {
            assert_eq!(steady.observe(Some(host), Some(sample_time), 480), None);
            host += 0.01;
            sample_time += 480.0;
        }
    }

    /// AirPods in a call, the tap saying 48 kHz: half a second of its buffers reads 24 kHz, by the
    /// device's count or by frames alone; one at the rate it said reads that rate; one that ends
    /// early is read from what came, if enough did.
    #[test]
    fn a_new_capture_is_read_at_its_rate_within_half_a_second() {
        for counted in [true, false] {
            let mut first = FirstRate::new(48_000.0);
            let (mut host, mut sample_time) = (10.0, 0.0);
            let mut found = None;
            for step in 0..100 {
                let count = counted.then_some(sample_time);
                if let Some(rate) = first.observe(Some(host), count, 240) {
                    found = Some(rate);
                    assert!((50..=51).contains(&step), "at half a second ({step})");
                    break;
                }
                host += 0.01;
                sample_time += 240.0;
            }
            assert_eq!(found, Some(24_000.0), "counted {counted}");
        }
        let mut steady = FirstRate::new(48_000.0);
        let mut found = None;
        for step in 0..100 {
            let host = step as f64 * 0.01;
            found = found.or(steady.observe(Some(host), Some(step as f64 * 480.0), 480));
        }
        assert_eq!(found, Some(48_000.0));
        // A remembered 24 kHz that the output no longer delivers at.
        let mut back = FirstRate::new(24_000.0);
        for step in 0..30 {
            assert_eq!(back.observe(Some(step as f64 * 0.01), None, 480), None);
        }
        assert_eq!(back.so_far(), Some(48_000.0));
        let mut short = FirstRate::new(48_000.0);
        for step in 0..10 {
            short.observe(Some(step as f64 * 0.01), None, 240);
        }
        assert_eq!(short.so_far(), None, "a tenth of a second is too little");
    }

    /// Cycles the ring dropped still advance the device's sample count, so a dropout is never
    /// taken for a slow device; nor is a rate between standard ones.
    #[test]
    fn dropped_cycles_are_not_a_slow_device() {
        let mut check = DeliveredRate::new(48_000.0);
        let (mut host, mut sample_time) = (0.0, 0.0);
        for cycle in 0..500 {
            host += 0.01;
            sample_time += 480.0;
            if cycle % 3 == 0 {
                continue; // a third of the cycles never delivered
            }
            assert_eq!(check.observe(Some(host), Some(sample_time), 480), None);
        }
        assert_eq!(DeliveredRate::mismatch(47_500.0, 48_000.0), None);
        assert_eq!(DeliveredRate::mismatch(36_000.0, 48_000.0), None);
        assert_eq!(DeliveredRate::mismatch(16_100.0, 48_000.0), Some(16_000.0));
    }

    /// Thirty minutes in, one window reads 24 kHz (a profile switch, a stall): the next reads
    /// 48 kHz again, so nothing is acted on. Counted by frames alone, a window that lost audio
    /// is not measured at all.
    #[test]
    fn one_spoiled_window_is_not_a_wrong_rate() {
        let mut check = DeliveredRate::new(48_000.0);
        let mut host = 0.0;
        for step in 0..200_000 {
            // From 30 minutes, a window's worth of cycles comes at half the frames.
            let frames = if (180_000..180_200).contains(&step) {
                240
            } else {
                480
            };
            assert_eq!(check.observe(Some(host), None, frames), None, "{step}");
            host += 0.01;
        }
        // A third of the cycles lost from a full ring for a while: told, so never measured.
        let mut lossy = DeliveredRate::new(48_000.0);
        host = 0.0;
        for step in 0..1_000 {
            if step % 3 == 0 {
                lossy.dropout();
            } else {
                assert_eq!(lossy.observe(Some(host), None, 480), None, "{step}");
            }
            host += 0.01;
        }
    }

    /// A device clock 1 % slow, placed by the host clock: each buffer is a little late, never a
    /// gap of its own, and once the half is 40 ms behind it is filled back; 1 % fast, trimmed.
    #[test]
    fn the_half_is_held_to_the_host_clock() {
        let mut slow = HalfTimeline::new(RATE, 0.0);
        let mut filled = 0;
        let mut host = 0.0;
        for _ in 0..1_000 {
            match slow.place(Some(host), None, 160, RATE) {
                Fill::Gap(count) => filled += count,
                Fill::Start(_) | Fill::None => {}
                Fill::Ahead(_) => panic!("a slow device is never ahead"),
            }
            host += 0.0101;
        }
        // 1,000 buffers of 10 ms over 10.1 s: about 100 ms behind, filled back to within 40 ms.
        assert!((960..=1_600).contains(&filled), "{filled}");

        let mut fast = HalfTimeline::new(RATE, 0.0);
        let mut trimmed = 0;
        host = 0.0;
        for _ in 0..1_000 {
            match fast.place(Some(host), None, 160, RATE) {
                Fill::Ahead(count) => trimmed += count,
                Fill::Start(_) | Fill::None => {}
                Fill::Gap(_) => panic!("a fast device is never behind"),
            }
            host += 0.0099;
        }
        assert!((960..=1_600).contains(&trimmed), "{trimmed}");
    }

    fn frame(value: i16) -> Vec<i16> {
        vec![value; 4]
    }

    fn frames(values: &[i16]) -> Vec<i16> {
        values.iter().flat_map(|&v| frame(v)).collect()
    }

    #[test]
    fn echo_pairs_by_position() {
        let mut pairing = EchoPairing::new(4, 8, 32);
        pairing.append_speaker(&frames(&[1, 2]));
        pairing.append_mic(&frames(&[10, 20]));
        let pairs = pairing.take(false);
        assert_eq!(
            pairs.iter().map(|p| p.speaker.clone()).collect::<Vec<_>>(),
            vec![Some(frame(1)), Some(frame(2))]
        );
        assert_eq!(
            pairs.iter().map(|p| p.mic.clone()).collect::<Vec<_>>(),
            vec![frame(10), frame(20)]
        );
        assert_eq!(pairing.mic_position(), 8);
    }

    /// The mic waits for its speaker frame up to `max_wait`, then goes without; speaker audio
    /// that arrives for mic already processed is dropped, and pairing picks up again at the
    /// right position.
    #[test]
    fn a_late_speaker_is_dropped_not_paired_late() {
        let mut pairing = EchoPairing::new(4, 8, 32);
        pairing.append_mic(&frames(&[10, 20]));
        assert_eq!(pairing.take(false), vec![]);
        pairing.append_mic(&frame(30));
        let without = pairing.take(false);
        assert_eq!(
            without
                .iter()
                .map(|p| p.speaker.clone())
                .collect::<Vec<_>>(),
            vec![None]
        );
        assert_eq!(
            without.iter().map(|p| p.mic.clone()).collect::<Vec<_>>(),
            vec![frame(10)]
        );
        // Speaker frames for positions 0..11 arrive; the one for position 0 is late.
        pairing.append_speaker(&frames(&[1, 2, 3, 4]));
        pairing.append_mic(&frame(40));
        let paired = pairing.take(false);
        assert_eq!(
            paired.iter().map(|p| p.speaker.clone()).collect::<Vec<_>>(),
            vec![Some(frame(2)), Some(frame(3)), Some(frame(4))]
        );
        assert_eq!(
            paired.iter().map(|p| p.mic.clone()).collect::<Vec<_>>(),
            vec![frame(20), frame(30), frame(40)]
        );
    }

    /// A stalled mic cannot make the speaker queue grow: only the newest `speaker_limit`
    /// samples wait, and the mic frames whose reference went are processed at once.
    #[test]
    fn the_speaker_queue_is_capped() {
        let mut pairing = EchoPairing::new(4, 400, 8);
        pairing.append_speaker(&frames(&(1..=10).collect::<Vec<i16>>()));
        assert_eq!(pairing.pending_speaker(), 8);
        assert_eq!(pairing.speaker_position(), 32);
        pairing.append_mic(&frames(&[0; 9]));
        let pairs = pairing.take(false);
        assert_eq!(pairs.len(), 9);
        assert!(pairs[..8].iter().all(|p| p.speaker.is_none()));
        assert_eq!(pairs.last().and_then(|p| p.speaker.clone()), Some(frame(9)));
        // Many frames through: the buffers are compacted, positions carry on.
        for _ in 0..3_000 {
            pairing.append_speaker(&frame(5));
            pairing.append_mic(&frame(6));
            pairing.take(false);
        }
        assert_eq!(pairing.mic_position(), pairing.speaker_position());
        assert_eq!(pairing.pending_speaker(), 4);
    }

    /// Only frames made wholly of filled-in silence are marked, wherever the fill starts.
    #[test]
    fn filled_silence_is_marked_by_whole_frame() {
        let mut pairing = EchoPairing::new(4, 400, 32);
        pairing.speaker_absent = true;
        pairing.append_mic(&[1, 2]);
        pairing.append_mic_silence(6);
        pairing.append_mic_silence(3);
        pairing.append_mic(&[3, 4, 5, 6, 7, 8, 9]);
        let pairs = pairing.take(true);
        assert_eq!(
            pairs.iter().map(|p| p.filled).collect::<Vec<_>>(),
            [false, true, false, false, false]
        );
        assert_eq!(pairs[1].mic, [0; 4]);
        assert_eq!(pairs[2].mic, [0, 0, 0, 3]);
        pairing.append_mic_silence(2);
        assert!(pairing.take(true)[0].filled);
    }

    #[test]
    fn no_far_side_means_no_wait_and_flush_pads() {
        let mut pairing = EchoPairing::new(4, 400, 32);
        pairing.speaker_absent = true;
        let mut mic = frame(7);
        mic.extend([1, 2]);
        pairing.append_mic(&mic);
        assert_eq!(
            pairing
                .take(false)
                .into_iter()
                .map(|p| p.mic)
                .collect::<Vec<_>>(),
            vec![frame(7)]
        );
        let last = pairing.take(true);
        assert_eq!(
            last,
            vec![Pair {
                mic: vec![1, 2, 0, 0],
                speaker: None,
                count: 2,
                filled: false,
            }]
        );
        assert_eq!(pairing.pending_mic(), 0);
    }
}
