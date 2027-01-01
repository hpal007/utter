//! The cloud providers cleanup can be sent to, and their endpoints: OpenAI-compatible chat
//! completions, or Anthropic's Messages API for Claude.

use crate::unicode_text::trim_whitespaces_and_newlines;

/// A built-in provider choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderPreset {
    /// What Settings stores (`groq`).
    pub id: &'static str,
    pub name: &'static str,
    /// Its API base URL; `None` for one the person types.
    pub base_url: Option<&'static str>,
    /// Where to get an API key.
    pub hint: &'static str,
    /// The model asked for when Settings names none.
    pub default_model: Option<&'static str>,
}

/// Anthropic's API base URL: Claude's own Messages API, not an OpenAI-compatible one.
pub const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com/v1";

/// The Claude model asked for when Settings names none.
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-opus-5-5";

/// The cloud providers offered, then `custom` for any other OpenAI-compatible endpoint.
pub const CLOUD: &[ProviderPreset] = &[
    ProviderPreset {
        id: "groq",
        name: "Groq",
        base_url: Some("https://api.groq.com/openai/v1"),
        hint: "console.groq.com",
        default_model: Some(crate::models::cloud_model::DEFAULT_GROQ_MODEL),
    },
    ProviderPreset {
        id: "openai",
        name: "OpenAI",
        base_url: Some("https://api.openai.com/v1"),
        hint: "platform.openai.com",
        default_model: None,
    },
    ProviderPreset {
        id: "anthropic",
        name: "Anthropic",
        base_url: Some(ANTHROPIC_BASE_URL),
        hint: "platform.claude.com",
        default_model: Some(DEFAULT_ANTHROPIC_MODEL),
    },
    ProviderPreset {
        id: "openrouter",
        name: "OpenRouter",
        base_url: Some("https://openrouter.ai/api/v1"),
        hint: "openrouter.ai/keys",
        default_model: None,
    },
    ProviderPreset {
        id: "custom",
        name: "Custom",
        base_url: None,
        hint: "Any OpenAI-compatible endpoint.",
        default_model: None,
    },
];

/// The preset stored as `id`.
pub fn preset(id: &str) -> Option<&'static ProviderPreset> {
    CLOUD.iter().find(|p| p.id == id)
}

/// The base URL trimmed, without trailing slashes; `None` unless it parses (as Foundation's
/// `URL(string:)` would) with an http(s) scheme and a host.
pub fn normalized(base_url: &str) -> Option<String> {
    let trimmed = trim_whitespaces_and_newlines(base_url).trim_end_matches('/');
    let url = Url::parse(trimmed)?;
    let scheme = url.scheme?.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" || url.host.is_none_or(|h| h.is_empty()) {
        return None;
    }
    Some(trimmed.to_owned())
}

/// A URL's parts, parsed as Foundation's `URL(string:)` does (swift-foundation's `URLParser`,
/// RFC 3986, invalid characters percent-encoded). [`Url::parse`] returns `None` where
/// `URL(string:)` gives nil: for an address with an authority, an invalid scheme or port, text
/// after an IP literal's `]`, or a character not allowed in a host. The host is given as
/// `URL.host` gives it: without an IP literal's brackets, percent escapes decoded. The path and
/// fragment are kept as written; [`percent_decoded`] decodes them as `URLComponents` does.
pub(crate) struct Url {
    pub scheme: Option<String>,
    pub host: Option<String>,
    pub path: String,
    pub fragment: Option<String>,
}

impl Url {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        let mut at = 0;
        let mut scheme = None;
        if let Some(end) = b.iter().position(|c| b":/?#[]@".contains(c))
            && b[end] == b':'
            && end > 0
        {
            let name = &b[..end];
            let valid = name[0].is_ascii_alphabetic()
                && name
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || b"+-.".contains(c));
            if !valid {
                return None;
            }
            scheme = Some(text[..end].to_owned());
            at = end + 1;
        }
        // The path runs to the query or fragment; the fragment follows the first `#`.
        let rest_parts = |from: usize| {
            let rest = &text[from..];
            let (before, fragment) = match rest.split_once('#') {
                Some((before, fragment)) => (before, Some(fragment.to_owned())),
                None => (rest, None),
            };
            let path = before.split_once('?').map_or(before, |(path, _)| path);
            (path.to_owned(), fragment)
        };
        if !text[at..].starts_with("//") {
            let (path, fragment) = rest_parts(at);
            return Some(Self {
                scheme,
                host: None,
                path,
                fragment,
            });
        }
        let start = at + 2;
        let end = text[start..]
            .find(['/', '?', '#'])
            .map_or(text.len(), |i| start + i);
        let authority = &text[start..end];
        let (userinfo, host_port) = match authority.rfind('@') {
            Some(i) => (Some(&authority[..i]), &authority[i + 1..]),
            None => (None, authority),
        };
        let (host, port) = match host_port.find(']') {
            Some(close) if host_port.starts_with('[') => {
                let rest = &host_port[close + 1..];
                let port = match rest.strip_prefix(':') {
                    Some(port) => Some(port),
                    None if rest.is_empty() => None,
                    None => return None,
                };
                (&host_port[..=close], port)
            }
            _ => match host_port.split_once(':') {
                Some((host, port)) => (host, (!port.is_empty()).then_some(port)),
                None => (host_port, None),
            },
        };
        if port.is_some_and(|p| !p.bytes().all(|c| c.is_ascii_digit())) {
            return None;
        }
        let host = if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            // The zone after a `%` is percent-encoded as needed; the address must hold only
            // unreserved characters, sub-delimiters and colons.
            let address = inner.split('%').next().unwrap_or(inner);
            if !address
                .bytes()
                .all(|c| is_unreserved(c) || is_sub_delim(c) || c == b':')
            {
                return None;
            }
            percent_decoded(inner)?
        } else {
            // Foundation IDNA-encodes the host, which fixes non-ASCII letters and nothing else,
            // so any other disallowed character fails.
            let bytes = host.as_bytes();
            let valid = bytes.iter().enumerate().all(|(i, &c)| {
                is_unreserved(c)
                    || is_sub_delim(c)
                    || !c.is_ascii()
                    || (c == b'%' && is_escape(&bytes[i..]))
            });
            if !valid {
                return None;
            }
            percent_decoded(host)?
        };
        // `URL.host` is nil for an empty host with nothing else in the authority.
        let host = (!host.is_empty() || userinfo.is_some() || port.is_some()).then_some(host);
        let (path, fragment) = rest_parts(end);
        Some(Self {
            scheme,
            host,
            path,
            fragment,
        })
    }
}

fn is_unreserved(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"-._~".contains(&c)
}

fn is_sub_delim(c: u8) -> bool {
    b"!$&'()*+,;=".contains(&c)
}

/// Whether `bytes` starts with `%` and two hex digits.
fn is_escape(bytes: &[u8]) -> bool {
    bytes.len() >= 3 && bytes[1].is_ascii_hexdigit() && bytes[2].is_ascii_hexdigit()
}

/// `text` with each `%XX` decoded; `None` when the bytes are not UTF-8.
pub(crate) fn percent_decoded(text: &str) -> Option<String> {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && is_escape(&b[i..]) {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The chat endpoint for the provider at the normalized `base_url`: `<base>/messages` for
/// Anthropic, `<base>/chat/completions` for any other.
pub fn chat_endpoint(base_url: &str) -> String {
    if speaks_messages_api(base_url) {
        format!("{base_url}/messages")
    } else {
        format!("{base_url}/chat/completions")
    }
}

/// Whether `url` is on Anthropic's API, which uses the Messages API and its own key header.
pub fn speaks_messages_api(url: &str) -> bool {
    Url::parse(url)
        .and_then(|url| url.host)
        .is_some_and(|host| host.eq_ignore_ascii_case("api.anthropic.com"))
}

/// `<base>/models`.
pub fn models(base_url: &str) -> Option<String> {
    normalized(base_url).map(|b| format!("{b}/models"))
}

/// Where a provider checks a key on its own, for one whose `/models` answers without a good key:
/// OpenRouter's `<base>/key`.
pub fn key_check(base_url: &str) -> Option<String> {
    Url::parse(base_url)
        .and_then(|url| url.host)
        .is_some_and(|host| host.eq_ignore_ascii_case("openrouter.ai"))
        .then(|| format!("{base_url}/key"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_normalized_or_refused() {
        assert_eq!(
            normalized(" https://api.groq.com/openai/v1/ ").as_deref(),
            Some("https://api.groq.com/openai/v1")
        );
        assert_eq!(
            normalized("http://127.0.0.1:8080/v1").as_deref(),
            Some("http://127.0.0.1:8080/v1")
        );
        assert_eq!(normalized("api.openai.com/v1"), None);
        assert_eq!(normalized("ftp://host/v1"), None);
        assert_eq!(normalized("https://"), None);
        assert_eq!(normalized(""), None);
        assert_eq!(
            normalized(" http://127.0.0.1:8888/v1/ ").as_deref(),
            Some("http://127.0.0.1:8888/v1")
        );
        assert_eq!(normalized("127.0.0.1:8888"), None);
        assert_eq!(normalized("http://[::1"), None);
    }

    /// Addresses `URL(string:)` refuses or reads without a host, per swift-foundation's
    /// `URLParser`.
    #[test]
    fn malformed_addresses_are_refused() {
        for bad in [
            "http://[::1",
            "http://[::1]x/v1",
            "http://[zz/]",
            "http://host:abc/v1",
            "http://host:80:80/v1",
            "http://exa mple.com/v1",
            "http://host%zz/v1",
            "http://a<b/v1",
            "1http://host/v1",
            "http://:8080/v1",
            "http://user@/v1",
            "http:/host/v1",
        ] {
            assert_eq!(normalized(bad), None, "{bad}");
        }
        for good in [
            "http://[::1]:8080/v1",
            "http://[fe80::1%25en0]/v1",
            "HTTPS://Example.COM/v1",
            "http://host:/v1",
            "http://user:pass@host/v1",
            "http://bücher.de/v1",
            "http://host/v 1?q=a b",
            "http://ho%41st/v1",
        ] {
            assert_eq!(normalized(good).as_deref(), Some(good), "{good}");
        }
        let host = |text: &str| Url::parse(text).and_then(|u| u.host);
        assert_eq!(host("http://[::1]:8080/v1").as_deref(), Some("::1"));
        assert_eq!(host("http://ho%41st/v1").as_deref(), Some("hoAst"));
        assert_eq!(host("http://:8080").as_deref(), Some(""));
        assert_eq!(host("http:///v1"), None);
        assert_eq!(host("//api.groq.com/v1").as_deref(), Some("api.groq.com"));
        assert_eq!(
            models("https://openrouter.ai/api/v1").as_deref(),
            Some("https://openrouter.ai/api/v1/models")
        );
        assert_eq!(
            key_check("https://openrouter.ai/api/v1").as_deref(),
            Some("https://openrouter.ai/api/v1/key")
        );
        assert_eq!(key_check("https://api.groq.com/openai/v1"), None);
    }

    #[test]
    fn every_preset_but_custom_has_a_valid_address() {
        for preset in CLOUD {
            match preset.base_url {
                Some(url) => assert_eq!(normalized(url).as_deref(), Some(url)),
                None => assert_eq!(preset.id, "custom"),
            }
        }
    }

    #[test]
    fn anthropic_takes_the_messages_api() {
        assert_eq!(
            chat_endpoint(ANTHROPIC_BASE_URL),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            chat_endpoint("https://api.openai.com/v1"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert!(speaks_messages_api("https://API.anthropic.com/v1/messages"));
        assert!(!speaks_messages_api("https://openrouter.ai/api/v1"));
        assert!(!speaks_messages_api(
            "https://api.anthropic.com.example.net/v1"
        ));
    }
}
