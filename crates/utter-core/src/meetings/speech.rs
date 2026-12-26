//! Where a half holds speech: the Silero VAD settings for the Speech stage and the live window,
//! and the segmentation that turns one speech probability per chunk into padded stretches of
//! speech, ported from FluidAudio's `VadManager+SpeechSegmentation.swift` and `VadTypes.swift`.
//! The live view follows the same start and end as audio comes in (`SpeechFollower`,
//! `SpeechChunks`).

/// Silero VAD as the meeting stages run it. The model, FluidAudio's `silero-vad-unified-256ms`,
/// runs Silero over `WINDOWS_PER_CHUNK` windows of `WINDOW_SAMPLES`, each with `CONTEXT_SAMPLES`
/// before it, and combines their probabilities by noisy-OR into one per chunk.
pub mod silero {
    /// Samples a second.
    pub const SAMPLE_RATE: usize = 16_000;
    /// The model reads 4,096 samples (256 ms at 16 kHz) at a time.
    pub const CHUNK_SAMPLES: usize = 4_096;
    /// Samples in one Silero window.
    pub const WINDOW_SAMPLES: usize = 512;
    /// Samples of the audio before a window that it also reads.
    pub const CONTEXT_SAMPLES: usize = 64;
    pub const WINDOWS_PER_CHUNK: usize = 8;
    /// A chunk at or above this is speech.
    pub const THRESHOLD: f32 = 0.85;
    /// How far below `THRESHOLD` the end of speech is judged.
    pub const NEGATIVE_OFFSET: f32 = 0.15;
    pub const MIN_SILENCE_SECONDS: f64 = 0.75;
    /// Each stretch takes this much either side.
    pub const PADDING_SECONDS: f64 = 0.1;
    /// A long stretch is split where the probability falls to this.
    pub const SPLIT_THRESHOLD: f32 = 0.7;
    /// The longest stretch before a split, in seconds.
    pub const MEASURED_MAX_SPEECH: f64 = 14.0;

    /// `THRESHOLD` less `NEGATIVE_OFFSET`, at least 0.01.
    pub fn negative_threshold() -> f32 {
        (THRESHOLD - NEGATIVE_OFFSET).max(0.01)
    }
}

/// The chance any of `window_probabilities` is speech: one less the chance none is.
pub fn noisy_or(window_probabilities: &[f32]) -> f32 {
    1.0 - window_probabilities
        .iter()
        .map(|p| 1.0 - p)
        .product::<f32>()
}

/// How probabilities become stretches of speech, FluidAudio's `VadSegmentationConfig`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentationConfig {
    /// Shorter stretches are dropped, in seconds.
    pub min_speech: f64,
    /// Speech ends after this long below the negative threshold, in seconds.
    pub min_silence: f64,
    /// Longer stretches are split, in seconds.
    pub max_speech: f64,
    /// Seconds added either side of each stretch.
    pub padding: f64,
    /// A split prefers a silence whose probability fell to this.
    pub split_threshold: f32,
    /// The negative threshold, when pinned; the entry threshold then follows from it.
    pub negative_threshold: Option<f32>,
    /// How far below the threshold the negative threshold is, when not pinned.
    pub negative_offset: f32,
    /// Silences longer than this, in seconds, are where a long stretch may be split.
    pub min_silence_at_max_speech: f64,
    /// With no silence under `split_threshold`, split at the longest rather than the last.
    pub use_max_possible_silence_at_max_speech: bool,
}

impl Default for SegmentationConfig {
    /// FluidAudio's defaults.
    fn default() -> Self {
        Self {
            min_speech: 0.15,
            min_silence: 0.75,
            max_speech: 14.0,
            padding: 0.1,
            split_threshold: 0.3,
            negative_threshold: None,
            negative_offset: 0.15,
            min_silence_at_max_speech: 0.098,
            use_max_possible_silence_at_max_speech: true,
        }
    }
}

impl SegmentationConfig {
    /// The Speech stage's settings: its Silero values over FluidAudio's defaults.
    pub fn utter() -> Self {
        Self {
            min_silence: silero::MIN_SILENCE_SECONDS,
            max_speech: silero::MEASURED_MAX_SPEECH,
            padding: silero::PADDING_SECONDS,
            split_threshold: silero::SPLIT_THRESHOLD,
            negative_offset: silero::NEGATIVE_OFFSET,
            ..Self::default()
        }
    }

    /// The threshold below which speech is ending, given the entry threshold.
    pub fn effective_negative_threshold(&self, base_threshold: f32) -> f32 {
        self.negative_threshold
            .unwrap_or((base_threshold - self.negative_offset).max(0.01))
    }
}

/// A stretch of speech, in seconds from the start of the half.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeechRegion {
    pub start: f64,
    pub end: f64,
}

/// Where `probabilities`, one per `silero::CHUNK_SAMPLES` chunk of `total_samples`, hold speech,
/// padded and split as `config` says, in seconds. `threshold` is the entry threshold unless
/// `config` pins the negative one (FluidAudio's `segmentSpeech(from:totalSamples:config:)`).
pub fn segment_speech(
    probabilities: &[f32],
    total_samples: usize,
    threshold: f32,
    config: &SegmentationConfig,
) -> Vec<SpeechRegion> {
    let rate = silero::SAMPLE_RATE as f64;
    speech_samples(probabilities, total_samples, threshold, config)
        .into_iter()
        .map(|range| SpeechRegion {
            start: range.start as f64 / rate,
            end: range.end as f64 / rate,
        })
        .collect()
}

/// The same stretches as `segment_speech`, as sample ranges.
pub fn speech_samples(
    probabilities: &[f32],
    total_samples: usize,
    threshold: f32,
    config: &SegmentationConfig,
) -> Vec<std::ops::Range<usize>> {
    if probabilities.is_empty() || total_samples == 0 {
        return Vec::new();
    }
    // A pinned negative threshold sets the entry threshold through the offset.
    let threshold = config.negative_threshold.map_or(threshold, |negative| {
        (negative + config.negative_offset).min(1.0)
    });
    let total = total_samples as i64;
    detect(probabilities, total, threshold, config)
        .into_iter()
        .map(|(start, end)| {
            let start = start.clamp(0, total);
            let end = end.min(total).max(start);
            start as usize..end as usize
        })
        .collect()
}

/// A silence inside speech where a long stretch may be split.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    start: i64,
    duration: i64,
    min_probability: f32,
}

/// The first of the longest candidates.
fn longest<'a>(candidates: impl Iterator<Item = &'a Candidate>) -> Option<Candidate> {
    let mut best: Option<Candidate> = None;
    for candidate in candidates {
        if best.is_none_or(|b| b.duration < candidate.duration) {
            best = Some(*candidate);
        }
    }
    best
}

/// FluidAudio's Silero-style state machine (`detectSpeechSampleRanges`), in samples.
fn detect(
    probabilities: &[f32],
    audio_length: i64,
    threshold: f32,
    config: &SegmentationConfig,
) -> Vec<(i64, i64)> {
    let rate = silero::SAMPLE_RATE as f64;
    let hop = silero::CHUNK_SAMPLES as i64;
    let window = silero::CHUNK_SAMPLES as i64;
    // `as` truncates toward zero, as FluidAudio's `Int(Double)` does.
    let min_speech = (config.min_speech * rate) as i64;
    let pad = (config.padding * rate) as i64;
    let max_speech = if config.max_speech.is_infinite() {
        i64::MAX
    } else {
        ((config.max_speech * rate) as i64 - window - 2 * pad).max(0)
    };
    let min_silence = (config.min_silence * rate) as i64;
    let min_silence_at_max_speech = (config.min_silence_at_max_speech * rate) as i64;
    let negative_threshold = config.effective_negative_threshold(threshold);

    let mut triggered = false;
    let mut current_start = 0_i64;
    let mut temp_end: Option<i64> = None;
    let mut temp_silence_min: Option<f32> = None;
    let mut possible_ends: Vec<Candidate> = Vec::new();
    let mut speeches: Vec<(i64, i64)> = Vec::new();

    let flush = |speeches: &mut Vec<(i64, i64)>, start: i64, end: i64| {
        if end > start && end - start >= min_speech {
            speeches.push((start, end.min(audio_length)));
        }
    };

    for (index, &prob) in probabilities.iter().enumerate() {
        let frame_start = index as i64 * hop;

        if prob >= threshold {
            if let Some(end) = temp_end {
                let silence = frame_start - end;
                if silence > min_silence_at_max_speech {
                    possible_ends.push(Candidate {
                        start: end,
                        duration: silence,
                        min_probability: temp_silence_min.unwrap_or(1.0),
                    });
                }
            }
            temp_end = None;
            temp_silence_min = None;
            if !triggered {
                triggered = true;
                current_start = frame_start;
                continue;
            }
        }

        if triggered && max_speech < i64::MAX && frame_start - current_start > max_speech {
            let below = longest(
                possible_ends
                    .iter()
                    .filter(|c| c.min_probability <= config.split_threshold),
            );
            let chosen = if possible_ends.is_empty() {
                None
            } else if below.is_some() {
                below
            } else if config.use_max_possible_silence_at_max_speech {
                longest(possible_ends.iter())
            } else {
                possible_ends.last().copied()
            };
            flush(
                &mut speeches,
                current_start,
                chosen.map_or(frame_start, |c| c.start),
            );
            match chosen {
                Some(split) if split.start + split.duration < frame_start => {
                    current_start = split.start + split.duration;
                    triggered = true;
                }
                _ => triggered = false,
            }
            possible_ends.clear();
            temp_end = None;
            temp_silence_min = None;
            if !triggered {
                continue;
            }
        }

        if prob < negative_threshold && triggered {
            let start_silence = *temp_end.get_or_insert(frame_start);
            temp_silence_min = Some(temp_silence_min.unwrap_or(prob).min(prob));
            if frame_start - start_silence >= min_silence {
                flush(&mut speeches, current_start, start_silence);
                triggered = false;
                temp_end = None;
                temp_silence_min = None;
                possible_ends.clear();
                continue;
            }
        }
    }

    if triggered {
        flush(&mut speeches, current_start, audio_length);
    }

    let count = speeches.len();
    for index in 0..count {
        if index == 0 {
            speeches[index].0 = (speeches[index].0 - pad).max(0);
        }
        if index + 1 < count {
            let silence = speeches[index + 1].0 - speeches[index].1;
            // Integer division truncates toward zero, as FluidAudio's does.
            let (end_pad, start_pad) = if silence < 2 * pad {
                (silence / 2, silence / 2)
            } else {
                (pad, pad)
            };
            speeches[index].1 = (speeches[index].1 + end_pad).min(audio_length);
            speeches[index + 1].0 = (speeches[index + 1].0 - start_pad).max(0);
        } else {
            speeches[index].1 = (speeches[index].1 + pad).min(audio_length);
        }
    }

    speeches
        .into_iter()
        .map(|(start, end)| {
            let start = start.clamp(0, audio_length);
            (start, end.min(audio_length).max(start))
        })
        .filter(|(start, end)| end > start)
        .collect()
}

/// Whether one side is speaking, followed a chunk at a time as its audio comes in, for the live
/// view. It is `detect`'s start and end without what needs the audio after a chunk
/// (padding, splits, the shortest stretch): speech starts at a chunk at the threshold, and ends
/// at a chunk below the negative threshold `MIN_SILENCE_SECONDS` after the first chunk below it
/// since the last chunk at the threshold. Until then the side is still speaking.
#[derive(Debug, Clone, Default)]
pub struct SpeechFollower {
    speaking: bool,
    /// Chunks followed so far.
    chunks: usize,
    /// The first chunk below the negative threshold since the last one at the threshold.
    quiet_from: Option<usize>,
}

impl SpeechFollower {
    /// Follows one more chunk, scored `probability`: whether the side is speaking in it.
    pub fn follow(&mut self, probability: f32) -> bool {
        let index = self.chunks;
        self.chunks += 1;
        if probability >= silero::THRESHOLD {
            self.speaking = true;
            self.quiet_from = None;
        } else if self.speaking && probability < silero::negative_threshold() {
            let from = *self.quiet_from.get_or_insert(index);
            // `as` truncates, as `detect`'s does.
            let min_silence = (silero::MIN_SILENCE_SECONDS * silero::SAMPLE_RATE as f64) as usize;
            if (index - from) * silero::CHUNK_SAMPLES >= min_silence {
                self.speaking = false;
                self.quiet_from = None;
            }
        }
        self.speaking
    }
}

/// One side's audio given back in whole Silero chunks, each with whether the side is speaking
/// in it, so what depends on speech is set before the chunk's audio is read. At most one chunk
/// (256 ms) waits.
#[derive(Debug, Clone, Default)]
pub struct SpeechChunks {
    follower: SpeechFollower,
    waiting: Vec<f32>,
}

impl SpeechChunks {
    /// Takes `samples` and gives back each chunk they complete, scored by `score`, with whether
    /// the side is speaking in it.
    pub fn push(
        &mut self,
        samples: &[f32],
        mut score: impl FnMut(&[f32]) -> f32,
    ) -> Vec<(bool, Vec<f32>)> {
        let mut ready = Vec::new();
        let mut rest = samples;
        while !rest.is_empty() {
            let room = silero::CHUNK_SAMPLES - self.waiting.len();
            let (taken, after) = rest.split_at(room.min(rest.len()));
            self.waiting.extend_from_slice(taken);
            rest = after;
            if self.waiting.len() == silero::CHUNK_SAMPLES {
                let chunk =
                    std::mem::replace(&mut self.waiting, Vec::with_capacity(silero::CHUNK_SAMPLES));
                let speaking = self.follower.follow(score(&chunk));
                ready.push((speaking, chunk));
            }
        }
        ready
    }

    /// What still waits, as a short chunk scored by `score`, with whether the side is speaking
    /// in it; none when nothing waits. It counts as a whole chunk from then on.
    pub fn flush(&mut self, mut score: impl FnMut(&[f32]) -> f32) -> Option<(bool, Vec<f32>)> {
        if self.waiting.is_empty() {
            return None;
        }
        let chunk = std::mem::take(&mut self.waiting);
        let speaking = self.follower.follow(score(&chunk));
        Some((speaking, chunk))
    }
}

#[cfg(test)]
mod tests {
    //! FluidAudio's `VadSegmentationTests.swift`, ported: each builds one probability per
    //! chunk, 0.95 for speech and 0.05 for silence, as its `makeVadResults` does.

    use super::*;

    const CHUNK_SECONDS: f64 = silero::CHUNK_SAMPLES as f64 / silero::SAMPLE_RATE as f64;

    /// FluidAudio's `makeVadResults`: the probabilities and the samples they cover.
    fn make(pattern: &[(bool, f64)]) -> (Vec<f32>, usize) {
        let mut probabilities = Vec::new();
        for &(active, seconds) in pattern {
            let chunks = (seconds / CHUNK_SECONDS).round().max(0.0) as usize;
            let p = if active { 0.95 } else { 0.05 };
            probabilities.extend(std::iter::repeat_n(p, chunks));
        }
        let total = probabilities.len() * silero::CHUNK_SAMPLES;
        (probabilities, total)
    }

    /// Segments with FluidAudio's default entry threshold, 0.85.
    fn segment(pattern: &[(bool, f64)], config: SegmentationConfig) -> Vec<SpeechRegion> {
        let (probabilities, total) = make(pattern);
        segment_speech(&probabilities, total, 0.85, &config)
    }

    fn duration(region: &SpeechRegion) -> f64 {
        region.end - region.start
    }

    fn with(change: impl FnOnce(&mut SegmentationConfig)) -> SegmentationConfig {
        let mut config = SegmentationConfig::default();
        change(&mut config);
        config
    }

    #[test]
    fn silence_produces_no_segments() {
        assert!(segment(&[(false, 2.0)], SegmentationConfig::default()).is_empty());
    }

    #[test]
    fn continuous_speech_produces_segment() {
        let segments = segment(&[(true, 5.0)], SegmentationConfig::default());
        assert_eq!(segments.len(), 1);
        let total: f64 = segments.iter().map(duration).sum();
        assert!(total > 5.0 * 0.9);
    }

    #[test]
    fn single_segment_amid_silence() {
        let config = with(|c| c.min_speech = 0.15);
        let segments = segment(&[(false, 1.0), (true, 3.0), (false, 1.0)], config);
        assert_eq!(segments.len(), 1);
        let d = duration(&segments[0]);
        assert!(d > 2.7 && d < 3.4, "{d}");
    }

    #[test]
    fn multiple_segments_separated_by_silence() {
        let config = with(|c| {
            c.min_speech = 0.15;
            c.min_silence = 0.75;
        });
        let pattern = [
            (false, 1.0),
            (true, 2.0),
            (false, 1.0),
            (true, 2.0),
            (false, 1.0),
        ];
        assert_eq!(segment(&pattern, config).len(), 2);
    }

    #[test]
    fn merging_within_min_silence() {
        let config = with(|c| {
            c.min_speech = 0.15;
            c.min_silence = 0.75;
        });
        let segments = segment(&[(true, 1.0), (false, 0.5), (true, 1.0)], config);
        assert_eq!(segments.len(), 1);
        // The merged segment holds the short silence between the runs.
        let d = duration(&segments[0]);
        assert!(d > 2.4 && d < 2.6, "{d}");
    }

    #[test]
    fn no_merging_beyond_min_silence() {
        let config = with(|c| {
            c.min_speech = 0.15;
            c.min_silence = 0.75;
        });
        let segments = segment(&[(true, 1.0), (false, 1.0), (true, 1.0)], config);
        assert_eq!(segments.len(), 2);
        for region in &segments {
            let d = duration(region);
            assert!(d > 0.9 && d < 1.3, "{d}");
        }
    }

    #[test]
    fn min_speech_duration_filter() {
        let config = with(|c| {
            c.min_speech = 0.5;
            c.min_silence = 0.75;
        });
        let pattern = [
            (true, 0.2),
            (false, 1.0),
            (true, 0.8),
            (false, 1.0),
            (true, 0.1),
        ];
        let segments = segment(&pattern, config);
        assert_eq!(segments.len(), 1);
        let d = duration(&segments[0]);
        assert!(d > 0.7 && d < 1.1, "{d}");
    }

    #[test]
    fn split_long_continuous_speech() {
        let config = with(|c| {
            c.min_speech = 0.15;
            c.max_speech = 15.0;
        });
        let segments = segment(&[(true, 30.0)], config);
        assert!(segments.len() >= 2);
        assert!(segments.iter().all(|r| duration(r) < 15.1));
    }

    #[test]
    fn max_speech_duration_enforcement() {
        let config = with(|c| {
            c.min_speech = 0.15;
            c.max_speech = 10.0;
        });
        let segments = segment(&[(true, 25.0)], config);
        assert!(segments.len() >= 3);
        assert!(segments.iter().all(|r| duration(r) < 10.1));
    }

    #[test]
    fn exactly_max_duration_segment() {
        let (probabilities, total) = make(&[(true, 5.0)]);
        let exact = CHUNK_SECONDS * probabilities.len() as f64;
        let config = with(|c| {
            c.min_speech = 0.15;
            c.max_speech = exact;
        });
        let segments = segment_speech(&probabilities, total, 0.85, &config);
        assert_eq!(segments.len(), 1);
        assert!((duration(&segments[0]) - exact).abs() <= CHUNK_SECONDS);
    }

    #[test]
    fn alternating_speech_silence() {
        let config = with(|c| {
            c.min_speech = 0.1;
            c.min_silence = 0.2;
        });
        let pattern: Vec<(bool, f64)> = (0..5).flat_map(|_| [(true, 0.3), (false, 0.3)]).collect();
        assert!(!segment(&pattern, config).is_empty());
    }

    #[test]
    fn custom_segmentation_config() {
        let config = with(|c| {
            c.min_speech = 1.0;
            c.min_silence = 2.0;
            c.max_speech = 8.0;
            c.padding = 0.2;
            c.split_threshold = 0.5;
        });
        let segments = segment(&[(true, 20.0)], config);
        assert!(segments.len() >= 3);
        assert!(segments.iter().all(|r| duration(r) < 8.1));
    }

    #[test]
    fn real_world_pattern() {
        let config = with(|c| {
            c.min_speech = 0.15;
            c.min_silence = 0.75;
            c.max_speech = 15.0;
        });
        let segments = segment(&[(true, 5.0), (false, 85.0), (true, 30.0)], config);
        assert!((3..=4).contains(&segments.len()), "{}", segments.len());
        assert!(segments.iter().all(|r| duration(r) < 15.1));
    }

    #[test]
    fn empty_input() {
        assert!(segment_speech(&[], 0, 0.85, &SegmentationConfig::default()).is_empty());
    }

    #[test]
    fn very_short_speech_filtered() {
        let config = with(|c| c.min_speech = 0.15);
        assert!(segment(&[(true, 0.05)], config).is_empty());
    }

    /// The Speech stage's settings, and a split they make at a dip to 0.7 inside a long stretch.
    #[test]
    fn stage_two_settings_split_at_a_dip() {
        let config = SegmentationConfig::utter();
        assert_eq!(config.split_threshold, 0.7);
        assert_eq!(config.min_speech, 0.15);
        assert!((silero::negative_threshold() - 0.7).abs() < 1e-6);
        // 10 s of speech, a 0.5 s dip to 0.6, then 10 s more: one split, at the dip.
        let mut probabilities = vec![0.95_f32; 39];
        probabilities.extend([0.6, 0.6]);
        probabilities.extend(vec![0.95_f32; 39]);
        let total = probabilities.len() * silero::CHUNK_SAMPLES;
        let regions = speech_samples(&probabilities, total, silero::THRESHOLD, &config);
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0], 0..39 * 4_096 + 1_600);
        assert_eq!(regions[1], 41 * 4_096 - 1_600..total);
    }

    fn followed(probabilities: &[f32]) -> Vec<bool> {
        let mut follower = SpeechFollower::default();
        probabilities.iter().map(|&p| follower.follow(p)).collect()
    }

    /// Room noise as Silero scored it on 18 Oct's test call (EF22), every chunk under 0.85: the
    /// live view never takes it for speech, so it is never pushed to write a first word there.
    #[test]
    fn room_noise_under_the_threshold_is_never_speech() {
        let room = [
            0.462, 0.121, 0.079, 0.132, 0.034, 0.128, 0.210, 0.097, 0.365, 0.325, 0.310, 0.502,
            0.751, 0.70, 0.84, 0.002,
        ];
        assert!(followed(&room).iter().all(|&speaking| !speaking));
    }

    /// Speech starts at the chunk at 0.85, holds through 0.768 s under 0.70 and ends at the
    /// chunk that makes it at least 0.75 s, as the Speech stage's stretches do.
    #[test]
    fn speech_starts_at_the_threshold_and_ends_three_quarters_of_a_second_below() {
        let probabilities = [0.1, 0.85, 0.9, 0.5, 0.5, 0.5, 0.5, 0.1];
        let want = [false, true, true, true, true, true, false, false];
        assert_eq!(followed(&probabilities), want);
    }

    /// A dip that stays above 0.70 never ends speech; a chunk back at the threshold starts the
    /// count again; one between the thresholds counts toward a silence already begun, as in
    /// `detect`.
    #[test]
    fn dips_and_returns_follow_stage_two() {
        assert!(
            followed(&[0.9, 0.75, 0.71, 0.75, 0.8, 0.71])
                .iter()
                .all(|&s| s)
        );
        let back = [0.9, 0.5, 0.5, 0.9, 0.5, 0.5, 0.5, 0.5];
        let want = [true, true, true, true, true, true, true, false];
        assert_eq!(followed(&back), want);
        let between = [0.9, 0.5, 0.8, 0.8, 0.5];
        assert_eq!(followed(&between), [true, true, true, true, false]);
    }

    /// On made-up probabilities, every chunk inside one of the Speech stage's stretches (unpadded,
    /// unsplit) is speech to the live view too, and the only other chunks it calls speech are
    /// the three after a stretch ends, which it cannot know have ended yet.
    #[test]
    fn it_follows_stage_two_and_only_lags_its_ends() {
        let config = SegmentationConfig {
            min_speech: 0.0,
            max_speech: f64::INFINITY,
            padding: 0.0,
            ..SegmentationConfig::utter()
        };
        for seed in 1..=20_u64 {
            let mut state = seed;
            let mut probabilities = Vec::new();
            let mut level = 0.1_f32;
            for _ in 0..400 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let r = (state >> 33) as f32 / (1u64 << 31) as f32;
                // Runs of speech and quiet, with dips and noise around both.
                if r < 0.08 {
                    level = if level > 0.5 { 0.1 } else { 0.95 };
                }
                let wobble = ((state >> 13) & 0xFF) as f32 / 255.0 * 0.3 - 0.15;
                probabilities.push((level + wobble).clamp(0.0, 1.0));
            }
            let total = probabilities.len() * silero::CHUNK_SAMPLES;
            let stretches = speech_samples(&probabilities, total, silero::THRESHOLD, &config);
            let speaking = followed(&probabilities);
            for (index, &live) in speaking.iter().enumerate() {
                let at = index * silero::CHUNK_SAMPLES;
                let inside = stretches.iter().any(|s| s.contains(&at));
                if inside {
                    assert!(live, "seed {seed}: chunk {index} is in a stretch");
                } else if live {
                    let lag = stretches
                        .iter()
                        .filter(|s| s.end <= at)
                        .map(|s| (at - s.end) / silero::CHUNK_SAMPLES)
                        .min();
                    assert!(
                        lag.is_some_and(|lag| lag < 3),
                        "seed {seed}: chunk {index} is speech {lag:?} chunks after a stretch"
                    );
                }
            }
        }
    }

    /// Audio in 10 ms pieces comes back as whole chunks in order, each scored once, and the
    /// rest when flushed; nothing is lost or repeated.
    #[test]
    fn chunks_come_back_whole_in_order() {
        let samples: Vec<f32> = (0..10_000).map(|i| i as f32).collect();
        let mut chunks = SpeechChunks::default();
        let mut scored = 0;
        let mut back = Vec::new();
        for piece in samples.chunks(160) {
            for (_, chunk) in chunks.push(piece, |_| {
                scored += 1;
                0.1
            }) {
                assert_eq!(chunk.len(), silero::CHUNK_SAMPLES);
                back.extend(chunk);
            }
        }
        assert_eq!(scored, 2);
        let (_, rest) = chunks.flush(|_| 0.1).expect("the rest waits");
        assert_eq!(rest.len(), 10_000 - 2 * silero::CHUNK_SAMPLES);
        back.extend(rest);
        assert_eq!(back, samples);
        assert!(chunks.flush(|_| 0.1).is_none());
    }

    /// The chunk a word starts in comes back marked as speech, so the live view turns its
    /// first-word allowance on before that audio is read.
    #[test]
    fn the_chunk_a_word_starts_in_is_given_as_speech() {
        let mut audio = vec![0.0_f32; 3 * silero::CHUNK_SAMPLES];
        audio.extend(vec![0.5_f32; 2 * silero::CHUNK_SAMPLES]);
        let mut chunks = SpeechChunks::default();
        let loud = |chunk: &[f32]| if chunk[0] > 0.0 { 0.97 } else { 0.02 };
        let marks: Vec<bool> = audio
            .chunks(1_000)
            .flat_map(|piece| chunks.push(piece, loud))
            .map(|(speaking, _)| speaking)
            .collect();
        assert_eq!(marks, [false, false, false, true, true]);
    }

    #[test]
    fn noisy_or_is_one_less_the_chance_of_none() {
        assert_eq!(noisy_or(&[]), 0.0);
        assert!((noisy_or(&[0.5, 0.5]) - 0.75).abs() < 1e-6);
        assert!((noisy_or(&[0.1; 8]) - (1.0 - 0.9_f32.powi(8))).abs() < 1e-6);
    }
}
