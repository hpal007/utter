//! The `llama-server` helper's command line: loopback only, every layer on the GPU, one slot,
//! thinking off, greedy decoding, and speculative decoding with the model's drafter or, for a
//! model whose reply copies its input, n-grams from the prompt. Options for sliding-window models
//! and for turning off a GGUF's default repeat penalty.

/// The model one helper runs, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperModel {
    /// The name requests ask for, the helper's alias.
    pub id: String,
    pub model_file: String,
    /// The model's multi-token-prediction drafter; `None` runs without one.
    pub draft_file: Option<String>,
    /// With no drafter, speculate with n-grams from the prompt: for cleanup, whose reply is
    /// mostly the transcript it was given.
    pub drafts_from_prompt: bool,
    pub context_tokens: u32,
    /// Cache the whole context for a sliding-window model (`--swa-full`), so a request reuses
    /// the cached system prompt instead of restoring a checkpoint.
    pub swa_full: bool,
    /// Turn off the repeat penalty the GGUF carries as a default (`--repeat-penalty 1.0`): LFM3's
    /// 1.1 drops words a cleanup must keep.
    pub no_repeat_penalty: bool,
}

/// The cleanup context size.
pub const CLEANUP_CONTEXT_TOKENS: u32 = 4_096;
/// The meeting summary's context size: a 12,000-character part, the instructions and a
/// 1,024-token reply.
pub const MEETING_SUMMARY_CONTEXT_TOKENS: u32 = 16_384;
/// N-gram speculation from the prompt: the last `N` tokens written are looked up in the prompt,
/// and the `M` tokens after the match are tried at once.
const NGRAM_N: &str = "3";
const NGRAM_M: &str = "16";

/// The helper's arguments for `model` on `port`.
pub fn arguments(model: &HelperModel, port: u16) -> Vec<String> {
    let mut arguments = [
        "-m",
        &model.model_file,
        "--alias",
        &model.id,
        "--host",
        "127.0.0.1",
        "--port",
        &port.to_string(),
        "-c",
        &model.context_tokens.to_string(),
        "-ngl",
        "99",
        "-np",
        "1",
        "--no-webui",
        "--jinja",
        "--chat-template-kwargs",
        r#"{"enable_thinking":false}"#,
        "--temp",
        "0",
    ]
    .iter()
    .map(|a| (*a).to_owned())
    .collect::<Vec<_>>();
    if let Some(draft_file) = &model.draft_file {
        arguments.extend(
            ["--spec-type", "draft-mtp", "--spec-draft-model", draft_file].map(str::to_owned),
        );
    } else if model.drafts_from_prompt {
        arguments.extend(
            [
                "--spec-type",
                "ngram-simple",
                "--spec-ngram-simple-size-n",
                NGRAM_N,
                "--spec-ngram-simple-size-m",
                NGRAM_M,
            ]
            .map(str::to_owned),
        );
    }
    if model.swa_full {
        arguments.push("--swa-full".to_owned());
    }
    if model.no_repeat_penalty {
        arguments.extend(["--repeat-penalty", "1.0"].map(str::to_owned));
    }
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cleanup_command_line() {
        let model = HelperModel {
            id: "s1-mini".into(),
            model_file: "/m/s1.gguf".into(),
            draft_file: None,
            drafts_from_prompt: false,
            context_tokens: CLEANUP_CONTEXT_TOKENS,
            swa_full: false,
            no_repeat_penalty: false,
        };
        assert_eq!(
            arguments(&model, 51_234).join(" "),
            "-m /m/s1.gguf --alias s1-mini --host 127.0.0.1 --port 51234 -c 4096 -ngl 99 -np 1 \
             --no-webui --jinja --chat-template-kwargs {\"enable_thinking\":false} --temp 0"
        );
    }

    /// Gemma runs with its drafter and a 16,384 context.
    #[test]
    fn a_model_with_a_drafter_guesses_ahead_with_it() {
        let model = HelperModel {
            id: "gemma-4-e4b".into(),
            model_file: "/m/g.gguf".into(),
            draft_file: Some("/m/mtp.gguf".into()),
            drafts_from_prompt: true,
            context_tokens: MEETING_SUMMARY_CONTEXT_TOKENS,
            swa_full: false,
            no_repeat_penalty: false,
        };
        let line = arguments(&model, 1).join(" ");
        assert!(line.contains(" -c 16384 "));
        // The drafter wins over guesses from the prompt.
        assert!(line.ends_with(" --temp 0 --spec-type draft-mtp --spec-draft-model /m/mtp.gguf"));
    }

    /// Cleanup, whose reply copies the transcript, guesses ahead from the prompt.
    #[test]
    fn a_model_that_copies_its_input_guesses_from_the_prompt() {
        let model = HelperModel {
            id: "cleanup".into(),
            model_file: "/m/c.gguf".into(),
            draft_file: None,
            drafts_from_prompt: true,
            context_tokens: CLEANUP_CONTEXT_TOKENS,
            swa_full: false,
            no_repeat_penalty: false,
        };
        assert!(arguments(&model, 1).join(" ").ends_with(
            " --temp 0 --spec-type ngram-simple --spec-ngram-simple-size-n 3 \
             --spec-ngram-simple-size-m 16"
        ));
    }

    /// Cleanup on Gemma 4 E2B, a sliding-window model, runs with its drafter and its whole
    /// context cached.
    #[test]
    fn a_sliding_window_model_caches_its_whole_context() {
        let model = HelperModel {
            id: "cleanup-gemma".into(),
            model_file: "/m/g.gguf".into(),
            draft_file: Some("/m/mtp.gguf".into()),
            drafts_from_prompt: false,
            context_tokens: CLEANUP_CONTEXT_TOKENS,
            swa_full: true,
            no_repeat_penalty: false,
        };
        assert!(arguments(&model, 1).join(" ").ends_with(
            " -c 4096 -ngl 99 -np 1 --no-webui --jinja --chat-template-kwargs \
             {\"enable_thinking\":false} --temp 0 --spec-type draft-mtp --spec-draft-model \
             /m/mtp.gguf --swa-full"
        ));
    }

    /// Cleanup on LFM3: its whole context cached, no guessing ahead, its repeat penalty off.
    #[test]
    fn a_model_whose_gguf_carries_a_repeat_penalty_runs_without_it() {
        let model = HelperModel {
            id: "cleanup-lfm3".into(),
            model_file: "/m/l.gguf".into(),
            draft_file: None,
            drafts_from_prompt: false,
            context_tokens: CLEANUP_CONTEXT_TOKENS,
            swa_full: true,
            no_repeat_penalty: true,
        };
        assert!(arguments(&model, 1).join(" ").ends_with(
            " -c 4096 -ngl 99 -np 1 --no-webui --jinja --chat-template-kwargs \
             {\"enable_thinking\":false} --temp 0 --swa-full --repeat-penalty 1.0"
        ));
    }
}
