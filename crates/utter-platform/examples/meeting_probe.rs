//! Records a meeting from the command line as the app does, both halves with AEC3, then finds the
//! speech in each with Silero VAD when its file is in the models folder:
//! `cargo run --release -p utter-platform --example meeting_probe -- <seconds> <out dir> [models dir]`
//! Run it during a call. The microphone needs the terminal's Microphone permission; the far side
//! needs none on the Mac. Writes `mic-probe.wav` and `system-probe.wav`, and `mic-raw-probe.wav`:
//! what AEC3 was given, frame by frame, for replaying through other AEC3 settings. Its three
//! channels are the microphone before AEC3, the far-side frame paired with it, and 1 where AEC3
//! was given a far-side frame (0 where none was paired, as before the far side starts).

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hound::{SampleFormat, WavSpec, WavWriter};
use utter_engines::aec::EchoCanceller;
use utter_engines::vad::SileroVad;
use utter_platform::audio::Microphone;
use utter_platform::meeting::{EchoCancel, EchoStats, MeetingRecorder, RecorderOptions};

struct Aec(EchoCanceller);

type RawWav = Arc<Mutex<Option<WavWriter<BufWriter<File>>>>>;

/// AEC3 with each pair it is given written to the raw file first: the far-side frame, when there
/// is one, then the mic frame before it is cleaned.
struct Tee {
    aec: Aec,
    raw: RawWav,
    far: Option<Vec<i16>>,
}

impl Tee {
    fn write(&mut self, mic: &[i16]) {
        let far = self.far.take();
        let mut raw = self.raw.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(writer) = raw.as_mut() else { return };
        for (i, &m) in mic.iter().enumerate() {
            let (f, paired) = far
                .as_ref()
                .map_or((0, 0), |far| (far.get(i).copied().unwrap_or(0), 1));
            for s in [m, f, paired] {
                if let Err(e) = writer.write_sample(s) {
                    eprintln!("mic-raw-probe.wav: {e}; no more is written");
                    *raw = None;
                    return;
                }
            }
        }
    }
}

impl EchoCancel for Tee {
    fn frame_samples(&self) -> usize {
        self.aec.frame_samples()
    }
    fn render(&mut self, frame: &[i16]) -> Result<(), String> {
        self.far = Some(frame.to_vec());
        self.aec.render(frame)
    }
    fn capture(&mut self, frame: &mut [i16]) -> Result<(), String> {
        self.write(frame);
        self.aec.capture(frame)
    }
    fn stats(&mut self) -> EchoStats {
        self.aec.stats()
    }
}

impl EchoCancel for Aec {
    fn frame_samples(&self) -> usize {
        self.0.frame_samples()
    }
    fn render(&mut self, frame: &[i16]) -> Result<(), String> {
        self.0.analyze_render(frame).map_err(|e| e.to_string())
    }
    fn capture(&mut self, frame: &mut [i16]) -> Result<(), String> {
        self.0.process_capture(frame).map_err(|e| e.to_string())
    }
    fn stats(&mut self) -> EchoStats {
        let s = self.0.stats();
        EchoStats {
            delay_ms: s.delay_ms,
            delay_median_ms: s.delay_median_ms,
            erl: s.erl,
            erle: s.erle,
            divergent_filter_fraction: s.divergent_filter_fraction,
            handed_over_s: s.handed_over_s,
        }
    }
}

fn main() -> ExitCode {
    tracing_subscriber_init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(seconds), Some(out)) = (
        args.first().and_then(|s| s.parse::<u64>().ok()),
        args.get(1),
    ) else {
        eprintln!("usage: meeting_probe <seconds> <out dir> [models dir]");
        return ExitCode::FAILURE;
    };
    let out = PathBuf::from(out);
    if let Err(e) = std::fs::create_dir_all(&out) {
        eprintln!("{}: {e}", out.display());
        return ExitCode::FAILURE;
    }
    let mic_file = out.join("mic-probe.wav");
    let system_file = out.join("system-probe.wav");
    let raw_file = out.join("mic-raw-probe.wav");
    let spec = WavSpec {
        channels: 3,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let raw: RawWav = match WavWriter::create(&raw_file, spec) {
        Ok(writer) => Arc::new(Mutex::new(Some(writer))),
        Err(e) => {
            eprintln!("{}: {e}", raw_file.display());
            return ExitCode::FAILURE;
        }
    };
    let echo = EchoCanceller::new()
        .map(|aec| {
            Box::new(Tee {
                aec: Aec(aec),
                raw: Arc::clone(&raw),
                far: None,
            }) as Box<dyn EchoCancel>
        })
        .ok();
    let recorder = match MeetingRecorder::start(RecorderOptions {
        mic_file: mic_file.clone(),
        system_file: system_file.clone(),
        echo,
        live: None,
        // As the app with `microphone` unset.
        microphone: Microphone::BuiltIn,
        mic_holds: None,
    }) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("could not start: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("recording {seconds} s…");
    std::thread::sleep(Duration::from_secs(seconds));
    let Some(summary) = recorder.stop() else {
        eprintln!("the recording thread failed");
        return ExitCode::FAILURE;
    };
    let writer = raw.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(writer) = writer
        && let Err(e) = writer.finalize()
    {
        eprintln!("{}: {e}", raw_file.display());
    }
    println!(
        "mic {:.2} s, system {:.2} s over {:.2} s; mic {:?}, far side {:?}; dropped cycles {}",
        summary.mic_seconds,
        summary.system_seconds,
        summary.seconds,
        summary.mic_device,
        summary.far_device,
        summary.dropped_cycles
    );
    println!(
        "far side started {:?} ms after the mic; {} short dropouts ({:.2} s)",
        summary.log.start_offset().map(|o| (o * 1000.0).round()),
        summary.log.short_fills(),
        summary.log.short_fill_seconds()
    );
    for gap in summary.log.gaps() {
        println!("gap: {}", gap.text());
    }
    println!(
        "echo: {:?}; mic level taken down {:?} dB while the far side played",
        summary.echo, summary.echo_cut_db
    );
    if let Some(models) = args.get(2) {
        match SileroVad::load(&PathBuf::from(models)) {
            Ok(mut vad) => {
                for path in [&mic_file, &system_file] {
                    let Ok(mut reader) = hound::WavReader::open(path) else {
                        continue;
                    };
                    let samples: Vec<f32> = reader
                        .samples::<i16>()
                        .filter_map(Result::ok)
                        .map(|s| f32::from(s) / 32_768.0)
                        .collect();
                    let regions = vad.speech(&samples);
                    let speech: f64 = regions.iter().map(|r| r.end - r.start).sum();
                    println!(
                        "{}: {} stretches of speech, {speech:.1} s",
                        path.display(),
                        regions.len()
                    );
                    for r in regions.iter().take(20) {
                        println!("  {:.2}–{:.2}", r.start, r.end);
                    }
                }
            }
            Err(e) => println!("speech not looked for: {e}"),
        }
    }
    ExitCode::SUCCESS
}

/// Log lines to standard error, at info unless `RUST_LOG` says otherwise.
fn tracing_subscriber_init() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .try_init();
}
