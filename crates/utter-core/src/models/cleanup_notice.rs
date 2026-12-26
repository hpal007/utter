//! The notice a dictation shows when cleanup fell back to another engine or did not run.

use super::engine_label;
use crate::providers;

/// A notice's two lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub detail: String,
}

/// The notice for an engine label, or `None` when the requested engine ran with no fallback.
pub fn notice(engine: &str) -> Option<Notice> {
    if engine.is_empty() {
        return None;
    }
    let failed = engine_label::failed_source(engine);
    let producer = engine_label::producer(engine);
    if producer == engine_label::NONE {
        return Some(Notice {
            title: "Cleanup didn't run".into(),
            detail: match failed {
                Some(source) => format!(
                    "{} failed. Your words were delivered as heard.",
                    name_of(source)
                ),
                None => "Your words were delivered as heard.".into(),
            },
        });
    }
    let failed = failed?;
    let served = served_by(engine).unwrap_or_else(|| "another engine".into());
    Some(Notice {
        title: "Cleanup fell back".into(),
        detail: if served == "this computer" {
            format!(
                "{} failed. Cleaned on this computer instead.",
                name_of(failed)
            )
        } else {
            format!("{} failed. Cleaned by {served} instead.", name_of(failed))
        },
    })
}

/// The display name of what cleaned the text: a cloud provider by its preset's name.
fn served_by(engine: &str) -> Option<String> {
    let provider = engine_label::display_provider(engine)?;
    // A model on this computer is named by where it ran, never by its file.
    if engine_label::is_on_device(engine_label::producer(engine)) {
        return Some("this computer".into());
    }
    Some(
        providers::CLOUD
            .iter()
            .find(|preset| {
                preset
                    .base_url
                    .is_some_and(|url| engine_label::provider_name(url) == provider)
            })
            .map_or(provider, |preset| preset.name.to_owned()),
    )
}

/// The failed source of a fallback marker, capitalised to open a sentence.
fn name_of(source: &str) -> String {
    match source {
        engine_label::LOCAL => "On-device cleanup".into(),
        "server" => "Your server".into(),
        engine_label::CLOUD => "The cloud".into(),
        other => {
            let mut letters = other.chars();
            letters.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(letters).collect()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_when_nothing_dropped() {
        assert_eq!(notice(""), None);
        assert_eq!(
            notice(&engine_label::cloud("groq", "openai/gpt-oss-20b")),
            None
        );
        assert_eq!(notice(&engine_label::local_file("cleanup-v2.gguf")), None);
    }

    #[test]
    fn cleanup_did_not_run() {
        let notice = notice(&engine_label::failed(engine_label::CLOUD)).expect("a notice");
        assert_eq!(notice.title, "Cleanup didn't run");
        assert_eq!(
            notice.detail,
            "The cloud failed. Your words were delivered as heard."
        );
        assert_eq!(
            super::notice(engine_label::NONE).expect("a notice").detail,
            "Your words were delivered as heard."
        );
    }

    #[test]
    fn fell_back_to_another_engine() {
        let to_cloud = engine_label::after_failed(
            engine_label::LOCAL,
            &engine_label::cloud("groq", "openai/gpt-oss-20b"),
        );
        let notice = notice(&to_cloud).expect("a notice");
        assert_eq!(notice.title, "Cleanup fell back");
        assert_eq!(
            notice.detail,
            "On-device cleanup failed. Cleaned by Groq instead."
        );
        let to_file = engine_label::after_failed(
            engine_label::CLOUD,
            &engine_label::local_file("cleanup-v2-Q6_K.gguf"),
        );
        assert_eq!(
            super::notice(&to_file).expect("a notice").detail,
            "The cloud failed. Cleaned on this computer instead."
        );
    }
}
