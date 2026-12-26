//! Engine labels: the strings stored in History for what produced a stage's text, such as
//! `local:nemotron-3.5-1120ms`, `groq:openai/gpt-oss-20b` or `none (after cloud failed)`.

use crate::providers::Url;

/// The word for the built-in source, and for a stage that ran on this computer.
pub const LOCAL: &str = "local";
/// The stage did not run.
pub const NONE: &str = "none";
/// The cloud provider, inside a fallback marker.
pub const CLOUD: &str = "cloud";

/// A model the app runs itself: `local:<id>`.
pub fn local_model(id: &str) -> String {
    format!("{LOCAL}:{id}")
}

/// A cleanup model file on this computer: `local:file:<file name>`, the name only, so no folder
/// (and no user name) is stored.
pub fn local_file(file_name: &str) -> String {
    local_model(&format!("file:{file_name}"))
}

/// A cloud model: `<provider>:<model>`.
pub fn cloud(provider: &str, model: &str) -> String {
    format!("{provider}:{model}")
}

/// The provider half of a cloud label, read off the address's host: `api.groq.com` is `groq`,
/// `localhost` is `localhost`, `[::1]` is `::1`, and no host (as Foundation's `URL.host` reads
/// it) is `cloud`.
pub fn provider_name(base_url: &str) -> String {
    let Some(host) = Url::parse(base_url).and_then(|url| url.host) else {
        return CLOUD.into();
    };
    host.split('.')
        .find(|label| !label.is_empty() && *label != "api" && *label != "www")
        .unwrap_or(&host)
        .to_owned()
}

/// `<what ran> (after <what failed> failed)`.
pub fn after_failed(source: &str, on: &str) -> String {
    format!("{on} (after {source} failed)")
}

/// Cleanup that was attempted and produced nothing, distinct from `none`.
pub fn failed(source: &str) -> String {
    after_failed(source, NONE)
}

/// The label without its fallback marker: what produced the text.
pub fn producer(label: &str) -> &str {
    let Some(rest) = label.strip_suffix(" failed)") else {
        return label;
    };
    match rest.rfind(" (after ") {
        Some(at) => &label[..at],
        None => label,
    }
}

/// The source a fallback marker names as having failed, `None` without one.
pub fn failed_source(label: &str) -> Option<&str> {
    let rest = label.strip_suffix(" failed)")?;
    let at = rest.rfind(" (after ")?;
    Some(&rest[at + " (after ".len()..])
}

/// Whether the stage ran on this computer: the built-in engine or a model the app runs itself,
/// read off the whole label, so the built-in engine taking over from another is not.
pub fn is_on_device(label: &str) -> bool {
    label == LOCAL || label.starts_with(LOCAL_PREFIX)
}

const LOCAL_PREFIX: &str = "local:";

/// The downloadable cleanup models named here, by id and name; Utter's own are named by the
/// catalog ([`name_models`]).
const KNOWN_CLEANUP_MODELS: &[(&str, &str)] = &[("s1-mini", "S1-mini")];

/// Display names from the cleanup catalog, by id and by each id an entry replaces.
static CATALOG_NAMES: std::sync::RwLock<Vec<(String, String)>> = std::sync::RwLock::new(Vec::new());

/// Sets the models' display names (speech and cleanup), for History.
pub fn name_models(names: Vec<(String, String)>) {
    *CATALOG_NAMES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = names;
}

/// The name the catalog gives `id`.
fn catalog_name(id: &str) -> Option<String> {
    CATALOG_NAMES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(known, _)| known == id)
        .map(|(_, name)| name.clone())
}

/// A model file's name as shown: the last path component without its extension, or
/// "Utter model" with no path.
fn file_model_name(path: &str) -> String {
    if path.is_empty() {
        return "Utter model".into();
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[..dot].to_owned(),
        _ => name.to_owned(),
    }
}

/// Who ran it, for History's chips: "Nemotron", "cleanup-v2-Q6_K", "groq".
pub fn display_provider(label: &str) -> Option<String> {
    let label = producer(label);
    if label.is_empty() || label == NONE {
        return None;
    }
    if label == LOCAL {
        return Some("Apple".into());
    }
    if let Some(id) = label.strip_prefix(LOCAL_PREFIX) {
        if let Some((_, name)) = KNOWN_CLEANUP_MODELS.iter().find(|(known, _)| *known == id) {
            return Some((*name).into());
        }
        if let Some(name) = catalog_name(id) {
            return Some(name);
        }
        if let Some(path) = id.strip_prefix("file:") {
            return Some(file_model_name(path));
        }
        for (prefix, name) in [
            ("nemotron", "Nemotron"),
            ("cohere", "Cohere"),
            ("tinyasr", "TinyASR"),
            ("parakeet", "Parakeet"),
            ("whisper", "Whisper"),
        ] {
            if id.starts_with(prefix) {
                return Some(name.into());
            }
        }
        return Some(id.to_owned());
    }
    if let Some(server) = label.strip_prefix("server@") {
        return Some(server.split('|').next().unwrap_or(server).to_owned());
    }
    Some(label.split(':').next().unwrap_or(label).to_owned())
}

/// Provider and model for a cloud stage, "groq · gpt-oss-20b"; the provider alone otherwise.
pub fn display(label: &str) -> Option<String> {
    let provider = display_provider(label)?;
    let producer = producer(label);
    if producer == LOCAL || producer.starts_with(LOCAL_PREFIX) {
        return Some(provider);
    }
    let model = match producer.strip_prefix("server@") {
        Some(server) => server.split_once('|').map(|(_, model)| model),
        None => producer.split_once(':').map(|(_, model)| model),
    };
    // The last non-empty part after a `/`.
    let model = model
        .map(|m| m.split('/').rfind(|part| !part.is_empty()).unwrap_or(m))
        .filter(|m| !m.is_empty());
    Some(match model {
        Some(model) => format!("{provider} \u{00B7} {model}"),
        None => provider,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_written_in_the_shared_format() {
        assert_eq!(
            local_model("nemotron-3.5-1120ms"),
            "local:nemotron-3.5-1120ms"
        );
        assert_eq!(local_file("cleanup-v2.gguf"), "local:file:cleanup-v2.gguf");
        assert_eq!(
            cloud("groq", "openai/gpt-oss-20b"),
            "groq:openai/gpt-oss-20b"
        );
        assert_eq!(failed(CLOUD), "none (after cloud failed)");
        assert_eq!(
            after_failed(LOCAL, &cloud("groq", "whisper-large-v3")),
            "groq:whisper-large-v3 (after local failed)"
        );
    }

    #[test]
    fn the_provider_is_named_by_its_host() {
        assert_eq!(provider_name("https://api.groq.com/openai/v1"), "groq");
        assert_eq!(provider_name("https://api.openai.com/v1"), "openai");
        assert_eq!(provider_name("https://openrouter.ai/api/v1"), "openrouter");
        assert_eq!(provider_name("http://localhost:8080/v1"), "localhost");
        assert_eq!(provider_name("http://user@www.example.com"), "example");
        assert_eq!(provider_name("not an address"), "cloud");
        assert_eq!(provider_name("https://www.example.org/v1"), "example");
        assert_eq!(provider_name(""), "cloud");
        // Foundation's `URL.host`: an IP literal without brackets; nil for a malformed address.
        assert_eq!(provider_name("http://[::1]:8080/v1"), "::1");
        assert_eq!(provider_name("http://127.0.0.1:8080/v1"), "127");
        assert_eq!(provider_name("http://host:port/v1"), "cloud");
        assert_eq!(provider_name(" https://api.groq.com/openai/v1"), "cloud");
    }

    #[test]
    fn labels_display_and_place() {
        assert_eq!(
            display_provider("local:s1-mini").as_deref(),
            Some("S1-mini")
        );
        assert_eq!(
            display_provider("local:s1-mini (after server failed)").as_deref(),
            Some("S1-mini")
        );
        name_models(vec![
            ("cleanup-a".into(), "Cleanup A".into()),
            ("old-a".into(), "Cleanup A".into()),
        ]);
        assert_eq!(
            display_provider("local:cleanup-a").as_deref(),
            Some("Cleanup A")
        );
        assert_eq!(
            display_provider("local:old-a").as_deref(),
            Some("Cleanup A")
        );
        assert_eq!(display_provider("local:gone").as_deref(), Some("gone"));
        assert_eq!(
            display_provider("local:file:/m/utter-cleanup.q6.bin").as_deref(),
            Some("utter-cleanup.q6")
        );
        assert_eq!(
            display_provider("local:file:").as_deref(),
            Some("Utter model")
        );
        assert!(is_on_device("local:s1-mini"));
        assert!(is_on_device("local:parakeet"));
        assert!(!is_on_device("local (after cloud failed)"));
        assert!(!is_on_device("localhost:qwen3"));
        assert_eq!(
            display("localhost:qwen/qwen3").as_deref(),
            Some("localhost \u{00B7} qwen3")
        );
        assert_eq!(
            display("groq:qwen/qwen3.8-27b").as_deref(),
            Some("groq \u{00B7} qwen3.8-27b")
        );
        assert_eq!(
            display("server@127.0.0.1:8888|unsloth/Qwen3.5-2B-MTP-GGUF").as_deref(),
            Some("127.0.0.1:8888 \u{00B7} Qwen3.5-2B-MTP-GGUF")
        );
        assert_eq!(display("groq:org/").as_deref(), Some("groq \u{00B7} org"));
        assert_eq!(display("local:parakeet").as_deref(), Some("Parakeet"));
    }

    #[test]
    fn labels_display_for_history() {
        assert_eq!(
            display("local:nemotron-3.5-1120ms").as_deref(),
            Some("Nemotron")
        );
        assert_eq!(display("local:nemotron").as_deref(), Some("Nemotron"));
        assert_eq!(
            display("local:file:/models/cleanup-v2-Q6_K.gguf").as_deref(),
            Some("cleanup-v2-Q6_K")
        );
        assert_eq!(
            display("local:file:cleanup.gguf").as_deref(),
            Some("cleanup")
        );
        assert_eq!(display("local").as_deref(), Some("Apple"));
        assert_eq!(display("none"), None);
        assert_eq!(display("none (after cloud failed)"), None);
        assert_eq!(
            display("groq:openai/gpt-oss-20b (after local failed)").as_deref(),
            Some("groq \u{00B7} gpt-oss-20b")
        );
        assert_eq!(
            display("server@127.0.0.1:8080|large-v3").as_deref(),
            Some("127.0.0.1:8080 \u{00B7} large-v3")
        );
        assert!(is_on_device("local:nemotron-3.5-1120ms"));
        assert!(is_on_device("local"));
        assert!(!is_on_device(
            "groq:openai/gpt-oss-20b (after local failed)"
        ));
    }
}
