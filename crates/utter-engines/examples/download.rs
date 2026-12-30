//! Downloads one catalog model with the app's downloader:
//! `cargo run -p utter-engines --example download -- <model id> <models folder>`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use utter_engines::models;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(id), Some(root)) = (args.next(), args.next()) else {
        eprintln!("usage: download <model id> <models folder>");
        return ExitCode::FAILURE;
    };
    let Some(spec) = models::spec(&id) else {
        eprintln!("{}", models::ModelError::Unknown(id));
        return ExitCode::FAILURE;
    };
    let root = PathBuf::from(root);
    let started = std::time::Instant::now();
    let mut last_percent = u64::MAX;
    let result = models::download(
        &root,
        spec,
        &utter_engines::asr::Shared::default(),
        &mut |done, total| {
            let percent = done * 100 / total.max(1);
            if percent != last_percent {
                last_percent = percent;
                eprint!("\r{percent:3}% ({done} of {total} bytes)");
            }
        },
        &AtomicBool::new(false),
    );
    eprintln!();
    match result {
        Ok(()) => {
            eprintln!(
                "installed {} in {:.0} s at {}",
                spec.id,
                started.elapsed().as_secs_f64(),
                models::model_dir(&root, spec).display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
