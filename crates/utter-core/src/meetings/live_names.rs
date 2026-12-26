//! Names for far-side lines of the live transcript, from who the call window showed talking
//! ([`super::call_window`]) while each line was said. A line gets a name only when one person
//! held the window's talking mark over more than half of it; otherwise it stays "Them". The
//! rule follows Yogurt's (MIT, FrigadeHQ/yogurt, `app/src/main/callNames/attribute.ts`).
//!
//! These names are for the live view only: the saved transcript is named after the call
//! ([`super::screen_names`]).

use super::call_window::{CallReading, same};
use super::screen_names::{APP_LAG, HOLD};

/// A line gets a name held over more than this share of it.
const MOST: f64 = 0.5;
/// A line is cut where another person is marked over at least this many of its words in a
/// row, so a flicker of the mark never cuts it.
const TURN_WORDS: usize = 2;
/// How far each side of a line the readings that tell a stuck mark reach, in seconds.
const STUCK_REACH: f64 = 150.0;
/// Fewer readings with people than this (about 20 s) can't tell a mark that stays from one
/// that hasn't moved yet.
const STUCK_MIN_READINGS: usize = 40;
/// A mark is stuck when it shows in at least this share of those readings...
const STUCK_SHARE: f64 = 0.8;
/// ...and two or more others are marked at once in at least this share of them.
const CROWDED_SHARE: f64 = 0.5;

/// The call window's readings of one meeting so far, each moved back by [`APP_LAG`] to when its
/// sound was heard; `None` where the window could not be read.
#[derive(Debug, Clone, Default)]
pub struct LiveNames {
    readings: Vec<(f64, Option<CallReading>)>,
}

impl LiveNames {
    /// A reading taken `at` seconds after Record.
    pub fn push(&mut self, at: f64, reading: Option<CallReading>) {
        self.readings.push(((at - APP_LAG).max(0.0), reading));
    }

    /// The name for a far-side line said from `start` to `end` seconds after Record, or `None`
    /// for "Them".
    pub fn name_for(&self, start: f64, end: f64) -> Option<String> {
        let mut readings: Vec<&(f64, Option<CallReading>)> = self.readings.iter().collect();
        readings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let stuck = stuck_marks(&readings, (start + end) / 2.0);
        // A reading stands until the next, but never longer than HOLD.
        let until = |i: usize| {
            let next = readings.get(i + 1).map_or(f64::INFINITY, |r| r.0);
            next.min(readings[i].0 + HOLD)
        };
        let who = |i: usize| {
            readings[i]
                .1
                .as_ref()
                .and_then(|r| r.far_speaker_but(&stuck))
        };
        if end <= start {
            let i = readings.iter().rposition(|r| r.0 <= start)?;
            return (start < until(i)).then(|| who(i)).flatten();
        }
        let mut held: Vec<(String, f64)> = Vec::new();
        for (i, reading) in readings.iter().enumerate() {
            let seconds = until(i).min(end) - reading.0.max(start);
            if seconds <= 0.0 {
                continue;
            }
            let Some(name) = who(i) else { continue };
            match held.iter_mut().find(|(n, _)| same(n, &name)) {
                Some((_, total)) => *total += seconds,
                None => held.push((name, seconds)),
            }
        }
        let (name, seconds) = held.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
        (seconds > MOST * (end - start)).then_some(name)
    }
}

impl LiveNames {
    /// Where a far-side line whose words start at `words` (seconds after Record, in order) is
    /// cut into one piece per person: the index of each piece's first word, 0 first. A piece
    /// ends where the window marks someone else over [`TURN_WORDS`] words in a row; words
    /// with nobody marked stay with the piece before them.
    pub fn turns(&self, words: &[f64]) -> Vec<usize> {
        if words.is_empty() {
            return Vec::new();
        }
        let who: Vec<Option<String>> = words.iter().map(|&at| self.name_for(at, at)).collect();
        let mut starts = vec![0];
        let mut current: Option<&String> = None;
        let mut i = 0;
        while i < who.len() {
            let Some(name) = who[i].as_ref() else {
                i += 1;
                continue;
            };
            match current {
                None => current = Some(name),
                Some(held) if same(held, name) => {}
                Some(_) => {
                    let run = who[i..]
                        .iter()
                        .take_while(|w| w.as_ref().is_some_and(|w| same(w, name)))
                        .count();
                    if run >= TURN_WORDS {
                        starts.push(i);
                        current = Some(name);
                        i += run;
                        continue;
                    }
                }
            }
            i += 1;
        }
        starts
    }
}

/// The names the window marks as talking nearly all the time around `at`, while others are
/// marked with them: a mark that never goes off (seen in Teams for some people), not talk.
fn stuck_marks(readings: &[&(f64, Option<CallReading>)], at: f64) -> Vec<String> {
    let seen: Vec<&CallReading> = readings
        .iter()
        .filter(|r| (r.0 - at).abs() <= STUCK_REACH)
        .filter_map(|r| r.1.as_ref())
        .filter(|r| !r.people.is_empty())
        .collect();
    if seen.len() < STUCK_MIN_READINGS {
        return Vec::new();
    }
    let mut marked: Vec<(String, usize)> = Vec::new();
    let mut crowded = 0;
    for reading in &seen {
        let mine = |name: &str| reading.me.as_deref().is_some_and(|me| same(me, name));
        let mut others: Vec<&String> = Vec::new();
        for name in reading.talking.iter().filter(|n| !mine(n)) {
            if !others.iter().any(|o| same(o, name)) {
                others.push(name);
            }
        }
        if others.len() >= 2 {
            crowded += 1;
        }
        for name in others {
            match marked.iter_mut().find(|(n, _)| same(n, name)) {
                Some((_, count)) => *count += 1,
                None => marked.push((name.clone(), 1)),
            }
        }
    }
    let total = seen.len() as f64;
    if (crowded as f64) < CROWDED_SHARE * total {
        return Vec::new();
    }
    marked
        .into_iter()
        .filter(|(_, count)| *count as f64 >= STUCK_SHARE * total)
        .map(|(name, _)| name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(people: &[&str], talking: &[&str]) -> CallReading {
        CallReading {
            talking: talking.iter().map(|s| (*s).to_owned()).collect(),
            people: people.iter().map(|s| (*s).to_owned()).collect(),
            me: Some("Me".into()),
        }
    }

    /// Readings every half second from `from` to `to` (sound time), the window showing `talking`.
    fn read(names: &mut LiveNames, from: f64, to: f64, talking: &[&str]) {
        let mut at = from;
        while at < to {
            names.push(
                at + APP_LAG,
                Some(reading(&["Me", "Dana", "Ravi"], talking)),
            );
            at += 0.5;
        }
    }

    #[test]
    fn a_line_is_named_after_the_one_person_marked_over_most_of_it() {
        let mut names = LiveNames::default();
        read(&mut names, 0.0, 10.0, &["Dana"]);
        read(&mut names, 10.0, 20.0, &["Ravi"]);
        assert_eq!(names.name_for(1.0, 8.0).as_deref(), Some("Dana"));
        assert_eq!(names.name_for(11.0, 19.0).as_deref(), Some("Ravi"));
        // Half each: neither holds more than half.
        assert_eq!(names.name_for(6.0, 14.0), None);
    }

    #[test]
    fn a_line_stays_them_when_nobody_or_two_are_marked() {
        let mut names = LiveNames::default();
        read(&mut names, 0.0, 10.0, &[]);
        read(&mut names, 10.0, 20.0, &["Dana", "Ravi"]);
        names.push(20.0 + APP_LAG, None);
        assert_eq!(names.name_for(1.0, 9.0), None);
        assert_eq!(names.name_for(11.0, 19.0), None);
        assert_eq!(LiveNames::default().name_for(1.0, 2.0), None);
    }

    #[test]
    fn a_reading_stands_no_longer_than_hold() {
        let mut names = LiveNames::default();
        read(&mut names, 0.0, 1.0, &["Dana"]);
        // The window not read again for 9 s: Dana holds only up to 2.5 s.
        names.push(10.0 + APP_LAG, Some(reading(&["Me", "Dana", "Ravi"], &[])));
        assert_eq!(names.name_for(0.0, 2.0).as_deref(), Some("Dana"));
        assert_eq!(names.name_for(0.0, 8.0), None);
    }

    #[test]
    fn a_mark_that_never_goes_off_is_passed_over() {
        let mut names = LiveNames::default();
        // Ravi marked all the time; Dana talks over him for the first minute.
        read(&mut names, 0.0, 60.0, &["Ravi", "Dana"]);
        read(&mut names, 60.0, 80.0, &["Ravi"]);
        assert_eq!(names.name_for(10.0, 20.0).as_deref(), Some("Dana"));
    }

    #[test]
    fn a_line_is_cut_where_another_person_takes_over() {
        let mut names = LiveNames::default();
        read(&mut names, 0.0, 6.0, &["Dana"]);
        read(&mut names, 6.0, 12.0, &["Ravi"]);
        let words = [1.0, 2.0, 3.0, 4.0, 5.0, 7.0, 8.0, 9.0];
        assert_eq!(names.turns(&words), vec![0, 5]);
        assert_eq!(names.name_for(1.0, 5.0).as_deref(), Some("Dana"));
        assert_eq!(names.name_for(7.0, 9.0).as_deref(), Some("Ravi"));
    }

    #[test]
    fn a_flicker_of_the_mark_or_nobody_marked_does_not_cut() {
        let mut names = LiveNames::default();
        read(&mut names, 0.0, 4.0, &["Dana"]);
        read(&mut names, 4.0, 4.5, &["Ravi"]);
        read(&mut names, 4.5, 8.0, &["Dana"]);
        read(&mut names, 8.0, 20.0, &[]);
        let words = [1.0, 2.0, 3.0, 4.2, 5.0, 6.0, 12.0, 15.0];
        assert_eq!(names.turns(&words), vec![0]);
        assert!(names.turns(&[]).is_empty());
    }

    #[test]
    fn with_one_other_person_every_line_is_theirs() {
        let mut names = LiveNames::default();
        for i in 0..20 {
            names.push(
                f64::from(i) * 0.5 + APP_LAG,
                Some(reading(&["Me", "Dana"], &[])),
            );
        }
        assert_eq!(names.name_for(1.0, 8.0).as_deref(), Some("Dana"));
    }
}
