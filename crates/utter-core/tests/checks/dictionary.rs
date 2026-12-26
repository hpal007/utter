//! Fixture functions for the dictionary module (see tests/fixtures.rs): replacements, snippets,
//! the export, learning, the Words search, the correction watch and the bias budget.

use super::Check;
use serde_json::{Value, json};
use std::collections::HashSet;
use utter_core::dictionary::correction_learner::{self, Candidate, Extraction};
use utter_core::dictionary::correction_observation::{EndReason, Tally};
use utter_core::dictionary::correction_watch::{self, Action, FieldRead, WatchState};
use utter_core::dictionary::forgotten_words::ForgottenWords;
use utter_core::dictionary::learning::{self, Decision};
use utter_core::dictionary::{
    DictionaryEntry, HeardForm, Id, Kind, Snippet, Source, bias_budget, export, replacements,
    snippet_expansion::{self, Prepared},
    words_search,
};
use utter_core::history::edit_vector::EditVector;

pub const CHECKS: &[(&str, &str, Check)] = &[
    ("replacements.json", "apply", apply),
    ("replacements.json", "applyCounting", apply_counting),
    ("replacements.json", "boostsUsed", boosts_used),
    ("snippet-expansion.json", "prepare", prepare),
    ("snippet-expansion.json", "splice", splice),
    ("dictionary.json", "legacyVocabulary", legacy_vocabulary),
    ("dictionary-learning.json", "decision", decision),
    ("forgotten-words.json", "blocks", blocks),
    ("words-search.json", "entries", search_entries),
    ("words-search.json", "snippets", search_snippets),
    ("words-search.json", "isActive", search_is_active),
    ("correction-learner.json", "extract", extract),
    (
        "correction-learner.json",
        "isPlausibleRespelling",
        is_plausible_respelling,
    ),
    ("correction-learner.json", "tokens", tokens),
    ("correction-observation.json", "tally", tally),
    ("correction-observation.json", "noTextRate", no_text_rate),
    (
        "correction-observation.json",
        "isWorthWatching",
        is_worth_watching,
    ),
    ("correction-watch.json", "steps", watch_steps),
    ("context-learning.json", "candidates", context_candidates),
    ("bias-budget.json", "origin", bias_origin),
    ("bias-budget.json", "pack", bias_pack),
];

fn string(input: &Value, key: &str) -> String {
    input[key].as_str().unwrap_or_default().to_owned()
}

fn objects<'a>(input: &'a Value, key: &str) -> &'a [Value] {
    input[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn strings(input: &Value, key: &str) -> Vec<String> {
    objects(input, key)
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// A rule with its index as id; an unknown kind is a replacement.
fn rules(input: &Value) -> Vec<DictionaryEntry> {
    rules_from(input, "rules")
}

fn rules_from(input: &Value, key: &str) -> Vec<DictionaryEntry> {
    objects(input, key)
        .iter()
        .enumerate()
        .map(|(index, rule)| {
            DictionaryEntry::new(
                Id(index.to_string()),
                string(rule, "word"),
                serde_json::from_value(rule["kind"].clone()).unwrap_or(Kind::Replacement),
                rule["write"].as_str().map(str::to_owned),
                Source::Manual,
            )
        })
        .collect()
}

fn snippets(input: &Value) -> Vec<Snippet> {
    objects(input, "snippets")
        .iter()
        .enumerate()
        .map(|(index, snippet)| Snippet {
            id: Id(index.to_string()),
            command: string(snippet, "command"),
            payload: string(snippet, "payload"),
        })
        .collect()
}

/// The words of the rules whose ids are in `ids`, sorted.
fn words(ids: &HashSet<Id>, rules: &[DictionaryEntry]) -> Vec<String> {
    let mut words: Vec<String> = rules
        .iter()
        .filter(|rule| ids.contains(&rule.id))
        .map(|rule| rule.word.clone())
        .collect();
    words.sort();
    words
}

fn apply(input: &Value) -> Value {
    json!(replacements::apply_counting(&string(input, "text"), &rules(input)).text)
}

fn apply_counting(input: &Value) -> Value {
    let rules = rules(input);
    let applied = replacements::apply_counting(&string(input, "text"), &rules);
    json!({"text": applied.text, "used": words(&applied.used_entry_ids, &rules)})
}

fn boosts_used(input: &Value) -> Value {
    let rules = rules(input);
    json!(words(
        &replacements::boosts_used(&string(input, "text"), &rules),
        &rules
    ))
}

fn prepare(input: &Value) -> Value {
    match snippet_expansion::prepare(&string(input, "transcript"), &snippets(input)) {
        Prepared::None => json!({"kind": "none"}),
        Prepared::WholeUtterance(snippet) => {
            json!({"kind": "wholeUtterance", "command": snippet.command})
        }
        Prepared::Inline { marked, payloads } => {
            json!({"kind": "inline", "marked": marked, "payloads": payloads})
        }
    }
}

fn splice(input: &Value) -> Value {
    let prepared = snippet_expansion::prepare(&string(input, "transcript"), &snippets(input));
    json!(snippet_expansion::splice(
        &string(input, "cleaned"),
        &prepared
    ))
}

fn legacy_vocabulary(input: &Value) -> Value {
    json!(export::words_from_list(input.as_str().unwrap_or_default()))
}

/// The learning decision for a correction (or, with no `heard`, a name seen on screen), given
/// learned boost words with their heard forms, forgotten words, and an everyday list standing in
/// for the spell checker.
fn decision(input: &Value) -> Value {
    let entries: Vec<DictionaryEntry> = objects(input, "entries")
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let mut made = DictionaryEntry::new(
                Id(index.to_string()),
                string(entry, "word"),
                Kind::Boost,
                None,
                Source::Learned,
            );
            made.heard_forms = strings(entry, "heardForms")
                .iter()
                .map(|f| HeardForm::once(f))
                .collect();
            made
        })
        .collect();
    let mut forgotten = ForgottenWords::default();
    for word in strings(input, "forgotten") {
        forgotten.forget::<&str>(&word, &[], 0);
    }
    let everyday = strings(input, "everyday");
    let phrase = string(input, "phrase");
    let decision = match input["heard"].as_str() {
        Some(heard) => learning::decision(&phrase, heard, &entries, &forgotten, &|w| {
            everyday.iter().any(|e| e == w)
        }),
        None => learning::decision_for_name(&phrase, &entries, &forgotten),
    };
    json!(match decision {
        Decision::SkipKnown => "skipKnown".to_owned(),
        Decision::SkipForgotten => "skipForgotten".to_owned(),
        Decision::Learn => "learn".to_owned(),
        Decision::SkipPunctuation => "skipPunctuation".to_owned(),
        Decision::SkipEveryday => "skipEveryday".to_owned(),
        Decision::AddHeardForm { entry, form } => {
            let word = entries
                .iter()
                .find(|e| e.id == entry)
                .map_or("?", |e| e.word.as_str());
            format!("addHeardForm:{word}:{form}")
        }
    })
}

fn blocks(input: &Value) -> Value {
    let mut words = ForgottenWords::default();
    for entry in objects(input, "forget") {
        words.forget(&string(entry, "word"), &strings(entry, "heardForms"), 0);
    }
    for word in strings(input, "unforget") {
        words.unforget(&word);
    }
    let check = &input["check"];
    json!(words.blocks(&string(check, "phrase"), check["heard"].as_str()))
}

fn search_entries(input: &Value) -> Value {
    let rules = rules_from(input, "entries");
    let found = words_search::entries(&rules, &string(input, "query"));
    json!(found.iter().map(|e| e.word.as_str()).collect::<Vec<_>>())
}

fn search_snippets(input: &Value) -> Value {
    let snippets = snippets(input);
    let found = words_search::snippets(&snippets, &string(input, "query"));
    json!(found.iter().map(|s| s.command.as_str()).collect::<Vec<_>>())
}

fn search_is_active(input: &Value) -> Value {
    json!(words_search::is_active(input.as_str().unwrap_or_default()))
}

fn vector_counts(vector: EditVector) -> Value {
    json!({
        "matched": vector.matched,
        "substituted": vector.substituted,
        "deleted": vector.deleted,
        "inserted": vector.inserted,
    })
}

fn candidates_json(candidates: &[Candidate]) -> Value {
    candidates
        .iter()
        .map(|c| json!({"phrase": c.phrase, "observedSource": c.observed_source}))
        .collect()
}

fn extract(input: &Value) -> Value {
    correction_learner::extract(&string(input, "delivered"), &string(input, "current")).map_or(
        Value::Null,
        |found| {
            json!({
                "vector": vector_counts(found.vector),
                "candidates": candidates_json(&found.candidates),
            })
        },
    )
}

fn is_plausible_respelling(input: &Value) -> Value {
    json!(correction_learner::is_plausible_respelling(
        &string(input, "heard"),
        &string(input, "write")
    ))
}

fn tokens(input: &Value) -> Value {
    let tokens = correction_learner::tokens(input.as_str().unwrap_or_default());
    json!(tokens.iter().map(|t| t.text.as_str()).collect::<Vec<_>>())
}

fn tally_of(input: &Value) -> Tally {
    let mut tally = Tally::default();
    for record in objects(input, "records") {
        let name = string(record, "reason");
        let reason = EndReason::from_name(&name).unwrap_or_else(|| panic!("unknown reason {name}"));
        tally.record(reason, record["bundleID"].as_str());
    }
    tally
}

fn tally(input: &Value) -> Value {
    let tally = tally_of(input);
    json!({"byReason": tally.by_reason, "byAppAndReason": tally.by_app_and_reason})
}

fn no_text_rate(input: &Value) -> Value {
    json!(tally_of(input).no_text_rate(&string(input, "bundleID")))
}

fn is_worth_watching(input: &Value) -> Value {
    json!(tally_of(input).is_worth_watching(input["bundleID"].as_str()))
}

/// Runs the correction watch over a list of reads and returns its actions up to the first that
/// ends it. A found read's vector is three matched and one substituted per candidate.
fn watch_steps(input: &Value) -> Value {
    let mut state = WatchState::default();
    let mut actions = Vec::new();
    for step in objects(input, "reads") {
        let kind = string(step, "read");
        let read = if let Some(reason) = kind.strip_prefix("stop:") {
            FieldRead::Stop(
                EndReason::from_name(reason).unwrap_or_else(|| panic!("unknown {kind}")),
            )
        } else {
            match kind.as_str() {
                "found" => {
                    let candidates: Vec<Candidate> = objects(step, "candidates")
                        .iter()
                        .map(|c| Candidate {
                            phrase: string(c, "phrase"),
                            observed_source: string(c, "observedSource"),
                        })
                        .collect();
                    FieldRead::Found(Extraction {
                        vector: EditVector {
                            matched: 3,
                            substituted: candidates.len() as i64,
                            ..EditVector::default()
                        },
                        candidates,
                    })
                }
                "otherText" => FieldRead::OtherText,
                "empty" => FieldRead::Empty,
                "noTarget" => FieldRead::NoTarget,
                "movedAway" => FieldRead::MovedAway,
                other => panic!("unknown read {other}"),
            }
        };
        let saw_return = step["sawReturn"].as_bool().unwrap_or(false);
        let (next, action) = correction_watch::step(&state, read, saw_return);
        state = next;
        let done = !matches!(action, Action::KeepWatching(_));
        actions.push(match action {
            Action::KeepWatching(reason) => format!("keepWatching:{}", reason.as_str()),
            Action::Learn(candidates, settling) => format!(
                "learn:{}:{}",
                settling.as_str(),
                candidates
                    .iter()
                    .map(|c| c.phrase.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Action::End(reason) => format!("end:{}", reason.as_str()),
        });
        if done {
            break;
        }
    }
    json!(actions)
}

/// Names from the screen worth learning; blocked words are compared lowercased.
fn context_candidates(input: &Value) -> Value {
    let blocked = strings(input, "blocked");
    let everyday = strings(input, "everyday");
    json!(learning::context_candidates(
        &strings(input, "offered"),
        &string(input, "delivered"),
        &|w| everyday.iter().any(|e| e == w),
        &|w| blocked.contains(&w.to_lowercase()),
    ))
}

/// `now` is Unix second 1,800,000,000 and a used entry was used once.
const BIAS_NOW: i64 = 1_800_000_000;

fn bias_entry(input: &Value) -> DictionaryEntry {
    let kind = match input["kind"].as_str() {
        Some("replacement") => Kind::Replacement,
        _ => Kind::Boost,
    };
    let source = match input["source"].as_str() {
        Some("learned") => Source::Learned,
        _ => Source::Manual,
    };
    let write = (kind == Kind::Replacement).then(|| "x".to_owned());
    let mut entry = DictionaryEntry::new(Id::default(), string(input, "word"), kind, write, source);
    entry.last_used = input["lastUsedDaysAgo"]
        .as_f64()
        .map(|days| BIAS_NOW - (days * 86_400.0) as i64);
    entry.use_count = i64::from(entry.last_used.is_some());
    entry.heard_forms = strings(input, "heardForms")
        .iter()
        .map(|f| HeardForm::once(f))
        .collect();
    entry
}

fn bias_origin(input: &Value) -> Value {
    bias_budget::origin(&bias_entry(input)).as_str().into()
}

fn bias_pack(input: &Value) -> Value {
    let entries: Vec<DictionaryEntry> = objects(input, "entries").iter().map(bias_entry).collect();
    let limit = input["limit"]
        .as_u64()
        .map_or(bias_budget::MAX_TERMS, |l| l as usize);
    json!(bias_budget::pack(&entries, BIAS_NOW, limit))
}
