//! `exit_now` ends the process without the exit handlers C++ static destructors run in, so a
//! thread still inside ONNX Runtime cannot crash the quit. Each ending runs in a
//! child process of this test.

#![cfg(unix)]

use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Output};
use std::time::Duration;

/// Set in a child: how it ends, `exit` or `now`.
const CHILD: &str = "UTTER_EXIT_CHILD";

/// What the exit handler writes to stderr.
const MARK: &[u8] = b"exit handlers ran\n";

/// The test `test` of this binary, alone, in a child that ends `how`.
fn child(test: &str, how: &str) -> Output {
    Command::new(std::env::current_exe().expect("this test binary"))
        .args([test, "--exact", "--nocapture", "--include-ignored"])
        .env(CHILD, how)
        .output()
        .expect("the child runs")
}

/// Ends the child `how`.
fn end(how: &str, code: i32) -> ! {
    if how == "now" {
        utter_engines::exit_now(code)
    }
    std::process::exit(code)
}

extern "C" fn at_exit() {
    // SAFETY: `MARK` is a static that outlives the call; 2 is stderr.
    unsafe { libc::write(2, MARK.as_ptr().cast(), MARK.len()) };
}

/// An exit handler, as a C++ static's destructor is one, runs at `exit` and not at `exit_now`;
/// the exit code is the one given either way.
#[test]
fn exit_now_runs_no_exit_handlers() {
    if let Ok(how) = std::env::var(CHILD) {
        // SAFETY: `at_exit` is a plain function that lives as long as the process.
        unsafe { libc::atexit(at_exit) };
        end(&how, 3);
    }
    let ended = |how| {
        let out = child("exit_now_runs_no_exit_handlers", how);
        let said = String::from_utf8_lossy(&out.stderr).contains("exit handlers ran");
        (out.status.code(), said)
    };
    assert_eq!(ended("exit"), (Some(3), true), "the handler runs at `exit`");
    assert_eq!(ended("now"), (Some(3), false));
}

/// A thread loading Silero VAD (ONNX Runtime) while the process ends: `exit` destroys ONNX
/// Runtime's statics under it, which often crashes the process; `exit_now` never does. Each way is tried in 20 children, and every crash leaves a
/// crash report.
/// `UTTER_TEST_MODELS=<dir> cargo test -p utter-engines --release --test exit_now -- --ignored
/// --nocapture`
#[test]
#[ignore = "needs Silero VAD in UTTER_TEST_MODELS, and leaves a crash report per abort"]
fn ending_while_onnx_runtime_reads_is_clean_with_exit_now() {
    const NAME: &str = "ending_while_onnx_runtime_reads_is_clean_with_exit_now";
    if let Ok(how) = std::env::var(CHILD) {
        let models = std::path::PathBuf::from(
            std::env::var("UTTER_TEST_MODELS").expect("UTTER_TEST_MODELS"),
        );
        // A second of quiet noise.
        let noise: Vec<f32> = (0..16_000_u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 16) as f32 / 655_360.0 - 0.05)
            .collect();
        // Loaded again and again, as a transcript's first stage loads it.
        std::thread::spawn(move || {
            loop {
                let mut vad = utter_engines::vad::SileroVad::load(&models).expect("Silero");
                vad.chunk_probabilities(&noise);
            }
        });
        std::thread::sleep(Duration::from_millis(300));
        end(&how, 0);
    }
    let crashed = |how| {
        (0..20)
            .filter(|_| child(NAME, how).status.signal().is_some())
            .count()
    };
    let (exit, now) = (crashed("exit"), crashed("now"));
    eprintln!("ended by a signal: {exit} of 20 with `exit`, {now} of 20 with `exit_now`");
    assert_eq!(now, 0);
}
