//! HTTP calls for cleanup: one request to the local helper or a cloud provider's
//! OpenAI-compatible endpoint, or to Anthropic's Messages API for Claude; plus connection
//! warm-ups and the provider's model list. No retries.

use std::fmt;
use std::io::Read;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use utter_core::models::cleanup_model::{self, CleanupProfile};
use utter_core::models::cloud_model;
use utter_core::models::engine_policy::{self, CleanupFailure};
use utter_core::providers;
use utter_core::style::AppCategory;

/// Why a cleanup request failed.
#[derive(Debug, thiserror::Error)]
pub enum CleanupError {
    #[error("the cleanup request failed: {0}")]
    Request(String),
    #[error("the cleanup request timed out")]
    TimedOut,
    #[error("the helper answered HTTP {0}")]
    Status(u16),
    #[error("the helper's answer could not be read: {0}")]
    Answer(String),
    #[error("the cleanup was cut off by its token budget")]
    Truncated,
    #[error("the cleanup came back empty")]
    Empty,
}

impl CleanupError {
    /// The failure kind, which decides whether the fallback engine takes over.
    pub fn failure(&self) -> CleanupFailure {
        match self {
            CleanupError::Request(_) => CleanupFailure::HostUnreachable,
            CleanupError::TimedOut => CleanupFailure::TimedOut,
            CleanupError::Status(status) => engine_policy::cleanup_failure_for_status(*status),
            CleanupError::Answer(_) => CleanupFailure::MalformedResponse,
            CleanupError::Truncated | CleanupError::Empty => CleanupFailure::UnusableOutput,
        }
    }
}

/// A failed cloud request, with the provider's error message when it sent one.
#[derive(Debug)]
pub struct CloudError {
    pub error: CleanupError,
    /// The provider's error message on a non-success answer, shortened.
    pub provider_message: Option<String>,
    /// The provider's `Retry-After` in seconds, when given as a number.
    pub retry_after: Option<f64>,
}

impl CloudError {
    /// The failure kind, which decides whether the fallback engine takes over.
    pub fn failure(&self) -> CleanupFailure {
        self.error.failure()
    }
}

impl From<CleanupError> for CloudError {
    fn from(error: CleanupError) -> Self {
        Self {
            error,
            provider_message: None,
            retry_after: None,
        }
    }
}

impl fmt::Display for CloudError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.error, &self.provider_message) {
            (CleanupError::Status(code), Some(message)) => {
                write!(f, "the provider answered HTTP {code}: {message}")
            }
            (CleanupError::Status(code), None) => write!(f, "the provider answered HTTP {code}"),
            (CleanupError::Answer(_), Some(message)) => {
                write!(f, "the provider answered with an error: {message}")
            }
            (CleanupError::Answer(why), None) => {
                write!(f, "the provider's answer could not be read: {why}")
            }
            (error, _) => error.fmt(f),
        }
    }
}

impl std::error::Error for CloudError {}

/// Most bytes of an error body read for the provider's message.
const ERROR_BODY_BYTES: u64 = 16 * 1024;
/// Most characters kept of the provider's message.
const PROVIDER_MESSAGE_CHARS: usize = 160;

const CLOUD_CONNECT: Duration = Duration::from_secs(10);
/// Time limit for the key check's `GET /models`.
const MODELS_TIMEOUT: Duration = Duration::from_secs(10);

/// A client for the loopback helper: never through a system proxy.
///
/// Building fails only when the TLS backend or the system's resolver settings cannot load,
/// where `Client::new()` panics too; no other client stands in, since one would go through
/// the system proxy.
pub fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .expect("the HTTP client for the cleanup helper could not be built (TLS or resolver)")
}

/// A client for cloud providers: the system proxy applies. Fails as [`client`] does.
pub fn cloud_client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .connect_timeout(CLOUD_CONNECT)
        .build()
        .expect("the HTTP client for cloud providers could not be built (TLS or resolver)")
}

/// The model's reply from `url` (a provider's `/chat/completions`), trimmed: `temperature` 0, the
/// model's reasoning settings, no `max_tokens`, `<think>` blocks cut where the model emits them.
/// The key goes only in the auth header, and only when there is one.
pub fn clean_cloud(
    client: &reqwest::blocking::Client,
    url: &str,
    api_key: &str,
    model: &str,
    system_prompt: &str,
    user_message: &str,
    timeout: Duration,
) -> Result<String, CloudError> {
    chat(
        client,
        url,
        api_key,
        model,
        system_prompt,
        user_message,
        0.0,
        timeout,
    )
}

/// One chat request to `url` at `temperature`, as [`clean_cloud`] sends it; Cursor Context
/// sends it at 0.2.
#[allow(clippy::too_many_arguments)]
pub fn chat(
    client: &reqwest::blocking::Client,
    url: &str,
    api_key: &str,
    model: &str,
    system_prompt: &str,
    user_message: &str,
    temperature: f64,
    timeout: Duration,
) -> Result<String, CloudError> {
    cloud_chat(
        client,
        url,
        api_key,
        model,
        system_prompt,
        user_message,
        temperature,
        timeout,
        None,
    )
}

/// [`chat`] with the reply capped at `max_tokens` when given: used for meeting summaries, so a
/// reply that loops cannot run until the context is full.
#[allow(clippy::too_many_arguments)]
pub fn chat_within(
    client: &reqwest::blocking::Client,
    url: &str,
    api_key: &str,
    model: &str,
    system_prompt: &str,
    user_message: &str,
    temperature: f64,
    timeout: Duration,
    max_tokens: Option<u32>,
) -> Result<String, CleanupError> {
    cloud_chat(
        client,
        url,
        api_key,
        model,
        system_prompt,
        user_message,
        temperature,
        timeout,
        max_tokens,
    )
    .map_err(|e| e.error)
}

/// [`chat_within`], keeping the provider's error message and `Retry-After` on failure.
#[allow(clippy::too_many_arguments)]
pub fn cloud_chat(
    client: &reqwest::blocking::Client,
    url: &str,
    api_key: &str,
    model: &str,
    system_prompt: &str,
    user_message: &str,
    temperature: f64,
    timeout: Duration,
    max_tokens: Option<u32>,
) -> Result<String, CloudError> {
    if providers::speaks_messages_api(url) {
        let request = with_key(client.post(url), url, api_key)
            .timeout(timeout)
            .header(reqwest::header::CONTENT_TYPE, "application/json");
        let body = messages_body(model, system_prompt, user_message, max_tokens);
        let response = successful(
            request.body(body.to_string()).send().map_err(send_error)?,
            api_key,
        )?;
        return Ok(messages_text(&response.text().map_err(read_error)?)?);
    }
    let config = cloud_model::config(model);
    let mut body = json!({
        "model": model,
        "temperature": temperature,
        "messages": [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": user_message},
        ],
    });
    if let Some(tokens) = max_tokens {
        body["max_tokens"] = json!(tokens);
    }
    if let Some(effort) = config.reasoning_effort {
        body["reasoning_effort"] = json!(effort);
    }
    if let Some(include) = config.include_reasoning {
        body["include_reasoning"] = json!(include);
    }
    let request = with_key(client.post(url), url, api_key)
        .timeout(timeout)
        .header(reqwest::header::CONTENT_TYPE, "application/json");
    let text = answer_text(request.body(body.to_string()).send(), api_key)?;
    if config.strip_think_tags {
        let stripped = cloud_model::strip_think_tags(&text);
        if stripped.is_empty() {
            return Err(CleanupError::Empty.into());
        }
        return Ok(stripped);
    }
    Ok(text)
}

const WARM_TIMEOUT: Duration = Duration::from_secs(5);

/// Opens `client`'s connection to the provider at `base_url` (DNS, TCP, TLS), so the cleanup
/// request after key up reuses it. A `HEAD` without the key or any text: whatever the provider
/// answers, the connection is what counts.
pub fn warm(client: &reqwest::blocking::Client, base_url: &str) -> Result<(), CleanupError> {
    client
        .head(base_url)
        .timeout(WARM_TIMEOUT)
        .send()
        .map(|_| ())
        .map_err(send_error)
}

/// Whether the provider at the normalized `base_url` takes `api_key`: asked where it checks keys
/// ([`providers::key_check`]), else by listing its models.
pub fn check_key(
    client: &reqwest::blocking::Client,
    base_url: &str,
    api_key: &str,
) -> Result<(), CloudError> {
    let Some(url) = providers::key_check(base_url) else {
        return list_models(client, &format!("{base_url}/models"), api_key).map(|_| ());
    };
    let request = with_key(client.get(&url), &url, api_key).timeout(MODELS_TIMEOUT);
    successful(request.send().map_err(send_error)?, api_key).map(|_| ())
}

/// The model ids `url` (a provider's `/models`) lists for `api_key`, sorted; this also checks
/// the key.
pub fn list_models(
    client: &reqwest::blocking::Client,
    url: &str,
    api_key: &str,
) -> Result<Vec<String>, CloudError> {
    // Anthropic returns 20 per page unless asked for more.
    let address = match providers::speaks_messages_api(url) {
        true => format!("{url}?limit=1000"),
        false => url.to_owned(),
    };
    let request = with_key(client.get(address), url, api_key).timeout(MODELS_TIMEOUT);
    let response = successful(request.send().map_err(send_error)?, api_key)?;
    let text = response.text().map_err(read_error)?;
    let list: ModelList =
        serde_json::from_str(&text).map_err(|e| CleanupError::Answer(e.to_string()))?;
    let mut ids: Vec<String> = list
        .data
        .into_iter()
        .map(|m| m.id)
        .filter(|id| !id.is_empty())
        .collect();
    ids.sort();
    Ok(ids)
}

/// The model's reply to `transcript`, trimmed, from the helper on `port` serving `model_id`.
pub fn clean(
    client: &reqwest::blocking::Client,
    port: u16,
    model_id: &str,
    profile: CleanupProfile,
    transcript: &str,
    category: AppCategory,
    timeout: Duration,
) -> Result<String, CleanupError> {
    let body = json!({
        "model": model_id,
        "temperature": 0.0,
        "max_tokens": cleanup_model::response_token_budget(transcript),
        "messages": [
            {"role": "system", "content": profile.system_prompt()},
            {"role": "user", "content": profile.user_message(transcript, category)},
        ],
    });
    answer_text(
        client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .timeout(timeout)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send(),
        "",
    )
    .map_err(|e| e.error)
}

/// Time limit for the helper warm-up; longer than the cloud one because a model paged out while
/// idle is read back from disk first.
const HELPER_WARM_TIMEOUT: Duration = Duration::from_secs(10);

/// Has the helper on `port` generate one token after `profile`'s system prompt and a word, so
/// its weights are back in memory, the GPU is awake and the system prompt is cached before the
/// cleanup at key up. The output is ignored.
pub fn warm_helper(
    client: &reqwest::blocking::Client,
    port: u16,
    model_id: &str,
    profile: CleanupProfile,
) -> Result<(), CleanupError> {
    let body = json!({
        "model": model_id,
        "temperature": 0.0,
        "max_tokens": 1,
        "messages": [
            {"role": "system", "content": profile.system_prompt()},
            {"role": "user", "content": profile.user_message("Okay.", AppCategory::default())},
        ],
    });
    let sent = client
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .timeout(HELPER_WARM_TIMEOUT)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
        .send()
        .map_err(send_error)?;
    let status = sent.status();
    if !status.is_success() {
        return Err(CleanupError::Status(status.as_u16()));
    }
    // The connection is reused only once the answer is read.
    sent.bytes().map_err(send_error)?;
    Ok(())
}

/// `choices[0].message.content` of a chat answer, trimmed; a cut-off or empty reply is an error.
fn answer_text(
    sent_request: reqwest::Result<reqwest::blocking::Response>,
    api_key: &str,
) -> Result<String, CloudError> {
    let response = successful(sent_request.map_err(send_error)?, api_key)?;
    let text = response.text().map_err(read_error)?;
    let answer: Answer =
        serde_json::from_str(&text).map_err(|e| CleanupError::Answer(e.to_string()))?;
    // Some providers send a failure as an error body under a success status.
    let choice = answer
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| CloudError {
            error: CleanupError::Answer("no choices".into()),
            provider_message: provider_message_in(&text, api_key),
            retry_after: None,
        })?;
    if choice.finish_reason.as_deref() == Some("length") {
        return Err(CleanupError::Truncated.into());
    }
    let text = choice.message.content.unwrap_or_default();
    let text = text.trim();
    if text.is_empty() {
        return Err(CleanupError::Empty.into());
    }
    Ok(text.to_owned())
}

/// The `anthropic-version` these requests are written for; it accepts no sampling parameters.
const ANTHROPIC_VERSION: &str = "2026-10-21";

/// Claude's reply cap when the caller sets none: room for thinking plus a cleaned dictation,
/// well under the non-streaming request limit.
const CLAUDE_REPLY_TOKENS: u32 = 16_000;

/// Adds `api_key` the way the provider at `url` expects it: Anthropic's in `x-api-key` with the
/// API version, any other as a bearer token when there is one.
fn with_key(
    request: reqwest::blocking::RequestBuilder,
    url: &str,
    api_key: &str,
) -> reqwest::blocking::RequestBuilder {
    if providers::speaks_messages_api(url) {
        return request
            .header("x-api-key", api_key)
            .header("anthropic-version", ANTHROPIC_VERSION);
    }
    if api_key.is_empty() {
        request
    } else {
        request.bearer_auth(api_key)
    }
}

/// Whether `model` takes `output_config.effort`. Every Claude since Opus 4.5 does but Sonnet 4.5
/// and Haiku 4.5, so the models that refuse it are a closed list of older ones, and a new family
/// needs no change here (platform.claude.com/docs/en/build-with-claude/effort).
fn takes_effort(model: &str) -> bool {
    /// Opus 4 and Sonnet 4 go by their dates (`claude-opus-4-20250514`) or as `-4-0`.
    const REFUSE: &[&str] = &[
        "claude-instant",
        "claude-2",
        "claude-3",
        "claude-opus-4-0",
        "claude-opus-4-1",
        "claude-opus-4-2025",
        "claude-sonnet-4-0",
        "claude-sonnet-4-2025",
        "claude-sonnet-4-5",
        "claude-haiku-4-5",
    ];
    let model = model.trim();
    !REFUSE.iter().any(|prefix| model.starts_with(prefix))
}

/// A Messages API request body for Claude. A meeting summary (the only caller with
/// `max_tokens`) thinks at the model's default effort; cleanup and Cursor Context, which someone
/// waits on, at `low`. No temperature, which this API version refuses.
fn messages_body(
    model: &str,
    system_prompt: &str,
    user_message: &str,
    max_tokens: Option<u32>,
) -> serde_json::Value {
    let mut body = json!({
        "model": model,
        "max_tokens": max_tokens.unwrap_or(CLAUDE_REPLY_TOKENS),
        "system": system_prompt,
        "messages": [{"role": "user", "content": user_message}],
    });
    if max_tokens.is_none() && takes_effort(model) {
        body["output_config"] = json!({"effort": "low"});
    }
    body
}

/// The text of a Messages API reply, its text blocks joined and trimmed; thinking is left out.
fn messages_text(text: &str) -> Result<String, CleanupError> {
    let answer: ClaudeAnswer =
        serde_json::from_str(text).map_err(|e| CleanupError::Answer(e.to_string()))?;
    match answer.stop_reason.as_deref() {
        Some("max_tokens") => return Err(CleanupError::Truncated),
        Some("refusal") => return Err(CleanupError::Answer("Claude declined to answer".into())),
        _ => {}
    }
    let text: String = answer
        .content
        .into_iter()
        .filter(|block| block.kind == "text")
        .filter_map(|block| block.text)
        .collect();
    let text = text.trim();
    if text.is_empty() {
        return Err(CleanupError::Empty);
    }
    Ok(text.to_owned())
}

/// `response` when it is a success; else its status, `Retry-After` and the body's message.
fn successful(
    response: reqwest::blocking::Response,
    api_key: &str,
) -> Result<reqwest::blocking::Response, CloudError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(retry_after_seconds);
    let mut body = Vec::new();
    let provider_message = response
        .take(ERROR_BODY_BYTES)
        .read_to_end(&mut body)
        .ok()
        .and_then(|_| provider_message_in(&String::from_utf8_lossy(&body), api_key));
    Err(CloudError {
        error: CleanupError::Status(status.as_u16()),
        provider_message,
        retry_after,
    })
}

/// A `Retry-After` header's delay in seconds; `None` for an HTTP date or anything else.
fn retry_after_seconds(value: &str) -> Option<f64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
}

/// An error body's message on one line of at most [`PROVIDER_MESSAGE_CHARS`] characters: an
/// OpenAI-style `error.message`, else a string `message`, `error` or `detail`, else the body when
/// it is plain text. `None` for an empty or HTML body. `api_key` is masked.
fn provider_message_in(body: &str, api_key: &str) -> Option<String> {
    let text = match serde_json::from_str::<serde_json::Value>(body) {
        Ok(value) => {
            let text = |v: &serde_json::Value| v.as_str().map(str::to_owned);
            value.pointer("/error/message").and_then(text).or_else(|| {
                ["message", "error", "detail"]
                    .iter()
                    .find_map(|k| value.get(k).and_then(text))
            })?
        }
        Err(_) if body.trim_start().starts_with('<') => return None,
        Err(_) => body.to_owned(),
    };
    let mut line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !api_key.is_empty() {
        line = line.replace(api_key, "…");
    }
    if line.chars().count() > PROVIDER_MESSAGE_CHARS {
        let cut: String = line.chars().take(PROVIDER_MESSAGE_CHARS - 1).collect();
        line = format!("{}…", cut.trim_end());
    }
    (!line.is_empty()).then_some(line)
}

fn send_error(e: reqwest::Error) -> CleanupError {
    if e.is_timeout() {
        CleanupError::TimedOut
    } else {
        // The URL adds nothing to the message.
        CleanupError::Request(e.without_url().to_string())
    }
}

fn read_error(e: reqwest::Error) -> CleanupError {
    if e.is_timeout() {
        CleanupError::TimedOut
    } else {
        CleanupError::Answer(e.to_string())
    }
}

#[derive(Deserialize)]
struct ModelList {
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    #[serde(default)]
    id: String,
}

#[derive(Deserialize)]
struct ClaudeAnswer {
    #[serde(default)]
    content: Vec<ClaudeBlock>,
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct ClaudeBlock {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: Message,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    content: Option<String>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    /// A `Retry-After` in seconds is read; an HTTP date or nonsense is not a wait.
    #[test]
    fn retry_after_reads_seconds_only() {
        assert_eq!(retry_after_seconds(" 12 "), Some(12.0));
        assert_eq!(retry_after_seconds("1.5"), Some(1.5));
        assert_eq!(retry_after_seconds("Wed, 21 Oct 2026 07:28:00 GMT"), None);
        assert_eq!(retry_after_seconds("-3"), None);
    }

    /// A server on this computer answering one request with `status` and `body`; its address.
    fn answer_once(status: &'static str, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                line.clear();
            }
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        });
        address
    }

    /// A server on this computer answering one request with `200 OK`; its port, and the request's
    /// body once it came.
    fn answer_and_keep_body() -> (u16, std::sync::mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sender, body) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut line, mut length) = (String::new(), 0);
            while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                line.clear();
            }
            let mut received = vec![0; length];
            reader.read_exact(&mut received).unwrap();
            let answer = r#"{"choices":[{"message":{"content":"O"},"finish_reason":"length"}]}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
            let _ = stream.write_all(reply.as_bytes());
            sender.send(String::from_utf8(received).unwrap()).unwrap();
        });
        (port, body)
    }

    #[test]
    fn the_warm_up_asks_for_one_token_after_the_models_own_prompt() {
        let (port, body) = answer_and_keep_body();
        warm_helper(
            &client(),
            port,
            "utter-dictation-cleanup",
            CleanupProfile::Utter,
        )
        .unwrap();
        let sent: serde_json::Value = serde_json::from_str(&body.recv().unwrap()).unwrap();
        assert_eq!(sent["max_tokens"], 1);
        assert_eq!(sent["model"], "utter-dictation-cleanup");
        // The same system prompt as a cleanup, so the helper caches it for the one after.
        assert_eq!(
            sent["messages"][0]["content"],
            CleanupProfile::Utter.system_prompt()
        );
    }

    #[test]
    fn a_provider_error_names_the_provider_and_what_it_said() {
        let address = answer_once(
            "401 Unauthorized",
            r#"{"error":{"message":"Invalid API Key","type":"invalid_request_error"}}"#,
        );
        let error = list_models(&client(), &format!("{address}/models"), "gsk-1").unwrap_err();
        assert!(matches!(error.error, CleanupError::Status(401)));
        assert_eq!(error.provider_message.as_deref(), Some("Invalid API Key"));
        assert_eq!(
            error.to_string(),
            "the provider answered HTTP 401: Invalid API Key"
        );
        // An HTML page from a proxy says nothing worth keeping.
        let address = answer_once("502 Bad Gateway", "<html><body>Bad gateway</body></html>");
        let error = list_models(&client(), &format!("{address}/models"), "gsk-1").unwrap_err();
        assert_eq!(error.to_string(), "the provider answered HTTP 502");
    }

    #[test]
    fn the_provider_message_is_one_short_line_without_the_key() {
        assert_eq!(
            provider_message_in(r#"{"message":"model  overloaded,\n try later"}"#, ""),
            Some("model overloaded, try later".into())
        );
        assert_eq!(
            provider_message_in(r#"{"detail":"Not found"}"#, ""),
            Some("Not found".into())
        );
        assert_eq!(
            provider_message_in(r#"{"error":"rate limited"}"#, ""),
            Some("rate limited".into())
        );
        assert_eq!(
            provider_message_in("upstream connect error", ""),
            Some("upstream connect error".into())
        );
        assert_eq!(provider_message_in(r#"{"error":{"code":500}}"#, ""), None);
        assert_eq!(provider_message_in("  ", ""), None);
        assert_eq!(
            provider_message_in(
                r#"{"error":{"message":"key sk-secret is not valid"}}"#,
                "sk-secret"
            ),
            Some("key … is not valid".into())
        );
        let long = provider_message_in(&"word ".repeat(100), "").unwrap();
        assert_eq!(long.chars().count(), PROVIDER_MESSAGE_CHARS);
        assert!(long.ends_with("word…"), "{long}");
    }

    #[test]
    fn claude_cleanup_thinks_at_low_effort_on_the_picked_model_only() {
        let body = messages_body("claude-opus-5-5", "Clean it.", "um hello", None);
        assert_eq!(body["max_tokens"], 16_000);
        assert_eq!(body["system"], "Clean it.");
        assert_eq!(body["messages"][0]["content"], "um hello");
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(body["model"], "claude-opus-5-5");
        assert!(body.get("fallbacks").is_none());
        assert!(body.get("temperature").is_none());
    }

    #[test]
    fn a_claude_summary_keeps_its_budget_and_the_models_effort() {
        let body = messages_body("claude-opus-5-5", "Sum up.", "a call", Some(2_000));
        assert_eq!(body["max_tokens"], 2_000);
        assert!(body.get("output_config").is_none());
    }

    /// Only the older models that refuse an effort go without one; a family not out yet gets it.
    #[test]
    fn older_claude_models_get_no_effort() {
        for model in [
            "claude-3-haiku-20240307",
            "claude-3-7-sonnet-20250219",
            "claude-opus-4-20250514",
            "claude-opus-4-1-20250805",
            "claude-sonnet-4-20250514",
            "claude-sonnet-4-5-20250929",
            "claude-haiku-4-5",
        ] {
            let body = messages_body(model, "Clean it.", "hi", None);
            assert!(body.get("output_config").is_none(), "{model}");
        }
        for model in [
            "claude-opus-4-5-20251101",
            "claude-opus-4-8",
            "claude-sonnet-4-6",
            "claude-haiku-5-5",
            "claude-mythos-preview",
            "claude-sonnet-6",
            "claude-newfamily-7",
        ] {
            let body = messages_body(model, "Clean it.", "hi", None);
            assert_eq!(body["output_config"]["effort"], "low", "{model}");
        }
    }

    #[test]
    fn claudes_reply_is_its_text_without_the_thinking() {
        let reply = r#"{"content":[{"type":"thinking","thinking":""},{"type":"text","text":" Hello. "}],"stop_reason":"end_turn"}"#;
        assert_eq!(messages_text(reply).unwrap(), "Hello.");
        let cut = r#"{"content":[{"type":"text","text":"Hel"}],"stop_reason":"max_tokens"}"#;
        assert!(matches!(messages_text(cut), Err(CleanupError::Truncated)));
        let declined = r#"{"content":[],"stop_reason":"refusal"}"#;
        assert!(matches!(
            messages_text(declined),
            Err(CleanupError::Answer(_))
        ));
        let empty = r#"{"content":[{"type":"text","text":"  "}],"stop_reason":"end_turn"}"#;
        assert!(matches!(messages_text(empty), Err(CleanupError::Empty)));
    }
}
