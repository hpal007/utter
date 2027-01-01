//! Audio golden files (reference/guides/testing.md): decodes the installed Nemotron 3.5
//! package's `test_wavs/` and prints each transcript with its real-time factor.
//! `UTTER_MODELS=<models folder> cargo test -p utter-engines --features golden -- --nocapture`;
//! `UTTER_THREADS` sets the threads (default 2); `UTTER_LANGUAGE=clip` passes each clip's
//! file stem (`ja.wav` → `ja`) instead of `auto`. `UTTER_GOLDEN=<folder>` adds your own clips:
//! `live-noise/*.wav`, stretches of a meeting's half where nobody spoke; `script/english/*.wav`
//! and `script/hindi/*.wav`, meeting turns of English said with an Indian accent and of Hindi.

#![cfg(feature = "golden")]
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Instant;

use utter_core::meetings::script::ReadAgain;
use utter_engines::asr::{Hotwords, LiveLine, Read, Recognizer};
use utter_engines::models;
use utter_engines::vad::SileroVad;

/// Nemotron 3.5, whose package has the clips (its SHA-256 is in the catalog and the install
/// marker), and the meeting model for Hindi and English.
const MODEL: &str = "nemotron-3.5-1120ms";
/// Samples per `accept`, 0.1 s, as a live capture delivers them.
const CHUNK: usize = 1_600;
/// Nemotron English, a meeting model that reads live.
const LIVE_MODEL: &str = "nemotron-en-1120ms";
/// The recorder's piece for the live view: 10 ms.
const LIVE_PIECE: usize = 160;

#[test]
fn package_test_wavs() {
    let Some(root) = std::env::var_os("UTTER_MODELS").map(PathBuf::from) else {
        eprintln!("golden: skipped, UTTER_MODELS is not set");
        return;
    };
    let spec = models::spec(MODEL).unwrap();
    assert!(
        models::is_installed(&root, spec),
        "{MODEL} is not installed under {}",
        root.display()
    );
    let threads = std::env::var("UTTER_THREADS")
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(2);
    let by_clip = std::env::var("UTTER_LANGUAGE").is_ok_and(|l| l == "clip");
    let dir = models::model_dir(&root, spec);

    let started = Instant::now();
    let recognizer = Recognizer::load(&dir, threads, Read::of(spec)).unwrap();
    eprintln!(
        "golden: {MODEL} ({}) loaded in {:.2} s, {threads} threads",
        spec.sha256,
        started.elapsed().as_secs_f64()
    );

    let mut wavs: Vec<PathBuf> = std::fs::read_dir(dir.join("test_wavs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "wav"))
        .collect();
    wavs.sort();
    assert!(!wavs.is_empty(), "the package has no test_wavs/*.wav");

    for wav in wavs {
        let samples = read_16k_mono(&wav);
        let seconds = samples.len() as f64 / 16_000.0;
        let started = Instant::now();
        let language = match wav.file_stem().and_then(|s| s.to_str()) {
            Some(stem) if by_clip => stem,
            _ => "auto",
        };
        // Any script: the package's clips are in ten languages.
        let mut stream = recognizer.start(language, "", &Hotwords::none());
        for chunk in samples.chunks(CHUNK) {
            recognizer.accept(&mut stream, chunk);
        }
        let text = recognizer.finish(stream, &samples, false).text;
        let elapsed = started.elapsed().as_secs_f64();
        let name = wav.file_name().unwrap().to_string_lossy();
        eprintln!(
            "golden: {name} ({language}): {seconds:.2} s of audio in {elapsed:.2} s, real-time factor {:.3}\n  {text}",
            elapsed / seconds
        );
        match expected(&wav) {
            Some(want) => assert_eq!(normalize(&text), normalize(&want), "{name}"),
            None => assert!(!text.is_empty(), "{name}: empty transcript"),
        }
    }
}

/// Our own sherpa-onnx build, which honours the `scripts` option, is linked: limited to Latin
/// letters, the package's Ukrainian clip is not written in Cyrillic, as it is with any script
/// allowed.
#[test]
fn the_scripts_option_is_kept() {
    let Some(root) = std::env::var_os("UTTER_MODELS").map(PathBuf::from) else {
        eprintln!("golden: skipped, UTTER_MODELS is not set");
        return;
    };
    let spec = models::spec(MODEL).unwrap();
    let dir = models::model_dir(&root, spec);
    let recognizer = Recognizer::load(&dir, 2, Read::of(spec)).unwrap();
    let samples = read_16k_mono(&dir.join("test_wavs").join("uk.wav"));
    let read = |scripts: &str| {
        let mut stream = recognizer.start("auto", scripts, &Hotwords::none());
        recognizer.accept(&mut stream, &samples);
        recognizer.finish(stream, &samples, false).text
    };
    let cyrillic = |text: &str| text.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    let any = read("");
    let latin = read("latin");
    eprintln!("golden: uk.wav, any script: {any}\n  latin only: {latin}");
    assert!(cyrillic(&any), "{any}");
    assert!(!cyrillic(&latin), "{latin}");
}

/// A side read live as the app reads it, its first-word allowance on only while Silero hears
/// speech, writes no line from room noise: each of your `live-noise/` clips is a
/// stretch of a meeting's half where nobody spoke, which the allowance always on made words
/// from ("Yeah", "Zero", "Um"). The English package's first clip, after a second of
/// the same noise, keeps all its words.
#[test]
fn live_room_noise_writes_no_line() {
    let (Some(root), Some(golden)) = (
        std::env::var_os("UTTER_MODELS").map(PathBuf::from),
        std::env::var_os("UTTER_GOLDEN").map(PathBuf::from),
    ) else {
        eprintln!("golden: skipped, UTTER_MODELS or UTTER_GOLDEN is not set");
        return;
    };
    let mut clips: Vec<PathBuf> = std::fs::read_dir(golden.join("live-noise"))
        .map(|dir| dir.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default();
    clips.retain(|p| p.extension().is_some_and(|e| e == "wav"));
    clips.sort();
    if clips.is_empty() {
        eprintln!("golden: skipped, no live-noise/*.wav in UTTER_GOLDEN");
        return;
    }
    let spec = models::spec(LIVE_MODEL).unwrap();
    assert!(
        models::is_installed(&root, spec),
        "{LIVE_MODEL} is not installed under {}",
        root.display()
    );
    let dir = models::model_dir(&root, spec);
    let recognizer = Recognizer::load(&dir, 2, Read::Streaming { chunk_ms: 1_120 }).unwrap();
    let live = |samples: &[f32], steered: bool| -> Vec<LiveLine> {
        let vad = steered.then(|| SileroVad::load(&root).unwrap());
        let mut stream = recognizer.start_live(vad, &Hotwords::none());
        let mut lines = Vec::new();
        for piece in samples.chunks(LIVE_PIECE) {
            recognizer.feed_live(&mut stream, piece);
            recognizer.read_live(&mut [&mut stream], &mut |_, line| lines.push(line));
        }
        recognizer.end_live(&mut stream);
        recognizer.read_live(&mut [&mut stream], &mut |_, line| lines.push(line));
        lines.extend(recognizer.live_line(&stream));
        lines
    };
    for clip in &clips {
        let name = clip.file_name().unwrap().to_string_lossy();
        let noise = read_16k_mono(clip);
        let always = live(&noise, false);
        let steered = live(&noise, true);
        eprintln!(
            "golden: {name}: {:.1} s; allowance always on: {:?}; while speaking: {:?}",
            noise.len() as f64 / 16_000.0,
            always.iter().map(|l| &l.text).collect::<Vec<_>>(),
            steered.iter().map(|l| &l.text).collect::<Vec<_>>()
        );
        assert!(steered.is_empty(), "{name}: {steered:?}");
    }
    let mut audio = read_16k_mono(&clips[0]);
    audio.truncate(16_000);
    audio.extend(read_16k_mono(&dir.join("test_wavs").join("0.wav")));
    let text = live(&audio, true)
        .into_iter()
        .map(|l| l.text)
        .collect::<Vec<_>>()
        .join(" ");
    let want = std::fs::read_to_string(dir.join("test_wavs").join("trans.txt")).unwrap();
    let want = want.lines().find_map(|l| l.strip_prefix("0.wav ")).unwrap();
    assert_eq!(normalize(&text), normalize(want));
}

/// A meeting turn read as stages 4 and 5 read it with Nemotron 3.5 ([`MODEL`]): each
/// of your `script/english/` clips, a turn of English said with an Indian accent, ends with no
/// Devanagari, read again as English when Detect wrote it in Devanagari; each `script/hindi/`
/// clip, a turn with Hindi in it, keeps Detect's read.
#[test]
fn a_meeting_turn_is_read_in_its_alphabet() {
    let (Some(root), Some(golden)) = (
        std::env::var_os("UTTER_MODELS").map(PathBuf::from),
        std::env::var_os("UTTER_GOLDEN").map(PathBuf::from),
    ) else {
        eprintln!("golden: skipped, UTTER_MODELS or UTTER_GOLDEN is not set");
        return;
    };
    let clips = |kind: &str| -> Vec<PathBuf> {
        let mut clips: Vec<PathBuf> = std::fs::read_dir(golden.join("script").join(kind))
            .map(|dir| dir.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default();
        clips.retain(|p| p.extension().is_some_and(|e| e == "wav"));
        clips.sort();
        clips
    };
    let (english, hindi) = (clips("english"), clips("hindi"));
    if english.is_empty() && hindi.is_empty() {
        eprintln!("golden: skipped, no script/english/*.wav or script/hindi/*.wav in UTTER_GOLDEN");
        return;
    }
    let spec = models::spec(MODEL).unwrap();
    assert!(
        models::is_installed(&root, spec),
        "{MODEL} is not installed under {}",
        root.display()
    );
    let recognizer = Recognizer::load(&models::model_dir(&root, spec), 2, Read::of(spec)).unwrap();
    let devanagari = |text: &str| text.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c));
    for clip in &english {
        let name = clip.file_name().unwrap().to_string_lossy();
        let samples = read_16k_mono(clip);
        let seconds = samples.len() as f64 / 16_000.0;
        let heard = recognizer.read_meeting_piece(&samples, &Hotwords::none());
        let settled = match ReadAgain::of(&heard, seconds) {
            Some(why) => why.settle(
                heard.clone(),
                recognizer.read_meeting_piece_in_english(&samples, &Hotwords::none()),
            ),
            None => heard.clone(),
        };
        eprintln!("golden: {name}: Detect: {heard}\n  stage 5: {settled}");
        assert!(
            !settled.is_empty() && !devanagari(&settled),
            "{name}: {settled}"
        );
    }
    for clip in &hindi {
        let name = clip.file_name().unwrap().to_string_lossy();
        let samples = read_16k_mono(clip);
        let heard = recognizer.read_meeting_piece(&samples, &Hotwords::none());
        eprintln!("golden: {name}: Detect: {heard}");
        assert!(devanagari(&heard), "{name}: {heard}");
        let seconds = samples.len() as f64 / 16_000.0;
        assert_eq!(ReadAgain::of(&heard, seconds), None, "{name}: {heard}");
    }
}

/// `<name>.txt` beside the clip, when the package ships one.
fn expected(wav: &Path) -> Option<String> {
    std::fs::read_to_string(wav.with_extension("txt"))
        .ok()
        .map(|t| t.trim().to_owned())
}

/// Lowercase letters and digits, single-spaced: punctuation and case are not compared.
fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The mono clip as f32 samples in -1.0..1.0 at 16 kHz (some package clips are 22.05, 24 or
/// 44.1 kHz; sherpa's resampler brings them to 16).
fn read_16k_mono(path: &Path) -> Vec<f32> {
    let mut reader = hound::WavReader::open(path).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.channels, 1, "{}", path.display());
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap()).collect(),
        hound::SampleFormat::Int => {
            let scale = (1_i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.unwrap() as f32 / scale)
                .collect()
        }
    };
    if spec.sample_rate == 16_000 {
        return samples;
    }
    let rate = i32::try_from(spec.sample_rate).unwrap();
    sherpa_onnx::LinearResampler::create(rate, 16_000)
        .unwrap()
        .resample(&samples, true)
}
