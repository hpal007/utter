//! Turns the diarizer's output into the far side's speaker turns. The model gives, every 10 ms,
//! how likely each of its eight speaker slots is to be talking; slots are numbered in the order
//! voices first appear.

use super::stage::format_timestamp;
use super::transcript::{self, DiarizedTurn, TurnTrack};

/// A slot counts as talking above this probability.
pub const TALKING_THRESHOLD: f32 = 0.5;
/// A stretch shorter than this, in seconds, is dropped as a blip.
pub const MINIMUM_TURN_SECONDS: f64 = 0.2;
pub const FRAMES_PER_SECOND: f64 = 100.0;
/// A voice with less speech than this, in seconds, and under [`MIN_VOICE_SHARE`] of the far
/// side's, is too little to be someone in the call; the diarizer splits one person into such
/// fragments.
pub const MIN_VOICE_SECONDS: f64 = 30.0;
/// The share of the far side's speech under which a voice with under [`MIN_VOICE_SECONDS`] is
/// folded.
pub const MIN_VOICE_SHARE: f64 = 0.02;

/// The far side's turns, and how many voices were folded into the others.
#[derive(Debug, Clone, PartialEq)]
pub struct Separated {
    pub turns: Vec<DiarizedTurn>,
    pub folded: usize,
}

/// Turns from `probabilities`, `[frames * slots]` flattened, on the far side's track.
/// - Each frame goes to the most likely talking slot, so turns never overlap.
/// - A voice with too little speech to be someone in the call is folded: a frame it won goes to
///   the most likely voice kept. The voices in `never_fold` (by speaker id) are never folded:
///   those you named, and those the call window shows as a person of their own.
/// - Speakers are named S1, S2, … in the order they first speak before any fold, so a voice keeps
///   its id whichever others are folded.
pub fn turns(
    probabilities: &[f32],
    frame_count: usize,
    slots: usize,
    never_fold: &[&str],
) -> Separated {
    let Some(heard) = SlotActivity::new(probabilities, frame_count, slots) else {
        return Separated {
            turns: Vec::new(),
            folded: 0,
        };
    };
    let folded = heard.too_little(never_fold);
    let kept: Vec<usize> = (0..slots)
        .filter(|&slot| heard.frames_won[slot] > 0 && !folded.contains(&slot))
        .collect();
    let labels: Vec<Option<usize>> = heard
        .frame_slots
        .iter()
        .enumerate()
        .map(|(frame, &slot)| match slot {
            Some(slot) if folded.contains(&slot) => heard.likeliest(frame, &kept),
            other => other,
        })
        .collect();
    Separated {
        turns: heard.turns(&labels),
        folded: folded.len(),
    }
}

/// The far side's turns before any fold, and the ids of the voices with too little speech to be
/// someone in the call, except those in `never_fold`: the voices the fold would take, which the
/// call window can still keep apart.
pub fn unfolded(
    probabilities: &[f32],
    frame_count: usize,
    slots: usize,
    never_fold: &[&str],
) -> (Vec<DiarizedTurn>, Vec<String>) {
    let Some(heard) = SlotActivity::new(probabilities, frame_count, slots) else {
        return (Vec::new(), Vec::new());
    };
    let small = heard
        .too_little(never_fold)
        .into_iter()
        .filter_map(|slot| heard.name(slot))
        .collect();
    (heard.turns(&heard.frame_slots), small)
}

/// Seconds a turn must have ended before the frames read so far end, to stay as it is once more
/// are read: a later turn of the same voice within the merge gap would join it.
pub const SETTLED_SECONDS: f64 = transcript::DEFAULT_MERGE_GAP + 1.0;

/// The far side's turns as the `frame_count` frames read so far show them, before any fold and
/// merged as the final turns are; while more are to come (`more`), only those ended
/// [`SETTLED_SECONDS`] before the last frame. Every final turn no fold changed is one of them,
/// with the same start and end, so its words can be read while the rest is still heard.
pub fn early_turns(
    probabilities: &[f32],
    frame_count: usize,
    slots: usize,
    more: bool,
) -> Vec<DiarizedTurn> {
    let (turns, _) = unfolded(probabilities, frame_count, slots, &[]);
    let read_to = frame_count as f64 / FRAMES_PER_SECOND;
    transcript::merge_adjacent(&turns, transcript::DEFAULT_MERGE_GAP)
        .into_iter()
        .filter(|turn| !more || turn.end <= read_to - SETTLED_SECONDS)
        .collect()
}

/// What the model heard: each frame's talking slot, the slots' speaker ids and the frames each won.
struct SlotActivity<'a> {
    probabilities: &'a [f32],
    slots: usize,
    /// Each frame's most likely talking slot.
    frame_slots: Vec<Option<usize>>,
    /// Slot to speaker id (S1, S2, …), in order of first speaking.
    names: Vec<(usize, String)>,
    /// Frames each slot won.
    frames_won: Vec<usize>,
}

impl<'a> SlotActivity<'a> {
    fn new(probabilities: &'a [f32], frame_count: usize, slots: usize) -> Option<Self> {
        if slots == 0 || frame_count == 0 || probabilities.len() < frame_count * slots {
            return None;
        }
        let frame_slots = talking(probabilities, frame_count, slots);
        let mut names: Vec<(usize, String)> = Vec::new();
        for (slot, _, _) in stretches(&frame_slots) {
            name_of(&mut names, slot);
        }
        let frames_won = frames_won(&frame_slots, slots);
        Some(Self {
            probabilities,
            slots,
            frame_slots,
            names,
            frames_won,
        })
    }

    fn name(&self, slot: usize) -> Option<String> {
        self.names
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, name)| name.clone())
    }

    /// The slots with too little speech, except those whose id is in `never_fold`.
    fn too_little(&self, never_fold: &[&str]) -> Vec<usize> {
        too_little(&self.frames_won)
            .into_iter()
            .filter(|&slot| {
                self.name(slot)
                    .is_none_or(|name| !never_fold.contains(&name.as_str()))
            })
            .collect()
    }

    /// The likeliest of `candidates` at `frame`, even under [`TALKING_THRESHOLD`].
    fn likeliest(&self, frame: usize, candidates: &[usize]) -> Option<usize> {
        let p = |slot: usize| self.probabilities[frame * self.slots + slot];
        candidates
            .iter()
            .copied()
            .reduce(|best, slot| if p(slot) > p(best) { slot } else { best })
    }

    fn turns(&self, labels: &[Option<usize>]) -> Vec<DiarizedTurn> {
        let mut names = self.names.clone();
        stretches(labels)
            .into_iter()
            .map(|(slot, start, end)| DiarizedTurn {
                speaker_id: name_of(&mut names, slot),
                start: start as f64 / FRAMES_PER_SECOND,
                end: end as f64 / FRAMES_PER_SECOND,
                track: TurnTrack::Them,
            })
            .collect()
    }
}

/// Seconds of speech each voice the model heard won, most first, before any fold.
pub fn voices(probabilities: &[f32], frame_count: usize, slots: usize) -> Vec<f64> {
    if slots == 0 || frame_count == 0 || probabilities.len() < frame_count * slots {
        return Vec::new();
    }
    let mut won: Vec<usize> = frames_won(&talking(probabilities, frame_count, slots), slots)
        .into_iter()
        .filter(|&n| n > 0)
        .collect();
    won.sort_unstable_by(|a, b| b.cmp(a));
    won.into_iter()
        .map(|n| n as f64 / FRAMES_PER_SECOND)
        .collect()
}

/// What the diarizer heard before the fold: each voice's seconds, most first, how many it kept,
/// how many of those had too little speech but the call window showed as someone, and how many
/// it folded into them.
pub fn voices_line(
    heard: &[f64],
    kept: usize,
    shown: usize,
    folded: usize,
    duration: f64,
) -> String {
    let mut line = format!(
        "heard {} voices in {}",
        heard.len(),
        format_timestamp(duration)
    );
    if !heard.is_empty() {
        let each: Vec<String> = heard.iter().map(|s| format!("{s:.0} s")).collect();
        line.push_str(&format!(" ({})", each.join(", ")));
    }
    line.push_str(&format!("; kept {kept}"));
    if shown > 0 {
        line.push_str(&format!(
            " ({shown} with little speech that the call window showed as someone)"
        ));
    }
    if folded > 0 {
        line.push_str(&format!(", folded {folded} with too little speech"));
    }
    line
}

/// The voices, by slot, with too little speech to be someone in the call: under
/// [`MIN_VOICE_SECONDS`] and under [`MIN_VOICE_SHARE`] of all the far side's. The voice with the most
/// speech is never one, so there is always a voice to fold into.
fn too_little(speech: &[usize]) -> Vec<usize> {
    let total: usize = speech.iter().sum();
    let most = (0..speech.len()).max_by_key(|&slot| speech[slot]);
    (0..speech.len())
        .filter(|&slot| {
            let won = speech[slot] as f64;
            won > 0.0
                && Some(slot) != most
                && won / FRAMES_PER_SECOND < MIN_VOICE_SECONDS
                && won < MIN_VOICE_SHARE * total as f64
        })
        .collect()
}

/// Each frame's most likely talking slot, if any slot is above [`TALKING_THRESHOLD`].
fn talking(probabilities: &[f32], frame_count: usize, slots: usize) -> Vec<Option<usize>> {
    (0..frame_count)
        .map(|frame| {
            let mut best = None;
            let mut best_p = TALKING_THRESHOLD;
            for (slot, &p) in probabilities[frame * slots..(frame + 1) * slots]
                .iter()
                .enumerate()
            {
                if p > best_p {
                    best = Some(slot);
                    best_p = p;
                }
            }
            best
        })
        .collect()
}

/// Frames each slot won.
fn frames_won(labels: &[Option<usize>], slots: usize) -> Vec<usize> {
    let mut won = vec![0; slots];
    for &slot in labels.iter().flatten() {
        won[slot] += 1;
    }
    won
}

/// Each stretch of frames one slot won, at least [`MINIMUM_TURN_SECONDS`] long: the slot, its
/// first frame and the frame after its last.
fn stretches(labels: &[Option<usize>]) -> Vec<(usize, usize, usize)> {
    let mut found = Vec::new();
    let mut start = 0;
    for frame in 1..=labels.len() {
        if frame < labels.len() && labels[frame] == labels[start] {
            continue;
        }
        if let Some(slot) = labels[start]
            && (frame - start) as f64 / FRAMES_PER_SECOND >= MINIMUM_TURN_SECONDS
        {
            found.push((slot, start, frame));
        }
        start = frame;
    }
    found
}

/// The speaker id of `slot`, the next S number when it has none yet.
fn name_of(names: &mut Vec<(usize, String)>, slot: usize) -> String {
    if let Some((_, name)) = names.iter().find(|(s, _)| *s == slot) {
        return name.clone();
    }
    let name = format!("S{}", names.len() + 1);
    names.push((slot, name.clone()));
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `slots` probabilities per 10 ms frame, one list per slot.
    fn frames(per_slot: &[Vec<f32>]) -> (Vec<f32>, usize, usize) {
        let count = per_slot[0].len();
        let mut flat = Vec::new();
        for frame in 0..count {
            for slot in per_slot {
                flat.push(slot[frame]);
            }
        }
        (flat, count, per_slot.len())
    }

    fn run(value: f32, n: usize) -> Vec<f32> {
        vec![value; n]
    }

    fn cat(parts: &[Vec<f32>]) -> Vec<f32> {
        parts.concat()
    }

    fn ids(turns: &[DiarizedTurn]) -> Vec<&str> {
        turns.iter().map(|t| t.speaker_id.as_str()).collect()
    }

    // Slot 3 speaks first, so it is S1; the gap between turns is silence.
    #[test]
    fn frames_become_turns_named_in_order_of_speaking() {
        let (p, count, slots) = frames(&[
            cat(&[run(0.0, 50), run(0.0, 20), run(0.9, 50)]),
            run(0.0, 120),
            run(0.0, 120),
            cat(&[run(0.9, 50), run(0.0, 70)]),
        ]);
        let turns = turns(&p, count, slots, &[]).turns;
        assert_eq!(ids(&turns), ["S1", "S2"]);
        assert_eq!(
            turns.iter().map(|t| t.start).collect::<Vec<_>>(),
            [0.0, 0.7]
        );
        assert_eq!(turns.iter().map(|t| t.end).collect::<Vec<_>>(), [0.5, 1.2]);
        assert!(turns.iter().all(|t| t.track == TurnTrack::Them));
    }

    // Two slots above the threshold: the frame goes to the likelier, so turns never overlap.
    #[test]
    fn the_most_likely_speaker_wins_overlap() {
        let (p, count, slots) = frames(&[
            cat(&[run(0.9, 30), run(0.6, 30)]),
            cat(&[run(0.7, 30), run(0.95, 30)]),
        ]);
        let turns = turns(&p, count, slots, &[]).turns;
        assert_eq!(ids(&turns), ["S1", "S2"]);
        assert_eq!(turns.iter().map(|t| t.end).collect::<Vec<_>>(), [0.3, 0.6]);
    }

    // A turn under 0.2 s is a blip and is dropped.
    #[test]
    fn blips_are_dropped() {
        let (p, count, slots) = frames(&[
            cat(&[run(0.9, 40), run(0.0, 10), run(0.9, 40)]),
            cat(&[run(0.0, 40), run(0.9, 10), run(0.0, 40)]),
        ]);
        assert_eq!(ids(&turns(&p, count, slots, &[]).turns), ["S1", "S1"]);
    }

    // A 3 s voice among 163 s of speech is folded: its frames go to the voice the model found
    // likelier there, and the voice after it keeps its id.
    #[test]
    fn a_fragment_is_folded_into_the_likeliest_voice() {
        let (p, count, slots) = frames(&[
            cat(&[run(0.9, 10_000), run(0.3, 300), run(0.0, 6_000)]),
            cat(&[run(0.0, 10_000), run(0.1, 300), run(0.9, 6_000)]),
            cat(&[run(0.0, 10_000), run(0.8, 300), run(0.0, 6_000)]),
        ]);
        let separated = turns(&p, count, slots, &[]);
        assert_eq!(ids(&separated.turns), ["S1", "S3"]);
        assert_eq!(
            separated.turns.iter().map(|t| t.end).collect::<Vec<_>>(),
            [103.0, 163.0]
        );
        assert_eq!(separated.folded, 1);
    }

    // A voice you named stands however little it said.
    #[test]
    fn a_named_voice_is_never_folded() {
        let (p, count, slots) = frames(&[
            cat(&[run(0.9, 10_000), run(0.3, 300), run(0.0, 6_000)]),
            cat(&[run(0.0, 10_000), run(0.1, 300), run(0.9, 6_000)]),
            cat(&[run(0.0, 10_000), run(0.8, 300), run(0.0, 6_000)]),
        ]);
        let separated = turns(&p, count, slots, &["S2"]);
        assert_eq!(ids(&separated.turns), ["S1", "S2", "S3"]);
        assert_eq!(separated.folded, 0);
    }

    // The fold's candidates are named, and the turns are those before it.
    #[test]
    fn unfolded_gives_every_turn_and_the_voices_the_fold_would_take() {
        let (p, count, slots) = frames(&[
            cat(&[run(0.9, 10_000), run(0.3, 300), run(0.0, 6_000)]),
            cat(&[run(0.0, 10_000), run(0.1, 300), run(0.9, 6_000)]),
            cat(&[run(0.0, 10_000), run(0.8, 300), run(0.0, 6_000)]),
        ]);
        let (turns, small) = unfolded(&p, count, slots, &[]);
        assert_eq!(ids(&turns), ["S1", "S2", "S3"]);
        assert_eq!(small, ["S2"]);
        assert!(unfolded(&p, count, slots, &["S2"]).1.is_empty());
    }

    // 6 s of a 101 s far side, as in a 2:43 call of three: 6 % is someone in the call.
    #[test]
    fn a_quiet_voice_in_a_short_call_stands() {
        let (p, count, slots) = frames(&[
            cat(&[run(0.9, 4_800), run(0.0, 5_300)]),
            cat(&[run(0.0, 4_800), run(0.9, 600), run(0.0, 4_700)]),
            cat(&[run(0.0, 5_400), run(0.9, 4_700)]),
        ]);
        let separated = turns(&p, count, slots, &[]);
        assert_eq!(ids(&separated.turns), ["S1", "S2", "S3"]);
        assert_eq!(separated.folded, 0);
    }

    // 31 s is under 2 % of a long call's far side, and stands.
    #[test]
    fn half_a_minute_stands_in_a_long_call() {
        let (p, count, slots) = frames(&[
            cat(&[run(0.9, 200_000), run(0.0, 3_100)]),
            cat(&[run(0.0, 200_000), run(0.9, 3_100)]),
        ]);
        assert_eq!(ids(&turns(&p, count, slots, &[]).turns), ["S1", "S2"]);
    }

    // However little the only voice says, there is nobody to fold it into.
    #[test]
    fn the_only_voice_is_never_folded() {
        let (p, count, slots) = frames(&[cat(&[run(0.9, 300), run(0.0, 9_700)]), run(0.0, 10_000)]);
        let separated = turns(&p, count, slots, &[]);
        assert_eq!(ids(&separated.turns), ["S1"]);
        assert_eq!(separated.folded, 0);
    }

    #[test]
    fn silence_gives_no_turns() {
        let (p, count, slots) = frames(&[run(0.1, 100), run(0.2, 100)]);
        assert!(turns(&p, count, slots, &[]).turns.is_empty());
        assert!(turns(&[], 0, 8, &[]).turns.is_empty());
    }

    // Three voices heard, most speech first, whatever is later folded.
    #[test]
    fn voices_are_every_voice_heard_before_the_fold() {
        let (p, count, slots) = frames(&[
            cat(&[run(0.9, 100), run(0.0, 90)]),
            cat(&[run(0.0, 100), run(0.9, 60), run(0.0, 30)]),
            cat(&[run(0.0, 160), run(0.8, 30)]),
            run(0.1, 190),
        ]);
        assert_eq!(voices(&p, count, slots), [1.0, 0.6, 0.3]);
        assert!(voices(&[], 0, 8).is_empty());
    }

    #[test]
    fn the_voices_line_names_each_voice_and_the_fold() {
        assert_eq!(
            voices_line(&[1030.4, 695.2, 16.4, 11.5, 2.6], 2, 0, 3, 3883.5),
            "heard 5 voices in 1:04:43 (1030 s, 695 s, 16 s, 12 s, 3 s); kept 2, folded 3 with too little speech"
        );
        assert_eq!(
            voices_line(&[1030.4, 695.2, 16.4, 11.5], 3, 1, 1, 3883.5),
            "heard 4 voices in 1:04:43 (1030 s, 695 s, 16 s, 12 s); kept 3 (1 with little speech that the call window showed as someone), folded 1 with too little speech"
        );
        assert_eq!(
            voices_line(&[], 0, 0, 0, 5.0),
            "heard 0 voices in 00:05; kept 0"
        );
    }

    /// A: 0–10 s, a one-second blip of B, A: 11–50 s, C: 50–90 s, A: 90–100 s. B is folded into
    /// A, so the final turns are A 0–50, C 50–90, A 90–100; read early, the two after the fold
    /// are the same turns, and the first is not.
    #[test]
    fn early_turns_are_the_final_turns_no_fold_changed() {
        let seconds = |n: usize| n * 100;
        let (p, count, slots) = frames(&[
            cat(&[
                run(0.9, seconds(10)),
                run(0.0, seconds(1)),
                run(0.9, seconds(39)),
                run(0.0, seconds(40)),
                run(0.9, seconds(10)),
            ]),
            cat(&[
                run(0.0, seconds(10)),
                run(0.9, seconds(1)),
                run(0.0, seconds(89)),
            ]),
            cat(&[
                run(0.0, seconds(50)),
                run(0.9, seconds(40)),
                run(0.0, seconds(10)),
            ]),
        ]);
        let span = |turns: &[DiarizedTurn]| -> Vec<(f64, f64)> {
            turns.iter().map(|t| (t.start, t.end)).collect()
        };
        let last = transcript::merge_adjacent(
            &turns(&p, count, slots, &[]).turns,
            transcript::DEFAULT_MERGE_GAP,
        );
        assert_eq!(span(&last), [(0.0, 50.0), (50.0, 90.0), (90.0, 100.0)]);
        let early = early_turns(&p, count, slots, false);
        assert_eq!(
            span(&early),
            [
                (0.0, 10.0),
                (10.0, 11.0),
                (11.0, 50.0),
                (50.0, 90.0),
                (90.0, 100.0)
            ]
        );
        // Read to 60 s, only the turns ended two seconds before are settled.
        let to = seconds(60);
        assert_eq!(
            span(&early_turns(&p[..to * slots], to, slots, true)),
            [(0.0, 10.0), (10.0, 11.0), (11.0, 50.0)]
        );
        // Read to 91 s, C has ended but less than two seconds before: not settled yet.
        let to = seconds(91);
        assert_eq!(
            span(&early_turns(&p[..to * slots], to, slots, true)).len(),
            3
        );
    }
}
