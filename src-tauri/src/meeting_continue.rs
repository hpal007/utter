//! A call that goes on after Utter restarts (`utter_core::meetings::continued`): at Record, the
//! meeting a quit kept that the new recording continues; at Stop, the new recording joined into
//! it, audio and record, so the call is written up once.

use std::path::{Path, PathBuf};

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use utter_core::meetings::capture_rules::CaptureLog;
use utter_core::meetings::continued;
use utter_core::meetings::notes::NoteLine;
use utter_core::meetings::record::{MeetingRecord, Status};
use utter_core::meetings::{markdown, stamp};

/// The halves' sample rate.
const RATE: u32 = 16_000;
/// What a half is written to while it is joined, before it replaces the first part's.
const JOINING_SUFFIX: &str = ".joining";
/// What the first part's halves and record are kept under until the join is done.
const BEFORE_SUFFIX: &str = ".before";
/// `<stamp>.join` stands while a meeting's files are replaced by the joined ones, listing those it
/// had no such file for; gone, the join is done. One left by a crash is undone at launch.
const PENDING_SUFFIX: &str = ".join";

/// The newest meeting in `dir` other than `except`, when it is one a quit kept that a recording
/// of `app_name` (in the calendar `series`) starting at `now` continues.
pub(crate) fn continued_by(
    dir: &Path,
    except: &str,
    app_name: Option<&str>,
    series: Option<&str>,
    now: i64,
) -> Option<MeetingRecord> {
    let newest = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|name| name.strip_suffix(stamp::RECORD_SUFFIX).map(str::to_owned))
        .filter(|id| id != except)
        .max()?;
    let earlier = crate::meeting_transcript::read_record(dir, &newest).ok()?;
    let kept_by_quit =
        earlier.failure.as_deref() == Some(&crate::meeting::not_transcribed(&newest));
    continued::continues(&earlier, kept_by_quit, app_name, series, now).then_some(earlier)
}

/// A meeting joined from its two parts.
#[derive(Debug)]
pub(crate) struct Joined {
    pub record: MeetingRecord,
    /// The first part's notes, for the live view, which holds only the second part's.
    pub first_notes: Option<String>,
    pub first_note_lines: Vec<NoteLine>,
    /// Seconds the second part's times moved by.
    pub offset: f64,
}

/// `later`, just stopped, joined into the meeting `earlier_id`: each half of `earlier_id` is
/// followed by silence for the restart and `later`'s half, and `later`'s record, Markdown and
/// halves are deleted. `log` is how `later`'s capture went. Refused once `earlier_id` is being
/// transcribed or has been, since its transcript would not have `later`. When a step fails, every
/// file of `earlier_id` is put back as it was and the two stay apart; `later`'s files are deleted
/// only once the join is done.
pub(crate) fn join(
    dir: &Path,
    earlier_id: &str,
    later: MeetingRecord,
    log: &CaptureLog,
) -> Result<Joined, String> {
    // Held to the end, so no transcript starts from the first part alone and writes over it.
    let _held = crate::meeting_transcript::Asked::hold(earlier_id)
        .ok_or("the meeting it continues is being transcribed")?;
    let mut earlier = crate::meeting_transcript::read_record(dir, earlier_id)?;
    if earlier.status != Status::Failed
        || earlier.speaker_turns.is_some()
        || earlier.transcript_text.is_some()
        || earlier.audio_deleted_at.is_some()
    {
        return Err("the meeting it continues was transcribed meanwhile".into());
    }
    let half = |name: &Option<String>| name.as_deref().map(|n| dir.join(n));
    let halves = [
        (
            half(&earlier.mic_file_name),
            half(&later.mic_file_name),
            dir.join(stamp::mic_file_name(earlier_id)),
        ),
        (
            half(&earlier.system_file_name),
            half(&later.system_file_name),
            dir.join(stamp::system_file_name(earlier_id)),
        ),
    ];
    let length = halves
        .iter()
        .filter_map(|(first, _, _)| first.as_deref().and_then(samples_in))
        .max()
        .unwrap_or_default() as f64
        / f64::from(RATE);
    let offset = continued::offset(&earlier, &later, length);
    let pad = (offset * f64::from(RATE)).round() as u32;
    let mut joined: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (first, second, target) in &halves {
        if second.is_none() && first.is_none() {
            continue;
        }
        let temp = target.with_extension(format!("wav{JOINING_SUFFIX}"));
        match joined_half(first.as_deref(), second.as_deref(), pad, &temp) {
            Ok(()) => joined.push((temp, target.clone())),
            Err(why) => {
                for (temp, _) in joined.iter().chain([&(temp, target.clone())]) {
                    let _ = std::fs::remove_file(temp);
                }
                return Err(why);
            }
        }
    }
    let later_id = later.id.clone();
    let gone = [
        later.mic_file_name.clone(),
        later.system_file_name.clone(),
        Some(stamp::record_file_name(&later_id)),
        Some(markdown::file_name(&later_id)),
    ];
    let first_notes = earlier.notes.clone();
    let first_note_lines = earlier.note_lines.clone().unwrap_or_default();
    continued::join(
        &mut earlier,
        later,
        log.echo_run_from(offset),
        length,
        offset,
    );
    let record = dir.join(stamp::record_file_name(&earlier.id));
    let replaced = replace(dir, &earlier.id, &record, &joined).and_then(|()| {
        let later = dir.join(stamp::record_file_name(&later_id));
        let folder = crate::folders::write_joined(&record, &earlier, &later)
            .map_err(|e| format!("{}: {e}", record.display()))?;
        // The join is done with this step: until it, a crash undoes the join.
        std::fs::remove_file(pending(dir, &earlier.id)).map_err(|e| e.to_string())?;
        Ok(folder)
    });
    match replaced {
        Ok(folder) => earlier.folder = folder,
        Err(why) => {
            undo(dir, &earlier.id);
            return Err(why);
        }
    }
    drop_kept(dir, &earlier.id);
    crate::meeting_transcript::written(dir, &earlier);
    // A half that cannot be deleted is not taken for a recording of its own at the next launch.
    crate::meeting_delete::mark(dir, &later_id);
    for name in gone.into_iter().flatten() {
        let _ = std::fs::remove_file(dir.join(name));
    }
    crate::meeting_delete::settle_mark(dir, &later_id);
    tracing::info!(meeting = %earlier.id, joined = %later_id, offset, "a call recorded again after a restart is joined into its meeting");
    Ok(Joined {
        record: earlier,
        first_notes,
        first_note_lines,
        offset,
    })
}

fn pending(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}{PENDING_SUFFIX}"))
}

/// `path` with `suffix` after its whole name.
fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Puts each joined half (`(temp, target)`) in its place, the meeting `id`'s own files kept beside
/// them, its record too, for [`undo`]. Nothing is replaced while a file an earlier join kept is
/// still there, as [`undo`] would put that one back.
fn replace(
    dir: &Path,
    id: &str,
    record: &Path,
    joined: &[(PathBuf, PathBuf)],
) -> Result<(), String> {
    let failed = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    for (_, before) in kept(dir, id) {
        match std::fs::remove_file(&before) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(&before, e)),
            _ => {}
        }
    }
    std::fs::copy(record, suffixed(record, BEFORE_SUFFIX)).map_err(|e| failed(record, e))?;
    let new: Vec<_> = joined
        .iter()
        .filter(|(_, target)| !target.exists())
        .filter_map(|(_, target)| target.file_name()?.to_str())
        .collect();
    let pending = pending(dir, id);
    crate::meeting::write_whole(&pending, &new.join("\n")).map_err(|e| failed(&pending, e))?;
    for (temp, target) in joined {
        if target.exists() {
            std::fs::rename(target, suffixed(target, BEFORE_SUFFIX))
                .map_err(|e| failed(target, e))?;
        }
        std::fs::rename(temp, target).map_err(|e| failed(target, e))?;
    }
    Ok(())
}

/// The files of the meeting `id` a join replaces, each with the name it is kept under meanwhile.
fn kept(dir: &Path, id: &str) -> [(PathBuf, PathBuf); 3] {
    [
        stamp::mic_file_name(id),
        stamp::system_file_name(id),
        stamp::record_file_name(id),
    ]
    .map(|name| {
        let file = dir.join(name);
        let before = suffixed(&file, BEFORE_SUFFIX);
        (file, before)
    })
}

/// Deletes the meeting `id`'s files kept from before its join.
fn drop_kept(dir: &Path, id: &str) {
    for (_, before) in kept(dir, id) {
        let _ = std::fs::remove_file(before);
    }
}

/// Puts the meeting `id`'s files back as they were before a join that did not finish.
fn undo(dir: &Path, id: &str) {
    clear(dir, JOINING_SUFFIX);
    let pending = pending(dir, id);
    // Nothing was replaced yet.
    let Ok(new) = std::fs::read_to_string(&pending) else {
        drop_kept(dir, id);
        return;
    };
    for name in new.lines() {
        let _ = std::fs::remove_file(dir.join(name));
    }
    let mut whole = true;
    for (target, before) in kept(dir, id) {
        if before.exists()
            && let Err(error) = std::fs::rename(&before, &target)
        {
            whole = false;
            tracing::error!(%error, file = %target.display(), "not put back after a failed join");
        }
    }
    // With a file not put back, the next launch tries again.
    if whole {
        let _ = std::fs::remove_file(&pending);
    }
}

/// Deletes the files in `dir` whose names end with `suffix`.
fn clear(dir: &Path, suffix: &str) {
    for path in ending(dir, suffix) {
        let _ = std::fs::remove_file(path);
    }
}

fn ending(dir: &Path, suffix: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.to_string_lossy().ends_with(suffix))
        .collect()
}

/// At launch: a join a crash cut short is undone, and what one that finished left is deleted.
pub(crate) fn settle(dir: &Path) {
    let mut whole = true;
    for path in ending(dir, PENDING_SUFFIX) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let id = name.strip_suffix(PENDING_SUFFIX).unwrap_or(&name);
        tracing::warn!(meeting = %id, "a join cut short is undone; the call stays in two parts");
        undo(dir, id);
        whole &= !path.exists();
    }
    if whole {
        clear(dir, BEFORE_SUFFIX);
        clear(dir, JOINING_SUFFIX);
    }
}

/// How many samples the half at `path` holds.
fn samples_in(path: &Path) -> Option<u32> {
    WavReader::open(path).ok().map(|reader| reader.duration())
}

/// `first`'s samples, silence up to `pad` samples, then `second`'s, written to `to`.
fn joined_half(
    first: Option<&Path>,
    second: Option<&Path>,
    pad: u32,
    to: &Path,
) -> Result<(), String> {
    let spec = WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let failed = |e: hound::Error| format!("{}: {e}", to.display());
    let mut out = WavWriter::create(to, spec).map_err(failed)?;
    let mut written: u32 = 0;
    let copy = |out: &mut WavWriter<_>, path: &Path, written: &mut u32| {
        let mut reader = WavReader::open(path).map_err(failed)?;
        for sample in reader.samples::<i16>() {
            out.write_sample(sample.map_err(failed)?).map_err(failed)?;
            *written += 1;
        }
        Ok::<(), String>(())
    };
    if let Some(first) = first {
        copy(&mut out, first, &mut written)?;
    }
    if let Some(second) = second {
        for _ in written..pad {
            out.write_sample(0i16).map_err(failed)?;
        }
        copy(&mut out, second, &mut written)?;
    }
    out.finalize().map_err(failed)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("utter-continue-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn wav(path: &Path, samples: &[i16]) {
        let spec = WavSpec {
            channels: 1,
            sample_rate: RATE,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut out = WavWriter::create(path, spec).unwrap();
        for s in samples {
            out.write_sample(*s).unwrap();
        }
        out.finalize().unwrap();
    }

    fn read(path: &Path) -> Vec<i16> {
        WavReader::open(path)
            .unwrap()
            .samples::<i16>()
            .map(Result::unwrap)
            .collect()
    }

    // Part 1 (3 samples, ended at 1,000 s) and part 2 (started 2 s later) become one meeting
    // under part 1's id; part 2's files are gone.
    #[test]
    fn the_second_part_is_joined_into_the_first() {
        let dir = folder("join");
        let part = |id: &str, started: i64, seconds: f64| {
            let mut record = MeetingRecord::new_call(id.into(), started);
            record.status = Status::Failed;
            record.app_name = Some("Microsoft Teams".into());
            record.ended_at = Some(started + seconds as i64);
            record.duration_seconds = Some(seconds);
            record.mic_file_name = Some(stamp::mic_file_name(id));
            record
        };
        let (a, b) = ("2026-12-11T10-00-00Z-AAAA", "2026-12-11T10-16-42Z-BBBB");
        let earlier = part(a, 1_000, 0.0);
        let later = part(b, 1_002, 0.0);
        crate::meeting_transcript::written(&dir, &earlier);
        crate::meeting_transcript::written(&dir, &later);
        wav(&dir.join(stamp::mic_file_name(a)), &[1, 2, 3]);
        wav(&dir.join(stamp::mic_file_name(b)), &[9]);
        let joined = join(&dir, a, later, &CaptureLog::new()).unwrap().record;
        assert_eq!(joined.id, a);
        let mic = read(&dir.join(stamp::mic_file_name(a)));
        assert_eq!(mic.len(), 3 + 2 * RATE as usize + 1);
        assert_eq!(mic[..3], [1, 2, 3]);
        assert_eq!(mic.last(), Some(&9));
        assert!(!dir.join(stamp::mic_file_name(b)).exists());
        assert!(!dir.join(stamp::record_file_name(b)).exists());
        assert!(
            dir.read_dir()
                .unwrap()
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().ends_with(JOINING_SUFFIX))
        );
    }

    /// Two parts of one call in `dir`, each with a microphone half; the second is returned.
    fn two_parts(dir: &Path, a: &str, b: &str) -> MeetingRecord {
        let part = |id: &str, started: i64| {
            let mut record = MeetingRecord::new_call(id.into(), started);
            record.status = Status::Failed;
            record.ended_at = Some(started);
            record.mic_file_name = Some(stamp::mic_file_name(id));
            crate::meeting_transcript::written(dir, &record);
            wav(&dir.join(stamp::mic_file_name(id)), &[1, 2, 3]);
            record
        };
        part(a, 1_000);
        part(b, 1_002)
    }

    // The person had the first part transcribed while the second recorded: joined, the second
    // part would be in neither the transcript nor a meeting of its own.
    #[test]
    fn a_part_is_not_joined_to_a_meeting_transcribed_meanwhile() {
        let dir = folder("transcribed");
        let (a, b) = ("2026-12-11T10-00-00Z-CCCC", "2026-12-11T10-16-42Z-DDDD");
        let later = two_parts(&dir, a, b);
        let held = crate::meeting_transcript::Asked::hold(a).unwrap();
        assert!(join(&dir, a, later.clone(), &CaptureLog::new()).is_err());
        drop(held);
        let mut done = crate::meeting_transcript::read_record(&dir, a).unwrap();
        done.status = Status::Done;
        done.transcript_text = Some("We ship on Friday.".into());
        crate::meeting_transcript::written(&dir, &done);
        assert!(join(&dir, a, later, &CaptureLog::new()).is_err());
        assert_eq!(read(&dir.join(stamp::mic_file_name(a))), [1, 2, 3]);
        assert_eq!(read(&dir.join(stamp::mic_file_name(b))), [1, 2, 3]);
        assert!(crate::meeting_transcript::read_record(&dir, b).is_ok());
    }

    /// `dir`'s file names, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = dir
            .read_dir()
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    // The first part's own half cannot be kept (here a folder has the name): nothing is replaced.
    #[test]
    fn a_join_that_fails_leaves_both_parts_as_they_were() {
        let dir = folder("fails");
        let (a, b) = ("2026-12-11T10-00-00Z-EEEE", "2026-12-11T10-16-42Z-FFFF");
        let mut later = two_parts(&dir, a, b);
        let mut earlier = crate::meeting_transcript::read_record(&dir, a).unwrap();
        for record in [&mut earlier, &mut later] {
            let name = stamp::system_file_name(&record.id);
            wav(&dir.join(&name), &[4, 5]);
            record.system_file_name = Some(name);
            crate::meeting_transcript::written(&dir, record);
        }
        let blocked = suffixed(&dir.join(stamp::system_file_name(a)), BEFORE_SUFFIX);
        std::fs::create_dir_all(blocked.join("in the way")).unwrap();
        let before = names(&dir);
        assert!(join(&dir, a, later, &CaptureLog::new()).is_err());
        assert_eq!(read(&dir.join(stamp::mic_file_name(a))), [1, 2, 3]);
        assert_eq!(read(&dir.join(stamp::system_file_name(a))), [4, 5]);
        assert_eq!(crate::meeting_transcript::read_record(&dir, a), Ok(earlier));
        std::fs::remove_dir_all(&blocked).unwrap();
        settle(&dir);
        let left: Vec<String> = before
            .into_iter()
            .filter(|name| !name.ends_with(BEFORE_SUFFIX))
            .collect();
        assert_eq!(names(&dir), left);
    }

    // Utter ended between the two halves: the next launch puts the first part back, and one that
    // ended just after the join only tidies up.
    #[test]
    fn a_join_cut_short_is_undone_at_launch() {
        let dir = folder("cut");
        let (a, b) = ("2026-12-11T10-00-00Z-GGGG", "2026-12-11T10-16-42Z-HHHH");
        two_parts(&dir, a, b);
        let before = names(&dir);
        let record = dir.join(stamp::record_file_name(a));
        let half = |name: String| {
            let target = dir.join(name);
            let temp = suffixed(&target, JOINING_SUFFIX);
            wav(&temp, &[1, 2, 3, 0, 9]);
            (temp, target)
        };
        let joined = [
            half(stamp::mic_file_name(a)),
            half(stamp::system_file_name(a)),
        ];
        replace(&dir, a, &record, &joined).unwrap();
        settle(&dir);
        assert_eq!(names(&dir), before);
        assert_eq!(read(&dir.join(stamp::mic_file_name(a))), [1, 2, 3]);

        // The second half fails after the first took its place, with a file an earlier join kept.
        wav(
            &suffixed(&dir.join(stamp::system_file_name(a)), BEFORE_SUFFIX),
            &[8],
        );
        let missing = dir.join(stamp::system_file_name(a));
        let joined = [
            half(stamp::mic_file_name(a)),
            (suffixed(&missing, JOINING_SUFFIX), missing),
        ];
        assert!(replace(&dir, a, &record, &joined).is_err());
        undo(&dir, a);
        assert_eq!(names(&dir), before);
        assert_eq!(read(&dir.join(stamp::mic_file_name(a))), [1, 2, 3]);

        let joined = [half(stamp::mic_file_name(a))];
        replace(&dir, a, &record, &joined).unwrap();
        std::fs::remove_file(pending(&dir, a)).unwrap();
        settle(&dir);
        assert_eq!(names(&dir), before);
        assert_eq!(read(&dir.join(stamp::mic_file_name(a))), [1, 2, 3, 0, 9]);
    }

    // Filed while it recorded, a second part keeps its folder unless the first has one.
    #[test]
    fn a_folder_only_the_second_part_has_is_kept() {
        for (first, kept) in [(None, "second"), (Some("first"), "first")] {
            let dir = folder("filed");
            let (a, b) = ("2026-12-11T10-00-00Z-JJJJ", "2026-12-11T10-16-42Z-KKKK");
            let later = two_parts(&dir, a, b);
            for (id, folder) in [(a, first), (b, Some("second"))] {
                let mut record = crate::meeting_transcript::read_record(&dir, id).unwrap();
                record.folder = folder.map(str::to_owned);
                let path = dir.join(stamp::record_file_name(id));
                std::fs::write(path, record.to_json()).unwrap();
            }
            let joined = join(&dir, a, later, &CaptureLog::new()).unwrap().record;
            assert_eq!(joined.folder.as_deref(), Some(kept));
            let saved = crate::meeting_transcript::read_record(&dir, a).unwrap();
            assert_eq!(saved.folder.as_deref(), Some(kept));
        }
    }

    // A first half, silence to the second part's start, then the second half; a half only the
    // second part has starts with silence.
    #[test]
    fn halves_are_joined_with_silence_between() {
        let dir = folder("halves");
        let (a, b, to) = (dir.join("a.wav"), dir.join("b.wav"), dir.join("to.wav"));
        wav(&a, &[1, 2, 3]);
        wav(&b, &[7, 8]);
        joined_half(Some(&a), Some(&b), 5, &to).unwrap();
        assert_eq!(read(&to), [1, 2, 3, 0, 0, 7, 8]);
        joined_half(None, Some(&b), 5, &to).unwrap();
        assert_eq!(read(&to), [0, 0, 0, 0, 0, 7, 8]);
        joined_half(Some(&a), None, 5, &to).unwrap();
        assert_eq!(read(&to), [1, 2, 3]);
    }
}
