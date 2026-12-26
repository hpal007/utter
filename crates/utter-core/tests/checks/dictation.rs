//! Fixture functions for the dictation module (see tests/fixtures.rs).

use super::Check;
use serde_json::{Value, json};
use utter_core::dictation::delivery_target::{
    self, Change, DeliveryOutcome, OfferReason, SecureInputState, TargetComparison,
};
use utter_core::dictation::void_dictation::{self, FULL_SCALE_RMS, Levels, Verdict};
use utter_core::dictation::{
    cleanup_timeout, delivery_readback, recording_clock, transcript_commands,
};

pub const CHECKS: &[(&str, &str, Check)] = &[
    ("transcript-commands.json", "parse", parse),
    ("recording-clock.json", "text", clock_text),
    ("cleanup-timeout.json", "budget", timeout_budget),
    ("cleanup-timeout.json", "bucket", timeout_bucket),
    ("cleanup-timeout.json", "cue", timeout_cue),
    ("delivery-readback.json", "judge", judge),
    ("delivery-target.json", "change", target_change),
    ("delivery-target.json", "offerReason", offer_reason),
    ("delivery-target.json", "outcome", outcome),
    ("secure-input-state.json", "resolve", secure_input),
    ("void-dictation.json", "verdict", void_verdict),
    ("void-dictation.json", "notice", void_notice),
];

/// The capture's buffer, in seconds.
const BUFFER: f64 = 0.02;

/// A take's runs of `[seconds, dBFS]`, fed as the capture's buffers with each RMS clamped to full
/// scale as the capture clamps it.
fn void_verdict(input: &Value) -> Value {
    let mut levels = Levels::default();
    for run in input["levels"].as_array().into_iter().flatten() {
        let seconds = run[0].as_f64().unwrap_or(0.0);
        let rms = 10f64.powf(run[1].as_f64().unwrap_or(-120.0) / 20.0) as f32;
        for _ in 0..(seconds / BUFFER).round() as usize {
            levels.heard(BUFFER, rms.min(FULL_SCALE_RMS));
        }
    }
    void_dictation::verdict(
        input["held"].as_f64().unwrap_or(0.0),
        &levels,
        input["transcript"].as_str().unwrap_or_default(),
    )
    .as_str()
    .into()
}

fn void_notice(input: &Value) -> Value {
    let verdict = match input["verdict"].as_str().unwrap_or_default() {
        "tooShort" => Verdict::TooShort,
        "silent" => Verdict::Silent,
        "drowned" => Verdict::Drowned,
        "noWords" => Verdict::NoWords,
        _ => Verdict::Speech,
    };
    void_dictation::notice(verdict, input["microphone"].as_str().unwrap_or_default())
        .map(|notice| json!({ "title": notice.title, "detail": notice.detail }))
        .into()
}

fn judge(input: &Value) -> Value {
    delivery_readback::judge(
        input["written"].as_str().unwrap_or_default(),
        input["atRange"].as_str(),
        input["wholeValue"].as_str(),
    )
    .serialized()
    .into()
}

fn target_change(input: &Value) -> Value {
    let flag = |key: &str| input[key].as_bool().unwrap_or(false);
    delivery_target::change(TargetComparison {
        app_same: flag("appSame"),
        window_same: flag("windowSame"),
        field_same: flag("fieldSame"),
        field_found: flag("fieldFound"),
    })
    .map(Change::as_str)
    .into()
}

/// A reason built from its key and the names it may carry.
fn offer_reason(input: &Value) -> Value {
    let name = |key: &str| input[key].as_str().map(str::to_owned);
    let reason = match OfferReason::from_key(input["key"].as_str().unwrap_or_default()) {
        Some(OfferReason::SecureInput {
            holder_is_target, ..
        }) => OfferReason::SecureInput {
            holder: name("holder"),
            holder_is_target,
        },
        Some(OfferReason::TargetChanged { change, .. }) => OfferReason::TargetChanged {
            change,
            app_name: name("appName"),
        },
        Some(other) => other,
        None => return Value::Null,
    };
    json!({ "key": reason.key(), "title": reason.title() })
}

fn outcome(input: &Value) -> Value {
    DeliveryOutcome::from_serialized(input.as_str().unwrap_or_default())
        .map(|o| o.serialized())
        .into()
}

fn secure_input(input: &Value) -> Value {
    let state = SecureInputState::resolve(
        input["active"].as_bool().unwrap_or(false),
        input["holderPID"].as_i64(),
        input["holderName"].as_str(),
        input["targetPID"].as_i64(),
    );
    json!({
        "key": state.key(),
        "offerReasonKey": state.offer_reason().map(|r| r.key()),
    })
}

/// Words in, seconds out.
fn timeout_budget(input: &Value) -> Value {
    cleanup_timeout::budget(input.as_i64().unwrap_or(0)).into()
}

fn timeout_bucket(input: &Value) -> Value {
    cleanup_timeout::bucket(input.as_i64().unwrap_or(0)).into()
}

/// Seconds in, the caption or null out.
fn timeout_cue(input: &Value) -> Value {
    cleanup_timeout::cue(input.as_f64().unwrap_or(0.0)).into()
}

fn parse(input: &Value) -> Value {
    let result = transcript_commands::parse(
        input["transcript"].as_str().unwrap_or_default(),
        input["pressEnter"].as_bool().unwrap_or(false),
        input["sendPhrase"].as_str(),
    );
    json!({
        "transcript": result.transcript,
        "pressEnter": result.should_press_enter_after_paste,
    })
}

fn clock_text(input: &Value) -> Value {
    recording_clock::text(input.as_i64().unwrap_or(0)).into()
}
