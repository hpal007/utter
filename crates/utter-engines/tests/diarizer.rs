//! Nemotron 3 Diarization run for real through `ort` on the ONNX Runtime sherpa-onnx links:
//! `UTTER_TEST_MODELS=<models folder> UTTER_DIARIZER_WAV=<16 kHz mono wav> cargo test -p utter-engines
//! --release --test diarizer -- --ignored --nocapture`. Loads it twice, since the second load
//! reuses the process's one ONNX Runtime environment, and prints which slot leads each second.

use std::path::PathBuf;

use utter_engines::diarizer::{Diarizer, SLOTS};

#[test]
#[ignore = "needs Nemotron 3 Diarization in UTTER_TEST_MODELS and a wav in UTTER_DIARIZER_WAV"]
fn the_diarizer_runs_on_the_linked_runtime() {
    let root = PathBuf::from(std::env::var_os("UTTER_TEST_MODELS").expect("UTTER_TEST_MODELS"));
    let wav = std::env::var_os("UTTER_DIARIZER_WAV").expect("UTTER_DIARIZER_WAV");
    let mut reader = hound::WavReader::open(wav).expect("the wav opens");
    let spec = reader.spec();
    assert_eq!((spec.sample_rate, spec.channels), (16_000, 1));
    let samples: Vec<f32> = reader
        .samples::<i16>()
        .map(|s| f32::from(s.expect("a sample")) / 32_768.0)
        .collect();

    let first = Diarizer::load(&root, 2)
        .expect("loads")
        .activity(&samples)
        .expect("runs");
    let second = Diarizer::load(&root, 2)
        .expect("loads again")
        .activity(&samples)
        .expect("runs again");

    assert!(first.frames > 0);
    assert_eq!(first.probabilities.len(), first.frames * SLOTS);
    assert!(
        first
            .probabilities
            .iter()
            .all(|p| p.is_finite() && (0.0..=1.0).contains(p))
    );
    assert_eq!(first.probabilities, second.probabilities);

    let sum: f64 = first.probabilities.iter().map(|&p| f64::from(p)).sum();
    eprintln!("frames {} sum {sum:.6}", first.frames);
    let leads: String = first
        .probabilities
        .chunks(100 * SLOTS)
        .map(|second| {
            let mut totals = [0.0f32; SLOTS];
            for frame in second.as_chunks::<SLOTS>().0 {
                for (total, p) in totals.iter_mut().zip(frame) {
                    *total += p;
                }
            }
            let (slot, &best) = totals
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .expect("a slot");
            if best / (second.len() / SLOTS) as f32 > 0.5 {
                char::from(b'0' + slot as u8)
            } else {
                '.'
            }
        })
        .collect();
    eprintln!("leading slot per second: {leads}");
}
