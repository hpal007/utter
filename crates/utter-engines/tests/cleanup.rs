//! The helper and one cleanup, end to end, with a real model:
//! `UTTER_CLEANUP_MODEL=<model.gguf> cargo test -p utter-engines --test cleanup -- --nocapture`,
//! sent the prompt `UTTER_CLEANUP_PROMPT` names as `models.json` does (`utter` when unset; `utter-v4`
//! for v4). Skipped when the model is unset. Needs `make vendor`'s helper.

#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use utter_core::models::cleanup_catalog::Prompt;
use utter_core::models::helper_launch::{CLEANUP_CONTEXT_TOKENS, HelperModel};
use utter_core::style::AppCategory;
use utter_engines::{cleanup, helper::Helper};

#[test]
fn the_helper_cleans_and_stops() {
    let Some(model_file) = std::env::var_os("UTTER_CLEANUP_MODEL") else {
        eprintln!("cleanup: skipped, UTTER_CLEANUP_MODEL is not set");
        return;
    };
    let os = if cfg!(windows) { "windows" } else { "macos" };
    let name = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    let binary = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../vendor/llama-b12774")
        .join(os)
        .join(name);
    let prompt = std::env::var("UTTER_CLEANUP_PROMPT").unwrap_or_else(|_| "utter".into());
    let profile = serde_json::from_value::<Prompt>(serde_json::json!(prompt))
        .unwrap()
        .profile();
    let pid_file = std::env::temp_dir().join(format!("utter-helper-{}.pid", std::process::id()));
    let mut helper = Helper::new(binary, pid_file.clone());
    let model = HelperModel {
        id: "test".into(),
        model_file: model_file.to_string_lossy().into_owned(),
        draft_file: None,
        drafts_from_prompt: true,
        context_tokens: CLEANUP_CONTEXT_TOKENS,
        swa_full: false,
        no_repeat_penalty: false,
    };

    let started = Instant::now();
    let port = helper.ensure(&model).unwrap();
    eprintln!(
        "cleanup: helper ready in {:.2} s",
        started.elapsed().as_secs_f64()
    );
    assert_eq!(
        helper.ensure(&model).unwrap(),
        port,
        "a running helper is reused"
    );

    let client = cleanup::client();
    let clean = |transcript: &str| {
        let started = Instant::now();
        let text = cleanup::clean(
            &client,
            port,
            &model.id,
            profile,
            transcript,
            AppCategory::Other,
            Duration::from_secs(20),
        )
        .unwrap();
        eprintln!(
            "cleanup ({prompt}): {:.2} s: {transcript} -> {text}",
            started.elapsed().as_secs_f64()
        );
        text
    };
    let text = clean("so um send the invoice to priya by friday");
    assert!(text.contains("Friday"), "{text}");
    assert!(!text.to_lowercase().contains(" um "), "{text}");
    for transcript in [
        "um so I think we should uh ship it on friday",
        "which one is shorter hmm ha or huh",
    ] {
        clean(transcript);
    }

    helper.stop();
    assert!(!pid_file.exists(), "the pid file goes with the helper");
    let health = client
        .get(format!("http://127.0.0.1:{port}/health"))
        .timeout(Duration::from_secs(1))
        .send();
    assert!(health.is_err(), "nothing answers on the port after stop");
}
