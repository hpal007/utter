//! The recording capsule's level meter, from each buffer's RMS: it tracks the room's noise floor
//! and the voice's peak so the room reads as nothing, speech shows above it, and the level stays
//! in 0..=1.

const MINIMUM_RMS: f32 = 0.00001;
const MIN_SPAN_DB: f32 = 18.0;
const PEAK_HEADROOM_DB: f32 = 8.0;
const SPEECH_GATE_MARGIN_DB: f32 = 3.0;
const MINIMUM_VISIBLE_ACTIVE_LEVEL: f32 = 0.12;
const NOISE_GATE_NORMALIZED_THRESHOLD: f32 = 0.06;
const FLOOR_RISE_WINDOW_DB: f32 = 4.0;
const FLOOR_FALL_BLEND: f32 = 0.12;
const FLOOR_RISE_BLEND: f32 = 0.02;
const PEAK_ATTACK_BLEND: f32 = 0.55;
const PEAK_RELEASE_BLEND: f32 = 0.04;
const DISPLAY_ATTACK_BLEND: f32 = 0.45;
const DISPLAY_RELEASE_BLEND: f32 = 0.12;
/// The dictation meter's blends: it follows each syllable, as the default smoothing keeps a
/// dictation's bars within a pixel or two of each other.
const QUICK_ATTACK_BLEND: f32 = 0.8;
const QUICK_RELEASE_BLEND: f32 = 0.35;

const START_FLOOR_DB: f32 = -55.0;
const START_CEILING_DB: f32 = -37.0;

/// The room's noise floor and the voice's ceiling as heard so far, and the level last shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveAudioLevel {
    noise_floor_db: f32,
    peak_ceiling_db: f32,
    display_level: f32,
    /// How far the shown level moves towards a louder reading.
    attack: f32,
    /// How far the shown level moves towards a quieter reading.
    release: f32,
}

impl Default for LiveAudioLevel {
    fn default() -> Self {
        Self {
            noise_floor_db: START_FLOOR_DB,
            peak_ceiling_db: START_CEILING_DB,
            display_level: 0.0,
            attack: DISPLAY_ATTACK_BLEND,
            release: DISPLAY_RELEASE_BLEND,
        }
    }
}

impl LiveAudioLevel {
    /// For a dictation's meter: lightly smoothed, so the level rises and falls with each
    /// syllable.
    pub fn quick() -> Self {
        Self {
            attack: QUICK_ATTACK_BLEND,
            release: QUICK_RELEASE_BLEND,
            ..Self::default()
        }
    }

    /// Forgets the room and the voice, keeping how it smooths.
    pub fn reset(&mut self) {
        *self = Self {
            attack: self.attack,
            release: self.release,
            ..Self::default()
        };
    }

    /// The level to show for a buffer of `rms`, 0..=1.
    pub fn normalized_level(&mut self, rms: f32) -> f32 {
        let level_db = 20.0 * rms.max(MINIMUM_RMS).log10();

        self.update_noise_floor(level_db);
        self.update_peak_ceiling(level_db);

        let display_ceiling_db = self.peak_ceiling_db + PEAK_HEADROOM_DB;
        let dynamic_span =
            (display_ceiling_db - self.noise_floor_db).max(MIN_SPAN_DB + PEAK_HEADROOM_DB);
        let mut normalized = clamp((level_db - self.noise_floor_db) / dynamic_span);
        let is_active_speech = level_db >= self.noise_floor_db + SPEECH_GATE_MARGIN_DB;

        if normalized < NOISE_GATE_NORMALIZED_THRESHOLD
            && level_db <= self.noise_floor_db + SPEECH_GATE_MARGIN_DB
        {
            normalized = 0.0;
        } else if is_active_speech {
            normalized = normalized.max(MINIMUM_VISIBLE_ACTIVE_LEVEL);
        }

        let blend = if normalized > self.display_level {
            self.attack
        } else {
            self.release
        };
        self.display_level = mix(self.display_level, normalized, blend);
        self.display_level
    }

    fn update_noise_floor(&mut self, level_db: f32) {
        let ceiling_limited_level = level_db.min(self.peak_ceiling_db - MIN_SPAN_DB);
        if ceiling_limited_level <= self.noise_floor_db {
            self.noise_floor_db = mix(self.noise_floor_db, ceiling_limited_level, FLOOR_FALL_BLEND);
        } else if ceiling_limited_level <= self.noise_floor_db + FLOOR_RISE_WINDOW_DB {
            self.noise_floor_db = mix(self.noise_floor_db, ceiling_limited_level, FLOOR_RISE_BLEND);
        }
    }

    fn update_peak_ceiling(&mut self, level_db: f32) {
        let minimum_ceiling = self.noise_floor_db + MIN_SPAN_DB;
        if level_db >= self.peak_ceiling_db {
            self.peak_ceiling_db = mix(self.peak_ceiling_db, level_db, PEAK_ATTACK_BLEND);
        } else {
            self.peak_ceiling_db = mix(
                self.peak_ceiling_db,
                level_db.max(minimum_ceiling),
                PEAK_RELEASE_BLEND,
            );
        }
        self.peak_ceiling_db = self.peak_ceiling_db.max(minimum_ceiling);
    }
}

/// Moves `current` towards `target` by the share `blend`.
fn mix(current: f32, target: f32, blend: f32) -> f32 {
    current + (target - current) * blend
}

fn clamp(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(level: &mut LiveAudioLevel, rms: f32, count: usize) -> Vec<f32> {
        (0..count).map(|_| level.normalized_level(rms)).collect()
    }

    #[test]
    fn silence_reads_as_nothing() {
        let mut level = LiveAudioLevel::default();
        assert_eq!(levels(&mut level, 0.0, 50).last(), Some(&0.0));
    }

    #[test]
    fn speech_is_seen_above_the_room() {
        let mut level = LiveAudioLevel::default();
        levels(&mut level, 0.0005, 100);
        let room = level.normalized_level(0.0005);
        let voice = levels(&mut level, 0.05, 10).last().copied().unwrap_or(0.0);
        assert!(room < 0.06, "a steady room settles near zero, got {room}");
        assert!(
            voice >= 0.12,
            "speech shows at least the visible minimum, got {voice}"
        );
        assert!(voice > room, "speech reads above the room");
    }

    #[test]
    fn the_level_stays_in_range() {
        let mut level = LiveAudioLevel::default();
        let mut all = levels(&mut level, 0.0, 5);
        all.extend(levels(&mut level, 10.0, 20));
        all.extend(levels(&mut level, 0.001, 20));
        assert!(
            all.iter().all(|l| (0.0..=1.0).contains(l)),
            "every level is in 0..=1: {all:?}"
        );
    }

    #[test]
    fn the_quick_level_falls_faster_between_syllables() {
        let (mut slow, mut quick) = (LiveAudioLevel::default(), LiveAudioLevel::quick());
        levels(&mut slow, 0.0005, 100);
        levels(&mut quick, 0.0005, 100);
        levels(&mut slow, 0.05, 10);
        levels(&mut quick, 0.05, 10);
        let slow_gap = levels(&mut slow, 0.0005, 3).last().copied().unwrap_or(1.0);
        let quick_gap = levels(&mut quick, 0.0005, 3).last().copied().unwrap_or(1.0);
        assert!(
            quick_gap < slow_gap / 2.0,
            "a pause shows within a few readings: quick {quick_gap}, default {slow_gap}"
        );
    }

    #[test]
    fn reset_forgets_the_room() {
        let mut fresh = LiveAudioLevel::default();
        let mut used = LiveAudioLevel::default();
        levels(&mut used, 0.2, 50);
        used.reset();
        assert_eq!(used.normalized_level(0.01), fresh.normalized_level(0.01));
    }
}
