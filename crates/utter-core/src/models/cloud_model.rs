//! Per-model request options for cloud cleanup, and stripping `<think>` blocks from replies.

use regex::Regex;
use std::sync::LazyLock;

/// The model Groq is asked for when Settings names none.
pub const DEFAULT_GROQ_MODEL: &str = "openai/gpt-oss-20b";

/// The request options one model needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModelConfig {
    pub reasoning_effort: Option<&'static str>,
    pub include_reasoning: Option<bool>,
    pub strip_think_tags: bool,
}

/// The options for `model`, as stored or typed; a model not listed gets none.
pub fn config(model: &str) -> ModelConfig {
    let mut name = model.trim().to_lowercase();
    if name == "qwen3.8-27b" {
        name = "qwen/qwen3.8-27b".into();
    } else if name == "gpt-oss-20b" || name == "gpt-oss-120b" {
        name = format!("openai/{name}");
    }
    match name.as_str() {
        // Reasoning kept short and out of the reply.
        "openai/gpt-oss-20b" | "openai/gpt-oss-120b" => ModelConfig {
            reasoning_effort: Some("low"),
            include_reasoning: Some(false),
            strip_think_tags: false,
        },
        // Reasoning off; any that comes is in `<think>` tags in the reply.
        "qwen/qwen3.8-27b" => ModelConfig {
            reasoning_effort: Some("none"),
            include_reasoning: Some(false),
            strip_think_tags: true,
        },
        _ => ModelConfig::default(),
    }
}

static CLOSED_THINK: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(r"^(?:\s*<think>[\s\S]*?</think>)+").unwrap()
});
static OPEN_THINK: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(r"^\s*<think>[\s\S]*$").unwrap()
});

/// The text without its leading `<think>` blocks, one cut off by the token limit included.
pub fn strip_think_tags(text: &str) -> String {
    let closed = CLOSED_THINK.replace(text, "");
    OPEN_THINK.replace(&closed, "").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpt_oss_and_qwen_get_their_knobs() {
        assert_eq!(config("gpt-oss-20b").reasoning_effort, Some("low"));
        assert_eq!(
            config(" OpenAI/GPT-OSS-120B ").include_reasoning,
            Some(false)
        );
        assert!(config("qwen3.8-27b").strip_think_tags);
        assert_eq!(config("gpt-4.1-mini"), ModelConfig::default());
    }

    #[test]
    fn think_blocks_are_cut() {
        assert_eq!(
            strip_think_tags("<think>a</think>\n<think>b</think> Hi."),
            "Hi."
        );
        assert_eq!(strip_think_tags("<think>cut off"), "");
        assert_eq!(
            strip_think_tags("Hi <think>x</think>"),
            "Hi <think>x</think>"
        );
    }
}
