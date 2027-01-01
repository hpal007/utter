//! Cuts a long turn into pieces within a model's limit: at the quietest point before the limit, a
//! short tail joined to the piece before it, and each piece widened by a margin of real audio.
//! The whole half is in memory as 16-bit samples, half the size of floats; a piece becomes floats
//! only as it is read.

use std::ops::Range;

/// The halves' sample rate.
pub const SAMPLE_RATE: f64 = 16_000.0;
/// Real audio added on each side of a piece: 0.2 s.
pub const MARGIN_SAMPLES: usize = 3_200;
/// How far before the limit a cut may move to find a quiet point: 3 s.
pub const SEARCH_SAMPLES: usize = 48_000;
/// The window a point's energy is measured over (0.1 s), and the step between points (20 ms).
pub const WINDOW_SAMPLES: usize = 1_600;
pub const HOP_SAMPLES: usize = 320;
/// Shorter than this (0.3 s) is too short to read on its own.
pub const MINIMUM_SAMPLES: usize = 4_800;
/// The longest piece Nemotron reads in one go: 120 s.
pub const NEMOTRON_LIMIT: usize = 120 * 16_000;

/// One sample of a half: 16-bit as its file has it, or a float already.
pub trait Sample: Copy {
    /// The sample from -1 to 1.
    fn value(self) -> f32;
}

impl Sample for f32 {
    fn value(self) -> f32 {
        self
    }
}

impl Sample for i16 {
    fn value(self) -> f32 {
        f32::from(self) / 32_768.0
    }
}

/// `samples` as floats, for a model to read.
pub fn floats<S: Sample>(samples: &[S]) -> Vec<f32> {
    samples.iter().map(|&s| s.value()).collect()
}

/// The sample range of the turn from `start` to `end` seconds in a half of `count` samples.
pub fn turn_range(start: f64, end: f64, count: usize) -> Range<usize> {
    // `as` saturates a negative or huge value; both ends are clamped to the half.
    let at = |seconds: f64| ((seconds * SAMPLE_RATE) as usize).min(count);
    let from = at(start);
    from..at(end).max(from)
}

/// The text of `range` in `samples`, read a piece at a time by `read` and joined by spaces;
/// empty for a stretch under 0.3 s.
pub fn text<S: Sample, E>(
    range: Range<usize>,
    samples: &[S],
    limit: usize,
    mut read: impl FnMut(&[f32]) -> Result<String, E>,
) -> Result<String, E> {
    let range = range.start.min(samples.len())..range.end.min(samples.len());
    if range.len() < MINIMUM_SAMPLES {
        return Ok(String::new());
    }
    let mut texts = Vec::new();
    for piece in pieces(range, samples, limit) {
        let text = read(&floats(&samples[piece]))?;
        let text = text.trim();
        if !text.is_empty() {
            texts.push(text.to_owned());
        }
    }
    Ok(texts.join(" "))
}

/// The sample ranges one turn is read in, each at most `limit` samples long, clamped to the half.
pub fn pieces<S: Sample>(turn: Range<usize>, samples: &[S], limit: usize) -> Vec<Range<usize>> {
    let count = samples.len();
    let turn = turn.start.min(count)..turn.end.min(count);
    if turn.is_empty() {
        return Vec::new();
    }
    // Room is left for both margins and a tail that may join the last cut.
    let core_limit =
        (MINIMUM_SAMPLES * 2).max(limit.saturating_sub(2 * MARGIN_SAMPLES + MINIMUM_SAMPLES));
    let mut cores: Vec<Range<usize>> = Vec::new();
    let mut start = turn.start;
    while turn.end - start > core_limit {
        let latest = start + core_limit;
        let from = (start + MINIMUM_SAMPLES).max(latest.saturating_sub(SEARCH_SAMPLES));
        let cut = quietest_point(samples, from, latest);
        cores.push(start..cut);
        start = cut;
    }
    match cores.pop() {
        Some(last) if turn.end - start < MINIMUM_SAMPLES => cores.push(last.start..turn.end),
        last => {
            cores.extend(last);
            cores.push(start..turn.end);
        }
    }
    cores.into_iter().map(|core| widened(core, count)).collect()
}

/// A piece with `MARGIN_SAMPLES` of real audio on each side, clamped to the half.
pub fn widened(core: Range<usize>, count: usize) -> Range<usize> {
    core.start.saturating_sub(MARGIN_SAMPLES)..(core.end + MARGIN_SAMPLES).min(count)
}

/// The point from `from` to `to` whose surrounding window holds the least energy; the latest on
/// a tie.
pub fn quietest_point<S: Sample>(samples: &[S], from: usize, to: usize) -> usize {
    if to <= from {
        return to;
    }
    let mut best = to;
    let mut lowest = f32::INFINITY;
    let mut point = from;
    while point <= to {
        let upper = samples.len().min(point + WINDOW_SAMPLES / 2);
        let lower = point.saturating_sub(WINDOW_SAMPLES / 2).min(upper);
        let energy: f32 = samples[lower..upper]
            .iter()
            .map(|s| s.value() * s.value())
            .sum();
        if energy <= lowest {
            lowest = energy;
            best = point;
        }
        point += HOP_SAMPLES;
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loud everywhere but a quiet stretch around `quiet`.
    fn loud_with_quiet(count: usize, quiet: usize) -> Vec<f32> {
        (0..count)
            .map(|i| if i.abs_diff(quiet) < 2_000 { 0.0 } else { 0.5 })
            .collect()
    }

    /// A turn within the limit is one widened piece.
    #[test]
    fn a_short_turn_is_one_widened_piece() {
        let samples = vec![0.1; 100_000];
        assert_eq!(
            pieces(20_000..40_000, &samples, NEMOTRON_LIMIT),
            vec![16_800..43_200]
        );
        // Clamped to the half.
        assert_eq!(pieces(0..5_000, &samples, NEMOTRON_LIMIT), vec![0..8_200]);
        assert!(pieces(5..5, &samples, NEMOTRON_LIMIT).is_empty());
    }

    #[test]
    fn a_long_turn_is_cut_at_its_quietest_point_before_the_limit() {
        let limit = 160_000;
        let core_limit = limit - 2 * MARGIN_SAMPLES - MINIMUM_SAMPLES;
        let quiet = core_limit - 20_000;
        // Under two limits long, so one cut.
        let samples = loud_with_quiet(250_000, quiet);
        let cut = pieces(0..250_000, &samples, limit);
        assert_eq!(cut.len(), 2);
        let first_end = cut[0].end - MARGIN_SAMPLES;
        assert!(
            first_end.abs_diff(quiet) < 2_000,
            "cut at {first_end}, quiet at {quiet}"
        );
        assert!(cut.iter().all(|piece| piece.len() <= limit));
        assert_eq!(cut[1].end, 250_000);
    }

    #[test]
    fn a_short_tail_joins_the_piece_before() {
        let limit = 160_000;
        let core_limit = limit - 2 * MARGIN_SAMPLES - MINIMUM_SAMPLES;
        // Silent: every point ties, so the cut is the latest, at the limit.
        let samples = vec![0.0; core_limit + 1_000];
        let cut = pieces(0..samples.len(), &samples, limit);
        assert_eq!(cut, vec![0..samples.len()]);
    }

    /// A half held as 16-bit is cut and read exactly as the same half in floats.
    #[test]
    fn sixteen_bit_samples_read_as_their_floats() {
        let half: Vec<i16> = (0..300_000i64)
            .map(|i| ((i * 7_919) % 20_000 - 10_000) as i16)
            .collect();
        let as_floats = floats(&half);
        assert_eq!(
            pieces(0..half.len(), &half, 160_000),
            pieces(0..half.len(), &as_floats, 160_000)
        );
        let mut read = Vec::new();
        let _ = text(0..half.len(), &half, 160_000, |piece| {
            read.push(piece.to_vec());
            Ok::<_, ()>(String::new())
        });
        let mut wanted = Vec::new();
        let _ = text(0..half.len(), &as_floats, 160_000, |piece| {
            wanted.push(piece.to_vec());
            Ok::<_, ()>(String::new())
        });
        assert_eq!(read, wanted);
    }

    #[test]
    fn the_quietest_point_is_the_latest_on_a_tie() {
        let samples = vec![0.0; 10_000];
        assert_eq!(quietest_point(&samples, 1_000, 5_000), 4_840);
        assert_eq!(quietest_point(&samples, 5_000, 5_000), 5_000);
    }

    #[test]
    fn text_joins_the_pieces_and_skips_a_stretch_too_short() {
        let samples = vec![0.1; 20_000];
        let mut reads = 0;
        let read = |piece: &[f32]| -> Result<String, ()> {
            reads += 1;
            Ok(format!(" {} ", piece.len()))
        };
        assert_eq!(
            text(0..10_000, &samples, NEMOTRON_LIMIT, read),
            Ok("13200".to_owned())
        );
        assert_eq!(reads, 1);
        let never = |_: &[f32]| -> Result<String, ()> { Err(()) };
        assert_eq!(
            text(0..4_000, &samples, NEMOTRON_LIMIT, never),
            Ok(String::new())
        );
        assert_eq!(turn_range(0.5, 0.25, 20_000), 8_000..8_000);
        assert_eq!(turn_range(-1.0, 99.0, 20_000), 0..20_000);
    }
}
